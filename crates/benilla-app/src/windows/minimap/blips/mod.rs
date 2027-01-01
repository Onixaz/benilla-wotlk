//! The minimap blip layer: AreaPOI landmarks, quest and tracking dots, rim arrows and the hover
//! tooltip.
//!
//! Landmarks:
//! - Candidates: `ContinentID` is the current map and `Flags & 1`, no faction or importance gate.
//!   A row at (0, 0), or with a `WorldStateID` whose state reads 0, is neither drawn nor ranked
//!   (`0x7f44a0`).
//! - In range (`d / viewRadius ≤ 0.8`): the `POIIcons.blp` cell of `Icon[state − 1]` (the first
//!   without a world state or outside 1 to 9), only for rows with `Flags & 2`; other rows draw
//!   nothing.
//! - Out of range within 694.444 yd: the first 3 by (`Importance` signed ascending, distance),
//!   on the 0.8 rim, each rotated to point at its POI in its source's art ([`RimArrow`]).
//!   Indoors only the quest point's, the gossip POI's, the corpse's and `Flags & 0x100` rows'
//!   arrows draw; the others keep their ranked slots hidden (`0x57d860`, `0x7f4b60`).
//! - Static slot 0 is the selected quest's template point ([`crate::windows::quest_log`]): no
//!   `Flags`, so it shows only as a gold rim arrow, named by the quest's title.
//!
//! The object blips are [`dots`]': the town tracking type, quest status, an unlearned flight
//! master and the tracking masks each give a cell of `ObjectIcons.blp`, culled at 0.8 of the view
//! radius and drawn after the group dots and vehicles; the rim arrows follow, and the player
//! arrow tops them all (`0x581e80`, `0x5832c0`).
//!
//! Blip sizes are frozen once by the minimap frame's constructor against a 140.8-px basis.
//!
//! Not built: the per-source rim-arrow z-order (bottom to top landmark, party, quest, gossip,
//! corpse, from `+0x48` as a frame-level offset), which is unsettled.
//!
//! Deviation: blips re-project every frame, where the reference rebuilds them about once a second
//! (`0x581e80`), because that staleness is a throttle quirk.
//!
//! The cross-interior grey (`0xffb0b0b0`) comes from an indoor-containment mismatch; the
//! reference's compare is untraced. The tooltip sits at the cursor; its exact seat is untraced,
//! since the reference's tooltip builder gives only its content.

mod dots;
mod vehicles;

pub(super) use dots::{emit_group_dots, emit_object_blips, BlipWorld, ClassMemo, SelfTracking};
pub(super) use vehicles::{
    emit_vehicle_blips, select_vehicles, tracked_vehicles, TrackedVehicle, VehicleSelection,
    RIDING_ARROW_ALPHA, VEHICLE_ICONS,
};

use bevy::math::Rect;
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use benilla_assets::coords::bevy_to_wow;
use benilla_formats::AreaPoi;
use benilla_ui::script::{MinimapTrackAsk, UiScript};

use crate::game_world::go_templates::GameObjectTemplates;
use crate::ui_host::pass::{UiQuad, UiQuads, UvRect};
use crate::units::names::NameCache;
use benilla_session::net::{
    Embodied, Guid, GuidIndex, NetCommands, NetEntity, ObjectStore, SelfPlayer,
};

/// The landmark rank radius in yards.
const LANDMARK_RANK_YD: f32 = 694.444;
/// The in-range split and the rim radius as a fraction of the half-disc.
const BLIP_EDGE_RATIO: f32 = 0.8;
/// AreaPOI `Flags` bit 0, the candidacy gate.
const FLAG_CANDIDATE: u32 = 0x1;
/// AreaPOI `Flags` bit 1, draw the in-range icon.
const FLAG_IN_RANGE_ICON: u32 = 0x2;
/// AreaPOI `Flags` bit 8, keep the rim arrow indoors (`0x7f4b60`).
const FLAG_ALWAYS_SHOWN: u32 = 0x100;
/// The basis every blip size is frozen against: the stock 140-unit widget at 140.8 px on the
/// 1024×768 screen, computed once by the minimap frame's constructor.
pub(super) const BLIP_BASIS_PX: f32 = 140.8;
/// The player arrow's art, on the minimap and the world map, whose stock `WorldMapFrame.lua`
/// `SetModel`s a pane to the same M2.
pub(crate) const PLAYER_ARROW_TEXTURE: &str = "Interface\\Minimap\\MinimapArrow";
/// Every rim arrow's art: the landmark pass (`0x57d860`) and the group passes (`0x580ae0`,
/// `0x580ec0`) draw their flat texture on one quad, `0.045` of the screen height × 1.6667
/// (`0x57ded7`), 57.6 px on the 140.8-px basis, its uv square turned about the centre with
/// corners at radius 1, so the art fills `1/√2` of it.
const RIM_ARROW_PX: f32 = 57.6 * std::f32::consts::FRAC_1_SQRT_2;
/// The raid roster's capacity (`0x7f4390`).
const RAID_ROWS_MAX: usize = 40;

/// Which rim-arrow texture a blip source draws. The minimap creates the four flat textures once
/// (`0x5832f0`); the landmark pass picks the corpse arrow for dynamic slot 2, the plain arrow for
/// a DBC row, and the guide arrow for every other slot (`0x57d860`). `Rotating-MinimapArrow.m2`
/// lights the same four, one per sequence (`AnimationData.dbc` 165 `GroupArrow`, 166 `Arrow`, 167
/// `CorpseArrow`, 168 `GuideArrow`), which the test checks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RimArrow {
    /// An `AreaPOI.dbc` landmark: sequence `0xa6`, `+0x48 == -2`, the white one.
    Landmark,
    /// A party or raid member, or your pet: sequence `0xa5`.
    Group,
    /// Your own corpse, dynamic slot 2: sequence `0xa7`.
    Corpse,
    /// The selected quest's point, the guard's directions ([`crate::game_world::poi_marker`]) and
    /// the release graveyard, static slots 0, 1 and 3: sequence `0xa8`, gold.
    Guide,
}

impl RimArrow {
    /// The `AnimationData.dbc` sequence the reference plays for this art; the test checks the
    /// model against it.
    #[cfg(test)]
    pub(crate) const fn anim_id(self) -> u16 {
        match self {
            Self::Group => 0xa5,
            Self::Landmark => 0xa6,
            Self::Corpse => 0xa7,
            Self::Guide => 0xa8,
        }
    }

    /// The `.blp` that sequence lights.
    pub(crate) const fn texture(self) -> &'static str {
        match self {
            Self::Landmark => "Interface\\Minimap\\Rotating-MinimapArrow",
            Self::Group => "Interface\\Minimap\\Rotating-MinimapGroupArrow",
            Self::Corpse => "Interface\\Minimap\\Rotating-MinimapCorpseArrow",
            Self::Guide => "Interface\\Minimap\\Rotating-MinimapGuideArrow",
        }
    }

    /// The four, in [`RimArrowArt`]'s slot order.
    pub(crate) const ALL: [Self; 4] = [Self::Landmark, Self::Group, Self::Corpse, Self::Guide];
}

/// The four rim-arrow textures; a missing one draws no arrow for its source, never another's.
#[derive(Default)]
pub(crate) struct RimArrowArt([Option<Handle<Image>>; 4]);

impl RimArrowArt {
    pub(crate) fn set(&mut self, kind: RimArrow, tex: Option<Handle<Image>>) {
        self.0[kind as usize] = tex;
    }

    pub(super) fn get(&self, kind: RimArrow) -> Option<&Handle<Image>> {
        self.0[kind as usize].as_ref()
    }
}
/// An in-range POI icon's quad, 16 px (frozen by the constructor), the corpse's too (`0x5827e2`).
const POI_ICON_PX: f32 = 16.0;
/// A rim arrow's hover reach on each axis from its centre: `0.005` of the screen height in device
/// units at the frame's scale (`0x57c720`), 6.4 px on the 140.8-px basis.
const ARROW_HOVER_PX: f32 = 6.4;

/// One hit box on a list the last draw built, as an offset from the frame's centre: the track
/// update adds the frame's rect at the call (`0x57c7e9`) and tests the event's cursor against it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum BlipHit {
    /// A quad's box, edges included.
    Quad(Rect),
    /// A rim arrow's centre, hovered strictly inside `reach` on each axis.
    Arrow { at: Vec2, reach: f32 },
}

impl BlipHit {
    fn contains(self, c: Vec2) -> bool {
        match self {
            Self::Quad(r) => r.contains(c),
            Self::Arrow { at, reach } => (c.x - at.x).abs() < reach && (c.y - at.y).abs() < reach,
        }
    }
}

/// One object blip on the last draw's object lists: its box, type and enumeration order, and
/// what its hover entry reads at the call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ObjectBlipHit {
    pub(super) hit: BlipHit,
    pub(super) blip: dots::Blip,
    pub(super) order: usize,
    pub(super) guid: u64,
    pub(super) grey: bool,
    /// The creature entry whose subname a tracked trainer's title line reads.
    pub(super) title_entry: Option<u32>,
}

/// The blip lists the last draw built, which the track update tests the current cursor against
/// (`0x57c720`), each in its draw order: the landmarks (`0xbf5fb8`, re-iconed at `0x5824a4` only
/// on a change the POI update reports, `0x58248d`, and kept past it to `0x582511` otherwise), the directions (`0xbf8088`, built at `0x57d8de`), the party and raid slots
/// (`0xbf8208`, `0xbf8398`, filled at `0x580b2a`, `0x580ee0`) and the object arrays (`0xbf8098`,
/// emptied at `0x582a8c`-`0x582aa5`, filled through `0x57fb1e` and `0x582f5d`-`0x582fda`). A draw
/// that returns at its head keeps them (`0x581e96`, `0x581f26`, `0x581f51`); the world leave
/// frees the landmarks and the object arrays (`0x57fc5b`, `0x57fc6d`-`0x57fc99`).
#[derive(Resource, Default, Clone, Debug, PartialEq)]
pub(crate) struct MinimapBlipLists {
    pub(super) directions: Vec<(BlipHit, String)>,
    pub(super) party: Vec<(BlipHit, String)>,
    pub(super) raid: Vec<(BlipHit, String)>,
    pub(super) landmarks: Vec<(BlipHit, String)>,
    /// The group dots, which head the object half of the hover (`0x57c720`).
    pub(super) group_dots: Vec<(BlipHit, HoverName)>,
    pub(super) objects: Vec<ObjectBlipHit>,
    /// The kept landmark icons (`0xbf5fc0`, `+0x0`), one per in-range row, re-read only on a
    /// change (`0x58248d`): a full draw does not empty them.
    pub(super) landmark_icons: Vec<u32>,
    /// Each candidate's state at the last change, the POI update's in-range and rim words
    /// (`0xd39604`, `0xd39610`) and the world state a placed row reads (`0x7f4810`).
    pub(super) landmark_states: Vec<(u8, i32)>,
}

impl MinimapBlipLists {
    /// The world leave's frees (`0x57fc5b`, `0x57fc6d`-`0x57fc99`): the landmarks and the object
    /// arrays, the group dots among them; the direction, party and raid lists stay.
    pub(crate) fn leave_world(&mut self) {
        self.landmarks.clear();
        self.landmark_icons.clear();
        // The world entry zeroes the states (`0x7f6856`, `0x7f6870`), so its first draw re-icons.
        self.landmark_states.clear();
        self.group_dots.clear();
        self.objects.clear();
    }

    /// One landmark named `name` over the whole frame, for a pin that a draw kept or rebuilt
    /// the lists.
    #[cfg(test)]
    pub(crate) fn one_landmark(name: &str) -> Self {
        let all = BlipHit::Quad(Rect::from_center_size(Vec2::ZERO, Vec2::splat(1e6)));
        Self::one_landmark_at(all, name)
    }

    /// One landmark named `name` hovering at `hit`.
    #[cfg(test)]
    pub(crate) fn one_landmark_at(hit: BlipHit, name: &str) -> Self {
        Self {
            landmarks: vec![(hit, name.to_string())],
            ..Self::default()
        }
    }

    /// Empty every list, keeping the allocations for the next draw.
    pub(super) fn clear(&mut self) {
        self.directions.clear();
        self.party.clear();
        self.raid.clear();
        self.landmarks.clear();
        self.group_dots.clear();
        self.objects.clear();
    }

    /// The hovered set at `cursor`, an offset from the frame's centre: each list's positions under
    /// it, the masks the track update compares (`0x57d050`-`0x57d0a6`). A group dot or object
    /// blip under the cursor joins only when `named` finds its guid a name (`0x57cad1`-`0x57cb24`);
    /// one off it is never named (`0x57ca74`-`0x57cab6`).
    pub(super) fn hovered_set(&self, cursor: Vec2, named: impl Fn(u64) -> bool) -> MinimapHoverSet {
        fn under<T>(
            list: &[T],
            hit: impl Fn(&T) -> BlipHit,
            gate: impl Fn(&T) -> bool,
            c: Vec2,
        ) -> Vec<usize> {
            (0..list.len())
                .filter(|&i| hit(&list[i]).contains(c) && gate(&list[i]))
                .collect()
        }
        let dot = |e: &(BlipHit, HoverName)| match e.1 {
            HoverName::Guid(g) => named(g),
            _ => true,
        };
        MinimapHoverSet([
            under(&self.directions, |e| e.0, |_| true, cursor),
            under(&self.party, |e| e.0, |_| true, cursor),
            under(&self.raid, |e| e.0, |_| true, cursor),
            under(&self.landmarks, |e| e.0, |_| true, cursor),
            under(&self.group_dots, |e| e.0, dot, cursor),
            under(&self.objects, |o| o.hit, |o| named(o.guid), cursor),
        ])
    }

    /// The track update's walk (`0x57c720`): every entry under `cursor`, an offset from the
    /// frame's centre. An object names itself by its template when it has one, and a tracked
    /// trainer reads its title, both at the call.
    pub(super) fn hovered(
        &self,
        cursor: Vec2,
        template_name: impl Fn(u64) -> Option<String>,
        subname: impl Fn(u32) -> Option<String>,
    ) -> MinimapBlipHover {
        let names = |list: &[(BlipHit, String)]| -> Vec<String> {
            list.iter()
                .filter(|(h, _)| h.contains(cursor))
                .map(|(_, n)| n.clone())
                .collect()
        };
        let mut objects: Vec<ObjectHover> = self
            .group_dots
            .iter()
            .filter(|(h, _)| h.contains(cursor))
            .map(|(_, name)| ObjectHover {
                name: name.clone(),
                grey: false,
                flight_master: false,
                title: None,
            })
            .collect();
        let hovered = self
            .objects
            .iter()
            .filter(|o| o.hit.contains(cursor))
            .map(|o| {
                let name = match template_name(o.guid) {
                    Some(n) => HoverName::Known(n),
                    None => HoverName::Guid(o.guid),
                };
                (
                    o.blip,
                    o.order,
                    ObjectHover {
                        name,
                        grey: o.grey,
                        flight_master: o.blip == dots::Blip::Interact,
                        title: o.title_entry.and_then(&subname),
                    },
                )
            })
            .collect();
        objects.extend(dots::hover_order(hovered));
        MinimapBlipHover {
            directions: names(&self.directions),
            party: names(&self.party),
            raid: names(&self.raid),
            landmarks: names(&self.landmarks),
            objects,
        }
    }
}

/// Every blip under the cursor at the track update, in each list's draw order; the tooltip lists
/// them all (`0x57c720`).
#[derive(Default, Clone, Debug, PartialEq)]
pub(crate) struct MinimapBlipHover {
    /// The landmark rim arrows' names.
    pub(crate) directions: Vec<String>,
    /// The party rim arrows' member names.
    pub(crate) party: Vec<String>,
    /// The raid rim arrows' member names.
    pub(crate) raid: Vec<String>,
    /// The in-range landmark icons' names.
    pub(crate) landmarks: Vec<String>,
    /// The object blips.
    pub(crate) objects: Vec<ObjectHover>,
}

/// One hovered object blip: its name, whether it drew grey, whether it is an unknown flight
/// master's, and a tracked trainer's title.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ObjectHover {
    pub(crate) name: HoverName,
    pub(crate) grey: bool,
    pub(crate) flight_master: bool,
    pub(crate) title: Option<String>,
}

/// How a hovered blip names itself: a unit through the name cache, a GameObject by its template.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum HoverName {
    Guid(u64),
    Known(String),
}

/// The blip layer's system inputs, tupled to keep `emit_minimap` under Bevy's 16-parameter cap.
pub(super) type BlipInputs<'w, 's> = (
    Res<'w, crate::windows::quest::QuestStatuses>,
    Res<'w, GuidIndex>,
    Query<'w, 's, &'static GlobalTransform, With<NetEntity>>,
    ResMut<'w, MinimapBlipLists>,
    Res<'w, crate::windows::party::GroupState>,
    TrackedCandidates<'w, 's>,
    Query<'w, 's, (&'static ObjectStore, &'static Guid), With<SelfPlayer>>,
    (
        Res<'w, NameCache>,
        Res<'w, GameObjectTemplates>,
        Option<Res<'w, crate::game_world::go_templates::Locks>>,
        Option<Res<'w, crate::target::Factions>>,
        Res<'w, benilla_session::net::Reputations>,
    ),
    // Mutable: the update expires and clears it (`0x7f5bdc`, `0x7f64f3`).
    ResMut<'w, crate::game_world::poi_marker::PoiMarker>,
    // The landmark rows and the world states that gate them.
    (
        Option<Res<'w, crate::game_world::area_poi::AreaPoiRes>>,
        Option<Res<'w, crate::game_world::world_state::WorldStates>>,
    ),
    Option<NonSend<'w, UiScript>>,
    VehicleInputs<'w, 's>,
);

/// The vehicle pass's inputs: the streamed vehicles, their tables, our own seat, a scratch list
/// kept across frames, and the battlefield vehicle list with the guids it names.
pub(super) type VehicleInputs<'w, 's> = (
    Query<
        'w,
        's,
        (
            &'static crate::units::vehicle::Vehicle,
            &'static GlobalTransform,
            &'static ObjectStore,
        ),
    >,
    Res<'w, crate::units::vehicle::VehicleTables>,
    Query<'w, 's, &'static crate::units::vehicle::Passenger, With<SelfPlayer>>,
    Local<'s, Vec<TrackedVehicle>>,
    Res<'w, crate::units::vehicle::TrackedVehicles>,
    Res<'w, benilla_session::net::GuidIndex>,
);

/// Every streamed object the classifier considers; our own avatar is the arrow, never a dot.
pub(super) type TrackedCandidates<'w, 's> = Query<
    'w,
    's,
    (
        &'static Guid,
        &'static NetEntity,
        &'static GlobalTransform,
        // A `Ref`, so a still object's classification can be kept ([`ClassMemo`]).
        Option<Ref<'static, ObjectStore>>,
        Option<&'static crate::windows::taxi::FlightMasterStatus>,
    ),
    Without<Embodied>,
>;

/// The frame geometry the blip emitters draw in; `wx`, `wy` are the player's position.
pub(super) struct BlipCtx {
    pub(super) center: Vec2,
    pub(super) side: f32,
    pub(super) px_per_yd: f32,
    /// The live view radius in yards: the in-range split's denominator and the dot cull.
    pub(super) radius_yd: f32,
    pub(super) z: u64,
    pub(super) alpha: f32,
    pub(super) wx: f32,
    pub(super) wy: f32,
    /// The map's clockwise turn, the facing under `rotateMinimap` and 0 north up.
    pub(super) turn: f32,
}

impl BlipCtx {
    /// A drawn quad's box as the lists keep it, an offset from the frame's centre.
    pub(super) fn hit(&self, rect: Rect) -> BlipHit {
        BlipHit::Quad(Rect::from_center_size(
            rect.center() - self.center,
            rect.size(),
        ))
    }

    /// A rim arrow's hover box about its centre (`0x57c720`), a box much smaller than its art.
    fn arrow_hit(&self, at: Vec2) -> BlipHit {
        BlipHit::Arrow {
            at: at - self.center,
            reach: self.side * (ARROW_HOVER_PX / BLIP_BASIS_PX),
        }
    }

    /// A WoW world point's screen offset from the widget centre: north up (+X up, +Y left), then
    /// turned with the map (`point *= rotation`, `0x5803de`).
    pub(super) fn offset(&self, w: [f32; 3]) -> Vec2 {
        super::turn_offset(
            Vec2::new(
                (self.wy - w[1]) * self.px_per_yd,
                -(w[0] - self.wx) * self.px_per_yd,
            ),
            self.turn,
        )
    }
}

/// The landmark selection's two draw lists.
pub(super) struct LandmarkSelection<'a> {
    /// In-range rows with [`FLAG_IN_RANGE_ICON`] and the `Icon` cell their world state picks,
    /// drawn at their position.
    pub(super) icons: Vec<(&'a AreaPoi, u32)>,
    /// The rim arrows `(dist, poi, art, always_shown)` in rank order. An always-shown arrow
    /// still draws indoors: the quest point's, the gossip POI's and the corpse's (static slots 0,
    /// 1 and 2), or a row with [`FLAG_ALWAYS_SHOWN`] (`0x7f4b60`).
    pub(super) arrows: Vec<(f32, &'a AreaPoi, RimArrow, bool)>,
    /// Each candidate's `(state, world state)`, DBC rows then the static slots: `0` neither,
    /// `1` in range with an icon, `2` past the edge (`0x7f44a0`); a change re-icons the draw.
    pub(super) states: Vec<(u8, i32)>,
}

/// The static POI slots appended after the DBC scan, each placed on the shown map by its caller.
#[derive(Clone, Copy, Default)]
pub(super) struct StaticPois<'a> {
    /// The selected quest's template point (`0x7f4930`), slot `0xd39490`.
    pub(super) quest: Option<&'a AreaPoi>,
    /// The guard-directions POI, the reference's gossip slot 1 (`0x7f4870`).
    pub(super) marker: Option<&'a AreaPoi>,
    /// The corpse's POI (`0x7f4990`), slot `0xd39540`.
    pub(super) corpse: Option<&'a AreaPoi>,
    /// The release graveyard's spirit-healer POI (`0x7f4a00`), the slot after the corpse's: slot
    /// 3, the one dynamic slot hidden indoors.
    pub(super) release: Option<&'a AreaPoi>,
}

/// The landmark selection (module doc). The static slots skip the candidacy gate; all but the
/// corpse's also take the 694.444-yd cut (`0x7f46b1`). `world_state` reads the live table.
pub(super) fn select_landmarks<'a>(
    pois: impl Iterator<Item = &'a AreaPoi>,
    statics: StaticPois<'a>,
    map_id: u32,
    wx: f32,
    wy: f32,
    radius_yd: f32,
    world_state: impl Fn(u32) -> i32,
) -> LandmarkSelection<'a> {
    let mut icons = Vec::new();
    let mut arrows: Vec<(f32, &AreaPoi, RimArrow, bool)> = Vec::new();
    let mut states = Vec::new();
    // `(poi, art, uncut, slot always shown)`; an unset static slot is an unplaced candidate.
    let candidates = pois
        .filter(|p| p.continent_id == map_id && p.flags & FLAG_CANDIDATE != 0)
        .map(|p| Some((p, RimArrow::Landmark, false, false)))
        .chain([
            statics.quest.map(|q| (q, RimArrow::Guide, false, true)),
            statics.marker.map(|m| (m, RimArrow::Guide, false, true)),
            statics.corpse.map(|c| (c, RimArrow::Corpse, true, true)),
            statics.release.map(|r| (r, RimArrow::Guide, false, false)),
        ]);
    for slot in candidates {
        let Some((p, art, uncut, slot_shown)) = slot else {
            states.push((0, 0));
            continue;
        };
        // A world-state write re-icons a row placed off both axes (`0x7f4810`).
        let ws = if p.world_state_id != 0 && p.pos[0] != 0.0 && p.pos[1] != 0.0 {
            world_state(p.world_state_id)
        } else {
            0
        };
        // Neither drawn nor on the rim: a row at (0, 0), or one whose world state reads 0
        // (`0x7f44a0`); Isle of Conquest keeps one row per node state.
        let unplaced = p.pos[0] == 0.0 && p.pos[1] == 0.0;
        if unplaced || (p.world_state_id != 0 && world_state(p.world_state_id) == 0) {
            states.push((0, ws));
            continue;
        }
        let d = ((p.pos[0] - wx).powi(2) + (p.pos[1] - wy).powi(2)).sqrt();
        if d / radius_yd <= BLIP_EDGE_RATIO {
            // In range without the icon bit is the unplaced state (`0x7f45ce`).
            if p.flags & FLAG_IN_RANGE_ICON != 0 {
                icons.push((p, landmark_icon(p, &world_state)));
                states.push((1, ws));
            } else {
                states.push((0, ws));
            }
        } else {
            states.push((2, ws));
            if uncut || d <= LANDMARK_RANK_YD {
                arrows.push((d, p, art, slot_shown || p.flags & FLAG_ALWAYS_SHOWN != 0));
            }
        }
    }
    arrows.sort_by(|a, b| {
        (a.1.importance as i32)
            .cmp(&(b.1.importance as i32))
            .then(a.0.total_cmp(&b.0))
    });
    arrows.truncate(3);
    LandmarkSelection {
        icons,
        arrows,
        states,
    }
}

/// The drawn `Icon` column: `Icon[state − 1]` for a row with a world state, the first outside
/// 1 to 9 or without one (`0x581e80`).
fn landmark_icon(p: &AreaPoi, world_state: impl Fn(u32) -> i32) -> u32 {
    match p.world_state_id {
        // `icon` is `Icon[0]` on a DBC row, and the only icon a static slot sets.
        0 => p.icon,
        id => usize::try_from(world_state(id) - 1)
            .ok()
            .and_then(|s| p.icons.get(s))
            .copied()
            .unwrap_or(p.icons[0]),
    }
}

/// The `POIIcons.blp` atlas and its width in texels, which its cells are cut from.
pub(super) struct PoiAtlas {
    pub(super) tex: Handle<Image>,
    pub(super) width: u32,
}

impl PoiAtlas {
    /// `Icon`'s cell (`0x5832f0`): 196 cells, 14 a row, each 18 texels of the texture's width on
    /// both axes with a one-texel inset; the draw gates `Icon < 196` (`0x5826b9`).
    pub(super) fn cell(&self, icon: u32) -> Option<[f32; 4]> {
        poi_icon_cell(icon, self.width)
    }
}

/// The POI atlas's cell count, 14 × 14 (`0x5832f0`).
const POI_CELLS: u32 = 196;
/// The POI atlas's columns, `sqrt(196)`.
const POI_COLUMNS: u32 = 14;
/// A POI cell's pitch in texels.
const POI_CELL_TEXELS: f32 = 18.0;

fn poi_icon_cell(icon: u32, width: u32) -> Option<[f32; 4]> {
    if icon >= POI_CELLS || width == 0 {
        return None;
    }
    let texel = 1.0 / width as f32;
    let pitch = POI_CELL_TEXELS * texel;
    let u0 = (icon % POI_COLUMNS) as f32 * pitch + texel;
    let v0 = (icon / POI_COLUMNS) as f32 * pitch + texel;
    Some([u0, u0 + pitch - texel, v0, v0 + pitch - texel])
}

/// Draw the in-range POI icons, the first thing on the map after the tiles (`0x581e80`). The
/// draw seats each icon's hover position before its texture is asked for (`0x582793`), which
/// gates only the batch (`0x58297e`): an icon hovers with the atlas missing.
pub(super) fn emit_landmark_icons(
    ctx: &BlipCtx,
    sel: &LandmarkSelection,
    poi_icons: Option<&PoiAtlas>,
    quads: &mut UiQuads,
    lists: &mut MinimapBlipLists,
) {
    // The icons are re-read only on a change the POI update reports (`0x58248d` -> `0x5824a4`);
    // otherwise the last ones stay (`0x582511`), and only the positions are new (`0x582793`).
    if lists.landmark_states != sel.states {
        lists.landmark_states.clone_from(&sel.states);
        lists.landmark_icons.clear();
        lists
            .landmark_icons
            .extend(sel.icons.iter().map(|&(_, i)| i));
    }
    for (&(poi, _), &icon) in sel.icons.iter().zip(&lists.landmark_icons) {
        // A cell past the atlas's 196 is skipped (`0x5826b9`); 12340 still hovers it at its
        // slot's stale position, which benilla does not keep.
        if icon >= POI_CELLS {
            continue;
        }
        let rect = Rect::from_center_size(
            ctx.center + ctx.offset(poi.pos),
            Vec2::splat(ctx.side * (POI_ICON_PX / BLIP_BASIS_PX)),
        );
        lists.landmarks.push((ctx.hit(rect), poi.name.clone()));
        let Some((atlas, cell)) = poi_icons.and_then(|a| Some((a, a.cell(icon)?))) else {
            continue;
        };
        quads.overlays.push(UiQuad {
            rect,
            z_key: ctx.z,
            texture: Some(atlas.tex.clone()),
            uv: UvRect::from_tex_coords(cell),
            color: [1.0, 1.0, 1.0, ctx.alpha],
            ..default()
        });
    }
}

/// Draw the landmark rim arrows, after the object blips and before the group's (`0x57d860`).
/// Indoors only the always-shown ones draw, and only a drawn one hovers (`0x57c720`); the three
/// ranked slots stay taken by the hidden ones.
pub(super) fn emit_landmark_arrows(
    ctx: &BlipCtx,
    sel: &LandmarkSelection,
    arrows: &RimArrowArt,
    indoors: bool,
    quads: &mut UiQuads,
    lists: &mut MinimapBlipLists,
) {
    for &(_d, poi, art, always_shown) in &sel.arrows {
        if indoors && !always_shown {
            continue;
        }
        let Some(tex) = arrows.get(art) else {
            continue;
        };
        let at = push_rim_arrow(ctx, poi.pos, tex, RIM_ARROW_PX, quads);
        lists.directions.push((ctx.arrow_hit(at), poi.name.clone()));
    }
}

/// One rim arrow of `px` on the 0.8 rim, pointing at its target, drawn in one pass as only one of
/// the model's layers is ever opaque. Returns its centre for the hover test.
fn push_rim_arrow(
    ctx: &BlipCtx,
    target: [f32; 3],
    tex: &Handle<Image>,
    px: f32,
    quads: &mut UiQuads,
) -> Vec2 {
    let dir = ctx.offset(target).normalize_or_zero();
    let pos = ctx.center + dir * (ctx.side * 0.5 * BLIP_EDGE_RATIO);
    // Quad rotation is clockwise on a y-down screen and the art points up at zero.
    let rotation = dir.x.atan2(-dir.y);
    let rect = Rect::from_center_size(pos, Vec2::splat(ctx.side * (px / BLIP_BASIS_PX)));
    quads.overlays.push(UiQuad {
        rect,
        z_key: ctx.z,
        texture: Some(tex.clone()),
        color: [1.0, 1.0, 1.0, ctx.alpha],
        rotation,
        ..default()
    });
    pos
}

/// A party member's position: the streamed transform, else the `PARTY_MEMBER_STATS` position
/// (whole yards on the wire).
pub(crate) fn party_member_pos(
    m: &benilla_protocol::messages::GroupMemberEntry,
    group: &crate::windows::party::GroupState,
    guids: &GuidIndex,
    unit_pos: &Query<&GlobalTransform, With<NetEntity>>,
) -> Option<(f32, f32)> {
    if let Some(tf) = guids.0.get(&m.guid).and_then(|e| unit_pos.get(*e).ok()) {
        let w = bevy_to_wow(tf.translation());
        return Some((w[0], w[1]));
    }
    group
        .stats
        .get(&m.guid)
        .and_then(|s| s.position)
        .map(|(x, y)| (f32::from(x), f32::from(y)))
}

/// The raid roster's rows the raid list draws (`0x7f4390`): those outside our own subgroup, whom
/// the party slots do not carry.
pub(super) fn raid_rows(
    group: &crate::windows::party::GroupState,
) -> impl Iterator<Item = &benilla_protocol::messages::GroupMemberEntry> {
    use crate::windows::party::GROUP_MEMBER_SUBGROUP;
    let own = group.own_flags & GROUP_MEMBER_SUBGROUP;
    group
        .members
        .iter()
        .filter(move |m| m.flags & GROUP_MEMBER_SUBGROUP != own)
        .take(RAID_ROWS_MAX)
}

/// The party and raid rim arrows, the out-of-range half of the group placement, drawn before the
/// player arrow; a hovered one names its member (`0x57c720`). A member a tracked vehicle stands
/// for draws none (`0x7f3f40`). The corpse's is a landmark arrow ([`StaticPois::corpse`]).
///
/// This differs from the reference, not built yet: its slot 4 is the pet (`UNIT_FIELD_CHARM`, else
/// `UNIT_FIELD_SUMMON`), so there is no pet blip here.
pub(super) fn emit_group_arrows(
    ctx: &BlipCtx,
    group: &crate::windows::party::GroupState,
    possessors: &[u64],
    guids: &GuidIndex,
    unit_pos: &Query<&GlobalTransform, With<NetEntity>>,
    arrows: &RimArrowArt,
    quads: &mut UiQuads,
    lists: &mut MinimapBlipLists,
) {
    let member = |raid: bool| {
        move |m: &benilla_protocol::messages::GroupMemberEntry| {
            (!possessors.contains(&m.guid))
                .then(|| party_member_pos(m, group, guids, unit_pos))
                .flatten()
                .map(|p| (p, raid, m.name.clone()))
        }
    };
    let party = group.party_slots().filter_map(member(false));
    // The raid's arrows draw after the party's (`0x580ec0` after `0x580ae0`).
    let raid = raid_rows(group).filter_map(member(true));
    for ((x, y), raid, name) in party.chain(raid) {
        let d = ((x - ctx.wx).powi(2) + (y - ctx.wy).powi(2)).sqrt();
        if d / ctx.radius_yd <= BLIP_EDGE_RATIO {
            continue; // in range: the dot pass draws it
        }
        let Some(tex) = arrows.get(RimArrow::Group) else {
            continue;
        };
        let at = push_rim_arrow(ctx, [x, y, 0.0], tex, RIM_ARROW_PX, quads);
        let list = if raid {
            &mut lists.raid
        } else {
            &mut lists.party
        };
        list.push((ctx.arrow_hit(at), name));
    }
}

/// The hovered set the track update holds between its calls, by list position, as 12340's masks
/// hold it (`0xbeb9a8`, `0xbeba74`-`0xbeba84`): each call compares the new set with it whole
/// (`0x57d050`-`0x57d0a6`); the Minimap's cursor exit keeps it (`0x57d580`), a miss clears it
/// (`0x57c790`-`0x57c7be`). The directions, party, raid, landmarks, group dots and objects.
#[derive(Resource, Default, Clone, Debug, PartialEq)]
pub(crate) struct MinimapHoverSet([Vec<usize>; 6]);

impl MinimapHoverSet {
    fn is_empty(&self) -> bool {
        self.0.iter().all(Vec::is_empty)
    }
}

/// What a track update does to `GameTooltip`.
#[derive(Debug, PartialEq)]
enum Plate {
    /// The hovered set is the held one (`0x57d0a6` -> `0x57d565`), or a miss found none held
    /// (`0x57c78e`).
    Keep,
    /// The set emptied: `Hide` (`0x57d15e`, on a miss `0x57c7c4`).
    Hide,
    /// The set moved: `SetOwner` on the cursor, the one line, `Show` (`0x57d181`, `0x57d559`,
    /// `0x57d560`).
    Show(String),
}

/// The Minimap's track update (`0x57c720`), which the mouse walk runs inside its call on a cursor
/// that moved or on the layer update's repick (`0x4946d5`), ahead of the old focus's exit and the
/// new one's enter (`0x494704`, `0x494719`). The set is decided over the lent `World`, then the
/// tooltip's handlers run with no borrow held.
pub(crate) fn track_update(lua: &mlua::Lua, ask: MinimapTrackAsk) {
    let script = UiScript::in_call(lua);
    let plate = crate::ui_host::script::safe_world::with_world(|w| track_plate(w, &script, ask))
        .unwrap_or(Plate::Keep);
    // `WOW_MM_BLIP_PROBE`: each show and hide the track update makes, timestamped by the log.
    static TRACK_PROBE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *TRACK_PROBE.get_or_init(|| std::env::var_os("WOW_MM_BLIP_PROBE").is_some())
        && plate != Plate::Keep
    {
        info!("minimap track update: {plate:?} ({ask:?})");
    }
    let mut script = script;
    match plate {
        Plate::Keep => {}
        Plate::Hide => script.minimap_tooltip_hide(),
        Plate::Show(text) => {
            script.minimap_tooltip(&text);
        }
    }
}

/// The track update's verdict: the walk's cursor, taken to window px from the Minimap's centre at
/// the call (`0x57c7e9` -> `0x489230`, the event's point at `0x57c825`), against the lists the last
/// draw built (filled in `0x581e80`), and the held set moved to the new one; the text names each
/// hovered blip, a unit's through the name cache now.
fn track_plate(world: &mut World, script: &UiScript, ask: MinimapTrackAsk) -> Plate {
    let cursor = match ask {
        MinimapTrackAsk::Miss => None,
        MinimapTrackAsk::At {
            rect,
            cursor: (x, y),
        } => {
            let mut windows = world.query_filtered::<&Window, With<PrimaryWindow>>();
            let height = windows.iter(world).next().map_or(0.0, Window::height);
            let seam = crate::ui_host::script::seam_scale(height);
            let (cx, cy) = (
                (rect.left + rect.right) * 0.5,
                (rect.top + rect.bottom) * 0.5,
            );
            // Root units are y-up, window px y-down.
            Some(Vec2::new((x - cx) * seam, (cy - y) * seam))
        }
    };
    let set = cursor.map_or_else(MinimapHoverSet::default, |c| {
        world
            .resource::<MinimapBlipLists>()
            .hovered_set(c, |g| blip_name(world, script, g).is_some())
    });
    let mut held = world.get_resource_or_init::<MinimapHoverSet>();
    if *held == set {
        return Plate::Keep;
    }
    *held = set.clone();
    let Some(c) = cursor.filter(|_| !set.is_empty()) else {
        return Plate::Hide;
    };
    let hover = {
        let templates = world.resource::<GameObjectTemplates>();
        let names = world.resource::<NameCache>();
        world.resource::<MinimapBlipLists>().hovered(
            c,
            |g| templates.get(g).map(|t| t.name.clone()),
            |e| names.creature_subname(e).map(str::to_string),
        )
    };
    // `colorblindMode` names an unknown flight master in words (`0x57d10a`).
    let flight_master = script
        .cvar("colorblindMode")
        .is_some_and(|v| v.trim().parse::<i64>().unwrap_or(0) != 0)
        .then(|| {
            crate::windows::chat::combat::global_string(script, "MINIMAP_TRACKING_FLIGHTMASTER")
        })
        .flatten();
    // The text pass names each set blip the same way (`0x57d3b2`-`0x57d407`).
    Plate::Show(
        hover_tooltip_text(&hover, flight_master.as_deref(), |g| {
            blip_name(world, script, g)
        })
        .unwrap_or_default(),
    )
}

/// A group dot's or object blip's name as the track update reads it (`0x57cad1`-`0x57cb24`): a
/// loaded object's own name, else the player name cache's record without asking, else none. A
/// unit names itself through the name cache, asking on a miss, `UNKNOWNOBJECT` meanwhile
/// (`0x6e6ee0` -> `0x72a000`, `0x72a251`), the static text when that is empty (`0x72a267`); a
/// GameObject by its template, else the empty string (`0x70cdf0`, `0x70ce01`).
fn blip_name(world: &World, script: &UiScript, guid: u64) -> Option<String> {
    let names = world.resource::<NameCache>();
    let Some(&entity) = world
        .get_resource::<GuidIndex>()
        .and_then(|index| index.0.get(&guid))
    else {
        return names.cached_player(guid).map(str::to_string);
    };
    if !benilla_protocol::guid::is_player(guid) && !benilla_protocol::guid::is_creature_or_pet(guid)
    {
        let templates = world.resource::<GameObjectTemplates>();
        return Some(
            templates
                .get(guid)
                .map(|t| t.name.clone())
                .unwrap_or_default(),
        );
    }
    let commands = world.resource::<NetCommands>();
    let store = world.get::<ObjectStore>(entity);
    Some(
        names
            .resolve_unit(guid, store, commands)
            .map(str::to_string)
            .or_else(|| {
                benilla_ui::script::unknownobject(script.lua())
                    .ok()
                    .map(|s| s.to_string_lossy())
            })
            .unwrap_or_default(),
    )
}

/// The colour an other-floor object's entry draws in: `0x57c720` wraps it in `|cffb0b0b0...|r`,
/// which replaces the line colour (`0x6c6cd0`) so the entry draws grey.
const OTHER_FLOOR_COLOR: &str = "|cffb0b0b0";

/// The minimap tooltip's one text (`0x57c720`), a line per entry: the landmark rim arrows, the
/// party's and the raid's rim arrows, the landmark icons, then the object blips. An object adds
/// ` <flight_master>` for an unknown flight master when given (colour-blind mode) and its tracked
/// trainer's ` <title>`, all inside the grey of an other-floor blip. An object `resolve` finds no
/// name for is left out, as the text pass skips it (`0x57d3fc`); `None` when nothing is left.
fn hover_tooltip_text(
    hover: &MinimapBlipHover,
    flight_master: Option<&str>,
    resolve: impl Fn(u64) -> Option<String>,
) -> Option<String> {
    let mut entries: Vec<String> = hover
        .directions
        .iter()
        .chain(&hover.party)
        .chain(&hover.raid)
        .chain(&hover.landmarks)
        .cloned()
        .collect();
    for h in &hover.objects {
        let Some(name) = (match &h.name {
            HoverName::Known(n) => Some(n.clone()),
            HoverName::Guid(g) => resolve(*g),
        }) else {
            continue;
        };
        let mut entry = String::new();
        if h.grey {
            entry.push_str(OTHER_FLOOR_COLOR);
        }
        entry.push_str(&name);
        if let Some(label) = flight_master.filter(|_| h.flight_master) {
            entry.push_str(&format!("\n <{label}>"));
        }
        if let Some(t) = &h.title {
            entry.push_str(&format!("\n <{t}>"));
        }
        if h.grey {
            entry.push_str("|r");
        }
        entries.push(entry);
    }
    (!entries.is_empty()).then(|| entries.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hovered set tests each entry's box before it reads a name (`0x57ca74`-`0x57cab6`, the
    /// name at `0x57cad1`/`0x57cb0b`): an entry off the cursor is never named, so a name lookup
    /// that would query a server runs for the entries under it alone.
    #[test]
    fn the_hovered_set_names_only_the_entries_under_the_cursor() {
        let at =
            |x: f32| BlipHit::Quad(Rect::from_center_size(Vec2::new(x, 0.0), Vec2::splat(4.0)));
        let object = |x: f32, guid: u64| ObjectBlipHit {
            hit: at(x),
            blip: dots::Blip::FriendlyNpc,
            order: 0,
            guid,
            grey: false,
            title_entry: None,
        };
        let lists = MinimapBlipLists {
            group_dots: vec![
                (at(0.0), HoverName::Guid(1)),
                (at(40.0), HoverName::Guid(2)),
            ],
            objects: vec![object(0.0, 3), object(40.0, 4)],
            ..Default::default()
        };
        let asked = std::cell::RefCell::new(Vec::new());
        let set = lists.hovered_set(Vec2::ZERO, |g| {
            asked.borrow_mut().push(g);
            g != 3
        });
        assert_eq!(
            asked.into_inner(),
            [1, 3],
            "only the entries under the cursor are named"
        );
        assert_eq!(set.0[4], [0]);
        assert!(set.0[5].is_empty(), "an unnamed object holds no bit");
    }

    /// A track-update rig: a 140-unit Minimap at the root's bottom-left in a 1024x768 window (one
    /// root unit a pixel), a mouse-enabled `Cover` above it at root (70, 120), a mouse-enabled
    /// `Floor` under everything, and `GameTooltip`; the test moves the VM's pointer with the
    /// `World` lent, as the pointer feed does.
    struct TrackRig {
        w: World,
    }

    impl TrackRig {
        fn new(extra: &str) -> Self {
            let (tx, _rx) = crossbeam_channel::unbounded();
            let mut w = World::new();
            w.init_resource::<NameCache>();
            w.init_resource::<GameObjectTemplates>();
            w.init_resource::<crate::ui_host::script::live::UiEvents>();
            w.init_resource::<MinimapBlipLists>();
            w.init_resource::<MinimapHoverSet>();
            w.insert_resource(NetCommands(tx));
            w.spawn((
                Window {
                    resolution: (1024, 768).into(),
                    ..Default::default()
                },
                PrimaryWindow,
            ));
            let mut script = UiScript::new().unwrap();
            script
                .run(&format!(
                    r#"
                    UIParent = CreateFrame("Frame", "UIParent"); UIParent:SetAllPoints()
                    local floor = CreateFrame("Frame", "Floor", UIParent)
                    floor:SetFrameStrata("BACKGROUND"); floor:SetAllPoints(); floor:EnableMouse(true)
                    local m = CreateFrame("Minimap", "Minimap", UIParent)
                    m:SetWidth(140); m:SetHeight(140); m:SetPoint("BOTTOMLEFT", 0, 0)
                    local cover = CreateFrame("Frame", "Cover", UIParent)
                    cover:SetFrameStrata("HIGH"); cover:EnableMouse(true)
                    cover:SetWidth(10); cover:SetHeight(10)
                    cover:SetPoint("CENTER", UIParent, "BOTTOMLEFT", 70, 120)
                    local tt = CreateFrame("GameTooltip", "GameTooltip", UIParent); tt:Hide()
                    {extra}
                "#
                ))
                .unwrap();
            script.resolve();
            assert_eq!(script.hit_test_name(70.0, 70.0).as_deref(), Some("Minimap"));
            w.insert_non_send_resource(script);
            Self { w }
        }

        /// The pointer feed's move to root `(x, y)`, y up, with the `World` lent; the name of the
        /// frame the walk stopped on.
        fn point(&mut self, at: Vec2) -> Option<String> {
            crate::ui_host::script::safe_world::lend(&mut self.w, |s| {
                s.mouse_move(at.x, at.y);
                s.hit_test_name(at.x, at.y)
            })
            .flatten()
        }

        /// One UI tick with the `World` lent: the layer update's repick walk when one is due.
        fn tick(&mut self) {
            crate::ui_host::script::safe_world::lend(&mut self.w, |s| s.tick(0.016));
        }

        fn run(&mut self, lua: &str) {
            crate::ui_host::script::safe_world::lend(&mut self.w, |s| s.run(lua))
                .unwrap()
                .unwrap();
        }

        fn eval(&self, lua: &str) -> String {
            self.w
                .non_send_resource::<UiScript>()
                .eval::<String>(lua)
                .unwrap()
        }

        /// `IsShown:IsVisible:line 1` of `GameTooltip`.
        fn plate(&self) -> String {
            self.eval(
                "return tostring(GameTooltip:IsShown()) .. ':' .. tostring(GameTooltip:IsVisible()) \
                 .. ':' .. tostring(GameTooltipTextLeft1 and GameTooltipTextLeft1:GetText())",
            )
        }
    }

    /// The last draw's lists with one in-range landmark icon, "Stormwind", 20 px north of the
    /// centre; the draw takes no cursor.
    fn stormwind_lists() -> (MinimapBlipLists, Vec2) {
        let stormwind = poi(0, 0x3, 40.0, "Stormwind");
        let atlas = PoiAtlas {
            tex: Handle::default(),
            width: 256,
        };
        let ctx = hover_ctx();
        let sel = select_landmarks(
            std::iter::once(&stormwind),
            StaticPois::default(),
            0,
            ctx.wx,
            ctx.wy,
            ctx.radius_yd,
            |_| 0,
        );
        let mut lists = MinimapBlipLists::default();
        emit_landmark_icons(
            &ctx,
            &sel,
            Some(&atlas),
            &mut UiQuads::default(),
            &mut lists,
        );
        assert_eq!(lists.landmarks.len(), 1);
        // 20 px north of the centre: root (70, 90) on the rig's Minimap.
        (lists, Vec2::new(70.0, 90.0))
    }

    /// An in-range icon hovers with the POI atlas missing: the draw seats its hover position
    /// before it asks for the texture (`0x582793`, `0x58297e`); only the quad is skipped.
    #[test]
    fn a_landmark_icon_hovers_without_its_atlas() {
        let stormwind = poi(0, 0x3, 40.0, "Stormwind");
        let ctx = hover_ctx();
        let sel = select_landmarks(
            std::iter::once(&stormwind),
            StaticPois::default(),
            0,
            ctx.wx,
            ctx.wy,
            ctx.radius_yd,
            |_| 0,
        );
        let mut quads = UiQuads::default();
        let mut lists = MinimapBlipLists::default();
        emit_landmark_icons(&ctx, &sel, None, &mut quads, &mut lists);
        assert!(quads.overlays.is_empty(), "no atlas, no quad");
        let hover = lists.hovered(Vec2::new(0.0, -20.0), |_| None, |_| None);
        assert_eq!(hover.landmarks, ["Stormwind"]);
    }

    /// A draw lists the landmark icons the POI update holds at it, as 12340's kept list does: it
    /// resizes the list only when the update reports a change (`0x58248d`), and every change in
    /// or out of range (`0x7f4613`), every world-state write (`0x5494e4` -> `0x7f485f`) and the
    /// world entry's reset (`0x7f6856`) reports one. A world state that moves an icon's cell
    /// re-icons the next draw, and one that hides it empties the list.
    #[test]
    fn each_draw_lists_the_icons_the_poi_update_holds() {
        let mut tower = poi(0, 0x3, 40.0, "Tower");
        tower.world_state_id = 77;
        tower.icons = [10, 11, 12, 0, 0, 0, 0, 0, 0];
        let ctx = hover_ctx();
        let draw = |state: i32| {
            let sel = select_landmarks(
                std::iter::once(&tower),
                StaticPois::default(),
                0,
                ctx.wx,
                ctx.wy,
                ctx.radius_yd,
                |_| state,
            );
            let icons: Vec<u32> = sel.icons.iter().map(|&(_, i)| i).collect();
            let mut lists = MinimapBlipLists::default();
            emit_landmark_icons(&ctx, &sel, None, &mut UiQuads::default(), &mut lists);
            (icons, lists.landmarks.len())
        };
        assert_eq!(draw(1), (vec![10], 1));
        assert_eq!(draw(1), (vec![10], 1), "no change, the same list");
        assert_eq!(draw(2), (vec![11], 1), "the world state re-icons it");
        assert_eq!(draw(0), (vec![], 0), "a zero state hides it");
    }

    /// A static slot re-set while it stays in range keeps the drawn icon: the POI update reports
    /// no change, so the draw skips the re-icon (`0x58248d` -> `0x582511`); one that leaves range
    /// and comes back is re-iconed (`0x7f4613`, `0x5824a4`).
    #[test]
    fn a_landmark_reset_in_range_keeps_its_drawn_icon() {
        let ctx = hover_ctx();
        let draw = |m: &AreaPoi, lists: &mut MinimapBlipLists| {
            let statics = StaticPois {
                marker: Some(m),
                ..Default::default()
            };
            let sel = select_landmarks(
                std::iter::empty(),
                statics,
                0,
                ctx.wx,
                ctx.wy,
                ctx.radius_yd,
                |_| 0,
            );
            lists.clear();
            emit_landmark_icons(&ctx, &sel, None, &mut UiQuads::default(), lists);
            (lists.landmark_icons.clone(), lists.landmarks.len())
        };
        let mut lists = MinimapBlipLists::default();
        let mut inn = poi(0, 0x3, 40.0, "Inn");
        inn.icon = 5;
        assert_eq!(draw(&inn, &mut lists), (vec![5], 1));
        // A new gossip point in range with a cell past the atlas: the kept cell still hovers.
        inn.icon = 200;
        inn.pos[0] = 30.0;
        assert_eq!(
            draw(&inn, &mut lists),
            (vec![5], 1),
            "no change, the icon stays"
        );
        inn.pos[0] = 1000.0;
        assert_eq!(draw(&inn, &mut lists), (vec![], 0), "out of range");
        inn.pos[0] = 30.0;
        inn.icon = 7;
        assert_eq!(
            draw(&inn, &mut lists),
            (vec![7], 1),
            "back in range re-icons"
        );
    }

    /// The track update shows the tooltip and hides it on hover loss inside the mouse walk's call
    /// (`0x4946d5` -> `0x57c720`), its handlers running before it returns.
    #[test]
    fn the_blip_tooltip_runs_its_handlers_inside_the_track_update() {
        let mut rig = TrackRig::new(
            r#"
            Seen = {}
            GameTooltip:SetScript("OnShow", function() Seen[#Seen + 1] = "show" end)
            GameTooltip:SetScript("OnHide", function() Seen[#Seen + 1] = "hide" end)
        "#,
        );
        let (lists, on) = stormwind_lists();
        *rig.w.resource_mut::<MinimapBlipLists>() = lists;
        let seen = |rig: &TrackRig| rig.eval("return table.concat(Seen, ',')");
        rig.point(on);
        assert_eq!(seen(&rig), "show", "the show runs inside the move");
        assert!(rig
            .w
            .resource::<crate::ui_host::script::live::UiEvents>()
            .is_empty());
        rig.point(on + Vec2::new(1.0, 0.0));
        assert_eq!(seen(&rig), "show", "the same blips rebuild nothing");
        rig.point(on + Vec2::new(30.0, 0.0));
        assert_eq!(seen(&rig), "show,hide");
    }

    /// The track update runs only in the mouse walk, on a cursor that moved (`0x4945f9`-
    /// `0x494619`) or on the layer update's repick (`0x4953db` -> `0x4953f8`), never once a frame:
    /// a blip that slides under a still pointer as the map pans shows nothing until the pointer
    /// moves, and one that slides away leaves the plate up.
    #[test]
    fn a_blip_under_a_still_pointer_waits_for_a_mouse_move() {
        let mut rig = TrackRig::new("");
        let (lists, on) = stormwind_lists();
        // The pointer rests on the Minimap, off every blip.
        assert_eq!(rig.point(on).as_deref(), Some("Minimap"));
        assert_eq!(rig.plate(), "nil:nil:nil");
        // The UI settles: no frame moves from here on.
        rig.tick();
        rig.tick();
        // A draw lists the blip under it: the feed's unmoved pointer and the tick run no walk.
        *rig.w.resource_mut::<MinimapBlipLists>() = lists;
        rig.point(on);
        rig.tick();
        assert_eq!(rig.plate(), "nil:nil:nil", "no move, no track update");
        rig.point(on + Vec2::new(1.0, 0.0));
        assert_eq!(rig.plate(), "1:1:Stormwind", "the move shows it");
        // The blip leaves the still pointer: the plate stays up until the next move.
        *rig.w.resource_mut::<MinimapBlipLists>() = MinimapBlipLists::default();
        rig.point(on + Vec2::new(1.0, 0.0));
        rig.tick();
        assert_eq!(rig.plate(), "1:1:Stormwind", "the old plate holds");
        rig.point(on + Vec2::new(2.0, 0.0));
        assert_eq!(rig.plate(), "nil:nil:nil");
    }

    /// The track update tests the walk's cursor (`0x57c720`, the event's point at `0x57c825`)
    /// against the lists the last draw built (filled in `0x581e80`), at the Minimap's rect at the
    /// call (`0x57c7e9`): a pointer that reaches the blip in the frame after the draw shows it in
    /// that move, and a Minimap moved under a still pointer is tested where it is now, by the walk
    /// the move's repick runs (`0x48faff` -> `0x495871`, read at `0x4953db`).
    #[test]
    fn the_track_update_reads_the_cursor_at_the_call() {
        let mut rig = TrackRig::new("");
        // Frame N-1: the draw built its lists while the pointer was off the Minimap.
        let (lists, on) = stormwind_lists();
        *rig.w.resource_mut::<MinimapBlipLists>() = lists;
        assert_eq!(rig.point(Vec2::new(600.0, 400.0)).as_deref(), Some("Floor"));
        assert_eq!(rig.plate(), "nil:nil:nil");
        // Frame N: the pointer lands on the blip; no draw between.
        assert_eq!(rig.point(on).as_deref(), Some("Minimap"));
        assert_eq!(
            rig.plate(),
            "1:1:Stormwind",
            "the plate goes up in the move that reaches it"
        );
        // A handler moves the Minimap 20 north under the still pointer: the tick's repick walk
        // tests the rect as it is now, its centre under the pointer and off the blip.
        rig.run(r#"Minimap:SetPoint("BOTTOMLEFT", 0, 20)"#);
        rig.tick();
        assert_eq!(rig.plate(), "nil:nil:nil", "the old rect's blip is gone");
        // And back: the repick shows it again under the same still pointer.
        rig.run(r#"Minimap:SetPoint("BOTTOMLEFT", 0, 0)"#);
        rig.tick();
        assert_eq!(rig.plate(), "1:1:Stormwind");
    }

    /// 12340's walk calls each frame's track update top-down and stops at the first that claims
    /// the pointer (`0x4946a0`-`0x4946db`). A frame above the Minimap that claims it first leaves
    /// the Minimap's track update unrun, but the focus change runs the Minimap's cursor exit
    /// (`0x494704` -> `0x57d580`), which hides the plate and keeps the hovered set, so the same
    /// blip shows nothing on the way back. A walk that reaches the Minimap and misses, whether it
    /// then stops on a frame below or on none, clears the set and hides the plate
    /// (`0x57c790`-`0x57c7c4`).
    #[test]
    fn only_a_walk_that_reaches_the_minimap_runs_its_track_update() {
        let mut rig = TrackRig::new("");
        let (lists, on) = stormwind_lists();
        *rig.w.resource_mut::<MinimapBlipLists>() = lists;
        rig.point(on);
        assert_eq!(rig.plate(), "1:1:Stormwind");
        // Onto the cover above the Minimap, which shows no tooltip of its own.
        assert_eq!(rig.point(Vec2::new(70.0, 120.0)).as_deref(), Some("Cover"));
        assert_eq!(rig.plate(), "nil:nil:nil", "the Minimap's exit hid it");
        // Back onto the same blip: the set the exit kept is unchanged, so nothing shows.
        assert_eq!(rig.point(on).as_deref(), Some("Minimap"));
        assert_eq!(rig.plate(), "nil:nil:nil", "the same blips show nothing");
        // Off the Minimap onto the floor below it: the walk passed the Minimap, which missed and
        // cleared the set, so the blip shows again on the way back.
        assert_eq!(rig.point(Vec2::new(600.0, 400.0)).as_deref(), Some("Floor"));
        assert_eq!(rig.plate(), "nil:nil:nil");
        rig.point(on);
        assert_eq!(rig.plate(), "1:1:Stormwind", "the cleared set shows again");
        // And with nothing under the pointer at all.
        rig.run("Floor:EnableMouse(false)");
        assert_eq!(rig.point(Vec2::new(600.0, 400.0)), None);
        assert_eq!(
            rig.plate(),
            "nil:nil:nil",
            "a walk no frame claimed reached the Minimap"
        );
    }

    /// The Minimap's cursor exit hides `GameTooltip` whoever owns it (`0x57d58c` -> `0x48f620`),
    /// with no blip set held, before the Minimap's `OnLeave` runs (`0x57d59b`).
    #[test]
    fn the_minimaps_cursor_exit_hides_the_tooltip_whoever_owns_it() {
        let mut rig = TrackRig::new(
            r#"
            Seen = {}
            Minimap:SetScript("OnLeave", function()
                Seen[#Seen + 1] = "leave:" .. tostring(GameTooltip:IsShown())
            end)
        "#,
        );
        // Over the Minimap away from every blip, a tooltip owned elsewhere.
        assert_eq!(rig.point(Vec2::new(30.0, 30.0)).as_deref(), Some("Minimap"));
        rig.run(r#"GameTooltip:SetOwner(UIParent, "ANCHOR_CURSOR") GameTooltip:SetText("Other")"#);
        assert_eq!(rig.plate(), "1:1:Other");
        assert_eq!(rig.point(Vec2::new(600.0, 400.0)).as_deref(), Some("Floor"));
        assert_eq!(rig.plate(), "nil:nil:nil");
        assert_eq!(rig.eval("return table.concat(Seen, ',')"), "leave:nil");
    }

    /// The walk's track updates run inside its loop (`0x4946d5`), before the old focus's exit
    /// (`0x494704`, its `OnLeave`) and the new one's enter (`0x494719`, its `OnEnter`). A rim
    /// button whose `OnLeave` hides `GameTooltip` hides the blip's plate in the same move, and the
    /// held set keeps it hidden (`0x57d0a6` -> `0x57d565`); a Minimap `OnEnter` that sets the
    /// tooltip replaces the plate.
    #[test]
    fn the_focus_change_runs_after_the_track_update() {
        let mut rig = TrackRig::new(
            r#"
            Cover:SetScript("OnLeave", function() GameTooltip:Hide() end)
            Minimap:SetScript("OnEnter", function(self)
                if EnterSets then
                    GameTooltip:SetOwner(self, "ANCHOR_LEFT") GameTooltip:SetText("Addon")
                end
            end)
        "#,
        );
        let (lists, on) = stormwind_lists();
        *rig.w.resource_mut::<MinimapBlipLists>() = lists;
        assert_eq!(rig.point(Vec2::new(70.0, 120.0)).as_deref(), Some("Cover"));
        assert_eq!(rig.point(on).as_deref(), Some("Minimap"));
        assert_eq!(
            rig.plate(),
            "nil:nil:nil",
            "the rim button's leave hid the plate"
        );
        rig.point(on + Vec2::new(1.0, 0.0));
        assert_eq!(rig.plate(), "nil:nil:nil", "the held set shows nothing");
        // Off the Minimap (the miss clears the set), then back with the addon's enter.
        rig.point(Vec2::new(600.0, 400.0));
        rig.run("EnterSets = true");
        rig.point(on);
        assert_eq!(
            rig.plate(),
            "1:1:Addon",
            "the enter runs after the plate went up"
        );
    }

    /// The held set is the hovered blips by list position, not their text (`0x57d050`-`0x57d0a6`):
    /// a second blip of the same name re-shows a plate something hid, and a name the cache learns
    /// while the set holds leaves the plate as it was built. A loaded unit whose name is not cached
    /// reads `UNKNOWNOBJECT` (`0x6e6ee0` -> `0x72a000`, `0x72a251`-`0x72a267`); a miss hides the
    /// plate (`0x57c7c4`).
    #[test]
    fn the_held_set_is_the_hovered_blips_not_their_text() {
        const ANNA: u64 = 0x42;
        let mut rig = TrackRig::new(r#"UNKNOWNOBJECT = "Unknown""#);
        let box_at =
            |x: f32| BlipHit::Quad(Rect::from_center_size(Vec2::new(x, 0.0), Vec2::splat(8.0)));
        *rig.w.resource_mut::<MinimapBlipLists>() = MinimapBlipLists {
            landmarks: vec![
                (box_at(-20.0), "Wolf".into()),
                (box_at(20.0), "Wolf".into()),
            ],
            ..Default::default()
        };
        // Root (50, 70) and (90, 70) on the rig's Minimap.
        rig.point(Vec2::new(50.0, 70.0));
        assert_eq!(rig.plate(), "1:1:Wolf");
        rig.run("GameTooltip:Hide()");
        rig.point(Vec2::new(90.0, 70.0));
        assert_eq!(rig.plate(), "1:1:Wolf", "the other Wolf is another set");
        // A loaded player whose name is not cached.
        let anna = rig.w.spawn_empty().id();
        rig.w
            .insert_resource(GuidIndex([(ANNA, anna)].into_iter().collect()));
        *rig.w.resource_mut::<MinimapBlipLists>() = MinimapBlipLists {
            objects: vec![ObjectBlipHit {
                hit: box_at(0.0),
                blip: dots::Blip::FriendlyNpc,
                order: 0,
                guid: ANNA,
                grey: false,
                title_entry: None,
            }],
            ..Default::default()
        };
        rig.point(Vec2::new(70.0, 70.0));
        let shown = "return tostring(GameTooltip:IsShown()) .. ':' .. GameTooltip:NumLines()                      .. ':' .. tostring(GameTooltipTextLeft1:GetText())";
        assert_eq!(rig.eval(shown), "1:1:Unknown", "no name yet: UNKNOWNOBJECT");
        rig.w
            .resource_mut::<NameCache>()
            .insert_player(ANNA, "Anna".into(), None);
        rig.point(Vec2::new(71.0, 70.0));
        assert_eq!(
            rig.eval(shown),
            "1:1:Unknown",
            "the held set keeps the plate it built"
        );
        // A miss with that set held hides the plate.
        rig.point(Vec2::new(600.0, 400.0));
        assert_eq!(rig.eval("return tostring(GameTooltip:IsShown())"), "nil");
    }

    /// A loaded unit with no cached name and an empty `UNKNOWNOBJECT` reads the unit name's
    /// static text, as `0x72a25e`-`0x72a267` falls back from an empty global.
    #[test]
    fn an_unnamed_unit_with_an_empty_unknownobject_reads_the_static_text() {
        const ANNA: u64 = 0x42;
        let mut rig = TrackRig::new("UNKNOWNOBJECT = ''");
        let anna = rig.w.spawn_empty().id();
        rig.w
            .insert_resource(GuidIndex([(ANNA, anna)].into_iter().collect()));
        *rig.w.resource_mut::<MinimapBlipLists>() = MinimapBlipLists {
            objects: vec![ObjectBlipHit {
                hit: BlipHit::Quad(Rect::from_center_size(Vec2::ZERO, Vec2::splat(8.0))),
                blip: dots::Blip::FriendlyNpc,
                order: 0,
                guid: ANNA,
                grey: false,
                title_entry: None,
            }],
            ..Default::default()
        };
        rig.point(Vec2::new(70.0, 70.0));
        assert_eq!(rig.plate(), "1:1:Unknown Being");
    }

    /// A move runs the mouse capture's track update ahead of the walk (`0x494680`-`0x494690`): a
    /// Minimap the press landed on (`0x495597`) tests a move onto the frame above it against its
    /// own rect, finds no blip there and drops the held set (`0x57d15e`), so moving back onto the
    /// blip shows its plate again. With no press held the walk stops on the frame above, the
    /// Minimap's exit hides the plate and keeps the set (`0x57d580`), and the way back shows
    /// nothing (`0x57d565`).
    #[test]
    fn the_capture_minimap_tracks_a_move_onto_a_frame_above_it() {
        for pressed in [true, false] {
            let mut rig = TrackRig::new("");
            *rig.w.resource_mut::<MinimapBlipLists>() = MinimapBlipLists::one_landmark_at(
                BlipHit::Quad(Rect::from_center_size(Vec2::ZERO, Vec2::splat(8.0))),
                "Wolf",
            );
            rig.point(Vec2::new(70.0, 70.0));
            assert_eq!(rig.plate(), "1:1:Wolf");
            if pressed {
                crate::ui_host::script::safe_world::lend(&mut rig.w, |s| {
                    s.mouse_button(70.0, 70.0, "LeftButton", true)
                });
            }
            assert_eq!(rig.point(Vec2::new(70.0, 120.0)).as_deref(), Some("Cover"));
            assert_eq!(rig.eval("return tostring(GameTooltip:IsShown())"), "nil");
            rig.point(Vec2::new(70.0, 70.0));
            let want = if pressed { "1" } else { "nil" };
            assert_eq!(
                rig.eval("return tostring(GameTooltip:IsShown())"),
                want,
                "pressed {pressed}"
            );
        }
    }

    /// An object-list entry joins the hovered set only once it has a name (`0x57cad1`-`0x57cb24`):
    /// a group dot whose member is not loaded reads the name cache's record without asking
    /// (`0x57cb0b`, `0x67d7ae`), so with no record nothing is hovered and with one its name
    /// shows; a loaded GameObject with no template names itself with the empty string
    /// (`0x70ce01`) and shows one empty line (`0x57d559`).
    #[test]
    fn an_object_blip_is_hovered_only_once_it_has_a_name() {
        const CORA: u64 = 0x43;
        const CRATE: u64 = 0xF110_0000_0000_0009;
        let mut rig = TrackRig::new("");
        let quad = BlipHit::Quad(Rect::from_center_size(Vec2::ZERO, Vec2::splat(8.0)));
        *rig.w.resource_mut::<MinimapBlipLists>() = MinimapBlipLists {
            group_dots: vec![(quad, HoverName::Guid(CORA))],
            ..Default::default()
        };
        let shown = "return tostring(GameTooltip:IsShown()) .. ':' .. GameTooltip:NumLines()                      .. ':' .. tostring(GameTooltipTextLeft1 and GameTooltipTextLeft1:GetText())";
        rig.point(Vec2::new(70.0, 70.0));
        assert_eq!(rig.eval(shown), "nil:0:nil", "no record: not in the set");
        assert!(
            rig.w.resource::<MinimapHoverSet>().is_empty(),
            "the unnamed dot holds no bit"
        );
        rig.w
            .resource_mut::<NameCache>()
            .insert_player(CORA, "Cora".into(), None);
        rig.point(Vec2::new(71.0, 70.0));
        assert_eq!(rig.eval(shown), "1:1:Cora", "its record names it");
        rig.point(Vec2::new(600.0, 400.0));
        let crate_box = rig.w.spawn_empty().id();
        rig.w
            .insert_resource(GuidIndex([(CRATE, crate_box)].into_iter().collect()));
        *rig.w.resource_mut::<MinimapBlipLists>() = MinimapBlipLists {
            objects: vec![ObjectBlipHit {
                hit: quad,
                blip: dots::Blip::Tracked,
                order: 0,
                guid: CRATE,
                grey: false,
                title_entry: None,
            }],
            ..Default::default()
        };
        rig.point(Vec2::new(70.0, 70.0));
        assert_eq!(rig.eval(shown), "1:1:nil", "no template: one empty line");
    }

    /// 12340's mouse move runs the new focus's track update first (`0x4946d5`): the blip's plate
    /// goes up on the cursor (`0x57d181`). The world frame's cursor exit follows (`0x494704` ->
    /// `0x4f5c10`) and fades the tooltip (`0x51f807`), which on a cursor anchor is a hide that keeps
    /// `IsShown` (`0x61b2c3`). The hovered set holds, so the next move shows nothing again.
    /// The move is one frame: the draw before it saw the pointer on the world.
    #[test]
    fn a_world_hover_lost_onto_a_blip_fades_the_blips_plate() {
        let mut rig = TrackRig::new("");
        // Frame N-1: the world plate is up under the pointer, off the Minimap, and the draw
        // built its lists.
        assert!(rig
            .w
            .non_send_resource_mut::<UiScript>()
            .world_tooltip_gameobject("Mailbox", &[], true));
        let (lists, on) = stormwind_lists();
        *rig.w.resource_mut::<MinimapBlipLists>() = lists;
        rig.point(Vec2::new(600.0, 400.0));
        assert_eq!(
            rig.plate(),
            "1:1:Mailbox",
            "an empty set's miss hides nothing"
        );
        // Frame N, the press pass: the pointer is on the blip; the track update shows its plate.
        rig.point(on);
        assert!(
            rig.w
                .resource::<crate::ui_host::script::live::UiEvents>()
                .is_empty(),
            "the track update queues nothing"
        );
        assert_eq!(rig.plate(), "1:1:Stormwind");
        // Frame N: the world hover's loss fades the tooltip.
        crate::ui_host::script::safe_world::lend(&mut rig.w, |s| s.world_tooltip_fade());
        assert_eq!(
            rig.plate(),
            "1:nil:nil",
            "a cursor plate's fade hides it at once"
        );
        // Frame N+1: the same blips, so nothing shows again.
        rig.point(on + Vec2::new(1.0, 0.0));
        assert_eq!(rig.plate(), "1:nil:nil");
    }

    /// The game UI's world leave runs the minimap's (`0x528cc4` -> `0x57fbd0`), which frees the
    /// landmark list and the object arrays, the group dots among them (`0x57fc5b`,
    /// `0x57fc6d`-`0x57fc99`); the direction, party and raid lists stay. The landmark states go
    /// too, as the world entry zeroes them (`0x7f6856`).
    #[test]
    fn the_world_leave_frees_the_landmark_and_object_blips() {
        let quad = BlipHit::Quad(Rect::from_center_size(Vec2::ZERO, Vec2::splat(16.0)));
        let named = |n: &str| vec![(quad, n.to_string())];
        let lists = MinimapBlipLists {
            directions: named("Guard"),
            party: named("Anna"),
            raid: named("Bert"),
            landmarks: named("Stormwind"),
            group_dots: vec![(quad, HoverName::Guid(3))],
            objects: vec![ObjectBlipHit {
                hit: quad,
                blip: dots::Blip::Interact,
                order: 0,
                guid: 9,
                grey: false,
                title_entry: None,
            }],
            landmark_icons: vec![5],
            landmark_states: vec![(1, 0)],
        };
        let mut world = World::new();
        world.insert_resource(lists.clone());
        let mut armed = crate::ui_host::script::LeavingWorldArmed::default();
        armed.arm();
        world.insert_resource(armed);
        assert!(crate::ui_host::script::run_leave_world_sweep(&mut world));
        assert_eq!(
            *world.resource::<MinimapBlipLists>(),
            MinimapBlipLists {
                landmarks: Vec::new(),
                group_dots: Vec::new(),
                objects: Vec::new(),
                landmark_icons: Vec::new(),
                landmark_states: Vec::new(),
                ..lists
            }
        );
    }

    /// The object half of the walk (`0x57c720`): the group dots first, then the object blips by
    /// type in enumeration order; an object names itself by its template, else by guid, and a
    /// tracked trainer reads its title, all at the call.
    #[test]
    fn the_object_walk_names_each_blip_at_the_call() {
        let quad = BlipHit::Quad(Rect::from_center_size(Vec2::ZERO, Vec2::splat(16.0)));
        let blip =
            |guid: u64, blip: dots::Blip, order: usize, title_entry: Option<u32>| ObjectBlipHit {
                hit: quad,
                blip,
                order,
                guid,
                grey: false,
                title_entry,
            };
        let lists = MinimapBlipLists {
            group_dots: vec![(quad, HoverName::Known("Anna".into()))],
            objects: vec![
                blip(9, dots::Blip::Tracked, 0, None),
                blip(7, dots::Blip::FriendlyNpc, 1, Some(42)),
                blip(8, dots::Blip::Interact, 2, None),
            ],
            ..Default::default()
        };
        let hover = lists.hovered(
            Vec2::new(3.0, -3.0),
            |g| (g == 9).then(|| "Mailbox".to_string()),
            |e| (e == 42).then(|| "Weapon Master".to_string()),
        );
        let got: Vec<(HoverName, Option<String>, bool)> = hover
            .objects
            .into_iter()
            .map(|o| (o.name, o.title, o.flight_master))
            .collect();
        assert_eq!(
            got,
            [
                (HoverName::Known("Anna".into()), None, false),
                (HoverName::Guid(7), Some("Weapon Master".into()), false),
                (HoverName::Known("Mailbox".into()), None, false),
                (HoverName::Guid(8), None, true),
            ]
        );
        assert_eq!(
            lists.hovered(Vec2::new(9.0, 0.0), |_| None, |_| None),
            MinimapBlipHover::default(),
            "off the 16-px box nothing is hovered"
        );
    }

    /// The raid list is the roster outside our own subgroup; the party slots carry the rest.
    #[test]
    fn raid_rows_are_the_members_outside_our_subgroup() {
        use benilla_protocol::messages::GroupMemberEntry;
        let row = |guid: u64, flags: u8| GroupMemberEntry {
            name: String::new(),
            guid,
            status: 1,
            flags,
            roles: 0,
        };
        let group = crate::windows::party::GroupState {
            own_flags: 0x81, // subgroup 1, assistant
            members: vec![row(2, 0x01), row(3, 0x00), row(4, 0x82), row(5, 0x81)],
            ..Default::default()
        }
        .reseated();
        let raid: Vec<u64> = raid_rows(&group).map(|m| m.guid).collect();
        assert_eq!(
            raid,
            [3, 4],
            "subgroup bits alone decide, the assistant bit ignored"
        );
        let party: Vec<u64> = group.party_slots().map(|m| m.guid).collect();
        assert_eq!(party, [2, 5]);
    }

    /// The call site gives only the sequence id; the model says what it draws.
    #[test]
    fn each_rim_arrow_sequence_lights_exactly_its_own_layer() {
        let data = benilla_formats::wow_data_or_skip!();
        let chain = benilla_formats::Chain::open(&data).expect("the patch chain");
        let bytes =
            benilla_formats::read_m2(&chain, "Interface\\Minimap\\Rotating-MinimapArrow.m2")
                .expect("the one rim-arrow model");

        for kind in RimArrow::ALL {
            // The loader writes its own `.blp` over the model's extension, so only the stem keeps
            // the model's case.
            let shown: Vec<String> =
                benilla_formats::m2_sequence_visible_textures(&bytes, kind.anim_id())
                    .unwrap_or_else(|| {
                        panic!(
                            "{kind:?}: the model authors no sequence {:#x} — the id \
                    is wrong, or this is not the model the reference animates",
                            kind.anim_id()
                        )
                    })
                    .into_iter()
                    .map(|name| name.to_ascii_uppercase())
                    .collect();
            let want = format!("{}.BLP", kind.texture().to_uppercase());
            assert_eq!(
                shown,
                vec![want],
                "{kind:?} (sequence {:#x}) must light its layer and ONLY its layer",
                kind.anim_id()
            );
        }
    }

    fn marker_only(marker: &AreaPoi) -> StaticPois<'_> {
        StaticPois {
            marker: Some(marker),
            ..Default::default()
        }
    }

    /// A static slot's shape (`0x7f4990`, `0x7f4a00`): icon 8, importance -1, flags 2.
    fn static_slot(x: f32, name: &str) -> AreaPoi {
        AreaPoi {
            icon: 8,
            ..poi(u32::MAX, 0x2, x, name)
        }
    }

    /// The corpse alone is spared the 694.444-yd cut (`0x7f46b1`); importance -1 ranks it first.
    #[test]
    fn the_corpse_slot_skips_the_rank_cut_and_ranks_first() {
        let rows = [
            poi(0, 1, 300.0, "minor-near"),
            poi(0, 1, 400.0, "minor-mid"),
        ];
        let corpse = static_slot(2000.0, "Corpse");
        let release = static_slot(2000.0, "Spirit Healer");
        let statics = StaticPois {
            corpse: Some(&corpse),
            release: Some(&release),
            ..Default::default()
        };
        let sel = select_landmarks(rows.iter(), statics, 0, 0.0, 0.0, 133.0, |_| 0);
        let names: Vec<&str> = sel
            .arrows
            .iter()
            .map(|(_, p, _, _)| p.name.as_str())
            .collect();
        assert_eq!(names, ["Corpse", "minor-near", "minor-mid"]);
        assert_eq!(sel.arrows[0].2, RimArrow::Corpse);
    }

    fn hover_ctx() -> BlipCtx {
        BlipCtx {
            center: Vec2::new(100.0, 100.0),
            side: BLIP_BASIS_PX,
            px_per_yd: 0.5,
            radius_yd: 140.8,
            z: 0,
            alpha: 1.0,
            wx: 0.0,
            wy: 0.0,
            turn: 0.0,
        }
    }

    fn hover_at(cursor: Vec2, statics: StaticPois) -> MinimapBlipHover {
        let atlas = PoiAtlas {
            tex: Handle::default(),
            width: 256,
        };
        let mut arrows = RimArrowArt::default();
        arrows.set(RimArrow::Corpse, Some(Handle::default()));
        let mut quads = UiQuads::default();
        let mut lists = MinimapBlipLists::default();
        let ctx = hover_ctx();
        let sel = select_landmarks(
            std::iter::empty(),
            statics,
            0,
            ctx.wx,
            ctx.wy,
            ctx.radius_yd,
            |_| 0,
        );
        emit_landmark_icons(&ctx, &sel, Some(&atlas), &mut quads, &mut lists);
        emit_landmark_arrows(&ctx, &sel, &arrows, false, &mut quads, &mut lists);
        lists.hovered(cursor - ctx.center, |_| None, |_| None)
    }

    /// The quest point's slot has no `Flags`: nothing in range, past the 0.8 rim a guide arrow that
    /// draws indoors too, cut at 694.444 yd, and nothing at (0, 0) (`0x7f44a0`, `0x7f4c6f`).
    #[test]
    fn the_quest_point_is_a_rim_arrow_only() {
        let select = |x: f32| {
            let mut slots = crate::game_world::poi_marker::PoiMarker::default();
            slots.set_quest([x, 0.0], 0, "Charz", 0);
            let quest = slots.quest_on_map(0).expect("the slot");
            let statics = StaticPois {
                quest: Some(quest),
                ..Default::default()
            };
            let sel = select_landmarks(std::iter::empty(), statics, 0, 0.0, 0.0, 100.0, |_| 0);
            let arrows: Vec<_> = sel.arrows.iter().map(|a| (a.2, a.3)).collect();
            (sel.icons.len(), arrows)
        };
        assert_eq!(select(40.0), (0, vec![]), "in range");
        assert_eq!(select(500.0), (0, vec![(RimArrow::Guide, true)]));
        assert_eq!(select(700.0), (0, vec![]), "past the rank cut");
        assert_eq!(select(0.0), (0, vec![]), "a template without a point");
    }

    /// The release graveyard's arrow is the guide arrow: only dynamic slot 2, the corpse's,
    /// draws the corpse arrow (`0x57d860`).
    #[test]
    fn the_release_graveyard_draws_the_guide_arrow() {
        let release = static_slot(300.0, "Spirit Healer");
        let statics = StaticPois {
            release: Some(&release),
            ..Default::default()
        };
        let sel = select_landmarks([].iter(), statics, 0, 0.0, 0.0, 133.0, |_| 0);
        let arts: Vec<RimArrow> = sel.arrows.iter().map(|&(_, _, a, _)| a).collect();
        assert_eq!(arts, [RimArrow::Guide]);
    }

    /// The in-range corpse icon names itself on hover, as every POI in the tooltip walk does
    /// (`0x57c720`, the POI's name at `+0x3c`); off its 16-px quad nothing is hovered.
    #[test]
    fn the_in_range_corpse_icon_hovers_as_its_name() {
        let corpse = static_slot(40.0, "Corpse"); // 20 px north of the centre
        let statics = StaticPois {
            corpse: Some(&corpse),
            ..Default::default()
        };
        let on = hover_at(Vec2::new(103.0, 84.0), statics);
        assert_eq!(on.landmarks, ["Corpse"]);
        assert!(on.directions.is_empty());
        let off = hover_at(Vec2::new(100.0, 100.0), statics);
        assert_eq!(off, MinimapBlipHover::default());
    }

    /// Out of range the corpse's rim arrow carries the same name.
    #[test]
    fn the_corpse_rim_arrow_hovers_as_its_name() {
        let corpse = static_slot(1000.0, "Corpse"); // north, past the 0.8 rim
        let statics = StaticPois {
            corpse: Some(&corpse),
            ..Default::default()
        };
        let rim = 100.0 - BLIP_BASIS_PX * 0.5 * BLIP_EDGE_RATIO;
        let on = hover_at(Vec2::new(100.0, rim), statics);
        assert_eq!(on.directions, ["Corpse"]);
        assert!(on.landmarks.is_empty());
    }

    /// A rim arrow hovers within 6.4 px of its centre on each axis (`0x57c720`), not over its
    /// whole 40.7-px art.
    #[test]
    fn a_rim_arrow_hovers_only_near_its_centre() {
        let corpse = static_slot(1000.0, "Corpse");
        let statics = StaticPois {
            corpse: Some(&corpse),
            ..Default::default()
        };
        let rim = 100.0 - BLIP_BASIS_PX * 0.5 * BLIP_EDGE_RATIO;
        assert_eq!(
            hover_at(Vec2::new(106.0, rim), statics).directions,
            ["Corpse"]
        );
        assert!(hover_at(Vec2::new(107.0, rim), statics)
            .directions
            .is_empty());
        assert!(hover_at(Vec2::new(100.0, rim + 15.0), statics)
            .directions
            .is_empty());
    }

    /// One text for everything hovered, in the reference's order (`0x57c720`): the landmark rim
    /// arrows, the party's, the raid's, the landmark icons, then the objects; an other-floor
    /// object's whole entry in grey (`|cffb0b0b0`), an unknown flight master named in colour-blind
    /// mode, a tracked trainer's title, and an object whose name is unknown left out.
    #[test]
    fn the_tooltip_lists_every_hovered_blip_in_the_reference_order() {
        let hover = MinimapBlipHover {
            directions: vec!["Stormwind".into()],
            party: vec!["Anna".into()],
            raid: vec!["Bert".into()],
            landmarks: vec!["Crown Guard Tower".into()],
            objects: vec![
                ObjectHover {
                    name: HoverName::Guid(7),
                    grey: false,
                    flight_master: false,
                    title: Some("Weapon Master".into()),
                },
                ObjectHover {
                    name: HoverName::Guid(8),
                    grey: false,
                    flight_master: false,
                    title: None,
                },
                ObjectHover {
                    name: HoverName::Known("Thor".into()),
                    grey: true,
                    flight_master: true,
                    title: None,
                },
            ],
        };
        let resolve = |g: u64| (g == 7).then(|| "Woo Ping".to_string());
        let text = hover_tooltip_text(&hover, Some("Flight Master"), resolve).unwrap();
        assert_eq!(
            text,
            "Stormwind\nAnna\nBert\nCrown Guard Tower\nWoo Ping\n <Weapon Master>\n\
             |cffb0b0b0Thor\n <Flight Master>|r"
        );
        let plain = hover_tooltip_text(&hover, None, resolve).unwrap();
        assert!(
            plain.ends_with("|cffb0b0b0Thor|r"),
            "no colour-blind line: {plain:?}"
        );
        let unknown = MinimapBlipHover {
            objects: vec![hover.objects[1].clone()],
            ..Default::default()
        };
        assert_eq!(hover_tooltip_text(&unknown, None, resolve), None);
    }

    /// A party member past the rim hovers its arrow by name, and a raid row lands on the raid's
    /// list; a member inside the rim draws a dot, not an arrow.
    #[test]
    fn a_group_rim_arrow_hovers_as_its_member() {
        use benilla_protocol::messages::{GroupMemberEntry, PartyMemberStatsInfo};
        use bevy::ecs::system::RunSystemOnce;
        let row = |name: &str, guid: u64, flags: u8| GroupMemberEntry {
            name: name.into(),
            guid,
            status: 1,
            flags,
            roles: 0,
        };
        let at = |x: i16| PartyMemberStatsInfo {
            position: Some((x, 0)),
            ..Default::default()
        };
        let group = crate::windows::party::GroupState {
            own_flags: 0x00,
            members: vec![
                row("Anna", 2, 0x00),
                row("Bert", 3, 0x01),
                row("Cleo", 4, 0x00),
            ],
            // North past the rim, north past the rim, and in range.
            stats: [(2, at(1000)), (3, at(1000)), (4, at(10))]
                .into_iter()
                .collect(),
            ..Default::default()
        }
        .reseated();
        let mut arrows = RimArrowArt::default();
        arrows.set(RimArrow::Group, Some(Handle::default()));
        let rim = 100.0 - BLIP_BASIS_PX * 0.5 * BLIP_EDGE_RATIO;
        let mut world = World::new();
        let hover = world
            .run_system_once(move |unit_pos: Query<&GlobalTransform, With<NetEntity>>| {
                let mut quads = UiQuads::default();
                let mut lists = MinimapBlipLists::default();
                let ctx = hover_ctx();
                emit_group_arrows(
                    &ctx,
                    &group,
                    &[],
                    &GuidIndex::default(),
                    &unit_pos,
                    &arrows,
                    &mut quads,
                    &mut lists,
                );
                lists.hovered(Vec2::new(100.0, rim) - ctx.center, |_| None, |_| None)
            })
            .unwrap();
        assert_eq!(hover.party, ["Anna"]);
        assert_eq!(hover.raid, ["Bert"]);
    }

    /// Indoors a landmark's rim arrow neither draws nor hovers; the corpse's and a
    /// `Flags & 0x100` row's still do (`0x57d860`, `0x57c720`).
    #[test]
    fn indoors_only_the_always_shown_rim_arrows_draw() {
        let corpse = static_slot(1000.0, "Corpse");
        let shown = poi(0, 0x101, 600.0, "Shown");
        let rows = [poi(0, 0x1, 600.0, "Hidden"), shown];
        let statics = StaticPois {
            corpse: Some(&corpse),
            ..Default::default()
        };
        let sel = select_landmarks(rows.iter(), statics, 0, 0.0, 0.0, 133.0, |_| 1);
        let mut arrows = RimArrowArt::default();
        for art in RimArrow::ALL {
            arrows.set(art, Some(Handle::default()));
        }
        let drawn = |indoors: bool| {
            let mut quads = UiQuads::default();
            let mut lists = MinimapBlipLists::default();
            emit_landmark_arrows(&hover_ctx(), &sel, &arrows, indoors, &mut quads, &mut lists);
            quads.overlays.len()
        };
        assert_eq!(sel.arrows.len(), 3);
        let flags: Vec<(&str, bool)> = sel
            .arrows
            .iter()
            .map(|(_, p, _, a)| (p.name.as_str(), *a))
            .collect();
        assert!(
            flags.contains(&("Corpse", true)) && flags.contains(&("Shown", true)),
            "{flags:?}"
        );
        assert_eq!(drawn(false), 3);
        assert_eq!(drawn(true), 2);
    }

    /// An in-range group dot names its member on the object half of the hover, the raid's list
    /// before the party's, even with no class to draw (`0x57c720` walks the lists, not the quads).
    #[test]
    fn an_in_range_group_dot_hovers_as_its_member() {
        use benilla_protocol::messages::{GroupMemberEntry, PartyMemberStatsInfo};
        use bevy::ecs::system::RunSystemOnce;
        let row = |name: &str, guid: u64, flags: u8| GroupMemberEntry {
            name: name.into(),
            guid,
            status: 1,
            flags,
            roles: 0,
        };
        let at = |x: i16| PartyMemberStatsInfo {
            position: Some((x, 0)),
            ..Default::default()
        };
        let group = crate::windows::party::GroupState {
            own_flags: 0x00,
            members: vec![
                row("Anna", 2, 0x00),
                row("Bert", 3, 0x01),
                row("Cleo", 4, 0x00),
            ],
            // Anna and Bert a yard north of us, Cleo past the rim.
            stats: [(2, at(1)), (3, at(1)), (4, at(1000))]
                .into_iter()
                .collect(),
            ..Default::default()
        }
        .reseated();
        let mut world = World::new();
        let hits = world
            .run_system_once(move |unit_pos: Query<&GlobalTransform, With<NetEntity>>| {
                let mut quads = UiQuads::default();
                let mut lists = MinimapBlipLists::default();
                dots::emit_group_dots(
                    &hover_ctx(),
                    &group,
                    &[],
                    &GuidIndex::default(),
                    &unit_pos,
                    |_| None,
                    &NameCache::default(),
                    None,
                    &mut quads,
                    &mut lists.group_dots,
                );
                lists.hovered(Vec2::ZERO, |_| None, |_| None).objects
            })
            .unwrap();
        let names: Vec<_> = hits.iter().map(|h| h.name.clone()).collect();
        assert_eq!(names, [HoverName::Guid(3), HoverName::Guid(2)]);
    }

    fn poi(importance: u32, flags: u32, x: f32, name: &str) -> AreaPoi {
        AreaPoi {
            importance,
            icon: 6,
            faction_id: 0,
            pos: [x, 0.0, 0.0],
            continent_id: 0,
            flags,
            area_id: 0,
            name: name.into(),
            description: String::new(),
            world_state_id: 0,
            ..Default::default()
        }
    }

    /// Real 1.12 AreaPOI rows near Northshire Abbey at the default zoom's 133-yd radius.
    #[test]
    fn northshire_shape_under_the_byte_law() {
        let rows = [
            poi(3, 0x5, 46.0, "Northshire Abbey"),
            poi(0, 0x4, 237.0, "Echo Ridge Mine"),
            poi(3, 0x1d, 556.0, "Stormwind"),
            poi(3, 0x5, 601.0, "Goldshire"),
        ];
        let sel = select_landmarks(
            rows.iter(),
            StaticPois::default(),
            0,
            0.0,
            0.0,
            133.0,
            |_| 0,
        );
        assert!(sel.icons.is_empty(), "no Flags&2 row is in range");
        let names: Vec<&str> = sel
            .arrows
            .iter()
            .map(|(_, p, _, _)| p.name.as_str())
            .collect();
        assert_eq!(names, ["Stormwind", "Goldshire"]);
    }

    /// The rank key is `Importance` (DBC column 1), not AreaID; distance only breaks ties.
    #[test]
    fn arrow_rank_is_importance_then_distance_capped_at_three() {
        let rows = [
            poi(3, 1, 200.0, "city-near"),
            poi(0, 1, 650.0, "minor-far"),
            poi(0, 1, 300.0, "minor-near"),
            poi(3, 1, 400.0, "city-mid"),
            poi(0, 1, 695.0, "beyond-rank"),
        ];
        let sel = select_landmarks(
            rows.iter(),
            StaticPois::default(),
            0,
            0.0,
            0.0,
            100.0,
            |_| 0,
        );
        let names: Vec<&str> = sel
            .arrows
            .iter()
            .map(|(_, p, _, _)| p.name.as_str())
            .collect();
        assert_eq!(names, ["minor-near", "minor-far", "city-near"]);
    }

    /// The marker carries `Importance` 0, so it outranks the cities though farthest.
    #[test]
    fn the_guard_marker_competes_for_a_rim_slot_and_outranks_the_cities() {
        let cities = [
            poi(3, 0x1d, 200.0, "Stormwind"),
            poi(3, 0x5, 300.0, "Goldshire"),
            poi(3, 0x5, 400.0, "Northshire Abbey"),
        ];
        let marker = poi(0, 0x63, 500.0, "Stormwind Warrior Trainer");
        let sel = select_landmarks(
            cities.iter(),
            marker_only(&marker),
            0,
            0.0,
            0.0,
            133.0,
            |_| 0,
        );
        let names: Vec<&str> = sel
            .arrows
            .iter()
            .map(|(_, p, _, _)| p.name.as_str())
            .collect();
        assert_eq!(
            names,
            ["Stormwind Warrior Trainer", "Stormwind", "Goldshire"],
            "Importance 0 ranks the marker first; the third city is crowded out"
        );
        let arts: Vec<RimArrow> = sel.arrows.iter().map(|&(_, _, a, _)| a).collect();
        assert_eq!(
            arts,
            [RimArrow::Guide, RimArrow::Landmark, RimArrow::Landmark],
            "the guard's directions draw the guide arrow; DBC rows draw the landmark arrow"
        );
    }

    /// Every 1.12 `points_of_interest` row carries flags 99 (0x63), so `Flags & 2` is set.
    #[test]
    fn the_guard_marker_draws_its_icon_in_range() {
        let marker = poi(0, 0x63, 50.0, "The Bank");
        let sel = select_landmarks(
            std::iter::empty(),
            marker_only(&marker),
            0,
            0.0,
            0.0,
            133.0,
            |_| 0,
        );
        assert!(sel.arrows.is_empty(), "in range — no rim arrow");
        assert_eq!(sel.icons.len(), 1);
        assert_eq!(sel.icons[0].1, 6);
    }

    /// The caller ([`crate::game_world::poi_marker::PoiMarker`]'s `on_map`) decides the marker's
    /// map.
    #[test]
    fn the_guard_marker_skips_the_candidacy_filter() {
        let mut marker = poi(0, 0, 300.0, "The Inn"); // Flags bit 0 clear: a DBC row would drop
        marker.continent_id = 571; // and a continent that isn't the displayed one
        let sel = select_landmarks(
            std::iter::empty(),
            marker_only(&marker),
            0,
            0.0,
            0.0,
            133.0,
            |_| 0,
        );
        assert_eq!(sel.arrows.len(), 1, "appended unconditionally");
    }

    #[test]
    fn in_range_icons_gate_on_flag_bit1_and_the_atlas_bound() {
        let mut tower = poi(0, 0x87, 50.0, "Crown Guard Tower");
        tower.icon = 9;
        let plain = poi(3, 0x5, 50.0, "Northshire Abbey");
        let rows = [tower, plain];
        let sel = select_landmarks(
            rows.iter(),
            StaticPois::default(),
            0,
            0.0,
            0.0,
            133.0,
            |_| 0,
        );
        assert_eq!(sel.arrows.len(), 0);
        assert_eq!(sel.icons.len(), 1, "only the Flags&2 tower draws in range");
    }

    /// Isle of Conquest's Alliance Keep as `AreaPOI.dbc` 2383-2387 carry it: one row per node
    /// state, each with its own world state. Only the row whose state is set draws (`0x7f44a0`).
    fn ioc_alliance_keep() -> Vec<AreaPoi> {
        [(6, 4341), (11, 4339), (9, 4342), (12, 4343), (10, 4340)]
            .into_iter()
            .map(|(icon, ws)| {
                let mut row = poi(0, 0x3af, 50.0, "Alliance Keep");
                row.icons[0] = icon;
                row.icon = icon;
                row.world_state_id = ws;
                row
            })
            .collect()
    }

    #[test]
    fn a_landmark_whose_world_state_reads_zero_is_neither_drawn_nor_on_the_rim() {
        let rows = ioc_alliance_keep();
        // 4339, the keep held by the Alliance, alone is set.
        let ws = |id: u32| i32::from(id == 4339);
        let sel = select_landmarks(rows.iter(), StaticPois::default(), 0, 0.0, 0.0, 133.0, ws);
        let icons: Vec<u32> = sel.icons.iter().map(|&(_, i)| i).collect();
        assert_eq!(
            icons,
            [11],
            "only the held row draws, not the last of the five"
        );
        let far = select_landmarks(rows.iter(), StaticPois::default(), 0, 0.0, 0.0, 10.0, ws);
        assert_eq!(
            far.arrows.len(),
            1,
            "the unset rows take no rim slot either"
        );
        let none = select_landmarks(
            rows.iter(),
            StaticPois::default(),
            0,
            0.0,
            0.0,
            133.0,
            |_| 0,
        );
        assert!(none.icons.is_empty() && none.arrows.is_empty());
    }

    #[test]
    fn a_landmark_draws_the_icon_its_world_state_picks() {
        let mut row = poi(0, 0x3, 50.0, "Tower");
        row.world_state_id = 7;
        row.icons = [1, 2, 3, 4, 5, 6, 7, 8, 9];
        let pick = |v: i32| {
            let rows = [row.clone()];
            let sel = select_landmarks(
                rows.iter(),
                StaticPois::default(),
                0,
                0.0,
                0.0,
                133.0,
                |_| v,
            );
            sel.icons.first().map(|&(_, i)| i)
        };
        assert_eq!(pick(1), Some(1), "state 1 is the first column");
        assert_eq!(pick(9), Some(9), "state 9 is the last");
        assert_eq!(pick(10), Some(1), "past the nine falls back to the first");
        assert_eq!(
            pick(-3),
            Some(1),
            "a negative state falls back to the first"
        );
        assert_eq!(pick(0), None, "a zero state hides the row");
    }

    #[test]
    fn a_landmark_at_the_origin_is_skipped() {
        let rows = [poi(0, 0x3, 0.0, "Unplaced")];
        let sel = select_landmarks(
            rows.iter(),
            StaticPois::default(),
            0,
            0.0,
            0.0,
            133.0,
            |_| 0,
        );
        assert!(sel.icons.is_empty() && sel.arrows.is_empty());
    }

    /// 14 cells a row of 18 texels, inset one texel, rows cut from the width too.
    #[test]
    fn poi_cells_are_fourteen_a_row_of_eighteen_texels_inset_one() {
        let w = 256.0;
        assert_eq!(
            poi_icon_cell(0, 256),
            Some([1.0 / w, 18.0 / w, 1.0 / w, 18.0 / w])
        );
        // 15 = col 1 row 1.
        assert_eq!(
            poi_icon_cell(15, 256),
            Some([19.0 / w, 36.0 / w, 19.0 / w, 36.0 / w])
        );
        // The corpse's icon 8 sits on row 0, not the 8x8 grid's row 1.
        assert_eq!(
            poi_icon_cell(8, 256),
            Some([145.0 / w, 162.0 / w, 1.0 / w, 18.0 / w])
        );
        // The last cell, col 13 row 13, ends at texel 252.
        let last = poi_icon_cell(195, 256).unwrap();
        assert!((last[1] - 252.0 / w).abs() < 1e-6 && (last[3] - 252.0 / w).abs() < 1e-6);
        assert_eq!(poi_icon_cell(196, 256), None, "the draw gates Icon < 196");
        // A wider texture narrows the cells; rows follow the width, not the height.
        assert_eq!(
            poi_icon_cell(14, 512),
            Some([1.0 / 512.0, 18.0 / 512.0, 19.0 / 512.0, 36.0 / 512.0])
        );
    }
}
