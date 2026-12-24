//! The reference's transparent order for M2 batches. The model scene's animate (`0x821a20`) gives
//! each transparent element two depths in view space and its transparent sort (`0x81ef30`) orders
//! by sort depth farther first, then the priority plane, then the element depth farther first, then
//! the material layer and the batch index:
//!
//! - Under global flag `0x10` the sort depth is the model's (its origin's squared
//!   distance) and the element depth the section's sort centre's, so the plane decides inside the
//!   model.
//! - Otherwise both are the section's sort centre, pushed along the view ray by its sort radius
//!   (toward the eye for batch flag `0x1`, away for `0x2`), negated behind the eye.
//!
//! A model's ribbons and particles are elements of the same sort (`0x8226f9`, `0x821977`): the sort
//! depth is the model's, the plane the emitter's own, and the element depth the emitter's origin's
//! for particles, the model's for ribbons. A full tie draws batches, then ribbons, then particles.
//!
//! Bevy sorts `Transparent3d` by each draw's own bound centre, so after the queue this pass gives
//! every M2 batch's and effect's item the distance its key ranks at: the model's or the batch's
//! view depth, plus its rank inside the model in [`RANK_STEP`]s. Two lists of the reference draw
//! before that one, so what is on them ranks a rung below it:
//!
//! - the eye's far side of the water plane (`0x4f916b`), at [`FAR_SIDE_BIAS`];
//! - a layer over a solid base ([`BatchSort::over_solid`]), which at full alpha is in the opaque
//!   list (`0x821f52`-`0x821f68`), ordered there by layer (`0x81ead0`), at [`SOLID_LAYERS`].

use std::sync::atomic::{AtomicU64, Ordering};

use benilla_formats::{BatchSort, RenderSubmesh};
use bevy::core_pipeline::core_3d::Transparent3d;
use bevy::mesh::MeshTag;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_phase::{sort_phase_system, DrawFunctions, ViewSortedRenderPhases};
use bevy::render::sync_world::MainEntity;
use bevy::render::view::ExtractedView;
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderSystems};

use crate::doodad_anim::MatAnim;
use crate::particles::render::{DrawEffects, EffectMeta};
use crate::sky_order::{FAR_SIDE_BIAS, SOLID_LAYERS};
use crate::straddle::StraddleTwinOf;

/// Yards between two ranks inside one model: [`super::BATCH_ORDER_SORT_EPS`], over f32 noise at
/// 500 yd and under the owner-last rung's 1-yd floor for the model's effects.
const RANK_STEP: f32 = super::BATCH_ORDER_SORT_EPS;

/// [`RANK_STEP`] on the two lower rungs: one f32 ulp there (2⁻⁸), where 1e-3 rounds away.
const RUNG_RANK_STEP: f32 = 0.003_906_25;

/// An M2 batch's transparent key and the model instance it ranks within.
#[derive(Component, Clone, Copy, Debug)]
pub struct M2BatchSort {
    pub key: BatchSort,
    /// The model instance, shared by its batches: [`Self::group`], or its root's
    /// [`Entity::to_bits`].
    pub group: u64,
    /// Where the model origin is: a billboard card sits at its pivot, not at the model's.
    pub origin: SortOrigin,
}

/// Where an [`M2BatchSort`] part's model origin is.
#[derive(Clone, Copy, Debug)]
pub enum SortOrigin {
    /// The part's own transform, its mesh in model space.
    Part,
    /// A fixed world point (a static placement's).
    Fixed(Vec3),
    /// This entity's transform (the unit or booth root a card follows).
    Entity(Entity),
}

impl M2BatchSort {
    /// A fresh model-instance id for one spawn's batches, apart from every entity's bits.
    pub fn group() -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed) | 1 << 63
    }

    /// The key of an M2 batch in model instance `group`, `None` for one with no key (WMO).
    pub fn of(sub: &RenderSubmesh, group: u64) -> Option<Self> {
        sub.sort.map(|key| Self {
            key,
            group,
            origin: SortOrigin::Part,
        })
    }

    /// [`Self::of`] for a billboard card, its model origin at `origin`.
    pub fn card(sub: &RenderSubmesh, group: u64, origin: SortOrigin) -> Option<Self> {
        Self::of(sub, group).map(|s| Self { origin, ..s })
    }
}

/// An effect draw's transparent key: [`M2BatchSort`] for a ribbon or a particle cloud.
#[derive(Clone, Copy, Debug)]
pub struct EffectSort {
    /// The owning model instance, as [`M2BatchSort::group`].
    pub group: u64,
    /// The model origin, world space.
    pub origin: Vec3,
    /// Where the element depth is measured: the emitter's origin, or a ribbon's model's.
    pub center: Vec3,
    pub plane: i16,
    pub kind: EffectKind,
}

/// The element type, the sort's tie-break after the depths; a batch draws before both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum EffectKind {
    Ribbon,
    Particles,
}

/// [`M2BatchSort`] in the render world, its points in world space.
#[derive(Clone, Copy, Debug)]
struct ExtractedM2Sort {
    key: BatchSort,
    group: u64,
    origin: Vec3,
    center: Vec3,
    /// The sort radius times the part's scale.
    radius: f32,
    /// On a spherical billboard bone, the scaled WoW offset from the pivot, which [`Self::center`]
    /// then holds, to the sort centre: X toward the eye, Y right, Z up ([`Self::center_in`]).
    facing: Option<Vec3>,
    list: List,
}

impl ExtractedM2Sort {
    /// The sort centre in the view `world_from_view`.
    fn center_in(&self, world_from_view: &GlobalTransform) -> Vec3 {
        self.facing.map_or(self.center, |o| {
            self.center
                + world_from_view.back() * o.x
                + world_from_view.right() * o.y
                + world_from_view.up() * o.z
        })
    }
}

/// The reference's list a batch in the transparent phase draws in, first to last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum List {
    /// A layer over a solid base at full alpha: the opaque list.
    Solid,
    /// The eye's far side of the water plane, before the water.
    Far,
    /// The near side, after it.
    Near,
}

impl List {
    /// `full` is whether the batch's whole alpha is at least 0.99999.
    fn of(key: &BatchSort, full: bool, far: bool) -> Self {
        match (key.over_solid && full, far) {
            (true, _) => List::Solid,
            (false, true) => List::Far,
            (false, false) => List::Near,
        }
    }

    /// An effect's, by the water-side bias its lane gave it ([`EffectMeta::sort_of`]).
    fn of_effect(bias: f32) -> Self {
        if bias < 0.0 {
            List::Far
        } else {
            List::Near
        }
    }
}

/// The visible M2 batches' keys by main-world entity: a mesh has no render-world entity of its
/// own, so a `Transparent3d` item names its batch by [`MainEntity`].
#[derive(Resource, Default)]
struct M2Sorts(HashMap<MainEntity, ExtractedM2Sort>);

#[allow(clippy::type_complexity)]
fn extract_m2_sort(
    mut sorts: ResMut<M2Sorts>,
    // A parked part is never visible, so its tables are skipped whole.
    parts: Extract<
        Query<
            (
                Entity,
                &ViewVisibility,
                &M2BatchSort,
                &GlobalTransform,
                Option<&MeshTag>,
                Has<super::FarSideOfWater>,
                Option<&StraddleTwinOf>,
            ),
            Without<super::park::ParkedMesh>,
        >,
    >,
    alphas: Extract<Query<&MatAnim>>,
    anchors: Extract<Query<&GlobalTransform>>,
) {
    sorts.0.clear();
    for (entity, visibility, sort, transform, tag, far, twin_of) in &parts {
        if !visibility.get() {
            continue;
        }
        let (origin, center) = match sort.origin {
            SortOrigin::Part => (
                transform.translation(),
                transform.transform_point(benilla_assets::coords::wow_to_bevy(
                    sort.key.billboard_pivot.unwrap_or(sort.key.center),
                )),
            ),
            // A card's mesh is centred on its pivot: its centre is the part's position.
            SortOrigin::Fixed(origin) => (origin, transform.translation()),
            SortOrigin::Entity(e) => (
                anchors
                    .get(e)
                    .map_or(transform.translation(), GlobalTransform::translation),
                transform.translation(),
            ),
        };
        let scale = transform.affine().matrix3.x_axis.length();
        // The tag holds the whole alpha in 64 steps, the sampler the batch's own exactly.
        let full = !sort.key.over_solid
            || !tag.is_some_and(|t| crate::mesh_tag::translucent(t.0))
                && !alphas
                    .get(twin_of.map_or(entity, |t| t.0))
                    .is_ok_and(|a| super::is_partial_alpha(a.current));
        sorts.0.insert(
            MainEntity::from(entity),
            ExtractedM2Sort {
                key: sort.key,
                group: sort.group,
                origin,
                center,
                radius: sort.key.radius * scale,
                facing: sort
                    .key
                    .billboard_pivot
                    .map(|p| (Vec3::from(sort.key.center) - Vec3::from(p)) * scale),
                list: List::of(&sort.key, full, far || twin_of.is_some()),
            },
        );
    }
}

/// One M2 item's place: its index in the phase, its model, and its keys.
struct Ranked {
    item: usize,
    list: List,
    group: u64,
    sort_depth: f32,
    plane: i16,
    depth: f32,
    /// `None` for a batch.
    kind: Option<EffectKind>,
    layer: u16,
    index: u16,
}

/// Rewrite the M2 batches' and their models' effects' distances in every view's transparent phase
/// before it sorts.
fn order_m2_transparent(
    views: Query<&ExtractedView>,
    mut phases: ResMut<ViewSortedRenderPhases<Transparent3d>>,
    sorts: Res<M2Sorts>,
    effects: Res<EffectMeta>,
    draw_functions: Res<DrawFunctions<Transparent3d>>,
    mut ranked: Local<Vec<Ranked>>,
) {
    let effect_fn = draw_functions.read().get_id::<DrawEffects>();
    for view in &views {
        let Some(phase) = phases.get_mut(&view.retained_view_entity) else {
            continue;
        };
        let rangefinder = view.rangefinder3d();
        let eye = view.world_from_view.translation();
        ranked.clear();
        for (i, item) in phase.items.iter().enumerate() {
            if Some(item.draw_function) == effect_fn {
                if let Some((s, bias)) = effects.sort_of(item.batch_range.start) {
                    ranked.push(Ranked {
                        item: i,
                        list: List::of_effect(bias),
                        group: s.group,
                        sort_depth: rangefinder.distance(&s.origin),
                        plane: s.plane,
                        depth: s.center.distance_squared(eye),
                        kind: Some(s.kind),
                        layer: 0,
                        index: 0,
                    });
                }
                continue;
            }
            let Some(s) = sorts.0.get(&item.entity.1) else {
                continue;
            };
            let center = s.center_in(&view.world_from_view);
            let (sort_depth, depth) = if s.key.model_depth {
                (
                    rangefinder.distance(&s.origin),
                    center.distance_squared(eye),
                )
            } else {
                // The push runs along the eye ray through the centre.
                let ray = (center - eye).normalize_or_zero();
                let pushed = match s.key.push {
                    1 => center - ray * s.radius,
                    2 => center + ray * s.radius,
                    _ => center,
                };
                let d = rangefinder.distance(&pushed);
                (d, -d)
            };
            ranked.push(Ranked {
                item: i,
                list: s.list,
                group: s.group,
                sort_depth,
                plane: s.key.priority_plane.into(),
                depth,
                kind: None,
                layer: s.key.material_layer,
                index: s.key.index,
            });
        }
        assign(&mut ranked, |item, distance| {
            phase.items[item].distance = distance
        });
    }
}

/// Order `ranked` and hand each item its distance: the reference's order inside one sort depth of
/// one model is plane, element depth farther first, element type, layer, index, and each run of
/// one model at one sort depth draws in it a [`RANK_STEP`] apart. Distances grow toward the eye, so
/// ascending is back to front. The solid list has no depth: it runs by layer across every model.
fn assign(ranked: &mut [Ranked], mut set: impl FnMut(usize, f32)) {
    ranked.sort_by(|a, b| {
        if (a.list, b.list) == (List::Solid, List::Solid) {
            return (a.layer, a.group, a.index).cmp(&(b.layer, b.group, b.index));
        }
        a.list
            .cmp(&b.list)
            .then(a.group.cmp(&b.group))
            .then(a.sort_depth.total_cmp(&b.sort_depth))
            .then(a.plane.cmp(&b.plane))
            .then(b.depth.total_cmp(&a.depth))
            .then(a.kind.cmp(&b.kind))
            .then(a.layer.cmp(&b.layer))
            .then(a.index.cmp(&b.index))
    });
    let mut rank = 0.0;
    for k in 0..ranked.len() {
        let r = &ranked[k];
        let same_run = k > 0 && {
            let p = &ranked[k - 1];
            p.list == r.list
                && (r.list == List::Solid || p.group == r.group && p.sort_depth == r.sort_depth)
        };
        rank = if same_run { rank + 1.0 } else { 0.0 };
        let distance = match r.list {
            List::Solid => SOLID_LAYERS + rank * RUNG_RANK_STEP,
            List::Far => r.sort_depth + FAR_SIDE_BIAS + rank * RUNG_RANK_STEP,
            List::Near => r.sort_depth + rank * RANK_STEP,
        };
        set(r.item, distance);
    }
}

pub(super) fn plugin(app: &mut App) {
    if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
        render_app
            .init_resource::<M2Sorts>()
            .add_systems(ExtractSchedule, extract_m2_sort)
            .add_systems(
                Render,
                order_m2_transparent
                    .in_set(RenderSystems::PhaseSort)
                    .before(sort_phase_system::<Transparent3d>),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mesh has no render-world entity, so the keys must reach the pass by [`MainEntity`], the
    /// name a `Transparent3d` item carries; keyed by render entity, nothing ever matched.
    #[test]
    fn extraction_keys_a_visible_batch_by_its_main_entity() {
        use bevy::ecs::system::RunSystemOnce;
        use bevy::render::MainWorld;
        let key = BatchSort {
            model_depth: true,
            priority_plane: 6,
            center: [0.0; 3],
            billboard_pivot: None,
            radius: 1.0,
            push: 0,
            material_layer: 0,
            index: 3,
            over_solid: false,
            projected: false,
        };
        let mut main = MainWorld::default();
        let shown = main
            .spawn((
                M2BatchSort {
                    key,
                    group: 7,
                    origin: SortOrigin::Part,
                },
                ViewVisibility::default(),
                GlobalTransform::from_translation(Vec3::new(1.0, 2.0, 3.0)),
            ))
            .id();
        {
            use bevy::camera::visibility::SetViewVisibility;
            let mut vis = main.get_mut::<ViewVisibility>(shown).expect("spawned");
            vis.set_visible();
        }
        main.spawn((
            M2BatchSort {
                key,
                group: 7,
                origin: SortOrigin::Part,
            },
            ViewVisibility::default(),
            GlobalTransform::IDENTITY,
        ));
        let mut render = World::new();
        render.init_resource::<M2Sorts>();
        render.insert_resource(main);
        render
            .run_system_once(extract_m2_sort)
            .expect("extract runs");
        let sorts = &render.resource::<M2Sorts>().0;
        assert_eq!(sorts.len(), 1, "only the visible batch");
        let s = sorts
            .get(&MainEntity::from(shown))
            .expect("keyed by its main entity");
        assert_eq!((s.group, s.origin), (7, Vec3::new(1.0, 2.0, 3.0)));
    }

    fn item(
        item: usize,
        group: u64,
        sort_depth: f32,
        plane: i16,
        depth: f32,
        index: u16,
    ) -> Ranked {
        Ranked {
            item,
            list: List::Near,
            group,
            sort_depth,
            plane,
            depth,
            kind: None,
            layer: 0,
            index,
        }
    }

    fn order(mut ranked: Vec<Ranked>) -> Vec<f32> {
        let mut out = vec![0.0; ranked.len()];
        assign(&mut ranked, |i, d| out[i] = d);
        out
    }

    /// The Northrend login scene's sky bowl (plane 6) draws over its clouds (planes 1-4) though
    /// it comes first in the file: one sort depth, so the plane decides.
    #[test]
    fn one_sort_depth_draws_by_plane_before_file_order() {
        let d = order(vec![
            item(0, 1, -50.0, 6, 0.0, 0),
            item(1, 1, -50.0, 1, 0.0, 1),
            item(2, 1, -50.0, 4, 0.0, 2),
        ]);
        assert!(d[1] < d[2] && d[2] < d[0], "{d:?}");
        assert!(d.iter().all(|&x| (x + 50.0).abs() < 0.01), "{d:?}");
    }

    /// Inside one plane the farther section draws first, then the file order breaks a tie.
    #[test]
    fn inside_a_plane_the_farther_section_draws_first() {
        let d = order(vec![
            item(0, 1, -50.0, 2, 4.0, 0),
            item(1, 1, -50.0, 2, 9.0, 1),
            item(2, 1, -50.0, 2, 9.0, 2),
        ]);
        assert!(d[1] < d[2] && d[2] < d[0], "{d:?}");
    }

    fn effect(item_: usize, plane: i16, depth: f32, kind: EffectKind) -> Ranked {
        Ranked {
            kind: Some(kind),
            ..item(item_, 1, -50.0, plane, depth, 0)
        }
    }

    /// `BE_ScryingOrb`: the fire (plane -1) draws before the Mod2x glass (plane 0) that darkens
    /// it, and the glows on the glass's own plane go by depth.
    #[test]
    fn an_effect_draws_by_its_plane_among_the_batches() {
        let d = order(vec![
            effect(0, -1, 4.0, EffectKind::Particles),
            item(1, 1, -50.0, 0, 4.0, 1),
            effect(2, 0, 1.0, EffectKind::Particles),
            effect(3, 0, 9.0, EffectKind::Particles),
        ]);
        assert!(d[0] < d[3] && d[3] < d[1] && d[1] < d[2], "{d:?}");
    }

    /// `BE_ScryingOrb`'s ball has its sort centre 0.11 yd ahead of its billboard pivot, so from any
    /// side it is nearer than the emitters at the pivot.
    #[test]
    fn a_billboards_sort_centre_turns_with_the_view() {
        let pivot = Vec3::new(3.0, 1.5, -2.0);
        let s = ExtractedM2Sort {
            key: BatchSort {
                model_depth: true,
                priority_plane: 0,
                center: [0.112, 0.0, 1.481],
                billboard_pivot: Some([0.0, 0.0, 1.481]),
                radius: 0.343,
                push: 0,
                material_layer: 0,
                index: 1,
                over_solid: false,
                projected: false,
            },
            group: 1,
            origin: Vec3::ZERO,
            center: pivot,
            radius: 0.343,
            facing: Some(Vec3::new(0.112, 0.0, 0.0)),
            list: List::Near,
        };
        for eye in [Vec3::X, Vec3::NEG_X, Vec3::Z, Vec3::new(1.0, 0.8, -1.0)] {
            let eye = pivot + eye * 4.0;
            let view =
                GlobalTransform::from(Transform::from_translation(eye).looking_at(pivot, Vec3::Y));
            let nearer = pivot.distance(eye) - s.center_in(&view).distance(eye);
            assert!((nearer - 0.112).abs() < 1e-4, "{eye}: {nearer}");
        }
    }

    /// A full tie draws the batch, then the ribbon, then the particles.
    #[test]
    fn a_full_tie_draws_by_element_type() {
        let d = order(vec![
            effect(0, 0, 4.0, EffectKind::Particles),
            effect(1, 0, 4.0, EffectKind::Ribbon),
            item(2, 1, -50.0, 0, 4.0, 7),
        ]);
        assert!(d[2] < d[1] && d[1] < d[0], "{d:?}");
    }

    /// Two models never interleave their ranks, and a batch on its own depth keeps it.
    #[test]
    fn models_keep_their_own_depths() {
        let d = order(vec![
            item(0, 1, -50.0, 3, 0.0, 0),
            item(1, 2, -20.0, 0, 0.0, 0),
            item(2, 1, -50.0, 0, 0.0, 1),
            item(3, 3, -35.5, 0, 0.0, 0),
        ]);
        assert_eq!((d[1], d[3]), (-20.0, -35.5));
        assert!(d[2] < d[0] && d[0] < -49.9, "{d:?}");
    }

    /// 12340 draws the far side of the water plane, the water, then the near side (`0x4f916b`,
    /// `0x4f91b9`): a model's own order, its effects' places included, holds on either side, at any
    /// distance.
    #[test]
    fn a_far_batch_draws_under_the_water_and_a_near_one_over_it() {
        use crate::sky_order::{WATER_BIAS, WORLD_VIEW_Z_FLOOR};
        for near_z in [-1.0, -50.0, WORLD_VIEW_Z_FLOOR] {
            for bias in [FAR_SIDE_BIAS, 0.0] {
                let list = List::of_effect(bias);
                assert_eq!(list == List::Far, bias == FAR_SIDE_BIAS);
                let on = |r: Ranked| Ranked { list, ..r };
                let cloud = Ranked {
                    kind: Some(EffectKind::Particles),
                    ..item(4, 1, near_z, 3, 0.0, 0)
                };
                let d = order(vec![
                    on(item(0, 1, near_z, 6, 0.0, 0)),
                    on(item(1, 1, near_z, 1, 0.0, 1)),
                    on(item(2, 1, near_z, 1, 0.0, 2)),
                    on(item(3, 2, near_z - 5.0, 0, 0.0, 0)),
                    on(cloud),
                ]);
                assert!(d[3] < d[1] && d[1] < d[2], "{list:?} {d:?}");
                assert!(d[2] < d[4] && d[4] < d[0], "{list:?} {d:?}");
                for x in d {
                    // The water's own key is its rung plus its view depth.
                    match list {
                        List::Far => assert!(x < WATER_BIAS + WORLD_VIEW_Z_FLOOR, "{x}"),
                        _ => assert!(x > WATER_BIAS, "{x}"),
                    }
                }
            }
        }
    }

    /// Both of the classifier's outputs, a marked batch and a straddling batch's far half, reach
    /// the pass on the far list.
    #[test]
    fn extraction_puts_a_marked_batch_and_a_waterline_twin_on_the_far_list() {
        use bevy::ecs::system::RunSystemOnce;
        use bevy::render::MainWorld;
        let part = || {
            (
                M2BatchSort {
                    key: BatchSort {
                        model_depth: true,
                        priority_plane: 0,
                        center: [0.0; 3],
                        billboard_pivot: None,
                        radius: 1.0,
                        push: 0,
                        material_layer: 0,
                        index: 0,
                        over_solid: false,
                        projected: false,
                    },
                    group: 7,
                    origin: SortOrigin::Part,
                },
                ViewVisibility::default(),
                GlobalTransform::IDENTITY,
            )
        };
        let mut main = MainWorld::default();
        let near = main.spawn(part()).id();
        let far = main.spawn((part(), super::super::FarSideOfWater)).id();
        let twin = main.spawn((part(), StraddleTwinOf(near))).id();
        for e in [near, far, twin] {
            use bevy::camera::visibility::SetViewVisibility;
            let mut vis = main.get_mut::<ViewVisibility>(e).expect("spawned");
            vis.set_visible();
        }
        let mut render = World::new();
        render.init_resource::<M2Sorts>();
        render.insert_resource(main);
        render
            .run_system_once(extract_m2_sort)
            .expect("extract runs");
        let sorts = &render.resource::<M2Sorts>().0;
        let list = |e| sorts[&MainEntity::from(e)].list;
        assert_eq!(
            (list(near), list(far), list(twin)),
            (List::Near, List::Far, List::Far)
        );
    }

    /// A layer over a solid base draws before everything see-through, the far side included, by
    /// layer whatever the depth, the plane or the model.
    #[test]
    fn solid_layers_draw_first_and_by_layer() {
        let solid = |r: Ranked, layer: u16| Ranked {
            list: List::Solid,
            layer,
            ..r
        };
        let d = order(vec![
            solid(item(0, 1, -5.0, 0, 0.0, 7), 2),
            solid(item(1, 1, -90.0, 3, 0.0, 3), 1),
            solid(item(2, 2, -10.0, -4, 0.0, 9), 1),
            solid(item(3, 1, -5.0, 0, 0.0, 4), 1),
            Ranked {
                list: List::Far,
                ..item(4, 3, crate::sky_order::WORLD_VIEW_Z_FLOOR, -9, 0.0, 0)
            },
            item(5, 1, -5.0, -9, 0.0, 8),
        ]);
        assert!(d[1] < d[3] && d[3] < d[2] && d[2] < d[0], "{d:?}");
        assert!(d[0] < d[4] && d[4] < d[5], "{d:?}");
        // The painted sky is under it, so a layer shows through its base's cut-out holes.
        assert!(d[1] > crate::sky_order::WMO_SKYBOX_BIAS);
    }

    /// The change of list at 0.99999, by the sampled alpha and by the instance's in the tag, and
    /// the far side of a marked batch and of a waterline twin.
    #[test]
    fn a_batch_leaves_the_solid_list_below_full_alpha() {
        use benilla_formats::{AlphaAnim, AlphaSeq, ScalarAnim};
        let constant = |v: f32| {
            let weight = Some(ScalarAnim {
                period: 0.0,
                step: true,
                wrap: true,
                gseq: false,
                keys: vec![(0.0, v)],
            });
            AlphaAnim::new(vec![AlphaSeq {
                color: None,
                weight,
            }])
            .expect("a constant is worth carrying")
        };
        let key = |over_solid| BatchSort {
            model_depth: true,
            priority_plane: 0,
            center: [0.0; 3],
            billboard_pivot: None,
            radius: 1.0,
            push: 0,
            material_layer: 1,
            index: 1,
            over_solid,
            projected: false,
        };
        let list = |over_solid: bool, own: f32, instance: f32, far: bool| {
            use bevy::ecs::system::RunSystemOnce;
            use bevy::render::MainWorld;
            let mut main = MainWorld::default();
            let mut part = main.spawn((
                M2BatchSort {
                    key: key(over_solid),
                    group: 7,
                    origin: SortOrigin::Part,
                },
                ViewVisibility::default(),
                GlobalTransform::IDENTITY,
                MeshTag(crate::mesh_tag::with_alpha(0, instance)),
                MatAnim::resting(std::sync::Arc::new(constant(own))),
            ));
            if far {
                part.insert(crate::model_render::FarSideOfWater);
            }
            let part = part.id();
            // The far half of a straddling batch reads its batch's alpha.
            let twin = main
                .spawn((
                    M2BatchSort {
                        key: key(over_solid),
                        group: 7,
                        origin: SortOrigin::Part,
                    },
                    ViewVisibility::default(),
                    GlobalTransform::IDENTITY,
                    MeshTag(crate::mesh_tag::with_alpha(0, instance)),
                    StraddleTwinOf(part),
                ))
                .id();
            for e in [part, twin] {
                use bevy::camera::visibility::SetViewVisibility;
                main.get_mut::<ViewVisibility>(e)
                    .expect("spawned")
                    .set_visible();
            }
            let mut render = World::new();
            render.init_resource::<M2Sorts>();
            render.insert_resource(main);
            render
                .run_system_once(extract_m2_sort)
                .expect("extract runs");
            let sorts = &render.resource::<M2Sorts>().0;
            (
                sorts[&MainEntity::from(part)].list,
                sorts[&MainEntity::from(twin)].list,
            )
        };
        for (own, instance) in [(1.0, 1.0), (0.99999, 1.0)] {
            for far in [false, true] {
                assert_eq!(
                    list(true, own, instance, far),
                    (List::Solid, List::Solid),
                    "{own} x {instance}"
                );
            }
        }
        for (own, instance) in [(0.9999, 1.0), (0.5, 1.0), (1.0, 0.5)] {
            assert_eq!(list(true, own, instance, false), (List::Near, List::Far));
            assert_eq!(list(true, own, instance, true).0, List::Far);
        }
        assert_eq!(list(false, 1.0, 1.0, false), (List::Near, List::Far));
        assert_eq!(list(false, 1.0, 1.0, true).0, List::Far);
    }
}
