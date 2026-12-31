use super::*;
use crate::script::{ScriptCall, UiScript};

/// The dungeon finder sends among `calls`.
fn lfg(calls: Vec<ScriptCall>) -> Vec<LfgRequest> {
    calls
        .into_iter()
        .filter_map(|c| match c {
            ScriptCall::Lfg(r) => Some(r),
            _ => None,
        })
        .collect()
}

/// The dungeon finder sends `src` makes, each inside its call.
fn sends(s: &mut UiScript, src: &str) -> Vec<LfgRequest> {
    lfg(s.run_recording(src))
}

const CLASSIC: i32 = 1;
const WRATH_NORMAL: i32 = 4;
const WRATH_HEROIC: i32 = 5;
const WARRIOR: u32 = 1;
const MAGE: u32 = 8;

fn dungeon(id: i32, name: &str, type_id: i32, group_id: i32, levels: (i32, i32)) -> LfgDungeonView {
    LfgDungeonView {
        id,
        name: name.into(),
        min_level: levels.0,
        max_level: levels.1,
        target_level: levels.1,
        target_level_min: levels.0,
        target_level_max: levels.1,
        map_id: 600 + id,
        difficulty: i32::from(type_id == 5),
        flags: 0x3,
        type_id,
        texture: name.to_uppercase(),
        expansion_level: if group_id == CLASSIC { 0 } else { 2 },
        group_id,
        ..Default::default()
    }
}

fn random(id: i32, name: &str, expansion: i32, levels: (i32, i32)) -> LfgDungeonView {
    LfgDungeonView {
        id,
        name: name.into(),
        min_level: levels.0,
        max_level: levels.1,
        target_level_min: levels.0,
        target_level_max: levels.1,
        flags: 0x3,
        type_id: 6,
        expansion_level: expansion,
        group_id: if expansion == 0 {
            CLASSIC
        } else {
            WRATH_NORMAL
        },
        ..Default::default()
    }
}

fn group(id: i32, name: &str, order_index: i32, type_id: i32) -> LfgGroupView {
    LfgGroupView {
        id,
        name: name.into(),
        order_index,
        parent_group_id: 0,
        type_id,
    }
}

/// Two classic dungeons, a Wrath dungeon and its heroic, two random rows, and a raid.
fn catalog() -> LfgCatalogView {
    LfgCatalogView {
        dungeons: vec![
            dungeon(6, "Deadmines", 1, CLASSIC, (15, 25)),
            dungeon(1, "Wailing Caverns", 1, CLASSIC, (15, 25)),
            dungeon(202, "Utgarde Keep", 1, WRATH_NORMAL, (69, 80)),
            dungeon(242, "Utgarde Keep", 5, WRATH_HEROIC, (80, 80)),
            random(258, "Random Classic Dungeon", 0, (15, 60)),
            random(261, "Random Lich King Dungeon", 2, (69, 80)),
            LfgDungeonView {
                flags: 0,
                ..dungeon(159, "Naxxramas", 2, 9, (80, 80))
            },
        ],
        groups: vec![
            group(WRATH_HEROIC, "Wrath of the Lich King Heroic", 1, 5),
            group(WRATH_NORMAL, "Wrath of the Lich King Normal", 2, 1),
            group(CLASSIC, "Classic Dungeons", 5, 1),
            group(9, "Wrath of the Lich King Raid (25)", 17, 2),
        ],
        expansions: Vec::new(),
        map_difficulties: vec![MapDifficultyView {
            map_id: 802,
            difficulty: 0,
            max_players: 5,
            difficulty_string: "DUNGEON_DIFFICULTY_5PLAYER".into(),
        }],
        encounters: vec![
            EncounterView {
                map_id: 802,
                difficulty: 0,
                bit: 0,
                name: "Prince Keleseth".into(),
                icon: None,
            },
            EncounterView {
                map_id: 802,
                difficulty: 0,
                bit: 1,
                name: "Ingvar".into(),
                icon: None,
            },
        ],
    }
}

/// A script with the three CVars registered, the catalog pushed, the game initialized and an
/// event log.
fn script(class: u32) -> UiScript {
    let mut s = UiScript::new().unwrap();
    s.register_cvars([
        ("lfgSelectedRoles", "0"),
        ("lfdCollapsedHeaders", ""),
        ("lfdSelectedDungeons", ""),
    ]);
    s.set_account_expansion(2);
    s.set_lfg_catalog(catalog());
    s.lfg_initialize_game();
    s.set_lfg_class(class);
    s.run(
        r#"
        LOG = {}
        local f = CreateFrame("Frame")
        for _, e in ipairs({"LFG_UPDATE", "LFG_ROLE_UPDATE", "LFG_PROPOSAL_UPDATE",
            "LFG_PROPOSAL_SHOW", "LFG_PROPOSAL_FAILED", "LFG_PROPOSAL_SUCCEEDED",
            "LFG_LOCK_INFO_RECEIVED", "LFG_UPDATE_RANDOM_INFO", "LFG_ROLE_CHECK_SHOW",
            "LFG_ROLE_CHECK_HIDE", "LFG_ROLE_CHECK_UPDATE", "LFG_ROLE_CHECK_ROLE_CHOSEN",
            "LFG_QUEUE_STATUS_UPDATE", "UPDATE_LFG_LIST"}) do
            f:RegisterEvent(e)
        end
        f:SetScript("OnEvent", function(self, event, a)
            LOG[#LOG + 1] = event .. (a ~= nil and ("=" .. tostring(a)) or "")
        end)
        "#,
    )
    .unwrap();
    s
}

/// The events fired since the last read.
fn log(s: &mut UiScript) -> Vec<String> {
    let v: Vec<String> = s
        .eval::<mlua::Table>("return LOG")
        .unwrap()
        .sequence_values()
        .map(Result::unwrap)
        .collect();
    s.run("LOG = {}").unwrap();
    v
}

fn list(s: &UiScript, chunk: &str) -> Vec<i32> {
    s.eval::<mlua::Table>(chunk)
        .unwrap()
        .sequence_values()
        .map(Result::unwrap)
        .collect()
}

fn slot(id: u32, ty: u32) -> u32 {
    id | ty << 24
}

fn queued() -> LfgUpdateView {
    LfgUpdateView {
        update_type: 5,
        joined: true,
        lfg_joined: true,
        queued: true,
        slots: vec![slot(261, 6)],
        ..Default::default()
    }
}

/// Headers sort by their group order and lead their children, which sort by order index, mean
/// level and name; random and unlisted rows stay out, but every typed header is in, the raid's
/// childless one too, which the stock list drops itself (`0x558350`, `0x5536a0`).
#[test]
fn the_choice_order_heads_each_group_with_its_header() {
    let s = script(WARRIOR);
    assert_eq!(
        list(&s, "return GetLFDChoiceOrder()"),
        [-WRATH_HEROIC, 242, -WRATH_NORMAL, 202, -CLASSIC, 6, 1, -9]
    );
    let raids = list(&s, "return GetLFRChoiceOrder()");
    assert!(raids.contains(&159) && raids.contains(&-9));
}

/// A dungeon's info carries its negated group, the map's player cap and the seasonal flag; a
/// header's its name and type; a passed table is cleared and returned.
#[test]
fn the_choice_info_fills_dungeons_and_headers() {
    let s = script(WARRIOR);
    let (name, group, size, seasonal, header): (String, i32, i32, bool, String) = s
        .eval("local t = GetLFDChoiceInfo() local d = t[202] return d[1], d[9], d[12], d[14], t[-4][1]")
        .unwrap();
    assert_eq!(
        (name.as_str(), group, size, seasonal),
        ("Utgarde Keep", -WRATH_NORMAL, 5, false)
    );
    assert_eq!(header, "Wrath of the Lich King Normal");
    let reused: bool = s
        .eval(
            "local t = {stale = 1} local r = GetLFDChoiceInfo(t) return r == t and t.stale == nil",
        )
        .unwrap();
    assert!(reused);
}

/// The roles a class cannot take are dropped (`0x553d60`), and the change fires.
#[test]
fn roles_keep_only_the_classes_own() {
    let mut s = script(MAGE);
    s.run("SetLFGRoles(true, true, true, true)").unwrap();
    let roles: (bool, bool, bool, bool) = s.eval("return GetLFGRoles()").unwrap();
    assert_eq!(
        roles,
        (true, false, false, true),
        "a mage leads and deals damage"
    );
    assert_eq!(log(&mut s), ["LFG_ROLE_UPDATE"]);
    let avail: (bool, bool, bool) = s.eval("return GetAvailableRoles()").unwrap();
    assert_eq!(avail, (false, false, true));
}

/// Selections and collapses persist as bit-array CVars, a dungeon reading its group's bit.
#[test]
fn the_selection_and_collapse_states_live_in_their_cvars() {
    let s = script(WARRIOR);
    s.run("SetLFGDungeonEnabled(6) SetLFGDungeonEnabled(1, false) SetLFGHeaderCollapsed(-1, true)")
        .unwrap();
    let (six, one, header_closed, child_closed): (bool, Option<bool>, bool, bool) = s
        .eval(
            "local e = GetLFDChoiceEnabledState() local c = GetLFDChoiceCollapseState() \
             return e[6], e[1], c[-1], c[6]",
        )
        .unwrap();
    assert!(six && one.is_none());
    assert!(header_closed && child_closed);
    assert!(s.cvar("lfdSelectedDungeons").is_some_and(|v| !v.is_empty()));
    // `_ftol2` (`0x556b02`) gives -2147483648 past 32 bits and for NaN, which the 32-bit `neg`
    // (`0x556b20`) keeps: no group, nothing changes. -1.9 truncates to the header -1.
    let collapsed = s.cvar("lfdCollapsedHeaders");
    for n in ["0/0", "1/0", "-1/0", "-2147483648", "-4294967297"] {
        s.run(&format!("SetLFGHeaderCollapsed({n}, false)"))
            .unwrap_or_else(|e| panic!("{n}: {e}"));
        assert_eq!(s.cvar("lfdCollapsedHeaders"), collapsed, "{n}");
    }
    s.run("SetLFGHeaderCollapsed(-1.9, false)").unwrap();
    let reopened: Option<bool> = s.eval("return GetLFDChoiceCollapseState()[-1]").unwrap();
    assert_ne!(reopened, Some(true));
}

/// No dungeon or no role refuses with a line; a valid selection sends the join once.
#[test]
fn join_refuses_an_empty_selection_and_sends_a_valid_one() {
    let mut s = script(WARRIOR);
    assert!(sends(&mut s, "JoinLFG()").is_empty());
    assert_eq!(s.take_shown(), ["ERR_LFG_NO_SLOTS_SELECTED"]);
    assert!(sends(&mut s, "SetLFGDungeon(261) JoinLFG()").is_empty());
    assert_eq!(s.take_shown(), ["ERR_LFG_NO_ROLES_SELECTED"]);
    assert_eq!(
        sends(
            &mut s,
            "SetLFGRoles(false, true, false, false) JoinLFG() JoinLFG()"
        ),
        [LfgRequest::Join {
            roles: 0x2,
            no_partial_clear: false,
            achievements: false,
            slots: vec![slot(261, 6)],
            needs: [0; 3],
            comment: String::new(),
        }],
        "joined and unchanged, the second call sends nothing"
    );
}

/// A dungeon joins a dungeon list, a raid starts a raid list (`0x559b70`).
#[test]
fn set_dungeon_keeps_one_kind_of_list() {
    let s = script(WARRIOR);
    s.run("SetLFGDungeon(6) SetLFGDungeon(242)").unwrap();
    assert_eq!(
        s.eval::<i32>("return select(5, GetLFGInfoLocal())")
            .unwrap(),
        2
    );
    s.run("SetLFGDungeon(159)").unwrap();
    assert_eq!(
        s.eval::<i32>("return select(5, GetLFGInfoLocal())")
            .unwrap(),
        1
    );
}

/// The lock info lists random rewards and locks; the best random skips a locked one.
#[test]
fn player_info_builds_the_random_list_and_its_rewards() {
    let mut s = script(WARRIOR);
    s.lfg_player_info(
        vec![LfgDungeonRewardView {
            slot: slot(261, 6),
            done: true,
            base_money: 100,
            base_xp: 200,
            items: vec![LfgRewardItemView {
                item: 29434,
                display: 7,
                count: 2,
            }],
            ..Default::default()
        }],
        vec![(slot(258, 6), 1), (slot(202, 1), 2)],
    );
    assert_eq!(
        log(&mut s),
        ["LFG_LOCK_INFO_RECEIVED", "LFG_UPDATE_RANDOM_INFO"]
    );
    let (n, best, id): (i32, i32, i32) = s
        .eval("return GetNumRandomDungeons(), GetRandomDungeonBestChoice(), GetLFGRandomDungeonInfo(2)")
        .unwrap();
    assert_eq!((n, best, id), (2, 261, 261));
    let (done, money, items): (bool, i32, i32) = s
        .eval("local d, m, _, _, _, n = GetLFGDungeonRewards(261) return d, m, n")
        .unwrap();
    assert_eq!((done, money, items), (true, 100, 1));
    let (name, count): (String, i32) = s
        .eval("local n, _, c = GetLFGDungeonRewardInfo(261, 1) return n, c")
        .unwrap();
    assert_eq!(
        (name.as_str(), count),
        ("", 2),
        "the name waits for the template"
    );
    assert_eq!(s.take_item_stat_asks(), [29434]);
    // Each read of the uncached reward left its own callback (`0x557c8d`, no once flag); the record's answer runs both (`0x552950`).
    s.eval::<()>("GetLFGDungeonRewardInfo(261, 1)").unwrap();
    s.set_item_template(
        29434,
        crate::script::ItemTemplateView {
            name: "Badge of Justice".into(),
            ..Default::default()
        },
    );
    assert_eq!(
        log(&mut s),
        ["LFG_UPDATE_RANDOM_INFO", "LFG_UPDATE_RANDOM_INFO"]
    );
    let (lock, reason): (i32, i32) = s
        .eval(
            "local t = GetLFDChoiceLockedState() return t[202], select(2, GetLFDLockInfo(202, 1))",
        )
        .unwrap();
    assert_eq!((lock, reason), (2, 2));
    assert!(!s.eval::<bool>("return IsLFGDungeonJoinable(258)").unwrap());
}

/// A fresh join shows its line and chime; an unchanged repeat shows nothing; a leave by update
/// type 7 shows the left line.
#[test]
fn player_updates_announce_joins_and_leaves() {
    let mut s = script(WARRIOR);
    let lines = s.lfg_update_player(queued(), false);
    assert_eq!(
        lines,
        [LfgLine::Sound(0x210e), LfgLine::Key("ERR_LFG_JOINED_QUEUE")]
    );
    assert_eq!(log(&mut s), ["LFG_UPDATE=false"]);
    let (grouped, j, q, n): (bool, bool, bool, i32) = s
        .eval("local p, j, q, _, _, _, n = GetLFGInfoServer() return p, j, q, n")
        .unwrap();
    assert_eq!((grouped, j, q, n), (false, true, true, 1));
    assert!(s.lfg_update_player(queued(), false).is_empty());
    assert!(log(&mut s).is_empty(), "an unchanged update fires nothing");
    let lines = s.lfg_update_player(
        LfgUpdateView {
            update_type: 7,
            ..Default::default()
        },
        false,
    );
    assert_eq!(
        lines,
        [LfgLine::Sound(0x43bd), LfgLine::Key("ERR_LFG_LEFT_QUEUE")]
    );
}

/// The waits come back in the stock order: average, tank, healer, damage, mine.
#[test]
fn queue_stats_answer_while_queued() {
    let mut s = script(WARRIOR);
    s.lfg_update_player(queued(), false);
    s.set_now(100.0);
    s.lfg_queue_status(LfgQueueStatusView {
        dungeon: 261,
        my_wait: 10,
        average_wait: 20,
        tank_wait: 30,
        healer_wait: 40,
        damage_wait: 50,
        tanks_needed: 1,
        healers_needed: 1,
        damage_needed: 3,
        queued_secs: 30,
    });
    let v: (bool, i32, i32, String, i32, i32, i32, i32, i32, f64) = s
        .eval(
            "local h, _, t, _, _, ty, name, avg, tw, hw, dw, mw, at = GetLFGQueueStats() \
             return h, t, ty, name, avg, tw, hw, dw, mw, at",
        )
        .unwrap();
    assert_eq!(
        v,
        (
            true,
            1,
            6,
            "Random Lich King Dungeon".into(),
            20,
            30,
            40,
            50,
            10,
            70.0
        )
    );
}

/// A new proposal shows once; our accept marks our row and sends; a party decline fails it.
#[test]
fn a_proposal_shows_once_and_answers() {
    let mut s = script(WARRIOR);
    let proposal = LfgProposalView {
        slot: slot(202, 1),
        state: 0,
        id: 7,
        completed_mask: 0b1,
        silent: false,
        members: vec![
            LfgProposalMemberView {
                roles: 0x2,
                is_local: true,
                ..Default::default()
            },
            LfgProposalMemberView {
                roles: 0x8,
                ..Default::default()
            },
        ],
    };
    assert!(s.lfg_proposal(proposal.clone()).is_empty());
    assert_eq!(log(&mut s), ["LFG_PROPOSAL_UPDATE", "LFG_PROPOSAL_SHOW"]);
    s.lfg_proposal(proposal.clone());
    assert_eq!(
        log(&mut s),
        ["LFG_PROPOSAL_UPDATE"],
        "the same id shows no second time"
    );
    let (exists, id, name, role, total, done): (bool, i32, String, String, i32, i32) = s
        .eval("local e, _, id, n, _, r, _, t, d = GetLFGProposal() return e, id, n, r, t, d")
        .unwrap();
    assert_eq!(
        (exists, id, name.as_str(), role.as_str(), total, done),
        (true, 202, "Utgarde Keep", "TANK", 2, 1)
    );
    let boss: (String, bool) = s
        .eval("local n, _, k = GetLFGProposalEncounter(1) return n, k")
        .unwrap();
    assert_eq!(boss, ("Prince Keleseth".into(), true));
    assert_eq!(
        sends(&mut s, "AcceptProposal()"),
        [LfgRequest::ProposalResult {
            id: 7,
            accept: true
        }]
    );
    let answered: (bool, bool) = s
        .eval("local _, _, _, r, a = GetLFGProposalMember(1) return r, a")
        .unwrap();
    assert_eq!(answered, (true, true));
    log(&mut s);
    let mut declined = proposal;
    declined.members[1].answered = true;
    declined.members[1].same_group = true;
    let lines = s.lfg_proposal(declined);
    assert_eq!(
        lines,
        [
            LfgLine::Sound(0x43bd),
            LfgLine::Key("ERR_LFG_PROPOSAL_DECLINED_PARTY")
        ]
    );
    assert_eq!(log(&mut s), ["LFG_PROPOSAL_UPDATE", "LFG_PROPOSAL_FAILED"]);
    assert!(s
        .eval::<Option<bool>>("return GetLFGProposal()")
        .unwrap()
        .is_none());
}

/// A role check in progress shows for us until we confirm; an abort hides it with a line.
#[test]
fn a_role_check_shows_until_confirmed() {
    let mut s = script(WARRIOR);
    let me = 1;
    let check = |state, confirmed| LfgRoleCheckView {
        state,
        beginning: false,
        slots: vec![slot(261, 6)],
        members: vec![LfgRoleCheckMemberView {
            guid: me,
            confirmed,
            roles: 0x3,
            level: 80,
        }],
    };
    s.lfg_role_check(check(2, false), me, &|_| None);
    assert_eq!(
        log(&mut s),
        ["LFG_ROLE_CHECK_UPDATE", "LFG_ROLE_CHECK_SHOW"]
    );
    let (on, slots, members): (bool, i32, i32) = s.eval("return GetLFGRoleUpdate()").unwrap();
    assert_eq!((on, slots, members), (true, 1, 1));
    let lines = s.lfg_role_check(check(5, true), me, &|_| None);
    assert_eq!(
        lines,
        [
            LfgLine::Sound(0x43bd),
            LfgLine::Key("ERR_LFG_ROLE_CHECK_ABORTED")
        ]
    );
    assert_eq!(
        log(&mut s),
        ["LFG_ROLE_CHECK_UPDATE", "LFG_ROLE_CHECK_HIDE"]
    );
}

/// The teleport refuses in combat with its line and sends otherwise.
#[test]
fn the_teleport_gates_on_the_player() {
    let mut s = script(WARRIOR);
    let player = |in_combat| crate::script::UnitState {
        exists: true,
        in_combat,
        ..Default::default()
    };
    s.set_unit("player", Some(player(true)));
    assert!(!s.eval::<bool>("return LFGTeleport(false)").unwrap());
    assert_eq!(s.take_shown(), ["ERR_NOT_IN_COMBAT"]);
    s.set_unit("player", Some(player(false)));
    let (sent, calls) = s.record_calls(|s| s.eval::<bool>("return LFGTeleport(true)").unwrap());
    assert!(sent);
    assert_eq!(lfg(calls), [LfgRequest::Teleport(true)]);
}

/// The join result picks its line from `0xacdda8`; result 6 keeps the party's locks.
#[test]
fn join_results_pick_their_lines() {
    let mut s = script(WARRIOR);
    assert_eq!(
        s.lfg_join_result(1, 3, None),
        [LfgLine::Key("ERR_LFG_ROLE_CHECK_FAILED_TIMEOUT")]
    );
    assert_eq!(
        s.lfg_join_result(12, 0, None),
        [LfgLine::Key("ERR_LFG_DESERTER_PLAYER")]
    );
    let lines = s.lfg_join_result(
        6,
        0,
        Some(vec![LfgMemberLocksView {
            guid: 9,
            locks: vec![(slot(6, 1), 1)],
        }]),
    );
    assert_eq!(lines, [LfgLine::Key("ERR_LFG_NO_SLOTS_PARTY")]);
    assert_eq!(
        s.eval::<i32>("return GetLFDChoiceLockedState()[6]")
            .unwrap(),
        1
    );
}

/// A dungeon instance answers its `MapDifficulty` row's cap; the current map has a `Map.dbc` row, as one without answers zeros before any row is read (`0x51aa26`).
#[test]
fn instance_info_reads_its_map_difficulty() {
    let mut s = script(WARRIOR);
    s.set_lfg_world(802, 0, 0);
    let mut view = crate::script::live::TestView::default();
    view.instance.current_map = Some(crate::script::live::map_of_type(1));
    let (difficulty, size): (i32, i32) = s.with_live(&mut view, |s| {
        s.eval("local _, _, d, _, n = GetInstanceInfo() return d, n")
            .unwrap()
    });
    assert_eq!((difficulty, size), (1, 5));
}

/// Naxxramas (159, type 2) in the raid browser.
const NAXX_KEY: u32 = 2 << 24 | 159;

fn lfr_player(guid: u64, level: u8, roles: u8) -> LfrPlayerView {
    LfrPlayerView {
        guid,
        stats: Some(LfrStatsView {
            level,
            armor: 1000,
            avg_item_level: 200.7,
            ..Default::default()
        }),
        comment: Some(String::new()),
        roles: Some(roles),
        area: Some(4395),
        ..Default::default()
    }
}

fn lfr_name(name: &str, class: &str, file: &str) -> LfgName {
    LfgName {
        name: name.into(),
        class_name: class.into(),
        realm: String::new(),
        class_file: file.into(),
    }
}

/// `SearchLFGJoin` sends the key and empties both lists (`0x558ed0`); the first list for it is
/// shown at once (`0x55bd88`), a difference after it only once refreshed (`0x55d280`).
#[test]
fn the_raid_browser_shows_its_first_list_and_refreshes_later_ones() {
    let mut s = script(MAGE);
    let mut cat = catalog();
    cat.encounters.push(EncounterView {
        map_id: 759,
        difficulty: 0,
        bit: 2,
        name: "Anub'Rekhan".into(),
        icon: Some("Anub".into()),
    });
    s.set_lfg_catalog(cat);
    s.set_lfg_names(
        [
            (0x10, lfr_name("Zed", "Warrior", "WARRIOR")),
            (0x11, lfr_name("Amy", "Priest", "PRIEST")),
        ]
        .into(),
    );
    assert_eq!(s.arity("SearchLFGGetJoinedID()").unwrap(), 0);
    assert_eq!(
        sends(&mut s, "SearchLFGJoin(2, 159)"),
        [LfgRequest::LfrJoin(NAXX_KEY)]
    );
    assert_eq!(log(&mut s), ["UPDATE_LFG_LIST"]);
    assert!(
        sends(&mut s, "SearchLFGJoin(2, 159)").is_empty(),
        "the joined key again"
    );

    s.lfr_list(LfrListView {
        lfg_type: 2,
        dungeon: 159,
        total_players: 2,
        players: vec![lfr_player(0x10, 80, 0x2), lfr_player(0x11, 79, 0x4)],
        ..Default::default()
    });
    assert_eq!(log(&mut s), ["UPDATE_LFG_LIST"]);
    let (n, total): (i64, i64) = s.eval("return SearchLFGGetNumResults()").unwrap();
    assert_eq!((n, total), (2, 2));
    assert_eq!(s.eval::<i64>("return SearchLFGGetJoinedID()").unwrap(), 159);
    let (name, level, class, members, file, bosses, tank): (
        String,
        i64,
        String,
        i64,
        String,
        i64,
        bool,
    ) = s
        .eval(
            "local n, l, _, c, _, m, _, f, t, _, _, tank = SearchLFGGetResults(1) \
             return n, l, c, m, f, t, tank",
        )
        .unwrap();
    assert_eq!(
        (
            name.as_str(),
            level,
            class.as_str(),
            members,
            file.as_str(),
            bosses,
            tank
        ),
        ("Zed", 80, "Warrior", 0, "WARRIOR", 1, true)
    );
    assert_eq!(s.arity("SearchLFGGetResults(1)").unwrap(), 38);
    let (boss, killed): (String, bool) = s
        .eval("local b, _, k = SearchLFGGetEncounterResults(1, 1) return b, k")
        .unwrap();
    assert_eq!((boss.as_str(), killed), ("Anub'Rekhan", false));

    // A difference edits the received list alone.
    s.lfr_list(LfrListView {
        lfg_type: 2,
        dungeon: 159,
        removed: Some(vec![0x11]),
        ..Default::default()
    });
    assert!(log(&mut s).is_empty());
    assert_eq!(s.eval::<i64>("return SearchLFGGetNumResults()").unwrap(), 2);
    s.run("RefreshLFGList()").unwrap();
    assert_eq!(log(&mut s), ["UPDATE_LFG_LIST"]);
    assert_eq!(s.eval::<i64>("return SearchLFGGetNumResults()").unwrap(), 1);

    // A list for another key is dropped.
    s.lfr_list(LfrListView {
        lfg_type: 2,
        dungeon: 160,
        players: vec![lfr_player(0x12, 80, 0)],
        ..Default::default()
    });
    assert!(log(&mut s).is_empty());

    assert_eq!(
        sends(&mut s, "SearchLFGLeave()"),
        [LfgRequest::LfrLeave(NAXX_KEY)]
    );
    assert_eq!(log(&mut s), ["UPDATE_LFG_LIST"]);
    assert_eq!(s.arity("SearchLFGGetResults(1)").unwrap(), 0);
}

/// A group reads as its leader; its other members come from `SearchLFGGetPartyResults`
/// (`0x556280`); the header sort reorders the list and "group" puts groups first (`0x55d2b0`).
#[test]
fn the_raid_browser_lists_groups_and_sorts() {
    let mut s = script(MAGE);
    s.set_lfg_names(
        [
            (0x10, lfr_name("Zed", "Warrior", "WARRIOR")),
            (0x11, lfr_name("Amy", "Priest", "PRIEST")),
            (0x20, lfr_name("Lead", "Mage", "MAGE")),
            (0x21, lfr_name("Mem", "Rogue", "ROGUE")),
        ]
        .into(),
    );
    s.run("SearchLFGJoin(2, 159)").unwrap();
    const PARTY: u64 = 0x1F10_0000_0000_0005;
    let member = |guid, leader| LfrPlayerView {
        leader: Some(leader),
        party: Some(PARTY),
        ..lfr_player(guid, 80, 0)
    };
    s.lfr_list(LfrListView {
        lfg_type: 2,
        dungeon: 159,
        groups: vec![LfrGroupView {
            guid: PARTY,
            comment: Some("lfm".into()),
            ..Default::default()
        }],
        players: vec![
            lfr_player(0x10, 80, 0x2),
            member(0x21, false),
            member(0x20, true),
            lfr_player(0x11, 79, 0x4),
        ],
        ..Default::default()
    });
    log(&mut s);
    let names = |s: &UiScript| -> Vec<String> {
        (1..=3)
            .map(|i| {
                s.eval::<String>(&format!("return (SearchLFGGetResults({i}))"))
                    .unwrap()
            })
            .collect()
    };
    assert_eq!(names(&s), ["Zed", "Amy", "Lead"], "solo players first");
    let (members, comment): (i64, String) = s
        .eval("local _, _, _, _, c, m = SearchLFGGetResults(3) return m, c")
        .unwrap();
    assert_eq!((members, comment.as_str()), (1, "lfm"));
    assert_eq!(
        s.eval::<String>("return (SearchLFGGetPartyResults(3, 1))")
            .unwrap(),
        "Mem"
    );
    assert_eq!(s.arity("SearchLFGGetPartyResults(3, 2)").unwrap(), 33);

    s.run("SearchLFGSort('level')").unwrap();
    assert_eq!(log(&mut s), ["UPDATE_LFG_LIST"]);
    assert_eq!(names(&s), ["Amy", "Zed", "Lead"]);
    s.run("SearchLFGSort('level')").unwrap();
    assert_eq!(names(&s), ["Zed", "Amy", "Lead"], "the same key reverses");
    s.run("SearchLFGSort('healer')").unwrap();
    assert_eq!(names(&s), ["Amy", "Zed", "Lead"], "healers first");
    s.run("SearchLFGSort('group')").unwrap();
    assert_eq!(names(&s), ["Lead", "Amy", "Zed"]);
}

/// The list's name callbacks count its wait down on any answer, a denial too, and fire at the
/// last (`0x5528a0`); emptying the list zeroes the wait (`0x558c25`), so a callback still out
/// fires at once.
#[test]
fn a_denied_name_still_counts_the_raid_browser_list_down() {
    let mut s = script(MAGE);
    s.run("SearchLFGJoin(2, 159)").unwrap();
    log(&mut s);
    s.lfr_list(LfrListView {
        lfg_type: 2,
        dungeon: 159,
        total_players: 2,
        players: vec![lfr_player(0x10, 80, 0x2), lfr_player(0x11, 79, 0x4)],
        ..Default::default()
    });
    assert_eq!(log(&mut s), ["UPDATE_LFG_LIST"], "the first list shows");
    s.lfr_name_answered(0x10);
    assert!(log(&mut s).is_empty(), "one name still out");
    s.lfr_name_answered(0x77);
    assert!(log(&mut s).is_empty(), "a player the list never asked");
    s.lfr_name_answered(0x11);
    assert_eq!(log(&mut s), ["UPDATE_LFG_LIST"], "the denial is the last");

    s.lfr_list(LfrListView {
        lfg_type: 2,
        dungeon: 159,
        removed: Some(Vec::new()),
        players: vec![lfr_player(0x12, 80, 0x8)],
        ..Default::default()
    });
    assert!(
        log(&mut s).is_empty(),
        "a later list edits the received list alone"
    );
    s.run("SearchLFGLeave()").unwrap();
    log(&mut s);
    s.lfr_name_answered(0x12);
    assert_eq!(
        log(&mut s),
        ["UPDATE_LFG_LIST"],
        "the emptied list waits on nothing"
    );
}

/// The game shutdown (`0x55af20`) empties the raid browser's lists and keeps its joined key and
/// the boot vote; the next initialization (`0x55d440`) drops the key and keeps the vote, which
/// neither touches (`[0xbea858]`).
#[test]
fn the_shutdown_and_the_initialization_keep_the_boot_vote() {
    let mut s = script(MAGE);
    s.lfg_boot(
        LfgBootView {
            in_progress: true,
            target: 0x30,
            votes_needed: 3,
            ..Default::default()
        },
        None,
    );
    s.run("SearchLFGJoin(2, 159)").unwrap();
    s.lfr_list(LfrListView {
        lfg_type: 2,
        dungeon: 159,
        total_players: 1,
        players: vec![lfr_player(0x10, 80, 0x2)],
        ..Default::default()
    });
    assert_eq!(s.eval::<i64>("return SearchLFGGetNumResults()").unwrap(), 1);
    s.model_mut().fixture_lfg.shutdown_game();
    assert_eq!(s.eval::<i64>("return SearchLFGGetNumResults()").unwrap(), 0);
    assert_eq!(s.eval::<i64>("return SearchLFGGetJoinedID()").unwrap(), 159);
    assert!(s.eval::<bool>("return (GetLFGBootProposal())").unwrap());
    s.lfg_initialize_game();
    assert_eq!(s.arity("SearchLFGGetJoinedID()").unwrap(), 0);
    assert!(
        s.eval::<bool>("return (GetLFGBootProposal())").unwrap(),
        "the vote outlives the initialization"
    );
}

/// The server dropping the search empties both lists (`0x55c68b`).
#[test]
fn the_server_ends_a_raid_browser_search() {
    let mut s = script(MAGE);
    s.lfr_update_search(false);
    assert!(log(&mut s).is_empty(), "nothing joined");
    s.run("SearchLFGJoin(2, 159)").unwrap();
    log(&mut s);
    s.lfr_update_search(true);
    assert!(log(&mut s).is_empty());
    s.lfr_update_search(false);
    assert_eq!(log(&mut s), ["UPDATE_LFG_LIST"]);
    assert_eq!(s.arity("SearchLFGGetJoinedID()").unwrap(), 0);
}

/// The search rows' comments are masked on a copy at the call (`0x556166`, `0x55645a`).
#[test]
fn the_profanity_filter_masks_the_search_comments() {
    let mut s = script(MAGE);
    s.set_lfg_names(
        [
            (0x10, lfr_name("Zed", "Warrior", "WARRIOR")),
            (0x20, lfr_name("Lead", "Mage", "MAGE")),
            (0x21, lfr_name("Mem", "Rogue", "ROGUE")),
        ]
        .into(),
    );
    s.run("SearchLFGJoin(2, 159)").unwrap();
    const PARTY: u64 = 0x1F10_0000_0000_0005;
    let member = |guid, leader| LfrPlayerView {
        leader: Some(leader),
        party: Some(PARTY),
        comment: Some("zork heals".into()),
        ..lfr_player(guid, 80, 0)
    };
    s.lfr_list(LfrListView {
        lfg_type: 2,
        dungeon: 159,
        groups: vec![LfrGroupView {
            guid: PARTY,
            comment: Some("zork run".into()),
            ..Default::default()
        }],
        players: vec![member(0x20, true), member(0x21, false)],
        ..Default::default()
    });
    let read = "_, _, _, _, group = SearchLFGGetResults(1) \
                _, _, _, _, _, member = SearchLFGGetPartyResults(1, 1)";
    for (on, word) in [(true, "!@#$"), (false, "zork")] {
        crate::script::calls::in_call::run_masking(&mut s, on, read);
        let got: (String, String) = s.eval("return group, member").unwrap();
        assert_eq!(got, (format!("{word} run"), format!("{word} heals")));
    }
}

/// The vote-kick reason is masked where it is held (`0x554b9b`): off shows it as sent, and a read
/// with the filter on leaves it masked until the next update.
#[test]
fn the_profanity_filter_masks_the_boot_reason_where_it_is_held() {
    let mut s = script(MAGE);
    let boot = LfgBootView {
        in_progress: true,
        target: 0x30,
        reason: "zork".into(),
        ..Default::default()
    };
    s.lfg_boot(boot.clone(), None);
    let read = "_, _, _, _, _, _, _, reason = GetLFGBootProposal()";
    let shown = |s: &mut UiScript, on| {
        crate::script::calls::in_call::run_masking(s, on, read);
        s.eval::<String>("return reason").unwrap()
    };
    assert_eq!(shown(&mut s, false), "zork");
    assert_eq!(shown(&mut s, true), "!@#$");
    assert_eq!(shown(&mut s, false), "!@#$");
    s.lfg_boot(boot, None);
    assert_eq!(shown(&mut s, false), "zork");
}
