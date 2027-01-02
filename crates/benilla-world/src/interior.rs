//! Interior lighting for entity M2s (units, players, GameObjects, held items): which stand in a
//! WMO room, and the light law they take there.
//!
//! One law lights every entity M2 (the light node's model set): indoors, the node's attach rays
//! onto the WMO render mesh and bakes the hit's barycentric MOCV (floor-168 / cap-96) on the fixed
//! interior axis, written here as a probe; its lamps are the scene's, as outdoors. Indoors is the
//! lighting class (`[node+0xc]`: outdoor iff `MOGI & 0x48`), not the zone-text bit, which calls
//! `0x40`-only streets indoors. One verdict per unit, at its anchor.

use std::collections::HashSet;

use benilla_assets::{cap96, floor168, AdtTile, WmoModel};
use bevy::asset::AssetId;
use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::relationship::RelationshipTarget as _;
use bevy::ecs::world::DeferredWorld;
use bevy::mesh::MeshTag;
use bevy::prelude::*;

use crate::lighting::{prop_probe_rows, PropProbeSlot, PropProbes, WowLighting};
use crate::model_fade::{PendingAppearFade, RenderFade};
use crate::terrain_stream::{interior_light_up, TerrainStreamer, INTERIOR_TO_LIGHT};
use crate::wmo_portal::{IndoorVerdict, WmoPortalInstance};
use benilla_assets::materials::WowModelMaterial;

/// Squared distance (yd²) before a re-test: an epsilon, since the reference re-runs a unit's
/// classify and footprint chain every tick, so the MOCV light must never step.
const RESAMPLE_DIST_SQ: f32 = 1e-4;

/// The same for a parked anchor, half a yard.
///
/// Deviation: 12340 links a body again on its every move, in view or not (`0x7804e9`). Out of view
/// only its shadow shows, which changes maps at most this far past a door.
const PARKED_RESAMPLE_DIST_SQ: f32 = 0.25;

/// The resident WMO placements, as a change signal: a building streaming in under a standing NPC
/// must re-light it. Rebuilt each frame by [`crate::terrain_stream`].
#[derive(Resource, Default)]
pub struct WmoResidency {
    /// By MODF unique id: a map places one model many times.
    resident: HashSet<(u32, AssetId<WmoModel>)>,
    generation: u32,
}

impl WmoResidency {
    /// Bumped whenever the resident set changes.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Bumps the generation for a GameObject's WMO that came or went, which the set does not hold.
    pub(crate) fn objects_changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Bumps the generation only on a real change, so the per-frame rebuild keeps anchors settled.
    pub fn update(&mut self, next: impl IntoIterator<Item = (u32, AssetId<WmoModel>)>) {
        let next_ids: HashSet<(u32, AssetId<WmoModel>)> = next.into_iter().collect();
        if next_ids != self.resident {
            self.resident = next_ids;
            self.generation = self.generation.wrapping_add(1);
        }
    }
}

/// The indoor law a part takes, fixed at build time by whether it built a bake variant.
#[derive(Clone)]
pub(crate) enum InteriorKind {
    /// A part with no bake variant: indoors it keeps the day/night matte at gain 1.0.
    Matte,
    /// The footprint-MOCV bake: `material` is the prop-lane variant, which evaluates the probe
    /// the `MeshTag` slot names.
    Bake { material: Handle<WowModelMaterial> },
}

/// One M2 batch's interior-light membership. Every batch of a model takes it, billboard cards
/// included: the reference shades every batch through the object's one node, and a billboard bone
/// turns geometry, not light. `anchor` is the model's net entity root, so a model never splits
/// across laws; `None` is a WMO-display part, with no interior variant. The caller seeds the part's
/// [`MeshTag`](bevy::mesh::MeshTag) (rig slot, fade alpha); the classifier composes into it.
pub fn part_interior_lit(
    exterior: &Handle<WowModelMaterial>,
    interior: Option<&Handle<WowModelMaterial>>,
    bake: Option<&Handle<WowModelMaterial>>,
    anchor: Entity,
) -> Option<(InteriorLit, ClassifiedBy)> {
    interior?;
    let kind = match bake {
        Some(material) => InteriorKind::Bake {
            material: material.clone(),
        },
        None => InteriorKind::Matte,
    };
    Some((
        InteriorLit::new(kind, exterior.clone()),
        ClassifiedBy(anchor),
    ))
}

/// The law a part renders under.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AppliedLaw {
    Exterior,
    /// Indoors on the day/night pair, unmodified, at gain 1.0: the reference's null-node fallback,
    /// for a footprint ray that missed, or a bake-less part.
    Matte,
    /// Indoors on the footprint bake, evaluated from this probe-table slot.
    Bake(u16),
    /// Outdoors with an ambient of the node's own, one still on its way from a room's or one never
    /// stepped: the sun, and that ambient, from this slot. A slot carries no shade byte; the node's
    /// intensity is in its words.
    Sunlit(u16),
}

impl AppliedLaw {
    /// The probe-table slot a part's light comes from.
    fn slot(self) -> Option<u16> {
        match self {
            Self::Exterior | Self::Matte => None,
            Self::Bake(slot) | Self::Sunlit(slot) => Some(slot),
        }
    }

    /// The lighting class (`[node+0xc]`), which the fog, the intensity and the shadow maps go by.
    fn indoors(self) -> bool {
        matches!(self, Self::Matte | Self::Bake(_))
    }
}

/// The body model's vertex-box centre (model-local) on the net entity root: the attach point of a
/// [`ContainmentAttach`] anchor, the reference's `[node+0x5c]`.
#[derive(Component, Clone, Copy)]
#[component(storage = "SparseSet")]
pub struct BodyBakeCenter(pub Vec3);

/// This anchor's node takes the containment attach from its bounding-box centre, not the down-ray
/// from its position: `[node+0x90]` bit 13, set from the TYPEMASK at node creation for GameObjects
/// alone, which the attach forks on. A GameObject's origin often sits at or under its own floor.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub struct ContainmentAttach;

/// A part's net entity root, its anchor; bevy keeps the anchor's [`LitParts`] in step.
#[derive(Component)]
#[relationship(relationship_target = LitParts)]
pub struct ClassifiedBy(pub Entity);

/// An anchor's parts, maintained by [`ClassifiedBy`]; never edited by hand.
#[derive(Component)]
#[relationship_target(relationship = ClassifiedBy)]
#[component(storage = "SparseSet")]
pub struct LitParts(Vec<Entity>);

/// A lit particle emitter's anchor, the net entity root whose light node it draws under. The
/// reference builds the node from the object's type and commits its light to a particle draw as to
/// a submesh (the material synthesized per draw), so an object with only unlit mesh batches is
/// classified for its emitters.
#[derive(Component)]
#[relationship(relationship_target = LitEmitters)]
pub struct EmitterLitBy(pub Entity);

/// An anchor's lit emitters, maintained by [`EmitterLitBy`]; never edited by hand.
#[derive(Component)]
#[relationship_target(relationship = EmitterLitBy)]
#[component(storage = "SparseSet")]
pub struct LitEmitters(Vec<Entity>);

/// The constant a lit particle of this anchor multiplies by: the anchor's whole committed term
/// (`ambient + 0.9·diffuse`) along world up, a particle quad's only normal (one constant
/// per draw). Absent while that is the scene's own light, [`NodeWords::scene`].
#[derive(Component, Clone, Copy, PartialEq, Debug)]
#[component(storage = "SparseSet")]
pub struct ParticleLight(pub [f32; 3]);

/// The ambient word alone (`GroundShade::ambient`, ramping toward `cap96(MOCV)`), for a draw that
/// takes a model's light without its diffuse: the bowstring colours itself with it (`0x7ea9b0`).
/// Absent while that is the scene's own ambient.
#[derive(Component, Clone, Copy, PartialEq, Debug)]
#[component(storage = "SparseSet")]
pub struct NodeAmbient(pub [f32; 3]);

/// An anchor's classification: its parts' law and room, and the movement/residency re-test gate.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub struct InteriorAnchor {
    law: AppliedLaw,
    /// The attach's room, `None` outside; kept while settled, as its fog gate tracks the camera.
    room: Option<crate::wmo_portal::WmoRoom>,
    /// That room's fog verdict, re-read every frame ([`anchor_room_fogged`]).
    fog: bool,
    /// The position and residency generation at the last resolve: the re-test gate.
    last_pos: Vec3,
    generation: u32,
    /// Resolved from a bake-capable part; a bake part joining a matte-resolved anchor re-resolves.
    kind_bake: bool,
    /// The last floor under it is a doorway's ([`on_doorway`]).
    doorway: bool,
    /// A ray taken while parked, newer than the law: the light waits for the wake.
    parked: Option<ParkedRay>,
}

/// Where a parked anchor was last rayed, and the lighting class it took there.
#[derive(Clone, Copy)]
struct ParkedRay {
    pos: Vec3,
    generation: u32,
    indoors: bool,
}

/// Whether a body stands on a doorway's floor, a face with MOPY `0x1` whatever its share of the
/// outdoors (`[node+0x7c]` bit 12: `0x7a0ea2`, `0x7a0eb8`; a unit's `0x7c1d92`, `0x7c1da8`). A ray
/// that found no floor leaves it as it was.
fn on_doorway(verdict: &IndoorVerdict, before: bool) -> bool {
    match verdict {
        IndoorVerdict::Baked { outdoor, .. } => outdoor.is_some(),
        _ => before,
    }
}

/// Where a body stands to the shadow maps (`0x7bbae0`), from its lighting class (`[node+0xc]`) and
/// the footprint ray.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Standing {
    Outdoors,
    /// Indoors on a floor lit from outdoors (MOPY `0x1`, `[node+0x7c]` bit 12).
    Doorway,
    Indoors,
}

impl InteriorAnchor {
    /// Where the shadow maps have this body.
    pub(crate) fn standing(&self) -> Standing {
        match self.parked.map_or(self.law.indoors(), |ray| ray.indoors) {
            false => Standing::Outdoors,
            true if self.doorway => Standing::Doorway,
            true => Standing::Indoors,
        }
    }

    /// Whether to ray again: it moved or a building streamed since the last ray, or it woke with a
    /// parked ray, whose light is still to resolve.
    fn ray_due(&self, pos: Vec3, generation: u32, is_parked: bool) -> bool {
        let (rayed_at, seen) = match self.parked {
            Some(ray) if is_parked => (ray.pos, ray.generation),
            Some(_) => return true,
            None => (self.last_pos, self.generation),
        };
        let step = match is_parked {
            true => PARKED_RESAMPLE_DIST_SQ,
            false => RESAMPLE_DIST_SQ,
        };
        seen != generation || pos.distance_squared(rayed_at) >= step
    }

    /// Test-only: a settled anchor of that standing.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test(standing: Standing) -> Self {
        Self {
            law: match standing {
                Standing::Outdoors => AppliedLaw::Exterior,
                Standing::Doorway | Standing::Indoors => AppliedLaw::Bake(0),
            },
            room: None,
            fog: false,
            last_pos: Vec3::ZERO,
            generation: 0,
            kind_bake: true,
            doorway: standing == Standing::Doorway,
            parked: None,
        }
    }

    /// This anchor's law, for the inspect card's light readout (`crate::interact`).
    pub fn law_label(&self) -> String {
        match self.law {
            AppliedLaw::Exterior => "exterior".into(),
            AppliedLaw::Matte => "interior day/night".into(),
            AppliedLaw::Bake(slot) => format!("interior bake (probe {slot})"),
            AppliedLaw::Sunlit(slot) => format!("exterior, own ambient (probe {slot})"),
        }
    }
}

/// Parts to re-author from their anchor's law, drained every run: a part joining a settled
/// anchor, a fade latch ([`enqueue_on_fade_latch`]), the self-avatar zoom feather's release.
#[derive(Resource, Default)]
pub struct InteriorReauthor(pub Vec<Entity>);

/// One M2 entity part's material variants, which [`classify_entity_interior`] swaps; adding it
/// queues the part, so a part joining a settled anchor still takes the standing law.
#[derive(Component)]
#[component(on_add = enqueue_new_part)]
pub struct InteriorLit {
    kind: InteriorKind,
    /// The exterior material, which the Matte law shares: day/night is the intensity byte at 1.0.
    exterior: Handle<WowModelMaterial>,
    /// The law last written, the write gate; the anchor's [`InteriorAnchor`] is the authority.
    applied: Option<AppliedLaw>,
    /// The [`crate::mesh_tag::INTERIOR_FOG_BIT`] last written; it follows the camera, not the law.
    fogged: bool,
}

impl InteriorLit {
    /// On a law with a probe slot: the tag carries it, so [`crate::entity_shade`] must not write the
    /// shade byte over it.
    pub(crate) fn is_bake(&self) -> bool {
        self.applied.is_some_and(|law| law.slot().is_some())
    }

    /// The steady material for the current law, which the fade writers settle onto: the bake
    /// variant on a law with a probe slot, else the exterior one (a matte-kind part has no bake
    /// variant).
    pub(crate) fn steady_material(&self) -> &Handle<WowModelMaterial> {
        match &self.kind {
            InteriorKind::Bake { material } if self.is_bake() => material,
            _ => &self.exterior,
        }
    }

    /// Re-points the variants at a re-dressed material set (`entities::attach::redress`) and
    /// returns what to draw; the applied law stays, since a re-dress moves nothing.
    pub fn repoint(
        &mut self,
        exterior: &Handle<WowModelMaterial>,
        bake: Option<&Handle<WowModelMaterial>>,
    ) -> &Handle<WowModelMaterial> {
        self.exterior = exterior.clone();
        if let (InteriorKind::Bake { material }, Some(b)) = (&mut self.kind, bake) {
            *material = b.clone();
        }
        self.steady_material()
    }

    pub(crate) fn new(kind: InteriorKind, exterior: Handle<WowModelMaterial>) -> Self {
        Self {
            kind,
            exterior,
            applied: None,
            fogged: false,
        }
    }

    /// Test-only: a part already on the Bake law, for tests outside this module.
    #[cfg(test)]
    pub(crate) fn applied_bake_for_test(
        kind: InteriorKind,
        exterior: Handle<WowModelMaterial>,
    ) -> Self {
        Self {
            kind,
            exterior,
            applied: Some(AppliedLaw::Bake(0)),
            fogged: true,
        }
    }
}

/// Queues a new part: one joining a settled anchor would get no law-change write otherwise.
fn enqueue_new_part(mut world: DeferredWorld, ctx: HookContext) {
    if let Some(mut queue) = world.get_resource_mut::<InteriorReauthor>() {
        queue.0.push(ctx.entity);
    }
}

/// Queues a part whose `RenderFade` leaves. The re-author is normally a no-op, kept as the
/// backstop against a part left on a freed probe slot, which renders black.
fn enqueue_on_fade_latch(
    fade_end: On<Remove, RenderFade>,
    parts: Query<(), With<InteriorLit>>,
    mut queue: ResMut<InteriorReauthor>,
) {
    if parts.contains(fade_end.entity) {
        queue.0.push(fade_end.entity);
    }
}

/// The residency registry, the reauthor queue with its fade-latch observer, and the classifier.
pub(crate) struct InteriorPlugin;

impl Plugin for InteriorPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<WmoResidency>()
            .init_resource::<InteriorReauthor>()
            // After the room flood: the fog half of a part's channel is the flood's chain, and
            // before it a camera move would read last frame's rooms.
            .add_systems(
                Update,
                classify_entity_interior
                    .after(crate::wmo_portal::WmoPvsSet)
                    // The floor's light reads the resolved `WowLighting`.
                    .in_set(crate::lighting::LightingConsumeSet),
            )
            .add_systems(
                Update,
                // An object's update steps its node (`0x7a1e90` in `0x4d4b30` at `0x4faa74`), and
                // the draw commits the words the step left (`0x7c1730`).
                fold_node_light
                    .after(crate::entity_shade::update_ground_shade)
                    .in_set(crate::schedule::WorldWork::Update),
            )
            .add_observer(enqueue_on_fade_latch);
    }
}

/// The outdoor pair and sun, as the shared light holds them: what a floor by a doorway blends toward
/// and a body that has left its room is lit by.
#[derive(Clone, Copy, PartialEq)]
struct Outdoors {
    ambient: Vec3,
    diffuse: Vec3,
    /// The direction the sun's light travels.
    sun_dir: Vec3,
}

impl Outdoors {
    fn of(l: &WowLighting) -> Self {
        Self {
            ambient: Vec3::from_array(l.ambient),
            diffuse: Vec3::from_array(l.diffuse),
            sun_dir: l.sun_dir,
        }
    }
}

/// The light a floor gives what stands on it, before the node's ramps.
struct FloorLight {
    ambient: Vec3,
    diffuse: Vec3,
    /// Unit, toward the light.
    to_light: Vec3,
}

/// A floor sample's light: cap-96 of it for the ambient, floor-168 for the diffuse, on the fixed
/// interior axis. Then `share` of the way, of 255, to the outdoor pair (`0x7a0e6b`) and to the sun's
/// direction, the axis renormalised (`0x7c18fd`): a unit walking out of a door meets daylight on
/// the floor before it reaches the threshold.
fn floor_light(mocv: [u8; 3], share: u8, out: &Outdoors) -> FloorLight {
    // The colours' byte lerp (`0x6acc50`) divides by 256 and takes 255 for the whole.
    let t = if share == 255 {
        1.0
    } else {
        f32::from(share) / 256.0
    };
    FloorLight {
        ambient: Vec3::from_array(cap96(mocv)).lerp(out.ambient, t),
        diffuse: Vec3::from_array(floor168(mocv)).lerp(out.diffuse, t),
        to_light: INTERIOR_TO_LIGHT
            .lerp(-out.sun_dir, f32::from(share) / 255.0)
            .normalize_or_zero(),
    }
}

/// The words a node commits from a slot, as the parts' probe, the emitters and the string take them.
#[derive(Clone, Copy, PartialEq)]
struct NodeWords {
    ambient: [f32; 3],
    diffuse: [f32; 3],
    to_light: Vec3,
    /// Outdoors, where the parts take the outdoor shadow maps instead of the rooms'.
    outside: bool,
}

impl NodeWords {
    /// A floor's diffuse `word` at the node's `intensity`, and the node's `ambient`, times the
    /// character ambient on a unit (`0x7c1968`).
    fn of(
        ambient: Vec3,
        intensity: f32,
        word: Vec3,
        to_light: Vec3,
        unit_factor: Option<f32>,
    ) -> Self {
        let ambient = ambient.to_array();
        Self {
            ambient: match unit_factor {
                Some(k) => crate::lighting::unit_ambient(ambient, k),
                None => ambient,
            },
            diffuse: (word * intensity).to_array(),
            to_light,
            outside: false,
        }
    }

    /// What a node on the scene's light commits (`0x7c178b`): the sky's ambient, times the character
    /// ambient on a unit, and the sun at the node's intensity. `None` when that is the scene's light
    /// itself, which a draw without a node's takes.
    fn scene(out: &Outdoors, intensity: f32, unit_factor: Option<f32>) -> Option<Self> {
        let own = intensity != 1.0 || unit_factor.is_some_and(|k| k != 1.0);
        own.then(|| Self {
            outside: true,
            ..Self::of(
                out.ambient,
                intensity,
                out.diffuse,
                -out.sun_dir,
                unit_factor,
            )
        })
    }

    /// The probe's rows, the ambient's `w` marking a body outdoors for `wow_model.wgsl`.
    fn rows(&self) -> [Vec4; crate::lighting::PROBE_ROWS] {
        let mut rows = prop_probe_rows(self.ambient, self.diffuse, self.to_light);
        rows[0].w = f32::from(u8::from(self.outside));
        rows
    }

    /// The constant a particle draw takes, its only normal being up.
    fn particle(&self) -> ParticleLight {
        ParticleLight(interior_light_up(self.ambient, self.diffuse, self.to_light))
    }

    /// The ambient word alone, for normal-less draws.
    fn ambient_word(&self) -> NodeAmbient {
        NodeAmbient(self.ambient)
    }
}

/// The light under an anchor with a probe slot, which [`fold_node_light`] folds with the node's ramps
/// without a new ray: its floor's, or the sun's once it is `outside`. The reference turns the axis to
/// the sun each frame (`0x7c18fd`) but blends the colours again only when the body's place or box
/// changes (`0x780240`); both follow the clock here, so a body that never stirs does not keep an old
/// hour's light.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub struct BakeState {
    /// The floor's sample and its outdoor share ([`floor_light`]).
    mocv: [u8; 3],
    share: u8,
    /// Out of the room: the outdoors' share is the whole, and the floor's is kept for a way back in
    /// that finds none.
    outside: bool,
    /// Back in, over no floor: the node's target stays the sky's it had outside (`0x7a0e3e`), until
    /// a floor sets another.
    keeps_target: bool,
    /// The outdoors the floor's light was last blended with.
    out: Outdoors,
    /// The floor's diffuse word, before the node intensity, and its axis.
    word: Vec3,
    to_light: Vec3,
    /// What the probe, the emitters and the string hold.
    folded: NodeWords,
}

impl BakeState {
    /// How far the light goes toward the outdoors, of 255.
    fn outdoor_share(&self) -> u8 {
        if self.outside {
            255
        } else {
            self.share
        }
    }

    /// Blends the light with `out` again and returns its ambient, the node's target.
    fn blend(&mut self, out: &Outdoors) -> Vec3 {
        let light = floor_light(self.mocv, self.outdoor_share(), out);
        self.out = *out;
        self.word = light.diffuse;
        self.to_light = light.to_light;
        light.ambient
    }
}

/// The character ambient on an anchor, `None` unless it is a unit body.
fn unit_factor(
    unit: Option<&crate::world_unit::WorldUnit>,
    character_ambient: &crate::lighting::CharacterAmbient,
) -> Option<f32> {
    unit.is_some_and(|u| u.character_light)
        .then_some(character_ambient.factor)
}

/// Gives what an anchor lights from its slot the words its node holds after this frame's step. The
/// reference reads them at the draw (`0x7c183c`), so the step that lands on the floor's light counts
/// like any other, however long its frame. A parked or culled body's node is stepped too, but a parked
/// one's light does not follow its place until it wakes. Written only when a word moved: by a ramp, by a
/// doorway's outdoors, or by the character ambient.
///
/// The parts of a body on the scene's light take its node's words from their tags. Its emitters and
/// normal-less draws have none, so they get them here (one draw callback commits for all, `0x7c19c9`, `0x7c19d8`).
#[allow(clippy::type_complexity)]
pub(crate) fn fold_node_light(
    mut commands: Commands,
    lighting: Res<WowLighting>,
    character_ambient: Option<Res<crate::lighting::CharacterAmbient>>,
    mut probes: ResMut<PropProbes>,
    mut anchors: Query<(
        &crate::entity_shade::GroundShade,
        &PropProbeSlot,
        &mut BakeState,
        &mut ParticleLight,
        &mut NodeAmbient,
        Option<&crate::world_unit::WorldUnit>,
    )>,
    mut on_scenes_light: Query<
        (
            Entity,
            &crate::entity_shade::GroundShade,
            Option<&mut ParticleLight>,
            Option<&mut NodeAmbient>,
            Option<&crate::world_unit::WorldUnit>,
        ),
        (With<InteriorAnchor>, Without<BakeState>),
    >,
) {
    let character_ambient = character_ambient.as_deref().copied().unwrap_or_default();
    let out = Outdoors::of(&lighting);
    for (anchor, node, particle, ambient, unit) in &mut on_scenes_light {
        let words = NodeWords::scene(
            &out,
            node.intensity(),
            unit_factor(unit, &character_ambient),
        );
        match (words, particle, ambient) {
            // In place: the sun turns every frame, for every unit under a character ambient.
            (Some(w), Some(mut particle), Some(mut ambient)) => {
                particle.set_if_neq(w.particle());
                ambient.set_if_neq(w.ambient_word());
            }
            // `try_insert`: a same-frame despawn may already be queued.
            (Some(w), ..) => {
                commands
                    .entity(anchor)
                    .try_insert((w.particle(), w.ambient_word()));
            }
            (None, None, None) => {}
            (None, ..) => {
                commands
                    .entity(anchor)
                    .try_remove::<ParticleLight>()
                    .try_remove::<NodeAmbient>();
            }
        }
    }
    for (node, slot, mut bake, mut particle, mut ambient, unit) in &mut anchors {
        let words = NodeWords {
            outside: bake.outside,
            ..NodeWords::of(
                node.ambient,
                node.intensity(),
                bake.word,
                bake.to_light,
                unit_factor(unit, &character_ambient),
            )
        };
        if words == bake.folded {
            continue;
        }
        bake.folded = words;
        probes.update_owned(slot.0, words.rows());
        *particle = words.particle();
        *ambient = words.ambient_word();
    }
}

/// Lights each entity part by where its anchor stands: outside, the scene light × the ramped
/// intensity byte, or its own probe while it holds an ambient of its own; in a room, the footprint
/// bake folded into that probe, or the day/night matte. An anchor rays again only when it moves or a
/// building streams, a parked one for its [`Standing`] alone and only while a shadow map reads that;
/// its parts are written only when its law changes, or through [`InteriorReauthor`].
#[allow(clippy::type_complexity)]
pub fn classify_entity_interior(
    mut commands: Commands,
    time: Res<Time>,
    residency: Res<WmoResidency>,
    wmos: Res<Assets<WmoModel>>,
    instances: Query<(Entity, &WmoPortalInstance)>,
    streamer: Res<TerrainStreamer>,
    adt_tiles: Res<Assets<AdtTile>>,
    // The resolved scene light, and the character ambient a unit's baked ambient takes, as its
    // exterior ambient does.
    (lighting, character_ambient, units): (
        Res<WowLighting>,
        Option<Res<crate::lighting::CharacterAmbient>>,
        Query<&crate::world_unit::WorldUnit>,
    ),
    mut probes: ResMut<PropProbes>,
    // Light nodes with a consumer, a lit mesh part or a lit emitter ([`EmitterLitBy`]): any other
    // node would still ray and take a slot from a bounded probe table.
    mut anchors: Query<
        (
            Entity,
            Ref<GlobalTransform>,
            Option<&LitParts>,
            Option<&mut InteriorAnchor>,
            Has<ContainmentAttach>,
            Option<&BodyBakeCenter>,
            Option<&LitEmitters>,
            // A parked rig is out of view: it is rayed for its standing, its light on waking.
            Has<crate::rig_anim::AnimParked>,
            Option<&crate::scene_list::SceneCast>,
        ),
        Or<(With<LitParts>, With<LitEmitters>)>,
    >,
    mut nodes: Query<&mut crate::entity_shade::GroundShade>,
    // An anchor's cached bake products and its seated probe slot.
    mut held: Query<(Option<&mut BakeState>, Option<&PropProbeSlot>)>,
    footprints: Query<&crate::wmo_portal::WmoFootprint>,
    mut queue: ResMut<InteriorReauthor>,
    part_anchors: Query<&ClassifiedBy>,
    // Fading parts included, or an entity streaming in indoors fades in under exterior light. The
    // writes keep the tag's alpha, and take the law's blend twin by the ramp's own rule
    // (`FadeMaterials::material_for`), so the two writers never fight.
    mut parts: PartWrite,
) {
    let _t0 = std::time::Instant::now();
    let out = Outdoors::of(&lighting);
    let character_ambient = character_ambient.as_deref().copied().unwrap_or_default();
    let (mut n_anchors, mut n_resolved, mut n_written) = (0usize, 0usize, 0usize);
    // Anchors with no part to ask, the tripwire for a fade lockout creeping back.
    let mut n_fade_blocked = 0usize;
    let mut resolve_us = 0.0f32;
    let mut buildings: Option<Vec<crate::wmo_portal::VerdictBuilding<'_, Entity>>> = None;
    // The verdict rays, a pure read of an anchor's position and the resident buildings, run first
    // for every anchor the walk will re-resolve, on the compute pool when there are several (a
    // city's walkers re-resolve ~30 a frame at ~10 us a ray); the walk applies them in its order.
    let mut verdicts: bevy::ecs::entity::EntityHashMap<(IndoorVerdict, Option<(Entity, usize)>)> =
        Default::default();
    {
        let due: Vec<(Entity, crate::wmo_portal::LightAttach, Vec3)> = anchors
            .iter()
            .filter(|(_, anchor_t, _, state, .., parked, cast)| {
                // Deviation: 12340 links every body that moves (`0x7a1bde`). Only the shadow maps
                // read a parked one's standing, so one that reaches none waits until it does.
                let read = !parked || cast.is_some_and(|cast| cast.0);
                state.as_deref().is_none_or(|s| {
                    read && s.ray_due(anchor_t.translation(), residency.generation, *parked)
                })
            })
            .filter(|(_, _, lit_parts, _, _, _, lit_emitters, ..)| {
                anchor_bake(*lit_parts, lit_emitters.is_some(), &parts).is_some()
            })
            .map(|(anchor, anchor_t, _, _, containment, bake_center, ..)| {
                let (attach, at) = attach_anchor(containment, bake_center, &anchor_t);
                (anchor, attach, at)
            })
            .collect();
        if !due.is_empty() {
            let buildings = buildings.get_or_insert_with(|| {
                crate::wmo_portal::verdict_buildings_stamped(
                    &wmos,
                    instances
                        .iter()
                        .map(|(e, i)| (e, i, footprints.get(e).ok())),
                )
            });
            let (buildings, streamer, adt_tiles) = (&*buildings, &*streamer, &*adt_tiles);
            let ray = |&(anchor, attach, at): &(Entity, crate::wmo_portal::LightAttach, Vec3)| {
                let v = crate::wmo_portal::indoor_verdict_among(
                    buildings, streamer, adt_tiles, at, attach,
                );
                (anchor, v)
            };
            if due.len() >= PAR_VERDICTS_MIN {
                let mut rayed: Vec<_> = due.iter().map(|&item| (item, None)).collect();
                crate::fanout::for_each_chunk_mut(&mut rayed, VERDICT_CHUNK, |chunk| {
                    for (item, slot) in chunk.iter_mut() {
                        *slot = Some(ray(item).1);
                    }
                });
                verdicts.extend(
                    rayed
                        .into_iter()
                        .filter_map(|((anchor, _, _), v)| v.map(|v| (anchor, v))),
                );
            } else {
                verdicts.extend(due.iter().map(ray));
            }
        }
    }
    for (
        anchor,
        anchor_t,
        lit_parts,
        mut state,
        containment,
        bake_center,
        lit_emitters,
        parked,
        _,
    ) in &mut anchors
    {
        n_anchors += 1;
        let pos = anchor_t.translation();
        let had_state = state.is_some();
        // A settled anchor skips the ray. By a doorway its floor's light still follows the outdoors,
        // as does that of a body back outside until its ambient lands; [`fold_node_light`] folds
        // both with the node's ramps.
        // Read through `&`: a settled anchor's record is rewritten only when its fog flips.
        if let Some(settled_state) = state.as_deref() {
            let settled = settled_state.parked.is_none()
                && !settled_state.ray_due(pos, residency.generation, parked);
            if settled {
                let mut law = settled_state.law;
                if law.slot().is_some() {
                    if let (Ok(mut node), Some(mut bake)) = (
                        nodes.get_mut(anchor),
                        held.get_mut(anchor).ok().and_then(|(b, _)| b),
                    ) {
                        if bake.outside && !node.ambient_to_sky(out.ambient, true) {
                            law = AppliedLaw::Exterior;
                            unseat_probe_slot(&mut commands, anchor);
                        } else if bake.outdoor_share() > 0 && bake.out != out {
                            let floors = bake.blend(&out);
                            if !bake.keeps_target {
                                node.ambient_target = floors;
                            }
                        }
                    }
                }
                // The fog is not settled: its gate is the camera's chain, so a still unit leaves
                // and rejoins its building's MFOG as the camera walks between rooms.
                let fog = anchor_room_fogged(settled_state.room, &instances);
                if settled_state.fog != fog || settled_state.law != law {
                    if let Some(mut state) = state {
                        state.law = law;
                        state.fog = fog;
                    }
                    n_written += write_anchor_parts(law, fog, lit_parts, &mut parts);
                }
                continue;
            }
        }
        // 12340 links a body again on every move, in view or not (`0x7a1bde`), and its shadow maps
        // read the flags that leaves: a parked rig takes its class and doorway from the ray, and
        // keeps its law and light until it wakes. Only a first resolve runs in full while parked.
        if had_state && parked {
            if let (Some(state), Some((verdict, _))) =
                (state.as_deref_mut(), verdicts.remove(&anchor))
            {
                state.doorway = on_doorway(&verdict, state.doorway);
                state.parked = Some(ParkedRay {
                    pos,
                    generation: residency.generation,
                    indoors: matches!(
                        verdict,
                        IndoorVerdict::DayNight | IndoorVerdict::Baked { .. }
                    ),
                });
            }
            continue;
        }
        // Re-resolving, with the bake input the pre-pass read the same way.
        let Some(kind_bake) = anchor_bake(lit_parts, lit_emitters.is_some(), &parts) else {
            n_fade_blocked += 1;
            continue;
        };
        let (bake, seated) = match held.get_mut(anchor) {
            Ok((bake, slot)) => (bake, slot.map(|s| s.0)),
            Err(_) => (None, None),
        };
        n_resolved += 1;
        let _r = std::time::Instant::now();
        let (attach, attach_at) = attach_anchor(containment, bake_center, &anchor_t);
        // Rayed in the pre-pass; a miss (none expected) rays here.
        let verdict = verdicts.remove(&anchor).unwrap_or_else(|| {
            crate::wmo_portal::indoor_verdict_among(
                buildings.get_or_insert_with(|| {
                    crate::wmo_portal::verdict_buildings_stamped(
                        &wmos,
                        instances
                            .iter()
                            .map(|(e, i)| (e, i, footprints.get(e).ok())),
                    )
                }),
                &streamer,
                &adt_tiles,
                attach_at,
                attach,
            )
        });
        let doorway = on_doorway(&verdict.0, state.as_deref().is_some_and(|s| s.doorway));
        let (law, room) = resolve_anchor_law(
            &mut commands,
            &mut probes,
            verdict,
            &lighting,
            unit_factor(units.get(anchor).ok(), &character_ambient),
            &mut nodes,
            anchor,
            kind_bake,
            (seated, bake),
        );
        resolve_us += _r.elapsed().as_secs_f32() * 1e6;
        let fog = anchor_room_fogged(room, &instances);
        let changed = match state.as_deref_mut() {
            Some(state) => {
                let changed = state.law != law || state.fog != fog;
                state.law = law;
                state.room = room;
                state.fog = fog;
                state.last_pos = pos;
                state.generation = residency.generation;
                state.kind_bake = kind_bake;
                state.doorway = doorway;
                state.parked = None;
                changed
            }
            None => {
                // `try_insert`: the anchor may carry a same-frame despawn already queued.
                commands.entity(anchor).try_insert(InteriorAnchor {
                    law,
                    room,
                    fog,
                    last_pos: pos,
                    generation: residency.generation,
                    kind_bake,
                    doorway,
                    parked: None,
                });
                true
            }
        };
        // Write parts only on a change, so a unit moving mid-room does not churn extraction.
        if !changed {
            continue;
        }
        // `WOW_INTERIOR_LOG=1` prints interior verdicts and flips out of them, with the attach and
        // the point it probed; `=all` adds the first-resolve exteriors.
        static INTERIOR_LOG: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        let log = INTERIOR_LOG.get_or_init(|| std::env::var("WOW_INTERIOR_LOG").ok());
        if log.is_some()
            && (law != AppliedLaw::Exterior || had_state || log.as_deref() == Some("all"))
        {
            // The part and emitter counts show what joined: compare the model's batch count
            // (`benilla-extract m2batch <model>`).
            let room = match room {
                Some(r) => format!(
                    " room g{} of {:?} · fog {}",
                    r.group,
                    r.instance,
                    if fog { "INTERIOR" } else { "scene (off-chain)" }
                ),
                None => String::new(),
            };
            eprintln!(
                "[interior] t {:.2} anchor {anchor:?} ({} parts, {} emitters) at \
                 ({:.1}, {:.1}, {:.1}) {} probe ({:.1}, {:.1}, {:.1}) -> {}{room}",
                time.elapsed_secs(),
                lit_parts.map_or(0, |p| p.len()),
                lit_emitters.map_or(0, |e| e.len()),
                pos.x,
                pos.y,
                pos.z,
                match attach {
                    crate::wmo_portal::LightAttach::Containment => "containment",
                    crate::wmo_portal::LightAttach::DownRay => "down-ray",
                },
                attach_at.x,
                attach_at.y,
                attach_at.z,
                match law {
                    AppliedLaw::Exterior => "exterior".to_string(),
                    AppliedLaw::Matte => "INTERIOR matte".to_string(),
                    AppliedLaw::Bake(s) => format!("INTERIOR bake slot {s}"),
                    AppliedLaw::Sunlit(s) => format!("exterior, own ambient, slot {s}"),
                }
            );
        }
        n_written += write_anchor_parts(law, fog, lit_parts, &mut parts);
    }
    // Drain the queue past each part's change gate: a transient writer (a fade, the zoom
    // feather) may have overwritten its material or tag while `applied` stayed current.
    for part in std::mem::take(&mut queue.0) {
        let Ok(edge) = part_anchors.get(part) else {
            continue; // despawned since enqueue
        };
        let Ok((_, _, _, mut state, ..)) = anchors.get_mut(edge.0) else {
            continue;
        };
        let Some(state) = state.as_deref_mut() else {
            continue; // unresolved: the anchor's first resolve writes every part
        };
        let Ok((mut lit, mut material, mut tag, fm, ramping, pending)) = parts.get_mut(part) else {
            continue; // despawned between the enqueue and the drain
        };
        let fade = fm.filter(|_| ramping || pending);
        // A bake part on a matte-resolved anchor drops the record, so the next run re-rays; it
        // still takes the standing law this frame.
        if matches!(lit.kind, InteriorKind::Bake { .. }) && !state.kind_bake {
            commands.entity(edge.0).try_remove::<InteriorAnchor>();
        }
        n_written += usize::from(write_part_law(
            state.law,
            state.fog,
            &mut lit,
            &mut material,
            &mut tag,
            true,
            fade,
        ));
    }
    // `WOW_INTERIOR_COST=1`: anchors visited and resolved, parts written, and the cost per frame.
    static COST: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *COST.get_or_init(|| std::env::var_os("WOW_INTERIOR_COST").is_some()) {
        // `WOW_COLUMN_COST=1` adds this lane's column-grid queries; `spanning` (oversized floor
        // slabs tested on every query) should read near zero.
        let column = if benilla_assets::column_grid::column_cost_enabled() {
            let (queries, binned, coarse, spanning) =
                benilla_assets::column_grid::take_column_query_stats();
            let tested = binned + coarse + spanning;
            let pct = if tested == 0 {
                0.0
            } else {
                100.0 * spanning as f32 / tested as f32
            };
            format!(
                " col_queries={queries} col_tested={tested} col_binned={binned} col_coarse={coarse} col_spanning={spanning} spanning_pct={pct:.1}"
            )
        } else {
            String::new()
        };
        eprintln!(
            "[interior-cost] anchors={n_anchors} resolved={n_resolved} fade_blocked={n_fade_blocked} parts_written={n_written} resolve_ms={:.2} total_ms={:.2}{column}",
            resolve_us / 1000.0,
            _t0.elapsed().as_secs_f32() * 1000.0
        );
    }
}

/// The classifier's part-write query: the law record, the material and tag the law writes, and the
/// fade state that picks the blend twin.
type PartWrite<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut InteriorLit,
        &'static mut MeshMaterial3d<WowModelMaterial>,
        &'static mut MeshTag,
        Option<&'static crate::model_fade::FadeMaterials>,
        Has<RenderFade>,
        Has<PendingAppearFade>,
    ),
>;

/// Writes every part of one anchor from `(law, fog)`: the one loop the resolve and the fog gate
/// share, so they never write the channel differently.
fn write_anchor_parts(
    law: AppliedLaw,
    fog: bool,
    lit_parts: Option<&LitParts>,
    parts: &mut PartWrite,
) -> usize {
    let mut written = 0;
    for part in lit_parts.into_iter().flat_map(LitParts::iter) {
        if let Ok((mut lit, mut material, mut tag, fm, ramping, pending)) = parts.get_mut(part) {
            let fade = fm.filter(|fm| ramping || pending || fm.always_transparent);
            written += usize::from(write_part_law(
                law,
                fog,
                &mut lit,
                &mut material,
                &mut tag,
                false,
                fade,
            ));
        }
    }
    written
}

/// Writes one part's material and tag for `law`, gated on its record unless `force`d (a transient
/// writer overwrote the channel); returns whether it wrote. Material and tag must always name the
/// same law, mid-fade too, or the shader reads a slot law's probe slot (bits 6..=18) as a shade
/// byte. Other laws reset to the exterior payload, whose shade byte `entity_shade` re-asserts after
/// this; the alpha and rig fields carry through. `fog` needs both the unit's interior class
/// (`[node+0xc]&2`) and its room on the camera's chain (`[P+0x98]`); `fade` picks the law's blend
/// twin by the ramp's own rule ([`crate::model_fade::FadeMaterials::material_for`]).
fn write_part_law(
    law: AppliedLaw,
    fog: bool,
    lit: &mut InteriorLit,
    material: &mut MeshMaterial3d<WowModelMaterial>,
    tag: &mut MeshTag,
    force: bool,
    fade: Option<&crate::model_fade::FadeMaterials>,
) -> bool {
    if lit.applied == Some(law) && lit.fogged == fog && !force {
        return false;
    }
    lit.applied = Some(law);
    lit.fogged = fog;
    let want = match fade {
        Some(fm) => fm.material_for(Some(&*lit), true).clone(),
        None => lit.steady_material().clone(),
    };
    if material.0 != want {
        material.0 = want;
    }
    let payload = match law.slot() {
        Some(slot) => crate::mesh_tag::with_interior_probe(tag.0, slot),
        None => crate::mesh_tag::with_exterior_reset(tag.0),
    };
    tag.0 = crate::mesh_tag::with_interior_fog(payload, fog);
    true
}

/// Whether this anchor's room is on the camera's interior-fog chain this frame (`[P+0x98]`). It
/// fails closed at every seam, as `fogs_group` does: a miss must not paint a building's MFOG.
fn anchor_room_fogged(
    room: Option<crate::wmo_portal::WmoRoom>,
    instances: &Query<(Entity, &WmoPortalInstance)>,
) -> bool {
    let Some(room) = room else {
        return false;
    };
    let Ok((_, inst)) = instances.get(room.instance) else {
        return false;
    };
    inst.fogs_group(room.group)
}

/// The attach and its point, one fork: containment from the world bounding-box centre
/// (`[node+0x5c]`) for a GameObject, else the down-ray from the position (`[node+0xa8]`).
fn attach_anchor(
    containment: bool,
    bake_center: Option<&BodyBakeCenter>,
    anchor_t: &GlobalTransform,
) -> (crate::wmo_portal::LightAttach, Vec3) {
    use crate::wmo_portal::LightAttach;
    match (containment, bake_center) {
        (true, Some(BodyBakeCenter(center))) => {
            (LightAttach::Containment, anchor_t.transform_point(*center))
        }
        // No bounds yet: the origin, the down-ray's own point.
        (true, None) => (LightAttach::Containment, anchor_t.translation()),
        (false, _) => (LightAttach::DownRay, anchor_t.translation()),
    }
}

/// Fewest due verdicts worth the compute pool, and the verdicts per task: a ray is ~10 us.
const PAR_VERDICTS_MIN: usize = 4;
const VERDICT_CHUNK: usize = 2;

/// Whether the anchor bakes, asked of its first part (`Some(false)` for the matte); an emitter-only
/// anchor does; `None` with nothing to ask.
fn anchor_bake(
    lit_parts: Option<&LitParts>,
    has_emitters: bool,
    parts: &PartWrite,
) -> Option<bool> {
    lit_parts
        .into_iter()
        .flat_map(LitParts::iter)
        .find_map(|part| {
            parts
                .get(part)
                .ok()
                .map(|(lit, ..)| matches!(lit.kind, InteriorKind::Bake { .. }))
        })
        .or(has_emitters.then_some(true))
}

/// Resolves one anchor's law from its verdict, updating its node and, on a law with a probe slot,
/// folding into the anchor's own. `seated`, the anchor's live [`PropProbeSlot`], is the only
/// authority on that slot: a part's cached `Bake(slot)` is never believed, or a fresh part could
/// free the slot under its siblings and leave them black. `bake` is the light that slot holds.
fn resolve_anchor_law(
    commands: &mut Commands,
    probes: &mut PropProbes,
    (verdict, claimed): (IndoorVerdict, Option<(Entity, usize)>),
    lighting: &WowLighting,
    // The character ambient when the anchor is a unit body ([`unit_factor`]).
    character_factor: Option<f32>,
    nodes: &mut Query<&mut crate::entity_shade::GroundShade>,
    anchor: Entity,
    kind_bake: bool,
    (seated, bake): (Option<u16>, Option<Mut<BakeState>>),
) -> (AppliedLaw, Option<crate::wmo_portal::WmoRoom>) {
    // An outdoor-class WMO surface (street, deck, porch) sets the node's skip-shadow bit: the lit
    // 2.5 target with no MCSH beneath, which `entity_shade` reads.
    let on_wmo = matches!(verdict, IndoorVerdict::OutdoorsOnWmo);
    if let Ok(mut node) = nodes.get_mut(anchor) {
        if node.on_wmo != on_wmo {
            node.on_wmo = on_wmo;
        }
    }
    let law = if kind_bake {
        let out = Outdoors::of(lighting);
        let mut node = nodes.get_mut(anchor).ok();
        // The floor of a body back outside, kept for a way in that finds none.
        let (floor, was_outside) = bake
            .as_deref()
            .map_or((([0; 3], 0), false), |b| ((b.mocv, b.share), b.outside));
        match verdict {
            IndoorVerdict::Outdoors | IndoorVerdict::OutdoorsOnWmo => {
                let holds = node
                    .as_mut()
                    .is_some_and(|n| n.ambient_to_sky(out.ambient, was_outside));
                let slot = if holds {
                    light_from_slot(
                        commands,
                        probes,
                        anchor,
                        node.as_deref(),
                        (floor, true),
                        &out,
                        character_factor,
                        seated,
                    )
                } else {
                    None
                };
                slot.map_or(AppliedLaw::Exterior, AppliedLaw::Sunlit)
            }
            // No floor under a body in a room: its words stay as they were (`0x7a0e3e`), or it has
            // none yet.
            IndoorVerdict::DayNight => match (seated, bake) {
                (Some(slot), Some(mut bake)) => {
                    if bake.outside {
                        bake.outside = false;
                        bake.keeps_target = true;
                        bake.blend(&out);
                    }
                    AppliedLaw::Bake(slot)
                }
                _ => AppliedLaw::Matte,
            },
            IndoorVerdict::Baked { mocv, outdoor } => {
                // The ambient goes to the floor's at the node's 2.0/s; the diffuse is the floor's ×
                // the ramped intensity.
                let floor = (mocv, outdoor.unwrap_or(0));
                if let Some(node) = node.as_mut() {
                    node.ambient_to_floor(out.ambient, floor_light(floor.0, floor.1, &out).ambient);
                }
                light_from_slot(
                    commands,
                    probes,
                    anchor,
                    node.as_deref(),
                    (floor, false),
                    &out,
                    character_factor,
                    seated,
                )
                .map_or(AppliedLaw::Matte, AppliedLaw::Bake)
            }
        }
    } else {
        match verdict {
            IndoorVerdict::DayNight | IndoorVerdict::Baked { .. } => AppliedLaw::Matte,
            IndoorVerdict::Outdoors | IndoorVerdict::OutdoorsOnWmo => AppliedLaw::Exterior,
        }
    };
    // `entity_shade` picks the intensity target from this: 2.5/0.5 by MCSH outdoors, 1.0 indoors.
    if let Ok(mut node) = nodes.get_mut(anchor) {
        let indoor = law.indoors();
        if node.indoor != indoor {
            node.indoor = indoor;
        }
    }
    // The slot's lifecycle, judged by the seated state: a law with a slot seats it, any other
    // removes it.
    match (seated, law.slot()) {
        (Some(old), Some(new)) if old == new => {}
        (_, Some(new)) => seat_probe_slot(commands, anchor, new),
        (Some(_), None) => unseat_probe_slot(commands, anchor),
        (None, None) => {}
    }
    // Only an indoor law keeps its room, so the fog gate never fires on a unit on a porch.
    let room =
        claimed
            .filter(|_| law.indoors())
            .map(|(instance, group)| crate::wmo_portal::WmoRoom {
                instance,
                group: group as u16,
            });
    (law, room)
}

/// Folds a light into `anchor`'s slot, claiming one if it has none: the floor's sample and its
/// outdoor share, and whether the body is out of that room. `None` with the table full.
fn light_from_slot(
    commands: &mut Commands,
    probes: &mut PropProbes,
    anchor: Entity,
    node: Option<&crate::entity_shade::GroundShade>,
    ((mocv, share), outside): (([u8; 3], u8), bool),
    out: &Outdoors,
    character_factor: Option<f32>,
    seated: Option<u16>,
) -> Option<u16> {
    let light = floor_light(mocv, if outside { 255 } else { share }, out);
    // No `GroundShade` yet: the settled words.
    let (ambient, intensity) = node.map_or((light.ambient, 1.0), |node| {
        (node.ambient, node.intensity())
    });
    let words = NodeWords {
        outside,
        ..NodeWords::of(
            ambient,
            intensity,
            light.diffuse,
            light.to_light,
            character_factor,
        )
    };
    let slot = match seated {
        // The owned slot is rewritten in place.
        Some(slot) => {
            probes.update_owned(slot, words.rows());
            slot
        }
        None => {
            let Some(slot) = probes.alloc_owned(words.rows()) else {
                let (live, peak) = probes.occupancy();
                warn_once!(
                    "interior-prop probe table full (live {live}, peak {peak}); \
                     entities fall back to the scene's light"
                );
                return None;
            };
            slot
        }
    };
    // `try_insert`: a same-frame despawn may already be queued.
    commands.entity(anchor).try_insert((
        BakeState {
            mocv,
            share,
            outside,
            keeps_target: false,
            out: *out,
            word: light.diffuse,
            to_light: light.to_light,
            folded: words,
        },
        words.particle(),
        words.ambient_word(),
    ));
    Some(slot)
}

/// Takes an anchor's slot, which its hook frees; [`fold_node_light`] hands the emitters and the string
/// over. On a despawned anchor the hook already ran, and the removes just must not panic.
fn unseat_probe_slot(commands: &mut Commands, anchor: Entity) {
    commands
        .entity(anchor)
        .try_remove::<PropProbeSlot>()
        .try_remove::<BakeState>();
}

/// Seats a law's slot on `anchor` at apply time. A same-frame despawn may have applied first; the
/// slot's component then never lands and its hook never frees it, so it is released here, since
/// the pool never resets.
fn seat_probe_slot(commands: &mut Commands, anchor: Entity, new: u16) {
    commands.queue(
        move |world: &mut World| match world.get_entity_mut(anchor) {
            Ok(mut e) => {
                // One insert: the slot's `on_replace` hook frees the outgoing slot.
                e.insert(PropProbeSlot(new));
            }
            Err(_) => world.resource_mut::<PropProbes>().release(new),
        },
    );
}

#[cfg(test)]
mod ramp_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn classifier_world() -> World {
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<WmoResidency>();
        world.init_resource::<Assets<WmoModel>>();
        world.init_resource::<Assets<AdtTile>>();
        world.init_resource::<crate::lighting::WowLighting>();
        world.init_resource::<PropProbes>();
        world.init_resource::<TerrainStreamer>();
        world.init_resource::<InteriorReauthor>();
        world
    }

    /// A floor by a doorway: with no share the raised bake on the fixed axis, with the whole of it
    /// the outdoor pair on the sun's, and half-way at 128.
    #[test]
    fn a_doorway_floor_blends_its_light_toward_the_outdoors() {
        let out = Outdoors {
            ambient: Vec3::new(0.4, 0.5, 0.6),
            diffuse: Vec3::new(1.0, 0.8, 0.6),
            sun_dir: Vec3::new(0.6, -0.8, 0.0),
        };
        // Its brightest channel is 60: the ambient stays, the diffuse is raised to 168.
        let mocv = [60, 30, 15];
        let near = |a: Vec3, b: Vec3| assert!((a - b).abs().max_element() < 1e-5, "{a} != {b}");
        let bake = Vec3::new(60.0, 30.0, 15.0) / 255.0;
        let raised = Vec3::new(168.0, 84.0, 42.0) / 255.0;

        let inside = floor_light(mocv, 0, &out);
        near(inside.ambient, bake);
        near(inside.diffuse, raised);
        near(inside.to_light, INTERIOR_TO_LIGHT);

        let half = floor_light(mocv, 128, &out);
        near(half.ambient, (bake + out.ambient) / 2.0);
        near(half.diffuse, (raised + out.diffuse) / 2.0);
        assert!((half.to_light.length() - 1.0).abs() < 1e-5);
        assert!(half.to_light.x < INTERIOR_TO_LIGHT.x, "turned to the sun");

        let threshold = floor_light(mocv, 255, &out);
        near(threshold.ambient, out.ambient);
        near(threshold.diffuse, out.diffuse);
        near(threshold.to_light, -out.sun_dir);
    }

    /// The shadow maps tell a doorway's floor from the room's by the face, not by its light: a share of
    /// 0 is a doorway too, and a ray that found no floor keeps the last answer.
    #[test]
    fn a_body_stands_in_a_doorway_by_the_floors_flag() {
        let floor = |outdoor| IndoorVerdict::Baked {
            mocv: [60; 3],
            outdoor,
        };
        for before in [false, true] {
            assert!(on_doorway(&floor(Some(255)), before));
            assert!(on_doorway(&floor(Some(0)), before));
            assert!(!on_doorway(&floor(None), before));
            assert_eq!(on_doorway(&IndoorVerdict::DayNight, before), before);
        }
        for (law, doorway, standing) in [
            (AppliedLaw::Bake(3), true, Standing::Doorway),
            (AppliedLaw::Bake(3), false, Standing::Indoors),
            (AppliedLaw::Matte, true, Standing::Doorway),
            (AppliedLaw::Matte, false, Standing::Indoors),
            (AppliedLaw::Exterior, true, Standing::Outdoors),
            (AppliedLaw::Sunlit(3), true, Standing::Outdoors),
        ] {
            let anchor = InteriorAnchor {
                law,
                doorway,
                ..InteriorAnchor::for_test(Standing::Indoors)
            };
            assert_eq!(anchor.standing(), standing, "{law:?} {doorway}");
        }
    }

    /// The outdoors move with the clock: a unit standing still on a doorway's floor follows them,
    /// and one deeper in the room does not.
    #[test]
    fn a_unit_by_a_door_follows_the_clock_without_moving() {
        use bevy::ecs::system::RunSystemOnce;

        for (share, moves) in [(255u8, true), (0, false)] {
            let mut world = classifier_world();
            let slot = world
                .resource_mut::<PropProbes>()
                .alloc_owned([Vec4::ZERO; crate::lighting::PROBE_ROWS])
                .unwrap();
            let generation = world.resource::<WmoResidency>().generation;
            let out = Outdoors::of(world.resource::<WowLighting>());
            let floor = floor_light([60; 3], share, &out);
            let mut node = crate::entity_shade::GroundShade::default();
            node.ambient_to_floor(floor.ambient, floor.ambient);
            node.indoor = true;
            let unit = world
                .spawn((
                    GlobalTransform::default(),
                    PropProbeSlot(slot),
                    InteriorAnchor {
                        law: AppliedLaw::Bake(slot),
                        room: None,
                        fog: false,
                        last_pos: Vec3::ZERO,
                        generation,
                        kind_bake: true,
                        doorway: false,
                        parked: None,
                    },
                    node,
                    BakeState {
                        mocv: [60; 3],
                        share,
                        outside: false,
                        keeps_target: false,
                        out,
                        word: floor.diffuse,
                        to_light: floor.to_light,
                        folded: NodeWords::of(
                            floor.ambient,
                            1.0,
                            floor.diffuse,
                            floor.to_light,
                            None,
                        ),
                    },
                    ParticleLight([0.0; 3]),
                    NodeAmbient([0.0; 3]),
                ))
                .id();
            world.spawn(EmitterLitBy(unit));
            let mut sky = world.resource_mut::<WowLighting>();
            sky.diffuse = [0.9, 0.1, 0.2];
            sky.sun_dir = Vec3::NEG_Y;
            world.run_system_once(classify_entity_interior).unwrap();
            world.run_system_once(fold_node_light).unwrap();
            let light = world.get::<ParticleLight>(unit).unwrap().0;
            assert_eq!(light != [0.0; 3], moves, "share {share}: {light:?}");
            let word = world.get::<BakeState>(unit).unwrap().word;
            assert_eq!(word == Vec3::new(0.9, 0.1, 0.2), moves, "share {share}");
        }
    }

    /// A part recorded on a freed slot would draw its zeroed rows, a black unit; queued, it takes
    /// the anchor's live slot while nothing moves.
    #[test]
    fn a_stale_part_converges_to_the_anchors_standing_law() {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = classifier_world();
        let coeffs = [Vec4::ZERO; crate::lighting::PROBE_ROWS];

        // The anchor's live slot, and a freed one its part still remembers.
        let live = world
            .resource_mut::<PropProbes>()
            .alloc_owned(coeffs)
            .unwrap();
        let stale = world
            .resource_mut::<PropProbes>()
            .alloc_owned(coeffs)
            .unwrap();
        world.resource_mut::<PropProbes>().release(stale);

        let generation = world.resource::<WmoResidency>().generation;
        // A room whose gate is on, so the tag is the whole Bake payload `probe_bits` names.
        let instance = placement_with_gate(&mut world, true);
        let anchor = world
            .spawn((
                GlobalTransform::default(),
                PropProbeSlot(live),
                InteriorAnchor {
                    law: AppliedLaw::Bake(live),
                    room: Some(crate::wmo_portal::WmoRoom { instance, group: 0 }),
                    fog: true,
                    last_pos: Vec3::ZERO, // matches the transform: settled, no movement
                    generation,
                    kind_bake: true,
                    doorway: false,
                    parked: None,
                },
            ))
            .id();
        let mut lit = InteriorLit::new(
            InteriorKind::Bake {
                material: Handle::default(),
            },
            Handle::default(),
        );
        lit.applied = Some(AppliedLaw::Bake(stale));
        let part = world
            .spawn((
                lit,
                ClassifiedBy(anchor),
                MeshMaterial3d::<WowModelMaterial>(Handle::default()),
                MeshTag(crate::mesh_tag::probe_bits(stale)),
            ))
            .id();

        world.run_system_once(classify_entity_interior).unwrap();

        let lit = world.get::<InteriorLit>(part).unwrap();
        assert!(
            matches!(lit.applied, Some(AppliedLaw::Bake(s)) if s == live),
            "the part's law re-anchors on the anchor's standing slot"
        );
        assert_eq!(
            world.get::<MeshTag>(part).unwrap().0,
            crate::mesh_tag::probe_bits(live),
            "the tag reads the anchor's live slot, not the freed (black) one"
        );
        let (occupancy, _) = world.resource::<PropProbes>().occupancy();
        assert_eq!(
            occupancy, 1,
            "repair neither re-allocates nor frees the live slot"
        );
    }

    /// Onyxia's lava traps have this shape: all five mesh batches unlit (flags 0x13), three lit
    /// emitters.
    #[test]
    fn an_object_whose_only_lit_consumer_is_an_emitter_is_still_classified() {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = classifier_world();
        // A GameObject: no mesh part joins the registry, one lit emitter does.
        let trap = world
            .spawn((
                GlobalTransform::default(),
                ContainmentAttach,
                BodyBakeCenter(Vec3::new(0.0, 1.0, 0.0)),
            ))
            .id();
        world.spawn(EmitterLitBy(trap));
        // The control: emitters, none lit, so nothing registers.
        let unlit = world.spawn(GlobalTransform::default()).id();

        world.run_system_once(classify_entity_interior).unwrap();

        let state = world
            .get::<InteriorAnchor>(trap)
            .expect("a light node with a lit emitter is classified even with no lit mesh part");
        assert!(
            state.kind_bake,
            "with no part to ask, the node takes the footprint law from its own bake centre"
        );
        assert!(
            world.get::<InteriorAnchor>(unlit).is_none(),
            "a node with no lit consumer is never visited"
        );
    }

    /// A node the objects' display spawns this frame is classified where it stands, as 12340's
    /// light step (`0x7816f0` at `0x783394`) reads an object already placed by its update
    /// (`0x4d4b30` at `0x4faa74`), ahead of the animate.
    #[test]
    fn a_node_spawned_this_frame_is_classified_where_it_stands() {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = classifier_world();
        world.init_resource::<crate::rig_anim::MovedModels>();
        world.add_observer(crate::rig_anim::place_inserted);
        let lit_node = |world: &mut World, t: Transform| {
            let node = world
                .spawn((
                    t,
                    GlobalTransform::default(),
                    ContainmentAttach,
                    BodyBakeCenter(Vec3::ZERO),
                ))
                .id();
            world.spawn(EmitterLitBy(node));
            node
        };
        let root = lit_node(&mut world, Transform::from_xyz(-604.2, 650.3, -5884.5));
        // A passenger: its place composes its parent's.
        let parent = world
            .spawn((
                Transform::from_xyz(10.0, 0.0, 0.0),
                GlobalTransform::default(),
            ))
            .id();
        let child = lit_node(&mut world, Transform::from_xyz(0.0, 2.0, 0.0));
        world.entity_mut(child).insert(ChildOf(parent));

        world.run_system_once(classify_entity_interior).unwrap();

        let at = |e| world.get::<InteriorAnchor>(e).expect("classified").last_pos;
        assert_eq!(at(root), Vec3::new(-604.2, 650.3, -5884.5));
        assert_eq!(at(child), Vec3::new(10.0, 2.0, 0.0));
    }

    /// A one-group placement whose interior-fog gate is `gate`.
    fn placement_with_gate(world: &mut World, gate: bool) -> Entity {
        world
            .spawn(WmoPortalInstance {
                handle: Handle::default(),
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true],
                interior_fog: vec![gate],
                liquid_visited: vec![false],
                views: Vec::new(),
                flooded: vec![None],
            })
            .id()
    }

    /// A gear swap indoors: no law change and no movement.
    #[test]
    fn a_fresh_part_on_a_settled_anchor_takes_the_standing_law() {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = classifier_world();
        let generation = world.resource::<WmoResidency>().generation;
        let instance = placement_with_gate(&mut world, true);
        let anchor = world
            .spawn((
                GlobalTransform::default(),
                InteriorAnchor {
                    law: AppliedLaw::Matte,
                    room: Some(crate::wmo_portal::WmoRoom { instance, group: 0 }),
                    fog: true,
                    last_pos: Vec3::ZERO,
                    generation,
                    kind_bake: false,
                    doorway: false,
                    parked: None,
                },
            ))
            .id();
        let part = world
            .spawn((
                InteriorLit::new(InteriorKind::Matte, Handle::default()),
                ClassifiedBy(anchor),
                MeshMaterial3d::<WowModelMaterial>(Handle::default()),
                MeshTag(0),
            ))
            .id();

        world.run_system_once(classify_entity_interior).unwrap();

        let lit = world.get::<InteriorLit>(part).unwrap();
        assert_eq!(lit.applied, Some(AppliedLaw::Matte));
        assert_ne!(
            world.get::<MeshTag>(part).unwrap().0 & crate::mesh_tag::INTERIOR_FOG_BIT,
            0,
            "the day/night law in a room whose gate is on carries the room's fog bit"
        );
    }

    /// The `[P+0x98]` conjunct: when the camera, not the unit, takes the room off the chain, the
    /// unit returns to the scene fog with its light law unchanged.
    #[test]
    fn a_settled_anchor_follows_its_rooms_fog_gate_without_moving() {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = classifier_world();
        let generation = world.resource::<WmoResidency>().generation;
        let instance = placement_with_gate(&mut world, true);
        let anchor = world
            .spawn((
                GlobalTransform::default(),
                InteriorAnchor {
                    law: AppliedLaw::Matte,
                    room: Some(crate::wmo_portal::WmoRoom { instance, group: 0 }),
                    fog: true,
                    last_pos: Vec3::ZERO, // settled: the walk never re-rays this anchor
                    generation,
                    kind_bake: false,
                    doorway: false,
                    parked: None,
                },
            ))
            .id();
        let part = world
            .spawn((
                InteriorLit::new(InteriorKind::Matte, Handle::default()),
                ClassifiedBy(anchor),
                MeshMaterial3d::<WowModelMaterial>(Handle::default()),
                MeshTag(0),
            ))
            .id();
        world.run_system_once(classify_entity_interior).unwrap();
        let fog_of = |world: &World, part| {
            world.get::<MeshTag>(part).unwrap().0 & crate::mesh_tag::INTERIOR_FOG_BIT != 0
        };
        assert!(fog_of(&world, part), "gate on ⇒ the room's fog");
        // Nothing moved: the settled record is read, not rewritten.
        let record = |world: &World| {
            world
                .entity(anchor)
                .get_ref::<InteriorAnchor>()
                .unwrap()
                .last_changed()
        };
        let settled = record(&world);
        world.run_system_once(classify_entity_interior).unwrap();
        assert_eq!(record(&world), settled, "a still frame rewrote the anchor");

        // The camera moves out of the chain; the anchor does not move at all.
        world
            .get_mut::<WmoPortalInstance>(instance)
            .unwrap()
            .interior_fog[0] = false;
        world.run_system_once(classify_entity_interior).unwrap();
        assert!(!fog_of(&world, part), "gate off ⇒ back on the scene fog");
        assert_eq!(
            world.get::<InteriorLit>(part).unwrap().applied,
            Some(AppliedLaw::Matte),
            "and the LIGHT law is untouched — the unit is still standing in the same room"
        );

        // And back: the gate is a live read, not a latch.
        world
            .get_mut::<WmoPortalInstance>(instance)
            .unwrap()
            .interior_fog[0] = true;
        world.run_system_once(classify_entity_interior).unwrap();
        assert!(fog_of(&world, part), "the camera comes back into the chain");
    }

    /// The card is a world root, not the model's child, yet names the same anchor; also the
    /// classify-out arm, a WMO-display part with no interior variant.
    #[test]
    fn a_models_billboard_card_takes_the_same_law_as_its_mesh_parts() {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = classifier_world();
        let generation = world.resource::<WmoResidency>().generation;
        let slot = world
            .resource_mut::<PropProbes>()
            .alloc_owned([Vec4::ZERO; crate::lighting::PROBE_ROWS])
            .unwrap();
        let anchor = world
            .spawn((
                GlobalTransform::default(),
                PropProbeSlot(slot),
                InteriorAnchor {
                    law: AppliedLaw::Bake(slot),
                    room: None,
                    fog: false,
                    last_pos: Vec3::ZERO,
                    generation,
                    kind_bake: true,
                    doorway: false,
                    parked: None,
                },
            ))
            .id();

        let bake = Handle::default();
        let exterior = Handle::default();
        let lit_for = |anchor| {
            part_interior_lit(&exterior, Some(&exterior), Some(&bake), anchor)
                .expect("an entity M2 batch always builds an interior variant")
        };
        // The mesh batch rides the model's tree; the card is a world root. Nothing else differs.
        let mesh = world
            .spawn((
                lit_for(anchor),
                MeshMaterial3d::<WowModelMaterial>(Handle::default()),
                MeshTag(0),
            ))
            .id();
        world.entity_mut(anchor).add_child(mesh);
        let card = world
            .spawn((
                lit_for(anchor),
                MeshMaterial3d::<WowModelMaterial>(Handle::default()),
                MeshTag(crate::mesh_tag::alpha_bits(1.0)),
            ))
            .id();

        world.run_system_once(classify_entity_interior).unwrap();

        assert_eq!(
            world.get::<InteriorLit>(card).unwrap().applied,
            Some(AppliedLaw::Bake(slot)),
            "the world-root card takes its model's law, not the world's"
        );
        assert_eq!(
            world.get::<InteriorLit>(mesh).unwrap().applied,
            world.get::<InteriorLit>(card).unwrap().applied,
            "a model never splits across the two light laws at the billboard seam"
        );
        assert_eq!(
            world.get::<MeshTag>(card).unwrap().0,
            crate::mesh_tag::with_interior_probe(crate::mesh_tag::alpha_bits(1.0), slot),
            "the law composes into the tag — the probe slot lands, the card's alpha survives"
        );

        assert!(
            part_interior_lit(&exterior, None, None, anchor).is_none(),
            "a WMO-display part has no interior variant and classifies out entirely"
        );
    }

    /// Otherwise the part would ride the matte fallback until the anchor next moved.
    #[test]
    fn a_bake_part_joining_a_matte_resolved_anchor_forces_a_re_resolve() {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = classifier_world();
        let generation = world.resource::<WmoResidency>().generation;
        let anchor = world
            .spawn((
                GlobalTransform::default(),
                InteriorAnchor {
                    law: AppliedLaw::Exterior,
                    room: None,
                    fog: false,
                    last_pos: Vec3::ZERO,
                    generation,
                    kind_bake: false,
                    doorway: false,
                    parked: None,
                },
            ))
            .id();
        world.spawn((
            InteriorLit::new(
                InteriorKind::Bake {
                    material: Handle::default(),
                },
                Handle::default(),
            ),
            ClassifiedBy(anchor),
            MeshMaterial3d::<WowModelMaterial>(Handle::default()),
            MeshTag(0),
        ));

        world.run_system_once(classify_entity_interior).unwrap();

        assert!(
            world.get::<InteriorAnchor>(anchor).is_none(),
            "the matte-resolved record is dropped so the next run re-rays"
        );
    }

    /// Otherwise an entity streaming in indoors fades in under exterior light and swaps laws when
    /// its 2 s ramp latches.
    #[test]
    fn an_anchor_whose_parts_are_all_fading_still_resolves() {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = classifier_world();
        let anchor = world.spawn(GlobalTransform::default()).id();
        let part = world
            .spawn((
                InteriorLit::new(InteriorKind::Matte, Handle::default()),
                ClassifiedBy(anchor),
                MeshMaterial3d::<WowModelMaterial>(Handle::default()),
                MeshTag(crate::mesh_tag::alpha_bits(0.125)),
                crate::model_fade::RenderFade {
                    started: 0.0,
                    duration: 2.0,
                    from: 0.0,
                    to: 1.0,
                    curve: crate::model_fade::FadeCurve::Linear,
                },
            ))
            .id();

        world.run_system_once(classify_entity_interior).unwrap();

        assert!(
            world.get::<InteriorAnchor>(anchor).is_some(),
            "the anchor resolves during the ramp, not two seconds after it"
        );
        assert!(
            world.get::<InteriorLit>(part).unwrap().applied.is_some(),
            "and the part records the law it resolved to"
        );
    }

    #[test]
    fn a_law_written_mid_ramp_keeps_the_alpha_and_takes_the_laws_blend_twin() {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = classifier_world();
        let slot = world
            .resource_mut::<PropProbes>()
            .alloc_owned([Vec4::ZERO; crate::lighting::PROBE_ROWS])
            .unwrap();
        let generation = world.resource::<WmoResidency>().generation;
        let anchor = world
            .spawn((
                GlobalTransform::default(),
                PropProbeSlot(slot),
                InteriorAnchor {
                    law: AppliedLaw::Bake(slot),
                    room: None,
                    fog: false,
                    last_pos: Vec3::ZERO, // settled: no ray, the drain does the work
                    generation,
                    kind_bake: true,
                    doorway: false,
                    parked: None,
                },
            ))
            .id();

        // The steady bake variant, and the probe-lit blend twin the ramp must feather on.
        let bake: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("ba000000-0000-4000-8000-00000000ba1e");
        let bake_blend: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("bb000000-0000-4000-8000-00000000b1e4");
        let exterior_blend: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("e0000000-0000-4000-8000-00000000b1e4");
        let mid_ramp = crate::mesh_tag::alpha_bits(0.25);
        let part = world
            .spawn((
                InteriorLit::new(
                    InteriorKind::Bake {
                        material: bake.clone(),
                    },
                    Handle::default(),
                ),
                ClassifiedBy(anchor),
                // Spawned on the exterior blend twin, as a streamed part is before it classifies.
                MeshMaterial3d::<WowModelMaterial>(exterior_blend.clone()),
                MeshTag(mid_ramp),
                crate::model_fade::FadeMaterials {
                    cutout: Handle::default(),
                    blend: exterior_blend.clone(),
                    bake_blend: Some(bake_blend.clone()),
                    zfill: None,
                    always_transparent: false,
                    instance_alpha: 1.0,
                },
                crate::model_fade::RenderFade {
                    started: 0.0,
                    duration: 2.0,
                    from: 0.0,
                    to: 1.0,
                    curve: crate::model_fade::FadeCurve::Linear,
                },
            ))
            .id();

        world.run_system_once(classify_entity_interior).unwrap();

        let tag = world.get::<MeshTag>(part).unwrap().0;
        assert!(
            world.get::<InteriorLit>(part).unwrap().is_bake(),
            "the ramping part takes the room's bake law"
        );
        assert_eq!(
            tag,
            crate::mesh_tag::with_interior_probe(mid_ramp, slot),
            "the probe slot lands on top of the ramp's alpha, not over it"
        );
        assert_ne!(
            tag,
            crate::mesh_tag::probe_bits(slot),
            "the payload must not force a mid-ramp part opaque (a bare `probe_bits` write)"
        );
        let material = world
            .get::<MeshMaterial3d<WowModelMaterial>>(part)
            .unwrap()
            .0
            .clone();
        assert_eq!(
            material, bake_blend,
            "a ramping part takes the law's PROBE-LIT blend twin — not the exterior one it \
             spawned on (its light would read as full outdoor intensity), and not the steady bake \
             variant (the ramp would stop feathering)"
        );
        assert_ne!(material, exterior_blend);
        assert_ne!(material, bake);
    }

    #[test]
    fn a_fade_latch_enqueues_the_part_for_reauthoring() {
        let mut world = classifier_world();
        world.add_observer(enqueue_on_fade_latch);
        let part = world
            .spawn(InteriorLit::new(InteriorKind::Matte, Handle::default()))
            .id();
        world.resource_mut::<InteriorReauthor>().0.clear(); // drop the on_add entry
        world
            .entity_mut(part)
            .insert(crate::model_fade::RenderFade {
                started: 0.0,
                duration: 1.0,
                from: 0.0,
                to: 1.0,
                curve: crate::model_fade::FadeCurve::Linear,
            });
        world
            .entity_mut(part)
            .remove::<crate::model_fade::RenderFade>();
        assert_eq!(
            world.resource::<InteriorReauthor>().0,
            vec![part],
            "the latch is the re-entry edge"
        );
    }

    /// A Stratholme portcullis spawns 15 cm under its corridor slab, so only its centre rays into
    /// the room. The centre is model-local, so a scaled placement carries it through the transform.
    #[test]
    fn a_gameobject_anchors_at_its_box_centre_and_a_unit_at_its_position() {
        use crate::wmo_portal::LightAttach;

        let at = GlobalTransform::from(
            Transform::from_translation(Vec3::new(10.0, 100.0, -5.0)).with_scale(Vec3::splat(2.0)),
        );
        let centre = BodyBakeCenter(Vec3::new(0.0, 3.5, 0.0));

        let (attach, anchor) = attach_anchor(true, Some(&centre), &at);
        assert_eq!(attach, LightAttach::Containment);
        assert_eq!(
            anchor,
            Vec3::new(10.0, 107.0, -5.0),
            "the containment anchor is the box centre through the placement — scale included"
        );

        let (attach, anchor) = attach_anchor(false, Some(&centre), &at);
        assert_eq!(attach, LightAttach::DownRay);
        assert_eq!(
            anchor,
            at.translation(),
            "a unit still rays from its position, box centre or not"
        );

        // No bounds yet (the model is still streaming): the origin.
        let (attach, anchor) = attach_anchor(true, None, &at);
        assert_eq!(attach, LightAttach::Containment);
        assert_eq!(anchor, at.translation());
    }

    #[test]
    fn slot_seat_survives_a_despawned_anchor_and_releases_the_orphan() {
        let mut world = World::new();
        world.init_resource::<PropProbes>();
        let coeffs = [Vec4::ZERO; crate::lighting::PROBE_ROWS];

        let alive = world.spawn_empty().id();
        let slot_a = world
            .resource_mut::<PropProbes>()
            .alloc_owned(coeffs)
            .unwrap();
        seat_probe_slot(&mut world.commands(), alive, slot_a);
        world.flush();
        assert_eq!(world.get::<PropProbeSlot>(alive).unwrap().0, slot_a);

        let doomed = world.spawn_empty().id();
        let slot_b = world
            .resource_mut::<PropProbes>()
            .alloc_owned(coeffs)
            .unwrap();
        let (live_before, _) = world.resource::<PropProbes>().occupancy();
        world.entity_mut(doomed).despawn();
        seat_probe_slot(&mut world.commands(), doomed, slot_b);
        world.flush();
        let (live_after, _) = world.resource::<PropProbes>().occupancy();
        assert_eq!(
            live_after,
            live_before - 1,
            "the orphan slot is released, not leaked"
        );
    }
}
