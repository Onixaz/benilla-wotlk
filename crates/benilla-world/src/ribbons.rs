//! M2 ribbon trails: weapon enchant trails, wisp streamers, spell-missile trails. The 1.12 client
//! keeps a ribbon as a ring of edges, vertex pairs across the node the live bone matrix places
//! each frame, committed at `edgesPerSecond`, aged out at `edgeLifetime` and drawn as a strip whose
//! `u` slides with age, so the texture's transparent tail is the fade. An edge keeps the colour and
//! alpha it is committed with. The enable track only stops the emission: the edges draw on until they
//! run out, and the strip ends where its head last was (`0x97f570`, `0x98013c`-`0x98015e`).
//!
//! A trail goes with its owner: a freed model's ribbons go with it, and an ended effect's leave the
//! mesh pass at once (`0x6f8905`, `0x6f890e`, read at `0x828eda`). A missile's, marked with
//! [`OwnerLoss::Drain`], runs out in place: its end stops the emission and keeps the model until no
//! edge is left (`0x703810`, `0x7038bc` -> `0x8241d0`).

use std::collections::VecDeque;

use benilla_assets::coords::wow_to_bevy;
use benilla_assets::ModelRibbon;
use benilla_formats::ParticleBlend;
use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;

use crate::model_render::{EffectKind, EffectSort, SortOrigin};
use crate::particles::buffer::{EffectDrawSpec, EffectFog, EffectQuads, EffectVertex};
use crate::particles::OwnerLoss;
use crate::view::WorldCamera;

/// A backstop cap on stored edges; the reference's ring holds `ceil(rate·lifetime) + 2`.
const MAX_EDGES: usize = 512;

/// This frame's ribbon census: a trail carries no `ModelPart` or `ParticleEmitter`, so neither
/// the visibility nor the particle census counts it.
#[derive(Resource, Default)]
pub struct RibbonVerdict {
    /// Trails alive this frame, streaming or draining.
    pub trails: usize,
    /// Trails that wrote a strip into the shared effect stream.
    pub drawn: usize,
}

/// One committed edge: its vertex pair in the stored frame and its birth on the shared clock.
struct Edge {
    top: Vec3,
    bottom: Vec3,
    born: f32,
    /// Seconds alive from the backdated birth: the reference's per-edge age array
    /// (`emitter+0x0c`), which the gravity step reads.
    age: f32,
    /// The colour and alpha of the frame that committed it, the model's alpha included: the update
    /// writes them into this frame's edges and the live head alone (`0x9801f5`, `0x980219`,
    /// `0x9802c2`, `0x9802d2`), and its walk over the older edges leaves them (`0x980341`-`0x9804ea`).
    rgba: [f32; 4],
}

/// The alpha under which a vertex's byte is 0 (`0x97fba0` rounds it). The strip's draw tests its alpha
/// against 1/255 in blend modes 2, 4, 5 and 6 (`0x980e20` -> `0x873ee0`, table `0xad8b7c`), and the
/// stock ribbons have no others.
const UNSEEN_ALPHA: f32 = 0.5 / 255.0;

/// One frame's gravity rise for an edge, world +Z yards: the reference's
/// `gravity · ((age + age) + dt) · dt`, then `age += dt`. It telescopes to `gravity · t²`, upward
/// for a positive gravity (two `fadd`s, no `fchs`).
fn gravity_step(gravity: f32, age: f32, dt: f32) -> f32 {
    gravity * ((age + age) + dt) * dt
}

/// A live ribbon trail riding `owner`, drawn in world space; its translation is the sort anchor.
#[derive(Component)]
pub struct RibbonTrail {
    def: benilla_formats::RibbonEmitterDef,
    /// The emission origin in the owner's frame (`position − bone_pivot` for a joint owner).
    local_offset: Vec3,
    /// The node source; `None` once the owner is gone and the trail drains ([`OwnerLoss::Drain`]).
    owner: Option<Entity>,
    /// The clock the `+0xc0` enable gate is sampled against every frame.
    seq: RibbonSeq,
    /// The model whose alpha ([`crate::model_fade::ModelAlphas`]) scales each new edge's, `None` for
    /// one that never fades: the effect pass hands the emitter the sampled alpha times the model's
    /// `+0x198` every frame (`0x828d6d`-`0x828d7a`). No alpha drops the draw itself.
    alpha_src: Option<Entity>,
    /// It rides a placed doodad, whose own cull bounds its draw; an entity-owned trail's is bounded
    /// by the far-clip wall.
    placed: bool,
    /// The model root whose scene animate list membership gates the tick (`0x821bfd` ->
    /// `0x828a00` -> `0x980090` at `0x828e8a`): a placed doodad's
    /// [`crate::doodad_anim::DoodadAnimHost`] or a unit's or GameObject's
    /// [`crate::scene_list::SceneAnimLinked`]; `None` follows the draw set alone. An attached child
    /// model under another root is reached only while the parent's attachment visibility track
    /// shows its slot (`0x82e550` -> `0x82e5b8`, read at `0x828f50`/`0x828f57`).
    link_root: Option<Entity>,
    /// The frame the committed edges are stored in: world on the ground, the deck while the owning
    /// model rides a transport ([`crate::ride_frame`]). The reference stores and re-projects them
    /// with no `0x100` gate: a trail is always ride-framed, a particle cloud only in world mode.
    ride: crate::ride_frame::StoredFrame,
    /// Committed edges, newest last; the live head is added only at draw.
    edges: VecDeque<Edge>,
    /// The head of the last frame that emitted, in the edges' frame: the end of the strip while none
    /// is live. 12340 keeps it in the ring's write slot, which its walk over the edges doesn't reach
    /// (`0x9804ea`), so it takes no gravity and no age, and draws it with them (`0x980c5d`-`0x980c6c`).
    last_head: Option<Edge>,
    accumulator: f32,
    /// Seconds since spawn: the clip clock a fixed-slot trail's keyed tracks sample, as an
    /// effect's ribbons spawn at its clip start.
    age: f32,
    texture: Handle<Image>,
    /// The owner-last draw-order rung, added to the sort key; 0 with a [`Self::sort`].
    bias: f32,
    /// The owning model instance and its origin: the trail's place among the model's batches.
    sort: Option<(u64, SortOrigin)>,
    /// The owner model's bound sphere: the water-plane side is the model's, never the head's.
    water_bound: (Vec3, f32),
    /// The model frame's pane alpha ([`Self::set_alpha`]); 1.0 in the world.
    pane_alpha: f32,
    /// The seconds a frame scene's trail has stood out of its frame's walk
    /// ([`crate::scene_list::FrameReach`]) while the scene's clock ran on, which its next step
    /// takes whole (`0x828ccc`-`0x828cfe`).
    away: f32,
    /// A frame scene's trail that passed its frame's walk in this frame's step, so it may have
    /// drawn ([`Self::walked_in_frame`]).
    walked: bool,
}

impl RibbonTrail {
    /// Scale this trail's new edges by its model frame's pane alpha: 12340 multiplies the model's
    /// `+0x198`, which holds the frame's fade, into each ribbon's sampled alpha (`0x828d71`).
    pub fn set_alpha(&mut self, alpha: f32) {
        self.pane_alpha = alpha;
    }

    /// The model instance the trail ranks in, for dependent-crate tests; `None` draws it after the
    /// model's batches.
    #[cfg(any(test, feature = "test-support"))]
    pub fn sort_group(&self) -> Option<u64> {
        self.sort.map(|(group, _)| group)
    }

    /// The entity the trail leaves, for dependent-crate tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn owner(&self) -> Option<Entity> {
        self.owner
    }

    /// The emitter bone, the id `WOW_PHASE=particles:<bone>` arms on and the asset dumps print.
    pub fn bone(&self) -> u16 {
        self.def.bone
    }

    /// The committed strip in world space, as drawn; the trail census reads it.
    pub fn strip_world(&self) -> impl Iterator<Item = Vec3> + '_ {
        self.edges
            .iter()
            .flat_map(move |e| [self.ride.to_world(e.top), self.ride.to_world(e.bottom)])
    }

    /// The transport this trail's edges are stored against; `None` on the ground.
    pub fn deck(&self) -> Option<Entity> {
        self.ride.source()
    }

    /// The model a frame scene's walk must reach for this trail to step and draw
    /// ([`crate::scene_list::FrameReach`]): its alpha source, else its owner.
    pub fn frame_model(&self) -> Option<Entity> {
        self.alpha_src.or(self.owner)
    }

    /// A frame scene's trail that passed its frame's walk in this frame's step (it may have drawn):
    /// every draw it made this frame carries it as producer.
    pub fn walked_in_frame(&self) -> bool {
        self.walked
    }

    /// The authored edge lifetime (s); a streak's world length over it gives the host's speed.
    pub fn edge_lifetime(&self) -> f32 {
        self.def.edge_lifetime
    }

    /// The authored blend and the committed edge count (0 = nothing drawn yet).
    pub fn shape(&self) -> (ParticleBlend, usize) {
        (self.def.blend, self.edges.len())
    }

    /// The host entity whose playing sequence clocks a [`RibbonSeq::Host`] trail; `None` for a
    /// fixed slot ([`RibbonSeq::Fixed`]).
    pub fn seq_host(&self) -> Option<Entity> {
        match self.seq {
            RibbonSeq::Host(h) => Some(h),
            RibbonSeq::Fixed(_) => None,
        }
    }
}

/// What decides a trail's `+0xc0` enable gate: the reference's per-ribbon `block+0xbc` byte,
/// re-read every frame.
#[derive(Clone, Copy)]
pub enum RibbonSeq {
    /// The sequence this entity plays, re-read each frame, since a trap springs or a door opens.
    Host(Entity),
    /// A fixed file sequence slot for life, such as a worn item's `Stand` (0).
    Fixed(u16),
}

/// Spawns a trail for one [`ModelRibbon`] riding `owner`: a host-bone joint (`use_pivot` rebases
/// by the def's baked pivot) or a model or item root. `owner_scale`, the placement's largest scale,
/// takes [`ModelRibbon::owner_reach`] to world yards for the draw-order rung. `None` without a
/// texture or with degenerate emission. A gated trail still spawns: its gate is sampled live.
pub fn spawn_ribbon(
    commands: &mut Commands,
    ribbon: &ModelRibbon,
    owner: Entity,
    use_pivot: bool,
    owner_scale: f32,
    seq: RibbonSeq,
    alpha_src: Option<Entity>,
    placed: bool,
) -> Option<Entity> {
    spawn_ribbon_linked(
        commands,
        ribbon,
        owner,
        use_pivot,
        owner_scale,
        seq,
        alpha_src,
        placed,
        None,
        None,
    )
}

/// Spawns a trail as [`spawn_ribbon`] does, and records the model root whose scene animate list
/// membership gates its tick (`0x821bfd` -> `0x828a00` -> `0x980090`). `sort` is the owning model
/// instance and its origin, the trail's place among the model's batches; without one the trail
/// takes the draw-order rung.
pub fn spawn_ribbon_linked(
    commands: &mut Commands,
    ribbon: &ModelRibbon,
    owner: Entity,
    use_pivot: bool,
    owner_scale: f32,
    seq: RibbonSeq,
    alpha_src: Option<Entity>,
    placed: bool,
    link_root: Option<Entity>,
    sort: Option<(u64, SortOrigin)>,
) -> Option<Entity> {
    // `WOW_NO_PARTICLES` turns ribbons off too.
    if std::env::var_os("WOW_NO_PARTICLES").is_some() {
        return None;
    }
    let texture = ribbon.texture.clone()?;
    let def = ribbon.def.clone();
    // The peaks, not the first keys: a keyed slash (HolySmite) is born at height 0.
    if def.edges_per_second <= 0.0
        || (def.height_above.peak().max(0.0) + def.height_below.peak().max(0.0)) <= 0.0
    {
        return None; // nothing to trail
    }
    let p = def.position;
    let local = if use_pivot {
        [
            p[0] - ribbon.bone_pivot[0],
            p[1] - ribbon.bone_pivot[1],
            p[2] - ribbon.bone_pivot[2],
        ]
    } else {
        p
    };
    Some(
        commands
            .spawn((
                // The sim writes the sort anchor here each frame, where the phase probe reads it.
                Transform::IDENTITY,
                RibbonTrail {
                    local_offset: wow_to_bevy(local),
                    def,
                    owner: Some(owner),
                    seq,
                    alpha_src,
                    placed,
                    link_root,
                    ride: crate::ride_frame::StoredFrame::default(),
                    edges: VecDeque::new(),
                    last_head: None,
                    accumulator: 0.0,
                    age: 0.0,
                    texture,
                    bias: if sort.is_some() {
                        0.0
                    } else {
                        crate::particles::owner_last_bias(ribbon.owner_reach * owner_scale)
                    },
                    sort,
                    water_bound: ribbon.water_bound,
                    pane_alpha: 1.0,
                    away: 0.0,
                    walked: false,
                },
            ))
            .id(),
    )
}

/// Whether first person hides a model: our own unit's body, and what hangs on it. At a zoom fade of
/// 0 the player's draw bits clear (`0x4f8691`, `0x6e0886`-`0x6e08a5`, `0x4f8e35`-`0x4f8e8c`), and with
/// them the whole of its trails, older edges too (`0x828eda`).
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct FirstPersonBody<'w, 's> {
    viewer: Option<Res<'w, crate::view::Viewer>>,
    #[allow(clippy::type_complexity)] // one query, a model's place in the chain
    chain: Query<
        'w,
        's,
        (
            Has<crate::world_unit::ViewerUnit>,
            Option<&'static crate::model_fade::ParentModel>,
        ),
    >,
}

impl FirstPersonBody<'_, '_> {
    fn hides(&self, model: Entity) -> bool {
        if self.viewer.as_ref().is_none_or(|v| v.self_fade > 0.0) {
            return false;
        }
        let mut at = Some(model);
        for _ in 0..crate::model_fade::MAX_MODEL_CHAIN {
            match at.and_then(|m| self.chain.get(m).ok()) {
                Some((true, _)) => return true,
                Some((false, parent)) => at = parent.map(|p| p.0),
                None => return false,
            }
        }
        false
    }
}

/// Per frame: places nodes, commits and expires edges, applies gravity and writes the strips.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(crate) fn simulate_ribbons(
    time: Res<Time>,
    mut commands: Commands,
    // Owners only, disjoint from the trail query's `&mut GlobalTransform`.
    transforms: Query<&GlobalTransform, crate::particles::NoEffect>,
    // The enable gate's clock for a `RibbonSeq::Host`, at the ribbon's own bone.
    hosts: crate::scene_list::BoneHostQuery,
    images: Res<Assets<Image>>,
    mut quads: ResMut<EffectQuads>,
    model_alphas: crate::model_fade::ModelAlphas,
    world_cam: Query<(Entity, &GlobalTransform), With<WorldCamera>>,
    interleave: crate::particles::WaterInterleave,
    // The far-clip wall bounds an entity-owned trail's draw.
    view: Res<crate::view::ViewDistance>,
    // The model roots' scene animate list membership written by the frame's culls.
    links: crate::scene_list::ModelLinks,
    first_person: FirstPersonBody,
    rides: crate::ride_frame::RideFrames,
    mut verdict: ResMut<RibbonVerdict>,
    // A booth-layered trail draws to its own booth's camera, matched by layer, as an emitter does.
    booth_cams: Query<(Entity, &RenderLayers, &Camera), (With<Camera3d>, Without<WorldCamera>)>,
    mut trails: Query<
        (
            Entity,
            &mut RibbonTrail,
            &mut Transform,
            &mut GlobalTransform,
            Option<&RenderLayers>,
            Option<&crate::particles::buffer::EffectLightOverride>,
            Option<&crate::particles::EmitterFade>,
            Option<&OwnerLoss>,
            Has<crate::scene_list::FrameSceneMember>,
        ),
        // Keeps the camera's `&GlobalTransform` read disjoint from these writes, and the
        // particles' emitters and draws, which the sim beside it writes.
        crate::particles::EffectWrite,
    >,
) {
    *verdict = RibbonVerdict::default();
    let Ok((cam, cam_tf)) = world_cam.single() else {
        return;
    };
    let cam_pos = cam_tf.translation();
    // The owner mesh's far-clip axis, so a trail crosses the wall with its model.
    let cam_fwd = Vec3::from(cam_tf.forward());
    let dt = time.delta_secs().min(0.1);
    // A frame scene's clock runs on whole while one of its models is out of its walk.
    let raw_dt = time.delta_secs();
    let now = time.elapsed_secs();
    let shared_now = time.elapsed_secs_f64();
    for (
        entity,
        mut trail,
        mut entity_tf,
        mut entity_global,
        layers,
        light_override,
        fade,
        owner_loss,
        frame_member,
    ) in &mut trails
    {
        let booth = layers
            .filter(|l| !l.intersects(&RenderLayers::default()))
            .and_then(|l| booth_cams.iter().find(|(_, cl, _)| cl.intersects(l)));
        let RibbonTrail {
            def,
            local_offset,
            owner,
            seq,
            alpha_src,
            placed,
            link_root,
            ride,
            edges,
            last_head,
            accumulator,
            age,
            texture,
            bias,
            sort,
            water_bound,
            pane_alpha,
            away,
            walked,
        } = &mut *trail;
        // Set again below once it may draw this frame.
        *walked = false;

        if owner.is_some_and(|o| !transforms.contains(o)) {
            *owner = None;
        }
        let head = owner.and_then(|o| transforms.get(o).ok()).map(|owner_gt| {
            let node = owner_gt.transform_point(*local_offset);
            // The cross-section axis is the live bone's local +Y: the reference captures the basis
            // each frame, and the strip spans `±heightAbove/Below` along that row alone, as long as the
            // scales of the model and its bones make it (`0x97fa98`-`0x97faba`; below
            // `0x97f777`-`0x97f799`, above `0x97f827`-`0x97f83d`).
            let axis = owner_gt
                .affine()
                .transform_vector3(wow_to_bevy([0.0, 1.0, 0.0]));
            (node, axis)
        });
        if head.is_none() && (owner_loss != Some(&OwnerLoss::Drain) || edges.is_empty()) {
            commands.entity(entity).despawn();
            continue;
        }
        verdict.trails += 1;

        // The owning model's transport, up the `ParentModel` chain; one streamed out reads as
        // none, which hands the edges back to the world where they stood.
        let deck = alpha_src
            .or(*owner)
            .and_then(|model| rides.source(model))
            .and_then(|t| {
                transforms
                    .get(t)
                    .ok()
                    .map(|gt| (t, crate::ride_frame::ride_matrix(gt)))
            });
        // Boarding and leaving re-express the stored edges; a moving deck folds nothing, since the
        // draw's live `A` carries the strip.
        if let Some(fold) = ride.retarget(deck) {
            for e in edges.iter_mut().chain(last_head.as_mut()) {
                e.top = fold.transform_point3(e.top);
                e.bottom = fold.transform_point3(e.bottom);
            }
        }
        let (to_deck, to_world) = match ride.matrix() {
            Some(a) => (Some(a.inverse()), Some(a)),
            None => (None, None),
        };

        // The animate-list gate: the reference updates a model's ribbons in the effect pass of a
        // linked model (`0x821bfd` -> `0x828a00` -> `0x980090` at `0x828e8a`), whose culls also
        // link a rejected doodad within 10 yd (`0x799a79` -> `0x799aab`); unlinked, a trail
        // freezes and resumes with one frame's dt. An attached child model's slot byte is the
        // parent's attachment visibility track (`0x82e550` -> `0x82e5b8`, read at
        // `0x828f50`/`0x828f57`). A draining trail never freezes: frozen, it could never empty
        // and despawn.
        let linked = match (*link_root, head.is_some()) {
            (_, false) => true,
            (root, true) => {
                let attached_shown = |model: Option<Entity>| match (*link_root, model) {
                    (Some(parent), Some(m)) if parent != m => links.shown(m, shared_now),
                    _ => true,
                };
                root.or(*alpha_src)
                    .or(*owner)
                    .is_none_or(|r| links.linked(r))
                    && attached_shown(*owner)
                    && attached_shown(*alpha_src)
            }
        };
        // A booth's scene ticks while its camera draws, as its emitters do.
        let asleep = head.is_some() && booth.is_some_and(|(_, _, c)| !c.is_active);
        if !linked || asleep {
            // Expiry reads the shared clock (`now - born`), so a frozen trail moves `born` on by
            // dt to hold each edge's age.
            for e in edges.iter_mut() {
                e.born += dt;
            }
            continue;
        }
        // A frame scene's model out of its frame's walk (a select record another replaced, one
        // under a stage still loading; [`crate::scene_list::FrameReach`]): the walk never reaches
        // it (`0x828a12`, `0x828f30`-`0x828f5e`), so its trails neither step nor draw while the
        // scene's clock runs on. Their edges' ages (`now - born`) take the time away, and the next
        // step takes it whole (scene time less `model+0x8c`, `0x828ccc`-`0x828cfe`), held to the
        // edge lifetime as the ribbon step holds its dt (`0x9800d3`-`0x980101`).
        if frame_member
            && head.is_some()
            && alpha_src
                .or(*owner)
                .is_some_and(|m| !links.frame.reached(m))
        {
            *away += raw_dt;
            continue;
        }
        // A frame scene's trail past the walk may draw this frame: the click's frame may still
        // withdraw it (`retract_unreached_frame_effects` in the app).
        *walked = frame_member;
        let dt = if *away > 0.0 {
            (std::mem::take(away) + raw_dt).min(def.edge_lifetime)
        } else {
            dt
        };
        // A linked trail ticks whether the culls kept its model or not, and one they left out draws
        // nothing: the effect pass updates it (`0x828e8a`) and then tests the model's draw bits
        // (`0x828eda`, `0x828f05`).
        let drawn = head.is_none_or(|(node, _)| {
            link_root
                .or(*alpha_src)
                .or(*owner)
                .is_none_or(|r| links.drawn(r))
                && (*placed
                    // Entity-owned: server visibility bounds these, but vmangos streams transports
                    // map-wide, so the far-clip wall applies as to every world-lane emitter.
                    // Measured from the live node: a frozen trail's stale anchor would latch a
                    // moving owner out.
                    || (owner.is_none_or(|o| links.scene.drawn(o))
                        && crate::view::within_farclip(view.farclip, cam_pos, cam_fwd, node, 0.0)))
        }) && !alpha_src.or(*owner).is_some_and(|m| first_person.hides(m));

        // The ribbon's tracks sample its own bone state (`0x830785`-`0x83078f`): the host bone's
        // slot and clip time for a Host trail, the fixed slot on the trail's age (wrapped by the
        // slot's loop) for an item or doodad trail, whose bone state keeps advancing its time.
        *age += dt;
        let gseq_now = f64::from(*age);
        let (clock, host_missing) = match *seq {
            RibbonSeq::Fixed(slot) => (
                benilla_formats::TrackClock::primary(Some(slot as usize), *age),
                false,
            ),
            RibbonSeq::Host(h) => match hosts.get(h) {
                Ok(host) => (
                    crate::scene_list::AttachmentPose::from_host(host)
                        .bone_play(def.bone, shared_now),
                    false,
                ),
                Err(_) => (benilla_formats::TrackClock::default(), true),
            },
        };
        // The reference stores each edge's vertex pair and its colour, so every track samples at
        // the commit.
        let h_above = def.height_above.sample_at(clock, gseq_now).max(0.0);
        let h_below = def.height_below.sample_at(clock, gseq_now).max(0.0);
        // Raw authored RGB and alpha: the effect shader decodes gamma once, texture included. The
        // alpha takes the model's `+0x198` (`0x828d71`): a unit's or effect's composed alpha, a
        // placed doodad's distance fade (`0x791e60`, `0x791e7c`), a pane's own.
        let rgb = def.color.sample_at(clock, gseq_now);
        let model_alpha = alpha_src.map_or(1.0, |e| model_alphas.get(e))
            * fade.map_or(1.0, |f| f.distance_alpha(cam_pos))
            * *pane_alpha;
        let alpha = def.alpha.sample_at(clock, gseq_now) * model_alpha;
        let rgba = [rgb[0], rgb[1], rgb[2], alpha.clamp(0.0, 1.0)];

        // The `+0xc0` enable gate, sampled live against the host's sequence. The per-ribbon byte
        // `block+0xbc` is the sampled `visibilityTrack`: 0 from the ctor, 1 from the loader, then
        // each frame `values[k0]`; nothing else writes it. A clear byte stops the emission alone
        // (`0x828e46` -> `0x97f570`): the edges age and draw on until they run out, and on again the
        // strip goes on from the new place.
        let emits = def.visible.as_ref().is_none_or(|vis| match *seq {
            RibbonSeq::Fixed(slot) => vis.at_slot(Some(slot as usize), *age, gseq_now),
            // No clock yet: the host is still being built. The reference arms a sequence as the
            // M2 goes live, so this makes no edge rather than invent a lit frame.
            RibbonSeq::Host(_) => !host_missing && vis.at_slot(clock.seq, clock.time, gseq_now),
        });
        let head = head.filter(|_| emits);
        // On again, it starts at phase 0 (`0x97f594`, `0x97f9c7`, `0x97fa38`).
        if !emits {
            *accumulator = 0.0;
        }

        while edges
            .front()
            .is_some_and(|e| now - e.born >= def.edge_lifetime)
        {
            edges.pop_front();
        }
        // Gravity: both vertices of every live edge rise by `gravity_step`, with no velocity and no
        // other scale. The axis is world up in either store, which is why
        // `crate::ride_frame::ride_matrix` is yaw only.
        for e in edges.iter_mut() {
            let term = gravity_step(def.gravity, e.age, dt);
            e.top.y += term;
            e.bottom.y += term;
            e.age += dt;
        }
        // Emission: the reference commits `floor(dt·eps + phase)` edges a frame, carries the
        // fraction as the phase and backdates each inside the frame.
        if let Some((node, axis)) = head {
            // Birth fold: the live world node and axis into the store's frame.
            let (node, axis) = match to_deck {
                Some(inv) => (inv.transform_point3(node), inv.transform_vector3(axis)),
                None => (node, axis),
            };
            *accumulator += def.edges_per_second * dt;
            let n = accumulator.floor().max(0.0);
            *accumulator -= n;
            // The edges share this frame's node; each ages, and rises, from its backdated birth.
            let n = (n as usize).min(MAX_EDGES.saturating_sub(edges.len()));
            for k in 0..n {
                let back = dt * (n - 1 - k) as f32 / n as f32;
                edges.push_back(Edge {
                    top: node + axis * h_above,
                    bottom: node - axis * h_below,
                    born: now - back,
                    age: back,
                    rgba,
                });
            }
            *last_head = Some(Edge {
                top: node + axis * h_above,
                bottom: node - axis * h_below,
                born: now,
                age: 0.0,
                rgba,
            });
        }

        // Outside the draw set the trail ticked this frame but draws nothing. A booth draws its whole
        // scene (`0x823cb0`): the world's culls and far-clip wall are not its own.
        if !drawn && booth.is_none() {
            continue;
        }

        // The strip, head first: `u` slides with age across the tex-slot cell, `v` spans its band.
        if !images.contains(&*texture) {
            continue;
        }
        // An empty ring draws nothing, its head included (`0x980b8b`-`0x980b91`).
        let Some(end) = last_head.as_ref().filter(|_| !edges.is_empty()) else {
            continue;
        };
        let (rows, cols) = (def.tile_rows.max(1), def.tile_cols.max(1));
        let cell = (def.tex_slot.sample_at(clock, gseq_now) as u16).min(rows * cols - 1);
        let (u0, u1) = (
            f32::from(cell % cols) / f32::from(cols),
            f32::from(cell % cols + 1) / f32::from(cols),
        );
        let (v0, v1) = (
            f32::from(cell / cols) / f32::from(rows),
            f32::from(cell / cols + 1) / f32::from(rows),
        );
        // The sort anchor: the live head, or the middle of the last one. The draw fold maps stored to
        // world (`= A · T · S`); the live head is already world.
        let out = |p: Vec3| to_world.map_or(p, |a| a.transform_point3(p));
        let anchor = head.map_or_else(|| out((end.top + end.bottom) * 0.5), |(node, _)| node);
        entity_tf.translation = anchor;
        // After the animate, so publish directly; trail entities sit at the world root.
        *entity_global = GlobalTransform::from(*entity_tf);
        // Each consecutive pair is one quad `[b₀, b₁, t₁, t₀]`, which the lane's `[0,1,2, 0,2,3]`
        // splits into the strip's triangles `(t₀, b₀, t₁)` and `(b₀, b₁, t₁)`. The texture's first row
        // is at the vertex below the node (`0x97f700` -> `0x97fef0`, `0x980289`), its last at the one
        // above (`0x9802b2`); the older edges alike (`0x9804c6`, `0x9804db`).
        let mut pairs: Vec<(Vec3, Vec3, f32, [f32; 4])> = Vec::with_capacity(edges.len() + 1);
        pairs.push(match head {
            Some((node, axis)) => (node + axis * h_above, node - axis * h_below, 0.0, rgba),
            None => (out(end.top), out(end.bottom), 0.0, end.rgba),
        });
        for e in edges.iter().rev() {
            pairs.push((
                out(e.top),
                out(e.bottom),
                ((now - e.born) / def.edge_lifetime).clamp(0.0, 1.0),
                e.rgba,
            ));
        }
        // A quad between two unseen edges draws nothing; a strip of them is no draw at all.
        let seen = |a: &[f32; 4], b: &[f32; 4]| a[3].max(b[3]) >= UNSEEN_ALPHA;
        if !pairs.windows(2).any(|w| seen(&w[0].3, &w[1].3)) {
            continue;
        }
        verdict.drawn += 1;
        let start = quads.begin();
        for w in pairs.windows(2) {
            let ((t0, b0, a0, c0), (t1, b1, a1, c1)) = (w[0], w[1]);
            if !seen(&c0, &c1) {
                continue;
            }
            let (ua0, ua1) = (u0 + (u1 - u0) * a0, u0 + (u1 - u0) * a1);
            for (pos, uv, color) in [
                (b0, [ua0, v0], c0),
                (b1, [ua1, v0], c1),
                (t1, [ua1, v1], c1),
                (t0, [ua0, v1], c0),
            ] {
                quads.verts.push(EffectVertex {
                    pos: pos.to_array(),
                    uv,
                    color,
                });
            }
        }
        quads.commit_quads(
            start,
            EffectDrawSpec {
                cam: booth.map_or(cam, |(booth_cam, ..)| booth_cam),
                texture: texture.id(),
                blend: def.blend.into(),
                // The M2 batch state's fog, by the ribbon's own material (`0x820f89`), off under its
                // render flag 0x2 (`0x81fb61`, `0x980d11`) as most stock trails have it.
                fog: if def.fogged {
                    EffectFog::for_blend(0, def.blend)
                } else {
                    EffectFog::Off
                },
                // Deviation: always unlit. A stock ribbon whose material lacks flag `0x1` is lit in
                // 12340 (`0x980cd5`-`0x980d03`).
                lighting: crate::particles::buffer::EffectLighting::None,
                anchor,
                // The owner rung, dropped under the water pass when the model's bound, radius slack
                // included, is on the eye's far side of its water plane; with no model matrix, the
                // head's side decides.
                bias: *bias
                    + if booth.is_none()
                        && crate::particles::model_far_side(
                            &interleave,
                            alpha_src.or(*owner),
                            alpha_src.and_then(|e| transforms.get(e).ok()),
                            *water_bound,
                            anchor,
                        )
                    {
                        crate::sky_order::FAR_SIDE_BIAS
                    } else {
                        0.0
                    },
                sort: sort.map(|(group, origin)| {
                    // Both depths are the model's (`0x822712`).
                    let origin = match origin {
                        SortOrigin::Fixed(at) => at,
                        SortOrigin::Entity(e) | SortOrigin::Host(e) => transforms
                            .get(e)
                            .map_or(anchor, GlobalTransform::translation),
                        SortOrigin::Part => anchor,
                    };
                    EffectSort {
                        group,
                        origin,
                        center: origin,
                        plane: def.priority_plane,
                        kind: EffectKind::Ribbon,
                    }
                }),
                raster_bias: 0,
                raster_slope: 0.0,
                cam_relative: false,
                no_depth_test: false,
                main_entity: entity,
                // A booth's own light buffer, which holds its scene's fog too.
                light: light_override.map(|l| l.0.clone()),
                clip: None, // trails never ride a UI model tile's atlas cell
            },
        );
    }
}

/// Registers the per-frame ribbon simulation; the model spawn sites call [`spawn_ribbon`] or
/// [`spawn_ribbon_linked`].
pub struct RibbonPlugin;

impl Plugin for RibbonPlugin {
    fn build(&self, app: &mut App) {
        // After the animate: a node on a billboarded or animated bone stands where it was posed.
        app.init_resource::<RibbonVerdict>().add_systems(
            PostUpdate,
            simulate_ribbons.in_set(crate::schedule::SceneStep::Effects),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run a steady trail whose owner moves for ten frames, on a booth's layer when `booth` says
    /// whether that booth's camera draws; returns the camera and alpha of its strip, if one was
    /// drawn, the two cameras `(world, booth)` and the edges it holds.
    fn trail_run(booth: Option<bool>, pane: f32) -> (Option<(Entity, f32)>, [Entity; 2], usize) {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        app.add_plugins(bevy::MinimalPlugins);
        app.init_resource::<RibbonVerdict>();
        app.init_resource::<EffectQuads>();
        app.init_resource::<crate::view::ViewDistance>();
        app.init_resource::<crate::wmo_portal::ExteriorWindows>();
        app.init_resource::<crate::wmo_portal::CameraInteriorClaim>();
        app.init_resource::<crate::liquid::Underwater>();
        app.init_resource::<crate::liquid::WaterIndex>();
        let mut images = Assets::<Image>::default();
        let texture = images.add(Image::default());
        app.insert_resource(images);
        app.insert_resource(Time::<()>::default());
        let layer = RenderLayers::layer(7);
        let world_cam = app
            .world_mut()
            .spawn((WorldCamera, GlobalTransform::IDENTITY, Camera::default()))
            .id();
        let booth_cam = app
            .world_mut()
            .spawn((
                Camera3d::default(),
                Camera {
                    is_active: booth.unwrap_or(true),
                    ..default()
                },
                layer.clone(),
            ))
            .id();
        let owner = app.world_mut().spawn(GlobalTransform::IDENTITY).id();
        let ribbon = ModelRibbon {
            def: crate::testing::plain_ribbon_def(),
            texture: Some(texture),
            bone_pivot: [0.0; 3],
            owner_reach: 0.0,
            water_bound: (Vec3::ZERO, 0.0),
        };
        let trail = app
            .world_mut()
            .run_system_once(move |mut c: Commands| {
                spawn_ribbon(
                    &mut c,
                    &ribbon,
                    owner,
                    false,
                    1.0,
                    RibbonSeq::Fixed(0),
                    None,
                    false,
                )
            })
            .unwrap()
            .unwrap();
        let mut e = app.world_mut().entity_mut(trail);
        e.insert(GlobalTransform::IDENTITY);
        if booth.is_some() {
            e.insert(layer);
        }
        e.get_mut::<RibbonTrail>().unwrap().set_alpha(pane);
        for step in 0..10 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(50));
            *app.world_mut().get_mut::<GlobalTransform>(owner).unwrap() =
                GlobalTransform::from_translation(Vec3::new(step as f32 * 0.1, 0.0, -5.0));
            let mut quads = app.world_mut().resource_mut::<EffectQuads>();
            quads.verts.clear();
            quads.draws.clear();
            app.world_mut().run_system_once(simulate_ribbons).unwrap();
        }
        let quads = app.world().resource::<EffectQuads>();
        let drawn = quads
            .draws
            .first()
            .map(|d| (d.cam, quads.verts[0].color[3]));
        let (_, edges) = app.world().get::<RibbonTrail>(trail).unwrap().shape();
        (drawn, [world_cam, booth_cam], edges)
    }

    /// A pane's trail draws through its own booth's camera, at its model frame's alpha
    /// (`0x828d71`).
    #[test]
    fn a_booths_trail_draws_to_the_booths_camera_at_the_panes_alpha() {
        let (drawn, [_, booth_cam], _) = trail_run(Some(true), 0.5);
        assert_eq!(drawn, Some((booth_cam, 0.5)));
        let (drawn, [world_cam, _], _) = trail_run(None, 1.0);
        assert_eq!(drawn, Some((world_cam, 1.0)), "a world trail is untouched");
    }

    /// A closed pane's scene stands still, so its trail grows no edge and draws nothing.
    #[test]
    fn a_booths_trail_holds_while_its_camera_sleeps() {
        let (drawn, _, edges) = trail_run(Some(false), 1.0);
        assert_eq!((drawn, edges), (None, 0));
    }

    #[test]
    fn gravity_telescopes_to_g_t_squared_at_any_frame_rate() {
        for &g in &[0.5_f32, 1.0, 1.5, 2.0, 5.0, -1.0] {
            for &dt in &[1.0 / 144.0_f32, 1.0 / 60.0, 1.0 / 30.0, 1.0 / 15.0] {
                let steps = (1.0 / dt).round() as usize; // exactly one second of frames
                let (mut z, mut age) = (0.0_f32, 0.0_f32);
                for _ in 0..steps {
                    z += gravity_step(g, age, dt);
                    age += dt;
                }
                let t = steps as f32 * dt;
                assert!(
                    (z - g * t * t).abs() < 1e-4,
                    "g {g} at dt {dt}: got {z}, want {}",
                    g * t * t
                );
            }
        }
        // A positive gravity rises.
        assert!(gravity_step(2.0, 0.0, 0.016) > 0.0);
        assert!(gravity_step(-1.0, 0.0, 0.016) < 0.0);
    }

    /// The Frost Trap's four low streamers (authored `gravity`, `edgeLifetime`) rise `g·L²` over an
    /// edge's life from a node at model z 0.129, clearing the crown's own geometry at z 0.637.
    #[test]
    fn frost_trap_low_rig_rises_into_a_tuft_over_the_crown() {
        for (g, life, want) in [
            (0.5_f32, 1.1_f32, 0.605_f32),
            (1.0, 1.0, 1.000),
            (1.5, 0.9, 1.215),
            (2.0, 0.8, 1.280),
        ] {
            let dt = 1.0 / 60.0;
            let steps = (life / dt).round() as usize;
            let (mut z, mut age) = (0.0_f32, 0.0_f32);
            for _ in 0..steps {
                z += gravity_step(g, age, dt);
                age += dt;
            }
            assert!((z - want).abs() < 0.01, "g {g} life {life}: {z} vs {want}");
            assert!(0.129 + z > 0.637, "clears the crown's own geometry");
        }
    }
}

#[cfg(test)]
#[path = "ribbons_1800_tests.rs"]
mod tests_1800;

#[cfg(test)]
#[path = "ribbons_link_tests.rs"]
mod link_tests;

#[cfg(test)]
#[path = "ribbons_alpha_tests.rs"]
mod alpha_tests;

#[cfg(test)]
#[path = "ribbons_strip_tests.rs"]
mod strip_tests;
