//! The player's area identity for the UI: the `ZONE_CHANGED` event family and the host globals
//! behind `GetZoneText`, `GetSubZoneText`, `GetRealZoneText`, `GetMinimapZoneText` and
//! `GetZonePVPInfo`, all fired from the one updater.
//!
//! - A zone id change fires `ZONE_CHANGED_NEW_AREA` alone; else a text change fires
//!   `ZONE_CHANGED_INDOORS` or `ZONE_CHANGED` by the indoor bit. The first world-enter is a zone
//!   id change from the zeroed cache.
//! - The zone is the leaf's single-hop parent (AreaTable field 2, itself when 0).
//! - The WMO step (`0x78f020` at `0x78f107`/`0x78f10d` -> `0x78f137` -> `0x78ec70`) runs while a
//!   map-object group is claimed (`0x77f160` -> `0x7a18d0`, walking the body's link cast
//!   `0x7c2a70` -> `0x7c28f0`) or its claim changed: its keys are the area-id slot (the group's raw
//!   index when nonzero, else the leaf, `0x7a161f`-`0x7a1629`), the WMO id, the WMO path hash and
//!   the raw group index (`0x78eca3`-`0x78ecca`), and it never sends `CMSG_ZONEUPDATE`. The no-WMO
//!   step (`0x78eeb0`) keys the zone, leaf-or-0 and map id and sends it when they changed. A claim
//!   is skipped only for an exterior group (`MOGP` `0x8`) on a placement flagged `0x400`
//!   (`0x7a1923`-`0x7a1942`); benilla spawns static placements only, so its def flags carry no
//!   `0x400`.
//! - The indoor bit `IsIndoors` reads (`0x71b7f0` -> `0x77fbf0`) is read every frame from the
//!   player's link list, cast on a pose move (`0x780240` -> `0x7a1bc0` at `0x7804e9`) or when the
//!   list is empty (`0x7a1e90` calls `0x7a1bc0` at `0x7a2057`); an arriving building empties
//!   the lists of the entities its group's box overlaps (`0x7b6110` calls `0x7c1f20` at
//!   `0x7b63ae`), so they relink too. benilla re-casts on the placement spawn epoch, which moves
//!   on every placement spawn, handoff and release, overlapping or not: the claimed group is
//!   outdoors when exterior, unless its
//!   `WMOAreaTable` row's flag `0x4` forces outdoors or `0x2` forces indoors; over terrain the
//!   leaf row's flags `0x4000000` (outdoors) and `0x2000000` (indoors) decide. The zone event's
//!   own indoor bit is `0x77f090` (`0x7a1480` at `0x78f1c6`): the claimed group lacks `0x8`.
//! - Indoor naming: while indoors in the same group the whole updater is skipped. On a change, the
//!   whole-WMO row overrides the zone slot and nulls the subzone when its name is non-empty and
//!   differs from the subzone; an unnamed row resolves through its `AreaTableID`, a missing row
//!   never overrides. Then the group's own row refills the subzone. Both are exact-key lookups.
//! - `GetRealZoneText` reads the zone name before the indoor override.
//! - `GetMinimapZoneText` is subzone-else-zone; 12340 has no event of its own for it, and the
//!   stock minimap repaints on the zone events (`Minimap.xml`).
//!
//! On the first world entry the zone updater also sets the world map to the player's zone
//! (`0x5204f9` into `0x547170`); that half is `crate::ui_world_map`'s first-entry sync.
//!
//! Host globals are written before the event fires, so a handler's `GetZoneText()` sees the new
//! state.
//!
//! The zone step's key check (`0x78eeb0` at `0x78eec3`-`0x78eedb`, `0x78ec70` at
//! `0x78eca3`-`0x78ecca`) is the return value `0x78f166` saves: a zero at `0x78f16d`/`0x78f16f`
//! skips the minimap text (`0x5134c0` at `0x78f17e`) and the zone feedback (`0x5204c0` at
//! `0x78f1dd`). A passed step always runs the feedback, which ends in the full usable update
//! (`0x5206d9` -> `0x53cf10`), event or not. The no-WMO step also sends `CMSG_ZONEUPDATE` with the
//! zone id (`0x78ee30` at `0x78f00f`, skipped when zero at `0x78ee3b`) when its keys changed.
//!
use bevy::prelude::*;

use crate::console::ConsoleCommandApp;

use benilla_formats::{AreaGroupCatalog, AreaTableCatalog};

use crate::net::{ObjectStore, SelfPlayer};
use crate::target::Factions;
use benilla_assets::{AssetSet, LockRecover, WorldAssets};

/// The shared `AreaTable.dbc` catalog, read by the world map and this module; absent if the DBC
/// failed to read.
#[derive(Resource)]
pub(crate) struct AreaTableRes(pub(crate) AreaTableCatalog);

fn load_area_table(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_area_table_catalog(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            info!("area: {} rows in the shared AreaTable catalog", cat.len());
            commands.insert_resource(AreaTableRes(cat));
        }
        Err(e) => warn!("area: AreaTable catalog failed to load: {e:#}"),
    }
}

/// The shared `AreaGroup.dbc` catalog, read by the cast gate and the trade skill's tool line.
#[derive(Resource)]
pub(crate) struct AreaGroupsRes(pub(crate) AreaGroupCatalog);

fn load_area_groups(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_area_groups(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            debug!("area: {} AreaGroup rows", cat.len());
            commands.insert_resource(AreaGroupsRes(cat));
        }
        Err(e) => warn!("area: AreaGroup catalog failed to load: {e:#}"),
    }
}

/// `AttributesExG` bit 22: the cast's flyable test skips the continent leg.
const ATTR_EX7_ANY_CONTINENT: u32 = 0x0040_0000;

/// `SPELL_FAILED_REQUIRES_AREA`, the shared table's reason; its word names the area.
const REASON_REQUIRES_AREA: u8 = 0x5d;
/// `SPELL_FAILED_INCORRECT_AREA`, the shared table's reason.
const REASON_INCORRECT_AREA: u8 = 0x96;

/// The cast attempt's area leg (`0x739650`), one system parameter; each part is absent without
/// game data or before the first area resolves, and the spell then passes for the server to judge.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct CastAreaGate<'w> {
    groups: Option<Res<'w, AreaGroupsRes>>,
    areas: Option<Res<'w, AreaTableRes>>,
    current: Option<Res<'w, benilla_world::terrain_stream::CurrentArea>>,
    /// Where the player stands and its book, for the place legs.
    place: crate::spell::usable::UsablePlaceFeed<'w>,
    actions: Option<Res<'w, crate::ui_action::PlayerActions>>,
}

impl CastAreaGate<'_> {
    /// The place legs' refusal ([`crate::spell::validator::cast_place_refusal`]) at the player's
    /// place. `AttributesExG & 0x400000` runs the flyable-zone test (`0x7261b0`) with its
    /// continent leg off, which reads as Cold Weather Flying already known.
    pub(crate) fn place_refusal(&self, spell: &benilla_formats::SpellDisplay) -> Option<u8> {
        let knows = self.actions.as_deref().is_some_and(|a| {
            a.spells
                .contains(&crate::spell::usable::COLD_WEATHER_FLYING)
        });
        let skips_continent = spell.attributes_ex7 & ATTR_EX7_ANY_CONTINENT != 0;
        crate::spell::validator::cast_place_refusal(
            spell,
            self.place.player(knows || skips_continent),
        )
    }

    /// The refusal for a spell with a `RequiredAreasID`, and its area word.
    pub(crate) fn refusal(
        &self,
        spell: &benilla_formats::SpellDisplay,
    ) -> Option<(u8, Option<u32>)> {
        area_refusal(
            spell.required_areas_id,
            self.current.as_deref()?.0?,
            &self.groups.as_deref()?.0,
            &self.areas.as_deref()?.0,
        )
    }
}

/// `0x739650`'s area leg: a positive group the area under the player is not in refuses
/// `REQUIRES_AREA` naming the one area when the walk compared exactly one, else `INCORRECT_AREA`.
/// An area with no `AreaTable.dbc` row compares nothing, as `0x7199e0` returns before the walk.
fn area_refusal(
    group: i32,
    here: u32,
    groups: &AreaGroupCatalog,
    areas: &AreaTableCatalog,
) -> Option<(u8, Option<u32>)> {
    if group <= 0 {
        return None;
    }
    let group = group as u32;
    let walk = areas
        .get(here)
        .map(|row| groups.area_in_group(here, row.zone_id, group))
        .unwrap_or_default();
    if walk.found {
        return None;
    }
    match groups.get(group) {
        Some(row) if walk.checked == 1 => Some((REASON_REQUIRES_AREA, Some(row.areas[0]))),
        _ => Some((REASON_INCORRECT_AREA, None)),
    }
}

/// Where the player stands, for the macro conditions `indoors`, `outdoors` and `flyable`: read
/// every frame, not cached at the zone step.
#[derive(Resource, Default, PartialEq, Eq)]
pub(crate) struct PlayerPlace {
    /// Not outdoors by the player's live link cast (`0x71b7f0` -> `0x77fbf0`): `WMOAreaTable`
    /// flags `0x4` (outdoors) and `0x2` (indoors) override the group's own `0x8`; over terrain the
    /// leaf row's `0x4000000` (outdoors) and `0x2000000` (indoors) decide.
    pub(crate) indoors: bool,
    /// The zone-step area id's flag `0x400` without `0x20000000`, else the zone's (`0x51a1d0`).
    pub(crate) flyable_area: bool,
}

/// The client's zone, area and WMO group ids (`0xbd080c`, `0xbd0810`, `0xbd0814`), 0 for none:
/// written as the zone update's feedback resolves (`0x5204e4`, `0x5204ea`, `0x5204ef`) and zeroed
/// at the game shutdown (`0x52928a`, `0x529290`, `0x529296`); a `/reload` keeps them.
#[derive(Resource, Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct ZoneIds {
    pub(crate) zone: u32,
    pub(crate) area: u32,
    /// The nearest WMO group's MOGP uniqueID at the zone update's step (`0x7a1640`), 0 over
    /// terrain: the world map's floor key (`0x5442a6`, `0x5474b2`, `0x54754a`).
    pub(crate) wmo_group: u32,
}

impl ZoneIds {
    /// The area the zone update resolved at its step (`0x78f03f`), `None` before the first
    /// resolve: the sound state `0x78f020` feeds at `0x78f15b` and `0x4c9910` reads.
    pub(crate) fn sound_area(&self) -> Option<u32> {
        (self.area != 0).then_some(self.area)
    }
}

// The sound step the zone update runs: with a WMO at the position (`0x78f0ec` nonzero, or
// changed from `0xcd85ec`, `0x78f107`/`0x78f10d`) `0x78ec70` at `0x78f15b` -> `0x78e9a0`, with
// the inside verdict of `0x77f090` at `0x78ed43` and the exact group and whole-WMO `WMOAreaTable`
// rows of `0x7a1640` at `0x78ed58`; without one `0x78eeb0` at `0x78f11b`/`0x78f12d` forces
// inside 0. Each effective id is the group row's nonzero value, else the whole-WMO (`-1`) row's,
// outdoors falling to the leaf `AreaTable` row's nonzero value then the zone's
// (`0x78e9b7`-`0x78ebe2`, `0x78ef31`-`0x78efb3`). Written at the zone step from the same position
// sample as `ZoneIds` into the zone sound slots (`crate::sound::zone_slots`), which the zone
// sounds and reverb read, never a per-frame lookup. The chunk-location override `0x4c68e0`
// (`0x78f168`) is not ported (#244: the 3.3.5a chunk table has no rows).

/// The zone-text cache: the compare targets, the minimap line's cache and the indoor dedup keys.
/// It survives a `/reload` and clears at the game shutdown (`0x529160`).
#[derive(Resource, Default)]
pub(crate) struct ZoneCache {
    /// `None` until the first resolve.
    zone_id: Option<u32>,
    zone_text: String,
    subzone_text: String,
    /// The real zone text (`[0xbd0780]`), the channels' zone name.
    real_zone_text: String,
    minimap_text: String,
    /// Whether the last resolve was indoors.
    indoor: bool,
    /// The previous hit group's key: the WMO id, its path hash, its raw group index and the
    /// area-id slot.
    wmo_id: u32,
    wmo_hash: u32,
    wmo_group: u32,
    wmo_area: u32,
}

/// The zone-text caches the getters answer from, held host-side so a fresh VM is handed them:
/// the client keeps them in BSS, written only by the zone feedback (`0x520552`, `0x520634`) and
/// cleared only at the game shutdown (`0x5292b6`, `0x5292f6` in `0x529160`), so a `/reload` keeps
/// them.
#[derive(Resource, Default, Clone, Debug, PartialEq, Eq)]
pub(crate) struct ZoneTextState(pub(crate) benilla_ui::script::ZoneTexts);

/// The zone step's change keys (`0xcd85ec`, `0xadf318`-`0xadf32c`): the dedup of the two sound
/// steps, `0x78eeb0` (`0x78eec3`-`0x78eedb`) and `0x78ec70` (`0x78eca3`-`0x78ecca`), whose return
/// `0x78f166` saves for the minimap-text and feedback gate (`0x78f16d`, `0x78f16f`). A `/reload`
/// keeps them and the game shutdown `0x78e960` resets them.
#[derive(Resource, Default, PartialEq, Eq, Debug)]
struct ZoneStepKeys {
    /// `0xcd85ec`: whether the last step had a WMO claim (`0x77f160`).
    in_map_obj: bool,
    /// `0xadf318`: the no-WMO step's zone id, else the WMO step's area-id slot (the group's raw
    /// index when nonzero, else the leaf area id).
    area_id: Option<u32>,
    /// `0xadf31c`: the no-WMO step's leaf area id, 0 when the leaf is its own zone.
    sub_area_id: Option<u32>,
    /// `0xadf320`: the no-WMO step's map id.
    map_id: Option<u32>,
    /// `0xadf324`: the WMO step's WMO id.
    wmo_id: Option<u32>,
    /// `0xadf328`: the WMO step's path hash (`WmoModel::hash`).
    wmo_hash: Option<u32>,
    /// `0xadf32c`: the WMO step's raw per-WMO group index (`0x7a1629`).
    wmo_group: Option<u32>,
}

/// One resolve's compare inputs.
struct ZoneSignal {
    zone_id: u32,
    zone_text: String,
    subzone_text: String,
    indoor: bool,
}

/// The event election.
fn elect_event(cache: &ZoneCache, next: &ZoneSignal) -> Option<&'static str> {
    if cache.zone_id != Some(next.zone_id) {
        return Some("ZONE_CHANGED_NEW_AREA");
    }
    if cache.zone_text != next.zone_text || cache.subzone_text != next.subzone_text {
        return Some(if next.indoor {
            "ZONE_CHANGED_INDOORS"
        } else {
            "ZONE_CHANGED"
        });
    }
    None
}

/// Build 12340 `0x51ba50` suppresses ordinary territory text on a PvE realm, but a zone with
/// AreaTable flag `0x10` still exposes it.
fn territory_visible(realm_pvp: bool, zone_flags: u32) -> bool {
    realm_pvp || zone_flags & 0x10 != 0
}

/// The client's zone-update call counter (`0x6d7bb5`): incremented every client idle call; the
/// work runs at 10 and subtracts 10 (`0x6d7bb8`).
#[derive(Resource, Default, Debug)]
pub(crate) struct ZoneUpdateCounter(pub(crate) u32);

/// What one resolve leaves for the zone feedback's turn.
struct ZoneStep {
    /// No zone was cached: the feedback selects the player's map first (`0x5204cd`, `0x5204f9`),
    /// by the zone it just wrote (`0x5204e4`).
    select_map: Option<u32>,
    /// The texts, the chat's zone update and the elected event; `None` where nothing moved.
    feedback: Option<ZoneFeedback>,
}

/// The zone feedback's writes and raises, in its order.
struct ZoneFeedback {
    texts: benilla_ui::script::ZoneTexts,
    chat_zone_update: bool,
    event: Option<&'static str>,
}

/// A unit's zone-step poses: its feet (`0x6d7c0d` reads the object's world position at
/// `[eax+0xb8]` + `+0x6c`) and the half-collision-height point its link cast links from
/// (`0x7370d0`, `0x7c2a70`).
fn unit_pose(tf: &Transform, body: Option<&benilla_world::world_unit::WorldUnit>) -> (Vec3, Vec3) {
    let height = body.map_or(0.0, |b| b.height);
    (
        tf.translation,
        tf.translation + tf.rotation * (Vec3::Y * (height * 0.5)),
    )
}

/// The zone update (`0x6d7bb0`) and its feedback (`0x5204c0`), with the `World` lent to each raise:
/// the map's first selection (`0x5204f9`), the texts, the chat's zone update (`0x520680`), the zone
/// event (`0x5206a6`), then the usable update (`0x5206d9`). 12340 runs it from the client idle
/// (`0x403352`), after the game time's tick (`0x40334a`).
fn feed_zone_events(world: &mut World) {
    // `0x526a1f`: a world-state update asks for the zone sound refresh (`0x4c6710`); the client
    // idle runs it before the zone sounds' idle reads the slots, every call, not only the tenth.
    if world
        .get_resource_mut::<ZoneSoundRefreshPending>()
        .is_some_and(|mut pending| std::mem::take(&mut pending.0))
    {
        let _ = world.run_system_cached(refresh_zone_sounds);
    }
    // `0x6d7bb5`-`0x6d7bb8`: every tenth call counts the counter down by ten; the rest return.
    {
        let mut counter = world.resource_mut::<ZoneUpdateCounter>();
        counter.0 += 1;
        if counter.0 < 10 {
            return;
        }
        counter.0 -= 10;
    }
    // `0x6d7be2` then `0x6d7bee`/`0x6d7c01`: the active mover object, else the active player
    // object; neither returns 1 (`0x6d7c0b`). `0x6d7c0d` reads the object's world position at
    // `[eax+0xb8]` + `+0x6c`, the entity's pose the movement idle set ahead of this one.
    let pose = {
        let mut movers = world.query_filtered::<(
            &Transform,
            Option<&benilla_world::world_unit::WorldUnit>,
        ), With<crate::net::ActiveMover>>();
        let mover = movers
            .iter(world)
            .next()
            .map(|(tf, body)| unit_pose(tf, body));
        if let Some(pose) = mover {
            pose
        } else {
            let mut players = world.query_filtered::<(
                &Transform,
                Option<&benilla_world::world_unit::WorldUnit>,
            ), With<crate::net::SelfPlayer>>();
            let Some(pose) = players
                .iter(world)
                .next()
                .map(|(tf, body)| unit_pose(tf, body))
            else {
                return;
            };
            pose
        }
    };
    // `0x78f16d`/`0x78f16f`: a zero step return skips the minimap text and the feedback; `None`
    // is that zero.
    let Ok(Some(step)) = world.run_system_cached_with(resolve_zone, pose) else {
        return;
    };
    if step.select_map.is_some() {
        crate::ui_script::safe_world::lend(world, |s| s.sync_world_map_to_player_zone());
    }
    if let Some(feedback) = step.feedback {
        let texts = feedback.texts;
        // The zone feedback stores the texts (`0x520552`) in the client's caches, which outlive the VM.
        if let Some(mut state) = world.get_resource_mut::<ZoneTextState>() {
            state.0 = texts.clone();
        }
        crate::ui_script::safe_world::lend(world, |s| s.set_zone_texts(texts));
        if feedback.chat_zone_update {
            crate::ui_chat::zone_update_step(world);
            crate::ui_script::live::fire_handler_events(world);
        }
        if let Some(event) = feedback.event {
            crate::ui_script::safe_world::raise(world, event, Vec::new());
        }
    }
    // `0x5206d9`: the feedback ends in the full usable update (`0x53cf10`) whether or not it
    // fired an event, so every step the gate passed refreshes it.
    crate::ui_action::usable_cache::step(crate::ui_action::usable_cache::Pass::Full)(world);
    crate::ui_script::live::fire_handler_events(world);
}

/// Resolves the ids, the texts and the PvP info, and elects the zone event; `None` where there is
/// no area or the step's keys did not change (`0x78f16d`/`0x78f16f`).
fn resolve_zone(
    In((pos, mid)): In<(Vec3, Vec3)>,
    area: benilla_world::terrain_stream::AreaAtPosition,
    areas: Option<Res<AreaTableRes>>,
    factions: Option<Res<Factions>>,
    self_store: Query<&ObjectStore, With<SelfPlayer>>,
    roster: Option<Res<crate::char_select::Roster>>,
    mut cache: ResMut<ZoneCache>,
    mut ids: ResMut<ZoneIds>,
    mut step_keys: ResMut<ZoneStepKeys>,
    current_map: Option<Res<benilla_world::world_map::CurrentMap>>,
    net: Option<Res<crate::net::NetCommands>>,
    sounds: Option<Res<crate::sound::zone::AreaSounds>>,
    mut sound: ZoneSoundParams,
    time: Option<Res<Time>>,
    cinematic: Option<Res<crate::cinematic::Cinematic>>,
    focus: Res<benilla_world::terrain_stream::ViewFocus>,
) -> Option<ZoneStep> {
    let areas = areas?;
    // The body's world is still arriving behind the loading screen (entry, a teleport, a world
    // swap): the covering placement may still be pending, so hold the last zone state instead
    // of committing the terrain-only answer.
    if !focus.body_settled() {
        return None;
    }
    // One step (`0x78f03f`, `0x78f0ec`, `0x78f1c6`): the leaf area id from the position query at
    // the feet, the claimed WMO group and the inside verdict from the body's link cast at `mid`.
    let sample = area.sample_at(pos, mid);
    let leaf = sample.area?;
    // `0x78f05a`/`0x78f066` range and `0x78f07c` null row: an unknown AreaTable id keeps the last state.
    let leaf_row = areas.0.get(leaf)?;
    let zone = if leaf_row.zone_id == 0 {
        leaf
    } else {
        leaf_row.zone_id
    };
    // `0x78f0af`: a zero zone id returns before the WMO query and the sound step.
    if zone == 0 {
        return None;
    }
    // The cached zone's zero test, ahead of the ids' write (`0x5204cd`, `0x5204e4`).
    let select_map = (ids.zone == 0).then_some(zone);
    // `0x78f0ec`-`0x78f10d`: the claim (`0x77f160` -> `0x7a18d0`) is stored at `0xcd85ec` and
    // compared with the last step's; a group under the probe is claimed, for the skip of an
    // exterior group (`MOGP` `0x8`) on a def flagged `0x400` (`0x7a1923`-`0x7a1942`) never
    // applies to benilla's static placements. A claim now or a change since the last step runs
    // `0x78ec70` at `0x78f15b`, only neither runs `0x78eeb0` at `0x78f11b`/`0x78f12d`.
    let claim = sample.nearest.is_some();
    let changed = claim != step_keys.in_map_obj;
    step_keys.in_map_obj = claim;
    let map_id = current_map.as_deref().map_or(0, |m| m.0);
    let mut zone_update_to_send = None;
    let wmo_step = claim || changed;
    let updated = if wmo_step {
        // `0x78f137`-`0x78f14c` then `0x78ec95` -> `0x77f0f0` -> `0x7a15b0` at
        // `0x7a161f`-`0x7a1629`: the area slot starts as the leaf and the hit group's raw index
        // overwrites it when nonzero. The other keys are the WMO id, its path hash and that raw
        // index (`0x78f0d7`-`0x78f0e9`, `0x78eca3`-`0x78ecca`); a step leaving the WMO passes the
        // `0x78f0d7`-`0x78f0dd` -1 values, which differ from any stored group.
        let group = sample.nearest;
        let (wmo_id, wmo_hash, group_num) = match group {
            Some(g) => (Some(g.keys.wmo_id), Some(g.hash), Some(g.group_num)),
            None => (None, None, None),
        };
        let area_slot = Some(match group {
            Some(g) if g.group_num != 0 => g.group_num,
            _ => leaf,
        });
        let updated = (
            step_keys.area_id,
            step_keys.wmo_id,
            step_keys.wmo_hash,
            step_keys.wmo_group,
        ) != (area_slot, wmo_id, wmo_hash, group_num);
        step_keys.area_id = area_slot;
        step_keys.wmo_id = wmo_id;
        step_keys.wmo_hash = wmo_hash;
        step_keys.wmo_group = group_num;
        updated
    } else {
        // `0x78eec3`-`0x78eedb`: keys are the zone id, the leaf area id (0 when the leaf is its
        // own zone, `0x78f0a1`-`0x78f0ad`) and the map id.
        let area_id = Some(zone);
        let sub_area_id = Some(if leaf_row.zone_id != 0 { leaf } else { 0 });
        let map = Some(map_id);
        let updated = (step_keys.area_id, step_keys.sub_area_id, step_keys.map_id)
            != (area_id, sub_area_id, map);
        step_keys.area_id = area_id;
        step_keys.sub_area_id = sub_area_id;
        step_keys.map_id = map;
        if updated {
            // `0x78f00f`: after the sound-state writes and the forced inside 0 (`0x78f002`),
            // `0x78eeb0` calls `0x78ee30` with the zone id; zero sends nothing (`0x78ee3b`).
            zone_update_to_send = (zone != 0).then_some(zone);
        }
        updated
    };
    // `0x78f16d`/`0x78f16f`: a zero step return skips the minimap text (`0x5134c0` at `0x78f17e`)
    // and the zone feedback (`0x5204c0` at `0x78f1dd`); neither sound step writes its state when
    // its keys matched (`0x78eccd`, `0x78eede`).
    if !updated {
        return None;
    }
    // `0x78f020`'s sound state: the WMO step (`0x78ec70` at `0x78f15b` -> `0x78e9a0`) reads this
    // sample's inside verdict (`0x77f090` at `0x78ed43`) and exact group and whole-WMO rows
    // (`0x7a1640` at `0x78ed58`); the no-WMO step (`0x78eeb0` at `0x78f11b`/`0x78f12d`) forces
    // inside 0 and takes the leaf then zone rows (`0x78ef31`-`0x78efb3`).
    let inside = sample.inside;
    let (group, default) = match &sample.wmo_rows {
        Some((_, group, default)) => (group.as_ref(), default.as_ref()),
        None => (None, None),
    };
    let catalog = sounds.as_deref().map(|s| &s.0);
    // `0x78f08a`-`0x78f0ad`: the leaf is a subzone record only when it has a parent; otherwise
    // the zone record is the leaf.
    let leaf_entry = (leaf_row.zone_id != 0)
        .then(|| catalog.and_then(|c| c.area(leaf)))
        .flatten();
    let zone_entry = catalog.and_then(|c| c.area(zone));
    // The step's sound writes (`0x78f016`, `0x78ed77`), inside the step, so they land only on a
    // passed step: `0x78e9a0` with the WMO step's rows (`0x78ed58`), else `0x78eeb0`. The
    // world-state override `0x4cbe70` runs inside both (`0x78ec1c`, `0x78efd1`); the chunk-location
    // override `0x4c68e0` (`0x78f168`, before the gate) is the empty table (#244).
    let cx = crate::sound::zone_slots::music_context(
        time.as_deref().map_or(0.0, Time::elapsed_secs_f64),
        sound.config.as_deref(),
        sound.movie.as_deref(),
    );
    let overrides = sound
        .overrides
        .as_deref()
        .map_or(&[][..], |o| o.0.as_slice());
    let world_states = sound.world_states.as_deref();
    if wmo_step {
        crate::sound::zone_slots::area_list_update_sounds(
            &mut sound.slots,
            catalog,
            overrides,
            world_states,
            zone_entry,
            leaf_entry,
            default,
            group,
            inside,
            cx,
        );
    } else {
        crate::sound::zone_slots::area_list_update_reverb_for_location(
            &mut sound.slots,
            catalog,
            overrides,
            world_states,
            zone_entry,
            leaf_entry,
            cx,
        );
    }
    if let Some(zone_id) = zone_update_to_send {
        if let Some(net) = net.as_deref() {
            let _ = net
                .0
                .send(crate::net::ClientCommand::ZoneReport { zone_id });
        }
    }
    // `0x5204e4`, `0x5204ea`, `0x5204ef`: the feedback writes the zone, area and WMO group ids.
    // `0xadf330` is zeroed by the no-WMO step (`0x78ef0b`) and written only for an accepted group
    // (`0x7a16c3`-`0x7a16cc`), so a WMO step leaving the WMO keeps its previous value.
    let wmo_group = if wmo_step {
        match sample.nearest {
            Some(g) => g.keys.group_area_id,
            None => ids.wmo_group,
        }
    } else {
        0
    };
    let now = ZoneIds {
        zone,
        area: leaf,
        wmo_group,
    };
    if *ids != now {
        *ids = now;
    }
    let quiet = Some(ZoneStep {
        select_map,
        feedback: None,
    });
    let real_zone_text = areas.0.name(zone).unwrap_or_default().to_string();
    let indoor = sample.inside;

    // The outdoor texts the indoor naming starts from.
    let mut zone_text = real_zone_text.clone();
    let mut subzone_text = if leaf == zone {
        String::new()
    } else {
        leaf_row.name.clone()
    };

    // The hit group's area-id slot: its raw index when nonzero, else the leaf (`0x7a161f`-
    // `0x7a1629`).
    let hit_area_slot = match sample.nearest {
        Some(g) if g.group_num != 0 => g.group_num,
        _ => leaf,
    };
    if let Some(hit) = sample.nearest {
        let k = hit.keys;
        // The indoor dedup keys the hit group by its WMO id, path hash, raw group index and the
        // area-id slot.
        if cache.indoor
            && k.group_area_id != 0
            && (
                cache.wmo_id,
                cache.wmo_hash,
                cache.wmo_group,
                cache.wmo_area,
            ) == (k.wmo_id, hit.hash, hit.group_num, hit_area_slot)
        {
            return quiet;
        }
        cache.wmo_id = k.wmo_id;
        cache.wmo_hash = hit.hash;
        cache.wmo_group = hit.group_num;
        cache.wmo_area = hit_area_slot;
        let (group, default) = match &sample.wmo_rows {
            Some((_, group, default)) => (group.as_ref(), default.as_ref()),
            None => (None, None),
        };
        // The whole-WMO -1 row. An unnamed one with `AreaTableID` 0 takes the leaf's name, which
        // is the terrain areaId the client's area-0 arm reads.
        let a_name = default.as_ref().map(|d| {
            if !d.name.is_empty() {
                d.name.clone()
            } else if d.area_table_id != 0 {
                areas
                    .0
                    .name(d.area_table_id)
                    .unwrap_or_default()
                    .to_string()
            } else {
                leaf_row.name.clone()
            }
        });
        if let Some(a) = a_name.filter(|n| !n.is_empty()) {
            if a != subzone_text {
                zone_text = a;
                subzone_text = String::new();
            }
        }
        // The hit group's own row refills the subzone.
        if let Some(b) = group
            .as_ref()
            .map(|r| r.name.as_str())
            .filter(|n| !n.is_empty())
        {
            subzone_text = b.to_string();
        }
    }
    let signal = ZoneSignal {
        zone_id: zone,
        zone_text,
        subzone_text,
        indoor,
    };
    let minimap_text = if signal.subzone_text.is_empty() {
        signal.zone_text.clone()
    } else {
        signal.subzone_text.clone()
    };

    let event = elect_event(&cache, &signal);
    let minimap_changed = cache.minimap_text != minimap_text;
    // The step's keys changed, so the gate at `0x78f16d`/`0x78f16f` passed; `0x5204c0` would
    // run its id writes and `0x5206d9` usable update, and `0x520685`-`0x5206a6` fires nothing.
    if event.is_none() && !minimap_changed {
        return quiet;
    }

    // GetZonePVPInfo (`0x51ba50`): the subzone's flags when there is one, else the zone's, name a
    // sanctuary (`0x800`), arena (`0x80`) or combat (`0x1000000`) type. Otherwise a territory, on a
    // PvP realm or in a zone flagged `0x10`: contested on flag `0x40000`, else the zone's
    // FactionGroupMask against our template's friend then enemy masks (friendly without one),
    // contested when neither; factionName is FactionGroup.dbc's name for the zone's mask bit.
    let zone_row = areas.0.get(zone);
    let subzone = leaf != zone;
    let flags = if subzone {
        leaf_row.flags
    } else {
        zone_row.map_or(0, |r| r.flags)
    };
    let special = if flags & 0x800 != 0 {
        Some("sanctuary")
    } else if flags & 0x80 != 0 {
        Some("arena")
    } else if flags & 0x100_0000 != 0 {
        Some("combat")
    } else {
        None
    };
    let realm_pvp = roster.as_ref().is_some_and(|r| r.realm_is_pvp());
    let territory = || {
        let row = zone_row?;
        let store = self_store.single().ok()?;
        if !territory_visible(realm_pvp, row.flags) {
            return None;
        }
        let catalog = factions.as_ref().map(|f| f.catalog());
        let tpl = catalog.and_then(|c| c.template(store.0.unit_faction_template()?));
        let mask = row.faction_group_mask;
        let ty = match tpl {
            _ if flags & 0x4_0000 != 0 => "contested",
            None => "friendly",
            Some(t) if mask & t.friend_group_mask != 0 => "friendly",
            Some(t) if mask & t.enemy_group_mask != 0 => "hostile",
            Some(_) => "contested",
        };
        Some((
            ty,
            catalog
                .and_then(|c| c.faction_group_name(mask))
                .unwrap_or(""),
        ))
    };
    let (pvp, pvp_subzone) = match special {
        Some(ty) => (Some((ty, "")), subzone),
        None => (territory(), false),
    };
    let pvp_type = pvp.map_or("", |(ty, _)| ty);

    // A new, non-empty real zone text is stored, then runs the chat's zone update ahead of the
    // zone event (`0x5205e7`-`0x520680`, `0x5206a6`).
    let zone_update = !real_zone_text.is_empty()
        && real_zone_text.to_lowercase() != cache.real_zone_text.to_lowercase();
    if zone_update {
        cache.real_zone_text = real_zone_text.clone();
    }
    let texts = benilla_ui::script::ZoneTexts {
        zone: signal.zone_text.clone(),
        real_zone: real_zone_text,
        subzone: signal.subzone_text.clone(),
        minimap: minimap_text.clone(),
        pvp_type: pvp.map(|(ty, _)| ty.to_string()),
        pvp_faction: pvp
            .map(|(_, faction)| faction)
            .filter(|f| !f.is_empty())
            .map(str::to_string),
        pvp_subzone,
        pvp_poi: leaf_row.flags & 0x8000 != 0,
    };

    let flags = self_store.single().ok().map(|s| s.0.unit_flags());
    let (running, waiting) = cinematic
        .as_deref()
        .map_or((false, false), |c| (c.is_playing(), c.is_waiting()));
    let chat_zone_update =
        zone_update && crate::ui_chat::zone_text_runs_zone_update(flags, running, waiting);
    if let Some(event) = event {
        debug!(
            "area: {event} → zone {:?} / sub {:?} ({pvp_type})",
            signal.zone_text, signal.subzone_text
        );
    }
    if minimap_changed {
        debug!("area: minimap zone text → {minimap_text:?}");
    }
    cache.zone_id = Some(signal.zone_id);
    cache.zone_text = signal.zone_text;
    cache.subzone_text = signal.subzone_text;
    cache.minimap_text = minimap_text;
    cache.indoor = signal.indoor;
    Some(ZoneStep {
        select_map,
        feedback: Some(ZoneFeedback {
            texts,
            chat_zone_update,
            event,
        }),
    })
}

/// The game shutdown (`0x529160` at `0x52928a`, `0x529290`, `0x529296`): the zone, area and WMO
/// group ids, the text cache, the step's sound state and the step's change keys (`0x78e960` at
/// `0x4065b9`) clear; a `/reload` keeps them.
pub(crate) fn shutdown_zone_state(world: &mut World) {
    if let Some(mut ids) = world.get_resource_mut::<ZoneIds>() {
        *ids = ZoneIds::default();
    }
    if let Some(mut cache) = world.get_resource_mut::<ZoneCache>() {
        *cache = ZoneCache::default();
    }
    if let Some(mut texts) = world.get_resource_mut::<ZoneTextState>() {
        *texts = ZoneTextState::default();
    }
    if let Some(mut slots) = world.get_resource_mut::<crate::sound::zone_slots::ZoneSoundSlots>() {
        *slots = Default::default();
    }
    if let Some(mut keys) = world.get_resource_mut::<ZoneStepKeys>() {
        *keys = ZoneStepKeys::default();
    }
}

/// `0x77fbf0` on the link's claimed group (`0x77fc64`, `0x77fc75`): the group's `WMOAreaTable`
/// row flag `0x4` forces outdoors and `0x2` forces indoors, else the group's own exterior bit
/// (`0x77fcbe`).
fn group_outdoors(exterior: bool, flags: u32) -> bool {
    if flags & 0x4 != 0 {
        return true;
    }
    if flags & 0x2 != 0 {
        return false;
    }
    exterior
}

/// `0x77fbf0`'s terrain leg (`0x77fc79`): an `AreaTable` row flagged `0x4000000` is outdoors and
/// `0x2000000` indoors, else outdoors (`0x77fcae`, `0x77fcb5`).
fn terrain_outdoors(flags: u32) -> bool {
    if flags & 0x400_0000 != 0 {
        return true;
    }
    if flags & 0x200_0000 != 0 {
        return false;
    }
    true
}

/// `0x51a1d0`: the zone-step area id's row (`ZoneIds.area`) else the zone's (`ZoneIds.zone`),
/// flagged `0x400` without `0x20000000`.
fn flyable_area(areas: &AreaTableCatalog, ids: ZoneIds) -> bool {
    areas
        .get(ids.area)
        .or_else(|| areas.get(ids.zone))
        .is_some_and(|r| r.flags & 0x400 != 0 && r.flags & 0x2000_0000 == 0)
}

/// `0x780240`'s pose test: the entity's link list is rebuilt (`0x7a1bc0` at `0x7804e9`) once its
/// position moves more than 0.000001 squared or its box or sphere delta more than 0.0001.
const LINK_RELINK_EPS_SQ: f32 = 1.0e-6;

/// The player's link cast between changes: the map entity's link list, which 12340 rebuilds when
/// its pose moves (`0x780240` -> `0x7a1bc0` at `0x7804e9`) or when the list is empty (`0x7a1e90`
/// calls `0x7a1bc0` at `0x7a2057`), and an arriving building empties the lists its group's box
/// overlaps (`0x7b6110` calls `0x7c1f20` at `0x7b63ae`); benilla re-casts on the placement spawn
/// epoch, which moves on every placement spawn, handoff and release, overlapping or not.
#[derive(Resource, Default)]
struct PlayerLinkCast {
    last: Option<PlayerLinkSample>,
}

#[derive(Clone, Copy)]
struct PlayerLinkSample {
    pos: Vec3,
    mid: Vec3,
    spawn_epoch: u64,
    claimed: Option<benilla_world::terrain_stream::WmoGroupAt>,
    group_flags: u32,
}

impl PlayerLinkCast {
    /// The claim at `pos`/`mid`: a fresh `0x77fbf0` link sample only when the player moved, the
    /// placement epoch moved, or no sample was cast yet; a standing player casts nothing.
    fn sample(
        &mut self,
        area: &benilla_world::terrain_stream::AreaAtPosition,
        pos: Vec3,
        mid: Vec3,
        spawn_epoch: u64,
    ) -> (Option<benilla_world::terrain_stream::WmoGroupAt>, u32) {
        let stale = self.last.is_none_or(|last| {
            last.spawn_epoch != spawn_epoch
                || last.pos.distance_squared(pos) > LINK_RELINK_EPS_SQ
                || last.mid.distance_squared(mid) > LINK_RELINK_EPS_SQ
        });
        if stale {
            let (claimed, group_flags) = area.link_place_at(mid);
            self.last = Some(PlayerLinkSample {
                pos,
                mid,
                spawn_epoch,
                claimed,
                group_flags,
            });
        }
        let last = self.last.expect("just filled");
        (last.claimed, last.group_flags)
    }
}

/// The player's live place (`0x71b7f0` -> `0x77fbf0` on the active player's map entity), read each
/// frame from the player's link claim and `0x51a1d0`'s zone-step area row; the link cast runs only
/// on a move or a placement change.
fn refresh_player_place(
    area: &benilla_world::terrain_stream::AreaAtPosition,
    players: &Query<(&Transform, Option<&benilla_world::world_unit::WorldUnit>), With<SelfPlayer>>,
    areas: &AreaTableCatalog,
    ids: ZoneIds,
    spawn_epoch: u64,
    cast: &mut PlayerLinkCast,
    place: &mut PlayerPlace,
) {
    let outdoors = match players.single() {
        Ok((tf, body)) => {
            let (pos, mid) = unit_pose(tf, body);
            let (claimed, group_flags) = cast.sample(area, pos, mid, spawn_epoch);
            match claimed {
                Some(group) => group_outdoors(group.exterior, group_flags),
                None => {
                    let flags = area
                        .terrain_area_at(pos)
                        .and_then(|id| areas.get(id))
                        .map_or(0, |row| row.flags);
                    terrain_outdoors(flags)
                }
            }
        }
        // `0x77fbf0` with no object returns outdoors (`0x77fbfe`).
        Err(_) => true,
    };
    let fresh = PlayerPlace {
        indoors: !outdoors,
        flyable_area: flyable_area(areas, ids),
    };
    if *place != fresh {
        *place = fresh;
    }
}

/// The zone-step sound state resources, one system parameter so the zone update stays within
/// Bevy's parameter limit.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ZoneSoundParams<'w> {
    slots: ResMut<'w, crate::sound::zone_slots::ZoneSoundSlots>,
    overrides: Option<Res<'w, crate::sound::zone_slots::ZoneSoundOverrides>>,
    world_states: Option<Res<'w, crate::world_state::WorldStates>>,
    config: Option<Res<'w, crate::sound::SoundConfig>>,
    movie: Option<Res<'w, crate::ui_movie::MoviePlaying>>,
}

/// Set by the `SMSG_UPDATE_WORLD_STATE` arm (`0x526a1f`), consumed by the client idle before the
/// zone sounds' idle so the refresh runs in the same frame as the packet.
#[derive(Resource, Default, Debug)]
pub(crate) struct ZoneSoundRefreshPending(pub(crate) bool);

/// `0x4c6710`: the zone sound refresh `SMSG_UPDATE_WORLD_STATE` runs after writing its value. The
/// active mover, else the active player, gives the leaf area (`0x782560` -> the leaf `AreaTable`
/// row), its parent zone (the leaf itself when it has none), the inside verdict (`0x77f090`) and
/// the exact group and whole-WMO `WMOAreaTable` rows (`0x7a1640`), then `0x78e9a0` writes the
/// slots. `SMSG_INIT_WORLD_STATES` does not call it; neither does it touch `ZoneIds` or send a zone
/// update.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ForceZoneSounds<'w, 's> {
    area: benilla_world::terrain_stream::AreaAtPosition<'w, 's>,
    areas: Option<Res<'w, AreaTableRes>>,
    sounds: Option<Res<'w, crate::sound::zone::AreaSounds>>,
    overrides: Option<Res<'w, crate::sound::zone_slots::ZoneSoundOverrides>>,
    slots: Option<ResMut<'w, crate::sound::zone_slots::ZoneSoundSlots>>,
    world_states: Option<Res<'w, crate::world_state::WorldStates>>,
    time: Option<Res<'w, Time>>,
    config: Option<Res<'w, crate::sound::SoundConfig>>,
    movie: Option<Res<'w, crate::ui_movie::MoviePlaying>>,
    movers: Query<
        'w,
        's,
        (
            &'static Transform,
            Option<&'static benilla_world::world_unit::WorldUnit>,
        ),
        With<crate::net::ActiveMover>,
    >,
    players: Query<
        'w,
        's,
        (
            &'static Transform,
            Option<&'static benilla_world::world_unit::WorldUnit>,
        ),
        With<SelfPlayer>,
    >,
}

/// `refresh_zone_sounds` as a cached system: the client idle runs it when the world-state arm
/// left [`ZoneSoundRefreshPending`] set.
fn refresh_zone_sounds(mut force: ForceZoneSounds) {
    force.run();
}

impl ForceZoneSounds<'_, '_> {
    /// Re-run the area sound update at the mover's (else the player's) pose.
    pub(crate) fn run(&mut self) {
        let Some(slots) = self.slots.as_deref_mut() else {
            return;
        };
        let pose = self
            .movers
            .iter()
            .next()
            .map(|(tf, body)| unit_pose(tf, body))
            .or_else(|| {
                self.players
                    .iter()
                    .next()
                    .map(|(tf, body)| unit_pose(tf, body))
            });
        let Some((pos, mid)) = pose else {
            return;
        };
        let sample = self.area.sample_at(pos, mid);
        let Some(leaf) = sample.area else {
            return;
        };
        let Some(areas) = self.areas.as_deref() else {
            return;
        };
        let Some(leaf_row) = areas.0.get(leaf) else {
            return;
        };
        let catalog = self.sounds.as_deref().map(|s| &s.0);
        let (leaf_entry, zone_entry) = if leaf_row.zone_id != 0 {
            (
                catalog.and_then(|c| c.area(leaf)),
                catalog.and_then(|c| c.area(leaf_row.zone_id)),
            )
        } else {
            (None, catalog.and_then(|c| c.area(leaf)))
        };
        let (group, default) = match &sample.wmo_rows {
            Some((_, group, default)) => (group.as_ref(), default.as_ref()),
            None => (None, None),
        };
        let cx = crate::sound::zone_slots::music_context(
            self.time.as_deref().map_or(0.0, Time::elapsed_secs_f64),
            self.config.as_deref(),
            self.movie.as_deref(),
        );
        let overrides = self
            .overrides
            .as_deref()
            .map_or(&[][..], |o| o.0.as_slice());
        crate::sound::zone_slots::area_list_update_sounds(
            slots,
            catalog,
            overrides,
            self.world_states.as_deref(),
            zone_entry,
            leaf_entry,
            default,
            group,
            sample.inside,
            cx,
        );
    }
}

/// The shared area catalog and the zone-event feed.
pub(crate) struct AreaPlugin;

impl Plugin for AreaPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PlayerPlace>()
            .init_resource::<PlayerLinkCast>()
            .init_resource::<ZoneIds>()
            .init_resource::<ZoneSoundRefreshPending>()
            .init_resource::<crate::sound::zone_slots::ZoneSoundSlots>()
            .init_resource::<ZoneCache>()
            .init_resource::<ZoneTextState>()
            .init_resource::<ZoneStepKeys>()
            .init_resource::<ZoneUpdateCounter>()
            .add_systems(
                Startup,
                (load_area_table, load_area_groups).after(AssetSet::Open),
            )
            .add_systems(
                crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Client),
                // The client idle (`0x403340`): after the game time's tick (`0x40334a`), the zone
                // update (`0x6d7bb0` at `0x403352`).
                feed_zone_events.after(crate::minimap::tick_game_clock),
            )
            .add_systems(
                Update,
                // The world frame's area reads, after its stream (`0x782560` at `0x783434`): the
                // characters' ambient (`0x7831a0`) and the player's live place (`0x71b7f0` ->
                // `0x77fbf0`), one system so no per-frame pass is added; ahead of the scene's
                // update work, which rescatters clutter through the streamer these read.
                world_area_step
                    .in_set(crate::game_loop::WorldStep::World)
                    .before(benilla_world::schedule::WorldWork::Update),
            )
            .console_command(
                "characterAmbient",
                "Multiply the ambient on characters, 0.0 - 1.0 (0 hands it back to the area).",
                character_ambient_command,
            );
    }
}

/// The world frame's area step: the character ambient (`0x7831a0`, the `AmbientMultiplier` of the
/// player's area row eases the factor in) and the live player place (`0x71b7f0` -> `0x77fbf0`).
#[allow(clippy::too_many_arguments)] // the ambient's inputs and the place's, one system
fn world_area_step(
    time: Res<Time>,
    current: Option<Res<benilla_world::terrain_stream::CurrentArea>>,
    areas: Option<Res<AreaTableRes>>,
    ambient: Option<ResMut<benilla_world::lighting::CharacterAmbient>>,
    area: benilla_world::terrain_stream::AreaAtPosition,
    players: Query<(&Transform, Option<&benilla_world::world_unit::WorldUnit>), With<SelfPlayer>>,
    ids: Option<Res<ZoneIds>>,
    placements: Option<Res<benilla_world::terrain_stream::Placements>>,
    mut place: ResMut<PlayerPlace>,
    mut cast: ResMut<PlayerLinkCast>,
) {
    let Some(areas) = areas else { return };
    if let (Some(current), Some(mut ambient)) = (current, ambient) {
        if let Some(row) = current.0.and_then(|id| areas.0.character_ambient_row(id)) {
            // Written only on a change: the light packer and the interior refold watch it.
            let mut next = *ambient;
            next.follow_area(row.ambient_multiplier, time.delta_secs());
            if next != *ambient {
                *ambient = next;
            }
        }
    }
    refresh_player_place(
        &area,
        &players,
        &areas.0,
        ids.as_deref().copied().unwrap_or_default(),
        placements.as_deref().map_or(0, |p| p.spawn_epoch()),
        &mut cast,
        &mut place,
    );
}

/// `characterAmbient <v>` (`0x77f750`). Deviation: an argument that does not parse prints the range
/// line, where the reference's `sscanf` leaves the value undefined.
fn character_ambient_command(world: &mut World, args: &str) -> Vec<String> {
    let range = "Ambient multiply range 0.0 - 1.0.".to_string();
    let Ok(v) = args.trim().parse::<f32>() else {
        return vec![range];
    };
    let Some(mut ambient) = world.get_resource_mut::<benilla_world::lighting::CharacterAmbient>()
    else {
        return Vec::new();
    };
    match ambient.pin(v) {
        Ok(()) => Vec::new(),
        Err(line) => vec![line.to_string()],
    }
}

#[cfg(test)]
mod tests {
    /// The player's area drives the factor through its lighting row, and the console pins it.
    #[test]
    fn the_character_ambient_follows_the_area_and_the_console() {
        use super::*;
        use benilla_formats::AreaTableRow;
        use benilla_world::lighting::CharacterAmbient;
        use benilla_world::terrain_stream::CurrentArea;
        let row = |zone_id, m| AreaTableRow {
            map_id: 530,
            zone_id,
            explore_flag: 0,
            flags: 0,
            faction_group_mask: 0,
            exploration_level: 0,
            name: String::new(),
            ambient_multiplier: m,
        };
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<CharacterAmbient>()
            .init_resource::<PlayerPlace>()
            .init_resource::<super::PlayerLinkCast>()
            .init_resource::<benilla_world::terrain_stream::TerrainStreamer>()
            .init_resource::<bevy::prelude::Assets<benilla_assets::AdtTile>>()
            .init_resource::<bevy::prelude::Assets<benilla_assets::WmoModel>>()
            .insert_resource(CurrentArea(Some(3538)))
            .insert_resource(super::AreaTableRes(AreaTableCatalog::from_rows(vec![
                (3483, row(0, 0.6)),
                (3538, row(3483, 0.0)),
            ])))
            .add_systems(Update, super::world_area_step)
            .add_plugins(crate::console::ConsolePlugin)
            .console_command("characterAmbient", "", super::character_ambient_command);
        let factor = |app: &App| app.world().resource::<CharacterAmbient>().factor;
        // A long frame lands at once on Hellfire's 1 + 2 × 0.6, read through Honor Hold's parent.
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs(2));
        app.update();
        assert!((factor(&app) - 2.2).abs() < 1e-6, "{}", factor(&app));
        let out = crate::console::execute(app.world_mut(), "characterAmbient 2");
        assert_eq!(out, vec!["Ambient multiply range 0.0 - 1.0.".to_string()]);
        assert!(crate::console::execute(app.world_mut(), "characterAmbient 0.25").is_empty());
        app.update();
        assert_eq!(factor(&app), 1.5, "pinned over the area");
    }

    #[test]
    fn the_area_leg_names_a_lone_area_and_passes_a_listed_one_or_its_parent() {
        use benilla_formats::{AreaGroup, AreaTableRow};
        let area = |zone_id| AreaTableRow {
            map_id: 0,
            zone_id,
            explore_flag: 0,
            flags: 0,
            faction_group_mask: 0,
            exploration_level: 0,
            name: String::new(),
            ambient_multiplier: 0.0,
        };
        let areas = AreaTableCatalog::from_rows(vec![(50, area(0)), (51, area(50)), (60, area(0))]);
        let group = |id, listed: &[u32]| {
            let mut a = [0; 6];
            a[..listed.len()].copy_from_slice(listed);
            AreaGroup {
                id,
                areas: a,
                next: 0,
            }
        };
        let groups = AreaGroupCatalog::from_rows([group(1, &[50]), group(2, &[50, 70])]);
        let refusal = |g, here| super::area_refusal(g, here, &groups, &areas);

        assert_eq!(refusal(0, 60), None, "no requirement");
        assert_eq!(refusal(1, 50), None, "the area itself");
        assert_eq!(refusal(1, 51), None, "its parent");
        assert_eq!(refusal(1, 60), Some((0x5d, Some(50))), "one area compared");
        assert_eq!(refusal(2, 60), Some((0x96, None)), "two compared");
        assert_eq!(refusal(9, 60), Some((0x96, None)), "no group row");
        assert_eq!(refusal(1, 999), Some((0x96, None)), "no area row");
    }

    use super::*;

    #[test]
    fn pve_gate_uses_the_shipped_ordinary_and_capital_zone_flags() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let areas = benilla_formats::load_area_table_catalog(&mut chain).expect("AreaTable");
        let elwynn = areas.get(12).expect("Elwynn Forest");
        let stormwind = areas.get(1519).expect("Stormwind City");
        assert!(!territory_visible(false, elwynn.flags));
        assert!(territory_visible(true, elwynn.flags));
        assert!(territory_visible(false, stormwind.flags));
        assert!(territory_visible(true, stormwind.flags));
    }

    fn sig(zone_id: u32, zone: &str, sub: &str, indoor: bool) -> ZoneSignal {
        ZoneSignal {
            zone_id,
            zone_text: zone.into(),
            subzone_text: sub.into(),
            indoor,
        }
    }

    fn cache(zone_id: Option<u32>, zone: &str, sub: &str) -> ZoneCache {
        ZoneCache {
            zone_id,
            zone_text: zone.into(),
            subzone_text: sub.into(),
            ..ZoneCache::default()
        }
    }

    /// The election.
    #[test]
    fn election_matches_the_byte_law() {
        let c = ZoneCache::default();
        assert_eq!(
            elect_event(&c, &sig(12, "Elwynn Forest", "Northshire Valley", false)),
            Some("ZONE_CHANGED_NEW_AREA")
        );

        // Zone hop: NEW_AREA alone, though the texts changed too.
        let c = cache(Some(12), "Elwynn Forest", "");
        assert_eq!(
            elect_event(&c, &sig(40, "Westfall", "The Jansen Stead", false)),
            Some("ZONE_CHANGED_NEW_AREA")
        );

        let c = cache(Some(12), "Elwynn Forest", "");
        assert_eq!(
            elect_event(&c, &sig(12, "Elwynn Forest", "Goldshire", false)),
            Some("ZONE_CHANGED")
        );

        // Inn entry: the indoor override changed the zone text.
        let c = cache(Some(12), "Elwynn Forest", "Goldshire");
        assert_eq!(
            elect_event(&c, &sig(12, "Lion's Pride Inn", "", true)),
            Some("ZONE_CHANGED_INDOORS")
        );

        let c = cache(Some(12), "Lion's Pride Inn", "");
        assert_eq!(
            elect_event(&c, &sig(12, "Elwynn Forest", "Goldshire", false)),
            Some("ZONE_CHANGED")
        );

        let c = cache(Some(12), "Elwynn Forest", "Goldshire");
        assert_eq!(
            elect_event(&c, &sig(12, "Elwynn Forest", "Goldshire", false)),
            None
        );
    }

    /// The game shutdown zeroes the zone ids and the zone-text cache (`0x529160` at `0x52928a`).
    #[test]
    fn the_game_shutdown_zeroes_the_zone_ids_and_text_cache() {
        let mut world = World::new();
        world.insert_resource(ZoneIds {
            zone: 12,
            area: 9,
            wmo_group: 7,
        });
        world.insert_resource(ZoneCache {
            zone_id: Some(12),
            zone_text: "Elwynn Forest".into(),
            ..Default::default()
        });
        world.insert_resource(ZoneTextState(benilla_ui::script::ZoneTexts {
            zone: "Elwynn Forest".into(),
            real_zone: "Elwynn Forest".into(),
            minimap: "Goldshire".into(),
            pvp_type: Some("friendly".into()),
            ..Default::default()
        }));
        shutdown_zone_state(&mut world);
        assert_eq!(*world.resource::<ZoneIds>(), ZoneIds::default());
        let cache = world.resource::<ZoneCache>();
        assert_eq!(cache.zone_id, None);
        assert!(cache.zone_text.is_empty());
        assert_eq!(*world.resource::<ZoneTextState>(), ZoneTextState::default());
    }

    /// `0x77fbf0`: a claimed group is outdoors by its `MOGP` `0x8` class unless its
    /// `WMOAreaTable` row's flag `0x4` forces outdoors (`0x77fc64`) or `0x2` forces indoors
    /// (`0x77fc75`, `0x77fcba`); over terrain the leaf row's `0x4000000` (`0x77fcae`) and
    /// `0x2000000` (`0x77fcb5`) decide, else outdoors.
    #[test]
    fn the_outdoors_verdict_reads_the_group_class_then_the_row_flags() {
        // Group class without a forcing row.
        assert!(
            super::group_outdoors(true, 0),
            "an exterior group is outdoors"
        );
        assert!(
            !super::group_outdoors(false, 0),
            "an interior group is indoors"
        );
        assert!(
            !super::group_outdoors(false, 0x8),
            "an unrelated row flag leaves the class"
        );
        // `WMOAreaTable` row flags override the class in either direction.
        assert!(
            super::group_outdoors(false, 0x4),
            "flag 0x4 forces outdoors on an interior group"
        );
        assert!(
            !super::group_outdoors(true, 0x2),
            "flag 0x2 forces indoors on an exterior group"
        );
        assert!(
            super::group_outdoors(false, 0x2 | 0x4),
            "0x4 is tested first, so it forces outdoors even with 0x2 set"
        );
        // Terrain leg.
        assert!(super::terrain_outdoors(0), "no flag is outdoors");
        assert!(
            super::terrain_outdoors(0x400_0000),
            "flag 0x4000000 is outdoors"
        );
        assert!(
            !super::terrain_outdoors(0x200_0000),
            "flag 0x2000000 is indoors"
        );
        assert!(
            super::terrain_outdoors(0x400_0000 | 0x200_0000),
            "0x4000000 is tested first"
        );
    }

    /// `0x51a1d0`: the zone-step area id's row (else the zone's) flagged `0x400` without
    /// `0x20000000`.
    #[test]
    fn the_flyable_area_verdict_reads_the_zone_step_area_then_zone_row() {
        use benilla_formats::AreaTableRow;
        let row = |zone_id, flags| AreaTableRow {
            map_id: 0,
            zone_id,
            explore_flag: 0,
            flags,
            faction_group_mask: 0,
            exploration_level: 0,
            name: String::new(),
            ambient_multiplier: 0.0,
        };
        let areas = AreaTableCatalog::from_rows(vec![
            (12, row(0, 0x400)),
            (13, row(0, 0x400 | 0x2000_0000)),
            (14, row(0, 0x400)),
            (15, row(14, 0x400)),
            (16, row(14, 0)),
        ]);
        let ids = |area, zone| ZoneIds {
            zone,
            area,
            wmo_group: 0,
        };
        assert!(super::flyable_area(&areas, ids(12, 0)), "the area row");
        assert!(
            !super::flyable_area(&areas, ids(13, 12)),
            "0x20000000 clears it"
        );
        assert!(
            !super::flyable_area(&areas, ids(99, 13)),
            "an absent area row falls to the zone row, which is not flyable"
        );
        assert!(
            super::flyable_area(&areas, ids(99, 12)),
            "an absent area row falls to a flyable zone row"
        );
        assert!(
            super::flyable_area(&areas, ids(0, 14)),
            "area 0 is absent and falls to the zone"
        );
        assert!(
            super::flyable_area(&areas, ids(15, 12)),
            "the area row's own flags decide without falling back"
        );
        assert!(
            !super::flyable_area(&areas, ids(16, 12)),
            "a present non-flyable area row never falls back to a flyable zone"
        );
    }

    /// The override skip (abbey) and fire (inn) branches on the install's data.
    #[test]
    fn indoor_naming_matches_the_byte_law_on_real_data() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("chain");
        let cat = benilla_formats::load_wmo_area_catalog(&mut chain).expect("WMOAreaTable");

        // Abbey (WMO 59, name-set 1): the default name equals the yard subzone, so no override.
        let default = cat.default_row(59, 1).expect("abbey default row");
        assert_eq!(default.name, "Northshire Abbey");
        let group = cat.group_row(59, 1, 1934).expect("abbey main hall row");
        assert_eq!(group.name, "Main Hall");
        assert_eq!(
            group.area_table_id, 24,
            "the leaf stays Northshire Abbey (24)"
        );
        // Rooms have distinct rows, so a room hop re-fires the dedup.
        let library = cat.group_row(59, 1, 1943).expect("library row");
        assert_ne!(group.id, library.id, "distinct rows exist per room");

        let unnamed = cat.group_row(59, 1, 1935).expect("unnamed room row");
        assert!(unnamed.name.is_empty());

        // Goldshire inn (WMO 53, name-set 2): only a whole-WMO row, named unlike the street, so
        // the override fires and the subzone stays nulled.
        let inn = cat.default_row(53, 2).expect("the inn's whole-WMO row");
        assert_eq!(inn.name, "Lion's Pride Inn");
        assert_eq!(inn.area_table_id, 0);
        assert!(
            cat.group_row(53, 2, 0).is_none_or(|g| g.name.is_empty()),
            "no named group rows — query B leaves the nulled subzone alone"
        );
    }
}
