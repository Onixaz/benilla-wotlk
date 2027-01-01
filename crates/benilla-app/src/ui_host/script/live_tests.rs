//! The live view and handler-fired events over a minimal app and a bare VM.

use benilla_protocol::field::FIELD_UNIT_FLAGS;
use benilla_protocol::messages::ObjectType;
use benilla_protocol::{ObjectFields, SessionEvent, SessionEventKind};

use benilla_ui::script::{ScriptValue, UiScript};
use bevy::prelude::*;

use super::live::UiEvents;
use crate::net::handlers::{dispatch, NetHandlerApp};
use benilla_session::net::{GuidIndex, ObjectStore, SelfPlayer};

const ME: u64 = 0x10;
const TAXI: u32 = 1 << 20;
/// `OBJECT_FIELD_TYPE`: object, unit and player.
const PLAYER_TYPE: (u16, u32) = (2, 0x19);

/// Our player's flags word, as each delta sets it: the change goes through `Commands`, so it
/// lands only once the handler's commands apply.
fn on_values(
    In(ev): In<SessionEvent>,
    index: Res<GuidIndex>,
    mut commands: Commands,
    mut ui: ResMut<UiEvents>,
) {
    let SessionEvent::ObjectValues { guid, fields } = ev else {
        return;
    };
    let &e = index.0.get(&guid).expect("streamed");
    let flags = fields.unit_flags();
    let mut all = ObjectFields::from_pairs(&[PLAYER_TYPE]).into_created(ObjectType::Player);
    all.merge(fields);
    commands.entity(e).insert(ObjectStore(all));
    ui.fire("CHARZ_VALUES", vec![ScriptValue::Int(i64::from(flags))]);
}

/// Installs `CharzLiveTaxi(guid)`, a test verb reading the unit's taxi bit through the view lent to
/// the call that runs it: `"1"` or `"nil"`, and `"unlent"` with no view lent.
pub(crate) fn install_live_taxi(script: &UiScript) {
    let f = script
        .lua()
        .create_function(|_, guid: u64| {
            Ok(
                benilla_ui::script::read_live(|l| l.unit_flags(guid)).map_or(
                    "unlent",
                    |f| match f {
                        Some(f) if f & TAXI != 0 => "1",
                        _ => "nil",
                    },
                ),
            )
        })
        .unwrap();
    script.lua().globals().set("CharzLiveTaxi", f).unwrap();
}

/// The app with the handler, our player held, and a VM whose observer logs each event with our
/// taxi bit read through the lent view at that moment.
fn app() -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .init_resource::<UiEvents>()
        .net_handler(SessionEventKind::ObjectValues, on_values);
    let store = ObjectFields::from_pairs(&[PLAYER_TYPE]).into_created(ObjectType::Player);
    let me = app
        .world_mut()
        .spawn((
            benilla_session::net::Guid(ME),
            ObjectStore(store),
            SelfPlayer,
        ))
        .id();
    app.insert_resource(GuidIndex([(ME, me)].into()));
    let mut script = UiScript::new().unwrap();
    script.set_unit_guids(&benilla_ui::script::UnitGuids {
        player: ME,
        held: [(ME, 0)].into(),
        ..Default::default()
    });
    install_live_taxi(&script);
    script
        .run(
            r#"
            LOG = {}
            local f = CreateFrame("Frame")
            f:RegisterEvent("CHARZ_VALUES")
            f:SetScript("OnEvent", function(_, e, flags)
                LOG[#LOG + 1] = e .. " " .. flags .. " taxi=" .. CharzLiveTaxi(0x10)
            end)
            "#,
        )
        .unwrap();
    app.insert_non_send_resource(script);
    app
}

fn values(flags: u32) -> SessionEvent {
    SessionEvent::ObjectValues {
        guid: ME,
        fields: ObjectFields::from_pairs(&[(FIELD_UNIT_FLAGS, flags)]),
    }
}

/// Each handler-fired event reaches Lua after its own packet's changes and before the next
/// packet's, and its handler's verb reads the `World` through the lent view.
#[test]
fn a_handler_event_fires_after_its_changes_and_before_the_next_packet() {
    let mut app = app();
    dispatch(app.world_mut(), vec![values(TAXI), values(0), values(TAXI)]);
    let log: Vec<String> = app
        .world()
        .non_send_resource::<UiScript>()
        .eval("return LOG")
        .unwrap();
    assert_eq!(
        log,
        vec![
            format!("CHARZ_VALUES {TAXI} taxi=1"),
            "CHARZ_VALUES 0 taxi=nil".to_string(),
            format!("CHARZ_VALUES {TAXI} taxi=1"),
        ]
    );
    assert!(app.world().resource::<UiEvents>().is_empty());
    // The loan ended with the call.
    assert!(!app.world().non_send_resource::<UiScript>().has_live());
}

/// With no VM a handler's events are dropped, not held for a later one.
#[test]
fn with_no_vm_the_events_are_dropped() {
    let mut app = app();
    let script = app
        .world_mut()
        .remove_non_send_resource::<UiScript>()
        .unwrap();
    dispatch(app.world_mut(), vec![values(TAXI)]);
    assert!(app.world().resource::<UiEvents>().is_empty());
    app.insert_non_send_resource(script);
    dispatch(app.world_mut(), vec![values(0)]);
    let log: Vec<String> = app
        .world()
        .non_send_resource::<UiScript>()
        .eval("return LOG")
        .unwrap();
    assert_eq!(log, vec!["CHARZ_VALUES 0 taxi=nil"]);
}

/// A call into Lua that unwinds leaves the VM in the `World` and ends the loan.
#[test]
fn an_unwinding_call_puts_the_vm_and_the_view_back() {
    let mut app = app();
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        super::live::with_live_world(app.world_mut(), |_| panic!("a call that unwinds"))
    }));
    assert!(unwound.is_err());
    let world = app.world_mut();
    assert!(!benilla_ui::script::world_loan::lent());
    let script = world.non_send_resource::<UiScript>();
    assert!(!script.has_live());
    assert_eq!(
        super::live::with_live_world(world, |s| s
            .eval::<String>("return CharzLiveTaxi(0x10)")
            .unwrap()),
        Some("nil".to_string()),
        "the next call lends again"
    );
}

/// Whether a parameter list takes the VM by value, the way a system does (a helper borrowing a
/// system's `&mut Option<NonSendMut<UiScript>>` does not count).
fn takes_vm(params: &str) -> bool {
    let flat: String = params.split_whitespace().collect();
    // `NonSend[Mut]<UiScript>`, its path written out or not; a reference to one is a helper's.
    flat.match_indices("UiScript>").any(|(at, _)| {
        let head = &flat[..at];
        let Some(open) = head.rfind('<') else {
            return false;
        };
        let path = &head[open + 1..];
        // A lifetime first: `NonSendMut<'w, UiScript>`.
        let path = match path.strip_prefix('\'') {
            Some(rest) => rest.split_once(',').map_or("", |(_, p)| p),
            None => path,
        };
        let wrapper = &head[..open];
        let ty = &wrapper[wrapper.rfind([':', ',', '(']).map_or(0, |c| c + 1)..];
        path.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == ':')
            && (ty.ends_with("NonSend") || ty.ends_with("NonSendMut"))
            && !ty.starts_with('&')
    })
}

/// Holders that call no Lua, argued: (file, item, why).
const CALLS_NO_LUA: &[(&str, &str, &str)] = &[
    (
        "windows/chat/input/mod.rs",
        "chat_arm",
        "reads global strings and writes the model's session asks; its lines are added by the caller with the `World`",
    ),
    (
        "windows/chat/recruitment.rs",
        "cvar_leave",
        "strips the recruitment Shortcut from the model's window lists ahead of the record lookup; its events fire in the caller's turn with the `World` lent",
    ),
    (
        "windows/chat/recruitment.rs",
        "cascade_run",
        "strips the recruitment Shortcut from the model's window lists ahead of the record lookup; its events fire in the caller's turn with the `World` lent",
    ),
    (
        "target/click.rs",
        "act_on_right_click",
        "reads and takes the cursor's sale off the model; its talks run as steps with the `World`",
    ),
    (
        "target/click.rs",
        "act_on_interact",
        "reads and takes the cursor's sale off the model; its talks run as steps with the `World`",
    ),
    (
        "target/click.rs",
        "act_on_arrival",
        "reads and takes the cursor's sale off the model; its talks run as steps with the `World`",
    ),
    (
        "target/click.rs",
        "skin_arm_loot_step",
        "reads the auto-loot test off the model; its raises fire in its caller's turn",
    ),
    (
        "target/by_name.rs",
        "follow_gate",
        "reads the focus and the names a token resolves through off the model",
    ),
    (
        "ui_host/portrait/mod.rs",
        "sync_portraits",
        "reads the focus off the model for the focus portrait",
    ),
    (
        "ui_host/portrait/mod.rs",
        "sync_inspect_booth",
        "reads the unit and facing the inspect pane's `SetUnit` bound off the model",
    ),
    (
        "windows/companion.rs",
        "sync_companion_booth",
        "reads the creature and facing `CompanionModelFrame` holds off the model as the model frame renders (`0x960240`)",
    ),
    (
        "windows/pet_doll.rs",
        "sync_pet_booth",
        "reads the facing `PetModelFrame` holds off the model as the model frame renders (`0x960240`)",
    ),
    (
        "ui_host/world_backdrop/world_frame.rs",
        "size_world_view",
        "reads the world frame's laid-out rect off the model",
    ),
    (
        "units/chat_bubble.rs",
        "update_bubbles",
        "reads the hidden-interface flag off the model",
    ),
    (
        "units/nameplates.rs",
        "drive_nameplates",
        "reads the name build's flag tags and medal lines raw off the VM's globals at the build (`0x819d40`)",
    ),
    (
        "windows/action/drain.rs",
        "go_opener",
        "one GameObject opener as a press: it reads whether the VM is up and raises on the handler queue, which `press_step` fires with the `World` lent",
    ),
    (
        "windows/action/drop_item.rs",
        "drop_unit_leg",
        "reads the cursor payload and the unit token off the model; the equip, the trade add and the initiate run in `UiEvents::world` closures, which `press_step` fires with the `World` lent",
    ),
    (
        "windows/action/drop_item.rs",
        "world_click_unit_leg",
        "reads the cursor payload and coins off the model; the trade add and the initiate run in `UiEvents::world` closures, which `press_step` fires with the `World` lent",
    ),
    (
        "ui_host/script_calls.rs",
        "apply_one",
        "applies one script call, reading the model's tokens; it raises on the handler queue, which its caller fires with the `World` lent",
    ),
    (
        "spell/net.rs",
        "SpellGoLoot",
        "reads the modified-click table on the Rust side, and its handler writes the object stores      the view would read",
    ),
    (
        "windows/unit/tokens.rs",
        "UnitVm",
        "reads the focus and the name lookup off the VM's model for the app's resolver, and calls no Lua",
    ),
    (
        "windows/unit.rs",
        "TargetSetTail",
        "the selection setter's writes into the VM's model; its raises run after it with the `World` lent",
    ),
    (
        "windows/char.rs",
        "sync_char_booth",
        "reads the character pane's facing off the model",
    ),
    (
        "windows/tabard.rs",
        "sync_tabard_booth",
        "reads the designer's shown flag and the pane's facing off the model",
    ),
    (
        "windows/quest_share.rs",
        "drain_quest_share",
        "takes the confirms `ConfirmAcceptQuest` queued, a field drain",
    ),
    (
        "windows/battlefield_score.rs",
        "drain_battlefield_score",
        "takes the score requests `RequestBattlefieldScoreData` queued, a field drain",
    ),
    (
        "windows/follow.rs",
        "drain_follow",
        "takes the follow requests the verbs queued, a field drain",
    ),
    (
        "spell/combat_log/producers.rs",
        "LogCtx",
        "reads the focus off the model",
    ),
    (
        "windows/minimap/mod.rs",
        "emit_minimap",
        "reads the town filter off the model",
    ),
    (
        "windows/dressup.rs",
        "sync_dressup_booth",
        "reads the shown pane and its facing off the model",
    ),
    (
        "windows/stable/mod.rs",
        "sync_stable_booth",
        "reads the pane's facing and creature off the model",
    ),
    (
        "windows/loot/net.rs",
        "on_money_notify",
        "reads the money line's global strings off the VM",
    ),
    (
        "spell/combat_log/mod.rs",
        "missile_missed",
        "reads the focus off the model through `LogCtx`; its exclusive caller fires what it queued",
    ),
    (
        "spell/combat_log/mod.rs",
        "run_producer",
        "a producer reads the focus off the model through `LogCtx`; its caller's turn fires what it queued",
    ),
    (
        "spell/combat_log/store.rs",
        "build",
        "reads the focus off the model through `LogCtx`",
    ),
    (
        "ui_host/cursor.rs",
        "drive",
        "the macOS driver: reads the cursor payload off the model",
    ),
    (
        "ui_host/cursor.rs",
        "write_world_cursor",
        "reads the repair mode and the armed wrap off the model for the base, in the world frame's update",
    ),
    (
        "ui_host/cursor/macos.rs",
        "drive",
        "the inline module's cursor driver: reads the payload's icon off the model",
    ),
    (
        "ui_host/script/glue_mgr.rs",
        "head",
        "the glue idle's head: reads the agreements' CVars and seats tables on a new glue VM; every raise is `drive_glue_mgr`'s, with the `World` lent",
    ),
    (
        "ui_host/script/glue_scene.rs",
        "feed_stock_glue_preview",
        "reads the shown glue pane and the select cells off the model for the booth",
    ),
    (
        "ui_host/script/extract/mod.rs",
        "paint_measure",
        "measures the strings written since the tick; the resolve runs with the `World` lent",
    ),
    (
        "ui_host/script/extract/mod.rs",
        "paint_remeasure",
        "measures the strings the resolve rewrote",
    ),
    (
        "ui_host/script/extract/mod.rs",
        "paint_extract",
        "walks the resolved frames into the draw list",
    ),
];

/// Whether `CALLS_NO_LUA` argues the scheduled system `name` (`crate::module::item`).
fn argued_system(name: &str) -> bool {
    CALLS_NO_LUA.iter().any(|&(file, item, _)| {
        let module = file
            .trim_end_matches(".rs")
            .trim_end_matches("/mod")
            .replace('/', "::");
        name.ends_with(&format!("{module}::{item}"))
    })
}

/// Whether `CALLS_NO_LUA` argues `item` in `rel`.
fn argued(rel: &str, item: &str) -> bool {
    CALLS_NO_LUA
        .iter()
        .any(|&(f, i, _)| f == rel && item.contains(i))
}

/// A system that calls into Lua is exclusive and lends the `World` ([`super::safe_world`]), so no
/// parameter list or `SystemParam` struct holds the VM but one argued in [`CALLS_NO_LUA`]. Read off the source, as no schedule lists handlers.
#[test]
fn every_holder_of_the_vm_lends_the_world() {
    use crate::test_support::{fn_items, rel_path, rust_files, src_dir};
    // An inline test module, wherever it sits; `mod tests;` is only a declaration.
    let test_module =
        regex::Regex::new(r"\r?\n#\[cfg\(test\)\]\r?\n(?:#\[[^\n]*\]\r?\n)*mod \w+ \{")
            .expect("a valid pattern");
    let mut offenders = Vec::new();
    for file in rust_files(&src_dir()) {
        let rel = rel_path(&file);
        if rel.ends_with("tests.rs") || rel.starts_with("ui_host/script/live") {
            continue;
        }
        let source = std::fs::read_to_string(&file).expect("readable source");
        // Production code only: every inline test module cut out, to its closing brace.
        let mut text = String::new();
        let mut from = 0;
        while let Some(m) = test_module.find_at(&source, from) {
            text.push_str(&source[from..m.start()]);
            let mut depth = 0usize;
            from = source.len();
            for (i, c) in source[m.end() - 1..].char_indices() {
                match c {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    _ => continue,
                }
                if depth == 0 {
                    from = m.end() + i;
                    break;
                }
            }
        }
        text.push_str(&source[from..]);
        let text = text.as_str();
        if !text.contains("UiScript") {
            continue;
        }
        for f in fn_items(text) {
            if takes_vm(f.params) && !argued(&rel, f.name) {
                offenders.push(format!("{rel}: fn {}", f.name));
            }
        }
        for (at, _) in text.match_indices("#[derive(SystemParam)]") {
            let rest = &text[at..];
            let (Some(open), Some(close)) = (rest.find('{'), rest.find("\n}")) else {
                continue;
            };
            let body = &rest[open..close];
            let name = rest[..open].trim();
            if takes_vm(body) && !argued(&rel, name) {
                offenders.push(format!("{rel}: {name}"));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "these hold the VM with no view and are not argued in `CALLS_NO_LUA`; a system that calls \
         into Lua is exclusive and lends the `World` (`safe_world::lend`):\n{}",
        offenders.join("\n")
    );
}

/// No borrowed view is left anywhere in the app or the VM, tests included: every call into Lua
/// reaches the state through the `World` (or a test's view) lent to it for the call alone
/// ([`super::safe_world`]), never a view, a write handle, a read handle or a standing loan.
#[test]
fn no_borrowed_view_is_left_in_the_tree() {
    use crate::test_support::{rel_path, rust_files, src_dir};
    let names = [
        ["Lend", "Live"].concat(),
        ["Owned", "Mut"].concat(),
        ["Lent", "Ref"].concat(),
        ["Owns", "ScriptCalls"].concat(),
        ["Live", "Loan"].concat(),
        ["push", "_view"].concat(),
        ["pop", "_view"].concat(),
    ];
    let word =
        regex::Regex::new(&format!(r"\b(?:{})\b", names.join("|"))).expect("a valid pattern");
    let vm_src = src_dir().join("../../benilla-ui/src");
    let mut offenders = Vec::new();
    let mut scanned = 0;
    for file in rust_files(&src_dir())
        .into_iter()
        .chain(rust_files(&vm_src))
    {
        let source = std::fs::read_to_string(&file).expect("readable source");
        scanned += usize::from(file.starts_with(&vm_src));
        for (n, line) in source.lines().enumerate() {
            if word.is_match(line) {
                offenders.push(format!("{}:{}: {}", rel_path(&file), n + 1, line.trim()));
            }
        }
    }
    assert!(scanned > 0, "the VM's sources are read");
    assert!(
        offenders.is_empty(),
        "a borrowed view is back; lend the `World` instead:\n{}",
        offenders.join("\n")
    );
}

/// The same off the built schedules, which also sees a VM held inside a tuple alias: every
/// non-exclusive system whose access holds the VM is argued in [`CALLS_NO_LUA`].
#[test]
fn every_scheduled_holder_of_the_vm_lends_the_world() {
    use std::any::TypeId;
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let world = app.world_mut();
    let labels: Vec<_> = world
        .resource::<bevy::ecs::schedule::Schedules>()
        .iter()
        .map(|(_, schedule)| schedule.label())
        .collect();
    let mut holders = 0;
    let mut offenders = Vec::new();
    for label in labels {
        world.schedule_scope(label, |world, schedule| {
            schedule.graph_mut().systems.initialize(world);
            let components = world.components();
            let Some(vm) = components.get_resource_id(TypeId::of::<UiScript>()) else {
                return;
            };
            let graph = schedule.graph();
            for (key, system, _) in graph.systems.iter() {
                if system.is_exclusive() {
                    continue;
                }
                let Some(with_access) = graph.systems.get(key) else {
                    continue;
                };
                let access = with_access.access.combined_access();
                if access.has_resource_read(vm) || access.has_resource_write(vm) {
                    holders += 1;
                    if !argued_system(&system.name()) {
                        offenders.push(format!("{label:?}: {}", system.name()));
                    }
                }
            }
        });
    }
    // Proves the census reads the schedule; no count, as each #1245 part converts its own holders.
    assert!(
        holders > 0,
        "the census found no holders: it did not read the schedule"
    );
    assert!(
        offenders.is_empty(),
        "these scheduled systems hold the VM and lend nothing:\n{}",
        offenders.join("\n")
    );
}

/// A unique signal waits once however often it is queued (`0x6143f0`), in its first queueing's place, and the flush fires the queue in that order and empties it (`0x614760`).
#[test]
fn a_unique_signal_waits_once_and_the_flush_fires_the_queue_in_order() {
    use super::live::{flush_unique_signals, UniqueSignals};
    let mut app = App::new();
    app.init_non_send_resource::<UniqueSignals>()
        .add_systems(Update, flush_unique_signals);
    let s = UiScript::new().unwrap();
    s.run(
        "SEEN = {} local f = CreateFrame('Frame') \
         f:RegisterEvent('QUEST_POI_UPDATE') f:RegisterEvent('QUEST_LOG_UPDATE') \
         f:SetScript('OnEvent', function(_, e, ...) SEEN[#SEEN + 1] = e .. select('#', ...) end)",
    )
    .unwrap();
    app.insert_non_send_resource(s);
    {
        let mut q = app.world_mut().non_send_resource_mut::<UniqueSignals>();
        q.unique_signal("QUEST_POI_UPDATE");
        q.unique_signal("QUEST_LOG_UPDATE");
        q.unique_signal("QUEST_POI_UPDATE");
        assert_eq!(q.names(), ["QUEST_POI_UPDATE", "QUEST_LOG_UPDATE"]);
    }
    app.update();
    assert!(app
        .world()
        .non_send_resource::<UniqueSignals>()
        .names()
        .is_empty());
    let seen = app
        .world()
        .non_send_resource::<UiScript>()
        .eval::<String>("return table.concat(SEEN, ' ')")
        .unwrap();
    assert_eq!(seen, "QUEST_POI_UPDATE0 QUEST_LOG_UPDATE0");
}

/// A signal queued while the flush fires matches the entry in flight (`0x6143f0`) or is dropped when the count is zeroed (`0x6147a3`): a `QUEST_LOG_UPDATE` handler that folds a header fires its event once, and nothing waits for the next frame.
#[test]
fn a_signal_queued_during_the_flush_is_dropped() {
    use super::live::{flush_unique_signals, UniqueSignals};
    let mut app = App::new();
    app.init_non_send_resource::<UniqueSignals>()
        .add_systems(Update, flush_unique_signals);
    let s = UiScript::new().unwrap();
    s.run(
        "SEEN = {} local f = CreateFrame('Frame') f:RegisterEvent('QUEST_LOG_UPDATE') \
         f:SetScript('OnEvent', function(_, e) SEEN[#SEEN + 1] = e \
           ExpandQuestHeader(0) CollapseQuestHeader(0) end)",
    )
    .unwrap();
    app.insert_non_send_resource(s);
    let seen = |app: &App| {
        app.world()
            .non_send_resource::<UiScript>()
            .eval::<String>("local t = table.concat(SEEN, ' ') SEEN = {} return t")
            .unwrap()
    };
    app.world_mut()
        .non_send_resource_mut::<UniqueSignals>()
        .unique_signal("QUEST_LOG_UPDATE");
    app.update();
    assert_eq!(seen(&app), "QUEST_LOG_UPDATE", "one fire for the frame");
    assert!(
        app.world()
            .non_send_resource::<UniqueSignals>()
            .names()
            .is_empty(),
        "the handler's re-queue went with the count"
    );
    app.update();
    assert_eq!(seen(&app), "", "nothing fires the next frame");
}

/// A verb's unique signal joins the handlers' queue through the lent view, so the frame fires the log's update once however many sites queue it (`0x5e0c7c`, `0x5e6cb9`, `0x614760`); the game UI's shutdown at a disconnect empties the queue (`0x52902f`), so nothing fires at the next login.
#[test]
fn a_verbs_unique_signal_shares_the_queue_and_a_disconnect_empties_it() {
    use super::live::{clear_unique_signals, flush_unique_signals, UniqueSignals};
    let mut app = App::new();
    app.init_non_send_resource::<UniqueSignals>()
        .net_handler(SessionEventKind::Disconnected, clear_unique_signals)
        .add_systems(Update, flush_unique_signals);
    let s = UiScript::new().unwrap();
    s.run(
        "SEEN = {} local f = CreateFrame('Frame') f:RegisterEvent('QUEST_LOG_UPDATE') \
         f:SetScript('OnEvent', function(_, e) SEEN[#SEEN + 1] = e end)",
    )
    .unwrap();
    app.insert_non_send_resource(s);
    let seen = |app: &App| {
        app.world()
            .non_send_resource::<UiScript>()
            .eval::<String>("local t = table.concat(SEEN, ' ') SEEN = {} return t")
            .unwrap()
    };
    super::live::with_live_world(app.world_mut(), |s| s.run("ExpandQuestHeader(0)").unwrap());
    assert_eq!(
        app.world().non_send_resource::<UniqueSignals>().names(),
        ["QUEST_LOG_UPDATE"],
        "the verb's signal waits in the handlers' queue"
    );
    app.world_mut()
        .non_send_resource_mut::<UniqueSignals>()
        .unique_signal("QUEST_LOG_UPDATE");
    app.update();
    assert_eq!(seen(&app), "QUEST_LOG_UPDATE");

    super::live::with_live_world(app.world_mut(), |s| {
        s.run("CollapseQuestHeader(0)").unwrap()
    });
    dispatch(
        app.world_mut(),
        vec![SessionEvent::Disconnected {
            reason: String::new(),
            end: benilla_protocol::SessionEnd::LoggedOut,
        }],
    );
    app.update();
    assert_eq!(seen(&app), "", "the shutdown emptied the queue");
}

/// A verb's write through the `World` lent to its call lands in the world's state and shows as a
/// change to the next system; with nothing lent the write finds no state.
#[test]
fn a_verbs_write_through_the_world_loan_lands_and_shows_as_a_change() {
    use super::live::UniqueSignals;
    use benilla_ui::script::write_live;

    #[derive(Resource, Default)]
    struct Changed(Vec<bool>);

    fn verb(world: &mut World) {
        assert_eq!(write_live(|l| l.unique_signal("OUTSIDE")), None);
        let wrote = super::live::with_live_world(world, |_| {
            write_live(|l| l.unique_signal("VERB")) == Some(true)
        });
        assert_eq!(wrote, Some(true));
    }

    fn reader(signals: NonSend<UniqueSignals>, mut changed: ResMut<Changed>) {
        changed.0.push(signals.is_changed());
    }

    let mut app = App::new();
    app.init_non_send_resource::<UniqueSignals>()
        .init_resource::<Changed>()
        .add_systems(Update, (verb, reader).chain());
    app.insert_non_send_resource(UiScript::new().unwrap());
    app.update();
    assert_eq!(
        app.world().non_send_resource::<UniqueSignals>().names(),
        ["VERB"]
    );
    assert_eq!(app.world().resource::<Changed>().0, [true]);
}

/// Production source per file, cut at its test module; test files left out.
fn production_sources() -> Vec<(std::path::PathBuf, String)> {
    fn walk(dir: &std::path::Path, out: &mut Vec<(std::path::PathBuf, String)>) {
        for entry in std::fs::read_dir(dir).expect("the source tree") {
            let path = entry.expect("a source entry").path();
            if path.is_dir() {
                walk(&path, out);
                continue;
            }
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !name.ends_with(".rs") || name.ends_with("tests.rs") || name.starts_with("test_") {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("a source file");
            let cut = text
                .match_indices("#[cfg(test)]")
                .find(|(at, _)| {
                    // The item the attribute gates, past any further attributes, is a module.
                    text[at + 12..]
                        .lines()
                        .map(str::trim)
                        .find(|line| !line.is_empty() && !line.starts_with("#["))
                        .is_some_and(|item| item.contains("mod ") && item.ends_with('{'))
                })
                .map_or(text.len(), |(at, _)| at);
            out.push((path, text[..cut].to_string()));
        }
    }
    let mut out = Vec::new();
    walk(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut out,
    );
    out
}

/// The text between the `open` at `from` and its matching `close`.
fn balanced(text: &str, from: usize, open: char, close: char) -> &str {
    let mut depth = 0usize;
    for (i, c) in text[from..].char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return &text[from + 1..from + i];
            }
        }
    }
    &text[from + 1..]
}

/// Every production `fn` by name, with its body.
fn production_fns() -> Vec<(String, String)> {
    let mut fns = Vec::new();
    for (_, text) in production_sources() {
        for (at, _) in text.match_indices("fn ") {
            if at > 0 && text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let name: String = text[at + 3..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            // The body's brace, or the bodyless item's end, past the signature's own brackets: an
            // array type (`[f32; 2]`) holds a `;`.
            let mut depth = 0i32;
            let open = text[at..].char_indices().find_map(|(i, c)| {
                match c {
                    '(' | '[' => depth += 1,
                    ')' | ']' => depth -= 1,
                    '{' | ';' if depth == 0 => return Some(at + i),
                    _ => {}
                }
                None
            });
            let Some(open) = open else {
                continue;
            };
            if name.is_empty() || text[open..].starts_with(';') {
                continue;
            }
            fns.push((name, code_only(balanced(&text, open, '{', '}'))));
        }
    }
    fns
}

/// `body` with its string literals and line comments emptied, so a word in a message or a comment
/// reads as no call.
fn code_only(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push('"');
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => {
                            chars.next();
                        }
                        '"' => break,
                        _ => {}
                    }
                }
                out.push('"');
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// Whether `body` hands a command one of `raisers`, a change's own raise (`.raise(`), or a handler
/// queue.
fn queues_a_raise(body: &str, raisers: &std::collections::BTreeSet<&str>) -> bool {
    body.match_indices(".queue(").any(|(at, _)| {
        let arg = balanced(body, at + ".queue".len(), '(', ')');
        // The command is itself a raiser, or a closure that calls one.
        let bare = arg.trim().trim_end_matches(',').rsplit("::").next();
        arg.contains("UiEvents")
            || arg.contains(".raise(")
            || bare.is_some_and(|name| raisers.contains(name))
            || raisers.iter().any(|r| calls(arg, r))
    })
}

/// `seed` and every function of `fns` that calls one of them, directly or through another. A call
/// resolves by name alone where one function bears it; a shared name (`new`, `step`) carries
/// nothing to its callers.
fn with_callers<'a>(
    fns: &'a [(String, String)],
    seed: impl IntoIterator<Item = &'a str>,
) -> std::collections::BTreeSet<&'a str> {
    let mut defined = std::collections::HashMap::<&str, usize>::new();
    for (name, _) in fns {
        *defined.entry(name.as_str()).or_default() += 1;
    }
    let mut set: std::collections::BTreeSet<&str> = seed.into_iter().collect();
    loop {
        let more: Vec<&str> = fns
            .iter()
            .filter(|(name, body)| {
                !set.contains(name.as_str())
                    && set
                        .iter()
                        .any(|r| defined.get(r) == Some(&1) && calls(body, r))
            })
            .map(|(name, _)| name.as_str())
            .collect();
        if more.is_empty() {
            return set;
        }
        set.extend(more);
    }
}

/// Whether `body` calls the free function `name` (a path or a bare call, never a method).
fn calls(body: &str, name: &str) -> bool {
    let call = format!("{name}(");
    body.match_indices(&call).any(|(at, _)| {
        let before = body[..at].chars().next_back();
        !before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.')
    })
}

/// Whether `text` imports `safe_world::raise` itself, alone or in a list.
fn imports_the_raise(text: &str) -> bool {
    text.match_indices("safe_world::").any(|(at, path)| {
        let rest = &text[at + path.len()..];
        match rest.strip_prefix('{') {
            Some(list) => list
                .split('}')
                .next()
                .is_some_and(|l| l.split(',').any(|item| item.trim() == "raise")),
            None => rest.starts_with("raise;"),
        }
    })
}

/// No scheduled system raises through a command: one that queues a raise, the handler queue's fire
/// or a queue of its own on its `Commands` (directly or through a function that does) fires its raises
/// when the schedule next applies commands, after whatever ran in between, where 12340 runs the
/// listeners inside the raising code (`0x81b530`). A step that raises is exclusive and fires as it
/// returns; a one-shot it runs applies its commands as it returns, inside the step. Production code
/// builds no handler queue of its own either: the only handler queue is the `World`'s.
#[test]
fn no_scheduled_system_raises_through_a_command() {
    let bare: Vec<String> = production_sources()
        .into_iter()
        .filter(|(_, text)| imports_the_raise(text))
        .map(|(path, _)| path.display().to_string())
        .collect();
    assert!(
        bare.is_empty(),
        "these files import the raise by its bare name, which this census cannot read at a call: import `safe_world` and call `safe_world::raise`:
{bare:#?}"
    );
    let fns = production_fns();
    // The raises themselves, and what the queued closure may call to reach one.
    let direct = fns
        .iter()
        .filter(|(_, body)| calls(body, "safe_world::raise") || body.contains(".fire_event("))
        .map(|(name, _)| name.as_str())
        .chain(["fire_handler_events"]);
    let raisers = with_callers(&fns, direct);
    let queuing = fns
        .iter()
        .filter(|(_, body)| queues_a_raise(body, &raisers))
        .map(|(name, _)| name.as_str());
    let raising = with_callers(&fns, queuing);
    let detached: Vec<String> = production_sources()
        .into_iter()
        .filter(|(_, text)| text.contains("UiEvents::default()"))
        .map(|(path, _)| path.display().to_string())
        .collect();
    assert!(
        detached.is_empty(),
        "these files build a handler queue of their own, which only a command can fire: raise on the `World`'s, in an exclusive step:
{detached:#?}"
    );
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let world = app.world_mut();
    let labels: Vec<_> = world
        .resource::<bevy::ecs::schedule::Schedules>()
        .iter()
        .map(|(_, schedule)| schedule.label())
        .collect();
    let mut offenders = std::collections::BTreeSet::new();
    for label in labels {
        world.schedule_scope(label, |world, schedule| {
            schedule.graph_mut().systems.initialize(world);
            for (_, system, _) in schedule.graph().systems.iter() {
                if system.is_exclusive() {
                    continue;
                }
                let name = system.name().to_string();
                let short = name
                    .split('<')
                    .next()
                    .unwrap_or(&name)
                    .rsplit("::")
                    .next()
                    .unwrap_or(&name)
                    .to_string();
                if raising.contains(short.as_str()) {
                    offenders.insert(name);
                }
            }
        });
    }
    assert!(
        offenders.is_empty(),
        "these scheduled systems raise through a command: make each an exclusive step that fires as it returns (`script_calls::raising_step`):
{offenders:#?}
(the functions that raise through a command: {raising:?})"
    );
}

/// No scheduled system writes the handler queue without holding the `World`: one that did would
/// fire its raises when its commands apply, after whatever ran in between, where 12340 runs the
/// listeners inside the raising code (`0x81b530`). A scheduled step that raises is exclusive and
/// fires the queue as it returns ([`crate::ui_host::script_calls::raising_step`]). Read off the
/// built schedules, so it sees the scheduled systems alone, not the one-shots a step runs.
#[test]
fn no_scheduled_system_writes_the_handler_queue_without_the_world() {
    use std::any::TypeId;
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let world = app.world_mut();
    let labels: Vec<_> = world
        .resource::<bevy::ecs::schedule::Schedules>()
        .iter()
        .map(|(_, schedule)| schedule.label())
        .collect();
    let mut writers = std::collections::BTreeSet::new();
    for label in labels {
        world.schedule_scope(label, |world, schedule| {
            schedule.graph_mut().systems.initialize(world);
            let Some(queue) = world.components().get_resource_id(TypeId::of::<UiEvents>()) else {
                return;
            };
            let graph = schedule.graph();
            for (key, system, _) in graph.systems.iter() {
                if system.is_exclusive() {
                    continue;
                }
                let Some(with_access) = graph.systems.get(key) else {
                    continue;
                };
                if with_access
                    .access
                    .combined_access()
                    .has_resource_write(queue)
                {
                    writers.insert(system.name().to_string());
                }
            }
        });
    }
    assert!(
        writers.is_empty(),
        "these scheduled systems raise on the handler queue and fire it when their commands apply: make each an exclusive step that fires as it returns (`script_calls::raising_step`):
{writers:#?}"
    );
}

/// The live view's members share no component one writes and another reads: Bevy refuses the
/// param at init otherwise (B0001), and every verb call with it.
#[test]
fn the_live_view_has_no_conflicting_access() {
    let mut world = World::new();
    let _ = bevy::ecs::system::SystemState::<super::live::LiveView>::new(&mut world);
}

#[test]
fn batch5_live_verbs_wire_to_world_state_and_commands() {
    use benilla_protocol::field::FIELD_PLAYER_FLAGS;
    use benilla_session::net::{ClientCommand, NetCommands, SelfGuid};

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    let (tx, rx) = crossbeam_channel::unbounded();
    app.insert_resource(NetCommands(tx));
    app.insert_resource(SelfGuid(Some(ME)));
    app.init_resource::<crate::windows::trainer::TrainerOpen>();
    app.init_resource::<crate::windows::trainer::TrainerAsked>();
    app.init_resource::<crate::windows::party::GroupState>();
    app.init_resource::<crate::windows::instance::InstanceState>();
    app.init_resource::<crate::items::Items>();
    app.init_resource::<crate::player::Player>();
    app.world_mut()
        .resource_mut::<crate::player::Player>()
        .aim_pitch(0.25, 0);

    let store = ObjectFields::from_pairs(&[PLAYER_TYPE, (FIELD_PLAYER_FLAGS, 0x10000)])
        .into_created(ObjectType::Player);
    let me = app
        .world_mut()
        .spawn((
            benilla_session::net::Guid(ME),
            ObjectStore(store),
            SelfPlayer,
            crate::units::creature_anim::MovementState {
                speed: 7.0,
                ..Default::default()
            },
        ))
        .id();
    let other_guid = 0x20u64;
    let other_store = ObjectFields::from_pairs(&[(2, 0x9)]).into_created(ObjectType::Unit);
    let other = app
        .world_mut()
        .spawn((
            benilla_session::net::Guid(other_guid),
            ObjectStore(other_store),
            crate::net::RemoteMotion::for_test(4.5, -0.4),
        ))
        .id();
    app.insert_resource(GuidIndex([(ME, me), (other_guid, other)].into()));

    let mut script = UiScript::new().unwrap();
    benilla_ui::script::set_apply(script.lua(), crate::ui_host::script_calls::apply_in_call);
    script.set_unit_guids(&benilla_ui::script::UnitGuids {
        player: ME,
        target: other_guid,
        held: [(ME, 0), (other_guid, 0)].into(),
        ..Default::default()
    });
    app.insert_non_send_resource(script);

    let (speed_p, speed_t, pitch_p, pitch_t, allow_raid): (f64, f64, f64, f64, bool) =
        super::live::with_live_world(app.world_mut(), |s| {
            s.run("SetAllowLowLevelRaid(false) OpenTrainer() ReportBug('oops') ReportSuggestion('hi')")
                .unwrap();
            (
                s.eval("return GetUnitSpeed('player')").unwrap(),
                s.eval("return GetUnitSpeed('target')").unwrap(),
                s.eval("return GetUnitPitch('player')").unwrap(),
                s.eval("return GetUnitPitch('target')").unwrap(),
                s.eval("return GetAllowLowLevelRaid() == 1").unwrap(),
            )
        })
        .expect("live world");

    assert_eq!(speed_p, 7.0);
    assert_eq!(speed_t, 4.5);
    assert!((pitch_p - 0.25).abs() < 1e-6);
    assert!((pitch_t - (-0.4)).abs() < 1e-6);
    assert!(allow_raid);

    let cmds: Vec<ClientCommand> = rx.try_iter().collect();
    assert!(cmds
        .iter()
        .any(|c| matches!(c, ClientCommand::SetAllowLowLevelRaid { allow: false })));
    assert!(cmds
        .iter()
        .any(|c| matches!(c, ClientCommand::TrainerList { trainer } if *trainer == ME)));
    assert!(cmds.iter().any(|c| matches!(c, ClientCommand::ReportBug { suggestion: 0, description, .. } if description == "oops")));
    assert!(cmds.iter().any(|c| matches!(c, ClientCommand::ReportBug { suggestion: 1, description, .. } if description == "hi")));
    assert_eq!(
        app.world()
            .resource::<crate::windows::trainer::TrainerAsked>()
            .0,
        Some(ME)
    );
}

/// `SetUIVisibility` stores its flag inside its call (`0x517c3b`), shown with no argument.
#[test]
fn set_ui_visibility_stores_the_worlds_flag_in_its_call() {
    let mut app = app();
    app.init_resource::<super::WorldUiShown>();
    for (call, shown) in [
        ("SetUIVisibility(false)", false),
        ("SetUIVisibility(true)", true),
        ("SetUIVisibility(nil)", false),
        ("SetUIVisibility()", true),
    ] {
        super::live::with_live_world(app.world_mut(), |s| s.run(call).unwrap()).expect("a VM");
        assert_eq!(
            app.world().resource::<super::WorldUiShown>().0,
            shown,
            "{call}"
        );
    }
}
