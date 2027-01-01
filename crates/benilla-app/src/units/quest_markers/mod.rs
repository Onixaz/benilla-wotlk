//! Overhead questgiver markers: the reference's `Interface\Buttons\TalkToMe*` M2s over NPC heads,
//! gold `!` for a quest available, gold `?` for a turn-in, grey `!` and `?`, and the light-blue
//! `?`. This module renders them; [`query`] decides when to ask, and the answers land in
//! [`QuestStatuses`].
//!
//! - Attach: a child of the unit's body M2 at attachment 18, or 29 (`PlayerNameMounted`) when a
//!   mount model exists and the body authors it ([`overhead_slot`]). With neither, the marker is
//!   never parented and so invisible. The reference re-runs the attach from the
//!   `UNIT_FIELD_MOUNTDISPLAYID` watch, so a mount moves the slot.
//! - Scale: `S/L`, `L = ‖row0‖` of the attach point's world matrix and `S` the [`tall_scale`] of
//!   the unit's stand height, computed at attach and at each step of a scale change (`0x7193c0`)
//!   into the marker's base matrix (`marker+0xbc`); not distance-based. The compose is
//!   `marker+0xfc = marker+0xbc × parentAttachMatrix`, so `1/L` cancels the whole attach basis,
//!   model scale included. [`bake_seat_scale`] has the reference's race.
//! - Animation: the marker's own looping bob, anim 0 at the attach point (WoW z 0 to −0.089), anim
//!   190 raised (+0.517 to +0.427) while the unit has a live overhead name (`[unit+0xb0]`,
//!   `0x7e5150`) or holds a nameplate (`[unit+0xc38] != 0`, `0x715560`), clear of the text.
//!
//! - Order: an attached model's (`0x719395`), so the marker's see-through batches rank among its
//!   unit's.
//!
//! Every marker M2 is one bone with a three-key translation bob. A seat entity under the unit's
//! overhead joint carries the `S/L`. The `!` models (a plain bone) animate through the doodad rail
//! ([`benilla_world::doodad_anim::spawn_anim_host`]), ungated, since markers are few. The `?`
//! models (a cylindrical billboard bone) are [`BillboardCard`]s under the identity root, which
//! [`re_seat_cards`] re-seats from the seat each frame, their bob played by the card's own loop.

mod object;
mod query;

use query::query_statuses;
pub(crate) use query::{ask_all, refresh, sweep, GO_TYPE_QUESTGIVER};

use std::collections::HashMap;

use bevy::prelude::*;

use benilla_assets::{BillboardInfo, M2Model};
use benilla_formats::BoneScaleAnim;

use crate::units::entities::BoneAttach;
use crate::units::nameplates::Nameplates;
use crate::windows::quest::QuestStatuses;
use benilla_assets::m2_url;
use benilla_assets::WorldAssets;
use benilla_session::net::GuidIndex;
use benilla_world::billboard::BillboardCard;
use benilla_world::mesh_tag::spawn_tag;
use benilla_world::model_render::{M2BatchSort, SortOrigin};
use bevy::mesh::MeshTag;

use crate::units::entities::overhead_slot;

/// The bobs the reference arms: low, and raised while the unit shows a name
/// ([`Nameplates::shows`]).
const ANIM_MARKER_LOW: u16 = 0;
const ANIM_MARKER_RAISED: u16 = 190;

/// The billboard bone's translation loop for `anim_id`; the one bone's loop serves every card.
fn seq_loop(info: &BillboardInfo, anim_id: u16) -> Option<BoneScaleAnim> {
    info.seq_translations
        .iter()
        .find(|(id, _)| *id == anim_id)
        .map(|(_, l)| l.clone())
}

/// The marker M2 per dialog status: 12340 maps the status to a row through `0xa34f5c` and the row
/// to a file through `0xadaca0` (12-byte rows of handle, scale and path), loading the `.mdx` names
/// as `.m2`. The low-level statuses 2-4 draw only under the minimap's low-level quest tracking (the
/// interact icon's update reads the trivial-quest tracking test, `0x57bf30`); NONE 0 draws nothing.
fn marker_model(status: u32, trivial: bool) -> Option<&'static str> {
    use benilla_protocol::messages::dialog_status::*;
    match status {
        LOW_LEVEL_AVAILABLE if trivial => Some("Interface\\Buttons\\TalkToMe.m2"),
        LOW_LEVEL_REWARD_REP if trivial => Some("Interface\\Buttons\\TalkToMeQuestion_LTBlue.m2"),
        LOW_LEVEL_AVAILABLE_REP if trivial => Some("Interface\\Buttons\\TalkToMeBlue.m2"),
        UNAVAILABLE => Some("Interface\\Buttons\\TalkToMeGrey.m2"),
        INCOMPLETE => Some("Interface\\Buttons\\TalkToMeQuestion_Grey.m2"),
        REWARD_REP => Some("Interface\\Buttons\\TalkToMeQuestion_LTBlue.m2"),
        AVAILABLE_REP => Some("Interface\\Buttons\\TalkToMeBlue.m2"),
        AVAILABLE => Some("Interface\\Buttons\\TalkToMe.m2"),
        REWARD2 | REWARD => Some("Interface\\Buttons\\TalkToMeQuestionMark.m2"),
        _ => None,
    }
}

/// One live marker's root and model; a status change swaps the whole instance.
struct MarkerInst {
    root: Entity,
    path: &'static str,
}

/// The marker root, at the world origin because its billboard cards write absolute transforms.
#[derive(Component)]
pub(crate) struct QuestMarkerRoot {
    npc: u64,
    handle: Handle<M2Model>,
    /// The seat under the unit's overhead joint, once built; outside this root's hierarchy.
    seat: Option<Entity>,
    /// The overhead slot [`Self::seat`] was parented at, which [`sync_markers`] compares against
    /// the live pick to catch a mount or dismount.
    slot: Option<u16>,
    /// The body model authors neither overhead attachment: never parented, invisible. Latched.
    no_anchor: bool,
    /// The armed bob: raised (anim 190), low (anim 0), or `None`, not yet posed.
    raised: Option<bool>,
    /// Whether the marker and its seat are drawn; they spawn so.
    drawn: bool,
}

impl QuestMarkerRoot {
    /// The unit whose model the marker's is attached to, once it is.
    pub(crate) fn hung_on(&self) -> Option<u64> {
        self.seat.map(|_| self.npc)
    }

    /// Attached over `npc`.
    #[cfg(test)]
    pub(crate) fn hung_for_tests(npc: u64) -> Self {
        Self {
            npc,
            handle: Handle::default(),
            seat: Some(Entity::PLACEHOLDER),
            slot: None,
            no_anchor: false,
            raised: None,
            drawn: true,
        }
    }
}

/// The attach seat under the unit's overhead joint, at the attachment offset. It carries the
/// marker's joints and plain meshes, and [`bake_seat_scale`] bakes the `S/L` into its transform.
#[derive(Component)]
struct MarkerSeat {
    /// The unit or object it hangs over.
    unit: Entity,
    /// The placed scale of [`Self::unit`] it was baked at, `None` until then.
    scaled_at: Option<f32>,
}

/// The least change of a marker's scale that is written (`0x9f1968`, `0x744601`).
const SCALE_STEP: f32 = 0.01;

/// The marker's scale by the height under it (`0x7e5420`): 1, or three eighths of a height past 4
/// yards.
fn tall_scale(height: f32) -> f32 {
    if height > 4.0 {
        height * 0.375
    } else {
        1.0
    }
}

/// A billboard card's model-local pivot, [`BillboardCard::re_place`]'s second argument.
#[derive(Component)]
struct MarkerCardPivot(Vec3);

/// Despawns the root (its cards cascade) and the seat, which lives under the unit's joint; a
/// despawned unit has already taken the seat with it.
fn despawn_marker(commands: &mut Commands, roots: &Query<&QuestMarkerRoot>, root: Entity) {
    if let Some(seat) = roots.get(root).ok().and_then(|m| m.seat) {
        if let Ok(mut e) = commands.get_entity(seat) {
            e.despawn();
        }
    }
    commands.entity(root).despawn();
}

/// Spawns, swaps and despawns marker roots to match two sources for the one overhead slot: the
/// questgiver status, and the flight master's green `!` while its node is unknown
/// ([`crate::windows::taxi::FlightMasterStatus`]).
///
/// Deviation: a quest marker outranks the green, where the reference's two handlers race
/// last-write-wins on the slot, because a fixed order is deterministic; the two meet only on a
/// flight master with a live quest marker, invisible in practice.
fn sync_markers(
    mut commands: Commands,
    quest: Res<QuestStatuses>,
    fm_status: Query<(
        &benilla_session::net::Guid,
        &crate::windows::taxi::FlightMasterStatus,
    )>,
    index: Res<GuidIndex>,
    asset_server: Res<AssetServer>,
    assets: Option<Res<WorldAssets>>,
    roots: Query<&QuestMarkerRoot>,
    seats: Query<(), With<MarkerSeat>>,
    anchors: Query<&BoneAttach>,
    mounts: Query<(), With<crate::units::entities::mount::MountChild>>,
    mut live: Local<HashMap<u64, MarkerInst>>,
    trivial: Option<Res<crate::windows::quest::TrivialQuestTracking>>,
) {
    if assets.is_none() {
        return; // no client data: nothing could build
    }
    let trivial = trivial.is_some_and(|t| t.0);
    // Rebuild the whole instance, never part of it (that duplicates the root's cards), when the
    // seat is gone with a rebuilt visual or the slot moved on a mount or dismount, which keeps the
    // seat. The reference re-runs the attach from the mount watch.
    let rebuild: Vec<u64> =
        live.iter()
            .filter(|(&npc, inst)| {
                let Ok(marker) = roots.get(inst.root) else {
                    return false;
                };
                let want = index.0.get(&npc).and_then(|&unit| {
                    overhead_slot(anchors.get(unit).ok()?, mounts.contains(unit))
                });
                let alive = marker.seat.is_some_and(|seat| seats.contains(seat));
                seat_is_stale(marker, alive, want)
            })
            .map(|(&npc, _)| npc)
            .collect();
    for npc in rebuild {
        if let Some(old) = live.remove(&npc) {
            despawn_marker(&mut commands, &roots, old.root);
        }
    }
    let mut desired_by_npc: HashMap<u64, &'static str> = HashMap::new();
    for (&npc, &status) in quest.statuses() {
        if index.0.contains_key(&npc) {
            if let Some(path) = marker_model(status, trivial) {
                desired_by_npc.insert(npc, path);
            }
        }
    }
    for (guid, status) in &fm_status {
        if !status.known && index.0.contains_key(&guid.0) {
            desired_by_npc
                .entry(guid.0)
                .or_insert("Interface\\Buttons\\TalkToMeGreen.m2");
        }
    }
    // Spawn / swap.
    for (&npc, &path) in &desired_by_npc {
        let current = live.get(&npc).map(|m| m.path);
        if current == Some(path) {
            continue;
        }
        if let Some(old) = live.remove(&npc) {
            despawn_marker(&mut commands, &roots, old.root);
        }
        info!("quest_markers: {} over {:#x}", path, npc);
        let root = commands
            .spawn((
                QuestMarkerRoot {
                    npc,
                    handle: asset_server.load::<M2Model>(m2_url(path)),
                    seat: None,
                    slot: None,
                    no_anchor: false,
                    raised: None,
                    drawn: true,
                },
                Transform::IDENTITY,
                Visibility::default(),
            ))
            .id();
        live.insert(npc, MarkerInst { root, path });
    }
    // Prune markers no source wants anymore (status change, unit gone, session clear).
    let stale: Vec<u64> = live
        .keys()
        .filter(|npc| !desired_by_npc.contains_key(npc))
        .copied()
        .collect();
    for npc in stale {
        if let Some(old) = live.remove(&npc) {
            despawn_marker(&mut commands, &roots, old.root);
        }
    }
}

/// [`sync_markers`]' rebuild test for one instance. Unbuilt (`seat: None`) is never stale:
/// [`build_markers`] owns it, and a rebuild would despawn a root still waiting on its M2. A dead
/// seat is stale, and so is a `want` that differs from the built slot; but a `None` want is
/// unreadable this pass (the unit streaming or gone), not a move, or the instance would rebuild
/// every frame its unit's attachment table is out of reach.
fn seat_is_stale(marker: &QuestMarkerRoot, seat_alive: bool, want: Option<u16>) -> bool {
    marker.seat.is_some() && (!seat_alive || (want.is_some() && want != marker.slot))
}

/// Builds a marker once its M2 and its unit's [`BoneAttach`] have both loaded: the seat under the
/// overhead joint with the `!` models' plain meshes, and the `?` models' cards under the root.
/// Latches [`QuestMarkerRoot::no_anchor`] when the body has no overhead point.
fn build_markers(
    mut commands: Commands,
    mut roots: Query<(Entity, &mut QuestMarkerRoot)>,
    m2s: Res<Assets<M2Model>>,
    mut forms: ResMut<benilla_world::model_forms::ModelForms>,
    mut mesh_assets: ResMut<Assets<Mesh>>,
    mut mats: benilla_world::model_render::M2BatchMaterials,
    mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>,
    index: Res<GuidIndex>,
    anchors: Query<&BoneAttach>,
    objects: object::Objects,
    // The overhead joint spawns on first demand (`RigPose::anchor_for`).
    mut poses: Query<&mut benilla_world::rig_anim::RigPose>,
    mounts: Query<(), With<crate::units::entities::mount::MountChild>>,
    time: Res<Time>,
) {
    for (root, mut marker) in &mut roots {
        if marker.seat.is_some() || marker.no_anchor {
            continue;
        }
        let Some(model) = m2s.get(&marker.handle) else {
            continue; // marker M2 still loading
        };
        // Render forms built now, uncapped, like the booths': two tiny models, and a marker a
        // frame late over its questgiver would be seen.
        forms.ensure_now_rigged(&marker.handle, &model.submeshes, &mut mesh_assets);
        // Absent while the unit's model loads, and for good on a unit without one.
        let Some(&unit) = index.0.get(&marker.npc) else {
            continue;
        };
        let anchor = anchors.get(unit).ok();
        let fixed = match anchor {
            Some(_) => None,
            None => objects.fixed_point(unit, &m2s),
        };
        if anchor.is_none() && fixed.is_none() {
            continue;
        }
        // This pass's slot, the reference's pick: 29 while mounted if the body authors it, else 18.
        // Neither: never parented, so invisible, as in the reference.
        let posed = anchor.and_then(|anchor| {
            let slot = overhead_slot(anchor, mounts.contains(unit))?;
            let &(bone, offset) = anchor.points.get(&slot)?;
            let mut pose = poses.get_mut(unit).ok()?;
            let joint = pose.anchor_for(&mut commands, unit, bone)?;
            Some((Some(slot), joint, offset))
        });
        let Some((slot, joint, offset)) = posed.or_else(|| Some((None, unit, fixed?))) else {
            debug!(
                "quest_markers: {:#x} has no overhead attachment (18/29) — marker never parents (invisible, the client's own behavior)",
                marker.npc
            );
            marker.no_anchor = true;
            continue;
        };

        // The seat rides the attach joint's live bone. The `!` models animate through the doodad
        // rail (sequence 0, anim 0); the all-billboard `?` models have nothing to skin.
        let seat_tf = Transform::from_translation(offset);
        let host = model
            .submeshes
            .iter()
            .any(|s| s.billboard.is_none())
            .then(|| benilla_world::doodad_anim::spawn_anim_host(&mut commands, model, seat_tf))
            .flatten();
        // Allocated eagerly: this lane has no draw gate to promote lazily. Slot 0 (table full, or
        // only the bodies' reserve left) falls back to the static mesh below.
        let room = palettes.room_beyond_bodies();
        let marker_slot = host.as_ref().filter(|_| room).map_or(0, |h| {
            benilla_world::rig_palette::RigSkin::allocate_bones(
                &mut palettes,
                h.bones(),
                h.inverse_bindposes.clone(),
            )
            .map_or(0, |rig| {
                let slot = rig.slot;
                commands.entity(h.root).insert(rig);
                slot
            })
        });
        let seat = match &host {
            Some(h) => h.root,
            None => commands.spawn((seat_tf, Visibility::default())).id(),
        };
        commands.entity(seat).insert(MarkerSeat {
            unit,
            scaled_at: None,
        });
        if objects.is_gameobject(unit) {
            commands.entity(seat).insert(object::UprightSeat);
        }
        commands.entity(joint).add_child(seat);
        debug!(
            "quest_markers: {:#x} attached at slot {slot:?} (animated: {})",
            marker.npc,
            host.is_some()
        );

        // The reference arms the animation at status receive; the cards' loop starts here, on
        // the clock `face_billboards` samples.
        let arm_ms = time.elapsed().as_millis() as u32;
        let built = forms.slices(&marker.handle);
        let (stat_forms, skin_forms) = (built.stat, built.skin.unwrap_or(&[]));
        for (pi, sub) in model.submeshes.iter().enumerate() {
            // An ordinary world-lit batch: one steady material, batch order 0 (a `?` is one
            // 353-vertex mesh, not a coplanar stack).
            let Some(material) = mats.steady(sub, sub.texture.clone(), 0) else {
                continue; // no shared light buffer yet
            };
            match &sub.billboard {
                Some(info) => {
                    let sort =
                        M2BatchSort::card(&sub.geometry, seat.to_bits(), SortOrigin::Entity(seat));
                    let child = commands
                        .spawn((
                            Mesh3d(
                                stat_forms
                                    .get(pi)
                                    .map(|(h, _)| h.clone())
                                    .unwrap_or_default(),
                            ),
                            MeshMaterial3d(material),
                            MeshTag(spawn_tag(0, 1.0)),
                            Transform::IDENTITY,
                            BillboardCard::new(info, Transform::IDENTITY)
                                .with_seq_translation(seq_loop(info, ANIM_MARKER_LOW), arm_ms),
                            MarkerCardPivot(info.pivot),
                        ))
                        .id();
                    if let Some(sort) = sort {
                        commands.entity(child).insert(sort.hung_from(unit));
                    }
                    commands.entity(root).add_child(child);
                }
                None => {
                    let sort = M2BatchSort::of(&sub.geometry, seat.to_bits());
                    // Plain geometry under the seat: the skinned twin on the host's palette rig
                    // when the model animates, else the static mesh (capture mode, a full palette).
                    let use_rig = marker_slot != 0;
                    let mesh = if use_rig {
                        skin_forms.get(pi).cloned().unwrap_or_default()
                    } else {
                        stat_forms
                            .get(pi)
                            .map(|(h, _)| h.clone())
                            .unwrap_or_default()
                    };
                    let child = commands
                        .spawn((
                            Mesh3d(mesh),
                            MeshMaterial3d(material),
                            MeshTag(spawn_tag(marker_slot, 1.0)),
                            Transform::IDENTITY,
                        ))
                        .id();
                    if let Some(h) = &host {
                        if use_rig {
                            commands
                                .entity(child)
                                .insert(benilla_world::rig_palette::RigPart(h.root));
                        }
                    }
                    if let Some(sort) = sort {
                        commands.entity(child).insert(sort.hung_from(unit));
                    }
                    commands.entity(seat).add_child(child);
                }
            }
        }
        // `RigFrame`: the host root is a rig inside the unit's anchor subtree, so re-seating the
        // overhead anchor must pose the marker rig again the same frame.
        if let Some(h) = host {
            commands
                .entity(h.root)
                .insert(benilla_world::rig_anim::RigFrame(h.root));
            h.finish(&mut commands);
        }
        marker.seat = Some(seat);
        marker.slot = slot;
    }
}

/// Swaps each built marker between the low (anim 0) and raised (anim 190) bob, the reference's
/// selector (`0x715560`, vtable `+0xc8`, called at bind `0x72575c` and release `0x725887`,
/// `0x7350e1`): raised (`0x7155bb`) while the unit's name record (`[unit+0xb0]`) is showing
/// (`0x7e5150`) or the unit holds a plate (`[unit+0xc38] != 0`, `0x71557f`); otherwise anim 0.
#[allow(clippy::type_complexity)] // a Bevy system: each param is one resource, the app's convention
fn pose_markers(
    plates: Res<Nameplates>,
    vplates: Res<crate::units::vplates::VPlates>,
    index: Res<GuidIndex>,
    m2s: Res<Assets<M2Model>>,
    time: Res<Time>,
    // Optional: a `!` marker's meshes live under the seat, so its root may have no children.
    mut roots: Query<(&mut QuestMarkerRoot, Option<&Children>)>,
    mut cards: Query<&mut BillboardCard, With<MarkerCardPivot>>,
    mut players: Query<&mut benilla_world::rig_anim::AnimPlayer>,
    anim_clock: Option<Res<benilla_world::rig_anim::AnimClock>>,
) {
    let clock = anim_clock.map_or_else(
        || benilla_world::rig_anim::AnimClock::from_time(&time),
        |c| *c,
    );
    for (mut marker, children) in &mut roots {
        let Some(seat) = marker.seat else {
            continue; // not built yet; posed the frame it builds
        };
        let raised = index
            .0
            .get(&marker.npc)
            .is_some_and(|&unit| plates.shows(unit) || vplates.0.contains(&unit));
        if marker.raised == Some(raised) {
            continue;
        }
        let Some(model) = m2s.get(&marker.handle) else {
            continue; // a swap mid-load: retry next frame
        };
        marker.raised = Some(raised);
        let anim_id = if raised {
            ANIM_MARKER_RAISED
        } else {
            ANIM_MARKER_LOW
        };
        debug!(
            "quest_markers: {:#x} pose → anim {anim_id} ({})",
            marker.npc,
            if raised { "raised" } else { "low" }
        );
        let arm_ms = time.elapsed().as_millis() as u32;
        // `?`: re-arm each card's loop from a fresh cursor; a model without the raised band keeps
        // its low bob rather than going still.
        let bob = model
            .submeshes
            .iter()
            .find_map(|s| s.billboard.as_ref())
            .and_then(|info| seq_loop(info, anim_id).or_else(|| seq_loop(info, ANIM_MARKER_LOW)));
        for &child in children.into_iter().flatten() {
            if let Ok(mut card) = cards.get_mut(child) {
                card.arm_seq_translation(bob.clone(), arm_ms);
            }
        }
        // `!`: switch the clip on the anim host, which is the seat entity.
        if let Ok(mut player) = players.get_mut(seat) {
            if let Some((anims, clip_idx)) = model
                .animations
                .as_ref()
                .and_then(|a| a.find_index(anim_id).map(|i| (a, i)))
            {
                let clip = &anims.clips[clip_idx as usize];
                player.arm_bone(
                    0,
                    clip_idx,
                    clip,
                    benilla_world::rig_anim::ArmParams {
                        requested_id: Some(anim_id),
                        blend: false,
                        ..Default::default()
                    },
                    &clock,
                );
            }
        }
    }
}

/// Draws the markers only while the UI is not hidden, a new one included (`0x745e4a`), and moves
/// them as the flag does (`0x517c03`). The root holds the billboard cards, the seat the rest.
fn show_markers(
    mut commands: Commands,
    world_ui: Res<crate::ui_host::script::WorldUiShown>,
    mut roots: Query<(Entity, &mut QuestMarkerRoot)>,
) {
    for (root, mut marker) in &mut roots {
        let Some(seat) = marker.seat else {
            continue; // nothing built to draw
        };
        if marker.drawn == world_ui.0 {
            continue;
        }
        marker.drawn = world_ui.0;
        let visibility = if world_ui.0 {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        for entity in [root, seat] {
            if let Ok(mut e) = commands.get_entity(entity) {
                e.insert(visibility);
            }
        }
    }
}

/// Bakes a unit's seat with its `S/L` (`0x7444e0`) at attach and again as the unit's scale moves
/// (`0x724e06`, `0x724e4b`), when it changes by more than [`SCALE_STEP`]. 12340 writes nothing for
/// a result of 1 either (`0x744580`), a bug we do not copy (docs/DEVIATIONS.md, "Bugs in 12340").
///
/// Deviation: we wait for the joint to be placed, so the marker is always constant size. The
/// reference reads the parent's `model+0xbc` as it stands at attach, and a parent still at its
/// constructor identity (a body still streaming, or a mount model pending) leaves the marker
/// unscaled and proportional to the NPC for good. We keep the settled read because it is
/// deterministic and is what the reference shows over a placed NPC.
#[allow(clippy::type_complexity)]
fn bake_seat_scale(
    mut commands: Commands,
    mut seats: Query<(Entity, &mut MarkerSeat, &ChildOf, &Transform), Without<object::UprightSeat>>,
    placed: Query<&GlobalTransform, Without<MarkerSeat>>,
    units: Query<(
        &benilla_session::net::NetEntity,
        Option<&crate::units::entities::model_scale::ModelScale>,
    )>,
    creatures: Option<Res<crate::units::entities::Creatures>>,
) {
    for (entity, mut seat, parent, tf) in &mut seats {
        let (Ok(joint), Ok(body)) = (placed.get(parent.parent()), placed.get(seat.unit)) else {
            continue;
        };
        let at = body.affine().matrix3.x_axis.length();
        // A turn moves the length by rounding alone.
        if seat.scaled_at.is_some_and(|was| (was - at).abs() < 1e-3) {
            continue;
        }
        let l = joint.affine().matrix3.x_axis.length();
        if l <= 0.0 {
            continue; // not placed yet: retry next frame
        }
        // The stand height (`0x717ad0`), 0 without model data.
        let height = units.get(seat.unit).map_or(0.0, |(net, model)| {
            creatures
                .as_deref()
                .zip(net.display_id)
                .and_then(|(c, id)| c.stand_height(id))
                .unwrap_or(0.0)
                * crate::units::entities::model_scale::true_scale(net, model)
        });
        let scale = tall_scale(height) / l;
        if (scale - tf.scale.x).abs() > SCALE_STEP {
            commands
                .entity(entity)
                .insert(tf.with_scale(Vec3::splat(scale)));
        }
        seat.scaled_at = Some(at);
    }
}

/// Re-seats every card from its seat's world placement. Runs in PostUpdate after the animate,
/// ahead of the scene's [`benilla_world::billboard::BillboardPlace`], so a card
/// rides the same frame's seat.
fn re_seat_cards(
    seats: Query<&GlobalTransform, With<MarkerSeat>>,
    roots: Query<(&QuestMarkerRoot, &Children)>,
    mut cards: Query<(&mut BillboardCard, &MarkerCardPivot)>,
) {
    for (marker, children) in &roots {
        let Some(seat_e) = marker.seat else { continue };
        let Ok(seat_global) = seats.get(seat_e) else {
            continue;
        };
        let placement = seat_global.compute_transform();
        for &child in children {
            if let Ok((mut card, pivot)) = cards.get_mut(child) {
                if !card.is_placed_at(placement, pivot.0) {
                    card.re_place(placement, pivot.0);
                }
            }
        }
    }
}

pub(crate) struct QuestMarkersPlugin;

impl Plugin for QuestMarkersPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (
                // In the poll, before the unit feed, which reads the giver it writes for
                // `"questnpc"`.
                query_statuses
                    .in_set(crate::game_loop::NetStep::Handlers)
                    .before(crate::windows::unit::UnitFeed),
                // After the UI's calls land, as the booths: the markers draw what the tick read, in
                // the objects' display (`0x4d4b30` at `0x4faa74`).
                (
                    sync_markers,
                    build_markers,
                    show_markers,
                    pose_markers,
                    object::bake_upright_seats,
                    bake_seat_scale,
                )
                    .chain()
                    .in_set(crate::game_loop::WorldStep::Objects)
                    // On the unit's display as its walk left it: its body, rig and pose, the
                    // marker riding its attach joint as the unit's attached model (`0x745da0`).
                    .in_set(crate::units::entities::DisplayReadSet)
                    .after(crate::units::blob_shadow::BlobShadowSet),
            ),
        )
        .add_systems(
            PostUpdate,
            // The model animate's attachments (`0x82e550` at `0x830956`): the marker on its seat,
            // ahead of the cards faced off it.
            re_seat_cards
                .in_set(crate::game_loop::PostPaint::Scene)
                .after(bevy::transform::TransformSystems::Propagate)
                .before(benilla_world::model_render::ModelVisSet)
                .before(benilla_world::schedule::SceneStep::Pose),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(seat: Option<Entity>, slot: Option<u16>) -> QuestMarkerRoot {
        QuestMarkerRoot {
            npc: 0xdead,
            handle: Handle::default(),
            seat,
            slot,
            no_anchor: false,
            raised: None,
            drawn: true,
        }
    }

    /// A mount keeps the rider's visual and so the seat, so only this comparison sees the slot move
    /// between 18 and 29. The quest status icon table (`0xa34f5c`) maps the low-level statuses to
    /// rows 1-3 of the file table (`0xadaca0`), shown only while the low-level quest type is
    /// tracked.
    #[test]
    fn low_level_markers_show_only_under_trivial_quest_tracking() {
        for status in 2..=4 {
            assert_eq!(marker_model(status, false), None, "status {status}");
        }
        assert_eq!(
            marker_model(2, true),
            Some("Interface\\Buttons\\TalkToMe.m2")
        );
        assert_eq!(
            marker_model(3, true),
            Some("Interface\\Buttons\\TalkToMeQuestion_LTBlue.m2")
        );
        assert_eq!(
            marker_model(4, true),
            Some("Interface\\Buttons\\TalkToMeBlue.m2")
        );
        assert_eq!(marker_model(8, false), marker_model(8, true));
    }

    #[test]
    fn a_seat_goes_stale_when_its_slot_moves_but_never_on_a_reading_it_could_not_take() {
        let built_at_18 = root(
            Some(Entity::from_raw_u32(1).expect("a valid entity id")),
            Some(18),
        );
        assert!(
            seat_is_stale(&built_at_18, true, Some(29)),
            "the unit mounted — the seat hangs at 18 and nothing else would notice"
        );
        assert!(!seat_is_stale(&built_at_18, true, Some(18)), "settled");
        assert!(
            !seat_is_stale(&built_at_18, true, None),
            "the attachment table was unreadable this pass — not a move; churning on it would \
             rebuild the instance every frame a unit is out of reach"
        );
        assert!(
            seat_is_stale(&built_at_18, false, Some(18)),
            "the seat entity is gone — the visual was rebuilt out from under it"
        );

        // Unbuilt is never stale, even with the seat reported dead: it has none.
        let unbuilt = root(None, None);
        assert!(!seat_is_stale(&unbuilt, false, Some(29)));
        assert!(!seat_is_stale(&unbuilt, true, Some(29)));
    }

    /// A unit's seat hung under a joint placed at `scale` with it.
    fn hung(app: &mut App, scale: f32, seat_tf: Transform) -> (Entity, Entity, Entity) {
        let placed = GlobalTransform::from(Transform::from_scale(Vec3::splat(scale)));
        let unit = app.world_mut().spawn(placed).id();
        let joint = app.world_mut().spawn(placed).id();
        let marker = MarkerSeat {
            unit,
            scaled_at: None,
        };
        let seat = app
            .world_mut()
            .spawn((marker, seat_tf, ChildOf(joint)))
            .id();
        (unit, joint, seat)
    }

    fn seat_scale(app: &App, seat: Entity) -> Vec3 {
        app.world().entity(seat).get::<Transform>().unwrap().scale
    }

    /// `1/L` baked at attach and again as the unit's scale moves (`0x724e06`), not as its joint's
    /// alone does, in steps past 0.01 (`0x744601`).
    #[test]
    fn a_seats_counter_scale_follows_its_units_scale() {
        let mut app = App::new();
        app.add_systems(Update, bake_seat_scale);
        let (unit, joint, seat) = hung(&mut app, 2.0, Transform::IDENTITY);
        app.update();
        assert_eq!(seat_scale(&app, seat), Vec3::splat(0.5), "1/L at attach");

        let quadruple = GlobalTransform::from(Transform::from_scale(Vec3::splat(4.0)));
        app.world_mut().entity_mut(joint).insert(quadruple);
        app.update();
        assert_eq!(seat_scale(&app, seat), Vec3::splat(0.5), "an animated bone");
        app.world_mut().entity_mut(unit).insert(quadruple);
        app.update();
        assert_eq!(seat_scale(&app, seat), Vec3::splat(0.25), "the unit grew");
        for e in [joint, unit] {
            app.world_mut()
                .entity_mut(e)
                .insert(GlobalTransform::IDENTITY);
        }
        app.update();
        assert_eq!(seat_scale(&app, seat), Vec3::ONE, "and shrank to 1");

        for (grown, want) in [(1.005, 1.0), (1.25, 0.8)] {
            for e in [joint, unit] {
                let at = Transform::from_scale(Vec3::splat(grown));
                app.world_mut()
                    .entity_mut(e)
                    .insert(GlobalTransform::from(at));
            }
            app.update();
            let got = seat_scale(&app, seat).x;
            assert!((got - want).abs() < 1e-6, "{grown}: {got}");
        }
    }

    /// A unit past 4 yards of stand height wears its marker at three eighths of it (`0x7e5420`).
    #[test]
    fn a_tall_units_marker_grows_with_its_stand_height() {
        let mut app = App::new();
        let boxed = |id, top| (id, 0.0, [[0.0; 3], [0.0, 0.0, top]]);
        app.insert_resource(crate::units::entities::Creatures::from_catalog(
            benilla_formats::CreatureCatalog::from_geo_boxes([boxed(1, 2.0), boxed(2, 4.0)]),
        ))
        .add_systems(Update, bake_seat_scale);
        // At scale 2: 4 yards is not past 4, 8 yards is.
        for (display, want) in [(1, 1.0), (2, 3.0)] {
            let (unit, _, seat) = hung(&mut app, 2.0, Transform::IDENTITY);
            app.world_mut()
                .entity_mut(unit)
                .insert(benilla_session::net::NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: Some(display),
                    scale: 2.0,
                });
            app.update();
            assert_eq!(seat_scale(&app, seat) * 2.0, Vec3::splat(want), "{display}");
        }
    }

    /// The flag hides a built marker's cards and its seat, and brings them back (`0x745140`).
    #[test]
    fn a_hidden_ui_hides_the_markers() {
        let mut app = App::new();
        app.init_resource::<crate::ui_host::script::WorldUiShown>()
            .add_systems(Update, show_markers);
        let seat = app.world_mut().spawn(Visibility::default()).id();
        let marker = app
            .world_mut()
            .spawn((root(Some(seat), Some(18)), Visibility::default()))
            .id();
        for shown in [true, false, true] {
            app.world_mut()
                .resource_mut::<crate::ui_host::script::WorldUiShown>()
                .0 = shown;
            app.update();
            for entity in [marker, seat] {
                assert_eq!(
                    app.world().get::<Visibility>(entity) != Some(&Visibility::Hidden),
                    shown
                );
            }
        }
    }

    /// A mark hangs from its unit's model (`0x719395`): its batches and cards rank in the unit's
    /// transparent order.
    #[test]
    fn a_marks_batches_rank_in_its_units_order() {
        let info = benilla_assets::BillboardInfo {
            bone: 0,
            pivot: Vec3::ZERO,
            kind: benilla_formats::BillboardKind::Spherical,
            scale_anim: None,
            seq_translations: Vec::new(),
        };
        let submesh = |billboard: Option<benilla_assets::BillboardInfo>| {
            let geometry = benilla_formats::RenderSubmesh {
                positions: vec![[0.0; 3]; 3],
                normals: vec![[0.0, 0.0, 1.0]; 3],
                uvs: vec![[0.0; 2]; 3],
                indices: vec![0, 1, 2],
                joints: vec![[0; 4]; 3],
                weights: vec![[1.0, 0.0, 0.0, 0.0]; 3],
                sort: Some(benilla_formats::BatchSort::default()),
                ..Default::default()
            };
            benilla_assets::ModelSubmesh {
                geometry: std::sync::Arc::new(geometry),
                texture: None,
                texture2: None,
                skin_slot: None,
                geoset_id: 0,
                char_slot: None,
                blend: benilla_formats::ModelBlend::Opaque,
                two_sided: false,
                interior: false,
                emissive: false,
                icon_slot: false,
                sidn: None,
                window: false,
                additive: false,
                env_map: false,
                no_depth_write: false,
                no_depth_test: false,
                fog_policy: benilla_formats::FogPolicy::Scene,
                billboard,
                alpha_anim: None,
                uv_anim: None,
                uv_seq: None,
                uv_rot_seq: None,
                uv_scale_seq: None,
                rgb_anim: None,
                rgb_seq: None,
                wmo_batch: None,
                ground_quad: None,
            }
        };
        let model = M2Model {
            submeshes: vec![submesh(None), submesh(Some(info))],
            bounds: None,
            collision: None,
            hull: Default::default(),
            emitters: Vec::new(),
            ribbons: Vec::new(),
            lights: Vec::new(),
            skeleton: Default::default(),
            inverse_bindposes: Handle::default(),
            animations: None,
            first_seq_span: None,
            idle_seq_bounds: None,
            sequences: Vec::new(),
            attachments: Vec::new(),
            attachment_visibility: Default::default(),
            markers: Vec::new(),
            portrait_camera: None,
            portrait_camera_rejected: false,
            camera0: None,
            pane_camera: None,
            cameras: Vec::new(),
            string_anchors: None,
            cch_marker: None,
            global_flags: 0,
        };
        // A noop device backs the light buffer, which nothing here draws.
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let light = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_asset::<M2Model>()
            .init_asset::<benilla_assets::materials::WowModelMaterial>()
            .init_resource::<benilla_world::model_forms::ModelForms>()
            .init_resource::<benilla_world::model_render::ModelMaterials>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>()
            .init_resource::<GuidIndex>()
            .insert_resource(benilla_world::lighting::SharedLightBuffer(light.into()))
            .add_systems(Update, build_markers);
        let handle = app.world_mut().resource_mut::<Assets<M2Model>>().add(model);
        let skeleton = benilla_assets::ModelSkeleton {
            joints: vec![benilla_assets::ModelJoint {
                parent: -1,
                local_translation: Vec3::ZERO,
                billboard: None,
                parent_arm: None,
            }],
            ..Default::default()
        };
        let world = app.world_mut();
        let unit = world
            .spawn((
                BoneAttach {
                    points: HashMap::from([(18, (0, Vec3::Y))]),
                    markers: HashMap::new(),
                },
                Transform::default(),
                Visibility::default(),
            ))
            .id();
        world
            .entity_mut(unit)
            .insert(benilla_world::rig_anim::RigPose::new(unit, &skeleton));
        world.resource_mut::<GuidIndex>().0.insert(0xdead, unit);
        world.spawn((
            QuestMarkerRoot {
                handle,
                ..root(None, None)
            },
            Transform::IDENTITY,
            Visibility::default(),
        ));
        app.update();
        let sorts: Vec<M2BatchSort> = app
            .world_mut()
            .query::<&M2BatchSort>()
            .iter(app.world())
            .copied()
            .collect();
        assert_eq!(sorts.len(), 2, "a batch and a card");
        for sort in sorts {
            assert_eq!(sort.group, unit.to_bits());
            assert!(
                matches!(sort.origin, SortOrigin::Host(e) | SortOrigin::Entity(e) if e == unit)
            );
        }
    }
}
