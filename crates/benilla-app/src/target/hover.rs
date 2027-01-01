//! The mouseover pick, each frame: the one object under the cursor, a unit or corpse into
//! [`super::Hovered`] or a GameObject into [`super::HoveredObject`], as the reference's pick
//! finds it.

use std::collections::{HashMap, HashSet};

use benilla_assets::ModelAnimations;
use benilla_protocol::EntityKind;
use bevy::camera::primitives::Aabb;
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use crate::creature_anim::AnimDriver;
use crate::entities::HeldAttached;
use crate::net::{Guid, NetEntity, ObjectStore, SelfPlayer};
use crate::player::CameraControl;
use crate::ui_script::PointerOverUi;
use benilla_world::billboard::BillboardCard;
use benilla_world::camera_step::{pick_camera, WorldViewRect};
use benilla_world::collision::PickOccluder;
use benilla_world::interact::{
    ray_mesh_bounds, ray_posed_mesh, CreaturePickPart, DoodadOccluders, GoPickPart, PickMesh,
    PickParts,
};
use benilla_world::view::WorldCamera;

use super::{Hovered, HoveredObject, PickOcclusion};

/// Trace this frame's world hit, the world leg of the world frame's hit test (flags `0x1000124`):
/// the [`PickOccluder`] colliders (terrain, WMO faces), then the drawn doodads nearer than that
/// ([`DoodadOccluders`]). Net entities are the object trace, not occluders, so a chest never
/// occludes itself. The object pick ends its segment there. Aimed as the pick is:
/// the OS pointer, else the hover probe's aim. While a location is wanted, the ground leg also
/// traces GameObject hulls ([`super::ObjectGround`]).
#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
pub(super) fn update_pick_occlusion(
    camera: Query<(&Camera, &Projection, &GlobalTransform), With<WorldCamera>>,
    window: Query<&Window, With<PrimaryWindow>>,
    view: Res<WorldViewRect>,
    spatial: avian3d::prelude::SpatialQuery,
    occluders: Query<(), With<PickOccluder>>,
    doodads: DoodadOccluders,
    targeting: Option<Res<crate::spell::SpellTargeting>>,
    parents: Query<&ChildOf>,
    objects: PickObjects,
    transforms: Query<&GlobalTransform>,
    mut occlusion: ResMut<PickOcclusion>,
) {
    *occlusion = PickOcclusion::default();
    let (Ok((camera, lens, cam_tf)), Ok(window)) = (camera.single(), window.single()) else {
        return;
    };
    let Some(rect) = view.on(camera) else {
        return;
    };
    // The lens set again for the pick (`0x5fe880` at `0x4f9e76`), to the world frame's rect.
    let camera = &pick_camera(camera, lens, &rect);
    // The probe's aim for a cursorless window, stepped and published here, where the frame first
    // aims: the object pick reads the same point, so both cast one ray.
    let probe_aim = super::hover_probe::armed()
        .then(|| {
            super::hover_probe::aim_frame((camera, cam_tf, &rect), window, |e| {
                transforms.get(e).ok().copied()
            })
        })
        .flatten();
    let Some(cursor) = window.cursor_position().or(probe_aim) else {
        return;
    };
    let Some(ray) = rect.ray(camera, cam_tf, cursor) else {
        return; // off the world's rect (`0x4f9ec8`)
    };
    let wants_location = targeting.is_some_and(|t| {
        t.spell_for(crate::spell::targeting::TargetingWants::Location)
            .is_some()
    });
    *occlusion = trace_occlusion(
        ray,
        &spatial,
        &occluders,
        &doodads,
        wants_location,
        &parents,
        &objects,
    );
}

/// The GameObjects a hull's collider resolves to, for the ground leg.
type PickObjects<'w, 's> = Query<
    'w,
    's,
    (
        &'static Guid,
        &'static NetEntity,
        &'static GlobalTransform,
        Has<crate::transport::Transport>,
    ),
>;

/// The world hit along `ray`, and while a location is wanted the GameObject hull nearer than it.
fn trace_occlusion(
    ray: Ray3d,
    spatial: &avian3d::prelude::SpatialQuery,
    occluders: &Query<(), With<PickOccluder>>,
    doodads: &DoodadOccluders,
    wants_location: bool,
    parents: &Query<&ChildOf>,
    objects: &PickObjects,
) -> PickOcclusion {
    let mut occlusion = PickOcclusion {
        ray: Some(ray.direction),
        ..default()
    };
    let world = spatial
        .cast_ray_predicate(
            ray.origin,
            ray.direction,
            f32::MAX,
            true,
            // The mask that reaches every `PickOccluder` collider; the marker picks the set within.
            &benilla_world::collision::WorldCollision::pick_filter(),
            &|e| occluders.contains(e),
        )
        .map_or(f32::INFINITY, |hit| hit.distance);
    let distance = doodads.cast(ray, world).unwrap_or(world);
    if distance.is_finite() {
        occlusion.distance = distance;
        occlusion.point = Some(ray.origin + *ray.direction * distance);
    }
    if !wants_location {
        return occlusion;
    }
    // A hull's owning GameObject: the collider's own entity or a parent of it (a deck prop).
    let owner = |mut e: Entity| {
        for _ in 0..4 {
            if let Ok((guid, net, tf, transport)) = objects.get(e) {
                return matches!(net.kind, EntityKind::GameObject)
                    .then_some((guid.0, tf, transport));
            }
            e = parents.get(e).ok()?.parent();
        }
        None
    };
    let Some(hit) = spatial.cast_ray_predicate(
        ray.origin,
        ray.direction,
        distance.min(f32::MAX),
        true,
        &benilla_world::collision::WorldCollision::body_filter(),
        &|e| !occluders.contains(e) && owner(e).is_some(),
    ) else {
        return occlusion;
    };
    let Some((guid, deck, transport)) = owner(hit.entity) else {
        return occlusion;
    };
    let point = ray.origin + *ray.direction * hit.distance;
    occlusion.object_ground = Some(super::ObjectGround {
        point,
        deck: (transport && super::is_ship_guid(guid))
            .then(|| (guid, crate::entities::deck_local(point, deck))),
    });
    occlusion
}

/// The model instances whose parts are `unit`'s pick geometry: the body, everything it wears, and
/// its mount. The reference walks the model attachment tree (`[model+0x1dc]` head, `[+0x1e4]`
/// sibling) and registers each model under one candidate, so a hit on a held axe is a hit on its
/// wielder. `pub(crate)` for the capture census, which counts the same.
pub(crate) fn pick_model_roots(
    unit: Entity,
    worn: &[Option<Entity>],
    mount: Option<Entity>,
) -> impl Iterator<Item = Entity> + use<'_> {
    std::iter::once(unit)
        .chain(worn.iter().flatten().copied())
        .chain(mount)
}

/// Every model's current skeleton pose, as one [`SystemParam`] (the picker is at Bevy's 16-param
/// limit): the palette rows and the per-part rig link that indexes them.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct PickPose<'w, 's> {
    /// The world-space matrices the vertex stage skins with, read from the CPU rows.
    palettes: Res<'w, benilla_world::rig_palette::RigPalettes>,
    rigs: Query<'w, 's, &'static benilla_world::rig_palette::RigSkin>,
    /// Worn gear drawn through its wearer's slot: its palette is the wearer's rider rows.
    riders: Query<'w, 's, &'static benilla_world::rig_rider::RigRider>,
    /// A unit's model frame, where its body is drawn: a seat anchor for a passenger.
    poses: Query<'w, 's, &'static benilla_world::rig_anim::RigPose>,
    frames: Query<'w, 's, &'static GlobalTransform>,
}

impl PickPose<'_, '_> {
    /// The frame `unit`'s model is drawn in, its rig's `joints_root`, else the unit's own.
    fn model_frame(&self, unit: Entity) -> Option<&GlobalTransform> {
        let frame = self.poses.get(unit).map_or(unit, |p| p.joints_root);
        self.frames.get(frame).ok()
    }

    /// The skinning matrices a part linked to `rig` draws with.
    fn palette(&self, rig: Entity) -> Option<Vec<Mat4>> {
        if let Ok(skin) = self.rigs.get(rig) {
            return self
                .palettes
                .world_palette(skin.slot, skin.bones() as usize);
        }
        let rider = self.riders.get(rig).ok().filter(|r| r.row.is_some())?;
        self.palettes.rider_world_palette(rider.slot)
    }
}

/// The local identity and what of it and of the corpses and units the pick takes, one
/// [`SystemParam`] under the picker's param limit.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct TargetHoverState<'w, 's> {
    /// For the highlight test's `UNIT_FIELD_CREATEDBY` clause (`0x71a390`) and the pick filter's
    /// possession clause (`0x4f7350`).
    self_guid: Res<'w, crate::net::SelfGuid>,
    /// The pet list, for the highlight test's pet clause (`0x71a390`).
    pets: Option<Res<'w, crate::ui_pet::PetList>>,
    /// The reference's pick flag `0x20`, as the frame began.
    picks_self: Res<'w, crate::spell::PicksSelf>,
    /// The corpse leg's word, as the frame began.
    corpse_pick: Res<'w, crate::spell::CorpsePick>,
    /// The corpse reaction gate's inputs.
    factions: Option<Res<'w, super::Factions>>,
    /// The active player's store and world position: reaction, quest-log highlight (`0x70f580`)
    /// and loot range (`0x6d5a60`).
    self_q: Query<'w, 's, (&'static ObjectStore, &'static GlobalTransform), With<SelfPlayer>>,
    /// The unit, player and GameObject filter while a word stands (`0x4f7530`, `0x801b10`).
    units: crate::spell::targeting::PickChecks<'w, 's>,
    /// Spell catalog and shapeshift form flags (`0x7fff20`, `0x6d5a60`).
    spells: Option<Res<'w, crate::ui_action::Spells>>,
    /// Learned skinning spells, for the low-priority check's skinnable leg (`0x7207e0` -> `0x53bce0`).
    learned: Option<Res<'w, crate::ui_action::LearnedAbilities>>,
    /// Creature template cache, for the creature skinning type (`0x715e50`).
    names: Option<Res<'w, crate::names::NameCache>>,
    /// Active loot window latch (`0x6d5a60`).
    loot_latch: Option<Res<'w, crate::ui_loot::LootLatch>>,
    /// Player movement and control state (`0x6d5a60`).
    player: Option<Res<'w, crate::player::Player>>,
    /// Auto-interact config (`0x6d5a60`).
    approach: Option<Res<'w, crate::player::Approach>>,
}

/// `UNIT_FLAG_NOT_SELECTABLE` (bit 25, `0x71a390` / `0x7207e0`).
const UNIT_FLAG_NOT_SELECTABLE: u32 = 1 << 25;

impl TargetHoverState<'_, '_> {
    /// The active player's store, if spawned.
    fn self_store(&self) -> Option<&ObjectStore> {
        self.self_q.iter().next().map(|(s, _)| s)
    }

    /// The selectable/highlight test's two identities: the active player and the pet list's head.
    fn selector(&self) -> (Option<u64>, Option<u64>) {
        (
            self.self_guid.0,
            self.pets.as_deref().and_then(crate::ui_pet::PetList::head),
        )
    }

    /// The reference's two exclusions (`0x4f7350`), which come first and which a pick whose flags
    /// carry `0x20` skips ([`crate::spell::PicksSelf`]): the active player, and a unit they
    /// possess, so the cursor and the click pass through it to what lies behind.
    fn excludes(&self, is_self: bool, store: Option<&ObjectStore>) -> bool {
        !self.picks_self.0 && (is_self || super::is_possessed_by(store, self.self_guid.0))
    }

    /// Whether a unit, player or corpse is admitted to the hit list (`0x4f96c4`-`0x4f96e0`): it
    /// must pass the type filter (`0x4f7530`) and its highlight test (vtable `+0xa4`: `0x71a390`
    /// for units/players, `0x706590` for corpses), unless the targeting spell bypasses highlight
    /// tests (`0x801b10`). A corpse is legal to a targeting spell that takes it, and always with
    /// none (`0x4f58e0`).
    fn is_candidate(
        &self,
        entity: Entity,
        kind: EntityKind,
        is_self: bool,
        store: Option<&ObjectStore>,
    ) -> bool {
        let allows_terrain = self.units.allows_terrain();
        match kind {
            EntityKind::Unit | EntityKind::Player => {
                if self.excludes(is_self, store) || !self.units.admits_unit(entity, store) {
                    return false;
                }
                let (me, pet) = self.selector();
                allows_terrain || super::relations::is_selectable(store, me, pet)
            }
            EntityKind::Corpse => {
                if let Some(word) = self.corpse_pick.0 {
                    let admitted = store.is_some_and(|store| {
                        crate::spell::targeting::corpse_pick_admits(
                            word,
                            store,
                            self.factions.as_deref(),
                            self.self_store(),
                        )
                    });
                    if !admitted {
                        return false;
                    }
                }
                allows_terrain || store.is_none_or(super::cursor_mode::corpse_mouseover_eligible)
            }
            _ => false,
        }
    }

    /// Whether the active player can currently loot `target` (`0x6d5a60`), as called by the
    /// low-priority unit check (`0x72082a`).
    fn can_loot_unit(&self, target: &ObjectStore, unit_pos: Vec3) -> bool {
        let Some((me, me_tf)) = self.self_q.iter().next() else {
            return false;
        };
        let reach = super::cursor_mode::melee_reach(target, me);
        let auto_interact = self.player.as_deref().is_some_and(|p| {
            crate::player::can_auto_interact(
                self.approach.as_deref().is_some_and(|a| a.enabled),
                Some(me),
                p,
            )
        });
        let in_reach =
            auto_interact || me_tf.translation().distance_squared(unit_pos) <= reach * reach;
        let form = me.0.unit_shapeshift_form();
        let form_refuses = form != 0
            && self
                .spells
                .as_deref()
                .and_then(|sp| sp.forms.get(&u32::from(form)))
                .is_some_and(|f| f.flags & 0x100 != 0);
        let looting = self.loot_latch.as_deref().is_some_and(|l| l.0.is_some());
        let dead_or_ghost = me.0.is_dead_or_ghost();
        let falling = self.player.as_deref().is_some_and(|p| {
            p.move_flags()
                .intersects(crate::creature_anim::move_flags::FALLING)
        });
        let stunned = me.0.unit_flags() & crate::player::UNIT_FLAG_STUNNED != 0;
        let not_in_control = self.player.as_deref().is_some_and(|p| p.control_lost);
        in_reach
            && !form_refuses
            && !looting
            && !dead_or_ghost
            && !falling
            && !stunned
            && !not_in_control
    }

    /// Whether an admitted unit or player is held back on the low-priority list (`0x7207e0`),
    /// resolved only when the primary list hits nothing (`0x4f9749`):
    ///
    /// - any unit carrying `UNIT_FLAG_NOT_SELECTABLE` (bit 25);
    /// - a dead creature (`EntityKind::Unit`, signed `UNIT_FIELD_HEALTH <= 0`) that the player can
    ///   neither loot (`0x717b60` + `0x6d5a60`) nor skin (`UNIT_FLAG_SKINNABLE` + `0x53bce0`).
    fn is_low_priority_unit(
        &self,
        kind: EntityKind,
        store: Option<&ObjectStore>,
        unit_pos: Vec3,
    ) -> bool {
        let Some(store) = store else {
            return false;
        };
        if store.0.unit_flags() & UNIT_FLAG_NOT_SELECTABLE != 0 {
            return true;
        }
        if kind != EntityKind::Unit || unit_has_health(store) {
            return false;
        }
        if store.0.unit_lootable() && self.can_loot_unit(store, unit_pos) {
            return false;
        }
        if store.0.unit_flags() & super::cursor_mode::UNIT_FLAG_SKINNABLE != 0
            && self
                .learned
                .as_deref()
                .and_then(|l| {
                    l.skinning_spell(crate::ui_action::SkinSubject::of(
                        store,
                        self.names.as_deref(),
                    ))
                })
                .is_some()
        {
            return false;
        }
        true
    }
}

/// Signed `UNIT_FIELD_HEALTH > 0` (`0x4f62a4`, `0x72080d`, `0x717b69`).
fn unit_has_health(store: &ObjectStore) -> bool {
    store.0.unit_health().unwrap_or(0) as i32 > 0
}

/// The posed pick's geometry under one model root: its skinned parts, skipping hidden self parts
/// (first-person camera fade), batches the geometry test skips in every mode (`hit_skip`,
/// `0x81daf0`), and batches whose animated material alpha is at or below zero (`0x81daf0`).
fn posed_parts<'a>(
    kids: &Children,
    parts: &'a PosedParts,
    shown: &benilla_world::scene_draw::SceneShown,
    is_self: bool,
) -> Vec<(&'a Mesh3d, &'a benilla_world::rig_palette::RigPart)> {
    kids.iter()
        .filter(|&c| !is_self || shown.drawn(c))
        .filter_map(|c| parts.get(c).ok())
        .filter(|(_, _, pick_mesh, mat_anim)| {
            pick_mesh.is_none_or(|pm| !pm.0.hit_skip) && mat_anim.is_none_or(|m| m.current > 0.0)
        })
        .map(|(mesh, part, _, _)| (mesh, part))
        .collect()
}

/// The unit roots the pick reads. An undrawn body is not in the reference's draw list, so it takes
/// no mouseover, cursor or click.
type UnitRoots<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        Has<SelfPlayer>,
        &'static GlobalTransform,
        &'static NetEntity,
        Option<&'static ObjectStore>,
        Option<&'static Children>,
        Option<&'static crate::entities::mount::MountChild>,
        Option<&'static HeldAttached>,
        Option<&'static benilla_world::model_render::UnitModelHidden>,
    ),
    With<Guid>,
>;

/// A model root's sequence bounds inputs and visibility, queried uniformly for body, mount and
/// worn items (`0x81cff0`).
type ModelBoundsQuery<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static ModelAnimations>,
        Option<&'static AnimDriver>,
        Option<&'static benilla_world::rig_anim::AnimPlayer>,
        Option<&'static crate::entities::IdleSeqBounds>,
    ),
>;

/// A skinned part of a pick model root: its mesh, its rig link, whether it is drawn, its pick
/// metadata (`hit_skip`), and its animated material alpha (`MatAnim`).
type PosedParts<'w, 's> = Query<
    'w,
    's,
    (
        &'static Mesh3d,
        &'static benilla_world::rig_palette::RigPart,
        Option<&'static benilla_world::interact::PickMesh>,
        Option<&'static benilla_world::doodad_anim::MatAnim>,
    ),
>;

/// One model of a unit, player or corpse in the hit list: every model chained to a unit is its
/// geometry ([`pick_model_roots`]), each one a candidate that resolves to the unit.
struct UnitCandidate {
    unit: Entity,
    /// The pass-2 group (`0x4f6270`): living unit/player 3, lootable dead unit/player or lootable
    /// corpse 2, else 0.
    group: u32,
    /// Its bounds sphere was tested against the segment, which is all that ties a halo hit to it.
    sphered: bool,
    meshes: Vec<AssetId<Mesh>>,
    /// The posed joint palette the meshes skin with.
    palette: Vec<Mat4>,
    /// The model's billboard batches: world-root cards following a joint or anchor under the
    /// model, tested with the meshes, as the geometry test walks every batch (`0x81daf0`).
    cards: bevy::platform::collections::HashSet<Entity>,
}

/// The box fallback query for units without skinned parts.
type BoxParts<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static ChildOf,
        &'static Aabb,
        &'static GlobalTransform,
        Option<&'static benilla_world::doodad_anim::MatAnim>,
    ),
    With<CreaturePickPart>,
>;

/// A box-fallback hit: `(distance, entity)`.
type BoxHit = (f32, Entity);

/// The units, players and corpses of the pick as one [`SystemParam`] (the picker is at Bevy's
/// 16-param limit).
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct HitUnits<'w, 's> {
    roots: UnitRoots<'w, 's>,
    /// Per-model sequence bounds and visibility, for body, worn items and mount.
    model_bounds: ModelBoundsQuery<'w, 's>,
    /// The part children of every pick model root: body, worn items and mount.
    child_sets: Query<'w, 's, &'static Children>,
    parts: PosedParts<'w, 's>,
    /// The box fallback: every `CreaturePickPart`, the fallback cube included.
    boxes: BoxParts<'w, 's>,
    /// What the scene drew last frame.
    shown: benilla_world::scene_draw::SceneShown<'w, 's>,
    /// A unit model's billboard batches, world roots that follow a joint or anchor under it, with
    /// their animated material alpha.
    #[allow(clippy::type_complexity)]
    cards: Query<
        'w,
        's,
        (
            Entity,
            &'static BillboardCard,
            Option<&'static benilla_world::doodad_anim::MatAnim>,
        ),
        (With<CreaturePickPart>, With<PickMesh>),
    >,
    /// The climb from a card's followed entity to its model.
    card_chain: Query<'w, 's, &'static ChildOf>,
    /// The pick's guid and kind; the kind decides which slot of `Hovered` a hit lands in.
    kinds: Query<'w, 's, (&'static Guid, &'static NetEntity)>,
    /// The mouse focus's unit and the objects by guid; `Option`, as a pick harness holds neither.
    focus: Option<Res<'w, super::FocusFrameUnit>>,
    index: Option<Res<'w, crate::net::GuidIndex>>,
}

/// The layer update's focus test and frame leg. Whether the world frame holds the mouse focus is
/// read from the focus cell here, at the pass (`0x4fa091`, `0x4fa094`). With the focus another
/// frame that is explicitly protected (`0x4fa151`), the stock `SecureButton_GetModifiedUnit`
/// answers its unit (`0x4fa1e5`) and the token resolves to an object hit (`0x4fa211`, `0x4fa21d`).
/// Then the reticle's cell takes the pass's 3, ahead of the tracks (`0x4fa266`). Exclusive: the
/// lookup's Lua runs with the `World` lent and no borrow held.
///
/// With the world frame the focus, the plate leg runs first: a spell targeting terrain and no
/// unit clears the plate focus (`0x4fa0c8`-`0x4fa0e3` -> `0x715c40`), else the focus pick runs at
/// the cursor (`0x4fa0ee` -> `0x7271d0`); a focused plate's unit is the pass's kind-2 hit
/// (`0x4fa0ff`-`0x4fa11a`), published as [`crate::vplates::PlateHover`]. With another frame the
/// focus no pick runs and the plate focus stands (`0x4fa147`).
pub(crate) fn pick_focus_frame_unit(world: &mut World) {
    let (target, held, terrain_only) = plate_pick_inputs(world);
    let (on_world, hit, plate) = crate::ui_script::safe_world::lend(world, |s| {
        let on_world = s.world_holds_mouse_focus();
        let plate = if !on_world {
            None
        } else if terrain_only {
            s.clear_nameplate_focus();
            None
        } else {
            s.pick_nameplate_focus(s.cursor_position(), target, held)
        };
        (on_world, s.mouse_focus_unit(), plate)
    })
    .unwrap_or((true, None, None));
    let plate = plate.and_then(|guid| {
        world
            .get_resource::<crate::net::GuidIndex>()
            .and_then(|index| index.0.get(&guid).copied())
    });
    if let Some(mut hover) = world.get_resource_mut::<crate::vplates::PlateHover>() {
        if hover.0 != plate {
            hover.0 = plate;
        }
    }
    if let Some(mut held) = world.get_resource_mut::<super::WorldFrameFocus>() {
        if held.0 != on_world {
            held.0 = on_world;
        }
    }
    if let Some(mut focus) = world.get_resource_mut::<super::FocusFrameUnit>() {
        if focus.0 != hit {
            focus.0 = hit;
        }
    }
    super::store_reticle_cell(world, super::ReticleCell::NotDrawn);
}

/// The plate leg's inputs, read before the lend: the target's guid the pick passes over
/// (`[0xbd07b0]`, `0x72720e`), whether the input control holds any of `0x6000003` (`0x7271db`),
/// and whether a targeting spell takes terrain and no unit (`0x4fa0c8`-`0x4fa0e1`).
///
/// `0x1` is the TurnOrAction channel (set at `0x5fc649`, `0x5fc7fd`, `0x5fcc2a`) and `0x2` the
/// CameraOrSelectOrMove one (`0x5fc6f9`); `0x6000000` has no setter in 12340. The unit test is
/// `word & 0x1878e` (`0x7fd655`).
fn plate_pick_inputs(world: &World) -> (Option<u64>, bool, bool) {
    let target = world
        .get_resource::<super::Selection>()
        .and_then(|s| s.guid);
    let held = world.get_resource::<CameraControl>().is_some_and(|rig| {
        rig.turn_or_action() || rig.camera_or_select_or_move() || rig.is_looking()
    });
    let terrain_only = world
        .get_resource::<crate::spell::SpellTargeting>()
        .is_some_and(|t| {
            use crate::spell::targeting::TargetingWants;
            t.wants(TargetingWants::Location) && !t.wants(TargetingWants::Unit)
        });
    (target, held, terrain_only)
}

impl HitUnits<'_, '_> {
    /// The posed candidates along the segment of `len` yards, split into the primary list and the
    /// low-priority held-back list (`0x7207e0`), plus every unit that has skinned parts: those are
    /// out of the box fallback even when the sphere test rejects them.
    fn candidates(
        &self,
        state: &TargetHoverState,
        pose: &PickPose,
        origin: Vec3,
        dir: Vec3,
        len: f32,
    ) -> (Vec<UnitCandidate>, Vec<UnitCandidate>, HashSet<Entity>) {
        let mut primary = Vec::new();
        let mut low_priority = Vec::new();
        let mut faithful = HashSet::new();
        // Each candidate's model root: `(low priority, index)`, where its cards are filed.
        let mut at_root: HashMap<Entity, (bool, usize)> = HashMap::new();
        // The drawn billboard batches, by the unit they climb to. A card at alpha 0 is skipped
        // (`0x81daf0`), as the skinned parts are.
        let mut drawn_cards: Vec<(Entity, Entity)> = Vec::new();
        for (card, follow, mat_anim) in &self.cards {
            if mat_anim.is_some_and(|m| m.current <= 0.0) {
                continue;
            }
            let Some(mut cur) = follow.follows() else {
                continue;
            };
            for _ in 0..NET_WALK_HOPS {
                if self.roots.contains(cur) {
                    drawn_cards.push((card, cur));
                    break;
                }
                match self.card_chain.get(cur) {
                    Ok(parent) => cur = parent.parent(),
                    Err(_) => break,
                }
            }
        }
        for (entity, is_self, gt, net, store, children, mount_child, held, hidden) in &self.roots {
            if !state.is_candidate(entity, net.kind, is_self, store) {
                continue;
            }
            // Not drawn, not clickable. Checked before `faithful.insert`, so an undrawn unit is out
            // by this rule, not by its exclusion from the box fallback.
            if !self.shown.drawn(entity) {
                continue;
            }
            // Out of the world frame's model list (`0x4f8da9`-`0x4f8e32`): the hit test never sees it.
            if hidden.is_some_and(|h| h.hidden) {
                continue;
            }
            let Some(children) = children else { continue };
            let worn = held.map_or(&[][..], |h| h.spawned_slots().as_slice());
            // Membership in `faithful` is decided before the sphere test rejects; the parts are
            // collected below, for the survivors only.
            // A body whose skinned parts have all parked (hidden at alpha 0 past
            // `PARK_AFTER_FRAMES`, their `Mesh3d` put down) is still a model while a billboard
            // batch of it draws: a dead ghost's hood.
            if !children.iter().any(|c| self.parts.contains(c))
                && worn.iter().all(Option::is_none)
                && mount_child.is_none()
                && !drawn_cards.iter().any(|&(_, unit)| unit == entity)
            {
                continue; // static/cube unit → the box fallback
            }
            faithful.insert(entity);
            // Pass-2 group (`0x4f6270`): living unit/player 3, lootable dead unit/player or
            // lootable corpse 2, else 0.
            let group = if net.kind == EntityKind::Corpse {
                u32::from(store.is_some_and(|s| s.0.corpse_lootable())) * 2
            } else if store.is_none_or(unit_has_health) {
                3
            } else if store.is_some_and(|s| s.0.unit_lootable()) {
                2
            } else {
                0
            };
            let is_low = matches!(net.kind, EntityKind::Unit | EntityKind::Player)
                && state.is_low_priority_unit(net.kind, store, gt.translation());
            let bucket = if is_low {
                &mut low_priority
            } else {
                &mut primary
            };
            // Each model chained to the unit (body, worn items, mount) enters the hit list on its
            // own (`0x4f6370`) and runs the sphere test against its own playing sequence and its
            // own drawn frame (`0x81cff0`). A model whose sequence bounds radius is under 2⁻²² or
            // whose sphere misses the segment is dropped individually, so a mounted unit stays
            // clickable through its mount or rider and a partless trigger creature through its
            // held weapon.
            for root in pick_model_roots(entity, worn, mount_child.map(|mc| mc.0)) {
                if !self.shown.drawn(root) {
                    continue;
                }
                let bounds_row = self.model_bounds.get(root).ok();
                let seq_bounds = bounds_row.and_then(|(anims, drv, tr, idle)| {
                    anims
                        .and_then(|a| {
                            drv.and_then(|d| d.active_anim())
                                .and_then(|id| a.find(id))
                                .or_else(|| playing_clip(a, tr))
                        })
                        .map(|c| (c.bounds_center, c.bounds_radius))
                        .or_else(|| idle.map(|b| (b.center, b.radius)))
                });
                let sphered = if let Some((center, radius)) = seq_bounds {
                    if radius.abs() < UNBOUNDED_RADIUS {
                        continue;
                    }
                    let Some(frame) = pose.model_frame(root) else {
                        continue;
                    };
                    let centre = frame.transform_point(center);
                    let world_radius = radius * frame.scale().max_element();
                    if !sphere_on_segment(centre, world_radius, origin, dir, len) {
                        continue;
                    }
                    true
                } else {
                    false
                };
                let Ok(kids) = self.child_sets.get(root) else {
                    continue;
                };
                let sk = posed_parts(kids, &self.parts, &self.shown, is_self);
                // The skinning matrices of one skeleton's parts, as of last frame's pose.
                // A model whose every skinned batch is at alpha 0 stays in the list with none: its
                // billboard batches may still be drawn (a dead ghost's hood, `Ghost.m2`).
                let palette = match sk.first() {
                    Some((_, part)) => match pose.palette(part.0) {
                        Some(palette) => palette,
                        None => continue,
                    },
                    None => Vec::new(),
                };
                at_root.insert(root, (is_low, bucket.len()));
                bucket.push(UnitCandidate {
                    unit: entity,
                    group,
                    sphered,
                    meshes: sk.iter().map(|(m, _)| m.id()).collect(),
                    palette,
                    cards: default(),
                });
            }
        }
        // The drawn billboard batches of the models that passed: a card climbs from what it
        // follows to the nearest candidate model root, so a mount's glow card stays the mount's.
        if !at_root.is_empty() {
            for &(card, _) in &drawn_cards {
                let Some(mut cur) = self.cards.get(card).ok().and_then(|(_, f, _)| f.follows())
                else {
                    continue;
                };
                for _ in 0..NET_WALK_HOPS {
                    if let Some(&(is_low, i)) = at_root.get(&cur) {
                        let bucket = if is_low {
                            &mut low_priority
                        } else {
                            &mut primary
                        };
                        bucket[i].cards.insert(card);
                        break;
                    }
                    match self.card_chain.get(cur) {
                        Ok(parent) => cur = parent.parent(),
                        Err(_) => break,
                    }
                }
            }
        }
        (primary, low_priority, faithful)
    }

    /// The box fallback, for the units outside `faithful`: the nearest drawn pick box of a
    /// candidate in each priority bucket `(primary, low_priority)`. A bone pile lands here: its
    /// corpse model has no skeleton, so only this box test can pick it. `dir` is normalized, so
    /// the distance is a world distance like a posed hit's.
    fn box_hits(
        &self,
        state: &TargetHoverState,
        faithful: &HashSet<Entity>,
        origin: Vec3,
        dir: Vec3,
        len: f32,
    ) -> (Option<BoxHit>, Option<BoxHit>) {
        let mut best_primary: Option<(f32, Entity)> = None;
        let mut best_low: Option<(f32, Entity)> = None;
        for (part, child_of, aabb, gt, mat_anim) in &self.boxes {
            // Not drawn or zero animated alpha: not clickable (`0x81daf0`).
            if !self.shown.drawn(part) || mat_anim.is_some_and(|m| m.current <= 0.0) {
                continue;
            }
            let parent = child_of.parent();
            if faithful.contains(&parent) {
                continue; // posed-mesh-tested
            }
            let Ok((_, parent_net)) = self.kinds.get(parent) else {
                continue;
            };
            let root = self.roots.get(parent).ok();
            // Out of the world frame's model list (`0x4f8da9`-`0x4f8e32`): no box pick either.
            if root
                .as_ref()
                .is_some_and(|root| root.8.is_some_and(|h| h.hidden))
            {
                continue;
            }
            let is_self = root.as_ref().is_some_and(|root| root.1);
            let root_gt = root.map(|r| r.2).unwrap_or(gt);
            let store = root.and_then(|root| root.4);
            if !state.is_candidate(parent, parent_net.kind, is_self, store) {
                continue;
            }
            // If the unrigged model carries sequence bounds, enforce `0x81cff0` here too.
            if let Ok((anims, drv, tr, idle)) = self.model_bounds.get(parent) {
                let seq_bounds = anims
                    .and_then(|a| {
                        drv.and_then(|d| d.active_anim())
                            .and_then(|id| a.find(id))
                            .or_else(|| playing_clip(a, tr))
                    })
                    .map(|c| (c.bounds_center, c.bounds_radius))
                    .or_else(|| idle.map(|b| (b.center, b.radius)));
                if let Some((center, radius)) = seq_bounds {
                    if radius.abs() < UNBOUNDED_RADIUS
                        || !sphere_on_segment(
                            root_gt.transform_point(center),
                            radius * root_gt.scale().max_element(),
                            origin,
                            dir,
                            len,
                        )
                    {
                        continue;
                    }
                }
            }
            if let Some(t) = ray_mesh_bounds(origin, dir, aabb, gt) {
                let is_low = matches!(parent_net.kind, EntityKind::Unit | EntityKind::Player)
                    && state.is_low_priority_unit(parent_net.kind, store, root_gt.translation());
                let slot = if is_low {
                    &mut best_low
                } else {
                    &mut best_primary
                };
                if slot.is_none_or(|(bt, _)| t < bt) {
                    *slot = Some((t, parent));
                }
            }
        }
        (best_primary, best_low)
    }

    /// The unit highlight/selectable test (`0x71a390`), used by the mouse-focus frame leg
    /// (`0x4f8274`).
    fn selectable(&self, entity: Entity, (me, pet): (Option<u64>, Option<u64>)) -> bool {
        let store = self.roots.get(entity).ok().and_then(|r| r.4);
        super::relations::is_selectable(store, me, pet)
    }
}

/// The picker's state as one [`SystemParam`] (the picker is at Bevy's 16-param limit): the
/// GameObject pick-set cache grouped by net entity and the stream edges that rebuild it, the
/// per-frame reusable pass buffers, the held pick and the probe's report.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct GoPickSet<'w, 's> {
    added: Query<'w, 's, (), Added<GoPickPart>>,
    removed: RemovedComponents<'w, 's, GoPickPart>,
    /// Non-transport GameObject pick parts grouped by net entity, rebuilt only on stream edges.
    groups: Local<'s, Vec<(Entity, Vec<Entity>)>>,
    /// Reusable per-frame part set for GameObjects that passed type, highlight and sphere gates.
    pass_set: Local<'s, bevy::platform::collections::HashSet<Entity>>,
    /// Reusable per-frame set of GameObject net entities whose authored sphere touched the segment.
    sphered: Local<'s, bevy::platform::collections::HashSet<Entity>>,
    /// Last frame's pick by net entity, of any type, which outranks everything in pass 2.
    last_pick: Local<'s, Option<Entity>>,
    /// Every billboard card, for [`net_entity_of`]'s first hop.
    cards: Query<'w, 's, &'static BillboardCard>,
    /// The headless probe's census cadence and say-once report ([`super::hover_probe`]), idle in
    /// a player run.
    frame: Local<'s, u64>,
    report: Local<'s, super::hover_probe::ProbeReport>,
}

/// The most `ChildOf` hops [`net_entity_of`] climbs: a malformed-data guard, as real joint chains
/// are single digits deep.
const NET_WALK_HOPS: usize = 64;

/// The sphere test's zero-radius cutoff (`0x81cff0`), 2⁻²² yards.
const UNBOUNDED_RADIUS: f32 = 2.384_185_8e-7;

/// The sphere test's segment tie (`0x81cff0`): whether a bounds sphere touches the segment of `len`
/// yards from `origin` along `dir`. A centre behind the origin is measured from the origin, so a
/// model we stand inside stays in, and one past the end from the end.
fn sphere_on_segment(centre: Vec3, radius: f32, origin: Vec3, dir: Vec3, len: f32) -> bool {
    let along = (centre - origin).dot(dir).clamp(0.0, len.max(0.0));
    (centre - origin - dir * along).length_squared() <= radius * radius
}

/// The sequence a model's clock is playing: bone 0's current clip, else the loader-idle seed,
/// which is all a stateless one ever plays.
fn playing_clip<'a>(
    anims: &'a ModelAnimations,
    player: Option<&benilla_world::rig_anim::AnimPlayer>,
) -> Option<&'a benilla_assets::AnimClip> {
    match player.and_then(|p| p.root()).and_then(|s| s.current.clip) {
        Some(clip) => anims.clip(clip),
        None => anims.idle_clip(),
    }
}

/// A picked GameObject part's net entity, the one carrying its `Guid`. A mesh part is its child; a
/// billboard card is a world root linked by [`BillboardCard::follows`] (a joint on a rigged host,
/// else the mirror anchor), and the climb goes on from there. The reference's narrow phase walks
/// the one model's batches, billboards included, so a card hit is a GameObject hit.
fn net_entity_of(
    e: Entity,
    cards: &Query<&BillboardCard>,
    guids: &Query<&Guid>,
    child_of: &Query<&ChildOf>,
) -> Entity {
    let mut cur = cards
        .get(e)
        .ok()
        .and_then(BillboardCard::follows)
        .unwrap_or(e);
    for _ in 0..NET_WALK_HOPS {
        if guids.contains(cur) {
            return cur;
        }
        let Ok(parent) = child_of.get(cur) else { break };
        cur = parent.parent();
    }
    cur
}

/// What the GameObject gates read beside the object's store: the template cache (GENERIC's
/// eligibility is its `data[1]`), the faction catalog and the trap arm's inputs.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct GoGateInputs<'w, 's> {
    pub(crate) templates: Res<'w, crate::go_templates::GameObjectTemplates>,
    factions: Option<Res<'w, super::ring::Factions>>,
    reputations: Option<Res<'w, crate::net::Reputations>>,
    pub(crate) destructibles: Option<Res<'w, crate::entities::destructible::Destructibles>>,
    locks: Option<Res<'w, crate::go_templates::Locks>>,
    objects: crate::net::Objects<'w, 's>,
    self_guid: Option<Res<'w, crate::net::SelfGuid>>,
    group: Option<Res<'w, crate::ui_party::GroupState>>,
}

impl GoGateInputs<'_, '_> {
    /// The reaction of the GameObject whose fields are `store` (`0x70edd0`).
    fn reaction(&self, store: &ObjectStore, self_store: Option<&ObjectStore>) -> u8 {
        let empty = crate::net::Reputations::default();
        let creator = store.0.gameobject_created_by();
        super::ring::gameobject_reaction(
            self.factions.as_deref(),
            self.reputations.as_deref().unwrap_or(&empty),
            super::party_of(self.group.as_deref()),
            creator.and_then(|g| self.objects.store(g)),
            store.0.gameobject_faction(),
            self_store,
        )
    }

    /// The use check's inputs beyond the descriptor of the GameObject `guid`, whose fields are
    /// `store`.
    fn overrides(
        &self,
        store: &ObjectStore,
        guid: Option<u64>,
        self_store: Option<&ObjectStore>,
    ) -> crate::target::cursor_mode::GoOverrides {
        let traps = super::trap::TrapViewer {
            locks: self.locks.as_deref().map(|l| &l.0),
            me: self_store.map(|s| &s.0),
            self_guid: self.self_guid.as_deref().and_then(|g| g.0),
            group: self.group.as_deref(),
        };
        let template = guid.and_then(|g| self.templates.get(g));
        crate::target::cursor_mode::GoOverrides {
            channel_owned: crate::target::cursor_mode::fishing_channel_owned(self_store, guid),
            trap_open: traps.trap_open(&store.0, template.map_or(0, |t| t.lock_id), |g| {
                self.objects.object(g)
            }),
            creator_refused: crate::target::cursor_mode::creator_only_refuses(
                template, store, self_store,
            ),
        }
    }
}

/// Sequence bounds and world transform of a GameObject net entity, animated or static.
type GoClocks<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static ModelAnimations>,
        Option<&'static benilla_world::rig_anim::AnimPlayer>,
        Option<&'static crate::entities::IdleSeqBounds>,
        &'static GlobalTransform,
    ),
>;

/// The GameObjects of the pick as one [`SystemParam`] (the picker is at Bevy's 16-param limit).
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct HitObjects<'w, 's> {
    go_parts: Query<'w, 's, Entity, With<GoPickPart>>,
    child_of: Query<'w, 's, &'static ChildOf>,
    guids: Query<'w, 's, &'static Guid>,
    stores: Query<'w, 's, &'static ObjectStore>,
    gate: GoGateInputs<'w, 's>,
    parts: PickParts<'w, 's>,
    /// Sequence bounds and world transform of a GameObject net entity, animated or static.
    clocks: GoClocks<'w, 's>,
    /// Client-stored `GAMEOBJECT_STATE` (`+0x204`), for the lock action gate (`0x70ef90`).
    go_anims: Query<'w, 's, &'static crate::go_anim::GoAnim>,
    /// Animated batch alpha (`0x81daf0`), checked per GameObject part.
    mat_anims: Query<'w, 's, &'static benilla_world::doodad_anim::MatAnim>,
}

/// What the object pick resolved to: a unit, player or corpse by its net entity, or a GameObject
/// by the part the ray hit.
#[derive(Clone, Copy)]
enum Pick {
    Unit(Entity),
    Object(Entity),
}

/// The object under the cursor, as the reference's one object pick finds it (`0x4f9550`): units,
/// players, corpses and GameObjects in one hit list, resolved together (`0x81df10`), published
/// into [`Hovered`] or [`HoveredObject`] by the winner's type, so at most one of the two is set.
///
/// The focused nameplate's unit, the layer update's kind-2 hit, comes first and has no world pick
/// behind it (`0x4fa0ff`-`0x4fa11d`). The segment ends at the world hit ([`PickOcclusion`],
/// `0x4f9930`). Admission (`0x4f96c4`-`0x4f96e0`) runs each object's type filter (`0x4f7530`) and
/// highlight test (vtable `+0xa4`: `0x71a390`, `0x706590`, `0x70f580`, bypassed under `0x801b10`),
/// holding back low-priority units (`0x7207e0`) for a second resolve run only when the first finds
/// nothing. Each model's playing sequence sphere (`0x81cff0`) filters it against the segment; one
/// with radius under 2⁻²² is dropped. Pass 1: the ray against the exact geometry, nearest wins,
/// capped by the segment's end. Pass 2, when pass 1 hit nothing: every vertex pushed 1 model unit
/// along its normal, won by last frame's pick (`0x4f6400`), else the higher group (`0x4f6270`:
/// living unit 3, lootable dead unit or corpse 2, usable GameObject 1, else 0), else the nearer.
/// Inert while mouse-looking or over the UI.
#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
pub(super) fn update_hover(
    camera: Query<(&Camera, &Projection, &GlobalTransform), With<WorldCamera>>,
    window: Query<&Window, With<PrimaryWindow>>,
    world_rect: Res<WorldViewRect>,
    // The world frame's relative-mode bit the track tests first (`0x4f8196`).
    relative: Res<super::WorldFrameRelative>,
    pointer_over_ui: Res<PointerOverUi>,
    occlusion: Res<PickOcclusion>,
    // The focused plate's unit, as this pass's focus pick left it.
    plate_hover: Res<crate::vplates::PlateHover>,
    mut hovered: ResMut<Hovered>,
    mut hovered_object: ResMut<HoveredObject>,
    mesh_assets: Res<Assets<Mesh>>,
    pose: PickPose,
    // Our own body joins the pick only while a targeting word takes it.
    target_state: TargetHoverState,
    units: HitUnits,
    objects: HitObjects,
    mut cache: GoPickSet,
) {
    *cache.frame = cache.frame.wrapping_add(1);
    let added_parts = &cache.added;
    let removed_parts = &mut cache.removed;
    let go_groups = &mut *cache.groups;
    let go_pass_set = &mut *cache.pass_set;
    let go_sphered = &mut *cache.sphered;
    let last_pick = &mut *cache.last_pick;
    let cards = &cache.cards;
    let resolve_net = |e: Entity| net_entity_of(e, cards, &objects.guids, &objects.child_of);
    // The GameObject pick groups, rebuilt only on GameObject-part stream edges (a type id never
    // changes after create). Maintained before any early return: an `Added` edge shows only on its
    // own frame, so a rebuild behind the cursor gates would drop parts streamed in while the
    // pointer sat on UI. A part despawned between edges misses at the caster.
    //
    // Transports (TRANSPORT 11, MAP_OBJECT 14, MO_TRANSPORT 15) never join: the reference's model
    // resolver gives them no pick geometry and their interaction predicates are constant false, so
    // a ship's hull never swallows the pick of an NPC on deck.
    if removed_parts.read().next().is_some() || !added_parts.is_empty() {
        go_groups.clear();
        let mut by_net: bevy::platform::collections::HashMap<Entity, usize> = default();
        for part in &objects.go_parts {
            let net = resolve_net(part);
            if objects
                .stores
                .get(net)
                .is_ok_and(|s| matches!(s.0.gameobject_type_id(), 11 | 14 | 15))
            {
                continue;
            }
            match by_net.get(&net) {
                Some(&idx) => go_groups[idx].1.push(part),
                None => {
                    by_net.insert(net, go_groups.len());
                    go_groups.push((net, vec![part]));
                }
            }
        }
    }
    hovered.target = None;
    hovered.guid = None;
    hovered.corpse = None;
    hovered.corpse_guid = None;
    hovered.distance = f32::MAX;
    hovered_object.target = None;
    hovered_object.guid = None;
    hovered_object.distance = f32::MAX;

    // The aim: the OS pointer, else the probe's for a cursorless window, as the world trace
    // published it this frame, so the segment's end and the pick share one ray.
    let view = camera.single().ok().zip(window.single().ok());
    let probing = super::hover_probe::armed();
    let probe_aim = probing.then(super::hover_probe::now).flatten();

    // The focused plate's unit is the hit, ungraded, with no world pick behind it (`0x4fa0ff`).
    // Relative mode tracks nothing (`0x4f8196`).
    if !relative.0 {
        if let Some(entity) = plate_hover.0 {
            hovered.target = Some(entity);
            hovered.guid = units.kinds.get(entity).ok().map(|(g, _)| g.0);
            hovered.distance = 0.0;
            *last_pick = Some(entity);
            return;
        }
    }
    // The mouse focus's unit (`0x4fa21d` -> `0x4fa293`): a hit at distance 0 with no world pick
    // behind it, tracked while its object is there (`0x4f824f`) and passes its highlight test
    // (`0x4f8274`, a unit's `0x71a390`; `0x4f8299`), else nothing is (`0x4f8363`, `0x4f836f`).
    // While a spell awaits its click the guid is tracked untested (`0x4f81f0`, `0x4f8211`).
    // Relative mode tracks nothing (`0x4f8196`).
    if !relative.0 {
        if let Some(hit) = units.focus.as_deref().and_then(|f| f.0) {
            let targeting = target_state.units.targeting();
            let object = hit.and_then(|guid| {
                let entity = *units.index.as_deref()?.0.get(&guid)?;
                (units.kinds.contains(entity)
                    && (targeting || units.selectable(entity, target_state.selector())))
                .then_some((entity, guid))
            });
            if let Some((entity, guid)) = object {
                hovered.target = Some(entity);
                hovered.guid = Some(guid);
                hovered.distance = 0.0;
            }
            *last_pick = object.map(|(entity, _)| entity);
            return;
        }
    }
    // The held pick drops the moment the pointer is not ours.
    if relative.0 || pointer_over_ui.0 {
        *last_pick = None;
        return;
    }
    let Some(((camera, lens, cam_tf), window)) = view else {
        return;
    };
    let Some(rect) = world_rect.on(camera) else {
        return;
    };
    // The lens set again for the pick (`0x5fe880` at `0x4f9e76`), to the world frame's rect.
    let camera = &pick_camera(camera, lens, &rect);
    let Some(cursor) = window.cursor_position().or(probe_aim) else {
        return;
    };
    let Some(ray) = rect.ray(camera, cam_tf, cursor) else {
        // Off the world's rect (`0x4f9ec8`): no hit, and none held.
        *last_pick = None;
        return;
    };
    let (origin, dir) = (ray.origin, *ray.direction);
    // The segment's end: a hit past the world hit is no hit, and one at it is.
    let reaches = |t: f32| t <= occlusion.distance;
    let self_store = target_state.self_store();
    let allows_terrain = target_state.units.allows_terrain();

    // ── The hit list: units, players and corpses (split into primary and low-priority) ──
    let (primary_units, low_units, faithful) =
        units.candidates(&target_state, &pose, origin, dir, occlusion.distance);
    let (primary_box, low_box) =
        units.box_hits(&target_state, &faithful, origin, dir, occlusion.distance);

    // ── The hit list: GameObjects (`0x4f96c4`-`0x4f96e0` + `0x81cff0`) ──
    // A GameObject's highlight test (`0x70f580`, vtable `+0xa4`): its type handler's highlight
    // predicate (`mouseover_eligible`), plus property `0x14` (required quest in the active
    // player's 25-slot quest log). A store not yet streamed is admitted.
    let go_can_highlight = |net: Entity| {
        let Ok(store) = objects.stores.get(net) else {
            return true;
        };
        let guid = objects.guids.get(net).ok().map(|g| g.0);
        let tmpl = guid.and_then(|g| objects.gate.templates.get(g));
        if !crate::target::cursor_mode::mouseover_eligible(
            store.0.gameobject_type_id(),
            store.0.gameobject_flags(),
            store.0.gameobject_dynamic_flags(),
            tmpl.map(|t| t.mouseover_column(objects.gate.destructibles.as_deref())),
            Some(objects.gate.reaction(store, self_store)),
            objects.gate.overrides(store, guid, self_store),
        ) {
            return false;
        }
        if let Some(quest_id) = tmpl.map(|t| t.quest_id).filter(|&q| q != 0) {
            return self_store.is_some_and(|me| me.0.player_quest_ids().contains(&quest_id));
        }
        true
    };

    go_pass_set.clear();
    go_sphered.clear();
    if target_state.units.admits_objects() {
        for (net, parts) in go_groups.iter() {
            if target_state.units.targeting() {
                let store = objects.stores.get(*net).ok();
                let guid = objects.guids.get(*net).ok().map(|g| g.0);
                let lock_id = guid
                    .and_then(|g| objects.gate.templates.get(g))
                    .map(|t| t.lock_id);
                let go_state = objects
                    .go_anims
                    .get(*net)
                    .ok()
                    .and_then(crate::go_anim::GoAnim::state)
                    .or_else(|| store.and_then(|s| s.0.gameobject_state()))
                    .unwrap_or(1);
                let flag_locked =
                    store.is_some_and(|s| s.0.gameobject_flags() & super::GO_FLAG_LOCKED != 0);
                if !target_state.units.admits_object(
                    lock_id,
                    go_state,
                    flag_locked,
                    objects.gate.locks.as_deref(),
                    target_state.spells.as_deref(),
                ) {
                    continue;
                }
            }
            if !allows_terrain && !go_can_highlight(*net) {
                continue;
            }
            // The sphere test (`0x81cff0`): read the playing sequence from `ModelAnimations`, else
            // `IdleSeqBounds` for static M2s without `ModelAnimations`. Radius under 2⁻²² or a
            // sphere missing the segment drops the GameObject before either geometry pass.
            if let Ok((anims, tr, idle, gt)) = objects.clocks.get(*net) {
                let seq_bounds = anims
                    .and_then(|a| playing_clip(a, tr))
                    .map(|c| (c.bounds_center, c.bounds_radius))
                    .or_else(|| idle.map(|b| (b.center, b.radius)));
                if let Some((center, radius)) = seq_bounds {
                    if radius.abs() < UNBOUNDED_RADIUS
                        || !sphere_on_segment(
                            gt.transform_point(center),
                            radius * gt.scale().max_element(),
                            origin,
                            dir,
                            occlusion.distance,
                        )
                    {
                        continue;
                    }
                    go_sphered.insert(*net);
                }
            }
            for &part in parts {
                if objects
                    .mat_anims
                    .get(part)
                    .ok()
                    .is_none_or(|m| m.current > 0.0)
                {
                    go_pass_set.insert(part);
                }
            }
        }
    }

    // The probe's census, once a second: where the pickable GameObjects are on screen, so a
    // headless miss tells a pick fault from a camera looking elsewhere.
    if probing && (*cache.frame).is_multiple_of(60) {
        let total_parts: usize = go_groups.iter().map(|(_, p)| p.len()).sum();
        let rows: Vec<String> = go_groups
            .iter()
            .filter_map(|&(net, ref parts)| {
                let part = *parts.first()?;
                let (_, gt, vis, ..) = objects.parts.get(part).ok()?;
                let world = gt.translation();
                let screen = rect.project(camera, cam_tf, world);
                Some(format!(
                    "{net:?}{} → {}",
                    if vis.get() { "" } else { " (unseen)" },
                    screen.map_or_else(
                        || "off-camera".to_string(),
                        |p| format!("{:.0},{:.0}", p.x, p.y)
                    ),
                ))
            })
            .take(8)
            .collect();
        info!(
            "hover probe census: window {:.0}x{:.0}, {} pickable — {}",
            window.width(),
            window.height(),
            total_parts,
            rows.join(" · ")
        );
    }

    // ── Resolve 1 (`0x4f9740`): normal-priority units, corpses and GameObjects ──
    let resolve_units = |unit_list: &[UnitCandidate],
                         box_hit: Option<(f32, Entity)>,
                         with_objects: bool|
     -> Option<(f32, Pick)> {
        // Pass 1: the exact geometry, the nearest hit of any type inside the segment wins.
        let mut best: Option<(f32, Pick)> = None;
        let mut offer = |t: f32, pick: Pick| {
            if reaches(t) && best.is_none_or(|(bt, _)| t < bt) {
                best = Some((t, pick));
            }
        };
        for c in unit_list {
            for id in &c.meshes {
                if let Some(t) = ray_posed_mesh(&mesh_assets, *id, &c.palette, origin, dir, false) {
                    offer(t, Pick::Unit(c.unit));
                }
            }
            if !c.cards.is_empty() {
                if let Some((_, hit)) =
                    benilla_world::interact::cast_pick_ray(ray, &c.cards, &objects.parts, false)
                        .first()
                {
                    offer(hit.distance, Pick::Unit(c.unit));
                }
            }
        }
        if let Some((t, unit)) = box_hit {
            offer(t, Pick::Unit(unit));
        }
        if with_objects && !go_pass_set.is_empty() {
            if let Some(&(part, ref hit)) =
                benilla_world::interact::cast_pick_ray(ray, &*go_pass_set, &objects.parts, false)
                    .first()
            {
                offer(hit.distance, Pick::Object(part));
            }
        }
        if best.is_some() {
            return best;
        }
        // Pass 2, when nothing hit exactly: the halo, won by last frame's pick (`0x4f6400`), else
        // the group ladder (`0x4f6270`), else distance.
        let mut halo: Option<(f32, u32, Pick)> = None;
        // `on_segment`: the candidate's sphere touched the segment (`0x81cff0`), which admits its
        // halo hit past the world hit too (`0x81d510`). Deviation: a candidate with no authored
        // sequence sphere (e.g. a WMO GameObject or a box fallback) keeps the segment's end as a
        // cap on the hit itself.
        let mut offer_halo = |t: f32, on_segment: bool, net: Entity, group: u32, pick: Pick| {
            if !on_segment && !reaches(t) {
                return;
            }
            let group = if *last_pick == Some(net) {
                u32::MAX
            } else {
                group
            };
            if halo.is_none_or(|(bt, bg, _)| group > bg || (group == bg && t < bt)) {
                halo = Some((t, group, pick));
            }
        };
        for c in unit_list {
            let carded = (!c.cards.is_empty())
                .then(|| {
                    benilla_world::interact::cast_pick_ray_inflated(ray, &c.cards, &objects.parts)
                        .into_iter()
                        .map(|(_, hit)| hit.distance)
                        .min_by(f32::total_cmp)
                })
                .flatten();
            let hit = c
                .meshes
                .iter()
                .filter_map(|id| ray_posed_mesh(&mesh_assets, *id, &c.palette, origin, dir, true))
                .chain(carded)
                .min_by(f32::total_cmp);
            if let Some(t) = hit {
                offer_halo(t, c.sphered, c.unit, c.group, Pick::Unit(c.unit));
            }
        }
        if with_objects && !go_pass_set.is_empty() {
            for (part, hit) in
                benilla_world::interact::cast_pick_ray_inflated(ray, &*go_pass_set, &objects.parts)
            {
                let net = resolve_net(part);
                // Usable (`0x70ba00`) 1, else 0. A store not yet streamed reads usable.
                let group = objects.stores.get(net).map_or(1, |s| {
                    let reaction = Some(objects.gate.reaction(s, self_store));
                    let go_guid = objects.guids.get(net).ok().map(|g| g.0);
                    let overrides = objects.gate.overrides(s, go_guid, self_store);
                    u32::from(crate::target::cursor_mode::go_highlightable(
                        s, reaction, overrides,
                    ))
                });
                offer_halo(
                    hit.distance,
                    reaches(hit.distance) || go_sphered.contains(&net),
                    net,
                    group,
                    Pick::Object(part),
                );
            }
        }
        halo.map(|(t, _, pick)| (t, pick))
    };

    // ── Resolve 1, then Resolve 2 for held-back low-priority units (`0x4f9749`-`0x4f97d8`) ──
    let best = resolve_units(&primary_units, primary_box, true).or_else(|| {
        if low_units.is_empty() && low_box.is_none() {
            None
        } else {
            resolve_units(&low_units, low_box, false)
        }
    });

    *last_pick = best.map(|(_, pick)| match pick {
        Pick::Unit(unit) => unit,
        Pick::Object(part) => resolve_net(part),
    });
    // Switch on type at the end, as the reference does (`0x4f82a6`).
    let (distance, part) = match best {
        Some((t, Pick::Object(part))) => (t, part),
        Some((t, Pick::Unit(entity))) => {
            let kind = units.kinds.get(entity).ok();
            if kind.is_some_and(|(_, net)| net.kind == EntityKind::Corpse) {
                hovered.corpse = Some(entity);
                hovered.corpse_guid = kind.map(|(guid, _)| guid.0);
            } else {
                hovered.target = Some(entity);
                hovered.guid = kind.map(|(guid, _)| guid.0);
            }
            hovered.distance = t;
            if probing {
                cache.report.say(format!(
                    "guid {:#x} at {t:.1} yd — a {}, published (occlusion {:.1})",
                    kind.map_or(0, |(guid, _)| guid.0),
                    if hovered.corpse.is_some() {
                        "corpse"
                    } else {
                        "unit"
                    },
                    occlusion.distance,
                ));
            }
            return;
        }
        None => {
            if probing {
                cache.report.say(format!(
                    "aim {cursor:?} — no hit (pickable GameObjects {})",
                    go_pass_set.len()
                ));
            }
            return;
        }
    };
    let net_entity = resolve_net(part);
    let Ok(guid) = objects.guids.get(net_entity) else {
        return;
    };
    if probing {
        if let Ok(store) = objects.stores.get(net_entity) {
            let tmpl = objects.gate.templates.get(guid.0);
            cache.report.say(format!(
                "guid {:#x} type {} at {distance:.1} yd — hover ✓, published (tmpl {:?}, highlight \
                 {:?}, occlusion {:.1})",
                guid.0,
                store.0.gameobject_type_id(),
                tmpl.map(|t| t.name.as_str()),
                tmpl.map(|t| t.mouseover_column(objects.gate.destructibles.as_deref())),
                occlusion.distance,
            ));
            // `lock` holds only an object past the highlight gate, the hit kept in the part's
            // frame so the aim survives the camera and the object moving.
            if super::hover_probe::locks() {
                if let Ok((_, gt, ..)) = objects.parts.get(part) {
                    super::hover_probe::hold(part, gt, ray.origin + *ray.direction * distance);
                }
            }
        }
    }
    hovered_object.target = Some(net_entity);
    hovered_object.guid = Some(guid.0);
    hovered_object.distance = distance;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spell::targeting::corpse_fixture as fx;
    use bevy::ecs::system::RunSystemOnce;

    /// The ground leg stops on a GameObject hull above the terrain, and a zeppelin's hull gives its
    /// guid and the point in its frame (`0x4f9b5c`, `0x4f9d19`); a plain hull names no guid, and
    /// with no location wanted the trace is the world's alone.
    #[test]
    fn the_ground_leg_stops_on_a_hull_above_the_terrain() {
        use avian3d::prelude::{Collider, RigidBody};
        #[derive(Resource)]
        struct Aim(bool);
        #[derive(Resource, Default)]
        struct Out(PickOcclusion);
        fn trace(
            aim: Res<Aim>,
            spatial: avian3d::prelude::SpatialQuery,
            occluders: Query<(), With<PickOccluder>>,
            doodads: DoodadOccluders,
            parents: Query<&ChildOf>,
            objects: PickObjects,
            mut out: ResMut<Out>,
        ) {
            let ray = Ray3d::new(Vec3::new(1.0, 50.0, 2.0), Dir3::NEG_Y);
            out.0 = trace_occlusion(
                ray, &spatial, &occluders, &doodads, aim.0, &parents, &objects,
            );
        }
        const ZEPPELIN: u64 = 0x1FC0_0000_0000_0010;
        let run = |wants_location: bool, guid: u64, transport: bool| {
            let mut app = App::new();
            app.add_plugins((
                MinimalPlugins,
                bevy::transform::TransformPlugin,
                bevy::asset::AssetPlugin::default(),
                avian3d::prelude::PhysicsPlugins::new(bevy::app::PostUpdate),
            ));
            app.init_asset::<Mesh>();
            app.finish();
            app.cleanup();
            app.insert_resource(Aim(wants_location))
                .init_resource::<Out>()
                .add_systems(Update, trace);
            // The terrain, a world occluder at y 0.
            app.world_mut().spawn((
                PickOccluder,
                RigidBody::Static,
                Collider::cuboid(40.0, 1.0, 40.0),
                Transform::from_xyz(0.0, -0.5, 0.0),
            ));
            // A deck turned a quarter, its hull a child collider 10 above the terrain.
            let deck = Transform::from_xyz(0.0, 10.0, 0.0)
                .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
            let mut object = app.world_mut().spawn((
                Guid(guid),
                NetEntity {
                    kind: EntityKind::GameObject,
                    display_id: None,
                    scale: 1.0,
                },
                deck,
                RigidBody::Kinematic,
            ));
            if transport {
                object.insert(crate::transport::Transport::parked());
            }
            let object = object.id();
            app.world_mut().spawn((
                Collider::cuboid(8.0, 1.0, 8.0),
                Transform::from_xyz(0.0, -0.5, 0.0),
                ChildOf(object),
            ));
            for _ in 0..3 {
                app.update();
            }
            (app.world().resource::<Out>().0, deck)
        };
        let (on_deck, deck) = run(true, ZEPPELIN, true);
        assert_eq!(
            on_deck.point,
            Some(Vec3::new(1.0, 0.0, 2.0)),
            "the world hit"
        );
        let ground = on_deck
            .object_ground
            .expect("the hull stops the ground leg");
        assert!(ground.point.distance(Vec3::new(1.0, 10.0, 2.0)) < 1e-3);
        let (guid, local) = ground.deck.expect("a zeppelin names itself");
        assert_eq!(guid, ZEPPELIN);
        let want = deck.rotation.inverse() * (ground.point - deck.translation);
        assert!(local.distance(want) < 1e-3, "{local} vs {want}");
        assert!(
            on_deck.ground_point().unwrap().distance(ground.point) < 1e-3,
            "the reticle rides the deck"
        );
        let (plain, _) = run(true, 0xF110_0000_0000_0020, false);
        assert_eq!(
            plain.object_ground.and_then(|g| g.deck),
            None,
            "no guid for a plain hull"
        );
        assert!(
            plain.object_ground.is_some(),
            "a plain hull still stops the ground leg"
        );
        let (hover, _) = run(false, ZEPPELIN, true);
        assert_eq!(hover.object_ground, None, "the world leg passes the hull");
        assert_eq!(hover.point, Some(Vec3::new(1.0, 0.0, 2.0)));
    }

    /// The pick's sphere gate reads the sequence the clock plays: a state GameObject's armed bone-0
    /// clip (the mirror settled on its unbounded Opened), else the loader-idle seed.
    #[test]
    fn the_playing_clip_is_the_main_transition_else_the_idle() {
        use benilla_assets::AnimClip;
        use benilla_world::rig_anim::{AnimClock, AnimPlayer, ArmParams};

        let clip = |anim_id: u16, seq_index: usize, bounds_radius: f32| AnimClip {
            anim_id,
            seq_index,
            looping: true,
            duration: 1.0,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: Vec::new().into(),
            frequency: 0,
            replay: (0, 0),
            poses_bones: false,
            outgoing_clamps: false,
        };
        let anims = ModelAnimations {
            clips: vec![clip(0, 0, 32.6), clip(148, 1, 32.6), clip(149, 2, 0.0)],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        };
        assert_eq!(playing_clip(&anims, None).map(|c| c.anim_id), Some(0));

        let mut player = AnimPlayer::default();
        player.arm_bone(
            0,
            2,
            &anims.clips[2],
            ArmParams::default(),
            &AnimClock::at(0),
        );
        let opened = playing_clip(&anims, Some(&player)).expect("a playing clip");
        assert_eq!(opened.anim_id, 149);
        assert!(
            opened.bounds_radius.abs() < UNBOUNDED_RADIUS,
            "Opened leaves the pick"
        );

        player.arm_bone(
            0,
            1,
            &anims.clips[1],
            ArmParams::default(),
            &AnimClock::at(0),
        );
        let opening = playing_clip(&anims, Some(&player)).expect("a playing clip");
        assert_eq!(opening.anim_id, 148);
        assert!(
            opening.bounds_radius >= UNBOUNDED_RADIUS,
            "Open still picks"
        );
    }

    fn card(bone: u16, owner: Entity) -> BillboardCard {
        let info = benilla_assets::BillboardInfo {
            pivot: Vec3::ZERO,
            bone,
            kind: benilla_formats::BillboardKind::LockZ,
            scale_anim: None,
            seq_translations: vec![],
        };
        BillboardCard::following(&info, owner)
    }

    /// Both card shapes `spawn_billboard_part` makes: following the mirror anchor (a rigless host)
    /// and following a nested joint (a rigged one).
    #[test]
    fn a_billboard_cards_hit_resolves_to_its_gameobject() {
        let mut world = World::new();
        let net = world.spawn(Guid(0xdead_beef)).id();
        // An ordinary mesh part, a direct child.
        let mesh_part = world.spawn(ChildOf(net)).id();
        // The rigless shape: the card follows the mirror anchor under the net entity.
        let anchor = world.spawn(ChildOf(net)).id();
        let anchor_card = world.spawn(card(0, anchor)).id();
        // The rigged shape: net → model root → root-bone joint → child joint, card on the deepest.
        let root = world.spawn(ChildOf(net)).id();
        let joint0 = world.spawn(ChildOf(root)).id();
        let joint1 = world.spawn(ChildOf(joint0)).id();
        let joint_card = world.spawn(card(1, joint1)).id();
        // A card whose owner is gone (despawned mid-frame) must not climb into someone else's tree.
        let orphan_card = world
            .spawn(card(2, Entity::from_raw_u32(9999).unwrap()))
            .id();

        let resolved = world
            .run_system_once(
                move |cards: Query<&BillboardCard>,
                      guids: Query<&Guid>,
                      child_of: Query<&ChildOf>|
                      -> Vec<Entity> {
                    [mesh_part, anchor_card, joint_card, orphan_card, net]
                        .into_iter()
                        .map(|e| net_entity_of(e, &cards, &guids, &child_of))
                        .collect()
                },
            )
            .unwrap();

        assert_eq!(
            resolved[0], net,
            "mesh part: the one-hop case still resolves"
        );
        assert_eq!(
            resolved[1], net,
            "anchor-following card: the world root hops through `follows()`, not `ChildOf`"
        );
        assert_eq!(
            resolved[2], net,
            "joint-following card: the climb continues up the joint hierarchy, not one hop"
        );
        assert_ne!(
            resolved[3], net,
            "a card whose owner is gone resolves to nothing that carries a guid"
        );
        assert_eq!(resolved[4], net, "the net entity resolves to itself");
    }

    /// First person hides our own parts (`Visibility::Hidden`), and the posed pick drops them, as
    /// the render test refuses the active player then; anyone else's stay the root's call.
    #[test]
    fn our_hidden_parts_leave_the_posed_pick() {
        let mut world = World::new();
        let root = world.spawn_empty().id();
        let rig = world.spawn_empty().id();
        let part = |world: &mut World, drawn| {
            world
                .spawn((
                    ChildOf(root),
                    Mesh3d(Handle::default()),
                    benilla_world::rig_palette::RigPart(rig),
                    drawn,
                ))
                .id()
        };
        let shown = part(&mut world, Visibility::Inherited);
        part(&mut world, Visibility::Hidden);
        let count = move |is_self: bool| {
            move |kids: Query<&Children>,
                  parts: PosedParts,
                  shown: benilla_world::scene_draw::SceneShown| {
                posed_parts(kids.get(root).expect("the parts"), &parts, &shown, is_self).len()
            }
        };
        assert_eq!(world.run_system_once(count(false)).unwrap(), 2);
        assert_eq!(
            world.run_system_once(count(true)).unwrap(),
            1,
            "ours: only the drawn part"
        );
        world.entity_mut(shown).insert(Visibility::Hidden);
        assert_eq!(
            world.run_system_once(count(true)).unwrap(),
            0,
            "first person: nothing of ours to pick"
        );
    }

    /// The picker's inputs with a camera ten yards up the Z axis, looking down it through a
    /// 100-pixel square with the cursor at its centre, over whatever stands at the origin.
    fn pick_world() -> World {
        let mut world = World::new();
        pick_world_in(&mut world);
        world
    }

    /// [`pick_world`]'s inputs, in a world that already exists.
    fn pick_world_in(world: &mut World) {
        use bevy::camera::RenderTargetInfo;
        use bevy::window::WindowResolution;

        world.init_resource::<CameraControl>();
        world.init_resource::<crate::target::WorldFrameRelative>();
        world.init_resource::<PointerOverUi>();
        world.insert_resource(PickOcclusion {
            distance: f32::INFINITY,
            point: None,
            ..Default::default()
        });
        world.init_resource::<crate::vplates::PlateHover>();
        world.init_resource::<Hovered>();
        world.init_resource::<HoveredObject>();
        world.init_resource::<crate::go_templates::GameObjectTemplates>();
        world.init_resource::<crate::net::GuidIndex>();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<benilla_world::rig_palette::RigPalettes>();
        world.insert_resource(crate::net::SelfGuid(Some(1)));
        world.init_resource::<WorldViewRect>();
        world.init_resource::<crate::spell::PicksSelf>();
        world.init_resource::<crate::spell::CorpsePick>();
        world.init_resource::<crate::spell::targeting::UnitPick>();
        world.insert_resource(crate::net::Reputations::default());
        let mut camera = Camera::default();
        camera.computed.clip_from_view = Mat4::perspective_infinite_reverse_rh(1.0, 1.0, 0.1);
        camera.computed.target_info = Some(RenderTargetInfo {
            physical_size: UVec2::splat(100),
            scale_factor: 1.0,
        });
        world.spawn((
            camera,
            Projection::from(PerspectiveProjection {
                fov: 1.0,
                ..default()
            }),
            Transform::from_xyz(0.0, 0.0, 10.0),
            GlobalTransform::from_translation(Vec3::new(0.0, 0.0, 10.0)),
            WorldCamera,
        ));
        let mut window = Window {
            resolution: WindowResolution::new(100, 100),
            ..Default::default()
        };
        window.set_cursor_position(Some(Vec2::splat(50.0)));
        world.spawn((window, PrimaryWindow));
    }

    /// [`unit_pick_world`] in an app that composes rig palettes, for a unit with a posed mesh.
    fn skinned_app() -> App {
        use bevy::mesh::skinning::SkinnedMeshInverseBindposes;

        let mut app = App::new();
        app.init_resource::<Assets<SkinnedMeshInverseBindposes>>()
            .init_resource::<Time>()
            .init_resource::<Time<bevy::time::Real>>()
            .init_resource::<benilla_world::lighting::PropProbes>();
        benilla_world::rig_palette::plugin(&mut app);
        benilla_world::rig_anim::plugin(&mut app);
        pick_world_in(app.world_mut());
        let world = app.world_mut();
        world.insert_resource(fx::factions());
        world.init_resource::<crate::spell::SpellTargeting>();
        world.spawn((
            SelfPlayer,
            Guid(1),
            GlobalTransform::from_translation(Vec3::new(50.0, 0.0, 0.0)),
            fx::caster(1.5),
        ));
        app
    }

    /// One skinned unit whose root stands at `root` while its rig is drawn at `seat`, as
    /// [`crate::vehicle`] reseats a passenger: a one-bone body whose single triangle spans a yard
    /// around its model origin, its normals along +X so its halo is the triangle a yard that way,
    /// playing a sequence whose bounds sphere is a 1.5-yard ball there.
    fn skinned_unit(app: &mut App, root: Vec3, seat: Vec3) -> Entity {
        use benilla_assets::{
            AnimClip, ModelAnimations, ModelJoint, ModelSkeleton, ATTRIBUTE_WOW_JOINT_INDEX,
            ATTRIBUTE_WOW_JOINT_WEIGHT,
        };
        use bevy::asset::RenderAssetUsages;
        use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
        use bevy::mesh::{Indices, PrimitiveTopology};

        let world = app.world_mut();
        let skeleton = ModelSkeleton {
            joints: vec![ModelJoint {
                parent: -1,
                local_translation: Vec3::ZERO,
                billboard: None,
                parent_arm: None,
            }],
            ..Default::default()
        };
        let ibp = world
            .resource_mut::<Assets<SkinnedMeshInverseBindposes>>()
            .add(SkinnedMeshInverseBindposes::from(vec![Mat4::IDENTITY]));
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::all());
        mesh.insert_attribute(
            Mesh::ATTRIBUTE_POSITION,
            vec![[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]],
        );
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[1.0f32, 0.0, 0.0]; 3]);
        mesh.insert_attribute(
            ATTRIBUTE_WOW_JOINT_INDEX,
            bevy::mesh::VertexAttributeValues::Uint16x4(vec![[0; 4]; 3]),
        );
        mesh.insert_attribute(ATTRIBUTE_WOW_JOINT_WEIGHT, vec![[1.0f32, 0.0, 0.0, 0.0]; 3]);
        mesh.insert_indices(Indices::U16(vec![0, 1, 2]));
        let mesh = world.resource_mut::<Assets<Mesh>>().add(mesh);
        let sequence = AnimClip {
            anim_id: 0,
            seq_index: 0,
            looping: true,
            duration: 1.0,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 1.5,
            bounds_min: Vec3::splat(-1.0),
            bounds_max: Vec3::splat(1.0),
            events: Vec::new().into(),
            frequency: 0,
            replay: (0, 0),
            poses_bones: true,
            outgoing_clamps: false,
        };
        let anims = ModelAnimations {
            clips: vec![sequence],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        };

        // The seat the rig hangs from, apart from the unit's own frame.
        let anchor = world
            .spawn((Transform::from_translation(seat), Visibility::default()))
            .id();
        let unit = world
            .spawn((
                Guid(9),
                NetEntity {
                    kind: EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                GlobalTransform::from_translation(root),
                Visibility::Inherited,
                foe(),
                anims,
                AnimDriver::playing_gait(0),
                benilla_world::rig_anim::RigPose::new(anchor, &skeleton),
            ))
            .id();
        let skin = benilla_world::rig_palette::RigSkin::allocate_bones(
            &mut world.resource_mut::<benilla_world::rig_palette::RigPalettes>(),
            1,
            ibp,
        )
        .expect("a fresh palette has room");
        world.entity_mut(unit).insert(skin);
        world.spawn((
            ChildOf(unit),
            Mesh3d(mesh),
            benilla_world::rig_palette::RigPart(unit),
            Visibility::Inherited,
        ));
        // The frame's animate writes the palette.
        app.update();
        unit
    }

    /// What the cursor's ray down the Z axis picks of [`skinned_unit`].
    fn pick_seated(root: Vec3, seat: Vec3) -> Option<Entity> {
        let mut app = skinned_app();
        skinned_unit(&mut app, root, seat);
        pick_under(app.world_mut(), None).target
    }

    /// The broad phase centres the playing sequence's sphere in the frame the model is drawn in, as
    /// `0x81cff0` takes each model's own matrix: a seated passenger is picked through its drawn body
    /// with its root out of the ray, and not through its empty root.
    #[test]
    fn a_seated_unit_is_picked_where_its_rig_is_drawn() {
        let on_ray = Vec3::new(0.0, 0.0, 2.0);
        let aside = Vec3::new(6.0, 0.0, 0.0);
        assert!(
            pick_seated(on_ray, on_ray).is_some(),
            "an unseated unit: the root is the drawn frame"
        );
        assert!(
            pick_seated(aside, on_ray).is_some(),
            "the ray through the drawn body picks it, root or not"
        );
        assert_eq!(
            pick_seated(on_ray, aside),
            None,
            "the ray through the empty root picks nothing"
        );
    }

    /// [`skinned_unit`] as a faded Writhing Highborne (`Creature\Ghost\Ghost.m2`): dead, its body
    /// batch out of the geometry test (`parked`: hidden long enough to put its `Mesh3d` down, else
    /// still held but skipped), and one billboard card following a joint under it. Death fades the body batches to alpha 0 and holds there (Dead falls back to Death on its last
    /// frame, `0x826350`), while the hood's billboard batch fades in. Returns the unit and the card.
    fn faded_ghost(app: &mut App, root: Vec3, card_at: Vec3, parked: bool) -> (Entity, Entity) {
        use bevy::camera::visibility::SetViewVisibility;

        let unit = skinned_unit(app, root, root);
        let world = app.world_mut();
        world.entity_mut(unit).insert(unit_store(2, 0, 0));
        // The body batch at alpha 0.
        let body = world
            .query_filtered::<(Entity, &ChildOf), With<benilla_world::rig_palette::RigPart>>()
            .iter(world)
            .find(|(_, c)| c.parent() == unit)
            .map(|(e, _)| e)
            .expect("the body part");
        if parked {
            world.entity_mut(body).remove::<Mesh3d>();
        } else {
            // Skipped as a batch at alpha 0 is (`0x81daf0`).
            world.entity_mut(body).insert(PickMesh(std::sync::Arc::new(
                benilla_formats::RenderSubmesh {
                    hit_skip: true,
                    ..Default::default()
                },
            )));
        }
        let joint = world.spawn(ChildOf(unit)).id();
        // A card facing the camera: the plane WoW x = 0.
        let geometry = std::sync::Arc::new(benilla_formats::RenderSubmesh {
            positions: vec![[0.0, -0.5, -0.5], [0.0, 0.5, -0.5], [0.0, 0.0, 0.5]],
            indices: vec![0, 1, 2],
            ..Default::default()
        });
        let card = world
            .spawn((
                card(0, joint),
                PickMesh(geometry),
                CreaturePickPart,
                GlobalTransform::from_translation(card_at),
                ViewVisibility::HIDDEN,
            ))
            .id();
        // Drawn this frame.
        world
            .get_mut::<ViewVisibility>(card)
            .expect("just spawned")
            .set_visible();
        (unit, card)
    }

    /// The geometry test walks every batch of the model, billboards included, and skips only a
    /// batch at alpha 0 (`0x81daf0`): a dead ghost whose body has faded out is picked through its
    /// hood's billboard card, a card that follows a joint under the unit as a world root, both
    /// before and after its hidden body parts park.
    #[test]
    fn a_faded_ghosts_billboard_card_takes_the_pick() {
        let on_ray = Vec3::new(0.0, 0.0, 2.0);
        for parked in [false, true] {
            let mut app = skinned_app();
            let (unit, _) = faded_ghost(&mut app, on_ray, on_ray, parked);
            let hovered = pick_under(app.world_mut(), None);
            assert_eq!(
                hovered.target,
                Some(unit),
                "the card picks its unit (body parked: {parked})"
            );
            assert_eq!(hovered.guid, Some(9));
        }
    }

    /// A card not drawn this frame (its alpha at 0) is no more pickable than a mesh batch is
    /// (`0x81daf0`), so the faded ghost without its hood is no pick at all.
    #[test]
    fn an_undrawn_billboard_card_leaves_the_pick() {
        let on_ray = Vec3::new(0.0, 0.0, 2.0);
        let mut app = skinned_app();
        let (_, card) = faded_ghost(&mut app, on_ray, on_ray, true);
        app.world_mut()
            .entity_mut(card)
            .insert(ViewVisibility::HIDDEN);
        assert_eq!(pick_under(app.world_mut(), None).target, None);
    }

    /// A card is a batch of its model, so it is tested only for a model that passed the sphere
    /// test (`0x81cff0`): with the unit's sequence sphere off the ray, its card on the ray is not
    /// hit.
    #[test]
    fn a_billboard_card_is_tested_only_for_a_model_its_sphere_admits() {
        let mut app = skinned_app();
        faded_ghost(
            &mut app,
            Vec3::new(6.0, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 2.0),
            true,
        );
        assert_eq!(pick_under(app.world_mut(), None).target, None);
    }

    /// One drawn pick box around the origin, the box fallback's geometry for a partless body.
    fn pick_box(world: &mut World, body: Entity) {
        world.spawn((
            ChildOf(body),
            CreaturePickPart,
            Aabb::from_min_max(Vec3::splat(-1.0), Vec3::splat(1.0)),
            GlobalTransform::default(),
            Visibility::Inherited,
        ));
    }

    /// Our own body joins the unit pick only while [`crate::spell::PicksSelf`] says the word takes
    /// it, here through the box fallback of a body with no skinned parts.
    #[test]
    fn our_body_joins_the_pick_only_while_the_word_takes_it() {
        let mut world = pick_world();
        // Us, at the origin under the cursor, with one drawn pick box.
        let me = world
            .spawn((
                SelfPlayer,
                Guid(1),
                NetEntity {
                    kind: EntityKind::Player,
                    display_id: None,
                    scale: 1.0,
                },
                GlobalTransform::default(),
                Visibility::Inherited,
            ))
            .id();
        pick_box(&mut world, me);
        let hover = |world: &mut World, picks: bool| {
            world.resource_mut::<crate::spell::PicksSelf>().0 = picks;
            world
                .run_system_cached(update_hover)
                .expect("the pick runs");
            world.resource::<Hovered>().target
        };

        assert_eq!(hover(&mut world, false), None, "not ours to pick");
        assert_eq!(hover(&mut world, true), Some(me), "a word that takes us");
        assert_eq!(hover(&mut world, false), None, "and not once it ends");
    }

    /// A unit with `UNIT_FIELD_FLAGS_2` bit `0x2` set and its base model present: the visibility
    /// check keeps it out of the world frame's model list (`0x4f8da9`-`0x4f8e32`) while no
    /// attached model shows, so the hit test never sees it; a shown attachment or a cleared bit
    /// puts it back.
    #[test]
    fn a_flags2_unit_with_no_shown_attachment_leaves_the_pick() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<benilla_world::instance_tint::InstanceTints>();
        pick_world_in(app.world_mut());
        app.add_plugins(crate::entities::UnitPreAnimatePlugin);
        crate::game_loop::map_post_sets(&mut app);
        let store = |flags2: u32| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_FLAGS_2,
                flags2,
            )]))
        };
        let at = GlobalTransform::from_translation(Vec3::new(0.0, 0.0, 5.0));
        let unit = app
            .world_mut()
            .spawn((
                Guid(10),
                NetEntity {
                    kind: EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                at,
                Visibility::Inherited,
                store(0x2),
            ))
            .id();
        app.world_mut().spawn((
            ChildOf(unit),
            benilla_world::model_render::BaseModelPart {
                unit,
                hidden: false,
            },
        ));
        app.world_mut().spawn((
            ChildOf(unit),
            CreaturePickPart,
            Aabb::from_min_max(Vec3::splat(-1.0), Vec3::splat(1.0)),
            at,
            Visibility::Inherited,
        ));
        let pick = |app: &mut App| {
            app.world_mut()
                .run_system_cached(update_hover)
                .expect("the pick runs");
            app.world().resource::<Hovered>().target
        };
        app.update();
        app.update();
        assert_eq!(pick(&mut app), None, "hidden, the hit test never sees it");
        let attached = app
            .world_mut()
            .spawn((
                Visibility::Inherited,
                benilla_world::model_fade::ParentModel(unit),
            ))
            .id();
        app.update();
        assert_eq!(
            pick(&mut app),
            Some(unit),
            "an attached model showing keeps the unit in the model list"
        );
        *app.world_mut()
            .get_mut::<Visibility>(attached)
            .expect("the attached root's visibility") = Visibility::Hidden;
        app.update();
        assert_eq!(
            pick(&mut app),
            None,
            "no shown attachment takes the unit out again"
        );
        app.world_mut().get_mut::<ObjectStore>(unit).unwrap().0 = store(0).0;
        app.update();
        assert_eq!(
            pick(&mut app),
            Some(unit),
            "clearing bit 0x2 restores the pick"
        );
    }

    /// A unit with skinned parts takes the posed pick; with `UNIT_FIELD_FLAGS_2` bit `0x2` set
    /// and no attached model shown the visibility check leaves it out of the world frame's model
    /// list (`0x4f8da9`-`0x4f8e32`), so the posed pick never sees it either.
    #[test]
    fn a_flags2_skinned_unit_with_no_shown_attachment_leaves_the_posed_pick() {
        let mut app = skinned_app();
        app.init_resource::<benilla_world::instance_tint::InstanceTints>();
        app.add_plugins(crate::entities::UnitPreAnimatePlugin);
        let on_ray = Vec3::new(0.0, 0.0, 2.0);
        let unit = skinned_unit(&mut app, on_ray, on_ray);
        let store = |flags2: u32| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_FLAGS_2,
                flags2,
            )]))
        };
        let pick = |app: &mut App| {
            app.world_mut()
                .run_system_cached(update_hover)
                .expect("the pick runs");
            app.world().resource::<Hovered>().target
        };
        assert_eq!(pick(&mut app), Some(unit), "the skinned unit picks");
        app.world_mut().get_mut::<ObjectStore>(unit).unwrap().0 = store(0x2).0;
        app.world_mut().spawn((
            ChildOf(unit),
            benilla_world::model_render::BaseModelPart {
                unit,
                hidden: false,
            },
        ));
        app.update();
        app.update();
        assert_eq!(pick(&mut app), None, "hidden, the posed pick drops it");
        let attached = app
            .world_mut()
            .spawn((
                Visibility::Inherited,
                benilla_world::model_fade::ParentModel(unit),
            ))
            .id();
        app.update();
        assert_eq!(
            pick(&mut app),
            Some(unit),
            "a shown attached model keeps the posed pick"
        );
        *app.world_mut()
            .get_mut::<Visibility>(attached)
            .expect("the attached root's visibility") = Visibility::Hidden;
        app.update();
        assert_eq!(
            pick(&mut app),
            None,
            "no shown attachment takes it out again"
        );
        app.world_mut().get_mut::<ObjectStore>(unit).unwrap().0 = store(0).0;
        app.update();
        assert_eq!(
            pick(&mut app),
            Some(unit),
            "clearing bit 0x2 restores the posed pick"
        );
    }

    /// A mounted unit with `UNIT_FIELD_FLAGS_2` bit `0x2` set and no attached model shown: the
    /// mount handoff clears the hidden verdict (`0x73106a`, `0x731085`), so the unit stays in the
    /// world frame's model list, picked through its mount's model; losing the mount hides it and
    /// the box fallback drops it.
    #[test]
    fn a_mounted_flags2_unit_with_no_shown_attachment_stays_in_the_pick() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<benilla_world::instance_tint::InstanceTints>();
        pick_world_in(app.world_mut());
        app.add_plugins(crate::entities::UnitPreAnimatePlugin);
        crate::game_loop::map_post_sets(&mut app);
        let store = |flags2: u32| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_FLAGS_2,
                flags2,
            )]))
        };
        let at = GlobalTransform::from_translation(Vec3::new(0.0, 0.0, 5.0));
        let unit = app
            .world_mut()
            .spawn((
                Guid(10),
                NetEntity {
                    kind: EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                at,
                Visibility::Inherited,
                store(0x2),
            ))
            .id();
        app.world_mut().spawn((
            ChildOf(unit),
            benilla_world::model_render::BaseModelPart {
                unit,
                hidden: false,
            },
        ));
        app.world_mut().spawn((
            ChildOf(unit),
            CreaturePickPart,
            Aabb::from_min_max(Vec3::splat(-1.0), Vec3::splat(1.0)),
            at,
            Visibility::Inherited,
        ));
        let mount = app.world_mut().spawn(ChildOf(unit)).id();
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::entities::mount::MountChild(mount));
        let pick = |app: &mut App| {
            app.world_mut()
                .run_system_cached(update_hover)
                .expect("the pick runs");
            app.world().resource::<Hovered>().target
        };
        app.update();
        app.update();
        let hidden = |app: &App| {
            app.world()
                .get::<benilla_world::model_render::UnitModelHidden>(unit)
                .is_some_and(|h| h.hidden)
        };
        assert!(!hidden(&app), "mounted, the unit stays in the model list");
        app.world_mut()
            .entity_mut(unit)
            .remove::<crate::entities::mount::MountChild>();
        app.update();
        assert!(hidden(&app), "no mount, the hidden verdict comes back");
        assert_eq!(
            pick(&mut app),
            None,
            "no mount, the hidden verdict takes it out again"
        );
    }

    /// A skinned unit with a mount child and `UNIT_FIELD_FLAGS_2` bit `0x2` set, no attached model
    /// shown: the mount handoff clears the hidden verdict (`0x73106a`, `0x731085`), so the posed
    /// pick still sees it; removing the mount hides it again.
    #[test]
    fn a_mounted_flags2_skinned_unit_with_no_shown_attachment_stays_in_the_posed_pick() {
        let mut app = skinned_app();
        app.init_resource::<benilla_world::instance_tint::InstanceTints>();
        app.add_plugins(crate::entities::UnitPreAnimatePlugin);
        let on_ray = Vec3::new(0.0, 0.0, 2.0);
        let unit = skinned_unit(&mut app, on_ray, on_ray);
        let store = |flags2: u32| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_FLAGS_2,
                flags2,
            )]))
        };
        let pick = |app: &mut App| {
            app.world_mut()
                .run_system_cached(update_hover)
                .expect("the pick runs");
            app.world().resource::<Hovered>().target
        };
        app.world_mut().get_mut::<ObjectStore>(unit).unwrap().0 = store(0x2).0;
        app.world_mut().spawn((
            ChildOf(unit),
            benilla_world::model_render::BaseModelPart {
                unit,
                hidden: false,
            },
        ));
        let mount = app.world_mut().spawn(ChildOf(unit)).id();
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::entities::mount::MountChild(mount));
        app.update();
        app.update();
        assert_eq!(
            pick(&mut app),
            Some(unit),
            "mounted, the posed pick sees the unit"
        );
        app.world_mut()
            .entity_mut(unit)
            .remove::<crate::entities::mount::MountChild>();
        app.update();
        assert_eq!(
            pick(&mut app),
            None,
            "no mount, the hidden verdict drops it again"
        );
    }

    /// A corpse is a candidate outside targeting (`0x5c` carries flag `0x40`); while targeting,
    /// only under a word in `0x8600` and only one the corpse filter passes, as
    /// [`crate::spell::CorpsePick`] carries the standing word to the picker.
    #[test]
    fn a_corpse_joins_the_pick_as_the_word_admits_it() {
        use crate::spell::targeting::corpse_fixture as fx;

        let hover = |corpse: ObjectStore, word: Option<u32>| {
            let mut world = pick_world();
            world.insert_resource(fx::factions());
            world.init_resource::<crate::spell::SpellTargeting>();
            // Us, a human, away from the ray: the reaction gate's other side.
            world.spawn((
                SelfPlayer,
                Guid(1),
                GlobalTransform::from_translation(Vec3::new(50.0, 0.0, 0.0)),
                fx::caster(1.5),
            ));
            let body = world
                .spawn((
                    Guid(fx::CORPSE),
                    NetEntity {
                        kind: EntityKind::Corpse,
                        display_id: None,
                        scale: 1.0,
                    },
                    GlobalTransform::default(),
                    Visibility::Inherited,
                    corpse,
                ))
                .id();
            pick_box(&mut world, body);
            if let Some(word) = word {
                world.resource_mut::<crate::spell::SpellTargeting>().enter(
                    fx::RESURRECTION,
                    crate::spell::CastCommit::Spell,
                    word,
                );
            }
            world
                .run_system_cached(crate::spell::targeting::publish_corpse_pick)
                .expect("the word publishes");
            world
                .run_system_cached(update_hover)
                .expect("the pick runs");
            let hovered = *world.resource::<Hovered>();
            assert_eq!(hovered.target, None, "a corpse is never the unit slot");
            hovered.corpse.inspect(|&e| assert_eq!(e, body)).is_some()
        };
        let friend = || fx::corpse(fx::HUMAN, false);
        let foe = || fx::corpse(fx::ORC, false);
        let bones = || fx::corpse(fx::HUMAN, true);
        let lootable_bones = || {
            let mut f = fx::corpse(fx::HUMAN, true);
            f.0 = benilla_protocol::ObjectFields::from_pairs(&[
                (
                    benilla_protocol::field::FIELD_CORPSE_BYTES_1,
                    u32::from(fx::HUMAN) << 8,
                ),
                (benilla_protocol::field::FIELD_CORPSE_FLAGS, 0x1),
                (benilla_protocol::field::FIELD_CORPSE_DYNAMIC_FLAGS, 0x1),
            ]);
            f
        };

        // Not targeting: `0x706590` admits bodies and lootable bones, and drops non-lootable bones.
        for (corpse, what) in [
            (friend(), "friend"),
            (foe(), "foe"),
            (lootable_bones(), "lootable bones"),
        ] {
            assert!(hover(corpse, None), "{what} outside targeting");
        }
        assert!(
            !hover(bones(), None),
            "non-lootable bones fail 0x706590 outside targeting"
        );
        // Resurrection's word: a friend's corpse, never a foe's or bones.
        assert!(hover(friend(), Some(0x8000)));
        assert!(!hover(foe(), Some(0x8000)), "a hostile corpse");
        assert!(!hover(bones(), Some(0x8000)), "bones");
        // The enemy bit takes the other side.
        assert!(hover(foe(), Some(0x0200)));
        assert!(!hover(friend(), Some(0x0200)));
        // A heal word sets no flag `0x40`: the corpse is out of the pick, so a unit behind it
        // is reachable.
        assert!(!hover(friend(), Some(0x0002)));
        assert!(!hover(friend(), Some(0x0040)), "a ground word");
    }

    /// A unit or player at depth `z` on the cursor's ray with one drawn pick box, of this store.
    fn unit_at(world: &mut World, guid: u64, z: f32, store: ObjectStore) -> Entity {
        let at = GlobalTransform::from_translation(Vec3::new(0.0, 0.0, z));
        let body = world
            .spawn((
                Guid(guid),
                NetEntity {
                    kind: EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                at,
                Visibility::Inherited,
                store,
            ))
            .id();
        world.spawn((
            ChildOf(body),
            CreaturePickPart,
            Aabb::from_min_max(Vec3::splat(-1.0), Vec3::splat(1.0)),
            at,
            Visibility::Inherited,
        ));
        body
    }

    /// A store of `UNIT_FIELD_FACTIONTEMPLATE` (35), `UNIT_FIELD_FLAGS` (46) and
    /// `UNIT_FIELD_HEALTH` (22), on [`fx::factions`]' rows: template 1 the caster's Human, 2 an Orc.
    fn unit_store(template: u32, flags: u32, health: u32) -> ObjectStore {
        ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (
                benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE,
                template,
            ),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, flags),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, health),
        ]))
    }

    /// A living player of the caster's faction: assistable, not attackable.
    fn friend() -> ObjectStore {
        unit_store(1, 0x8, 100)
    }

    /// A living Orc creature: attackable, not assistable.
    fn foe() -> ObjectStore {
        unit_store(2, 0, 100)
    }

    /// The pick over `word`, the way a frame runs it: the word published, its flags `0x20` and the
    /// unit legs both, then the pick.
    fn pick_under(world: &mut World, word: Option<u32>) -> Hovered {
        let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
        match word {
            Some(word) => targeting.enter(fx::RESURRECTION, crate::spell::CastCommit::Spell, word),
            None => targeting.clear(),
        }
        world
            .run_system_cached(crate::spell::targeting::publish_unit_pick)
            .expect("the word publishes");
        world
            .run_system_cached(crate::spell::targeting::publish_picks_self)
            .expect("the self bit publishes");
        world
            .run_system_cached(update_hover)
            .expect("the pick runs");
        *world.resource::<Hovered>()
    }

    /// Us, a human away from the ray, the faction tables, and the units a case puts on it.
    fn unit_pick_world() -> World {
        let mut world = pick_world();
        world.insert_resource(fx::factions());
        world.init_resource::<crate::spell::SpellTargeting>();
        world.spawn((
            SelfPlayer,
            Guid(1),
            GlobalTransform::from_translation(Vec3::new(50.0, 0.0, 0.0)),
            fx::caster(1.5),
        ));
        world
    }

    /// The unit filter while a word stands: a unit the word cannot take is no candidate, so the one
    /// behind it takes the pick, where outside targeting the nearer wins whatever it is. The front
    /// unit is 5 yards nearer the camera than the rear one.
    #[test]
    fn a_unit_the_word_cannot_take_lets_the_pick_through_to_the_one_behind() {
        const HEAL: u32 = 0x0100;
        const ENEMY: u32 = 0x0080;
        const RESURRECTION: u32 = 0x8000;
        const SKINNING: u32 = 0x0402;
        // (word, the front unit it refuses, the rear unit it takes, what stands behind it)
        let cases: [(&str, u32, ObjectStore, ObjectStore); 6] = [
            ("a foe before a friend, under a heal", HEAL, foe(), friend()),
            (
                "a corpse before a friend, under a heal",
                HEAL,
                unit_store(1, 0x8, 0),
                friend(),
            ),
            (
                "a friend before a foe, under an enemy word",
                ENEMY,
                friend(),
                foe(),
            ),
            (
                "the living before a corpse, under Resurrection",
                RESURRECTION,
                friend(),
                unit_store(1, 0x8, 0),
            ),
            (
                "the living before a corpse, under Skinning",
                SKINNING,
                foe(),
                unit_store(2, 0, 0),
            ),
            (
                "a unit immune to players before a friend, under a heal",
                HEAL,
                unit_store(1, 0x108, 100),
                friend(),
            ),
        ];
        for (what, word, front_store, rear_store) in cases {
            let mut world = unit_pick_world();
            let front = unit_at(&mut world, 10, 5.0, front_store);
            // A dead friend is a player (`0x720807` holds dead creatures back outside targeting).
            if what.starts_with("a corpse before") {
                world.entity_mut(front).get_mut::<NetEntity>().unwrap().kind = EntityKind::Player;
            }
            let rear = unit_at(&mut world, 11, 0.0, rear_store);
            // Outside targeting the nearer unit wins, whoever it is.
            assert_eq!(
                pick_under(&mut world, None).target,
                Some(front),
                "{what}: outside targeting"
            );
            let hovered = pick_under(&mut world, Some(word));
            assert_eq!(
                hovered.target,
                Some(rear),
                "{what}: the word takes the rear"
            );
            assert_eq!(hovered.guid, Some(11), "{what}");
            assert_eq!(
                pick_under(&mut world, None).target,
                Some(front),
                "{what}: and back outside targeting"
            );
        }
    }

    /// The control of the table above: the same front unit is the pick when the word takes it.
    #[test]
    fn a_unit_the_word_takes_keeps_the_pick_in_front_of_the_one_behind() {
        let cases: [(&str, u32, ObjectStore); 4] = [
            ("a friend under a heal", 0x0100, friend()),
            ("a foe under an enemy word", 0x0080, foe()),
            ("a corpse under Resurrection", 0x8000, unit_store(1, 0x8, 0)),
            ("a foe under a plain unit word", 0x0002, foe()),
        ];
        for (what, word, front_store) in cases {
            let mut world = unit_pick_world();
            let front = unit_at(&mut world, 10, 5.0, front_store);
            let rear_store = if word == 0x8000 {
                unit_store(1, 0x8, 0)
            } else {
                friend()
            };
            unit_at(&mut world, 11, 0.0, rear_store);
            assert_eq!(
                pick_under(&mut world, Some(word)).target,
                Some(front),
                "{what}"
            );
        }
    }

    /// With nothing behind it, a unit the word cannot take leaves the pick empty.
    #[test]
    fn a_lone_unit_the_word_cannot_take_is_no_pick_at_all() {
        let mut world = unit_pick_world();
        unit_at(&mut world, 10, 0.0, foe());
        let hovered = pick_under(&mut world, Some(0x0100));
        assert_eq!((hovered.target, hovered.guid), (None, None));
        assert_eq!(hovered.distance, f32::MAX);
    }

    /// A living Orc creature whose `UNIT_FIELD_FLAGS` are `flags`, with its `UNIT_FIELD_CHARMEDBY`
    /// (10) and `UNIT_FIELD_CREATEDBY` (14) the guids `charmed_by` and `created_by`, 0 for none.
    fn owned(flags: u32, charmed_by: u32, created_by: u32) -> ObjectStore {
        ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 2),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, flags),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_CHARMEDBY, charmed_by),
            (benilla_protocol::field::FIELD_UNIT_CHARMEDBY + 1, 0),
            (benilla_protocol::field::FIELD_UNIT_CREATEDBY, created_by),
            (benilla_protocol::field::FIELD_UNIT_CREATEDBY + 1, 0),
        ]))
    }

    /// The word's plain unit bit (`0x0002`), which the reference takes the player for (`0x850e`),
    /// and the enemy bit (`0x0080`), which it does not.
    const SELF_WORD: u32 = 0x0002;
    const ENEMY_WORD: u32 = 0x0080;

    /// A unit flagged `UNIT_FLAG_POSSESSED` whose charmer, else creator, is the active player is no
    /// candidate outside targeting, or while a word without `0x20` stands, so the pick passes
    /// through it to the unit behind. Us is guid 1.
    #[test]
    fn a_unit_you_possess_lets_the_pick_through_to_the_one_behind() {
        let possessed = crate::target::UNIT_FLAG_POSSESSED;
        let cases: [(&str, ObjectStore); 3] = [
            (
                "a Mind Controlled unit, charmed by us",
                owned(possessed, 1, 0),
            ),
            ("an Eye of Kilrogg, created by us", owned(possessed, 0, 1)),
            (
                "charmed by us, created by another: the charmer comes first",
                owned(possessed, 1, 7),
            ),
        ];
        for (what, front_store) in cases {
            let mut world = unit_pick_world();
            let front = unit_at(&mut world, 10, 5.0, front_store);
            let rear = unit_at(&mut world, 11, 0.0, foe());
            for word in [None, Some(ENEMY_WORD)] {
                let hovered = pick_under(&mut world, word);
                assert_eq!(
                    hovered.target,
                    Some(rear),
                    "{what}: the rear, word {word:?}"
                );
                assert_eq!(hovered.guid, Some(11), "{what}: word {word:?}");
            }
            // The word that takes us takes it too: the exclusions are skipped.
            assert_eq!(
                pick_under(&mut world, Some(SELF_WORD)).target,
                Some(front),
                "{what}: while flag 0x20 stands"
            );
            assert_eq!(
                pick_under(&mut world, None).target,
                Some(rear),
                "{what}: and excluded again once the word ends"
            );
        }
    }

    /// With nothing behind it, the unit you possess leaves the pick empty.
    #[test]
    fn a_lone_unit_you_possess_is_no_pick_at_all() {
        let mut world = unit_pick_world();
        unit_at(
            &mut world,
            10,
            0.0,
            owned(crate::target::UNIT_FLAG_POSSESSED, 1, 0),
        );
        let hovered = pick_under(&mut world, None);
        assert_eq!((hovered.target, hovered.guid), (None, None));
    }

    /// The exclusion asks for the flag, then for us: an owned unit that is not possessed, a unit
    /// someone else possesses, and one whose charmer is another even where its creator is us, all
    /// stay candidates.
    #[test]
    fn a_unit_you_do_not_possess_keeps_the_pick() {
        let possessed = crate::target::UNIT_FLAG_POSSESSED;
        let cases: [(&str, ObjectStore); 5] = [
            ("possessed, charmed by another", owned(possessed, 2, 0)),
            ("possessed, created by another", owned(possessed, 0, 2)),
            (
                "possessed, charmed by another, created by us: the charmer comes first",
                owned(possessed, 2, 1),
            ),
            (
                "our own pet, created by us but not possessed",
                owned(0, 0, 1),
            ),
            ("possessed by no one", owned(possessed, 0, 0)),
        ];
        for (what, front_store) in cases {
            let mut world = unit_pick_world();
            let front = unit_at(&mut world, 10, 5.0, front_store);
            unit_at(&mut world, 11, 0.0, foe());
            for word in [None, Some(ENEMY_WORD), Some(SELF_WORD)] {
                assert_eq!(
                    pick_under(&mut world, word).target,
                    Some(front),
                    "{what}: word {word:?}"
                );
            }
        }
    }

    /// The track tests the world frame's relative-mode bit first (`0x4f8196`): set, it picks
    /// nothing; cleared by the normal mode (`0x4f5d20` at `0x512dca`), the same unit is picked.
    #[test]
    fn the_world_frames_relative_bit_stops_the_track() {
        let mut world = unit_pick_world();
        let unit = unit_at(&mut world, 10, 0.0, friend());
        world.resource_mut::<crate::target::WorldFrameRelative>().0 = true;
        assert_eq!(pick_under(&mut world, None).target, None, "relative");
        world.resource_mut::<crate::target::WorldFrameRelative>().0 = false;
        assert_eq!(pick_under(&mut world, None).target, Some(unit), "normal");
    }

    /// Only a word with unit bits (`0x878e`) puts units and players in the pick. A ground word, a
    /// lock word and a bag-item word pick none, so a unit in front of the ground or the chest is no
    /// obstacle, and a unit word does pick them.
    #[test]
    fn only_a_word_with_unit_bits_picks_units() {
        let mut world = unit_pick_world();
        let front = unit_at(&mut world, 10, 5.0, friend());
        for word in [0x0040, 0x0020, 0x4800, 0x0800, 0x0010] {
            let hovered = pick_under(&mut world, Some(word));
            assert_eq!(hovered.target, None, "{word:#06x}");
        }
        for word in [0x0002, 0x0100] {
            assert_eq!(
                pick_under(&mut world, Some(word)).target,
                Some(front),
                "{word:#06x}"
            );
        }
    }

    /// The press latches the hover's pick, so the click reaches what the cursor showed: the unit
    /// behind, not the one in front the word refuses.
    #[test]
    fn the_press_latches_the_pick_the_word_left() {
        use crate::target::{latch_press_pick, PressPick};

        let mut world = unit_pick_world();
        unit_at(&mut world, 10, 5.0, foe());
        let rear = unit_at(&mut world, 11, 0.0, friend());
        world.init_resource::<HoveredObject>();
        world.init_resource::<PressPick>();
        world.init_resource::<crate::target::WorldCursor>();
        world.init_resource::<crate::target::cursor_mode::AttackFork>();
        world.init_resource::<ButtonInput<MouseButton>>();

        pick_under(&mut world, Some(0x0100));
        world
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        world
            .run_system_cached(latch_press_pick)
            .expect("the press latches");
        assert_eq!(world.resource::<PressPick>().hovered.target, Some(rear));
    }

    /// Naxxramas's "Unholy Axe" is an `InvisibleStalker` body with no vertices holding a real axe,
    /// which is its whole pick surface.
    #[test]
    fn a_units_pick_geometry_is_every_model_chained_to_it() {
        let unit = Entity::from_raw_u32(1).unwrap();
        let main_hand = Entity::from_raw_u32(2).unwrap();
        let helm = Entity::from_raw_u32(3).unwrap();
        let mount = Entity::from_raw_u32(4).unwrap();

        let bare: Vec<_> = pick_model_roots(unit, &[], None).collect();
        assert_eq!(bare, vec![unit], "a unit wearing nothing is just its body");

        // Empty slots, as in the real `HeldAttached` (main, off, ranged, helm, both shoulders,
        // ammo, quiver), are not candidates.
        let worn = [
            Some(main_hand),
            None,
            None,
            Some(helm),
            None,
            None,
            None,
            None,
        ];
        let dressed: Vec<_> = pick_model_roots(unit, &worn, Some(mount)).collect();
        assert_eq!(
            dressed,
            vec![unit, main_hand, helm, mount],
            "body, then every worn model, then the mount — all one unit's geometry"
        );

        // A body that draws nothing: the axe is the whole hit surface.
        let trigger: Vec<_> = pick_model_roots(unit, &worn[..1], None).collect();
        assert!(
            trigger.contains(&main_hand),
            "a body with no geometry of its own still offers what it holds"
        );
    }

    /// A GameObject at `at` with one drawn pick box a yard around it. No store: the picker admits
    /// and publishes an object whose fields have not streamed.
    fn object_at(world: &mut World, guid: u64, at: Vec3) -> Entity {
        use bevy::camera::visibility::SetViewVisibility;
        let at = GlobalTransform::from_translation(at);
        let object = world.spawn((Guid(guid), at)).id();
        let mut part = world.spawn((
            ChildOf(object),
            GoPickPart,
            benilla_world::interact::PickBox,
            Aabb::from_min_max(Vec3::splat(-1.0), Vec3::splat(1.0)),
            at,
            ViewVisibility::HIDDEN,
        ));
        part.get_mut::<ViewVisibility>()
            .expect("just spawned")
            .set_visible();
        object
    }

    /// One frame's pick outside targeting, as both of its readings.
    fn both_picks(world: &mut World) -> (Hovered, HoveredObject) {
        let hovered = pick_under(world, None);
        (hovered, *world.resource::<HoveredObject>())
    }

    /// The highlight test takes a GameObject's creator's reaction ahead of its own faction's
    /// (`0x70edd0`): a chest of our faction a hostile creature made is no mouseover.
    #[test]
    fn a_gameobject_of_a_hostile_creator_is_not_hovered() {
        use benilla_protocol::field::{
            FIELD_GAMEOBJECT_BYTES_1, FIELD_GAMEOBJECT_CREATED_BY, FIELD_GAMEOBJECT_FACTION,
            FIELD_OBJECT_TYPE, FIELD_UNIT_FACTIONTEMPLATE,
        };
        for (creator_template, hovered) in [(Some(2), false), (Some(1), true), (None, true)] {
            let mut world = unit_pick_world();
            let chest = object_at(&mut world, 20, Vec3::ZERO);
            world.entity_mut(chest).insert(ObjectStore(
                benilla_protocol::ObjectFields::from_pairs(&[
                    (FIELD_GAMEOBJECT_BYTES_1, 3 << 8),
                    (FIELD_GAMEOBJECT_FACTION, 1),
                    (FIELD_GAMEOBJECT_CREATED_BY, 30),
                ]),
            ));
            if let Some(template) = creator_template {
                let fields = [
                    (FIELD_OBJECT_TYPE, 0x9),
                    (FIELD_UNIT_FACTIONTEMPLATE, template),
                ];
                let creator = world
                    .spawn(ObjectStore(benilla_protocol::ObjectFields::from_pairs(
                        &fields,
                    )))
                    .id();
                world
                    .resource_mut::<crate::net::GuidIndex>()
                    .0
                    .insert(30, creator);
            }
            let (_, go) = both_picks(&mut world);
            assert_eq!(go.target, hovered.then_some(chest), "{creator_template:?}");
        }
    }

    /// A unit and a GameObject on one ray: the one pick (`0x4f9550`) names the nearer alone, so
    /// one reading is set and the other empty.
    #[test]
    fn of_a_unit_and_a_gameobject_on_one_ray_the_nearer_alone_is_picked() {
        let mut world = unit_pick_world();
        let unit = unit_at(&mut world, 10, 5.0, foe());
        object_at(&mut world, 20, Vec3::ZERO);
        let (hovered, go) = both_picks(&mut world);
        assert_eq!(hovered.target, Some(unit), "the unit in front");
        assert_eq!(go.target, None, "the GameObject behind it is not hovered");
        assert!(!super::super::go_is_nearest(&hovered, &go));

        let mut world = unit_pick_world();
        unit_at(&mut world, 10, 0.0, foe());
        let object = object_at(&mut world, 20, Vec3::new(0.0, 0.0, 5.0));
        let (hovered, go) = both_picks(&mut world);
        assert_eq!(hovered.any(), None, "the unit behind it is not hovered");
        assert_eq!(go.target, Some(object), "the GameObject in front");
        assert_eq!(go.guid, Some(20));
        assert!(super::super::go_is_nearest(&hovered, &go));
    }

    /// A `UNIT_FLAG_NOT_SELECTABLE` unit fails its highlight test (`0x71a390`, called at
    /// `0x4f96cd`) and never enters the hit list (unless it is the active player's own created pet
    /// or the targeting spell bypasses highlight tests via `0x801b10`), so a GameObject behind it
    /// is picked.
    #[test]
    fn a_not_selectable_unit_leaves_the_pick_to_the_gameobject_behind() {
        const NOT_SELECTABLE: u32 = 1 << 25;
        let mut world = unit_pick_world();
        unit_at(&mut world, 10, 5.0, unit_store(2, NOT_SELECTABLE, 100));
        let object = object_at(&mut world, 20, Vec3::ZERO);
        let (hovered, go) = both_picks(&mut world);
        assert_eq!(hovered.any(), None, "not admitted by 0x71a390");
        assert_eq!(go.target, Some(object), "the GameObject behind it wins");
        assert!(super::super::go_is_nearest(&hovered, &go));

        // Our own created pet with `NOT_SELECTABLE` passes `0x71a390`, but `0x7207e0` holds it
        // back on the low-priority list: behind a normal GameObject the GameObject still wins, and
        // alone the pet is picked in resolve 2.
        let mut world = unit_pick_world();
        let pet_store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_GUID, 77),
            (benilla_protocol::field::FIELD_OBJECT_GUID + 1, 0),
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 2),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, NOT_SELECTABLE),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_CREATEDBY, 1),
            (benilla_protocol::field::FIELD_UNIT_CREATEDBY + 1, 0),
        ]));
        let pet = unit_at(&mut world, 77, 5.0, pet_store);
        world.insert_resource(crate::ui_pet::PetList(vec![77]));
        let (hovered, _) = both_picks(&mut world);
        assert_eq!(hovered.target, Some(pet), "own pet passes 0x71a390");
        let chest = object_at(&mut world, 20, Vec3::ZERO);
        let (hovered, go) = both_picks(&mut world);
        assert_eq!(hovered.any(), None, "held back by 0x7207e0");
        assert_eq!(
            go.target,
            Some(chest),
            "resolve 1 wins over low-priority pet"
        );

        // Under a targeting spell with `AttributesEx6 & 0x1000000` (`0x801b10`), `0x4f96dd`
        // bypasses `0x71a390`, so under a plain unit word (`0x0002`) even a stranger's
        // `NOT_SELECTABLE` unit is picked when alone, whereas without the bit it is refused.
        let mut world = unit_pick_world();
        let unselectable = unit_at(&mut world, 10, 5.0, unit_store(2, NOT_SELECTABLE, 100));
        assert_eq!(
            pick_under(&mut world, Some(SELF_WORD)).target,
            None,
            "without 0x801b10, 0x71a390 drops the NOT_SELECTABLE unit"
        );
        let def = benilla_formats::SpellDisplay {
            id: fx::RESURRECTION,
            attributes_ex6: 0x0100_0000,
            ..Default::default()
        };
        let mut spells = crate::ui_action::Spells::empty_for_tests();
        spells.catalog =
            benilla_formats::SpellCatalog::from_displays([(fx::RESURRECTION, def)].into());
        world.insert_resource(spells);
        let hovered = pick_under(&mut world, Some(SELF_WORD));
        assert_eq!(
            hovered.target,
            Some(unselectable),
            "0x801b10 bypasses 0x71a390"
        );
    }

    /// The halo (pass 2) opens only when nothing hit exactly, of any type (`0x81df10`): an exact
    /// hit on a unit keeps it shut for a GameObject beside the ray, and an exact hit on a
    /// GameObject keeps it shut for one beside the ray too.
    #[test]
    fn the_halo_opens_only_when_nothing_is_hit_exactly() {
        // A yard box centred 1.5 yards off the ray: the ray misses it and its halo does not.
        let beside = Vec3::new(1.5, 0.0, 0.0);
        let mut world = unit_pick_world();
        let object = object_at(&mut world, 20, beside);
        let (hovered, go) = both_picks(&mut world);
        assert_eq!(hovered.target, None);
        assert_eq!(go.target, Some(object), "the halo takes it");

        let mut world = unit_pick_world();
        let unit = unit_at(&mut world, 10, 5.0, foe());
        object_at(&mut world, 20, beside);
        let (hovered, go) = both_picks(&mut world);
        assert_eq!(hovered.target, Some(unit));
        assert_eq!(go.target, None, "an exact unit hit keeps the halo shut");

        // The halo's object is nearer the camera than the exact hit, and still loses.
        let mut world = unit_pick_world();
        let exact = object_at(&mut world, 20, Vec3::ZERO);
        object_at(&mut world, 21, Vec3::new(1.5, 0.0, 5.0));
        let (_, go) = both_picks(&mut world);
        assert_eq!(
            go.target,
            Some(exact),
            "an exact GameObject hit keeps it shut"
        );
    }

    /// The segment ends at the world hit before the pick (`0x4f9930`): geometry behind the world
    /// is not hit exactly, so it neither takes the pick nor keeps the halo shut for an object in
    /// front of the world. A hit at the world hit's own distance is kept.
    #[test]
    fn the_world_hit_ends_the_segment_before_the_pick() {
        let mut world = unit_pick_world();
        // Behind the world hit and on the ray; in front of it and beside the ray.
        object_at(&mut world, 20, Vec3::new(0.0, 0.0, -5.0));
        let front = object_at(&mut world, 21, Vec3::new(1.5, 0.0, 5.0));
        unit_at(&mut world, 10, -8.0, foe());
        // The camera is 10 yards up; the world hit is at the origin.
        world.resource_mut::<PickOcclusion>().distance = 10.0;
        let (hovered, go) = both_picks(&mut world);
        assert_eq!(hovered.any(), None, "the unit behind the world is not hit");
        assert_eq!(
            go.target,
            Some(front),
            "the halo runs in front of the world"
        );

        // A box whose near face is the world hit's distance: a tie keeps the pick.
        let mut world = unit_pick_world();
        let at = object_at(&mut world, 20, Vec3::new(0.0, 0.0, -1.0));
        world.resource_mut::<PickOcclusion>().distance = 10.0;
        assert_eq!(both_picks(&mut world).1.target, Some(at));
    }

    /// A model animation set whose one sequence, the idle, authors a bounds sphere of `radius`
    /// about the model's origin.
    fn sphere_of(radius: f32) -> ModelAnimations {
        ModelAnimations {
            clips: vec![benilla_assets::AnimClip {
                anim_id: 0,
                seq_index: 0,
                looping: true,
                duration: 1.0,
                move_speed: 0.0,
                blend_time: 0.0,
                bounds_center: Vec3::ZERO,
                bounds_radius: radius,
                bounds_min: Vec3::ZERO,
                bounds_max: Vec3::ZERO,
                events: Vec::new().into(),
                frequency: 0,
                replay: (0, 0),
                poses_bones: false,
                outgoing_clamps: false,
            }],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }

    /// The halo's first hit takes no distance check (`0x81d510`); the sphere test alone ties a
    /// model to the segment (`0x81cff0`). So a herb on a slope, its inflated leaf just past the
    /// ground under the cursor, is picked when its bounds sphere touches the segment, and not when
    /// the sphere ends short of it.
    #[test]
    fn a_halo_hit_just_past_the_world_hit_is_taken_by_its_sphere() {
        // Beside the ray, its halo entered 8.5 yards down it; the ground is hit at 8, and the
        // segment's end is 2.9 yards from the object's origin.
        let beside = Vec3::new(1.5, 0.0, -0.5);
        let pick = |radius: Option<f32>| {
            let mut world = unit_pick_world();
            let object = object_at(&mut world, 20, beside);
            if let Some(radius) = radius {
                world.entity_mut(object).insert(sphere_of(radius));
            }
            world.resource_mut::<PickOcclusion>().distance = 8.0;
            (both_picks(&mut world).1.target, object)
        };
        let (picked, object) = pick(Some(3.0));
        assert_eq!(picked, Some(object), "the sphere reaches the segment");
        assert_eq!(pick(Some(2.5)).0, None, "the sphere ends short of it");
        assert_eq!(
            pick(None).0,
            None,
            "no authored sphere: the world hit caps the halo hit itself"
        );
    }

    /// Last frame's pick outranks every group in the halo, whatever its type (`0x4f6400`): a held
    /// GameObject keeps the pick from a nearer one, and from a unit whose halo the ray then
    /// enters, which would win on its group.
    #[test]
    fn the_held_pick_keeps_the_halo_across_types() {
        let mut world = unit_pick_world();
        let far = object_at(&mut world, 20, Vec3::new(1.5, 0.0, 0.0));
        assert_eq!(both_picks(&mut world).1.target, Some(far));
        // A second object in the halo, nearer the camera: the held one keeps the pick.
        object_at(&mut world, 21, Vec3::new(-1.5, 0.0, 5.0));
        assert_eq!(both_picks(&mut world).1.target, Some(far), "held");

        // The control: with no held pick the nearer of the two wins.
        let mut world = unit_pick_world();
        object_at(&mut world, 20, Vec3::new(1.5, 0.0, 0.0));
        let near = object_at(&mut world, 21, Vec3::new(-1.5, 0.0, 5.0));
        assert_eq!(both_picks(&mut world).1.target, Some(near));

        // A skinned unit a yard off the ray, where only its halo is hit, beside a held GameObject.
        let unit_at = Vec3::new(-1.0, 0.0, 0.0);
        let mut app = skinned_app();
        let held = object_at(app.world_mut(), 20, Vec3::new(1.5, 0.0, 0.0));
        assert_eq!(both_picks(app.world_mut()).1.target, Some(held));
        skinned_unit(&mut app, unit_at, unit_at);
        let (hovered, go) = both_picks(app.world_mut());
        assert_eq!(
            hovered.any(),
            None,
            "the unit's group loses to the held pick"
        );
        assert_eq!(go.target, Some(held), "held across types");

        // The control: with nothing held the living unit's group beats the nearer GameObject's.
        let mut app = skinned_app();
        object_at(app.world_mut(), 20, Vec3::new(1.5, 0.0, 0.0));
        let unit = skinned_unit(&mut app, unit_at, unit_at);
        let (hovered, go) = both_picks(app.world_mut());
        assert_eq!(
            hovered.target,
            Some(unit),
            "a living unit outranks a GameObject"
        );
        assert_eq!(go.target, None);
    }

    /// While a word stands, GameObjects are candidates only under one in `0x4800` (`0x7fd730`, the
    /// type filter `0x4f7530`): an enemy word reaches the foe behind a chest, and a lock word picks
    /// the chest.
    #[test]
    fn a_word_that_takes_no_gameobject_reaches_the_unit_behind_one() {
        const ENEMY: u32 = 0x0080;
        const LOCK: u32 = 0x4800;
        let mut world = unit_pick_world();
        let unit = unit_at(&mut world, 10, 0.0, foe());
        let chest = object_at(&mut world, 20, Vec3::new(0.0, 0.0, 5.0));

        let hovered = pick_under(&mut world, Some(ENEMY));
        assert_eq!(hovered.target, Some(unit), "the chest is no candidate");
        assert_eq!(world.resource::<HoveredObject>().target, None);

        let hovered = pick_under(&mut world, Some(LOCK));
        assert_eq!(hovered.any(), None, "a lock word puts no unit in the pick");
        assert_eq!(world.resource::<HoveredObject>().target, Some(chest));

        let hovered = pick_under(&mut world, None);
        assert_eq!(hovered.any(), None, "outside targeting the nearer wins");
        assert_eq!(world.resource::<HoveredObject>().target, Some(chest));
    }

    /// Static GameObjects without `ModelAnimations` carry [`crate::entities::IdleSeqBounds`] and
    /// still run the `0x81cff0` sphere test: a zero-radius idle drops the object, a bounded idle
    /// on the ray picks it, and a bounded idle off the ray drops it.
    #[test]
    fn a_static_gameobject_without_model_animations_checks_idle_seq_bounds() {
        let mut world = unit_pick_world();
        let unbounded = object_at(&mut world, 20, Vec3::new(0.0, 0.0, 5.0));
        world
            .entity_mut(unbounded)
            .insert(crate::entities::IdleSeqBounds {
                center: Vec3::ZERO,
                radius: 0.0,
            });
        let behind = object_at(&mut world, 21, Vec3::ZERO);
        world
            .entity_mut(behind)
            .insert(crate::entities::IdleSeqBounds {
                center: Vec3::ZERO,
                radius: 2.0,
            });
        assert_eq!(
            both_picks(&mut world).1.target,
            Some(behind),
            "unbounded static GO drops so the bounded one behind it wins"
        );

        // A bounded static GO whose sphere misses the ray is dropped before geometry testing.
        let mut world = unit_pick_world();
        let missed = object_at(&mut world, 22, Vec3::ZERO);
        world
            .entity_mut(missed)
            .insert(crate::entities::IdleSeqBounds {
                center: Vec3::new(5.0, 0.0, 0.0),
                radius: 0.5,
            });
        assert_eq!(both_picks(&mut world).1.target, None);
    }

    /// `0x81cff0` and `0x81daf0` on units: an unbounded playing sequence drops the model, a
    /// `hit_skip` batch is ignored in the posed pick, and a zero-alpha `MatAnim` batch is skipped
    /// for both units and GameObjects.
    #[test]
    fn unit_unbounded_sequence_hit_skip_and_zero_alpha_are_skipped() {
        use benilla_formats::{AlphaAnim, AlphaSeq, RenderSubmesh, ScalarAnim};
        use std::sync::Arc;

        // 1. Unbounded playing sequence drops a skinned unit (`0x81cff0`).
        let mut app = skinned_app();
        let unit = skinned_unit(&mut app, Vec3::ZERO, Vec3::ZERO);
        app.world_mut()
            .entity_mut(unit)
            .get_mut::<ModelAnimations>()
            .unwrap()
            .clips[0]
            .bounds_radius = 0.0;
        assert_eq!(
            pick_under(app.world_mut(), None).target,
            None,
            "zero-radius sequence drops unit"
        );

        // 2. A `hit_skip` batch is never hit by the posed pick (`0x81daf0`).
        let mut app = skinned_app();
        let unit = skinned_unit(&mut app, Vec3::ZERO, Vec3::ZERO);
        let part = app
            .world()
            .entity(unit)
            .get::<Children>()
            .unwrap()
            .iter()
            .next()
            .unwrap();
        let sub = RenderSubmesh {
            hit_skip: true,
            ..Default::default()
        };
        app.world_mut()
            .entity_mut(part)
            .insert(benilla_world::interact::PickMesh(Arc::new(sub)));
        assert_eq!(
            pick_under(app.world_mut(), None).target,
            None,
            "hit_skip skinned batch is skipped"
        );

        // 3. A zero-alpha `MatAnim` batch is skipped on both units and GameObjects (`0x81daf0`).
        let zero_alpha = Arc::new(
            AlphaAnim::new(vec![AlphaSeq {
                color: Some(ScalarAnim {
                    period: 0.0,
                    step: true,
                    wrap: false,
                    gseq: false,
                    keys: vec![(0.0, 0.0)],
                }),
                weight: None,
            }])
            .expect("non-empty alpha track"),
        );
        let mut app = skinned_app();
        let unit = skinned_unit(&mut app, Vec3::ZERO, Vec3::ZERO);
        let part = app
            .world()
            .entity(unit)
            .get::<Children>()
            .unwrap()
            .iter()
            .next()
            .unwrap();
        app.world_mut()
            .entity_mut(part)
            .insert(benilla_world::doodad_anim::MatAnim::resting(
                zero_alpha.clone(),
            ));
        assert_eq!(
            pick_under(app.world_mut(), None).target,
            None,
            "zero-alpha unit batch is skipped"
        );

        let mut world = unit_pick_world();
        let go = object_at(&mut world, 20, Vec3::ZERO);
        let go_part = world
            .entity(go)
            .get::<Children>()
            .unwrap()
            .iter()
            .next()
            .unwrap();
        world
            .entity_mut(go_part)
            .insert(benilla_world::doodad_anim::MatAnim::resting(zero_alpha));
        assert_eq!(
            both_picks(&mut world).1.target,
            None,
            "zero-alpha GameObject batch is skipped"
        );
    }

    /// A mounted unit's rider and mount each enter the hit list with their own sequence sphere
    /// (`0x4f6370`, `0x81cff0`): even if the rider's sequence is unbounded, the mount keeps the
    /// unit pickable; and when the ray hits the rider outside the mount's sphere, the rider picks
    /// the unit.
    #[test]
    fn a_mounted_unit_picks_through_mount_and_rider_spheres_independently() {
        let mut app = skinned_app();
        let rider = skinned_unit(&mut app, Vec3::ZERO, Vec3::ZERO);
        // Spawn a separate mount body at the origin (no `Guid`, as a real `MountChild` has none)
        // and link it via `MountChild`.
        let mount = skinned_unit(&mut app, Vec3::ZERO, Vec3::ZERO);
        app.world_mut().entity_mut(mount).remove::<Guid>();
        app.world_mut()
            .entity_mut(rider)
            .insert(crate::entities::mount::MountChild(mount));

        // Make the rider's sequence unbounded: the mount still picks the rider unit.
        app.world_mut()
            .entity_mut(rider)
            .get_mut::<ModelAnimations>()
            .unwrap()
            .clips[0]
            .bounds_radius = 0.0;
        assert_eq!(
            pick_under(app.world_mut(), None).target,
            Some(rider),
            "mount keeps mounted unit pickable when rider sequence is unbounded"
        );

        // Restore rider radius and make the mount unbounded: the rider still picks the unit.
        app.world_mut()
            .entity_mut(rider)
            .get_mut::<ModelAnimations>()
            .unwrap()
            .clips[0]
            .bounds_radius = 1.5;
        app.world_mut()
            .entity_mut(mount)
            .get_mut::<ModelAnimations>()
            .unwrap()
            .clips[0]
            .bounds_radius = 0.0;
        assert_eq!(
            pick_under(app.world_mut(), None).target,
            Some(rider),
            "rider keeps mounted unit pickable when mount sequence is unbounded"
        );
    }

    /// `0x7207e0`: a dead creature the player can neither loot nor skin is held back for resolve
    /// 2, losing to any normal unit or GameObject behind it, and winning when alone. A dead
    /// lootable creature in melee reach, a dead skinnable creature with a known skinning spell,
    /// and a dead player stay in resolve 1.
    #[test]
    fn low_priority_dead_creatures_yield_to_normal_objects_and_pick_alone() {
        let dead_creature = |flags: u32, dyn_flags: u32| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 2),
                (benilla_protocol::field::FIELD_UNIT_FLAGS, flags),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 0),
                (benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS, dyn_flags),
            ]))
        };

        // 1. Dead unlootable creature in front of a GameObject: GameObject wins resolve 1.
        let mut world = unit_pick_world();
        let dead = unit_at(&mut world, 10, 5.0, dead_creature(0, 0));
        let chest = object_at(&mut world, 20, Vec3::ZERO);
        let (hovered, go) = both_picks(&mut world);
        assert_eq!(hovered.any(), None, "dead unlootable held back");
        assert_eq!(go.target, Some(chest), "GameObject wins resolve 1");
        // Alone: the dead creature wins resolve 2.
        world.despawn(chest);
        assert_eq!(both_picks(&mut world).0.target, Some(dead));

        // 2. Dead lootable creature: out of melee reach (player is at x=50) -> held back;
        //    moved into melee reach -> stays in resolve 1 and beats the GameObject behind it.
        let mut world = unit_pick_world();
        let lootable = unit_at(&mut world, 10, 5.0, dead_creature(0, 0x1));
        let chest = object_at(&mut world, 20, Vec3::ZERO);
        assert_eq!(
            both_picks(&mut world).1.target,
            Some(chest),
            "out of melee reach without auto-interact -> low priority"
        );
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world
            .entity_mut(me)
            .insert(GlobalTransform::from_translation(Vec3::new(2.0, 0.0, 5.0)));
        assert_eq!(
            both_picks(&mut world).0.target,
            Some(lootable),
            "in melee reach -> resolve 1"
        );

        // 3. Dead skinnable creature with learned Skinning stays in resolve 1.
        let mut world = unit_pick_world();
        let skinnable = unit_at(
            &mut world,
            10,
            5.0,
            dead_creature(super::super::cursor_mode::UNIT_FLAG_SKINNABLE, 0),
        );
        object_at(&mut world, 20, Vec3::ZERO);
        let mut learned = crate::ui_action::LearnedAbilities::default();
        learned.skinning[0] = Some(8613); // Skinning
        world.insert_resource(learned);
        assert_eq!(
            both_picks(&mut world).0.target,
            Some(skinnable),
            "skinnable with learned skill -> resolve 1"
        );

        // 4. Dead player (`EntityKind::Player`) is never low-priority (`0x720807`).
        let mut world = unit_pick_world();
        let dead_player = unit_at(&mut world, 10, 5.0, dead_creature(0, 0));
        world
            .entity_mut(dead_player)
            .get_mut::<NetEntity>()
            .unwrap()
            .kind = EntityKind::Player;
        object_at(&mut world, 20, Vec3::ZERO);
        assert_eq!(
            both_picks(&mut world).0.target,
            Some(dead_player),
            "dead player stays in resolve 1"
        );
    }

    /// Pass-2 group (`0x4f6270`): a lootable dead unit (group 2) outranks a usable GameObject
    /// (group 1) in the halo, whereas an unlootable dead player (group 0, in resolve 1) loses to
    /// a usable GameObject (group 1).
    #[test]
    fn pass_two_dead_unit_group_follows_lootability() {
        let unit_at_pos = Vec3::new(-1.0, 0.0, 0.0); // halo-only
        let go_pos = Vec3::new(1.5, 0.0, 5.0); // nearer, halo-only

        // Lootable dead player (group 2) beats nearer usable GameObject (group 1).
        let mut app = skinned_app();
        let u = skinned_unit(&mut app, unit_at_pos, unit_at_pos);
        app.world_mut()
            .entity_mut(u)
            .get_mut::<NetEntity>()
            .unwrap()
            .kind = EntityKind::Player;
        app.world_mut().entity_mut(u).insert(ObjectStore(
            benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 0),
                (benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS, 0x1),
            ]),
        ));
        object_at(app.world_mut(), 20, go_pos);
        assert_eq!(
            both_picks(app.world_mut()).0.target,
            Some(u),
            "lootable dead (group 2) outranks usable GameObject (group 1)"
        );

        // Unlootable dead player (group 0) loses to usable GameObject (group 1).
        let mut app = skinned_app();
        let u = skinned_unit(&mut app, unit_at_pos, unit_at_pos);
        app.world_mut()
            .entity_mut(u)
            .get_mut::<NetEntity>()
            .unwrap()
            .kind = EntityKind::Player;
        app.world_mut().entity_mut(u).insert(ObjectStore(
            benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 0),
                (benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS, 0),
            ]),
        ));
        let go = object_at(app.world_mut(), 20, go_pos);
        assert_eq!(
            both_picks(app.world_mut()).1.target,
            Some(go),
            "usable GameObject (group 1) outranks unlootable dead (group 0)"
        );
    }

    /// `0x70f580` property `0x14`: a GameObject whose template names a quest id is highlighted
    /// only while the active player holds that quest in `PLAYER_QUEST_LOG`.
    #[test]
    fn a_gameobject_with_a_quest_id_requires_the_quest_in_the_log() {
        let mut world = unit_pick_world();
        // CHEST (type 3) with quest_id 42 in data[8].
        let chest_guid = 0xF110_0000_0100_0001u64;
        let chest = object_at(&mut world, chest_guid, Vec3::new(0.0, 0.0, 5.0));
        world
            .entity_mut(chest)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1, 3 << 8),
            ])));
        let mut data = [0i32; 24];
        data[8] = 42;
        world
            .resource_mut::<crate::go_templates::GameObjectTemplates>()
            .insert(1, 3, 0, "Quest Chest".into(), &data);
        let behind = object_at(&mut world, 20, Vec3::ZERO);

        assert_eq!(
            both_picks(&mut world).1.target,
            Some(behind),
            "without quest 42, quest chest is not admitted"
        );
        // Add quest 42 to the active player's quest log.
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world
            .entity_mut(me)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1),
                (benilla_protocol::field::FIELD_PLAYER_QUEST_LOG_1_1, 42),
            ])));
        assert_eq!(
            both_picks(&mut world).1.target,
            Some(chest),
            "with quest 42 in log, quest chest wins"
        );
    }

    /// `0x706590`: a non-lootable bone pile in front of a GameObject is not admitted, so the
    /// GameObject behind it is picked; once lootable it wins.
    #[test]
    fn a_non_lootable_bone_pile_lets_the_pick_through_to_what_lies_behind() {
        let mut world = unit_pick_world();
        let bones = world
            .spawn((
                Guid(fx::CORPSE),
                NetEntity {
                    kind: EntityKind::Corpse,
                    display_id: None,
                    scale: 1.0,
                },
                GlobalTransform::from_translation(Vec3::new(0.0, 0.0, 5.0)),
                Visibility::Inherited,
                fx::corpse(fx::HUMAN, true),
            ))
            .id();
        world.spawn((
            ChildOf(bones),
            CreaturePickPart,
            Aabb::from_min_max(Vec3::splat(-1.0), Vec3::splat(1.0)),
            GlobalTransform::from_translation(Vec3::new(0.0, 0.0, 5.0)),
            Visibility::Inherited,
        ));
        let chest = object_at(&mut world, 20, Vec3::ZERO);
        assert_eq!(
            both_picks(&mut world).1.target,
            Some(chest),
            "non-lootable bones fail 0x706590"
        );
        world
            .entity_mut(bones)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (
                    benilla_protocol::field::FIELD_CORPSE_BYTES_1,
                    u32::from(fx::HUMAN) << 8,
                ),
                (benilla_protocol::field::FIELD_CORPSE_FLAGS, 0x1),
                (benilla_protocol::field::FIELD_CORPSE_DYNAMIC_FLAGS, 0x1),
            ])));
        assert_eq!(
            both_picks(&mut world).0.corpse,
            Some(bones),
            "lootable bones pass 0x706590"
        );
    }

    /// `0x7fff20` -> `0x70f010` -> `0x70ef90`: under a lock word (`0x4800`), only a GameObject
    /// whose lock matches the targeting spell's `OPEN_LOCK` effect and current state is admitted.
    #[test]
    fn a_lock_word_filters_gameobjects_by_lock_slots_and_state() {
        use benilla_formats::{
            LockCatalog, LockSlot, SpellDisplay, LOCK_KEY_SKILL, MAX_LOCK_SLOTS,
        };
        const PICK_LOCK: u32 = 1804;
        const LOCK_WORD: u32 = 0x4800;

        let mut world = unit_pick_world();
        let def = SpellDisplay {
            id: PICK_LOCK,
            effects: [33, 0, 0],          // SPELL_EFFECT_OPEN_LOCK
            effect_misc_value: [1, 0, 0], // LockType 1 = Pick Lock
            ..Default::default()
        };
        let mut spells = crate::ui_action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays([(PICK_LOCK, def)].into());
        world.insert_resource(spells);

        let mut locked_slots = [LockSlot::default(); MAX_LOCK_SLOTS];
        locked_slots[0] = LockSlot {
            key_type: LOCK_KEY_SKILL,
            index: 1,
            skill: 0,
            action: 1, // unlock: READY + GO_FLAG_LOCKED
        };
        let mut mine_slots = [LockSlot::default(); MAX_LOCK_SLOTS];
        mine_slots[0] = LockSlot {
            key_type: LOCK_KEY_SKILL,
            index: 3, // Mining
            skill: 0,
            action: 0,
        };
        world.insert_resource(crate::go_templates::Locks(LockCatalog::from_rows([
            (10, locked_slots),
            (20, mine_slots),
        ])));

        let mut templates = world.resource_mut::<crate::go_templates::GameObjectTemplates>();
        let mut mine_data = [0i32; 24];
        mine_data[0] = 20;
        templates.insert(1, 3, 0, "Copper Vein".into(), &mine_data);
        let mut chest_data = [0i32; 24];
        chest_data[0] = 10;
        templates.insert(2, 3, 0, "Locked Chest".into(), &chest_data);

        // Mining vein in front (lock 20), locked chest behind (lock 10).
        let vein_guid = 0xF110_0000_0100_0001u64;
        let vein = object_at(&mut world, vein_guid, Vec3::new(0.0, 0.0, 5.0));
        world
            .entity_mut(vein)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (
                    benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1,
                    1 | (3 << 8), // state READY, type CHEST
                ),
            ])));
        let chest_guid = 0xF110_0000_0200_0002u64;
        let chest = object_at(&mut world, chest_guid, Vec3::ZERO);
        world
            .entity_mut(chest)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (
                    benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1,
                    1 | (3 << 8),
                ),
                (
                    benilla_protocol::field::FIELD_GAMEOBJECT_FLAGS,
                    super::super::GO_FLAG_LOCKED,
                ),
            ])));

        // Arm Pick Lock targeting cursor.
        world.resource_mut::<crate::spell::SpellTargeting>().enter(
            PICK_LOCK,
            crate::spell::CastCommit::Spell,
            LOCK_WORD,
        );
        world
            .run_system_cached(crate::spell::targeting::publish_unit_pick)
            .expect("publish");
        world
            .run_system_cached(crate::spell::targeting::publish_picks_self)
            .expect("publish");
        world.run_system_cached(update_hover).expect("hover runs");
        assert_eq!(
            world.resource::<HoveredObject>().target,
            Some(chest),
            "Pick Lock skips Mining vein in front and picks locked chest behind it"
        );

        // Once the chest opens (`GoAnim` state 0 = ACTIVE), action 1 no longer applies (`0x70ef90`).
        world
            .entity_mut(chest)
            .insert(crate::go_anim::GoAnim::seen_in(0));
        world.run_system_cached(update_hover).expect("hover runs");
        assert_eq!(
            world.resource::<HoveredObject>().target,
            None,
            "open chest fails action 1"
        );
    }
}
