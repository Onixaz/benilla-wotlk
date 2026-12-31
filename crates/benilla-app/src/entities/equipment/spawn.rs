//! Equipment attach: each item model under its attachment's joint, with everything riding it.

use bevy::mesh::MeshTag;
use bevy::prelude::*;

use benilla_world::billboard::BillboardCard;
use benilla_world::interior::part_interior_lit;
use benilla_world::model_fade::{
    join_unit_appear_fade, FadeSet, JoinedFade, PartFade, UnitAppearFade,
};
use benilla_world::model_render::{ModelKind, ModelPart};
use benilla_world::vis_chain::VisChainOnly;

use super::super::{item_glow::ItemGlow, spawn_carried_lights};
use super::{
    attach_id, BoneAttach, HeldAttached, HeldItems, HeldSlot, ItemDisplays, ATTACH_SLOTS, NO_GLOW,
};

/// The materials one item batch fades through.
fn item_fade_set(part: &super::super::EntityPart) -> FadeSet<'_> {
    FadeSet {
        steady: &part.material,
        blend: part.fade_blend.as_ref(),
        bake_blend: part.material_interior_bake_blend.as_ref(),
        zfill: part.zfill.as_ref(),
        always_transparent: part.geometry.always_transparent,
    }
}

/// What one slot's spawn needs from its wearer, read once per unit.
struct WearerCtx<'a> {
    /// The unit wearing the item, whose tint, light collector and fade it inherits.
    wearer: Entity,
    bones: &'a BoneAttach,
    /// The unit's appear-fade clock, for a part spawning mid-ramp.
    joined: JoinedFade,
    now: f32,
    /// The wearer's rig-palette slot, pre-shifted into `MeshTag` bits.
    rig_slot: u16,
    /// The unit's wire scale, which its held effects' draw-order rung is measured in.
    scale: f32,
    /// The `$BWP` latch: the ammo's model spawns on the body only while it holds (`0x7207a3`).
    nocked: bool,
    /// The scene the wearer's model is in: an attached model is in its parent's (`0x834810`
    /// copies each attachment into the copy's scene), so a frame's unit's items take its layer
    /// and none of the world scene's marks.
    scene: super::super::frame_scene::SceneOf<'a>,
}

/// Everything under an item root that caches where on the body it sits, re-seated on a move.
#[derive(bevy::ecs::system::SystemParam)]
pub(in crate::entities) struct SeatWriters<'w, 's> {
    children: Query<'w, 's, &'static Children>,
    riders: Query<'w, 's, &'static mut crate::portrait::PortraitRider>,
    cards: Query<'w, 's, &'static mut crate::portrait::PortraitBillboard>,
    effects: Query<'w, 's, &'static mut crate::portrait::PortraitEffects>,
    glows: Query<'w, 's, &'static mut ItemGlow>,
}

impl SeatWriters<'_, '_> {
    /// Move every cached seat under `root` to `bone`, shifting each offset by `delta` (a mirror's
    /// offset also holds a model-local term, a card's pivot, that stays) and setting `attach` for
    /// the widgets' attach reset. Recursive: glow instances hang two levels down.
    fn reseat(&mut self, root: Entity, bone: u16, attach: u16, delta: Vec3) {
        let mut stack = vec![root];
        while let Some(e) = stack.pop() {
            if let Ok(mut r) = self.riders.get_mut(e) {
                r.bone = bone;
                r.offset += delta;
                r.attach = Some(attach);
            }
            if let Ok(mut c) = self.cards.get_mut(e) {
                c.bone = bone;
                c.attach = Some(attach);
                c.seat = match c.seat {
                    crate::portrait::PortraitSeat::Body => crate::portrait::PortraitSeat::Body,
                    crate::portrait::PortraitSeat::Rider { origin, pivot } => {
                        crate::portrait::PortraitSeat::Rider {
                            origin: origin + delta,
                            pivot,
                        }
                    }
                };
            }
            if let Ok(mut f) = self.effects.get_mut(e) {
                f.bone = bone;
                f.offset += delta;
                f.attach = Some(attach);
            }
            if let Ok(mut g) = self.glows.get_mut(e) {
                g.bone = bone;
                g.offset += delta;
                g.attach = attach;
            }
            if let Ok(kids) = self.children.get(e) {
                stack.extend(kids.iter());
            }
        }
    }
}

/// Each rigid item's meshes, one per (geometry, rider row): every vertex on that row of its
/// wearer's slot. A geometry held weakly hits only while its model is resident.
#[derive(bevy::ecs::system::SystemParam)]
pub(in crate::entities) struct RiderMeshes<'w, 's> {
    meshes: ResMut<'w, Assets<Mesh>>,
    cache: Local<'s, RiderMeshCache>,
}

/// (geometry address, rider row) → the geometry, held weakly, and its rigid mesh.
type RiderMeshCache = std::collections::HashMap<
    (usize, u16),
    (
        std::sync::Weak<benilla_formats::RenderSubmesh>,
        Handle<Mesh>,
    ),
>;

impl RiderMeshes<'_, '_> {
    /// The rigid mesh of `geometry` on rider row `row`, built on a miss.
    fn mesh(
        &mut self,
        geometry: &std::sync::Arc<benilla_formats::RenderSubmesh>,
        row: u16,
    ) -> Handle<Mesh> {
        let key = (std::sync::Arc::as_ptr(geometry) as usize, row);
        if let Some((_, h)) = self.cache.get(&key).filter(|(g, _)| g.strong_count() > 0) {
            return h.clone();
        }
        // A miss is a new item's first spawn: drop the meshes of models that have unloaded.
        self.cache.retain(|_, (g, _)| g.strong_count() > 0);
        let h = self
            .meshes
            .add(benilla_assets::submesh_to_rigid_mesh(geometry, row));
        self.cache
            .insert(key, (std::sync::Arc::downgrade(geometry), h.clone()));
        h
    }
}

/// Spawn each changed slot's item model under its attachment's joint once the model has built. The
/// diff is per slot, and a new attach point alone moves the root: the reference's sheath paths
/// touch only the weapon and quiver ids and stow a melee weapon by re-parenting its model, so the
/// model and everything riding it survive.
#[allow(clippy::type_complexity)]
pub(in crate::entities) fn attach_held_items(
    mut commands: Commands,
    mut units: Query<
        (
            &HeldItems,
            &BoneAttach,
            Option<&mut HeldAttached>,
            Entity,
            Option<&UnitAppearFade>,
            Option<&Transform>,
            // The wearer's slot, which a slotless item's parts carry so the body tint reaches them;
            // an attached model inherits its parent's computed colours.
            Option<&benilla_world::rig_palette::RigSkin>,
            // The attach joint spawns on demand from the live pose, never the rest pose.
            Option<&mut benilla_world::rig_anim::RigPose>,
            Has<crate::creature_anim::NockLatch>,
            // A model frame's unit, whose items are in its frame's scene, and its frame's clock.
            Option<&super::super::frame_scene::FrameBody>,
            Option<&super::super::frame_scene::FrameClock>,
        ),
        // A torn-down wearer gets no new item model: the reference frees it at once.
        Without<benilla_world::model_fade::DespawnFade>,
    >,
    held: Option<Res<ItemDisplays>>,
    time: Res<Time>,
    mut seats: SeatWriters,
    // A move keeps the item alive but changes the bone its palette frame is composed from.
    mut movers: Query<&mut benilla_world::rig_rider::RigRider>,
    mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>,
    mut rigid: RiderMeshes,
) {
    let Some(held) = held else {
        return;
    };
    let now = time.elapsed_secs();
    for (
        items,
        bones,
        attached,
        entity,
        unit_fade,
        unit_tf,
        skin,
        mut pose,
        nocked,
        frame,
        clock,
    ) in &mut units
    {
        // The reference fades a unit and its attachments as one, so a late part joins the ramp.
        let ctx = WearerCtx {
            wearer: entity,
            bones,
            joined: join_unit_appear_fade(unit_fade.copied()),
            now,
            rig_slot: skin.map_or(0, |rb| rb.slot),
            scale: unit_tf.map_or(1.0, |t| t.scale.max_element()),
            nocked,
            scene: super::super::frame_scene::SceneOf::of(frame, clock),
        };
        // Settled: every slot is applied, and readiness only moves when a model builds.
        if !held.is_changed() && attached.as_ref().is_some_and(|a| a.applied == *items) {
            continue;
        }
        // A slot whose model has not built stays unapplied, and attaches once it has.
        let mut next = items.clone();
        for slot in next.slots.iter_mut() {
            let ready = slot.is_some_and(|hs| {
                held.models
                    .get(&(hs.display, hs.kind))
                    .and_then(|dm| dm.parts.as_ref())
                    .is_some()
            });
            if !ready {
                *slot = None;
            }
        }
        if attached.as_ref().is_some_and(|a| a.applied == next) {
            continue;
        }
        let (applied, mut roots) = attached.as_ref().map_or_else(
            || (HeldItems::default(), [None; ATTACH_SLOTS]),
            |a| (a.applied.clone(), a.spawned),
        );
        for (slot_idx, (root, (was, wants))) in roots
            .iter_mut()
            .zip(
                applied
                    .slots
                    .iter()
                    .copied()
                    .zip(next.slots.iter().copied()),
            )
            .enumerate()
        {
            if was == wants {
                continue;
            }
            // The move: same item, new attach point; everything riding the root comes along.
            if let (Some(w), Some(n), Some(root)) = (was, wants, *root) {
                if w.same_item(&n) {
                    if let Some((&(bone, offset), &(_, old))) = ctx
                        .bones
                        .points
                        .get(&n.attach)
                        .zip(ctx.bones.points.get(&w.attach))
                    {
                        if let Some(joint) = pose
                            .as_mut()
                            .and_then(|p| p.anchor_for(&mut commands, entity, bone))
                        {
                            commands.entity(joint).add_child(root);
                            commands
                                .entity(root)
                                .insert(Transform::from_translation(offset));
                            // The rider's frame is composed from (bone, offset): carry it too.
                            if let Ok(mut rider) = movers.get_mut(root) {
                                rider.bone = bone;
                                rider.local = offset;
                            }
                            commands
                                .entity(root)
                                .insert(benilla_world::scene_list::AttachedSlot(n.attach));
                            seats.reseat(root, bone, n.attach, offset - old);
                            debug!(
                                "held move: unit {entity} display {} → attach {} (bone {bone})",
                                n.display, n.attach
                            );
                            continue;
                        }
                    }
                }
            }
            // A different item, or none: rebuild.
            if let Some(old) = root.take() {
                commands.entity(old).despawn();
            }
            *root = wants.and_then(|hs| {
                spawn_slot(
                    &mut commands,
                    &mut palettes,
                    &mut rigid,
                    &ctx,
                    pose.as_deref_mut(),
                    &held,
                    slot_idx,
                    &hs,
                )
            });
        }
        let applied = HeldAttached {
            applied: next,
            spawned: roots,
        };
        match attached {
            Some(mut a) => *a = applied,
            None => {
                commands.entity(entity).insert(applied);
            }
        }
    }
}

/// Whether an item model's own bones move: its loader-idle sequence poses a bone away from rest,
/// or a bone runs on a global sequence. 12340 animates an attached model as any model, so such an
/// item draws posed wherever it is drawn: in the world and in a model frame alike.
fn item_animates(dm: &super::super::DisplayModel) -> bool {
    !dm.skeleton.joints.is_empty()
        && dm
            .animations
            .as_ref()
            .is_some_and(|a| a.idle_moves_bones(&dm.skeleton) || !a.global_bones.is_empty())
}

/// The rig a booth poses an item model with ([`crate::portrait::RiderPose`]), one for all its
/// parts; `None` for an item whose bones rest, which a booth seats at its bind pose.
pub(in crate::entities) fn booth_rider_rig(
    dm: &super::super::DisplayModel,
) -> Option<std::sync::Arc<crate::portrait::RiderPose>> {
    if !item_animates(dm) {
        return None;
    }
    Some(std::sync::Arc::new(crate::portrait::RiderPose {
        skeleton: dm.skeleton.clone(),
        inverse_bindposes: dm.inverse_bindposes.clone()?,
        animations: dm.animations.clone()?,
    }))
}

/// Spawn one slot's item model and everything riding it, if its parts and attach point exist.
fn spawn_slot(
    commands: &mut Commands,
    palettes: &mut benilla_world::rig_palette::RigPalettes,
    rigid: &mut RiderMeshes,
    ctx: &WearerCtx,
    pose: Option<&mut benilla_world::rig_anim::RigPose>,
    held: &ItemDisplays,
    slot_idx: usize,
    hs: &HeldSlot,
) -> Option<Entity> {
    let entity = ctx.wearer;
    let (bones, joined, now) = (ctx.bones, ctx.joined, ctx.now);
    // Only the world's scene gets the world's marks, mirrors and world-drawn extras.
    let scene = ctx.scene;
    let world = scene.is_world();
    let dm = held.models.get(&(hs.display, hs.kind))?;
    let parts = dm.parts.as_ref()?;
    let &(bone, offset) = bones.points.get(&hs.attach)?;
    let joint = pose?.anchor_for(commands, entity, bone)?;
    // The ammo's model off the body until the latch attaches it ([`super::show_nocked_ammo`]).
    let seat_hidden = slot_idx == super::AMMO_SLOT && !ctx.nocked;
    let seat = if seat_hidden {
        Visibility::Hidden
    } else {
        Visibility::default()
    };
    let root = commands
        .spawn((
            Transform::from_translation(offset),
            seat,
            // Chained to the wearer (the reference sets `[model+0x1cc]`): the wearer's render alpha
            // multiplies everything under this root, glow instances included.
            benilla_world::model_fade::ParentModel(entity),
            // The body attachment the item hangs from (`0x8316b0`), whose visibility track gates it.
            benilla_world::scene_list::AttachedSlot(hs.attach),
        ))
        .vis_chain_only()
        .id();
    scene.place(commands, root);
    if seat_hidden {
        commands.entity(root).insert(super::SeatHidden);
    }
    if dm.own_look {
        commands
            .entity(root)
            .insert(benilla_world::model_fade::OwnLook);
    }
    commands.entity(joint).add_child(root);
    // The glow hangs off the item's own attachment points, so it lives and dies with this root.
    // A frame's copy wears it too: the copy duplicates each attached model with its own children
    // (`0x81f970` copies the item at `0x834860`-`0x8348b8` and calls `0x834810` again on it at
    // `0x81f9a4`), so the glow hung on the item comes with it into the frame's scene.
    if hs.visual != NO_GLOW {
        commands
            .entity(root)
            .insert(super::super::item_glow::ItemGlow {
                display: hs.display,
                kind: hs.kind,
                visual: hs.visual,
                // The item's seat, for the glow's booth mirrors, and its attach id, so the
                // widgets' attach reset takes the glow with the item.
                bone,
                offset,
                attach: hs.attach,
            });
    }
    // The bowstring, for a drawn bow only, the ranged slot in the left hand: the reference
    // registers its string anchors for subclass Bow alone. The `$WTT`/`$WTB` markers are not the
    // gate, as melee weapons author them too for the swing trail.
    // A frame's copy is no world object: its string, trail, line and prop flex follow the world
    // unit's events, which never reach it.
    if world && slot_idx == 2 && hs.attach == attach_id::HAND_LEFT {
        if let Some([top, bottom]) = dm.string_anchors {
            commands.entity(root).insert(crate::bowstring::Bowstring {
                owner: entity,
                // Bone and offset: the prop flexes, so the tips move.
                top,
                bottom,
            });
        }
    }
    // The swing trail's `WTOBJECT`, one per weapon hand and freed with the model, for a model with
    // both markers.
    if world && slot_idx <= 1 {
        if let Some([top, bottom]) = dm.string_anchors {
            commands
                .entity(root)
                .insert(crate::weapon_trail::WeaponTrail::new(top, bottom));
        }
    }
    // The fishing line's near anchor. The reference gates on class 2 subclass 20 and `$CCH`; only
    // one weapon model in the data authors `$CCH`, so the marker alone is equivalent.
    if world && slot_idx == 0 {
        if let Some(tip) = dm.cch_marker {
            commands
                .entity(root)
                .insert(crate::fishing_line::FishingPoleTip { owner: entity, tip });
        }
    }
    // The ranged prop (unit `+0xb40`) animates off the body's `$BWP`/`$BWR` keys: BowPull (160)
    // on the pull, then Stand or BowRelease (161), a firearm's muzzle blast (`crate::ranged_flex`).
    // So it gets a pose, a player and bone anchors; only bows, crossbows and firearms author them.
    let flexes = world
        && slot_idx == 2
        && !dm.skeleton.joints.is_empty()
        && dm.animations.as_ref().is_some_and(|a| {
            a.owns(crate::ranged_flex::BOW_PULL) || a.owns(crate::ranged_flex::BOW_RELEASE)
        });
    // An attached model is animated as a standalone one: the parent's attachment pass calls the
    // same two animates on each child (`0x82e680`, `0x82e6e2`, `0x82e6fd`) as the scene's walk
    // calls on a top-level model (`0x821b21`, `0x821b4e`), under the placement of the parent's bone
    // matrix and the attachment's position (`0x82e625`-`0x82e647`). `0x82e140` is the fast path for
    // a model with no bones to pose (flag `0x1000`, set at load at `0x83425c`: one unflagged bone,
    // one sequence, no lights, cameras, ribbons, particles or colours); `0x82f0f0` samples every
    // bone's tracks (`0x828680` at `0x82f82a`), which for bones keyed at rest gives the bind pose.
    // So an item draws posed when any clip its idle can play moves a bone (a helm that keys its
    // root down onto the head), or when it has a global-sequence bone (the turning lens of
    // `Helm_Engi_B_01`); the others keep the bind pose, as before. The clips are every variation
    // of the id the load arms (`0x8342ba`-`0x8342f0`), since the arm rolls one by frequency and
    // rolls again at each loop's end (`0x832cdf`, `0x8320f6`): `axe_2h_blacktemple_d_01`'s Stand
    // rests but its second variation moves. The id is Stand, else the first clip's, not Stand
    // alone: Project Reforged's Stormwind helm has only sequence 2 for the dwarf, gnome and
    // tauren models. (Without Stand the reference walks Closed, Close and Open before the first
    // record (`0x826350`); none of the stock or Reforged item models without Stand has one.)
    let animates = item_animates(dm);
    // A booth poses the same item the same way ([`crate::portrait::PortraitRider::pose`]).
    let booth_rig = booth_rider_rig(dm);
    // Both get a pose, a clock and bone anchors of their own.
    let posed = flexes || animates;
    // The item rig, for geometry welded to a billboard bone (an R14 pauldron's spikes): the
    // reference billboards an attached model like a standalone one, blending the bone's
    // camera-replaced row per vertex. All seven such models are keyless, so no other joint moves.
    let item_rig = dm
        .inverse_bindposes
        .as_ref()
        .filter(|_| dm.welds_billboard() && !dm.skeleton.joints.is_empty())
        .filter(|_| palettes.room_beyond_bodies())
        .and_then(|ibp| {
            // A full palette table gives no rig: the static mesh and the wearer's slot instead.
            let bones = dm.skeleton.joints.len() as u32;
            let rig =
                benilla_world::rig_palette::RigSkin::allocate_bones(palettes, bones, ibp.clone())?;
            let slot = rig.slot;
            let pose = benilla_world::rig_anim::RigPose::new(root, &dm.skeleton);
            commands.entity(root).insert((rig, pose));
            debug!(
                "item rig: display {} welds a billboard bone → palette slot {slot} ({} bones)",
                hs.display,
                dm.skeleton.joints.len()
            );
            Some(slot)
        });
    // The rider: an item at bind pose draws through one palette frame composed in the wearer's rig
    // frame, never an absolute f32 world matrix, whose ~9500 yd sums fall on a 0.98 mm grid and
    // jitter. A rigid one is a row of the wearer's own slot, its attach slot's, and takes no slot.
    let rigid_row = (item_rig.is_none()
        && !posed
        && ctx.rig_slot != 0
        && (slot_idx as u32) < palettes.rider_rows(ctx.rig_slot)
        && parts.iter().any(|p| p.billboard.is_none()))
    .then_some(slot_idx as u16);
    if let Some(row) = rigid_row {
        commands
            .entity(root)
            .insert(benilla_world::rig_rider::RigRider {
                host: entity,
                bone,
                local: offset,
                slot: ctx.rig_slot,
                row: Some(row),
            });
    }
    // Otherwise its own slot, past the bodies' reserve; a boneless display, or no room, keeps the
    // static mesh.
    let rider = match (item_rig, rigid_row) {
        (Some(_), _) | (None, Some(_)) => None,
        // Only when some drawn part has a skinned twin to index the slot.
        (None, None) => (!dm.skeleton.joints.is_empty()
            && palettes.room_beyond_bodies()
            && parts
                .iter()
                .any(|p| p.billboard.is_none() && p.skinned_mesh.is_some()))
        .then(|| {
            benilla_world::rig_palette::RigSkin::allocate_bones(
                palettes,
                dm.skeleton.joints.len() as u32,
                // A resting rider's rows are the placement alone; a posed one's are
                // `F × model[b] × ibp[b]`.
                if posed {
                    dm.inverse_bindposes.clone().unwrap_or_default()
                } else {
                    Handle::default()
                },
            )
        })
        .flatten()
        .map(|skin| {
            let slot = skin.slot;
            commands.entity(root).insert((
                skin,
                benilla_world::rig_rider::RigRider {
                    host: entity,
                    bone,
                    local: offset,
                    slot,
                    row: None,
                },
            ));
            slot
        }),
    };
    // The posed item's pose and clock, armed as the reference arms every M2 at load (animation 0
    // through its `playableAnimationLookup`). Its palette rows stay the rider's, composed in the
    // wearer's frame, not from its own `GlobalTransform`. Only the ranged prop changes to another id.
    let own_clock = posed && rider.is_some();
    let now_ms = (f64::from(now) * 1000.0).round() as i64;
    let clock = benilla_world::rig_anim::AnimClock::at(now_ms);
    let mut prop_pose = own_clock.then(|| {
        let anims = dm.animations.as_ref().expect("posed ⇒ animations");
        let mut player = benilla_world::rig_anim::AnimPlayer::default();
        if let Some(clip_idx) = anims.idle_clip_index() {
            let idle = &anims.clips[clip_idx as usize];
            player.arm_bone(
                0,
                clip_idx,
                idle,
                benilla_world::rig_anim::ArmParams {
                    blend: false,
                    auto_vary: true,
                    ..Default::default()
                },
                &clock,
            );
            // An idle id with several variations rolls one by frequency at the arm and at each
            // loop's end, fading into it (`super::idle_roll`). The ranged prop's driver re-arms its
            // Stand through the same roll and holds it while BowPull or BowRelease plays.
            if anims.idle_variations().nth(1).is_some() {
                commands
                    .entity(root)
                    .insert(super::idle_roll::ItemIdleRoll::new(idle.anim_id, clock));
            }
        }
        commands.entity(root).insert((player, anims.clone()));
        if flexes {
            commands
                .entity(root)
                .insert(crate::ranged_flex::RangedProp { owner: entity });
        }
        // Global-sequence bone channels run on their own clock over the sequence pose.
        if let Some(drive) = benilla_world::rig_anim::GlobalSeqDrive::new_rig(
            &anims.global_bones,
            dm.skeleton.joints.len(),
        ) {
            commands.entity(root).insert(drive);
        }
        benilla_world::rig_anim::RigPose::new(root, &dm.skeleton)
    });
    // A model with an attachment visibility track advances its own clock (`0x82e550` reads the
    // bone state's sequence at `0x82e5a1`-`0x82e5ab` and samples the track at `0x82e5b8`). The
    // top walk skips a model whose `+0x48` parent is set (`0x821b75`/`0x821b79`), so the parent's
    // attachment pass (`0x82e550` -> `0x82e608` -> `0x82e680`) reaches the child only while its
    // parent is linked; its sequence time is the scene clock minus its start (`0x82f467`,
    // `0x82f47c`-`0x82f4ab`), so the child gate holds only its pose, keys and draw. An item at
    // rest loops its loader-idle clip.
    if !dm.attachment_visibility.is_empty() {
        commands
            .entity(root)
            .insert(benilla_world::scene_list::AttachmentVisibility(
                dm.attachment_visibility.clone(),
            ));
        if !own_clock {
            if let Some(anims) = dm.animations.as_ref() {
                let mut player = benilla_world::rig_anim::AnimPlayer::default();
                if let Some(clip_idx) = anims.idle_clip_index() {
                    let idle = &anims.clips[clip_idx as usize];
                    player.arm_bone(
                        0,
                        clip_idx,
                        idle,
                        benilla_world::rig_anim::ArmParams {
                            blend: false,
                            auto_vary: true,
                            ..Default::default()
                        },
                        &clock,
                    );
                }
                commands.entity(root).insert((player, anims.clone()));
            }
        }
    }
    // The mouse trace's sphere, a world object's alone.
    if world && (!flexes || prop_pose.is_none()) {
        if let Some((center, radius)) = dm.idle_seq_bounds {
            commands
                .entity(root)
                .insert(super::super::IdleSeqBounds { center, radius });
        }
    }
    // The slot each part's `MeshTag` carries: the item's own when it has one, as the vertex stage
    // indexes the palette by it and the tint arrives up the `ParentModel` chain, else the wearer's,
    // which carries the body's tint.
    let rig_slot = item_rig.or(rider).unwrap_or(ctx.rig_slot);
    // Billboard batches spawn as world-root cards below; as children they would sit at the grip.
    let mut billboard_parts = Vec::new();
    commands.entity(root).with_children(|parent| {
        for part in parts {
            if let Some(info) = &part.billboard {
                billboard_parts.push((info.clone(), part));
                continue;
            }
            // A part joining the unit's fade opens at the ramp's current alpha: it never flashes.
            let set = item_fade_set(part);
            let effective = PartFade::resolve(joined, &set);
            let (init_mat, tag_alpha) = effective.seed(&set, now);
            // A rigid item draws its rider-row mesh, one with a palette slot every part's skinned
            // twin, a slotless one `mesh`.
            let skinned = match rigid_row {
                Some(row) => Some(rigid.mesh(&part.geometry, row)),
                None => item_rig.or(rider).and(part.skinned_mesh.clone()),
            };
            let common = (
                Mesh3d(skinned.clone().unwrap_or_else(|| part.mesh.clone())),
                MeshMaterial3d(init_mat),
                Transform::default(),
                ModelPart {
                    kind: ModelKind::Creature,
                    blend: part.blend,
                },
            );
            let mut child = match scene {
                super::super::frame_scene::SceneOf::Frame(layer, _) => {
                    match crate::portrait::batch_marks(layer) {
                        Some(marks) => parent.spawn((
                            common,
                            layer.clone(),
                            benilla_world::scene_list::FrameSceneMember,
                            marks,
                        )),
                        None => parent.spawn((
                            common,
                            layer.clone(),
                            benilla_world::scene_list::FrameSceneMember,
                        )),
                    }
                }
                super::super::frame_scene::SceneOf::World => parent.spawn((
                    common,
                    // The picker's triangles; the render meshes are `RENDER_WORLD`-only.
                    benilla_world::interact::PickMesh(part.geometry.clone()),
                    // The booth's mirror: the static mesh and steady material at the bone's bind pose.
                    crate::portrait::PortraitRider {
                        static_mesh: part.mesh.clone(),
                        material: part.material.clone(),
                        bone,
                        offset,
                        attach: Some(hs.attach),
                        loops: part.booth_loops(),
                        sort: part.geometry.sort,
                        twins: crate::portrait::BoothTwins {
                            blend: part.fade_blend.clone(),
                            zfill: part.zfill.clone(),
                        },
                        pose: booth_rig.as_ref().zip(part.skinned_mesh.clone()).map(
                            |(rig, skinned)| crate::portrait::PosedRider {
                                skinned,
                                rig: rig.clone(),
                            },
                        ),
                    },
                )),
            };
            // The item's batches rank among the wearer's (`0x82e371`).
            if let Some(sort) =
                benilla_world::model_render::M2BatchSort::of(&part.geometry, root.to_bits())
            {
                child.insert(sort.hung_from(entity));
            }
            if skinned.is_some() {
                // The palette replaces the part's world matrix, so its `Aabb` is not where it
                // draws; and the reference elects a scene object once, at the body root.
                child.insert((
                    benilla_world::rig_palette::RigPart(root),
                    bevy::camera::visibility::NoFrustumCulling,
                ));
            }
            // Lit as its wearer, whose light collector an equipped item aliases
            // (`[item+0x3b8] = [wearer+0x3b8]`). Every part gets a tag, interior variant or not, so
            // the tint and the ground shade reach it.
            child.insert(MeshTag(benilla_world::mesh_tag::spawn_tag(
                rig_slot, tag_alpha,
            )));
            // The build-time bound, as the render mesh is `RENDER_WORLD`-only; none when skinned.
            if let (None, Some(aabb)) = (&skinned, part.aabb) {
                child.insert(aabb);
            }
            if let Some(lit) = part_interior_lit(
                &part.material,
                part.material_interior.as_ref(),
                part.material_interior_bake.as_ref(),
                entity,
            )
            .filter(|_| world)
            {
                child.insert(lit);
            }
            // The authored alpha, `colourAlpha × weight`, pinned to the file's first sequence and
            // composed into the tag in the unit lane's order.
            if let Some(anim) = &part.alpha_anim {
                // A posed item's alpha follows its own player, a flexing prop's included.
                child.insert(if own_clock {
                    benilla_world::doodad_anim::MatAnim::following(anim.clone(), root)
                } else {
                    benilla_world::doodad_anim::MatAnim::resting(anim.clone())
                });
            }
            if part.uv_loops().animates() {
                child.insert(benilla_world::doodad_anim::AnimMatPart);
            }
            scene.keep_loops(&mut child, || part.booth_loops());
            effective.dress(&mut child, &set);
        }
    });
    // The billboard cards: world-root entities following `root`, which they despawn with.
    for (info, part) in billboard_parts {
        // The booths mirror only the unit's descendants, so the card's mirror sits under `root`,
        // seated at the attach point plus the batch's own pivot. A frame's copy mirrors nothing.
        if world {
            commands.entity(root).with_child((
                Transform::default(),
                Visibility::default(),
                crate::portrait::PortraitBillboard {
                    mesh: part.mesh.clone(),
                    material: part.material.clone(),
                    bone,
                    seat: crate::portrait::PortraitSeat::Rider {
                        origin: offset,
                        pivot: info.pivot,
                    },
                    kind: info.kind,
                    attach: Some(hs.attach),
                    loops: part.booth_loops(),
                    sort: part.geometry.sort,
                    twins: crate::portrait::BoothTwins {
                        blend: part.fade_blend.clone(),
                        zfill: part.zfill.clone(),
                    },
                },
            ));
        }
        // A posed item's card rides its live bone, which bakes the pivot and the scale.
        let follow = prop_pose
            .as_mut()
            .and_then(|p| p.anchor_for(commands, root, info.bone))
            .map_or_else(
                || BillboardCard::following(&info, root),
                |joint| BillboardCard::following_joint(&info, joint),
            );
        // A card joins the wearer's appear-fade like its mesh siblings.
        let set = item_fade_set(part);
        let effective = PartFade::resolve(joined, &set);
        let (init_mat, tag_alpha) = effective.seed(&set, now);
        let mut card = scene.spawn(
            commands,
            (
                Mesh3d(part.mesh.clone()),
                MeshMaterial3d(init_mat),
                Transform::default(),
                ModelPart {
                    kind: ModelKind::Creature,
                    blend: part.blend,
                },
                follow,
            ),
            // The picker's triangles, pivot-centred by the caster like the bake.
            || benilla_world::interact::PickMesh(part.geometry.clone()),
        );
        // Ranked as its mesh siblings are.
        if let Some(sort) = benilla_world::model_render::M2BatchSort::card(
            &part.geometry,
            root.to_bits(),
            benilla_world::model_render::SortOrigin::Entity(root),
        ) {
            card.insert(sort.hung_from(entity));
        }
        if let Some(aabb) = part.aabb {
            card.insert(aabb);
        }
        // Tagged and lit as its mesh siblings, anchored at the wearer.
        card.insert(MeshTag(benilla_world::mesh_tag::spawn_tag(
            rig_slot, tag_alpha,
        )));
        if let Some(lit) = part_interior_lit(
            &part.material,
            part.material_interior.as_ref(),
            part.material_interior_bake.as_ref(),
            entity,
        )
        .filter(|_| world)
        {
            card.insert(lit);
        }
        // The card's authored alpha, on the clock the mesh parts' is.
        if let Some(anim) = &part.alpha_anim {
            card.insert(if own_clock {
                benilla_world::doodad_anim::MatAnim::following(anim.clone(), root)
            } else {
                benilla_world::doodad_anim::MatAnim::resting(anim.clone())
            });
        }
        if part.uv_loops().animates() {
            card.insert(benilla_world::doodad_anim::AnimMatPart);
        }
        scene.keep_loops(&mut card, || part.booth_loops());
        effective.dress(&mut card, &set);
    }
    // The item's emitters: free entities following `root` at rest pose, despawned with it. The
    // spawn transform does not place them: its translation seeds the flicker RNG per item and its
    // scale is the wearer's, which the effects' draw-order rung is measured in.
    let spawn_tf = Transform::from_translation(Vec3::splat(root.to_bits() as f32))
        .with_scale(Vec3::splat(ctx.scale));
    // The booths' mirror of those emitters, which are not unit descendants.
    if world && !dm.emitters.is_empty() {
        commands
            .entity(root)
            .insert(crate::portrait::PortraitEffects {
                bone,
                offset,
                attach: Some(hs.attach),
                emitters: dm.emitters.clone(),
            });
    }
    // A still's scene steps no particle ([`SceneOf::ticks_effects`]).
    let effects = scene.ticks_effects();
    for em in dm.emitters.iter().filter(|_| effects) {
        // A billboard bone in the chain puts the reference's emitter origin at
        // `pivot + camBasis·(position − pivot)`, so the emitter follows a mesh-less billboard frame
        // at rest pose. A flexing prop's emitter rides its bone's anchor, rebased by `bone_pivot`:
        // the firearm muzzle bone turns 90° in BowRelease.
        let posed = prop_pose
            .as_mut()
            .filter(|_| em.billboard.is_none())
            .and_then(|p| p.anchor_for(commands, root, em.def.bone))
            .map(|anchor| (anchor, em.bone_pivot));
        let owner = match em.billboard {
            Some(benilla_assets::EmitterBillboard {
                kind, pivot, bone, ..
            }) => {
                // On a posed item the frame rides the live bone, which bakes the pivot.
                let (on, at) = prop_pose
                    .as_mut()
                    .and_then(|p| p.anchor_for(commands, root, bone))
                    .map_or_else(
                        || (root, benilla_assets::coords::wow_to_bevy(pivot)),
                        |joint| (joint, Vec3::ZERO),
                    );
                let frame = commands
                    .spawn(BillboardCard::frame_following(kind, at, on))
                    .id();
                scene.place(commands, frame);
                let d = (0..3)
                    .map(|c| (em.def.position[c] - pivot[c]).powi(2))
                    .sum::<f32>()
                    .sqrt();
                debug!(
                    "item fx: display {} bone {} rides a {kind:?} billboard frame \
                             (pivot {pivot:?}, chain offset {d:.3} yd)",
                    hs.display, em.def.bone
                );
                (frame, pivot)
            }
            None => (root, [0.0; 3]),
        };
        let spawned = benilla_world::particles::spawn_emitter(
            commands,
            em,
            spawn_tf,
            benilla_world::particles::EmitterFrames {
                owner: Some(posed.unwrap_or(owner)),
                // The cloud anchors at the model; the bone composes births only.
                anchor: Some(root),
                // The reference frees a model's emitters with the model: no cloud is left behind.
                on_owner_loss: benilla_world::particles::OwnerLoss::Free,
                // The item root, whose chain is an attached model's alpha.
                alpha: Some(root),
                // The wearer's light node, aliased into each attached model; a frame's unit is
                // none of the world's.
                light_node: world.then_some(entity),
                sort_group: Some(entity.to_bits()),
                sort_host: Some(entity),
                // The wearer's scene animate list membership gates the item's emitters; a frame's
                // unit is on its own scene's list.
                link_root: world.then_some(entity),
            },
            // A resting item's emitters run its loader-idle sequence; a posed item's the one its
            // player plays: a flexing prop's gun blast is keyed only in BowRelease, and another
            // item's rolled idle variation has emitter tracks of its own.
            if own_clock {
                benilla_world::particles::EmitClock::Host(root)
            } else {
                benilla_world::particles::EmitClock::Pinned
            },
        );
        if let Some(e) = spawned {
            scene.place(commands, e);
        }
    }
    // The item's own M2 point lights (a held torch's glow): a posed item's ride their live bones,
    // another's `root`.
    let light_anchors: Vec<(i16, Entity)> = dm
        .lights
        .iter()
        .filter(|l| l.spawns())
        .filter_map(|l| {
            let bone = u16::try_from(l.def.bone).ok()?;
            let anchor = prop_pose.as_mut()?.anchor_for(commands, root, bone)?;
            Some((l.def.bone, anchor))
        })
        .collect();
    // A carried light lights the world's scene; a frame's copy spawns none into it.
    if world {
        spawn_carried_lights(commands, &dm.lights, root, None, |bone| {
            light_anchors
                .iter()
                .find(|(b, _)| *b == bone)
                .map(|&(_, a)| a)
        });
    }
    // The ribbons sample the item model's own bone state (`0x830785`-`0x83078f`): a posed item's
    // the sequence its player plays (a flexing prop's BowPull/BowRelease, another's rolled idle
    // variation), a resting item's Stand slot 0.
    let ribbon_seq = if own_clock {
        benilla_world::ribbons::RibbonSeq::Host(root)
    } else {
        benilla_world::ribbons::RibbonSeq::Fixed(0)
    };
    for rb in dm.ribbons.iter().filter(|_| effects) {
        // A posed item's trail leaves its live bone, another's `root`.
        let (owner, use_pivot) = prop_pose
            .as_mut()
            .and_then(|p| p.anchor_for(commands, root, rb.def.bone))
            .map_or((root, false), |j| (j, true));
        let spawned = benilla_world::ribbons::spawn_ribbon_linked(
            commands,
            rb,
            owner,
            use_pivot,
            ctx.scale,
            ribbon_seq,
            // The item root, chained to the wearer, for its alpha.
            Some(root),
            // Entity-owned, no placed doodad.
            false,
            world.then_some(entity),
            Some((
                entity.to_bits(),
                benilla_world::model_render::SortOrigin::Entity(entity),
            )),
        );
        if let Some(e) = spawned {
            scene.place(commands, e);
        }
    }
    // Last, so every `anchor_for` above is already registered in it.
    if let Some(pose) = prop_pose {
        debug!(
            "posed item: unit {entity} display {} → own clock ({} bones, {} anchors)",
            hs.display,
            pose.locals.len(),
            pose.anchors.len()
        );
        commands.entity(root).insert(pose);
    }
    // A still's scene never advances, so its item holds the Stand its load arm rolled at time zero.
    if !scene.ticks_effects() {
        super::super::frame_scene::hold_still(commands, root);
    }
    debug!(
        "held attach: unit {entity} display {} → attach {} (bone {bone}, {} parts)",
        hs.display,
        hs.attach,
        parts.len()
    );
    Some(root)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::super::super::display::{empty_display, EntityPart};
    use super::super::{HeldSlot, ItemModelKind};
    use super::*;

    /// One synthetic item part, with or without an interior material variant.
    fn part(interior: bool) -> EntityPart {
        EntityPart {
            mesh: Handle::default(),
            geometry: std::sync::Arc::new(benilla_formats::RenderSubmesh::default()),
            aabb: None,
            skinned_mesh: None,
            welded_billboard: false,
            material: Handle::default(),
            material_interior: interior.then(Handle::default),
            material_interior_bake: None,
            material_interior_bake_blend: None,
            fade_blend: None,
            zfill: None,
            blend: benilla_formats::ModelBlend::Opaque,
            additive: false,
            two_sided: false,
            geoset_id: 0,
            char_slot: None,
            billboard: None,
            alpha_anim: None,
            rgb_anim: None,
            rgb_seq: None,
            uv_anim: None,
            uv_seq: None,
            uv_rot_seq: None,
            uv_scale_seq: None,
            ground_quad: None,
        }
    }

    /// A mesh handle distinct from the static form's `Handle::default()`.
    fn skinned_handle() -> Handle<Mesh> {
        Handle::Uuid(
            bevy::asset::uuid::Uuid::from_u128(0x5c1_11ed),
            std::marker::PhantomData,
        )
    }

    /// What the shoulder harness reports: the parts' tags, the wearer's and the item's palette
    /// slots, the mesh drawn, the item root's rider and the joint rig count.
    struct Attached {
        tags: Vec<u32>,
        wearer_slot: u16,
        item_rig: Option<u16>,
        mesh: Option<Handle<Mesh>>,
        /// The drawn mesh's joint indices, where the test built it.
        mesh_joints: Option<Vec<[u16; 4]>>,
        rider: Option<benilla_world::rig_rider::RigRider>,
        joints: usize,
        wearer: Entity,
        sorts: Vec<benilla_world::model_render::M2BatchSort>,
        /// The emitter's and the trail's place in the sort.
        cloud: Option<(Option<u64>, Option<Entity>)>,
        trail: Option<Option<u64>>,
    }

    fn attach_a_shoulder(welded: bool, riders: u32) -> Attached {
        attach_a_shoulder_with(welded, riders, false, false)
    }

    /// [`attach_a_shoulder`], with `extras` a card, an emitter and a trail on the item, and the item
    /// with its own look or without.
    fn attach_a_shoulder_with(welded: bool, riders: u32, extras: bool, own_look: bool) -> Attached {
        const KIND: ItemModelKind = ItemModelKind::ShoulderLeft;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<benilla_world::rig_palette::RigPalettes>();
        app.init_resource::<Assets<Mesh>>();
        let mut displays = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
        );
        let mut dm = empty_display();
        let mut p = part(false);
        p.welded_billboard = welded;
        p.skinned_mesh = Some(skinned_handle());
        dm.own_look = own_look;
        // One triangle, so a rigid mesh built from it has vertices to read.
        p.geometry = std::sync::Arc::new(benilla_formats::RenderSubmesh {
            positions: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            uvs: vec![[0.0; 2]; 3],
            indices: vec![0, 1, 2],
            ..Default::default()
        });
        dm.parts = Some(vec![p]);
        if extras {
            let sorted = std::sync::Arc::new(benilla_formats::RenderSubmesh {
                sort: Some(Default::default()),
                ..Default::default()
            });
            let parts = dm.parts.as_mut().unwrap();
            std::sync::Arc::make_mut(&mut parts[0].geometry).sort = Some(Default::default());
            parts.push(EntityPart {
                geometry: sorted,
                ..crate::entities::display_mirror_tests::part(Some(0))
            });
            let (emitter, ribbon) = crate::entities::spell_fx::plain_effects();
            (dm.emitters, dm.ribbons) = (vec![emitter], vec![ribbon]);
        }
        // A root and one spherical-billboard spike, as `LShoulder_Plate_PVPAlliance_A_01` has.
        dm.skeleton = benilla_assets::ModelSkeleton {
            joints: vec![
                benilla_assets::ModelJoint {
                    parent: -1,
                    local_translation: Vec3::ZERO,
                    billboard: None,
                    parent_arm: None,
                },
                benilla_assets::ModelJoint {
                    parent: 0,
                    local_translation: Vec3::Y,
                    billboard: Some(benilla_formats::BillboardKind::Spherical),
                    parent_arm: None,
                },
            ],
            spine_bone: None,
            head_bone: None,
            wheel_bones: [None; 8],
        };
        dm.inverse_bindposes = Some(Handle::default());
        displays.models.insert((7, KIND), dm);
        app.insert_resource(displays);

        let bones = BoneAttach {
            points: HashMap::from([(attach_id::SHOULDER_LEFT, (3u16, Vec3::ZERO))]),
            markers: HashMap::new(),
        };
        let mut items = HeldItems::default();
        items.slots[4] = Some(HeldSlot {
            display: 7,
            kind: KIND,
            attach: attach_id::SHOULDER_LEFT,
            visual: NO_GLOW,
        });
        let skin = benilla_world::rig_palette::RigSkin::allocate_body(
            app.world_mut()
                .resource_mut::<benilla_world::rig_palette::RigPalettes>()
                .as_mut(),
            8,
            riders,
            Handle::default(),
        )
        .expect("a fresh palette has room");
        let wearer_slot = skin.slot;
        let wearer = app
            .world_mut()
            .spawn((items, bones, Transform::default(), skin))
            .id();
        let pose = benilla_world::testing::test_rig_pose(wearer, &[Vec3::ZERO; 4]);
        app.world_mut().entity_mut(wearer).insert(pose);
        app.add_systems(Update, attach_held_items);
        app.update();

        let marked = app
            .world_mut()
            .query::<&benilla_world::model_fade::OwnLook>()
            .iter(app.world())
            .count();
        assert_eq!(marked, usize::from(own_look));
        let tags: Vec<u32> = app
            .world_mut()
            .query::<&MeshTag>()
            .iter(app.world())
            .map(|t| t.0)
            .collect();
        // The item root's slot is the one that is not the wearer's.
        let item_rig = app
            .world_mut()
            .query::<&benilla_world::rig_palette::RigSkin>()
            .iter(app.world())
            .map(|r| r.slot)
            .find(|&s| s != wearer_slot);
        let mesh = app
            .world_mut()
            .query::<&Mesh3d>()
            .iter(app.world())
            .map(|m| m.0.clone())
            .next();
        let rider = app
            .world_mut()
            .query::<&benilla_world::rig_rider::RigRider>()
            .iter(app.world())
            .next()
            .copied();
        let joints = app
            .world_mut()
            .query_filtered::<&benilla_world::rig_anim::RigPose, Without<HeldItems>>()
            .iter(app.world())
            .count();
        let mesh_joints = mesh.as_ref().and_then(|m| {
            match app
                .world()
                .resource::<Assets<Mesh>>()
                .get(m)?
                .attribute(benilla_assets::ATTRIBUTE_WOW_JOINT_INDEX)?
            {
                bevy::mesh::VertexAttributeValues::Uint16x4(j) => Some(j.clone()),
                _ => None,
            }
        });
        let sorts = app
            .world_mut()
            .query::<&benilla_world::model_render::M2BatchSort>()
            .iter(app.world())
            .copied()
            .collect();
        let cloud = app
            .world_mut()
            .query::<&benilla_world::particles::ParticleEmitter>()
            .iter(app.world())
            .next()
            .map(|e| (e.sort_group(), e.sort_host()));
        let trail = app
            .world_mut()
            .query::<&benilla_world::ribbons::RibbonTrail>()
            .iter(app.world())
            .next()
            .map(|t| t.sort_group());
        Attached {
            wearer,
            sorts,
            cloud,
            trail,
            tags,
            wearer_slot,
            item_rig,
            mesh,
            mesh_joints,
            rider,
            joints,
        }
    }

    /// An attached model is in its parent's scene: the copy's attachments are copied into the
    /// copy's scene (`0x834810`: `0x81f970` and `0x831630` for each). So a model frame's unit wears
    /// its shoulder, the shoulder's card, cloud and trail on its frame's layer, with the frame's
    /// mark and none of the world's picking marks or booth mirrors, while a world unit beside it
    /// wears the same item with all of them.
    #[test]
    fn a_frame_units_item_is_spawned_in_its_frames_scene_alone() {
        use benilla_world::interact::PickMesh;
        use benilla_world::scene_list::FrameSceneMember;
        use bevy::camera::visibility::RenderLayers;
        const KIND: ItemModelKind = ItemModelKind::ShoulderLeft;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<benilla_world::rig_palette::RigPalettes>();
        app.init_resource::<Assets<Mesh>>();
        let mut displays = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
        );
        let mut dm = empty_display();
        let sorted = std::sync::Arc::new(benilla_formats::RenderSubmesh {
            sort: Some(Default::default()),
            ..Default::default()
        });
        let mut mesh_part = part(false);
        mesh_part.geometry = sorted.clone();
        dm.parts = Some(vec![
            mesh_part,
            EntityPart {
                geometry: sorted,
                ..crate::entities::display_mirror_tests::part(Some(0))
            },
        ]);
        let (emitter, ribbon) = crate::entities::spell_fx::plain_effects();
        (dm.emitters, dm.ribbons) = (vec![emitter], vec![ribbon]);
        displays.models.insert((7, KIND), dm);
        app.insert_resource(displays);
        let layer = RenderLayers::layer(9);
        let wear = |app: &mut App, frame: bool| {
            let mut items = HeldItems::default();
            items.slots[4] = Some(HeldSlot {
                display: 7,
                kind: KIND,
                attach: attach_id::SHOULDER_LEFT,
                visual: NO_GLOW,
            });
            let bones = BoneAttach {
                points: HashMap::from([(attach_id::SHOULDER_LEFT, (3u16, Vec3::ZERO))]),
                markers: HashMap::new(),
            };
            let wearer = app
                .world_mut()
                .spawn((items, bones, Transform::default()))
                .id();
            if frame {
                app.world_mut().entity_mut(wearer).insert(
                    crate::entities::frame_scene::FrameBody {
                        net: crate::net::NetEntity {
                            kind: benilla_protocol::EntityKind::Player,
                            display_id: Some(49),
                            scale: 1.0,
                        },
                        layer: layer.clone(),
                        source: None,
                    },
                );
            }
            let pose = benilla_world::testing::test_rig_pose(wearer, &[Vec3::ZERO; 4]);
            app.world_mut().entity_mut(wearer).insert(pose);
            wearer
        };
        wear(&mut app, false);
        wear(&mut app, true);
        app.add_systems(Update, attach_held_items);
        app.update();

        let world = app.world_mut();
        // Each drawn batch, card, cloud and trail: (on the frame's layer with its mark, picked).
        let scenes = |world: &mut World, what: &str, of: Vec<Entity>| {
            let mut got: Vec<(bool, bool)> = of
                .iter()
                .map(|&e| {
                    let e = world.entity(e);
                    let framed =
                        e.get::<RenderLayers>() == Some(&layer) && e.contains::<FrameSceneMember>();
                    (framed, e.contains::<PickMesh>())
                })
                .collect();
            got.sort();
            assert_eq!(got, [(false, true), (true, false)], "{what}");
        };
        let batches = world
            .query_filtered::<Entity, (With<ModelPart>, Without<BillboardCard>)>()
            .iter(world)
            .collect();
        scenes(world, "batches", batches);
        let cards = world
            .query_filtered::<Entity, (With<ModelPart>, With<BillboardCard>)>()
            .iter(world)
            .collect();
        scenes(world, "cards", cards);
        for (what, of) in [
            (
                "clouds",
                world
                    .query_filtered::<Entity, With<benilla_world::particles::ParticleEmitter>>()
                    .iter(world)
                    .collect::<Vec<_>>(),
            ),
            (
                "trails",
                world
                    .query_filtered::<Entity, With<benilla_world::ribbons::RibbonTrail>>()
                    .iter(world)
                    .collect(),
            ),
        ] {
            let framed = of
                .iter()
                .filter(|&&e| {
                    world.entity(e).get::<RenderLayers>() == Some(&layer)
                        && world.entity(e).contains::<FrameSceneMember>()
                })
                .count();
            assert_eq!((of.len(), framed), (2, 1), "{what}");
        }
        // The booths mirror the world unit's item alone.
        let riders = world
            .query::<&crate::portrait::PortraitRider>()
            .iter(world)
            .count();
        let mirrors = world
            .query::<&crate::portrait::PortraitBillboard>()
            .iter(world)
            .count();
        let effects = world
            .query::<&crate::portrait::PortraitEffects>()
            .iter(world)
            .count();
        assert_eq!((riders, mirrors, effects), (1, 1, 1));
    }

    /// A pane's copy and a still's copy, each wearing display 7 at the left shoulder with glow
    /// `visual`, after the attach; display 7 is a batch, a card, a cloud and a trail.
    fn framed_wearers(visual: i32) -> (App, Entity, Entity) {
        use crate::entities::frame_scene::{FrameBody, FrameClock};
        use bevy::camera::visibility::RenderLayers;
        const KIND: ItemModelKind = ItemModelKind::ShoulderLeft;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<benilla_world::rig_palette::RigPalettes>();
        app.init_resource::<Assets<Mesh>>();
        let mut displays = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
        );
        let mut dm = empty_display();
        dm.parts = Some(vec![
            part(false),
            crate::entities::display_mirror_tests::part(Some(0)),
        ]);
        let (emitter, ribbon) = crate::entities::spell_fx::plain_effects();
        (dm.emitters, dm.ribbons) = (vec![emitter], vec![ribbon]);
        displays.models.insert((7, KIND), dm);
        app.insert_resource(displays);
        let wear = |app: &mut App, clock: FrameClock| {
            let mut items = HeldItems::default();
            items.slots[4] = Some(HeldSlot {
                display: 7,
                kind: KIND,
                attach: attach_id::SHOULDER_LEFT,
                visual,
            });
            let bones = BoneAttach {
                points: HashMap::from([(attach_id::SHOULDER_LEFT, (3u16, Vec3::ZERO))]),
                markers: HashMap::new(),
            };
            let wearer = app
                .world_mut()
                .spawn((
                    items,
                    bones,
                    Transform::default(),
                    clock,
                    FrameBody {
                        net: crate::net::NetEntity {
                            kind: benilla_protocol::EntityKind::Player,
                            display_id: Some(49),
                            scale: 1.0,
                        },
                        layer: RenderLayers::layer(9),
                        source: None,
                    },
                ))
                .id();
            let pose = benilla_world::testing::test_rig_pose(wearer, &[Vec3::ZERO; 4]);
            app.world_mut().entity_mut(wearer).insert(pose);
            wearer
        };
        let pane = wear(&mut app, FrameClock::Live);
        let still = wear(&mut app, FrameClock::Still);
        app.add_systems(Update, attach_held_items);
        app.update();
        (app, pane, still)
    }

    /// A round portrait's copy is a still: its scene is walked at the time it was made, so each
    /// model's particle step is by zero (`0x828ccc`-`0x828cfe`, the model's time taken from the
    /// scene at `0x834828`) and no particle is born and no trail laid. The still's item spawns
    /// its batches and card but no cloud or trail; a pane's copy wearing the same item spawns
    /// both.
    #[test]
    fn a_stills_item_spawns_no_cloud_or_trail() {
        let (mut app, pane, still) = framed_wearers(NO_GLOW);
        let world = app.world_mut();
        let attached = world
            .query::<&HeldAttached>()
            .iter(world)
            .filter(|a| a.applied.slots[4].is_some())
            .count();
        assert_eq!(attached, 2, "both copies wear the item");
        let batches = world
            .query_filtered::<(), With<ModelPart>>()
            .iter(world)
            .count();
        assert_eq!(batches, 4, "each copy draws the batch and the card");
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
        assert_ne!(pane, still);
    }

    /// A model frame's copy carries its items' glows: 12340's copy duplicates each attached model
    /// and, through `0x834810` again at `0x81f9a4`, the models hung on it, the glow among them. So
    /// a pane's and a still's item roots each take the glow to hang, in the frame's scene.
    #[test]
    fn a_frames_copy_carries_its_items_glow() {
        let (mut app, pane, still) = framed_wearers(25);
        let world = app.world_mut();
        let mut wearers: Vec<_> = world
            .query_filtered::<(
                &benilla_world::model_fade::ParentModel,
                &crate::entities::item_glow::ItemGlow,
            ), With<benilla_world::scene_list::FrameSceneMember>>()
            .iter(world)
            .map(|(p, g)| (p.0, g.visual, g.attach))
            .collect();
        wearers.sort_unstable();
        let mut want = vec![
            (pane, 25, attach_id::SHOULDER_LEFT),
            (still, 25, attach_id::SHOULDER_LEFT),
        ];
        want.sort_unstable();
        assert_eq!(wearers, want, "each copy's item root takes the glow");
    }

    fn attach_a_welded_shoulder() -> Attached {
        attach_a_shoulder(true, 0)
    }

    /// Attach one helm; returns the parts' tags and the wearer's slot (0 for a boneless wearer).
    fn attach_a_helm(rigged: bool, interior: bool) -> (Vec<u32>, u16) {
        const HELM_KIND: ItemModelKind = ItemModelKind::Helm { race: 3, sex: 0 };
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        // `RigSkin`'s free hook frees the slot through this on teardown.
        app.init_resource::<benilla_world::rig_palette::RigPalettes>();
        app.init_resource::<Assets<Mesh>>();
        let mut displays = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
        );
        let mut dm = empty_display();
        dm.parts = Some(vec![part(interior)]);
        displays.models.insert((7, HELM_KIND), dm);
        app.insert_resource(displays);

        let bones = BoneAttach {
            points: HashMap::from([(attach_id::HELM, (3u16, Vec3::ZERO))]),
            markers: HashMap::new(),
        };
        let mut items = HeldItems::default();
        items.slots[3] = Some(HeldSlot {
            display: 7,
            kind: HELM_KIND,
            attach: attach_id::HELM,
            visual: NO_GLOW,
        });
        let skin = rigged.then(|| {
            benilla_world::rig_palette::RigSkin::allocate_bones(
                app.world_mut()
                    .resource_mut::<benilla_world::rig_palette::RigPalettes>()
                    .as_mut(),
                8,
                Handle::default(),
            )
            .expect("a fresh palette has room")
        });
        let slot = skin.as_ref().map_or(0, |s| s.slot);
        let mut wearer = app.world_mut().spawn((items, bones, Transform::default()));
        if let Some(skin) = skin {
            wearer.insert(skin);
        }
        let wearer = wearer.id();
        let pose = benilla_world::testing::test_rig_pose(wearer, &[Vec3::ZERO; 4]);
        app.world_mut().entity_mut(wearer).insert(pose);
        app.add_systems(Update, attach_held_items);
        app.update();

        let mut tags: Vec<u32> = app
            .world_mut()
            .query::<&MeshTag>()
            .iter(app.world())
            .map(|t| t.0)
            .collect();
        tags.sort_unstable();
        (tags, slot)
    }

    /// An attached model inherits its parent's computed colours.
    #[test]
    fn an_attachment_wears_its_wearers_instance_slot() {
        for interior in [true, false] {
            let (tags, slot) = attach_a_helm(true, interior);
            assert!(slot >= 1, "the wearer really has a rig");
            assert_eq!(tags.len(), 1, "one part, one tag (interior={interior})");
            assert_eq!(
                benilla_world::mesh_tag::rig_of(tags[0]),
                slot,
                "the wearer's slot, interior={interior}",
            );
        }
    }

    #[test]
    fn a_part_without_an_interior_variant_still_gets_a_tag() {
        let (tags, _) = attach_a_helm(true, false);
        assert_eq!(tags.len(), 1);
        assert_ne!(tags[0], 0, "not the untagged ⇒ opaque sentinel");
        assert!((benilla_world::mesh_tag::alpha_of(tags[0]) - 1.0).abs() < 1.0 / 63.0);
    }

    #[test]
    fn a_rigless_wearer_leaves_the_slot_at_identity() {
        let (tags, _) = attach_a_helm(false, true);
        assert_eq!(tags.len(), 1);
        assert_eq!(benilla_world::mesh_tag::rig_of(tags[0]), 0);
    }

    /// A display welded to a billboard bone gets its own joint rig.
    #[test]
    fn a_welded_billboard_item_spawns_its_own_rig() {
        let a = attach_a_welded_shoulder();
        let item_slot = a
            .item_rig
            .expect("the welded display allocates a palette slot");
        assert!(a.wearer_slot >= 1, "the wearer really has a rig of its own");
        assert_ne!(
            item_slot, a.wearer_slot,
            "the item's palette is not the wearer's"
        );
        assert_eq!(a.tags.len(), 1);
        assert_eq!(
            benilla_world::mesh_tag::rig_of(a.tags[0]),
            item_slot,
            "the part indexes the ITEM's palette, not the body's"
        );
        assert_eq!(
            a.mesh,
            Some(skinned_handle()),
            "…and draws the skinned twin"
        );
        // A welded display needs the camera-replaced joint rig; a rigid rider frame cannot bend.
        assert_eq!(a.joints, 1, "the welded item poses a rig of its own");
        assert!(a.rider.is_none(), "…and is not a rider");
    }

    /// On a wearer with rider rows, an ordinary item takes no slot: its parts draw through the
    /// wearer's slot on the shoulder's own rider row.
    #[test]
    fn an_ordinary_item_rides_a_row_of_its_wearers_slot() {
        let a = attach_a_shoulder(false, ATTACH_SLOTS as u32);
        assert_eq!(a.item_rig, None, "no slot of its own");
        assert_eq!(
            benilla_world::mesh_tag::rig_of(a.tags[0]),
            a.wearer_slot,
            "the part indexes the WEARER's slot"
        );
        let rider = a.rider.expect("the item root carries the rider");
        assert_eq!(rider.slot, a.wearer_slot);
        assert_eq!(rider.row, Some(4), "the right shoulder's attach slot, 4");
        assert_eq!(rider.bone, 3, "composed from the wearer's attach bone");
        assert_ne!(
            a.mesh,
            Some(skinned_handle()),
            "a rigid mesh, not the item's twin"
        );
        let joints = a.mesh_joints.expect("the rigid mesh carries joints");
        let row = benilla_assets::RIDER_JOINT_BIT | 4;
        assert!(
            !joints.is_empty() && joints.iter().all(|j| j[0] == row),
            "every vertex on rider row 4: {joints:?}"
        );
    }

    /// Every see-through element of an item ranks among its wearer's, at the wearer's sort depth
    /// (`0x82e371`).
    #[test]
    fn an_item_ranks_in_its_wearers_transparent_order() {
        use benilla_world::model_render::SortOrigin;
        let a = attach_a_shoulder_with(false, ATTACH_SLOTS as u32, true, false);
        let wearer = a.wearer.to_bits();
        assert_eq!(a.sorts.len(), 2, "the mesh and the card");
        assert_eq!(a.sorts[0].model, a.sorts[1].model);
        assert_ne!(a.sorts[0].model, wearer);
        for s in &a.sorts {
            assert_eq!(s.group, wearer);
            assert!(
                matches!(s.origin, SortOrigin::Host(e) | SortOrigin::Entity(e) if e == a.wearer)
            );
        }
        assert_eq!(a.cloud, Some((Some(wearer), Some(a.wearer))));
        assert_eq!(a.trail, Some(Some(wearer)));
    }

    /// A worn item with global flag `0x4` is marked, so that its wearer's highlight doesn't reach it
    /// (`0x82e1d0`); the harness counts the marks.
    #[test]
    fn an_item_with_its_own_look_is_marked() {
        for own_look in [false, true] {
            attach_a_shoulder_with(false, ATTACH_SLOTS as u32, false, own_look);
        }
    }

    /// A wearer with no rider rows (an invisible holder) gives its item a slot of its own: one
    /// rigid frame in the wearer's rig, never an absolute f32 world matrix, which at ~9500 yd
    /// falls on a 0.98 mm grid.
    #[test]
    fn an_ordinary_item_rides_one_rigid_frame_in_its_wearers_rig() {
        let a = attach_a_shoulder(false, 0);
        let item_slot = a.item_rig.expect("an ordinary item takes a rider slot");
        assert_ne!(item_slot, a.wearer_slot, "its palette is not the wearer's");
        assert_eq!(
            benilla_world::mesh_tag::rig_of(a.tags[0]),
            item_slot,
            "the part indexes the RIDER's palette"
        );
        assert_eq!(
            a.mesh,
            Some(skinned_handle()),
            "…and draws the skinned twin, or the slot would place nothing"
        );
        let rider = a.rider.expect("the item root carries the rider");
        assert_eq!(rider.slot, item_slot);
        assert_eq!(rider.row, None, "its own slot's every row");
        assert_eq!(rider.bone, 3, "composed from the wearer's attach bone");
        assert_eq!(rider.local, Vec3::ZERO, "…at the attachment point's offset");
        assert_eq!(a.joints, 0, "a rigid item builds no joint rig");
    }

    /// Only the ranged prop (`[+0xb40]`) gets a pose, a player and emitters on its bone and clock.
    #[test]
    fn a_flexing_ranged_prop_gets_a_pose_a_clock_and_hosted_emitters() {
        fn attach(slot_idx: usize, attach: u16) -> (App, Option<Entity>) {
            let mut app = App::new();
            app.add_plugins(MinimalPlugins);
            app.init_resource::<benilla_world::rig_palette::RigPalettes>();
            app.init_resource::<Assets<Mesh>>();
            app.init_resource::<Assets<bevy::image::Image>>();
            let mut displays = ItemDisplays::icons_for_tests(
                benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
            );
            let mut dm = empty_display();
            let mut p = part(false);
            p.skinned_mesh = Some(skinned_handle());
            dm.parts = Some(vec![p]);
            dm.skeleton = benilla_assets::ModelSkeleton {
                joints: vec![
                    benilla_assets::ModelJoint {
                        parent: -1,
                        local_translation: Vec3::ZERO,
                        billboard: None,
                        parent_arm: None,
                    },
                    // The muzzle bone the emitter hangs off.
                    benilla_assets::ModelJoint {
                        parent: 0,
                        local_translation: Vec3::X,
                        billboard: None,
                        parent_arm: None,
                    },
                ],
                spine_bone: None,
                head_bone: None,
                wheel_bones: [None; 8],
            };
            dm.inverse_bindposes = Some(Handle::default());
            // A firearm's animation shape: Stand + BowRelease, and no BowPull.
            dm.animations = Some(benilla_assets::ModelAnimations {
                clips: Vec::new(),
                playable_animation_lookup: Vec::new(),
                // `owns(161)`, the reference's animation-presence test.
                animation_lookup: {
                    let mut v = vec![0xffffu16; 162];
                    v[0] = 0;
                    v[crate::ranged_flex::BOW_RELEASE as usize] = 1;
                    v
                },
                global_bones: Vec::new(),
                first_seq: None,
                pose: Default::default(),
            });
            let mut em = benilla_assets::ModelEmitter {
                def: benilla_world::testing::plain_particle_def(),
                texture: Some(Handle::default()),
                bone_pivot: [0.0; 3],
                billboard: None,
                recursion: None,
                geometry: None,
                owner_reach: 0.0,
                water_bound: (Vec3::ZERO, 0.0),
                idle_seq: 0,
            };
            em.def.bone = 1;
            dm.emitters = vec![em];
            displays.models.insert((7, ItemModelKind::Weapon), dm);
            app.insert_resource(displays);

            let bones = BoneAttach {
                points: HashMap::from([(attach, (3u16, Vec3::ZERO))]),
                markers: HashMap::new(),
            };
            let mut items = HeldItems::default();
            items.slots[slot_idx] = Some(HeldSlot {
                display: 7,
                kind: ItemModelKind::Weapon,
                attach,
                visual: NO_GLOW,
            });
            let wearer = app
                .world_mut()
                .spawn((items, bones, Transform::default()))
                .id();
            let pose = benilla_world::testing::test_rig_pose(wearer, &[Vec3::ZERO; 4]);
            app.world_mut().entity_mut(wearer).insert(pose);
            app.add_systems(Update, attach_held_items);
            app.update();
            (app, Some(wearer))
        }

        let (mut app, wearer) = attach(2, attach_id::HAND_RIGHT);
        let wearer = wearer.unwrap();
        let (prop, owner) = app
            .world_mut()
            .query::<(Entity, &crate::ranged_flex::RangedProp)>()
            .iter(app.world())
            .map(|(e, p)| (e, p.owner))
            .next()
            .expect("the ranged prop is marked");
        assert_eq!(owner, wearer, "…and names its wearer, like `[+0xb40]` does");
        assert!(
            app.world()
                .entity(prop)
                .contains::<benilla_world::rig_anim::AnimPlayer>()
                && app
                    .world()
                    .entity(prop)
                    .contains::<benilla_world::rig_anim::RigPose>(),
            "a flexing prop carries a player and a pose of its own"
        );
        let hosts: Vec<Option<Entity>> = app
            .world_mut()
            .query::<&benilla_world::particles::ParticleEmitter>()
            .iter(app.world())
            .map(|e| e.emit_host())
            .collect();
        assert_eq!(
            hosts,
            vec![Some(prop)],
            "its emitter reads the sequence the PROP is playing"
        );
        let anchors: Vec<(Entity, u16)> = app
            .world_mut()
            .query::<&benilla_world::rig_anim::RigAnchor>()
            .iter(app.world())
            .map(|a| (a.rig, a.bone))
            .collect();
        assert!(
            anchors.contains(&(prop, 1)),
            "the emitter minted the muzzle bone's anchor: {anchors:?}"
        );

        // The same display in the mainhand keeps the resting lane.
        let (mut app, _) = attach(0, attach_id::HAND_RIGHT);
        assert_eq!(
            app.world_mut()
                .query::<&crate::ranged_flex::RangedProp>()
                .iter(app.world())
                .count(),
            0,
            "a melee item is never armed — the reference only ever re-anims the ranged prop"
        );
        let hosts: Vec<Option<Entity>> = app
            .world_mut()
            .query::<&benilla_world::particles::ParticleEmitter>()
            .iter(app.world())
            .map(|e| e.emit_host())
            .collect();
        assert_eq!(
            hosts,
            vec![None],
            "…and its emitter stays on the pinned clock"
        );
    }

    /// Wears a one-bone helm on a wearer with rider rows. The helm has one looping 33 ms sequence,
    /// `anim_id` (0 for Stand), whose one translation key on bone 0 is `key` where given (the rest
    /// offset is zero), and a global-sequence bone when `gseq`; its inverse bindposes are the
    /// identity. `first_seq` is set as the loader sets it: only for a Stand whose head's key moves
    /// the bone. The helm attaches at the next update. Returns the wearer's palette slot.
    fn wear_helm(app: &mut App, anim_id: u16, key: Option<Vec3>, gseq: bool) -> u16 {
        wear_helm_variations(app, anim_id, &[key], gseq)
    }

    /// [`wear_helm`] with one variation of `anim_id` per entry of `keys`, in file order, each a
    /// looping 33 ms sequence of equal frequency whose bone 0 holds that key.
    fn wear_helm_variations(app: &mut App, anim_id: u16, keys: &[Option<Vec3>], gseq: bool) -> u16 {
        wear_variations(app, false, anim_id, keys, gseq)
    }

    /// [`wear_helm_variations`], or with `ranged` the same model as a ranged weapon: in slot 2 at
    /// the right hand, with a clamped BowPull (160) that poses no bone after its Stands.
    fn wear_variations(
        app: &mut App,
        ranged: bool,
        anim_id: u16,
        keys: &[Option<Vec3>],
        gseq: bool,
    ) -> u16 {
        use bevy::mesh::skinning::SkinnedMeshInverseBindposes;

        let (slot_idx, kind, attach) = if ranged {
            (2, ItemModelKind::Weapon, attach_id::HAND_RIGHT)
        } else {
            (3, ItemModelKind::Helm { race: 1, sex: 0 }, attach_id::HELM)
        };
        let mut displays = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
        );
        let mut dm = empty_display();
        let mut p = part(false);
        p.skinned_mesh = Some(skinned_handle());
        p.geometry = std::sync::Arc::new(benilla_formats::RenderSubmesh {
            positions: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            uvs: vec![[0.0; 2]; 3],
            indices: vec![0, 1, 2],
            ..Default::default()
        });
        dm.parts = Some(vec![p]);
        dm.skeleton = benilla_assets::ModelSkeleton {
            joints: vec![benilla_assets::ModelJoint {
                parent: -1,
                local_translation: Vec3::ZERO,
                billboard: None,
                parent_arm: None,
            }],
            spine_bone: None,
            head_bone: None,
            wheel_bones: [None; 8],
        };
        dm.inverse_bindposes = Some(
            app.world_mut()
                .resource_mut::<Assets<SkinnedMeshInverseBindposes>>()
                .add(SkinnedMeshInverseBindposes::from(vec![Mat4::IDENTITY])),
        );
        // Each sequence's pose source: bone 0 held at its key.
        let mut pose = benilla_assets::PoseSource {
            bone_parents: vec![-1],
            bone_key_ids: vec![-1],
            ..Default::default()
        };
        for key in keys {
            let mut clip = benilla_assets::PoseClip::default();
            if let Some(key) = key {
                clip.push(benilla_assets::PoseBone {
                    bone: 0,
                    translation: benilla_assets::PoseTrack::new(&[(0.0, *key)]),
                    rotation: benilla_assets::PoseTrack::default(),
                    scale: benilla_assets::PoseTrack::default(),
                });
            }
            pose.clips.push(clip);
        }
        let moves = keys[0].is_some_and(|k| k != Vec3::ZERO);
        let frequency = (0x7fff / keys.len()) as u16;
        let mut animation_lookup = vec![0];
        let mut clips: Vec<_> = (0..keys.len())
            .map(|i| (anim_id, i, true, keys[i].is_some()))
            .collect();
        if ranged {
            let pull = crate::ranged_flex::BOW_PULL;
            animation_lookup.resize(pull as usize + 1, 0xffff);
            animation_lookup[pull as usize] = keys.len() as u16;
            clips.push((pull, keys.len(), false, false));
        }
        dm.animations = Some(benilla_assets::ModelAnimations {
            // Looping 33 ms sequences, as the helm has.
            clips: clips
                .into_iter()
                .map(
                    |(anim_id, i, looping, poses_bones)| benilla_assets::AnimClip {
                        anim_id,
                        seq_index: i,
                        looping,
                        duration: 0.033,
                        move_speed: 0.0,
                        blend_time: 0.0,
                        bounds_center: Vec3::ZERO,
                        bounds_radius: 0.0,
                        bounds_min: Vec3::ZERO,
                        bounds_max: Vec3::ZERO,
                        events: Vec::new().into(),
                        frequency,
                        replay: (0, 0),
                        poses_bones,
                        outgoing_clamps: false,
                    },
                )
                .collect(),
            playable_animation_lookup: Vec::new(),
            animation_lookup,
            global_bones: if gseq {
                vec![benilla_assets::GlobalBone {
                    bone: 0,
                    translation: None,
                    rotation: None,
                    scale: None,
                }]
            } else {
                Vec::new()
            },
            first_seq: (anim_id == 0 && moves).then_some(0),
            pose: std::sync::Arc::new(pose),
        });
        displays.models.insert((7, kind), dm);
        app.insert_resource(displays);

        let bones = BoneAttach {
            points: HashMap::from([(attach, (3u16, Vec3::ZERO))]),
            markers: HashMap::new(),
        };
        let mut items = HeldItems::default();
        items.slots[slot_idx] = Some(HeldSlot {
            display: 7,
            kind,
            attach,
            visual: NO_GLOW,
        });
        // A wearer with rider rows, so a resting helm has its row to take.
        let skin = benilla_world::rig_palette::RigSkin::allocate_body(
            app.world_mut()
                .resource_mut::<benilla_world::rig_palette::RigPalettes>()
                .as_mut(),
            8,
            ATTACH_SLOTS as u32,
            Handle::default(),
        )
        .expect("a fresh palette has room");
        let wearer_slot = skin.slot;
        let wearer = app
            .world_mut()
            .spawn((items, bones, Transform::default(), skin))
            .id();
        let pose = benilla_world::testing::test_rig_pose(wearer, &[Vec3::ZERO; 4]);
        app.world_mut().entity_mut(wearer).insert(pose);
        app.add_systems(Update, attach_held_items);
        wearer_slot
    }

    /// The helm's root and its rider, once attached.
    fn helm_rider(app: &mut App) -> (Entity, benilla_world::rig_rider::RigRider) {
        app.world_mut()
            .query::<(Entity, &benilla_world::rig_rider::RigRider)>()
            .iter(app.world())
            .map(|(e, r)| (e, *r))
            .next()
            .expect("the helm rides its wearer")
    }

    /// A helm whose idle sequence moves a bone (one that keys its root 0.186 yd down onto the head)
    /// draws posed, as 12340 animates an attached model like a standalone one
    /// (`0x82e680`, `0x82e6fd`): its own palette slot with its inverse bindposes, a pose and a
    /// clock looping that idle, and no ranged-prop marker; so does one with no Stand, whose first
    /// sequence the load arms instead. The same helm with an idle keyed at rest, or with only a
    /// global-sequence bone, takes the row or the pose as its data says.
    #[test]
    fn a_helm_whose_idle_moves_a_bone_draws_posed() {
        /// What the attach left on the helm's root.
        struct Seat {
            own_slot: bool,
            row: Option<u16>,
            posed: bool,
            clock: bool,
            ranged: bool,
            gseq: bool,
            rolls: bool,
            /// The booth mirror carries the helm's rig, so a model frame poses it too.
            booth: bool,
        }
        fn attach(anim_id: u16, keys: &[Option<Vec3>], gseq: bool) -> Seat {
            let mut app = App::new();
            app.add_plugins(MinimalPlugins);
            app.init_resource::<benilla_world::rig_palette::RigPalettes>();
            app.init_resource::<Assets<Mesh>>();
            app.init_resource::<Assets<bevy::image::Image>>();
            app.init_resource::<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>();
            let wearer_slot = wear_helm_variations(&mut app, anim_id, keys, gseq);
            app.update();

            let (root, rider) = helm_rider(&mut app);
            let poses: Vec<bool> = app
                .world_mut()
                .query::<&crate::portrait::PortraitRider>()
                .iter(app.world())
                .map(|r| r.pose.is_some())
                .collect();
            assert!(!poses.is_empty(), "the helm stamps its booth mirror");
            let booth = poses.iter().all(|&p| p);
            let e = app.world().entity(root);
            Seat {
                booth,
                own_slot: rider.slot != wearer_slot
                    && e.get::<benilla_world::rig_palette::RigSkin>()
                        .is_some_and(|s| s.slot == rider.slot),
                row: rider.row,
                posed: e.contains::<benilla_world::rig_anim::RigPose>(),
                clock: e.contains::<benilla_world::rig_anim::AnimPlayer>(),
                ranged: e.contains::<crate::ranged_flex::RangedProp>(),
                gseq: e.contains::<benilla_world::rig_anim::GlobalSeqDrive>(),
                rolls: e.contains::<super::super::idle_roll::ItemIdleRoll>(),
            }
        }

        // Project Reforged's Stormwind helm: its root keyed 0.186 yd down and 0.059 yd back.
        let key = benilla_assets::coords::wow_to_bevy([-0.0587, 0.0, -0.1862]);
        let moved = attach(0, &[Some(key)], false);
        assert!(
            moved.own_slot && moved.row.is_none(),
            "a helm whose idle moves a bone takes a slot of its own, not a row of its wearer's"
        );
        assert!(
            moved.posed && moved.clock,
            "…with a pose and a clock looping its idle, as 12340 animates an attached model"
        );
        assert!(!moved.ranged, "…but it is no ranged prop");
        assert!(moved.booth, "…and its booth mirror poses it the same way");
        assert!(
            !moved.gseq,
            "…and has no global-sequence drive without such a bone"
        );
        assert!(!moved.rolls, "…nor a variation roll with one Stand");

        // Keyed, but at the rest offset: 12340 samples it to the bind pose.
        let resting = attach(0, &[Some(Vec3::ZERO)], false);
        assert!(
            !resting.own_slot && resting.row == Some(3) && !resting.posed && !resting.clock,
            "a helm whose idle rests on the bind pose keeps the row of its wearer's slot"
        );
        assert!(!resting.booth, "…and a booth seats it at its bind pose");

        // The dwarf, gnome and tauren models of that helm have no Stand, only sequence 2, which
        // the load arms instead (`0x8342ba`-`0x8342f0`); the loader leaves `first_seq` unset.
        let no_stand = attach(2, &[Some(key)], false);
        assert!(
            no_stand.own_slot && no_stand.posed && no_stand.clock && no_stand.booth,
            "a helm with no Stand is posed by the first sequence it is armed with, in a booth too"
        );

        let global = attach(0, &[None], true);
        assert!(
            global.own_slot && global.posed && global.gseq && global.booth,
            "a helm with a global-sequence bone is posed by that bone's own clock"
        );

        // Stock `axe_2h_blacktemple_d_01`: its first Stand rests, its second moves, and 12340
        // rolls between them (`0x832cdf`, `0x8320f6`).
        let second = attach(0, &[Some(Vec3::ZERO), Some(key)], false);
        assert!(
            second.own_slot && second.posed && second.clock && second.rolls && second.booth,
            "a helm whose first Stand rests but whose second moves is posed, and rolls its Stand"
        );
        let both_rest = attach(0, &[Some(Vec3::ZERO), Some(Vec3::ZERO)], false);
        assert!(
            both_rest.row == Some(3) && !both_rest.posed && !both_rest.rolls && !both_rest.booth,
            "a helm whose every Stand rests keeps its wearer's row"
        );
    }

    /// A round portrait's item holds the first frame of the Stand its own load arm rolled (variation
    /// −1, `0x8342e9` → `0x832cdf`), its global sequences at zero too: the portrait arms the body
    /// alone (`0x61982c`) and never advances its scene, which the item's clock is (no `0x81c9c0` in
    /// `0x619690`-`0x619d50`). A pane's item runs, rolls and drives them.
    #[test]
    fn a_stills_posed_item_holds_its_first_frame_and_a_panes_runs() {
        use crate::entities::frame_scene::{FrameBody, FrameClock};
        use benilla_world::rig_anim::{AnimPlayer, GlobalSeqDrive, RigPose};
        use bevy::ecs::system::RunSystemOnce;
        const AT_ZERO: Vec3 = Vec3::splat(0.5);
        for clock in [FrameClock::Live, FrameClock::Still] {
            let mut app = App::new();
            app.add_plugins(MinimalPlugins);
            app.init_resource::<benilla_world::rig_palette::RigPalettes>();
            app.init_resource::<benilla_assets::AnimRng>();
            app.init_resource::<Assets<Mesh>>();
            app.init_resource::<Assets<bevy::image::Image>>();
            app.init_resource::<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>();
            let key = Some(Vec3::new(0.0, -0.2, 0.0));
            wear_helm_variations(&mut app, 0, &[key, key], true);
            let mut displays = app.world_mut().resource_mut::<ItemDisplays>();
            for dm in displays.models.values_mut() {
                let anims = dm.animations.as_mut().expect("the helm's");
                anims.global_bones[0].scale = Some(benilla_assets::GlobalSeqChannel {
                    period: 100.0,
                    keys: vec![(0.0, AT_ZERO), (100.0, Vec3::splat(2.0))],
                });
            }
            let wearer = app
                .world_mut()
                .query_filtered::<Entity, With<HeldItems>>()
                .single(app.world())
                .expect("one wearer");
            app.world_mut().entity_mut(wearer).insert((
                clock,
                FrameBody {
                    net: crate::net::NetEntity {
                        kind: benilla_protocol::EntityKind::Player,
                        display_id: Some(49),
                        scale: 1.0,
                    },
                    layer: bevy::camera::visibility::RenderLayers::layer(9),
                    source: None,
                },
            ));
            app.update();
            app.world_mut()
                .run_system_once(super::super::idle_roll::roll_item_idle)
                .expect("the roll runs");
            let (root, _) = helm_rider(&mut app);
            let e = app.world().entity(root);
            let stand = e.get::<AnimPlayer>().unwrap().root().unwrap().current;
            assert!(stand.clip.is_some(), "{clock:?}: its Stand is armed");
            let held = stand.rate == 0.0 && stand.sample_time_ms(1 << 40) == 0;
            let runs = (
                e.contains::<super::super::idle_roll::ItemIdleRoll>(),
                e.contains::<GlobalSeqDrive>(),
            );
            let scale = e.get::<RigPose>().unwrap().locals[0].scale;
            match clock {
                FrameClock::Live => assert_eq!((held, runs), (false, (true, true))),
                FrameClock::Still => {
                    assert!(held, "the still's item stands on its first frame");
                    assert_eq!(runs, (false, false), "nothing moves it later");
                    assert_eq!(scale, AT_ZERO, "its global sequences at zero");
                }
            }
        }
    }

    /// The ranged weapon rolls its Stand from the spawn, as 12340's load arm passes variation −1 to
    /// every model it loads, the ranged weapon's included (`0x8342ba`-`0x8342f0`, `0x832cdf`): a
    /// bow whose Stands all rest is posed for its BowPull and gets the roll where its Stand has more
    /// than one variation, and none with one.
    #[test]
    fn a_ranged_weapon_rolls_its_stand_from_the_spawn() {
        fn attach(keys: &[Option<Vec3>]) -> (bool, bool, bool) {
            let mut app = App::new();
            app.add_plugins(MinimalPlugins);
            app.init_resource::<benilla_world::rig_palette::RigPalettes>();
            app.init_resource::<Assets<Mesh>>();
            app.init_resource::<Assets<bevy::image::Image>>();
            app.init_resource::<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>();
            wear_variations(&mut app, true, 0, keys, false);
            app.update();
            let (root, _) = helm_rider(&mut app);
            let e = app.world().entity(root);
            (
                e.contains::<crate::ranged_flex::RangedProp>(),
                e.contains::<benilla_world::rig_anim::RigPose>(),
                e.contains::<super::super::idle_roll::ItemIdleRoll>(),
            )
        }
        let (ranged, posed, rolls) = attach(&[Some(Vec3::ZERO), Some(Vec3::ZERO)]);
        assert!(
            ranged && posed,
            "a bow that owns BowPull is the ranged prop, posed though its Stands rest"
        );
        assert!(rolls, "…and rolls its two Stands from the spawn");
        let (ranged, posed, rolls) = attach(&[Some(Vec3::ZERO)]);
        assert!(
            ranged && posed && !rolls,
            "a bow with one Stand has nothing to roll"
        );
    }

    /// The posed helm draws its own pose on its placement, row `b` = `F × model[b] × ibp[b]`, as
    /// 12340's full animate samples the attached model's tracks (`0x828680` at `0x82f82a` in
    /// `0x82f0f0`): its Stand key, which sets the root of Project Reforged's Stormwind helm
    /// 0.186 yd down and 0.059 yd back, moves the drawn helm onto the head, where the bind pose
    /// would leave it above.
    #[test]
    fn a_posed_helm_draws_its_keyed_root_not_its_bind_pose() {
        use bevy::mesh::skinning::SkinnedMeshInverseBindposes;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<Assets<SkinnedMeshInverseBindposes>>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<bevy::image::Image>>()
            .init_resource::<benilla_world::lighting::PropProbes>();
        benilla_world::rig_palette::plugin(&mut app);
        benilla_world::rig_anim::plugin(&mut app);
        let key = benilla_assets::coords::wow_to_bevy([-0.0587, 0.0, -0.1862]);
        let wearer_slot = wear_helm(&mut app, 0, Some(key), false);
        // The attach, then the frames that pose the helm and write its rows.
        for _ in 0..3 {
            app.update();
        }

        let (_, rider) = helm_rider(&mut app);
        assert_ne!(
            rider.slot, wearer_slot,
            "the posed helm has a slot of its own"
        );
        let rows = app
            .world()
            .resource::<benilla_world::rig_palette::RigPalettes>()
            .rig_rows(rider.slot, 1)
            .expect("the helm's rows were written");
        let at = rows[0].w_axis.truncate();
        assert!(
            at.abs_diff_eq(key, 1.0e-5),
            "the helm's root draws where its Stand keys it: {at:?}, want {key:?}"
        );
        assert!(
            at.length() > 0.15,
            "…well away from the bind pose's placement at the attachment, or this proves nothing"
        );
    }

    /// What hangs on a posed item takes its bone's live matrix, as 12340 hangs every child
    /// (`0x82e625`-`0x82e647`): its cards, trails and lights ride the bone's anchor. On a resting
    /// item they ride its root.
    #[test]
    fn what_hangs_on_a_posed_item_rides_its_bone() {
        for posed in [false, true] {
            let mut app = App::new();
            app.add_plugins(MinimalPlugins);
            app.init_resource::<benilla_world::rig_palette::RigPalettes>();
            app.init_resource::<Assets<Mesh>>();
            app.init_resource::<Assets<bevy::image::Image>>();
            app.init_resource::<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>();
            wear_helm(&mut app, 0, posed.then_some(Vec3::Y * -0.2), false);
            {
                let mut displays = app.world_mut().resource_mut::<ItemDisplays>();
                let dm = displays
                    .models
                    .get_mut(&(7, ItemModelKind::Helm { race: 1, sex: 0 }))
                    .expect("the helm's display");
                let mut card = part(false);
                card.billboard = Some(benilla_assets::BillboardInfo {
                    pivot: Vec3::ZERO,
                    bone: 0,
                    kind: benilla_formats::BillboardKind::Spherical,
                    scale_anim: None,
                    seq_translations: Vec::new(),
                });
                dm.parts.as_mut().expect("the helm's parts").push(card);
                dm.ribbons.push(benilla_assets::ModelRibbon {
                    def: benilla_world::testing::plain_ribbon_def(),
                    texture: Some(Handle::default()),
                    bone_pivot: [0.0; 3],
                    owner_reach: 0.0,
                    water_bound: (Vec3::ZERO, 0.0),
                });
                dm.lights.push(benilla_assets::ModelLight {
                    def: benilla_formats::M2Light {
                        light_type: 1,
                        bone: 0,
                        position: [0.0; 3],
                        bone_z: [0.0, 0.0, 1.0],
                        ambient_color: [1.0; 3],
                        ambient_intensity: 0.0,
                        diffuse_color: [1.0; 3],
                        diffuse_intensity: 1.0,
                        attenuation_start: 1.0,
                        attenuation_end: 2.0,
                        visibility_off: false,
                    },
                    bone_pivot: [0.0; 3],
                    anim: None,
                });
            }
            app.update();

            let (root, _) = helm_rider(&mut app);
            let world = app.world_mut();
            let on = match world.get::<benilla_world::rig_anim::RigPose>(root) {
                Some(pose) => {
                    assert!(posed);
                    pose.anchors[0].1
                }
                None => {
                    assert!(!posed);
                    root
                }
            };
            let card = world
                .query::<&BillboardCard>()
                .single(world)
                .expect("the card");
            assert_eq!(card.follows(), Some(on), "the card, posed {posed}");
            let trail = world
                .query::<&benilla_world::ribbons::RibbonTrail>()
                .single(world)
                .expect("the trail");
            assert_eq!(trail.owner(), Some(on), "the trail, posed {posed}");
            let light = world
                .query_filtered::<&ChildOf, With<benilla_world::lighting::WorldPointLight>>()
                .single(world)
                .expect("the light");
            assert_eq!(light.parent(), on, "the light, posed {posed}");
        }
    }

    /// A card's booth mirror seats at the attach point plus its pivot, the emitters' at the attach
    /// point; both nonzero, so either term missing fails.
    #[test]
    fn an_equipped_items_card_and_emitters_are_published_for_the_booths() {
        const SHOULDER_KIND: ItemModelKind = ItemModelKind::ShoulderRight;
        const ATTACH: Vec3 = Vec3::new(0.21, 1.42, 0.06);
        const PIVOT: Vec3 = Vec3::new(-0.06, 0.162, -0.012);
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<benilla_world::rig_palette::RigPalettes>();
        app.init_resource::<Assets<Mesh>>();
        let mut displays = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
        );
        let mut dm = empty_display();
        // An R14 pauldron's shape: a plain mesh batch, a camera-facing batch, and emitters.
        let mut card = part(false);
        card.billboard = Some(benilla_assets::BillboardInfo {
            pivot: PIVOT,
            bone: 1,
            kind: benilla_formats::BillboardKind::Spherical,
            scale_anim: None,
            seq_translations: Vec::new(),
        });
        dm.parts = Some(vec![part(false), card]);
        dm.emitters = vec![benilla_assets::ModelEmitter {
            def: benilla_world::testing::plain_particle_def(),
            texture: None,
            bone_pivot: [0.0; 3],
            billboard: Some(benilla_assets::EmitterBillboard {
                kind: benilla_formats::BillboardKind::Spherical,
                pivot: [0.0; 3],
                bone: 1,
            }),
            recursion: None,
            geometry: None,
            owner_reach: 0.0,
            water_bound: (Vec3::ZERO, 0.0),
            idle_seq: 0,
        }];
        displays.models.insert((7, SHOULDER_KIND), dm);
        app.insert_resource(displays);

        let bones = BoneAttach {
            points: HashMap::from([(attach_id::SHOULDER_RIGHT, (3u16, ATTACH))]),
            markers: HashMap::new(),
        };
        let mut items = HeldItems::default();
        items.slots[4] = Some(HeldSlot {
            display: 7,
            kind: SHOULDER_KIND,
            attach: attach_id::SHOULDER_RIGHT,
            visual: NO_GLOW,
        });
        let wearer = app
            .world_mut()
            .spawn((items, bones, Transform::default()))
            .id();
        let pose = benilla_world::testing::test_rig_pose(wearer, &[Vec3::ZERO; 4]);
        app.world_mut().entity_mut(wearer).insert(pose);
        app.add_systems(Update, attach_held_items);
        app.update();

        let mut cards = app
            .world_mut()
            .query::<&crate::portrait::PortraitBillboard>();
        let published: Vec<_> = cards.iter(app.world()).collect();
        assert_eq!(published.len(), 1, "one camera-facing batch, one mirror");
        assert_eq!(published[0].bone, 3, "the BODY bone, not the item's bone 1");
        assert_eq!(
            published[0].seat,
            crate::portrait::PortraitSeat::Rider {
                origin: ATTACH,
                pivot: PIVOT,
            },
            "a rig-less rider's card carries attach + its own pivot",
        );

        let mut fx = app.world_mut().query::<&crate::portrait::PortraitEffects>();
        let published: Vec<_> = fx.iter(app.world()).collect();
        assert_eq!(published.len(), 1, "one effect-bearing model, one mirror");
        assert_eq!(published[0].bone, 3);
        assert_eq!(
            published[0].offset, ATTACH,
            "the host seats at the attach point; each emitter's own pivot is applied inside",
        );
        assert_eq!(published[0].emitters.len(), 1);
        assert!(
            published[0].emitters[0].billboard.is_some(),
            "the billboard-chain arm survives the carry — it is what the booth builds a frame from",
        );
    }

    /// A card joins the wearer's pending fade and keeps its authored 0.30 weight.
    #[test]
    fn an_items_card_joins_the_wearers_fade_and_keeps_its_authored_alpha() {
        const KIND: ItemModelKind = ItemModelKind::Weapon;
        const SINCE: f32 = 3.0;
        let blend: Handle<benilla_assets::materials::WowModelMaterial> = Handle::Uuid(
            bevy::asset::uuid::Uuid::from_u128(99),
            std::marker::PhantomData,
        );
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<benilla_world::rig_palette::RigPalettes>();
        app.init_resource::<Assets<Mesh>>();
        let mut displays = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
        );
        let mut dm = empty_display();
        let mut card = part(false);
        card.fade_blend = Some(blend.clone());
        card.alpha_anim = benilla_formats::AlphaAnim::new(vec![benilla_formats::AlphaSeq {
            color: None,
            weight: Some(benilla_formats::ScalarAnim {
                period: 0.0,
                step: false,
                wrap: true,
                gseq: false,
                keys: vec![(0.0, 0.3)],
            }),
        }])
        .map(std::sync::Arc::new);
        card.billboard = Some(benilla_assets::BillboardInfo {
            pivot: Vec3::ZERO,
            bone: 1,
            kind: benilla_formats::BillboardKind::Spherical,
            scale_anim: None,
            seq_translations: Vec::new(),
        });
        dm.parts = Some(vec![card]);
        displays.models.insert((7, KIND), dm);
        app.insert_resource(displays);

        let bones = BoneAttach {
            points: HashMap::from([(attach_id::HAND_RIGHT, (3u16, Vec3::ZERO))]),
            markers: HashMap::new(),
        };
        let mut items = HeldItems::default();
        items.slots[0] = Some(HeldSlot {
            display: 7,
            kind: KIND,
            attach: attach_id::HAND_RIGHT,
            visual: NO_GLOW,
        });
        // The wearer's own fade is still pending.
        let wearer = app
            .world_mut()
            .spawn((
                items,
                bones,
                Transform::default(),
                UnitAppearFade::Pending {
                    since: SINCE,
                    arrived: SINCE,
                },
            ))
            .id();
        let pose = benilla_world::testing::test_rig_pose(wearer, &[Vec3::ZERO; 4]);
        app.world_mut().entity_mut(wearer).insert(pose);
        app.add_systems(Update, attach_held_items);
        app.update();

        let mut q = app.world_mut().query::<(
            &BillboardCard,
            &MeshTag,
            &MeshMaterial3d<benilla_assets::materials::WowModelMaterial>,
            Option<&benilla_world::model_fade::FadeMaterials>,
            Option<&benilla_world::model_fade::PendingAppearFade>,
            Option<&benilla_world::doodad_anim::MatAnim>,
        )>();
        let found: Vec<_> = q.iter(app.world()).collect();
        assert_eq!(found.len(), 1, "the one camera-facing batch spawned a card");
        let (_, tag, mat, fm, pending, anim) = found[0];
        assert_eq!(
            pending.map(|p| p.since),
            Some(SINCE),
            "the card joined the wearer's pending ramp",
        );
        assert_eq!(
            fm.map(|f| f.blend.clone()),
            Some(blend.clone()),
            "…carrying the material record the ramp (and the zoom feather) re-arm from",
        );
        assert_eq!(mat.0, blend, "…and opens ON the blend twin, not the cutout");
        assert!(
            benilla_world::mesh_tag::alpha_of(tag.0) <= 1.0 / 63.0,
            "…at the encoder's ≈0 floor, so it never flashes opaque for a frame",
        );
        let anim = anim.expect("the batch's authored alpha rides the card");
        assert!(
            (anim.current - 0.3).abs() < 1e-6,
            "the file's 0.30 weight, not 1.0",
        );
        assert!(
            anim.composes_unit_tag(),
            "an attach model's compose is the UNIT lane's — ordered against the wearer's fade",
        );
    }

    /// A Mod2x sheen reads no alpha, so it joins the ramp on its steady material and draws whole once
    /// the ramp passes the cull.
    #[test]
    fn a_multiply_sheen_joins_the_wearers_ramp_on_its_steady_material() {
        const KIND: ItemModelKind = ItemModelKind::Weapon;
        const SINCE: f32 = 3.0;
        let steady: Handle<benilla_assets::materials::WowModelMaterial> = Handle::Uuid(
            bevy::asset::uuid::Uuid::from_u128(0x5133),
            std::marker::PhantomData,
        );
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<benilla_world::rig_palette::RigPalettes>();
        app.init_resource::<Assets<Mesh>>();
        let mut displays = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
        );
        let mut dm = empty_display();
        let mut sheen = part(false);
        sheen.blend = benilla_formats::ModelBlend::Mod2x;
        sheen.material = steady.clone();
        // As `entities::display` builds a multiply batch: the steady self as the twin.
        sheen.fade_blend = Some(steady.clone());
        dm.parts = Some(vec![sheen]);
        displays.models.insert((7, KIND), dm);
        app.insert_resource(displays);

        let bones = BoneAttach {
            points: HashMap::from([(attach_id::HAND_RIGHT, (3u16, Vec3::ZERO))]),
            markers: HashMap::new(),
        };
        let mut items = HeldItems::default();
        items.slots[0] = Some(HeldSlot {
            display: 7,
            kind: KIND,
            attach: attach_id::HAND_RIGHT,
            visual: NO_GLOW,
        });
        let wearer = app
            .world_mut()
            .spawn((
                items,
                bones,
                Transform::default(),
                UnitAppearFade::Pending {
                    since: SINCE,
                    arrived: SINCE,
                },
            ))
            .id();
        let pose = benilla_world::testing::test_rig_pose(wearer, &[Vec3::ZERO; 4]);
        app.world_mut().entity_mut(wearer).insert(pose);
        app.add_systems(Update, attach_held_items);
        app.update();

        let mut q = app.world_mut().query::<(
            &MeshTag,
            &MeshMaterial3d<benilla_assets::materials::WowModelMaterial>,
            Option<&benilla_world::model_fade::FadeMaterials>,
            Option<&benilla_world::model_fade::PendingAppearFade>,
        )>();
        let found: Vec<_> = q.iter(app.world()).collect();
        assert_eq!(found.len(), 1, "the one sheen batch spawned");
        let (tag, mat, fm, pending) = found[0];
        assert_eq!(
            pending.map(|p| p.since),
            Some(SINCE),
            "the sheen joined the wearer's pending ramp (it used to spawn Steady and pop)",
        );
        assert_eq!(
            mat.0, steady,
            "no material swap — the steady multiply pipeline"
        );
        let fm = fm.expect("a FadeMaterials record, so despawn/stealth ramps re-arm it");
        assert_eq!(fm.blend, steady, "…whose 'twin' is the steady self");
        assert!(
            benilla_world::mesh_tag::alpha_of(tag.0) <= 1.0 / 63.0,
            "…opening at tag alpha ≈ 0",
        );
    }

    /// A wearer with a drawn mainhand weapon and a shoulder that carries emitters.
    fn dress_a_wearer() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<benilla_world::rig_palette::RigPalettes>();
        app.init_resource::<Assets<Mesh>>();
        let mut displays = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
        );
        for (display, kind, effects) in [
            (7, ItemModelKind::Weapon, false),
            (9, ItemModelKind::Weapon, false),
            (8, ItemModelKind::ShoulderRight, true),
        ] {
            let mut dm = empty_display();
            let mut p = part(false);
            // A skeleton and a skinned twin, so the item takes a rider slot.
            p.skinned_mesh = Some(skinned_handle());
            dm.parts = Some(vec![p]);
            dm.skeleton = benilla_assets::ModelSkeleton {
                joints: vec![benilla_assets::ModelJoint {
                    parent: -1,
                    local_translation: Vec3::ZERO,
                    billboard: None,
                    parent_arm: None,
                }],
                spine_bone: None,
                head_bone: None,
                wheel_bones: [None; 8],
            };
            if effects {
                dm.emitters = vec![benilla_assets::ModelEmitter {
                    def: benilla_world::testing::plain_particle_def(),
                    texture: None,
                    bone_pivot: [0.0; 3],
                    billboard: None,
                    recursion: None,
                    geometry: None,
                    owner_reach: 0.0,
                    water_bound: (Vec3::ZERO, 0.0),
                    idle_seq: 0,
                }];
            }
            displays.models.insert((display, kind), dm);
        }
        app.insert_resource(displays);

        // The hand, a back sheath point and the shoulder, on three bones.
        let bones = BoneAttach {
            points: HashMap::from([
                (attach_id::HAND_RIGHT, (1u16, HAND_AT)),
                (SHEATH_BACK, (2u16, BACK_AT)),
                (attach_id::SHOULDER_RIGHT, (3u16, SHOULDER_AT)),
            ]),
            markers: HashMap::new(),
        };
        let mut items = HeldItems::default();
        items.slots[0] = Some(HeldSlot {
            display: 7,
            kind: ItemModelKind::Weapon,
            attach: attach_id::HAND_RIGHT,
            visual: NO_GLOW,
        });
        items.slots[4] = Some(HeldSlot {
            display: 8,
            kind: ItemModelKind::ShoulderRight,
            attach: attach_id::SHOULDER_RIGHT,
            visual: NO_GLOW,
        });
        let wearer = app
            .world_mut()
            .spawn((items, bones, Transform::default()))
            .id();
        let pose = benilla_world::testing::test_rig_pose(wearer, &[Vec3::ZERO; 4]);
        app.world_mut().entity_mut(wearer).insert(pose);
        app.add_systems(Update, attach_held_items);
        app.update();
        (app, wearer)
    }

    const HAND_AT: Vec3 = Vec3::new(0.1, 1.0, 0.0);
    const BACK_AT: Vec3 = Vec3::new(-0.2, 1.3, -0.15);
    const SHOULDER_AT: Vec3 = Vec3::new(0.21, 1.42, 0.06);
    /// Stands in for a back sheath point: any id the body publishes will do.
    const SHEATH_BACK: u16 = 6;

    fn roots_of(app: &App, wearer: Entity) -> [Option<Entity>; ATTACH_SLOTS] {
        app.world()
            .entity(wearer)
            .get::<HeldAttached>()
            .unwrap()
            .spawned
    }

    /// A sheath swap re-parents the weapon's root, and no other slot's root is rebuilt.
    #[test]
    fn a_sheath_swap_moves_the_weapon_and_leaves_the_other_slots_alone() {
        let (mut app, wearer) = dress_a_wearer();
        let before = roots_of(&app, wearer);
        let (weapon, shoulder_root) = (before[0].expect("weapon"), before[4].expect("shoulder"));

        // Stow it: the same item at a new attach point.
        let mut items = app.world_mut().entity_mut(wearer);
        let mut items = items.get_mut::<HeldItems>().unwrap();
        items.slots[0].as_mut().unwrap().attach = SHEATH_BACK;
        app.update();

        let after = roots_of(&app, wearer);
        assert_eq!(
            after[0],
            Some(weapon),
            "the weapon MOVED — same model instance"
        );
        assert_eq!(
            after[4],
            Some(shoulder_root),
            "an untouched slot is not rebuilt by someone else's sheath swap"
        );
        assert!(
            app.world().get_entity(shoulder_root).is_ok(),
            "…and its root really is alive: every effect riding it survives the swap"
        );
        assert_eq!(
            app.world()
                .entity(weapon)
                .get::<ChildOf>()
                .map(|c| c.parent()),
            app.world()
                .entity(wearer)
                .get::<benilla_world::rig_anim::RigPose>()
                .unwrap()
                .anchors
                .iter()
                .find(|&&(b, _)| b == 2)
                .map(|&(_, j)| j),
            "re-parented onto the sheath point's joint"
        );
        assert_eq!(
            app.world()
                .entity(weapon)
                .get::<Transform>()
                .unwrap()
                .translation,
            BACK_AT,
            "…at the new attach point's offset"
        );
        let seat = app
            .world_mut()
            .query::<&crate::portrait::PortraitRider>()
            .iter(app.world())
            .find(|r| r.offset.distance(BACK_AT) < 1e-5)
            .map(|r| r.bone);
        assert_eq!(seat, Some(2), "the rider's cached seat followed the move");
        // The palette rider follows too, or the sword would draw at the hand it left.
        let rider = app
            .world()
            .entity(weapon)
            .get::<benilla_world::rig_rider::RigRider>()
            .expect("the weapon rides a rider frame");
        assert_eq!(rider.bone, 2, "the rider is composed from the sheath bone");
        assert_eq!(rider.local, BACK_AT, "…at the sheath point's offset");
        assert_eq!(rider.host, wearer);
    }

    #[test]
    fn a_real_item_change_rebuilds_only_its_own_slot() {
        let (mut app, wearer) = dress_a_wearer();
        let before = roots_of(&app, wearer);
        let (weapon, shoulder_root) = (before[0].expect("weapon"), before[4].expect("shoulder"));

        let mut items = app.world_mut().entity_mut(wearer);
        let mut items = items.get_mut::<HeldItems>().unwrap();
        items.slots[0].as_mut().unwrap().display = 9;
        app.update();

        let after = roots_of(&app, wearer);
        assert!(
            after[0].is_some_and(|e| e != weapon),
            "a different display is a different model: rebuilt"
        );
        assert!(
            app.world().get_entity(weapon).is_err(),
            "the old model is destroyed, not left behind"
        );
        assert_eq!(after[4], Some(shoulder_root), "the shoulders are untouched");
    }

    /// A model with an attachment visibility track advances its own idle clock (`0x82e550` samples
    /// each record at the bone state's sequence, `0x82e5a1`-`0x82e5ab` -> `0x82b280`), which the
    /// parent's attachment pass drives (`0x82e608` -> `0x82e680`): a track that hides a glow slot
    /// at t = 0 and shows it after half a second toggles the glow's emitters.
    #[test]
    fn an_items_attachment_track_follows_its_looping_idle_clock() {
        use std::sync::Arc;

        use bevy::asset::AssetPlugin;
        use bevy::ecs::system::RunSystemOnce;
        use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
        use bevy::time::TimeUpdateStrategy;

        use benilla_assets::materials::WowModelMaterial;
        use benilla_assets::{AnimClip, ModelAnimations, PoseSource};

        use crate::entities::spell_fx::{attach_effect_visuals, FxMaterials, FxTintAnims};

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_asset::<SkinnedMeshInverseBindposes>()
            .init_asset::<WowModelMaterial>()
            .init_resource::<benilla_world::rig_anim::AnimClock>()
            .init_resource::<FxTintAnims>()
            .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>()
            .init_resource::<Assets<Mesh>>();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ));
        benilla_world::particles::add_particle_sim(&mut app);
        app.add_systems(
            PostUpdate,
            benilla_world::rig_anim::advance_anim_clock.in_set(bevy::app::AnimationSystems),
        );
        let looking = Transform::from_translation(Vec3::ZERO).looking_to(
            benilla_assets::coords::wow_to_bevy([1.0, 0.0, 0.0]),
            Vec3::Y,
        );
        let projection = Projection::Perspective(bevy::camera::PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        });
        let frustum = bevy::camera::primitives::Frustum::from_clip_from_world(
            &(projection.get_clip_from_view() * GlobalTransform::from(looking).affine().inverse()),
        );
        app.world_mut().spawn((
            benilla_world::view::WorldCamera,
            looking,
            GlobalTransform::from(looking),
            frustum,
            Camera::default(),
            projection,
        ));

        let pose_src = PoseSource::default();
        let track = benilla_formats::KeyAnim {
            period: 1.0,
            step: true,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, 0.0), (0.5, 1.0)],
        };
        let loops = benilla_formats::SeqLoops::new(vec![Some(track)]).expect("a loop");
        let mut dm = empty_display();
        dm.animations = Some(ModelAnimations {
            clips: vec![AnimClip {
                anim_id: 0,
                seq_index: 0,
                looping: true,
                duration: 1.0,
                move_speed: 0.0,
                blend_time: 0.0,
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
            pose: Arc::new(pose_src),
        });
        dm.attachment_visibility =
            Arc::new(benilla_formats::AttachmentVisibility::new(vec![Some(
                loops,
            )]));
        let mut displays = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
        );
        displays.models.insert((7, ItemModelKind::Weapon), dm);
        app.insert_resource(displays);

        let bones = BoneAttach {
            points: HashMap::from([(attach_id::HAND_RIGHT, (1u16, Vec3::ZERO))]),
            markers: HashMap::new(),
        };
        let mut items = HeldItems::default();
        items.slots[0] = Some(HeldSlot {
            display: 7,
            kind: ItemModelKind::Weapon,
            attach: attach_id::HAND_RIGHT,
            visual: NO_GLOW,
        });
        let wearer = app
            .world_mut()
            .spawn((items, bones, Transform::default()))
            .id();
        let pose = benilla_world::testing::test_rig_pose(wearer, &[Vec3::ZERO; 4]);
        app.world_mut().entity_mut(wearer).insert(pose);
        app.add_systems(Update, attach_held_items);
        app.update();
        let item_root = roots_of(&app, wearer)[0].expect("the item root");

        let texture = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        let emitter = benilla_assets::ModelEmitter {
            def: benilla_world::testing::plain_particle_def(),
            texture: Some(texture),
            bone_pivot: [0.0; 3],
            billboard: None,
            recursion: None,
            geometry: None,
            owner_reach: 0.0,
            water_bound: (Vec3::ZERO, 0.0),
            idle_seq: 0,
        };
        let mut fx_dm = empty_display();
        fx_dm.emitters = vec![emitter];
        let glow = app
            .world_mut()
            .spawn((
                Transform::default(),
                GlobalTransform::default(),
                Visibility::default(),
            ))
            .id();
        app.world_mut()
            .run_system_once(
                move |mut commands: Commands,
                      mut mats: ResMut<Assets<WowModelMaterial>>,
                      mut tint: ResMut<FxTintAnims>,
                      mut uv: ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
                      mut table: ResMut<benilla_world::mat_anim_table::MatAnimTable>,
                      ibps: Res<Assets<SkinnedMeshInverseBindposes>>,
                      mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>| {
                    assert!(attach_effect_visuals(
                        &mut commands,
                        glow,
                        &fx_dm,
                        0.0,
                        false,
                        crate::entities::spell_fx::EffectHost {
                            parent: Some(item_root),
                            slot: Some(0),
                            ..Default::default()
                        },
                        None,
                        &mut FxMaterials {
                            store: &mut mats,
                            tint: &mut tint,
                            uv: &mut uv,
                            table: &mut table,
                        },
                        &ibps,
                        &mut palettes,
                        None,
                    ));
                },
            )
            .expect("the effect attach system runs");
        let mut q = app
            .world_mut()
            .query_filtered::<Entity, With<benilla_world::particles::ParticleEmitter>>();
        let glow_emitter = q.single(app.world()).expect("one glow emitter");

        let mut saw_hidden = false;
        let mut saw_shown = false;
        for _ in 0..40 {
            app.update();
            let t = app.world().resource::<Time>().elapsed_secs();
            let live = app
                .world()
                .get::<benilla_world::particles::ParticleEmitter>(glow_emitter)
                .expect("the emitter")
                .live();
            if t <= 0.4 {
                saw_hidden = true;
                assert_eq!(live, 0, "hidden at t = {t}: the pool stays empty");
            }
            if (0.75..=0.95).contains(&t) {
                saw_shown = true;
                assert!(
                    live > 0,
                    "shown after 0.5 s at t = {t}: the emitter ticks ({live})"
                );
            }
            if saw_shown {
                break;
            }
        }
        assert!(saw_hidden, "sampled the hidden half of the track");
        assert!(saw_shown, "sampled the shown half of the track");
    }

    /// An attached child model is not posed and fires no keys while its wearer is outside the
    /// scene animate list (`0x821b75`/`0x821b79` skip the top walk; only the parent's attachment
    /// pass at `0x82e550` -> `0x82e608` -> `0x82e680` reaches it), while its sequence time stays
    /// the scene clock minus the sequence start (`0x82f467`, `0x82f47c`-`0x82f4ab`). On re-link the
    /// pose and attachment visibility track are at the scene-clock phase, so the shown half of the
    /// 0.5 s-keyed track emits on the re-link frame.
    #[test]
    fn an_items_pose_holds_while_its_wearer_is_unlinked_and_resumes_on_the_scene_clock() {
        use std::sync::Arc;

        use bevy::asset::AssetPlugin;
        use bevy::ecs::system::RunSystemOnce;
        use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
        use bevy::time::TimeUpdateStrategy;

        use benilla_assets::materials::WowModelMaterial;
        use benilla_assets::{
            AnimClip, ModelAnimations, ModelSkeleton, PoseBone, PoseClip, PoseSource, PoseTrack,
        };

        use crate::creature_anim::AnimSoundEvent;
        use crate::entities::spell_fx::{attach_effect_visuals, FxMaterials, FxTintAnims};

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_asset::<SkinnedMeshInverseBindposes>()
            .init_asset::<WowModelMaterial>()
            .init_asset::<benilla_assets::WmoModel>()
            .init_resource::<benilla_world::rig_anim::AnimClock>()
            .init_resource::<FxTintAnims>()
            .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>()
            .init_resource::<benilla_world::wmo_portal::ExteriorWindows>()
            .init_resource::<benilla_world::wmo_portal::CameraInteriorClaim>()
            .init_resource::<Assets<Mesh>>();
        app.add_message::<AnimSoundEvent>();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ));
        benilla_world::particles::add_particle_sim(&mut app);
        benilla_world::doodad_anim::add_doodad_gate(&mut app);
        crate::scene_keys::plugin(&mut app);
        app.configure_sets(
            PostUpdate,
            (
                bevy::app::AnimationSystems,
                benilla_world::schedule::SceneStep::Effects,
            )
                .chain(),
        );
        app.add_systems(
            PostUpdate,
            (
                benilla_world::rig_anim::advance_anim_clock,
                benilla_world::rig_anim::evaluate_rig_poses,
            )
                .chain()
                .in_set(bevy::app::AnimationSystems),
        );
        // The world camera the scene culls read, at the origin facing WoW +X.
        let looking = Transform::from_translation(Vec3::ZERO).looking_to(
            benilla_assets::coords::wow_to_bevy([1.0, 0.0, 0.0]),
            Vec3::Y,
        );
        let projection = Projection::Perspective(bevy::camera::PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        });
        let frustum = bevy::camera::primitives::Frustum::from_clip_from_world(
            &(projection.get_clip_from_view() * GlobalTransform::from(looking).affine().inverse()),
        );
        app.world_mut().spawn((
            benilla_world::view::WorldCamera,
            looking,
            GlobalTransform::from(looking),
            frustum,
            Camera::default(),
            projection,
        ));

        let mut pose_src = PoseSource {
            bone_parents: vec![-1],
            bone_key_ids: vec![-1],
            ..Default::default()
        };
        let mut pose_clip = PoseClip::default();
        pose_clip.push(PoseBone {
            bone: 0,
            translation: PoseTrack::new(&[(0.0, Vec3::ZERO), (1.0, Vec3::X)]),
            rotation: PoseTrack::default(),
            scale: PoseTrack::default(),
        });
        pose_src.clips.push(pose_clip);
        let skeleton = ModelSkeleton {
            joints: vec![benilla_assets::ModelJoint {
                parent: -1,
                local_translation: Vec3::ZERO,
                billboard: None,
                parent_arm: None,
            }],
            spine_bone: None,
            head_bone: None,
            wheel_bones: [None; 8],
        };
        let track = benilla_formats::KeyAnim {
            period: 1.0,
            step: true,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, 0.0), (0.5, 1.0)],
        };
        let loops = benilla_formats::SeqLoops::new(vec![Some(track)]).expect("a loop");
        let mut dm = empty_display();
        dm.skeleton = skeleton.clone();
        dm.animations = Some(ModelAnimations {
            clips: vec![AnimClip {
                anim_id: 0,
                seq_index: 0,
                looping: true,
                duration: 1.0,
                move_speed: 0.0,
                blend_time: 0.0,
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
            pose: Arc::new(pose_src),
        });
        dm.attachment_visibility =
            Arc::new(benilla_formats::AttachmentVisibility::new(vec![Some(
                loops,
            )]));
        let mut displays = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
        );
        displays.models.insert((7, ItemModelKind::Weapon), dm);
        app.insert_resource(displays);

        let bones = BoneAttach {
            points: HashMap::from([(attach_id::HAND_RIGHT, (1u16, Vec3::ZERO))]),
            markers: HashMap::new(),
        };
        let mut items = HeldItems::default();
        items.slots[0] = Some(HeldSlot {
            display: 7,
            kind: ItemModelKind::Weapon,
            attach: attach_id::HAND_RIGHT,
            visual: NO_GLOW,
        });
        let at = benilla_assets::coords::wow_to_bevy([40.0, 0.0, 0.0]);
        let wearer = app
            .world_mut()
            .spawn((
                items,
                bones,
                Transform::from_translation(at),
                GlobalTransform::from_translation(at),
                benilla_world::scene_list::SceneBounds {
                    bbox: [Vec3::splat(-0.5), Vec3::splat(0.5)],
                    radius: 0.5,
                },
                benilla_world::scene_list::MapLinkOrder(0),
                benilla_world::scene_list::SceneAnimLinked::default(),
            ))
            .id();
        let pose = benilla_world::testing::test_rig_pose(wearer, &[Vec3::ZERO; 4]);
        app.world_mut().entity_mut(wearer).insert(pose);
        app.add_systems(Update, attach_held_items);
        app.update();
        let item_root = roots_of(&app, wearer)[0].expect("the item root");
        app.world_mut()
            .entity_mut(item_root)
            .insert(benilla_world::rig_anim::RigPose::new(item_root, &skeleton));

        let texture = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        let emitter = benilla_assets::ModelEmitter {
            def: benilla_world::testing::plain_particle_def(),
            texture: Some(texture),
            bone_pivot: [0.0; 3],
            billboard: None,
            recursion: None,
            geometry: None,
            owner_reach: 0.0,
            water_bound: (Vec3::ZERO, 0.0),
            idle_seq: 0,
        };
        let mut fx_dm = empty_display();
        fx_dm.emitters = vec![emitter];
        let glow = app
            .world_mut()
            .spawn((
                Transform::default(),
                GlobalTransform::default(),
                Visibility::default(),
            ))
            .id();
        app.world_mut()
            .run_system_once(
                move |mut commands: Commands,
                      mut mats: ResMut<Assets<WowModelMaterial>>,
                      mut tint: ResMut<FxTintAnims>,
                      mut uv: ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
                      mut table: ResMut<benilla_world::mat_anim_table::MatAnimTable>,
                      ibps: Res<Assets<SkinnedMeshInverseBindposes>>,
                      mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>| {
                    assert!(attach_effect_visuals(
                        &mut commands,
                        glow,
                        &fx_dm,
                        0.0,
                        false,
                        crate::entities::spell_fx::EffectHost {
                            parent: Some(item_root),
                            slot: Some(0),
                            ..Default::default()
                        },
                        None,
                        &mut FxMaterials {
                            store: &mut mats,
                            tint: &mut tint,
                            uv: &mut uv,
                            table: &mut table,
                        },
                        &ibps,
                        &mut palettes,
                        None,
                    ));
                },
            )
            .expect("the effect attach system runs");
        let mut q = app
            .world_mut()
            .query_filtered::<Entity, With<benilla_world::particles::ParticleEmitter>>();
        let glow_emitter = q.single(app.world()).expect("one glow emitter");

        let clock = |app: &App| -> f32 {
            let now_ms = app
                .world()
                .resource::<benilla_world::rig_anim::AnimClock>()
                .now_ms;
            let player = app
                .world()
                .get::<benilla_world::rig_anim::AnimPlayer>(item_root)
                .expect("the item player");
            player
                .root()
                .expect("the idle clip is armed")
                .current
                .sample_time_secs(now_ms)
        };
        let bone = |app: &App| -> Vec3 {
            app.world()
                .entity(item_root)
                .get::<benilla_world::rig_anim::RigPose>()
                .expect("the item pose")
                .locals[0]
                .translation
        };
        let pool = |app: &App| -> usize {
            app.world()
                .get::<benilla_world::particles::ParticleEmitter>(glow_emitter)
                .expect("the emitter")
                .live()
        };
        let parked = |app: &App, e: Entity| -> bool {
            app.world()
                .entity(e)
                .contains::<benilla_world::rig_anim::AnimParked>()
        };
        let hidden = |app: &App, e: Entity| -> bool {
            app.world().entity(e).get::<Visibility>() == Some(&Visibility::Hidden)
        };

        // Put the wearer behind the camera past the sorted-models reach; the culls stop it.
        let move_wearer = |app: &mut App, at: [f32; 3]| {
            let at = benilla_assets::coords::wow_to_bevy(at);
            *app.world_mut().get_mut::<Transform>(wearer).unwrap() =
                Transform::from_translation(at);
            *app.world_mut().get_mut::<GlobalTransform>(wearer).unwrap() =
                GlobalTransform::from_translation(at);
        };
        // One linked frame on the item clock (the spawn frame's delta is zero).
        app.update();
        let held = clock(&app);
        assert!(
            (0.05..0.35).contains(&held),
            "a linked frame advanced the clock into the hidden half ({held})"
        );
        let held_bone = bone(&app);
        assert!(
            (held_bone.x - held).abs() < 1e-3,
            "a linked frame posed the item at its clock ({held}): {held_bone:?}"
        );
        // Freeze the wearer in the hidden half: the culls unlink it. The item is not posed and
        // emits nothing, while its clip clock stays on the scene time.
        move_wearer(&mut app, [-40.0, 0.0, 0.0]);
        for frame in 1..=5 {
            app.update();
            assert!(
                !app.world()
                    .get::<benilla_world::scene_list::SceneAnimLinked>(wearer)
                    .unwrap()
                    .0,
                "the culls stop the wearer 40 yd behind the camera"
            );
            let expected = held + frame as f32 * 0.1;
            assert!(
                (clock(&app) - expected).abs() < 1e-3,
                "an unlinked wearer keeps the item's clock on the scene time ({expected}): {}",
                clock(&app)
            );
            assert_eq!(
                bone(&app),
                held_bone,
                "an unlinked wearer holds the item's pose at {held_bone:?}"
            );
            assert!(
                parked(&app, item_root),
                "the attached child is pose-parked while its parent is unlinked"
            );
            assert!(
                hidden(&app, item_root),
                "an unlinked parent's item root is not drawn"
            );
            assert!(
                hidden(&app, glow),
                "an unlinked parent's glow root is not drawn"
            );
            assert_eq!(pool(&app), 0, "the unlinked child emits nothing");
        }
        // Re-link: the clock is at the scene-clock phase (held + 0.6 s), in the shown half of the
        // 0.5 s-keyed track, so the pose is there and the glow emits on this frame.
        move_wearer(&mut app, [40.0, 0.0, 0.0]);
        app.update();
        let back = clock(&app);
        assert!(
            (back - held - 0.6).abs() < 1e-3,
            "re-linked, the clock is at the scene-clock phase ({held} -> {back})"
        );
        assert!(
            !parked(&app, item_root),
            "re-linked, the attached child is posed again"
        );
        assert!(
            !hidden(&app, item_root),
            "re-linked, the item root draws again"
        );
        assert!(
            !hidden(&app, glow),
            "re-linked at the shown phase, the glow root draws again"
        );
        let posed = bone(&app);
        assert!(
            (posed.x - back).abs() < 1e-3,
            "re-linked, the pose samples the scene-clock phase ({back}): {posed:?}"
        );
        assert!(
            pool(&app) > 0,
            "the scene-clock phase is in the shown half, so the glow emits on the re-link frame"
        );
    }

    #[test]
    fn an_item_model_is_chained_to_its_wearer() {
        use benilla_world::model_fade::ParentModel;

        let (mut app, wearer) = dress_a_wearer();
        let shoulder = roots_of(&app, wearer)[4].expect("shoulder");
        assert_eq!(
            app.world()
                .entity(shoulder)
                .get::<ParentModel>()
                .map(|p| p.0),
            Some(wearer),
            "the item chains to the body wearing it"
        );

        let mut items = app.world_mut().entity_mut(wearer);
        let mut items = items.get_mut::<HeldItems>().unwrap();
        items.slots[0].as_mut().unwrap().attach = SHEATH_BACK;
        app.update();
        assert_eq!(
            app.world()
                .entity(shoulder)
                .get::<ParentModel>()
                .map(|p| p.0),
            Some(wearer),
            "…and a sheath swap elsewhere leaves that link alone"
        );
    }

    /// A flexing ranged prop's ribbons read the item model's own bone state (`0x830785`-`0x83078f`
    /// indexes the item model's bone-state array), so its trail follows the sequence its player
    /// plays (BowPull/BowRelease) as its emitters do; a resting item stays on the Stand slot.
    #[test]
    fn a_flexing_ranged_props_ribbons_sample_the_items_own_sequence() {
        fn attach(slot_idx: usize, attach: u16) -> (App, Entity) {
            let mut app = App::new();
            app.add_plugins(MinimalPlugins);
            app.init_resource::<benilla_world::rig_palette::RigPalettes>();
            app.init_resource::<Assets<Mesh>>();
            app.init_resource::<Assets<bevy::image::Image>>();
            let mut displays = ItemDisplays::icons_for_tests(
                benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
            );
            let mut dm = empty_display();
            let mut p = part(false);
            p.skinned_mesh = Some(skinned_handle());
            dm.parts = Some(vec![p]);
            dm.skeleton = benilla_assets::ModelSkeleton {
                joints: vec![benilla_assets::ModelJoint {
                    parent: -1,
                    local_translation: Vec3::ZERO,
                    billboard: None,
                    parent_arm: None,
                }],
                spine_bone: None,
                head_bone: None,
                wheel_bones: [None; 8],
            };
            dm.inverse_bindposes = Some(Handle::default());
            dm.animations = Some(benilla_assets::ModelAnimations {
                clips: Vec::new(),
                playable_animation_lookup: Vec::new(),
                animation_lookup: {
                    let mut v = vec![0xffffu16; 162];
                    v[0] = 0;
                    v[crate::ranged_flex::BOW_RELEASE as usize] = 1;
                    v
                },
                global_bones: Vec::new(),
                first_seq: None,
                pose: Default::default(),
            });
            let track = |v: f32| benilla_formats::RibbonTrack::constant(v);
            dm.ribbons = vec![benilla_assets::ModelRibbon {
                def: benilla_formats::RibbonEmitterDef {
                    bone: 0,
                    priority_plane: 0,
                    position: [0.0; 3],
                    texture: None,
                    blend: benilla_formats::ParticleBlend::Add,
                    blend_mode: None,
                    fogged: true,
                    color: benilla_formats::RibbonTrack::constant([1.0, 1.0, 1.0]),
                    alpha: track(1.0),
                    height_above: track(1.0),
                    height_below: track(1.0),
                    edges_per_second: 10.0,
                    edge_lifetime: 0.5,
                    gravity: 0.0,
                    tile_rows: 1,
                    tile_cols: 1,
                    tex_slot: track(0.0),
                    visible: None,
                },
                texture: Some(Handle::default()),
                bone_pivot: [0.0; 3],
                owner_reach: 0.0,
                water_bound: (Vec3::ZERO, 0.0),
            }];
            displays.models.insert((7, ItemModelKind::Weapon), dm);
            app.insert_resource(displays);

            let bones = BoneAttach {
                points: HashMap::from([(attach, (3u16, Vec3::ZERO))]),
                markers: HashMap::new(),
            };
            let mut items = HeldItems::default();
            items.slots[slot_idx] = Some(HeldSlot {
                display: 7,
                kind: ItemModelKind::Weapon,
                attach,
                visual: NO_GLOW,
            });
            let wearer = app
                .world_mut()
                .spawn((items, bones, Transform::default()))
                .id();
            let pose = benilla_world::testing::test_rig_pose(wearer, &[Vec3::ZERO; 4]);
            app.world_mut().entity_mut(wearer).insert(pose);
            app.add_systems(Update, attach_held_items);
            app.update();
            (app, wearer)
        }

        let (mut app, wearer) = attach(2, attach_id::HAND_RIGHT);
        let prop = app
            .world_mut()
            .query::<(Entity, &crate::ranged_flex::RangedProp)>()
            .iter(app.world())
            .find(|(_, p)| p.owner == wearer)
            .map(|(e, _)| e)
            .expect("the ranged prop is marked");
        let hosts: Vec<Option<Entity>> = app
            .world_mut()
            .query::<&benilla_world::ribbons::RibbonTrail>()
            .iter(app.world())
            .map(|t| t.seq_host())
            .collect();
        assert_eq!(
            hosts,
            vec![Some(prop)],
            "the flexing prop's ribbon reads the prop's own playing sequence"
        );

        let (mut app, _) = attach(0, attach_id::HAND_RIGHT);
        let hosts: Vec<Option<Entity>> = app
            .world_mut()
            .query::<&benilla_world::ribbons::RibbonTrail>()
            .iter(app.world())
            .map(|t| t.seq_host())
            .collect();
        assert_eq!(
            hosts,
            vec![None],
            "a resting item's ribbon stays on the fixed Stand slot"
        );
    }

    /// A flexing ranged prop's trail lights on the sequence the prop itself plays: the ribbon's
    /// tracks read the item model's own bone state (`0x830785`-`0x83078f`) and `0x8307a0` samples
    /// them there, so a trail keyed dark in Stand and lit in BowRelease commits edges while the
    /// prop's player runs BowRelease, as the prop's emitters do.
    #[test]
    fn a_flexing_ranged_props_trail_lights_on_the_release_the_prop_plays() {
        use bevy::asset::AssetPlugin;
        use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
        use bevy::time::TimeUpdateStrategy;

        use benilla_assets::materials::WowModelMaterial;

        use crate::creature_anim::AnimSoundEvent;
        use crate::entities::spell_fx::FxTintAnims;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_asset::<SkinnedMeshInverseBindposes>()
            .init_asset::<WowModelMaterial>()
            .init_asset::<benilla_assets::WmoModel>()
            .init_resource::<benilla_world::rig_anim::AnimClock>()
            .init_resource::<FxTintAnims>()
            .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>()
            .init_resource::<benilla_world::wmo_portal::ExteriorWindows>()
            .init_resource::<benilla_world::wmo_portal::CameraInteriorClaim>()
            .init_resource::<Assets<Mesh>>();
        app.add_message::<AnimSoundEvent>();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ));
        benilla_world::particles::add_particle_sim(&mut app);
        benilla_world::doodad_anim::add_doodad_gate(&mut app);
        app.add_plugins(benilla_world::ribbons::RibbonPlugin);
        crate::scene_keys::plugin(&mut app);
        // The world camera the scene culls read, at the origin facing WoW +X.
        let looking = Transform::from_translation(Vec3::ZERO).looking_to(
            benilla_assets::coords::wow_to_bevy([1.0, 0.0, 0.0]),
            Vec3::Y,
        );
        let projection = Projection::Perspective(bevy::camera::PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        });
        let frustum = bevy::camera::primitives::Frustum::from_clip_from_world(
            &(projection.get_clip_from_view() * GlobalTransform::from(looking).affine().inverse()),
        );
        app.world_mut().spawn((
            benilla_world::view::WorldCamera,
            looking,
            GlobalTransform::from(looking),
            frustum,
            Camera::default(),
            projection,
        ));

        // Stand in slot 0, BowRelease in slot 1.
        let clip = |anim_id: u16, seq_index| benilla_assets::AnimClip {
            anim_id,
            seq_index,
            looping: true,
            duration: 1.0,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: Vec::new().into(),
            frequency: 0,
            replay: (0, 0),
            poses_bones: false,
            outgoing_clamps: false,
        };
        let pose = benilla_assets::PoseSource::default();
        let texture = app
            .world_mut()
            .resource_mut::<Assets<bevy::image::Image>>()
            .add(bevy::image::Image::default());
        let mut dm = empty_display();
        let mut p = part(false);
        p.skinned_mesh = Some(skinned_handle());
        dm.parts = Some(vec![p]);
        dm.skeleton = benilla_assets::ModelSkeleton {
            joints: vec![benilla_assets::ModelJoint {
                parent: -1,
                local_translation: Vec3::ZERO,
                billboard: None,
                parent_arm: None,
            }],
            spine_bone: None,
            head_bone: None,
            wheel_bones: [None; 8],
        };
        dm.inverse_bindposes = Some(Handle::default());
        let release_clip = clip(crate::ranged_flex::BOW_RELEASE, 1);
        dm.animations = Some(benilla_assets::ModelAnimations {
            clips: vec![clip(0, 0), release_clip.clone()],
            playable_animation_lookup: Vec::new(),
            animation_lookup: {
                let mut v = vec![0xffffu16; 162];
                v[0] = 0;
                v[crate::ranged_flex::BOW_RELEASE as usize] = 1;
                v
            },
            global_bones: Vec::new(),
            first_seq: None,
            pose: std::sync::Arc::new(pose),
        });
        let track = |v: f32| benilla_formats::RibbonTrack::constant(v);
        dm.ribbons = vec![benilla_assets::ModelRibbon {
            def: benilla_formats::RibbonEmitterDef {
                bone: 0,
                priority_plane: 0,
                position: [0.0; 3],
                texture: None,
                blend: benilla_formats::ParticleBlend::Add,
                blend_mode: None,
                fogged: true,
                color: benilla_formats::RibbonTrack::constant([1.0, 1.0, 1.0]),
                alpha: track(1.0),
                height_above: track(1.0),
                height_below: track(1.0),
                edges_per_second: 10.0,
                edge_lifetime: 0.5,
                gravity: 0.0,
                tile_rows: 1,
                tile_cols: 1,
                tex_slot: track(0.0),
                // Dark in Stand (slot 0), lit in BowRelease (slot 1).
                visible: Some(benilla_formats::RibbonVisibility::new(HashMap::from([
                    (0u16, vec![(0.0, false)]),
                    (1u16, vec![(0.0, true)]),
                ]))),
            },
            texture: Some(texture),
            bone_pivot: [0.0; 3],
            owner_reach: 0.0,
            water_bound: (Vec3::ZERO, 0.0),
        }];
        let mut displays = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
        );
        displays.models.insert((7, ItemModelKind::Weapon), dm);
        app.insert_resource(displays);

        let bones = BoneAttach {
            points: HashMap::from([(attach_id::HAND_RIGHT, (3u16, Vec3::ZERO))]),
            markers: HashMap::new(),
        };
        let mut items = HeldItems::default();
        items.slots[2] = Some(HeldSlot {
            display: 7,
            kind: ItemModelKind::Weapon,
            attach: attach_id::HAND_RIGHT,
            visual: NO_GLOW,
        });
        let at = benilla_assets::coords::wow_to_bevy([40.0, 0.0, 0.0]);
        let wearer = app
            .world_mut()
            .spawn((
                items,
                bones,
                Transform::from_translation(at),
                GlobalTransform::from_translation(at),
                benilla_world::scene_list::SceneBounds {
                    bbox: [Vec3::splat(-0.5), Vec3::splat(0.5)],
                    radius: 0.5,
                },
                benilla_world::scene_list::MapLinkOrder(0),
                benilla_world::scene_list::SceneAnimLinked::default(),
            ))
            .id();
        let rig = benilla_world::testing::test_rig_pose(wearer, &[Vec3::ZERO; 4]);
        app.world_mut().entity_mut(wearer).insert(rig);
        app.add_systems(Update, attach_held_items);
        app.update();

        let prop = app
            .world_mut()
            .query::<(Entity, &crate::ranged_flex::RangedProp)>()
            .iter(app.world())
            .find(|(_, p)| p.owner == wearer)
            .map(|(e, _)| e)
            .expect("the ranged prop is marked");
        // The prop's player runs BowRelease, as the body's `$BWR` key sets it.
        {
            let clock = *app.world().resource::<benilla_world::rig_anim::AnimClock>();
            let mut player = app
                .world_mut()
                .get_mut::<benilla_world::rig_anim::AnimPlayer>(prop)
                .expect("a flexing prop carries a player");
            player.arm_bone(
                0,
                1,
                &release_clip,
                benilla_world::rig_anim::ArmParams::default(),
                &clock,
            );
            player.seek_bone_ms(0, 100, clock.now_ms);
        }
        // Shown, as the visibility pass this app omits propagates it.
        app.world_mut()
            .entity_mut(prop)
            .insert(Visibility::Inherited);
        let trail = app
            .world_mut()
            .query_filtered::<Entity, With<benilla_world::ribbons::RibbonTrail>>()
            .single(app.world())
            .expect("one trail");
        for _ in 0..4 {
            app.update();
        }
        let edges = app
            .world()
            .get::<benilla_world::ribbons::RibbonTrail>(trail)
            .expect("the trail")
            .shape()
            .1;
        assert!(
            edges > 0,
            "the trail reads the prop's BowRelease slot, lit, not Stand's dark slot"
        );
    }
}
