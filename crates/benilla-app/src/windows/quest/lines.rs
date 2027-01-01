//! The quest chat lines the reference raises from its packet and field handlers: the accept line
//! from the quest-slot watch ([`accept_line`]), and the turn-in's lines ([`turn_in`], `0x6d0e10`), run by the complete handler with its template cached or by the template's answer.

use benilla_protocol::messages::QuestComplete;
use benilla_protocol::{SessionEvent, SessionEventKind};
use bevy::prelude::*;

use benilla_ui::script::{ScriptValue, UiScript};

use super::QuestGiver;
use crate::items::Items;
use crate::net::NetHandlerApp;
use crate::ui_host::script::live::UiEvents;
use crate::windows::action::{show_in_turn, ui_error_text};
use crate::windows::quest_log::QuestLog;
use benilla_session::net::NetCommands;
use benilla_ui::frames::action::errors::{FillArg, UiError};

/// The turn-ins waiting on their quest's template (`0x6d1192`); a reward item line waits on [`crate::items::RecordWaits`].
#[derive(Resource, Default)]
pub(crate) struct TurnIns {
    quests: Vec<QuestComplete>,
}

impl TurnIns {
    /// A turn-in whose template the complete handler asked for.
    pub(crate) fn wait_for_template(&mut self, c: QuestComplete) {
        self.quests.push(c);
    }

    #[cfg(test)]
    pub(crate) fn waiting(&self) -> usize {
        self.quests.len()
    }
}

pub(super) fn register(app: &mut App) {
    app.init_resource::<TurnIns>()
        .net_handler(SessionEventKind::Disconnected, on_session_end);
}

/// The waiting turn-ins and lines die with the socket, as the record caches do.
fn on_session_end(In(_): In<SessionEvent>, mut turn_ins: ResMut<TurnIns>) {
    *turn_ins = TurnIns::default();
}

/// A reward line's callback on its item's answer (`0x6cd8c0`); an unknown item prints nothing (`0x6cd8c6`).
pub(crate) fn reward_landed(
    ui: &mut UiEvents,
    entry: u32,
    info: Option<&benilla_protocol::ItemInfo>,
    count: u32,
) {
    if let Some(info) = info {
        let link = benilla_ui::frames::items::item_link(entry, &info.name, info.quality);
        show_in_turn(ui, "ui_quest", reward_item_line(&link, count));
    }
}

/// A reward item's line (`0x6cd90d`): `ERR_QUEST_REWARD_ITEM_MULT_IS` past one, else `ERR_QUEST_REWARD_ITEM_S`.
fn reward_item_line(link: &str, count: u32) -> UiError {
    if count > 1 {
        UiError::args(
            "ERR_QUEST_REWARD_ITEM_MULT_IS",
            vec![FillArg::D(i64::from(count)), FillArg::S(link.to_string())],
        )
    } else {
        UiError::s("ERR_QUEST_REWARD_ITEM_S", link)
    }
}

/// The template answer runs every turn-in that waited on it (`0x6d1175`).
pub(crate) fn quest_landed(world: &mut World, quest_id: u32) {
    let Some(mut turn_ins) = world.get_resource_mut::<TurnIns>() else {
        return;
    };
    let mut ready = Vec::new();
    turn_ins.quests.retain(|c| {
        if c.quest_id == quest_id {
            ready.push(*c);
        }
        c.quest_id != quest_id
    });
    for c in ready {
        turn_in(world, c);
    }
}

/// The turn-in (`0x6d0e10`): its lines, each shown as the handler reaches it (`0x6d0e66`-`0x6d10b4`), then the window closes unless the quest chains on (`0x6d10ca`, `0x6d10d4`).
pub(crate) fn turn_in(world: &mut World, c: QuestComplete) {
    // What the handler queued so far fires ahead of the lines.
    crate::ui_host::script::live::fire_handler_events(world);
    if let Some(chained) = turn_in_lines(world, c) {
        super::giver_finished(world, chained, c.quest_id, false);
    }
}

/// Show one line at this step, the `World` lent around its listeners (`0x5216f0`).
fn say(world: &mut World, vm: &mut UiScript, msg: UiError) {
    crate::windows::action::show_line_with_vm(world, vm, "ui_quest", msg);
}

/// One chat line on `kind` from a `%d` template, added at this step (`0x509dd0`).
fn say_number(
    world: &mut World,
    vm: &UiScript,
    key: &'static str,
    n: u32,
    kind: benilla_ui::frames::chat::event::ChatEventKind,
) {
    let msg = UiError::args(key, vec![FillArg::D(i64::from(n))]);
    let line = ui_error_text(&msg, &|key: &str| {
        benilla_ui::strings::global(vm.lua(), key)
    });
    if let Some(line) = line {
        let event = benilla_ui::frames::chat::event::ChatEvent::text_only(kind, line);
        crate::windows::chat::add_now(world, crate::windows::chat::ChatLine::Event(event));
    }
}

/// The turn-in's lines in 12340's order (`0x6d0e66`-`0x6d10b4`), each at its own step with the `World` lent, so a line's listeners run before the next line's reads; whether the quest chains on, `None` with no template.
fn turn_in_lines(world: &mut World, c: QuestComplete) -> Option<bool> {
    let t = {
        let log = world.get_resource::<QuestLog>()?;
        let commands = world.get_resource::<NetCommands>()?;
        log.template(c.quest_id, commands)?.clone()
    };
    let chained = t.next_quest_in_chain != 0;
    let Some(mut vm) = crate::windows::chat::input::world_vm(world) else {
        return Some(chained);
    };
    say(
        world,
        &mut vm,
        UiError::s("ERR_QUEST_COMPLETE_S", t.title.clone()),
    );
    // The fanfare, played by the handler itself (`0x6d0e7f`).
    crate::sound::ui::play_request(
        world,
        benilla_ui::script::SoundRequest::KitName("igQuestListComplete".into()),
    );
    if c.xp != 0 {
        say(
            world,
            &mut vm,
            UiError::args("ERR_QUEST_REWARD_EXP_I", vec![FillArg::D(i64::from(c.xp))]),
        );
    }
    // Signed tests from here on (`0x6d0ea3`, `0x6d0ed5`, `0x6d0f60`, `0x6d0fb1`).
    if c.money as i32 > 0 {
        let coins = {
            let get = |k: &str| benilla_ui::strings::global(vm.lua(), k).unwrap_or_default();
            coin_text(c.money, &get)
        };
        say(
            world,
            &mut vm,
            UiError::s("ERR_QUEST_REWARD_MONEY_S", coins),
        );
    }
    // The combat text at its step, with the lines around it (`0x74d4f0`).
    let text = |world: &mut World, vm: &mut UiScript, message_type: &'static str, n: u32| {
        let args = vec![ScriptValue::Int(i64::from(n))];
        let text = crate::windows::unit::CombatText { message_type, args };
        crate::ui_host::script::safe_world::lend_to(world, vm, |s| {
            s.fire_event("COMBAT_TEXT_UPDATE", text.into_args());
        });
    };
    // The honor, a tenth of the wire's: `COMBATLOG_HONORAWARD`, then `HONOR_GAINED` whether or not the line showed (`0x6d0edb`-`0x6d0f55`).
    if c.honor as i32 > 0 {
        let honor = c.honor / 10;
        crate::windows::chat::add_now(
            world,
            crate::windows::chat::ChatLine::HonorGain {
                victim: 0,
                honor: honor as i32,
                rank: 0,
                combat_text: false,
            },
        );
        text(world, &mut vm, "HONOR_GAINED", honor);
    }
    // `LEVEL_UP_CHAR_POINTS` as a `CHAT_MSG_MONEY` line (`0x6d0f5d`-`0x6d0fa6`).
    if c.talents as i32 > 0 {
        let kind = benilla_ui::frames::chat::event::ChatEventKind::Money;
        say_number(world, &vm, "LEVEL_UP_CHAR_POINTS", c.talents, kind);
    }
    // `COMBATLOG_ARENAPOINTSAWARD` as a type `0x32` line (`0x6d0fae`-`0x6d0ff7`), whose event has no name, then the combat text (`0x6d1005`).
    if c.arena_points as i32 > 0 {
        let kind = benilla_ui::frames::chat::event::ChatEventKind::ArenaPoints;
        say_number(
            world,
            &vm,
            "COMBATLOG_ARENAPOINTSAWARD",
            c.arena_points,
            kind,
        );
        text(world, &mut vm, "ARENA_POINTS_GAINED", c.arena_points);
    }
    // The template's fixed rewards, each record read as its line comes up (`0x6d1018`-`0x6d1051`).
    for (item, count) in t.rewards.iter().copied() {
        if item as i32 > 0 {
            reward_line(world, &mut vm, item, count)?;
        }
    }
    // The chosen reward's latch, read only now, after every line above and its listeners (`0x6d1061`), and zeroed after its own line (`0x6d10bc`).
    let chosen = world
        .get_non_send_resource::<QuestGiver>()
        .map_or(0, |g| g.chosen_reward);
    if chosen != 0 {
        reward_line(world, &mut vm, chosen, 0)?;
        if let Some(mut giver) = world.get_non_send_resource_mut::<QuestGiver>() {
            giver.chosen_reward = 0;
        }
    }
    Some(chained)
}

/// One reward item's line with its record cached (`0x6d1051`, `0x6d10b4`), else its wait on the answer (`0x6d103b`, `0x6d107c`); `None` with no item cache.
fn reward_line(world: &mut World, vm: &mut UiScript, item: u32, count: u32) -> Option<()> {
    let link = {
        let items = world.get_resource::<Items>()?;
        let commands = world.get_resource::<NetCommands>()?;
        match items.template(item, 0, commands) {
            Some(it) => Some(benilla_ui::frames::items::item_link(
                item, &it.name, it.quality,
            )),
            None if items.template_answered_unknown(item) => return Some(()),
            None => None,
        }
    };
    match link {
        Some(link) => say(world, vm, reward_item_line(&link, count)),
        None => {
            if let Some(mut waits) = world.get_non_send_resource_mut::<crate::items::RecordWaits>()
            {
                waits.wait(item, crate::items::RecordWait::QuestReward(count), false);
            }
        }
    }
    Some(())
}

/// The accept callback's process-wide count (`0x6df46d`).
#[derive(Resource, Default)]
struct AcceptCount(u32);

/// The accept's line and tutorials at their steps, its template cached (`0x6df440`-`0x6df481`, the answer's `0x6df2f9`-`0x6df343`): each tutorial is triggered after the line's listeners ran.
pub(crate) fn accept_line(world: &mut World, quest_id: u32) {
    let Some(mut vm) = crate::windows::chat::input::world_vm(world) else {
        return;
    };
    let cached = world
        .get_resource::<QuestLog>()
        .zip(world.get_resource::<NetCommands>())
        .and_then(|(log, commands)| log.template(quest_id, commands))
        .map(|t| (t.title.clone(), t.quest_type));
    let Some((title, quest_type)) = cached else {
        return;
    };
    say(world, &mut vm, UiError::s("ERR_QUEST_ACCEPTED_S", title));
    // A type 1 quest triggers Group Quest then Groups (`0x6df450`, `0x6df457`; the answer's `0x6df309`, `0x6df310`).
    if quest_type == 1 {
        crate::windows::tutorial::trigger_now(world, crate::windows::tutorial::id::GROUP_QUEST);
        crate::windows::tutorial::trigger_now(world, crate::windows::tutorial::id::GROUPS);
    }
    // The Quest Log tutorial's flag is tested only now, after those two's listeners (`0x6df461`; the answer's `0x6df318`).
    let flagged = world
        .get_resource::<crate::windows::tutorial::Tutorials>()
        .is_some_and(|t| t.is_flagged(crate::windows::tutorial::id::QUEST_LOG));
    let due = quest_log_due(flagged, &mut world.get_resource_or_init::<AcceptCount>().0);
    if due {
        crate::windows::tutorial::trigger_now(world, crate::windows::tutorial::id::QUEST_LOG);
    }
}

/// Whether this accept triggers the Quest Log tutorial (`0x6df46b`-`0x6df47d`): unflagged, the count goes up and triggers from the fourth accept on; flagged, it stands.
fn quest_log_due(quest_log_flagged: bool, accepts: &mut u32) -> bool {
    if quest_log_flagged {
        return false;
    }
    *accepts = accepts.wrapping_add(1);
    *accepts >= 4
}

/// The turn-in's coin string, 12340's `0x7e7d80`: each paid denomination through its
/// `GOLD_AMOUNT`, `SILVER_AMOUNT` or `COPPER_AMOUNT` format (`0xaf4914`), gold first, joined by
/// `", "` (`0x9fc494`).
pub(crate) fn coin_text(copper: u32, get: &dyn Fn(&str) -> String) -> String {
    let (g, s, c) = (copper / 10000, copper / 100 % 100, copper % 100);
    [
        (g, "GOLD_AMOUNT"),
        (s, "SILVER_AMOUNT"),
        (c, "COPPER_AMOUNT"),
    ]
    .into_iter()
    .filter(|&(n, _)| n != 0)
    .map(|(n, key)| get(key).replacen("%d", &n.to_string(), 1))
    .collect::<Vec<_>>()
    .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::messages::QuestTemplate;

    use benilla_session::net::ClientCommand;

    fn template(quest_id: u32, title: &str, next_quest_in_chain: u32) -> QuestTemplate {
        QuestTemplate {
            quest_id,
            method: 2,
            level: 1,
            zone_or_sort: 12,
            next_quest_in_chain,
            title: title.into(),
            ..Default::default()
        }
    }

    /// The turn-in's world, over a VM holding the stock enUS templates.
    fn app() -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        let _wire = crate::windows::chat::insert_add_resources(app.world_mut());
        app.insert_resource(NetCommands(tx))
            .init_resource::<TurnIns>()
            .init_non_send_resource::<QuestGiver>()
            .init_resource::<QuestLog>()
            .init_resource::<crate::windows::quest_log::QuestLogMarks>()
            .init_non_send_resource::<crate::windows::quest_log::QuestExpiries>()
            .init_resource::<Items>()
            .init_non_send_resource::<crate::items::RecordWaits>();
        let script = UiScript::new().unwrap();
        script
            .run(
                r#"
                ERR_QUEST_ACCEPTED_S = "Quest accepted: %s"
                ERR_QUEST_COMPLETE_S = "%s completed."
                ERR_QUEST_REWARD_EXP_I = "Experience gained: %d."
                ERR_QUEST_REWARD_MONEY_S = "Received %s."
                ERR_QUEST_REWARD_ITEM_S = "Received item: %s."
                ERR_QUEST_REWARD_ITEM_MULT_IS = "Received %d of item: %s."
                LEVEL_UP_CHAR_POINTS = "You have gained %d talent points."
                GOLD_AMOUNT = "%d Gold"; SILVER_AMOUNT = "%d Silver"; COPPER_AMOUNT = "%d Copper"
                COMBATLOG_HONORAWARD = "You have been awarded %d honor points."
                Seen = {}
                local f = CreateFrame("Frame")
                for _, e in ipairs({ "CHAT_MSG_SYSTEM", "CHAT_MSG_MONEY", "CHAT_MSG_COMBAT_HONOR_GAIN", "COMBAT_TEXT_UPDATE", "QUEST_FINISHED" }) do
                    f:RegisterEvent(e)
                end
                f:SetScript("OnEvent", function(_, e, a1, a2)
                    if e == "COMBAT_TEXT_UPDATE" then a1 = a1 .. " " .. tostring(a2) end
                    Seen[#Seen + 1] = { e, a1 or "" }
                end)
                "#,
            )
            .unwrap();
        app.insert_non_send_resource(script);
        (app, rx)
    }

    /// Every event the spy saw, `EVENT:arg1`, in order.
    fn seen(app: &App) -> Vec<String> {
        app.world()
            .non_send_resource::<UiScript>()
            .eval::<Vec<Vec<String>>>("return Seen")
            .unwrap()
            .into_iter()
            .map(|e| format!("{}:{}", e[0], e[1]))
            .collect()
    }

    /// The chat lines added, their text alone, in order.
    fn chat(app: &App) -> Vec<String> {
        app.world()
            .non_send_resource::<UiScript>()
            .eval::<Vec<Vec<String>>>("return Seen")
            .unwrap()
            .into_iter()
            .filter(|e| e[0].starts_with("CHAT_MSG_"))
            .map(|e| e[1].clone())
            .collect()
    }

    fn complete(quest_id: u32) -> QuestComplete {
        QuestComplete {
            quest_id,
            ..Default::default()
        }
    }

    /// An item answer through its handler, with the lines it shows in turn.
    /// The item answer's reward-line callbacks, as the object handler runs them.
    fn item_answer(app: &mut App, entry: u32, name: Option<&str>) {
        let info = name.map(crate::items::test_template);
        let world = app.world_mut();
        let waits = world
            .non_send_resource_mut::<crate::items::RecordWaits>()
            .take(entry);
        for wait in waits {
            if let crate::items::RecordWait::QuestReward(count) = wait {
                let mut ui = world.resource_mut::<UiEvents>();
                reward_landed(&mut ui, entry, info.as_ref(), count);
            }
        }
        crate::ui_host::script::live::fire_handler_events(world);
    }

    fn reward_waits(app: &App) -> Vec<(u32, crate::items::RecordWait)> {
        app.world()
            .non_send_resource::<crate::items::RecordWaits>()
            .waiting()
            .to_vec()
    }

    /// `0x6d0e10`'s order: the completion, the fanfare, the XP, the money, the talents, the template's rewards (a count past one says so, `0x6cd90d`), then the chosen reward, which the turn-in spends; an uncached item's line waits for its answer.
    #[test]
    fn a_turn_in_prints_in_order_and_an_uncached_item_waits_for_its_answer() {
        let (mut app, rx) = app();
        {
            let world = app.world_mut();
            let mut t = template(7, "Kobold Camp Cleanup", 0);
            t.rewards[0] = (2_580, 1);
            t.rewards[1] = (6_529, 3);
            world.resource_mut::<QuestLog>().insert_template(t);
            world
                .resource_mut::<Items>()
                .insert_template(2_580, Some(crate::items::test_template("Linen Cloth")));
            world.resource_mut::<Items>().insert_template(
                2_047,
                Some(crate::items::test_template("Anvilmar Hand Axe")),
            );
            world.non_send_resource_mut::<QuestGiver>().chosen_reward = 2_047;
            turn_in(
                world,
                QuestComplete {
                    quest_id: 7,
                    xp: 450,
                    money: 1_025,
                    talents: 1,
                    ..Default::default()
                },
            );
        }
        assert_eq!(
            chat(&app),
            [
                "Kobold Camp Cleanup completed.",
                "Experience gained: 450.",
                "Received 10 Silver, 25 Copper.",
                "You have gained 1 talent points.",
                "Received item: |cffffffff|Hitem:2580:0:0:0:0:0:0:0:0|h[Linen Cloth]|h|r.",
                "Received item: |cffffffff|Hitem:2047:0:0:0:0:0:0:0:0|h[Anvilmar Hand Axe]|h|r.",
            ]
        );
        // Each line's row sounds at its display (`0x52172d`, `0x521765`), the complete kit between.
        assert_eq!(
            crate::sound::ui::played::take(),
            [
                "Message(ERR_QUEST_COMPLETE_S)",
                r#"KitName("igQuestListComplete")"#,
                "Message(ERR_QUEST_REWARD_EXP_I)",
                "Message(ERR_QUEST_REWARD_MONEY_S)",
                "Message(ERR_QUEST_REWARD_ITEM_S)",
                "Message(ERR_QUEST_REWARD_ITEM_S)",
            ]
        );
        assert_eq!(
            app.world().non_send_resource::<QuestGiver>().chosen_reward,
            0
        );
        assert_eq!(
            reward_waits(&app),
            [(6_529, crate::items::RecordWait::QuestReward(3))]
        );
        assert!(rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::ItemQuery { entry: 6_529, .. })));
        item_answer(&mut app, 6_529, Some("Shiny Bauble"));
        assert_eq!(
            chat(&app)[6..],
            ["Received 3 of item: |cffffffff|Hitem:6529:0:0:0:0:0:0:0:0|h[Shiny Bauble]|h|r."]
        );
        assert_eq!(app.world().resource::<TurnIns>().waiting(), 0);
        assert!(reward_waits(&app).is_empty());
    }

    /// Each line is added inside the handler as `0x6d0e10` reaches it (`0x6d0e66`-`0x6d10b4`), on its own
    /// chat type (the honor award `CHAT_MSG_COMBAT_HONOR_GAIN`, the talents `CHAT_MSG_MONEY`), all
    /// before the window closes and `QUEST_FINISHED` fires (`0x6d10ca`, `0x58cb98`).
    #[test]
    fn a_turn_ins_lines_fire_in_the_handler_before_the_window_closes() {
        let (mut app, _rx) = app();
        {
            let world = app.world_mut();
            world.non_send_resource_mut::<QuestGiver>().open(
                0xF130_0000_0000_0007,
                crate::windows::quest::QuestView::Greeting(Default::default()),
            );
            world
                .resource_mut::<QuestLog>()
                .insert_template(template(7, "Kobold Camp Cleanup", 0));
            turn_in(
                world,
                QuestComplete {
                    quest_id: 7,
                    xp: 450,
                    honor: 150,
                    talents: 1,
                    ..Default::default()
                },
            );
        }
        assert_eq!(
            seen(&app),
            [
                "CHAT_MSG_SYSTEM:Kobold Camp Cleanup completed.",
                "CHAT_MSG_SYSTEM:Experience gained: 450.",
                "CHAT_MSG_COMBAT_HONOR_GAIN:You have been awarded 15 honor points.",
                "COMBAT_TEXT_UPDATE:HONOR_GAINED 15",
                "CHAT_MSG_MONEY:You have gained 1 talent points.",
                "QUEST_FINISHED:",
            ]
        );
    }

    /// The honor's `HONOR_GAINED` text follows its line and is sent even when the line shows
    /// nothing (`0x6d0f55`, unlike `SMSG_PVP_CREDIT`'s `0x50b6d0`); the arena award's
    /// `ARENA_POINTS_GAINED` follows its unnamed line (`0x6d1005`), all before the window closes.
    #[test]
    fn a_turn_ins_honor_and_arena_texts_fire_in_turn_line_or_no_line() {
        let (mut app, _rx) = app();
        {
            let world = app.world_mut();
            world
                .non_send_resource::<UiScript>()
                .run(r#"COMBATLOG_ARENAPOINTSAWARD = "You have been awarded %d arena points.""#)
                .unwrap();
            world
                .resource_mut::<QuestLog>()
                .insert_template(template(7, "Kobold Camp Cleanup", 0));
            world.resource_mut::<QuestLog>().insert_template(template(
                8,
                "Kobold Camp Revisited",
                0,
            ));
            let complete = |quest_id| QuestComplete {
                quest_id,
                honor: 150,
                talents: 1,
                arena_points: 25,
                ..Default::default()
            };
            turn_in(world, complete(7));
            // No honor line: the text is sent all the same.
            world
                .non_send_resource::<UiScript>()
                .run(r#"COMBATLOG_HONORAWARD = """#)
                .unwrap();
            turn_in(world, complete(8));
        }
        assert_eq!(
            seen(&app),
            [
                "CHAT_MSG_SYSTEM:Kobold Camp Cleanup completed.",
                "CHAT_MSG_COMBAT_HONOR_GAIN:You have been awarded 15 honor points.",
                "COMBAT_TEXT_UPDATE:HONOR_GAINED 15",
                "CHAT_MSG_MONEY:You have gained 1 talent points.",
                "COMBAT_TEXT_UPDATE:ARENA_POINTS_GAINED 25",
                "CHAT_MSG_SYSTEM:Kobold Camp Revisited completed.",
                "COMBAT_TEXT_UPDATE:HONOR_GAINED 15",
                "CHAT_MSG_MONEY:You have gained 1 talent points.",
                "COMBAT_TEXT_UPDATE:ARENA_POINTS_GAINED 25",
            ]
        );
        assert_eq!(
            app.world()
                .resource::<crate::windows::chat::ChatWindows>()
                .line_id,
            7,
            "each arena award takes its line id ahead of its text"
        );
    }

    /// An unknown item's answer prints nothing (`0x6cd8c6`).
    #[test]
    fn an_unknown_items_answer_drops_its_line() {
        let (mut app, _rx) = app();
        {
            let world = app.world_mut();
            let mut t = template(7, "Kobold Camp Cleanup", 0);
            t.rewards[0] = (9_999, 1);
            world.resource_mut::<QuestLog>().insert_template(t);
            turn_in(world, complete(7));
        }
        item_answer(&mut app, 9_999, None);
        assert_eq!(chat(&app), ["Kobold Camp Cleanup completed."]);
        assert_eq!(app.world().resource::<TurnIns>().waiting(), 0);
        assert!(reward_waits(&app).is_empty());
    }

    /// The arena award is a type `0x32` line right after the talents line (`0x6d0fae`-`0x6d0ff7`):
    /// its event has no name, so Lua hears nothing, but it takes the next line id and the chat log
    /// writes it in turn.
    #[test]
    fn a_turn_ins_arena_award_is_a_line_after_the_talents() {
        let (mut app, _rx) = app();
        let dir = std::env::temp_dir().join(format!("benilla-arena-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("chat.txt");
        let _ = std::fs::remove_file(&path);
        {
            let world = app.world_mut();
            world
                .non_send_resource::<UiScript>()
                .run(r#"COMBATLOG_ARENAPOINTSAWARD = "You have been awarded %d arena points.""#)
                .unwrap();
            world
                .non_send_resource_mut::<UiScript>()
                .set_logging_flags(true, false);
            world
                .resource_mut::<crate::windows::chat::ChatWindows>()
                .logs = crate::windows::chat::logging::ChatLogFile(
                crate::windows::chat::logging::LogFile::at(&path),
            );
            world
                .resource_mut::<QuestLog>()
                .insert_template(template(7, "Kobold Camp Cleanup", 0));
            turn_in(
                world,
                QuestComplete {
                    quest_id: 7,
                    talents: 1,
                    arena_points: 25,
                    ..Default::default()
                },
            );
        }
        assert_eq!(
            chat(&app),
            [
                "Kobold Camp Cleanup completed.",
                "You have gained 1 talent points."
            ]
        );
        assert_eq!(
            app.world()
                .resource::<crate::windows::chat::ChatWindows>()
                .line_id,
            3,
            "the arena line takes a line id"
        );
        let log = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = log
            .lines()
            .map(|l| l.split_once("  ").map_or(l, |(_, t)| t))
            .collect();
        assert_eq!(
            lines,
            [
                "Kobold Camp Cleanup completed.",
                "You have gained 1 talent points.",
                "You have been awarded 25 arena points."
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With the template uncached the whole turn-in waits for its answer, the window too (`0x6d1192`); the answer runs it (`0x6d1175`).
    #[test]
    fn a_turn_in_waits_for_its_template_and_the_answer_runs_it() {
        let (mut app, _rx) = app();
        app.world_mut().non_send_resource_mut::<QuestGiver>().open(
            0xF130_0000_0000_0007,
            crate::windows::quest::QuestView::Greeting(Default::default()),
        );
        app.world_mut()
            .resource_mut::<TurnIns>()
            .wait_for_template(complete(7));
        assert!(chat(&app).is_empty());
        assert!(app.world().non_send_resource::<QuestGiver>().is_open());
        let world = app.world_mut();
        world
            .resource_mut::<QuestLog>()
            .insert_template(template(7, "Kobold Camp Cleanup", 0));
        quest_landed(world, 7);
        assert_eq!(chat(&app), ["Kobold Camp Cleanup completed."]);
        assert!(!app.world().non_send_resource::<QuestGiver>().is_open());
        assert_eq!(app.world().resource::<TurnIns>().waiting(), 0);
        assert!(reward_waits(&app).is_empty());
    }

    /// `0x6d10ca`: a chained turn-in leaves the window to the next quest's panel and still prints.
    #[test]
    fn a_chained_turn_in_keeps_the_window_and_a_last_one_closes_it() {
        for (next, open) in [(8, true), (0, false)] {
            let (mut app, _rx) = app();
            let world = app.world_mut();
            world.non_send_resource_mut::<QuestGiver>().open(
                0xF130_0000_0000_0007,
                crate::windows::quest::QuestView::Greeting(Default::default()),
            );
            world
                .resource_mut::<QuestLog>()
                .insert_template(template(7, "A Threat Within", next));
            turn_in(world, complete(7));
            assert_eq!(chat(&app), ["A Threat Within completed."]);
            assert_eq!(
                app.world().non_send_resource::<QuestGiver>().is_open(),
                open
            );
        }
    }

    /// The `TUTORIAL_TRIGGER` ids (published as id + 1) a VM listener saw since the last look, in
    /// raise order.
    fn triggered(app: &mut App) -> Vec<u32> {
        let script = app.world().non_send_resource::<UiScript>();
        let ids: Vec<u32> = script.eval("return Triggered").unwrap();
        script.run("Triggered = {}").unwrap();
        ids.into_iter().map(|n| n - 1).collect()
    }

    /// 12340 raises the Quest Log tutorial from the accept callback on the fourth accept, never on
    /// the click (`0x6df341`), and a group quest's two with every accept: Group Quest (`0x6df44e`),
    /// Groups (`0x6df455`), then Quest Log (`0x6df481`), each inside its trigger call.
    #[test]
    fn the_quest_log_tutorial_waits_for_the_fourth_accept() {
        use crate::windows::tutorial::id;
        let (mut app, _rx) = app();
        app.insert_resource(crate::windows::tutorial::Tutorials::banked_for_test());
        app.world()
            .non_send_resource::<UiScript>()
            .run(
                "Triggered = {} local t = CreateFrame('Frame') t:RegisterEvent('TUTORIAL_TRIGGER')
                 t:SetScript('OnEvent', function(_, _, n) Triggered[#Triggered + 1] = n end)",
            )
            .unwrap();
        let mut group = template(9, "Group Quest", 0);
        group.quest_type = 1;
        {
            let world = app.world_mut();
            let mut log = world.resource_mut::<QuestLog>();
            for q in 1..=3 {
                log.insert_template(template(q, "Solo Quest", 0));
            }
            log.insert_template(group);
        }
        let mut seen = Vec::new();
        for q in [1, 2, 3, 9] {
            accept_line(app.world_mut(), q);
            app.update();
            seen.push(triggered(&mut app));
        }
        assert_eq!(
            seen,
            [
                vec![],
                vec![],
                vec![],
                vec![id::GROUP_QUEST, id::GROUPS, id::QUEST_LOG]
            ]
        );
    }

    /// The Quest Log tutorial's flag is tested after the two group tutorials were triggered
    /// (`0x6df450`, `0x6df457`, then `0x6df461`): a listener of either that flags it stops the
    /// count (`0x6df46d`) and the Quest Log trigger (`0x6df481`) of the same accept.
    #[test]
    fn a_group_tutorials_listener_flagging_the_quest_log_one_stops_this_accepts_count() {
        use crate::windows::tutorial::id;
        let (mut app, _rx) = app();
        app.insert_resource(crate::windows::tutorial::Tutorials::banked_for_test());
        app.world()
            .non_send_resource::<UiScript>()
            .run(&format!(
                "Triggered = {{}} local t = CreateFrame('Frame') t:RegisterEvent('TUTORIAL_TRIGGER')
                 t:SetScript('OnEvent', function(_, _, n)
                     Triggered[#Triggered + 1] = n
                     if n == {} then FlagTutorial({}) end
                 end)",
                id::GROUPS + 1,
                id::QUEST_LOG + 1
            ))
            .unwrap();
        let mut group = template(9, "Group Quest", 0);
        group.quest_type = 1;
        app.world_mut()
            .resource_mut::<QuestLog>()
            .insert_template(group);
        app.world_mut().insert_resource(AcceptCount(3));
        accept_line(app.world_mut(), 9);
        assert_eq!(triggered(&mut app), [id::GROUP_QUEST, id::GROUPS]);
        assert_eq!(app.world().resource::<AcceptCount>().0, 3);
    }

    #[test]
    fn an_acknowledged_quest_log_tutorial_stops_the_count() {
        let mut n = 0;
        for _ in 0..3 {
            assert!(!quest_log_due(false, &mut n));
        }
        assert!(!quest_log_due(true, &mut n), "flagged: no count");
        assert_eq!(n, 3);
        assert!(quest_log_due(false, &mut n));
        assert!(quest_log_due(false, &mut n));
    }

    fn words(key: &str) -> String {
        match key {
            "GOLD_AMOUNT" => "%d Gold",
            "SILVER_AMOUNT" => "%d Silver",
            "COPPER_AMOUNT" => "%d Copper",
            _ => "",
        }
        .into()
    }

    #[test]
    fn the_coin_string_joins_only_the_paid_denominations() {
        assert_eq!(coin_text(5, &words), "5 Copper");
        assert_eq!(coin_text(250, &words), "2 Silver, 50 Copper");
        assert_eq!(coin_text(10_200, &words), "1 Gold, 2 Silver");
        assert_eq!(coin_text(12_345, &words), "1 Gold, 23 Silver, 45 Copper");
        assert_eq!(coin_text(30_000, &words), "3 Gold");
        // A zero middle coin leaves no empty place between its neighbours.
        assert_eq!(coin_text(10_005, &words), "1 Gold, 5 Copper");
    }
}
