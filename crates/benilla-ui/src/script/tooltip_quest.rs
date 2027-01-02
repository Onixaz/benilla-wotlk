//! The quest tooltip (`0x622960`): `SetHyperlink` on a `quest:` link, for any quest the template
//! cache can answer, in the log or not, read at the call. A template miss leaves the tooltip cleared, and a name in flight reads as the placeholder; each record the build missed (the template, a name in the leaderboard) builds it again when it lands, through the tooltip's quest callback (`0x61de20`).

use mlua::{Lua, Table};

use super::object::{frame_handle_of, frame_wrapper};
use super::palette::{GOLD, GREEN, WHITE};
use super::tooltip::{append_line, clear_content, fire_cleared, set_shown, tip_mut};
use crate::widget::FrameHandle;

/// One quest as its tooltip reads it, app-resolved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuestTooltipView {
    pub title: String,
    /// The objectives paragraph, its `$` tokens expanded.
    pub objectives_text: String,
    /// The leaderboard's lines in their no-progress form.
    pub requirements: Vec<String>,
}

/// A cache record a quest tooltip's build looked up and missed, whose arrival builds it again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QuestRecord {
    Quest(u32),
    Creature(u32),
    GameObject(u32),
    Item(u32),
}

/// A quest tooltip's build as the caches answer at the call.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuestTooltipRead {
    /// `None` while the template is not cached.
    pub view: Option<QuestTooltipView>,
    /// The records looked up and still in flight.
    pub waits: Vec<QuestRecord>,
}

/// A logged quest a creature or GameObject counts for: its title and the lines of each hit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackedQuest {
    pub title: String,
    pub lines: Vec<String>,
}

/// A creature's or GameObject's quests in log order, as the caches answer at the call.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackedQuests {
    pub quests: Vec<TrackedQuest>,
    /// The records looked up and still in flight.
    pub waits: Vec<QuestRecord>,
}

impl super::UiScript {
    /// Tooltip `h`'s callback on a found record: the quest (`0x61de20`), unit (`0x61ddd0`) or GameObject (`0x61dce0`) it shows now, if any, is built again, the GameObject by the world track that built it.
    pub fn quest_tooltip_callback(&mut self, h: FrameHandle) {
        let (id, quest_id) = {
            let mut model = self.model_mut();
            model.quest_tooltip_waits.remove(&h);
            let id = model.frame_id(h);
            let Ok(t) = tip_mut(&mut model, h) else {
                return;
            };
            t.object_stale = t.object_guid.is_some();
            (id, t.quest_id)
        };
        if quest_id == 0 {
            self.rebuild_unit_tooltip(id);
        } else if let Err(e) = rebuild(&self.lua, h, quest_id) {
            self.push_error(e);
        }
    }

    /// A cache record landed: every tooltip whose build missed it runs its callback.
    pub fn quest_record_landed(&mut self, record: QuestRecord) {
        let waiting: Vec<FrameHandle> = {
            let model = self.model_ref();
            if model.quest_tooltip_waits.is_empty() {
                return;
            }
            model
                .quest_tooltip_waits
                .iter()
                .filter(|(_, w)| w.contains(&record))
                .map(|(h, _)| *h)
                .collect()
        };
        for h in waiting {
            self.quest_tooltip_callback(h);
        }
    }
}

fn rebuild(lua: &Lua, h: FrameHandle, quest_id: u32) -> mlua::Result<()> {
    let id = crate::script::model_mut_of(lua).frame_id(h);
    let this = frame_wrapper(lua, id)?;
    set_quest(lua, &this, quest_id)
}

/// Leave tooltip `h`'s callback on each record its build missed: an item's or creature's on that cache's list (`0x622984`, `0x622a62`), the others here.
fn leave_waits(model: &mut super::Model, h: FrameHandle, waits: Vec<QuestRecord>) {
    let mut kept_waits = Vec::new();
    for w in waits {
        match w {
            QuestRecord::Item(item) => {
                super::item_stats::wait_item_record(
                    model,
                    item,
                    super::ItemRecordWait::QuestTooltip(h),
                );
                kept_waits.push(w);
            }
            QuestRecord::Creature(entry) => {
                if !super::write_live(|l| l.wait_quest_creature(entry, h)).unwrap_or(false) {
                    kept_waits.push(w);
                }
            }
            other => kept_waits.push(other),
        }
    }
    if !kept_waits.is_empty() {
        model.quest_tooltip_waits.insert(h, kept_waits);
    }
}

/// The quest block of a unit's (`0x621e66`-`0x622203`) or GameObject's tooltip (`0x626aa5`-`0x626d4a`), with `showQuestTrackingTooltips` on: each logged quest `guid` counts for, folded rows included, its title once in gold and each hit under it in white.
pub(super) fn append_tracked_quests(lua: &Lua, this: &Table, guid: u64) -> mlua::Result<()> {
    let h = frame_handle_of(lua, this)?;
    let rows: Vec<(u32, u8)> = {
        let model = crate::script::model_mut_of(lua);
        if super::quest_watch::cvar_int(&model, "showquesttrackingtooltips") == 0 {
            return Ok(());
        }
        model
            .quest_log
            .iter()
            .filter(|r| !r.is_header)
            .map(|r| (r.quest_id, r.slot))
            .collect()
    };
    let get = |key: &str| crate::strings::global(lua, key);
    let Some(read) = super::write_live(|l| l.tracked_quests(guid, &rows, &get)).flatten() else {
        return Ok(());
    };
    leave_waits(&mut crate::script::model_mut_of(lua), h, read.waits);
    for quest in read.quests {
        append_line(lua, this, (quest.title, GOLD), None, false)?;
        for line in quest.lines {
            // The format is the binary's own (`0xa2533c`), not a GlobalString.
            append_line(lua, this, (format!(" - {line}"), WHITE), None, false)?;
        }
    }
    Ok(())
}

/// The builder: the title, the active line for a quest in the log, the objectives paragraph and
/// the requirements, then `OnTooltipSetQuest` before the show. The title, the blank lines and the
/// requirements heading are gold (`0xad2d2c`), the objectives text and each requirement white
/// (`0xad2d30`).
pub(super) fn set_quest(lua: &Lua, this: &Table, quest_id: u32) -> mlua::Result<()> {
    let h = frame_handle_of(lua, this)?;
    // The caches at the call, each miss asked with the tooltip's callback (`0x622984`, `0x622a62`).
    let get = |key: &str| crate::strings::global(lua, key);
    let read = super::write_live(|l| l.quest_tooltip(quest_id, &get)).flatten();
    let (view, active) = {
        let mut model = crate::script::model_mut_of(lua);
        clear_content(&mut model, h);
        tip_mut(&mut model, h)?.quest_id = quest_id;
        // Without a view the template reads as in flight.
        let QuestTooltipRead { view, waits } = read.unwrap_or_else(|| QuestTooltipRead {
            view: None,
            waits: vec![QuestRecord::Quest(quest_id)],
        });
        leave_waits(&mut model, h, waits);
        let active = super::quest_log::quest_row_of(&model, quest_id).is_some();
        (view, active)
    };
    fire_cleared(lua, h);
    let Some(view) = view else {
        return Ok(());
    };
    append_line(lua, this, (view.title.clone(), GOLD), None, false)?;
    if active {
        if let Some(text) = crate::strings::global(lua, "QUEST_TOOLTIP_ACTIVE") {
            append_line(lua, this, (text, GREEN), None, false)?;
        }
    }
    append_line(lua, this, (" ".into(), GOLD), None, false)?;
    append_line(lua, this, (view.objectives_text.clone(), WHITE), None, true)?;
    if !view.requirements.is_empty() {
        append_line(lua, this, (" ".into(), GOLD), None, false)?;
        if let Some(text) = crate::strings::global(lua, "QUEST_TOOLTIP_REQUIREMENTS") {
            append_line(lua, this, (text, GOLD), None, false)?;
        }
        for line in &view.requirements {
            append_line(lua, this, (format!(" - {line}"), WHITE), None, false)?;
        }
    }
    let id = crate::script::model_mut_of(lua).frame_id(h);
    if let Err(e) = super::event::fire_widget_handler(lua, id, "OnTooltipSetQuest", Vec::new()) {
        crate::script::model_mut_of(lua).record_lua_error(&e);
    }
    set_shown(lua, h, true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{QuestRecord, QuestTooltipRead, QuestTooltipView, TrackedQuest, TrackedQuests};
    use crate::script::{LiveState, UiScript};

    /// The caches as a test sets them between calls.
    #[derive(Default)]
    struct Caches(HashMap<u32, QuestTooltipRead>);

    impl LiveState for Caches {
        fn unit_flags(&self, _guid: u64) -> Option<u32> {
            None
        }

        fn unit_health(&self, _guid: u64) -> Option<u32> {
            None
        }

        fn active_player(&self) -> Option<u64> {
            None
        }

        fn has_control(&self) -> bool {
            true
        }

        fn far_sight(&self) -> bool {
            false
        }

        fn tracked_quests(
            &mut self,
            guid: u64,
            rows: &[(u32, u8)],
            _get: &dyn Fn(&str) -> Option<String>,
        ) -> Option<TrackedQuests> {
            let quests = rows.iter().map(|&(id, slot)| TrackedQuest {
                title: format!("Quest {id}"),
                lines: vec![format!("slot {slot} of {guid}"), "more".into()],
            });
            Some(TrackedQuests {
                quests: quests.collect(),
                waits: Vec::new(),
            })
        }

        fn quest_tooltip(
            &mut self,
            quest_id: u32,
            _get: &dyn Fn(&str) -> Option<String>,
        ) -> Option<QuestTooltipRead> {
            Some(self.0.get(&quest_id).cloned().unwrap_or(QuestTooltipRead {
                view: None,
                waits: vec![QuestRecord::Quest(quest_id)],
            }))
        }
    }

    fn tip() -> (UiScript, Caches) {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s.run(
            r#"
            QUEST_TOOLTIP_ACTIVE = "ACTIVE"
            QUEST_TOOLTIP_REQUIREMENTS = "REQS"
            fired = 0
            T = CreateFrame("GameTooltip", "T")
            CreateFrame("Frame", "Owner")
            T:SetOwner(Owner, "ANCHOR_PRESERVE")
            T:SetScript("OnTooltipSetQuest", function() fired = fired + 1 end)
            "#,
        )
        .unwrap();
        (s, Caches::default())
    }

    fn hogger(requirement: &str) -> QuestTooltipView {
        QuestTooltipView {
            title: "Wanted: Hogger".into(),
            objectives_text: "Bring the paw.".into(),
            requirements: vec![requirement.into()],
        }
    }

    /// `read` cached for quest 176 in the lent caches, between calls into Lua.
    fn cache(read: QuestTooltipRead) {
        crate::script::world_loan::with_lent::<Caches, _>(|v| v.0.insert(176, read))
            .expect("the caches are lent");
    }

    /// A template miss leaves the tooltip cleared; its answer builds it (`0x61de20`), and a second click hides it.
    #[test]
    fn a_quest_link_waits_on_its_template_then_builds_and_a_second_click_hides() {
        let (mut s, mut caches_v) = tip();
        crate::script::live::lending(&mut caches_v, || {
            s.run(r#"T:SetHyperlink("quest:176:13")"#).unwrap();
            assert_eq!(s.eval::<i64>("return T:NumLines()").unwrap(), 0);
            assert_eq!(s.eval::<i64>("return fired").unwrap(), 0);
            cache(QuestTooltipRead {
                view: Some(hogger("Huge Gnoll Claw x 1")),
                waits: Vec::new(),
            });
            s.quest_record_landed(QuestRecord::Quest(176));
            assert_eq!(s.eval::<i64>("return fired").unwrap(), 1);
            assert_eq!(s.eval::<i64>("return T:NumLines()").unwrap(), 6);
            assert_eq!(
                s.eval::<String>("return TTextLeft6:GetText()").unwrap(),
                " - Huge Gnoll Claw x 1"
            );
            assert!(s.eval::<bool>("return T:IsShown() == 1").unwrap());
            s.run(r#"T:SetHyperlink("quest:176:13")"#).unwrap();
            assert!(s.eval::<bool>("return T:IsShown() == nil").unwrap());
        });
    }

    /// A name in flight shows at once as the placeholder, and its answer builds the tooltip again with the name; another record's answer builds nothing.
    #[test]
    fn a_name_in_flight_shows_the_placeholder_and_its_answer_rebuilds() {
        let (mut s, mut caches_v) = tip();
        crate::script::live::lending(&mut caches_v, || {
            cache(QuestTooltipRead {
                view: Some(hogger("... slain: 0/1")),
                waits: vec![QuestRecord::Creature(448)],
            });
            s.run(r#"T:SetHyperlink("quest:176:13")"#).unwrap();
            assert_eq!(s.eval::<i64>("return fired").unwrap(), 1);
            assert_eq!(
                s.eval::<String>("return TTextLeft6:GetText()").unwrap(),
                " - ... slain: 0/1"
            );
            cache(QuestTooltipRead {
                view: Some(hogger("Hogger slain: 0/1")),
                waits: Vec::new(),
            });
            s.quest_record_landed(QuestRecord::Creature(99));
            assert_eq!(s.eval::<i64>("return fired").unwrap(), 1, "not its record");
            s.quest_record_landed(QuestRecord::Creature(448));
            assert_eq!(s.eval::<i64>("return fired").unwrap(), 2);
            assert_eq!(
                s.eval::<String>("return TTextLeft6:GetText()").unwrap(),
                " - Hogger slain: 0/1"
            );
            // Answered once: a second answer finds no wait.
            s.quest_record_landed(QuestRecord::Creature(448));
            assert_eq!(s.eval::<i64>("return fired").unwrap(), 2);
        });
    }

    /// The callback builds only a tooltip still showing a quest (`0x61de2d`).
    #[test]
    fn an_answer_after_the_tooltip_moved_on_builds_nothing() {
        let (mut s, mut caches_v) = tip();
        crate::script::live::lending(&mut caches_v, || {
            s.run(r#"T:SetHyperlink("quest:176:13")"#).unwrap();
            s.run(r#"T:SetOwner(Owner, "ANCHOR_PRESERVE") T:SetText("other")"#)
                .unwrap();
            cache(QuestTooltipRead {
                view: Some(hogger("Huge Gnoll Claw x 1")),
                waits: Vec::new(),
            });
            s.quest_record_landed(QuestRecord::Quest(176));
            assert_eq!(s.eval::<i64>("return fired").unwrap(), 0);
            assert_eq!(
                s.eval::<String>("return TTextLeft1:GetText()").unwrap(),
                "other"
            );
        });
    }

    /// The title, the blanks and the requirements heading are gold, the objectives text and the
    /// requirements white, the active line of a logged quest green (`0x6229ad`-`0x622b45`).
    #[test]
    fn a_quest_links_lines_take_12340s_colours() {
        use crate::script::QuestLogRow;
        let (mut s, mut caches_v) = tip();
        s.run(
            r#"
            function lines()
                T:SetOwner(Owner, "ANCHOR_PRESERVE")
                T:SetHyperlink("quest:176:13")
                local out = {}
                for i = 1, T:NumLines() do
                    local fs = _G["TTextLeft" .. i]
                    local r, g, b = fs:GetTextColor()
                    out[i] = format("%s=%02x%02x%02x", fs:GetText(),
                        floor(r * 255 + 0.5), floor(g * 255 + 0.5), floor(b * 255 + 0.5))
                end
                return table.concat(out, "|")
            end
            "#,
        )
        .unwrap();
        crate::script::live::lending(&mut caches_v, || {
            cache(QuestTooltipRead {
                view: Some(hogger("Claw x 1")),
                waits: Vec::new(),
            });
            assert_eq!(
                s.eval::<String>("return lines()").unwrap(),
                "Wanted: Hogger=ffd200| =ffd200|Bring the paw.=ffffff| =ffd200|REQS=ffd200| - Claw x 1=ffffff"
            );
            s.set_quest_log_rows(vec![QuestLogRow {
                quest_id: 176,
                ..Default::default()
            }]);
            // The shown quest is set again from a hidden tooltip: `SetOwner` clears it.
            assert_eq!(
                s.eval::<String>("return lines()").unwrap(),
                "Wanted: Hogger=ffd200|ACTIVE=00ff00| =ffd200|Bring the paw.=ffffff| =ffd200|REQS=ffd200| - Claw x 1=ffffff"
            );
        });
    }

    /// A unit's quest block sits after "Leader" (`0x621e61`) and before the looters (`0x62221e`): each quest row in log order, a folded one last and a header skipped, the title gold (`0xad2d2c`) and its hits white (`0xad2d30`); with `showQuestTrackingTooltips` 0 there is none (`0x621ebd`).
    #[test]
    fn a_units_quests_sit_between_leader_and_the_looters() {
        use crate::script::{QuestLogRow, UnitState};
        let (mut s, mut caches_v) = tip();
        s.register_cvars([("showQuestTrackingTooltips", "1")]);
        s.set_unit(
            "target",
            Some(UnitState {
                exists: true,
                guid: 7,
                name: Some("Wolf".into()),
                pvp: true,
                racial_leader: true,
                dead: true,
                looter: Some("Pal".into()),
                ..Default::default()
            }),
        );
        let row = |quest_id, slot, is_header, hidden| QuestLogRow {
            quest_id,
            slot,
            is_header,
            hidden,
            ..Default::default()
        };
        s.set_quest_log_rows(vec![
            row(0, 0, true, false),
            row(33, 4, false, false),
            row(18, 1, false, true),
        ]);
        s.run(
            r#"
            LOOT = "Loot"
            function lines()
                T:SetOwner(Owner, "ANCHOR_PRESERVE")
                T:SetUnit("target")
                local out = {}
                for i = 1, T:NumLines() do
                    local fs = _G["TTextLeft" .. i]
                    local _, _, blue = fs:GetTextColor()
                    out[i] = fs:GetText() .. (blue < 0.5 and "*" or "")
                end
                return table.concat(out, "|")
            end
            "#,
        )
        .unwrap();
        crate::script::live::lending(&mut caches_v, || {
            assert_eq!(
                s.eval::<String>("return lines()").unwrap(),
                "Wolf*|PvP|Leader|Quest 33*| - slot 4 of 7| - more|Quest 18*| - slot 1 of 7| - more|Loot: Pal"
            );
            s.run(r#"SetCVar("showQuestTrackingTooltips", 0)"#).unwrap();
            assert_eq!(
                s.eval::<String>("return lines()").unwrap(),
                "Wolf*|PvP|Leader|Loot: Pal"
            );
        });
    }
}
