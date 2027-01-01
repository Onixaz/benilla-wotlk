//! Builds a placed model's submesh entities: materials, fade, mesh tags and the doodad anim host.

use std::sync::Arc;

use benilla_assets::{M2Model, ModelSubmesh};
use benilla_formats::ModelBlend;
use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::NoAutoAabb;
use bevy::mesh::MeshTag;
use bevy::prelude::*;
use bevy::render::render_resource::Buffer;

use crate::billboard::BillboardCard;
use crate::doodad_anim::DoodadAnimHost;
use crate::mesh_tag::alpha_bits;
use crate::model_fade::DoodadFade;
use crate::model_render::{model_material, MaterialCache, ShadeSel};
use crate::model_render::{ModelKind, ModelPart};
use crate::vis_chain::VisChainOnly;
use benilla_assets::materials::WowModelMaterial;

/// What one placement's anim host armed, for the fx spawned beside its submeshes.
pub struct PlacementHost {
    /// `(bone, anchor)` for each bone something rides, every emitter and ribbon bone minted before
    /// the pose buffer attaches.
    anchors: Vec<(u16, Entity)>,
    /// The anim root, despawned with the placement but not geometry: a caller tagging what the
    /// placement draws leaves it out.
    pub(crate) root: Entity,
    /// The anim root if a sequence was armed, whose live player names the playing slot; `None` on
    /// the gseq-only tier, which reads slot 0.
    pub arm: Option<Entity>,
}

impl PlacementHost {
    /// The anim root, where a caller asks for a sequence ([`crate::doodad_anim::HostSequence`]).
    pub fn root(&self) -> Entity {
        self.root
    }

    /// The anchor for `bone`; `None` when nothing this placement spawns rides it.
    pub fn anchor(&self, bone: u16) -> Option<Entity> {
        self.anchors
            .iter()
            .find(|&&(b, _)| b == bone)
            .map(|&(_, e)| e)
    }
}

/// What [`spawn_model_entities`] spawns: everything; only the diverts of a dormant placement, its
/// entity batches noted for its wake; or only the noted entity batches, the wake itself.
#[derive(Clone, Copy)]
pub enum SpawnMode<'a> {
    Full,
    DivertOnly,
    Entities(&'a [bool]),
}

/// What [`spawn_model_entities`] spawned.
pub struct SpawnedModel {
    /// The despawn list: anim host, parts and world-root cards (a following card despawns itself).
    pub entities: Vec<Entity>,
    /// Index-parallel with `submeshes`: each batch's entity, `None` where it diverted or had no
    /// render form. The WMO path zips group indices against it, so a skipped batch holds its slot.
    pub by_batch: Vec<Option<Entity>>,
    /// The anim host, when the model animates.
    pub host: Option<PlacementHost>,
    /// Index-parallel with `submeshes`: the batches the entity phase spawns (cards included),
    /// whether or not this call spawned them.
    pub entity_batches: Vec<bool>,
    /// The transparent group its batches rank in, for its effects to join.
    pub sort_group: u64,
}

/// Spawns a model's submeshes at `transform`. A transport's props pass a doodad-local `transform`
/// and parent the result under the moving gameobject, as every reader uses `GlobalTransform`.
pub fn spawn_model_entities(
    commands: &mut Commands,
    mat_cache: &mut MaterialCache,
    materials: &mut Assets<WowModelMaterial>,
    light: &Buffer,
    submeshes: &[ModelSubmesh],
    // Index-parallel with `submeshes`; complete, as callers gate on `ModelForms::require`.
    forms: crate::model_forms::FormSlices<'_>,
    transform: Transform,
    // The placement's pick identity: a diverted batch spawns no entity, so its lane carries this.
    object: &Arc<crate::interact::WorldObject>,
    // The MCSH terrain shade at the base; WMO group geometry and interior props ignore it.
    shade: ShadeSel,
    // An interior M2 prop's probe slot, carried in `MeshTag` on every batch, cards included.
    interior_slot: Option<u16>,
    // The placement's draw-set gate, shared with its emitters, ribbons, lights and anim host: a
    // meshless prop's only verdict. On the entity-hosted lane it names the groups that list the
    // prop, or is `None`, as a mover has no baked world point to measure from; the mesh lane then
    // builds a bare sphere from `radius`.
    fade: Option<&crate::particles::EmitterFade>,
    radius: f32,
    local_center: Vec3,
    // The all-animation box an animated placement is culled with; a static one ignores it.
    anim_bound: Option<Aabb>,
    // An M2 placement's model and anim clock origin; `None` for WMO group geometry.
    m2: Option<(&M2Model, f32)>,
    uv_reg: &mut crate::doodad_anim::UvAnimMaterials,
    tint_reg: &mut crate::doodad_anim::TintAnimMaterials,
    anim_table: &mut crate::mat_anim_table::MatAnimTable,
    // A WMO prop hosted on a streamed entity (a transport's cargo): every batch, cards included,
    // then gets `DoodadDefLit`, as its light is its own doodad placement's, not its host's. This
    // is the lane; `card_owner` only says whether the prop has cards to follow.
    entity_hosted: bool,
    // On a streamed entity, the anchor a boneless model's cards follow instead of a baked pivot;
    // those cards stay world roots, out of the returned list.
    card_owner: Option<Entity>,
    // The merge buffer and this placement's site on the world-static lanes; `None` on a mover.
    mut merge: Option<(
        &mut super::super::merge::StaticMerge,
        super::super::merge::MergeSite<'_>,
    )>,
    // The retained-pass collector and site on the world-static lanes; `None` on a mover and on a
    // prop without an instance entity.
    mut staticgx: Option<(
        &mut crate::static_gx::StaticGxHandle,
        crate::static_gx::GxSite<'_>,
    )>,
    mode: SpawnMode<'_>,
) -> SpawnedModel {
    // The caller's gate, else the bare sphere; every radius or centre read below goes through it.
    let fade = match fade {
        Some(f) => f.clone(),
        None => {
            crate::particles::EmitterFade::sphere(radius, transform.transform_point(local_center))
        }
    };
    let kind = object.kind;
    let is_wmo = kind == ModelKind::Wmo;
    let mut out = Vec::with_capacity(submeshes.len());
    // The placement's batches rank inside one transparent group.
    let sort_group = crate::model_render::M2BatchSort::group();
    // The anim host serves any joint consumer: a skinned part, an emitter or a ribbon, and a
    // billboard batch drawn through the palette. Under `$WOW_BILLBOARD_CARDS` a model of cards
    // alone gets none, as the billboard system then owns their transforms.
    let hostable = m2.filter(|(m, _)| {
        submeshes
            .iter()
            .any(|s| s.billboard.is_none() || !billboard_cards())
            || !m.emitters.is_empty()
            || !m.ribbons.is_empty()
    });
    let dormant = matches!(mode, SpawnMode::DivertOnly);
    let mut host = hostable
        .filter(|_| !dormant)
        .and_then(|(m, _)| crate::doodad_anim::spawn_anim_host(commands, m, transform));
    // Captures freeze material-alpha clocks at 0, for deterministic frames.
    let mat_frozen = crate::dev_state::deterministic_run();
    let animated = rides_host(
        host.is_some(),
        dormant,
        hostable.is_some_and(|(m, _)| crate::doodad_anim::wants_host(m)),
    );
    let rig_root = host.as_ref().map(|h| h.root);
    // The root whose player arms the loader-idle chain, which the sequence-keyed consumers read.
    let arm = host.as_ref().and_then(|h| h.seq.map(|_| h.root));
    // Under def flag `0x800` nothing but the class of its chunk's cull cuts a doodad (`0x7999bc`),
    // so all of it rides a root that cull judges: the static lanes and the stored cards cut by
    // the doodad's own distance.
    let classed = fade.no_fade && m2.is_some();
    // An emitter-, ribbon- or light-bearing placement with no anim host still gets a root the
    // scene culls judge as every map doodad (`0x799a79` -> `0x799aab`/`0x799a8c`), so its effects
    // tick and its lights link only while it is on the list.
    let synthetic_root = (host.is_none()
        && !dormant
        && (!entity_hosted || fade.instance.is_some())
        && m2.is_some_and(|(m, _)| {
            classed
                || !m.emitters.is_empty()
                || !m.ribbons.is_empty()
                || m.lights.iter().any(|l| l.spawns())
        }))
    .then(|| {
        commands
            .spawn((transform, Visibility::default()))
            .vis_chain_only()
            .id()
    });
    if let Some(h) = &host {
        out.push(h.root);
    }
    if let Some(root) = synthetic_root {
        out.push(root);
    }
    // The batches the host's verdict draws, a not-yet-skinned part's too.
    let mut judged: Vec<Entity> = Vec::new();
    // The parts with a `SkinnedTwin`, which the lazy rig's wake promotes to skinned.
    let mut lazy_parts: Vec<Entity> = Vec::new();
    // Every `continue` below leaves its batch's `None` in place.
    let mut by_batch: Vec<Option<Entity>> = vec![None; submeshes.len()];
    let mut entity_batches = vec![false; submeshes.len()];
    // The fixed, fading cards that wait in the store rather than spawn (`crate::card_store`).
    let mut stored: Vec<crate::card_store::StoredCard> = Vec::new();
    // Coplanar siblings ride one lane: two batches naming one skin section draw the same triangles,
    // which the reference draws from one vertex array under LEQUAL, so the later wins exactly.
    // Split across lanes, the two reach each vertex by different float arithmetic and the depth
    // test flickers, so neither diverts.
    let shared_geometry = shared_geometry(
        &submeshes
            .iter()
            .map(|s| s.geometry.section)
            .collect::<Vec<_>>(),
    );
    // The scope a WMO group's batches share their lamp slot in, taken at its first batch.
    let mut lamp_scope: Option<crate::lighting::LampScope> = None;
    for (batch_idx, sub) in submeshes.iter().enumerate() {
        // A missing form is a broken caller contract: skip the batch rather than panic.
        let Some((stat_mesh, stat_aabb)) = forms.stat.get(batch_idx) else {
            continue;
        };
        // A wake spawns only what the first spawn left to the entity phase.
        if let SpawnMode::Entities(mask) = mode {
            if !mask.get(batch_idx).copied().unwrap_or(false) {
                continue;
            }
        }
        // The authored order biases the transparent sort, so coplanar layers draw in file order; a
        // WMO batch also takes it into the clip-z nudge, as the reference draws MOBA batches in
        // strict file order.
        let batch_order = u16::try_from(batch_idx + 1).unwrap_or(u16::MAX);
        let interior = sub.interior || interior_slot.is_some();
        // A billboard card culls by its `0x04` flag like any batch: the bone turns +X to the viewer
        // and the cull is GL_BACK/CCW, so a −X card is meant to go unseen.
        let two_sided = sub.two_sided;
        // An interior M2 prop's batches carry its probe slot, cards included: the reference
        // shades every batch of an object through one light node.
        let interior_probe = !is_wmo && interior_slot.is_some();
        // Only a non-card interior batch is steady; a card still fades with its lamp.
        let steady_interior_prop = interior_probe && sub.billboard.is_none();
        // A batch whose UV or tint loop differs by sequence gets a material keyed by this
        // placement's host, since placements re-roll their variations independently. Without a
        // host it shares and stays at the built seed.
        let stage1 = crate::doodad_anim::UvLoops::stage1_of(&sub.geometry);
        let per_seq = sub.uv_seq.is_some()
            || sub.rgb_seq.is_some()
            || stage1.as_ref().is_some_and(|s| s.seqs.is_some());
        let seq_owner = per_seq.then_some(rig_root).flatten();
        // A texture transform that turns or scales: 12340 builds all three channels for every
        // model (`0x82d7ab`-`0x82d8c7`), a placed doodad's too.
        let turns = sub.uv_rot_seq.is_some() || sub.uv_scale_seq.is_some();
        let uv_turn = crate::model_render::uv_turn_key(sub);
        // Whether the tick samples the batch's material: the registration's own predicate, so a
        // stored card and a spawned part cannot disagree with it.
        let anim_mat = sub.uv_anim.as_ref().is_some_and(|a| a.period > 0.0)
            || turns
            || sub.rgb_anim.as_ref().is_some_and(|a| a.period > 0.0)
            || seq_owner.is_some()
            || stage1.as_ref().is_some_and(|s| s.animates());
        let cutout = model_material(
            mat_cache,
            materials,
            sub.texture.clone(),
            sub.blend,
            two_sided,
            is_wmo,
            interior,
            sub.emissive,
            sub.additive,
            false,
            sub.no_depth_write,
            sub.no_depth_test,
            sub.fog_policy,
            sub.env_map, // texture_unit_lookup > 2 ⇒ the runtime generates this batch's UVs
            sub.geometry.shadow,
            shade,
            batch_order,
            sub.uv_anim.as_ref(),
            uv_turn,
            sub.rgb_anim.as_ref(),
            sub.wmo_batch,
            sub.sidn,
            sub.window,
            sub.geometry.wmo_unified,
            false, // the world streamer never spawns a skybox
            light,
            seq_owner,
            crate::model_render::Stage2::of(sub),
            crate::model_render::batch_alpha(sub.alpha_anim.as_ref()),
        );
        // The blend twin of the fade or of the batch's own partial alpha, the cutout itself when
        // already blended or nothing makes it see-through. A multiply batch (Mod, Mod2x) keeps its
        // cutout too: it reads no alpha, and draws whole until culled.
        let own_alpha = sub.alpha_anim.is_some() || sub.geometry.always_transparent;
        let blend = if !needs_twin(sub.blend, !steady_interior_prop, own_alpha) {
            cutout.clone()
        } else {
            // The source blend decides the twin's cutout: only AlphaKey alpha-tests while fading.
            model_material(
                mat_cache,
                materials,
                sub.texture.clone(),
                sub.blend,
                two_sided,
                is_wmo,
                interior,
                sub.emissive,
                sub.additive,
                true,
                sub.no_depth_write,
                sub.no_depth_test,
                sub.fog_policy,
                sub.env_map, // texture_unit_lookup > 2 ⇒ the runtime generates this batch's UVs
                sub.geometry.shadow,
                shade,
                batch_order,
                sub.uv_anim.as_ref(),
                uv_turn,
                sub.rgb_anim.as_ref(),
                sub.wmo_batch,
                sub.sidn,
                sub.window,
                sub.geometry.wmo_unified,
                false, // the world streamer never spawns a skybox
                light,
                seq_owner,
                crate::model_render::Stage2::of(sub),
                crate::model_render::batch_alpha(sub.alpha_anim.as_ref()),
            )
        };
        // One classification for the census tally and the diverts, so the two cannot drift.
        let class = crate::static_merge::BatchClass {
            excluded: animated
                || classed
                || sub.billboard.is_some()
                || sub.alpha_anim.is_some()
                || seq_owner.is_some()
                || sub.uv_anim.is_some()
                || turns
                || sub.rgb_anim.is_some()
                // The merged lanes draw one stage on the first UV set.
                || sub.geometry.combiner.is_some()
                // A projected batch stays an entity, for the `projectedTextures` gate.
                || sub.geometry.sort.is_some_and(|s| s.projected),
            interior_prop: interior_probe,
            // A batch the base material makes transparent at every alpha stays on the entity
            // path, where its blend twin draws it in the transparent pass (`0x821f4c`).
            order_free: matches!(sub.blend, ModelBlend::Opaque | ModelBlend::AlphaTest)
                && !sub.additive
                && !sub.geometry.always_transparent,
            // An infinite size is WMO group geometry, which never fades.
            never_fade: !fade.size.is_finite(),
        };
        // A merged fader stays in the reference's fading state, the blend twin with per-vertex
        // alpha, which at fade 1.0 matches the cutout pixel for pixel. A steady interior prop
        // keeps the cutout and an infinite sphere, as it carries no `DoodadFade`.
        let merge_mat = if class.never_fade || steady_interior_prop {
            &cutout
        } else {
            &blend
        };
        let merge_sphere = if steady_interior_prop {
            Vec4::new(0.0, 0.0, 0.0, f32::INFINITY)
        } else {
            Vec4::from((fade.center, fade.radius))
        };
        if crate::static_merge::census_enabled() {
            let key = merge
                .as_ref()
                .and_then(|(_, site)| site.census_key(batch_idx, merge_mat, &transform));
            crate::static_merge::tally(&class, is_wmo, sub.geometry.positions.len(), key);
        }
        // The retained-pass divert, tried before the merge: an eligible order-free batch leaves
        // bevy_pbr for `static_gx`, a doodad fader with its fade seed so it can return as an entity
        // inside its fade band. A refused batch falls through with its slot held; `why` is the
        // census label for one left on the entity path.
        let mut why: &'static str = "gx-off";
        if let Some((gx, site)) = staticgx.as_mut() {
            let facts = if !crate::static_gx::enabled() {
                None
            } else if shared_geometry[batch_idx] {
                why = "shared-geometry";
                None
            } else {
                why = match site {
                    crate::static_gx::GxSite::Doodad { .. } if is_wmo => "doodad-site-wmo",
                    crate::static_gx::GxSite::Doodad { .. } if class.excluded => "no-merge-anim",
                    crate::static_gx::GxSite::Doodad { .. } if !class.merges() => {
                        "no-merge-transparent"
                    }
                    crate::static_gx::GxSite::Doodad { .. } if class.interior_prop => {
                        "interior-prop"
                    }
                    crate::static_gx::GxSite::Doodad { .. } => "fader-lane-off",
                    crate::static_gx::GxSite::Wmo { .. } if !is_wmo => "wmo-site-m2",
                    crate::static_gx::GxSite::Wmo { .. } if class.excluded => "wmo-no-merge-anim",
                    crate::static_gx::GxSite::Wmo { .. } if !class.merges() => {
                        "wmo-no-merge-transparent"
                    }
                    crate::static_gx::GxSite::Wmo { .. } => "wmo-no-group",
                    crate::static_gx::GxSite::Prop { .. } if is_wmo => "prop-site-wmo",
                    crate::static_gx::GxSite::Prop { .. } if class.excluded => "prop-no-merge-anim",
                    crate::static_gx::GxSite::Prop { .. } if !class.merges() => {
                        "prop-no-merge-transparent"
                    }
                    crate::static_gx::GxSite::Prop { .. } => "exterior-fader-prop",
                };
                match site {
                    crate::static_gx::GxSite::Doodad { owner }
                        if !is_wmo && class.merges() && !class.interior_prop =>
                    {
                        let fade_seed = (!class.never_fade
                            && !crate::static_gx::fade_lane_disabled())
                        .then(|| crate::static_gx::GxFadeSeed {
                            size: fade.size,
                            local_center,
                            radius: fade.radius,
                            stat_mesh: stat_mesh.clone(),
                            aabb: *stat_aabb,
                            cutout: cutout.clone(),
                            blend: blend.clone(),
                        });
                        // A never-fader enters bare, a fader only with its seed.
                        (class.never_fade || fade_seed.is_some())
                            .then_some((*owner, None, None, fade_seed))
                    }
                    crate::static_gx::GxSite::Wmo { instance, groups }
                        if is_wmo && class.merges() =>
                    {
                        groups.get(batch_idx).map(|&g| {
                            (
                                (0, 0), // WMO items release by instance death, never by tile
                                Some(crate::static_gx::GxWmoBatch {
                                    instance: *instance,
                                    group: g,
                                    interior,
                                    class: sub.wmo_batch,
                                    sidn: sub.sidn,
                                    window: sub.window,
                                    unified: sub.geometry.wmo_unified,
                                    batch_order,
                                }),
                                None,
                                None,
                            )
                        })
                    }
                    crate::static_gx::GxSite::Prop {
                        instance,
                        groups,
                        slot,
                        key,
                    } if !is_wmo && class.merges() => {
                        // An exterior fader prop enters with its seed, as a doodad does, and
                        // returns as an entity inside its fade band.
                        let fade_seed = (!steady_interior_prop
                            && !class.never_fade
                            && !crate::static_gx::fade_lane_disabled())
                        .then(|| crate::static_gx::GxFadeSeed {
                            size: fade.size,
                            local_center,
                            radius: fade.radius,
                            stat_mesh: stat_mesh.clone(),
                            aabb: *stat_aabb,
                            cutout: cutout.clone(),
                            blend: blend.clone(),
                        });
                        if steady_interior_prop || class.never_fade || fade_seed.is_some() {
                            Some((
                                (0, 0), // prop items release by instance death too
                                None,
                                Some(crate::static_gx::GxPropBatch {
                                    instance: *instance,
                                    groups: std::sync::Arc::clone(groups),
                                    slot: *slot,
                                    key: *key,
                                }),
                                fade_seed,
                            ))
                        } else {
                            gx.tally_prop_declined(false); // an exterior fader, fade lane off
                            None
                        }
                    }
                    _ => None,
                }
            };
            if let Some((owner, wmo, prop, fade)) = facts {
                why = "gx-declined";
                if gx.divert(crate::static_gx::GxBatch {
                    geometry: &sub.geometry,
                    transform,
                    object,
                    aabb: *stat_aabb,
                    owner,
                    texture: sub.texture.clone(),
                    blend: sub.blend,
                    two_sided,
                    unlit: sub.emissive,
                    fog_policy: sub.fog_policy,
                    env_map: sub.env_map,
                    no_depth_write: sub.no_depth_write,
                    no_depth_test: sub.no_depth_test,
                    shade,
                    wmo,
                    prop,
                    fade,
                }) {
                    continue;
                }
            }
        }
        // The merge divert: an order-free static batch joins its site's blob, its slot left
        // `None` and a fader's fade riding the baked sphere. WMO group geometry is refused.
        if let Some((merge, site)) = merge.as_mut() {
            if crate::terrain_stream::merge::merge_enabled()
                && !shared_geometry[batch_idx]
                && class.merges()
                // A blob is still scenery to the shadow maps (`ext_shadow::Scenery`).
                && !sub.geometry.shadow.moves
                // Faders merge only under `WOW_MERGE_FADERS=1`: a fader blob's depth write hides
                // the per-entity faders behind its translucent pixels.
                && (class.never_fade
                    || steady_interior_prop
                    || crate::terrain_stream::merge::merge_faders_enabled())
                && merge.divert(
                    site,
                    batch_idx,
                    merge_mat,
                    &sub.geometry,
                    transform,
                    merge_sphere,
                    sub.blend,
                    kind,
                    object,
                )
            {
                continue;
            }
        }
        // Past the diverts: the entity phase's batch, which a dormant placement only notes.
        entity_batches[batch_idx] = true;
        if dormant {
            continue;
        }
        // Register both materials for the UV scroll (idempotent per material). A per-sequence set
        // replaces the shared loop when there is a host to read; a period-0 loop is a constant the
        // seed already wrote, so it stays out, unless the transform turns or scales: those rows
        // hang on a translation row, and the constant's is its seed.
        let lane = || {
            if let (Some(seqs), Some(host)) = (sub.uv_seq.as_ref(), seq_owner) {
                Some(crate::doodad_anim::UvLoop::PerSeq {
                    seqs: seqs.clone(),
                    host,
                })
            } else if let Some(anim) = sub.uv_anim.as_ref().filter(|a| turns || a.period > 0.0) {
                Some(crate::doodad_anim::UvLoop::Shared(Some(anim.clone())))
            } else {
                // No translation at all, so its seed is zero.
                turns.then_some(crate::doodad_anim::UvLoop::Shared(None))
            }
        };
        for id in [cutout.id(), blend.id()] {
            let Some(lane) = lane() else {
                break;
            };
            crate::doodad_anim::register_uv(uv_reg, anim_table, materials, id, lane);
            // The rotation and scale ride the translation's clocks: the host's slot and clip time
            // on a per-sequence lane, else slot 0 on the scene clock.
            crate::doodad_anim::attach_affine(
                uv_reg,
                anim_table,
                materials,
                id,
                sub.uv_rot_seq.clone(),
                sub.uv_scale_seq.clone(),
            );
        }
        // The combiner's stage-1 transform, on the same clocks.
        if let Some(s1) = &stage1 {
            for id in [cutout.id(), blend.id()] {
                crate::doodad_anim::register_stage1(
                    uv_reg,
                    anim_table,
                    materials,
                    id,
                    s1,
                    seq_owner,
                    sub.uv_anim.clone(),
                );
            }
        }
        // Likewise for the animated M2Color RGB tint.
        if let (Some(seqs), Some(host)) = (sub.rgb_seq.as_ref(), seq_owner) {
            for id in [cutout.id(), blend.id()] {
                crate::doodad_anim::register_tint(
                    tint_reg,
                    anim_table,
                    materials,
                    id,
                    crate::doodad_anim::TintLoop::PerSeq {
                        seqs: seqs.clone(),
                        host,
                    },
                );
            }
        } else if let Some(anim) = sub.rgb_anim.as_ref().filter(|a| a.period > 0.0) {
            for id in [cutout.id(), blend.id()] {
                crate::doodad_anim::register_tint(
                    tint_reg,
                    anim_table,
                    materials,
                    id,
                    crate::doodad_anim::TintLoop::Shared(anim.clone()),
                );
            }
        }
        // `MeshTag`: an interior prop's probe slot through `mesh_tag::probe_bits`, else the fade
        // alpha at 1.0. One predicate feeds both the tag and `InteriorProbePayload` below, so the
        // payload's writer and readers cannot disagree.
        let probe_slot = interior_slot.filter(|_| interior_probe);
        let mesh_tag = match probe_slot {
            Some(slot) => MeshTag(crate::mesh_tag::probe_bits(slot)),
            None => MeshTag(alpha_bits(1.0)),
        };
        // A billboard batch on a rigged placement is a skinned part whose billboard bone the rig's
        // world pass faces to the camera, as the reference skins it; its unrigged twin draws
        // nothing, so a placement not yet woken shows no unfaced quad.
        let palette_billboard = rig_root
            .filter(|_| sub.billboard.is_some() && !billboard_cards())
            .and_then(|root| {
                let pb = forms.billboard?.get(batch_idx)?.clone()?;
                Some((root, pb))
            });
        // A billboard card's transform is the billboard system's; it still fades with its doodad,
        // from its pivot, where the mesh is centred (`ZERO`).
        let is_palette_billboard = palette_billboard.is_some();
        let (entity, fade_center) = if let Some((root, pb)) = palette_billboard {
            let mut part_entity = commands.spawn((
                Mesh3d(pb.collapsed.clone()),
                MeshMaterial3d(cutout.clone()),
                transform,
                ModelPart {
                    kind,
                    blend: sub.blend,
                },
                crate::model_render::EntityPathWhy(why),
                crate::interact::PickMesh(sub.geometry.clone()),
                mesh_tag,
                crate::doodad_anim::SkinnedTwin {
                    skinned: pb.skinned.clone(),
                    stat: pb.collapsed.clone(),
                },
                crate::rig_palette::RigPart(root),
            ));
            if let Some(sort) = crate::model_render::M2BatchSort::of(&sub.geometry, sort_group) {
                part_entity.insert(sort);
            }
            if let Some(aabb) = cull_bound(Some(&pb.aabb), anim_bound) {
                part_entity.insert((aabb, NoAutoAabb));
            }
            let entity = part_entity.id();
            lazy_parts.push(entity);
            judged.push(entity);
            (entity, local_center)
        } else if let Some(info) = &sub.billboard {
            // An animated doodad's card follows its billboard bone's anchor; a static one keeps
            // the baked pivot.
            let card = match host.as_mut().and_then(|h| h.anchor(commands, info.bone)) {
                Some(anchor) => BillboardCard::following_joint(info, anchor),
                None => match card_owner {
                    Some(anchor) => BillboardCard::following(info, anchor),
                    None => BillboardCard::new(info, transform),
                },
            };
            // A fixed card that fades out with distance, on the plain material lane, waits as a
            // record; the store spawns this same bundle while the camera is in its range.
            let storable = crate::card_store::enabled()
                && card.follows().is_none()
                && !entity_hosted
                && !classed
                && sub.alpha_anim.is_none()
                && crate::model_fade::fade_band(fade.size).is_some();
            if storable {
                stored.push(crate::card_store::StoredCard {
                    mesh: stat_mesh.clone(),
                    material: cutout.clone(),
                    part: ModelPart {
                        kind,
                        blend: sub.blend,
                    },
                    why,
                    pick: sub.geometry.clone(),
                    tag: mesh_tag,
                    card,
                    sort: crate::model_render::M2BatchSort::card(
                        &sub.geometry,
                        sort_group,
                        crate::model_render::SortOrigin::Fixed(transform.translation),
                    ),
                    aabb: *stat_aabb,
                    pivot: transform.transform_point(info.pivot),
                    fade: DoodadFade {
                        size: fade.size,
                        local_center: Vec3::ZERO,
                        sphere: Some((fade.center, fade.radius)),
                        no_fade: false,
                        cutout,
                        blend,
                        always_transparent: sub.geometry.always_transparent,
                    },
                    probe: probe_slot.is_some(),
                    anim_mat,
                });
                continue;
            }
            let mut card_entity = commands.spawn((
                Mesh3d(stat_mesh.clone()),
                MeshMaterial3d(cutout.clone()),
                Transform::from_translation(transform.transform_point(info.pivot)),
                ModelPart {
                    kind,
                    blend: sub.blend,
                },
                crate::model_render::EntityPathWhy(why),
                // The picker's triangles, as the render forms are `RENDER_WORLD`-only.
                crate::interact::PickMesh(sub.geometry.clone()),
                mesh_tag,
                card,
            ));
            if let Some(sort) = crate::model_render::M2BatchSort::card(
                &sub.geometry,
                sort_group,
                crate::model_render::SortOrigin::Fixed(transform.translation),
            ) {
                card_entity.insert(sort);
            }
            // The build-time Aabb, inserted here: `calculate_bounds` can race extraction of a
            // `RENDER_WORLD` form, and the exterior cull fails open without a bound.
            if let Some(aabb) = stat_aabb {
                card_entity.insert((*aabb, NoAutoAabb));
            }
            (card_entity.id(), Vec3::ZERO)
        } else {
            // A part spawns static with its skinned twin beside it; the draw gate swaps the twin in
            // at the placement's first wake. A part without a twin never promotes.
            let skinned_mesh = animated
                .then(|| forms.skin.and_then(|s| s.get(batch_idx)).cloned())
                .flatten();
            // A WMO batch on the entity path lights with its group's four lamps, whose slot its
            // tag carries (`0x7964a0`); the batches of one group here, at the one transform, share
            // it.
            let lamps = is_wmo
                .then(|| {
                    let scope =
                        *lamp_scope.get_or_insert_with(crate::lighting::WmoLampSlot::spawn_scope);
                    crate::lighting::WmoLampSlot::for_batch(scope, &sub.geometry)
                })
                .flatten();
            let mesh_tag = match &lamps {
                Some(l) => MeshTag(l.tag(mesh_tag.0)),
                None => mesh_tag,
            };
            let mut part_entity = commands.spawn((
                Mesh3d(stat_mesh.clone()),
                MeshMaterial3d(cutout.clone()),
                transform,
                ModelPart {
                    kind,
                    blend: sub.blend,
                },
                crate::model_render::EntityPathWhy(why),
                crate::interact::PickMesh(sub.geometry.clone()),
                mesh_tag,
            ));
            if let Some(lamps) = lamps {
                part_entity.insert(lamps);
            }
            if let Some(sort) = crate::model_render::M2BatchSort::of(&sub.geometry, sort_group) {
                part_entity.insert(sort);
            }
            // An animated placement's joints move the vertices away from the bind-pose bound, so
            // it widens to the authored all-animation box; a card, which follows its joint, needs
            // none. `NoAutoAabb` keeps the bound: `calculate_bounds` recomputes it on
            // `Changed<Mesh3d>`, and the lazy rig swaps in a twin of bind-pose geometry.
            if let Some(aabb) =
                cull_bound(stat_aabb.as_ref(), animated.then_some(anim_bound).flatten())
            {
                part_entity.insert((aabb, NoAutoAabb));
            }
            if let Some(sm) = skinned_mesh {
                part_entity.insert(crate::doodad_anim::SkinnedTwin {
                    skinned: sm,
                    stat: stat_mesh.clone(),
                });
                lazy_parts.push(part_entity.id());
            }
            let entity = part_entity.id();
            if let Some(root) = rig_root {
                commands
                    .entity(entity)
                    .insert(crate::rig_palette::RigPart(root));
                judged.push(entity);
            }
            (entity, local_center)
        };
        by_batch[batch_idx] = Some(entity);
        if classed && !judged.contains(&entity) {
            judged.push(entity);
        }
        // Says the payload is a probe slot, so the exterior-payload writer passes it by; cards too,
        // as `entity_shade` reaches a card by walking up from its owner.
        if probe_slot.is_some() {
            commands
                .entity(entity)
                .insert(crate::mesh_tag::InteriorProbePayload);
        }
        // On the entity-hosted lane the batch is lit by its own doodad def, not its host; set
        // here as only this site reaches every batch, cards included.
        if entity_hosted {
            let mut batch = commands.entity(entity);
            batch.insert(crate::entity_shade::DoodadDefLit);
            // Drawn with the groups that list the prop (`0x7bf7e4`).
            if let Some(room) = fade.room_tag() {
                batch.insert(room);
            }
        }
        // The scan marker, by the registration's own predicate, so `tick_anim_materials` visits
        // only marked parts. A batch whose colour alpha animates or dims gets its own sampler,
        // which the visibility authority composes into the tag and the full-alpha floor skip.
        if anim_mat {
            commands
                .entity(entity)
                .insert(crate::doodad_anim::AnimMatPart);
        }
        if let Some(anim) = &sub.alpha_anim {
            commands.entity(entity).insert(
                crate::doodad_anim::MatAnim::new(
                    anim.clone(),
                    m2.map(|(_, now)| now).unwrap_or_default(),
                    mat_frozen,
                )
                .on_doodad_host(arm),
            );
        }
        // `DoodadFade` lets the fade system drive the tag; a steady interior prop never fades, but
        // its batch blends while its own alpha is partial.
        if steady_interior_prop {
            if blend != cutout {
                commands
                    .entity(entity)
                    .insert(crate::model_fade::AlphaTwin {
                        steady: cutout,
                        blend,
                        zfill: None, // as for any placed doodad
                        always_transparent: sub.geometry.always_transparent,
                    });
            }
        } else {
            commands.entity(entity).insert(DoodadFade {
                size: fade.size,
                local_center: fade_center,
                sphere: (!entity_hosted).then_some((fade.center, fade.radius)),
                no_fade: fade.no_fade,
                cutout,
                blend,
                always_transparent: sub.geometry.always_transparent,
            });
        }
        // A following card despawns with its owner and must stay a world root: keep it out.
        if is_palette_billboard || sub.billboard.is_none() || card_owner.is_none() {
            out.push(entity);
        }
    }
    if !stored.is_empty() {
        // A model of cards alone keeps ribbons' fallback owner a real part: its cards spawn now.
        let ribbons = m2.is_some_and(|(m, _)| !m.ribbons.is_empty());
        if ribbons && out.is_empty() {
            out.extend(stored.iter().map(|c| c.spawn(commands).id()));
        } else {
            // Last in the list, so no site that takes the first entity picks the holder.
            out.push(
                commands
                    .spawn(crate::card_store::CardHolder::new(stored))
                    .id(),
            );
        }
    }
    // Animation runs while a submesh is drawn or, for a meshless host, while its gate admits it.
    let placement_host = host.map(|mut h| {
        let now = m2.map(|(_, now)| now).unwrap_or_default();
        // Mint the emitter and ribbon bones' anchors while the pose buffer is in hand.
        if let Some((m, _)) = m2 {
            for bone in m
                .emitters
                .iter()
                .map(|e| e.def.bone)
                .chain(m.ribbons.iter().map(|r| r.def.bone))
            {
                h.anchor(commands, bone);
            }
        }
        commands.entity(h.root).insert(DoodadAnimHost {
            meshes: std::mem::take(&mut judged),
            // The caller's gate itself, not a second construction of it.
            fade: fade.clone(),
            // Born unlinked and undrawn: this frame's culls and draw gate decide the state.
            linked: false,
            kept: true,
            active: false,
            drawn: false,
            parked_at: now,
        });
        // A prop its GameObject's groups list is visited by their culls, on a sphere placed through
        // the root. On any other mover `fade` is host-relative (`transform` is the prop's local
        // placement), so the gate re-places the model-space sphere through the root each frame.
        // Tested against the host-relative point, a transport's wheel parks with world rows frozen
        // where the boat was.
        if entity_hosted {
            let scale = transform.scale.max_element();
            let center = local_center;
            let radius = if scale > 0.0 { radius / scale } else { radius };
            let mut root = commands.entity(h.root);
            if fade.instance.is_some() {
                root.insert(crate::doodad_anim::ObjectProp { center, radius });
            } else {
                root.insert(crate::doodad_anim::MoverGate { center, radius });
            }
        }
        // The lazy rig, only with skinnable parts: an emitter-only host never takes a slot.
        if !lazy_parts.is_empty() {
            commands.entity(h.root).insert(crate::doodad_anim::LazyRig {
                bones: h.bones(),
                ibp: h.inverse_bindposes.clone(),
                parts: lazy_parts,
            });
        }
        let root = h.root;
        let anchors = h.finish(commands);
        PlacementHost { anchors, root, arm }
    });
    let placement_host = placement_host.or_else(|| {
        let root = synthetic_root?;
        if entity_hosted {
            let scale = transform.scale.max_element();
            commands
                .entity(root)
                .insert(crate::doodad_anim::ObjectProp {
                    center: local_center,
                    radius: if scale > 0.0 { radius / scale } else { radius },
                });
        }
        commands.entity(root).insert(DoodadAnimHost {
            meshes: judged,
            fade: fade.clone(),
            linked: false,
            kept: true,
            active: false,
            drawn: false,
            parked_at: 0.0,
        });
        Some(PlacementHost {
            anchors: Vec::new(),
            root,
            arm: None,
        })
    });
    SpawnedModel {
        entities: out,
        by_batch,
        host: placement_host,
        entity_batches,
        sort_group,
    }
}

/// Whether batches keep out of the static lanes, which draw bind pose, for a host now or at wake.
fn rides_host(hosted: bool, dormant: bool, wake_hosts: bool) -> bool {
    hosted || (dormant && wake_hosts)
}

/// `$WOW_BILLBOARD_CARDS=1`: every billboard batch stays a card, the palette lane's A/B and its
/// fallback.
fn billboard_cards() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_BILLBOARD_CARDS").is_some())
}

/// A placed submesh's cull bound: the bind-pose bound, unioned with the authored all-animation box
/// when animated. A union, as 152 of 9315 M2s author a box short of their own bind pose, which
/// the reference's circumsphere test swallows.
fn cull_bound(stat: Option<&Aabb>, anim: Option<Aabb>) -> Option<Aabb> {
    match (stat, anim) {
        (Some(s), Some(a)) => Some(Aabb::from_min_max(
            Vec3::from(s.min().min(a.min())),
            Vec3::from(s.max().max(a.max())),
        )),
        (Some(s), None) => Some(*s),
        (None, a) => a,
    }
}

/// Per batch, whether another batch of the model names the same skin section; a WMO batch (`None`)
/// never shares. Quadratic, as a model has tens of batches at most.
fn shared_geometry(sections: &[Option<u16>]) -> Vec<bool> {
    sections
        .iter()
        .map(|s| s.is_some() && sections.iter().filter(|o| *o == s).count() > 1)
        .collect()
}

/// Whether a placed batch wants a blend twin beside its authored material: a solid one, whose
/// placement `fades` with distance, or that is see-through of its own: its alpha can drop under 1, or
/// its base material blends (`0x821f32`-`0x821f68`).
fn needs_twin(blend: ModelBlend, fades: bool, own_alpha: bool) -> bool {
    matches!(blend, ModelBlend::Opaque | ModelBlend::AlphaTest) && (fades || own_alpha)
}

#[cfg(test)]
mod tests {
    /// A lit interior prop never fades, yet its solid batch blends at a partial alpha as any
    /// other does; a batch that blends or multiplies is its own twin.
    #[test]
    fn an_interior_props_solid_batch_with_its_own_alpha_takes_a_twin() {
        use super::{needs_twin, ModelBlend};
        for solid in [ModelBlend::Opaque, ModelBlend::AlphaTest] {
            assert!(needs_twin(solid, false, true), "{solid:?} indoors");
            assert!(!needs_twin(solid, false, false), "{solid:?} at full alpha");
            assert!(needs_twin(solid, true, false), "{solid:?} outdoors");
        }
        for own in [ModelBlend::Blend, ModelBlend::Mod, ModelBlend::Mod2x] {
            assert!(!needs_twin(own, true, true), "{own:?}");
        }
    }

    use super::*;

    /// `World\critter\birds\Bird01.m2` (`benilla-extract animboundscan`): a 1.2 × 1.8 × 0.23 yd
    /// bind-pose box and a 67 × 18 × 7 yd authored all-animation box.
    #[test]
    fn an_animated_placements_bound_covers_the_whole_flight_path() {
        // Bevy-space conversions of Bird01's two boxes (WoW (x,y,z) -> Bevy (-y, z, -x)).
        let bind = Aabb::from_min_max(
            Vec3::new(-0.863, 9.359, -3.536),
            Vec3::new(0.915, 9.586, -2.366),
        );
        let authored = Aabb::from_min_max(
            Vec3::new(-4.219, 8.816, -30.547),
            Vec3::new(13.571, 16.019, 36.605),
        );
        let widened = cull_bound(Some(&bind), Some(authored)).expect("a bound");
        // `Aabb` stores centre and half-extents, so the rebuilt corners need a float tolerance.
        const EPS: f32 = 1e-4;
        assert!((widened.min() - EPS).cmple(authored.min()).all());
        assert!((widened.max() + EPS).cmpge(authored.max()).all());
        // The bind-pose bound alone is ~37 yd short along the flight axis.
        assert!(authored.max().z - bind.max().z > 36.0);
    }

    #[test]
    fn a_short_authored_box_never_shrinks_the_bound() {
        let bind = Aabb::from_min_max(Vec3::splat(-5.0), Vec3::splat(5.0));
        let authored = Aabb::from_min_max(Vec3::new(-40.0, -1.0, -1.0), Vec3::new(40.0, 1.0, 1.0));
        let b = cull_bound(Some(&bind), Some(authored)).expect("a bound");
        assert!(Vec3::from(b.min()).abs_diff_eq(Vec3::new(-40.0, -5.0, -5.0), 1e-4));
        assert!(Vec3::from(b.max()).abs_diff_eq(Vec3::new(40.0, 5.0, 5.0), 1e-4));
    }

    #[test]
    fn a_static_placement_keeps_its_per_batch_bound() {
        let bind = Aabb::from_min_max(Vec3::splat(-1.0), Vec3::splat(1.0));
        let b = cull_bound(Some(&bind), None).expect("a bound");
        assert!(Vec3::from(b.min()).abs_diff_eq(Vec3::splat(-1.0), 1e-4));
        assert!(Vec3::from(b.max()).abs_diff_eq(Vec3::splat(1.0), 1e-4));
    }

    #[test]
    fn a_dormant_placement_keeps_the_batches_its_wake_will_rig() {
        assert!(rides_host(true, false, true), "awake: the host itself");
        assert!(rides_host(false, true, true), "asleep: the wake's host");
        assert!(!rides_host(false, true, false), "a static model diverts");
        assert!(!rides_host(false, false, false), "no host, no reason");
    }

    /// The ballista's shape: section 10 drawn twice (base and shine), section 4 once.
    #[test]
    fn both_batches_of_a_shared_section_are_flagged() {
        let flags = shared_geometry(&[Some(4), Some(10), Some(10), Some(7)]);
        assert_eq!(flags, vec![false, true, true, false]);
    }

    /// WMO batches carry no section, and `None == None` must not count as sharing one.
    #[test]
    fn section_less_batches_never_share() {
        assert_eq!(shared_geometry(&[None, None, None]), vec![false; 3]);
        assert_eq!(
            shared_geometry(&[None, Some(0), Some(0), None]),
            vec![false, true, true, false]
        );
    }

    /// Spawns a one-batch map doodad with no animation, under def flag `0x800` or not, and answers
    /// its batches with what its host judges.
    fn spawned(no_fade: bool, dormant: bool) -> (SpawnedModel, World) {
        spawned_in(World::new(), no_fade, dormant, None)
    }

    /// [`spawned`] in `world`, or as the glow card of an object's prop that `hosted`'s groups list,
    /// following its anchor.
    fn spawned_in(
        world: World,
        no_fade: bool,
        dormant: bool,
        hosted: Option<(crate::wmo_portal::WmoGroupVis, Entity)>,
    ) -> (SpawnedModel, World) {
        let (spawned, world, _) = spawned_with(world, no_fade, dormant, hosted, |_| {});
        (spawned, world)
    }

    /// [`spawned_in`] with the batch as `edit` leaves it, and the UV lane it registered on.
    fn spawned_with(
        mut world: World,
        no_fade: bool,
        dormant: bool,
        hosted: Option<(crate::wmo_portal::WmoGroupVis, Entity)>,
        edit: impl FnOnce(&mut ModelSubmesh),
    ) -> (SpawnedModel, World, crate::doodad_anim::UvAnimMaterials) {
        use bevy::ecs::system::RunSystemOnce;
        // A store of its own: a built material parks by id for the whole process.
        world.insert_resource(crate::model_render::tests::materials_with_own_ids());
        let mut model = crate::particles::animate_list_tests::recursion_model(Vec::new());
        model.submeshes = vec![crate::model_forms::tests::sub(3)];
        edit(&mut model.submeshes[0]);
        if hosted.is_some() {
            model.submeshes[0].billboard = Some(benilla_assets::BillboardInfo {
                pivot: Vec3::ZERO,
                bone: 0,
                kind: benilla_formats::BillboardKind::Spherical,
                scale_anim: None,
                seq_translations: Vec::new(),
            });
        }
        let spawned = world
            .run_system_once(
                move |mut commands: Commands, mut materials: ResMut<Assets<WowModelMaterial>>| {
                    let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
                    let light = Buffer::from(device.create_buffer(&wgpu::BufferDescriptor {
                        label: None,
                        size: 16,
                        usage: wgpu::BufferUsages::STORAGE,
                        mapped_at_creation: false,
                    }));
                    struct AcceptAllGx;
                    impl crate::interact::PickSource for AcceptAllGx {
                        fn cast_objects(
                            &self,
                            _: Ray3d,
                            _: bool,
                            _: &mut Vec<(
                                std::sync::Arc<crate::interact::WorldObject>,
                                crate::interact::RayHit,
                            )>,
                        ) {
                        }
                    }
                    impl crate::static_gx::StaticGxPass for AcceptAllGx {
                        fn as_any(&self) -> &dyn std::any::Any {
                            self
                        }
                        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                            self
                        }
                        fn divert(&mut self, _: crate::static_gx::GxBatch<'_>) -> bool {
                            true
                        }
                        fn tally_prop_declined(&mut self, _: bool) {}
                        fn undrawn_regions(&self) -> usize {
                            0
                        }
                        fn release_owner(&mut self, _: (i32, i32)) {}
                        fn flush_now(&mut self) {}
                        fn clear(&mut self) {}
                        fn has_wmo_region(&self, _: Entity) -> bool {
                            false
                        }
                        fn cast_doodad_occluders(&self, _: Ray3d, _: f32) -> Option<f32> {
                            None
                        }
                        fn wmo_census(&self) -> (usize, usize, usize) {
                            (0, 0, 0)
                        }
                        fn draw_census(&self) -> (usize, usize, usize) {
                            (0, 0, 0)
                        }
                    }
                    let mut gx = crate::static_gx::StaticGxHandle(Box::new(AcceptAllGx));
                    let mut fade = crate::particles::EmitterFade::sphere(1.0, Vec3::ZERO);
                    fade.no_fade = no_fade;
                    fade.room = hosted.as_ref().map(|(room, _)| room.clone());
                    let on_map = hosted.is_none();
                    let mut uv_reg = crate::doodad_anim::UvAnimMaterials::default();
                    let spawned = spawn_model_entities(
                        &mut commands,
                        &mut MaterialCache::default(),
                        &mut materials,
                        &light,
                        &model.submeshes,
                        crate::model_forms::FormSlices {
                            stat: &[(Handle::default(), None)],
                            skin: None,
                            billboard: None,
                        },
                        Transform::IDENTITY,
                        &std::sync::Arc::new(crate::interact::WorldObject {
                            kind: crate::model_render::ModelKind::Doodad,
                            label: "World\\test\\fence.m2".into(),
                            id: 7,
                            detail: String::new(),
                        }),
                        ShadeSel::Matte,
                        None,
                        Some(&fade),
                        1.0,
                        Vec3::ZERO,
                        None,
                        Some((&model, 0.0)),
                        &mut uv_reg,
                        &mut Default::default(),
                        &mut Default::default(),
                        !on_map,
                        hosted.as_ref().map(|&(_, anchor)| anchor),
                        None,
                        on_map.then_some((
                            &mut gx,
                            crate::static_gx::GxSite::Doodad { owner: (0, 0) },
                        )),
                        if dormant {
                            SpawnMode::DivertOnly
                        } else {
                            SpawnMode::Full
                        },
                    );
                    (spawned, uv_reg)
                },
            )
            .unwrap();
        let (spawned, uv_reg) = spawned;
        (spawned, world, uv_reg)
    }

    /// Def flag `0x800` leaves the cut to the class of the chunk's cull (`0x7999bc`), so the
    /// doodad's batches ride a host that cull judges, not a lane that cuts by its own distance.
    #[test]
    fn an_unanimated_no_feather_doodad_rides_a_host_its_chunks_cull_judges() {
        let (bare, _) = spawned(false, false);
        assert!(bare.host.is_none() && bare.by_batch == [None], "baked");
        let (classed, world) = spawned(true, false);
        let batch = classed.by_batch[0].expect("an entity");
        let host = world
            .get::<DoodadAnimHost>(classed.host.expect("a host").root)
            .unwrap();
        assert_eq!(host.batches(), [batch]);
        assert!(host.fade.no_fade);
        let (asleep, _) = spawned(true, true);
        assert!(asleep.host.is_none() && asleep.by_batch == [None]);
        assert_eq!(asleep.entity_batches, [true], "left for its wake");
    }

    /// Every batch of an object's prop is drawn with the groups that list it (`0x7bf7e4`), a glow
    /// card that follows its anchor among them.
    #[test]
    fn a_glow_card_is_drawn_with_its_props_groups() {
        let mut world = World::new();
        let instance = world.spawn_empty().id();
        let anchor = world.spawn(Transform::IDENTITY).id();
        let room = crate::wmo_portal::WmoGroupVis {
            instance,
            groups: [3].into(),
        };
        let (prop, world) = spawned_in(world, false, false, Some((room, anchor)));
        let card = prop.by_batch[0].expect("an entity");
        assert!(world.get::<BillboardCard>(card).is_some());
        let tag = world.get::<crate::wmo_portal::WmoGroupVis>(card).unwrap();
        assert_eq!((tag.instance, &*tag.groups), (instance, &[3][..]));
    }

    /// A quarter turn about z over 2 s in slot 0, keyed by sequence (`gseq == false`), as the
    /// Coilfang lights and the rune crystal key theirs.
    fn quarter_turn() -> std::sync::Arc<benilla_formats::SeqLoops<[f32; 4]>> {
        let r = std::f32::consts::FRAC_1_SQRT_2;
        std::sync::Arc::new(
            benilla_formats::SeqLoops::new(vec![Some(benilla_formats::KeyAnim {
                period: 2.0,
                step: false,
                wrap: true,
                gseq: false,
                keys: vec![(0.0, [0.0, 0.0, 0.0, 1.0]), (2.0, [0.0, 0.0, r, r])],
            })])
            .expect("one animating slot"),
        )
    }

    /// Half size and back over 2 s in slot 0.
    fn pulse() -> std::sync::Arc<benilla_formats::SeqLoops<[f32; 2]>> {
        std::sync::Arc::new(
            benilla_formats::SeqLoops::new(vec![Some(benilla_formats::UvAnim {
                period: 2.0,
                step: false,
                wrap: true,
                gseq: false,
                keys: vec![(0.0, [1.0, 1.0]), (1.0, [0.5, 0.5]), (2.0, [1.0, 1.0])],
            })])
            .expect("one animating slot"),
        )
    }

    /// The batch's entity, its registered materials and their affine rows at `t`, checked
    /// against the sampled loops: the world lane must carry what 12340 builds for every model
    /// (`0x82d7ab`-`0x82d8c7`), the rotation and scale beside the translation.
    fn assert_turns_on_the_world_lane(
        edit: impl FnOnce(&mut ModelSubmesh),
        rot: Option<&benilla_formats::SeqLoops<[f32; 4]>>,
        scale: Option<&benilla_formats::SeqLoops<[f32; 2]>>,
    ) -> crate::doodad_anim::UvAnimMaterials {
        let (spawned, world, uv_reg) = spawned_with(World::new(), false, false, None, edit);
        let batch = spawned.by_batch[0].expect("an entity, not baked into the static pass");
        assert!(
            world
                .get::<crate::doodad_anim::AnimMatPart>(batch)
                .is_some(),
            "marked, so the tick samples it"
        );
        assert!(!uv_reg.0.is_empty(), "registered on the UV lane");
        let materials = world.resource::<Assets<WowModelMaterial>>();
        for (id, entry) in &uv_reg.0 {
            for t in [0.0f32, 0.5, 1.0, 1.5] {
                let (slot, row) = entry.affine(t, f64::from(t), None).expect("an affine row");
                let q = rot
                    .and_then(|r| r.seq(None))
                    .map_or([0.0, 0.0, 0.0, 1.0], |l| l.sample(t));
                let s = scale
                    .and_then(|r| r.seq(None))
                    .map_or([1.0, 1.0], |l| l.sample(t));
                assert_eq!(row, crate::mat_anim_table::affine_row(q, s), "at {t} s");
                let wired = crate::model_render::lazy::with_material(materials, *id, |m| {
                    m.extension.anim_slots.z
                });
                assert_eq!(wired, Some(f32::from(slot)), "the material reads that row");
            }
        }
        uv_reg
    }

    /// A placed doodad whose texture transform only turns (`G_ScryingBowl.m2`, the rune crystal,
    /// the Coilfang lights) is drawn as an entity and turns. It had no row, so it was baked into
    /// the static pass, or merged, and stood still.
    #[test]
    fn a_rotate_only_doodad_batch_turns_on_the_world_lane() {
        let rot = quarter_turn();
        let reg = assert_turns_on_the_world_lane(
            |sub| sub.uv_rot_seq = Some(rot.clone()),
            Some(&rot),
            None,
        );
        let entry = reg.0.values().next().expect("an entry");
        // Halfway, a quarter turn has gone 45°.
        let (_, row) = entry.affine(1.0, 1.0, None).expect("an affine row");
        assert!(row[1] > 0.6 && row[1] < 0.75, "{row:?}");
        // No translation: its row is zero, the seed too.
        assert_eq!(entry.delta(1.0, 1.0, None), [0.0; 4]);
    }

    /// The rune crystal's turn (`G_ScourgeRuneCircleCrystal.m2`, transform 0: five linear keys a
    /// quarter turn apart over 3333 ms) turns its texture without shrinking it, because 12340
    /// normalises the lerped quaternion (`0x982570`). Its glyphs are a ring of the texture
    /// between radii 0.43 and 0.49, which the batch's UVs (0.435 to 0.498) cover exactly. A raw
    /// lerp shrinks the turn to `√(1 − 4z²(1 − |q|²))` of the size, 0.749 at its least, so for
    /// about 1.05 s of each loop (1.03 to 1.55 s and 1.78 to 2.30 s) the batch samples only the
    /// empty middle and draws nothing. 12340's sizes stay within 2e-3 of 1 between 0.4 and 2.9 s.
    #[test]
    fn the_rune_crystals_turn_keeps_its_glyphs_on_the_world_lane() {
        let r = std::f32::consts::FRAC_1_SQRT_2;
        let rot = std::sync::Arc::new(
            benilla_formats::SeqLoops::new(vec![Some(benilla_formats::KeyAnim {
                period: 3.333,
                step: false,
                wrap: true,
                gseq: false,
                keys: vec![
                    (0.0, [0.0, 0.0, 0.0, 1.0]),
                    (0.833, [0.0, 0.0, r, r]),
                    (1.667, [0.0, 0.0, 1.0, 0.0]),
                    (2.5, [0.0, 0.0, r, -r]),
                    (3.333, [0.0, 0.0, 0.0, -1.0]),
                ],
            })])
            .expect("one animating slot"),
        );
        let reg = assert_turns_on_the_world_lane(
            |sub| sub.uv_rot_seq = Some(rot.clone()),
            Some(&rot),
            None,
        );
        for entry in reg.0.values() {
            // The capture's three shots fall 1.0, 1.5 and 2.0 s into the loop.
            for t in [0.4f32, 1.0, 1.25, 1.5, 2.0, 2.1, 2.9] {
                let (_, row) = entry.affine(t, f64::from(t), None).expect("an affine row");
                let size = (1.0 + row[0]).hypot(row[1]);
                // 12340's approximation keeps 0.9985 to 0.9999 of the size here; a raw lerp
                // keeps 0.82 at 1.5 s and 0.75 at 2.0 s.
                assert!((size - 1.0).abs() < 2e-3, "size {size} at {t} s: {row:?}");
            }
        }
    }

    /// A scale-only transform (the Netherstorm biodomes, `Coldarra`'s camouflage bubbles) too.
    #[test]
    fn a_scale_only_doodad_batch_scales_on_the_world_lane() {
        let scale = pulse();
        let reg = assert_turns_on_the_world_lane(
            |sub| sub.uv_scale_seq = Some(scale.clone()),
            None,
            Some(&scale),
        );
        let (_, row) = reg
            .0
            .values()
            .next()
            .unwrap()
            .affine(1.0, 1.0, None)
            .unwrap();
        assert_eq!(row, [0.0, 0.0, -0.5, -0.5], "half size at 1 s");
    }

    /// A constant translation beside a turn keeps its offset: the row it hangs on is measured from
    /// the seed, so it stays zero. A moving one scrolls under the turn on the same clock.
    #[test]
    fn a_turn_keeps_the_translation_it_rides_on() {
        let rot = quarter_turn();
        let held = std::sync::Arc::new(benilla_formats::UvAnim {
            period: 0.0,
            step: false,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, [0.25, 0.0])],
        });
        let reg = assert_turns_on_the_world_lane(
            |sub| {
                sub.uv_rot_seq = Some(rot.clone());
                sub.uv_anim = Some(held.clone());
            },
            Some(&rot),
            None,
        );
        for entry in reg.0.values() {
            assert_eq!(entry.seed, [0.25, 0.0]);
            assert_eq!(
                entry.delta(1.3, 1.3, None),
                [0.0; 4],
                "the offset is the seed"
            );
        }
        let scroll = std::sync::Arc::new(benilla_formats::UvAnim {
            period: 2.0,
            step: false,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, [0.0, 0.0]), (2.0, [1.0, 0.0])],
        });
        let reg = assert_turns_on_the_world_lane(
            |sub| {
                sub.uv_rot_seq = Some(rot.clone());
                sub.uv_anim = Some(scroll.clone());
            },
            Some(&rot),
            None,
        );
        for entry in reg.0.values() {
            assert_eq!(entry.delta(0.5, 0.5, None), [0.25, 0.0, 0.0, 0.0]);
        }
    }

    /// A translation alone keeps no affine row, and a static batch is still baked.
    #[test]
    fn a_batch_that_only_scrolls_or_holds_takes_no_affine_row() {
        let scroll = std::sync::Arc::new(benilla_formats::UvAnim {
            period: 2.0,
            step: false,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, [0.0, 0.0]), (2.0, [1.0, 0.0])],
        });
        let (spawned, _, reg) = spawned_with(World::new(), false, false, None, |sub| {
            sub.uv_anim = Some(scroll)
        });
        assert!(spawned.by_batch[0].is_some());
        assert!(reg.0.values().all(|e| e.affine(1.0, 1.0, None).is_none()));
        let (still, _, reg) = spawned_with(World::new(), false, false, None, |_| {});
        assert_eq!(still.by_batch, [None], "baked");
        assert!(reg.0.is_empty());
    }
}
