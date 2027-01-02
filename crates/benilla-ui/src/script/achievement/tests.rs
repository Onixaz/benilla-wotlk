use std::sync::Arc;

use super::*;
use crate::script::live::{lending, TestView};
use crate::script::UiScript;

/// Categories: 92 General (root), 1 Statistics, 130 Character (a statistic category under 1).
/// Achievements: 6 and 7 a series in 92 (7 supersedes 6), 8 an earned-only feat in 81, 9 a
/// two-criteria progress-bar row in 92, 10 a statistic in 130, 11 hidden and uncategorised, 12
/// Horde-only. Criterion 103 of 12 is timed.
fn db() -> AchievementDb {
    db_with(|_| {})
}

/// [`db`] with `edit` over the achievement rows.
fn db_with(edit: impl FnOnce(&mut Vec<AchievementRow>)) -> AchievementDb {
    db_with_criteria(edit, |_| {})
}

/// [`db`] with `edit` over the achievement rows and `edit_criteria` over the criteria rows.
fn db_with_criteria(
    edit: impl FnOnce(&mut Vec<AchievementRow>),
    edit_criteria: impl FnOnce(&mut Vec<AchievementCriteriaRow>),
) -> AchievementDb {
    let row = |id, category, points, ui_order, flags| AchievementRow {
        id,
        faction: -1,
        title: format!("A{id}"),
        description: format!("D{id}"),
        category,
        points,
        ui_order,
        flags,
        icon: format!("Interface\\Icons\\I{id}"),
        ..Default::default()
    };
    let mut rows = vec![
        row(6, 92, 10, 1, 0),
        AchievementRow {
            supercedes: 6,
            ..row(7, 92, 10, 2, 0)
        },
        row(8, FEATS_OF_STRENGTH, 0, 1, 0),
        row(9, 92, 20, 3, flag::PROGRESS_BAR | flag::COUNT),
        row(10, 130, 0, 1, flag::STATISTIC | flag::SUM),
        row(11, -1, 0, 1, flag::HIDDEN),
        AchievementRow {
            faction: 0,
            ..row(12, 92, 5, 1, 0)
        },
    ];
    rows[3].minimum_criteria = 2;
    edit(&mut rows);
    let cat = |id, parent: i32| AchievementCategoryRow {
        id,
        parent,
        name: format!("C{id}"),
    };
    let crit = |id, achievement, quantity| AchievementCriteriaRow {
        id,
        achievement,
        quantity,
        description: format!("K{id}"),
        ..Default::default()
    };
    let mut criteria = vec![
        crit(100, 9, 5),
        crit(101, 9, 3),
        crit(102, 10, 0),
        AchievementCriteriaRow {
            timer_time: 60,
            ..crit(103, 12, 1)
        },
    ];
    edit_criteria(&mut criteria);
    AchievementDb::new(
        rows,
        vec![cat(92, -1), cat(1, -1), cat(130, 1), cat(81, -1)],
        criteria,
    )
}

fn date(month0: u32, day0: u32, year: u32) -> u32 {
    WowDate::from_date(month0, day0, year).0
}

/// A VM with a test view lending the tables and the lists, as the app lends its own.
struct Rig {
    s: UiScript,
    view: TestView,
}

/// The handler host over the rig: the view's book, each raise fired with the view lent.
struct Host<'a> {
    rig: &'a mut Rig,
}

impl AchievementHost for Host<'_> {
    fn book(&mut self) -> &mut AchievementBook {
        &mut self.rig.view.achievements
    }

    fn raise(&mut self, (event, args): AchievementEvent) {
        let Rig { s, view } = &mut *self.rig;
        lending(view, || s.fire_event(event, args));
    }
}

impl Rig {
    fn eval<T: mlua::FromLuaMulti>(&mut self, code: &str) -> mlua::Result<T> {
        let Rig { s, view } = self;
        lending(view, || s.eval::<T>(code))
    }

    fn run(&mut self, code: &str) -> mlua::Result<()> {
        let Rig { s, view } = self;
        lending(view, || s.run(code))
    }

    /// One packet through the handler's steps.
    fn apply(&mut self, update: AchievementUpdate) {
        let db = self.view.achievement_db.clone().expect("tables");
        handle_achievement_packet(&db, update, &mut Host { rig: self });
    }

    fn cvar(&self, name: &str) -> Option<String> {
        self.s.cvar(name)
    }
}

fn script() -> Rig {
    let s = UiScript::new().unwrap();
    s.register_cvars([("trackedAchievements", "")]);
    s.run(
        r#"
        log = {}
        local f = CreateFrame("Frame")
        for _, e in ipairs({"RECEIVED_ACHIEVEMENT_LIST", "ACHIEVEMENT_EARNED", "CRITERIA_UPDATE",
            "TRACKED_ACHIEVEMENT_UPDATE", "INSPECT_ACHIEVEMENT_READY"}) do f:RegisterEvent(e) end
        f:SetScript("OnEvent", function(self, e, ...)
            local a = {...}
            for i = 1, #a do a[i] = tostring(a[i]) end
            table.insert(log, e .. "(" .. table.concat(a, ",") .. ")")
        end)
    "#,
    )
    .unwrap();
    Rig {
        s,
        view: TestView {
            achievement_db: Some(Arc::new(db())),
            ..Default::default()
        },
    }
}

fn log(s: &mut Rig) -> String {
    s.eval::<String>("local l = table.concat(log, ' '); log = {}; return l")
        .unwrap()
}

fn list(s: &mut Rig, achievements: Vec<(u32, u32)>, criteria: Vec<CriteriaWire>) {
    s.apply(AchievementUpdate::List {
        achievements,
        criteria,
        now: 1000,
    });
}

fn progress(id: u32, counter: u64, d: u32) -> CriteriaWire {
    CriteriaWire {
        id,
        counter,
        date: d,
        ..Default::default()
    }
}

#[test]
fn the_completed_list_runs_newest_first_and_same_dates_by_ui_order() {
    let mut s = script();
    let same = date(1, 2, 8);
    list(
        &mut s,
        vec![(6, date(0, 0, 8)), (12, same), (7, same), (999, same)],
        Vec::new(),
    );
    let ids: Vec<u32> = s.view.achievements.completed.iter().map(|d| d.id).collect();
    // 999 is unknown and refused; 7 (order 2) leads 12 (order 1) on the same date.
    assert_eq!(ids, vec![7, 12, 6]);
}

#[test]
fn the_list_fires_criteria_then_received_and_answers_the_summary_verbs() {
    let mut s = script();
    assert!(!s.eval::<bool>("return CanShowAchievementUI()").unwrap());
    list(&mut s, vec![(6, date(0, 4, 8))], vec![progress(100, 2, 0)]);
    assert_eq!(log(&mut s), "CRITERIA_UPDATE() RECEIVED_ACHIEVEMENT_LIST()");
    assert!(s.eval::<bool>("return CanShowAchievementUI()").unwrap());
    assert!(s
        .eval::<bool>("return HasCompletedAnyAchievement()")
        .unwrap());
    assert_eq!(
        s.eval::<i64>("return GetTotalAchievementPoints()").unwrap(),
        10
    );
    // Real achievements bar 81, hidden and earned-only: 6, 7, 9, 12.
    assert_eq!(
        s.eval::<(i64, i64)>("return GetNumCompletedAchievements()")
            .unwrap(),
        (4, 1)
    );
    assert_eq!(
        s.eval::<String>("return table.concat({GetLatestCompletedAchievements()}, ',')")
            .unwrap(),
        "6"
    );
}

/// The faction filter reads the active player and the compared player at the call (`0x5b3d0a`,
/// `0x5b3bf0`): no player object held reads every row, an Alliance player drops the Horde row 12.
#[test]
fn the_faction_filter_reads_the_held_players_at_the_call() {
    let mut s = script();
    list(
        &mut s,
        vec![(6, date(0, 4, 8)), (12, date(0, 4, 8))],
        Vec::new(),
    );
    let count = "return GetNumCompletedAchievements()";
    assert_eq!(s.eval::<(i64, i64)>(count).unwrap(), (4, 2));
    s.view.player = Some(0x10);
    s.view.player_factions.insert(0x10, 1);
    assert_eq!(s.eval::<(i64, i64)>(count).unwrap(), (3, 1));
    assert_eq!(
        s.eval::<(i64, i64)>("return GetCategoryNumAchievements(92)")
            .unwrap(),
        (3, 1)
    );
    // The compared player's side, read when the client holds that player.
    s.view.achievements.inspect_guid = 0x77;
    s.view.achievements.inspect_completed = s.view.achievements.completed.clone();
    let compared = "return GetNumComparisonCompletedAchievements()";
    assert_eq!(s.eval::<(i64, i64)>(compared).unwrap(), (4, 2));
    s.view.player_factions.insert(0x77, 0);
    assert_eq!(s.eval::<(i64, i64)>(compared).unwrap(), (4, 2));
    s.view.player_factions.insert(0x77, 1);
    assert_eq!(s.eval::<(i64, i64)>(compared).unwrap(), (3, 1));
}

#[test]
fn the_category_lists_split_at_the_statistics_root() {
    let mut s = script();
    assert_eq!(
        s.eval::<String>("return table.concat(GetCategoryList(), ',')")
            .unwrap(),
        "92,81"
    );
    assert_eq!(
        s.eval::<String>("return table.concat(GetStatisticsCategoryList(), ',')")
            .unwrap(),
        "130"
    );
    assert_eq!(
        s.eval::<(String, i64, i64)>("return GetCategoryInfo(130)")
            .unwrap(),
        ("C130".into(), -1, 0)
    );
}

#[test]
fn a_category_lists_a_series_by_its_first_open_step() {
    let mut s = script();
    // Nothing earned: 6 (then 7 skipped as its successor), 9, 12; 11 is hidden.
    assert_eq!(
        s.eval::<(i64, i64)>("return GetCategoryNumAchievements(92)")
            .unwrap(),
        (3, 0)
    );
    assert_eq!(
        s.eval::<String>(
            "local t = {} for i = 1, 3 do t[i] = (GetAchievementInfo(92, i)) end \
             return table.concat(t, ',')"
        )
        .unwrap(),
        "6,9,12"
    );
    // 6 earned: 6 lists as completed and 7 opens.
    list(&mut s, vec![(6, date(0, 4, 8))], Vec::new());
    assert_eq!(
        s.eval::<(i64, i64)>("return GetCategoryNumAchievements(92)")
            .unwrap(),
        (4, 1)
    );
    assert_eq!(
        s.eval::<String>(
            "local t = {} for i = 1, 4 do t[i] = (GetAchievementInfo(92, i)) end \
             return table.concat(t, ',')"
        )
        .unwrap(),
        "6,7,9,12"
    );
    let (id, name, points, done, month, day, year): (i64, String, i64, bool, i64, i64, i64) =
        s.eval("return GetAchievementInfo(6)").unwrap();
    assert_eq!((id, name.as_str(), points, done), (6, "A6", 10, true));
    assert_eq!((month, day, year), (1, 5, 8));
    // 7 earned too: 6 is superseded and drops from the category.
    list(&mut s, vec![(7, date(0, 5, 8))], Vec::new());
    assert_eq!(
        s.eval::<(i64, i64)>("return GetCategoryNumAchievements(92)")
            .unwrap(),
        (3, 1)
    );
    // The feat lists only once earned; a hidden row answers nothing.
    assert_eq!(
        s.eval::<(i64, i64)>("return GetCategoryNumAchievements(81)")
            .unwrap(),
        (0, 0)
    );
    assert!(s
        .eval::<Option<i64>>("return GetAchievementInfo(11)")
        .unwrap()
        .is_none());
}

#[test]
fn a_criteria_update_moves_the_progress_bar_and_its_events() {
    let mut s = script();
    list(&mut s, Vec::new(), vec![progress(100, 2, 0)]);
    log(&mut s);
    let (desc, _, done, quantity, req, _, flags, _, text, id): (
        String,
        i64,
        bool,
        i64,
        i64,
        Option<String>,
        i64,
        i64,
        String,
        i64,
    ) = s.eval("return GetAchievementCriteriaInfo(9, 1)").unwrap();
    assert_eq!((desc.as_str(), done, id), ("K100", false, 100));
    // A progress-bar row of "2 of these": the bar reads met criteria out of the minimum.
    assert_eq!((quantity, req, flags & 1), (0, 2, 1));
    assert_eq!(text, "0 / 2");
    assert_eq!(
        s.eval::<i64>("return GetAchievementNumCriteria(9)")
            .unwrap(),
        3
    );

    s.run("AddTrackedAchievement(9)").unwrap();
    assert_eq!(log(&mut s), "TRACKED_ACHIEVEMENT_UPDATE(9)");
    s.apply(AchievementUpdate::Criteria {
        criterion: progress(100, 5, 0),
        now: 1000,
    });
    assert_eq!(
        log(&mut s),
        "CRITERIA_UPDATE() TRACKED_ACHIEVEMENT_UPDATE(9)"
    );
    let text: String = s
        .eval("return select(9, GetAchievementCriteriaInfo(9, 1))")
        .unwrap();
    assert_eq!(text, "1 / 2");
    let met: bool = s
        .eval("return select(3, GetAchievementCriteriaInfo(100))")
        .unwrap();
    assert!(met);

    s.apply(AchievementUpdate::CriteriaDeleted(100));
    assert_eq!(log(&mut s), "CRITERIA_UPDATE()");
}

#[test]
fn earning_untracks_and_fires_the_toast_event() {
    let mut s = script();
    s.run("AddTrackedAchievement(6)").unwrap();
    log(&mut s);
    s.apply(AchievementUpdate::Earned {
        player: 1,
        id: 6,
        date: date(0, 0, 8),
        silent: false,
        own: true,
    });
    assert_eq!(
        log(&mut s),
        "TRACKED_ACHIEVEMENT_UPDATE(6) ACHIEVEMENT_EARNED(6)"
    );
    assert_eq!(
        s.eval::<i64>("return GetNumTrackedAchievements()").unwrap(),
        0
    );
    // Another player's award fires nothing; a silent one adds without the event.
    s.apply(AchievementUpdate::Earned {
        player: 2,
        id: 7,
        date: 0,
        silent: false,
        own: false,
    });
    s.apply(AchievementUpdate::Earned {
        player: 1,
        id: 9,
        date: 0,
        silent: true,
        own: true,
    });
    assert_eq!(log(&mut s), "");
    assert!(s
        .eval::<bool>("return select(4, GetAchievementInfo(9))")
        .unwrap());
    s.apply(AchievementUpdate::AchievementDeleted(9));
    assert_eq!(log(&mut s), "ACHIEVEMENT_EARNED(9)");
}

#[test]
fn the_tracked_list_caps_at_ten_and_round_trips_its_cvar() {
    let mut s = script();
    for id in [6, 7, 9, 10, 12] {
        s.run(&format!("AddTrackedAchievement({id})")).unwrap();
    }
    assert!(s.run("AddTrackedAchievement(4242)").is_err(), "unknown id");
    assert!(s.run("RemoveTrackedAchievement(0)").is_err());
    s.run("RemoveTrackedAchievement(7)").unwrap();
    assert_eq!(
        s.eval::<String>("return table.concat({GetTrackedAchievements()}, ',')")
            .unwrap(),
        "6,9,10,12"
    );
    assert!(s.eval::<bool>("return IsTrackedAchievement(9)").unwrap());
    // The CVar moves only at the UI shutdown's save (`0x528f00` -> `0x5b1fa0`).
    assert_eq!(s.cvar("trackedAchievements").as_deref(), Some(""));
    {
        let Rig { s, view } = &mut s;
        lending(view, || s.save_tracked_achievements());
    }
    let saved = s.cvar("trackedAchievements").unwrap();
    assert_eq!(decode_tracked(&saved), vec![6, 9, 10, 12]);
    // A new game's load (`0x5b3840`) adds each id back, each add announced.
    let mut fresh = script();
    fresh.s.set_cvar_engine("trackedAchievements", &saved);
    {
        let Rig { s, view } = &mut fresh;
        lending(view, || s.load_tracked_achievements());
    }
    assert_eq!(fresh.view.achievements.tracked(), &[6, 9, 10, 12]);
    assert_eq!(
        log(&mut fresh),
        "TRACKED_ACHIEVEMENT_UPDATE(6) TRACKED_ACHIEVEMENT_UPDATE(9) \
         TRACKED_ACHIEVEMENT_UPDATE(10) TRACKED_ACHIEVEMENT_UPDATE(12)"
    );
    // A reload's load keeps the held list and re-announces each id (`0x5b241b`).
    {
        let Rig { s, view } = &mut fresh;
        lending(view, || s.load_tracked_achievements());
    }
    assert_eq!(fresh.view.achievements.tracked(), &[6, 9, 10, 12]);

    let mut ids = Vec::new();
    for id in 1..=12 {
        add_tracked(&mut ids, id);
    }
    assert_eq!(ids.len(), 10);
    assert_eq!(encode_tracked(&[1, 93 * 93]), "v\u{1}##$$##");
    // The read takes any other tag as it is (`0x766f00` returns), and stops at an id of 0.
    assert_eq!(decode_tracked("v\u{2}##$###$##"), vec![1]);
    // Each byte is sign-extended (`0x766fcd`): `C3 A9 23` is (-96 * 93 - 122) * 93 + 0.
    assert_eq!(
        decode_tracked("v\u{1}\u{e9}#"),
        vec![((-96i32 * 93 - 122) * 93) as u32]
    );
    // An untagged value is the version-0 form, upgraded under the tag (`0x766f00`).
    let v0 = format!("#{}{}", char::from(36u8), char::from(35u8 + 5));
    assert_eq!(decode_tracked(&v0), vec![220 + 5]);
    assert_eq!(
        upgrade_tracked(&v0).as_deref(),
        Some(encode_tracked(&[225]).as_str())
    );
    assert_eq!(upgrade_tracked("").as_deref(), Some("v\u{1}"));
    assert_eq!(upgrade_tracked("v\u{1}##$"), None);
}

#[test]
fn a_statistic_reads_its_criteria_sum() {
    let mut s = script();
    assert_eq!(s.eval::<String>("return GetStatistic(10)").unwrap(), "--");
    list(&mut s, Vec::new(), vec![progress(102, 42, 0)]);
    assert_eq!(s.eval::<String>("return GetStatistic(10)").unwrap(), "42");
    assert_eq!(
        s.eval::<String>("return table.concat({GetLatestUpdatedStats()}, ',')")
            .unwrap(),
        "102"
    );
}

#[test]
fn the_comparison_unit_queues_a_query_and_reads_the_inspected_list() {
    let mut s = script();
    s.s.set_unit_guids(&crate::script::UnitGuids {
        target: 0x77,
        ..Default::default()
    });
    assert_eq!(
        s.eval::<i64>("return SetAchievementComparisonUnit('target')")
            .unwrap(),
        1
    );
    // The query goes out inside the call (`0x5b1ab0`).
    assert_eq!(s.view.inspect_achievement_queries, vec![0x77]);
    assert_eq!(s.view.achievements.inspect_guid, 0x77);
    s.apply(AchievementUpdate::Inspect {
        guid: 0x77,
        achievements: vec![(6, date(2, 3, 9))],
        criteria: Vec::new(),
        now: 0,
    });
    assert_eq!(log(&mut s), "INSPECT_ACHIEVEMENT_READY()");
    assert_eq!(
        s.eval::<(bool, i64, i64, i64)>("return GetAchievementComparisonInfo(6)")
            .unwrap(),
        (true, 3, 4, 9)
    );
    assert_eq!(
        s.eval::<i64>("return GetComparisonAchievementPoints()")
            .unwrap(),
        10
    );
    s.run("ClearAchievementComparisonUnit()").unwrap();
    assert_eq!(
        s.eval::<i64>("return GetComparisonAchievementPoints()")
            .unwrap(),
        0
    );
}

#[test]
fn the_link_names_the_player_and_marks_met_criteria() {
    let mut s = script();
    s.view.player = Some(0x2a);
    list(&mut s, Vec::new(), vec![progress(101, 3, 0)]);
    let link: String = s.eval("return GetAchievementLink(9)").unwrap();
    assert_eq!(
        link,
        "|cffffff00|Hachievement:9:000000000000002A:0:0:0:-1:2:0:0:0|h[A9]|h|r"
    );
    let parsed = tooltip::parse_achievement_link(&link).unwrap();
    assert_eq!((parsed.id, parsed.guid, parsed.bits[0]), (9, 0x2a, 2));
    list(&mut s, vec![(6, date(0, 4, 8))], Vec::new());
    let link: String = s.eval("return GetAchievementLink(6)").unwrap();
    assert!(link.contains(":1:1:5:8:4294967295:"), "{link}");
}

/// The list's timed tracker update fires as its criterion lands (`0x5b3454`), before the next
/// criterion is read in (`0x5b340b`) and before `CRITERIA_UPDATE` (`0x5b3478`): its listener reads
/// the lists as of that step.
#[test]
fn a_timed_criterion_in_the_list_fires_before_the_next_criterion_lands() {
    let mut s = script();
    s.run(
        r#"
        seen = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("TRACKED_ACHIEVEMENT_UPDATE")
        f:RegisterEvent("CRITERIA_UPDATE")
        f:SetScript("OnEvent", function(_, e)
            seen[#seen + 1] = e .. ":" .. GetStatistic(10)
        end)
        "#,
    )
    .unwrap();
    list(
        &mut s,
        Vec::new(),
        vec![progress(103, 1, 0), progress(102, 42, 0)],
    );
    assert_eq!(
        s.eval::<String>("return table.concat(seen, ' ')").unwrap(),
        "TRACKED_ACHIEVEMENT_UPDATE:-- CRITERIA_UPDATE:42"
    );
    // The timed update names the achievement, the criterion, the elapsed time and the limit.
    assert_eq!(
        log(&mut s),
        "TRACKED_ACHIEVEMENT_UPDATE(12,103,0,60) CRITERIA_UPDATE() RECEIVED_ACHIEVEMENT_LIST()"
    );
}

/// The criteria update's tracked walk saves each node's next link before its raise (`0x5b3298`): a
/// listener that untracks the achievement it hears about leaves the walk on the saved next one.
#[test]
fn the_criteria_walk_reads_the_tracked_list_a_listener_edits() {
    let mut s = script();
    // 7 reads 9's criteria too, so both hear about criterion 100.
    let db = db_with(|rows| {
        if let Some(a) = rows.iter_mut().find(|a| a.id == 7) {
            a.shares_criteria = 9;
        }
    });
    s.view.achievement_db = Some(Arc::new(db));
    s.run("AddTrackedAchievement(9) AddTrackedAchievement(7) AddTrackedAchievement(6)")
        .unwrap();
    s.run(
        r#"
        local f = CreateFrame("Frame")
        f:RegisterEvent("TRACKED_ACHIEVEMENT_UPDATE")
        f:SetScript("OnEvent", function(_, e, id)
            if id == 9 then RemoveTrackedAchievement(9) end
        end)
        "#,
    )
    .unwrap();
    log(&mut s);
    s.apply(AchievementUpdate::Criteria {
        criterion: progress(100, 1, 0),
        now: 1000,
    });
    // 9's update, its listener's removal of 9, then 7's: 6 reads none of 100's achievement.
    assert_eq!(
        log(&mut s),
        "CRITERIA_UPDATE() TRACKED_ACHIEVEMENT_UPDATE(9) TRACKED_ACHIEVEMENT_UPDATE(9) \
         TRACKED_ACHIEVEMENT_UPDATE(7)"
    );
    assert_eq!(s.view.achievements.tracked(), &[7, 6]);
}

/// The walk resumes from the link saved before the raise (`0x5b3298`, `0x5b32e0`): a node a
/// listener appends behind the last one is never visited, so its only update is the add's
/// (`0x5b24b6`).
#[test]
fn the_criteria_walk_ends_at_the_saved_link_past_a_listener_append() {
    let mut s = script();
    // 7 reads 9's criteria, so it hears about criterion 100.
    let db = db_with(|rows| {
        if let Some(a) = rows.iter_mut().find(|a| a.id == 7) {
            a.shares_criteria = 9;
        }
    });
    s.view.achievement_db = Some(Arc::new(db));
    s.run("AddTrackedAchievement(7)").unwrap();
    s.run(
        r#"
        local f = CreateFrame("Frame")
        f:RegisterEvent("TRACKED_ACHIEVEMENT_UPDATE")
        f:SetScript("OnEvent", function(_, e, id)
            if id == 7 then AddTrackedAchievement(9) end
        end)
        "#,
    )
    .unwrap();
    log(&mut s);
    s.apply(AchievementUpdate::Criteria {
        criterion: progress(100, 1, 0),
        now: 1000,
    });
    // 7's update, the add's update of 9, and no walk update of 9.
    assert_eq!(
        log(&mut s),
        "CRITERIA_UPDATE() TRACKED_ACHIEVEMENT_UPDATE(7) TRACKED_ACHIEVEMENT_UPDATE(9)"
    );
    assert_eq!(s.view.achievements.tracked(), &[7, 9]);
}

/// An owner whose name is not cached leaves the tooltip as it was and asks with the tooltip's
/// callback (`0x627220`); the answer rebuilds only a tooltip still showing an achievement
/// (`0x61de50`), and a later set with the name cached fills it.
#[test]
fn an_uncached_owner_asks_and_its_answer_rebuilds_only_a_shown_achievement() {
    let mut s = script();
    s.s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        ACHIEVEMENT_TOOLTIP_IN_PROGRESS = "In progress for %s"
        ACHIEVEMENT_TOOLTIP_COMPLETE = "Done by %s on %d/%d/%d"
        set = 0
        T = CreateFrame("GameTooltip", "T")
        CreateFrame("Frame", "Owner")
        T:SetOwner(Owner, "ANCHOR_PRESERVE")
        T:SetScript("OnTooltipSetAchievement", function() set = set + 1 end)
        "#,
    )
    .unwrap();
    let link = |id: u32, guid: u64| format!("achievement:{id}:{guid:016X}:0:0:0:-1:0:0:0:0");
    s.run(&format!("T:SetHyperlink({:?})", link(6, 0x2a)))
        .unwrap();
    assert_eq!(s.view.name_asks, vec![0x2a]);
    assert_eq!(s.eval::<i64>("return T:NumLines()").unwrap(), 0);
    // The answer finds no achievement shown: the callback builds nothing.
    s.view.player_names.insert(0x2a, "Probe".into());
    {
        let Rig { s, view } = &mut s;
        lending(view, || s.achievement_name_landed(0x2a, true));
    }
    assert_eq!(s.eval::<i64>("return set").unwrap(), 0);
    // Cached now: the set fills the tooltip.
    s.run(&format!("T:SetHyperlink({:?})", link(6, 0x2a)))
        .unwrap();
    assert_eq!(s.eval::<i64>("return set").unwrap(), 1);
    assert_eq!(
        s.eval::<String>("return TTextLeft3:GetText()").unwrap(),
        "In progress for Probe"
    );
    // Showing 6, a link of an uncached owner asks and leaves 6; the answer rebuilds 6.
    s.run(&format!("T:SetHyperlink({:?})", link(7, 0x2b)))
        .unwrap();
    assert_eq!(
        s.eval::<String>("return TTextLeft1:GetText()").unwrap(),
        "A6"
    );
    {
        let Rig { s, view } = &mut s;
        lending(view, || s.achievement_name_landed(0x2b, true));
    }
    assert_eq!(s.eval::<i64>("return set").unwrap(), 2);
    assert_eq!(
        s.eval::<String>("return TTextLeft1:GetText()").unwrap(),
        "A6"
    );
}

/// A pending name keeps one callback per tooltip (`0x67d84a`-`0x67d876`): the same uncached link
/// set twice rebuilds once on the answer; a zero guid asks nothing and leaves no wait (`0x67d783`).
#[test]
fn the_same_uncached_owner_set_twice_rebuilds_once_and_a_zero_guid_waits_on_nothing() {
    let mut s = script();
    s.s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        ACHIEVEMENT_TOOLTIP_IN_PROGRESS = "In progress for %s"
        set, cleared = 0, 0
        T = CreateFrame("GameTooltip", "T")
        CreateFrame("Frame", "Owner")
        T:SetOwner(Owner, "ANCHOR_PRESERVE")
        T:SetScript("OnTooltipSetAchievement", function() set = set + 1 end)
        T:SetScript("OnTooltipCleared", function() cleared = cleared + 1 end)
        "#,
    )
    .unwrap();
    let link = |id: u32, guid: u64| format!("achievement:{id}:{guid:016X}:0:0:0:-1:0:0:0:0");
    s.view.player_names.insert(0x2a, "Probe".into());
    s.run(&format!("T:SetHyperlink({:?})", link(6, 0x2a)))
        .unwrap();
    assert_eq!(s.eval::<i64>("return set").unwrap(), 1);
    s.run(&format!(
        "T:SetHyperlink({:?}) T:SetHyperlink({:?})",
        link(7, 0x2b),
        link(7, 0x2b)
    ))
    .unwrap();
    s.run("cleared = 0").unwrap();
    s.view.player_names.insert(0x2b, "Other".into());
    {
        let Rig { s, view } = &mut s;
        lending(view, || s.achievement_name_landed(0x2b, true));
    }
    assert_eq!(s.eval::<i64>("return set").unwrap(), 2);
    assert_eq!(s.eval::<i64>("return cleared").unwrap(), 1);
    // A zero guid: no ask, the tooltip as it was, nothing waiting.
    s.view.name_asks.clear();
    s.run(&format!("T:SetHyperlink({:?})", link(7, 0))).unwrap();
    assert!(s.view.name_asks.is_empty());
    assert_eq!(s.eval::<i64>("return set").unwrap(), 2);
    assert!(s.s.model_mut().achievement.name_waits.is_empty());
}

/// The id casts (2c-3): `_ftol2` for every verb but two, so NaN and anything past the i32 range are
/// `0x8000_0000`, matching no row (`GetNextAchievement` `0x5b3f26`, the supersedes compare at
/// `0x5b3f4c`; `RemoveTrackedAchievement` `0x5b48e2`, whose raise tests only 0). `GetCategoryInfo`
/// (`0x5b1601`) and `GetAchievementComparisonInfo` (`0x5b47b7`) chop to a qword and keep its low
/// dword, so 2^32 more is the same id.
#[test]
fn the_ids_take_12340s_casts_past_the_i32_range() {
    let mut s = script();
    let count = |s: &mut Rig, call: &str| {
        s.eval::<i64>(&format!("return select('#', {call})"))
            .unwrap()
    };
    // Row 6 supersedes none, so id 0 finds it; NaN is not 0.
    assert_eq!(s.eval::<i64>("return GetNextAchievement(0)").unwrap(), 6);
    assert_eq!(s.eval::<i64>("return GetNextAchievement(6.9)").unwrap(), 7);
    assert_eq!(count(&mut s, "GetNextAchievement(0/0)"), 0);
    assert_eq!(count(&mut s, "GetNextAchievement(2^32 + 6)"), 0);
    assert_eq!(count(&mut s, "GetNextAchievement(-2^31 - 1)"), 0);
    // Only an id of 0 raises; NaN removes nothing.
    assert!(s.run("RemoveTrackedAchievement(0.5)").is_err());
    s.run("RemoveTrackedAchievement(0/0)").unwrap();
    s.run("RemoveTrackedAchievement(2^32)").unwrap();
    assert!(s.run("AddTrackedAchievement(0/0)").is_err());
    assert!(s.run("AddTrackedAchievement(2^32 + 9)").is_err());
    s.run("AddTrackedAchievement(9.7)").unwrap();
    assert!(!s
        .eval::<bool>("return IsTrackedAchievement(2^32 + 9)")
        .unwrap());
    assert!(s.eval::<bool>("return IsTrackedAchievement('9')").unwrap());
    // The other `_ftol2` verbs miss past the range.
    for call in [
        "GetAchievementInfo(2^32 + 6)",
        "GetAchievementInfo(92, 2^32 + 1)",
        "GetAchievementLink(2^32 + 6)",
        "GetAchievementCategory(2^32 + 6)",
        "GetPreviousAchievement(2^32 + 7)",
        "GetAchievementNumCriteria(2^32 + 9)",
        "GetAchievementCriteriaInfo(2^32 + 9, 1)",
        "GetAchievementCriteriaInfo(9, 2^32 + 1)",
        "GetAchievementCriteriaInfo(2^32 + 100)",
        "GetAchievementInfoFromCriteria(2^32 + 100)",
        "GetStatistic(2^32 + 10)",
    ] {
        assert_eq!(count(&mut s, call), 0, "{call}");
    }
    assert_eq!(
        s.eval::<Option<i64>>("return GetAchievementNumRewards(2^32 + 6)")
            .unwrap(),
        None
    );
    assert_eq!(
        s.eval::<i64>("return GetAchievementCategory(7.9)").unwrap(),
        92
    );
    // The two chops wrap.
    assert_eq!(
        s.eval::<String>("return (GetCategoryInfo(2^32 + 130))")
            .unwrap(),
        "C130"
    );
    assert_eq!(
        s.eval::<String>("return (GetCategoryInfo(-2^32 + 92))")
            .unwrap(),
        "C92"
    );
    assert_eq!(count(&mut s, "GetCategoryInfo(0/0)"), 0);
    assert_eq!(count(&mut s, "GetCategoryInfo(2^63 + 2^53 * 130)"), 0);
    s.s.set_unit_guids(&crate::script::UnitGuids {
        target: 0x77,
        ..Default::default()
    });
    s.run("SetAchievementComparisonUnit('target')").unwrap();
    s.apply(AchievementUpdate::Inspect {
        guid: 0x77,
        achievements: vec![(6, date(2, 3, 9))],
        criteria: Vec::new(),
        now: 0,
    });
    assert!(s
        .eval::<bool>("return (GetAchievementComparisonInfo(2^32 + 6))")
        .unwrap());
    assert!(s
        .eval::<bool>("return (GetAchievementComparisonInfo(6.5))")
        .unwrap());
    assert_eq!(count(&mut s, "GetAchievementComparisonInfo(2^31 + 6)"), 0);
}

/// A rig whose statistic 10 counts money: criterion 102 with `flags` and `quantity`, and the coin
/// templates set.
fn money_script(flags: u32, quantity: u32) -> Rig {
    let mut s = script();
    s.view.achievement_db = Some(Arc::new(db_with_criteria(
        |_| {},
        |c| {
            c[2].flags = flags;
            c[2].quantity = quantity;
        },
    )));
    s.run(
        r#"GOLD_AMOUNT_TEXTURE = "%dG:%d:%d" SILVER_AMOUNT_TEXTURE = "%dS:%d:%d"
           COPPER_AMOUNT_TEXTURE = "%dC:%d:%d"
           GOLD_AMOUNT_SYMBOL = "g" SILVER_AMOUNT_SYMBOL = "s" COPPER_AMOUNT_SYMBOL = "c""#,
    )
    .unwrap();
    s
}

fn colorblind(s: &mut Rig) {
    s.s.register_cvars([("colorblindMode", "0")]);
    s.run("SetCVar('colorblindMode', '1')").unwrap();
}

fn statistic(s: &mut Rig) -> String {
    s.eval::<String>("return GetStatistic(10)").unwrap()
}

/// `0x5b0f96` → `0x7e7e10`: a money statistic is the coin texture text at height 0, of the
/// value's low 32 bits split signed (`0x7e7c70`), so an amount past 2^31 stays whole in copper.
#[test]
fn a_money_statistic_is_the_coin_texture_text_split_signed() {
    let mut s = money_script(0x20, 0);
    list(&mut s, Vec::new(), vec![progress(102, 12_345, 0)]);
    assert_eq!(statistic(&mut s), "1G:0:0 23S:0:0 45C:0:0");
    list(
        &mut s,
        Vec::new(),
        vec![progress(102, (1 << 32) - 12_345, 0)],
    );
    assert_eq!(statistic(&mut s), "-12345C:0:0");
    list(&mut s, Vec::new(), vec![progress(102, (1 << 32) + 250, 0)]);
    assert_eq!(statistic(&mut s), "2S:0:0 50C:0:0");
}

/// `0x5b0f7e` → `0x7e7ee0`: in colorblind mode it is the coin symbol text joined by a space
/// (`0x9e1050`), split signed too.
#[test]
fn a_colorblind_money_statistic_is_the_coin_symbol_text() {
    let mut s = money_script(0x20, 0);
    colorblind(&mut s);
    list(&mut s, Vec::new(), vec![progress(102, 12_345, 0)]);
    assert_eq!(statistic(&mut s), "1g 23s 45c");
    list(
        &mut s,
        Vec::new(),
        vec![progress(102, (1 << 32) - 12_345, 0)],
    );
    assert_eq!(statistic(&mut s), "-12345c");
}

/// `0x7e7e9a`, `0x7e7f58`: each template is the engine's string lookup (`0x819d40`, -1, 0), the
/// plural twin first (enUS `_P1`), a number as its text.
#[test]
fn a_money_statistic_reads_its_templates_through_the_string_lookup() {
    let mut s = money_script(0x20, 0);
    s.run(r#"GOLD_AMOUNT_TEXTURE_P1 = "%dG+" SILVER_AMOUNT_TEXTURE = 7"#)
        .unwrap();
    list(&mut s, Vec::new(), vec![progress(102, 12_345, 0)]);
    assert_eq!(statistic(&mut s), "1G+ 7 45C:0:0");
    colorblind(&mut s);
    s.run(r#"COPPER_AMOUNT_SYMBOL_P1 = " copper" SILVER_AMOUNT_SYMBOL = 0"#)
        .unwrap();
    assert_eq!(statistic(&mut s), "1g 230 45 copper");
}

/// The buffers: the text 3000 bytes (`0x5b586e`), the required amount 128 (`0x5b130c`,
/// `0x5b132c`), and the two joined by `"%s / %s"` into the text's 3000 (`0x5b1373`).
#[test]
fn a_money_statistic_keeps_to_its_buffers() {
    let mut s = money_script(0x21, 7);
    s.run(r#"COPPER_AMOUNT_TEXTURE = string.rep("x", 4000) .. "%d""#)
        .unwrap();
    list(&mut s, Vec::new(), vec![progress(102, 5, 0)]);
    assert_eq!(
        statistic(&mut s),
        format!("{} / {}", "x".repeat(1023), "x".repeat(127))
    );
    s.run(r#"GOLD_AMOUNT_TEXTURE = COPPER_AMOUNT_TEXTURE SILVER_AMOUNT_TEXTURE = COPPER_AMOUNT_TEXTURE"#)
        .unwrap();
    list(&mut s, Vec::new(), vec![progress(102, 10_101, 0)]);
    assert_eq!(
        statistic(&mut s),
        format!("{0} {0} {1}", "x".repeat(1023), "x".repeat(951))
    );
}

/// A criterion with an empty description takes its link bit and no cell: the next one takes its
/// place (`0x6275cb`-`0x6275d5`, `0x62763c`), and an odd last one stands alone (`0x627680`).
#[test]
fn an_empty_criterion_leaves_its_cell_to_the_next() {
    let mut s = script();
    s.s.set_screen_size(800.0, 600.0);
    // 6 has its empty criterion first, 7 in the middle, 8 last after a full pair, 9 last after
    // an odd one.
    let lists: [(u32, &[&str]); 4] = [
        (6, &["", "a", "b", "c"]),
        (7, &["a", "", "b"]),
        (8, &["a", "b", ""]),
        (9, &["a", "b", "c", ""]),
    ];
    let mut criteria = Vec::new();
    for (achievement, descriptions) in lists {
        for (i, d) in descriptions.iter().enumerate() {
            criteria.push(AchievementCriteriaRow {
                id: achievement * 10 + i as u32,
                achievement,
                description: (*d).into(),
                ..Default::default()
            });
        }
    }
    let rows = lists
        .iter()
        .map(|&(id, _)| AchievementRow {
            id,
            faction: -1,
            ..Default::default()
        })
        .collect();
    s.view.achievement_db = Some(Arc::new(AchievementDb::new(rows, Vec::new(), criteria)));
    s.view.player_names.insert(0x2a, "Probe".into());
    s.run(
        r#"
        T = CreateFrame("GameTooltip", "T")
        CreateFrame("Frame", "Owner")
        local function cell(fs)
            if not fs:IsShown() then return "-" end
            local r, g, b = fs:GetTextColor()
            return format("%s=%02x%02x%02x", fs:GetText() or "",
                floor(r * 255 + 0.5), floor(g * 255 + 0.5), floor(b * 255 + 0.5))
        end
        -- The criteria lines, after the six of the head; the link marks its second criterion met.
        function criteria(id)
            T:SetOwner(Owner, "ANCHOR_PRESERVE")
            T:SetHyperlink("achievement:" .. id .. ":000000000000002A:0:0:0:-1:2:0:0:0")
            local out = {}
            for i = 7, T:NumLines() do
                out[#out + 1] = cell(_G["TTextLeft" .. i]) .. " " .. cell(_G["TTextRight" .. i])
            end
            return table.concat(out, "|")
        end
        "#,
    )
    .unwrap();
    for (id, lines) in [
        (6, "a=40c040 b=808080|c=808080 -"),
        (7, "a=808080 b=808080"),
        (8, "a=808080 b=40c040"),
        (9, "a=808080 b=40c040|c=808080 -"),
    ] {
        assert_eq!(
            s.eval::<String>(&format!("return criteria({id})")).unwrap(),
            lines,
            "achievement {id}"
        );
    }
}
