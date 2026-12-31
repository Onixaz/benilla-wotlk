//! Attaching a visual to each streamed entity once its shared display model has loaded: the
//! dressed parts, the rig and sequence clock, the character look ([`char_skin`]), emitters,
//! lights, ribbons, GameObject collision, or a debug cube for a display that names no model.

use avian3d::prelude::{Collider, RigidBody};
use benilla_assets::ModelAnimations;
use benilla_protocol::EntityKind;
use bevy::prelude::*;

use crate::creature_anim::AnimDriver;
use crate::net::ObjectStore;
use crate::player::CameraPivot;
use benilla_world::interact::WorldObject;
use benilla_world::model_fade::JoinedFade;
use benilla_world::model_render::ModelKind;
use benilla_world::particles;

use super::skin_composite::BodyAtlas;
use super::{
    Characters, Creatures, CubeAssets, DisplayModel, GameObjects, ModelHandle, SkinComposites,
    SkinSections, VisualAttached,
};

mod char_skin;
use char_skin::{
    body_atlas, build_char_skin_materials, equip_geosets, resolve_char_look, resolve_worn_equip,
    skin_key,
};
mod dress;
mod merge;
use dress::{spawn_group, PartDress};
pub(super) use merge::MergedFormsCache;
mod preview;
pub(crate) use preview::equip_slot;
pub(super) use preview::{build_glue_pet, build_glue_preview};
#[cfg(test)]
mod arrival_tests;
#[cfg(test)]
pub(super) mod base_model_hide_tests;
#[cfg(test)]
mod flags2_body_hide_pins;
mod redress;

/// One body's drawn parts as `WOW_DRESS_CENSUS` prints them: index, merge group, blend, material.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct BodyPartsDesc<'w, 's> {
    parts: Query<
        'w,
        's,
        (
            &'static dress::DressedPart,
            Option<&'static merge::DressedGroup>,
            &'static benilla_world::model_render::ModelPart,
            &'static MeshMaterial3d<benilla_assets::materials::WowModelMaterial>,
        ),
    >,
}

impl BodyPartsDesc<'_, '_> {
    /// One line per drawn part under `unit`, sorted by part index.
    pub(crate) fn describe(&self, unit: Entity, children: &Query<&Children>) -> Vec<String> {
        let mut rows: Vec<(u32, String)> = children
            .iter_descendants(unit)
            .filter_map(|e| self.parts.get(e).ok())
            .map(|(part, group, model, mat)| {
                let group = group
                    .map(|g| format!("{:?}", &g.0[..]))
                    .unwrap_or_else(|| "-".into());
                (
                    part.index,
                    format!(
                        "DRESS_PART #{:<3} group={group:<14} blend={:?} mat={:?}",
                        part.index,
                        model.blend,
                        mat.0.id()
                    ),
                )
            })
            .collect();
        rows.sort_by_key(|(i, _)| *i);
        rows.into_iter().map(|(_, l)| l).collect()
    }
}
pub(super) use char_skin::composite_plan;
pub(super) use redress::redress_player_looks;

/// Set up the skinned instance of a creature, player body or animated GameObject: the pose
/// buffer, the palette slot and the global-sequence drive; the sequence clock is
/// [`arm_sequence_clock`]'s. No joint or anchor entities are spawned: a bone's anchor comes from
/// `RigPose::anchor_for` on first use. `None` when the model has no inverse bindposes; slot 0
/// means no palette slot, so parts draw the static bind-pose mesh. `skins` is false for a body
/// that draws nothing of its own (an invisible holder of a visible weapon), which still needs the
/// pose for its attachment points but takes no slot. `riders` rows follow the bones, one per attach
/// slot of a unit that wears gear, so its rigid items draw through this slot.
fn setup_skinned_instance(
    commands: &mut Commands,
    palettes: &mut benilla_world::rig_palette::RigPalettes,
    entity: Entity,
    joints_root: Entity,
    d: &DisplayModel,
    skins: bool,
    riders: u32,
) -> Option<RigBuild> {
    let ibp = d.inverse_bindposes.as_ref()?;
    let nbones = d.skeleton.joints.len();
    // `joints_root` is the rig's model-space frame: `entity`, a mounted rider's seat anchor or a
    // conform node, while the `AnimPlayer` and driver stay on `entity`.
    let pose = benilla_world::rig_anim::RigPose::new(joints_root, &d.skeleton);
    // The on-replace hook frees the palette slot with the visual.
    let slot = match skins
        .then(|| {
            benilla_world::rig_palette::RigSkin::allocate_body(
                palettes,
                nbones as u32,
                riders,
                ibp.clone(),
            )
        })
        .flatten()
    {
        Some(rig) => {
            let slot = rig.slot;
            // `RigStarved` means slot-less: a rebuild that lands a slot clears it, or the healer
            // loops.
            commands
                .entity(entity)
                .insert(rig)
                .remove::<benilla_world::rig_palette::RigStarved>();
            slot
        }
        // Nothing to skin: no starvation marker, or `heal_rig_starved` would rebuild the body for a
        // slot it never asks for.
        None if !skins => 0,
        None => {
            // Table full: static bind-pose parts until `heal_rig_starved` rebuilds with a slot.
            commands
                .entity(entity)
                .insert(benilla_world::rig_palette::RigStarved);
            0
        }
    };
    if let Some(anims) = d.animations.as_ref() {
        // Global-sequence bone channels (an eyelid's blink) run on their own clock; they write
        // bone slots, so unlike the sequence clock they need the rig.
        if let Some(drive) =
            benilla_world::rig_anim::GlobalSeqDrive::new_rig(&anims.global_bones, nbones)
        {
            commands.entity(entity).insert(drive);
        }
    }
    Some(RigBuild { pose, slot })
}

/// Arm this instance's sequence clock: the [`benilla_world::rig_anim::AnimPlayer`] and
/// [`ModelAnimations`], and the driver that picks the sequence ([`crate::go_anim::GoAnim`] for a
/// state GameObject, `AnimDriver` for a unit). Armed with or without a rig: emitters, material
/// loops and the GameObject state arm read the playing sequence even on a model whose bones never
/// move.
fn arm_sequence_clock(
    commands: &mut Commands,
    entity: Entity,
    anims: &ModelAnimations,
    kind: EntityKind,
    go_state_machine: bool,
    world: bool,
) {
    // Every GameObject gets the loader-idle seed, which the reference arms the moment the M2 goes
    // live; a door's object-layer arm lands after it. Seeding first spares a state GO a bind-pose
    // first frame.
    let mut player = benilla_world::rig_anim::AnimPlayer::default();
    if kind == EntityKind::GameObject {
        // `idle_clip`, not `first_seq`: a GameObject whose sequences pose no bone has no
        // `first_seq`, but its emitters still read the clock.
        if let Some(clip_idx) = anims.idle_clip_index() {
            let clip = &anims.clips[clip_idx as usize];
            player.arm_bone(
                0,
                clip_idx,
                clip,
                benilla_world::rig_anim::ArmParams {
                    blend: false,
                    auto_vary: true,
                    ..Default::default()
                },
                &benilla_world::rig_anim::AnimClock::default(),
            );
        }
    }
    commands.entity(entity).insert((player, anims.clone()));
    match kind {
        EntityKind::GameObject if go_state_machine => {
            commands
                .entity(entity)
                .insert(crate::go_anim::GoAnim::default());
        }
        // A loader-idle GameObject needs no driver: the idle is its whole animation.
        EntityKind::GameObject => {}
        // A model frame's copy is armed by its frame alone (`super::frame_scene::arm_frame_units`):
        // the unit's state, which the driver reads, is the world unit's, never its copy's.
        _ if !world => {
            commands
                .entity(entity)
                .remove::<benilla_world::rig_anim::AnimParked>();
        }
        // A corpse gets no `AnimDriver`: its pose is one settled arm (`pose_corpses`), and the
        // unit gait selector would stand it up.
        EntityKind::Corpse => {
            commands
                .entity(entity)
                .remove::<benilla_world::rig_anim::AnimParked>();
        }
        _ => {
            commands
                .entity(entity)
                .insert(AnimDriver::default())
                // A rebuilt rig is born live: a stale park marker would desync the LOD gate's
                // edge-triggered bookkeeping.
                .remove::<benilla_world::rig_anim::AnimParked>();
        }
    }
}

/// A rig's build result: the pose, held until the build has resolved its anchors into it
/// (`anchor_for` needs `&mut`), and the palette slot each skinned part tags.
struct RigBuild {
    pose: benilla_world::rig_anim::RigPose,
    slot: u16,
}

/// The unit fade-in test (`0x716650`) behind `0x744a50` / `0x744db0`: false for
/// `UNIT_FIELD_FLAGS_2 & 0x20`, `UNIT_FIELD_FLAGS & 0x2`, `UNIT_FIELD_BYTES_1` byte 2 `& 0x2`, or
/// a vehicle passenger whose seat has an attachment (`attachment_id >= 0`) while the vehicle is
/// still fading (`vehicle+0xc4 != 0`).
pub(crate) fn appear_ramps(
    store: Option<&ObjectStore>,
    passenger: Option<&crate::vehicle::Passenger>,
    vehicle_allows_fade: impl Fn(u64, u8) -> bool,
) -> bool {
    if let Some(store) = store {
        let f = &store.0;
        if f.unit_flags2() & 0x20 != 0 || f.unit_flags() & 0x2 != 0 || f.unit_is_stealthed() {
            return false;
        }
    }
    if let Some(p) = passenger.filter(|p| p.vehicle != 0) {
        return vehicle_allows_fade(p.vehicle, p.seat);
    }
    true
}

/// Vehicle fade-in reads for [`appear_ramps`] (`0x71668b`-`0x7166fc`).
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct FadeGate<'w, 's> {
    passengers: Query<'w, 's, &'static crate::vehicle::Passenger>,
    guids: Option<Res<'w, crate::net::GuidIndex>>,
    vehicles: Query<
        'w,
        's,
        (
            Option<&'static crate::vehicle::Vehicle>,
            Has<benilla_world::model_fade::UnitAppearFade>,
            Option<&'static crate::aura_visual::AuraNodes>,
        ),
    >,
    tables: Option<Res<'w, crate::vehicle::VehicleTables>>,
    time: Res<'w, Time>,
}

impl FadeGate<'_, '_> {
    fn allows(&self, entity: Entity, kind: EntityKind, store: Option<&ObjectStore>) -> bool {
        if !matches!(kind, EntityKind::Unit | EntityKind::Player) {
            return true;
        }
        appear_ramps(
            store,
            self.passengers.get(entity).ok(),
            |vehicle_guid, seat| {
                let Some(&ve) = self.guids.as_deref().and_then(|g| g.0.get(&vehicle_guid)) else {
                    return false;
                };
                let Ok((veh, appear, nodes)) = self.vehicles.get(ve) else {
                    return false;
                };
                // The vehicle's fade duration (`+0xc4`): its single ramp once a node set has
                // absorbed the appear, else the appear itself.
                let vehicle_fading = match nodes {
                    Some(n) => n.fading(self.time.elapsed_secs()),
                    None => appear,
                };
                if let Some(rec) =
                    veh.and_then(|v| self.tables.as_deref()?.seat(v.id, usize::from(seat)))
                {
                    if rec.attachment_id < 0 {
                        return true;
                    }
                }
                !vehicle_fading
            },
        )
    }
}

/// Attach a visual to each net entity without one, our own avatar included. The net bridge or the
/// player controller owns the entity's transform; only its scale is set here.
#[allow(clippy::type_complexity)]
pub(super) fn attach_entity_visuals(
    mut commands: Commands,
    pending: Query<
        (
            Entity,
            // A world unit's `NetEntity`, or a model frame's unit (`frame_scene`).
            super::frame_scene::Body,
            Option<&super::Equipment>,
            Has<super::equipment::Reattached>,
            Option<&super::mount::MountChild>,
            Option<&super::mount::MountBody>,
            Has<crate::transport::TransportAnchor>,
            Option<&super::Arrival>,
            Has<super::live_display::ShownRebuild>,
            Option<&super::mirror_image::MirrorLookOf>,
            Option<&super::model_scale::ModelScale>,
            Has<Collider>,
            // A model frame's unit's clock, and the look or creature dress its frame gave it.
            (
                Option<&super::frame_scene::FrameClock>,
                Option<&super::frame_scene::FrameLook>,
                Option<&super::frame_scene::CreatureDress>,
            ),
        ),
        // A torn-down unit gets no model: the reference frees it at once.
        (
            Without<VisualAttached>,
            Without<benilla_world::model_fade::DespawnFade>,
        ),
    >,
    // A mounted rider waits on its mount child, whose attachment-0 point is the seat.
    mount_children: super::mount::MountChildren,
    // The mount child's pose, for its seat anchor; the unit being built has none yet, so the two
    // never alias.
    mut built_poses: Query<&mut benilla_world::rig_anim::RigPose>,
    displays: Option<Res<super::ItemDisplays>>,
    mut transforms: Query<&mut Transform>,
    assets: Res<CubeAssets>,
    creatures: Option<Res<Creatures>>,
    gameobjects: Option<Res<GameObjects>>,
    // The bone-pile models, a corpse's second model source.
    bones: Res<super::corpse::BonesModels>,
    // The geoset tables; absent, every geoset shows.
    characters: Option<Res<Characters>>,
    (stores, nodes): (
        Query<&ObjectStore>,
        Query<&benilla_world::entity_shade::GroundShade>,
    ),
    // The character-skin build chain, nested for Bevy's 16-param system limit.
    skin_build: (
        Option<Res<SkinSections>>,
        ResMut<SkinComposites>,
        Res<AssetServer>,
        benilla_world::model_render::M2BatchMaterials,
        ResMut<Assets<Mesh>>,
        ResMut<merge::MergedFormsCache>,
        ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
        ResMut<benilla_world::doodad_anim::TintAnimMaterials>,
        ResMut<benilla_world::mat_anim_table::MatAnimTable>,
        // A forced composite's upload.
        ResMut<Assets<Image>>,
        FadeGate,
        Res<Assets<benilla_assets::WmoModel>>,
    ),
    mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>,
    mut collider_epoch: ResMut<benilla_world::collision::ColliderEpoch>,
    time: Res<Time>,
) {
    let (
        sections,
        mut skin_composites,
        asset_server,
        mut mats,
        mut meshes,
        mut merged,
        mut uv_reg,
        mut tint_reg,
        mut anim_table,
        mut images,
        fade_gate,
        wmos,
    ) = skin_build;
    let now = time.elapsed_secs();
    // Mount children this pass despawned: a child is itself pending, and its build queued after the
    // despawn would land on a freed entity.
    let mut dropped: Vec<Entity> = Vec::new();
    for (
        entity,
        body,
        equipment,
        reattached,
        mount_child,
        mount_body,
        anchored,
        arrival,
        shown_rebuild,
        mirror,
        model_scale,
        collides,
        (clock, frame_look, creature_dress),
    ) in &pending
    {
        if dropped.contains(&entity) {
            continue;
        }
        let (net, frame) = super::frame_scene::body(body);
        // The scene the model is built in: only the world's gets the world scene's marks.
        let scene = super::frame_scene::SceneOf::of(frame, clock);
        let world = scene.is_world();
        // The appear ramp's origin: the unit's arrival, however long its visual waited to build.
        let arrived = arrival.map_or(now, |a| a.0);
        // A player attaches once its equipment settles, so it never flashes naked; a frame's
        // creature once its frame's dress has been decided (`super::equipment::dress_frame_looks`).
        if (net.kind == EntityKind::Player || creature_dress.is_some())
            && !equipment.is_some_and(|e| e.settled)
        {
            continue;
        }
        // A corpse waits for `resolve_corpse_equipment`: it is never re-dressed, so a body
        // composited early would stay naked.
        if net.kind == EntityKind::Corpse && equipment.is_none() {
            continue;
        }
        // A corpse's model follows `CORPSE_FLAG_BONES`, the creature chain or the
        // `<Race><Sex>DeathSkeleton` props, through `corpse_model`, which the display build reads
        // too.
        let dm = match net.kind {
            EntityKind::Corpse => match super::corpse::corpse_model(net, stores.get(entity).ok()) {
                Some(super::corpse::CorpseModel::Bones(race, sex)) => bones.0.get(&(race, sex)),
                Some(super::corpse::CorpseModel::Flesh(disp)) => {
                    creatures.as_deref().and_then(|c| c.models.get(&disp))
                }
                None => None,
            },
            _ => net.display_id.and_then(|disp| match net.kind {
                EntityKind::Unit | EntityKind::Player => {
                    creatures.as_deref().and_then(|c| c.models.get(&disp))
                }
                EntityKind::GameObject => gameobjects.as_deref().and_then(|g| g.models.get(&disp)),
                _ => None,
            }),
        };
        let worn = resolve_worn_equip(net, equipment, dm);
        let equip = worn.bodyslots;
        // An empty `parts` list is either a model that draws nothing (an answer) or no model at
        // all (a gap of ours, which the cube shows).
        let named_a_model = dm.is_some_and(DisplayModel::names_a_model);
        // A loading model (`parts == None`) retries next frame. A model that built no batch is
        // still a loaded instance, as in the reference: its skeleton, attachment points, clock,
        // name anchor and emitters all come from it.
        let model = match dm {
            Some(d) => match &d.parts {
                None => continue,
                Some(parts) => named_a_model.then_some(parts.as_slice()),
            },
            None => None,
        };

        // A character model carries every hair, facial and body geoset, and is shared by its
        // display, so the entity's own look picks which show.
        let look = model.and_then(|_| {
            let tables = char_skin::LookTables {
                sections: sections.as_deref(),
                characters: characters.as_deref(),
            };
            // A frame's copy reads its source unit's object, as the copy takes its look from
            // its source at load (`0x832ea0`).
            let object = frame.and_then(|f| f.source).unwrap_or(entity);
            let given = char_skin::FrameDress {
                look: frame_look,
                creature: creature_dress,
            };
            resolve_char_look(net, dm, object, &stores, mirror, equipment, tables, given)
        });
        // A body whose composite is still running is not built: nothing of it draws, its mount
        // included, until it can draw dressed, as the reference's render gate answers the
        // composite driver's 0. Retried each frame, with the look of that frame. A display swap
        // waits the same way, a fresh component in the reference; a body benilla rebuilds while it
        // was drawn does not.
        let body_tex = match look.as_ref() {
            Some(l) => {
                let key = skin_key(l, equip, worn.emblem, worn.tabard_preview);
                if shown_rebuild {
                    char_skin::forced_body_atlas(
                        l,
                        key,
                        displays.as_deref(),
                        sections.as_deref(),
                        &mut skin_composites,
                        &asset_server,
                        &mut images,
                    )
                } else {
                    match body_atlas(
                        l,
                        key,
                        displays.as_deref(),
                        sections.as_deref(),
                        &mut skin_composites,
                        &asset_server,
                    ) {
                        BodyAtlas::Ready(tex) => tex,
                        BodyAtlas::Pending => continue,
                    }
                }
            }
            None => None,
        };

        // Invisible GameObjects and trigger creatures hide by transparent or empty M2s, never by a
        // flag: the reference draws any loaded model and culls zero-alpha batches, so their `parts`
        // are empty and `named_a_model` keeps the cube off them.
        if let Some(parts) = model {
            // A mounted unit is two skeletons: the mount is a child entity this system builds like
            // any beast, and the rider's rig roots at its attachment-0 seat. The unit waits for
            // the mount; a mount change on a standing unit is `mount::reseat_mounts`' job.
            // A mount child is a world unit of its own (`NetEntity`); a frame's unit seats none.
            let mount_display = match net.kind {
                _ if !world => 0,
                EntityKind::Unit | EntityKind::Player => stores
                    .get(entity)
                    .map_or(0, |s| s.0.unit_mount_display_id()),
                _ => 0,
            };
            // The rider's rig root: the unit, or the seat anchor.
            let mut rider_root = entity;
            if mount_display != 0 {
                match super::mount::seat_or_spawn_mount(
                    &mut commands,
                    &mount_children,
                    &mut built_poses,
                    creatures.as_deref(),
                    entity,
                    mount_child.map(|&super::mount::MountChild(c)| c),
                    mount_display,
                    reattached,
                    arrival.copied(),
                ) {
                    super::mount::Seat::Wait => continue,
                    super::mount::Seat::Frame(anchor) => rider_root = anchor,
                    // The reference leaves the body at the unit matrix (its mount present-test
                    // misses).
                    super::mount::Seat::UnitMatrix => {}
                }
            } else if let Some(&super::mount::MountChild(child)) = mount_child {
                // Dismounted while pending: drop the mount it ordered.
                if let Ok(mut ec) = commands.get_entity(child) {
                    ec.despawn();
                    dropped.push(child);
                }
                commands.entity(entity).remove::<super::mount::MountChild>();
            }
            let kind = match net.kind {
                EntityKind::GameObject => ModelKind::GameObject,
                _ => ModelKind::Creature,
            };
            let emitters = dm.map(|d| d.emitters.as_slice()).unwrap_or_default();
            let model_lights = dm.map(|d| d.lights.as_slice()).unwrap_or_default();
            // Model-local; the classifier applies the entity scale.
            let bake_center = dm.map(|d| d.bake_center_local).unwrap_or(Vec3::ZERO);
            // One ground-shade state per object (the reference's `[obj+0xe0]`), the same 2.5/0.5
            // MCSH chase for every kind; `insert_if_new` so a rebuild keeps the ramped state.
            // A mount and its rider are lit by one node: the later built takes the other's words.
            let partner = mount_body
                .map(|m| m.host)
                .or(mount_child.map(|&super::mount::MountChild(c)| c));
            let shared = partner.and_then(|p| nodes.get(p).ok());
            // The world scene's marks on the root: its light node, bounds and culls' inputs, link
            // anchors and picking volumes. A frame's scene has none of them.
            if world {
                commands
                    .entity(entity)
                    .insert_if_new(match (shared, net.kind) {
                        (Some(node), _) => node.shared(),
                        (None, EntityKind::Unit | EntityKind::Player | EntityKind::GameObject) => {
                            benilla_world::entity_shade::GroundShade::default()
                        }
                        (None, _) => benilla_world::entity_shade::GroundShade::unstepped(),
                    });
                // A GameObject's attach point ([`benilla_world::interior::ContainmentAttach`]).
                commands
                    .entity(entity)
                    .insert(benilla_world::interior::BodyBakeCenter(bake_center));
                // The box and sphere the object update places in the scene (`0x780240`); without a
                // model, a point at the origin.
                match dm {
                    Some(d) => {
                        commands
                            .entity(entity)
                            .insert(benilla_world::scene_list::SceneBounds {
                                bbox: d.bbox_local,
                                radius: d.sphere_radius_local,
                            });
                    }
                    None => {
                        commands
                            .entity(entity)
                            .remove::<benilla_world::scene_list::SceneBounds>();
                    }
                }
                // A display of the stalker model carries the map entity flag `0x4000` (`0x781c41`).
                if dm.is_some_and(|d| is_stalker(&display_label(&d.handle))) {
                    commands.entity(entity).insert(super::StalkerModel);
                } else {
                    commands.entity(entity).remove::<super::StalkerModel>();
                }
                // The light node's attach mode (`[node+0x90]` bit 13): a GameObject by containment at
                // its bounds centre, a unit by down-ray at its position.
                match net.kind {
                    EntityKind::GameObject => {
                        commands
                            .entity(entity)
                            .insert(benilla_world::interior::ContainmentAttach);
                    }
                    _ => {
                        commands
                            .entity(entity)
                            .remove::<benilla_world::interior::ContainmentAttach>();
                    }
                }
            }
            let object = WorldObject {
                kind,
                label: dm.map(|d| display_label(&d.handle)).unwrap_or_default(),
                id: net.display_id.unwrap_or(0),
                detail: format!("emitters: {}", emitters.len()),
            };
            // Whether a GameObject runs the open/close state machine; read once, so the rig and the
            // clock's driver agree.
            let go_state_machine = net.kind == EntityKind::GameObject
                && stores
                    .get(entity)
                    .is_ok_and(|s| crate::go_anim::go_animates(s.0.gameobject_type_id()));
            // Whether anything skins through the palette slot: not for a body that draws nothing.
            let skins = parts.iter().any(|p| p.skinned_mesh.is_some());
            let mut skin: Option<RigBuild> = match (net.kind, dm) {
                // A boneless model stays static: its skinned twin would index joints that do not
                // exist.
                (EntityKind::Unit | EntityKind::Player, Some(d))
                    if !d.skeleton.joints.is_empty() =>
                {
                    // Terrain conform: a model that can tilt (its header or a sequence's flags)
                    // roots its bones under a node `conform_units` rotates. A mounted rider never
                    // gets one: the reference transforms the mount's model and tilts through its
                    // node.
                    let mut joints_root = rider_root;
                    // The tilt follows the world's ground: a frame's unit stands untilted.
                    if let Some(spec) = d.conform_spec().filter(|_| world && rider_root == entity) {
                        joints_root = super::conform::spawn_node(
                            &mut commands,
                            entity,
                            super::conform::ConformNode {
                                // The ground and yaw source: the unit, or a mount child's host.
                                unit: mount_body.map_or(entity, |mb| mb.host),
                                model: entity,
                                spec,
                                corpse_box: None,
                            },
                        );
                    }
                    setup_skinned_instance(
                        &mut commands,
                        &mut palettes,
                        entity,
                        joints_root,
                        d,
                        skins,
                        super::equipment::ATTACH_SLOTS as u32,
                    )
                }
                // A fresh corpse skins, or its Death pose would stand in bind pose; a bone pile, a
                // static prop with no sequence, takes no palette slot.
                (EntityKind::Corpse, Some(d))
                    if !d.skeleton.joints.is_empty() && d.animations.is_some() =>
                {
                    // The corpse transforms its model as a unit does, on its own held normal
                    // (`0x7068d0`): Dead holds Death, whose flags tilt it fully.
                    let joints_root = d.conform_spec().filter(|_| world).map_or(entity, |spec| {
                        super::conform::spawn_node(
                            &mut commands,
                            entity,
                            super::conform::ConformNode {
                                unit: entity,
                                model: entity,
                                spec,
                                corpse_box: Some(d.bbox_local),
                            },
                        )
                    });
                    setup_skinned_instance(
                        &mut commands,
                        &mut palettes,
                        entity,
                        joints_root,
                        d,
                        skins,
                        0,
                    )
                }
                // An animated GameObject skins like a creature. A door, button or chest
                // (`go_animates`) runs the `GAMEOBJECT_STATE` machine; any other (a mailbox's
                // flags, a windmill) plays the loader idle the reference arms on every M2 instance,
                // which `ModelAnimations::idle_clip` picks: id 0 through the playable lookup, else
                // the first clip. One whose idle holds its rest pose with no global sequence
                // (`DoodadAnimTier::Static`) keeps the static mesh.
                (EntityKind::GameObject, Some(d))
                    if !d.skeleton.joints.is_empty() && d.animations.is_some() =>
                {
                    let state_machine = go_state_machine;
                    let ambient = !matches!(
                        benilla_world::doodad_anim::classify(&d.skeleton, d.animations.as_ref()),
                        benilla_world::doodad_anim::DoodadAnimTier::Static
                    );
                    // A state GO whose sequences pose no bone gets no rig, only the clock below.
                    let poses = d
                        .animations
                        .as_ref()
                        .is_some_and(|a| a.clips.iter().any(|c| c.poses_bones));
                    ((state_machine && poses) || ambient)
                        .then(|| {
                            setup_skinned_instance(
                                &mut commands,
                                &mut palettes,
                                entity,
                                entity,
                                d,
                                skins,
                                0,
                            )
                        })
                        .flatten()
                }
                _ => None,
            };
            // The sequence clock, rigged or not. Static models with no `ModelAnimations` (or no
            // clips) keep their loader-idle sequence bounds for the mouse trace's sphere test
            // (`0x81cff0`).
            if matches!(
                net.kind,
                EntityKind::Unit | EntityKind::Player | EntityKind::GameObject | EntityKind::Corpse
            ) {
                let anims = dm.and_then(|d| d.animations.as_ref());
                if let Some(anims) = anims {
                    arm_sequence_clock(
                        &mut commands,
                        entity,
                        anims,
                        net.kind,
                        go_state_machine,
                        world,
                    );
                }
                if world && anims.and_then(ModelAnimations::idle_clip).is_none() {
                    if let Some((center, radius)) = dm.and_then(|d| d.idle_seq_bounds) {
                        commands
                            .entity(entity)
                            .insert(super::IdleSeqBounds { center, radius });
                    }
                }
            }
            // The parent model's attachment visibility tracks, sampled by the child walk's gate.
            if let Some(d) = dm {
                commands
                    .entity(entity)
                    .insert(benilla_world::scene_list::AttachmentVisibility(
                        d.attachment_visibility.clone(),
                    ));
            }
            // The attachment points and event markers that held items and other riders hang from.
            if let (Some(rb), Some(d)) = (&skin, dm) {
                // The first marker of an ident wins, as the reference's scan returns it: character
                // models carry six `$CSD` records.
                let mut markers = std::collections::HashMap::new();
                for m in &d.markers {
                    markers.entry(m.ident).or_insert((m.bone, m.offset));
                }
                commands.entity(entity).insert(super::BoneAttach {
                    points: d
                        .attachments
                        .iter()
                        .map(|a| (a.id, (a.bone, a.offset)))
                        .collect(),
                    markers,
                });
                // The strafe counter-twist on the SpineLow and Head key-bones; a model with neither
                // gets none.
                let nb = d.skeleton.joints.len();
                let in_range = |b: Option<u16>| b.filter(|&i| (i as usize) < nb);
                let (spine, head) = (
                    in_range(d.skeleton.spine_bone),
                    in_range(d.skeleton.head_bone),
                );
                if spine.is_some() || head.is_some() {
                    commands
                        .entity(entity)
                        .insert(crate::creature_anim::BodyTwist::new(spine, head));
                }
                // The wheel mask (`0x715fd0`): the wheel key-bones this model carries, each at its
                // bind pivot; a model with none gets no wheels.
                let wheels = d.skeleton.wheel_bones.iter().flatten().filter_map(|&b| {
                    in_range(Some(b)).and_then(|b| Some((b, rb.pose.bind_pivot(b)?)))
                });
                if let Some(wheels) = crate::creature_anim::Wheels::new(wheels) {
                    commands.entity(entity).insert(wheels);
                }
            }
            // The worn geoset selectors, the helm's hide-mask rows included.
            let equip_geosets = equip_geosets(
                displays.as_deref(),
                &equip,
                worn.cloak,
                worn.helm,
                worn.tabard_preview,
            );
            let visible_geosets = look.as_ref().and_then(|l| {
                let cg = characters.as_deref()?;
                Some(cg.0.visible_geosets(
                    l.race,
                    l.sex,
                    l.hair_style,
                    l.facial_hair,
                    l.eye_glow(sections.as_deref()),
                    &equip_geosets,
                ))
            });
            let char_mats = match look.as_ref() {
                Some(l) => build_char_skin_materials(
                    l,
                    body_tex,
                    worn.cloak,
                    displays.as_deref(),
                    sections.as_deref(),
                    parts,
                    &asset_server,
                    &mut mats,
                ),
                None => (None, None, None, (None, None)),
            };
            // Whether a part armed an appear-fade, mirrored onto the root so a held item that
            // spawns later joins the ramp.
            let mut unit_will_fade = false;
            let inst_slot = skin.as_ref().map_or(0, |rb| rb.slot);
            // The armed idle's authored CAaBox, the picker's volume for a skinned part: the bind
            // box can miss the drawn model (`DuelingFlag.m2` is modelled 9 yd up and its Stand
            // translates the root −9.124 to plant it).
            let idle_aabb = dm.and_then(|m| m.animations.as_ref()).and_then(|a| {
                let clip = a.first_seq.and_then(|i| a.clips.get(i))?;
                (clip.bounds_max.cmpgt(clip.bounds_min).all()).then(|| {
                    bevy::camera::primitives::Aabb::from_min_max(clip.bounds_min, clip.bounds_max)
                })
            });
            // The body's election bound: in a sealed WMO room the reference submits no outdoor
            // object, so the cull needs one box per body (restated onto `WorldUnit::bound`). It
            // reads `idle_clip`, not `first_seq`, which is `None` for an idle at its rest pose and
            // would exempt the body; a degenerate authored box falls back to the bind extent.
            let election_bound = dm
                .and_then(|m| m.animations.as_ref())
                .and_then(|a| a.idle_clip())
                .filter(|c| c.bounds_max.cmpgt(c.bounds_min).all())
                .map(|c| bevy::camera::primitives::Aabb::from_min_max(c.bounds_min, c.bounds_max))
                .or_else(|| union_aabb(model.unwrap_or_default().iter().filter_map(|p| p.aabb)));
            if let Some(aabb) = election_bound.filter(|_| world) {
                commands.entity(entity).insert(super::ModelBound(aabb));
            }
            // A GameObject links to its WMO rooms from its collision-box centre and by its header
            // box (`0x7438e0`).
            if world && net.kind == EntityKind::GameObject {
                if let Some(d) = dm.filter(|_| named_a_model) {
                    commands.entity(entity).insert(super::LinkAnchor(
                        benilla_world::world_unit::ObjectLink {
                            anchor: d.link_center_local,
                            bbox: d.bbox_local,
                        },
                    ));
                }
            }
            // A billboard card rides its live joint, so card anchors resolve here, over the spawn
            // loop's geoset predicate: a hidden variant's card bone spawns no anchor.
            let card_anchors: std::collections::HashMap<u16, Entity> = match skin.as_mut() {
                Some(rb) => parts
                    .iter()
                    .filter(|part| {
                        !visible_geosets
                            .as_ref()
                            .is_some_and(|vis| !vis.contains(&part.geoset_id))
                    })
                    .filter_map(|part| part.billboard.as_ref().map(|b| b.bone))
                    .filter_map(|bone| {
                        rb.pose
                            .anchor_for(&mut commands, entity, bone)
                            .map(|a| (bone, a))
                    })
                    .collect(),
                None => std::collections::HashMap::new(),
            };
            let ramps = fade_gate.allows(entity, net.kind, stores.get(entity).ok());
            let mounted_by = mount_body.map(|mount| mount.host);
            let rooms = match dm.map(|d| &d.handle) {
                Some(ModelHandle::Wmo(h)) => wmos.get(h).map(|m| &m.submesh_group[..]),
                _ => None,
            };
            let dress = PartDress {
                rooms,
                scene,
                unit: entity,
                mounted_by,
                kind,
                char_mats: &char_mats,
                object: &object,
                inst_slot,
                rigged: skin.is_some(),
                anchors: card_anchors,
                idle_aabb,
                now,
                // A fresh visual fades in when `0x716650` holds; a rebuild (`Reattached`: a mount
                // transition, a display swap) or a unit failing `0x716650` spawns steady.
                // A frame's model has no appear ramp: the world object's fade is the world's.
                fade: if reattached || !ramps || !world {
                    JoinedFade::Steady
                } else {
                    JoinedFade::Pending {
                        since: now,
                        arrived,
                    }
                },
            };
            // The shown batches spawn as material groups (`merge`).
            let shows = |part: &super::EntityPart| {
                visible_geosets
                    .as_ref()
                    .is_none_or(|vis| vis.contains(&part.geoset_id))
            };
            let mut groups =
                merge::guard_groups(merge::group_parts(parts, shows), parts, &char_mats);
            if let Some(rooms) = rooms {
                groups = merge::split_rooms(groups, rooms);
            }
            for group in &groups {
                let forms = merged.forms(parts, group, &mut meshes);
                let part = merge::group_part(parts, group, forms);
                unit_will_fade |= spawn_group(
                    &mut commands,
                    &part,
                    group,
                    &dress,
                    &mut dress::OwnMats {
                        store: mats.materials(),
                        uv: &mut uv_reg,
                        tint: &mut tint_reg,
                        table: &mut anim_table,
                    },
                );
            }
            // A `Reattached` rebuild drops any in-flight fade, as its parts spawned steady.
            if unit_will_fade {
                commands.entity(entity).insert(
                    benilla_world::model_fade::UnitAppearFade::Pending {
                        since: now,
                        arrived,
                    },
                );
            } else if reattached {
                commands
                    .entity(entity)
                    .remove::<benilla_world::model_fade::UnitAppearFade>();
            }
            // The true scale short of the mount (`0x71c0e0`): model scale × `SCALE_X`; a game
            // object's is `SCALE_X` alone (`0x4d5f90`).
            let placement = if let Ok(mut t) = transforms.get_mut(entity) {
                t.scale = Vec3::splat(super::model_scale::true_scale(net, model_scale));
                *t
            } else {
                Transform::default()
            };
            // What the visual was dressed with, for `redress_player_looks` to diff.
            if let (EntityKind::Player | EntityKind::Unit, Some(e)) = (net.kind, equipment) {
                commands
                    .entity(entity)
                    .insert(super::equipment::AppliedEquipment(*e));
            }
            // The camera's framing pivot, model-local, before scale.
            commands
                .entity(entity)
                .insert(dm.map_or_else(CameraPivot::default, |d| d.camera_pivot));
            // The overhead fallback for a model with no PlayerName attachment.
            if world {
                commands.entity(entity).insert(super::OverheadFallback(
                    dm.map(|d| d.bbox_z_local).unwrap_or(0.0),
                ));
            }
            // Emitters ride their host bone's anchor, origin rebased into the bone frame
            // (`position − pivot`), as a doodad's do; an unrigged model's follow the entity.
            // The scene animate list's membership gates the tick (`0x821bfd` -> `0x828a00`).
            // A frame's unit is in no list of the world's: its effects follow its own scene.
            let link_root = (world
                && matches!(
                    net.kind,
                    EntityKind::Unit | EntityKind::Player | EntityKind::GameObject
                ))
            .then_some(entity);
            // A still's scene steps no particle ([`super::frame_scene::SceneOf::ticks_effects`]).
            let effects = scene.ticks_effects();
            {
                for em in emitters.iter().filter(|_| effects) {
                    let owner = skin
                        .as_mut()
                        .and_then(|rb| rb.pose.anchor_for(&mut commands, entity, em.def.bone))
                        .map_or((entity, [0.0; 3]), |j| (j, em.bone_pivot));
                    let spawned = particles::spawn_emitter(
                        &mut commands,
                        em,
                        placement,
                        particles::EmitterFrames {
                            owner: Some(owner),
                            // The cloud sorts at the unit; bones compose births only, and a
                            // world-mode particle is frozen at birth.
                            anchor: Some(entity),
                            // The unit's model is the emitter's model: free the pool with it.
                            on_owner_loss: particles::OwnerLoss::Free,
                            // The unit's render alpha multiplies its clouds.
                            alpha: Some(entity),
                            // The entity is the light node, filled whether or not a batch reads
                            // it; a lit emitter consumes it as a lit batch does. A frame's unit is
                            // no world light node.
                            light_node: world.then_some(entity),
                            sort_group: Some(mounted_by.unwrap_or(entity).to_bits()),
                            sort_host: mounted_by,
                            link_root,
                        },
                        // Rate and enable read the instance's playing sequence.
                        particles::EmitClock::Host(entity),
                    );
                    if let Some(e) = spawned {
                        scene.place(&mut commands, e);
                    }
                }
            }
            // The model's point lights ride their bones, as the reference re-registers each at its
            // live bone every frame. Their anchors resolve first: the call holds `commands`.
            let light_anchors: std::collections::HashMap<i16, Entity> = model_lights
                .iter()
                .filter(|l| l.spawns())
                .filter_map(|l| {
                    let bone = u16::try_from(l.def.bone).ok()?;
                    let rb = skin.as_mut()?;
                    rb.pose
                        .anchor_for(&mut commands, entity, bone)
                        .map(|a| (l.def.bone, a))
                })
                .collect();
            // A carried light lights the world's scene; a frame's unit spawns none into it.
            if world {
                super::spawn_carried_lights(
                    &mut commands,
                    model_lights,
                    entity,
                    Some(entity),
                    |bone| light_anchors.get(&bone).copied(),
                );
            }
            // Ribbon trails, on the same host-bone ride; each despawns with its owner.
            {
                for rb in dm
                    .map(|d| d.ribbons.as_slice())
                    .unwrap_or_default()
                    .iter()
                    .filter(|_| effects)
                {
                    let (owner, use_pivot) = skin
                        .as_mut()
                        .and_then(|build| build.pose.anchor_for(&mut commands, entity, rb.def.bone))
                        .map_or((entity, false), |j| (j, true));
                    // The `+0xc0` enable gate reads the instance's live sequence: a GameObject
                    // changes state under its own trails.
                    let spawned = benilla_world::ribbons::spawn_ribbon_linked(
                        &mut commands,
                        rb,
                        owner,
                        use_pivot,
                        placement.scale.max_element(),
                        benilla_world::ribbons::RibbonSeq::Host(entity),
                        // The unit's own render alpha gates its trail.
                        Some(entity),
                        // Entity-owned, no placed doodad.
                        false,
                        link_root,
                        Some((
                            mounted_by.unwrap_or(entity).to_bits(),
                            benilla_world::model_render::SortOrigin::Entity(
                                mounted_by.unwrap_or(entity),
                            ),
                        )),
                    );
                    if let Some(e) = spawned {
                        scene.place(&mut commands, e);
                    }
                }
            }
            // The pose lands last, with every anchor the build resolved into it.
            if let Some(rb) = skin {
                commands.entity(entity).insert(rb.pose);
            }
            // A GameObject with a hull collides; an anchored transport stays Kinematic, as its arm
            // labelled it, since its body moves every frame.
            if world && matches!(net.kind, EntityKind::GameObject) {
                if let Some(col) = dm.and_then(|d| d.collider.clone()) {
                    let body = if anchored {
                        RigidBody::Kinematic
                    } else {
                        RigidBody::Static
                    };
                    commands.entity(entity).insert((body, col));
                    // This lane bypasses the streamer's attach queue, so it stamps the collider
                    // set itself.
                    collider_epoch.bump();
                }
                if let Some(surface) = dm.and_then(|d| d.decal_surface.clone()) {
                    commands
                        .entity(entity)
                        .insert(benilla_world::decal::PosedDecalSurface(surface));
                }
            }
        } else {
            // A debug cube (a player cyan, an NPC red, lifted onto the ground) for a display that
            // named no model, a gap of ours. One that named a model draws what it built, maybe
            // nothing: every type reaches the same batch loop, and its trip count is the view's
            // texUnit count.
            let fallback = match net.kind {
                // A frame shows no stand-in for a gap of ours.
                _ if named_a_model || !world => None,
                EntityKind::Player => {
                    Some((assets.player_mat.clone(), assets.player_mesh.clone(), 1.0))
                }
                EntityKind::Unit => Some((assets.npc_mat.clone(), assets.mesh.clone(), 2.0)),
                EntityKind::GameObject => {
                    debug!(
                        "gameobject (display {:?}) has no usable model — not rendering",
                        net.display_id
                    );
                    None
                }
                // A model-less corpse draws nothing, as the reference's null-row legs do; a
                // DynamicObject's look is its spell's area effect.
                EntityKind::Corpse => {
                    debug!(
                        "corpse (display {:?}) has no usable model — not rendering",
                        net.display_id
                    );
                    None
                }
                EntityKind::DynamicObject | EntityKind::Other => None,
            };
            if let Some((material, mesh, lift)) = fallback {
                // Pickable, so a model-less unit can still be targeted.
                let object = WorldObject {
                    kind: ModelKind::Creature,
                    label: format!("{:?} (no model)", net.kind),
                    id: net.display_id.unwrap_or(0),
                    detail: String::new(),
                };
                commands.entity(entity).with_children(|parent| {
                    parent.spawn((
                        Mesh3d(mesh),
                        MeshMaterial3d(material),
                        Transform::from_translation(Vec3::Y * lift),
                        object,
                        benilla_world::interact::CreaturePickPart,
                        // No `RenderSubmesh`: the picker casts against the cube's box.
                        benilla_world::interact::PickBox,
                        // Counted by `WOW_UNIT_VISUALS`.
                        super::FallbackCube,
                    ));
                });
            }
        }
        // The hull of the model it showed goes with that model: a display without one is not solid.
        if collides
            && matches!(net.kind, EntityKind::GameObject)
            && dm.is_none_or(|d| d.collider.is_none())
        {
            commands.entity(entity).remove::<Collider>();
        }
        // The mount the visual was built on, for `reseat_mounts` to diff; stamped on a cube too,
        // so a model-less unit never churns.
        if matches!(net.kind, EntityKind::Unit | EntityKind::Player) {
            let applied = stores
                .get(entity)
                .map_or(0, |s| s.0.unit_mount_display_id());
            commands
                .entity(entity)
                .insert(super::mount::AppliedMount(applied));
            // The unit visibility check's verdict (`0x730fa4`-`0x730fd9`), kept by the
            // pre-animate's base-model pass over the world's units.
            if world {
                commands
                    .entity(entity)
                    .insert(benilla_world::model_render::UnitModelHidden::default());
            }
        }
        // The world's animate list membership, which the world's culls write; a frame's unit is
        // on its own scene's list, never the world's.
        if world {
            commands
                .entity(entity)
                .insert(benilla_world::scene_list::SceneAnimLinked::default());
        }
        commands
            .entity(entity)
            .insert(VisualAttached)
            // The display the visual was built with, for `refresh_live_display` to diff.
            .insert(super::live_display::AppliedDisplay(net.display_id))
            .remove::<(
                super::equipment::Reattached,
                super::live_display::ShownRebuild,
            )>();
    }
}

/// The union of a model's part boxes, its bind-pose extent: the election bound when the idle
/// authors no CAaBox. Over-large only admits, never hides.
fn union_aabb(
    boxes: impl Iterator<Item = bevy::camera::primitives::Aabb>,
) -> Option<bevy::camera::primitives::Aabb> {
    let mut boxes = boxes;
    let first = boxes.next()?;
    let (mut min, mut max) = (first.min(), first.max());
    for b in boxes {
        min = min.min(b.min());
        max = max.max(b.max());
    }
    Some(bevy::camera::primitives::Aabb::from_min_max(
        Vec3::from(min),
        Vec3::from(max),
    ))
}

/// Whether `path`'s file is the model 12340 flags at the entity's create, the name matched without
/// case (`0x781c41`).
fn is_stalker(path: &str) -> bool {
    path.rsplit(['/', '\\'])
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case("InvisibleStalker.m2"))
}

/// A display model's asset path as an inspector label, empty without one.
fn display_label(handle: &ModelHandle) -> String {
    let path = match handle {
        ModelHandle::M2(h) => h.path(),
        ModelHandle::Wmo(h) => h.path(),
        ModelHandle::None => None,
    };
    path.map(|p| p.path().to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::net::NetEntity;
    use benilla_assets::{ModelJoint, ModelSkeleton};
    use benilla_world::entity_shade::GroundShade;
    use benilla_world::rig_anim::AnimPlayer;
    use bevy::ecs::world::CommandQueue;
    use bevy::mesh::skinning::SkinnedMeshInverseBindposes;

    /// The stalker model is told by its file name alone (`0x781c41`), in any folder and case.
    #[test]
    fn the_stalker_is_told_by_its_file_name() {
        assert!(is_stalker("creature/invisiblestalker/invisiblestalker.m2"));
        assert!(is_stalker(r"World\InvisibleStalker.M2"));
        assert!(!is_stalker("creature/invisiblestalker/other.m2"));
        assert!(!is_stalker("creature/a/notinvisiblestalker.m2"));
    }

    /// The smallest rig `setup_skinned_instance` builds.
    fn one_bone(ibps: &mut Assets<SkinnedMeshInverseBindposes>) -> DisplayModel {
        DisplayModel {
            skeleton: ModelSkeleton {
                joints: vec![ModelJoint {
                    parent: -1,
                    local_translation: Vec3::ZERO,
                    billboard: None,
                    parent_arm: None,
                }],
                spine_bone: None,
                head_bone: None,
                wheel_bones: [None; 8],
            },
            inverse_bindposes: Some(
                ibps.add(SkinnedMeshInverseBindposes::from(vec![Mat4::IDENTITY])),
            ),
            ..super::super::display::empty_shell()
        }
    }

    /// A model frame's copy gets the world's sequence clock (its player and animations) but
    /// no unit driver: the frame arms its copy (`0x59768f`), and the world unit's state is the
    /// world unit's alone. A world unit of the same model gets its driver.
    #[test]
    fn a_frames_unit_keeps_the_sequence_clock_and_takes_no_unit_driver() {
        let anims = ModelAnimations {
            clips: Vec::new(),
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        };
        let mut world = World::new();
        for (in_world, driven) in [(true, true), (false, false)] {
            let entity = world.spawn_empty().id();
            let mut queue = CommandQueue::default();
            let mut commands = Commands::new(&mut queue, &world);
            arm_sequence_clock(
                &mut commands,
                entity,
                &anims,
                EntityKind::Player,
                false,
                in_world,
            );
            queue.apply(&mut world);
            let e = world.entity(entity);
            assert!(e.contains::<AnimPlayer>() && e.contains::<ModelAnimations>());
            assert_eq!(e.contains::<AnimDriver>(), driven, "world={in_world}");
        }
    }

    /// A body with nothing to skin takes no `RigStarved` either, or `heal_rig_starved` would
    /// rebuild it for ever.
    #[test]
    fn a_body_that_skins_nothing_takes_the_rig_without_a_slot() {
        use benilla_world::rig_palette::{RigPalettes, RigSkin, RigStarved};

        let mut app = App::new();
        app.init_resource::<RigPalettes>()
            .init_resource::<Assets<SkinnedMeshInverseBindposes>>();
        let mut ibps = app
            .world_mut()
            .remove_resource::<Assets<SkinnedMeshInverseBindposes>>()
            .unwrap();
        let d = one_bone(&mut ibps);

        for (skins, want_slot) in [(false, false), (true, true)] {
            let mut world = std::mem::take(app.world_mut());
            let entity = world.spawn_empty().id();
            let mut palettes = world.remove_resource::<RigPalettes>().unwrap();
            let build = {
                let mut queue = CommandQueue::default();
                let mut commands = Commands::new(&mut queue, &world);
                let build = setup_skinned_instance(
                    &mut commands,
                    &mut palettes,
                    entity,
                    entity,
                    &d,
                    skins,
                    0,
                );
                queue.apply(&mut world);
                build
            };
            world.insert_resource(palettes);
            assert!(
                build.is_some(),
                "the pose is built either way (skins={skins})"
            );
            let e = world.entity(entity);
            assert_eq!(
                e.contains::<RigSkin>(),
                want_slot,
                "skins={skins} ⇒ palette slot {want_slot}"
            );
            assert!(
                !e.contains::<RigStarved>(),
                "skins={skins}: a table with room never starves — and a body that skins nothing \
                 must never ask to be healed"
            );
            *app.world_mut() = world;
        }
    }
    /// A unit torn down before its visual built gets none: the reference frees it at once, so the
    /// build would run commands on an entity `apply_despawn_fade` has despawned by the time they
    /// apply.
    /// The build's resources, with no model tables: every unit builds as the cube.
    fn build_app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<benilla_assets::materials::WowModelMaterial>();
        init_build(app.world_mut());
        app
    }

    /// What the build reads beside the asset server, where `world` lacks it.
    pub(in crate::entities) fn init_build(world: &mut World) {
        world.init_resource::<Assets<Image>>();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<benilla_assets::materials::WowModelMaterial>>();
        world.init_resource::<Assets<benilla_assets::WmoModel>>();
        world.init_resource::<benilla_world::model_render::ModelMaterials>();
        world.init_resource::<super::super::corpse::BonesModels>();
        world.init_resource::<SkinComposites>();
        world.init_resource::<merge::MergedFormsCache>();
        world.init_resource::<benilla_world::doodad_anim::UvAnimMaterials>();
        world.init_resource::<benilla_world::doodad_anim::TintAnimMaterials>();
        world.init_resource::<benilla_world::mat_anim_table::MatAnimTable>();
        world.init_resource::<benilla_world::rig_palette::RigPalettes>();
        world.init_resource::<benilla_world::collision::ColliderEpoch>();
        world.insert_resource(CubeAssets {
            mesh: Handle::default(),
            player_mesh: Handle::default(),
            player_mat: Handle::default(),
            npc_mat: Handle::default(),
        });
    }

    /// A mount and its rider are one chain of models (`0x73d793`), so the mount's batches, clouds
    /// and trails rank among the rider's.
    #[test]
    fn a_mount_ranks_in_its_riders_transparent_order() {
        const DISPLAY: u32 = 7;
        let mut app = build_app();
        let part = |billboard| super::super::EntityPart {
            geometry: std::sync::Arc::new(benilla_formats::RenderSubmesh {
                sort: Some(Default::default()),
                ..Default::default()
            }),
            skinned_mesh: None,
            ..super::super::display_mirror_tests::part(billboard)
        };
        let (emitter, ribbon) = super::super::spell_fx::plain_effects();
        app.world_mut().insert_resource(Creatures {
            catalog: Default::default(),
            models: std::collections::HashMap::from([(
                DISPLAY,
                DisplayModel {
                    handle: ModelHandle::M2(Handle::default()),
                    parts: Some(vec![part(None), part(Some(0))]),
                    emitters: vec![emitter],
                    ribbons: vec![ribbon],
                    ..super::super::display::empty_shell()
                },
            )]),
        });
        app.add_systems(Update, attach_entity_visuals);
        let rider = app.world_mut().spawn_empty().id();
        app.world_mut().spawn((
            NetEntity {
                kind: EntityKind::Unit,
                display_id: Some(DISPLAY),
                scale: 1.0,
            },
            super::super::mount::MountBody { host: rider },
            Transform::default(),
            Visibility::default(),
        ));
        app.update();

        let world = app.world_mut();
        let top = Some(rider.to_bits());
        let groups: Vec<_> = world
            .query::<&benilla_world::model_render::M2BatchSort>()
            .iter(world)
            .map(|s| Some(s.group))
            .collect();
        assert_eq!(groups, [top; 2], "the batch and the card");
        let cloud = world
            .query::<&benilla_world::particles::ParticleEmitter>()
            .single(world)
            .expect("one emitter");
        assert_eq!((cloud.sort_group(), cloud.sort_host()), (top, Some(rider)));
        let trail = world
            .query::<&benilla_world::ribbons::RibbonTrail>()
            .single(world)
            .expect("one trail");
        assert_eq!(trail.sort_group(), top);
    }

    /// A round portrait's copy is a still: its scene is walked at the time it was made, never
    /// advanced, so each model's particle step is by zero (`0x828ccc`-`0x828cfe`, the model's time
    /// taken from the scene at `0x834828`; no `0x81c9c0` in the portrait) and its body model's own
    /// emitters (`0x828eca` → `0x8309c0`) and ribbons (`0x828e8a`) give nothing. The still's body
    /// spawns its batch and card but no cloud or trail; a pane's copy of the same display, whose
    /// scene advances (`0x960313`), spawns both.
    #[test]
    fn a_stills_body_spawns_no_cloud_or_trail() {
        use super::super::frame_scene::{FrameBody, FrameClock};
        use bevy::camera::visibility::RenderLayers;
        const DISPLAY: u32 = 7;
        let mut app = build_app();
        let part = |billboard| super::super::EntityPart {
            geometry: std::sync::Arc::new(benilla_formats::RenderSubmesh {
                sort: Some(Default::default()),
                ..Default::default()
            }),
            skinned_mesh: None,
            ..super::super::display_mirror_tests::part(billboard)
        };
        let (emitter, ribbon) = super::super::spell_fx::plain_effects();
        app.world_mut().insert_resource(Creatures {
            catalog: Default::default(),
            models: std::collections::HashMap::from([(
                DISPLAY,
                DisplayModel {
                    handle: ModelHandle::M2(Handle::default()),
                    parts: Some(vec![part(None), part(Some(0))]),
                    emitters: vec![emitter],
                    ribbons: vec![ribbon],
                    ..super::super::display::empty_shell()
                },
            )]),
        });
        app.add_systems(Update, attach_entity_visuals);
        let framed = |app: &mut App, clock: FrameClock| {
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
        let pane = framed(&mut app, FrameClock::Live);
        let still = framed(&mut app, FrameClock::Still);
        app.update();

        let world = app.world_mut();
        let mut groups: Vec<_> = world
            .query::<&benilla_world::model_render::M2BatchSort>()
            .iter(world)
            .map(|s| s.group)
            .collect();
        groups.sort_unstable();
        let mut want = vec![
            pane.to_bits(),
            pane.to_bits(),
            still.to_bits(),
            still.to_bits(),
        ];
        want.sort_unstable();
        assert_eq!(groups, want, "each copy draws the batch and the card");
        let clouds: Vec<_> = world
            .query::<&benilla_world::particles::ParticleEmitter>()
            .iter(world)
            .map(|c| c.sort_group())
            .collect();
        assert_eq!(clouds, [Some(pane.to_bits())], "the pane's cloud alone");
        let trails: Vec<_> = world
            .query::<&benilla_world::ribbons::RibbonTrail>()
            .iter(world)
            .map(|t| t.sort_group())
            .collect();
        assert_eq!(trails, [Some(pane.to_bits())], "the pane's trail alone");
    }

    /// A model frame's unit is built by the world's dressing path (12340 builds a frame's model
    /// with the world's model code, in the frame's own scene, `0x81c080`/`0x81f970`): the same
    /// batches, card, cloud and trail as a world unit of that display, each on the frame's layer,
    /// and none of the world scene's marks, so no world system reads it. The world unit beside it
    /// is built as before, with every one of those marks, so their absence on the frame's unit is
    /// the scene's doing and not the display's. A GameObject of the same model stands beside each,
    /// for the marks only an object gets, and the appear ramp arms after the build, so the fade it
    /// starts is on the world's parts and not on the frame's.
    #[test]
    fn a_frame_unit_is_dressed_by_the_world_path_on_its_frames_layer_alone() {
        use benilla_world::interact::{CreaturePickPart, GoPickPart, PickMesh};
        use benilla_world::model_fade::{PendingAppearFade, RenderFade, UnitAppearFade};
        use benilla_world::model_render::{BaseModelPart, ModelPart, UnitModelHidden};
        use benilla_world::scene_list::{SceneAnimLinked, SceneBounds};
        use bevy::camera::visibility::RenderLayers;

        const DISPLAY: u32 = 7;
        let mut app = build_app();
        // Each batch has an interior twin, a blend twin and a box, so a world unit's batches take
        // the interior light and the appear fade, and its root the model bound.
        let part = |billboard| super::super::EntityPart {
            geometry: std::sync::Arc::new(benilla_formats::RenderSubmesh {
                sort: Some(Default::default()),
                ..Default::default()
            }),
            skinned_mesh: None,
            material_interior: Some(Handle::default()),
            fade_blend: Some(Handle::default()),
            aabb: Some(bevy::camera::primitives::Aabb::from_min_max(
                Vec3::splat(-1.0),
                Vec3::ONE,
            )),
            ..super::super::display_mirror_tests::part(billboard)
        };
        // The object's model has a hull, so a world object of it collides.
        let model = |collider: Option<Collider>| {
            let (emitter, ribbon) = super::super::spell_fx::plain_effects();
            DisplayModel {
                handle: ModelHandle::M2(Handle::default()),
                parts: Some(vec![part(None), part(Some(0))]),
                emitters: vec![emitter],
                ribbons: vec![ribbon],
                collider,
                ..super::super::display::empty_shell()
            }
        };
        app.world_mut().insert_resource(Creatures {
            catalog: Default::default(),
            models: std::collections::HashMap::from([(DISPLAY, model(None))]),
        });
        app.world_mut().insert_resource(GameObjects {
            wanted: None,
            catalog: benilla_formats::GameObjectCatalog::from_models(Default::default()),
            models: std::collections::HashMap::from([(
                DISPLAY,
                model(Some(Collider::cuboid(1.0, 1.0, 1.0))),
            )]),
        });
        // Nothing covers the world, so the ramp arms each pending fade at once.
        app.init_resource::<benilla_world::view::Viewer>();
        app.add_systems(
            Update,
            (
                attach_entity_visuals,
                benilla_world::model_fade::arm_appear_fade,
            )
                .chain(),
        );
        let net = NetEntity {
            kind: EntityKind::Unit,
            display_id: Some(DISPLAY),
            scale: 1.0,
        };
        let object = NetEntity {
            kind: EntityKind::GameObject,
            ..net
        };
        let layer = RenderLayers::layer(9);
        let spawn_framed = |app: &mut App, net: NetEntity| {
            app.world_mut()
                .spawn((
                    super::super::frame_scene::FrameBody {
                        net,
                        layer: layer.clone(),
                        source: None,
                    },
                    Transform::default(),
                    Visibility::default(),
                ))
                .id()
        };
        let framed = spawn_framed(&mut app, net);
        let framed_object = spawn_framed(&mut app, object);
        let spawn_world = |app: &mut App, net: NetEntity| {
            app.world_mut()
                .spawn((net, Transform::default(), Visibility::default()))
                .id()
        };
        let in_world = spawn_world(&mut app, net);
        let world_object = spawn_world(&mut app, object);
        app.update();

        let world = app.world_mut();
        // Every entity of a unit's model: its batches and anchors under it, and the card, cloud and
        // trail the build spawns at the root, which name their unit by their sort group.
        let mut of_unit = |unit: Entity| -> Vec<Entity> {
            let mut out: Vec<Entity> = world
                .query::<(Entity, &ChildOf)>()
                .iter(world)
                .filter(|(_, c)| c.parent() == unit)
                .map(|(e, _)| e)
                .collect();
            let group = Some(unit.to_bits());
            out.extend(
                world
                    .query::<(Entity, &benilla_world::model_render::M2BatchSort)>()
                    .iter(world)
                    .filter(|(_, s)| Some(s.group) == group)
                    .map(|(e, _)| e),
            );
            out.extend(
                world
                    .query::<(Entity, &benilla_world::particles::ParticleEmitter)>()
                    .iter(world)
                    .filter(|(_, c)| c.sort_group() == group)
                    .map(|(e, _)| e),
            );
            out.extend(
                world
                    .query::<(Entity, &benilla_world::ribbons::RibbonTrail)>()
                    .iter(world)
                    .filter(|(_, t)| t.sort_group() == group)
                    .map(|(e, _)| e),
            );
            out.sort();
            out.dedup();
            out
        };
        let framed_parts = of_unit(framed);
        let world_parts = of_unit(in_world);
        let framed_object_parts = of_unit(framed_object);
        let world_object_parts = of_unit(world_object);
        let kinds = |world: &mut World, es: &[Entity]| {
            let mut n = [0usize; 4];
            for &e in es {
                let e = world.entity(e);
                n[0] += usize::from(e.contains::<ModelPart>());
                n[1] += usize::from(e.contains::<benilla_world::billboard::BillboardCard>());
                n[2] += usize::from(e.contains::<benilla_world::particles::ParticleEmitter>());
                n[3] += usize::from(e.contains::<benilla_world::ribbons::RibbonTrail>());
            }
            n
        };
        assert_eq!(
            kinds(world, &framed_parts),
            [2, 1, 1, 1],
            "two batches (the mesh and the card), a card, a cloud and a trail"
        );
        assert_eq!(kinds(world, &world_parts), kinds(world, &framed_parts));
        assert_eq!(
            kinds(world, &framed_object_parts),
            kinds(world, &framed_parts)
        );
        assert_eq!(
            kinds(world, &world_object_parts),
            kinds(world, &framed_parts)
        );

        for &e in framed_parts.iter().chain(&framed_object_parts) {
            let e = world.entity(e);
            if e.contains::<ModelPart>()
                || e.contains::<benilla_world::particles::ParticleEmitter>()
                || e.contains::<benilla_world::ribbons::RibbonTrail>()
            {
                assert_eq!(
                    e.get::<RenderLayers>(),
                    Some(&layer),
                    "on the frame's layer"
                );
            }
            assert!(
                e.contains::<benilla_world::scene_list::FrameSceneMember>(),
                "the world scene's walk passes over it"
            );
            assert!(
                !(e.contains::<PickMesh>()
                    || e.contains::<CreaturePickPart>()
                    || e.contains::<GoPickPart>()
                    || e.contains::<BaseModelPart>()
                    || e.contains::<benilla_world::interior::InteriorLit>()
                    || e.contains::<PendingAppearFade>()
                    || e.contains::<RenderFade>()
                    || e.contains::<crate::portrait::PortraitPart>()
                    || e.contains::<crate::portrait::PortraitBillboard>()),
                "no world scene's mark on a frame's part"
            );
        }
        // Each part mark asserted absent above is on a world model of the same display: the
        // unit's, or the object's for the object's pick mark. The ramp has armed the world parts'
        // pending fades, so `RenderFade` stands for `PendingAppearFade`, which the frame's parts
        // never had to arm from.
        type MarkTest = fn(&EntityRef) -> bool;
        let marks: [(&str, &[Entity], MarkTest); 8] = [
            ("PickMesh", &world_parts, |e| e.contains::<PickMesh>()),
            ("CreaturePickPart", &world_parts, |e| {
                e.contains::<CreaturePickPart>()
            }),
            ("GoPickPart", &world_object_parts, |e| {
                e.contains::<GoPickPart>()
            }),
            ("BaseModelPart", &world_parts, |e| {
                e.contains::<BaseModelPart>()
            }),
            ("InteriorLit", &world_parts, |e| {
                e.contains::<benilla_world::interior::InteriorLit>()
            }),
            ("RenderFade", &world_parts, |e| e.contains::<RenderFade>()),
            ("PortraitPart", &world_parts, |e| {
                e.contains::<crate::portrait::PortraitPart>()
            }),
            ("PortraitBillboard", &world_parts, |e| {
                e.contains::<crate::portrait::PortraitBillboard>()
            }),
        ];
        for (mark, parts, has) in marks {
            assert!(
                parts.iter().any(|&e| has(&world.entity(e))),
                "the world model has {mark}"
            );
        }
        let root = world.entity(framed);
        assert!(root.contains::<VisualAttached>(), "built");
        assert!(
            root.contains::<crate::portrait::StageRig>(),
            "a stage's rig"
        );
        assert!(
            !(root.contains::<NetEntity>()
                || root.contains::<SceneBounds>()
                || root.contains::<SceneAnimLinked>()
                || root.contains::<GroundShade>()
                || root.contains::<UnitModelHidden>()
                || root.contains::<UnitAppearFade>()
                || root.contains::<benilla_world::interior::BodyBakeCenter>()
                || root.contains::<super::super::OverheadFallback>()
                || root.contains::<super::super::ModelBound>()),
            "no world object, and none of the world scene's marks"
        );

        // The world unit is the world's as before.
        for &e in &world_parts {
            let e = world.entity(e);
            assert!(
                e.get::<RenderLayers>().is_none(),
                "the world's default layer"
            );
            if e.contains::<ModelPart>() {
                assert!(e.contains::<PickMesh>() && e.contains::<CreaturePickPart>());
                assert!(e.contains::<BaseModelPart>());
            }
        }
        let root = world.entity(in_world);
        assert!(
            root.contains::<SceneBounds>()
                && root.contains::<SceneAnimLinked>()
                && root.contains::<GroundShade>()
                && root.contains::<UnitModelHidden>()
                && root.contains::<UnitAppearFade>()
                && root.contains::<benilla_world::interior::BodyBakeCenter>()
                && root.contains::<super::super::OverheadFallback>()
                && root.contains::<super::super::ModelBound>(),
            "the world unit has every root mark the frame's unit lacks"
        );
        // The object's root marks: on the world object, and on no frame's object.
        let object_marks = |e: &EntityRef| {
            [
                e.contains::<super::super::LinkAnchor>(),
                e.contains::<benilla_world::interior::ContainmentAttach>(),
                e.contains::<Collider>(),
            ]
        };
        assert_eq!(
            object_marks(&world.entity(world_object)),
            [true; 3],
            "the world object links, attaches by containment and collides"
        );
        let root = world.entity(framed_object);
        assert!(
            root.contains::<VisualAttached>(),
            "the frame's object is built"
        );
        assert_eq!(object_marks(&root), [false; 3], "no world object's mark");
        assert!(
            !(root.contains::<NetEntity>()
                || root.contains::<SceneBounds>()
                || root.contains::<SceneAnimLinked>()
                || root.contains::<GroundShade>()),
            "the frame's object is no world object"
        );
        // What a world-only system reads finds the world's unit and object alone.
        let mut nets: Vec<Entity> = world
            .query_filtered::<Entity, With<NetEntity>>()
            .iter(world)
            .collect();
        nets.sort();
        let mut expected = [in_world, world_object];
        expected.sort();
        assert_eq!(nets, expected);
    }

    #[test]
    fn a_torn_down_unit_is_not_built() {
        use benilla_world::model_fade::DespawnFade;

        let mut app = build_app();
        let mut spawn = |torn_down: bool| {
            let mut unit = app.world_mut().spawn(NetEntity {
                kind: EntityKind::Unit,
                display_id: None,
                scale: 1.0,
            });
            if torn_down {
                unit.insert(DespawnFade::default());
            }
            unit.id()
        };
        let (gone, kept, live) = (spawn(true), spawn(true), spawn(false));

        // The build's commands are queued, the fade's despawn of the unit with nothing fadeable
        // lands, then the queue applies: the order two unordered chains can interleave in.
        let world = app.world_mut();
        let mut build = IntoSystem::into_system(attach_entity_visuals);
        build.initialize(world);
        build
            .run_without_applying_deferred((), world)
            .expect("the build system runs");
        world.despawn(gone);
        build.apply_deferred(world);

        let kept = world.entity(kept);
        assert!(
            !kept.contains::<VisualAttached>(),
            "a torn-down unit has no visual"
        );
        assert!(!kept.contains::<benilla_world::interior::BodyBakeCenter>());

        assert!(
            world.entity(live).contains::<VisualAttached>(),
            "a live unit still builds"
        );
    }

    const NODE_DISPLAY: u32 = 9;

    /// The build over one empty model, for whatever wants it.
    fn node_app() -> App {
        let shell = || DisplayModel {
            handle: ModelHandle::M2(Handle::default()),
            parts: Some(Vec::new()),
            ..super::super::display::empty_shell()
        };
        let mut app = build_app();
        app.insert_resource(Creatures {
            catalog: Default::default(),
            models: std::collections::HashMap::from([(NODE_DISPLAY, shell())]),
        })
        .insert_resource(GameObjects {
            wanted: None,
            catalog: benilla_formats::GameObjectCatalog::from_models(Default::default()),
            models: std::collections::HashMap::from([(NODE_DISPLAY, shell())]),
        })
        .add_systems(Update, attach_entity_visuals);
        app
    }

    fn node_object(app: &mut App, kind: EntityKind) -> Entity {
        app.world_mut()
            .spawn((
                NetEntity {
                    kind,
                    display_id: Some(NODE_DISPLAY),
                    scale: 1.0,
                },
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[])),
                super::super::Equipment {
                    settled: true,
                    ..Default::default()
                },
                Transform::default(),
                Visibility::default(),
            ))
            .id()
    }

    /// Whether the world update steps an object's light node; `None` without one.
    fn steps(app: &App, object: Entity) -> Option<bool> {
        app.world()
            .get::<GroundShade>(object)
            .map(GroundShade::steps)
    }

    /// Units, players and GameObjects step their light nodes, and a corpse does not (`0x4f69ec`).
    #[test]
    fn a_corpses_light_node_is_never_stepped() {
        let mut app = node_app();
        for (kind, want) in [
            (EntityKind::Unit, true),
            (EntityKind::Player, true),
            (EntityKind::GameObject, true),
            (EntityKind::Corpse, false),
        ] {
            let object = node_object(&mut app, kind);
            app.update();
            assert_eq!(steps(&app, object), Some(want), "{kind:?}");
        }
    }

    /// A mount hangs from its rider's light node (`0x6e6f80`, `0x782350`): one called up takes the
    /// words its rider has, and a rider built after its mount takes the mount's. The node set here is
    /// one no unit is made with.
    #[test]
    fn a_mount_and_its_rider_share_a_light_node() {
        let mut app = node_app();
        let rider = node_object(&mut app, EntityKind::Player);
        app.update();
        app.world_mut()
            .entity_mut(rider)
            .insert(GroundShade::unstepped());
        let mount = node_object(&mut app, EntityKind::Unit);
        app.world_mut()
            .entity_mut(mount)
            .insert(super::super::mount::MountBody { host: rider });
        app.update();
        assert_eq!(steps(&app, mount), Some(false), "a mount called up");

        let mount = node_object(&mut app, EntityKind::Unit);
        let rider = node_object(&mut app, EntityKind::Player);
        app.world_mut().entity_mut(mount).insert((
            super::super::mount::MountBody { host: rider },
            GroundShade::unstepped(),
            VisualAttached,
            super::super::equipment::BoneAttach {
                points: Default::default(),
                markers: Default::default(),
            },
        ));
        app.world_mut().entity_mut(rider).insert((
            super::super::mount::MountChild(mount),
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID,
                NODE_DISPLAY,
            )])),
        ));
        app.update();
        assert_eq!(steps(&app, rider), Some(false), "a rider after its mount");
    }

    /// A GameObject is solid by the display it shows alone: one rebuilt on a display without a hull
    /// gives up the hull of the one before, and one with a hull takes its own.
    #[test]
    fn a_display_without_a_hull_takes_the_last_ones_away() {
        const HULL: u32 = 1;
        const BARE: u32 = 2;
        const UNKNOWN: u32 = 3;
        let shell = |collider: Option<Collider>| DisplayModel {
            handle: ModelHandle::M2(Handle::default()),
            parts: Some(Vec::new()),
            collider,
            ..super::super::display::empty_shell()
        };
        let mut app = build_app();
        app.insert_resource(GameObjects {
            wanted: None,
            catalog: benilla_formats::GameObjectCatalog::from_models(Default::default()),
            models: std::collections::HashMap::from([
                (HULL, shell(Some(Collider::cuboid(1.0, 2.0, 3.0)))),
                (BARE, shell(None)),
            ]),
        })
        .add_systems(Update, attach_entity_visuals);
        let object = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind: EntityKind::GameObject,
                    display_id: Some(HULL),
                    scale: 1.0,
                },
                Transform::default(),
                Visibility::default(),
            ))
            .id();
        for (display, solid) in [(HULL, true), (BARE, false), (HULL, true), (UNKNOWN, false)] {
            let mut entity = app.world_mut().entity_mut(object);
            entity.get_mut::<NetEntity>().unwrap().display_id = Some(display);
            entity.remove::<VisualAttached>();
            app.update();
            let entity = app.world().entity(object);
            assert!(entity.contains::<VisualAttached>(), "display {display}");
            assert_eq!(entity.contains::<Collider>(), solid, "display {display}");
        }
    }

    /// A rider that dismounted while its model was pending drops the mount child it ordered; the
    /// child, pending in the same pass, is not built after that despawn (a build queued on the freed
    /// child panicked as the queue applied).
    #[test]
    fn a_mount_dropped_in_the_pass_is_not_built() {
        const DISPLAY: u32 = 7;
        let mut app = build_app();
        app.world_mut().insert_resource(Creatures {
            catalog: Default::default(),
            models: std::collections::HashMap::from([(
                DISPLAY,
                DisplayModel {
                    handle: ModelHandle::M2(Handle::default()),
                    parts: Some(Vec::new()),
                    ..super::super::display::empty_shell()
                },
            )]),
        });
        let unit = |kind| NetEntity {
            kind,
            display_id: Some(DISPLAY),
            scale: 1.0,
        };
        app.add_systems(Update, attach_entity_visuals);
        // The rider's archetype first, so the pass reaches it, and its drop, before the child; the
        // child is named once spawned, a write that keeps the archetype.
        let world = app.world_mut();
        let rider = world
            .spawn((
                unit(EntityKind::Unit),
                super::super::mount::MountChild(Entity::PLACEHOLDER),
                Transform::default(),
                Visibility::default(),
            ))
            .id();
        let child = world
            .spawn((
                unit(EntityKind::Unit),
                super::super::mount::MountBody { host: rider },
                Transform::default(),
                Visibility::default(),
            ))
            .id();
        world
            .get_mut::<super::super::mount::MountChild>(rider)
            .expect("the rider's mount")
            .0 = child;

        app.update();

        let world = app.world();
        assert!(
            world.get_entity(child).is_err(),
            "the dropped mount is gone"
        );
        assert!(
            world.entity(rider).contains::<VisualAttached>(),
            "the rider builds on foot"
        );
    }

    /// A creature pane's model is built by the world's creature path (`0x597700` → `0x4f20c0`,
    /// the world's `0x6f8473`): the display's batches with its own skins, which the display's
    /// model carries ([`DisplayModel::parts`]), and its emitters and ribbons, which run on the
    /// pane's clock (`0x960313`), each on the pane's layer. The extra row of a humanoid display
    /// reaches none of it: no look, no worn item (`0x9600e0` builds no component).
    #[test]
    fn a_creature_pane_unit_carries_its_models_emitters_and_display_skins() {
        use super::super::frame_scene::{
            spawn_creature_unit, CreatureDress, FrameClock, FrameCreature,
        };
        use bevy::camera::visibility::RenderLayers;
        const DISPLAY: u32 = 7;
        let mut app = build_app();
        let skin: Handle<benilla_assets::materials::WowModelMaterial> =
            Handle::from(bevy::asset::uuid::Uuid::from_u128(0x5c1d_0007));
        let part = super::super::EntityPart {
            geometry: std::sync::Arc::new(benilla_formats::RenderSubmesh {
                sort: Some(Default::default()),
                ..Default::default()
            }),
            skinned_mesh: None,
            material: skin.clone(),
            ..super::super::display_mirror_tests::part(None)
        };
        let (emitter, ribbon) = super::super::spell_fx::plain_effects();
        app.world_mut().insert_resource(Creatures {
            catalog: Default::default(),
            models: std::collections::HashMap::from([(
                DISPLAY,
                DisplayModel {
                    handle: ModelHandle::M2(Handle::default()),
                    parts: Some(vec![part]),
                    emitters: vec![emitter],
                    ribbons: vec![ribbon],
                    npc_appearance: Some(benilla_formats::NpcAppearance {
                        race: 1,
                        sex: 0,
                        skin: 0,
                        face: 0,
                        hair_style: 0,
                        hair_color: 0,
                        facial_hair: 0,
                        equipment: [900, 600, 0, 700, 0, 0, 0, 0, 0, 0],
                        cape: 800,
                        bake_name: Some("Bake.blp".into()),
                        flags: 0,
                    }),
                    ..super::super::display::empty_shell()
                },
            )]),
        });
        app.add_systems(
            Update,
            (
                super::super::equipment::dress_frame_looks,
                attach_entity_visuals,
            )
                .chain(),
        );
        let stage = app.world_mut().spawn_empty().id();
        let layer = RenderLayers::layer(9);
        let unit = {
            let mut queue = CommandQueue::default();
            let world = app.world_mut();
            let e = spawn_creature_unit(
                &mut Commands::new(&mut queue, world),
                FrameCreature {
                    display_id: DISPLAY,
                    layer: layer.clone(),
                    clock: FrameClock::Live,
                    dress: CreatureDress::Skins,
                },
                stage,
            );
            queue.apply(world);
            e
        };
        // The dress, then the build.
        app.update();
        app.update();

        let world = app.world_mut();
        assert!(world.entity(unit).contains::<VisualAttached>(), "built");
        let group = Some(unit.to_bits());
        let batches: Vec<_> = world
            .query::<(
                &benilla_world::model_render::M2BatchSort,
                &MeshMaterial3d<benilla_assets::materials::WowModelMaterial>,
                &RenderLayers,
            )>()
            .iter(world)
            .filter(|(s, ..)| Some(s.group) == group)
            .map(|(_, m, l)| (m.0.id(), l.clone()))
            .collect();
        assert_eq!(
            batches,
            [(skin.id(), layer.clone())],
            "the display's own skins"
        );
        let clouds: Vec<_> = world
            .query::<(&benilla_world::particles::ParticleEmitter, &RenderLayers)>()
            .iter(world)
            .filter(|(c, _)| c.sort_group() == group)
            .map(|(_, l)| l.clone())
            .collect();
        assert_eq!(
            clouds,
            std::slice::from_ref(&layer),
            "its emitter, in the pane's scene"
        );
        let trails = world
            .query::<&benilla_world::ribbons::RibbonTrail>()
            .iter(world)
            .filter(|t| t.sort_group() == group)
            .count();
        assert_eq!(trails, 1, "its ribbon");
        let e = world.entity(unit);
        assert!(
            e.get::<super::super::Equipment>().is_some_and(|eq| *eq
                == super::super::Equipment {
                    settled: true,
                    ..Default::default()
                }),
            "no extra row's armour"
        );
        assert!(
            !e.contains::<super::super::equipment::HeldItems>(),
            "no helm"
        );
    }

    /// A creature pane's cloud takes its display's particle colours: `0x4f20c0` hands
    /// `ParticleColorID` (display `+0x34`) to the colour replace (`0x4ea9e0`, `0x4f21c8`) for the
    /// pane's model as for a world unit's, so an emitter of colour index 11 + i draws set i, and
    /// one below 11 keeps its own keys.
    #[test]
    fn a_creature_panes_cloud_takes_its_displays_particle_colours() {
        use super::super::frame_scene::{
            spawn_creature_unit, CreatureDress, FrameClock, FrameCreature,
        };
        use benilla_formats::{LifeTrack, ParticleColors};
        use bevy::camera::visibility::RenderLayers;
        const DISPLAY: u32 = 7;
        let mut app = build_app();
        let (mut tinted, _) = super::super::spell_fx::plain_effects();
        tinted.def.color_index = 12;
        tinted.def.over_life.color = LifeTrack {
            times: vec![0.0, 0.5, 1.0],
            values: vec![[255.0; 3]; 3],
        };
        let mut own = tinted.clone();
        own.def.color_index = 0;
        let mut sets = [[[0.0; 3]; 3]; 3];
        sets[1] = [[10.0, 20.0, 30.0], [40.0, 50.0, 60.0], [70.0, 80.0, 90.0]];
        let colors = ParticleColors(sets);
        app.world_mut().insert_resource(Creatures {
            catalog: Default::default(),
            models: std::collections::HashMap::from([(
                DISPLAY,
                DisplayModel {
                    handle: ModelHandle::M2(Handle::default()),
                    parts: Some(vec![super::super::EntityPart {
                        geometry: std::sync::Arc::new(benilla_formats::RenderSubmesh {
                            sort: Some(Default::default()),
                            ..Default::default()
                        }),
                        skinned_mesh: None,
                        ..super::super::display_mirror_tests::part(None)
                    }]),
                    particle_colors: Some(colors),
                    // The display's emitters as the world's display build makes them.
                    emitters: super::super::display::display_emitters(Some(colors), &[tinted, own]),
                    ..super::super::display::empty_shell()
                },
            )]),
        });
        app.add_systems(
            Update,
            (
                super::super::equipment::dress_frame_looks,
                attach_entity_visuals,
            )
                .chain(),
        );
        let stage = app.world_mut().spawn_empty().id();
        let unit = {
            let mut queue = CommandQueue::default();
            let world = app.world_mut();
            let e = spawn_creature_unit(
                &mut Commands::new(&mut queue, world),
                FrameCreature {
                    display_id: DISPLAY,
                    layer: RenderLayers::layer(9),
                    clock: FrameClock::Live,
                    dress: CreatureDress::Skins,
                },
                stage,
            );
            queue.apply(world);
            e
        };
        app.update();
        app.update();

        let world = app.world_mut();
        let group = Some(unit.to_bits());
        let mut keys: Vec<(u16, Vec<[f32; 3]>)> = world
            .query::<&benilla_world::particles::ParticleEmitter>()
            .iter(world)
            .filter(|c| c.sort_group() == group)
            .map(|c| (c.def().color_index, c.def().over_life.color.values.clone()))
            .collect();
        keys.sort_by_key(|k| k.0);
        assert_eq!(
            keys,
            [(0, vec![[255.0; 3]; 3]), (12, sets[1].to_vec())],
            "index 12 draws the display's set 1; index 0 keeps its own keys"
        );
    }
}
