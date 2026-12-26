//! Entity ground shade: a unit, player or GameObject re-samples the terrain MCSH under it as it
//! moves, rather than baking it at spawn, and ramps its light node's intensity between the
//! reference's 2.5 lit and 0.5 shadowed (step 3.3333/s).
//!
//! The reference lights a unit through the node only once registered (`[model+0x3c0]`; the lit draw
//! scales the diffuse by `[+0xa4]`), which a model-set does (equip, display id, shapeshift); a unit
//! born unregistered commits the raw day/night pair at ×1.0. Every drawn unit has had its display
//! model set, so only the registered state is modelled; which units stay unregistered is untraced
//! (reference frames show a standing player at ×2.5 and a running one at ×1.0).
//!
//! [`GroundShade`] sits on the net entity root (the `[obj+0xe0]` node) and its byte goes to every
//! M2 part below it, so a held weapon dims with its wielder: the reference lights attachments from
//! the owner's node.

use benilla_assets::AdtTile;
use bevy::mesh::MeshTag;
use bevy::prelude::*;

use crate::interior::{classify_entity_interior, InteriorLit};
use crate::mesh_tag::{
    exterior_payload, shade_of, unit_light_of, with_shade, with_unit_light, InteriorProbePayload,
};
use crate::terrain_stream::{doodad_ground_shade, ShadeResolve, TerrainStreamer};

#[cfg(feature = "dev")]
pub(crate) mod census;

/// The rate of `t` (0 = intensity 2.5, 1 = 0.5): the reference's linear step, 3.3333 intensity
/// units/s over the mix's 2.0-wide span.
const SHADE_RAMP_PER_SEC: f32 = 3.3333 / 2.0;

/// Squared distance (yd²) a root moves before the MCSH bit is re-sampled, about one MCSH texel.
const RESAMPLE_DIST_SQ: f32 = 0.25;

/// A frame's step of the ambient word: whole bytes at 2.0 colour units/s, truncated, and one at least
/// (`0x7a1e96`-`0x7a1eb4`).
fn ambient_step(dt: f32) -> f32 {
    ((dt + dt) * 255.0).trunc().max(1.0) / 255.0
}

/// `t` at the day/night intensity 1.0, an indoor node's target (`[+0xf8]` = 1.0, behind the
/// `[+0xc] & 2` interior gate). The unregistered fallback's ×1.0 is another law.
const DAYNIGHT_T: f32 = 0.75;

/// The lit outdoor target, intensity 1.0. The reference aims at 2.5 (`0x7a1e72`) and holds the
/// intensity at 1 after every step (`0x7a2032`), so a node leaving a shadow stops at 1.0 and starts
/// back down from there; aiming past the cap here would stall the next chase.
const LIT_T: f32 = 0.75;

/// An entity root's light node (a mount and its rider have one in 12340, and here one each with the
/// same words, [`GroundShade::shared`]), the chase pair the reference steps each frame: intensity (`[+0xa4]`
/// → `[+0xf8]`, held as `t`) and the ambient word (`[+0x9c]` → `[+0xf4]`).
#[derive(Component)]
#[component(storage = "SparseSet")]
pub struct GroundShade {
    /// The mix, 1 being intensity 0.5: the parts' tag byte and the bake fold's diffuse scale.
    t: f32,
    /// The last MCSH sample's target, [`LIT_T`] or 1.
    target: f32,
    /// Root position at the last sample (the movement gate).
    last_pos: Vec3,
    /// Whether the first sample landed. It moves the target alone: a node starts at intensity 1.0
    /// (`0x781a79`), so a body first seen in a shadow dims into it.
    sampled: bool,
    /// The interior classifier's verdict; indoors [`DAYNIGHT_T`] overrides the MCSH sample.
    pub(crate) indoor: bool,
    /// On an outdoor-class WMO surface (`MOGI & 0x48`), the lit target overrides the MCSH: the
    /// reference's WMO down-ray sets skip-shadow `[node+0xd] |= 0x2`, and the exterior leg then
    /// commits 2.5.
    pub(crate) on_wmo: bool,
    /// A shadow-map mode past 1 is set: the reference skips the MCSH query and commits the lit
    /// intensity (`0x7a1e32`), the maps shading the body instead.
    maps_lit: bool,
    /// The node is never stepped: it keeps the intensity and the ambient it was made with.
    unstepped: bool,
    /// The ambient word is the sky's, read where it is needed: from the node's making (`0x781c17`)
    /// until a room takes it, and again once a ramp back to the sky's has landed (`0x7a1f91`).
    follows_sky: bool,
    /// The ramped ambient word (0..1 per channel), unread while the node follows the sky's.
    pub(crate) ambient: Vec3,
    pub(crate) ambient_target: Vec3,
    /// The last target `WOW_INTERIOR_LOG` printed; starts off-scale so the first one prints.
    logged_target: f32,
    /// The byte and unit bit the walk last pushed to the parts; while they match and no other lane
    /// rewrote a tag, the walk is skipped. `None` when fresh or hidden, so a wake re-asserts.
    asserted: Option<(u8, bool)>,
}

impl Default for GroundShade {
    fn default() -> Self {
        Self {
            t: LIT_T,
            target: LIT_T,
            last_pos: Vec3::ZERO,
            sampled: false,
            indoor: false,
            on_wmo: false,
            maps_lit: false,
            unstepped: false,
            follows_sky: true,
            ambient: Vec3::ZERO,
            ambient_target: Vec3::ZERO,
            logged_target: -1.0,
            asserted: None,
        }
    }
}

impl GroundShade {
    /// The node of an object whose update steps none, a corpse's: units, players and GameObjects alone
    /// step theirs (`0x73452f`, `0x70d065`, by the type table at `0x4f69ec`).
    pub fn unstepped() -> Self {
        Self {
            unstepped: true,
            ..Self::default()
        }
    }

    /// This node for another body on it: a mount hangs from its rider's (`0x6e6f80`, `0x782350`).
    /// Both stand at the unit's place, so the two stay equal.
    pub fn shared(&self) -> Self {
        Self {
            asserted: None,
            ..*self
        }
    }

    /// Whether the world update steps this node.
    pub fn steps(&self) -> bool {
        !self.unstepped
    }

    /// The committed intensity (`[node+0xa4]`), which the bake fold multiplies its diffuse word by.
    pub(crate) fn intensity(&self) -> f32 {
        2.5 - 2.0 * self.t
    }

    /// The chase's target: day/night indoors, lit on a WMO surface, else the kept MCSH sample, for
    /// a unit as for a GameObject (one law).
    fn effective_target(&self) -> f32 {
        if self.indoor {
            DAYNIGHT_T
        } else if self.on_wmo || self.maps_lit {
            LIT_T
        } else {
            self.target
        }
    }

    /// Test-only: a node settled in a terrain shadow at the origin.
    #[cfg(test)]
    pub(crate) fn shadowed_for_test() -> Self {
        Self {
            t: 1.0,
            target: 1.0,
            sampled: true,
            ..Self::default()
        }
    }

    /// In a room the ambient goes toward the floor's, from the sky's or from where the last ramp
    /// left it: the node carries the word across a change of room or class (`0x7a1bc0`).
    pub(crate) fn ambient_to_floor(&mut self, sky: Vec3, floor: Vec3) {
        if self.follows_sky {
            self.follows_sky = false;
            self.ambient = sky;
        }
        self.ambient_target = floor;
    }

    /// Outdoors the ambient goes back to the sky's at the same rate, and follows it from the step
    /// after the one that lands (`0x7a1f91`-`0x7a1fa8`). `was_outside`: the target so far was the
    /// sky's too. Returns whether the node still holds an ambient of its own.
    pub(crate) fn ambient_to_sky(&mut self, sky: Vec3, was_outside: bool) -> bool {
        if self.unstepped {
            // The sky's of its making, for as long as it lies there.
            if self.follows_sky {
                self.ambient_to_floor(sky, sky);
            }
            return true;
        }
        let landed = was_outside && self.ambient == self.ambient_target;
        if self.follows_sky || landed || self.ambient == sky {
            self.follows_sky = true;
            self.ambient_target = self.ambient;
            return false;
        }
        self.ambient_target = sky;
        true
    }
}

/// A WMO doodad prop on a streamed GameObject (a transport's cargo), lit by its own doodad
/// placement, never the host's light node, so the walk passes it by. In the reference a transport's
/// WMO is in the global map-object list, and a def's `[def+0xa4]` has four writers, none the node:
/// one writes 0.0, two write 1.0, and the fourth 0.5, an MCSH sample taken once at residency.
#[derive(Component)]
pub struct DoodadDefLit;

/// Roots owed a re-assert at an unchanged byte: another lane (the classifier's exterior reclaim, a
/// newly added part) rewrote a part's `MeshTag` since [`detect_shade_reclaims`] ran.
#[derive(Resource, Default)]
pub(crate) struct ShadeDirtyRoots(bevy::ecs::entity::EntityHashSet);

/// Flag the root above every part whose `MeshTag` changed; its own system, since the walk holds
/// `&mut MeshTag`. The walk's own writes echo back for one frame, which then writes nothing.
#[allow(clippy::type_complexity)]
pub(crate) fn detect_shade_reclaims(
    changed_parts: Query<
        Entity,
        (
            Changed<MeshTag>,
            Without<crate::billboard::BillboardCard>,
            Without<crate::model_render::park::ParkedMesh>,
        ),
    >,
    // A part unparked this frame may have taken another lane's tag while parked.
    mut unparked: RemovedComponents<crate::model_render::park::ParkedMesh>,
    shade_roots: Query<(), With<GroundShade>>,
    child_of: Query<&ChildOf>,
    mut dirty: ResMut<ShadeDirtyRoots>,
) {
    dirty.0.clear();
    for part in changed_parts.iter().chain(unparked.read()) {
        let mut node = part;
        loop {
            if shade_roots.contains(node) {
                dirty.0.insert(node);
                break;
            }
            let Ok(up) = child_of.get(node) else { break };
            node = up.parent();
        }
    }
}

pub(crate) struct EntityShadePlugin;

impl Plugin for EntityShadePlugin {
    fn build(&self, app: &mut App) {
        // After the classifier, whose exterior reclaim writes shade byte 0 the same frame this
        // re-asserts; the detector sits between them to see the reclaim that frame. A unit's
        // world-object update samples its shade (`0x7a06a0` at `0x7a1e44`, inside `0x780240` at
        // `0x7804e9`) ahead of the scene render (`0x79a870`), the sorted models (`0x793450` at
        // `0x79ab2f`) and the time advance (`0x81c9c0` at `0x79ac08`), reading the root's last
        // cull (`crate::scene_list::SceneKept`).
        app.init_resource::<ShadeDirtyRoots>().add_systems(
            Update,
            (detect_shade_reclaims, update_ground_shade)
                .chain()
                .after(classify_entity_interior)
                .after(crate::model_fade::apply_despawn_fade)
                // The objects' display (`0x4d4b30` at `0x4faa74`).
                .in_set(crate::schedule::WorldWork::Update),
        );
        app.add_systems(
            PostUpdate,
            shade_kept_again
                // Between the scene's culls, which the time advance follows, and the animate
                // (`0x81c9c0` at `0x79ac08`, `0x821a20` at `0x79ac13`).
                .in_set(crate::schedule::WorldWork::Scene)
                .after(crate::schedule::SceneModels)
                .after(bevy::app::AnimationSystems)
                .before(crate::schedule::ModelAlphaSet),
        );
    }
}

/// A part's tag and what decides its shade payload. A fading part is walked (shade and fade own
/// disjoint fields); a probe-slot one is not.
type ShadedPart = (
    &'static mut MeshTag,
    Option<&'static InteriorLit>,
    Has<InteriorProbePayload>,
    Has<DoodadDefLit>,
);

/// The parts the shade walk writes: not a card (cards resolve their own root), and not a WMO batch,
/// whose bits 6..=18 are its lamp slot ([`crate::lighting::WmoLampSlot`]).
type ShadedPartFilter = (
    Without<crate::billboard::BillboardCard>,
    Without<crate::lighting::WmoLampSlot>,
);

/// Writes a root's byte and unit bit on every part below it, held items on deeper joints included,
/// on a change.
fn write_parts(
    root: Entity,
    (byte, is_unit): (u8, bool),
    children: &Query<&Children>,
    parts: &mut Query<ShadedPart, ShadedPartFilter>,
) {
    for part in children.iter_descendants(root) {
        let Ok((mut tag, lit, own_probe, own_def)) = parts.get_mut(part) else {
            continue;
        };
        // A WMO doodad prop, lit by its own def, is in this tree only to ride a transport.
        if own_def {
            continue;
        }
        // `None`: this part's bits 6..=18 hold a probe slot.
        let Some(ext) = exterior_payload(lit.is_some_and(InteriorLit::is_bake), own_probe) else {
            continue;
        };
        if shade_of(tag.0, ext) != byte {
            tag.0 = with_shade(tag.0, byte, ext);
        }
        if unit_light_of(tag.0, ext) != is_unit {
            tag.0 = with_unit_light(tag.0, is_unit, ext);
        }
    }
}

/// Gives the parts of a body this frame's cull keeps again the byte its node reached while it was
/// left out, for this frame's draw: 12340 samples the shade in every world object update
/// (`0x7a06a0` at `0x7a1e44`), culled or not.
#[allow(clippy::type_complexity)]
fn shade_kept_again(
    mut roots: Query<
        (
            Entity,
            &mut GroundShade,
            Option<&crate::world_unit::WorldUnit>,
        ),
        Or<(Changed<crate::scene_list::SceneKept>, Changed<Visibility>)>,
    >,
    scene: crate::scene_draw::SceneShown,
    children: Query<&Children>,
    mut parts: Query<ShadedPart, ShadedPartFilter>,
) {
    for (root, mut shade, unit) in &mut roots {
        if !shade.sampled || !scene.drawn(root) {
            continue;
        }
        let stamp = (shade_byte(shade.t), unit.is_some_and(|u| u.character_light));
        if shade.asserted != Some(stamp) {
            shade.asserted = Some(stamp);
            write_parts(root, stamp, &children, &mut parts);
        }
    }
}

/// Sample and ramp each shaded root, then push its byte to its parts' tags.
#[allow(clippy::type_complexity)]
pub(crate) fn update_ground_shade(
    time: Res<Time>,
    streamer: Option<Res<TerrainStreamer>>,
    adt_tiles: Res<Assets<AdtTile>>,
    mut roots: Query<(
        Entity,
        Ref<GlobalTransform>,
        &mut GroundShade,
        Option<&crate::world_unit::ViewerUnit>,
        // A unit body's parts carry the unit bit, its ambient taking the character ambient.
        Option<&crate::world_unit::WorldUnit>,
        // A removed object is out of the update that steps its node; the fade-out moves its alpha
        // alone (`0x743dcc`, `0x782f20`).
        Has<crate::model_fade::DespawnFade>,
    )>,
    children: Query<&Children>,
    mut parts: Query<ShadedPart, ShadedPartFilter>,
    // Cards are world roots the walk cannot reach; each resolves up from its owner instead.
    mut cards: Query<
        (
            Entity,
            Ref<crate::billboard::BillboardCard>,
            &mut MeshTag,
            Option<&InteriorLit>,
            Has<InteriorProbePayload>,
            Has<DoodadDefLit>,
        ),
        Without<crate::model_render::park::ParkedMesh>,
    >,
    mut unparked_cards: RemovedComponents<crate::model_render::park::ParkedMesh>,
    // Each shaded root's byte and unit bit, kept across frames (entity ids are generational).
    mut root_shade: Local<bevy::ecs::entity::EntityHashMap<(u8, bool)>>,
    // The card pass's up-walk: a card can follow a deep joint, which is not a shade root.
    child_of: Query<&ChildOf>,
    mut woke_buf: Local<bevy::ecs::entity::EntityHashSet>,
    dirty_roots: Res<ShadeDirtyRoots>,
    shadow_quality: Option<Res<crate::ext_shadow::ExtShadowQuality>>,
    mut self_log: Local<f32>,
    scene: crate::scene_draw::SceneShown,
) {
    let Some(streamer) = streamer else {
        return;
    };
    let maps_lit = shadow_quality.is_some_and(|q| q.0 > 1);
    let step = SHADE_RAMP_PER_SEC * time.delta_secs();
    let ambient_step = ambient_step(time.delta_secs());
    // A root's byte moved (or first landed) this frame: every card re-resolves.
    let mut bytes_moved = false;
    for (root, gt, mut shade, is_self, unit, removed) in &mut roots {
        let held = removed || shade.unstepped;
        // Hidden, or left out by the last scene cull.
        let hidden = !scene.drawn(root);
        let is_unit = unit.is_some_and(|u| u.character_light);
        if shade.maps_lit != maps_lit {
            shade.maps_lit = maps_lit;
        }
        // Settled in place, both chases on target and its byte asserted (or hidden, unasserted):
        // nothing below would change, so the row is left unmarked (a city holds ~750 roots).
        {
            let s = &*shade;
            if s.sampled
                && gt.translation().distance_squared(s.last_pos) < RESAMPLE_DIST_SQ
                && (held || s.t == s.effective_target() && s.ambient == s.ambient_target)
                && if hidden {
                    s.asserted.is_none()
                } else {
                    s.asserted == Some((shade_byte(s.t), is_unit)) && !dirty_roots.0.contains(&root)
                }
                && !(is_self.is_some() && interior_log_enabled())
            {
                continue;
            }
        }
        // `WOW_INTERIOR_LOG=1`: the viewer's own node state every 3 s.
        if is_self.is_some() && time.elapsed_secs() - *self_log > 3.0 && interior_log_enabled() {
            let p = gt.translation();
            eprintln!(
                "[self-node] at wow ({:.1}, {:.1}, {:.1})  t {:.2} -> {:.2} (I {:.2})  indoor {} \
                 on_wmo {}",
                -p.z,
                -p.x,
                p.y,
                shade.t,
                shade.effective_target(),
                2.5 - 2.0 * shade.t,
                shade.indoor,
                shade.on_wmo,
            );
            *self_log = time.elapsed_secs();
        }
        let shade = shade.into_inner();
        let pos = gt.translation();
        if !shade.sampled || pos.distance_squared(shade.last_pos) >= RESAMPLE_DIST_SQ {
            match doodad_ground_shade(&streamer, &adt_tiles, pos) {
                ShadeResolve::Ready(shadowed) => {
                    shade.target = if shadowed { 1.0 } else { LIT_T };
                    shade.last_pos = pos;
                    shade.sampled = true;
                }
                // The tile is still decoding: keep the last state and retry next frame.
                ShadeResolve::Pending => {}
            }
        }
        let target = shade.effective_target();
        // `WOW_INTERIOR_LOG=1`: a line whenever a node's target moves.
        if (target - shade.logged_target).abs() > f32::EPSILON && interior_log_enabled() {
            eprintln!(
                "[node] root {root:?} at ({:.1}, {:.1}, {:.1}) -> target t {target:.2} \
                 (I {:.2}, indoor {}) from t {:.2}",
                pos.x,
                pos.y,
                pos.z,
                2.5 - 2.0 * target,
                shade.indoor,
                shade.t,
            );
            shade.logged_target = target;
        }
        if !held {
            shade.t = ramp_toward(shade.t, target, step);
            let a = shade.ambient;
            let at = shade.ambient_target;
            shade.ambient = Vec3::new(
                ramp_toward(a.x, at.x, ambient_step),
                ramp_toward(a.y, at.y, ambient_step),
                ramp_toward(a.z, at.z, ambient_step),
            );
        }
        let byte = shade_byte(shade.t);
        let stamp = (byte, is_unit);
        // Before the hidden skip: a hidden body's card must still find its root here.
        if root_shade.get(&root) != Some(&stamp) {
            bytes_moved = true;
            root_shade.insert(root, stamp);
        }
        // A hidden or culled root skips the walk; its ramps kept stepping, and the cleared
        // `asserted` makes the wake frame's walk unconditional.
        if hidden {
            shade.asserted = None;
            continue;
        }
        // Settled: every part already carries this byte and no other lane rewrote a tag since.
        if shade.asserted == Some(stamp) && !dirty_roots.0.contains(&root) {
            continue;
        }
        shade.asserted = Some(stamp);
        write_parts(root, stamp, &children, &mut parts);
    }
    // The cards: the reference shades every batch of an object through one node, so a card takes
    // the nearest shaded root above its owner (on a mounted unit, the mount's).
    woke_buf.clear();
    woke_buf.extend(unparked_cards.read());
    for (entity, card, mut tag, lit, own_probe, own_def) in &mut cards {
        // With no root byte moved, only a card re-placed, re-tagged or unparked since can be off
        // its byte.
        if !bytes_moved && !card.is_changed() && !tag.is_changed() && !woke_buf.contains(&entity) {
            continue;
        }
        // As in the walk: walking up, a prop's card would reach a host that does not light it.
        if own_def {
            continue;
        }
        let Some(ext) = exterior_payload(lit.is_some_and(InteriorLit::is_bake), own_probe) else {
            continue;
        };
        let Some((byte, is_unit)) = card_root_shade(&root_shade, &child_of, card.follows()) else {
            continue; // a fixed terrain doodad's card: its shade rides the material selector
        };
        if shade_of(tag.0, ext) != byte {
            tag.0 = with_shade(tag.0, byte, ext);
        }
        if unit_light_of(tag.0, ext) != is_unit {
            tag.0 = with_unit_light(tag.0, is_unit, ext);
        }
    }
}

/// A chase's tag byte.
fn shade_byte(t: f32) -> u8 {
    (t * 255.0).round().clamp(0.0, 255.0) as u8
}

/// The byte and unit bit of the nearest shaded root at or above `follows`, the owner itself first.
fn card_root_shade(
    root_shade: &bevy::ecs::entity::EntityHashMap<(u8, bool)>,
    child_of: &Query<&ChildOf>,
    follows: Option<Entity>,
) -> Option<(u8, bool)> {
    let mut node = follows?;
    loop {
        if let Some(&stamp) = root_shade.get(&node) {
            return Some(stamp);
        }
        node = child_of.get(node).ok()?.parent();
    }
}

/// `WOW_INTERIOR_LOG=1`: the interior and shade instrument lines, read once.
fn interior_log_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_INTERIOR_LOG").is_some())
}

/// One linear step toward a target, never past it, as the reference's chase.
fn ramp_toward(v: f32, target: f32, step: f32) -> f32 {
    if v < target {
        (v + step).min(target)
    } else {
        (v - step).max(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::entity::EntityHashMap;
    use bevy::ecs::system::SystemState;

    /// `0x7a1e96`-`0x7a1eb4`: 60 frames a second step 8 of 255, not 8.5, and a frame too short for
    /// one still steps one.
    #[test]
    fn the_ambient_steps_whole_bytes_and_one_at_least() {
        let bytes = |fps: f32| (ambient_step(1.0 / fps) * 255.0).round();
        assert_eq!(bytes(60.0), 8.0);
        assert_eq!(bytes(144.0), 3.0);
        assert_eq!(bytes(1000.0), 1.0);
        assert_eq!(bytes(1.0), 510.0);
    }

    /// Run the card resolve against a world's live `ChildOf` topology.
    fn resolve(world: &mut World, map: &EntityHashMap<u8>, follows: Option<Entity>) -> Option<u8> {
        let stamps: EntityHashMap<(u8, bool)> =
            map.iter().map(|(&e, &b)| (e, (b, false))).collect();
        let mut state: SystemState<Query<&ChildOf>> = SystemState::new(world);
        card_root_shade(&stamps, &state.get(world), follows).map(|(byte, _)| byte)
    }

    /// A unit body's parts and cards carry the unit bit; a GameObject's do not, and a unit that
    /// stops being one has it cleared.
    #[test]
    fn a_unit_bodys_parts_and_cards_carry_the_unit_bit() {
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<TerrainStreamer>();
        world.init_resource::<Assets<AdtTile>>();
        world.init_resource::<ShadeDirtyRoots>();
        let body = |character_light| crate::world_unit::WorldUnit {
            wades: character_light,
            character_light,
            scale: 1.0,
            height: 2.0,
            bound: None,
            link: None,
            head_links: false,
        };
        let shaded = || GroundShade {
            sampled: true,
            ..GroundShade::default()
        };
        let unit = world
            .spawn((GlobalTransform::default(), shaded(), body(true)))
            .id();
        let chest = world
            .spawn((GlobalTransform::default(), shaded(), body(false)))
            .id();
        let unit_part = world.spawn((MeshTag(0), ChildOf(unit))).id();
        let chest_part = world.spawn((MeshTag(0), ChildOf(chest))).id();
        let card = world
            .spawn((
                crate::billboard::BillboardCard::frame_following(
                    benilla_formats::BillboardKind::Spherical,
                    Vec3::ZERO,
                    unit,
                ),
                MeshTag(0),
            ))
            .id();
        let mut sys = IntoSystem::into_system(update_ground_shade);
        sys.initialize(&mut world);
        sys.run((), &mut world).unwrap();
        let ext = exterior_payload(false, false).unwrap();
        let bit = |w: &World, e| unit_light_of(w.get::<MeshTag>(e).unwrap().0, ext);
        assert!(bit(&world, unit_part) && bit(&world, card));
        assert!(
            !bit(&world, chest_part),
            "a GameObject takes the scene ambient"
        );
        world.entity_mut(unit).insert(body(false));
        sys.run((), &mut world).unwrap();
        assert!(!bit(&world, unit_part) && !bit(&world, card));
    }

    /// The shade walk passes a WMO batch by: its bits 6..=18 are its group's lamp slot, which no
    /// shade byte or unit bit may overwrite, while a plain part under the same root takes both.
    #[test]
    fn a_wmo_batchs_lamp_slot_is_left_to_it() {
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<TerrainStreamer>();
        world.init_resource::<Assets<AdtTile>>();
        world.init_resource::<ShadeDirtyRoots>();
        // The batch's slot is the test table's own, not the game's.
        world.insert_resource(crate::lighting::group_lamps::GroupLamps::for_tests());
        let root = world
            .spawn((
                GlobalTransform::default(),
                GroundShade {
                    sampled: true,
                    ..GroundShade::default()
                },
                crate::world_unit::WorldUnit {
                    wades: true,
                    character_light: true,
                    scale: 1.0,
                    height: 2.0,
                    bound: None,
                    link: None,
                    head_links: false,
                },
            ))
            .id();
        let lamps = crate::lighting::WmoLampSlot {
            slot: 4321,
            sphere: Vec4::new(0.0, 0.0, 0.0, 5.0),
        };
        let tag = lamps.tag(crate::mesh_tag::spawn_tag(0, 1.0));
        let wmo_part = world.spawn((MeshTag(tag), lamps, ChildOf(root))).id();
        let plain = world.spawn((MeshTag(0), ChildOf(root))).id();
        let mut sys = IntoSystem::into_system(update_ground_shade);
        sys.initialize(&mut world);
        sys.run((), &mut world).unwrap();
        let ext = exterior_payload(false, false).unwrap();
        assert!(unit_light_of(world.get::<MeshTag>(plain).unwrap().0, ext));
        assert_eq!(world.get::<MeshTag>(wmo_part).unwrap().0, tag);
    }

    #[test]
    fn a_foreign_tag_write_flags_exactly_its_root() {
        let mut app = App::new();
        app.init_resource::<ShadeDirtyRoots>()
            .add_systems(Update, detect_shade_reclaims);
        let root = app.world_mut().spawn(GroundShade::default()).id();
        let part = app.world_mut().spawn((MeshTag(7), ChildOf(root))).id();
        let other = app.world_mut().spawn(GroundShade::default()).id();
        app.world_mut().spawn((MeshTag(9), ChildOf(other)));

        app.update(); // both parts are Added ⇒ both roots flagged
        let dirty = |app: &App| {
            let d = app.world().resource::<ShadeDirtyRoots>();
            (d.0.contains(&root), d.0.contains(&other))
        };
        assert_eq!(dirty(&app), (true, true), "a fresh part flags its root");

        app.update(); // nobody wrote ⇒ quiet
        assert_eq!(dirty(&app), (false, false), "a settled frame flags nothing");

        app.world_mut().get_mut::<MeshTag>(part).unwrap().0 = 42;
        app.update();
        assert_eq!(
            dirty(&app),
            (true, false),
            "a foreign write flags its own root and nobody else's"
        );
    }

    /// A settled root and its card are left unwritten on idle frames; a moved byte still reaches
    /// the card.
    #[test]
    fn a_settled_root_and_its_card_are_skipped_until_the_byte_moves() {
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<TerrainStreamer>();
        world.init_resource::<Assets<AdtTile>>();
        world.init_resource::<ShadeDirtyRoots>();
        let root = world
            .spawn((
                GlobalTransform::default(),
                GroundShade {
                    sampled: true,
                    ..GroundShade::default()
                },
            ))
            .id();
        let card = world
            .spawn((
                crate::billboard::BillboardCard::frame_following(
                    benilla_formats::BillboardKind::Spherical,
                    Vec3::ZERO,
                    root,
                ),
                MeshTag(0),
            ))
            .id();
        let mut sys = IntoSystem::into_system(update_ground_shade);
        sys.initialize(&mut world);
        let ext = exterior_payload(false, false).unwrap();
        sys.run((), &mut world).unwrap();
        let lit = shade_byte(LIT_T);
        assert_eq!(shade_of(world.get::<MeshTag>(card).unwrap().0, ext), lit);
        sys.run((), &mut world).unwrap();
        let ticks = |w: &World| {
            (
                w.entity(root)
                    .get_ref::<GroundShade>()
                    .unwrap()
                    .last_changed(),
                w.entity(card).get_ref::<MeshTag>().unwrap().last_changed(),
            )
        };
        let settled = ticks(&world);
        sys.run((), &mut world).unwrap();
        assert_eq!(
            ticks(&world),
            settled,
            "an idle frame wrote the root or its card"
        );
        {
            let mut shade = world.get_mut::<GroundShade>(root).unwrap();
            shade.target = 1.0;
            shade.t = 1.0;
        }
        sys.run((), &mut world).unwrap();
        assert_eq!(
            shade_of(world.get::<MeshTag>(card).unwrap().0, ext),
            255,
            "the moved byte reaches the card"
        );
    }

    /// A parked part's tag write is not watched, and its unpark flags its root all the same.
    #[test]
    fn a_parked_parts_unpark_flags_its_root() {
        use crate::model_render::park::ParkedMesh;
        let mut app = App::new();
        app.init_resource::<ShadeDirtyRoots>()
            .add_systems(Update, detect_shade_reclaims);
        let root = app.world_mut().spawn(GroundShade::default()).id();
        let part = app
            .world_mut()
            .spawn((MeshTag(7), ChildOf(root), ParkedMesh(Handle::default())))
            .id();
        app.update();
        let dirty = |app: &App| app.world().resource::<ShadeDirtyRoots>().0.contains(&root);
        assert!(!dirty(&app), "a parked part is not watched");
        app.world_mut().get_mut::<MeshTag>(part).unwrap().0 = 42;
        app.update();
        assert!(!dirty(&app), "nor its tag writes while parked");
        app.world_mut().entity_mut(part).remove::<ParkedMesh>();
        app.update();
        assert!(dirty(&app), "its unpark flags the root");
    }

    /// A body its last scene cull left out keeps its parts' tags until a cull keeps it, then takes
    /// the byte its shade reached meanwhile, as a hidden one does.
    #[test]
    fn a_culled_bodys_parts_take_its_byte_once_kept() {
        use crate::scene_list::SceneKept;
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<TerrainStreamer>();
        world.init_resource::<Assets<AdtTile>>();
        world.init_resource::<ShadeDirtyRoots>();
        let root = world
            .spawn((
                GlobalTransform::default(),
                Visibility::Inherited,
                SceneKept(false),
                GroundShade {
                    sampled: true,
                    ..GroundShade::default()
                },
            ))
            .id();
        let part = world.spawn((MeshTag(0), ChildOf(root))).id();
        let mut sys = IntoSystem::into_system(update_ground_shade);
        sys.initialize(&mut world);
        let ext = exterior_payload(false, false).unwrap();
        let want = shade_byte(world.get::<GroundShade>(root).unwrap().t);
        assert_ne!(want, 0, "the root has a byte to give");
        for _ in 0..3 {
            sys.run((), &mut world).unwrap();
        }
        assert_eq!(world.get::<MeshTag>(part).unwrap().0, 0, "culled: unwalked");
        assert_eq!(world.get::<GroundShade>(root).unwrap().asserted, None);
        world.entity_mut(root).insert(SceneKept(true));
        sys.run((), &mut world).unwrap();
        assert_eq!(shade_of(world.get::<MeshTag>(part).unwrap().0, ext), want);
    }

    /// A rider under a mount the culls left out, or under a hidden one, is not drawn either: its
    /// parts wait for the byte until both let it through.
    #[test]
    fn a_body_under_an_undrawn_one_waits_for_its_byte() {
        use crate::scene_list::SceneKept;
        let mut world = World::new();
        let shade = GroundShade {
            sampled: true,
            ..GroundShade::default()
        };
        let want = shade_byte(shade.t);
        let mount = world.spawn((Visibility::Inherited, SceneKept(false))).id();
        let rider = world
            .spawn((
                Visibility::Inherited,
                SceneKept(true),
                shade,
                ChildOf(mount),
            ))
            .id();
        let part = world.spawn((MeshTag(0), ChildOf(rider))).id();
        let mut sys = IntoSystem::into_system(shade_kept_again);
        sys.initialize(&mut world);
        let mut tag = |world: &mut World| {
            world.entity_mut(rider).insert(SceneKept(true));
            sys.run((), world).unwrap();
            world.get::<MeshTag>(part).unwrap().0
        };
        assert_eq!(tag(&mut world), 0, "the mount is left out");
        world
            .entity_mut(mount)
            .insert((SceneKept(true), Visibility::Hidden));
        assert_eq!(tag(&mut world), 0, "the mount is hidden");
        world.entity_mut(mount).insert(Visibility::Inherited);
        let ext = exterior_payload(false, false).unwrap();
        assert_eq!(shade_of(tag(&mut world), ext), want);
    }

    /// The frame a cull keeps a body again draws it under the byte its node reached meanwhile.
    #[test]
    fn a_body_kept_again_carries_its_byte_on_that_frame() {
        use crate::scene_list::SceneKept;
        let mut world = World::new();
        let shade = GroundShade {
            sampled: true,
            ..GroundShade::default()
        };
        let want = shade_byte(shade.t);
        let root = world.spawn((SceneKept(false), shade)).id();
        let part = world.spawn((MeshTag(0), ChildOf(root))).id();
        let mut sys = IntoSystem::into_system(shade_kept_again);
        sys.initialize(&mut world);
        sys.run((), &mut world).unwrap();
        assert_eq!(world.get::<MeshTag>(part).unwrap().0, 0, "left out");
        world.entity_mut(root).insert(SceneKept(true));
        sys.run((), &mut world).unwrap();
        let ext = exterior_payload(false, false).unwrap();
        assert_eq!(shade_of(world.get::<MeshTag>(part).unwrap().0, ext), want);
    }

    /// A parked card is left alone, and its unpark re-resolves it against a byte that moved.
    #[test]
    fn a_parked_card_takes_the_moved_byte_on_unpark() {
        use crate::model_render::park::ParkedMesh;
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<TerrainStreamer>();
        world.init_resource::<Assets<AdtTile>>();
        world.init_resource::<ShadeDirtyRoots>();
        let root = world
            .spawn((
                GlobalTransform::default(),
                GroundShade {
                    sampled: true,
                    ..GroundShade::default()
                },
            ))
            .id();
        let card = world
            .spawn((
                crate::billboard::BillboardCard::frame_following(
                    benilla_formats::BillboardKind::Spherical,
                    Vec3::ZERO,
                    root,
                ),
                MeshTag(0),
                ParkedMesh(Handle::default()),
            ))
            .id();
        let mut sys = IntoSystem::into_system(update_ground_shade);
        sys.initialize(&mut world);
        let ext = exterior_payload(false, false).unwrap();
        sys.run((), &mut world).unwrap();
        assert_eq!(
            world.get::<MeshTag>(card).unwrap().0,
            0,
            "parked: untouched"
        );
        world.entity_mut(card).remove::<ParkedMesh>();
        sys.run((), &mut world).unwrap();
        assert_eq!(
            shade_of(world.get::<MeshTag>(card).unwrap().0, ext),
            shade_byte(LIT_T),
            "unparked: the root's byte"
        );
    }

    #[test]
    fn a_card_takes_its_roots_byte_from_any_depth() {
        let mut world = World::new();
        let root = world.spawn_empty().id();
        let a = world.spawn(ChildOf(root)).id();
        let b = world.spawn(ChildOf(a)).id();
        let c = world.spawn(ChildOf(b)).id();
        let mut map = EntityHashMap::default();
        map.insert(root, 7);
        assert_eq!(resolve(&mut world, &map, Some(c)), Some(7), "3 deep");
        assert_eq!(
            resolve(&mut world, &map, Some(root)),
            Some(7),
            "the root itself"
        );
    }

    #[test]
    fn an_unshaded_card_is_skipped() {
        let mut world = World::new();
        let stray_root = world.spawn_empty().id();
        let stray = world.spawn(ChildOf(stray_root)).id();
        let mut map = EntityHashMap::default();
        map.insert(world.spawn_empty().id(), 9);
        assert_eq!(resolve(&mut world, &map, None), None, "follows nothing");
        assert_eq!(
            resolve(&mut world, &map, Some(stray)),
            None,
            "no shaded ancestor"
        );
    }

    /// A tag holds a probe slot on the classifier's Bake law, or from spawn on a WMO doodad prop,
    /// which carries no `InteriorLit`.
    #[test]
    fn either_probe_population_denies_the_shade_writer_its_witness() {
        assert!(
            exterior_payload(false, false).is_some(),
            "an ordinary exterior part takes the shade byte"
        );
        assert!(
            exterior_payload(true, false).is_none(),
            "the classifier's Bake law owns the payload"
        );
        assert!(
            exterior_payload(false, true).is_none(),
            "a spawn-time MODD prop owns it too, with no InteriorLit to say so"
        );
        assert!(
            exterior_payload(true, true).is_none(),
            "and either alone is enough — the question is an OR, not a tie-break"
        );
    }

    /// A mounted unit: the mount's shade root is a descendant of the rider's.
    #[test]
    fn a_nested_root_wins_by_nearness() {
        let mut world = World::new();
        let rider = world.spawn_empty().id();
        let mount = world.spawn(ChildOf(rider)).id();
        let mount_joint = world.spawn(ChildOf(mount)).id();
        let mut map = EntityHashMap::default();
        map.insert(rider, 3);
        map.insert(mount, 9);
        assert_eq!(
            resolve(&mut world, &map, Some(mount_joint)),
            Some(9),
            "the MOUNT's byte"
        );
        assert_eq!(resolve(&mut world, &map, Some(mount)), Some(9));
    }
}
