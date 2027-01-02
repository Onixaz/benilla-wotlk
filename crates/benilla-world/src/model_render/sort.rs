//! The reference's transparent order for M2 batches. The model scene's animate (`0x821a20`) gives
//! each transparent element two depths, each the squared straight-line distance of a point from
//! the eye, and its transparent sort (`0x81ef30`) orders by sort depth farther first, then the
//! priority plane, then the element depth farther first, then the material layer and the batch
//! index:
//!
//! - Under global flag `0x10` the sort depth is the model's (its origin's squared distance,
//!   `0x82e37f`-`0x82e39d`) and the element depth the section's sort centre's
//!   (`0x8220d8`-`0x822112`), so the plane decides inside the model.
//! - Otherwise both are the section's sort centre's (`0x82231f`-`0x82232d`). Batch flag `0x1`
//!   pushes it toward the eye by its sort radius, `0x2` away (`0x822120`-`0x822211`,
//!   `0x822216`-`0x8222fa`); a pushed centre behind the eye negates its depth, so it draws after
//!   everything in front. An unpushed one keeps its distance, behind the eye or not. In a scene
//!   whose flag asks for it, a model with instance flag `0x40` gives its batches that write depth
//!   and are not projected the model's sort depth instead (`0x821df6`-`0x821e15`,
//!   `0x82232f`-`0x82234f`): not modelled here.
//!
//! The centre is the section's sort centre at rest; the reference carries it by the section's
//! centre bone (the bone's matrix at `0x822311`).
//!
//! The depth is not the one along the view axis: two batches at one distance from the eye keep
//! their order as the camera turns. The pass keeps the squared values for the order, and hands
//! Bevy their root ([`phase_distance`]), so the draws keep a distance in yards beside the other
//! lanes' view depths.
//!
//! An attached model's sort depth is its parent's (`0x82e371`-`0x82e39f`), so a unit, its mount, its
//! items, their glows, the effects on it and its passengers ([`RanksUnder`]) rank together, their
//! planes deciding across models.
//!
//! A model's ribbons and particles are elements of the same sort (`0x8226f9`, `0x821977`): the sort
//! depth is the model's, the plane the emitter's own, and the element depth the emitter's origin's
//! for particles, the model's for ribbons. A full tie draws batches, then ribbons, then particles.
//!
//! Bevy sorts `Transparent3d` by each draw's own bound centre, so after the queue this pass gives
//! every M2 batch's and effect's item the distance its key ranks at: the model's or the batch's
//! distance from the eye, plus its rank inside the model in [`RANK_STEP`]s. Two lists of the
//! reference draw before that one, so what is on them ranks a rung below it:
//!
//! - the eye's far side of the water plane (`0x4f916b`), at [`FAR_SIDE_BIAS`];
//! - a layer over a solid base ([`BatchSort::over_solid`]), which at full alpha is in the opaque
//!   list (`0x821f52`-`0x821f68`), ordered there by layer, then model (`0x81ead0`), at
//!   [`SOLID_LAYERS`].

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
    /// [`Entity::to_bits`]; for an attached model the one it hangs from ([`Self::hung_from`]).
    pub group: u64,
    /// The batch's own model, whose layers stay together where two models' batches tie.
    pub model: u64,
    /// Where the model origin is: a billboard card sits at its pivot, not at the model's.
    pub origin: SortOrigin,
}

/// On the root of a unit seated on another: everything that ranks in this model's group ranks in
/// that one's, at its sort depth, while it is seated.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
#[component(storage = "SparseSet")]
pub struct RanksUnder(pub Entity);

/// Where an [`M2BatchSort`] part's model origin is.
#[derive(Clone, Copy, Debug)]
pub enum SortOrigin {
    /// The part's own transform, its mesh in model space.
    Part,
    /// A fixed world point (a static placement's).
    Fixed(Vec3),
    /// This entity's transform (the unit or booth root a card follows).
    Entity(Entity),
    /// This entity's transform, for a part whose own is its attached model's.
    Host(Entity),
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
            model: group,
            origin: SortOrigin::Part,
        })
    }

    /// The key of an attached model's batch: it ranks among the batches of `top`, the model at the
    /// head of its chain of parents, at that model's sort depth.
    pub fn hung_from(self, top: Entity) -> Self {
        Self {
            group: top.to_bits(),
            origin: match self.origin {
                SortOrigin::Part | SortOrigin::Host(_) => SortOrigin::Host(top),
                SortOrigin::Fixed(_) | SortOrigin::Entity(_) => SortOrigin::Entity(top),
            },
            ..self
        }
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
    model: u64,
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

/// The groups of the models seated on another ([`RanksUnder`]), each with the group and the origin
/// of the one at the head of its chain. Empty while nobody rides, so a unit on its own costs no
/// lookup.
#[derive(Resource, Default)]
struct SeatedGroups(HashMap<u64, (u64, Vec3)>);

impl SeatedGroups {
    /// The group and model origin an element of `group` at `origin` ranks at.
    fn place(&self, group: u64, origin: Vec3) -> (u64, Vec3) {
        if self.0.is_empty() {
            return (group, origin);
        }
        self.0.get(&group).copied().unwrap_or((group, origin))
    }
}

/// How many seats up a chain is followed, a backstop against a cycle.
const MAX_SEATS: usize = 8;

fn extract_seated_groups(
    mut groups: ResMut<SeatedGroups>,
    seated: Extract<Query<(Entity, &RanksUnder)>>,
    transforms: Extract<Query<&GlobalTransform>>,
) {
    groups.0.clear();
    for (entity, &RanksUnder(on)) in &seated {
        let mut top = on;
        for _ in 0..MAX_SEATS {
            let Ok((_, up)) = seated.get(top) else {
                break;
            };
            top = up.0;
        }
        if let Ok(at) = transforms.get(top) {
            groups
                .0
                .insert(entity.to_bits(), (top.to_bits(), at.translation()));
        }
    }
}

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
        let in_model = || {
            transform.transform_point(benilla_assets::coords::wow_to_bevy(
                sort.key.billboard_pivot.unwrap_or(sort.key.center),
            ))
        };
        let at = |e: Entity| {
            anchors
                .get(e)
                .map_or(transform.translation(), GlobalTransform::translation)
        };
        let (origin, center) = match sort.origin {
            SortOrigin::Part => (transform.translation(), in_model()),
            SortOrigin::Host(e) => (at(e), in_model()),
            // A card's mesh is centred on its pivot: its centre is the part's position.
            SortOrigin::Fixed(origin) => (origin, transform.translation()),
            SortOrigin::Entity(e) => (at(e), transform.translation()),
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
                model: sort.model,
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
    /// The reference's sort depth: a squared distance from the eye, larger farther, negative for
    /// a pushed centre behind it.
    sort_depth: f32,
    plane: i16,
    /// The element depth, the same measure.
    depth: f32,
    /// The batch's model ([`M2BatchSort::model`]); an effect ranks after every batch it ties with.
    model: u64,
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
    (sorts, seated): (Res<M2Sorts>, Res<SeatedGroups>),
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
                    let (group, origin) = seated.place(s.group, s.origin);
                    ranked.push(Ranked {
                        item: i,
                        list: List::of_effect(bias),
                        group,
                        sort_depth: origin.distance_squared(eye),
                        plane: s.plane,
                        depth: s.center.distance_squared(eye),
                        model: u64::MAX,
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
            let (group, origin) = seated.place(s.group, s.origin);
            let center = s.center_in(&view.world_from_view);
            let (sort_depth, depth) = if s.key.model_depth {
                (origin.distance_squared(eye), center.distance_squared(eye))
            } else {
                let d = pushed_depth(center, eye, s.radius, s.key.push, |p| {
                    rangefinder.distance(&p) > 0.0
                });
                (d, d)
            };
            ranked.push(Ranked {
                item: i,
                list: s.list,
                group,
                sort_depth,
                plane: s.key.priority_plane.into(),
                depth,
                model: s.model,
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
/// one group is plane, element depth farther first, model (by its address, `0x81f032`), element type,
/// layer, index, and each run of one group at one sort depth draws in it a [`RANK_STEP`] apart.
/// Distances grow toward the eye, so ascending is back to front.
///
/// The solid list knows no depth, plane or parent: it runs by layer across every model, then by the
/// batch's own model (`0x81eb12`-`0x81eba9`), so an attached model's layers do not rank with its
/// host's there.
fn assign(ranked: &mut [Ranked], mut set: impl FnMut(usize, f32)) {
    ranked.sort_by(|a, b| {
        if (a.list, b.list) == (List::Solid, List::Solid) {
            return (a.layer, a.model, a.index).cmp(&(b.layer, b.model, b.index));
        }
        a.list
            .cmp(&b.list)
            .then(a.group.cmp(&b.group))
            .then(b.sort_depth.total_cmp(&a.sort_depth))
            .then(a.plane.cmp(&b.plane))
            .then(b.depth.total_cmp(&a.depth))
            .then(a.model.cmp(&b.model))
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
            List::Far => phase_distance(r.sort_depth) + FAR_SIDE_BIAS + rank * RUNG_RANK_STEP,
            List::Near => phase_distance(r.sort_depth) + rank * RANK_STEP,
        };
        set(r.item, distance);
    }
}

/// The squared length a centre's offset from the eye must pass before the push normalises it.
const NORMALISE_MIN_SQ: f32 = 2.384_185_8e-7;

/// A section centre's depth when the batch is not under global flag `0x10`: its squared distance
/// from `eye`, after batch flag `push` moved it along the eye ray by `radius` (`0x1` toward the
/// eye, `0x2` away), negated when the pushed point is `behind` the eye. An unpushed centre is never
/// negated (`0x8222fc`-`0x82232d` has no sign test).
fn pushed_depth(
    center: Vec3,
    eye: Vec3,
    radius: f32,
    push: u8,
    behind: impl Fn(Vec3) -> bool,
) -> f32 {
    let step = match push {
        1 => -radius,
        2 => radius,
        _ => return center.distance_squared(eye),
    };
    // The ray is the centre's offset, normalised only past 2⁻²² (`0x822173`, `0x9ea27c`).
    let offset = center - eye;
    let sq = offset.length_squared();
    let ray = if sq > NORMALISE_MIN_SQ {
        offset / sq.sqrt()
    } else {
        offset
    };
    let pushed = center + ray * step;
    let d = pushed.distance_squared(eye);
    if behind(pushed) {
        -d
    } else {
        d
    }
}

/// A sort depth ([`Ranked::sort_depth`]) as a `Transparent3d` distance, which grows toward the
/// eye: minus the distance in front of it, plus it behind. The root keeps the order the squares
/// give, and puts the draws in yards beside the other lanes' view depths.
fn phase_distance(sort_depth: f32) -> f32 {
    if sort_depth >= 0.0 {
        -sort_depth.sqrt()
    } else {
        (-sort_depth).sqrt()
    }
}

pub(super) fn plugin(app: &mut App) {
    if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
        render_app
            .init_resource::<M2Sorts>()
            .init_resource::<SeatedGroups>()
            .add_systems(ExtractSchedule, (extract_m2_sort, extract_seated_groups))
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
                    model: 7,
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
                model: 7,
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

    /// A passenger's elements rank in the group and at the origin of the vehicle at the head of its
    /// chain (`0x82e36a`-`0x82e3a2`); any other model's stay where they are.
    #[test]
    fn a_passenger_ranks_under_the_vehicle_at_the_head_of_its_chain() {
        use bevy::ecs::system::RunSystemOnce;
        use bevy::render::MainWorld;
        let mut main = MainWorld::default();
        let at = |x: f32| GlobalTransform::from_xyz(x, 0.0, 0.0);
        let tank = main.spawn(at(1.0)).id();
        let turret = main.spawn((at(2.0), RanksUnder(tank))).id();
        let gunner = main.spawn((at(3.0), RanksUnder(turret))).id();
        let mut render = World::new();
        render.init_resource::<SeatedGroups>();
        render.insert_resource(main);
        render
            .run_system_once(extract_seated_groups)
            .expect("extract runs");
        let groups = render.resource::<SeatedGroups>();
        let own = Vec3::new(9.0, 0.0, 0.0);
        for seated in [turret, gunner] {
            assert_eq!(
                groups.place(seated.to_bits(), own),
                (tank.to_bits(), Vec3::X)
            );
        }
        assert_eq!(groups.place(tank.to_bits(), own), (tank.to_bits(), own));
    }

    /// A batch whose sort depth gives the `Transparent3d` distance `at` (minus its yards from the
    /// eye in front of it), the inverse of [`phase_distance`].
    fn item(item: usize, group: u64, at: f32, plane: i16, depth: f32, index: u16) -> Ranked {
        Ranked {
            item,
            list: List::Near,
            group,
            sort_depth: if at <= 0.0 { at * at } else { -at * at },
            plane,
            depth,
            model: group,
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

    /// A batch of an attached model sorts at its top model's origin, about its own sort centre.
    #[test]
    fn an_attached_models_batch_takes_its_hosts_origin_and_keeps_its_centre() {
        use bevy::camera::visibility::SetViewVisibility;
        use bevy::ecs::system::RunSystemOnce;
        use bevy::render::MainWorld;
        let mut main = MainWorld::default();
        let at = |x: f32| GlobalTransform::from_translation(Vec3::new(x, 0.0, 0.0));
        let unit = main.spawn(at(1.0)).id();
        let item = main.spawn(at(2.0)).id();
        let key = BatchSort {
            model_depth: true,
            ..default()
        };
        let own = M2BatchSort {
            key,
            group: item.to_bits(),
            model: item.to_bits(),
            origin: SortOrigin::Part,
        };
        let card = M2BatchSort {
            origin: SortOrigin::Entity(item),
            ..own
        };
        for sort in [own.hung_from(unit), card.hung_from(unit)] {
            let mut part = main.spawn((sort, ViewVisibility::default(), at(3.0)));
            part.get_mut::<ViewVisibility>().unwrap().set_visible();
        }
        let mut render = World::new();
        render.init_resource::<M2Sorts>();
        render.insert_resource(main);
        render
            .run_system_once(extract_m2_sort)
            .expect("extract runs");
        let sorts = &render.resource::<M2Sorts>().0;
        assert_eq!(sorts.len(), 2);
        for s in sorts.values() {
            assert_eq!((s.group, s.model), (unit.to_bits(), item.to_bits()));
            assert_eq!((s.origin.x, s.center.x), (1.0, 3.0));
        }
    }

    /// Two models' batches that tie down to the model keep each model's layers together.
    #[test]
    fn tied_models_do_not_interleave_their_batches() {
        let batch = |i, model, index| Ranked {
            model,
            ..item(i, 1, -50.0, 0, 4.0, index)
        };
        let d = order(vec![
            batch(0, 5, 0),
            batch(1, 9, 0),
            batch(2, 5, 1),
            batch(3, 9, 1),
            effect(4, 0, 4.0, EffectKind::Particles),
        ]);
        assert!(
            d[0] < d[2] && d[2] < d[1] && d[1] < d[3] && d[3] < d[4],
            "{d:?}"
        );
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
            model: u64::MAX,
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
            model: 1,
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
                    model: 7,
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

    /// In the solid list an attached model's layers rank by their own model, not beside its host's:
    /// the layer decides across all models, then the batch's model (`0x81eb12`-`0x81eba9`).
    #[test]
    fn an_attached_models_solid_layers_rank_by_their_own_model() {
        let solid = |i, group, model, layer, index| Ranked {
            list: List::Solid,
            model,
            layer,
            ..item(i, group, -50.0, 0, 4.0, index)
        };
        // The host is model 1, the item on it model 9, the other unit model 4.
        let d = order(vec![
            solid(0, 1, 1, 1, 5),
            solid(1, 1, 9, 1, 3),
            solid(2, 4, 4, 1, 4),
            solid(3, 1, 1, 2, 6),
        ]);
        assert!(d[0] < d[2] && d[2] < d[1] && d[1] < d[3], "{d:?}");
    }

    /// The pass itself gives a passenger's batch and its effect the vehicle's sort depth, so their
    /// planes decide between them and the vehicle's batch; off the seat each is back at its own.
    #[test]
    fn the_pass_ranks_a_passengers_batch_and_effect_at_the_vehicle() {
        use crate::particles::buffer::{
            EffectBlend, EffectDrawSpec, EffectFog, EffectLighting, EffectQuads, EffectVertex,
        };
        use bevy::ecs::system::RunSystemOnce;
        use bevy::render::render_phase::{Draw, DrawError, PhaseItemExtraIndex, TrackedRenderPass};
        use bevy::render::render_resource::CachedRenderPipelineId;
        use bevy::render::view::{ColorGrading, RetainedViewEntity};

        struct NoDraw;
        impl Draw<Transparent3d> for NoDraw {
            fn draw<'w>(
                &mut self,
                _: &'w World,
                _: &mut TrackedRenderPass<'w>,
                _: Entity,
                _: &Transparent3d,
            ) -> Result<(), DrawError> {
                Ok(())
            }
        }

        const VEHICLE: u64 = 1;
        const PASSENGER: u64 = 2;
        let (seat, own) = (Vec3::new(0.0, 0.0, -10.0), Vec3::new(0.0, 0.0, -30.0));
        let mut world = World::new();
        let [camera, vehicle, passenger, cloud] = [(); 4].map(|()| world.spawn_empty().id());

        let functions = DrawFunctions::<Transparent3d>::default();
        let mesh_fn = functions.write().add(NoDraw);
        let effect_fn = functions.write().add_with::<DrawEffects, _>(NoDraw);

        let batch = |group, plane, at| ExtractedM2Sort {
            key: BatchSort {
                model_depth: true,
                priority_plane: plane,
                ..default()
            },
            group,
            model: group,
            origin: at,
            center: at,
            radius: 1.0,
            facing: None,
            list: List::Near,
        };
        world.insert_resource(M2Sorts(HashMap::from_iter([
            (MainEntity::from(vehicle), batch(VEHICLE, 0, seat)),
            (MainEntity::from(passenger), batch(PASSENGER, 1, own)),
        ])));

        let mut quads = EffectQuads::default();
        let start = quads.begin();
        quads.verts.extend(
            [EffectVertex {
                pos: [0.0; 3],
                uv: [0.0; 2],
                color: [1.0; 4],
            }; 4],
        );
        quads.commit_quads(
            start,
            EffectDrawSpec {
                cam: camera,
                texture: AssetId::default(),
                blend: EffectBlend::Add,
                fog: EffectFog::Off,
                lighting: EffectLighting::None,
                anchor: own,
                bias: 0.0,
                sort: Some(EffectSort {
                    group: PASSENGER,
                    origin: own,
                    center: own,
                    plane: -1,
                    kind: EffectKind::Particles,
                }),
                raster_bias: 0,
                raster_slope: 0.0,
                cam_relative: false,
                no_depth_test: false,
                main_entity: cloud,
                light: None,
                clip: None,
            },
        );
        world.insert_resource(EffectMeta::of_draws(quads.draws));

        let view = RetainedViewEntity::new(MainEntity::from(camera), None, 0);
        world.spawn(ExtractedView {
            retained_view_entity: view,
            clip_from_view: Mat4::IDENTITY,
            world_from_view: GlobalTransform::IDENTITY,
            clip_from_world: None,
            hdr: false,
            viewport: UVec4::ZERO,
            color_grading: ColorGrading::default(),
            invert_culling: false,
        });
        let mut phases = ViewSortedRenderPhases::<Transparent3d>::default();
        phases.insert_or_clear(view);
        let phase = phases.get_mut(&view).expect("just made");
        for (entity, draw_function) in
            [(vehicle, mesh_fn), (passenger, mesh_fn), (cloud, effect_fn)]
        {
            phase.add(Transparent3d {
                distance: 0.0,
                pipeline: CachedRenderPipelineId::INVALID,
                entity: (Entity::PLACEHOLDER, MainEntity::from(entity)),
                draw_function,
                batch_range: 0..1,
                extra_index: PhaseItemExtraIndex::None,
                indexed: true,
            });
        }
        world.insert_resource(phases);
        world.insert_resource(functions);

        let mut distances = |seated: SeatedGroups| {
            world.insert_resource(seated);
            world
                .run_system_once(order_m2_transparent)
                .expect("the pass runs");
            let phases = world.resource::<ViewSortedRenderPhases<Transparent3d>>();
            let items = &phases[&view].items;
            [items[0].distance, items[1].distance, items[2].distance]
        };
        let seats = SeatedGroups(HashMap::from_iter([(PASSENGER, (VEHICLE, seat))]));
        let [v, p, e] = distances(seats);
        assert!((e + 10.0).abs() < 0.01, "the effect at the vehicle: {e}");
        assert!((p + 10.0).abs() < 0.01, "the batch at the vehicle: {p}");
        assert!(e < v && v < p, "by plane: {e} {v} {p}");
        let [v, p, e] = distances(SeatedGroups::default());
        assert!((v + 10.0).abs() < 0.01, "{v}");
        assert!(
            (p + 30.0).abs() < 0.01 && (e + 30.0).abs() < 0.01,
            "{p} {e}"
        );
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
                    model: 7,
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
                        model: 7,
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

    /// The order pass over `batches` and `effects` in a view at `world_from_view`: each item's
    /// distance, batches first, in the order given.
    fn pass_distances(
        world_from_view: GlobalTransform,
        batches: Vec<ExtractedM2Sort>,
        effects: Vec<EffectSort>,
    ) -> Vec<f32> {
        use crate::particles::buffer::{
            EffectBlend, EffectDrawSpec, EffectFog, EffectLighting, EffectQuads, EffectVertex,
        };
        use bevy::ecs::system::RunSystemOnce;
        use bevy::render::render_phase::{Draw, DrawError, PhaseItemExtraIndex, TrackedRenderPass};
        use bevy::render::render_resource::CachedRenderPipelineId;
        use bevy::render::view::{ColorGrading, RetainedViewEntity};

        struct NoDraw;
        impl Draw<Transparent3d> for NoDraw {
            fn draw<'w>(
                &mut self,
                _: &'w World,
                _: &mut TrackedRenderPass<'w>,
                _: Entity,
                _: &Transparent3d,
            ) -> Result<(), DrawError> {
                Ok(())
            }
        }

        let mut world = World::new();
        let camera = world.spawn_empty().id();
        let functions = DrawFunctions::<Transparent3d>::default();
        let mesh_fn = functions.write().add(NoDraw);
        let effect_fn = functions.write().add_with::<DrawEffects, _>(NoDraw);
        let parts: Vec<Entity> = batches.iter().map(|_| world.spawn_empty().id()).collect();
        let clouds: Vec<Entity> = effects.iter().map(|_| world.spawn_empty().id()).collect();
        world.insert_resource(M2Sorts(HashMap::from_iter(
            parts.iter().map(|&e| MainEntity::from(e)).zip(batches),
        )));
        let mut quads = EffectQuads::default();
        for (&cloud, sort) in clouds.iter().zip(effects) {
            let start = quads.begin();
            quads.verts.extend(
                [EffectVertex {
                    pos: [0.0; 3],
                    uv: [0.0; 2],
                    color: [1.0; 4],
                }; 4],
            );
            quads.commit_quads(
                start,
                EffectDrawSpec {
                    cam: camera,
                    texture: AssetId::default(),
                    blend: EffectBlend::Add,
                    fog: EffectFog::Off,
                    lighting: EffectLighting::None,
                    anchor: sort.origin,
                    bias: 0.0,
                    sort: Some(sort),
                    raster_bias: 0,
                    raster_slope: 0.0,
                    cam_relative: false,
                    no_depth_test: false,
                    main_entity: cloud,
                    light: None,
                    clip: None,
                },
            );
        }
        world.insert_resource(EffectMeta::of_draws(quads.draws));
        world.insert_resource(SeatedGroups::default());
        let view = RetainedViewEntity::new(MainEntity::from(camera), None, 0);
        world.spawn(ExtractedView {
            retained_view_entity: view,
            clip_from_view: Mat4::IDENTITY,
            world_from_view,
            clip_from_world: None,
            hdr: false,
            viewport: UVec4::ZERO,
            color_grading: ColorGrading::default(),
            invert_culling: false,
        });
        let mut phases = ViewSortedRenderPhases::<Transparent3d>::default();
        phases.insert_or_clear(view);
        let phase = phases.get_mut(&view).expect("just made");
        let items = parts.iter().map(|&e| (e, mesh_fn, 0));
        let draws = clouds
            .iter()
            .enumerate()
            .map(|(i, &e)| (e, effect_fn, i as u32));
        for (entity, draw_function, draw) in items.chain(draws) {
            phase.add(Transparent3d {
                distance: 0.0,
                pipeline: CachedRenderPipelineId::INVALID,
                entity: (Entity::PLACEHOLDER, MainEntity::from(entity)),
                draw_function,
                batch_range: draw..draw + 1,
                extra_index: PhaseItemExtraIndex::None,
                indexed: true,
            });
        }
        world.insert_resource(phases);
        world.insert_resource(functions);
        world
            .run_system_once(order_m2_transparent)
            .expect("the pass runs");
        let phases = world.resource::<ViewSortedRenderPhases<Transparent3d>>();
        phases[&view].items.iter().map(|i| i.distance).collect()
    }

    /// One model's batch at `at`, its own group, its origin and centre both there.
    fn lone_batch(
        group: u64,
        at: Vec3,
        model_depth: bool,
        push: u8,
        radius: f32,
    ) -> ExtractedM2Sort {
        ExtractedM2Sort {
            key: BatchSort {
                model_depth,
                push,
                radius,
                ..default()
            },
            group,
            model: group,
            origin: at,
            center: at,
            radius,
            facing: None,
            list: List::Near,
        }
    }

    /// An eye at the origin looking `yaw` radians left of Bevy's -Z.
    fn eye_turned(yaw: f32) -> GlobalTransform {
        GlobalTransform::from(Transform::from_rotation(Quat::from_rotation_y(yaw)))
    }

    /// 12340 measures both depths as the squared distance from the eye (`0x82e37f`, `0x82231f`):
    /// a batch near the edge of the view 10.6 yd away draws before one straight ahead at 9 yd,
    /// though it is nearer along the view axis (7.5 yd), and the two keep that order as the
    /// camera turns, where the view axis would put the one ahead first and swap them as the camera
    /// turns toward the other.
    #[test]
    fn the_sort_depth_is_the_distance_from_the_eye_whichever_way_it_looks() {
        let edge = Vec3::new(-7.5, 0.0, -7.5);
        let ahead = Vec3::new(0.0, 0.0, -9.0);
        for model_depth in [true, false] {
            for yaw in [0.0, 0.2, 0.4, -0.3] {
                let d = pass_distances(
                    eye_turned(yaw),
                    vec![
                        lone_batch(1, edge, model_depth, 0, 1.0),
                        lone_batch(2, ahead, model_depth, 0, 1.0),
                    ],
                    vec![],
                );
                assert!(d[0] < d[1], "{model_depth} {yaw}: {d:?}");
                assert!((d[0] + edge.length()).abs() < 1e-3, "in yards: {d:?}");
                assert!((d[1] + 9.0).abs() < 1e-3, "in yards: {d:?}");
            }
        }
    }

    /// A pushed centre behind the eye negates its depth and draws last (`0x8221f2`-`0x82220f`,
    /// `0x8222e1`-`0x8222f8`); an unpushed centre (`0x8222fc`-`0x82232d`) and a model's origin
    /// (`0x82e37f`) keep theirs, so behind the eye 5 yd away they draw before a batch 3 yd ahead.
    #[test]
    fn behind_the_eye_only_a_pushed_centre_draws_last() {
        let behind = Vec3::new(0.0, 0.0, 5.0);
        let ahead = Vec3::new(0.0, 0.0, -3.0);
        for push in [1, 2] {
            let d = pass_distances(
                eye_turned(0.0),
                vec![
                    lone_batch(1, behind, false, push, 0.5),
                    lone_batch(2, ahead, false, 0, 0.5),
                ],
                vec![],
            );
            assert!(d[1] < d[0], "pushed {push}: {d:?}");
        }
        for model_depth in [false, true] {
            let d = pass_distances(
                eye_turned(0.0),
                vec![
                    lone_batch(1, behind, model_depth, 0, 0.5),
                    lone_batch(2, ahead, false, 0, 0.5),
                ],
                vec![],
            );
            assert!(d[0] < d[1], "{model_depth}: {d:?}");
        }
    }

    /// A pushed centre that the push takes past the eye is behind it: pushed 1 yd toward an eye
    /// 0.5 yd away, it draws after a batch 0.3 yd ahead.
    #[test]
    fn a_centre_pushed_past_the_eye_draws_last() {
        let d = pass_distances(
            eye_turned(0.0),
            vec![
                lone_batch(1, Vec3::new(0.0, 0.0, -0.5), false, 1, 1.0),
                lone_batch(2, Vec3::new(0.0, 0.0, -0.3), false, 0, 1.0),
            ],
            vec![],
        );
        assert!(d[1] < d[0], "{d:?}");
        assert!((d[0] - 0.5).abs() < 1e-4, "{d:?}");
    }

    /// A model's particles and ribbons sort at its origin's distance from the eye (`0x82198a`,
    /// `0x822712`), unsigned: a cloud at the edge of the view 10.6 yd away draws before a batch
    /// straight ahead at 9, and one behind the eye at 5 before a batch 3 yd ahead.
    #[test]
    fn an_effect_sorts_at_its_models_distance_from_the_eye() {
        let cloud = |group, at: Vec3, kind| EffectSort {
            group,
            origin: at,
            center: at,
            plane: 0,
            kind,
        };
        for kind in [EffectKind::Particles, EffectKind::Ribbon] {
            for (at, ahead) in [
                (Vec3::new(-7.5, 0.0, -7.5), Vec3::new(0.0, 0.0, -9.0)),
                (Vec3::new(0.0, 0.0, 5.0), Vec3::new(0.0, 0.0, -3.0)),
            ] {
                let d = pass_distances(
                    eye_turned(0.0),
                    vec![lone_batch(2, ahead, false, 0, 1.0)],
                    vec![cloud(1, at, kind)],
                );
                assert!(d[1] < d[0], "{kind:?} {at}: {d:?}");
            }
        }
    }

    /// The push's ray is the centre's offset from the eye, normalised only when its square passes
    /// 2⁻²² (`0x822173`-`0x8221a3`): closer in, the raw offset moves the centre by the radius times
    /// itself, not by the radius.
    #[test]
    fn a_centre_at_the_eye_is_pushed_by_its_raw_offset() {
        let eye = Vec3::ZERO;
        let offset = Vec3::new(1.0e-4, 0.0, 0.0);
        let d = pushed_depth(eye + offset, eye, 1.0, 2, |_| false);
        assert!((d - 4.0e-8).abs() < 1.0e-10, "{d}");
        let far = Vec3::new(1.0e-3, 0.0, 0.0);
        let d = pushed_depth(eye + far, eye, 1.0, 2, |_| false);
        assert!((d - 1.002_001).abs() < 1.0e-4, "{d}");
    }

    /// The `Transparent3d` distance is the root of the sort depth: minus it in front of the eye,
    /// plus it behind.
    #[test]
    fn a_sort_depth_reaches_bevy_in_yards() {
        assert_eq!(phase_distance(400.0), -20.0);
        assert_eq!(phase_distance(-25.0), 5.0);
        assert_eq!(phase_distance(0.0), 0.0);
        assert!(phase_distance(401.0) < phase_distance(400.0));
    }
}
