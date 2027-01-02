//! TellMeWhen, DragonUI, Bartender4 and QuestHelper from the 3.3.5a addon corpus, each driven as a
//! player drives it. Bartender4 and QuestHelper embed every library they use and run in the addon
//! harness's VM, one addon and its dependencies ([`crate::dev::addon_harness::probe`],
//! [`crate::dev::addon_harness::survey`]). DragonUI and TellMeWhen run through the client's own walk
//! ([`super::corpus_seat`]): DragonUI's minimap module needs the stock `Blizzard_TimeManager`
//! loaded off the chain, and TellMeWhen ships no `CallbackHandler-1.0` of its own, so it runs beside
//! Bagnon in one Lua state, as on a client with any other Ace3 addon installed.

use std::path::{Path, PathBuf};

use benilla_formats::addon_corpus_or_skip as corpus_or_skip;
use benilla_ui::script::{QuadContent, UiScript};

use crate::dev::addon_harness::probe::{probe, ProbeOutcome, Step};
use crate::dev::addon_harness::{survey, AddonReport, Drew, Used};

use super::corpus_seat::{centre_of, seat};

/// One addon of the corpus alone in a throwaway AddOns root, for a survey row of its own; cleaned
/// up on drop even if a test panics.
struct OneAddon(PathBuf);

impl OneAddon {
    fn new(corpus: &Path, name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "benilla-corpus-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(corpus.join(name), root.join(name)).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(corpus.join(name), root.join(name)).unwrap();
        Self(root)
    }

    /// The survey's row for the addon.
    fn row(&self, name: &str) -> AddonReport {
        survey(&self.0)
            .into_iter()
            .find(|r| r.name == name)
            .unwrap_or_else(|| panic!("{name} was not surveyed"))
    }
}

impl Drop for OneAddon {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `name` loaded out of the corpus as the survey loads it, the session start driven, then
/// `steps`; the answers in order.
fn probed(corpus: &Path, name: &str, steps: &[Step]) -> (ProbeOutcome, Vec<String>) {
    let out = probe(corpus, name, steps).unwrap_or_else(|| panic!("{name} has no manifest"));
    let answers = out.answers.iter().map(|(_, a)| a.clone()).collect();
    (out, answers)
}

fn eval(chunk: &str) -> Step {
    Step::Eval(chunk.to_string())
}

// ── Bartender4 4.4.2 ──

/// Bartender4 hides the stock action bar and draws its own, whose first button shows the seated
/// action's icon. Its stance-bar options name each stance by `GetSpellInfo(id)`
/// (`Bartender4/StateBar.lua:56-70`), which answers off the spell DBC from load on.
#[test]
fn bartender4_replaces_the_main_action_bar() {
    benilla_formats::wow_data_or_skip!();
    let corpus = corpus_or_skip!();
    let (out, answers) = probed(
        &corpus,
        "Bartender4",
        &[
            eval("return MainMenuBar:IsShown() and true or false"),
            eval("return BT4Bar1:IsVisible() and true or false"),
            eval("return BT4Button1Icon:GetTexture()"),
            eval("return (GetSpellInfo(2458))"),
        ],
    );
    assert!(out.load_errors.is_empty(), "{:#?}", out.load_errors);
    assert!(out.session_errors.is_empty(), "{:#?}", out.session_errors);
    assert_eq!(
        answers,
        [
            "= false",
            "= true",
            "= Interface\\Icons\\Ability_SteelMelee",
            "= Berserker Stance",
        ],
        "the stock bar hidden, Bartender4's bar up with the seated action's icon, and the stance \
         names its state options read"
    );
}

/// Bartender4's bar survives being used: a nil stance name fails AceConfig's validation of its
/// options table on the first click that opens them.
#[test]
fn bartender4_survives_being_used() {
    benilla_formats::wow_data_or_skip!();
    let corpus = corpus_or_skip!();
    let row = OneAddon::new(&corpus, "Bartender4").row("Bartender4");
    assert_eq!(row.render.drew(), Drew::Own, "{:?}", row.render.frames);
    assert!(
        row.render.frames.iter().any(|f| f == "BT4Button1"),
        "the bar's first button is what it draws: {:?}",
        row.render.frames
    );
    assert_eq!(
        row.used.verdict(),
        Used::Survived,
        "driven={} errors={:#?}",
        row.used.driven,
        row.used.errors
    );
}

// ── QuestHelper 1.4.1 ──

/// QuestHelper finishes its timesliced start-up (`QuestHelper/main.lua:413-689`): the slice sizes
/// every zone through Astrolabe off `GetMapContinents`/`GetMapZones`, which answer from load, and
/// asserts on the answer into `QuestHelper_Errors`, never into the error handler. Its package lists
/// one file it does not ship, which the reference logs and carries on from.
#[test]
fn questhelper_finishes_its_startup() {
    benilla_formats::wow_data_or_skip!();
    let corpus = corpus_or_skip!();
    let mut steps: Vec<Step> = (0..20).map(|_| Step::Tick(0.1)).collect();
    steps.extend([
        eval("return QuestHelper_Loadtime.init3_end ~= nil"),
        eval(
            "local n = 0 for _, e in ipairs(QuestHelper_Errors.crash or {}) do n = n + 1 end \
             return n",
        ),
        eval("return QuestHelperQuestWatchFrame:IsVisible() and true or false"),
    ]);
    let (out, answers) = probed(&corpus, "QuestHelper", &steps);
    assert!(
        out.load_errors.iter().all(
            |e| e.contains("LibRangeCheck-2.0\\CallbackHandler-1.0") && e.contains("not found")
        ),
        "only the package's own missing file: {:#?}",
        out.load_errors
    );
    assert!(out.session_errors.is_empty(), "{:#?}", out.session_errors);
    let ticks_clean = answers[..20].iter().all(|a| a == "= no errors");
    assert!(ticks_clean, "the start-up ticks raised: {answers:#?}");
    assert_eq!(
        &answers[20..],
        ["= true", "= 0", "= true"],
        "the preinit slice reached its end, logged no crash, and the tracker is up"
    );
}

// ── DragonUI 3.0 ──

/// DragonUI loads and starts clean through the client's walk: every file it lists reads its addon's
/// private table off `...` (`DragonUI/core.lua:3`), and its minimap module re-anchors the stock
/// clock (`DragonUI/modules/minimap.lua:1122-1126`), which `Blizzard_TimeManager` builds when the
/// Display panel's clock option loads it at login (`InterfaceOptionsPanels.lua:578-582`).
#[test]
fn dragonui_loads_and_starts_clean() {
    benilla_formats::wow_data_or_skip!();
    let root = corpus_or_skip!();
    let (s, load_errors) = seat(&root, &["DragonUI"], |_| {});
    assert!(load_errors.is_empty(), "{load_errors:#?}");
    assert!(s.errors().is_empty(), "{:#?}", s.errors());
    assert_eq!(
        s.eval::<(String, String, bool)>(
            "return type(DragonUI), type(DragonUI.core), IsAddOnLoaded('Blizzard_TimeManager') == 1"
        )
        .unwrap(),
        ("table".into(), "table".into(), true)
    );
}

// ── TellMeWhen ──

/// TellMeWhen beside Bagnon, whose embedded `CallbackHandler-1.0` its AceConfig needs; Bagnon loads
/// first in directory order.
const TELLMEWHEN_SET: &[&str] = &["Bagnon", "TellMeWhen"];

/// A first login with TellMeWhen: its saved table is empty, so it writes the defaults, group 1
/// enabled and unlocked (`TellMeWhen.lua:1348-1376`).
fn tellmewhen(root: &Path) -> UiScript {
    let (s, load_errors) = seat(root, TELLMEWHEN_SET, |_| {});
    assert!(load_errors.is_empty(), "{load_errors:#?}");
    assert!(s.errors().is_empty(), "{:#?}", s.errors());
    s
}

/// Whether the named frame is on screen.
fn shown(s: &UiScript, name: &str) -> bool {
    s.eval::<bool>(&format!(
        "local f = getglobal(\"{name}\") return f ~= nil and f:IsVisible() and true or false"
    ))
    .unwrap()
}

/// Unlocked, group 1 shows its default one row of four icons (`TellMeWhen.lua:57-68`); the seven
/// disabled groups stay hidden. A default icon is a spell cooldown with no spell named, so its
/// texture is cleared (`TellMeWhen.lua:1186-1190`) and only its dialog-box backdrop paints
/// (`TellMeWhen.lua:157-161`).
#[test]
fn tellmewhen_shows_its_first_group_unlocked_at_first_login() {
    benilla_formats::wow_data_or_skip!();
    let root = corpus_or_skip!();
    let mut s = tellmewhen(&root);

    assert!(shown(&s, "TellMeWhen_Group1"), "group 1 is enabled");
    for i in 1..=4 {
        assert!(shown(&s, &format!("TellMeWhen_Group1_Icon{i}")), "icon {i}");
    }
    assert!(
        !shown(&s, "TellMeWhen_Group1_Icon5"),
        "one row of four: no fifth icon"
    );
    for g in 2..=8 {
        assert!(
            !shown(&s, &format!("TellMeWhen_Group{g}")),
            "group {g} is off"
        );
    }
    s.resolve();
    let painted = |needle: &str| {
        s.extract()
            .iter()
            .filter(|q| {
                matches!(&q.content, QuadContent::Texture { path: Some(p), .. }
                         if p.contains(needle))
                    && s.target_owner_name(q.target)
                        .is_some_and(|n| n.starts_with("TellMeWhen_Group1_Icon"))
            })
            .count()
    };
    assert_eq!(
        painted("UI-DialogBox-Background"),
        4,
        "each icon paints its backdrop"
    );
    assert_eq!(painted("INV_Misc"), 0, "an unset icon's texture is cleared");
    assert_eq!(
        s.eval::<Option<String>>("return TellMeWhen_Group1_Icon1Texture:GetTexture()")
            .unwrap(),
        None
    );
}

/// An icon's hover explains the addon (`TellMeWhen.lua:766-771`) and its right button opens the
/// icon's settings menu (`TellMeWhen.lua:773-780`).
#[test]
fn a_tellmewhen_icon_hovers_and_opens_its_menu() {
    benilla_formats::wow_data_or_skip!();
    let root = corpus_or_skip!();
    let mut s = tellmewhen(&root);

    let (x, y) = centre_of(&mut s, "TellMeWhen_Group1_Icon1");
    s.mouse_move(x, y);
    assert!(
        s.eval::<bool>(
            "return GameTooltip:IsOwned(TellMeWhen_Group1_Icon1) and GameTooltip:IsShown()"
        )
        .unwrap(),
        "the tooltip belongs to the hovered icon and is up: over {:?}, owner {:?}",
        s.hit_test_name(x, y),
        s.eval::<Option<String>>(
            "local o = GameTooltip:GetOwner() return o and (o:GetName() or tostring(o))"
        )
    );
    assert_eq!(
        s.eval::<String>("return GameTooltipTextLeft1:GetText()")
            .unwrap(),
        "TellMeWhen"
    );

    s.mouse_button(x, y, "RightButton", true);
    s.mouse_button(x, y, "RightButton", false);
    assert!(
        s.eval::<bool>("return DropDownList1:IsShown()").unwrap(),
        "the right button opens the icon's menu"
    );
    assert!(s.errors().is_empty(), "{:#?}", s.errors());
}

/// `/tmw` toggles the lock (`TellMeWhen.lua:1258-1266`): locked, an icon with no settings hides and
/// the group's resize grip with it; unlocked again, they return.
#[test]
fn the_tmw_command_locks_the_icons_away_and_back() {
    benilla_formats::wow_data_or_skip!();
    let root = corpus_or_skip!();
    let mut s = tellmewhen(&root);

    s.run("SlashCmdList.TELLMEWHEN(\"\")").expect("/tmw");
    s.resolve();
    for i in 1..=4 {
        assert!(
            !shown(&s, &format!("TellMeWhen_Group1_Icon{i}")),
            "locked, unset icon {i} hides"
        );
    }
    assert!(
        !s.eval::<bool>("return TellMeWhen_Group1.resize:IsVisible() and true or false")
            .unwrap(),
        "locked, the resize grip hides"
    );

    s.run("SlashCmdList.TELLMEWHEN(\"\")").expect("/tmw");
    s.resolve();
    for i in 1..=4 {
        assert!(
            shown(&s, &format!("TellMeWhen_Group1_Icon{i}")),
            "unlocked, icon {i} is back"
        );
    }
    assert!(s.errors().is_empty(), "{:#?}", s.errors());
}
