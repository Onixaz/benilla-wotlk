//! The addon-only verbs still unbuilt (#399): engine globals 12340 registers that no stock
//! FrameXML or GlueXML file calls, so no play session notices one missing. The list is exact and
//! only shrinks: building one fails this gate until its name leaves the list. The ones left out on
//! purpose are a second list, held to `docs/deviations/verbs.md` and to staying unbuilt.

use std::collections::HashSet;

use super::reference_surface::engine_globals;

/// Engine globals the 3.3.5a client has and benilla's VM does not, none called by the stock
/// interface. Byte-sorted.
const ADDON_ONLY_UNBUILT: &[&str] = &[];

/// Addon-only engine globals benilla leaves out on purpose, each a row of `docs/deviations/verbs.md`'s
/// engine-verb table: Battle.net, the knowledge base, voice chat, arena spectating, minigames and the
/// dance studio. Byte-sorted.
const ADDON_ONLY_DEVIATED: &[&str] = &[
    "BNIsBlocked",
    "BNReportFriendInvite",
    "BNSetFocus",
    "ChannelSilenceAll",
    "ChannelUnSilenceAll",
    "ChannelVoiceOff",
    "ChannelVoiceOn",
    "CommentatorAddPlayer",
    "CommentatorEnterInstance",
    "CommentatorExitInstance",
    "CommentatorFollowPlayer",
    "CommentatorGetCamera",
    "CommentatorGetCurrentMapID",
    "CommentatorGetInstanceInfo",
    "CommentatorGetMapInfo",
    "CommentatorGetMode",
    "CommentatorGetNumMaps",
    "CommentatorGetNumPlayers",
    "CommentatorGetPlayerInfo",
    "CommentatorGetSkirmishMode",
    "CommentatorGetSkirmishQueueCount",
    "CommentatorGetSkirmishQueuePlayerInfo",
    "CommentatorLookatPlayer",
    "CommentatorRemovePlayer",
    "CommentatorRequestSkirmishMode",
    "CommentatorRequestSkirmishQueueData",
    "CommentatorSetBattlemaster",
    "CommentatorSetCamera",
    "CommentatorSetCameraCollision",
    "CommentatorSetMapAndInstanceIndex",
    "CommentatorSetMode",
    "CommentatorSetMoveSpeed",
    "CommentatorSetPlayerIndex",
    "CommentatorSetSkirmishMatchmakingMode",
    "CommentatorSetTargetHeightOffset",
    "CommentatorStartInstance",
    "CommentatorStartSkirmishMatch",
    "CommentatorToggleMode",
    "CommentatorUpdateMapInfo",
    "CommentatorUpdatePlayerInfo",
    "CommentatorZoomIn",
    "CommentatorZoomOut",
    "DisplayChannelVoiceOff",
    "DisplayChannelVoiceOn",
    "GetMinigameState",
    "GetMinigameType",
    "IsVoiceChatAllowed",
    "KBArticle_IsLoaded",
    "KBQuery_GetArticleHeaderData",
    "KBQuery_IsLoaded",
    "KBSetup_GetArticleHeaderData",
    "KBSetup_GetLanguageCount",
    "KBSetup_GetLanguageData",
    "KBSystem_GetServerStatus",
    "MakeMinigameMove",
    "PlayDance",
    "SilenceMember",
    "UnSilenceMember",
    "VoiceGetCurrentCaptureDevice",
    "VoiceGetCurrentOutputDevice",
    "VoicePushToTalkStart",
    "VoicePushToTalkStop",
];

/// `reference/3.3.5a-globals.tsv`'s `engine` names.
fn reference_engine() -> HashSet<String> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../reference/3.3.5a-globals.tsv"
    );
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
        panic!("reading {path}: {e} — regenerate with scripts/gen-reference-wotlk-globals.py")
    });
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let mut cols = l.split('\t');
            let name = cols.next()?;
            (cols.nth(1)? == "engine").then(|| name.to_string())
        })
        .collect()
}

/// A listed verb the VM now exposes has been built: its name leaves the list and #399.
#[test]
fn no_listed_verb_is_built() {
    let ours = engine_globals();
    let built: Vec<&str> = ADDON_ONLY_UNBUILT
        .iter()
        .copied()
        .filter(|n| ours.contains(*n))
        .collect();
    assert!(
        built.is_empty(),
        "built, but still listed as unbuilt: {}\n\n\
         Remove each from `ADDON_ONLY_UNBUILT` in this file and tick it off #399.",
        built.join(" ")
    );
}

/// Every entry is an engine global of the 3.3.5a client, listed once, in byte order.
#[test]
fn the_list_names_reference_engine_globals_in_order() {
    let engine = reference_engine();
    let stray: Vec<&str> = ADDON_ONLY_UNBUILT
        .iter()
        .copied()
        .filter(|n| !engine.contains(*n))
        .collect();
    assert!(
        stray.is_empty(),
        "not an engine global in reference/3.3.5a-globals.tsv: {stray:?}"
    );
    let unordered: Vec<[&str; 2]> = ADDON_ONLY_UNBUILT
        .windows(2)
        .filter(|w| w[0] >= w[1])
        .map(|w| [w[0], w[1]])
        .collect();
    assert!(
        unordered.is_empty(),
        "out of byte order or repeated: {unordered:?}"
    );
}

/// A deviated verb stays unbuilt, is a 3.3.5a engine global, and has its row in
/// `docs/deviations/verbs.md`; the two lists share no name.
#[test]
fn the_deviated_verbs_are_written_down_and_unbuilt() {
    let doc = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/deviations/verbs.md"
    ))
    .expect("docs/deviations/verbs.md");
    let rows: HashSet<&str> = doc
        .lines()
        .filter_map(|l| l.strip_prefix("| `"))
        .filter_map(|l| l.split('`').next())
        .collect();
    let engine = reference_engine();
    let ours = engine_globals();
    let mut wrong: Vec<String> = Vec::new();
    for name in ADDON_ONLY_DEVIATED {
        if !rows.contains(name) {
            wrong.push(format!("{name}: no row in docs/deviations/verbs.md"));
        }
        if !engine.contains(*name) {
            wrong.push(format!("{name}: not an engine global of 3.3.5a"));
        }
        if ours.contains(*name) {
            wrong.push(format!("{name}: built, so not a deviation any more"));
        }
        if ADDON_ONLY_UNBUILT.contains(name) {
            wrong.push(format!("{name}: also listed as unbuilt"));
        }
    }
    wrong.extend(
        ADDON_ONLY_DEVIATED
            .windows(2)
            .filter(|w| w[0] >= w[1])
            .map(|w| format!("out of byte order or repeated: {} {}", w[0], w[1])),
    );
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn macro_and_cursor_addon_only_verbs() {
    use crate::script::live::TestView;
    use crate::script::{MacroState, MacroView, UiScript, UnitGuids};

    let mut s = UiScript::new().unwrap();
    s.set_macros(MacroState {
        account: vec![MacroView {
            name: "One".into(),
            texture: Some("Interface\\Icons\\INV_Misc_QuestionMark".into()),
            body: "/say hi".into(),
        }],
        character: Vec::new(),
    });
    s.set_unit_guids(&UnitGuids {
        player: 1,
        target: 0x99,
        ..Default::default()
    });

    // CursorHasMacro (0x515180)
    assert_eq!(s.arity("CursorHasMacro()").unwrap(), 1);
    assert!(s.eval::<bool>("return CursorHasMacro() == nil").unwrap());
    s.run("PickupMacro(1)").unwrap();
    assert!(s.eval::<bool>("return CursorHasMacro() == 1").unwrap());
    s.run("ClearCursor()").unwrap();
    assert!(s.eval::<bool>("return CursorHasMacro() == nil").unwrap());

    // GetMacroBody (0x566f40)
    assert_eq!(s.arity("GetMacroBody(1)").unwrap(), 1);
    assert_eq!(
        s.eval::<String>("return GetMacroBody(1)").unwrap(),
        "/say hi"
    );
    assert_eq!(
        s.eval::<String>("return GetMacroBody('one')").unwrap(),
        "/say hi"
    );
    assert_eq!(s.arity("GetMacroBody(99)").unwrap(), 0);

    // GetMacroSpell / SetMacroSpell / GetMacroItem / SetMacroItem
    let mut view = TestView::default();
    view.macro_spell_resolves
        .insert("Fireball".into(), ("Fireball".into(), "Rank 2".into()));
    view.macro_item_resolves.insert(
        "Hearthstone".into(),
        (
            "Hearthstone".into(),
            "|cffffffff|Hitem:6948:0:0:0:0:0:0:0:80|h[Hearthstone]|h|r".into(),
        ),
    );
    s.with_live(&mut view, |s| {
        assert_eq!(s.arity("GetMacroSpell(99)").unwrap(), 0);
        assert_eq!(s.arity("GetMacroSpell(1)").unwrap(), 2);
        assert!(s
            .eval::<bool>("local a, b = GetMacroSpell(1) return a == nil and b == nil")
            .unwrap());
        assert_eq!(s.arity("GetMacroItem(1)").unwrap(), 0);
        assert!(s
            .eval::<String>("return tostring(select(2, pcall(SetMacroSpell, 1)))")
            .unwrap()
            .contains("Usage: SetMacroSpell(macro, spell [,target])"));
        assert!(s
            .eval::<String>("return tostring(select(2, pcall(SetMacroItem, 1)))")
            .unwrap()
            .contains("Usage: SetMacroItem(macro, item [,target])"));
        assert_eq!(s.arity("SetMacroSpell(99, 'Fireball')").unwrap(), 0);
        assert_eq!(s.arity("SetMacroItem(99, 'Hearthstone')").unwrap(), 0);

        assert!(s
            .eval::<bool>("return SetMacroSpell(1, 'Fireball', 'target') == 1")
            .unwrap());
        assert_eq!(
            s.eval::<String>("local a, b = GetMacroSpell(1) return a .. '|' .. b")
                .unwrap(),
            "Fireball|Rank 2"
        );
        assert!(s
            .eval::<bool>("return SetMacroSpell(1, 'Unknown') == nil")
            .unwrap());
        assert!(s
            .eval::<bool>("local a, b = GetMacroSpell(1) return a == nil and b == nil")
            .unwrap());

        assert!(s
            .eval::<bool>("return SetMacroItem('One', 'Hearthstone', 'target') == 1")
            .unwrap());
        assert_eq!(
            s.eval::<String>("local n, l = GetMacroItem(1) return n .. '|' .. l")
                .unwrap(),
            "Hearthstone||cffffffff|Hitem:6948:0:0:0:0:0:0:0:80|h[Hearthstone]|h|r"
        );
        assert!(s
            .eval::<bool>("return SetMacroItem(1, 'Missing') == nil")
            .unwrap());
        assert_eq!(s.arity("GetMacroItem(1)").unwrap(), 0);
    });
    assert_eq!(
        view.macro_spell_sets,
        vec![(1, "Fireball".into(), 0x99), (1, "Unknown".into(), 0),]
    );
    assert_eq!(
        view.macro_item_sets,
        vec![(1, "Hearthstone".into(), 0x99), (1, "Missing".into(), 0),]
    );

    // GetRunningMacro (0x564c10) & GetRunningMacroButton (0x564c70)
    assert!(s
        .eval::<bool>("return GetRunningMacro() == nil and GetRunningMacroButton() == nil")
        .unwrap());
    s.run(
        r#"
        SEEN = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("EXECUTE_CHAT_LINE")
        f:SetScript("OnEvent", function(_, _, line)
            SEEN[#SEEN + 1] = line .. ":" .. tostring(GetRunningMacro()) .. ":" .. tostring(GetRunningMacroButton())
            if line == "/say hi" then
                RunMacroText("/say nested", "RightButton")
                SEEN[#SEEN + 1] = "after:" .. tostring(GetRunningMacro()) .. ":" .. tostring(GetRunningMacroButton())
            end
        end)
        RunMacro(1, "LeftButton")
        "#,
    )
    .unwrap();
    assert_eq!(
        s.eval::<String>("return table.concat(SEEN, ',')").unwrap(),
        "/say hi:1:LeftButton,/say nested:nil:RightButton,after:1:LeftButton"
    );
    assert!(s
        .eval::<bool>("return GetRunningMacro() == nil and GetRunningMacroButton() == nil")
        .unwrap());

    // A `CLICK` binding's button stands in the same cell for its click alone (`0x5633e9`,
    // `0x563410`), while no macro runs.
    s.run(
        r#"
        local b = CreateFrame("Button", "ClickProbe")
        b:RegisterForClicks("AnyUp")
        b:SetScript("OnClick", function()
            CLICKED = tostring(GetRunningMacro()) .. ":" .. tostring(GetRunningMacroButton())
        end)
        "#,
    )
    .unwrap();
    assert!(s
        .execute_binding("CLICK ClickProbe:RightButton", false)
        .unwrap());
    assert_eq!(
        s.eval::<String>("return CLICKED").unwrap(),
        "nil:RightButton"
    );
    assert!(s
        .eval::<bool>("return GetRunningMacroButton() == nil")
        .unwrap());
}

#[test]
fn unit_movement_quest_channel_and_client_addon_only_verbs() {
    use crate::script::live::TestView;
    use crate::script::{
        BindingInput, ChannelCommand, HeldInput, MapRecordView, QuestPoiView, QuestState,
        ScriptCall, UiScript, UnitGuids, VerbSend,
    };

    let mut s = UiScript::new().unwrap();
    s.set_unit_guids(&UnitGuids {
        player: 10,
        target: 20,
        ..Default::default()
    });

    // GetUnitSpeed (0x613290) & GetUnitPitch (0x613330)
    assert!(s
        .eval::<String>("return tostring(select(2, pcall(GetUnitSpeed)))")
        .unwrap()
        .contains(r#"Usage: GetUnitSpeed("unit")"#));
    assert!(s
        .eval::<String>("return tostring(select(2, pcall(GetUnitPitch)))")
        .unwrap()
        .contains(r#"Usage: GetUnitPitch("unit")"#));
    let mut view = TestView::default();
    view.unit_speeds.insert(10, 7.0);
    view.unit_pitches.insert(10, 0.5);
    s.with_live(&mut view, |s| {
        assert_eq!(s.eval::<f64>("return GetUnitSpeed('player')").unwrap(), 7.0);
        assert_eq!(s.eval::<f64>("return GetUnitSpeed('target')").unwrap(), 0.0);
        assert_eq!(s.eval::<f64>("return GetUnitPitch('player')").unwrap(), 0.5);
        assert_eq!(s.eval::<f64>("return GetUnitPitch('target')").unwrap(), 0.0);
    });

    // MoveAndSteerStart (0x5fc780) & MoveAndSteerStop (0x5fc830)
    s.run("MoveAndSteerStart() MoveAndSteerStop()").unwrap();
    assert!(
        s.take_calls_where(|c| matches!(c, ScriptCall::Binding(_)).then_some(()))
            .is_empty(),
        "gated outside a binding"
    );
    s.run_binding("MoveAndSteerStart() MoveAndSteerStop()")
        .unwrap();
    let inputs = s.take_calls_where(|c| match c {
        ScriptCall::Binding(b) => Some(*b),
        _ => None,
    });
    assert_eq!(
        inputs,
        vec![
            BindingInput::Start(HeldInput::CameraOrSelectOrMove),
            BindingInput::Start(HeldInput::TurnOrAction),
            BindingInput::Stop(HeldInput::CameraOrSelectOrMove, false),
            BindingInput::Stop(HeldInput::TurnOrAction, false),
        ]
    );

    // QuestIsDaily (0x58c4d0), QuestIsWeekly (0x58c510), QuestPOIGetQuestIDByIndex (0x5dfa80)
    assert!(s
        .eval::<bool>("return QuestIsDaily() == nil and QuestIsWeekly() == nil")
        .unwrap());
    s.set_quest(Some(QuestState {
        is_daily: true,
        is_weekly: false,
        ..Default::default()
    }));
    assert!(s
        .eval::<bool>("return QuestIsDaily() == 1 and QuestIsWeekly() == nil")
        .unwrap());
    s.set_quest(Some(QuestState {
        is_daily: false,
        is_weekly: true,
        ..Default::default()
    }));
    assert!(s
        .eval::<bool>("return QuestIsDaily() == nil and QuestIsWeekly() == 1")
        .unwrap());
    assert!(s
        .eval::<String>("return tostring(select(2, pcall(QuestPOIGetQuestIDByIndex)))")
        .unwrap()
        .contains("Usage: QuestPOIGetQuestIDByIndex(index)"));
    s.seed_quest_log(crate::script::QuestLogState {
        entries: vec![
            crate::script::QuestLogEntryView {
                quest_id: 1001,
                title: "First".into(),
                ..Default::default()
            },
            crate::script::QuestLogEntryView {
                quest_id: 1002,
                title: "Second".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    s.apply_quest_pois(vec![
        QuestPoiView {
            quest_id: 1001,
            regions: Vec::new(),
        },
        QuestPoiView {
            quest_id: 1002,
            regions: Vec::new(),
        },
    ]);
    assert_eq!(
        s.eval::<i64>("return QuestPOIGetQuestIDByIndex(1)")
            .unwrap(),
        1001
    );
    assert_eq!(
        s.eval::<i64>("return QuestPOIGetQuestIDByIndex(2)")
            .unwrap(),
        1002
    );
    assert_eq!(s.arity("QuestPOIGetQuestIDByIndex(0)").unwrap(), 0);
    // A slot never filled is zero in the reference's array, which answers it (`0x5dfacc`).
    assert_eq!(
        s.eval::<i64>("return QuestPOIGetQuestIDByIndex(3)")
            .unwrap(),
        0
    );
    assert_eq!(s.arity("QuestPOIGetQuestIDByIndex(25)").unwrap(), 1);
    assert_eq!(s.arity("QuestPOIGetQuestIDByIndex(26)").unwrap(), 0);

    // SetChannelWatch (0x4ffc30) & ClearChannelWatch (0x4ffc50)
    assert!(s
        .eval::<String>("return tostring(select(2, pcall(SetChannelWatch)))")
        .unwrap()
        .contains(r#"Usage: SetChannelWatch("channel")"#));
    s.run("SetChannelWatch('General') ClearChannelWatch()")
        .unwrap();
    assert_eq!(
        s.take_channel_commands(),
        vec![
            ChannelCommand::Watch {
                name: "General".into()
            },
            ChannelCommand::ClearWatch,
        ]
    );

    // ChangePlayerDifficulty (0x52e420) & CanChangePlayerDifficulty (0x52d000)
    assert!(s
        .eval::<String>("return tostring(select(2, pcall(ChangePlayerDifficulty)))")
        .unwrap()
        .contains(r#"Usage: SetPlayerDifficulty("difficulty")"#));
    s.set_party(crate::script::PartyState {
        leader_guid: 10,
        own_guid: 10,
        raid: vec![crate::script::RaidMemberInfo::default()],
        ..Default::default()
    });
    let mut raid_view = TestView::default();
    raid_view.instance.current_map = Some(MapRecordView {
        instance_type: 2,
        name: "Icecrown Citadel".into(),
        dynamic_difficulty: true,
    });
    s.with_live(&mut raid_view, |s| {
        assert!(s
            .eval::<bool>(
                "local can, ready = CanChangePlayerDifficulty() return can == true and ready == true"
            )
            .unwrap());
        s.run("ChangePlayerDifficulty(1) ChangePlayerDifficulty(0) ChangePlayerDifficulty(2)")
            .unwrap();
    });
    assert_eq!(
        s.take_calls_where(|c| match c {
            ScriptCall::ChangePlayerDifficulty(d) => Some(*d),
            _ => None,
        }),
        vec![1, 0]
    );
    raid_view.instance.difficulty_cooldown_secs = Some(45);
    s.with_live(&mut raid_view, |s| {
        assert!(s
            .eval::<bool>(
                "local can, ready = CanChangePlayerDifficulty() return can == true and ready == false"
            )
            .unwrap());
    });

    // GetAllowLowLevelRaid (0x51d5a0) & SetAllowLowLevelRaid (0x51d600)
    assert!(s
        .eval::<bool>("return GetAllowLowLevelRaid() == nil")
        .unwrap());
    s.set_fixture_player_flags(0x10000);
    assert!(s
        .eval::<bool>("return GetAllowLowLevelRaid() == 1")
        .unwrap());
    s.run("SetAllowLowLevelRaid() SetAllowLowLevelRaid(false) SetAllowLowLevelRaid('0')")
        .unwrap();
    assert_eq!(
        s.take_calls_where(|c| match c {
            ScriptCall::Send(VerbSend::AllowLowLevelRaid(b)) => Some(*b),
            _ => None,
        }),
        vec![true, false, false]
    );

    // OpenTrainer (0x595040 -> 0x6d1f20 -> 0x5940e0(0)): closes an open trainer inside the call
    // before sending `CMSG_TRAINER_LIST`.
    s.run(
        r#"
        TRAINER_CLOSED_COUNT = 0
        local f = CreateFrame("Frame")
        f:RegisterEvent("TRAINER_CLOSED")
        f:SetScript("OnEvent", function() TRAINER_CLOSED_COUNT = TRAINER_CLOSED_COUNT + 1 end)
        "#,
    )
    .unwrap();
    let mut trainer_view = TestView {
        player: Some(10),
        trainer_is_open: Some(true),
        ..Default::default()
    };
    s.with_live(&mut trainer_view, |s| {
        assert_eq!(s.arity("OpenTrainer()").unwrap(), 0);
    });
    assert_eq!(trainer_view.trainer_self_opens, 1);
    assert_eq!(trainer_view.trainer_zeroes, 1);
    assert_eq!(s.eval::<i64>("return TRAINER_CLOSED_COUNT").unwrap(), 1);

    // GetMaxArenaCurrency (0x5d6ff0)
    assert_eq!(s.arity("GetMaxArenaCurrency()").unwrap(), 1);
    assert_eq!(
        s.eval::<f64>("return GetMaxArenaCurrency()").unwrap(),
        10000.0
    );

    // UploadSettings (0x511f90), DownloadSettings (0x511fa0), ReportBug (0x510930), ReportSuggestion (0x510980)
    s.run("UploadSettings() DownloadSettings() ReportBug('') ReportBug('bad') ReportSuggestion('idea')")
        .unwrap();
    let misc = s.take_calls_where(|c| match c {
        ScriptCall::UploadSettings
        | ScriptCall::DownloadSettings
        | ScriptCall::ReportBug { .. } => Some(c.clone()),
        _ => None,
    });
    assert_eq!(
        misc,
        vec![
            ScriptCall::UploadSettings,
            ScriptCall::DownloadSettings,
            ScriptCall::ReportBug {
                suggestion: 0,
                description: "bad".into(),
                report: Default::default(),
            },
            ScriptCall::ReportBug {
                suggestion: 1,
                description: "idea".into(),
                report: Default::default(),
            },
        ]
    );
    assert!(s
        .eval::<String>("return tostring(select(2, pcall(ReportBug)))")
        .unwrap()
        .contains(r#"Usage: ReportBug("description")"#));
    assert!(s
        .eval::<String>("return tostring(select(2, pcall(ReportSuggestion)))")
        .unwrap()
        .contains(r#"Usage: ReportSuggestion("description")"#));

    // GetNumDeclensionSets (0x511dd0) & DeclineName (0x511e80)
    assert!(s
        .eval::<String>("return tostring(select(2, pcall(GetNumDeclensionSets)))")
        .unwrap()
        .contains(r#"Usage: GetNumDeclensionSets("name", gender)"#));
    assert!(s
        .eval::<String>("return tostring(select(2, pcall(DeclineName, 'Bob', 2)))")
        .unwrap()
        .contains(r#"Usage: DeclineName("name", gender, declensionSet)"#));
    assert_eq!(
        s.eval::<f64>("return GetNumDeclensionSets('Bob', 2)")
            .unwrap(),
        0.0
    );
    assert_eq!(s.arity("DeclineName('Bob', 2, 1)").unwrap(), 5);
    assert!(s
        .eval::<bool>(
            "local a,b,c,d,e = DeclineName('Bob', 2, 1) return a==nil and b==nil and c==nil and d==nil and e==nil"
        )
        .unwrap());
}
