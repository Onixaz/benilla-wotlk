//! Spell-visual effect models: the attach-point `.mdx` a kit hangs on a unit, and the
//! lootable-corpse sparkle, which the client hangs on the same effect node type.
//!
//! Each instance root is parented once under the unit's attach joint and rides the bone through the
//! transform tree, as the reference parents the effect model to the host once and its transform
//! refresh carries it. Every instance takes the missile's attach cascade (`ATTACH_FALLBACKS`); the
//! reference's kit effect has none, since its effect add tests no attachment, so on a model lacking
//! the tag it draws nothing and never retries.
//!
//! A persistent instance lives until its spell's [`SpellKitFx::Reap`]; a self-terminating one
//! despawns after one pass of its model's sequence 0, a span clock standing in for the client's
//! completion callback.

mod lifecycle;

use std::collections::HashMap;

use bevy::animation::graph::AnimationNodeIndex;
use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;

use crate::creature_anim::spell_visual::FxSlot;
use crate::creature_anim::{
    AnimSoundEvent, EffectListClear, FxClass, FxStage, KitEffectClear, SpellKitFx, UnitEffectClear,
};
use benilla_assets::m2_url;
use benilla_assets::materials::WowModelMaterial;
use benilla_world::doodad_anim::FxTint;
use benilla_world::model_render::{ModelKind, ModelPart};
use benilla_world::particles;
use benilla_world::vis_chain::VisChainOnly;

use super::{BoneAttach, DisplayModel, EntityPart, ModelHandle};
#[cfg(test)]
pub(super) use lifecycle::tests as lifecycle_tests;
pub(super) use lifecycle::{advance_fx_anim, burst_decay, ANIM_HOLD};
use lifecycle::{
    clamped_ms, clip_start, decay_span, inv_speed, scaled_ms, scene_ms, FxAnimLife, FxClipStart,
    FxDecay, FxRelive,
};

/// The missile's attach cascade for a model lacking the requested point: `0xf`, then `0x13`, then
/// the unit root.
const ATTACH_FALLBACKS: [u16; 2] = [0xf, 0x13];

/// The self-termination span of a model with no sequence table; [`super::dest_fx`] shares it.
pub(crate) const FALLBACK_SPAN: f32 = 1.0;

/// How long a self-terminating instance may wait for a model that never loads.
const PENDING_TIMEOUT: f32 = 10.0;

/// The effect-model cache by path; `super::update_display_models` builds each entry's parts.
#[derive(Resource, Default)]
pub(crate) struct SpellFx {
    pub(crate) models: HashMap<String, DisplayModel>,
}

/// Get-or-insert this path's cache entry and start its load: the only way to reach
/// [`SpellFx::models`], since a map change clears it and a standing aura never re-sends `Begin`.
pub(super) fn ensure_model(fx: &mut SpellFx, asset_server: &AssetServer, path: &str) {
    fx.models
        .entry(path.to_string())
        .or_insert_with(|| DisplayModel {
            handle: ModelHandle::M2(asset_server.load(m2_url(path))),
            ..super::empty_shell()
        });
}

/// One tint clone's colour and the way it reaches the shader.
struct FxTintClone {
    tint: FxTint,
    /// Its `anim_slots.y` row in the mat-anim table and the opening colour the row is a delta from,
    /// `None` where the table had none to spare: the tick then writes the clone itself.
    row: Option<(u16, [f32; 3])>,
}

/// Per-instance tint clones by material id: one cast is one phase, so an animated M2Color cannot
/// share the doodad lane's global clock. An entry drops with its material.
#[derive(Resource, Default)]
pub(crate) struct FxTintAnims(HashMap<bevy::asset::AssetId<WowModelMaterial>, FxTintClone>);

/// Re-sample every live clone's tint in the sequence its instance plays, into its table row: a
/// written material costs a new uniform buffer and bind group that frame. Not capture-gated:
/// `fxview` ages an effect inside a capture, and no golden scenario spawns one.
pub(crate) fn tick_fx_tint(
    time: Res<Time>,
    mut reg: ResMut<FxTintAnims>,
    mut materials: ResMut<Assets<WowModelMaterial>>,
    mut table: ResMut<benilla_world::mat_anim_table::MatAnimTable>,
    hosts: benilla_world::doodad_anim::SeqHosts,
) {
    if reg.0.is_empty() {
        return;
    }
    let now = time.elapsed_secs();
    reg.0.retain(|id, clone| {
        let Some(mat) = materials.get(*id) else {
            // The instance despawned, and its clone with it.
            if let Some((slot, _)) = clone.row {
                table.free(slot);
            }
            return false;
        };
        let rgb = clone.tint.sample(now, &hosts);
        if let Some((slot, seed)) = clone.row {
            table.set(slot, benilla_world::mat_anim_table::tint_row(rgb, seed));
            return true;
        }
        let tint = Vec4::new(rgb[0], rgb[1], rgb[2], 1.0);
        if mat.extension.tint != tint {
            if let Some(mat) = materials.get_mut(*id) {
                mat.extension.tint = tint;
            }
        }
        true
    });
}

/// The material store and the per-instance animation registries a part's clone joins.
pub(crate) struct FxMaterials<'a> {
    pub(crate) store: &'a mut Assets<WowModelMaterial>,
    pub(crate) tint: &'a mut FxTintAnims,
    pub(crate) uv: &'a mut benilla_world::doodad_anim::UvAnimMaterials,
    pub(crate) table: &'a mut benilla_world::mat_anim_table::MatAnimTable,
}

/// One part's tint on a new instance's clock, `None` where its colour never changes.
fn fx_tint(part: &EntityPart, host: Entity, opening: Option<usize>, now: f32) -> Option<FxTint> {
    FxTint::new(
        part.rgb_anim.as_ref(),
        part.rgb_seq.as_ref(),
        host,
        opening,
        now,
    )
}

/// One part's material for a new instance: the shared handle, or a per-instance clone when its RGB
/// or texture transform animates. `shared` is the part's steady material or its blend twin. Both
/// lanes read `host`'s player, which opens in file sequence slot `opening`.
fn fx_part_material(
    part: &EntityPart,
    shared: &Handle<WowModelMaterial>,
    now: f32,
    host: Entity,
    opening: Option<usize>,
    mats: &mut FxMaterials,
) -> Handle<WowModelMaterial> {
    let loops = part.uv_loops();
    let tint = fx_tint(part, host, opening, now);
    if tint.is_none() && !loops.any() {
        return shared.clone();
    }
    // The shared material may still be parked (`model_render::lazy`).
    benilla_world::model_render::lazy::realize(mats.store, shared.id());
    let Some(mut mat) = mats.store.get(shared.id()).cloned() else {
        return shared.clone(); // not built yet, though the parts were checked ready
    };
    // Off the shared material's rows, or their deltas would add to the clone's own.
    mat.extension.anim_slots = Vec4::ZERO;
    let clone = tint.map(|tint| {
        let t0 = tint.opening();
        mat.extension.tint = Vec4::new(t0[0], t0[1], t0[2], 1.0);
        let row = mats.table.alloc_spare().map(|slot| (slot, t0));
        if let Some((slot, _)) = row {
            mat.extension.anim_slots.y = f32::from(slot);
        }
        FxTintClone { tint, row }
    });
    if loops.any() {
        // Seed at t = 0: the delta table measures from `sun_scale.zw` at registration.
        let t0 = loops.open_offset();
        mat.extension.sun_scale.z = t0[0];
        mat.extension.sun_scale.w = t0[1];
    }
    let handle = mats.store.add(mat);
    if let Some(clone) = clone {
        mats.tint.0.insert(handle.id(), clone);
    }
    if loops.any() {
        benilla_world::doodad_anim::register_fx_uv(
            mats.uv,
            mats.table,
            mats.store,
            handle.id(),
            loops,
            host,
            now,
        );
    }
    handle
}

/// Where an effect-model instance sits in the client's model graph.
#[derive(Clone, Copy, Default)]
pub(crate) struct EffectHost {
    /// The model this instance is chained to ([`benilla_world::model_fade::ParentModel`]), if any.
    pub parent: Option<Entity>,
    /// The model at the head of the chain, where `parent` hangs from another itself: the wearer of
    /// a glow's item.
    pub top: Option<Entity>,
    /// The attachment id on `parent` the instance hangs from (`0x8316b0` stores the resolved slot);
    /// its visibility track (`0x82e550` -> `0x82e5b8`) gates the instance's effects.
    pub slot: Option<u16>,
    /// The attachment id is -1 (kit column 14's world plant): `0x6f8c59` detaches it from any
    /// parent (`0x6f8c6b` -> `0x8274f0`) so the list walk treats it as its own (`0x821bf5`).
    pub detached: bool,
    /// A missile's own model, whose trails drain at its end.
    pub missile: bool,
    /// Its parts cast into no shadow map: a shard, which is no map entity's model (`0x7bba55`).
    pub shadowless: bool,
}

/// Attach one effect model's visuals to `root`, for every effect consumer, its first sequence
/// starting as it loads (`0x6f7680`). Part meshes go unculled, since a bind-pose bound is wrong for
/// a billboarded subtree; a `ground_anchor` instance's flat ground quads become projected decals
/// ([`crate::ground_fx`]). Returns `false` while the model's parts still build.
#[allow(clippy::too_many_arguments)] // the effect consumers' one entry
pub(crate) fn attach_effect_visuals(
    commands: &mut Commands,
    root: Entity,
    dm: &DisplayModel,
    now: f32,
    ground_anchor: bool,
    host: EffectHost,
    stage: Option<FxStage>,
    mats: &mut FxMaterials,
    ibps: &Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>,
    palettes: &mut benilla_world::rig_palette::RigPalettes,
    preferred_anim: Option<u16>,
) -> bool {
    attach_effect_visuals_in(
        super::frame_scene::SceneOf::World,
        commands,
        root,
        dm,
        now,
        ground_anchor,
        host,
        stage,
        mats,
        ibps,
        palettes,
        preferred_anim,
    )
}

/// [`attach_effect_visuals`] in `scene`: a model frame's copy of an effect model hung on its unit
/// (`0x834810` copies each of the unit's attached models into the frame's scene) takes the frame's
/// layer and mark on every entity, none of the world's picking marks or animate-list link, and in
/// a still's scene no particle or trail ([`super::frame_scene::SceneOf::ticks_effects`]).
#[allow(clippy::too_many_arguments)] // the effect consumers' one entry, and the scene
pub(crate) fn attach_effect_visuals_in(
    scene: super::frame_scene::SceneOf,
    commands: &mut Commands,
    root: Entity,
    dm: &DisplayModel,
    now: f32,
    ground_anchor: bool,
    host: EffectHost,
    stage: Option<FxStage>,
    mats: &mut FxMaterials,
    ibps: &Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>,
    palettes: &mut benilla_world::rig_palette::RigPalettes,
    preferred_anim: Option<u16>,
) -> bool {
    let Some(parts) = dm.parts.as_ref() else {
        return false; // still loading
    };
    let world = scene.is_world();
    let frame_marks = match scene {
        super::frame_scene::SceneOf::Frame(layer, _) => {
            Some((layer.clone(), benilla_world::scene_list::FrameSceneMember))
        }
        super::frame_scene::SceneOf::World => None,
    };
    scene.place(commands, root);
    // Chained onto its host model, its alpha composes through the parent's, as the reference does.
    if let Some(parent) = host.parent {
        commands
            .entity(root)
            .insert(benilla_world::model_fade::ParentModel(parent));
        if let Some(slot) = host.slot {
            commands
                .entity(root)
                .insert(benilla_world::scene_list::AttachedSlot(slot));
        }
    }
    if host.detached {
        commands
            .entity(root)
            .insert(benilla_world::scene_list::DetachedModel);
    }
    if dm.own_look {
        commands
            .entity(root)
            .insert(benilla_world::model_fade::OwnLook);
    }
    if !dm.attachment_visibility.is_empty() {
        commands
            .entity(root)
            .insert(benilla_world::scene_list::AttachmentVisibility(
                dm.attachment_visibility.clone(),
            ));
    }
    // Freed with the host model (the reference's destructor); a free-standing missile drains.
    let on_owner_loss = if host.parent.is_some() {
        benilla_world::particles::OwnerLoss::Free
    } else {
        benilla_world::particles::OwnerLoss::Drain
    };
    // An attached effect hangs on its parent model (`0x831630` writes the parent into the child's
    // `+0x48` at `0x8316bd`), so the animate list walk skips it (`0x821bf5`/`0x821bf9`) and the
    // parent's `0x828a00` child walk reaches its emitters and ribbons (`0x828f5e`); the plant's
    // attachment id -1 takes no attached link (`0x6f8c59`).
    // A frame's model is on its own scene's list, none of the world's.
    let attached_to = host.parent.filter(|_| !host.detached);
    let link_root = attached_to.filter(|_| world);
    // An attached effect ranks among the batches of the chain's top model (`0x82e371`).
    let top = attached_to.map(|parent| host.top.unwrap_or(parent));
    let ranked = |sort: benilla_world::model_render::M2BatchSort| {
        top.map_or(sort, |top| sort.hung_from(top))
    };
    // A frame has no ground to project onto: its copy keeps the quads as geometry.
    let is_ground_decal = |part: &EntityPart| ground_anchor && world && part.ground_quad.is_some();
    // The opening clip's file sequence slot keys each batch's per-sequence loops.
    let played = dm
        .animations
        .as_ref()
        .and_then(|a| a.preferred_clip(preferred_anim));
    let played_seq = played.map(|c| c.seq_index);
    let part_materials: Vec<Handle<WowModelMaterial>> = parts
        .iter()
        .map(|p| {
            if is_ground_decal(p) {
                p.material.clone()
            } else {
                fx_part_material(p, &p.material, now, root, played_seq, mats)
            }
        })
        .collect();
    // A solid batch with an alpha of its own draws blended while that is under 0.99999.
    let alpha_twins: Vec<Option<benilla_world::model_fade::AlphaTwin>> = parts
        .iter()
        .zip(&part_materials)
        .map(|(p, steady)| {
            let always_transparent = p.geometry.always_transparent;
            // A frame's copy blends every batch while its frame's alpha is partial (the walk's
            // model alpha × batch alpha below 0.99999, `0x821f52`-`0x821f68`, the frame's alpha
            // reaching all the copy carries, `0x82e1d6`-`0x82e2c1`), so there every solid batch
            // keeps its blend twin; in the world only one whose own alpha can be partial does.
            if is_ground_decal(p) || world && p.alpha_anim.is_none() && !always_transparent {
                return None;
            }
            let blend = p.fade_blend.as_ref().filter(|b| **b != p.material)?;
            Some(benilla_world::model_fade::AlphaTwin {
                steady: steady.clone(),
                blend: fx_part_material(p, blend, now, root, played_seq, mats),
                zfill: p.zfill.clone(),
                always_transparent,
            })
        })
        .collect();
    let (mut pose, armed) = arm_effect_rig(commands, root, dm, preferred_anim, stage);
    // The bodies' reserve is not an effect's to take: past it the effect draws its static mesh.
    let rig_slot = match (&dm.inverse_bindposes, pose.as_ref()) {
        (Some(ibp), Some(p)) if palettes.room_beyond_bodies() => {
            benilla_world::rig_palette::RigSkin::allocate_bones(
                palettes,
                p.locals.len() as u32,
                ibp.clone(),
            )
            .map_or(0, |rig| {
                let slot = rig.slot;
                commands.entity(root).insert(rig);
                slot
            })
        }
        _ => 0,
    };
    let rigged = rig_slot != 0;
    // Alpha and emitters follow the player's live sequence, as the animate kernel samples it: any
    // lane may play a `Decay` after the opening sequence.
    let seq_host = armed.then_some(root);
    commands.entity(root).with_children(|children| {
        for ((part, material), twin) in parts.iter().zip(&part_materials).zip(&alpha_twins) {
            if part.billboard.is_some() {
                continue; // spawned as a following card below
            }
            if is_ground_decal(part) {
                continue; // spawned as a projected surface decal below
            }
            let mesh = match (rigged, &part.skinned_mesh) {
                (true, Some(sm)) => sm.clone(),
                _ => part.mesh.clone(),
            };
            let mut child = children.spawn((
                Mesh3d(mesh),
                MeshMaterial3d(material.clone()),
                Transform::default(),
                bevy::camera::visibility::NoFrustumCulling,
                ModelPart {
                    kind: ModelKind::Creature,
                    blend: part.blend,
                },
            ));
            if world {
                // The picker's triangles; the render meshes are `RENDER_WORLD`-only.
                child.insert(benilla_world::interact::PickMesh(part.geometry.clone()));
            }
            if let Some(marks) = &frame_marks {
                // The frame's batch marks come in the same insert, never one after.
                match crate::portrait::batch_marks(&marks.0) {
                    Some(batch) => child.insert((marks.clone(), batch)),
                    None => child.insert(marks.clone()),
                };
            }
            if host.shadowless {
                child.insert(bevy::light::NotShadowCaster);
            }
            // The model's batches rank inside one transparent group.
            if let Some(sort) =
                benilla_world::model_render::M2BatchSort::of(&part.geometry, root.to_bits())
            {
                child.insert(ranked(sort));
            }
            if let (true, Some(_)) = (rigged, &part.skinned_mesh) {
                child.insert((
                    benilla_world::rig_palette::RigPart(root),
                    bevy::mesh::MeshTag(benilla_world::mesh_tag::spawn_tag(rig_slot, 1.0)),
                ));
            }
            // The alpha loops on this instance's clock; the sampler is the tag's only writer.
            if let Some(anim) = &part.alpha_anim {
                let mat_anim =
                    benilla_world::doodad_anim::MatAnim::driving_tag(anim.clone(), now, played_seq)
                        .following_host(seq_host);
                let tag_slot = if rigged && part.skinned_mesh.is_some() {
                    rig_slot
                } else {
                    0
                };
                child.insert((
                    bevy::mesh::MeshTag(benilla_world::mesh_tag::spawn_tag(
                        tag_slot,
                        mat_anim.factor,
                    )),
                    mat_anim,
                ));
            }
            if let Some(twin) = twin {
                child.insert(twin.clone());
            }
        }
    });
    for ((part, material), twin) in parts.iter().zip(&part_materials).zip(&alpha_twins) {
        let Some(info) = &part.billboard else {
            continue;
        };
        let card = match pose
            .as_mut()
            .and_then(|p| p.anchor_for(commands, root, info.bone))
        {
            Some(j) => benilla_world::billboard::BillboardCard::following_joint(info, j),
            None => benilla_world::billboard::BillboardCard::following(info, root),
        };
        let mut spawned = commands.spawn((
            Mesh3d(part.mesh.clone()),
            MeshMaterial3d(material.clone()),
            Transform::default(),
            ModelPart {
                kind: ModelKind::Creature,
                blend: part.blend,
            },
            card,
        ));
        if world {
            // The picker's triangles, pivot-centred by the caster like the bake.
            spawned.insert(benilla_world::interact::PickMesh(part.geometry.clone()));
        }
        if let Some(marks) = &frame_marks {
            // The frame's batch marks come in the same insert, never one after.
            match crate::portrait::batch_marks(&marks.0) {
                Some(batch) => spawned.insert((marks.clone(), batch)),
                None => spawned.insert(marks.clone()),
            };
        }
        if host.shadowless {
            spawned.insert(bevy::light::NotShadowCaster);
        }
        // The model's batches rank inside one transparent group.
        if let Some(sort) = benilla_world::model_render::M2BatchSort::card(
            &part.geometry,
            root.to_bits(),
            benilla_world::model_render::SortOrigin::Entity(root),
        ) {
            spawned.insert(ranked(sort));
        }
        // The card's build-time bound: `calculate_bounds` cannot read the `RENDER_WORLD`-only mesh.
        if let Some(aabb) = part.aabb {
            spawned.insert(aabb);
        }
        // A card shares its batch's material-alpha loops (the billboard split copies them).
        if let Some(anim) = &part.alpha_anim {
            let mat_anim =
                benilla_world::doodad_anim::MatAnim::driving_tag(anim.clone(), now, played_seq)
                    .following_host(seq_host);
            spawned.insert((
                bevy::mesh::MeshTag(benilla_world::mesh_tag::spawn_tag(0, mat_anim.factor)),
                mat_anim,
            ));
        }
        if let Some(twin) = twin {
            spawned.insert(twin.clone());
        }
    }
    // Ground quads as projected decals on their joints: texture, blend, fog policy and RGB loop
    // ride the record. No UV scroll: no effect model with a texture transform has a ground quad
    // (`benilla-extract fxuvscan`).
    let binds = dm.inverse_bindposes.as_ref().and_then(|h| ibps.get(h));
    for part in parts.iter() {
        let Some(quad) = part.ground_quad.filter(|_| is_ground_decal(part)) else {
            continue;
        };
        let (joint, ibp) = match pose
            .as_mut()
            .and_then(|p| p.anchor_for(commands, root, quad.bone))
        {
            Some(j) => (
                j,
                binds
                    .and_then(|b| b.get(quad.bone as usize))
                    .copied()
                    .unwrap_or(Mat4::IDENTITY),
            ),
            None => (root, Mat4::IDENTITY), // boneless model: the quad rides the instance root
        };
        // The material's packed fog bits, raw; Scene (7) with no material, the packer's default.
        benilla_world::model_render::lazy::realize(mats.store, part.material.id());
        let (texture, fog_bits) = match mats.store.get(part.material.id()) {
            Some(mat) => (
                mat.base.base_color_texture.clone(),
                (mat.extension.clutter_fade.z as u32 >> 4) & 7,
            ),
            None => (None, u32::from(benilla_formats::FogPolicy::Scene as u8)),
        };
        let Some(texture) = texture else {
            continue; // no texture, nothing to draw
        };
        let decal = benilla_world::ground_fx::spawn_ground_fx_decal(
            commands,
            texture,
            part.blend,
            part.additive,
            fog_bits,
            &quad,
            joint,
            ibp,
        );
        if let Some(anim) = &part.alpha_anim {
            let mat_anim =
                benilla_world::doodad_anim::MatAnim::driving_tag(anim.clone(), now, played_seq)
                    .following_host(seq_host);
            commands.entity(decal).insert(mat_anim);
        }
        if let Some(tint) = fx_tint(part, root, played_seq, now) {
            commands.entity(decal).insert(tint);
        }
    }
    let effects = scene.ticks_effects();
    for em in dm.emitters.iter().filter(|_| effects) {
        let owner = pose
            .as_mut()
            .and_then(|p| p.anchor_for(commands, root, em.def.bone))
            .map_or((root, [0.0; 3]), |j| (j, em.bone_pivot));
        let cloud = particles::spawn_emitter(
            commands,
            em,
            Transform::IDENTITY,
            particles::EmitterFrames {
                owner: Some(owner),
                // The cloud sorts at the instance root; the bone only places births.
                anchor: Some(root),
                on_owner_loss,
                // The particles' model is this instance, whose chain carries the host's fade.
                alpha: Some(root),
                // Every `Spells\` emitter sets the unlit bit; a lit one would take the scene light.
                light_node: None,
                sort_group: Some(top.unwrap_or(root).to_bits()),
                sort_host: top,
                link_root,
            },
            // Rate and enable windows follow the current sequence, as the animate kernel samples
            // it; global sequences run on the instance's own age.
            match seq_host {
                Some(h) => particles::EmitClock::Host(h),
                None => particles::EmitClock::Effect(played_seq),
            },
        );
        if let Some(cloud) = cloud {
            scene.place(commands, cloud);
        }
    }
    for rb in dm.ribbons.iter().filter(|_| effects) {
        let (owner, use_pivot) = pose
            .as_mut()
            .and_then(|p| p.anchor_for(commands, root, rb.def.bone))
            .map_or((root, false), |j| (j, true));
        let trail = benilla_world::ribbons::spawn_ribbon_linked(
            commands,
            rb,
            owner,
            use_pivot,
            // Unscaled, like the emitters' identity placement, so both land on one draw-order rung.
            1.0,
            // The visibility gate reads the root's live sequence, so it follows the lifecycle.
            benilla_world::ribbons::RibbonSeq::Host(root),
            // This instance's model alpha, chained to its host.
            Some(root),
            // Entity-owned, no placed doodad.
            false,
            link_root,
            Some((
                top.unwrap_or(root).to_bits(),
                benilla_world::model_render::SortOrigin::Entity(top.unwrap_or(root)),
            )),
        );
        if let Some(trail) = trail {
            scene.place(commands, trail);
        }
        if let Some(trail) = trail.filter(|_| host.missile) {
            commands
                .entity(trail)
                .insert(benilla_world::particles::OwnerLoss::Drain);
        }
    }
    // Insert `RigPose` last so every `anchor_for` above is already registered in it.
    if let Some(pose) = pose {
        commands.entity(root).insert(pose);
    }
    true
}

/// Arm an effect instance's rig under `root`, returning its [`RigPose`] (before insertion so the
/// caller can register anchors with [`RigPose::anchor_for`]) and whether a player was armed.
/// The clip plays even with constant keys, unlike the doodad gate (`ModelAnimations::first_seq`),
/// because emitters read the posed joints.
pub(super) fn arm_effect_rig(
    commands: &mut Commands,
    root: Entity,
    dm: &DisplayModel,
    preferred_anim: Option<u16>,
    stage: Option<FxStage>,
) -> (Option<benilla_world::rig_anim::RigPose>, bool) {
    if dm.skeleton.joints.is_empty() {
        return (None, false);
    }
    let mut pose = benilla_world::rig_anim::RigPose::new(root, &dm.skeleton);
    let mut armed = false;
    if let Some(anims) = dm.animations.as_ref() {
        // The caller's sequence (a thrown weapon's InFlight), else the bootstrap's `Stand`.
        if let Some(clip) = anims.preferred_clip(preferred_anim) {
            let mut player = AnimationPlayer::default();
            // The stage owns the repeat policy (the re-arm stages repeat a clamping precast).
            let life = FxAnimLife::arm(&mut player, clip, stage.unwrap_or(FxStage::OneShot));
            // A key at the sequence's start falls before the first animate, which poses the model
            // for it (`0x83110b`).
            if clip.events.iter().any(|e| e.time <= 0.0) {
                pose = pose.posed_from(&player, anims);
            }
            commands.entity(root).insert((
                player,
                AnimationGraphHandle(anims.graph.clone()),
                anims.clone(),
            ));
            // The lifecycle watcher, on a kit effect only.
            if stage.is_some() {
                commands.entity(root).insert(life);
            }
            if stage == Some(FxStage::Relive) {
                commands.entity(root).insert(FxRelive);
            }
            armed = true;
        }
        if let Some(drive) = benilla_world::rig_anim::GlobalSeqDrive::new_rig(
            &anims.global_bones,
            dm.skeleton.joints.len(),
        ) {
            // Fresh per play: the reference makes a model per cast, so global sequences open at 0.
            commands.entity(root).insert(drive);
        }
    }
    (Some(pose), armed)
}

/// One live (or pending) effect-model instance on a unit.
struct FxInstance {
    /// Its number, no other instance's: what the kit's sound names the model it ends with by.
    id: u64,
    /// The reap key (the effect node's `+0x18`); the lootable-corpse sparkle uses `u32::MAX`.
    spell_id: u32,
    /// Reaped by spell id (precast, channel) rather than self-terminating (cast release).
    persistent: bool,
    /// Which reap can end a persistent instance, the client's discriminator beside the spell id.
    class: FxClass,
    /// The lifecycle, apart from `class`: one class covers a stage-4 precast and a stage-2 channel.
    stage: FxStage,
    /// The M2 attachment id to hang from ([`benilla_formats::KIT_SLOT_TAGS`]), or
    /// [`benilla_formats::WORLD_EFFECT_TAG`] for the field-12 world-plant slot.
    tag: u16,
    /// The `SpellVisualEffectName` id; with `tag`, the same-slot replace key.
    effect: u32,
    path: String,
    /// The root's uniform local scale ([`FxSlot::scale`]).
    scale: f32,
    /// The `SpellVisualKitModelAttach` row placing the model ([`FxSlot::attach`]).
    attach: Option<benilla_formats::ModelAttach>,
    /// The model's particles and ribbons keep their own alpha ([`FxSlot::own_alpha`]).
    own_alpha: bool,
    /// The kit it was played by, 0 for none ([`FxSlot::kit_id`]).
    kit_id: u32,
    /// Its kit's anim ([`FxSlot::kit_anim`]).
    kit_anim: Option<crate::creature_anim::KitAnim>,
    root: Option<Entity>,
    /// The self-termination deadline on `time.elapsed_secs()`, or a reaped instance's `Decay` end.
    expires: Option<f32>,
    /// Reaped or run out, and playing its `Decay` out. It stays in the unit's effect list until that
    /// ends (`0x743250`, `0x744870`), so a replace still finds it; a second reap leaves it be.
    decaying: bool,
    /// The held missile model's key, on a [`FxClass::Precast`] instance alone.
    precast: Option<PrecastKey>,
}

/// What a held missile model is matched by: its cast, its edge's stamp and whether a missile took
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PrecastKey {
    cast_count: u8,
    seq: u64,
    /// A missile created since took it, the unit flag `0x1000000` (`0x733058`).
    handed: bool,
}

/// A unit's effect instances (the client's per-object `+0xa8` effect list, `0x744ae3`).
#[derive(Component, Default)]
#[component(storage = "SparseSet")]
pub(crate) struct FxAttached {
    instances: Vec<FxInstance>,
}

/// Which held missile model a release drops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PrecastDrop {
    /// Any, as the launch's tail does (`0x72e1ed`).
    Any,
    /// One begun at or before this stamp: a release that came earlier on the wire leaves a later
    /// hold.
    UpTo(u64),
    /// One begun at or before this stamp, of this cast count (`0x71bff0`).
    Cast(u64, u8),
}

impl FxInstance {
    /// The target its event callback plays at (`0x6f7b2e`): its `unit`, but none for a kit's world
    /// effect (`0x6f7c40`) or a loot sparkle (`0x6fa5b0`, `0x705900`, `0x70d080`), and the held
    /// missile model has no callback (`0x722950`).
    fn key_target(&self, unit: Entity, root: Entity) -> Option<KeyTarget> {
        let none = self.tag == benilla_formats::WORLD_EFFECT_TAG
            || self.spell_id == LOOT_SPARKLE_KEY
            || self.precast.is_some();
        (!none).then_some(KeyTarget {
            unit,
            root,
            spell_id: self.spell_id,
        })
    }
}

impl FxAttached {
    /// The effect models hung on the unit's model, by path and root, as a model frame's copy of
    /// the unit duplicates them with it (`0x834810`: each child of the source's list,
    /// `0x834860`-`0x8348b8`); a world plant hangs on nothing (`0x6f8c59`), and an instance still
    /// loading has no model yet.
    pub(crate) fn hung_models(&self) -> impl Iterator<Item = (&str, Entity)> + '_ {
        self.instances
            .iter()
            .filter(|i| i.tag != benilla_formats::WORLD_EFFECT_TAG)
            .filter_map(|i| Some((i.path.as_str(), i.root?)))
    }

    /// Whether any instance's model hangs on the body's model, as all but the ones standing in the
    /// world by it do (`0x6f8c59`, `0x8274f0`).
    pub(crate) fn any_attached(&self) -> bool {
        self.instances
            .iter()
            .any(|i| i.root.is_some() && i.tag != benilla_formats::WORLD_EFFECT_TAG)
    }

    /// Drop the held missile model `which` names, returning its spawned root for the caller to end.
    pub(super) fn release_precast(&mut self, which: PrecastDrop) -> Option<Entity> {
        let mut root = None;
        self.instances.retain(|i| {
            let Some(key) = i.precast else {
                return true;
            };
            let drops = match which {
                PrecastDrop::Any => true,
                PrecastDrop::UpTo(seq) => key.seq <= seq,
                PrecastDrop::Cast(seq, count) => key.seq <= seq && key.cast_count == count,
            };
            if drops {
                root = root.or(i.root);
            }
            !drops
        });
        root
    }

    /// Whether a missile model is held, spawned or still loading.
    pub(super) fn holds_precast(&self) -> bool {
        self.instances.iter().any(|i| i.precast.is_some())
    }

    /// Whether a missile created at stamp `seq` takes the held model: the first one created after
    /// the hold began (`0x73304d`).
    pub(super) fn takes_precast(&self, seq: u64) -> bool {
        self.instances
            .iter()
            .any(|i| i.precast.is_some_and(|k| !k.handed && k.seq <= seq))
    }

    /// Mark the held model taken (`0x733058`).
    pub(super) fn hand_precast(&mut self) {
        for k in self.instances.iter_mut().filter_map(|i| i.precast.as_mut()) {
            k.handed = true;
        }
    }

    /// The held model's spawned root while a missile has taken it.
    pub(super) fn handed_precast_root(&self) -> Option<Entity> {
        self.instances
            .iter()
            .find(|i| i.precast.is_some_and(|k| k.handed))
            .and_then(|i| i.root)
    }

    /// A unit holding one missile model of `spell_id` at the right spell hand, spawned as `root`.
    #[cfg(test)]
    pub(super) fn holding_for_tests(spell_id: u32, root: Option<Entity>) -> Self {
        Self {
            instances: vec![FxInstance {
                id: 0,
                spell_id,
                persistent: true,
                class: FxClass::Precast,
                stage: FxStage::Relive,
                tag: 0x16,
                effect: 4704,
                path: "Spells\\Demolisher_Missile.mdx".into(),
                scale: 1.0,
                attach: None,
                own_alpha: false,
                kit_id: 0,
                kit_anim: None,
                root,
                expires: None,
                decaying: false,
                precast: Some(PrecastKey {
                    cast_count: 0,
                    seq: 0,
                    handed: false,
                }),
            }],
        }
    }

    /// The `(effect, tag)` models of `spell_id`'s kit `kit_id`, played once.
    #[cfg(test)]
    pub(crate) fn played_once_for_tests(spell_id: u32, kit_id: u32, models: &[(u32, u16)]) -> Self {
        let of = |(n, &(effect, tag)): (usize, &(u32, u16))| {
            let mut one = Self::holding_for_tests(spell_id, None).instances;
            let i = one.remove(0);
            FxInstance {
                id: n as u64 + 1,
                persistent: false,
                stage: FxStage::OneShot,
                precast: None,
                tag,
                effect,
                kit_id,
                ..i
            }
        };
        Self {
            instances: models.iter().enumerate().map(of).collect(),
        }
    }

    /// A unit's spawned effect models, each `(path, kit slot, root)`.
    #[cfg(test)]
    pub(crate) fn hung_for_tests(models: &[(&str, u16, Entity)]) -> Self {
        let slots: Vec<(u32, u16)> = models.iter().map(|&(_, tag, _)| (1, tag)).collect();
        let mut fx = Self::played_once_for_tests(1, 1, &slots);
        for (i, &(path, _, root)) in fx.instances.iter_mut().zip(models) {
            (i.path, i.root) = (path.into(), Some(root));
        }
        fx
    }

    /// The one model of [`Self::played_once_for_tests`] as a looping kit's, numbered `id`.
    #[cfg(test)]
    pub(crate) fn held_for_tests(mut self, id: u64) -> Self {
        for i in &mut self.instances {
            (i.persistent, i.id) = (true, id);
        }
        self
    }

    /// The models set to playing their `Decay` out.
    #[cfg(test)]
    pub(crate) fn decaying_for_tests(mut self) -> Self {
        for i in &mut self.instances {
            i.decaying = true;
        }
        self
    }

    /// The test hold re-keyed to a cast count and a stamp.
    #[cfg(test)]
    pub(super) fn keyed_for_tests(mut self, cast_count: u8, seq: u64) -> Self {
        for k in self.instances.iter_mut().filter_map(|i| i.precast.as_mut()) {
            (k.cast_count, k.seq) = (cast_count, seq);
        }
        self
    }
}

/// End an instance root at once: its emitters drain and the model goes.
pub(super) fn end_root(
    commands: &mut Commands,
    emitters: &mut Query<&mut benilla_world::particles::ParticleEmitter>,
    root: Entity,
) {
    drain_instance_emitters(emitters, root);
    commands.entity(root).despawn();
}

/// Release an instance root at once, its live particles with it, as the reference frees an effect
/// whose last reference goes (`0x6fa390`).
pub(super) fn release_root(
    commands: &mut Commands,
    emitters: &mut Query<&mut benilla_world::particles::ParticleEmitter>,
    root: Entity,
) {
    for mut e in emitters.iter_mut() {
        if e.anchor() == Some(root) {
            e.free_on_owner_loss();
        }
    }
    commands.entity(root).despawn();
}

impl FxAttached {
    /// The anims of the kits whose models are in the unit's effect list, one playing its `Decay` out
    /// among them: the walks read no state (`0x71f591`, `0x724060`). A state kit's are [`crate::creature_anim::AnimKitEffects`].
    pub(crate) fn kit_anims(&self) -> impl Iterator<Item = crate::creature_anim::KitAnim> + '_ {
        self.instances
            .iter()
            .filter(|i| i.class != FxClass::AuraState)
            .filter_map(|i| i.kit_anim)
    }

    /// The model that carries the sound of the spell's kit just played: the first made (`0x745230`) of its latest play.
    pub(crate) fn voice_of(&self, spell_id: u32, kit_id: u32, held: bool) -> Option<u64> {
        let played = |i: &&FxInstance| {
            i.spell_id == spell_id
                && i.kit_id == kit_id
                && i.persistent == held
                && !i.decaying
                && i.precast.is_none()
        };
        let order = |i: &&FxInstance| {
            let made = crate::creature_anim::effect_order(i.tag, i.attach.is_some());
            (made, std::cmp::Reverse(i.id))
        };
        let first = self.instances.iter().filter(played).min_by_key(order)?;
        Some(first.id)
    }

    /// Whether the model [`Self::voice_of`] named is still there, playing its `Decay` out or not.
    pub(crate) fn has(&self, id: u64) -> bool {
        self.instances.iter().any(|i| i.id == id)
    }

    /// Whether it plays its `Decay` out.
    pub(crate) fn decays(&self, id: u64) -> bool {
        self.instances.iter().any(|i| i.id == id && i.decaying)
    }
}

/// Ready `world` for [`resolve_for_tests`], the model at `path` having a `Decay`.
#[cfg(test)]
pub(crate) fn resolver_for_tests(world: &mut World, path: &str) {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<benilla_assets::M2Model>();
    world.insert_resource(app.world().resource::<AssetServer>().clone());
    world.init_resource::<Time>();
    world.init_resource::<SpellFx>();
    world.init_resource::<Messages<SpellKitFx>>();
    let model = DisplayModel {
        animations: Some(lifecycle::decaying_anims()),
        ..crate::entities::display::empty_shell()
    };
    let mut fx = world.resource_mut::<SpellFx>();
    fx.models.insert(path.into(), model);
}

/// Resolve the frame's kit models, each new one standing at once, and return how many `unit` has.
#[cfg(test)]
pub(crate) fn resolve_for_tests(world: &mut World, unit: Entity) -> usize {
    world.run_system_cached(resolve_spell_fx).expect("it runs");
    let count = world
        .get::<FxAttached>(unit)
        .map_or(0, |a| a.instances.len());
    for at in 0..count {
        let root = world.spawn_empty().id();
        let mut att = world.get_mut::<FxAttached>(unit).expect("its models");
        att.instances[at].root.get_or_insert(root);
    }
    count
}

/// An emitter of the instance `root`, for the tests of how its particles end.
#[cfg(test)]
pub(super) fn emitter_for_tests(
    world: &mut World,
    root: Entity,
    on_owner_loss: benilla_world::particles::OwnerLoss,
) -> Entity {
    let emitter = benilla_assets::ModelEmitter {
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
    let e = particles::spawn_emitter(
        &mut world.commands(),
        &emitter,
        Transform::IDENTITY,
        particles::EmitterFrames {
            anchor: Some(root),
            on_owner_loss,
            ..default()
        },
        particles::EmitClock::Pinned,
    )
    .expect("the emitter spawns");
    world.flush();
    e
}

/// A world-planted kit instance root (kit column 14): a free entity planted once at its owner, and
/// re-planted on displacement for a root-aura spell.
#[derive(Component)]
#[require(benilla_world::rig_anim::SceneMover)]
pub(super) struct WorldPlantFx {
    owner: Entity,
    /// Re-plant on owner displacement (the client's flag `0x4000`): root-aura persistents only.
    follow: bool,
    /// The effect row's scale over the owner's.
    name_scale: Option<benilla_formats::EffectScale>,
    /// A `SpellVisualKitModelAttach` row's offset and turn on top of the plant.
    attach: Option<benilla_formats::ModelAttach>,
}

/// The client's re-plant gate, distance² > 1e-3 in world units.
const REPLANT_EPS_SQ: f32 = 1e-3;

/// The plant transform: the owner's position and yaw only at `size`
/// ([`crate::entities::effect_size`]), then the row's offset turned by the yaw but not scaled, and
/// its turn inside the yaw (`0x6f8c31`).
fn world_plant_transform(
    owner: &GlobalTransform,
    size: f32,
    attach: Option<&benilla_formats::ModelAttach>,
    name_scale: Option<benilla_formats::EffectScale>,
) -> Transform {
    let (_, rotation, translation) = owner.to_scale_rotation_translation();
    let (yaw, _, _) = rotation.to_euler(EulerRot::YXZ);
    let yaw = Quat::from_rotation_y(yaw);
    let (offset, turn) = attach.map_or((Vec3::ZERO, Quat::IDENTITY), model_attach_local);
    Transform {
        translation: translation + yaw * offset,
        rotation: yaw * turn,
        scale: Vec3::splat(name_scale.map_or(size, |s| s.planted(size))),
    }
}

/// A `SpellVisualKitModelAttach` row as a Bevy offset and turn in its attachment's frame: WoW
/// `Rz(-yaw)·Ry(pitch)·Rx(roll)` and the y-negated offset (`0x6f84f0`).
pub(super) fn model_attach_local(a: &benilla_formats::ModelAttach) -> (Vec3, Quat) {
    // WoW z, y and x map to Bevy +Y, -X and -Z, so each turn keeps its sense about its image.
    let turn = Quat::from_rotation_y(-a.yaw)
        * Quat::from_rotation_x(-a.pitch)
        * Quat::from_rotation_z(-a.roll);
    (
        benilla_assets::coords::wow_to_bevy(a.applied_offset()),
        turn,
    )
}

/// Whether an `EffectApplyAuraName` slot is `SPELL_AURA_MOD_ROOT` (26): the client's
/// `spellRec+0x16c[0..2] == 0x1a` scan that arms the re-plant flag `0x4000`.
fn spell_has_root_aura(spells: Option<&crate::ui_action::Spells>, spell_id: u32) -> bool {
    const SPELL_AURA_MOD_ROOT: u32 = 26;
    spells
        .and_then(|s| s.catalog.get(spell_id))
        .is_some_and(|d| d.effect_apply_aura.contains(&SPELL_AURA_MOD_ROOT))
}

/// The spell attribute (`AttributesEx5`) that forces an effect's projected batches on.
const SPELL_ATTR_EX5_FORCE_PROJECTION: u32 = 0x4000_0000;

/// Whether `spell_id`'s effects draw their projected batches whatever `projectedTextures` says
/// (attribute ExE `0x40000000`, `0x6f9acf`, [`benilla_world::model_render::ForcedProjection`]).
pub(super) fn spell_forces_projection(
    spells: Option<&crate::ui_action::Spells>,
    spell_id: u32,
) -> bool {
    spells
        .and_then(|s| s.catalog.get(spell_id))
        .is_some_and(|d| d.attributes_ex5 & SPELL_ATTR_EX5_FORCE_PROJECTION != 0)
}

/// Despawn a plant whose owner is gone, and re-plant a `follow` one whose owner moved past
/// [`REPLANT_EPS_SQ`] (per frame).
pub(super) fn tend_world_plants(
    mut commands: Commands,
    mut plants: Query<(Entity, &WorldPlantFx, &mut Transform)>,
    owners: Query<(
        &GlobalTransform,
        Option<&crate::net::NetEntity>,
        Option<&crate::net::ObjectStore>,
    )>,
    sizes: crate::entities::effect_size::EffectSizes,
) {
    for (root, plant, mut t) in &mut plants {
        let Ok((owner, net, store)) = owners.get(plant.owner) else {
            commands.entity(root).despawn();
            continue;
        };
        if !plant.follow {
            continue;
        }
        let size = sizes.of(net, store, owner);
        let at = world_plant_transform(owner, size, plant.attach.as_ref(), plant.name_scale);
        if at.translation.distance_squared(t.translation) > REPLANT_EPS_SQ {
            *t = at;
        }
    }
}

/// Apply the router's [`SpellKitFx`] edges per unit in emission order: `Begin` records instances,
/// `Reap` decays the spell's persistent ones, so a GO's precast dies before its release flash.
pub(super) fn resolve_spell_fx(
    mut commands: Commands,
    mut events: MessageReader<SpellKitFx>,
    mut kit_clears: MessageReader<KitEffectClear>,
    mut units: Query<&mut FxAttached>,
    fx: Option<ResMut<SpellFx>>,
    time: Res<Time>,
    asset_server: Res<AssetServer>,
    mut emitters: Query<&mut benilla_world::particles::ParticleEmitter>,
    bodies: Query<(Has<crate::entities::VisualAttached>, Option<&BoneAttach>)>,
    mut points: Query<(Entity, &mut super::dest_fx::GroundFx)>,
    mut made: Local<u64>,
    (mut list_clears, spells): (
        MessageReader<UnitEffectClear>,
        Option<Res<crate::ui_action::Spells>>,
    ),
) {
    let Some(mut fx) = fx else {
        kit_clears.clear();
        list_clears.clear();
        return;
    };
    let now = time.elapsed_secs();
    let mut new_id = || {
        *made += 1;
        *made
    };
    let mut ops: EntityHashMap<Vec<&SpellKitFx>> = EntityHashMap::default();
    for ev in events.read() {
        let entity = match ev {
            SpellKitFx::Begin { entity, .. }
            | SpellKitFx::Reap { entity, .. }
            | SpellKitFx::Hold { entity, .. } => *entity,
        };
        ops.entry(entity).or_default().push(ev);
    }
    // A kit clear ends the kit's models at once, before the frame's plays (`0x744ca0`-`0x744cd0`),
    // one playing its `Decay` too: a spell clear leaves that on the unit's list (`0x743250`).
    // Those at a point are on the unit's list as well.
    for clear in kit_clears.read() {
        for (root, _) in points.iter().filter(|(_, point)| point.ended_by(clear)) {
            end_root(&mut commands, &mut emitters, root);
        }
        if let Ok(mut attached) = units.get_mut(clear.entity) {
            attached.instances.retain(|i| {
                if i.kit_id != clear.kit_id
                    || clear.spell_id.is_some_and(|id| id != i.spell_id)
                    || clear
                        .fade
                        .is_some_and(|fade| i.class != FxClass::Targeting(fade))
                {
                    return true;
                }
                if let Some(root) = i.root {
                    end_root(&mut commands, &mut emitters, root);
                }
                false
            });
        }
    }
    // A list clear lands after the frame's plays, which reached the wire before it.
    let cleared: Vec<UnitEffectClear> = list_clears.read().copied().collect();
    for c in &cleared {
        ops.entry(c.entity).or_default();
    }
    for (entity, edges) in ops {
        if commands.get_entity(entity).is_err() {
            continue;
        }
        let existing = units.get_mut(entity).ok();
        let mut instances = match existing {
            Some(mut att) => std::mem::take(&mut att.instances),
            None => Vec::new(),
        };
        let had_edges = !edges.is_empty();
        for edge in edges {
            match edge {
                SpellKitFx::Begin {
                    spell_id,
                    persistent,
                    class,
                    stage,
                    effects,
                    ..
                } => {
                    for FxSlot {
                        tag,
                        effect,
                        path,
                        scale,
                        attach,
                        own_alpha,
                        kit_id,
                        kit_anim,
                    } in effects
                    {
                        // Each add opens with the replace, and no play clears its spell (`0x6f9515`).
                        replace_same_slot(
                            &mut instances,
                            &SlotKey {
                                spell_id: *spell_id,
                                kit_id: *kit_id,
                                effect: *effect,
                                tag: *tag,
                                attach_row: attach.map(|a| a.id),
                            },
                            &mut commands,
                            &mut emitters,
                        );
                        ensure_model(&mut fx, &asset_server, path);
                        instances.push(FxInstance {
                            id: new_id(),
                            spell_id: *spell_id,
                            persistent: *persistent,
                            class: *class,
                            stage: *stage,
                            tag: *tag,
                            effect: *effect,
                            path: path.clone(),
                            scale: *scale,
                            attach: *attach,
                            own_alpha: *own_alpha,
                            kit_id: *kit_id,
                            kit_anim: *kit_anim,
                            root: None,
                            expires: None,
                            decaying: false,
                            precast: None,
                        });
                    }
                }
                SpellKitFx::Reap {
                    spell_id, class, ..
                } => {
                    reap_matching(
                        &mut instances,
                        *spell_id,
                        *class,
                        &fx,
                        now,
                        &mut commands,
                        &mut emitters,
                    );
                    if *class == FxClass::AuraState {
                        replay_decays(&mut instances, *spell_id, &fx, now, &mut commands);
                        // A targeting kit's models at a point are on the list too.
                        for (root, mut point) in &mut points {
                            if point.held_by(entity, *spell_id) && !point.clear(now) {
                                end_root(&mut commands, &mut emitters, root);
                            }
                        }
                    }
                }
                SpellKitFx::Hold {
                    spell_id,
                    cast_count,
                    seq,
                    slot,
                    ..
                } => {
                    // A new hold first drops the unit's last, whatever its spell (`0x722950`).
                    let mut att = FxAttached {
                        instances: std::mem::take(&mut instances),
                    };
                    if let Some(root) = att.release_precast(PrecastDrop::Any) {
                        end_root(&mut commands, &mut emitters, root);
                    }
                    instances = att.instances;
                    // The body must be loaded and have the attachment now, with no cascade
                    // (`0x7229da`, `0x7229ee`); the held model itself loads after (`0x722a3f`).
                    let (built, bones) = bodies.get(entity).unwrap_or((false, None));
                    let Some(slot) = slot.as_ref().filter(|sl| {
                        built && bones.is_some_and(|b| b.points.contains_key(&sl.tag))
                    }) else {
                        continue;
                    };
                    ensure_model(&mut fx, &asset_server, &slot.path);
                    instances.push(FxInstance {
                        id: new_id(),
                        spell_id: *spell_id,
                        persistent: true,
                        class: FxClass::Precast,
                        stage: FxStage::Relive,
                        tag: slot.tag,
                        effect: slot.effect,
                        path: slot.path.clone(),
                        scale: slot.scale,
                        attach: None,
                        own_alpha: slot.own_alpha,
                        kit_id: slot.kit_id,
                        kit_anim: slot.kit_anim,
                        root: None,
                        expires: None,
                        decaying: false,
                        precast: Some(PrecastKey {
                            cast_count: *cast_count,
                            seq: *seq,
                            handed: false,
                        }),
                    });
                }
            }
        }
        // The death before the release, which finds only what the death spared (`0x6f87c9`).
        for mode in [EffectListClear::Death, EffectListClear::Release] {
            if cleared.iter().any(|c| c.entity == entity && c.mode == mode) {
                clear_effect_list(
                    &mut instances,
                    mode,
                    spells.as_deref(),
                    &mut commands,
                    &mut emitters,
                );
            }
        }
        match units.get_mut(entity) {
            Ok(mut att) => att.instances = instances,
            Err(_) if !had_edges => {}
            Err(_) => {
                commands.entity(entity).insert(FxAttached { instances });
            }
        }
    }
}

/// Hand an ending instance's emitters to the drain, the half of the teardown that is not a despawn:
/// emission stops and live particles age out, since the reference gates the particle draw on the
/// live count while the meshes leave the draw list at once.
fn drain_instance_emitters(
    emitters: &mut Query<&mut benilla_world::particles::ParticleEmitter>,
    root: Entity,
) {
    for mut e in emitters.iter_mut() {
        if e.anchor() == Some(root) {
            e.drain_on_owner_loss();
        }
    }
}

/// What a new model is matched by against those on the unit's list (`0x6f8a60`).
struct SlotKey {
    /// 0 for a play that names no spell.
    spell_id: u32,
    kit_id: u32,
    effect: u32,
    tag: u16,
    attach_row: Option<u32>,
}

impl SlotKey {
    fn replaces(&self, i: &FxInstance) -> bool {
        // The held missile model is no effect (`0x722a3f`).
        i.precast.is_none()
            && i.effect == self.effect // `0x6f8a94`
            && (i.kit_id == 0 || i.kit_id == self.kit_id) // `0x6f8a9b`, `0x6f8aa2`
            && i.attach.is_none_or(|a| Some(a.id) == self.attach_row) // `0x6f8aac`, `0x6f8ab0`
            && (self.spell_id == 0 || i.spell_id == self.spell_id) // `0x6f8ab4`, `0x6f8ab9`
            && i.tag == self.tag // `0x6f8ac1`
    }
}

/// End each model `key` matches at once, decaying or not; a world plant is exempt (`0x6f8a67`).
fn replace_same_slot(
    instances: &mut Vec<FxInstance>,
    key: &SlotKey,
    commands: &mut Commands,
    emitters: &mut Query<&mut benilla_world::particles::ParticleEmitter>,
) {
    if key.tag == benilla_formats::WORLD_EFFECT_TAG {
        return;
    }
    instances.retain(|i| {
        if !key.replaces(i) {
            return true;
        }
        if let Some(root) = i.root {
            // Through the shared teardown, so its particles finish.
            drain_instance_emitters(emitters, root);
            commands.entity(root).despawn();
        }
        false
    });
}

/// The loot sparkle's [`FxInstance::spell_id`]: its add follows the death in the field walk, so a
/// death clear never reaches it.
const LOOT_SPARKLE_KEY: u32 = u32::MAX;

/// The effect-list clear (`0x744ac0`) over a unit's instances. A death sends each to the destroy
/// list, decaying ones too: the meshes go and the particles drain (`0x6f87c0`); the held missile
/// model is no effect and stays (`0x735542` deletes it on disable alone). A release frees each at
/// once with its particles, a world plant too (`0x744bae`): the list that outlives a unit takes only
/// an effect with an end time (`+0xcc`, `0x744b9c`), and everything that plays a kit leaves that 0.
fn clear_effect_list(
    instances: &mut Vec<FxInstance>,
    mode: EffectListClear,
    spells: Option<&crate::ui_action::Spells>,
    commands: &mut Commands,
    emitters: &mut Query<&mut benilla_world::particles::ParticleEmitter>,
) {
    instances.retain(|i| {
        if mode == EffectListClear::Death
            && (i.spell_id == LOOT_SPARKLE_KEY
                || i.precast.is_some()
                || !mode.ends(spells, i.spell_id))
        {
            return true;
        }
        debug!("spell fx: {} cleared with its unit ({mode:?})", i.path);
        let Some(root) = i.root else {
            return false;
        };
        match mode {
            EffectListClear::Death => end_root(commands, emitters, root),
            EffectListClear::Release => commands.entity(root).despawn(),
        }
        false
    });
}

/// The spell-id reap: each persistent instance of `(spell_id, class)` plays `Decay` out, or goes at
/// once without a model, a ready model or a `Decay`.
fn reap_matching(
    instances: &mut Vec<FxInstance>,
    spell_id: u32,
    class: FxClass,
    fx: &SpellFx,
    now: f32,
    commands: &mut Commands,
    emitters: &mut Query<&mut benilla_world::particles::ParticleEmitter>,
) {
    instances.retain_mut(|i| {
        if i.decaying || !i.persistent || i.spell_id != spell_id || !class.reaps(i.class) {
            return true;
        }
        debug!(
            "spell fx: {} reaped for spell {spell_id} ({class:?})",
            i.path
        );
        let span = i
            .root
            .and_then(|_| fx.models.get(&i.path))
            .and_then(|dm| decay_span(dm.animations.as_ref()));
        let (Some(root), Some(span)) = (i.root, span) else {
            if let Some(root) = i.root {
                // Destroyed at once, through the shared teardown like any other, so its particles
                // drain.
                drain_instance_emitters(emitters, root);
                commands.entity(root).despawn();
            }
            return false;
        };
        commands.entity(root).try_insert(FxDecay);
        i.decaying = true;
        i.expires = Some(now + span);
        lifecycle::trace_leg("decay", root, lifecycle::ANIM_DECAY);
        true
    });
}

/// The spell's clear starts over the `Decay` that an earlier one left a model playing (`0x743298`).
fn replay_decays(
    instances: &mut [FxInstance],
    spell_id: u32,
    fx: &SpellFx,
    now: f32,
    commands: &mut Commands,
) {
    let of = |i: &&mut FxInstance| {
        i.decaying && i.persistent && i.precast.is_none() && i.spell_id == spell_id
    };
    for i in instances.iter_mut().filter(of) {
        let anims = fx.models.get(&i.path).and_then(|dm| dm.animations.as_ref());
        let decay = anims.and_then(|a| a.find(lifecycle::ANIM_DECAY));
        let (Some(root), Some(decay)) = (i.root, decay) else {
            continue;
        };
        let expires = Some(now + decay.duration);
        // This clear's own reap set it already.
        if i.expires != expires {
            i.expires = expires;
            let life = lifecycle::FxAnimLife::Settled(decay.node);
            commands.entity(root).try_insert((FxDecay, life));
        }
    }
}

/// Spawn pending instances whose model has built, and run the self-termination clock. A root hangs
/// under its attach joint and rides the bone; a world plant ([`WorldPlantFx`]) stands free.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(super) fn attach_spell_fx(
    mut commands: Commands,
    mut units: Query<(
        Entity,
        &mut FxAttached,
        Option<&BoneAttach>,
        Option<&mut benilla_world::rig_anim::RigPose>,
        &GlobalTransform,
        Has<crate::entities::VisualAttached>,
        Option<&crate::net::NetEntity>,
        Option<&crate::net::ObjectStore>,
    )>,
    fx: Option<ResMut<SpellFx>>,
    asset_server: Res<AssetServer>,
    spells: Option<Res<crate::ui_action::Spells>>,
    sizes: crate::entities::effect_size::EffectSizes,
    visuals: Option<Res<crate::creature_anim::SpellVisuals>>,
    time: Res<Time>,
    mut wow_materials: ResMut<Assets<WowModelMaterial>>,
    mut tint_reg: ResMut<FxTintAnims>,
    mut uv_reg: ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
    mut anim_table: ResMut<benilla_world::mat_anim_table::MatAnimTable>,
    ibps: Res<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
    mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>,
    mut emitters: Query<&mut benilla_world::particles::ParticleEmitter>,
    mut links: ResMut<crate::entities::MapLinks>,
) {
    let Some(mut fx) = fx else {
        return;
    };
    let now = time.elapsed_secs();
    for (unit, mut att, bones, mut pose, unit_gt, body_built, net, store) in &mut units {
        // A model flagged to hide them drops the hand-attachment models (`0x6f8d6e`).
        let hides_hands = net
            .and_then(|n| n.display_id)
            .zip(sizes.creatures.as_deref())
            .is_some_and(|(d, c)| c.hides_hand_effects(d));
        att.instances.retain_mut(|inst| {
            if hides_hands && matches!(inst.tag, 1 | 2) {
                if let Some(root) = inst.root {
                    commands.entity(root).despawn();
                }
                return false;
            }
            // Self-termination (the cast-release flash ran its span).
            if let Some(expires) = inst.expires {
                if now >= expires {
                    // The pass's completion plays the model's `Decay` out first (`0x744870`).
                    let decay = decay_span(
                        fx.models
                            .get(&inst.path)
                            .and_then(|dm| dm.animations.as_ref()),
                    );
                    if let (false, Some(root), Some(span)) = (inst.decaying, inst.root, decay) {
                        commands.entity(root).try_insert(FxDecay);
                        inst.decaying = true;
                        inst.expires = Some(now + span);
                        lifecycle::trace_leg("decay", root, lifecycle::ANIM_DECAY);
                        return true;
                    }
                    if let Some(root) = inst.root {
                        // The teardown: the particles outlive the flash.
                        drain_instance_emitters(&mut emitters, root);
                        commands.entity(root).despawn();
                    }
                    if benilla_assets::trace::enabled() {
                        benilla_assets::trace::line(
                            "fx",
                            &format!("kit expire unit={unit} path={}", inst.path),
                        );
                    }
                    return false;
                }
            }
            // A root lost with the unit's visual: the reference's rebuild drains the effect list
            // and re-creates what persists, so a persistent instance re-arms here and a one-shot or
            // decaying one goes.
            if let Some(root) = inst.root {
                if commands.get_entity(root).is_ok() {
                    return true;
                }
                if !inst.persistent || inst.decaying {
                    if benilla_assets::trace::enabled() {
                        benilla_assets::trace::line(
                            "fx",
                            &format!(
                                "kit collateral drain unit={unit} path={} decaying={}",
                                inst.path, inst.decaying
                            ),
                        );
                    }
                    return false;
                }
                inst.root = None;
                if benilla_assets::trace::enabled() {
                    benilla_assets::trace::line(
                        "fx",
                        &format!("kit collateral re-create unit={unit} path={}", inst.path),
                    );
                }
            }
            // A held missile sits at its own attachment, with no cascade (`0x7229ee`): a rebuilt
            // body without it drops the hold.
            let held = inst.precast.is_some();
            if held && body_built && !bones.is_some_and(|b| b.points.contains_key(&inst.tag)) {
                return false;
            }
            // Pending: unspawnable flashes time out; a spawn sets the real span.
            if !inst.persistent && inst.expires.is_none() {
                inst.expires = Some(now + PENDING_TIMEOUT);
            }
            ensure_model(&mut fx, &asset_server, &inst.path);
            let Some(dm) = fx.models.get(&inst.path) else {
                return true; // unreachable: just inserted
            };
            if dm.parts.is_none() {
                return true; // model still loading
            }
            // The world-plant slot (kit column 14): no attach tag, planted once in world space,
            // riding no bone.
            let planted = inst.tag == benilla_formats::WORLD_EFFECT_TAG;
            // A bone-riding effect waits for the body: before it is built there are no attach
            // points, and a live root is never re-seated. The reference re-arms after the rebuild
            // sets the model; the cube fallback counts as built.
            if !planted && !body_built {
                return true;
            }
            let name_scale = visuals
                .as_deref()
                .and_then(|v| v.0.effect_scale(inst.effect));
            // Ground-anchored: a world plant, or an instance on the base point (`0x13`) or the unit
            // root. A chest-anchored one keeps its flat quads as geometry (`ProtectionFrom*`).
            let (root, ground_anchor, slot) = if planted {
                let follow =
                    inst.persistent && spell_has_root_aura(spells.as_deref(), inst.spell_id);
                let at = world_plant_transform(
                    unit_gt,
                    sizes.of(net, store, unit_gt),
                    inst.attach.as_ref(),
                    name_scale,
                );
                let root = commands
                    .spawn((
                        at,
                        GlobalTransform::from(at),
                        crate::entities::effect_map_model(dm),
                        links.tail(),
                        Visibility::default(),
                        WorldPlantFx {
                            owner: unit,
                            follow,
                            name_scale,
                            attach: inst.attach,
                        },
                    ))
                    // Chain-only visibility: the wrapper draws nothing, its children do.
                    .vis_chain_only()
                    .id();
                (root, true, None)
            } else {
                // The missile's cascade: the slot's tag, `0xf`, `0x13`, else the unit root.
                let point = bones.and_then(|b| {
                    std::iter::once(inst.tag)
                        .chain(ATTACH_FALLBACKS)
                        .find_map(|tag| b.points.get(&tag).copied().map(|p| (tag, p)))
                        .and_then(|(tag, (bone, offset))| {
                            pose.as_mut()
                                .and_then(|p| p.anchor_for(&mut commands, unit, bone))
                                .map(|joint| (tag, joint, offset))
                        })
                });
                let ground_anchor = point.is_none_or(|(tag, ..)| tag == 0x13);
                let slot = point.map(|(tag, ..)| tag);
                let (parent, offset) = point.map_or((unit, Vec3::ZERO), |(_, j, o)| (j, o));
                // A row's offset and turn sit in the attachment's frame (`0x6f8e41`).
                let (shift, turn) = inst
                    .attach
                    .as_ref()
                    .map_or((Vec3::ZERO, Quat::IDENTITY), model_attach_local);
                // The attachment's world scale is the unit's; a bone's own scale is not read.
                let unit_scale = unit_gt.to_scale_rotation_translation().0.x;
                let scale = if held {
                    // The name's scale in the world, turned a quarter right (`0x722a8f`).
                    name_scale.map_or(1.0, |s| s.scale) / unit_scale.max(f32::EPSILON)
                } else {
                    name_scale.map_or(inst.scale, |s| s.attached(inst.scale, unit_scale))
                };
                let turn = if held {
                    Quat::from_rotation_y(-std::f32::consts::FRAC_PI_2)
                } else {
                    turn
                };
                let root = commands
                    .spawn((
                        Transform::from_translation(offset + shift)
                            .with_rotation(turn)
                            .with_scale(Vec3::splat(scale)),
                        Visibility::default(),
                    ))
                    // Chain-only, as above.
                    .vis_chain_only()
                    .id();
                commands.entity(parent).add_child(root);
                (root, ground_anchor, slot)
            };
            if inst.own_alpha {
                commands
                    .entity(root)
                    .insert(crate::aura_visual::OwnModelAlpha);
            }
            if spell_forces_projection(spells.as_deref(), inst.spell_id) {
                commands
                    .entity(root)
                    .insert(benilla_world::model_render::ForcedProjection);
            }
            // Parts were checked ready above, so this always attaches.
            attach_effect_visuals(
                &mut commands,
                root,
                dm,
                now,
                ground_anchor,
                // Chained to the unit: it fades and is freed with the body.
                EffectHost {
                    parent: Some(unit),
                    // The unit heads its own chain: its mount ranks under it, and what it rides is
                    // [`benilla_world::model_render::RanksUnder`]'s.
                    top: None,
                    slot,
                    detached: planted,
                    missile: false,
                    shadowless: false,
                },
                // A kit effect runs the stage's lifecycle.
                Some(inst.stage),
                &mut FxMaterials {
                    store: &mut wow_materials,
                    tint: &mut tint_reg,
                    uv: &mut uv_reg,
                    table: &mut anim_table,
                },
                &ibps,
                &mut palettes,
                None, // an attach-point kit effect opens on its model's own `Stand`
            );
            inst.root = Some(root);
            debug!(
                "spell fx: {} spawned for spell {} on {unit} ({:?})",
                inst.path, inst.spell_id, inst.class
            );
            if !inst.persistent {
                // One pass of sequence 0, from the raw sequence table: a sequence with no bone
                // keys builds no clip (the eat/drink tankard). A looping one counts as one pass;
                // the reference's loop boundary is untraced, but its tankard ends with the drink.
                let span = dm.first_seq_span.unwrap_or(FALLBACK_SPAN);
                inst.expires = Some(now + span);
            }
            if benilla_assets::trace::enabled() {
                benilla_assets::trace::line(
                    "fx",
                    &format!(
                        "kit spawn unit={unit} path={} persistent={} span={:?}",
                        inst.path,
                        inst.persistent,
                        inst.expires.map(|e| e - now)
                    ),
                );
            }
            true
        });
    }
}

/// One event key occurrence in the frame window, its ms time and walk-order tie break.
#[derive(Clone, Copy)]
pub(super) struct FiredKey {
    time_ms: i64,
    event: u32,
    order: u32,
}

/// One root's last walked anchor and window top: the scene ms anchor, its playing clip node, the
/// elapsed ms the event walk reached, and the clamped sequence's finished byte (`0x83204f`,
/// skipped at `0x8322e3`-`0x8322ea`) until the clip is re-armed.
#[derive(Clone, Copy)]
pub(super) struct FxWalk {
    scene_ms: i64,
    node: AnimationNodeIndex,
    elapsed: i64,
    finished: bool,
}

/// Which completion callback a root's frame runs (`0x8323dc` -> `0x82e790`).
#[derive(Clone, Copy)]
enum FxCallback {
    /// A State birth hands over to Hold (`0x7449c0`) or parks.
    State,
    /// A Relive stage re-arms the completed id (`0x7435a0`, `0x744920`).
    Relive,
}

/// Collect `clip`'s key occurrences in the window `(prev, elapsed]`, earliest first, with ties
/// keeping event-list order. A key sits at `offset + trunc(key ms × inverse rate)` for loop starts
/// offset stepping by the rounded period (`0x8310a6`-`0x8310d6`, `0x831255`-`0x831286`); the clamped
/// leg sets the step to 0 at `0x830ff8` when flag bit 0 is set (`0x830feb`) and walks offset 0 once
/// (`0x832358` zeroes the offset).
fn collect_keys(
    clip: &benilla_assets::AnimClip,
    period: i64,
    inv: f32,
    prev: i64,
    elapsed: i64,
    pending: &mut Vec<FiredKey>,
) {
    pending.clear();
    let mut order = 0u32;
    let start_loop = if clip.looping && prev >= 0 && period > 0 {
        (prev / period) * period
    } else {
        0
    };
    for (ei, e) in clip.events.iter().enumerate() {
        let key_ms = (f64::from(e.time) * 1000.0).round_ties_even() as i64;
        // `0x8310b5`-`0x8310cd` multiplies the integer key ms by the inverse rate at 53-bit
        // precision and truncates to whole ms.
        let scaled = (key_ms as f64 * f64::from(inv)).trunc() as i64;
        let event = ei as u32;
        if !clip.looping {
            if scaled > prev && scaled <= elapsed {
                pending.push(FiredKey {
                    time_ms: scaled,
                    event,
                    order,
                });
                order += 1;
            }
            continue;
        }
        if period <= 0 || elapsed < start_loop {
            continue;
        }
        let m_hi = ((elapsed - start_loop) / period)
            .min((elapsed - scaled - start_loop).div_euclid(period));
        let m_lo = ((prev - scaled - start_loop).div_euclid(period) + 1).max(0);
        for m in m_lo..=m_hi {
            pending.push(FiredKey {
                time_ms: start_loop + m * period + scaled,
                event,
                order,
            });
            order += 1;
        }
    }
    pending.sort_unstable_by_key(|k| (k.time_ms, k.order));
}

/// Whose keys an effect's event callback plays: its target unit, its model root and its spell.
#[derive(Clone, Copy)]
struct KeyTarget {
    unit: Entity,
    root: Entity,
    spell_id: u32,
}

/// What an effect's event callback reads and writes (`0x6f7b00`).
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct FxKeys<'w> {
    sounds: MessageWriter<'w, AnimSoundEvent>,
    wounds: MessageWriter<'w, crate::creature_anim::KeyWound>,
    spells: Option<Res<'w, crate::ui_action::Spells>>,
    visuals: Option<Res<'w, crate::creature_anim::SpellVisuals>>,
}

/// One effect's callback: a wound key flinches the target unit (`0x736640` at `0x6f7b5e`), any
/// other goes out as the effect's own sound at it.
struct EffectKeys<'a, 'w> {
    out: &'a mut FxKeys<'w>,
    target: KeyTarget,
}

impl crate::creature_anim::events::KeyOut for EffectKeys<'_, '_> {
    fn fire(&mut self, key: AnimSoundEvent) {
        let KeyTarget {
            unit,
            root,
            spell_id,
        } = self.target;
        if key.ident == *b"$HIT" {
            self.out
                .wounds
                .write(crate::creature_anim::KeyWound { entity: unit });
            return;
        }
        // The effect's flag 0x200000, off its spell's visual row (`0x7453a3`), keeps the sound put.
        let stays = crate::creature_anim::spell_visual::effect_sound_stays(
            self.out.spells.as_deref(),
            self.out.visuals.as_deref(),
            spell_id,
        );
        self.out.sounds.write(AnimSoundEvent {
            effect: Some(crate::creature_anim::EffectSound {
                root,
                follows: !stays,
            }),
            ..key
        });
    }
}

/// Deliver `keys` of `clip` to the effect's event callback (`0x6f7b00`), in the frame's authored
/// space: a sound (`0x6f7b37`) or a wound (`0x6f7b3e`) at the effect's target unit, no other key,
/// and nothing without a target (`0x6f7b2e`).
fn deliver_keys(
    clip: &benilla_assets::AnimClip,
    target: Option<KeyTarget>,
    frame: &crate::creature_anim::EventFrame<'_>,
    keys: &[FiredKey],
    out: &mut FxKeys,
) {
    let Some(target) = target else {
        return;
    };
    let out = &mut EffectKeys { out, target };
    for k in keys {
        let e = &clip.events[k.event as usize];
        if matches!(&e.ident, b"$SND" | b"$HIT") {
            crate::creature_anim::events::fire_clip_event(clip, target.unit, e, frame, out);
        }
    }
}

/// Walk one looping clip through the frame window `(prev, elapsed]`: each pass takes the earliest
/// key in `(start, elapsed]` and shrinks the window top to it (`0x8310f8`-`0x831106`), and at a loop
/// end in the window (`0x832364`-`0x83239e`) runs the completion reset: the queued keys are cleared
/// and the walk restarts from the end unless the top is the end itself (`0x82e7c8`-`0x82e7e8`,
/// `0x8323c4`-`0x8323dc`, `0x83241f`-`0x832424`). Returns the last completion's end.
#[allow(clippy::too_many_arguments)]
fn walk_looping(
    clip: &benilla_assets::AnimClip,
    period: i64,
    inv: f32,
    prev: i64,
    elapsed: i64,
    stop_at_completion: bool,
    target: Option<KeyTarget>,
    frame: &crate::creature_anim::EventFrame<'_>,
    occ: &mut Vec<FiredKey>,
    out: &mut FxKeys,
) -> Option<i64> {
    if period <= 0 {
        // A sequence whose speed-scaled duration rounds to zero walks no keys (`0x832341`-`0x832343`).
        return None;
    }
    collect_keys(clip, period, inv, prev, elapsed, occ);
    let mut idx = 0usize;
    let mut start = prev;
    let mut completed = None;
    loop {
        while idx < occ.len() && occ[idx].time_ms <= start {
            idx += 1;
        }
        let loops = if start >= 0 { start / period } else { 0 };
        // The loop end is one ms before the next loop start (`0x832384` subtracts 1).
        let end_rel = (loops + 1) * period - 1;
        let finished = end_rel > start && end_rel <= elapsed;
        if !finished && end_rel > elapsed {
            // No loop end left in this window: the rest of the frame delivers every remaining key.
            deliver_keys(clip, target, frame, &occ[idx..], out);
            break;
        }
        let has_key = idx < occ.len();
        let mut current = if has_key { occ[idx].time_ms } else { elapsed };
        let mut batch_end = idx;
        if has_key {
            while batch_end < occ.len() && occ[batch_end].time_ms == current {
                batch_end += 1;
            }
        }
        let deliver_batch = if finished && end_rel != current {
            current = end_rel;
            false
        } else {
            has_key
        };
        if deliver_batch {
            deliver_keys(clip, target, frame, &occ[idx..batch_end], out);
            idx = batch_end;
        }
        if finished {
            completed = Some(end_rel);
            if stop_at_completion {
                return completed;
            }
        }
        if !finished && !deliver_batch {
            break;
        }
        start = current;
        if start >= elapsed {
            break;
        }
    }
    completed
}

/// Walk one clamped clip through the frame window `(prev, elapsed]`: before its end the walk
/// delivers every key; once the end is at or past now (`0x83234f`-`0x83235c`) the completion reset
/// clears the queued keys unless the walk top is the end, where keys at the end fire first
/// (`0x82e7c8`-`0x82e7e8`), and the finished byte stops any re-walk (`0x83204f`, `0x8322e3`-
/// `0x8322ea`). Returns the end when it completed.
#[allow(clippy::too_many_arguments)]
fn walk_clamped(
    clip: &benilla_assets::AnimClip,
    inv: f32,
    end_rel: i64,
    prev: i64,
    elapsed: i64,
    target: Option<KeyTarget>,
    frame: &crate::creature_anim::EventFrame<'_>,
    occ: &mut Vec<FiredKey>,
    out: &mut FxKeys,
) -> Option<i64> {
    collect_keys(clip, 0, inv, prev, elapsed, occ);
    if end_rel <= elapsed {
        let walk_top = occ.first().map_or(elapsed, |k| k.time_ms);
        if end_rel == walk_top {
            let n = occ.iter().take_while(|k| k.time_ms == end_rel).count();
            deliver_keys(clip, target, frame, &occ[..n], out);
        }
        return Some(end_rel);
    }
    deliver_keys(clip, target, frame, occ, out);
    None
}

/// Fire the event keyframes each instance's clip crossed since last frame, at the host unit, so a
/// sound authored in the effect's own M2 plays. The reference walk shrinks its window top to the
/// earliest key and re-walks from it (`0x8310f8`-`0x831106`, `0x83241f`-`0x832424`), so every key
/// in the window fires once in ascending time order across records (`0x830fb0`). Every loop end or
/// clamped end in the window runs `0x82e790` (`0x8323c4`-`0x8323dc`), clearing the queued keys when
/// the end differs from the walk top and re-walking from the end, whatever the lifecycle state.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(super) fn fire_fx_anim_events(
    mut commands: Commands,
    time: Res<Time>,
    mut rng: ResMut<benilla_assets::AnimRng>,
    units: Query<(Entity, &FxAttached)>,
    players: Query<(
        &AnimationPlayer,
        Option<&FxClipStart>,
        Option<&FxAnimLife>,
        Has<FxRelive>,
    )>,
    // An attached child skipped by the parent's attachment pass (its parent outside the animate
    // list or its attachment record byte zero, `0x82e608`) fires no keys (`0x8324b0`).
    parked: Query<(), With<benilla_world::rig_anim::AnimParked>>,
    // The instance root's world frame and rig, the frame its event records are authored in: where
    // the last animate put them, or under its parent for one made since (`0x830dc0` at `0x83110b`).
    placed: benilla_world::rig_anim::KeyPlace,
    poses: Query<&benilla_world::rig_anim::RigPose>,
    fx: Option<Res<SpellFx>>,
    mut last: Local<EntityHashMap<FxWalk>>,
    mut seen: Local<Vec<Entity>>,
    mut pending: Local<Vec<FiredKey>>,
    mut out: FxKeys,
) {
    let Some(fx) = fx else { return };
    let now_ms = scene_ms(&time);
    let delta_ms = time.delta().as_millis() as i64;
    seen.clear();
    for (unit, att) in &units {
        for inst in &att.instances {
            let Some(root) = inst.root else { continue };
            let Some(anims) = fx
                .models
                .get(&inst.path)
                .and_then(|dm| dm.animations.as_ref())
            else {
                continue;
            };
            // A model with no event keys anywhere has no key walk to run, completion included.
            if anims.clips.iter().all(|c| c.events.is_empty()) {
                continue;
            }
            let Ok((player, start, life, relive)) = players.get(root) else {
                continue;
            };
            // The reference walks the sequence the bone state is playing (`0x8322f3` reads the
            // sequence word at state `+0x48`, pushed as the walk's sequence at `0x8323b8`), not
            // the file-order first clip.
            let clip = life
                .map(|l| l.armed())
                .and_then(|node| {
                    anims
                        .clips
                        .iter()
                        .find(|c| c.node == node && player.animation(node).is_some())
                })
                .or_else(|| {
                    anims
                        .clips
                        .iter()
                        .find(|c| player.animation(c.node).is_some())
                });
            let Some(clip) = clip else { continue };
            let Some(active) = player.animation(clip.node) else {
                continue;
            };
            let rate = active.speed();
            // The loop period is the rounded speed-scaled duration (`0x83233b`), the walk's
            // `period` argument at `0x8323b3`; zero skips the pass (`0x832341`-`0x832343`).
            let period = scaled_ms(clip.duration, rate);
            let (start_ms, repeats) = clip_start(
                &mut commands,
                root,
                start,
                player,
                clip,
                rate,
                now_ms,
                &mut rng,
            );
            let elapsed = now_ms - start_ms;
            seen.push(root);
            let stored = last.get(&root).copied();
            let same_anchor = stored.filter(|w| w.scene_ms == start_ms && w.node == clip.node);
            if parked.get(root).is_ok() || period == 0 {
                // Held: keep the scanner at the current phase so the next animate scans one frame.
                last.insert(
                    root,
                    FxWalk {
                        scene_ms: start_ms,
                        node: clip.node,
                        elapsed,
                        finished: same_anchor.is_some_and(|w| w.finished),
                    },
                );
                continue;
            }
            // An anchor change is a re-arm: the previous window ended at the new anchor (elapsed 0).
            let prev = match stored {
                Some(w) if w.scene_ms == start_ms && w.node == clip.node => w.elapsed,
                Some(_) => 0,
                None => elapsed - delta_ms,
            };
            if same_anchor.is_some_and(|w| w.finished) {
                // A clamped sequence's finished byte skips the bone (`0x8322e3`-`0x8322ea`).
                last.insert(
                    root,
                    FxWalk {
                        scene_ms: start_ms,
                        node: clip.node,
                        elapsed,
                        finished: true,
                    },
                );
                continue;
            }
            let target = inst.key_target(unit, root);
            // Fired at the unit, but the point composes through the root's frame, the space it is
            // authored in (`ArcaneShot_Area.m2` puts a `$SND` 30.5 yd out).
            let Some(root_world) = placed.of(root) else {
                continue;
            };
            let pose = poses.get(root).ok();
            let joints = pose.and_then(|p| placed.frame(p));
            let frame = crate::creature_anim::EventFrame {
                world: &root_world,
                rig: pose.zip(joints.as_ref()),
            };
            let callback = match life {
                Some(FxAnimLife::Birth(_)) => Some(FxCallback::State),
                Some(FxAnimLife::Settled(_)) if relive => Some(FxCallback::Relive),
                _ => None,
            };
            let hold = anims.find(ANIM_HOLD);
            let stop_at_completion = match callback {
                Some(FxCallback::State) => hold.is_some(),
                Some(FxCallback::Relive) => true,
                None => false,
            };
            let d = i64::from(period);
            let inv = inv_speed(rate);
            let completed = if clip.looping {
                walk_looping(
                    clip,
                    d,
                    inv,
                    prev,
                    elapsed,
                    stop_at_completion,
                    target,
                    &frame,
                    &mut pending,
                    &mut out,
                )
            } else {
                let end_rel = i64::from(clamped_ms(clip.duration, rate, repeats));
                walk_clamped(
                    clip,
                    inv,
                    end_rel,
                    prev,
                    elapsed,
                    target,
                    &frame,
                    &mut pending,
                    &mut out,
                )
            };
            let Some(end_rel) = completed else {
                last.insert(
                    root,
                    FxWalk {
                        scene_ms: start_ms,
                        node: clip.node,
                        elapsed,
                        finished: false,
                    },
                );
                continue;
            };
            match callback {
                Some(FxCallback::State) => {
                    if let Some(hold) = hold {
                        // The handover callback arms Hold at time 0, speed 1, scene now, so the
                        // re-walk spans (end, now] on the new start (`0x7449c0`).
                        let prev_new = end_rel - elapsed;
                        let inv1 = inv_speed(1.0);
                        if hold.looping {
                            let hold_period = i64::from(scaled_ms(hold.duration, 1.0));
                            walk_looping(
                                hold,
                                hold_period,
                                inv1,
                                prev_new,
                                0,
                                false,
                                target,
                                &frame,
                                &mut pending,
                                &mut out,
                            );
                        } else {
                            let hold_end = i64::from(clamped_ms(hold.duration, 1.0, 1));
                            walk_clamped(
                                hold,
                                inv1,
                                hold_end,
                                prev_new,
                                0,
                                target,
                                &frame,
                                &mut pending,
                                &mut out,
                            );
                        }
                        last.insert(
                            root,
                            FxWalk {
                                scene_ms: now_ms,
                                node: hold.node,
                                elapsed: 0,
                                finished: false,
                            },
                        );
                    } else {
                        // No Hold: the state callback does nothing and a clamp is finished.
                        last.insert(
                            root,
                            FxWalk {
                                scene_ms: start_ms,
                                node: clip.node,
                                elapsed,
                                finished: !clip.looping,
                            },
                        );
                    }
                }
                Some(FxCallback::Relive) => {
                    // Relive re-arms the completed id at time 0, speed 1, scene now.
                    let prev_new = end_rel - elapsed;
                    let inv1 = inv_speed(1.0);
                    if clip.looping {
                        let new_period = i64::from(scaled_ms(clip.duration, 1.0));
                        walk_looping(
                            clip,
                            new_period,
                            inv1,
                            prev_new,
                            0,
                            false,
                            target,
                            &frame,
                            &mut pending,
                            &mut out,
                        );
                    } else {
                        let new_end = i64::from(clamped_ms(clip.duration, 1.0, 1));
                        walk_clamped(
                            clip,
                            inv1,
                            new_end,
                            prev_new,
                            0,
                            target,
                            &frame,
                            &mut pending,
                            &mut out,
                        );
                    }
                    last.insert(
                        root,
                        FxWalk {
                            scene_ms: now_ms,
                            node: clip.node,
                            elapsed: 0,
                            finished: false,
                        },
                    );
                }
                None => {
                    // No sequence callback: the walk already re-walked each loop; a clamp's
                    // finished byte stops later frames.
                    last.insert(
                        root,
                        FxWalk {
                            scene_ms: start_ms,
                            node: clip.node,
                            elapsed,
                            finished: !clip.looping,
                        },
                    );
                }
            }
        }
    }
    if last.len() > seen.len() {
        let live: bevy::ecs::entity::EntityHashSet = seen.iter().copied().collect();
        last.retain(|e, _| live.contains(e));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::AssetPlugin;
    use bevy::mesh::skinning::SkinnedMeshInverseBindposes;

    /// One spawned instance of Ice Barrier's state model.
    fn instance(root: Entity, persistent: bool) -> FxInstance {
        FxInstance {
            id: 0,
            spell_id: 13033, // Ice Barrier
            persistent,
            class: FxClass::AuraState,
            stage: FxStage::State,
            tag: 0x13,
            effect: 1499, // Ice Barrier's state model
            path: "Spells\\IceShield_State.mdx".into(),
            scale: 1.0,
            attach: None,
            own_alpha: false,
            kit_id: 0,
            kit_anim: None,
            root: Some(root),
            expires: None,
            decaying: false,
            precast: None,
        }
    }

    /// A kit model carries its kit's anim for as long as it is in the unit's effect list, its `Decay`
    /// included (`0x71f591`, `0x744870`); a state kit's anim is the aura table's, read apart.
    #[test]
    fn a_live_kit_model_carries_its_kits_anim() {
        use crate::creature_anim::{AnimPlayFlags, KitAnim};
        let anim = KitAnim {
            anim_id: 6,
            play: AnimPlayFlags(AnimPlayFlags::RAW),
        };
        let root = Entity::PLACEHOLDER;
        let with = |class, decaying| FxInstance {
            class,
            decaying,
            kit_anim: Some(anim),
            ..instance(root, false)
        };
        let att = FxAttached {
            instances: vec![
                with(FxClass::Hold, false),
                with(FxClass::Hold, true),
                with(FxClass::AuraState, false),
                instance(root, false),
            ],
        };
        assert_eq!(att.kit_anims().collect::<Vec<_>>(), vec![anim, anim]);
    }

    /// An app running `attach_spell_fx`, and a unit with one spawned instance per `persistent`.
    fn standing(persistent: &[bool]) -> (App, Entity, Vec<Entity>) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<WowModelMaterial>()
            .init_asset::<benilla_assets::M2Model>()
            .init_asset::<SkinnedMeshInverseBindposes>()
            .init_resource::<SpellFx>()
            .init_resource::<FxTintAnims>()
            .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>()
            .init_resource::<crate::entities::MapLinks>()
            .init_resource::<benilla_world::rig_anim::MovedModels>()
            .add_systems(Update, attach_spell_fx);
        let roots: Vec<Entity> = persistent
            .iter()
            .map(|_| app.world_mut().spawn_empty().id())
            .collect();
        let instances = roots
            .iter()
            .zip(persistent)
            .map(|(&root, &p)| instance(root, p))
            .collect();
        let unit = app
            .world_mut()
            .spawn((
                Transform::default(),
                GlobalTransform::default(),
                FxAttached { instances },
            ))
            .id();
        (app, unit, roots)
    }

    fn instances_of(app: &App, unit: Entity) -> Vec<(bool, Option<Entity>)> {
        app.world()
            .entity(unit)
            .get::<FxAttached>()
            .unwrap()
            .instances
            .iter()
            .map(|i| (i.persistent, i.root))
            .collect()
    }

    /// A key at `t = 0` fires once, on its instance's spawn frame and at the owner's attachment,
    /// ahead of the animate: `Achievement_OnRoot.m2`'s
    /// `$SND(12891)`.
    #[test]
    fn a_key_at_zero_fires_once_on_the_spawn_frame_at_the_owner() {
        use benilla_assets::{AnimClip, ClipEvent, ModelAnimations, ModelJoint, ModelSkeleton};
        use benilla_world::rig_anim::RigPose;
        use bevy::animation::graph::AnimationNodeIndex;

        const TAG: u16 = 0xf;
        let skeleton = |at: Vec3| ModelSkeleton {
            joints: vec![ModelJoint {
                parent: -1,
                local_translation: at,
                billboard: None,
                parent_arm: None,
            }],
            head_bone: None,
            spine_bone: None,
            wheel_bones: [None; 8],
        };
        let node = AnimationNodeIndex::new(1);
        // The effect's one bone and, off it, its one key.
        let (bone, key) = (Vec3::new(0.0, 0.5, 0.0), Vec3::new(3.0, 0.0, 0.0));
        let clip = AnimClip {
            anim_id: 0,
            seq_index: 0,
            node,
            looping: false,
            duration: 1.9,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: vec![ClipEvent {
                time: 0.0,
                ident: *b"$SND",
                data: 12891,
                bone: 0,
                offset: key,
                point: bone + key,
            }]
            .into(),
            arm_nodes: None,
            upper_node: None,
            frequency: 0,
            replay: (0, 0),
            poses_bones: true,
        };
        let (mut app, unit, _) = standing(&[]);
        app.add_message::<AnimSoundEvent>()
            .add_message::<crate::creature_anim::KeyWound>()
            .init_resource::<benilla_assets::AnimRng>()
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(33),
            ))
            .add_systems(Update, fire_fx_anim_events.after(attach_spell_fx));
        // The clock's first update has no delta, and the spawn frame's window is one delta long.
        app.update();
        let pending = FxInstance {
            root: None,
            tag: TAG,
            ..instance(Entity::PLACEHOLDER, false)
        };
        app.world_mut().resource_mut::<SpellFx>().models.insert(
            pending.path.clone(),
            DisplayModel {
                parts: Some(Vec::new()),
                skeleton: skeleton(bone),
                animations: Some(ModelAnimations {
                    graph: Handle::default(),
                    clips: vec![clip],
                    hand_close: [None, None],
                    playable_animation_lookup: Vec::new(),
                    animation_lookup: Vec::new(),
                    global_bones: Vec::new(),
                    first_seq: None,
                    pose: std::sync::Arc::default(),
                }),
                ..crate::entities::display::empty_shell()
            },
        );
        // The owner stands turned and far from the world's origin, its attachment on a raised bone.
        let place = Transform::from_xyz(-588.5, 660.9, -5808.0)
            .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
        let (joint, point) = (Vec3::new(0.0, 1.5, 0.0), Vec3::new(0.0, 0.0, 0.25));
        app.world_mut().entity_mut(unit).insert((
            place,
            GlobalTransform::from(place),
            RigPose::new(unit, &skeleton(joint)),
            BoneAttach {
                points: HashMap::from([(TAG, (0u16, point))]),
                markers: HashMap::new(),
            },
            crate::entities::VisualAttached,
            FxAttached {
                instances: vec![pending],
            },
        ));
        let fired = |app: &mut App| -> Vec<Vec3> {
            app.update();
            app.world_mut()
                .resource_mut::<Messages<AnimSoundEvent>>()
                .drain()
                .map(|e| {
                    assert_eq!((e.entity, e.data), (unit, 12891));
                    e.pos.expect("a fired key carries its point")
                })
                .collect()
        };

        let first = fired(&mut app);
        let want = place.transform_point(joint + point + bone + key);
        assert_eq!(first.len(), 1, "it fires on the spawn frame");
        assert!(
            first[0].distance(want) < 1e-2,
            "fired at {}, want {want}",
            first[0]
        );
        assert!(fired(&mut app).is_empty(), "and only once");
    }

    /// A key at its sequence's start falls before the effect's first animate, which poses it for the
    /// key (`0x830dc0` at `0x83110b`): its bone stands where the sequence starts, not at bind.
    #[test]
    fn an_effect_keyed_at_its_start_is_posed_as_it_is_made() {
        let mut model = crate::entities::map_model_tests::keyed_model(&[*b"$SND"]);
        let anims = model.animations.as_mut().unwrap();
        let mut events = anims.clips[0].events.to_vec();
        events[0].time = 0.0;
        anims.clips[0].events = events.into();
        let lifted = Vec3::Y * 4.0;
        let mut source = benilla_assets::PoseSource::default();
        let mut bones = benilla_assets::PoseClip::default();
        bones.push(benilla_assets::PoseBone {
            bone: 0,
            translation: benilla_assets::PoseTrack::new(&[(0.0, lifted), (1.0, Vec3::ZERO)]),
            rotation: benilla_assets::PoseTrack::default(),
            scale: benilla_assets::PoseTrack::default(),
        });
        source.clips.push(bones);
        source.set_node(anims.clips[0].node, 0, 0);
        anims.pose = std::sync::Arc::new(source);
        let mut world = World::new();
        let root = world.spawn_empty().id();
        let (pose, armed) = arm_effect_rig(
            &mut world.commands(),
            root,
            &model,
            None,
            Some(FxStage::OneShot),
        );
        assert!(armed);
        let at = pose
            .unwrap()
            .posed_point(&GlobalTransform::IDENTITY, 0, Vec3::ZERO);
        assert_eq!(at, Some(lifted));
    }

    /// An effect's event callback (`0x6f7b00`) plays a sound and a wound at the effect's target
    /// unit and no `$DSL`. A kit's world effect and the loot sparkle have no target (`0x6f7b2e`)
    /// and the held missile model has no callback (`0x722950`), so their keys play nowhere. The
    /// world effect alone is a map entity of its own, tail-linked (`0x6f9926`).
    #[test]
    fn an_attached_effects_keys_play_at_its_unit_and_a_targetless_ones_nowhere() {
        use crate::creature_anim::KeyWound;
        use crate::entities::map_model_tests::keyed_model;
        use benilla_world::scene_list::MapLinkOrder;
        let held = PrecastKey {
            cast_count: 0,
            seq: 0,
            handed: false,
        };
        for (tag, spell_id, precast, plays) in [
            (benilla_formats::WORLD_EFFECT_TAG, 13033, None, false),
            (0x13, LOOT_SPARKLE_KEY, None, false),
            (0x13, 13033, Some(held), false),
            (0x13, 13033, None, true),
        ] {
            let case = format!("tag {tag:#x} spell {spell_id} {precast:?}");
            let (mut app, unit, _) = standing(&[]);
            app.add_message::<AnimSoundEvent>()
                .add_message::<KeyWound>()
                .init_resource::<benilla_assets::AnimRng>()
                .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                    std::time::Duration::from_millis(100),
                ))
                .add_systems(Update, fire_fx_anim_events.after(attach_spell_fx));
            let effect = FxInstance {
                root: None,
                tag,
                spell_id,
                precast,
                ..instance(Entity::PLACEHOLDER, true)
            };
            app.world_mut().resource_mut::<SpellFx>().models.insert(
                effect.path.clone(),
                keyed_model(&[*b"$SND", *b"$DSL", *b"$HIT"]),
            );
            let body = keyed_model(&[]).skeleton;
            app.world_mut().entity_mut(unit).insert((
                benilla_world::rig_anim::RigPose::new(unit, &body),
                BoneAttach {
                    points: HashMap::from([(0x13, (0u16, Vec3::ZERO))]),
                    markers: HashMap::new(),
                },
                crate::entities::VisualAttached,
                FxAttached {
                    instances: vec![effect],
                },
            ));
            let (mut keys, mut wounds) = (Vec::new(), Vec::new());
            for _ in 0..9 {
                app.update();
                let world = app.world_mut();
                let mut sent = world.resource_mut::<Messages<AnimSoundEvent>>();
                keys.extend(sent.drain().map(|e| (e.entity, e.ident)));
                let mut sent = world.resource_mut::<Messages<KeyWound>>();
                wounds.extend(sent.drain().map(|w| w.entity));
            }
            let n = usize::from(plays);
            assert_eq!(keys, [(unit, *b"$SND")][..n], "{case}");
            assert_eq!(wounds, [unit][..n], "{case}");
            let root = instances_of(&app, unit)[0].1.expect("it spawned");
            let link = app.world().get::<MapLinkOrder>(root).map(|o| o.0);
            let planted = tag == benilla_formats::WORLD_EFFECT_TAG;
            assert_eq!(link, planted.then_some(1), "{case}");
        }
    }

    /// An attached effect's sound names its own model, whose handle it takes (`0x6f7c05`), and
    /// follows the unit unless the spell's first visual row has flag 0x10 (`0x7453a3`,
    /// `0x6f7c13`).
    #[test]
    fn an_attached_effects_sound_follows_unless_its_visual_keeps_it_put() {
        use crate::creature_anim::{EffectSound, KeyWound, SpellVisuals};
        use crate::entities::map_model_tests::keyed_model;
        const PUT: u32 = 7;
        let visuals = [(1, 0x10), (2, 0xef)].map(|(id, flags)| {
            let row = benilla_formats::VisualStages {
                flags,
                ..Default::default()
            };
            (id, row)
        });
        let spells = [(PUT, 1), (13033, 2)].map(|(id, visual)| {
            let spell = benilla_formats::SpellDisplay {
                visual,
                ..Default::default()
            };
            (id, spell)
        });
        let (mut app, unit, _) = standing(&[]);
        app.add_message::<AnimSoundEvent>()
            .add_message::<KeyWound>()
            .init_resource::<benilla_assets::AnimRng>()
            .insert_resource(crate::ui_action::Spells {
                catalog: benilla_formats::SpellCatalog::from_displays(spells.into()),
                ..crate::ui_action::Spells::empty_for_tests()
            })
            .insert_resource(SpellVisuals(
                benilla_formats::SpellVisualCatalog::from_tables(visuals.into(), HashMap::new()),
            ))
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(100),
            ))
            .add_systems(Update, fire_fx_anim_events.after(attach_spell_fx));
        // A spell with no row at all follows too.
        let instances: Vec<_> = [PUT, 13033, 0]
            .map(|spell_id| FxInstance {
                spell_id,
                root: None,
                ..instance(Entity::PLACEHOLDER, true)
            })
            .into();
        app.world_mut()
            .resource_mut::<SpellFx>()
            .models
            .insert(instances[0].path.clone(), keyed_model(&[*b"$SND"]));
        app.world_mut()
            .entity_mut(unit)
            .insert((crate::entities::VisualAttached, FxAttached { instances }));
        let mut fired = Vec::new();
        for _ in 0..9 {
            app.update();
            let mut sent = app.world_mut().resource_mut::<Messages<AnimSoundEvent>>();
            fired.extend(sent.drain().map(|e| (e.entity, e.effect)));
        }
        let roots = instances_of(&app, unit);
        let want = [false, true, true].iter().zip(roots).map(|(&follows, r)| {
            let root = r.1.expect("it spawned");
            (unit, Some(EffectSound { root, follows }))
        });
        assert_eq!(fired, want.collect::<Vec<_>>());
    }

    /// A one-pass model on a unit ends as one at a point does (`0x744870`): with its pass, or with
    /// one pass of `Decay` after it.
    #[test]
    fn a_one_pass_model_on_a_unit_ends_with_its_pass_or_with_one_decay() {
        const PATH: &str = "Spells\\Impact.m2";
        for (anims, want) in [
            (
                lifecycle_tests::test_anims(&[lifecycle_tests::clip(0, 0, false)]),
                (4, false),
            ),
            (lifecycle::decaying_anims(), (8, true)),
        ] {
            let (mut app, unit, _) = standing(&[]);
            app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(250),
            ));
            app.world_mut().resource_mut::<SpellFx>().models.insert(
                PATH.into(),
                DisplayModel {
                    parts: Some(Vec::new()),
                    first_seq_span: Some(1.0),
                    animations: Some(anims),
                    ..crate::entities::display::empty_shell()
                },
            );
            app.world_mut().entity_mut(unit).insert(FxAttached {
                instances: vec![FxInstance {
                    stage: FxStage::OneShot,
                    tag: benilla_formats::WORLD_EFFECT_TAG,
                    path: PATH.into(),
                    root: None,
                    ..instance(Entity::PLACEHOLDER, false)
                }],
            });
            app.update();
            let root = instances_of(&app, unit)[0].1.expect("it spawned");
            let (mut steps, mut decayed) = (0, false);
            while !instances_of(&app, unit).is_empty() {
                app.update();
                steps += 1;
                assert!(steps < 40, "it never ends");
                decayed |= app.world().get::<FxDecay>(root).is_some();
            }
            assert_eq!((steps, decayed), want);
            assert!(app.world().get_entity(root).is_err(), "its model goes too");
        }
    }

    /// The reference's rebuild drains every effect node and re-creates what persists.
    #[test]
    fn a_persistent_instance_whose_root_died_as_collateral_is_re_armed() {
        let (mut app, unit, roots) = standing(&[true, false]);
        // A display swap despawns the unit's whole visual.
        for root in roots {
            app.world_mut().entity_mut(root).despawn();
        }
        app.update();
        assert_eq!(
            instances_of(&app, unit),
            vec![(true, None)],
            "the aura's instance re-arms for the spawn pass; the one-shot drains",
        );
    }

    /// With the new body still loading, a re-armed instance waits rather than spawn at the root.
    #[test]
    fn a_re_armed_instance_waits_for_the_body_before_it_spawns() {
        let (mut app, unit, roots) = standing(&[true]);
        app.world_mut().entity_mut(roots[0]).despawn();
        app.world_mut().resource_mut::<SpellFx>().models.insert(
            "Spells\\IceShield_State.mdx".into(),
            DisplayModel {
                parts: Some(Vec::new()),
                ..crate::entities::display::empty_shell()
            },
        );
        app.update();
        app.update();
        assert_eq!(
            instances_of(&app, unit),
            vec![(true, None)],
            "no body yet: the instance holds, it does not spawn at the root"
        );
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::entities::VisualAttached);
        app.update();
        assert!(
            matches!(instances_of(&app, unit)[..], [(true, Some(_))]),
            "the body is built: the instance spawns"
        );
    }

    /// A decaying instance was already ending, so the drain takes it too.
    #[test]
    fn a_decaying_instance_whose_root_died_as_collateral_is_dropped() {
        let (mut app, unit, roots) = standing(&[true]);
        app.world_mut()
            .entity_mut(unit)
            .get_mut::<FxAttached>()
            .unwrap()
            .instances[0]
            .decaying = true;
        app.world_mut().entity_mut(roots[0]).despawn();
        app.update();
        assert_eq!(instances_of(&app, unit), vec![]);
    }

    #[test]
    fn a_live_root_is_never_disturbed() {
        let (mut app, unit, roots) = standing(&[true]);
        app.update();
        assert_eq!(instances_of(&app, unit), vec![(true, Some(roots[0]))]);
    }

    // ---- the same-slot replace ----

    /// The blood spurt's record and the two flank tags.
    const SPURT: u32 = 63;
    const FRONT: u16 = 0xf;
    const BACK: u16 = 0x10;

    /// An app running `resolve_spell_fx` alone, plus one bare unit.
    fn resolving() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<WowModelMaterial>()
            .init_asset::<benilla_assets::M2Model>()
            .init_resource::<SpellFx>()
            .add_message::<SpellKitFx>()
            .add_message::<UnitEffectClear>()
            .add_message::<KitEffectClear>()
            .add_systems(Update, resolve_spell_fx);
        let unit = app.world_mut().spawn_empty().id();
        (app, unit)
    }

    /// One self-terminating `Begin` carrying one slot.
    fn begin(entity: Entity, effect: u32, tag: u16, path: &str) -> SpellKitFx {
        SpellKitFx::Begin {
            entity,
            spell_id: 0,
            persistent: false,
            class: FxClass::Hold,
            stage: FxStage::OneShot,
            effects: vec![FxSlot {
                tag,
                effect,
                path: path.into(),
                scale: 1.0,
                attach: None,
                own_alpha: false,
                kit_id: 0,
                kit_anim: None,
            }],
        }
    }

    fn send(app: &mut App, msg: SpellKitFx) {
        app.world_mut()
            .resource_mut::<Messages<SpellKitFx>>()
            .write(msg);
        app.update();
    }

    fn slots_of(app: &App, unit: Entity) -> Vec<(u32, u16)> {
        app.world()
            .entity(unit)
            .get::<FxAttached>()
            .map(|a| a.instances.iter().map(|i| (i.effect, i.tag)).collect())
            .unwrap_or_default()
    }

    /// A kit clear ends the kit's model at once, whether its own spell's reap comes in the same frame,
    /// came before and left it playing its `Decay`, or never comes (`0x743250`, `0x744ca0`).
    #[test]
    fn a_kit_clear_ends_a_decaying_model_too() {
        const PATH: &str = "decay.m2";
        const KIT: u32 = 9;
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Reap {
            None,
            SameFrame,
            Before,
        }
        for reap in [Reap::None, Reap::SameFrame, Reap::Before] {
            let (mut app, unit) = resolving();
            app.world_mut().resource_mut::<SpellFx>().models.insert(
                PATH.into(),
                DisplayModel {
                    animations: Some(lifecycle::decaying_anims()),
                    ..crate::entities::display::empty_shell()
                },
            );
            let mut play = begin(unit, 5, 1, PATH);
            let SpellKitFx::Begin {
                persistent,
                effects,
                ..
            } = &mut play
            else {
                unreachable!()
            };
            *persistent = true;
            effects[0].kit_id = KIT;
            send(&mut app, play);
            let root = app.world_mut().spawn_empty().id();
            app.world_mut()
                .get_mut::<FxAttached>(unit)
                .unwrap()
                .instances[0]
                .root = Some(root);
            if reap != Reap::None {
                app.world_mut().write_message(SpellKitFx::Reap {
                    entity: unit,
                    spell_id: 0,
                    class: FxClass::Hold,
                });
            }
            if reap == Reap::Before {
                app.update();
                let decaying = &app.world().get::<FxAttached>(unit).unwrap().instances;
                assert!(matches!(&decaying[..], [i] if i.decaying), "it decays");
            }
            app.world_mut().write_message(KitEffectClear {
                entity: unit,
                kit_id: KIT,
                spell_id: None,
                fade: None,
            });
            app.update();
            let left = &app.world().get::<FxAttached>(unit).unwrap().instances;
            assert!(left.is_empty(), "{reap:?}");
            assert!(app.world().get_entity(root).is_err(), "{reap:?}");
        }
    }

    /// A second clear of the spell plays a model's `Decay` from its start again (`0x743298`).
    #[test]
    fn a_second_spell_clear_replays_the_decay() {
        const PATH: &str = "decay.m2";
        let (mut app, unit) = resolving();
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(250),
        ));
        app.world_mut().resource_mut::<SpellFx>().models.insert(
            PATH.into(),
            DisplayModel {
                animations: Some(lifecycle::decaying_anims()),
                ..crate::entities::display::empty_shell()
            },
        );
        let mut play = begin(unit, 5, 1, PATH);
        if let SpellKitFx::Begin {
            persistent, class, ..
        } = &mut play
        {
            (*persistent, *class) = (true, FxClass::AuraState);
        }
        send(&mut app, play);
        let root = app.world_mut().spawn_empty().id();
        let list = |app: &mut App| -> Vec<Option<f32>> {
            let att = app.world().get::<FxAttached>(unit).unwrap();
            att.instances.iter().map(|i| i.expires).collect()
        };
        app.world_mut()
            .get_mut::<FxAttached>(unit)
            .unwrap()
            .instances[0]
            .root = Some(root);
        let clear = || SpellKitFx::Reap {
            entity: unit,
            spell_id: 0,
            class: FxClass::AuraState,
        };
        for _ in 0..2 {
            // As the animator leaves a decaying root.
            app.world_mut()
                .entity_mut(root)
                .remove::<lifecycle::FxAnimLife>();
            send(&mut app, clear());
            let now = app.world().resource::<Time>().elapsed_secs();
            assert_eq!(list(&mut app), [Some(now + 1.0)]);
        }
        let root = app.world().entity(root);
        assert!(root.contains::<FxDecay>() && root.contains::<lifecycle::FxAnimLife>());
    }

    /// A kit's clear on the old channel object takes that kit's models there, no other kit's and none
    /// on the new object (`0x744ca0`).
    #[test]
    fn channel_object_change_drops_the_old_targets_model_in_one_update() {
        let (mut app, old) = resolving();
        let new = app.world_mut().spawn_empty().id();
        for entity in [old, new] {
            for id in [5, 7] {
                let mut play = begin(entity, id, 1, "test.m2");
                let SpellKitFx::Begin { effects, .. } = &mut play else {
                    unreachable!()
                };
                effects[0].kit_id = 100 + id;
                app.world_mut().write_message(play);
            }
        }
        app.update();
        let root = app.world_mut().spawn_empty().id();
        app.world_mut()
            .get_mut::<FxAttached>(old)
            .unwrap()
            .instances[0]
            .root = Some(root);
        app.world_mut().write_message(KitEffectClear {
            entity: old,
            kit_id: 105,
            spell_id: None,
            fade: None,
        });
        app.update();
        assert_eq!(slots_of(&app, old), [(7, 1)]);
        assert!(app.world().get_entity(root).is_err());
        assert_eq!(slots_of(&app, new), [(5, 1), (7, 1)]);
    }

    /// A second play of the same record at the same tag destroys the first.
    #[test]
    fn a_replay_of_the_same_record_at_the_same_tag_replaces_rather_than_stacks() {
        let (mut app, unit) = resolving();
        send(&mut app, begin(unit, SPURT, FRONT, "Particles\\Spurt.mdx"));
        // The first instance has been attached: give it the root the spawn pass would.
        let root = app.world_mut().spawn_empty().id();
        app.world_mut()
            .entity_mut(unit)
            .get_mut::<FxAttached>()
            .unwrap()
            .instances[0]
            .root = Some(root);

        send(&mut app, begin(unit, SPURT, FRONT, "Particles\\Spurt.mdx"));
        assert_eq!(
            slots_of(&app, unit),
            vec![(SPURT, FRONT)],
            "one instance, not two"
        );
        assert!(
            app.world().get_entity(root).is_err(),
            "the replaced node is DESTROYED the same frame, not left to decay",
        );
    }

    /// A unit with a built body that has `tags`, for the hold's start gate.
    fn bodied(app: &mut App, tags: &[u16], built: bool) -> Entity {
        let mut e = app.world_mut().spawn(BoneAttach {
            points: tags.iter().map(|&t| (t, (0u16, Vec3::ZERO))).collect(),
            markers: HashMap::new(),
        });
        if built {
            e.insert(crate::entities::VisualAttached);
        }
        e.id()
    }

    fn held_slot(effect: u32) -> FxSlot {
        FxSlot {
            tag: 0x15,
            effect,
            path: "Spells\\Frostbolt.mdx".into(),
            scale: 1.0,
            attach: None,
            own_alpha: false,
            kit_id: 0,
            kit_anim: None,
        }
    }

    fn hold(entity: Entity, spell_id: u32, seq: u64, slot: Option<FxSlot>) -> SpellKitFx {
        SpellKitFx::Hold {
            entity,
            spell_id,
            cast_count: 3,
            seq,
            slot,
        }
    }

    /// A held missile model: a new hold of any spell drops the last at once, with no decay, and a
    /// hold whose own gate fails still drops it (`0x722950`).
    #[test]
    fn a_new_precast_hold_drops_the_last_even_when_its_own_gate_fails() {
        let (mut app, _) = resolving();
        let unit = bodied(&mut app, &[0x15], true);
        let seat = |app: &mut App| {
            let root = app.world_mut().spawn_empty().id();
            app.world_mut()
                .entity_mut(unit)
                .get_mut::<FxAttached>()
                .unwrap()
                .instances[0]
                .root = Some(root);
            root
        };
        send(&mut app, hold(unit, 47937, 1, Some(held_slot(3839))));
        let first = seat(&mut app);
        send(&mut app, hold(unit, 47801, 2, Some(held_slot(4016))));
        assert_eq!(
            slots_of(&app, unit),
            vec![(4016, 0x15)],
            "one hold per unit"
        );
        assert!(app.world().get_entity(first).is_err(), "dropped at once");
        let second = seat(&mut app);
        send(&mut app, hold(unit, 47937, 3, None));
        assert!(
            slots_of(&app, unit).is_empty(),
            "a hold whose gate fails still drops the last"
        );
        assert!(app.world().get_entity(second).is_err());
    }

    /// The hold's start gate: a loaded body with the slot's own attachment, no cascade
    /// (`0x7229da`, `0x7229ee`); the held model itself may still be loading.
    #[test]
    fn a_precast_hold_needs_a_built_body_with_its_attachment_at_start() {
        let (mut app, _) = resolving();
        let held = |app: &App, e: Entity| {
            app.world()
                .get::<FxAttached>(e)
                .is_some_and(FxAttached::holds_precast)
        };
        let ready = bodied(&mut app, &[0x15], true);
        let lacking = bodied(&mut app, &[0xf, 0x13], true);
        let unbuilt = bodied(&mut app, &[0x15], false);
        for unit in [ready, lacking, unbuilt] {
            send(&mut app, hold(unit, 1, 1, Some(held_slot(3839))));
        }
        assert!(held(&app, ready), "held, its model still loading");
        assert!(!held(&app, lacking), "no fall back to another attachment");
        assert!(!held(&app, unbuilt), "no body, no hold");
    }

    /// The hold's key: a missile made after it takes it once, a release stamped before it leaves
    /// it, and the end-cast clear matches its cast count (`0x73304d`, `0x71bff0`).
    #[test]
    fn a_held_model_is_taken_once_and_dropped_by_stamp_and_count() {
        let mut att = FxAttached::default();
        att.instances.push(FxInstance {
            precast: Some(PrecastKey {
                cast_count: 3,
                seq: 5,
                handed: false,
            }),
            ..instance(Entity::PLACEHOLDER, true)
        });
        assert!(!att.takes_precast(4), "a missile made before the hold");
        assert!(att.takes_precast(6));
        att.hand_precast();
        assert!(!att.takes_precast(7), "taken once");
        assert_eq!(att.handed_precast_root(), Some(Entity::PLACEHOLDER));
        assert_eq!(att.release_precast(PrecastDrop::UpTo(4)), None);
        assert_eq!(att.release_precast(PrecastDrop::Cast(9, 2)), None);
        assert!(att.holds_precast());
        assert_eq!(
            att.release_precast(PrecastDrop::Cast(9, 3)),
            Some(Entity::PLACEHOLDER)
        );
        assert!(!att.holds_precast());
    }

    /// A built body that lost the attachment drops the hold rather than cascade (`0x7229ee`).
    #[test]
    fn a_rebuilt_body_without_the_attachment_drops_the_hold() {
        let (mut app, unit, _) = standing(&[]);
        let held = |app: &App, e: Entity| {
            app.world()
                .entity(e)
                .get::<FxAttached>()
                .is_some_and(FxAttached::holds_precast)
        };
        let bones = |tag: u16| BoneAttach {
            points: HashMap::from([(tag, (0u16, Vec3::ZERO))]),
            markers: HashMap::new(),
        };
        app.world_mut().entity_mut(unit).insert((
            FxAttached::holding_for_tests(1, None),
            bones(0x16),
            crate::entities::VisualAttached,
        ));
        let lacking = app
            .world_mut()
            .spawn((
                GlobalTransform::default(),
                FxAttached::holding_for_tests(1, None),
                bones(0xf),
                crate::entities::VisualAttached,
            ))
            .id();
        let rebuilding = app
            .world_mut()
            .spawn((
                GlobalTransform::default(),
                FxAttached::holding_for_tests(1, None),
                bones(0xf),
            ))
            .id();
        app.update();
        assert!(held(&app, unit), "kept, waiting on its model");
        assert!(!held(&app, lacking), "no fall back to another attachment");
        assert!(held(&app, rebuilding), "waits for the body like any effect");
    }

    /// Execute's cast kit hangs one record on both hands (`0x15` and `0x16`), and both survive.
    #[test]
    fn the_same_record_at_a_different_tag_coexists() {
        let (mut app, unit) = resolving();
        send(&mut app, begin(unit, SPURT, FRONT, "Particles\\Spurt.mdx"));
        send(&mut app, begin(unit, SPURT, BACK, "Particles\\Spurt.mdx"));
        assert_eq!(slots_of(&app, unit), vec![(SPURT, FRONT), (SPURT, BACK)]);
    }

    /// The key is the record, not the model path: two rows may name one `.mdx`.
    #[test]
    fn a_different_record_at_the_same_tag_coexists() {
        let (mut app, unit) = resolving();
        send(&mut app, begin(unit, SPURT, FRONT, "Particles\\Spurt.mdx"));
        send(
            &mut app,
            begin(unit, SPURT + 1, FRONT, "Particles\\Spurt.mdx"),
        );
        assert_eq!(
            slots_of(&app, unit),
            vec![(SPURT, FRONT), (SPURT + 1, FRONT)]
        );
    }

    /// The walk reads no state (`0x6f8a80`-`0x6f8ac8`): a one-pass model in its `Decay` gives way
    /// too, so a stream of hits stacks none.
    #[test]
    fn a_replay_replaces_a_one_pass_model_in_its_decay() {
        let (mut app, unit) = resolving();
        send(&mut app, begin(unit, SPURT, FRONT, "Particles\\Spurt.mdx"));
        app.world_mut()
            .get_mut::<FxAttached>(unit)
            .expect("it plays")
            .instances[0]
            .decaying = true;
        send(&mut app, begin(unit, SPURT, FRONT, "Particles\\Spurt.mdx"));
        assert_eq!(slots_of(&app, unit), vec![(SPURT, FRONT)]);
    }

    /// The replace wants the kit, unless the old model has none, and a named spell (`0x6f8a96`-`0x6f8ab9`).
    #[test]
    fn the_replace_matches_the_kit_and_the_spell() {
        let slot = |spell, kit| {
            let mut play = begin(Entity::PLACEHOLDER, SPURT, FRONT, "a.m2");
            if let SpellKitFx::Begin {
                spell_id, effects, ..
            } = &mut play
            {
                (*spell_id, effects[0].kit_id) = (spell, kit);
            }
            play
        };
        for (first, second, left) in [
            ((1, 5), (1, 5), 1),
            ((1, 5), (2, 5), 2),
            ((1, 5), (1, 6), 2),
            ((1, 5), (0, 5), 1),
            ((1, 5), (0, 0), 2),
            ((0, 0), (0, 5), 1),
            ((0, 0), (1, 5), 2),
        ] {
            let (mut app, unit) = resolving();
            for (spell, kit) in [first, second] {
                let mut play = slot(spell, kit);
                if let SpellKitFx::Begin { entity, .. } = &mut play {
                    *entity = unit;
                }
                send(&mut app, play);
            }
            assert_eq!(slots_of(&app, unit).len(), left, "{first:?} {second:?}");
        }
        let (mut app, _) = resolving();
        let unit = bodied(&mut app, &[0x15], true);
        send(&mut app, hold(unit, 1, 1, Some(held_slot(3839))));
        send(&mut app, begin(unit, 3839, 0x15, "Spells\\Frostbolt.mdx"));
        assert_eq!(slots_of(&app, unit).len(), 2, "the held model stays");
    }

    /// A held play replaces its last model, decaying or not (`0x6f8ac3`), and no world plant.
    #[test]
    fn a_held_replay_replaces_its_model_and_clears_nothing() {
        let world = benilla_formats::WORLD_EFFECT_TAG;
        for decaying in [false, true] {
            let (mut app, unit) = resolving();
            let held = |tag| {
                let mut play = begin(unit, SPURT, tag, "a.m2");
                if let SpellKitFx::Begin { persistent, .. } = &mut play {
                    *persistent = true;
                }
                play
            };
            send(&mut app, held(world));
            send(&mut app, held(FRONT));
            let mut att = app.world_mut().get_mut::<FxAttached>(unit).unwrap();
            att.instances[1].decaying = decaying;
            let old = att.instances[1].id;
            send(&mut app, held(FRONT));
            assert_eq!(slots_of(&app, unit), [(SPURT, world), (SPURT, FRONT)]);
            assert!(!app.world().get::<FxAttached>(unit).unwrap().has(old));
        }
    }

    /// The walk skips tag -1: a second Thunder Clap ring does not eat the first.
    #[test]
    fn the_world_plant_slot_is_excluded_from_the_replace() {
        let (mut app, unit) = resolving();
        let tag = benilla_formats::WORLD_EFFECT_TAG;
        send(&mut app, begin(unit, SPURT, tag, "Spells\\Ring.mdx"));
        send(&mut app, begin(unit, SPURT, tag, "Spells\\Ring.mdx"));
        assert_eq!(slots_of(&app, unit), vec![(SPURT, tag), (SPURT, tag)]);
    }

    /// An effect's solid batch with loops of its own alpha carries its blend twin and depth prime,
    /// and one at full alpha, or its own twin already, carries none. In a model frame's copy every
    /// solid batch carries its twin, since the frame's alpha blends every batch of the copy while it
    /// is partial (`0x821f52`-`0x821f68`, the frame's alpha reaching all the copy carries,
    /// `0x82e1d6`-`0x82e2c1`): one at full alpha of its own too.
    #[test]
    fn an_effects_solid_batch_with_its_own_alpha_carries_a_blend_twin() {
        use benilla_world::model_fade::AlphaTwin;
        use bevy::ecs::system::RunSystemOnce;
        let steady: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("c0000000-0000-4000-8000-0000000000c1");
        let blend: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("b0000000-0000-4000-8000-0000000000c2");
        let prime: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("d0000000-0000-4000-8000-0000000000c3");
        let alpha = benilla_formats::AlphaAnim::new(vec![benilla_formats::AlphaSeq {
            color: Some(benilla_formats::ScalarAnim {
                period: 0.0,
                step: true,
                wrap: true,
                gseq: false,
                keys: vec![(0.0, 0.5)],
            }),
            weight: None,
        }])
        .map(std::sync::Arc::new);
        let part = |alpha_anim: Option<std::sync::Arc<benilla_formats::AlphaAnim>>,
                    twin: &Handle<WowModelMaterial>| {
            let mut p = crate::entities::display_mirror_tests::part(None);
            p.material = steady.clone();
            p.fade_blend = Some(twin.clone());
            p.zfill = Some(prime.clone());
            p.alpha_anim = alpha_anim;
            p
        };
        let mut dm = crate::entities::display::empty_shell();
        dm.parts = Some(vec![
            part(alpha.clone(), &blend),
            part(None, &blend),
            part(alpha, &steady),
        ]);
        let dm = std::sync::Arc::new(dm);

        let twins_in = |frame: Option<bevy::camera::visibility::RenderLayers>| {
            let dm = dm.clone();
            let mut world = World::new();
            world.init_resource::<Assets<WowModelMaterial>>();
            world.init_resource::<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>();
            world.init_resource::<FxTintAnims>();
            world.init_resource::<benilla_world::doodad_anim::UvAnimMaterials>();
            world.init_resource::<benilla_world::mat_anim_table::MatAnimTable>();
            world.init_resource::<benilla_world::rig_palette::RigPalettes>();
            let root = world.spawn(Transform::default()).id();
            world
                .run_system_once(
                    move |mut commands: Commands,
                          mut store: ResMut<Assets<WowModelMaterial>>,
                          mut tint: ResMut<FxTintAnims>,
                          mut uv: ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
                          mut table: ResMut<benilla_world::mat_anim_table::MatAnimTable>,
                          ibps: Res<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
                          mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>| {
                        let scene = match &frame {
                            Some(layer) => super::super::frame_scene::SceneOf::Frame(layer, true),
                            None => super::super::frame_scene::SceneOf::World,
                        };
                        assert!(attach_effect_visuals_in(
                            scene,
                            &mut commands,
                            root,
                            &dm,
                            0.0,
                            false,
                            EffectHost::default(),
                            None,
                            &mut FxMaterials {
                                store: &mut store,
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
                .expect("the attach runs");
            world
                .get::<Children>(root)
                .expect("three parts")
                .iter()
                .map(|c| {
                    world
                        .get::<AlphaTwin>(c)
                        .map(|t| (t.steady.clone(), t.blend.clone(), t.zfill.clone()))
                })
                .collect::<Vec<_>>()
        };
        let own = Some((steady.clone(), blend.clone(), Some(prime.clone())));
        assert_eq!(twins_in(None), [own.clone(), None, None], "the world's");
        assert_eq!(
            twins_in(Some(bevy::camera::visibility::RenderLayers::layer(9))),
            [own.clone(), own, None],
            "a frame's: the batch at full alpha of its own too"
        );
    }

    /// Whatever plays an effect, its alpha, its colour and its emitters follow the sequence its
    /// player is on: the opening one, then the `Decay` that fades it out (`0x744870`). `Blizzard_Spawn.m2`'s
    /// ground glow does so, played at a point.
    #[test]
    fn every_effects_alpha_colour_and_emitters_follow_its_decay() {
        use benilla_world::doodad_anim::{sample_mat_anim, MatAnim};
        use benilla_world::particles::ParticleEmitter;
        use bevy::ecs::system::RunSystemOnce;
        const INFLIGHT: u16 = 144;
        // The sampler runs in parallel, on a pool that an app would set up.
        bevy::tasks::ComputeTaskPool::get_or_init(Default::default);
        let loops = |keys: Vec<(f32, f32)>| benilla_formats::AlphaSeq {
            color: None,
            weight: Some(benilla_formats::ScalarAnim {
                period: 1.0,
                step: false,
                wrap: false,
                gseq: false,
                keys,
            }),
        };
        // `Stand` full, `Decay` fading out over its second, `InFlight` at a half.
        let alpha = benilla_formats::AlphaAnim::new(vec![
            loops(vec![(0.0, 1.0)]),
            loops(vec![(0.0, 1.0), (1.0, 0.0)]),
            loops(vec![(0.0, 0.5)]),
        ])
        .map(std::sync::Arc::new);
        // `Stand` red, `Decay` from white to black, `InFlight` blue.
        const RED: [f32; 3] = [1.0, 0.0, 0.0];
        const BLUE: [f32; 3] = [0.0, 0.0, 1.0];
        let colour = |period: f32, keys: Vec<(f32, [f32; 3])>| {
            Some(benilla_formats::RgbAnim {
                period,
                step: false,
                wrap: false,
                gseq: false,
                keys,
            })
        };
        let stand = colour(0.0, vec![(0.0, RED)]);
        let rgb_anim = stand.clone().map(std::sync::Arc::new);
        let rgb_seq = benilla_formats::SeqLoops::new(vec![
            stand,
            colour(1.0, vec![(0.0, [1.0; 3]), (1.0, [0.0; 3])]),
            colour(0.0, vec![(0.0, BLUE)]),
        ])
        .map(std::sync::Arc::new);
        let global = std::sync::Arc::new(benilla_formats::RgbAnim {
            period: 2.0,
            step: false,
            wrap: true,
            gseq: true,
            keys: vec![(0.0, RED), (1.0, BLUE), (2.0, RED)],
        });
        let clips = [
            lifecycle_tests::clip(0, 0, false),
            lifecycle_tests::clip(lifecycle::ANIM_DECAY, 1, false),
            lifecycle_tests::clip(INFLIGHT, 2, true),
        ];
        // The decal takes its texture off a built material, never drawn here.
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let texture: Handle<Image> =
            bevy::asset::uuid_handle!("a0000000-0000-4000-8000-0000000000d1");
        let material = WowModelMaterial {
            base: StandardMaterial {
                base_color_texture: Some(texture.clone()),
                ..default()
            },
            extension: benilla_assets::materials::WowModelExt {
                clutter_fade: Vec4::ZERO,
                model_flags: Vec4::ZERO,
                sun_scale: Vec4::ZERO,
                tint: Vec4::ZERO,
                sidn: Vec4::ZERO,
                anim_slots: Vec4::ZERO,
                wmo_unified: Vec4::ZERO,
                combiner: Vec4::ZERO,
                stage1: Vec4::ZERO,
                texture2: None,
                light_buf: bevy::render::render_resource::Buffer::from(device.create_buffer(
                    &wgpu::BufferDescriptor {
                        label: None,
                        size: 64,
                        usage: wgpu::BufferUsages::STORAGE,
                        mapped_at_creation: false,
                    },
                )),
            },
        };
        for (stage, preferred, opening, rows) in [
            // At a point, a dynamic object's, an art kit's, a weapon's glow; then a missile's.
            (None, None, 1.0, true),
            (None, Some(INFLIGHT), 0.5, true),
            // On a unit.
            (Some(FxStage::OneShot), None, 1.0, true),
            (Some(FxStage::State), None, 1.0, true),
            (Some(FxStage::Relive), None, 1.0, true),
            // With no table row to spare, the colour is in the material itself.
            (None, None, 1.0, false),
        ] {
            let mut world = World::new();
            world.init_resource::<Time>();
            world.init_resource::<Assets<WowModelMaterial>>();
            world.init_resource::<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>();
            world.init_resource::<FxTintAnims>();
            world.init_resource::<benilla_world::doodad_anim::UvAnimMaterials>();
            world.init_resource::<benilla_world::mat_anim_table::MatAnimTable>();
            world.init_resource::<benilla_world::rig_palette::RigPalettes>();
            let mut table = world.resource_mut::<benilla_world::mat_anim_table::MatAnimTable>();
            while !rows && table.alloc_spare().is_some() {}
            let spare = table.spare();
            let built = world
                .resource_mut::<Assets<WowModelMaterial>>()
                .add(material.clone());
            // A mesh part, a camera-facing card and a quad on the ground.
            let part = |billboard: Option<u16>| {
                let mut p = crate::entities::display_mirror_tests::part(billboard);
                p.material = built.clone();
                p.alpha_anim = alpha.clone();
                p.rgb_anim = rgb_anim.clone();
                p.rgb_seq = rgb_seq.clone();
                p
            };
            let mut ground = part(None);
            ground.ground_quad = Some(benilla_formats::GroundQuad {
                bone: 0,
                corners: [
                    [0.0, 0.0, 0.0],
                    [1.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0],
                    [1.0, 1.0, 0.0],
                ],
                uvs: [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]],
                tint: [1.0; 3],
            });
            let mut dm = crate::entities::display::empty_shell();
            dm.parts = Some(vec![part(None), part(Some(0)), ground]);
            dm.skeleton = benilla_assets::ModelSkeleton {
                joints: vec![benilla_assets::ModelJoint {
                    parent: -1,
                    local_translation: Vec3::ZERO,
                    billboard: None,
                    parent_arm: None,
                }],
                head_bone: None,
                spine_bone: None,
                wheel_bones: [None; 8],
            };
            dm.animations = Some(lifecycle_tests::test_anims(&clips));
            dm.emitters = vec![benilla_assets::ModelEmitter {
                def: benilla_world::testing::plain_particle_def(),
                texture: Some(texture.clone()),
                bone_pivot: [0.0; 3],
                billboard: None,
                recursion: None,
                geometry: None,
                owner_reach: 0.0,
                water_bound: (Vec3::ZERO, 0.0),
                idle_seq: 0,
            }];
            let root = world.spawn(Transform::default()).id();
            world
                .run_system_once(
                    move |mut commands: Commands,
                          mut store: ResMut<Assets<WowModelMaterial>>,
                          mut tint: ResMut<FxTintAnims>,
                          mut uv: ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
                          mut table: ResMut<benilla_world::mat_anim_table::MatAnimTable>,
                          ibps: Res<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
                          mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>| {
                        assert!(attach_effect_visuals(
                            &mut commands,
                            root,
                            &dm,
                            0.0,
                            true,
                            EffectHost::default(),
                            stage,
                            &mut FxMaterials {
                                store: &mut store,
                                tint: &mut tint,
                                uv: &mut uv,
                                table: &mut table,
                            },
                            &ibps,
                            &mut palettes,
                            preferred,
                        ));
                    },
                )
                .expect("the attach runs");
            let hosts: Vec<_> = world
                .query::<&ParticleEmitter>()
                .iter(&world)
                .map(ParticleEmitter::emit_host)
                .collect();
            assert_eq!(hosts, [Some(root)], "{stage:?}: the emitter's clock");
            let sampled = |world: &mut World| -> Vec<f32> {
                world
                    .run_system_once(sample_mat_anim)
                    .expect("the sampler runs");
                world
                    .query::<&MatAnim>()
                    .iter(world)
                    .map(|m| m.current)
                    .collect()
            };
            // The mesh's and the card's materials, then the quad's own tint.
            let tinted = |world: &mut World| -> Vec<[f32; 3]> {
                world.run_system_once(tick_fx_tint).expect("the tint runs");
                let ids: Vec<_> = world
                    .query::<&MeshMaterial3d<WowModelMaterial>>()
                    .iter(world)
                    .map(|m| m.id())
                    .collect();
                let store = world.resource::<Assets<WowModelMaterial>>();
                let table = world.resource::<benilla_world::mat_anim_table::MatAnimTable>();
                // The sum the shader takes: the material's tint and its row's delta.
                let mut all: Vec<[f32; 3]> = ids
                    .iter()
                    .map(|&id| {
                        let ext = &store.get(id).expect("built").extension;
                        assert_eq!(ext.anim_slots.y != 0.0, rows);
                        let row = table.row(ext.anim_slots.y as u16);
                        std::array::from_fn(|i| ext.tint[i] + row[i])
                    })
                    .collect();
                all.extend(
                    world
                        .run_system_once(
                            |q: Query<&FxTint>, hosts: benilla_world::doodad_anim::SeqHosts| {
                                q.iter().map(|t| t.sample(0.0, &hosts)).collect::<Vec<_>>()
                            },
                        )
                        .expect("the decal's"),
                );
                all
            };
            assert_eq!(
                sampled(&mut world),
                [opening; 3],
                "{stage:?} {preferred:?}: mesh, card and ground quad open"
            );
            let first = if preferred.is_some() { BLUE } else { RED };
            assert_eq!(tinted(&mut world), [first; 3], "{stage:?} {preferred:?}");
            let anims = lifecycle_tests::test_anims(&clips);
            for (t, want) in [(0.0, 1.0), (0.25, 0.75), (1.0, 0.0)] {
                let mut player = world.get_mut::<AnimationPlayer>(root).expect("armed");
                burst_decay(&anims, &mut player).expect("a `Decay`");
                player
                    .animation_mut(clips[1].node)
                    .expect("it plays")
                    .seek_to(t);
                assert_eq!(
                    sampled(&mut world),
                    [want; 3],
                    "{stage:?} {preferred:?}: {t} s into the `Decay`"
                );
                assert_eq!(tinted(&mut world), [[want; 3]; 3], "{stage:?} {t}: colour");
                // A global sequence's colour runs on the instance's age, whatever plays (`0x82f2d0`).
                let running = FxTint::new(Some(&global), None, root, None, 0.0).expect("it moves");
                let at = world
                    .run_system_once(move |hosts: benilla_world::doodad_anim::SeqHosts| {
                        running.sample(0.5, &hosts)
                    })
                    .expect("the colour");
                assert_eq!(at, [0.5, 0.0, 0.5], "{stage:?} {t}: a global sequence");
            }
            // The mesh's and the card's rows go back once their materials are gone.
            let table = |world: &World| {
                world
                    .resource::<benilla_world::mat_anim_table::MatAnimTable>()
                    .spare()
            };
            assert_eq!(spare - table(&world), if rows { 2 } else { 0 });
            world.insert_resource(Assets::<WowModelMaterial>::default());
            world.run_system_once(tick_fx_tint).expect("the tint runs");
            assert_eq!(table(&world), spare);
        }
    }

    /// A world plant takes its unit's size, a large model's box in (`0x6f7950`), held to its row's
    /// bounds, at the spawn and when a root aura's re-plants.
    #[test]
    fn a_world_plant_takes_the_size_of_its_unit() {
        use crate::entities::effect_size::tests::{creatures, wearing, LARGE, SMALL};
        const PATH: &str = "Spells\\Ring.mdx";
        const CAPPED: u32 = 51;
        let bounds = |max| benilla_formats::EffectScale {
            scale: 1.0,
            min: 0.01,
            max,
        };
        for (display, effect, want) in [(SMALL, 50, 1.0), (LARGE, 50, 3.0), (LARGE, CAPPED, 2.0)] {
            let (mut app, _, _) = standing(&[]);
            app.insert_resource(creatures());
            app.insert_resource(crate::creature_anim::SpellVisuals(
                benilla_formats::SpellVisualCatalog::from_tables_with_paths(
                    Default::default(),
                    Default::default(),
                    Default::default(),
                )
                .with_effect_scale(50, bounds(100.0))
                .with_effect_scale(CAPPED, bounds(2.0)),
            ));
            app.world_mut()
                .resource_mut::<SpellFx>()
                .models
                .insert(PATH.to_string(), super::super::display::empty_display());
            app.world_mut().spawn((
                GlobalTransform::default(),
                wearing(display),
                FxAttached {
                    instances: vec![FxInstance {
                        tag: benilla_formats::WORLD_EFFECT_TAG,
                        effect,
                        path: PATH.to_string(),
                        root: None,
                        persistent: true,
                        ..instance(Entity::PLACEHOLDER, true)
                    }],
                },
            ));
            app.update();
            let mut plants = app
                .world_mut()
                .query_filtered::<&Transform, With<WorldPlantFx>>();
            let scales: Vec<f32> = plants.iter(app.world()).map(|t| t.scale.x).collect();
            assert_eq!(scales.len(), 1);
            assert!(
                (scales[0] - want).abs() < 1e-5,
                "{display} {effect}: {scales:?}"
            );
        }
    }

    /// A map change clears the cache: the spawn pass rebuilds the entry and keeps the instance.
    #[test]
    fn an_evicted_cache_entry_is_rebuilt_by_the_spawn_pass() {
        const PATH: &str = "Spells\\StunSwirl_State_Head.mdx";

        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins.build().disable::<bevy::time::TimePlugin>(),
            AssetPlugin::default(),
        ))
        .init_asset::<WowModelMaterial>()
        .init_asset::<benilla_assets::M2Model>()
        .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
        .init_resource::<Time>()
        .init_resource::<SpellFx>()
        .init_resource::<FxTintAnims>()
        .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
        .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
        .init_resource::<benilla_world::rig_palette::RigPalettes>()
        .init_resource::<crate::entities::MapLinks>()
        .add_systems(Update, attach_spell_fx);

        let unit = app
            .world_mut()
            .spawn((
                GlobalTransform::default(),
                FxAttached {
                    instances: vec![FxInstance {
                        id: 0,
                        spell_id: 9032,
                        persistent: true,
                        class: FxClass::AuraState,
                        stage: FxStage::State,
                        tag: 0x14,
                        effect: 50,
                        path: PATH.to_string(),
                        scale: 1.0,
                        attach: None,
                        own_alpha: false,
                        kit_id: 0,
                        kit_anim: None,
                        root: None,
                        expires: None,
                        decaying: false,
                        precast: None,
                    }],
                },
            ))
            .id();
        assert!(
            app.world().resource::<SpellFx>().models.is_empty(),
            "the fixture is a cache the eviction already cleared"
        );

        app.update();

        assert!(
            app.world().resource::<SpellFx>().models.contains_key(PATH),
            "the spawn pass must get-or-insert its entry, not read and give up"
        );
        assert_eq!(
            app.world()
                .entity(unit)
                .get::<FxAttached>()
                .expect("the unit keeps its instance list")
                .instances
                .len(),
            1,
            "the instance must survive to use the rebuilt entry — a persistent one is never reaped \
             for being pending"
        );
    }

    /// A row's turns keep their sense in Bevy space: yaw +90° carries WoW +x to -y, pitch +90°
    /// carries it to -z, and the offset's y is negated (`0x6f84f0`).
    #[test]
    fn a_model_attach_row_turns_and_shifts_as_the_effect_matrix_does() {
        use benilla_assets::coords::wow_to_bevy;
        let near = |a: Vec3, b: Vec3| (a - b).length() < 1e-5;
        let row = |yaw, pitch| benilla_formats::ModelAttach {
            offset: [0.0, 2.0, 1.0],
            yaw,
            pitch,
            ..Default::default()
        };
        let (shift, turn) = model_attach_local(&row(std::f32::consts::FRAC_PI_2, 0.0));
        assert!(near(shift, wow_to_bevy([0.0, -2.0, 1.0])));
        assert!(near(
            turn * wow_to_bevy([1.0, 0.0, 0.0]),
            wow_to_bevy([0.0, -1.0, 0.0])
        ));
        let (_, turn) = model_attach_local(&row(0.0, std::f32::consts::FRAC_PI_2));
        assert!(near(
            turn * wow_to_bevy([1.0, 0.0, 0.0]),
            wow_to_bevy([0.0, 0.0, -1.0])
        ));
    }

    /// A node a row placed is replaced only by that row (`0x6f8a60`).
    #[test]
    fn a_model_attach_node_is_replaced_only_by_its_own_row() {
        let (mut app, unit) = resolving();
        let at = |id| benilla_formats::ModelAttach {
            id,
            ..Default::default()
        };
        let begin_row = |row| SpellKitFx::Begin {
            entity: unit,
            spell_id: 1,
            persistent: false,
            class: FxClass::Hold,
            stage: FxStage::OneShot,
            effects: vec![FxSlot {
                tag: 0x13,
                effect: SPURT,
                path: "Spells\\Spurt.mdx".to_string(),
                scale: 1.0,
                attach: Some(at(row)),
                own_alpha: false,
                kit_id: 0,
                kit_anim: None,
            }],
        };
        send(&mut app, begin_row(1));
        send(&mut app, begin_row(2));
        assert_eq!(slots_of(&app, unit).len(), 2, "two rows coexist");
        send(&mut app, begin_row(2));
        assert_eq!(slots_of(&app, unit).len(), 2, "the same row replaces");
    }

    // ---- the effect-list clear ----

    /// Soulstone Resurrection, a death-persistent spell.
    const SOULSTONE: u32 = 20707;

    /// A unit wearing, each spawned: Ice Barrier's state model, a one-shot flash, a decaying
    /// model, Soulstone's model, the loot sparkle, a held missile model and a timed world plant.
    fn wearing(app: &mut App, unit: Entity) -> Vec<Entity> {
        let roots: Vec<Entity> = (0..7).map(|_| app.world_mut().spawn_empty().id()).collect();
        let base = |i: usize| instance(roots[i], true);
        let instances = vec![
            base(0),
            FxInstance {
                persistent: false,
                expires: Some(9.0),
                ..base(1)
            },
            FxInstance {
                decaying: true,
                expires: Some(9.0),
                ..base(2)
            },
            FxInstance {
                spell_id: SOULSTONE,
                ..base(3)
            },
            FxInstance {
                spell_id: LOOT_SPARKLE_KEY,
                ..base(4)
            },
            FxInstance {
                class: FxClass::Precast,
                precast: Some(PrecastKey {
                    cast_count: 0,
                    seq: 0,
                    handed: false,
                }),
                ..base(5)
            },
            FxInstance {
                persistent: false,
                tag: benilla_formats::WORLD_EFFECT_TAG,
                expires: Some(9.0),
                ..base(6)
            },
        ];
        app.world_mut()
            .entity_mut(unit)
            .insert(FxAttached { instances });
        roots
    }

    fn clear(app: &mut App, entity: Entity, mode: EffectListClear) {
        app.world_mut()
            .write_message(UnitEffectClear { entity, mode });
        app.update();
    }

    fn alive(app: &App, roots: &[Entity]) -> Vec<bool> {
        roots
            .iter()
            .map(|&r| app.world().get_entity(r).is_ok())
            .collect()
    }

    /// A death sends every effect to the destroy list, the decaying one too, but a death-persistent
    /// spell's, the loot sparkle and the held missile model stay (`0x744b54`, `0x729220`).
    #[test]
    fn a_death_ends_every_effect_but_a_death_persistent_spells() {
        let (mut app, unit) = resolving();
        app.insert_resource(EffectListClear::death_persistent_for_tests(SOULSTONE));
        let roots = wearing(&mut app, unit);
        clear(&mut app, unit, EffectListClear::Death);
        assert_eq!(
            alive(&app, &roots),
            vec![false, false, false, true, true, true, false]
        );
        let left: Vec<u32> = app
            .world()
            .entity(unit)
            .get::<FxAttached>()
            .unwrap()
            .instances
            .iter()
            .map(|i| i.spell_id)
            .collect();
        assert_eq!(left, vec![SOULSTONE, LOOT_SPARKLE_KEY, 13033]);
    }

    /// A unit that dies and goes in one frame leaves its effects' particles to drain, as the death
    /// took the effects off its list first (`0x6f87c9`); a death-persistent spell's stay on it and
    /// are freed (`0x744b54`, `0x744bae`).
    #[test]
    fn a_release_does_not_reach_an_effect_that_the_death_ended() {
        for (frames, drains) in EffectListClear::death_and_release_for_tests() {
            let (mut app, unit) = resolving();
            app.insert_resource(EffectListClear::death_persistent_for_tests(SOULSTONE));
            let [state, stone, plant] = [(); 3].map(|()| app.world_mut().spawn_empty().id());
            let emitters = [state, stone, plant]
                .map(|root| emitter_for_tests(app.world_mut(), root, particles::OwnerLoss::Free));
            app.world_mut().entity_mut(unit).insert(FxAttached {
                instances: vec![
                    instance(state, true),
                    FxInstance {
                        spell_id: SOULSTONE,
                        ..instance(stone, true)
                    },
                    FxInstance {
                        persistent: false,
                        tag: benilla_formats::WORLD_EFFECT_TAG,
                        expires: Some(9.0),
                        ..instance(plant, true)
                    },
                ],
            });
            for frame in &frames {
                for &mode in frame {
                    app.world_mut()
                        .write_message(UnitEffectClear { entity: unit, mode });
                }
                app.update();
            }
            assert_eq!(
                alive(&app, &[state, stone, plant]),
                [false; 3],
                "{frames:?}"
            );
            let drained = emitters.map(|e| {
                app.world()
                    .get::<particles::ParticleEmitter>(e)
                    .expect("no simulation runs")
                    .drains_on_owner_loss()
            });
            assert_eq!(drained, [drains, false, drains], "{frames:?}");
        }
    }

    /// A release ends every effect at once: the death-persistent one, and a world plant with time
    /// left too (`0x744bae`).
    #[test]
    fn a_release_ends_every_effect_a_timed_world_plant_too() {
        let (mut app, unit) = resolving();
        app.insert_resource(EffectListClear::death_persistent_for_tests(SOULSTONE));
        app.add_systems(Update, tend_world_plants.after(resolve_spell_fx));
        // A plant whose owner has no place goes by itself, whatever the release does.
        app.world_mut()
            .entity_mut(unit)
            .insert(GlobalTransform::default());
        let roots = wearing(&mut app, unit);
        app.world_mut().entity_mut(roots[6]).insert((
            Transform::default(),
            WorldPlantFx {
                owner: unit,
                follow: false,
                name_scale: None,
                attach: None,
            },
        ));
        app.update();
        assert_eq!(alive(&app, &roots), vec![true; 7], "all of them until then");
        clear(&mut app, unit, EffectListClear::Release);
        assert_eq!(alive(&app, &roots), vec![false; 7]);
        assert!(app
            .world()
            .entity(unit)
            .get::<FxAttached>()
            .unwrap()
            .instances
            .is_empty());
    }

    /// A unit its destroy kills clears by its death, then by its disable, in one frame (`0x4d7682`,
    /// `0x4d76be`): the death ends the timed world plant a release alone would orphan, and the
    /// release takes the death-persistent model and the held missile's.
    #[test]
    fn a_death_then_a_release_in_one_frame_both_clear() {
        let (mut app, unit) = resolving();
        app.insert_resource(EffectListClear::death_persistent_for_tests(SOULSTONE));
        let roots = wearing(&mut app, unit);
        app.world_mut().write_message(UnitEffectClear {
            entity: unit,
            mode: EffectListClear::Death,
        });
        clear(&mut app, unit, EffectListClear::Release);
        assert_eq!(alive(&app, &roots), vec![false; 7]);
    }

    /// An armed effect model poses through `RigPose` and moves its bone anchors even when Bevy's
    /// `AnimationPlugin` is disabled (clock-only animation systems + `RigAnimPlugin`).
    #[test]
    fn armed_effect_rig_poses_without_animation_plugin() {
        use benilla_assets::{
            AnimClip, ModelAnimations, ModelJoint, ModelSkeleton, PoseBone, PoseClip, PoseSource,
            PoseTrack,
        };
        use bevy::animation::graph::{AnimationGraph, AnimationNodeIndex};
        use bevy::animation::AnimationClip;

        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::transform::TransformPlugin,
            benilla_world::rig_anim::plugin,
        ));
        app.init_asset::<AnimationClip>()
            .init_asset::<AnimationGraph>()
            .init_resource::<bevy::animation::graph::ThreadedAnimationGraphs>()
            .add_systems(
                PostUpdate,
                (
                    bevy::animation::transition::advance_transitions,
                    bevy::animation::advance_animations,
                    bevy::animation::transition::expire_completed_transitions,
                )
                    .chain()
                    .in_set(bevy::app::AnimationSystems)
                    .before(bevy::transform::TransformSystems::Propagate),
            );

        let mut clip = AnimationClip::default();
        clip.set_duration(1.0);
        let clip_handle = app
            .world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(clip);
        let (graph, node) = AnimationGraph::from_clip(clip_handle);
        let graph_handle = app
            .world_mut()
            .resource_mut::<Assets<AnimationGraph>>()
            .add(graph);
        let mut pose_src = PoseSource::default();
        pose_src.bone_masks.push(0);
        pose_src.clips.push(PoseClip {
            bones: vec![PoseBone {
                bone: 0,
                translation: PoseTrack::new(&[(0.0, Vec3::ZERO), (1.0, Vec3::new(10.0, 0.0, 0.0))]),
                rotation: PoseTrack::default(),
                scale: PoseTrack::default(),
            }],
        });
        pose_src.set_node(node, 0, 0);
        let dm = DisplayModel {
            skeleton: ModelSkeleton {
                joints: vec![ModelJoint {
                    parent: -1,
                    local_translation: Vec3::ZERO,
                    billboard: None,
                    parent_arm: None,
                }],
                head_bone: None,
                spine_bone: None,
                wheel_bones: [None; 8],
            },
            animations: Some(ModelAnimations {
                graph: graph_handle,
                clips: vec![AnimClip {
                    anim_id: 0,
                    seq_index: 0,
                    node,
                    looping: true,
                    duration: 1.0,
                    move_speed: 0.0,
                    blend_time: 0.0,
                    bounds_center: Vec3::ZERO,
                    bounds_radius: 0.0,
                    bounds_min: Vec3::ZERO,
                    bounds_max: Vec3::ZERO,
                    events: Vec::new().into(),
                    arm_nodes: None,
                    upper_node: None,
                    frequency: 0,
                    replay: (0, 0),
                    poses_bones: true,
                }],
                hand_close: [None, None],
                playable_animation_lookup: Vec::new(),
                animation_lookup: Vec::new(),
                global_bones: Vec::new(),
                first_seq: None,
                pose: std::sync::Arc::new(pose_src),
            }),
            ..crate::entities::display::empty_shell()
        };

        let root = app
            .world_mut()
            .spawn((Transform::default(), Visibility::default()))
            .id();
        let anchor = {
            let mut commands = app.world_mut().commands();
            let (mut pose, armed) = arm_effect_rig(&mut commands, root, &dm, None, None);
            assert!(armed);
            let mut p = pose.take().expect("1-bone skeleton yields a RigPose");
            let a = p.anchor_for(&mut commands, root, 0).expect("bone 0 anchor");
            commands.entity(root).insert(p);
            a
        };
        app.world_mut().flush();

        // First update initialises TimePlugin (dt=0); second advances by 0.2 s (under Virtual
        // time's 0.25 s max_delta clamp) through PostUpdate (clock -> evaluate_rig_poses -> compose).
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(200),
        ));
        app.update();
        app.update();

        let rig = app
            .world()
            .entity(root)
            .get::<benilla_world::rig_anim::RigPose>()
            .expect("RigPose on effect root");
        assert!(
            (rig.locals[0].translation.x - 2.0).abs() < 0.01,
            "expected bone 0 at x≈2.0, got {:?}",
            rig.locals[0].translation
        );
        let anchor_tf = app
            .world()
            .entity(anchor)
            .get::<Transform>()
            .expect("anchor Transform");
        assert!(
            (anchor_tf.translation.x - 2.0).abs() < 0.01,
            "expected anchor at x≈2.0, got {:?}",
            anchor_tf.translation
        );
        assert_eq!(node, AnimationNodeIndex::new(1));
    }
}

/// A plain emitter and trail, for a model's effects.
#[cfg(test)]
pub(super) fn plain_effects() -> (benilla_assets::ModelEmitter, benilla_assets::ModelRibbon) {
    let texture = Some(Handle::default());
    let water_bound = (Vec3::ZERO, 0.0);
    (
        benilla_assets::ModelEmitter {
            def: benilla_world::testing::plain_particle_def(),
            texture: texture.clone(),
            bone_pivot: [0.0; 3],
            billboard: None,
            recursion: None,
            geometry: None,
            owner_reach: 0.0,
            water_bound,
            idle_seq: 0,
        },
        benilla_assets::ModelRibbon {
            def: benilla_world::testing::plain_ribbon_def(),
            texture,
            bone_pivot: [0.0; 3],
            owner_reach: 0.0,
            water_bound,
        },
    )
}

#[cfg(test)]
#[path = "host_sort_tests.rs"]
mod host_sort_tests;

#[cfg(test)]
#[path = "host_look_tests.rs"]
mod host_look_tests;

#[cfg(test)]
#[path = "link_1800_tests.rs"]
mod link_1800_tests;

#[cfg(test)]
#[path = "attached_keys_tests.rs"]
mod attached_keys_tests;
