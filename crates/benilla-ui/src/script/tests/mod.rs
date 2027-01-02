//! Rust-driven tests of the Lua host, one module per subject; the shared `script()` fixture lives
//! in [`common`].

mod addon_argument_abi;
mod addon_index_space;
mod addon_only;
mod anchors;
mod backdrop;
mod bool_arguments;
mod button;
mod channel;
mod colour_reads;
pub(super) mod common;
mod cooldown;
mod create_frame_template;
mod cvar_bindings;
mod debug_verbs;
mod debugstack;
mod dispatch_bench;
mod end_to_end;
mod events;
mod font_object;
mod frame_api;
mod glue_cvar_verbs;
mod glue_surface;
mod gm_ticket;
mod grammar;
mod handler_prof;
mod hardware_event;
mod host_state;
mod input;
mod keyboard;
mod language;
mod layout_gate;
mod lua_library_casts;
mod measure;
mod minimap;
mod model_clock;
mod modelframe;
mod movable;
mod name_targets;
mod nameplate;
mod numeric_shape_gate;
mod object_model;
mod player_state;
mod reference_surface;
mod region_map;
mod regions;
mod resize_bounds;
mod script_names;
mod scrollframe;
mod setparent;
mod simplehtml;
mod size_changed;
mod slider;
mod spell_predicates;
mod statusbar;
mod stdlib;
mod structure_queries;
mod table_remove;
mod talent;
mod taxi;
mod texcoord_font;
mod time_table;
mod tooltip;
mod tooltip_item;
mod tooltip_spell;
mod tooltip_unit;
mod toplevel;
mod ui_scale;
mod update_walk;
mod visibility;
mod widget_methods;
mod worldframe;
mod worldmap;
mod wrap_style;

#[test]
fn an_instruction_budget_turns_a_runaway_loop_into_an_error() {
    let s = crate::script::UiScript::new().unwrap();
    s.set_instruction_budget(5_000_000);
    let err = s
        .run("local i = 0 while true do i = i + 1 end")
        .expect_err("an unbounded loop must raise rather than run forever")
        .to_string();
    assert!(
        err.contains("instruction budget exhausted"),
        "the raise names itself so a report can tell it from an addon's own error: {err}"
    );
    assert!(
        s.instructions_used() >= 5_000_000,
        "the counter reports what was spent: {}",
        s.instructions_used()
    );

    assert_eq!(
        s.eval::<i64>("return 2 + 3").unwrap(),
        5,
        "the VM still evaluates after a budget raise"
    );

    // An ordinary chunk is untouched by a budget it never approaches.
    let t = crate::script::UiScript::new().unwrap();
    t.set_instruction_budget(200_000_000);
    t.run("BudgetOk = 0 for i = 1, 1000 do BudgetOk = BudgetOk + i end")
        .unwrap();
    assert_eq!(t.eval::<i64>("return BudgetOk").unwrap(), 500_500);
}

/// The hearth location's name, the `HOME_INN` text with no area row (`0x516b64`); `StaticPopup.lua:1742` formats it.
#[test]
fn get_bind_location_answers_the_pushed_name_and_never_nil() {
    let mut s = crate::script::UiScript::new().unwrap();
    assert_eq!(s.eval::<String>("return GetBindLocation()").unwrap(), "");
    s.run(r#"HOME_INN = "Home Inn""#).unwrap();
    assert_eq!(
        s.eval::<String>("return GetBindLocation()").unwrap(),
        "Home Inn",
        "no bind area row reads the HOME_INN text"
    );
    assert_eq!(
        s.eval::<String>("return type(GetBindLocation())").unwrap(),
        "string",
        "never nil — a consumer concatenates it"
    );

    s.set_bind_location("Stormwind City");
    assert_eq!(
        s.eval::<String>("return GetBindLocation()").unwrap(),
        "Stormwind City"
    );
    assert_eq!(
        s.eval::<String>(r#"return "Bound: " .. GetBindLocation()"#)
            .unwrap(),
        "Bound: Stormwind City"
    );
    s.set_bind_location("Ironforge");
    assert_eq!(
        s.eval::<String>("return GetBindLocation()").unwrap(),
        "Ironforge"
    );
}

/// `RequestTimePlayed()` sends inside the call (`0x5158c1`); `TIME_PLAYED_MSG` carries the answer.
#[test]
fn request_time_played_sends_in_the_call_and_the_answer_arrives_as_an_event() {
    let mut s = crate::script::UiScript::new().unwrap();
    let mut view = crate::script::live::TestView::default();
    s.with_live(&mut view, |s| {
        assert_eq!(s.arity("RequestTimePlayed()").unwrap(), 0);
        // A count, not a latch: the packet is empty, so two asks in a call are two sends.
        s.run("RequestTimePlayed() RequestTimePlayed()").unwrap();
    });
    assert_eq!(
        view.played_asks, 3,
        "the eval above plus two more — each ask is its own CMSG_PLAYED_TIME, sent in its call"
    );

    s.run(
        r#"
        TPSeen = nil
        local f = CreateFrame("Frame", "TPWatcher")
        f:RegisterEvent("TIME_PLAYED_MSG")
        f:SetScript("OnEvent", function(self, event, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) TPSeen = { arg1, arg2 } end)
        "#,
    )
    .unwrap();
    s.fire_event(
        "TIME_PLAYED_MSG",
        vec![
            crate::script::ScriptValue::Int(360_000),
            crate::script::ScriptValue::Int(7_200),
        ],
    );
    assert_eq!(
        s.eval::<(i64, i64)>("return TPSeen[1], TPSeen[2]").unwrap(),
        (360_000, 7_200),
        "total seconds played and seconds since the last level-up, in that order"
    );
}

/// `seterrorhandler`'s contract: an engine-caught script error goes to the chosen handler.
#[test]
fn a_chosen_error_handler_hears_engine_caught_errors_and_none_leaves_the_host_channel_alone() {
    let mut s = crate::script::UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    s.run(
        "local f = CreateFrame('Frame') \
         f:RegisterEvent('ERROR_PROBE') \
         f:SetScript('OnEvent', function() error('boom from a handler') end)",
    )
    .unwrap();

    // With no handler set, as before FrameXML sets one, the dispatch adds nothing.
    s.fire_event("ERROR_PROBE", vec![]);
    s.dispatch_script_errors_to_handler();
    let errors = s.take_errors();
    assert_eq!(
        errors.iter().filter(|e| e.contains("boom")).count(),
        1,
        "one error, once: {errors:?}"
    );

    // A chosen handler gets the message, and the host channel still records it.
    s.run("caught = {} seterrorhandler(function(msg) table.insert(caught, msg) end)")
        .unwrap();
    s.fire_event("ERROR_PROBE", vec![]);
    s.dispatch_script_errors_to_handler();
    assert!(
        s.eval::<String>("return caught[1]")
            .unwrap()
            .contains("boom from a handler"),
        "the chosen handler received the engine-caught error"
    );
    assert_eq!(
        s.take_errors()
            .iter()
            .filter(|e| e.contains("boom"))
            .count(),
        1,
        "and the host channel recorded it too"
    );
}

/// The handler gets the bare `error` text (with its position), never mlua's `runtime error:` word
/// or a traceback: those stay on the host channel, which keeps the decorated text.
#[test]
fn the_error_handler_gets_the_bare_message_and_the_host_the_decorated_one() {
    let mut s = crate::script::UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    s.run(
        "caught = {} seterrorhandler(function(m) table.insert(caught, m) end) \
         local b = CreateFrame('Button') \
         b:SetScript('OnClick', function() error('click boom', 0) end) \
         b:Click()",
    )
    .unwrap();
    s.dispatch_script_errors_to_handler();
    assert_eq!(s.eval::<String>("return caught[1]").unwrap(), "click boom");
    let errors = s.take_errors();
    assert!(
        errors
            .iter()
            .any(|e| e.contains("click boom") && e != "click boom"),
        "{errors:?}"
    );
}

/// A handler that raises is handed its own error bare, as Lua 5.1 calls the slot again.
#[test]
fn a_raising_error_handler_is_handed_its_own_bare_error() {
    let mut s = crate::script::UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    s.run(
        "caught = {} seterrorhandler(function(m) \
             table.insert(caught, m) \
             if #caught == 1 then error('second', 0) end \
         end) \
         local b = CreateFrame('Button') \
         b:SetScript('OnClick', function() error('first', 0) end) \
         b:Click()",
    )
    .unwrap();
    s.dispatch_script_errors_to_handler();
    assert_eq!(
        s.eval::<Vec<String>>("return caught").unwrap(),
        ["first", "second"]
    );
}

/// A raising file-scope chunk's message reaches the handler with no host decoration.
#[test]
fn a_chunks_error_reaches_the_handler_through_the_bare_channel() {
    let mut s = crate::script::UiScript::new().unwrap();
    s.run("caught = {} seterrorhandler(function(m) table.insert(caught, m) end)")
        .unwrap();
    let e = s
        .run_chunk_named(b"error('file boom', 0)", "@x.lua")
        .unwrap_err();
    s.report_script_error(
        &format!("Addon/x.lua: {e}"),
        &crate::script::lua_message(&e),
    );
    s.dispatch_script_errors_to_handler();
    assert_eq!(s.eval::<String>("return caught[1]").unwrap(), "file boom");
}

#[test]
fn a_widget_handler_error_reaches_the_chosen_error_handler() {
    let mut s = crate::script::UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    s.run(
        "caught = {} seterrorhandler(function(m) table.insert(caught, m) end) \
         local b = CreateFrame('Button') \
         b:SetScript('OnClick', function() error('click boom') end) \
         b:Click() \
         local sl = CreateFrame('Slider') \
         sl:SetMinMaxValues(0, 10) \
         sl:SetScript('OnValueChanged', function() error('slide boom') end) \
         sl:SetValue(5)",
    )
    .unwrap();
    s.dispatch_script_errors_to_handler();
    let caught = s
        .eval::<String>("return table.concat(caught, ' | ')")
        .unwrap();
    assert!(caught.contains("click boom"), "OnClick: {caught}");
    assert!(caught.contains("slide boom"), "OnValueChanged: {caught}");
}

/// `fire_global` carries `UPDATE_FACTION` from the faction-header verbs.
#[test]
fn a_self_unregistering_listener_does_not_rob_its_successor_on_the_internal_dispatch() {
    let s = crate::script::UiScript::new().unwrap();
    s.run(
        r#"log = ""
        local a = CreateFrame("Frame") a:RegisterEvent("UPDATE_FACTION")
        a:SetScript("OnEvent", function() log = log .. "a" this:UnregisterEvent("UPDATE_FACTION") end)
        local b = CreateFrame("Frame") b:RegisterEvent("UPDATE_FACTION")
        b:SetScript("OnEvent", function() log = log .. "b" end)
        ExpandFactionHeader(0)"#,
    )
    .unwrap();
    assert_eq!(s.eval::<String>("return log").unwrap(), "ab");
}

/// A handler that keeps raising is handed its own error, as Lua 5.1 calls the pcall's error slot
/// again (`0x850830`), until the nesting ends; the chain is then dropped unreported, and only the
/// original fault is on the host channel.
#[test]
fn a_handler_that_keeps_raising_is_reentered_to_the_limit_then_dropped() {
    let mut s = crate::script::UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    s.run(
        "CALLS = 0 \
         seterrorhandler(function() CALLS = CALLS + 1 error('the handler is broken too') end) \
         local f = CreateFrame('Frame') \
         f:RegisterEvent('ERROR_PROBE') \
         f:SetScript('OnEvent', function() error('original fault') end)",
    )
    .unwrap();
    s.fire_event("ERROR_PROBE", vec![]);
    s.dispatch_script_errors_to_handler();
    assert_eq!(
        s.eval::<usize>("return CALLS").unwrap(),
        super::ERROR_HANDLER_NESTING
    );
    let errors = s.take_errors();
    assert_eq!(errors.len(), 1, "the original fault alone: {errors:?}");
    assert!(errors[0].contains("original fault"), "{errors:?}");
    s.dispatch_script_errors_to_handler();
    assert_eq!(
        s.eval::<usize>("return CALLS").unwrap(),
        super::ERROR_HANDLER_NESTING,
        "nothing was re-queued"
    );
    assert!(s.take_errors().is_empty());
}

/// Stock `ScriptErrorsFrame_Update` (`Blizzard_DebugTools.lua:449`) on a second, different error
/// reaches `ScrollingEdit_OnUpdate` with `cursorOffset` nil, as in the reference: the box is hidden
/// at `scriptErrors` 0, so no flush ever ran its `OnCursorChanged`. The handler's own raise goes
/// back to it, which files that error too, and nothing reaches the host as a handler failure.
#[test]
fn a_second_error_files_the_error_its_handler_raises() {
    let mut s = crate::script::UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    s.run(
        r#"FILED = {}
        local box = {}
        seterrorhandler(function(msg)
            table.insert(FILED, msg)
            if #FILED == 2 and not box.cursorOffset then return -box.cursorOffset end
        end)
        local f = CreateFrame("Frame")
        f:RegisterEvent("ERROR_PROBE")
        f:SetScript("OnEvent", function(self, event, which) error(which) end)"#,
    )
    .unwrap();
    for which in ["first", "second"] {
        s.fire_event(
            "ERROR_PROBE",
            vec![crate::script::ScriptValue::Str(which.into())],
        );
    }
    s.dispatch_script_errors_to_handler();
    let filed: Vec<String> = s.eval("return FILED").unwrap();
    assert_eq!(filed.len(), 3, "{filed:#?}");
    assert!(filed[0].contains("first") && filed[1].contains("second"));
    assert!(filed[2].contains("cursorOffset"), "{filed:#?}");
    let errors = s.take_errors();
    assert_eq!(errors.len(), 2, "the two faults alone: {errors:?}");
}

/// A handler that raises on one error still receives the next: the reference calls it once per
/// caught error, so one failed call drops nothing after it.
#[test]
fn a_raising_handler_still_receives_the_next_error() {
    let mut s = crate::script::UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    s.run(
        "SEEN = {}          seterrorhandler(function(msg)              table.insert(SEEN, msg)              if #SEEN == 1 then error('the handler trips once') end          end)          local f = CreateFrame('Frame')          f:RegisterEvent('ERROR_PROBE')          f:SetScript('OnEvent', function(self, event, which) error(which) end)",
    )
    .unwrap();
    s.fire_event(
        "ERROR_PROBE",
        vec![crate::script::ScriptValue::Str("first".into())],
    );
    s.fire_event(
        "ERROR_PROBE",
        vec![crate::script::ScriptValue::Str("second".into())],
    );
    s.dispatch_script_errors_to_handler();
    let seen: Vec<String> = s.eval("return SEEN").unwrap();
    assert_eq!(
        seen.len(),
        3,
        "both errors reached the handler, the trip between them: {seen:?}"
    );
    assert!(seen[1].contains("the handler trips once"));
    assert!(seen[2].contains("second"));
}

/// `debuglocals` (`0x819a60`) answers nothing outside the handler dispatch, and inside it packs
/// the frame's locals, then its upvalues, as the script layer's variable packer (`0x819300`) words
/// them.
#[test]
fn debuglocals_answers_inside_the_handler_dispatch_alone() {
    let mut s = crate::script::UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    assert_eq!(
        s.eval::<i64>("return select('#', debuglocals(1))").unwrap(),
        0,
        "no handler dispatch, no result"
    );
    s.run(
        r#"local up = "held"
        seterrorhandler(function(msg)
            local probe, word, flag = 42, "x", true
            local frame = CreateFrame("Frame", "LocalsProbe")
            SEEN = debuglocals(0) .. "|" .. tostring(up)
        end)
        local f = CreateFrame("Frame")
        f:RegisterEvent("ERROR_PROBE")
        f:SetScript("OnEvent", function() error("locals boom") end)"#,
    )
    .unwrap();
    s.fire_event("ERROR_PROBE", vec![]);
    s.dispatch_script_errors_to_handler();
    let seen = s.eval::<String>("return SEEN").unwrap();
    let errors = s.take_errors();
    assert!(
        errors.iter().all(|e| !e.contains("handler itself failed")),
        "{errors:?}"
    );
    // A level below 1 reads the caller, the handler itself: its locals in order, then `up`.
    let at = |needle: &str| {
        seen.find(needle)
            .unwrap_or_else(|| panic!("{needle:?} missing from {seen:?}"))
    };
    assert!(seen.starts_with("msg = \""), "{seen:?}");
    assert!(at("\nprobe = 42\n") < at("\nword = \"x\"\n"));
    assert!(at("\nword = \"x\"\n") < at("\nflag = true\n"));
    // A frame is named by its object and lists its own entries one space in, `[0]` among them.
    assert!(at("\nframe = LocalsProbe {\n") > at("\nflag = true\n"));
    assert!(at("\n 0 = <userdata>\n") > at("\nframe = LocalsProbe {\n"));
    assert!(at("\nup = \"held\"\n") > at("\n}\n"));
    assert!(seen.ends_with("|held"), "{seen:?}");
    assert_eq!(
        s.eval::<i64>("return select('#', debuglocals(1))").unwrap(),
        0,
        "the gate closes after the dispatch"
    );
}

/// The `xpcall` error handler (`0x819730`) invokes `seterrorhandler`'s callback synchronously
/// while the raising call stack is still live, so `debugstack` and `debuglocals` inside it see the
/// failing Lua frame and its locals rather than a deferred dispatch wrapper.
#[test]
fn error_handler_runs_synchronously_with_live_stack_and_locals() {
    let mut s = crate::script::UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    s.run_chunk_named(
        br#"
        CAPTURED_MSG, CAPTURED_STACK, CAPTURED_LOCALS = nil, nil, nil
        seterrorhandler(function(msg)
            CAPTURED_MSG = msg
            CAPTURED_STACK = debugstack(2)
            -- Walk up past the error handler and C frames to find the raising Lua frame's locals.
            for lvl = 2, 8 do
                local loc = debuglocals(lvl)
                if loc and string.find(loc, "secret_val", 1, true) then
                    CAPTURED_LOCALS = loc
                    break
                end
            end
        end)
        local function failing_callee()
            local secret_val = 1337
            local out = format(nil, secret_val)
            return out
        end
        local f = CreateFrame("Frame")
        f:RegisterEvent("SYNC_ERR_PROBE")
        f:SetScript("OnEvent", function() failing_callee() end)
        "#,
        "@SyncProbe.lua",
    )
    .unwrap();
    s.fire_event("SYNC_ERR_PROBE", vec![]);
    // Already dispatched synchronously inside `fire_event`, before `dispatch_script_errors_to_handler`.
    let (msg, stack, locals): (String, String, String) = s
        .eval("return CAPTURED_MSG, CAPTURED_STACK, CAPTURED_LOCALS")
        .unwrap();
    assert!(
        msg.contains("SyncProbe.lua:") && msg.contains("bad argument #1 to 'format'"),
        "msg: {msg:?}"
    );
    // `failing_callee` is called through an upvalue, a frame 12340's `debugstack` leaves unnamed
    // (`0x817b11`): its line and where the function starts.
    assert!(
        stack.contains("SyncProbe.lua:17: in function <SyncProbe.lua:15>"),
        "stack must include the failing frame: {stack:?}"
    );
    assert!(
        !stack.contains("handler_pcall")
            && !stack.contains("`xpcall'")
            && !stack.contains("`_error'")
            && !stack.contains("benilla wow stdlib"),
        "stack must not leak internal wrapper frames: {stack:?}"
    );
    assert!(
        locals.contains("secret_val = 1337"),
        "locals must include the failing frame's locals: {locals:?}"
    );
    // Deferred drain does not double-dispatch.
    s.run("CAPTURED_MSG = nil").unwrap();
    s.dispatch_script_errors_to_handler();
    assert_eq!(
        s.eval::<mlua::Value>("return CAPTURED_MSG").unwrap(),
        mlua::Value::Nil
    );
    // `RunScript` (`0x819210`) runs under the same synchronous `xpcall` handler, and `0x819730`
    // coerces numeric errors while substituting `"UNKNOWN ERROR"` for non-string values.
    s.run(r#"CAPTURED_MSG = nil; RunScript("error(42, 0)")"#)
        .unwrap();
    assert_eq!(s.eval::<String>("return CAPTURED_MSG").unwrap(), "42");
    s.run(r#"CAPTURED_MSG = nil; RunScript("error({})")"#)
        .unwrap();
    assert_eq!(
        s.eval::<String>("return CAPTURED_MSG").unwrap(),
        "UNKNOWN ERROR"
    );
}
