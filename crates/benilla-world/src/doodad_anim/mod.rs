//! The doodad animation host: placed M2 doodads (ADT MDDF and WMO MODD props) animate.
//!
//! The reference arms a doodad at load (bone 0, animation id 0, `linkFlag=1`) and re-arms it every
//! play-window with a fresh weighted variation: the watchdog fires on `now ≥ windowHi` and runs the
//! callback the doodad arm installed at `[model+0x70]`, which re-arms with `variationIdx = -1`.
//! Global sequences loop with no arming. The scene culls link each model they set animating
//! (`0x823f10`) in the animate list and the walk advances only the linked models; sampling is
//! clock-indexed (`cursor = clock − startOffset`), so pausing drifts nothing.

use bevy::animation::graph::AnimationNodeIndex;
use bevy::app::AnimationSystems;
use bevy::ecs::schedule::common_conditions::any_match_filter;
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::prelude::*;

use benilla_assets::{AnimClip, M2Model, ModelAnimations, ModelSkeleton};

use crate::rig_anim::{AnimParked, GlobalSeqDrive, RigPose};
use crate::vis_chain::VisChainOnly;

mod lazy;
mod light_anim;
pub(crate) mod mat_anim;
pub(crate) use lazy::{LazyRig, SkinnedTwin};
pub use light_anim::{sample_light_anims, LightAnimClock};
use mat_anim::tick_anim_materials;
pub(crate) use mat_anim::{attach_affine, register_stage1, register_uv, UvLoop};
pub use mat_anim::{
    playing_seq, register_entity_uv, register_fx_uv, register_tint, sample_mat_anim, AnimMatPart,
    FxTint, MatAnim, SeqHosts, TintAnimMaterials, TintLoop, UvAnimMaterials, UvLoops,
};

/// What a placed doodad model animates, decided per model at spawn.
pub enum DoodadAnimTier<'a> {
    /// No animated bone channel: the static path (most doodads: trees, fences, rocks).
    Static,
    /// Only global-sequence channels (a candelabra's glow): a [`GlobalSeqDrive`], no player.
    GlobalSeqOnly,
    /// The loader-idle seed moves bones (flags, windmills, torch flames): an `AnimationPlayer`
    /// looping this clip. The seed is animation id 0 resolved through the model's
    /// `playableAnimationLookup`, not the file-order first sequence the name suggests.
    FirstSeq(&'a AnimClip),
}

/// The animation-event tags that make a placed doodad sound: `$DSL` (a looping emitter), `$DSO` (a
/// positioned one-shot), `$DSE` (the stop that releases a `$DSL`) and `$SND`, the markers the
/// reference's doodad event callback routes on.
pub(crate) const SOUND_EVENT_TAGS: [&[u8; 4]; 4] = [b"$DSL", b"$DSO", b"$DSE", b"$SND"];

/// Whether the model's arm chain (the loader-idle seed and its variations, the only sequences a
/// placed doodad plays) carries a sound-event marker. Kept out of [`classify`], which answers what
/// the model renders: the reference arms every placed doodad, and its event track runs on that
/// clock even when no bone moves (`KalidarStreetLamp01.m2`'s `$DSL`).
pub(crate) fn arms_for_sound(anims: &ModelAnimations) -> bool {
    let Some(idle) = anims.idle_clip() else {
        return false;
    };
    anims
        .clips
        .iter()
        .filter(|c| c.anim_id == idle.anim_id)
        .any(|c| {
            c.events
                .iter()
                .any(|e| SOUND_EVENT_TAGS.contains(&&e.ident))
        })
}

/// Whether a batch reads the armed sequence's clock: a colour-alpha or transparency loop, or a UV
/// (either stage) or tint loop whose sequence slots disagree (`Apothecary_FX.m2`'s lightning, whose
/// five Stand variations move no bone).
pub(crate) fn arms_for_material(m: &M2Model) -> bool {
    m.submeshes.iter().any(|s| {
        s.alpha_anim.is_some()
            || s.uv_seq.is_some()
            || s.rgb_seq.is_some()
            || UvLoops::stage1_of(&s.geometry).is_some_and(|s1| s1.seqs.is_some())
    })
}

/// Whether a bind-posed model still needs the idle chain armed for its sequence clock: a batch reads
/// the sequence, or an emitter or ribbon does and there is more than one Stand variation to roll
/// (`Borean_Geyser_02.M2` erupts only in its 7 % variation). With one Stand, the spawn clock
/// already loops the loader-idle slot an emitter reads.
pub(crate) fn arms_for_clock(m: &M2Model) -> bool {
    let Some(idle) = m
        .animations
        .as_ref()
        .and_then(|a| a.idle_clip().map(|c| (a, c)))
    else {
        return false;
    };
    let (anims, idle) = idle;
    let variations = anims
        .clips
        .iter()
        .filter(|c| c.anim_id == idle.anim_id)
        .count();
    arms_for_material(m) || (variations > 1 && (!m.emitters.is_empty() || !m.ribbons.is_empty()))
}

/// Classify a placed model; a boneless one is `Static`, with no joints for a skin to index.
pub fn classify<'a>(
    skeleton: &ModelSkeleton,
    animations: Option<&'a ModelAnimations>,
) -> DoodadAnimTier<'a> {
    let Some(anims) = animations else {
        return DoodadAnimTier::Static;
    };
    if skeleton.joints.is_empty() {
        return DoodadAnimTier::Static;
    }
    // `first_seq` is the content gate, not the arm's identity (`idle_seq`): a seed that holds bind
    // pose renders identically to the static mesh.
    match anims.first_seq.and_then(|i| anims.clips.get(i)) {
        Some(clip) => DoodadAnimTier::FirstSeq(clip),
        None if !anims.global_bones.is_empty() => DoodadAnimTier::GlobalSeqOnly,
        None => DoodadAnimTier::Static,
    }
}

/// What [`spawn_anim_host`] set up for one placement; the [`RigPose`] rides here by value until
/// [`Self::finish`], so anchors ([`Self::anchor`]) are minted only for bones something rides.
pub struct AnimHostSpawn {
    pub root: Entity,
    /// The pose buffer, inserted on `root` by [`Self::finish`] once every anchor is minted.
    pose: RigPose,
    pub inverse_bindposes: Handle<SkinnedMeshInverseBindposes>,
    /// The armed clip's node and duration, `None` on the gseq-only tier.
    pub(crate) clip: Option<(AnimationNodeIndex, f32)>,
    /// The file sequence slot the load arm seeded ([`AnimClip::seq_index`]); the first re-roll
    /// replaces it, as the holder's arm does, so the current slot is read off the host's player
    /// ([`crate::particles::EmitClock::Host`]). `None` on the gseq-only tier.
    pub(crate) seq: Option<usize>,
    /// The animation id the arm rolls variations over; `None` on the gseq-only tier.
    pub(crate) anim_id: Option<u16>,
}

impl AnimHostSpawn {
    /// The anchor entity for `bone`, spawned on first demand and shared after
    /// ([`RigPose::anchor_for`]); `None` for a bone outside the skeleton.
    pub fn anchor(&mut self, commands: &mut Commands, bone: u16) -> Option<Entity> {
        self.pose.anchor_for(commands, self.root, bone)
    }

    /// The skeleton's bone count, the palette allocation size.
    pub fn bones(&self) -> u32 {
        self.pose.locals.len() as u32
    }

    /// Attach the pose buffer once the anchors are minted; returns the `(bone, anchor)` registry.
    pub fn finish(self, commands: &mut Commands) -> Vec<(u16, Entity)> {
        let anchors = self.pose.anchors.clone();
        commands.entity(self.root).insert(self.pose);
        anchors
    }
}

/// Whether [`spawn_anim_host`] would rig this model, by the same tier and capture gates, so skinned
/// twins are built only for placed models that draw them.
pub fn wants_rig(m: &M2Model) -> bool {
    !crate::dev_state::deterministic_run()
        && !matches!(
            classify(&m.skeleton, m.animations.as_ref()),
            DoodadAnimTier::Static
        )
}

/// [`wants_rig`] for a WMO GameObject's prop. `chain` marks a destructible building's state set,
/// which is driven through Custom0 to Custom2 (`0x70b800`-`0x70b8b0`), so it needs the rig when any
/// of its sequences poses a bone: the gate and Wintergrasp wall effects rest in Stand and break apart
/// in Custom0. The sequence clock that [`arms_for_clock`] arms plays it; every such shipped model
/// fades its batches, so it has one.
pub fn wants_prop_rig(m: &M2Model, chain: bool) -> bool {
    wants_rig(m)
        || (chain
            && !crate::dev_state::deterministic_run()
            && chain_poses(&m.skeleton, m.animations.as_ref()))
}

/// Whether any sequence poses a bone of this skeleton.
fn chain_poses(skeleton: &ModelSkeleton, animations: Option<&ModelAnimations>) -> bool {
    !skeleton.joints.is_empty() && animations.is_some_and(|a| a.clips.iter().any(|c| c.poses_bones))
}

/// Whether [`spawn_anim_host`] would host this model: [`wants_rig`], a bind-posed sound arm, or a
/// bind-posed model whose batches or emitters read the sequence ([`arms_for_clock`]).
pub(crate) fn wants_host(m: &M2Model) -> bool {
    wants_rig(m)
        || (!crate::dev_state::deterministic_run()
            && (m.animations.as_ref().is_some_and(arms_for_sound) || arms_for_clock(m)))
}

/// Spawn the animation host for one placed M2 that animates: a root at the placement transform with
/// the collapsed [`RigPose`] and, per tier, an `AnimationPlayer` looping the loader-idle seed (the
/// reference's load arm, `(bone 0, animation id 0, linkFlag=1)`) and/or a [`GlobalSeqDrive`].
/// `None` keeps the static path.
pub fn spawn_anim_host(
    commands: &mut Commands,
    m: &M2Model,
    transform: Transform,
) -> Option<AnimHostSpawn> {
    // No host for a capture, whose frames are deterministic, or a model nothing arms.
    if !wants_host(m) {
        return None;
    }
    let tier = classify(&m.skeleton, m.animations.as_ref());
    // The sound arm, orthogonal to the tier: a bind-posed model still runs its event track, as in
    // the reference, so it gets a host with the arm bookkeeping but no `AnimationPlayer`.
    let sound_arm = m.animations.as_ref().is_some_and(arms_for_sound);
    let anims = m
        .animations
        .as_ref()
        .expect("animated tier, sound arm or clock arm ⇒ animations");
    let root = commands
        .spawn((transform, Visibility::default()))
        .vis_chain_only()
        .id();
    // The caller allocates the palette slot: lazily on the terrain-stream lane (`LazyRig`), eagerly
    // for a gate-less caller such as quest markers, whose host would otherwise never skin.
    let pose = RigPose::new(root, &m.skeleton);
    let mut clip_info = None;
    let mut armed_seq = None;
    let mut arm_id = None;
    // A bind-posed model still arms when a batch or emitter reads the sequence: the animate samples
    // colours, transparency and emitters on bone 0's armed sequence (`0x82f0f0`), bones or not.
    let armed = match tier {
        DoodadAnimTier::FirstSeq(head) => Some(head),
        _ if arms_for_clock(m) => anims.idle_clip(),
        _ => None,
    };
    if let Some(head) = armed {
        // The loader's var-0 seed only. The effective arm is the holder's `variationIdx = -1` op4,
        // here `reroll_doodad_variation`'s first pass, the same frame, since the host is born with
        // an expired window.
        let mut player = AnimationPlayer::default();
        player.play(head.node).repeat();
        commands.entity(root).insert((
            player,
            AnimationGraphHandle(anims.graph.clone()),
            // For the re-roll and the per-sequence consumers resolving off this host.
            anims.clone(),
        ));
        clip_info = Some((head.node, head.duration));
        armed_seq = Some(head.seq_index);
        arm_id = Some(head.anim_id);
    } else if sound_arm {
        // The clock-only arm: the re-roll's query needs `ModelAnimations`; nothing here poses.
        let head = anims.idle_clip().expect("sound arm ⇒ an idle clip");
        clip_info = Some((head.node, head.duration));
        arm_id = Some(head.anim_id);
        commands.entity(root).insert(anims.clone());
        // `armed_seq` stays `None`: it alone moves the placement's emitters onto `EmitClock::Host`,
        // which reads a player this host lacks. The sound clock reads `clip` and `armed_at`.
    }
    if let Some(drive) = GlobalSeqDrive::new_rig(&anims.global_bones, m.skeleton.joints.len()) {
        commands.entity(root).insert(drive);
    }
    Some(AnimHostSpawn {
        root,
        pose,
        inverse_bindposes: m.inverse_bindposes.clone(),
        clip: clip_info,
        seq: armed_seq,
        anim_id: arm_id,
    })
}

/// The anim root of one animated placement: the gate's state and what to re-arm on resume.
/// It despawns with its tile, its bone anchors with it. A static placement that only carries
/// emitters or ribbons gets one too, so every map doodad takes the scene culls' verdict
/// (`0x799a79` -> `0x799aab`/`0x799a8c`).
#[derive(Component)]
#[component(on_add = crate::scene_doodads::host_lands, on_remove = crate::scene_doodads::host_goes)]
pub struct DoodadAnimHost {
    /// The placement's skinned submeshes, which take the host's cull verdict.
    pub(crate) meshes: Vec<Entity>,
    /// What the culls test: the placement's sphere and fade, with the prop's building (instance and
    /// room). The same [`crate::particles::EmitterFade`] its emitters were built with.
    pub(crate) fade: crate::particles::EmitterFade,
    /// The armed clip's graph node and duration (secs); `None` on the gseq-only tier.
    pub(crate) clip: Option<(AnimationNodeIndex, f32)>,
    /// `Time::elapsed_secs` at the current arm, the player's clock origin: a resume seeks to
    /// `(now − armed_at) mod duration`. The [`GlobalSeqDrive`] keeps its own attach anchor instead.
    pub(crate) armed_at: f32,
    /// The end of the armed play-window on the shared clock, the reference's `windowHi`
    /// (`[model+0xac]`); `now ≥ window_hi` re-rolls. Born at `NEG_INFINITY`, so frame one arms.
    pub(crate) window_hi: f32,
    /// The animation id to re-roll over; `None` on the gseq-only tier, which has no window.
    pub(crate) anim_id: Option<u16>,
    /// Whether this frame's culls set this host in the animate list (`0x823f10` with 1), written
    /// each frame: the animate drains the list at the frame's end (`0x821c09`-`0x821c28`), so a
    /// host no cull sets is unlinked.
    pub linked: bool,
    /// The [`crate::scene_list::SceneKept`] last left on the batches; they are born kept.
    pub kept: bool,
    /// Whether the host's animation is ticking: the animate list's verdict, or the draw set for a
    /// prop riding a mover. The gate applies [`Self::linked`] as an edge to it.
    pub active: bool,
    /// Whether the last gate found the host drawn: kept by the culls, or in the draw set for a prop
    /// riding a mover. The lazy-rig promote, the reaper and the palette census read it.
    pub drawn: bool,
    /// `Time::elapsed_secs` when `active` last went false or the host left the draw set: the
    /// reaper demotes the longest-undrawn.
    pub(crate) parked_at: f32,
    /// The clip a [`HostSequence`] change is blending out of; `None` outside a blend.
    pub(crate) fade_out: Option<SequenceFade>,
}

/// The outgoing clip of a blended re-arm, the reference's secondary sequence (`0x826c40`, blend
/// on): its weight falls as `smoothstep((end − now) / duration)` over the new sequence's
/// `blendTime` (`0x826cae`-`0x826ce5`, `0x82f71e`-`0x82f76b`, the 3 at `0x9ebbc4`), the incoming
/// clip taking the rest. A re-arm while the outgoing weight is still over half (the 0.5 at
/// `0x9e2ec4`) keeps it and its end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SequenceFade {
    node: AnimationNodeIndex,
    end: f32,
    duration: f32,
}

impl SequenceFade {
    /// `node` fading out from `now` over `duration` seconds, the new sequence's `blendTime`.
    pub fn new(node: AnimationNodeIndex, now: f32, duration: f32) -> Self {
        Self {
            node,
            end: now + duration,
            duration,
        }
    }

    /// The outgoing clip's node.
    pub fn node(&self) -> AnimationNodeIndex {
        self.node
    }

    /// The blend's length in seconds.
    pub fn duration(&self) -> f32 {
        self.duration
    }

    /// The seconds from `now` to the blend's end; negative past it.
    pub fn remaining(&self, now: f32) -> f32 {
        self.end - now
    }

    /// The outgoing weight at `now`, 1 at the blend's start and 0 at its end.
    pub fn weight(&self, now: f32) -> f32 {
        let t = ((self.end - now) / self.duration).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

/// A request on an anim host root to play this animation id in place of its loader-idle arm: a
/// moving map object sets its ship state on every set-0 doodad (`0x7b45f0` -> `0x7b4170`, each
/// prop's `0x832ab0` with variation -1 and blend on). The caller resolves the id on the model; the
/// next re-roll picks its variation and blends to it over the new sequence's `blendTime`, drawn or
/// not.
#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
pub struct HostSequence(pub u16);

/// Re-arm each host whose requested sequence changed: its window expires now, so
/// [`reroll_doodad_variation`] rolls the new id this frame, blending as the request changed.
fn apply_host_sequence(
    mut hosts: Query<(&HostSequence, &mut DoodadAnimHost), Changed<HostSequence>>,
) {
    for (seq, mut host) in &mut hosts {
        if host.anim_id == Some(seq.0) {
            continue; // already looping it: a repeat request does not restart the clip
        }
        host.anim_id = Some(seq.0);
        host.window_hi = f32::NEG_INFINITY;
    }
}

/// On the anim root of a prop that rides a moving entity (a transport's cargo): the gate's sphere
/// in the root's model frame, placed through the root's place each frame. Such a prop
/// bakes no world point, so its [`DoodadAnimHost::fade`] is only host-relative there.
#[derive(Component, Clone, Copy, Debug)]
#[component(storage = "SparseSet")]
pub struct MoverGate {
    /// The model-space bound centre the fade sphere is built around.
    pub(crate) center: Vec3,
    /// The model-space sphere radius, before any placement scale.
    pub(crate) radius: f32,
}

impl MoverGate {
    /// A point's gate, for a prop a test stages.
    #[cfg(feature = "test-support")]
    pub fn staged() -> Self {
        Self {
            center: Vec3::ZERO,
            radius: 0.0,
        }
    }

    /// The gate's sphere this frame, from the anim root's world transform.
    fn sphere(&self, root: &GlobalTransform) -> crate::particles::EmitterFade {
        let (scale, _, _) = root.to_scale_rotation_translation();
        crate::particles::EmitterFade::sphere(
            self.radius * scale.max_element(),
            root.transform_point(self.center),
        )
    }
}

/// On the anim root of a WMO GameObject's prop that its groups list: its sphere in the root's model
/// frame, placed through the root's world for the culls that visit it, as `0x7b64f0` places the
/// doodads anew with their def.
#[derive(Component, Clone, Copy, Debug)]
#[component(storage = "SparseSet")]
pub struct ObjectProp {
    /// The model-space bound centre.
    pub(crate) center: Vec3,
    /// The model-space sphere radius, before any placement scale.
    pub(crate) radius: f32,
}

impl ObjectProp {
    /// A point's prop, for a test to stage.
    #[cfg(feature = "test-support")]
    pub fn staged() -> Self {
        Self {
            center: Vec3::ZERO,
            radius: 0.0,
        }
    }

    /// Moves the culls' sphere of `host` to where its root stands.
    pub fn place(&self, host: &mut Mut<DoodadAnimHost>, root: &GlobalTransform) {
        let center = root.transform_point(self.center);
        if host.fade.center != center {
            host.fade.center = center;
        }
    }

    /// Takes a prop off its groups' lists, to ride what now carries it: a building's old model that
    /// stays up beside the new one.
    pub fn leave_rooms(mut entity: EntityWorldMut) {
        entity.remove::<(
            crate::wmo_portal::WmoGroupVis,
            crate::scene_list::DoodadOrder,
        )>();
        let Some(prop) = entity.take::<Self>() else {
            return;
        };
        entity.insert(MoverGate {
            center: prop.center,
            radius: prop.radius,
        });
        // No cull judges it from here on.
        let mut batches = Vec::new();
        if let Some(mut host) = entity.get_mut::<DoodadAnimHost>() {
            host.fade.instance = None;
            host.fade.room = None;
            (host.linked, host.kept) = (true, true);
            batches.clone_from(&host.meshes);
        }
        let id = entity.id();
        entity.world_scope(|world| {
            // The glow cards among them are world roots, which no walk of the object's parts meets.
            for batch in batches {
                let Ok(mut batch) = world.get_entity_mut(batch) else {
                    continue;
                };
                batch.remove::<crate::wmo_portal::WmoGroupVis>();
                if let Some(mut kept) = batch.get_mut::<crate::scene_list::SceneKept>() {
                    kept.0 = true;
                }
            }
            if let Some(mut doodads) =
                world.get_resource_mut::<crate::scene_doodads::SceneDoodads>()
            {
                doodads.release(id);
            }
        });
    }
}

impl DoodadAnimHost {
    /// The placement's batches.
    pub fn batches(&self) -> &[Entity] {
        &self.meshes
    }

    /// A synthetic host with its rooms and clip set directly, for dependent-crate tests.
    #[cfg(feature = "test-support")]
    pub fn staged(
        radius: f32,
        center: Vec3,
        instance: Entity,
        groups: &[u16],
        clip: Option<(AnimationNodeIndex, f32)>,
        armed_at: f32,
        active: bool,
    ) -> Self {
        let mut fade = crate::particles::EmitterFade::sphere(radius, center);
        fade.instance = Some(instance);
        fade.room = Some(crate::wmo_portal::WmoGroupVis {
            instance,
            groups: groups.into(),
        });
        Self {
            meshes: Vec::new(),
            fade,
            clip,
            armed_at,
            window_hi: f32::NEG_INFINITY,
            anim_id: None,
            linked: false,
            kept: true,
            active,
            drawn: active,
            parked_at: 0.0,
            fade_out: None,
        }
    }

    /// Sets the placed box's largest side (yd), which picks the fade level
    /// ([`crate::model_fade::fade_level`]), for dependent-crate tests.
    #[cfg(feature = "test-support")]
    pub fn with_box_size(mut self, size: f32) -> Self {
        self.fade.size = size;
        self
    }

    /// The placed model's cull sphere in Bevy space and its radius, the `[rec+0x68]` sphere the
    /// doodad culls test (`0x7987a0`, `0x799980`).
    pub fn cull_sphere(&self) -> (Vec3, f32) {
        (self.fade.center, self.fade.radius)
    }

    /// The WMO placement whose room walk carries this prop and the groups naming it (`0x7bf740`);
    /// `None` for an ADT map doodad.
    pub fn placement(&self) -> Option<(Entity, &[u16])> {
        self.fade.room.as_ref().map(|r| (r.instance, &r.groups[..]))
    }

    /// Sets the map doodad flag `0x800` (MDDF flag `0x1`, `0x7beda0`/`0x7beda6`), which skips
    /// the scene add's feather at alpha 1.0 (`0x791d65`/`0x791d6a`, `0x791d5a`) and leaves it to the
    /// culls' classes, for dependent-crate tests.
    #[cfg(feature = "test-support")]
    pub fn with_no_fade(mut self) -> Self {
        self.fade.no_fade = true;
        self
    }

    /// A synthetic map doodad host with no building or room, for dependent-crate tests.
    #[cfg(feature = "test-support")]
    pub fn staged_map(
        radius: f32,
        center: Vec3,
        clip: Option<(AnimationNodeIndex, f32)>,
        armed_at: f32,
        active: bool,
    ) -> Self {
        Self {
            meshes: Vec::new(),
            fade: crate::particles::EmitterFade::sphere(radius, center),
            clip,
            armed_at,
            window_hi: f32::NEG_INFINITY,
            anim_id: None,
            linked: false,
            kept: true,
            active,
            drawn: active,
            parked_at: 0.0,
            fade_out: None,
        }
    }

    /// The animation id the host plays and the end of its current play-window on the shared
    /// clock; `None` on the gseq-only tier. The window is `NEG_INFINITY` until the next re-roll
    /// arms the requested id.
    pub fn armed(&self) -> Option<(u16, f32)> {
        self.anim_id.map(|id| (id, self.window_hi))
    }

    /// The armed clip's `(node, seek)` on the shared clock, `(now − armed_at) mod duration`. It
    /// answers while parked, but the reference fires no events for a doodad culled out of its
    /// scene list (scene `[+0x20]`), so a consumer reads [`DoodadAnimHost::active`] beside it.
    pub fn arm_clock(&self, now: f32) -> Option<(AnimationNodeIndex, f32)> {
        let (node, duration) = self.clip?;
        // A zero-length clip has no phase to compute; it sits at its own t = 0.
        let seek = if duration > 0.0 {
            (now - self.armed_at).rem_euclid(duration)
        } else {
            0.0
        };
        Some((node, seek))
    }

    /// How long the armed clip has played, over its wraps.
    pub fn play_time(&self, now: f32) -> f32 {
        now - self.armed_at
    }
}

/// The doodad's self-sustaining re-arm: when the armed play-window ends, roll a fresh
/// frequency-weighted variation of the same animation id, snap to it (`blendFlag = 0`, no
/// cross-fade) and write the next window. A host not animating only updates
/// [`DoodadAnimHost::clip`], for [`gate_doodad_anim`]'s resume to arm.
///
/// Deviation: this runs for every resident host, where the reference stops a doodad culled out of
/// its scene list (scene `[+0x20]`) and re-arms it at once on re-link, because gating it so would
/// re-roll the whole field on the frame the camera turns back.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn reroll_doodad_variation(
    time: Res<Time>,
    mut rng: ResMut<benilla_assets::AnimRng>,
    mut hosts: Query<(
        Entity,
        &mut DoodadAnimHost,
        &ModelAnimations,
        Option<&mut AnimationPlayer>,
        Option<Ref<HostSequence>>,
    )>,
) {
    let now = time.elapsed_secs();
    for (entity, mut host, anims, mut player, request) in &mut hosts {
        if let Some(fade) = host.fade_out {
            advance_fade(&mut host, fade, player.as_deref_mut(), now);
        }
        let Some(anim_id) = host.anim_id else {
            continue; // gseq-only: never armed
        };
        if now < host.window_hi {
            continue;
        }
        let Some(clip) = anims.pick_variation(anim_id, rng.draw()) else {
            // No chain for this id: stop asking.
            host.anim_id = None;
            continue;
        };
        let (node, duration, blend) = (clip.node, clip.duration, clip.blend_time);
        let replay = rng.replay_count(clip.replay);
        let outgoing = host.clip.map(|(n, _)| n);
        host.armed_at = now;
        // `span · R`, one loop for `replay = (0, 0)`; a zero-duration clip gets a minimum window.
        host.window_hi = now + (duration * replay as f32).max(f32::EPSILON);
        host.clip = Some((node, duration));
        let Some(mut p) = player.filter(|_| host.active) else {
            continue;
        };
        // A re-arm on a changed request blends (`0x7b4170` sets blend on); the window's own
        // variation re-roll snaps (`blendFlag = 0`).
        let blended = request.is_some_and(|r| r.is_changed()) && blend > 0.0;
        match outgoing.filter(|&o| blended && o != node) {
            Some(out) => {
                // A blend still past half weight keeps its outgoing clip, as the reference keeps
                // its secondary; the clip it was blending into is dropped.
                let keep = host
                    .fade_out
                    .filter(|f| f.weight(now) > 0.5 && f.node != node);
                let fade = keep.unwrap_or(SequenceFade::new(out, now, blend));
                let playing: Vec<_> = p.playing_animations().map(|(&n, _)| n).collect();
                for n in playing.into_iter().filter(|&n| n != fade.node) {
                    p.stop(n);
                }
                p.play(node).repeat();
                if benilla_assets::trace::enabled_for("ship") {
                    let line = format!(
                        "prop {entity} blends {:?} -> {:?} ({anim_id}) over {:.3} s",
                        fade.node, node, fade.duration
                    );
                    benilla_assets::trace::line("ship", &line);
                }
                host.fade_out = Some(fade);
                advance_fade(&mut host, fade, Some(&mut p), now);
            }
            None => {
                p.stop_all(); // the snap
                p.play(node).repeat();
                host.fade_out = None;
            }
        }
    }
}

/// Weigh a blend's outgoing clip against the armed one, and drop it once its weight reaches 0.
fn advance_fade(
    host: &mut DoodadAnimHost,
    fade: SequenceFade,
    player: Option<&mut AnimationPlayer>,
    now: f32,
) {
    let Some(p) = player else {
        host.fade_out = None;
        return;
    };
    let w = fade.weight(now);
    let current = host.clip.map(|(n, _)| n);
    if w <= 0.0 {
        p.stop(fade.node);
        host.fade_out = None;
    } else if let Some(out) = p.animation_mut(fade.node) {
        out.set_weight(w);
    }
    if let Some(a) = current.and_then(|n| p.animation_mut(n)) {
        a.set_weight(1.0 - w);
    }
}

/// The doodads' variation re-roll and animate gate.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct DoodadGateSet;

/// One host as [`gate_doodad_anim`] reads it.
type GatedHost = (
    &'static mut DoodadAnimHost,
    Option<&'static lazy::LazyRig>,
    Option<&'static RigPose>,
    Has<crate::rig_palette::RigSkin>,
    Option<&'static mut AnimationPlayer>,
    Option<&'static mut GlobalSeqDrive>,
    Has<AnimParked>,
);

/// What the frame's draw set is for a prop riding a mover, which no map cull visits: its sphere
/// where its host is, on the camera's own view, under its host's cull.
#[derive(bevy::ecs::system::SystemParam)]
struct MoverDraw<'w, 's> {
    cam: Query<
        'w,
        's,
        (
            &'static GlobalTransform,
            &'static bevy::camera::primitives::Frustum,
            &'static bevy::camera::Projection,
        ),
        With<crate::view::WorldCamera>,
    >,
    view: Res<'w, crate::view::ViewDistance>,
    windows: Res<'w, crate::wmo_portal::ExteriorWindows>,
    movers: Query<'w, 's, (Entity, &'static MoverGate)>,
    /// The hull moved ahead of the animate (`0x743377`), which places what rides it.
    placed: crate::rig_anim::AskedPlace<'w, 's>,
    scene: crate::scene_draw::SceneShown<'w, 's>,
}

impl MoverDraw<'_, '_> {
    /// Every prop on a mover, and whether the frame draws it: none without a world camera.
    fn each(&self) -> impl Iterator<Item = (Entity, bool)> + '_ {
        let cam = self.cam.single().ok();
        let windows = cam.map(|(at, _, projection)| {
            crate::exterior_cull::ExteriorGate::build(&self.windows, Some((at, projection)))
        });
        self.movers.iter().map(move |(entity, mover)| {
            let drawn = cam
                .zip(windows.as_ref())
                .zip(self.placed.of(entity))
                .is_some_and(|(((at, frustum, _), gate), root)| {
                    let fade = mover.sphere(&root);
                    let sphere = bevy::camera::primitives::Sphere {
                        center: fade.center.into(),
                        radius: fade.radius,
                    };
                    fade.in_draw_set(
                        at.translation(),
                        Vec3::from(at.forward()),
                        self.view.farclip,
                        frustum.intersects_sphere(&sphere, false),
                        gate.admits_sphere(fade.center, fade.radius),
                    ) && self.scene.drawn(entity)
                });
            (entity, drawn)
        })
    }
}

/// The animate gate: a doodad linked by this frame's culls animates, one unlinked stops, and a
/// resume seeks the player to the arm's shared-clock phase. Runs after the cull half and before
/// [`AnimationSystems`], so the edge lands the same frame. Only the doodads the culls visited or
/// stopped are walked ([`crate::scene_doodads::SceneDoodads::judged`]), as `0x799980`, `0x7998a0`
/// and `0x799b70` reach only the kept chunks' and groups' own, and the props riding a mover.
fn gate_doodad_anim(
    time: Res<Time>,
    doodads: Res<crate::scene_doodads::SceneDoodads>,
    movers: MoverDraw,
    mut hosts: Query<GatedHost>,
    // The lazy-rig lane's wake half: a drawn host without a slot promotes here.
    mut palettes: ResMut<crate::rig_palette::RigPalettes>,
    ibps: Res<Assets<SkinnedMeshInverseBindposes>>,
    mut twin_parts: lazy::TwinParts,
    mut commands: Commands,
    mut logged: Local<bool>,
) {
    let now = time.elapsed_secs();
    let (mut walked, mut started, mut stopped) = (0usize, 0usize, 0usize);
    // A mover's prop animates with its draw set, a map doodad with its link.
    let placed = doodads.judged().map(|entity| (entity, None));
    let riding = movers.each().map(|(entity, drawn)| (entity, Some(drawn)));
    for (entity, riding) in placed.chain(riding) {
        let Ok((mut host, lazy, pose, has_rig, player, drive, parked)) = hosts.get_mut(entity)
        else {
            continue; // despawned since the cull
        };
        walked += 1;
        let (drawn, animating) = match riding {
            Some(drawn) => (drawn, drawn),
            None => (host.kept, host.linked),
        };
        // The lazy-rig promote, retried every frame the host stays drawn so a full table is only
        // a delay. It waits for a second drawn frame (`host.drawn`), a one-frame settle after spawn.
        if drawn && !has_rig && host.drawn {
            if let Some(lazy) = lazy {
                lazy::promote_lazy_rig(
                    &mut commands,
                    &mut palettes,
                    &ibps,
                    &movers.placed,
                    entity,
                    lazy,
                    pose,
                    &mut twin_parts,
                );
            }
        }
        if host.drawn != drawn {
            host.drawn = drawn;
            if !drawn {
                host.parked_at = now; // the reaper's age key
            }
        }
        // An unlinked host born out of view still parks: its global sequences would otherwise
        // tick and re-pose it every frame (~2,300 at Dalaran).
        if animating == host.active && (animating || parked) {
            continue;
        }
        let was = host.active;
        host.active = animating;
        // An edge stops or restarts the player on the armed clip alone: a blend in flight ends.
        host.fade_out = None;
        // `AnimParked` holds the pose evaluation, compose and finalize; these commands apply
        // before `AnimationSystems`, so a resume's re-arm evaluates the frame the marker drops.
        if animating {
            commands.entity(entity).remove::<AnimParked>();
            if !was {
                started += 1;
            }
        } else {
            host.parked_at = now; // the reaper's age key
            commands.entity(entity).insert(AnimParked);
            if was {
                stopped += 1;
            }
        }
        if let Some(mut p) = player {
            if animating {
                if let Some((node, duration)) = host.clip {
                    // One sequence plays (`0x832ab0`): a host's first arm drops the loader's seed.
                    p.stop_all();
                    let anim = p.start(node);
                    anim.repeat();
                    if duration > 0.0 {
                        // Phase from the current arm, not from spawn: the variation re-arms.
                        anim.seek_to((now - host.armed_at).rem_euclid(duration));
                    }
                }
            } else {
                // Stop, not pause: `animate_targets` still applies a paused animation each frame.
                p.stop_all();
            }
        }
        if let Some(mut d) = drive {
            // No re-seek: the drive's cursor, sceneNow − attach, is a pure function of the clock.
            d.set_paused(!animating);
        }
    }
    // One log line per session, the first frame any host is walked.
    if !*logged && walked > 0 {
        *logged = true;
        info!("doodad anim: first host armed");
    }
    trace!("doodad anim gate: {walked} hosts walked, {started} started, {stopped} stopped");
}

/// Adds the gate alone to a dependent crate's minimal app, in `PostUpdate` inside
/// [`DoodadGateSet`] and ahead of Bevy's animation advance.
#[cfg(feature = "test-support")]
pub fn add_doodad_gate(app: &mut App) {
    app.init_resource::<crate::scene_doodads::SceneDoodads>();
    app.add_systems(
        PostUpdate,
        gate_doodad_anim
            .in_set(DoodadGateSet)
            .before(AnimationSystems),
    );
}

pub struct DoodadAnimPlugin;

impl Plugin for DoodadAnimPlugin {
    fn build(&self, app: &mut App) {
        // The animate's batch-alpha lane follows the advance and the key handlers
        // (`0x81c9c0` at `0x79ac08`, `0x821a20` at `0x79ac13`).
        app.configure_sets(
            PostUpdate,
            crate::schedule::ModelAlphaSet
                .in_set(crate::schedule::WorldWork::Scene)
                .after(bevy::app::AnimationSystems),
        );
        app.init_resource::<UvAnimMaterials>();
        app.init_resource::<crate::scene_doodads::SceneDoodads>();
        app.init_resource::<TintAnimMaterials>();
        // The one `rand()` stream: the reference seeds it once per process before `WinMain`
        // (`srand(GetTickCount())`); a capture leaves it unseeded.
        app.init_resource::<benilla_assets::AnimRng>();
        let deterministic = crate::dev_state::deterministic_run();
        app.world_mut()
            .resource_mut::<benilla_assets::AnimRng>()
            .seed_for_session(deterministic);
        // The re-roll runs before the gate, or a host re-appearing as its window expires
        // resumes the old variation for a frame.
        app.add_systems(
            PostUpdate,
            (
                // Only a new or changed ship-state request has work: skip every other frame.
                apply_host_sequence.run_if(any_match_filter::<Changed<HostSequence>>),
                reroll_doodad_variation,
                gate_doodad_anim,
            )
                .chain()
                // The culls set or stop a model animating (`0x823f10` at `0x799aab`/`0x798926`/
                // `0x799c2f`) in the scene render, and the gate applies that verdict ahead of the
                // time advance (`0x81c9c0` at `0x79ac08`), on the camera's projection (`0x5fe880`
                // at `0x4fa812`).
                .in_set(crate::schedule::WorldWork::Scene)
                .after(bevy::camera::CameraUpdateSystems)
                .before(AnimationSystems)
                .in_set(DoodadGateSet),
        );
        app.add_systems(
            Update,
            // A pool's upkeep, no 12340 counterpart: a reaped part's mesh and rig bits settle ahead
            // of the fades, the shade and the visibility that write the same tag.
            lazy::reap_parked_rigs
                .in_set(crate::schedule::WorldWork::Update)
                .before(crate::model_fade::arm_appear_fade)
                .before(crate::entity_shade::detect_shade_reclaims),
        );
        // Animated lights, sampled ahead of the light pack and the fog (PostUpdate) that read them.
        app.add_systems(
            Update,
            sample_light_anims.in_set(crate::schedule::WorldWork::Update),
        );
        // The scene render's animate (`0x821a20` at `0x79ac13`): the batch's colour-alpha and
        // weight tracks are sampled on the sequence and seek this frame's advance and key
        // handlers left, then the fades, the unit and aura writers and the visibility authority
        // compose and cull on that value.
        app.add_systems(
            PostUpdate,
            sample_mat_anim
                .in_set(crate::schedule::ModelAlphaSet)
                .before(crate::model_fade::apply_render_fade)
                .before(crate::model_render::ModelVisSet),
        );
        // The material tick, in the scene render's animate, on the material each part's alpha
        // writers left it and the visibility its draw gate reads.
        app.add_systems(
            PostUpdate,
            tick_anim_materials
                // After the time advance's keys (`0x81c9c0` at `0x79ac08`), as the animate follows it.
                .in_set(crate::schedule::WorldWork::Render)
                // Ahead of the straddle twins, which copy the material the tick leaves.
                .before(crate::straddle::sync_straddle_twins),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_assets::{GlobalBone, GlobalSeqChannel};

    /// The gate over every host, each with the verdict the test wrote on it.
    fn add_gate(app: &mut App) {
        app.init_resource::<crate::scene_doodads::SceneDoodads>()
            .add_systems(Update, (visit_every_host, gate_doodad_anim).chain());
    }

    /// Stands in for the scene's culls, which visit every host.
    pub(super) fn visit_every_host(
        hosts: Query<Entity, (With<DoodadAnimHost>, Without<MoverGate>)>,
        mut doodads: ResMut<crate::scene_doodads::SceneDoodads>,
    ) {
        doodads.stand_in(hosts);
    }

    fn clip(anim_id: u16) -> AnimClip {
        AnimClip {
            anim_id,
            seq_index: 0,
            node: AnimationNodeIndex::new(1),
            looping: true,
            duration: 2.0,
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
        }
    }

    fn anims(clips: Vec<AnimClip>, first_seq: Option<usize>, gseq: bool) -> ModelAnimations {
        ModelAnimations {
            graph: Handle::default(),
            clips,
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            hand_close: [None, None],
            global_bones: if gseq {
                vec![GlobalBone {
                    bone: 1,
                    translation: None,
                    rotation: None,
                    scale: Some(GlobalSeqChannel {
                        period: 1.167,
                        keys: vec![(0.0, Vec3::ONE), (0.5, Vec3::splat(1.2))],
                    }),
                }]
            } else {
                Vec::new()
            },
            first_seq,
            pose: Default::default(),
        }
    }

    /// One batch's per-sequence alpha, as the bake emits it: slot 0 hidden, slot 1 visible.
    fn two_seq_alpha() -> std::sync::Arc<benilla_formats::AlphaAnim> {
        let hidden = benilla_formats::ScalarAnim {
            period: 0.0,
            step: true,
            wrap: true, // period 0: a constant has no clock
            gseq: false,
            keys: vec![(0.0, 0.0)],
        };
        std::sync::Arc::new(
            benilla_formats::AlphaAnim::new(vec![
                benilla_formats::AlphaSeq {
                    color: None,
                    weight: Some(hidden),
                },
                benilla_formats::AlphaSeq::default(),
            ])
            .expect("a hiding sequence is worth carrying"),
        )
    }

    fn seq_clip(anim_id: u16, seq_index: usize, node: usize) -> AnimClip {
        AnimClip {
            seq_index,
            node: AnimationNodeIndex::new(node),
            ..clip(anim_id)
        }
    }

    #[test]
    fn hosted_mat_anim_follows_the_host_sequence() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_systems(Update, sample_mat_anim);

        // Two clips: graph node 1 is file sequence 0 (which hides the batch), node 2 is slot 1.
        let anims = anims(vec![seq_clip(0, 0, 1), seq_clip(1, 1, 2)], Some(0), false);
        let mut player = AnimationPlayer::default();
        player.play(AnimationNodeIndex::new(1)).repeat();
        let host = app.world_mut().spawn((player, anims)).id();
        let part = app
            .world_mut()
            .spawn(MatAnim::following(two_seq_alpha(), host))
            .id();

        app.update();
        assert_eq!(
            app.world().entity(part).get::<MatAnim>().unwrap().current,
            0.0,
            "playing sequence 0 ⇒ the batch is culled"
        );

        let world = app.world_mut();
        let mut entity = world.entity_mut(host);
        {
            let mut p = entity.get_mut::<AnimationPlayer>().unwrap();
            p.stop_all();
            p.play(AnimationNodeIndex::new(2)).repeat();
        }
        app.update();
        assert_eq!(
            app.world().entity(part).get::<MatAnim>().unwrap().current,
            1.0,
            "playing sequence 1 ⇒ the batch draws"
        );
    }

    /// A constant sample leaves the instance unmarked: the Visibility authority re-walks every
    /// marked batch, and a city holds thousands of animated materials.
    #[test]
    fn a_constant_mat_anim_is_written_once() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_systems(Update, sample_mat_anim);
        let part = app
            .world_mut()
            .spawn(MatAnim::new(two_seq_alpha(), 0.0, false))
            .id();
        app.update();
        let stamped = app
            .world()
            .entity(part)
            .get_ref::<MatAnim>()
            .unwrap()
            .last_changed();
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(
            app.world()
                .entity(part)
                .get_ref::<MatAnim>()
                .unwrap()
                .last_changed(),
            stamped,
            "a constant sample re-marked the instance"
        );
    }

    /// With no player yet, slot 0 at t = 0, so the batch does not flash visible for a frame.
    #[test]
    fn hosted_mat_anim_without_a_player_reads_the_first_sequence() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_systems(Update, sample_mat_anim);
        let host = app.world_mut().spawn(Transform::default()).id();
        let part = app
            .world_mut()
            .spawn(MatAnim::following(two_seq_alpha(), host))
            .id();
        app.update();
        assert_eq!(
            app.world().entity(part).get::<MatAnim>().unwrap().current,
            0.0
        );
    }

    /// A placed doodad on an armed host reads the variation the re-roll plays, not slot 0, and
    /// stays the visibility authority's to compose.
    #[test]
    fn a_placed_doodad_mat_anim_follows_its_armed_variation() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_systems(Update, sample_mat_anim);
        let anims = anims(vec![seq_clip(0, 0, 1), seq_clip(0, 1, 2)], Some(0), false);
        let mut player = AnimationPlayer::default();
        player.play(AnimationNodeIndex::new(2)).repeat();
        let host = app.world_mut().spawn((player, anims)).id();
        let part = app
            .world_mut()
            .spawn(MatAnim::new(two_seq_alpha(), 0.0, false).on_doodad_host(Some(host)))
            .id();
        app.update();
        let m = app.world().entity(part).get::<MatAnim>().unwrap();
        assert_eq!(m.current, 1.0, "variation slot 1 draws, where slot 0 hides");
        assert!(!m.composes_unit_tag(), "a doodad is never the unit lane's");
        let pinned = MatAnim::new(two_seq_alpha(), 0.0, false).on_doodad_host(None);
        assert_eq!(pinned.current, 0.0, "no armed host: slot 0, as before");
        assert!(!pinned.composes_unit_tag());
    }

    /// The New Agamand loop: an armed variation hides every batch, the host parks and stops its
    /// player, and a sampler reading the stopped player fell back to slot 0, where the bolt draws,
    /// which un-parked the host for a strike. The doodad lane reads the arm, parked or not.
    #[test]
    fn a_parked_doodad_mat_anim_keeps_its_armed_hidden_variation() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_systems(Update, sample_mat_anim);
        let hidden = benilla_formats::ScalarAnim {
            period: 0.0,
            step: true,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, 0.0)],
        };
        // Slot 0 draws (the strike), slot 1 hides (a quiet variation).
        let alpha = std::sync::Arc::new(
            benilla_formats::AlphaAnim::new(vec![
                benilla_formats::AlphaSeq::default(),
                benilla_formats::AlphaSeq {
                    color: Some(hidden),
                    weight: None,
                },
            ])
            .unwrap(),
        );
        let host = app
            .world_mut()
            .spawn((
                DoodadAnimHost {
                    meshes: Vec::new(),
                    fade: crate::particles::EmitterFade::sphere(1.0, Vec3::ZERO),
                    clip: Some((AnimationNodeIndex::new(2), 1.0)),
                    armed_at: 0.0,
                    window_hi: f32::INFINITY,
                    anim_id: Some(0),
                    kept: true,
                    linked: false,
                    active: false,
                    drawn: false,
                    parked_at: 0.0,
                    fade_out: None,
                },
                anims(vec![seq_clip(0, 0, 1), seq_clip(0, 1, 2)], Some(0), false),
                // Parked: the gate stopped it, so nothing plays.
                AnimationPlayer::default(),
            ))
            .id();
        let part = app
            .world_mut()
            .spawn(MatAnim::new(alpha, 0.0, false).on_doodad_host(Some(host)))
            .id();
        for _ in 0..3 {
            app.update();
            assert_eq!(
                app.world().entity(part).get::<MatAnim>().unwrap().current,
                0.0,
                "the armed quiet variation holds while parked, not slot 0's strike"
            );
        }
    }

    #[test]
    fn pinned_mat_anim_reads_its_own_slot() {
        let a = two_seq_alpha();
        let doodad = MatAnim::new(a.clone(), 0.0, false);
        assert_eq!(doodad.current, 0.0, "slot 0 — the one-time load arm");
        assert!(!doodad.composes_unit_tag());
        let effect = MatAnim::driving_tag(a, 0.0, Some(1));
        assert_eq!(effect.current, 1.0, "the sequence the fx rig armed");
        assert!(effect.drives_tag);
        assert!(!effect.composes_unit_tag());
    }

    fn skeleton(joints: usize) -> ModelSkeleton {
        ModelSkeleton {
            joints: (0..joints)
                .map(|_| benilla_assets::ModelJoint {
                    parent: -1,
                    local_translation: Vec3::ZERO,
                    billboard: None,
                    parent_arm: None,
                })
                .collect(),
            spine_bone: None,
            head_bone: None,
            wheel_bones: [None; 8],
        }
    }

    #[test]
    fn classify_picks_the_measured_tiers() {
        // No ModelAnimations at all (a barrel): static.
        assert!(matches!(
            classify(&skeleton(3), None),
            DoodadAnimTier::Static
        ));
        // Boneless model: static even with parsed animations.
        let a = anims(vec![clip(0)], Some(0), true);
        assert!(matches!(
            classify(&skeleton(0), Some(&a)),
            DoodadAnimTier::Static
        ));
        // A motionless first sequence, no gseq (a posed tree): static.
        let a = anims(vec![clip(0)], None, false);
        assert!(matches!(
            classify(&skeleton(3), Some(&a)),
            DoodadAnimTier::Static
        ));
        // Gseq only (a candelabra glow pulse): the player-less tier.
        let a = anims(Vec::new(), None, true);
        assert!(matches!(
            classify(&skeleton(3), Some(&a)),
            DoodadAnimTier::GlobalSeqOnly
        ));
        // A moving first sequence (a flag / the torch flame bone): loop its clip.
        let a = anims(vec![clip(0)], Some(0), true);
        assert!(matches!(
            classify(&skeleton(3), Some(&a)),
            DoodadAnimTier::FirstSeq(c) if c.anim_id == 0
        ));
        // A clock-only model (clips but no `first_seq`: its animation lives in emitter tracks)
        // stays Static; the entity lane arms its clock off `idle_clip`.
        let a = anims(vec![clip(0)], None, false);
        assert!(matches!(
            classify(&skeleton(3), Some(&a)),
            DoodadAnimTier::Static
        ));
        // ...and one that also pulses on a global sequence takes the player-less tier, not a rig.
        let a = anims(vec![clip(0)], None, true);
        assert!(matches!(
            classify(&skeleton(3), Some(&a)),
            DoodadAnimTier::GlobalSeqOnly
        ));
    }

    /// `ND_WinterOrc_Wall_GateFX.m2`'s shape: Stand rests, so the idle gate stays static, while
    /// Custom0 moves the pieces.
    #[test]
    fn a_building_chain_that_poses_bones_needs_the_rig_though_stand_rests() {
        let mut stand = clip(0);
        stand.poses_bones = false;
        let a = anims(vec![stand.clone(), clip(153)], None, false);
        assert!(matches!(
            classify(&skeleton(3), Some(&a)),
            DoodadAnimTier::Static
        ));
        assert!(chain_poses(&skeleton(3), Some(&a)));
        // No joints to skin, or no clip that poses one: nothing to rig.
        assert!(!chain_poses(&skeleton(0), Some(&a)));
        assert!(!chain_poses(
            &skeleton(3),
            Some(&anims(vec![stand], None, false))
        ));
        assert!(!chain_poses(&skeleton(3), None));
    }

    /// `BlastedLandsLightningbolt01.M2`'s chain: two variations of animation id 0, weights 31129
    /// and 1638, so slot 1, where its emitters key the whole burst, carries 5.0 %.
    fn lightning_anims() -> ModelAnimations {
        let mut a = anims(vec![seq_clip(0, 0, 1), seq_clip(0, 1, 2)], Some(0), false);
        a.clips[0].frequency = 31129;
        a.clips[0].duration = 1.333;
        a.clips[1].frequency = 1638;
        a.clips[1].duration = 1.300;
        a
    }

    fn reroll_app() -> App {
        // No `TimePlugin`: its real clock would clobber the manual advances that step windows.
        let mut app = App::new();
        app.init_resource::<Time>();
        app.init_resource::<benilla_assets::AnimRng>();
        app.add_systems(Update, reroll_doodad_variation);
        app
    }

    fn lightning_host(app: &mut App) -> Entity {
        app.world_mut()
            .spawn((
                DoodadAnimHost {
                    meshes: Vec::new(),
                    fade: crate::particles::EmitterFade::sphere(1.0, Vec3::ZERO),
                    clip: None,
                    armed_at: 0.0,
                    window_hi: f32::NEG_INFINITY,
                    anim_id: Some(0),
                    kept: true,
                    linked: false,
                    active: true,
                    drawn: true,
                    parked_at: 0.0,
                    fade_out: None,
                },
                lightning_anims(),
                AnimationPlayer::default(),
            ))
            .id()
    }

    /// A ship's state change blends out of the old clip over the new sequence's `blendTime`, its
    /// weight falling as smoothstep of the time left, and stops it at the end.
    #[test]
    fn a_changed_request_blends_out_of_the_old_clip() {
        let mut app = App::new();
        app.init_resource::<Time>();
        app.init_resource::<benilla_assets::AnimRng>();
        app.add_systems(
            Update,
            (apply_host_sequence, reroll_doodad_variation).chain(),
        );
        // The sails' pair: Stand (node 1) and ShipStart (node 2), both 40 s with a 0.5 s blend.
        let mut a = anims(vec![seq_clip(0, 0, 1), seq_clip(162, 1, 2)], None, true);
        for c in &mut a.clips {
            c.duration = 40.0;
            c.blend_time = 0.5;
        }
        let host = app
            .world_mut()
            .spawn((
                DoodadAnimHost {
                    meshes: Vec::new(),
                    fade: crate::particles::EmitterFade::sphere(1.0, Vec3::ZERO),
                    clip: None,
                    armed_at: 0.0,
                    window_hi: f32::NEG_INFINITY,
                    anim_id: None,
                    kept: true,
                    linked: false,
                    active: true,
                    drawn: true,
                    parked_at: 0.0,
                    fade_out: None,
                },
                a,
                AnimationPlayer::default(),
                HostSequence(0),
            ))
            .id();
        app.update();
        let (stand, start) = (AnimationNodeIndex::new(1), AnimationNodeIndex::new(2));
        let weights = |app: &App| {
            let p = app.world().entity(host).get::<AnimationPlayer>().unwrap();
            let w = |n| p.animation(n).map(|a| a.weight());
            (w(stand), w(start))
        };
        // The first arm has nothing to blend out of.
        assert_eq!(weights(&app), (Some(1.0), None));

        let step = |app: &mut App, ms| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(ms));
        };
        step(&mut app, 100);
        app.world_mut().entity_mut(host).insert(HostSequence(162));
        app.update();
        assert_eq!(
            weights(&app),
            (Some(1.0), Some(0.0)),
            "the blend starts on Stand"
        );

        step(&mut app, 250);
        app.update();
        let (out, inn) = weights(&app);
        assert!(
            (out.unwrap() - 0.5).abs() < 1e-4,
            "smoothstep(0.5): {out:?}"
        );
        assert!((inn.unwrap() - 0.5).abs() < 1e-4, "{inn:?}");

        step(&mut app, 300);
        app.update();
        assert_eq!(
            weights(&app),
            (None, Some(1.0)),
            "Stand stopped at the blend's end"
        );
        let h = app.world().entity(host).get::<DoodadAnimHost>().unwrap();
        assert!(h.fade_out.is_none());
    }

    /// A ship's state change re-arms its prop at once on the requested id, mid-window, and a
    /// repeat of the same request leaves the running clip alone.
    #[test]
    fn a_host_sequence_request_rearms_the_prop_on_that_id() {
        let mut app = App::new();
        app.init_resource::<Time>();
        app.init_resource::<benilla_assets::AnimRng>();
        app.add_systems(
            Update,
            (apply_host_sequence, reroll_doodad_variation).chain(),
        );
        // Stand (slot 0, node 1) and ShipMoving (slot 1, node 2), the paddle wheel's pair.
        let mut a = anims(vec![seq_clip(0, 0, 1), seq_clip(163, 1, 2)], None, true);
        a.clips[0].duration = 0.333;
        a.clips[1].duration = 13.333;
        let host = app
            .world_mut()
            .spawn((
                DoodadAnimHost {
                    meshes: Vec::new(),
                    fade: crate::particles::EmitterFade::sphere(1.0, Vec3::ZERO),
                    clip: None,
                    armed_at: 0.0,
                    // A gseq-only host: never armed until a sequence is asked for.
                    window_hi: f32::NEG_INFINITY,
                    anim_id: None,
                    kept: true,
                    linked: false,
                    active: true,
                    drawn: true,
                    parked_at: 0.0,
                    fade_out: None,
                },
                a,
                AnimationPlayer::default(),
                HostSequence(0),
            ))
            .id();
        app.update();
        let armed = |app: &App| {
            let h = app.world().entity(host).get::<DoodadAnimHost>().unwrap();
            (h.anim_id, h.clip.map(|(n, _)| n), h.window_hi)
        };
        assert_eq!(armed(&app).0, Some(0));
        assert_eq!(
            armed(&app).1,
            Some(AnimationNodeIndex::new(1)),
            "Stand armed"
        );

        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(100));
        app.world_mut().entity_mut(host).insert(HostSequence(163));
        app.update();
        let (id, node, window) = armed(&app);
        assert_eq!(id, Some(163));
        assert_eq!(
            node,
            Some(AnimationNodeIndex::new(2)),
            "ShipMoving armed mid-window"
        );
        let player = app.world().entity(host).get::<AnimationPlayer>().unwrap();
        assert!(player.is_playing_animation(AnimationNodeIndex::new(2)));

        // The same request again, a second later: the 13 s loop keeps its window.
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(1000));
        app.world_mut().entity_mut(host).insert(HostSequence(163));
        app.update();
        assert_eq!(
            armed(&app).2,
            window,
            "a repeat request does not restart the clip"
        );
    }

    #[test]
    fn a_placed_doodad_rerolls_its_variation_every_play_window() {
        let mut app = reroll_app();
        let host = lightning_host(&mut app);

        // Frame 1: born with an expired window, the holder's `variationIdx = -1` arm lands at once.
        app.update();
        let armed = |app: &App| {
            app.world()
                .entity(host)
                .get::<DoodadAnimHost>()
                .unwrap()
                .clip
        };
        assert!(armed(&app).is_some(), "the first frame arms");

        let mut seen = std::collections::HashMap::new();
        for _ in 0..400 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(1400));
            app.update();
            let h = app.world().entity(host).get::<DoodadAnimHost>().unwrap();
            let (node, duration) = h.clip.expect("a window always leaves something armed");
            // R = 1 for `replay = (0, 0)`, so the window is exactly the armed clip's own length.
            assert!(
                (h.window_hi - h.armed_at - duration).abs() < 1e-3,
                "window {} != clip duration {duration}",
                h.window_hi - h.armed_at
            );
            *seen.entry(node).or_insert(0u32) += 1;
        }

        let slot0 = seen.get(&AnimationNodeIndex::new(1)).copied().unwrap_or(0);
        let slot1 = seen.get(&AnimationNodeIndex::new(2)).copied().unwrap_or(0);
        assert_eq!(slot0 + slot1, 400, "every window arms one of the two");
        assert!(
            slot1 > 0,
            "the 5 % strike variation never came up in 400 windows — the bolt is stuck again"
        );
        assert!(slot0 > 0, "the 95 % silent variation never came up");
        // A sanity band, not a distribution test: this seed lands on 10 (~2.3σ low). Over 200 000
        // draws at two per window the rate is 4.9665 % against the authored 4.9988 %.
        assert!(
            (2..=60).contains(&slot1),
            "slot 1 came up {slot1}/400 — far enough off its authored 5 % to suspect the roll"
        );
    }

    /// Global sequences loop with no arming, so the gseq-only tier opens no window.
    #[test]
    fn a_gseq_only_host_never_rerolls() {
        let mut app = reroll_app();
        let host = app
            .world_mut()
            .spawn((
                DoodadAnimHost {
                    meshes: Vec::new(),
                    fade: crate::particles::EmitterFade::sphere(1.0, Vec3::ZERO),
                    clip: None,
                    armed_at: 0.0,
                    window_hi: f32::NEG_INFINITY,
                    anim_id: None,
                    kept: true,
                    linked: false,
                    active: true,
                    drawn: true,
                    parked_at: 0.0,
                    fade_out: None,
                },
                anims(Vec::new(), None, true),
                AnimationPlayer::default(),
            ))
            .id();
        for _ in 0..8 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(1400));
            app.update();
        }
        let h = app.world().entity(host).get::<DoodadAnimHost>().unwrap();
        assert!(h.clip.is_none(), "nothing was ever armed");
        assert_eq!(h.window_hi, f32::NEG_INFINITY, "no window was ever opened");
    }

    /// The deviation on [`reroll_doodad_variation`]: a host not animating cycles, its player
    /// untouched.
    #[test]
    fn a_parked_host_keeps_cycling() {
        let mut app = reroll_app();
        let host = lightning_host(&mut app);
        app.world_mut()
            .entity_mut(host)
            .get_mut::<DoodadAnimHost>()
            .unwrap()
            .active = false;

        app.update();
        let first = app
            .world()
            .entity(host)
            .get::<DoodadAnimHost>()
            .unwrap()
            .window_hi;
        for _ in 0..3 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(1400));
            app.update();
        }
        let h = app.world().entity(host).get::<DoodadAnimHost>().unwrap();
        assert!(
            h.window_hi > first,
            "an undrawn host still opened new windows"
        );
        assert!(
            h.clip.is_some(),
            "and still has something for the resume to arm"
        );
        assert_eq!(
            app.world()
                .entity(host)
                .get::<AnimationPlayer>()
                .unwrap()
                .playing_animations()
                .count(),
            0,
            "but its stopped player was left alone"
        );
    }

    /// The gate's animate edge is the culls' list membership: a hidden host the list links keeps
    /// playing, an unlinked one stops and parks, and a re-link resumes on the shared clock.
    #[test]
    fn the_gate_animates_on_the_lists_link_edge_whatever_the_visibility() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        // The gate's params must resolve, though this meshed host never reads these.
        app.init_resource::<crate::view::ViewDistance>();
        app.init_resource::<crate::wmo_portal::ExteriorWindows>();
        app.init_resource::<crate::wmo_portal::CameraInteriorClaim>();
        app.init_resource::<crate::rig_palette::RigPalettes>();
        app.init_asset::<SkinnedMeshInverseBindposes>();
        add_gate(&mut app);

        let mesh = app.world_mut().spawn(Visibility::Hidden).id();
        let node = AnimationNodeIndex::new(1);
        let mut player = AnimationPlayer::default();
        player.play(node).repeat();
        let drive = GlobalSeqDrive::new_rig(&anims(Vec::new(), None, true).global_bones, 2)
            .expect("one gseq bone maps");
        let host = app
            .world_mut()
            .spawn((
                DoodadAnimHost {
                    meshes: vec![mesh],
                    fade: crate::particles::EmitterFade::sphere(1.0, Vec3::ZERO),
                    clip: Some((node, 2.0)),
                    armed_at: 0.0,
                    // Far future: no window may expire and change the armed clip mid-test.
                    window_hi: f32::INFINITY,
                    anim_id: Some(0),
                    kept: true,
                    linked: true,
                    active: false,
                    drawn: false,
                    parked_at: 0.0,
                    fade_out: None,
                },
                player,
                drive,
            ))
            .id();

        app.update();
        let playing = |app: &App, e: Entity| {
            app.world()
                .entity(e)
                .get::<AnimationPlayer>()
                .unwrap()
                .playing_animations()
                .count()
        };
        let active = |app: &App, e: Entity| {
            app.world()
                .entity(e)
                .get::<DoodadAnimHost>()
                .unwrap()
                .active
        };
        assert_eq!(
            playing(&app, host),
            1,
            "linked ⇒ playing, whatever the visibility"
        );
        assert!(active(&app, host), "linked ⇒ animating");

        app.world_mut()
            .entity_mut(host)
            .get_mut::<DoodadAnimHost>()
            .unwrap()
            .linked = false;
        app.update();
        assert_eq!(playing(&app, host), 0, "unlinked ⇒ stopped");
        assert!(!active(&app, host), "unlinked ⇒ not animating");
        assert!(
            app.world().entity(host).contains::<AnimParked>(),
            "unlinked ⇒ parked"
        );

        app.world_mut()
            .entity_mut(host)
            .get_mut::<DoodadAnimHost>()
            .unwrap()
            .linked = true;
        app.update();
        assert_eq!(playing(&app, host), 1, "re-linked ⇒ re-armed");
        assert!(active(&app, host), "re-linked ⇒ animating");
        assert!(
            !app.world().entity(host).contains::<AnimParked>(),
            "re-linked ⇒ unparked"
        );
        let world = app.world();
        let p = world.entity(host).get::<AnimationPlayer>().unwrap();
        let active = p.animation(node).expect("the first-seq node is active");
        assert!(
            active.seek_time() >= 0.0 && active.seek_time() < 2.0,
            "seek lands inside the loop: {}",
            active.seek_time()
        );
    }

    /// The gate's draw verdict is the culls' own (`0x79a790`): a host in full view the occlusion
    /// buffer or its chunk's or group's cull left out is not drawn and claims no rig slot, one they
    /// kept is drawn and rigs, and a resident one they neither visited nor stopped is not walked.
    #[test]
    fn a_host_is_drawn_by_its_cull_and_an_unvisited_one_is_not_walked() {
        use crate::scene_doodads::SceneDoodads;
        let mut app = gate_app();
        app.init_resource::<SceneDoodads>()
            .add_systems(Update, gate_doodad_anim);
        world_camera(&mut app);
        let center = Vec3::new(0.0, 0.0, -20.0);
        let mut host = |kept: bool| {
            app.world_mut()
                .spawn((
                    DoodadAnimHost {
                        meshes: Vec::new(),
                        fade: crate::particles::EmitterFade::sphere(2.0, center),
                        clip: Some((AnimationNodeIndex::new(1), 2.0)),
                        armed_at: 0.0,
                        window_hi: f32::INFINITY,
                        anim_id: Some(0),
                        kept,
                        linked: true,
                        active: false,
                        drawn: false,
                        parked_at: 0.0,
                        fade_out: None,
                    },
                    LazyRig {
                        bones: 1,
                        ibp: Handle::default(),
                        parts: Vec::new(),
                    },
                ))
                .id()
        };
        let (kept, occluded, unvisited) = (host(true), host(false), host(true));
        app.world_mut()
            .resource_mut::<SceneDoodads>()
            .stand_in([kept, occluded]);
        for _ in 0..3 {
            app.update();
        }
        let state = |e: Entity| {
            let e = app.world().entity(e);
            let host = e.get::<DoodadAnimHost>().unwrap();
            let rigged = e.contains::<crate::rig_palette::RigSkin>();
            (host.drawn, host.active, rigged)
        };
        assert_eq!(state(kept), (true, true, true));
        assert_eq!(state(occluded), (false, true, false), "linked, not drawn");
        assert_eq!(state(unvisited), (false, false, false), "not walked");
    }

    /// A host in view on its first frame plays the sequence its first arm rolled alone, not blended
    /// with the loader's seed, which plays from birth.
    #[test]
    fn a_first_arm_replaces_the_loaders_seed() {
        let mut app = gate_app();
        add_gate(&mut app);
        world_camera(&mut app);
        let (seed, armed) = (AnimationNodeIndex::new(1), AnimationNodeIndex::new(2));
        let mut player = AnimationPlayer::default();
        player.play(seed).repeat();
        let host = DoodadAnimHost {
            meshes: Vec::new(),
            fade: crate::particles::EmitterFade::sphere(2.0, Vec3::new(0.0, 0.0, -20.0)),
            clip: Some((armed, 2.0)),
            armed_at: 0.0,
            window_hi: f32::INFINITY,
            anim_id: Some(153),
            linked: true,
            kept: true,
            active: false,
            drawn: false,
            parked_at: 0.0,
            fade_out: None,
        };
        let host = app.world_mut().spawn((host, player)).id();
        app.update();
        let player = app.world().get::<AnimationPlayer>(host).unwrap();
        let playing: Vec<_> = player.playing_animations().map(|(&n, _)| n).collect();
        assert_eq!(playing, [armed]);
    }

    /// The gate's resources, with no system.
    fn gate_app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_resource::<crate::view::ViewDistance>();
        app.init_resource::<crate::wmo_portal::ExteriorWindows>();
        app.init_resource::<crate::rig_palette::RigPalettes>();
        app.init_asset::<SkinnedMeshInverseBindposes>();
        app
    }

    /// The world camera at the origin, looking down -Z.
    fn world_camera(app: &mut App) {
        let seat = Transform::default().looking_at(Vec3::NEG_Z, Vec3::Y);
        let projection = bevy::camera::Projection::from(bevy::camera::PerspectiveProjection {
            far: 5000.0,
            ..default()
        });
        let frustum = bevy::camera::primitives::Frustum::from_clip_from_world(
            &(projection.get_clip_from_view() * GlobalTransform::from(seat).affine().inverse()),
        );
        app.world_mut().spawn((
            crate::view::WorldCamera,
            GlobalTransform::from(seat),
            seat,
            frustum,
            projection,
        ));
    }

    /// A host's animation edge follows the culls' link and its draw state their kept verdict: one
    /// set animating by the 10 yd rule alone (`0x799aab`) animates undrawn, and one born unlinked
    /// still parks.
    #[test]
    fn a_host_animates_by_its_link_and_draws_by_its_cull() {
        let mut app = gate_app();
        add_gate(&mut app);
        world_camera(&mut app);
        let mut host = |kept: bool, active: bool, linked: bool| {
            let mesh = app.world_mut().spawn(Visibility::Inherited).id();
            app.world_mut()
                .spawn(DoodadAnimHost {
                    meshes: vec![mesh],
                    fade: crate::particles::EmitterFade::sphere(2.0, Vec3::new(0.0, 0.0, 30.0)),
                    clip: Some((AnimationNodeIndex::new(1), 2.0)),
                    armed_at: 0.0,
                    window_hi: f32::INFINITY,
                    anim_id: Some(0),
                    linked,
                    kept,
                    active,
                    drawn: false,
                    parked_at: 0.0,
                    fade_out: None,
                })
                .id()
        };
        let kept = host(true, false, true);
        let near = host(false, false, true);
        let stopped = host(false, true, false);
        let born = host(false, false, false);
        app.update();
        let state = |app: &App, e: Entity| {
            let e = app.world().entity(e);
            let host = e.get::<DoodadAnimHost>().unwrap();
            (host.drawn, host.active, e.contains::<AnimParked>())
        };
        assert_eq!(state(&app, kept), (true, true, false));
        assert_eq!(state(&app, near), (false, true, false), "linked undrawn");
        assert_eq!(state(&app, stopped), (false, false, true), "unlinked");
        assert_eq!(state(&app, born), (false, false, true), "born unlinked");
        app.world_mut()
            .get_mut::<DoodadAnimHost>(born)
            .unwrap()
            .linked = true;
        app.update();
        assert_eq!(state(&app, born), (false, true, false), "its link wakes it");
    }

    /// A transport prop's `fade` is host-relative: the gate places the [`MoverGate`] sphere through
    /// the root's world, so a boat ahead keeps its wheel drawn and one behind parks it, wherever
    /// the host-relative point falls.
    #[test]
    fn a_mover_prop_is_gated_where_its_host_is() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_resource::<crate::view::ViewDistance>();
        app.init_resource::<crate::wmo_portal::ExteriorWindows>();
        app.init_resource::<crate::wmo_portal::CameraInteriorClaim>();
        app.init_resource::<crate::rig_palette::RigPalettes>();
        app.init_asset::<SkinnedMeshInverseBindposes>();
        add_gate(&mut app);

        // Looking down -Z from the origin.
        let seat =
            Transform::from_xyz(0.0, 0.0, 0.0).looking_at(Vec3::new(0.0, 0.0, -20.0), Vec3::Y);
        let projection = bevy::camera::Projection::from(bevy::camera::PerspectiveProjection {
            far: 5000.0,
            ..default()
        });
        let frustum = bevy::camera::primitives::Frustum::from_clip_from_world(
            &(projection.get_clip_from_view() * GlobalTransform::from(seat).affine().inverse()),
        );
        app.world_mut().spawn((
            crate::view::WorldCamera,
            GlobalTransform::from(seat),
            seat,
            frustum,
            projection,
        ));
        let mut mover = |relative: Vec3, root: Vec3| {
            let mesh = app.world_mut().spawn(Visibility::Inherited).id();
            app.world_mut()
                .spawn((
                    DoodadAnimHost {
                        meshes: vec![mesh],
                        fade: crate::particles::EmitterFade::sphere(2.0, relative),
                        clip: Some((AnimationNodeIndex::new(1), 2.0)),
                        armed_at: 0.0,
                        window_hi: f32::INFINITY,
                        anim_id: Some(0),
                        kept: true,
                        linked: false,
                        active: true,
                        drawn: true,
                        parked_at: 0.0,
                        fade_out: None,
                    },
                    MoverGate {
                        center: Vec3::ZERO,
                        radius: 2.0,
                    },
                    Transform::from_translation(root),
                    GlobalTransform::from_translation(root),
                ))
                .id()
        };
        // Host-relative point behind the camera, the boat ahead of it (inside its fade band).
        let ahead = mover(Vec3::new(0.0, 0.0, 30.0), Vec3::new(0.0, 0.0, -50.0));
        // Host-relative point ahead, the boat behind.
        let behind = mover(Vec3::new(0.0, 0.0, -30.0), Vec3::new(0.0, 0.0, 50.0));
        app.update();
        let world = app.world();
        assert!(
            !world.entity(ahead).contains::<AnimParked>(),
            "the boat is in view ⇒ its prop is drawn"
        );
        assert!(
            world.entity(behind).contains::<AnimParked>(),
            "the boat is behind the camera ⇒ its prop parks"
        );
    }

    /// A mover prop's animate edge follows this frame's own draw set (the frustum and the
    /// placement's fade sphere), never a stale `Visibility` the authority writes after the
    /// advance: a hidden mesh ahead still animates, and a visible mesh past its fade parks.
    #[test]
    fn a_mover_props_animation_reads_this_frames_draw_set_not_a_stale_visibility() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_resource::<crate::view::ViewDistance>();
        app.init_resource::<crate::wmo_portal::ExteriorWindows>();
        app.init_resource::<crate::wmo_portal::CameraInteriorClaim>();
        app.init_resource::<crate::rig_palette::RigPalettes>();
        app.init_asset::<SkinnedMeshInverseBindposes>();
        add_gate(&mut app);

        // Looking down -Z from the origin.
        let seat =
            Transform::from_xyz(0.0, 0.0, 0.0).looking_at(Vec3::new(0.0, 0.0, -20.0), Vec3::Y);
        let projection = bevy::camera::Projection::from(bevy::camera::PerspectiveProjection {
            far: 5000.0,
            ..default()
        });
        let frustum = bevy::camera::primitives::Frustum::from_clip_from_world(
            &(projection.get_clip_from_view() * GlobalTransform::from(seat).affine().inverse()),
        );
        app.world_mut().spawn((
            crate::view::WorldCamera,
            GlobalTransform::from(seat),
            seat,
            frustum,
            projection,
        ));
        let mut mover = |root: Vec3, vis: Visibility, active: bool, drawn: bool| {
            let mesh = app.world_mut().spawn(vis).id();
            app.world_mut()
                .spawn((
                    DoodadAnimHost {
                        meshes: vec![mesh],
                        fade: crate::particles::EmitterFade::sphere(2.0, Vec3::ZERO),
                        clip: Some((AnimationNodeIndex::new(1), 2.0)),
                        armed_at: 0.0,
                        window_hi: f32::INFINITY,
                        anim_id: Some(0),
                        kept: true,
                        linked: false,
                        active,
                        drawn,
                        parked_at: 0.0,
                        fade_out: None,
                    },
                    MoverGate {
                        center: Vec3::ZERO,
                        radius: 2.0,
                    },
                    Transform::from_translation(root),
                    GlobalTransform::from_translation(root),
                ))
                .id()
        };
        // The boat 30 yd ahead inside the fade band, its mesh's visibility hidden last frame.
        let ahead = mover(Vec3::new(0.0, 0.0, -30.0), Visibility::Hidden, false, false);
        // The boat 500 yd ahead (in the frustum, past the 100 yd band), its mesh visible last frame.
        let far = mover(
            Vec3::new(0.0, 0.0, -500.0),
            Visibility::Inherited,
            true,
            true,
        );
        app.update();
        let world = app.world();
        let host = |e: Entity| world.entity(e).get::<DoodadAnimHost>().unwrap();
        assert!(
            host(ahead).drawn && host(ahead).active,
            "this frame's draw set admits the near boat"
        );
        assert!(!world.entity(ahead).contains::<AnimParked>());
        assert!(
            !host(far).drawn && !host(far).active,
            "past its fade band the boat parks"
        );
        assert!(world.entity(far).contains::<AnimParked>());
    }

    /// A prop on a hull that moved this frame is judged where the hull now stands (`0x743377`),
    /// though the animate places the prop itself only after the gate.
    #[test]
    fn a_prop_is_gated_where_its_hull_moved_this_frame() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_resource::<crate::view::ViewDistance>();
        app.init_resource::<crate::wmo_portal::ExteriorWindows>();
        app.init_resource::<crate::wmo_portal::CameraInteriorClaim>();
        app.init_resource::<crate::scene_doodads::SceneDoodads>();
        crate::rig_anim::scene_plugin(&mut app);
        app.init_asset::<SkinnedMeshInverseBindposes>();
        app.add_systems(
            PostUpdate,
            gate_doodad_anim
                .after(crate::rig_anim::MoversPlaced)
                .before(bevy::transform::TransformSystems::Propagate),
        );
        let seat = Transform::default().looking_to(-Vec3::Z, Vec3::Y);
        let projection = bevy::camera::Projection::from(bevy::camera::PerspectiveProjection {
            far: 5000.0,
            ..default()
        });
        let frustum = bevy::camera::primitives::Frustum::from_clip_from_world(
            &(projection.get_clip_from_view() * GlobalTransform::from(seat).affine().inverse()),
        );
        app.world_mut()
            .spawn((crate::view::WorldCamera, seat, frustum, projection));
        // The hull behind the camera, a wheel 5 yd up on it.
        let hull = app
            .world_mut()
            .spawn((
                crate::rig_anim::SceneMover,
                Transform::from_xyz(0.0, 0.0, 50.0),
            ))
            .id();
        let wheel = app
            .world_mut()
            .spawn((
                DoodadAnimHost {
                    meshes: Vec::new(),
                    fade: crate::particles::EmitterFade::sphere(2.0, Vec3::ZERO),
                    clip: Some((AnimationNodeIndex::new(1), 2.0)),
                    armed_at: 0.0,
                    window_hi: f32::INFINITY,
                    anim_id: Some(0),
                    kept: true,
                    linked: false,
                    active: false,
                    drawn: false,
                    parked_at: 0.0,
                    fade_out: None,
                },
                MoverGate {
                    center: Vec3::ZERO,
                    radius: 2.0,
                },
                Transform::from_xyz(0.0, 5.0, 0.0),
                ChildOf(hull),
            ))
            .id();
        app.update();
        let drawn = |app: &App| app.world().get::<DoodadAnimHost>(wheel).unwrap().drawn;
        assert!(!drawn(&app), "behind");
        for (z, want) in [(-50.0, true), (50.0, false)] {
            app.world_mut()
                .get_mut::<Transform>(hull)
                .unwrap()
                .translation
                .z = z;
            app.update();
            assert_eq!(drawn(&app), want, "the frame the hull comes to {z}");
        }
    }

    /// The live sphere scales with the root: a prop on a doubled host doubles its radius.
    #[test]
    fn a_mover_gate_sphere_rides_the_root() {
        let gate = MoverGate {
            center: Vec3::new(1.0, 0.0, 0.0),
            radius: 3.0,
        };
        let root = GlobalTransform::from(
            Transform::from_xyz(10.0, 0.0, 0.0)
                .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2))
                .with_scale(Vec3::splat(2.0)),
        );
        let sphere = gate.sphere(&root);
        assert!((sphere.radius - 6.0).abs() < 1e-5);
        assert!(sphere.center.distance(Vec3::new(10.0, 0.0, -2.0)) < 1e-4);
    }

    #[test]
    fn arm_clock_wraps_on_the_shared_clock() {
        let mut host = DoodadAnimHost {
            meshes: Vec::new(),
            fade: crate::particles::EmitterFade::sphere(0.0, Vec3::ZERO),
            clip: Some((AnimationNodeIndex::new(1), 3.333)),
            armed_at: 10.0,
            window_hi: f32::NEG_INFINITY,
            anim_id: Some(0),
            // Parked, and the clock still answers: honouring the animate set is the caller's job.
            linked: false,
            kept: true,
            active: false,
            drawn: false,
            parked_at: 0.0,
            fade_out: None,
        };

        let (_, seek) = host.arm_clock(10.0).expect("armed");
        assert!(seek.abs() < 1e-6, "at the arm it sits at t = 0");

        let (_, seek) = host.arm_clock(12.0).expect("armed");
        assert!((seek - 2.0).abs() < 1e-4, "2 s in, {seek}");

        let (_, seek) = host.arm_clock(14.0).expect("armed");
        assert!((seek - (4.0 - 3.333)).abs() < 1e-4, "wrapped to {seek}");

        host.clip = Some((AnimationNodeIndex::new(1), 0.0));
        let (_, seek) = host.arm_clock(99.0).expect("armed");
        assert!(
            seek.abs() < 1e-6,
            "a zero-length clip sits at its own t = 0"
        );

        host.clip = None;
        assert!(host.arm_clock(12.0).is_none());
    }

    /// With the camera held still, a parked host behind it starts the frame the culls set it
    /// animating within 10 yd (`0x799a79` -> `0x799aab`, `0x823f10` with 1).
    #[test]
    fn an_out_of_view_host_starts_the_frame_the_culls_link_it() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_resource::<crate::view::ViewDistance>();
        app.init_resource::<crate::wmo_portal::ExteriorWindows>();
        app.init_resource::<crate::wmo_portal::CameraInteriorClaim>();
        app.init_resource::<crate::rig_palette::RigPalettes>();
        app.init_asset::<SkinnedMeshInverseBindposes>();
        add_gate(&mut app);
        let seat = Transform::from_xyz(0.0, 0.0, 0.0).looking_at(Vec3::NEG_Z, Vec3::Y);
        let projection = bevy::camera::Projection::from(bevy::camera::PerspectiveProjection {
            far: 1000.0,
            ..default()
        });
        let view = GlobalTransform::from(seat);
        let frustum = bevy::camera::primitives::Frustum::from_clip_from_world_custom_far(
            &(projection.get_clip_from_view() * view.affine().inverse()),
            &view.translation(),
            &Vec3::from(view.back()),
            1000.0,
        );
        app.world_mut()
            .spawn((crate::view::WorldCamera, view, seat, frustum, projection));
        let mesh = app.world_mut().spawn(Visibility::Inherited).id();
        let node = AnimationNodeIndex::new(1);
        let host = app
            .world_mut()
            .spawn((
                DoodadAnimHost {
                    meshes: vec![mesh],
                    // 5 yd straight behind the camera.
                    fade: crate::particles::EmitterFade::sphere(1.0, Vec3::new(0.0, 0.0, 5.0)),
                    clip: Some((node, 2.0)),
                    armed_at: 0.0,
                    window_hi: f32::INFINITY,
                    anim_id: Some(0),
                    kept: true,
                    linked: false,
                    active: false,
                    drawn: false,
                    parked_at: 0.0,
                    fade_out: None,
                },
                AnimationPlayer::default(),
            ))
            .id();
        app.update();
        app.update();
        let state = |app: &App| {
            let e = app.world().entity(host);
            (
                e.get::<DoodadAnimHost>().unwrap().active,
                e.contains::<AnimParked>(),
                e.get::<AnimationPlayer>()
                    .unwrap()
                    .playing_animations()
                    .count(),
            )
        };
        assert_eq!(state(&app), (false, true, 0), "unlinked behind: parked");
        // The cull half links it; the camera has not moved.
        app.world_mut()
            .get_mut::<DoodadAnimHost>(host)
            .unwrap()
            .linked = true;
        app.update();
        assert_eq!(
            state(&app),
            (true, false, 1),
            "linked: animating on that frame, though the camera is still and it is out of view"
        );
    }
}
