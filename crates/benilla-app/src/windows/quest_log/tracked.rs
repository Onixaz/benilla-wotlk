//! The quest lines on a creature's (`0x621070`) and a GameObject's tooltip (`0x626720`): which logged quests the hovered object counts for, and the line of each hit.

use benilla_protocol::messages::{QuestLogSlot, QuestTemplate};
use benilla_protocol::ObjectFields;
use benilla_ui::script::TrackedQuest;

use super::rows::QuestAsk;
use super::{creature_line, item_line, objective_name, GO_OBJECTIVE_BIT};
use crate::game_world::go_templates::GameObjectTemplates;
use crate::items::Items;
use crate::units::names::NameCache;
use benilla_session::net::NetCommands;

/// What a held creature or GameObject is looked up by in each quest.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Subject {
    /// The objective ids it answers: a creature's entry then its kill credits, a GameObject's entry under its high bit (`0x626b49`).
    ids: Vec<u32>,
    /// The quest items it drops, up to the first 0 (`0x62209a`, `0x626bde`).
    items: Vec<u32>,
}

impl Subject {
    /// The held object `guid`'s ids; `None` for a unit with no cached creature record (`0x621e76`) or summoned by a player (`0x621e88`-`0x621eac`).
    pub(crate) fn of(
        guid: u64,
        fields: &ObjectFields,
        names: &NameCache,
        gos: Option<&GameObjectTemplates>,
    ) -> Option<Self> {
        let entry = fields.object_entry()?;
        let (ids, items) = if fields.is_unit() {
            let record = names.creature_record(entry)?;
            if fields
                .unit_summoned_by()
                .is_some_and(benilla_protocol::guid::is_player)
            {
                return None;
            }
            let credits = record.kill_credits.into_iter().filter(|&id| id != 0);
            let ids = std::iter::once(entry).chain(credits).collect();
            (ids, record.quest_items)
        } else {
            // With no template cached the entry still matches (`0x626bc4`).
            let items = gos.and_then(|g| g.get(guid)).map(|t| t.quest_items);
            (vec![entry | GO_OBJECTIVE_BIT], items.unwrap_or_default())
        };
        Some(Self {
            ids,
            items: items.into_iter().take_while(|&id| id != 0).collect(),
        })
    }
}

/// The caches and counts the lines read, and the VM's own `GlobalStrings.lua`.
pub(super) struct Caches<'a> {
    pub(super) names: &'a NameCache,
    pub(super) items: &'a Items,
    pub(super) gos: Option<&'a GameObjectTemplates>,
    pub(super) net: &'a NetCommands,
    pub(super) carried: &'a dyn Fn(u32) -> u32,
    pub(super) get: &'a dyn Fn(&str) -> Option<String>,
}

/// One logged quest's lines for `subject`, a finished objective's included; `None` with no hit, which adds no title.
pub(super) fn quest(
    t: &QuestTemplate,
    slot: &QuestLogSlot,
    complete: bool,
    subject: &Subject,
    c: &Caches<'_>,
    miss: &dyn Fn(QuestAsk),
) -> Option<TrackedQuest> {
    let mut hit = false;
    let mut lines = Vec::new();
    // The first objective row with the id (`0x5e2450`), named only where it has no text of its own.
    for &id in &subject.ids {
        let Some(i) = t.objectives.iter().position(|o| o.creature_or_go == id) else {
            continue;
        };
        let row = &t.objectives[i];
        let name = if row.text.is_empty() {
            objective_name(id, c.names, c.gos, c.net, miss)
        } else {
            None
        };
        hit = true;
        lines.extend(creature_line(row, slot.counters[i], name, c.get).map(|l| l.text));
    }
    for &item in &subject.items {
        let name = || {
            let template = c.items.template(item, 0, c.net);
            if template.is_none() {
                miss(QuestAsk::Item(item));
            }
            template.map(|i| i.name.as_str())
        };
        // The first required row with the item that is not a lone starting item (`0x5e2710`-`0x5e272a`).
        let needed = t
            .required_items
            .iter()
            .find(|&&(id, count)| id == item && (id != t.src_item_id || count as i32 > 1));
        if let Some(&row) = needed {
            hit = true;
            let carried = (c.carried)(item);
            lines.extend(item_line(row, t.src_item_id, name(), carried, c.get).map(|l| l.text));
        }
        // A drop item, its name alone, until the quest is complete (`0x62211f`-`0x6221d8`); one not cached still adds the title. A late name builds a GameObject's plate again too, where `0x626cb7` leaves the unit's callback, which finds no unit on it.
        if !complete {
            for _ in t.objectives.iter().filter(|o| o.item_drop == item) {
                hit = true;
                lines.extend(name().map(str::to_string));
            }
        }
    }
    hit.then(|| TrackedQuest {
        title: t.title.clone(),
        lines,
    })
}
