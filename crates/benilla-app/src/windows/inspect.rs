//! Inspect: the target (`0xc24220`), the inspected honor cells and teams (`0xc24208`-`0xc2422c`,
//! `0xc241c0`), and the inspect item table (`[0xc9eae0]`), as 12340 keeps them engine-side. The
//! verbs act and read at the call ([`InspectLive`]); the packet handlers write these and raise
//! their events at their steps. Another player's inventory guids are server-private, so there are
//! no item objects: a slot is the `PLAYER_VISIBLE_ITEM_*` entry, its link and enchants the item
//! table's when the table is tagged with that player (`0x6de360`).

use bevy::prelude::*;

use benilla_protocol::messages::InspectItem;
use benilla_protocol::{SessionEvent, SessionEventKind as K};
use benilla_ui::script::{InspectArenaTeamWords, InspectHonorData, InvSlotView};

use crate::items::Items;
use crate::net::NetHandlerApp;
use crate::units::entities::ItemDisplays;
use benilla_session::net::{ClientCommand, GuidIndex, NetCommands, ObjectStore};

/// The inspect target (`0xc24220`): set by `NotifyInspect` (`0x5e76cb`) and cleared by `ClearInspectPlayer` (`0x5e78ae`) when called.
#[derive(Resource, Default)]
pub(crate) struct InspectGuid(u64);

impl InspectGuid {
    pub(crate) fn get(&self) -> u64 {
        self.0
    }

    /// Set the target; whether it moved (`0x5e76c1`).
    pub(crate) fn set(&mut self, guid: u64) -> bool {
        std::mem::replace(&mut self.0, guid) != guid
    }
}

/// The inspected player's honor and teams: the reply's cells (`0xc24208`-`0xc24218`), its latch
/// (`0xc24228`), the ask in flight (`0xc2422c`), the three teams' words (`0xc241c0`, 24 bytes
/// each) and the inspect asks the team cache owes a callback (`0x5e7640`).
#[derive(Resource, Default)]
pub(crate) struct InspectHonor {
    /// Written only by the reply's handler (`0x5e7a50`): a new target leaves them standing.
    cells: InspectHonorData,
    latch: bool,
    pending: bool,
    teams: [InspectArenaTeamWords; 3],
    /// The team ids `GetInspectArenaTeamData` asked the cache for on a miss, in order.
    team_waits: Vec<u32>,
}

impl InspectHonor {
    /// A new or cleared target (`0x5e76d9`-`0x5e76e3`, `0x5e78b8`-`0x5e78c2`): the latch, the ask
    /// and the three team ids drop; the cells and the other team words stand.
    fn retarget(&mut self) {
        self.latch = false;
        self.pending = false;
        for t in &mut self.teams {
            t.team_id = 0;
        }
    }

    /// `MSG_INSPECT_HONOR_STATS`'s writes (`0x5e7a50`): the cells, the latch set, the ask done.
    pub(crate) fn reply(&mut self, cells: InspectHonorData) {
        self.cells = cells;
        self.latch = true;
        self.pending = false;
    }

    /// `MSG_INSPECT_ARENA_TEAMS`'s slot write (`0x5e7b57`).
    pub(crate) fn set_team(&mut self, slot: usize, words: InspectArenaTeamWords) {
        if let Some(t) = self.teams.get_mut(slot) {
            *t = words;
        }
    }

    /// The inspect asks waiting on `team_id`'s record, taken off in order.
    pub(crate) fn take_team_waits(&mut self, team_id: u32) -> usize {
        let before = self.team_waits.len();
        self.team_waits.retain(|&t| t != team_id);
        before - self.team_waits.len()
    }
}

/// The inspect item table (`[0xc9eae0]`): allocated by the first `SMSG_INSPECT_TALENT` and tagged
/// with its player (`0x6ce0ff`-`0x6ce120`); `SMSG_INSPECT_RESULTS_UPDATE` refills it without the
/// tag (`0x6ce070`).
#[derive(Resource, Default)]
pub(crate) struct InspectTable(Option<ItemTable>);

struct ItemTable {
    tag: u64,
    items: Vec<InspectItem>,
}

/// The world leave's inspect part (`0x5eaf70`): a held target, its honor latch, ask and teams and
/// the talent target go (`0x5eaff5`-`0x5eb022`).
pub(crate) fn leave_world(world: &mut World) {
    if !world
        .get_resource_mut::<InspectGuid>()
        .is_some_and(|mut g| g.set(0))
    {
        return;
    }
    if let Some(mut honor) = world.get_resource_mut::<InspectHonor>() {
        honor.retarget();
    }
    // The talent target's reset with no player (`0x5eb022`).
    if let Some(mut talents) = world.get_resource_mut::<crate::windows::talent::TalentState>() {
        talents.0.set_inspect_target(0, None);
    }
}

/// What the inspect verbs reach when called: the target, the honor cells, the item table, the
/// unit's descriptor and the tables a slot resolves through.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct InspectLive<'w, 's> {
    guid: Option<ResMut<'w, InspectGuid>>,
    honor: Option<ResMut<'w, InspectHonor>>,
    table: Option<Res<'w, InspectTable>>,
    net: Option<Res<'w, NetCommands>>,
    index: Option<Res<'w, GuidIndex>>,
    stores: Query<'w, 's, &'static ObjectStore>,
    items: Option<Res<'w, Items>>,
    icons: Option<Res<'w, ItemDisplays>>,
    // `SpellItemEnchantment` names the enchant lines, `ItemRandomProperties` the roll suffix.
    enchants: Option<Res<'w, crate::items::Enchants>>,
    props: Option<Res<'w, crate::items::RandomProperties>>,
    names: Option<Res<'w, crate::units::names::NameCache>>,
}

impl InspectLive<'_, '_> {
    fn target(&self) -> u64 {
        self.guid.as_deref().map_or(0, InspectGuid::get)
    }

    /// `CMSG_INSPECT` (`0x5228c3`), then the target (`0x52291a`); whether it moved (`0x5e76c1`),
    /// where the latch, the ask and the teams drop and the caller resets the talent target
    /// (`0x5e76f2`).
    pub(crate) fn notify(&mut self, guid: u64) -> bool {
        if let Some(net) = self.net.as_deref() {
            let _ = net.0.send(ClientCommand::Inspect { target: guid });
        }
        let moved = self.guid.as_mut().is_none_or(|g| g.set(guid));
        if moved {
            if let Some(honor) = self.honor.as_mut() {
                honor.retarget();
            }
        }
        moved
    }

    /// `ClearInspectPlayer`'s clears (`0x5e7890`) with a target held; whether one was, where the
    /// caller resets the talent target (`0x5e78d5`).
    pub(crate) fn clear(&mut self) -> bool {
        let held = self.guid.as_mut().is_some_and(|g| g.set(0));
        if held {
            if let Some(honor) = self.honor.as_mut() {
                honor.retarget();
            }
        }
        held
    }

    pub(crate) fn inspect_target(&self) -> Option<u64> {
        Some(self.guid.as_deref()?.get())
    }

    pub(crate) fn honor(&self) -> Option<(bool, InspectHonorData)> {
        let h = self.honor.as_deref()?;
        Some((h.latch, h.cells))
    }

    /// `RequestInspectHonorData` (`0x5e9140`): with no reply latched, none pending and a target,
    /// `MSG_INSPECT_HONOR_STATS` and `MSG_INSPECT_ARENA_TEAMS` for it, then the pending latch
    /// (`0x5e9207`).
    pub(crate) fn request_honor(&mut self) {
        let target = self.target();
        let Some(honor) = self.honor.as_mut() else {
            return;
        };
        if honor.latch || honor.pending || target == 0 {
            return;
        }
        if let Some(net) = self.net.as_deref() {
            let _ = net.0.send(ClientCommand::InspectHonorStats { target });
        }
        honor.pending = true;
    }

    /// The team words in 0-based `slot` with a team id (`0x5e8030`).
    pub(crate) fn team(&self, slot: usize) -> Option<InspectArenaTeamWords> {
        self.honor
            .as_deref()?
            .teams
            .get(slot)
            .copied()
            .filter(|t| t.team_id != 0)
    }

    /// A miss on `team_id`'s record: the inspect callback linked (`0x5e7640`).
    pub(crate) fn wait_for_team(&mut self, team_id: u32) {
        if let Some(honor) = self.honor.as_mut() {
            honor.team_waits.push(team_id);
        }
    }

    /// The table's entries for `guid` when it is tagged with it (`0x6de360`).
    fn table_items(&self, guid: u64) -> Option<&[InspectItem]> {
        let t = self.table.as_deref()?.0.as_ref()?;
        (t.tag == guid).then_some(t.items.as_slice())
    }

    /// The inspected `guid`'s worn gems by colour (`0x6de4d0`): meta, red, yellow and blue, each
    /// gem in a counted item's sockets once per colour bit; a table not tagged with `guid` counts
    /// nothing.
    pub(crate) fn gem_counts(&self, guid: u64) -> [i32; 4] {
        let mut counts = [0; 4];
        let (Some(items), Some(enchants)) = (self.table_items(guid), self.enchants.as_deref())
        else {
            return counts;
        };
        for item in items.iter().filter(|i| i.counts_gems) {
            for &id in &item.enchants[2..=4] {
                let Some(t) = enchants.1.gem_type(id).filter(|&t| t != 0) else {
                    continue;
                };
                for (bit, n) in counts.iter_mut().enumerate() {
                    if t & (1 << bit) != 0 {
                        *n += 1;
                    }
                }
            }
        }
        counts
    }

    /// The inspected `guid`'s 1-based inventory slot (`0x5e7cf0`): the id, icon and quality off the
    /// unit's visible item (`0x6de330`); the link's enchant, gems, roll and seed, the enchant lines
    /// and the creator off the item table when it is tagged with `guid`, else the visible item's two
    /// enchants (`0x6de360`). With no item object the count is 1 and durability, flags and locks
    /// stay inert.
    pub(crate) fn slot(&self, guid: u64, slot: usize) -> Option<Option<InvSlotView>> {
        let slot0 = u8::try_from(slot.checked_sub(1)?)
            .ok()
            .filter(|&s| s < 19)?;
        let entity = *self.index.as_deref()?.0.get(&guid)?;
        let store = self.stores.get(entity).ok()?;
        let items = self.items.as_deref()?;
        let commands = self.net.as_deref()?;
        let Some(entry) = store.0.player_visible_item_entry(slot0) else {
            return Some(None);
        };
        let rolls = crate::items::RollCatalogs {
            enchants: self.enchants.as_deref(),
            props: self.props.as_deref(),
        };
        let worn = self
            .table_items(guid)
            .and_then(|items| items.iter().find(|i| i.slot == slot0));
        let roll = worn.map_or(0, |w| i32::from(w.random_property));
        // By entry alone (guid 0), as the item cache asks: there is no item object.
        let (name, quality, cached) = match items.template(entry, 0, commands) {
            Some(t) => (
                Some(rolls.name(&t.name, roll as u32)),
                t.quality,
                Some(t.display_info_id),
            ),
            None => (None, 0, None),
        };
        let icon = worn_icon(self.icons.as_deref(), cached, entry);
        let fields = match worn {
            Some(w) => benilla_ui::script::ItemLinkFields {
                enchant: w.enchants[0] as i32,
                gems: [
                    w.enchants[2] as i32,
                    w.enchants[3] as i32,
                    w.enchants[4] as i32,
                ],
                random_property: roll,
                seed: w.seed as i32,
                ..Default::default()
            },
            None => benilla_ui::script::ItemLinkFields {
                enchant: store.0.player_visible_item_enchant(slot0, 0).unwrap_or(0) as i32,
                ..Default::default()
            },
        };
        let link = name
            .as_ref()
            .map(|n| benilla_ui::frames::items::item_link_full(entry, &fields, n, quality));
        let enchants = match worn {
            Some(w) => crate::items::enchant_lines(
                (0..12u8).map(|j| (j, w.enchants[usize::from(j)] as i32, 0, None)),
                rolls.enchants,
            ),
            // The two broadcast enchants, the two `u16` halves of the visible slot's enchant word.
            None => crate::items::enchant_lines(
                (0..2).map(|j| {
                    let id = store.0.player_visible_item_enchant(slot0, j).unwrap_or(0);
                    (j, id as i32, 0, None)
                }),
                rolls.enchants,
            ),
        };
        let creator = worn
            .filter(|w| w.creator != 0)
            .and_then(|w| self.names.as_deref()?.peek_full_name(w.creator));
        Some(Some(InvSlotView {
            item_id: entry,
            icon,
            count: 1,
            quality: quality as i32,
            name,
            link,
            // The tooltip reads an item object's `ITEM_FIELD_FLAGS`, which inspected gear lacks,
            // so it prints the template's bind line.
            already_bound: false,
            enchants,
            creator,
            ..Default::default()
        }))
    }
}

/// A worn slot's icon (`0x5e9bc0`): the cached record's display, else the `Item.dbc` row's
/// (`0x758e50`), through the art lookup (`0x70a910`); display 0 paints no icon, never the question
/// mark (`0x5e9d34`).
fn worn_icon(icons: Option<&ItemDisplays>, cached: Option<u32>, entry: u32) -> Option<String> {
    let display = icons.map_or(cached.unwrap_or(0), |i| i.visible_display(cached, entry));
    (display != 0)
        .then(|| crate::windows::items::item_icon(icons, display))
        .flatten()
}

pub(crate) struct InspectUiPlugin;

impl Plugin for InspectUiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<InspectGuid>()
            .init_resource::<InspectHonor>()
            .init_resource::<InspectTable>()
            .net_handler(K::InspectItems, on_inspect_items)
            .net_handler(K::InspectTalents, on_inspect_talents);
    }
}

/// The worn items of `SMSG_INSPECT_TALENT` (`0x6cdf30`, read after the tag) and of
/// `SMSG_INSPECT_RESULTS_UPDATE` (`0x6ce070`), for the target alone: the entries are cleared and
/// read, the tag left as it stands; with no table yet, the results update reads nothing.
fn on_inspect_items(
    In(ev): In<SessionEvent>,
    mut table: ResMut<InspectTable>,
    target: Res<InspectGuid>,
) {
    let SessionEvent::InspectItems { guid, items } = ev else {
        return;
    };
    if guid != target.get() {
        debug!("inspect: items for {guid:#x}, not the inspected player — skipped");
        return;
    }
    let Some(t) = table.0.as_mut() else {
        return;
    };
    debug!("inspect: {} worn items for {guid:#x}", items.len());
    t.items = items;
}

/// `SMSG_INSPECT_TALENT`'s talents, for the inspected player alone (`0x6ce0da`): the talents read
/// and `INSPECT_TALENT_READY` (`0x6ce0fa`), then the item table allocated and tagged with the
/// player (`0x6ce0ff`-`0x6ce120`), ahead of its items.
fn on_inspect_talents(In(ev): In<SessionEvent>, world: &mut World) {
    let SessionEvent::InspectTalents {
        guid,
        talents: info,
    } = ev
    else {
        return;
    };
    if world.get_resource::<InspectGuid>().map(InspectGuid::get) != Some(guid) {
        return;
    }
    crate::windows::talent::inspect_talents(world, info);
    if let Some(mut table) = world.get_resource_mut::<InspectTable>() {
        match table.0.as_mut() {
            Some(t) => t.tag = guid,
            None => {
                table.0 = Some(ItemTable {
                    tag: guid,
                    items: Vec::new(),
                })
            }
        }
    }
}

/// The inspect pane as the model frame draws it on every frame render (`0x960240`): the unit its
/// `SetUnit` stored (`InspectPaperDollFrame.lua:64`) and its facing. Rendering, no event.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct InspectPane<'w> {
    script: Option<NonSend<'w, benilla_ui::script::UiScript>>,
    index: Res<'w, GuidIndex>,
}

impl InspectPane<'_> {
    /// The pane's unit and yaw; the stock `Model_OnLoad`'s 0.61 before the pane exists.
    pub(crate) fn unit_and_yaw(&self) -> (Option<Entity>, f32) {
        let pane = self
            .script
            .as_deref()
            .and_then(|s| s.model_pane("InspectModelFrame"));
        pane_unit_and_yaw(pane.as_ref(), &self.index)
    }
}

/// The pane draws the copy of the unit `SetUnit` stored (`[+0x368]`, `0x5977f3`; copied at
/// `0x597828`, `0x5978ab`, `0x597b3b`), never its token resolved again: a raid member the raid
/// menu's Inspect names (`raidN`) as well as a target or a party member, and the same unit after
/// the token has moved on.
fn pane_unit_and_yaw(
    pane: Option<&benilla_ui::widget::ModelState>,
    index: &GuidIndex,
) -> (Option<Entity>, f32) {
    let Some(pane) = pane else {
        return (None, 0.61);
    };
    let unit = pane.unit_guid.and_then(|guid| index.0.get(&guid).copied());
    (unit, pane.facing)
}

#[cfg(test)]
mod leave_tests {
    use super::*;

    /// The inspect pane draws the unit its `SetUnit` stored (`0x5977f3`), whatever the token: a
    /// raid member, a token that names another unit by now, and nothing with none stored; before
    /// the pane exists, the stock facing 0.61.
    #[test]
    fn the_inspect_pane_draws_the_unit_its_set_unit_stored() {
        let mut world = World::new();
        let (member, other) = (world.spawn_empty().id(), world.spawn_empty().id());
        let index = GuidIndex(std::collections::HashMap::from([
            (0x77, member),
            (0x88, other),
        ]));
        let pane = |unit: &str, guid: Option<u64>| benilla_ui::widget::ModelState {
            unit: Some(unit.to_string()),
            unit_guid: guid,
            facing: 0.4,
            ..Default::default()
        };
        assert_eq!(
            pane_unit_and_yaw(Some(&pane("raid3", Some(0x77))), &index),
            (Some(member), 0.4),
            "a raid member"
        );
        assert_eq!(
            pane_unit_and_yaw(Some(&pane("target", Some(0x77))), &index).0,
            Some(member),
            "the stored unit, not the target's new one"
        );
        assert_eq!(
            pane_unit_and_yaw(Some(&pane("target", None)), &index).0,
            None,
            "nothing stored"
        );
        assert_eq!(
            pane_unit_and_yaw(Some(&pane("raid3", Some(0x99))), &index).0,
            None,
            "a stored unit out of view"
        );
        assert_eq!(pane_unit_and_yaw(None, &index), (None, 0.61));
    }

    /// `0x758e50`: a slot with no record paints the `Item.dbc` row's art, the record's once it
    /// lands, and with neither no icon (`0x5e9d34`).
    #[test]
    fn a_worn_slot_reads_the_record_then_the_item_dbc_row() {
        use benilla_formats::{ItemDisplay, ItemDisplayCatalog};
        let row = |icon: &str| ItemDisplay {
            icon: Some(icon.into()),
            ..Default::default()
        };
        let mut icons = ItemDisplays::icons_for_tests(ItemDisplayCatalog::from_displays(
            std::collections::HashMap::from([(10, row("Ring_Dbc")), (20, row("Ring_Cache"))]),
        ));
        icons.item_dbc.insert(
            500,
            benilla_formats::ItemDbcRow {
                display: 10,
                ..Default::default()
            },
        );
        assert_eq!(
            worn_icon(Some(&icons), None, 500).as_deref(),
            Some("Ring_Dbc")
        );
        assert_eq!(
            worn_icon(Some(&icons), Some(20), 500).as_deref(),
            Some("Ring_Cache")
        );
        assert_eq!(worn_icon(Some(&icons), None, 501), None);
        assert_eq!(worn_icon(Some(&icons), Some(0), 500), None);
    }

    /// `0x5eafeb`: the leave clears a held target and its talent tabs; with none it does nothing.
    #[test]
    fn the_world_leave_clears_the_inspect_target() {
        use benilla_ui::script::{TalentPages, TalentSide, TalentTabView};
        let tabs = || TalentPages {
            tabs: vec![TalentTabView::default()],
            talents: vec![Vec::new()],
        };
        let mut world = World::new();
        world.init_resource::<InspectGuid>();
        world.init_resource::<InspectHonor>();
        world.init_resource::<crate::windows::talent::TalentState>();
        let held = |world: &World| {
            world
                .resource::<crate::windows::talent::TalentState>()
                .0
                .pages(TalentSide::Inspect)
                .tabs
                .len()
        };
        world
            .resource_mut::<crate::windows::talent::TalentState>()
            .0
            .set_inspect_target(0x56, Some(tabs()));
        world.resource_mut::<InspectGuid>().set(0x56);
        world
            .resource_mut::<InspectHonor>()
            .reply(InspectHonorData::default());
        leave_world(&mut world);
        assert_eq!(world.resource::<InspectGuid>().get(), 0);
        assert_eq!(held(&world), 0, "the talent target reset with no player");
        assert!(!world.resource::<InspectHonor>().latch, "the latch drops");
        world
            .resource_mut::<crate::windows::talent::TalentState>()
            .0
            .set_inspect_target(0x56, Some(tabs()));
        leave_world(&mut world);
        assert_eq!(held(&world), 1, "no target held: nothing to clear");
    }

    /// The talent target resets inside the verbs: `NotifyInspect` on a move (`0x5e76f2`), `ClearInspectPlayer` on a held target (`0x5e78d5`); a guid that is no held player leaves no tabs (`0x5c9f8f`).
    #[test]
    fn the_inspect_verbs_reset_the_talent_target_at_the_call() {
        use benilla_ui::script::{LiveState, TalentPages, TalentSide, TalentTabView};
        let mut world = World::new();
        world.init_resource::<InspectGuid>();
        world.init_resource::<crate::windows::talent::TalentState>();
        let tabs = |world: &World| {
            world
                .resource::<crate::windows::talent::TalentState>()
                .0
                .pages(TalentSide::Inspect)
                .tabs
                .len()
        };
        let seed = |world: &mut World| {
            world
                .resource_mut::<crate::windows::talent::TalentState>()
                .0
                .set_inspect_target(
                    0x55,
                    Some(TalentPages {
                        tabs: vec![TalentTabView::default()],
                        talents: vec![Vec::new()],
                    }),
                );
        };
        let view = |world: &mut World, f: &dyn Fn(&mut dyn LiveState) -> bool| {
            crate::ui_host::script::live::with_world_view(world, |l| f(l))
        };
        seed(&mut world);
        assert!(view(&mut world, &|l| l.notify_inspect(0x56)));
        assert_eq!(
            tabs(&world),
            0,
            "a new target that is no held player: no tabs"
        );
        seed(&mut world);
        assert!(!view(&mut world, &|l| l.notify_inspect(0x56)));
        assert_eq!(tabs(&world), 1, "the same target keeps them");
        view(&mut world, &|l| {
            l.clear_inspect_target();
            true
        });
        assert_eq!(tabs(&world), 0, "a held target's clear resets them");
        seed(&mut world);
        view(&mut world, &|l| {
            l.clear_inspect_target();
            true
        });
        assert_eq!(tabs(&world), 1, "no target held: nothing to reset");
    }

    /// A new target drops the honor latch, the ask and the team ids, and leaves the cells
    /// (`0x5e76d9`-`0x5e76e3`); the same target keeps them.
    #[test]
    fn a_new_inspect_target_drops_the_latch_and_keeps_the_cells() {
        use benilla_ui::script::LiveState;
        let mut world = World::new();
        world.init_resource::<InspectGuid>();
        world.init_resource::<InspectHonor>();
        world.init_resource::<crate::windows::talent::TalentState>();
        let cells = InspectHonorData {
            today_hk: 7,
            ..Default::default()
        };
        world.resource_mut::<InspectGuid>().set(0x56);
        world.resource_mut::<InspectHonor>().reply(cells);
        world.resource_mut::<InspectHonor>().set_team(
            0,
            InspectArenaTeamWords {
                team_id: 9,
                rating: 1500,
                ..Default::default()
            },
        );
        crate::ui_host::script::live::with_world_view(&mut world, |l| l.notify_inspect(0x56));
        assert!(world.resource::<InspectHonor>().latch, "the same target");
        crate::ui_host::script::live::with_world_view(&mut world, |l| l.notify_inspect(0x57));
        let h = world.resource::<InspectHonor>();
        assert!(!h.latch && !h.pending);
        assert_eq!(h.cells.today_hk, 7, "the cells stand");
        assert_eq!(
            (h.teams[0].team_id, h.teams[0].rating),
            (0, 1500),
            "the id drops"
        );
    }
}
