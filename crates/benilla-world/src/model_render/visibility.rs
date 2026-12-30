//! The one model `Visibility` authority: dev toggles, the far-clip wall, the distance fade, the
//! portal PVS and the exterior window gate compose in one system, after the batch-alpha writers:
//! it skips a batch whose full alpha (model instance alpha × colour alpha × weight) is below the
//! reference's floor (`0x821ea3`-`0x821efd`, `0x9e8cd0`).

use bevy::camera::primitives::Aabb;
use bevy::mesh::MeshTag;
use bevy::prelude::*;

use super::{blend_index, kind_index, BaseModelPart, ModelKind, ModelPart};
use crate::dev_state::DebugState;
use crate::model_fade::{
    doodad_fade_alpha, DoodadFade, FadeMaterials, PendingAppearFade, RenderFade,
};
use crate::scene_draw::Walked;
use crate::view::ViewDistance;
use crate::view::WorldCamera;
use crate::wmo_portal::{WmoGroupVis, WmoPortalInstance};
use benilla_assets::materials::WowModelMaterial;

#[cfg(feature = "dev")]
pub(crate) mod trace;

/// One part's row for [`apply_model_visibility`].
type PartRow = (
    Entity,
    &'static ModelPart,
    &'static GlobalTransform,
    &'static mut Visibility,
    Option<&'static DoodadFade>,
    Option<&'static mut MeshTag>,
    Option<&'static mut MeshMaterial3d<WowModelMaterial>>,
    Option<&'static Aabb>,
    Option<&'static WmoGroupVis>,
    (
        Option<&'static crate::doodad_anim::MatAnim>,
        Option<&'static crate::model_fade::AlphaTwin>,
    ),
    Option<&'static BaseModelPart>,
    Has<crate::exterior_cull::ExteriorScene>,
    Has<super::FarSideOfWater>,
    Option<&'static crate::billboard::BillboardCard>,
    (
        Option<&'static super::M2BatchSort>,
        Option<&'static ChildOf>,
        Option<&'static FadeMaterials>,
        Option<&'static RenderFade>,
        Option<&'static PendingAppearFade>,
        Option<&'static crate::scene_list::SceneKept>,
        Option<&'static super::WaterlineClip>,
        Has<super::park::ParkedMesh>,
    ),
);

/// Whether the camera, the windows and the rooms judge the batch: a doodad's, a building's or one of
/// the exterior scene. A body's turns with its own cull, or is named as it changes.
fn placed(row: &bevy::ecs::query::QueryItem<'_, '_, PartRow>) -> bool {
    let (_, part, .., group_vis, _, _, exterior, _, _, _) = row;
    matches!(part.kind, ModelKind::Doodad | ModelKind::Wmo) || group_vis.is_some() || *exterior
}

/// How many walks a left-out doodad's batch waits for its turn to be judged for its parking, which
/// waits half a second itself. A performance deviation: 12340 reaches no batch of a model its culls
/// left out (`0x821a20` walks the linked ones).
const LEFT_OUT_TURN: u32 = 32;

/// The read-only inputs [`apply_model_visibility`] shares across its parallel part walk.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct VisInputs<'w> {
    time: Res<'w, Time>,
    debug: Res<'w, DebugState>,
    view: Res<'w, ViewDistance>,
    windows: Res<'w, crate::wmo_portal::ExteriorWindows>,
    // The camera's own building is not exterior scene: the reference draws it through the interior
    // portal walk, never the per-window exterior populate.
    claim: Res<'w, crate::wmo_portal::CameraInteriorClaim>,
    // `projectedTextures`, and the effect roots that draw their projected batches regardless.
    projected: Res<'w, crate::view::ProjectedTextures>,
    casts: Res<'w, crate::ext_shadow::EntityCasts>,
}

/// Shows or hides each model submesh. A doodad or WMO part is culled once its bound lies wholly
/// past the far-clip wall ([`crate::view::within_farclip`]), so a straddler dissolves through the
/// per-pixel wall. Writes only on a flip.
#[allow(clippy::type_complexity)]
pub(super) fn apply_model_visibility(
    inputs: VisInputs,
    cam: Query<(&GlobalTransform, &Projection), With<WorldCamera>>,
    instances: Query<&WmoPortalInstance>,
    // Read-only: this system owns the `DoodadFade` handle pick, and the far side composes into it.
    far_twins: Res<super::FarSideTwins>,
    // The verdict on the body over a batch, each read once a walk; and what the walk leaves to the
    // draws, for their fills.
    (scene, mut bodies, mut shown): (
        // Off the batches and surfaces this system writes.
        crate::scene_draw::SceneShown<(Without<ModelPart>, Without<WmoGroupVis>)>,
        Local<crate::scene_draw::BodyVerdicts>,
        ResMut<crate::scene_draw::ShownParts>,
    ),
    forced_roots: Query<(), With<super::ForcedProjection>>,
    // Active parts (unparked, or parked with dynamic `MatAnim` / `BillboardCard` / `RenderFade`
    // state) are judged every frame: the reference reads the model alpha every frame
    // (`0x821ea3`-`0x821efd`). Static parked parts (~18k in a city) are already `Visibility::Hidden`
    // and need re-judging only when camera, farclip, portal PVS, exterior windows, shadow bands or
    // debug toggles move, when the part itself moved or its instance alpha changed, or when the
    // verdict on its body turned, as a change under a left-out body is not judged.
    mut active_parts: Query<
        PartRow,
        (
            Or<(
                Without<super::park::ParkedMesh>,
                With<crate::doodad_anim::MatAnim>,
                With<crate::billboard::BillboardCard>,
                With<RenderFade>,
            )>,
            // A model frame's parts are its scene's, never the world's.
            Without<crate::scene_list::FrameSceneMember>,
        ),
    >,
    mut parked_static: Query<
        PartRow,
        (
            With<super::park::ParkedMesh>,
            Without<crate::doodad_anim::MatAnim>,
            Without<crate::billboard::BillboardCard>,
            Without<RenderFade>,
            Without<crate::scene_list::FrameSceneMember>,
        ),
    >,
    // Parked static parts that moved this frame: a doodad riding a transport parks while the ship
    // is far off and must unpark as it sails in under a still camera.
    moved_parked: Query<
        Entity,
        (
            With<super::park::ParkedMesh>,
            Without<crate::doodad_anim::MatAnim>,
            Without<crate::billboard::BillboardCard>,
            Without<RenderFade>,
            Changed<GlobalTransform>,
        ),
    >,
    // Parked static parts whose instance alpha moved this frame (the aura and self writers rewrite
    // `FadeMaterials::instance_alpha`): they are re-judged on it under a still camera, as
    // `0x821ea3`-`0x821efd` reads the model alpha every frame.
    changed_fade_parts: Query<
        Entity,
        (
            With<super::park::ParkedMesh>,
            Without<crate::doodad_anim::MatAnim>,
            Without<crate::billboard::BillboardCard>,
            Without<RenderFade>,
            Changed<FadeMaterials>,
        ),
    >,
    // A parked base-model part whose hide flag moved this frame (the unit pre-animate writes it)
    // is re-judged under a still camera, as the draw walk reads the model flag every frame.
    changed_base_model: Query<
        Entity,
        (
            With<super::park::ParkedMesh>,
            Without<crate::doodad_anim::MatAnim>,
            Without<crate::billboard::BillboardCard>,
            Without<RenderFade>,
            Changed<BaseModelPart>,
        ),
    >,
    // A ramp or pending appear fade dropped from a parked part leaves its alpha inputs changed
    // without a component write to read.
    mut removed_render_fade: RemovedComponents<RenderFade>,
    mut removed_pending_appear: RemovedComponents<PendingAppearFade>,
    changed_instances: Query<(), Changed<WmoPortalInstance>>,
    mut last_static_key: Local<Option<(Option<Vec3>, Option<Vec3>, f32, bool)>>,
    // A building's MLIQ surfaces: a `WmoGroupVis` but no `ModelPart`, so none of the submesh
    // rules. A query here rather than a second writer, so a culled room's water goes with it.
    mut group_only: Query<
        (
            &WmoGroupVis,
            &mut Visibility,
            &GlobalTransform,
            Option<&Aabb>,
            Has<crate::exterior_cull::ExteriorScene>,
            Option<&mut MeshTag>,
        ),
        Without<ModelPart>,
    >,
) {
    let m = &inputs.debug.models;
    let now = inputs.time.elapsed_secs();
    let cam_view = cam.iter().next();
    let cam_t = cam_view.as_ref().map(|(t, _)| t);
    let cam_pos = cam_t.map(|t| t.translation());
    let cam_fwd = cam_t.map(|t| Vec3::from(t.forward()));
    let gate = crate::exterior_cull::ExteriorGate::build(&inputs.windows, cam_view);
    // The placement the camera stands in, exempt from its own window gate.
    let own_instance = inputs.claim.0.map(|c| c.room.instance);
    // Parallel over the resident model submeshes (~29k in a city); every write is change-gated.
    let owed = shown.owed();
    shown.begin();
    bodies.begin();
    let bodies = &*bodies;
    let turn = bodies.walk();
    let judge = |(
        entity,
        part,
        xf,
        mut vis,
        fade,
        tag,
        mat,
        aabb,
        group_vis,
        (mat_anim, alpha_twin),
        base_model,
        exterior,
        far_side,
        card,
        (batch_sort, parent, fade_mats, render_fade, pending_appear, kept, waterline, _),
    ): bevy::ecs::query::QueryItem<'_, '_, PartRow>|
     -> Walked {
        // Cheapest rejections first: when hidden, skip the remaining tests, `MeshTag` updates,
        // and material twin swaps on the ~20k hidden/parked parts in a city.
        let hide = |vis: &mut Mut<Visibility>| {
            if **vis != Visibility::Hidden {
                **vis = Visibility::Hidden;
            }
        };

        if !m.kind_visible[kind_index(part.kind)] || !m.blend_visible[blend_index(part.blend)] {
            hide(&mut vis);
            return Walked::Undrawn;
        }
        // The draw walks the models the culls linked (`0x821c7f`), and a shadow map gathers its own:
        // a map entity by its box (`0x7bb9d0`), a doodad or a map object into the bands. A batch of
        // none of those is judged on the frame a cull keeps it.
        let body = crate::scene_draw::body_of(card, parent);
        let over = body.map(|b| bodies.of(b, || scene.judge(b)));
        // A billboard card draws only while its model does. Entity-lane cards only: a placement's
        // card is `ExteriorScene` and gated below. An unreadable owner fails open, as that is
        // `face_billboards`' despawn case.
        let shown_over = over.is_none_or(|v| v.shown);
        if !exterior && !shown_over && card.is_some_and(|c| c.follows().is_some()) {
            hide(&mut vis);
            return Walked::Undrawn;
        }
        let distance_culled = matches!(part.kind, ModelKind::Doodad | ModelKind::Wmo);
        let kept = kept.is_none_or(|k| k.0) && over.is_none_or(|v| v.kept);
        let cast = if distance_culled {
            inputs.casts.bands()
        } else {
            over.is_none_or(|v| v.taken)
        };
        let left_out = !shown_over || !(kept || cast);
        // A left-out doodad's batch still takes its turn below: its range, fade or window hides it,
        // which is what parks it ([`super::park`]).
        if left_out
            && (part.kind != ModelKind::Doodad
                || entity.index_u32().wrapping_add(turn) % LEFT_OUT_TURN != 0)
        {
            return Walked::LeftOut;
        }
        // The unit's base model flag `0x4000` (`0x73e3e1`-`0x73e3fe`): the scene's draw walk skips
        // the model's batches (`0x821c7f`-`0x821c86`); attached models carry no flag.
        if base_model.is_some_and(|b| b.hidden) {
            hide(&mut vis);
            return Walked::Undrawn;
        }
        // The batch's full alpha is the instance alpha times the colour-alpha × weight tracks,
        // and the reference skips it below 0.0001 (`0x821ea3`-`0x821efd`, the constant `0x9e8cd0`;
        // an equal value draws). A pending appear ramp holds the part at 0; an armed one runs its
        // `RenderFade` curve; the unit, aura and self writers leave theirs in `instance_alpha`.
        let mat_factor = mat_anim.map_or(1.0, |m| m.current);
        let instance = if pending_appear.is_some() {
            0.0
        } else {
            fade_mats.map_or(1.0, |f| f.instance_alpha)
                * render_fade.map_or(1.0, |f| f.alpha_now(now))
        };
        if mat_factor <= 0.0 || instance <= 0.0 {
            hide(&mut vis);
            return Walked::Undrawn;
        }
        // A projected batch draws only under `projectedTextures` or a forcing model
        // (the world's projected-texture callback, `0x77f500`).
        let projection_off = !inputs.projected.0
            && batch_sort.is_some_and(|s| s.key.projected)
            && part.kind != ModelKind::GameObject
            && !parent.is_some_and(|p| forced_roots.contains(p.parent()));
        if projection_off {
            hide(&mut vis);
            return Walked::Undrawn;
        }
        // Single lookup for both the WMO portal PVS gate and the interior-fog flag.
        let inst = group_vis.and_then(|gv| instances.get(gv.instance).ok());
        if m.portal_cull && group_vis.is_some_and(|gv| inst.is_some_and(|i| !gv.drawn_by(i))) {
            hide(&mut vis);
            return Walked::Undrawn;
        }
        // `farclip` culls doodads and WMOs only: units and GameObjects come range-limited from
        // the server's visibility stream. Reuse the cached static placement sphere when present.
        if let (true, Some(c), Some(fwd)) = (distance_culled, cam_pos, cam_fwd) {
            let (center, radius) = match fade.and_then(|f| f.sphere) {
                Some(s) => s,
                None => match aabb {
                    Some(a) => (
                        xf.transform_point(Vec3::from(a.center)),
                        Vec3::from(a.half_extents).length() * xf.affine().matrix3.x_axis.length(),
                    ),
                    None => (xf.translation(), 0.0),
                },
            };
            if !crate::view::within_farclip(inputs.view.farclip, c, fwd, center, radius) {
                hide(&mut vis);
                return Walked::Undrawn;
            }
        }
        // The size-levelled distance fade ([`crate::model_fade`]), measured to the placed
        // box's centre.
        let fade_alpha = match (fade, cam_pos) {
            (Some(f), Some(c)) => {
                let center = f
                    .sphere
                    .map_or_else(|| xf.transform_point(f.local_center), |(p, _)| p);
                let dist = center.distance(c);
                // Def flag `0x800` (`0x791d65`/`0x791d6a`) skips the feather (`0x791d5a`), and the
                // class of the cull that visits the doodad cuts it (`0x7999bc`).
                if f.no_fade {
                    1.0
                } else {
                    doodad_fade_alpha(f.size, dist)
                }
            }
            _ => 1.0,
        };
        let alpha = fade_alpha * instance * mat_factor;
        if !benilla_formats::batch_draws(alpha) {
            hide(&mut vis);
            return Walked::Undrawn;
        }
        // Inside a WMO, exterior content draws only through a portal window; untagged content
        // (units, GameObjects) and the camera's own building are exempt. A doodad part takes its
        // placement's sphere, so the placement draws whole; anything else its own box.
        let own_building = group_vis.is_some_and(|gv| Some(gv.instance) == own_instance);
        let exterior_ok = !exterior
            || own_building
            || match fade.and_then(|f| f.sphere) {
                Some((center, radius)) => gate.admits_sphere(center, radius),
                None => gate.admits(xf, aabb),
            };
        if !exterior_ok {
            hide(&mut vis);
            return Walked::Undrawn;
        }

        // `Inherited`, not `Visible`, so a hidden parent root still hides its children.
        if *vis != Visibility::Inherited {
            *vis = Visibility::Inherited;
        }
        if left_out {
            return Walked::Undrawn;
        }

        // The same flood picks the fog: the group drawer and the group-doodad drawer push the
        // interior triple only under the per-group. `None` off-WMO leaves the bit to the entity
        // classifier.
        let room_fog = group_vis.map(|gv| inst.is_some_and(|i| gv.interior_fogged_by(i)));

        // The two tag fields this system owns, in one read-modify-write: the alpha (fade ×
        // what the material leaves of its factor) for `DoodadFade` holders and every non-unit `MatAnim`, lit interior
        // props included (their probe payload keeps bits 0..=15 as alpha), and the room's
        // interior-fog bit. The unit lane's alpha is `entities::apply_unit_mat_alpha`'s.
        if let Some(mut tag) = tag {
            let mut bits = tag.0;
            if fade.is_some() || mat_anim.is_some_and(|m| !m.composes_unit_tag()) {
                // `with_alpha` keeps a visible card dimmed to 0 off the `MeshTag == 0` opaque
                // sentinel.
                let factor = mat_anim.map_or(1.0, |m| m.factor);
                bits = crate::mesh_tag::with_alpha(bits, fade_alpha * instance * factor);
            }
            if let Some(on) = room_fog {
                bits = crate::mesh_tag::with_interior_fog(bits, on);
            }
            if tag.0 != bits {
                tag.0 = bits;
            }
        }
        if let Some((steady, blend, always_transparent)) = fade
            .map(|f| (&f.cutout, &f.blend, f.always_transparent))
            .or(alpha_twin.map(|t| (&t.steady, &t.blend, t.always_transparent)))
        {
            if let Some(mut mat) = mat {
                // The reference sorts a batch into the transparent pass on its full alpha
                // (`A = fade × colourAlpha × weight`, `0x821a20`), not on the distance fade alone,
                // where an opaque batch draws alpha-blended by the pass's blend table (`0x81fe90`):
                // a steady doodad whose batch alpha sits below 1 (`BF2_OilSlick_02`'s constant 0.2)
                // blends at rest.
                // The transparent pick reads the full product `A` (`0x821f4c`-`0x821f68`), and a
                // base material blending above AlphaKey is transparent at every alpha
                // (`0x821f32`-`0x821f4c`).
                let blended = always_transparent || is_partial_alpha(alpha);
                let base = if blended { blend } else { steady };
                // A feathering doodad beyond the water plane takes its pick's far twin
                // (`sky_order::FAR_SIDE_BIAS`); an opaque draw settles by depth. A twin not
                // built yet keeps the base until next frame.
                // One across the plane takes the copy clipped to its near half.
                let want = match waterline.filter(|_| blended) {
                    Some(clip) => far_twins.waterline_of(base, clip).unwrap_or(base),
                    None if far_side && blended => far_twins.far_of(base).unwrap_or(base),
                    None => base,
                };
                if mat.0 != *want {
                    mat.0 = want.clone();
                }
            }
        }
        Walked::Left { kept }
    };
    let walk = |queue: &mut crate::scene_draw::WalkQueue,
                row: bevy::ecs::query::QueryItem<'_, '_, PartRow>| {
        let (entity, .., (.., parked)) = &row;
        queue.take(*entity, *parked, judge(row));
    };
    let share = || shown.queue();
    active_parts
        .par_iter_mut()
        .for_each_init(share, |queue, row| walk(queue, row));
    let bands = inputs.casts.bands();
    let static_key = (cam_pos, cam_fwd, inputs.view.farclip, bands);
    let toggled = last_static_key.is_none_or(|(.., b)| b != bands)
        || inputs.debug.is_changed()
        || inputs.projected.is_changed();
    let static_dirty = toggled
        || *last_static_key != Some(static_key)
        || inputs.windows.is_changed()
        || inputs.claim.is_changed()
        || !changed_instances.is_empty();
    // What changed on a body's batch is told once, so it is taken up whatever the camera did.
    let mut named = owed;
    named.extend(&moved_parked);
    named.extend(&changed_fade_parts);
    named.extend(&changed_base_model);
    named.extend(removed_render_fade.read());
    named.extend(removed_pending_appear.read());
    if static_dirty {
        *last_static_key = Some(static_key);
        parked_static
            .par_iter_mut()
            .for_each_init(share, |queue, row| {
                if toggled || placed(&row) {
                    walk(queue, row);
                }
            });
    }
    if !toggled {
        // Each once, whatever named it: a batch handed over twice draws twice.
        named.sort_unstable();
        named.dedup();
        let queue = &mut *shown.queue();
        for e in named {
            if let Ok(row) = parked_static.get_mut(e) {
                if !(static_dirty && placed(&row)) {
                    walk(queue, row);
                }
            }
        }
    }

    let counts = shown.counts();
    trace!(
        "model walk: {} batches walked, {} judged, {} left to the draws, {} bodies read",
        counts.walked,
        counts.judged,
        counts.handed,
        bodies.read()
    );

    // A building's MLIQ surfaces, gated by the ever-visited latch, not this frame's PVS: a group's
    // liquid draws from its first visit for the rest of the placement's residency. An index past
    // the latch fails open.
    for (gv, mut vis, xf, aabb, exterior, tag) in &mut group_only {
        let portal_ok = !m.portal_cull
            || instances.get(gv.instance).ok().is_none_or(|inst| {
                gv.groups
                    .iter()
                    .any(|&g| inst.liquid_visited.get(g as usize).copied().unwrap_or(true))
            });
        // The same exterior-window term as the submesh walk.
        let exterior_ok = !exterior || Some(gv.instance) == own_instance || gate.admits(xf, aabb);
        // A building's water rides the building's toggle: the reference's WMO liquid drain gates on
        // the "Map objects" bit, while the three ADT drains test the "Water" bit `0x1000000`. ADT
        // liquid must not take this toggle.
        let toggled_on = m.kind_visible[kind_index(ModelKind::Wmo)];
        let want = if portal_ok && exterior_ok && toggled_on {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *vis != want {
            *vis = want;
        }
        // The pool's fog follows this frame's flood, not the latch, as the reference's WMO liquid
        // pass pushes interior fog under the same as the geometry; a pool drawn by the latch alone
        // wears scene fog. `liquid.wgsl` ANDs it with the surface's own class.
        if let Some(mut tag) = tag {
            let on = instances
                .get(gv.instance)
                .is_ok_and(|inst| gv.interior_fogged_by(inst));
            let bits = crate::mesh_tag::with_interior_fog(tag.0, on);
            if tag.0 != bits {
                tag.0 = bits;
            }
        }
    }
}

/// Whether a batch alpha puts the batch in the transparent pass: the reference's test
/// (`0x821a20`) is `alpha < 0.99999`, so a fixed-point track sampled a hair under 1 stays opaque.
pub fn is_partial_alpha(alpha: f32) -> bool {
    alpha < 0.99999
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::billboard::BillboardCard;
    use benilla_assets::BillboardInfo;
    use benilla_formats::{BillboardKind, ModelBlend};

    #[test]
    fn a_card_follows_its_owners_verdict() {
        let mut app = App::new();
        app.init_resource::<DebugState>()
            .init_resource::<Time>()
            .init_resource::<ViewDistance>()
            .init_resource::<crate::view::ProjectedTextures>()
            .init_resource::<crate::wmo_portal::ExteriorWindows>()
            .init_resource::<crate::wmo_portal::CameraInteriorClaim>()
            .init_resource::<super::super::FarSideTwins>()
            .init_resource::<crate::ext_shadow::EntityCasts>()
            .init_resource::<crate::scene_draw::ShownParts>()
            .add_systems(Update, apply_model_visibility);
        let owner = app.world_mut().spawn(Visibility::Inherited).id();
        let info = BillboardInfo {
            bone: 0,
            pivot: Vec3::ZERO,
            kind: BillboardKind::Spherical,
            scale_anim: None,
            seq_translations: vec![],
        };
        let card = app
            .world_mut()
            .spawn((
                ModelPart {
                    kind: ModelKind::GameObject,
                    blend: ModelBlend::Blend,
                },
                GlobalTransform::IDENTITY,
                Visibility::Inherited,
                BillboardCard::following(&info, owner),
            ))
            .id();
        app.update();
        assert_eq!(
            *app.world().entity(card).get::<Visibility>().unwrap(),
            Visibility::Inherited,
            "a visible owner leaves its card drawing"
        );
        app.world_mut().entity_mut(owner).insert(Visibility::Hidden);
        app.update();
        assert_eq!(
            *app.world().entity(card).get::<Visibility>().unwrap(),
            Visibility::Hidden,
            "a hidden owner takes its card with it"
        );
        app.world_mut()
            .entity_mut(owner)
            .insert(Visibility::Inherited);
        app.update();
        assert_eq!(
            *app.world().entity(card).get::<Visibility>().unwrap(),
            Visibility::Inherited,
            "a re-shown owner restores its card"
        );
        // An owner going away must not blank the card: that is the despawn case.
        app.world_mut().entity_mut(owner).despawn();
        app.update();
        assert_eq!(
            *app.world().entity(card).get::<Visibility>().unwrap(),
            Visibility::Inherited,
            "an unreadable owner fails OPEN"
        );
    }

    /// The draw walks the models the culls linked (`0x821c7f`): a batch of one they left out is
    /// not handed to the fills, but to a shadow map that takes its model (`0x7bb9d0`), the bands
    /// for a doodad.
    #[test]
    fn a_left_out_models_batches_go_to_the_shadow_maps_alone() {
        use crate::ext_shadow::EntityCasts;
        use crate::scene_list::{SceneCast, SceneKept};
        let mut app = visibility_app();
        let part = |kind| {
            let blend = ModelBlend::Opaque;
            (
                ModelPart { kind, blend },
                GlobalTransform::IDENTITY,
                Visibility::Inherited,
            )
        };
        let world = app.world_mut();
        let mut batch_of = |kept: bool, cast: bool| {
            let root = world
                .spawn((Visibility::Inherited, SceneKept(kept), SceneCast(cast)))
                .id();
            let mount = world.spawn((Visibility::Inherited, ChildOf(root))).id();
            world
                .spawn((part(ModelKind::Creature), ChildOf(mount)))
                .id()
        };
        let kept = batch_of(true, false);
        let caster = batch_of(false, true);
        let out = batch_of(false, false);
        let doodad = world
            .spawn((part(ModelKind::Doodad), SceneKept(false)))
            .id();
        let mut handed = |mode: u8| {
            app.insert_resource(EntityCasts::new(mode, Vec3::NEG_Y, None));
            app.update();
            let mut parts = app
                .world_mut()
                .resource_mut::<crate::scene_draw::ShownParts>();
            let mut left = parts.left();
            left.sort_unstable();
            left
        };
        let sorted = |mut of: Vec<(Entity, bool)>| {
            of.sort_unstable();
            of
        };
        // Each with the walk's own verdict: to a view, or to the maps alone.
        let one_map = sorted(vec![(kept, true), (caster, false)]);
        assert_eq!(handed(2), one_map);
        let bands = sorted(vec![(kept, true), (caster, false), (doodad, false)]);
        assert_eq!(handed(3), bands);
        assert_eq!(handed(0), one_map, "the maps' reach is on the root already");
        assert!(!bands.iter().any(|(e, _)| *e == out));
    }

    /// The draw goes over the models the culls linked, and tests each once (`0x821c7f`): however
    /// many batches a body has, its verdict is read once, and a left-out one's are judged no
    /// further.
    #[test]
    fn a_left_out_bodys_batches_are_not_judged_and_a_body_is_read_once() {
        use crate::scene_draw::{ShownParts, WalkCounts};
        use crate::scene_list::SceneKept;
        const BATCHES: usize = 40;
        let mut app = visibility_app();
        let world = app.world_mut();
        for kept in [true, false, false] {
            let root = world.spawn((Visibility::Inherited, SceneKept(kept))).id();
            for _ in 0..BATCHES {
                world.spawn((
                    ModelPart {
                        kind: ModelKind::Creature,
                        blend: ModelBlend::Opaque,
                    },
                    GlobalTransform::IDENTITY,
                    Visibility::Inherited,
                    ChildOf(root),
                ));
            }
        }
        app.update();
        let counts = app.world_mut().resource_mut::<ShownParts>().counts();
        assert_eq!(
            counts,
            WalkCounts {
                walked: 3 * BATCHES,
                judged: BATCHES,
                handed: BATCHES,
            }
        );
    }

    /// A left-out doodad's batch still takes a turn: beyond its range it is hidden within
    /// [`LEFT_OUT_TURN`] walks, which is what parks it.
    #[test]
    fn a_left_out_doodad_out_of_range_is_hidden_in_its_turn() {
        use crate::scene_list::SceneKept;
        let mut app = visibility_app();
        app.world_mut().spawn((
            WorldCamera,
            GlobalTransform::IDENTITY,
            Projection::default(),
        ));
        let mut doodad = |z: f32| {
            app.world_mut()
                .spawn((
                    ModelPart {
                        kind: ModelKind::Doodad,
                        blend: ModelBlend::Opaque,
                    },
                    GlobalTransform::from_xyz(0.0, 0.0, z),
                    Visibility::Inherited,
                    SceneKept(false),
                ))
                .id()
        };
        let (near, far) = (doodad(-10.0), doodad(-1.0e6));
        for _ in 0..LEFT_OUT_TURN {
            app.update();
        }
        let of = |e: Entity| *app.world().entity(e).get::<Visibility>().unwrap();
        assert_eq!(of(near), Visibility::Inherited, "in range");
        assert_eq!(of(far), Visibility::Hidden, "out of range");
    }

    /// A doodad's range is its position, so a step across the far wall flips it.
    #[test]
    fn a_doodad_is_judged_where_it_stands() {
        let mut app = App::new();
        app.init_resource::<DebugState>()
            .init_resource::<Time>()
            .init_resource::<ViewDistance>()
            .init_resource::<crate::view::ProjectedTextures>()
            .init_resource::<crate::wmo_portal::ExteriorWindows>()
            .init_resource::<crate::wmo_portal::CameraInteriorClaim>()
            .init_resource::<super::super::FarSideTwins>()
            .init_resource::<crate::ext_shadow::EntityCasts>()
            .init_resource::<crate::scene_draw::ShownParts>()
            .add_systems(Update, apply_model_visibility);
        app.world_mut().spawn((
            WorldCamera,
            GlobalTransform::IDENTITY,
            Projection::default(),
        ));
        let vis = |app: &App, e: Entity| *app.world().entity(e).get::<Visibility>().unwrap();
        let part = app
            .world_mut()
            .spawn((
                ModelPart {
                    kind: ModelKind::Doodad,
                    blend: ModelBlend::Opaque,
                },
                GlobalTransform::from_translation(Vec3::new(0.0, 0.0, -100_000.0)),
                Visibility::Inherited,
            ))
            .id();
        app.update();
        assert_eq!(vis(&app, part), Visibility::Hidden, "past the far wall");
        *app.world_mut().get_mut::<GlobalTransform>(part).unwrap() =
            GlobalTransform::from_translation(Vec3::new(0.0, 0.0, -10.0));
        app.update();
        assert_eq!(vis(&app, part), Visibility::Inherited, "stepped in range");
    }

    /// Def flag `0x800` (`0x791d65`/`0x791d6a`) skips the scene add's feather: alpha stays 1.0
    /// (`0x791d5a`) at any distance, and only the class its chunk is walked at cuts the doodad
    /// (`0x7999bc`).
    #[test]
    fn a_no_fade_doodad_is_its_culls_to_cut_and_a_fading_one_hides_past_its_band() {
        let mut app = App::new();
        app.init_resource::<DebugState>()
            .init_resource::<Time>()
            .init_resource::<ViewDistance>()
            .init_resource::<crate::view::ProjectedTextures>()
            .init_resource::<crate::wmo_portal::ExteriorWindows>()
            .init_resource::<crate::wmo_portal::CameraInteriorClaim>()
            .init_resource::<super::super::FarSideTwins>()
            .init_resource::<crate::ext_shadow::EntityCasts>()
            .init_resource::<crate::scene_draw::ShownParts>()
            .add_systems(Update, apply_model_visibility);
        app.world_mut().spawn((
            WorldCamera,
            GlobalTransform::IDENTITY,
            Projection::default(),
        ));
        let vis = |app: &App, e: Entity| *app.world().entity(e).get::<Visibility>().unwrap();
        let alpha = |app: &App, e: Entity| {
            crate::mesh_tag::alpha_of(app.world().entity(e).get::<MeshTag>().unwrap().0)
        };
        let part = app
            .world_mut()
            .spawn((
                ModelPart {
                    kind: ModelKind::Doodad,
                    blend: ModelBlend::Opaque,
                },
                GlobalTransform::from_translation(Vec3::new(0.0, 0.0, -27.0)),
                Visibility::Inherited,
                MeshTag(0),
                DoodadFade {
                    size: 0.5, // fade level 0: the 25..30 yd band
                    local_center: Vec3::ZERO,
                    sphere: None,
                    no_fade: true,
                    cutout: Handle::default(),
                    blend: Handle::default(),
                    always_transparent: false,
                },
            ))
            .id();
        app.update();
        assert_eq!(
            vis(&app, part),
            Visibility::Inherited,
            "flag 0x800: drawn inside its band"
        );
        assert_eq!(alpha(&app, part), 1.0, "no feather at 27 yd");
        app.world_mut().get_mut::<DoodadFade>(part).unwrap().no_fade = false;
        app.update();
        assert!(
            (alpha(&app, part) - 0.6).abs() < 0.01,
            "a fading doodad feathers"
        );
        app.world_mut().get_mut::<DoodadFade>(part).unwrap().no_fade = true;
        *app.world_mut().get_mut::<GlobalTransform>(part).unwrap() =
            GlobalTransform::from_translation(Vec3::new(0.0, 0.0, -50.0));
        app.update();
        assert_eq!(
            vis(&app, part),
            Visibility::Inherited,
            "past its 30 yd far edge its own distance cuts nothing (`0x7999bc`)"
        );
        app.world_mut().get_mut::<DoodadFade>(part).unwrap().no_fade = false;
        app.update();
        assert_eq!(
            vis(&app, part),
            Visibility::Hidden,
            "a fading doodad is hidden past its band"
        );
    }

    /// A parked part is re-judged when it moves under a still camera: a transport's deck doodads
    /// park while the ship is far off and must draw as it sails in.
    #[test]
    fn a_parked_doodad_is_judged_where_it_moves() {
        let mut app = App::new();
        app.init_resource::<DebugState>()
            .init_resource::<Time>()
            .init_resource::<ViewDistance>()
            .init_resource::<crate::view::ProjectedTextures>()
            .init_resource::<crate::wmo_portal::ExteriorWindows>()
            .init_resource::<crate::wmo_portal::CameraInteriorClaim>()
            .init_resource::<super::super::FarSideTwins>()
            .init_resource::<crate::ext_shadow::EntityCasts>()
            .init_resource::<crate::scene_draw::ShownParts>()
            .add_systems(Update, apply_model_visibility);
        app.world_mut().spawn((
            WorldCamera,
            GlobalTransform::IDENTITY,
            Projection::default(),
        ));
        let vis = |app: &App, e: Entity| *app.world().entity(e).get::<Visibility>().unwrap();
        let part = app
            .world_mut()
            .spawn((
                ModelPart {
                    kind: ModelKind::Doodad,
                    blend: ModelBlend::Opaque,
                },
                GlobalTransform::from_translation(Vec3::new(0.0, 0.0, -100_000.0)),
                Visibility::Inherited,
                super::super::park::ParkedMesh(Handle::default()),
            ))
            .id();
        app.update();
        assert_eq!(vis(&app, part), Visibility::Hidden, "past the far wall");
        // A frame with nothing moving: the parked lane is skipped.
        app.update();
        assert_eq!(
            vis(&app, part),
            Visibility::Hidden,
            "still past the far wall"
        );
        *app.world_mut().get_mut::<GlobalTransform>(part).unwrap() =
            GlobalTransform::from_translation(Vec3::new(0.0, 0.0, -10.0));
        app.update();
        assert_eq!(
            vis(&app, part),
            Visibility::Inherited,
            "sailed into range under a still camera"
        );
    }

    /// A steady doodad batch whose alpha sits below 1 (`BF2_OilSlick_02`, a constant 0.2) draws
    /// its blend twin at rest, as the reference's transparent pass takes it; at full alpha it
    /// keeps the authored material. So does a batch no fade writes, a spell effect's or a lit
    /// interior prop's, by its [`crate::model_fade::AlphaTwin`].
    #[test]
    fn a_partial_alpha_batch_blends_at_rest() {
        for fades in [true, false] {
            partial_alpha_at_rest(fades);
        }
    }

    fn partial_alpha_at_rest(fades: bool) {
        let mut app = App::new();
        app.init_resource::<DebugState>()
            .init_resource::<Time>()
            .init_resource::<ViewDistance>()
            .init_resource::<crate::view::ProjectedTextures>()
            .init_resource::<crate::wmo_portal::ExteriorWindows>()
            .init_resource::<crate::wmo_portal::CameraInteriorClaim>()
            .init_resource::<super::super::FarSideTwins>()
            .init_resource::<crate::ext_shadow::EntityCasts>()
            .init_resource::<crate::scene_draw::ShownParts>()
            .add_systems(Update, apply_model_visibility);
        // No camera: the distance fade stays at 1, so only the batch alpha is in play.
        let cutout: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("c0000000-0000-4000-8000-0000000000a1");
        let blend: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("b0000000-0000-4000-8000-0000000000a2");
        let constant = |v: f32| {
            benilla_formats::AlphaAnim::new(vec![benilla_formats::AlphaSeq {
                color: Some(benilla_formats::ScalarAnim {
                    period: 0.0,
                    step: false,
                    wrap: true,
                    gseq: false,
                    keys: vec![(0.0, v)],
                }),
                weight: None,
            }])
            .map(std::sync::Arc::new)
            .unwrap()
        };
        let part = app
            .world_mut()
            .spawn((
                ModelPart {
                    kind: ModelKind::Doodad,
                    blend: ModelBlend::Opaque,
                },
                GlobalTransform::IDENTITY,
                Visibility::Inherited,
                MeshTag(0),
                MeshMaterial3d(cutout.clone()),
                crate::doodad_anim::MatAnim::new(constant(0.2), 0.0, true),
            ))
            .id();
        if fades {
            app.world_mut()
                .entity_mut(part)
                .insert(crate::model_fade::DoodadFade {
                    size: 1.0,
                    local_center: Vec3::ZERO,
                    sphere: None,
                    no_fade: false,
                    cutout: cutout.clone(),
                    blend: blend.clone(),
                    always_transparent: false,
                });
        } else {
            app.world_mut()
                .entity_mut(part)
                .insert(crate::model_fade::AlphaTwin {
                    steady: cutout.clone(),
                    blend: blend.clone(),
                    zfill: None,
                    always_transparent: false,
                });
        }
        let material = |app: &App| {
            app.world()
                .entity(part)
                .get::<MeshMaterial3d<WowModelMaterial>>()
                .unwrap()
                .0
                .clone()
        };
        app.update();
        assert_eq!(material(&app), blend, "alpha 0.2 draws transparent");
        app.world_mut()
            .get_mut::<crate::doodad_anim::MatAnim>(part)
            .unwrap()
            .current = 1.0;
        app.update();
        assert_eq!(
            material(&app),
            cutout,
            "full alpha keeps the authored material"
        );
    }

    /// A batch whose base material blends above AlphaKey is transparent at every alpha
    /// (`0x821f32`-`0x821f4c`-`0x821f68`): it draws its blend twin even at full fade.
    #[test]
    fn a_base_transparent_batch_blends_at_full_alpha() {
        let mut app = App::new();
        app.init_resource::<DebugState>()
            .init_resource::<Time>()
            .init_resource::<ViewDistance>()
            .init_resource::<crate::view::ProjectedTextures>()
            .init_resource::<crate::wmo_portal::ExteriorWindows>()
            .init_resource::<crate::wmo_portal::CameraInteriorClaim>()
            .init_resource::<super::super::FarSideTwins>()
            .init_resource::<crate::ext_shadow::EntityCasts>()
            .init_resource::<crate::scene_draw::ShownParts>()
            .add_systems(Update, apply_model_visibility);
        let cutout: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("c0000000-0000-4000-8000-0000000000b1");
        let blend: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("b0000000-0000-4000-8000-0000000000b2");
        let part = app
            .world_mut()
            .spawn((
                ModelPart {
                    kind: ModelKind::Doodad,
                    blend: ModelBlend::AlphaTest,
                },
                GlobalTransform::IDENTITY,
                Visibility::Inherited,
                MeshTag(0),
                MeshMaterial3d(cutout.clone()),
                DoodadFade {
                    size: 1.0,
                    local_center: Vec3::ZERO,
                    sphere: None,
                    no_fade: false,
                    cutout: cutout.clone(),
                    blend: blend.clone(),
                    always_transparent: true,
                },
            ))
            .id();
        let material = |app: &App| {
            app.world()
                .entity(part)
                .get::<MeshMaterial3d<WowModelMaterial>>()
                .unwrap()
                .0
                .clone()
        };
        app.update();
        assert_eq!(material(&app), blend, "transparent at alpha 1");
        app.world_mut()
            .get_mut::<DoodadFade>(part)
            .unwrap()
            .always_transparent = false;
        app.update();
        assert_eq!(material(&app), cutout, "an opaque base keeps the cutout");
    }

    /// The reference's WMO liquid drain gates on the "Map objects" bit (`ModelKind::Wmo`), not the
    /// ADT drains' "Water" bit `0x1000000`.
    #[test]
    fn a_wmo_pool_rides_the_map_objects_toggle() {
        let mut app = App::new();
        app.init_resource::<DebugState>()
            .init_resource::<Time>()
            .init_resource::<ViewDistance>()
            .init_resource::<crate::view::ProjectedTextures>()
            .init_resource::<crate::wmo_portal::ExteriorWindows>()
            .init_resource::<crate::wmo_portal::CameraInteriorClaim>()
            .init_resource::<super::super::FarSideTwins>()
            .init_resource::<crate::ext_shadow::EntityCasts>()
            .init_resource::<crate::scene_draw::ShownParts>()
            .add_systems(Update, apply_model_visibility);
        // A portal-less prop's pool: its instance has no latch, so `portal_ok` fails open and the
        // toggle is the only term in play.
        let instance = app.world_mut().spawn(()).id();
        let pool = app
            .world_mut()
            .spawn((
                crate::wmo_portal::WmoGroupVis {
                    instance,
                    groups: std::sync::Arc::from([0u16].as_slice()),
                },
                GlobalTransform::IDENTITY,
                Visibility::Inherited,
            ))
            .id();
        app.update();
        assert_eq!(
            *app.world().entity(pool).get::<Visibility>().unwrap(),
            Visibility::Inherited,
            "buildings on: the canal draws"
        );

        app.world_mut()
            .resource_mut::<DebugState>()
            .models
            .kind_visible[kind_index(ModelKind::Wmo)] = false;
        app.update();
        assert_eq!(
            *app.world().entity(pool).get::<Visibility>().unwrap(),
            Visibility::Hidden,
            "buildings off: the water goes with the building, not on without it"
        );

        // The control: the doodad toggle must not reach a pool.
        app.world_mut()
            .resource_mut::<DebugState>()
            .models
            .kind_visible[kind_index(ModelKind::Wmo)] = true;
        app.world_mut()
            .resource_mut::<DebugState>()
            .models
            .kind_visible[kind_index(ModelKind::Doodad)] = false;
        app.update();
        assert_eq!(
            *app.world().entity(pool).get::<Visibility>().unwrap(),
            Visibility::Inherited,
            "the doodad toggle is a different bit and must not touch a building's water"
        );
    }

    fn constant_alpha(v: f32) -> crate::doodad_anim::MatAnim {
        let anim = benilla_formats::AlphaAnim::new(vec![benilla_formats::AlphaSeq {
            color: Some(benilla_formats::ScalarAnim {
                period: 0.0,
                step: false,
                wrap: true,
                gseq: false,
                keys: vec![(0.0, v)],
            }),
            weight: None,
        }])
        .map(std::sync::Arc::new)
        .unwrap();
        crate::doodad_anim::MatAnim::new(anim, 0.0, true)
    }

    fn visibility_base() -> App {
        let mut app = App::new();
        app.init_resource::<DebugState>()
            .init_resource::<Time>()
            .init_resource::<ViewDistance>()
            .init_resource::<crate::view::ProjectedTextures>()
            .init_resource::<crate::wmo_portal::ExteriorWindows>()
            .init_resource::<crate::wmo_portal::CameraInteriorClaim>()
            .init_resource::<super::super::FarSideTwins>()
            .init_resource::<crate::ext_shadow::EntityCasts>()
            .init_resource::<crate::scene_draw::ShownParts>();
        app
    }

    fn visibility_app() -> App {
        let mut app = visibility_base();
        app.add_systems(Update, apply_model_visibility);
        app
    }

    fn part_bundle() -> (ModelPart, GlobalTransform, Visibility) {
        (
            ModelPart {
                kind: ModelKind::Creature,
                blend: ModelBlend::Opaque,
            },
            GlobalTransform::IDENTITY,
            Visibility::Inherited,
        )
    }

    fn fade_materials(instance_alpha: f32) -> FadeMaterials {
        FadeMaterials {
            cutout: Handle::default(),
            blend: Handle::default(),
            bake_blend: None,
            zfill: None,
            always_transparent: false,
            instance_alpha,
        }
    }

    /// The reference skips a batch on its full product `A = model alpha × colourAlpha × weight`
    /// below 0.0001 (`0x821ea3`-`0x821efd`, `0x9e8cd0`); an equal value draws.
    #[test]
    fn a_batch_below_the_full_alpha_floor_is_skipped_and_at_it_draws() {
        let mut app = visibility_app();
        let part = app
            .world_mut()
            .spawn((part_bundle(), constant_alpha(0.00005)))
            .id();
        let vis = |app: &App| *app.world().entity(part).get::<Visibility>().unwrap();
        app.update();
        assert_eq!(vis(&app), Visibility::Hidden, "0.00005 is below the floor");
        for (v, want, why) in [
            (0.0001, Visibility::Inherited, "equal to the floor draws"),
            (0.00009, Visibility::Hidden, "a hair below still skips"),
            (0.5, Visibility::Inherited, "visible alpha draws"),
        ] {
            app.world_mut()
                .get_mut::<crate::doodad_anim::MatAnim>(part)
                .unwrap()
                .current = v;
            app.update();
            assert_eq!(vis(&app), want, "{why} ({v})");
        }
    }

    /// The world's walk judges only the world's batches: a model frame's batch below the alpha
    /// floor is its own scene's walk to skip (the frame walks its scene, `0x821a20` at
    /// `0x95ff39`), beside a world batch the floor hides.
    #[test]
    fn the_worlds_walk_leaves_a_frame_scenes_active_batch() {
        let mut app = visibility_app();
        let world = app
            .world_mut()
            .spawn((part_bundle(), constant_alpha(0.00005)))
            .id();
        let frame = app
            .world_mut()
            .spawn((
                part_bundle(),
                constant_alpha(0.00005),
                crate::scene_list::FrameSceneMember,
            ))
            .id();
        let vis = |app: &App, e: Entity| *app.world().entity(e).get::<Visibility>().unwrap();
        app.update();
        assert_eq!(
            vis(&app, world),
            Visibility::Hidden,
            "the world's is skipped"
        );
        assert_eq!(
            vis(&app, frame),
            Visibility::Inherited,
            "the frame's is not judged"
        );
    }

    /// The same for a parked static batch: the world's walk over its parked batches leaves a
    /// frame's, beside a world one whose instance alpha of 0 it hides.
    #[test]
    fn the_worlds_walk_leaves_a_frame_scenes_parked_batch() {
        let mut app = visibility_app();
        app.world_mut().spawn((
            WorldCamera,
            GlobalTransform::IDENTITY,
            Projection::default(),
        ));
        let parked = || {
            (
                part_bundle(),
                fade_materials(0.0),
                super::super::park::ParkedMesh(Handle::default()),
            )
        };
        let world = app.world_mut().spawn(parked()).id();
        let frame = app
            .world_mut()
            .spawn((parked(), crate::scene_list::FrameSceneMember))
            .id();
        let vis = |app: &App, e: Entity| *app.world().entity(e).get::<Visibility>().unwrap();
        app.update();
        assert_eq!(
            vis(&app, world),
            Visibility::Hidden,
            "the world's is hidden"
        );
        assert_eq!(
            vis(&app, frame),
            Visibility::Inherited,
            "the frame's is not judged"
        );
    }

    /// The skip reads the full product: the writers' instance alpha (`FadeMaterials`, the armed
    /// `RenderFade` ramp, a pending appear ramp held at 0) times the colour-alpha × weight track.
    #[test]
    fn the_skip_reads_the_composed_instance_alpha_of_this_frame() {
        let mut app = visibility_app();
        let spawn = |app: &mut App,
                     fm: FadeMaterials,
                     anim: Option<crate::doodad_anim::MatAnim>,
                     fade: Option<RenderFade>,
                     pending: bool| {
            let mut e = app.world_mut().spawn(part_bundle());
            e.insert(fm);
            if let Some(anim) = anim {
                e.insert(anim);
            }
            if let Some(fade) = fade {
                e.insert(fade);
            }
            if pending {
                e.insert(PendingAppearFade {
                    since: 0.0,
                    arrived: 0.0,
                });
            }
            e.id()
        };
        let zero_aura = spawn(&mut app, fade_materials(0.0), None, None, false);
        let edge = spawn(
            &mut app,
            fade_materials(0.5),
            Some(constant_alpha(0.0002)),
            None,
            false,
        );
        let below = spawn(
            &mut app,
            fade_materials(0.5),
            Some(constant_alpha(0.0001)),
            None,
            false,
        );
        let pending = spawn(&mut app, fade_materials(1.0), None, None, true);
        let ramping = spawn(
            &mut app,
            fade_materials(1.0),
            None,
            Some(RenderFade {
                started: 0.0,
                duration: 2.0,
                from: 0.0,
                to: 1.0,
                curve: crate::model_fade::FadeCurve::Linear,
            }),
            false,
        );
        app.update();
        let vis = |app: &App, e: Entity| *app.world().entity(e).get::<Visibility>().unwrap();
        assert_eq!(vis(&app, zero_aura), Visibility::Hidden, "instance 0");
        assert_eq!(
            vis(&app, edge),
            Visibility::Inherited,
            "0.5 × 0.0002 = 0.0001 draws"
        );
        assert_eq!(
            vis(&app, below),
            Visibility::Hidden,
            "0.5 × 0.0001 = 0.00005 skips"
        );
        assert_eq!(
            vis(&app, pending),
            Visibility::Hidden,
            "a pending appear ramp holds the part at 0"
        );
        assert_eq!(
            vis(&app, ramping),
            Visibility::Hidden,
            "a ramp at 0 hides the part"
        );
        app.world_mut()
            .get_mut::<RenderFade>(ramping)
            .unwrap()
            .started = -1.0;
        app.update();
        assert_eq!(
            vis(&app, ramping),
            Visibility::Inherited,
            "the half-way linear ramp (0.5) draws"
        );
    }

    /// A parked pending part (hidden under the loading cover past the park hysteresis) arms its
    /// appear fade under a still camera and shows once the ramp clears the floor: the reference
    /// reads the model alpha every frame (`0x821ea3`-`0x821efd`), so the part cannot stay stuck
    /// hidden until the camera moves.
    #[test]
    fn a_parked_pending_part_shows_when_its_appear_fade_arms_under_a_still_camera() {
        let mut app = visibility_base();
        app.init_resource::<crate::view::Viewer>()
            .add_systems(Update, crate::model_fade::arm_appear_fade)
            .add_systems(
                PostUpdate,
                (crate::model_fade::apply_render_fade, apply_model_visibility).chain(),
            );
        app.world_mut().spawn((
            WorldCamera,
            GlobalTransform::IDENTITY,
            Projection::default(),
        ));
        app.world_mut()
            .resource_mut::<crate::view::Viewer>()
            .world_covered = true;
        let part = app
            .world_mut()
            .spawn((
                part_bundle(),
                fade_materials(1.0),
                PendingAppearFade {
                    since: 0.0,
                    arrived: 0.0,
                },
                super::super::park::ParkedMesh(Handle::default()),
                MeshTag(0),
                MeshMaterial3d::<WowModelMaterial>(Handle::default()),
            ))
            .id();
        let vis = |app: &App| *app.world().entity(part).get::<Visibility>().unwrap();
        // Parked hidden under the cover: past the 30-frame hysteresis, still pending.
        for frame in 0..31 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_to(std::time::Duration::from_secs_f32(0.1 * (frame + 1) as f32));
            app.update();
            assert_eq!(vis(&app), Visibility::Hidden, "frame {frame}: waiting");
            assert!(
                app.world().entity(part).contains::<PendingAppearFade>(),
                "frame {frame}: still pending under the cover"
            );
        }
        // The cover lifts: the fade arms with a still camera and still root.
        app.world_mut()
            .resource_mut::<crate::view::Viewer>()
            .world_covered = false;
        app.world_mut()
            .resource_mut::<Time>()
            .advance_to(std::time::Duration::from_secs_f32(3.3));
        app.update();
        assert!(
            app.world().entity(part).contains::<RenderFade>(),
            "the pending fade armed"
        );
        assert_eq!(
            vis(&app),
            Visibility::Hidden,
            "the ramp starts at 0, below the floor"
        );
        app.world_mut()
            .resource_mut::<Time>()
            .advance_to(std::time::Duration::from_secs_f32(3.5));
        app.update();
        assert_eq!(
            vis(&app),
            Visibility::Inherited,
            "the armed ramp's alpha (0.1³ · 1.0 > 0.0001) shows the parked part"
        );
    }

    /// A parked part whose `FadeMaterials::instance_alpha` rises (the aura or self fade release)
    /// is re-judged that frame under a still camera: the reference reads the model alpha every
    /// frame (`0x821ea3`-`0x821efd`), so it draws the frame its alpha rises.
    #[test]
    fn a_parked_part_whose_instance_alpha_rises_shows_under_a_still_camera() {
        let mut app = visibility_app();
        app.world_mut().spawn((
            WorldCamera,
            GlobalTransform::IDENTITY,
            Projection::default(),
        ));
        let part = app
            .world_mut()
            .spawn((
                part_bundle(),
                fade_materials(0.0),
                super::super::park::ParkedMesh(Handle::default()),
            ))
            .id();
        let vis = |app: &App| *app.world().entity(part).get::<Visibility>().unwrap();
        app.update();
        assert_eq!(
            vis(&app),
            Visibility::Hidden,
            "instance alpha 0 hides the parked part"
        );
        app.world_mut()
            .get_mut::<FadeMaterials>(part)
            .unwrap()
            .instance_alpha = 1.0;
        app.update();
        assert_eq!(
            vis(&app),
            Visibility::Inherited,
            "the instance alpha release shows the parked part under a still camera"
        );
    }

    /// What held a parked batch's alpha at zero.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Held {
        Instance,
        Flag,
        Track,
        Card,
    }

    /// How its body leaves the scene and comes back, or that it never left.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Away {
        Never,
        LeftOut,
        Hidden,
    }

    /// The park, the walk and what it takes up, in the scene's order, under a camera that never
    /// moves.
    fn parking_app() -> App {
        let mut app = visibility_base();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<WowModelMaterial>()
            .init_resource::<crate::liquid::WaterIndex>()
            .init_resource::<crate::liquid::Underwater>()
            .init_resource::<crate::straddle::WaterClips>()
            .add_systems(
                Update,
                (
                    super::super::park::park_hidden_parts,
                    apply_model_visibility,
                    super::super::take_up_shown,
                )
                    .chain(),
            );
        app.world_mut().spawn((
            WorldCamera,
            GlobalTransform::IDENTITY,
            Projection::default(),
        ));
        app
    }

    /// A body with one batch held undrawn until it parked.
    fn parked_batch(app: &mut App, held: Held) -> (Entity, Entity) {
        let root = app
            .world_mut()
            .spawn((Visibility::Inherited, crate::scene_list::SceneKept(true)))
            .id();
        // As an attached model's anchor: a card follows a node under the root.
        let joint = app
            .world_mut()
            .spawn((Visibility::Inherited, ChildOf(root)))
            .id();
        let mut batch = app
            .world_mut()
            .spawn((part_bundle(), Mesh3d(Handle::default())));
        match held {
            Held::Card => {
                let info = BillboardInfo {
                    bone: 0,
                    pivot: Vec3::ZERO,
                    kind: BillboardKind::Spherical,
                    scale_anim: None,
                    seq_translations: vec![],
                };
                batch.insert((BillboardCard::following(&info, joint), fade_materials(0.0)));
            }
            Held::Instance => {
                batch.insert((ChildOf(joint), fade_materials(0.0)));
            }
            Held::Flag => {
                let hidden = true;
                batch.insert((ChildOf(joint), BaseModelPart { unit: root, hidden }));
            }
            Held::Track => {
                batch.insert((ChildOf(joint), constant_alpha(0.0)));
            }
        }
        let batch = batch.id();
        for _ in 0..40 {
            app.update();
        }
        assert!(!meshed(app, batch), "{held:?}: parked");
        (root, batch)
    }

    fn meshed(app: &App, batch: Entity) -> bool {
        app.world().entity(batch).contains::<Mesh3d>()
    }

    fn release(app: &mut App, batch: Entity, held: Held) {
        let mut batch = app.world_mut().entity_mut(batch);
        match held {
            Held::Instance | Held::Card => {
                batch.get_mut::<FadeMaterials>().unwrap().instance_alpha = 1.0;
            }
            Held::Flag => batch.get_mut::<BaseModelPart>().unwrap().hidden = false,
            Held::Track => {
                batch.insert(constant_alpha(1.0));
            }
        }
    }

    fn turn(app: &mut App, root: Entity, away: Away, back: bool) {
        let mut root = app.world_mut().entity_mut(root);
        match away {
            Away::Never => return,
            Away::LeftOut => root.insert(crate::scene_list::SceneKept(back)),
            Away::Hidden => root.insert(if back {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            }),
        };
    }

    /// The draw reads the model flag (`0x821c7f`) and the alpha (`0x821ea3`-`0x821efd`) on the
    /// frame it draws: a parked batch released while its body was left out or hidden, on the very
    /// frame it is back or while it never left, has its mesh and goes to the draws on the first
    /// frame both allow it, the camera still.
    #[test]
    fn a_released_batch_draws_on_the_frame_its_body_is_back() {
        let mut late = Vec::new();
        for held in [Held::Instance, Held::Flag, Held::Track, Held::Card] {
            for (away, released_away) in [
                (Away::LeftOut, true),
                (Away::LeftOut, false),
                (Away::Hidden, true),
                (Away::Hidden, false),
                (Away::Never, false),
            ] {
                let mut app = parking_app();
                let (root, batch) = parked_batch(&mut app, held);
                turn(&mut app, root, away, false);
                app.update();
                if released_away {
                    release(&mut app, batch, held);
                }
                for _ in 0..3 {
                    app.update();
                }
                if !released_away {
                    release(&mut app, batch, held);
                }
                turn(&mut app, root, away, true);
                app.update();
                let left = app
                    .world_mut()
                    .resource_mut::<crate::scene_draw::ShownParts>()
                    .left();
                if !meshed(&app, batch) || left != [(batch, true)] {
                    late.push((held, away, released_away));
                }
            }
        }
        assert!(late.is_empty(), "not drawn that frame: {late:?}");
    }

    /// A body that comes back with its batch held still hides it, and the batch puts its mesh down
    /// again after the same wait: the frames between judge no parked batch.
    #[test]
    fn a_body_back_with_its_batch_held_still_parks_it_again() {
        for held in [Held::Instance, Held::Flag, Held::Track, Held::Card] {
            for away in [Away::LeftOut, Away::Hidden] {
                let mut app = parking_app();
                let (root, batch) = parked_batch(&mut app, held);
                turn(&mut app, root, away, false);
                app.update();
                turn(&mut app, root, away, true);
                for _ in 0..40 {
                    app.update();
                }
                let vis = *app.world().entity(batch).get::<Visibility>().unwrap();
                assert_eq!(vis, Visibility::Hidden, "{held:?}, {away:?}");
                assert!(!meshed(&app, batch), "{held:?}, {away:?}: parked again");
            }
        }
    }

    /// A batch taken up is on the side of the water it stands on that frame, the transparents of the
    /// eye's far side drawing ahead of the water: its own opaque material has none.
    #[test]
    fn a_batch_taken_up_takes_its_side_of_the_water_that_frame() {
        let mut app = parking_app();
        let (_, batch) = parked_batch(&mut app, Held::Instance);
        app.world_mut().entity_mut(batch).insert((
            super::super::FarSideOfWater,
            MeshMaterial3d::<WowModelMaterial>(Handle::default()),
        ));
        let far = |app: &App| {
            let batch = app.world().entity(batch);
            batch.contains::<super::super::FarSideOfWater>()
        };
        app.update();
        assert!(far(&app), "parked: passed over");
        release(&mut app, batch, Held::Instance);
        app.update();
        assert!(meshed(&app, batch) && !far(&app));
    }

    /// The bands gather the doodads by their own box, whatever the culls left out (`0x7bb9d0`):
    /// a parked doodad back in range behind the camera goes to them on the frame they come on.
    #[test]
    fn a_parked_left_out_doodad_casts_on_the_frame_the_bands_come_on() {
        use crate::scene_list::SceneKept;
        let mut app = parking_app();
        let part = ModelPart {
            kind: ModelKind::Doodad,
            blend: ModelBlend::Opaque,
        };
        let mesh = Mesh3d(Handle::default());
        let out = (part, SceneKept(false), mesh, Visibility::Inherited);
        let far = GlobalTransform::from_xyz(0.0, 0.0, -1.0e6);
        let doodads: Vec<Entity> = (0..LEFT_OUT_TURN)
            .map(|_| app.world_mut().spawn((out.clone(), far)).id())
            .collect();
        for _ in 0..LEFT_OUT_TURN + 40 {
            app.update();
        }
        assert!(doodads.iter().all(|&d| !meshed(&app, d)), "parked");
        for &d in &doodads {
            let near = GlobalTransform::from_xyz(0.0, 0.0, -10.0);
            *app.world_mut().get_mut::<GlobalTransform>(d).unwrap() = near;
        }
        for _ in 0..3 {
            app.update();
        }
        let bands = crate::ext_shadow::EntityCasts::new(3, Vec3::NEG_Y, None);
        app.insert_resource(bands);
        app.update();
        let left = app
            .world_mut()
            .resource_mut::<crate::scene_draw::ShownParts>()
            .left();
        assert_eq!(left.len(), doodads.len(), "each, once");
        assert!(left.iter().all(|&(d, kept)| !kept && meshed(&app, d)));
    }

    /// Releases of a batch held undrawn until it parked, each as its writer leaves it.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Release {
        /// `FadeMaterials::instance_alpha` rises: an aura's alpha.
        Alpha,
        /// `BaseModelPart::hidden` clears.
        Flag,
        /// A `RenderFade` held at 0 is dropped.
        RampGone,
        /// A `PendingAppearFade` is dropped.
        PendingGone,
        /// The alpha rises and the writer shows the batch itself, as the self fade does.
        AlphaAndShown,
    }

    const RELEASES: [Release; 5] = [
        Release::Alpha,
        Release::Flag,
        Release::RampGone,
        Release::PendingGone,
        Release::AlphaAndShown,
    ];

    /// A body with one batch that `how` holds, parked under a still camera.
    fn parked_until(app: &mut App, how: Release) -> (Entity, Entity) {
        let held = match how {
            Release::Flag => Held::Flag,
            _ => Held::Instance,
        };
        let (root, batch) = parked_batch(app, held);
        let mut e = app.world_mut().entity_mut(batch);
        match how {
            Release::RampGone => {
                e.insert(RenderFade {
                    started: 0.0,
                    duration: 1.0e6,
                    from: 0.0,
                    to: 0.0,
                    curve: crate::model_fade::FadeCurve::Linear,
                });
                e.get_mut::<FadeMaterials>().unwrap().instance_alpha = 1.0;
            }
            Release::PendingGone => {
                e.insert(PendingAppearFade {
                    since: 0.0,
                    arrived: 0.0,
                });
                e.get_mut::<FadeMaterials>().unwrap().instance_alpha = 1.0;
            }
            _ => {}
        }
        for _ in 0..40 {
            app.update();
        }
        assert!(!meshed(app, batch), "{how:?}: still parked");
        (root, batch)
    }

    fn let_go(app: &mut App, batch: Entity, how: Release) {
        let mut e = app.world_mut().entity_mut(batch);
        match how {
            Release::Alpha | Release::AlphaAndShown => {
                e.get_mut::<FadeMaterials>().unwrap().instance_alpha = 1.0;
                if how == Release::AlphaAndShown {
                    *e.get_mut::<Visibility>().unwrap() = Visibility::Inherited;
                }
            }
            Release::Flag => e.get_mut::<BaseModelPart>().unwrap().hidden = false,
            Release::RampGone => {
                e.remove::<RenderFade>();
            }
            Release::PendingGone => {
                e.remove::<PendingAppearFade>();
            }
        }
    }

    fn step(app: &mut App, moving: bool) {
        if moving {
            let world = app.world_mut();
            let mut cameras = world.query_filtered::<&mut GlobalTransform, With<WorldCamera>>();
            let mut camera = cameras.single_mut(world).unwrap();
            let to = camera.translation() + Vec3::X * 0.1;
            *camera = GlobalTransform::from_translation(to);
        }
        app.update();
    }

    /// The frame, from the release's own as 0, on which `batch` has its mesh and goes to the draws:
    /// the camera moves on the first `moving` of them and then stands; `None` for never in 100.
    fn drawn_on(app: &mut App, batch: Entity, moving: u32) -> Option<u32> {
        (0..100).find(|&frame| {
            step(app, frame < moving);
            let mut parts = app
                .world_mut()
                .resource_mut::<crate::scene_draw::ShownParts>();
            parts.left() == [(batch, true)] && meshed(app, batch)
        })
    }

    /// A parked batch released on a frame the camera moves on draws that frame, as under a still one.
    #[test]
    fn a_parked_batch_released_as_the_camera_moves_draws_that_frame() {
        let mut late = Vec::new();
        for how in RELEASES {
            for moving in [0, 1, 5] {
                let mut app = parking_app();
                let (_, batch) = parked_until(&mut app, how);
                let_go(&mut app, batch, how);
                let on = drawn_on(&mut app, batch, moving);
                if on != Some(0) {
                    late.push((how, moving, on));
                }
            }
        }
        assert!(late.is_empty(), "late or never: {late:?}");
    }

    /// One released while the culls left its body out draws on the frame the camera turns to it: the
    /// park owes it to the walk of that frame. The rule alone: no player case of it is known.
    #[test]
    fn a_batch_released_out_of_view_draws_as_the_camera_turns_to_it() {
        let mut late = Vec::new();
        for how in RELEASES {
            for moving in [0, 1, 5] {
                let mut app = parking_app();
                let (root, batch) = parked_until(&mut app, how);
                turn(&mut app, root, Away::LeftOut, false);
                step(&mut app, false);
                let_go(&mut app, batch, how);
                for _ in 0..3 {
                    step(&mut app, false);
                }
                turn(&mut app, root, Away::LeftOut, true);
                let on = drawn_on(&mut app, batch, moving);
                if on != Some(0) {
                    late.push((how, moving, on));
                }
            }
        }
        assert!(late.is_empty(), "late or never: {late:?}");
    }

    /// An aura's alpha back from 0 over a second (Dispersion's, 47585) while the camera moves on every
    /// frame: the body draws from the first step on, our own that the camera follows and another's
    /// that stands.
    #[test]
    fn a_body_back_from_an_alpha_of_zero_draws_while_the_camera_moves() {
        for follows in [true, false] {
            let mut app = parking_app();
            let (_, batch) = parked_batch(&mut app, Held::Instance);
            for frame in 1..=60 {
                let mut e = app.world_mut().entity_mut(batch);
                e.get_mut::<FadeMaterials>().unwrap().instance_alpha = frame as f32 / 60.0;
                if follows {
                    let at = GlobalTransform::from_xyz(frame as f32 * 0.1, 0.0, 0.0);
                    *e.get_mut::<GlobalTransform>().unwrap() = at;
                }
                step(&mut app, true);
                assert!(meshed(&app, batch), "follows {follows}, frame {frame}");
            }
            assert_eq!(drawn_on(&mut app, batch, 0), Some(0), "follows {follows}");
        }
    }

    /// A moving camera walks the placed batches and the body batches that changed, each once, and
    /// passes over the other parked ones.
    #[test]
    fn a_moving_camera_walks_no_parked_body_batch_that_stands_still() {
        const BODIES: usize = 50;
        let mut app = parking_app();
        let still: Vec<Entity> = (0..BODIES)
            .map(|_| parked_batch(&mut app, Held::Instance).1)
            .collect();
        let doodad = ModelPart {
            kind: ModelKind::Doodad,
            blend: ModelBlend::Opaque,
        };
        let held = (
            Visibility::Hidden,
            super::super::park::ParkedMesh(Handle::default()),
        );
        let ahead = GlobalTransform::from_xyz(0.0, 0.0, -10.0);
        let doodad = app.world_mut().spawn((doodad, held, ahead)).id();
        let walked = |app: &mut App| {
            step(app, true);
            let mut parts = app
                .world_mut()
                .resource_mut::<crate::scene_draw::ShownParts>();
            (parts.counts().walked, parts.left())
        };
        // Named as well as placed: it is new.
        let (count, left) = walked(&mut app);
        assert_eq!((count, left), (1, vec![(doodad, true)]), "the doodad, once");
        // Named twice: it moved and its alpha rose.
        let mut one = app.world_mut().entity_mut(still[0]);
        one.get_mut::<FadeMaterials>().unwrap().instance_alpha = 1.0;
        *one.get_mut::<GlobalTransform>().unwrap() = ahead;
        let (count, mut left) = walked(&mut app);
        left.sort_unstable();
        let mut want = vec![(doodad, true), (still[0], true)];
        want.sort_unstable();
        assert_eq!((count, left), (2, want), "and the changed one, once");
    }
}
