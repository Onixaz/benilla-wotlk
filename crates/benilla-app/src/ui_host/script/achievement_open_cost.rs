//! Measurement (#347): where the first `ToggleAchievementFrame()` spends its time.

use std::sync::Arc;
use std::time::Instant;

use benilla_ui::script::{AchievementDb, AchievementUpdate, CriteriaWire, WowDate};

use crate::frames::achievement::book_view::BookView;

#[test]
#[ignore = "measurement"]
fn achievement_first_open_cost() {
    benilla_formats::wow_data_or_skip!();
    let _l = crate::runtime::local_state::test_env::ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let data = benilla_formats::wow_data().expect("install");
    let mut chain = benilla_formats::open_chain(&data).unwrap();
    let catalog = benilla_formats::load_achievement_catalog(&mut chain).unwrap();
    // A seasoned character: every third real achievement earned, a criterion per achievement.
    let earned: Vec<(u32, u32)> = catalog
        .achievements
        .iter()
        .filter(|a| a.faction == -1 && a.category > 0)
        .step_by(3)
        .map(|a| (a.id, WowDate::from_date(0, 2, 9).0))
        .collect();
    let criteria: Vec<CriteriaWire> = catalog
        .criteria
        .iter()
        .step_by(2)
        .map(|c| CriteriaWire {
            id: c.id,
            counter: 1,
            date: WowDate::from_date(0, 1, 9).0,
            ..Default::default()
        })
        .collect();
    eprintln!(
        "rows {} criteria {} earned {} criteria held {}",
        catalog.achievements.len(),
        catalog.criteria.len(),
        earned.len(),
        criteria.len()
    );
    let db: Arc<AchievementDb> = Arc::new(crate::frames::achievement::db_of(catalog));
    let (mut s, _f) = super::layer_tests::production_load_with("achcost", false, "", |_| {});
    let mut view = BookView::new(db);
    view.apply(
        &mut s,
        AchievementUpdate::List {
            achievements: earned,
            criteria,
            now: 0,
        },
    );
    s.resolve();
    let _ = s.extract();
    let _ = s.take_errors();

    let t0 = Instant::now();
    let now = s
        .lua()
        .create_function(move |_, ()| Ok(t0.elapsed().as_secs_f64() * 1000.0))
        .unwrap();
    s.lua().globals().set("__now", now).unwrap();
    // Every engine verb with "Achievement", "Category" or "Criteria" in its name, timed and counted.
    s.run(
        r#"PROF = {}
        local wrap = {}
        for k, v in pairs(_G) do
            if type(v) == "function" and (k:find("Achievement") or k:find("Category") or k:find("Criteria") or k:find("Statistic"))
               and not k:find("^AchievementFrame") and not k:find("^Achievement[A-Z][a-z]+_") then
                wrap[k] = v
            end
        end
        local function timed(name, f)
            return function(...)
                local t = __now()
                local r = { f(...) }
                local p = PROF[name] or { n = 0, ms = 0 }
                p.n = p.n + 1 p.ms = p.ms + (__now() - t)
                PROF[name] = p
                return unpack(r)
            end
        end
        for k, f in pairs(wrap) do _G[k] = timed(k, f) end
        for _, k in ipairs({ "CreateFrame", "HybridScrollFrame_CreateButtons" }) do
            _G[k] = timed(k, _G[k])
        end
        -- Every widget method on the shared frame, texture and fontstring tables.
        local seen = {}
        local probe = CreateFrame("Button")
        for tag, obj in pairs({ f = probe, t = probe:CreateTexture(), s = probe:CreateFontString(),
                                sf = CreateFrame("ScrollFrame"), sl = CreateFrame("Slider"),
                                fr = CreateFrame("Frame") }) do
            local m = getmetatable(obj).__index
            if type(m) == "table" and not seen[m] then
                seen[m] = true
                for k, f in pairs(m) do
                    if type(f) == "function" then m[k] = timed(tag .. ":" .. k, f) end
                end
            end
        end"#,
    )
    .unwrap();

    let lap = |label: &str, at: &mut Instant| {
        eprintln!("{label}: {:.2} ms", at.elapsed().as_secs_f64() * 1000.0);
        *at = Instant::now();
    };
    let meters = |s: &benilla_ui::script::UiScript| {
        (
            s.layout_derivations(),
            s.layout_solves(),
            s.layout_rounds(),
            s.layout_gate_walks(),
        )
    };
    let m0 = meters(&s);
    let mut at = Instant::now();
    view.lend(&mut s, |s| s.run("LoadAddOn('Blizzard_AchievementUI')"))
        .unwrap();
    lap("LoadAddOn", &mut at);
    let m1 = meters(&s);
    eprintln!(
        "LoadAddOn layout: {} derivations, {} solves, {} rounds, {} gate walks",
        m1.0 - m0.0,
        m1.1 - m0.1,
        m1.2 - m0.2,
        m1.3 - m0.3
    );
    let load_report: String = s
        .eval(
            r#"local t = {}
            for k, p in pairs(PROF) do t[#t + 1] = { k, p.n, p.ms } end
            table.sort(t, function(a, b) return a[3] > b[3] end)
            local out = {}
            for i = 1, math.min(25, #t) do out[#out + 1] = string.format("  %-40s %6d calls %8.2f ms", t[i][1], t[i][2], t[i][3]) end
            PROF = {}
            return table.concat(out, "\n")"#,
        )
        .unwrap();
    eprintln!("load methods:\n{load_report}");
    at = Instant::now();
    view.lend(&mut s, |s| s.run("ToggleAchievementFrame()"))
        .unwrap();
    lap("first toggle", &mut at);
    s.resolve();
    lap("resolve", &mut at);
    let _ = s.extract();
    lap("extract", &mut at);
    view.lend(&mut s, |s| s.tick(0.016));
    lap("tick", &mut at);
    let report: String = s
        .eval(
            r#"local t = {}
            for k, p in pairs(PROF) do t[#t + 1] = { k, p.n, p.ms } end
            table.sort(t, function(a, b) return a[3] > b[3] end)
            local out = {}
            for i = 1, math.min(15, #t) do out[#out + 1] = string.format("%-40s %6d calls %8.2f ms", t[i][1], t[i][2], t[i][3]) end
            return table.concat(out, "\n")"#,
        )
        .unwrap();
    eprintln!("{report}");
    view.lend(&mut s, |s| s.run("PROF = {} ToggleAchievementFrame()"))
        .unwrap();
    lap("close", &mut at);
    view.lend(&mut s, |s| s.run("ToggleAchievementFrame()"))
        .unwrap();
    lap("second toggle", &mut at);
    eprintln!("errors: {:?}", s.take_errors().len());
}
