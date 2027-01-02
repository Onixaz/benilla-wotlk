//! The loading screen's tip of the day. 1.12's FrameXML only has the `showGameTips` option, so the
//! feature is engine-side: the glue's world entry picks a `GameTips.dbc` row for the screen and
//! writes the next index back to the `gameTip` CVar.
//!
//! Selection: `gameTip` holds the next index, not the shown one, so stored values run 1..=count and
//! never 0. The walk is sequential and wraps by clamping (`i < 0 || i >= count` gives 0), not by
//! modulo; `count <= 0` bails. `showGameTips` off skips the CVar write as well as the draw, so it
//! freezes the index; so does a nonzero first-login byte in the picked character's
//! `SMSG_CHAR_ENUM` entry (`0x4d9dfb`).
//!
//! Only the glue-to-world load shows a tip: the setter has one caller, and neither
//! `SMSG_TRANSFER_PENDING` arm sets it. The tip is picked at the entry raise and cleared only at
//! the dismiss, so a later raise such as the `SMSG_LOGIN_VERIFY_WORLD` snap keeps it.
//!
//! Layout (`0x40ab70`, `0x40ab8a`-`0x40ac2a`), laid out once per raise in window space and drawn
//! between the background and the progress bar: `a = aspect · 0.75` (`0x47bf9c`-`0x47bfa4`), wrap
//! width `515 / (a·1024)` of the window width (`515·H/768` px), left `W/2 - wrap/2`, bottom
//! `H·(0.1 + (1-a)/2)` for `a < 1` and `0.1·H` otherwise, font height `0.018·H`, line gap `0.005·H`;
//! `0xd7c8c8c8` ARGB with a black shadow at `(+0.001, -0.001)` of the window whose alpha is the
//! font colour's (`0x6c744b`-`0x6c7457`). The string batch's projection (`0x6c0ba0`) maps glyphs to
//! absolute window pixels, and the art viewport only clips them, so the loading screen's art area
//! clips the tip and never frames its layout. It is laid out through [`crate::ui_host::text`], the
//! client's font and pen law, so its size is known in the call that sets it.
//!
//! The `|cffffd100Tip:|r ` prefix and trailing `\r\n` are in the DBC data: the trailing breaks are
//! cut (`0x40ac70`) and the escapes are interpreted (flags bit `0x800` clear).

use bevy::prelude::*;

use benilla_formats::GameTipsCatalog;
use benilla_ui::script::{JustifyH, JustifyV, Outline, TextWrap};

use crate::ui_host::pass::UiQuad;
use crate::ui_host::text::{layout_text_quads, Justify, TextSeat, UiFontAtlas};
use benilla_ui::text::layout::FontSpec;

/// The wrap width's numerator and the reference width: `a · 1024` (`0x40abc2`), then
/// `515 /` that (`0x40abcb`), giving `515 / (a · 1024)` of the window width (`0x40abbd`-`0x40abd4`).
const TIP_WRAP_BASE: f32 = 515.0;
const TIP_REFERENCE_WIDTH: f32 = 1024.0;

/// The bottom margin's constant, added to the aspect offset at `0x40ac24`; `0x40aca8` is only the
/// bottom-justify argument (`push 0x2`).
const TIP_BOTTOM: f32 = 0.1;

/// The font height as a fraction of the window height (`0x40ab8a`).
const TIP_FONT_FRACTION: f32 = 0.018;

/// The line gap in the same units as the height (`0x40ac9a`).
const TIP_SPACING_FRACTION: f32 = 0.005;

/// The loading screen's font, the locale table's face for every Latin locale (`0xab63c8`).
const TIP_FONT: &str = "Fonts\\FRIZQT__.TTF";

/// The body colour `0xd7c8c8c8` (ARGB) and its shadow offset in window fractions; the shadow's
/// alpha is the font colour's (`0x6c744b`-`0x6c7457`).
const TIP_COLOR: [f32; 4] = [200.0 / 255.0, 200.0 / 255.0, 200.0 / 255.0, 215.0 / 255.0];
const TIP_SHADOW_OFFSET: f32 = 0.001;

/// The `showGameTips` switch and the `gameTip` cursor. `next` is an `i64` because the CVar can hold
/// anything; the reference clamps at read time, not at write time.
#[derive(Resource, Debug, Clone, Copy)]
pub(crate) struct GameTipSetting {
    pub(crate) show: bool,
    pub(crate) next: i64,
}

impl Default for GameTipSetting {
    fn default() -> Self {
        GameTipSetting {
            show: true,
            next: 0,
        }
    }
}

/// A laid-out tip and what it was laid out for: the art area that clips it, the window it occupies,
/// the font raster scale and the glyph cache's generation.
struct LaidTip {
    clip: Rect,
    window: Vec2,
    dpi: f32,
    generation: u64,
    quads: Vec<UiQuad>,
}

/// The tips table, the row the screen shows, and its glyphs as last laid out.
#[derive(Resource, Default)]
pub(crate) struct GameTips {
    /// `GameTips.dbc` in file order, the array.
    catalog: GameTipsCatalog,
    /// The row on screen; `None` with tips off, in-world, or with an empty table.
    shown: Option<String>,
    /// The shown row laid out, kept until the clip, the window, the font's dpi or the glyph cache
    /// moves.
    laid: Option<LaidTip>,
}

impl GameTips {
    /// The world entry's tip block: clamps the stored index and returns that row with the index to
    /// store (`shown + 1`); `None` for an empty table (`count <= 0` bails).
    fn take(&self, stored: i64) -> Option<(&str, u32)> {
        let count = self.catalog.len();
        if count == 0 {
            return None;
        }
        // The clamp is the wrap; the second range test is dead.
        let index = if stored < 0 || stored >= count as i64 {
            0
        } else {
            stored as usize
        };
        let tip = self.catalog.get(index)?;
        Some((tip, index as u32 + 1))
    }

    #[cfg(test)]
    pub(crate) fn shown(&self) -> Option<&str> {
        self.shown.as_deref()
    }

    fn show(&mut self, tip: Option<String>) {
        self.shown = tip;
        self.laid = None;
    }

    /// The shown tip's glyphs in `window`, clipped to `clip` (the loading screen's art area),
    /// shadow first: laid out in this call when the tip, the clip, the window, the font's dpi or
    /// the glyph cache moved, so a tip set this frame draws this frame. Empty with no tip.
    pub(crate) fn quads(&mut self, atlas: &UiFontAtlas, window: Vec2, clip: Rect) -> &[UiQuad] {
        let Some(tip) = self.shown.as_deref() else {
            return &[];
        };
        let generation = atlas.generation;
        let dpi = atlas.dpi();
        let stale = self.laid.as_ref().is_none_or(|laid| {
            (laid.clip, laid.window, laid.dpi, laid.generation) != (clip, window, dpi, generation)
        });
        if stale {
            self.laid = Some(LaidTip {
                clip,
                window,
                dpi,
                generation,
                quads: lay_out(atlas, tip, window, clip),
            });
        }
        self.laid.as_ref().map_or(&[], |l| l.quads.as_slice())
    }

    /// Show `tip` directly, for tests of the layout.
    #[cfg(test)]
    pub(crate) fn set_shown_for_test(&mut self, tip: Option<&str>) {
        self.shown = tip.map(str::to_string);
        self.laid = None;
    }
}

/// The tip's text as drawn: the data's trailing line breaks cut, as the reference cuts every
/// trailing `\r` and `\n` before the layout (`0x40ac70`).
fn body(tip: &str) -> &str {
    tip.trim_end_matches(['\r', '\n'])
}

/// The tip's rect in window space: `wrap = 515 / (a·1024)` of the window width, centred; its
/// bottom `0.1` of the height up, or `0.1 + (1 - a)/2` with `a = aspect·0.75 < 1`; its top the
/// window's, which a bottom-justified block never reaches.
pub(crate) fn tip_rect(window: Vec2) -> Rect {
    let (w, h) = (window.x, window.y);
    if w <= 0.0 || h <= 0.0 {
        return Rect::new(0.0, 0.0, 0.0, 0.0);
    }
    let a = (w / h) * 0.75;
    let wrap = TIP_WRAP_BASE / (a * TIP_REFERENCE_WIDTH) * w;
    let left = w * 0.5 - wrap * 0.5;
    let bottom = if a < 1.0 {
        TIP_BOTTOM + (1.0 - a) * 0.5
    } else {
        TIP_BOTTOM
    };
    Rect::new(left, 0.0, left + wrap, h - bottom * h)
}

/// The font height: `0.018` of the window height (`0x40ab8a`).
pub(crate) fn tip_font_px(window: Vec2) -> f32 {
    window.y * TIP_FONT_FRACTION
}

/// The tip laid out in window space and clipped to `clip` (the art screen's viewport) with the
/// client's font, the shadow's glyphs first so the stable sort keeps them under the body's
/// (`0x40ad0c`).
fn lay_out(atlas: &UiFontAtlas, tip: &str, window: Vec2, clip: Rect) -> Vec<UiQuad> {
    let h = window.y;
    let font = FontSpec {
        path: Some(TIP_FONT),
        height: Some(tip_font_px(window)),
        outline: Outline::None,
        alpha_gradient: None,
        spacing: h * TIP_SPACING_FRACTION,
        wrap: TextWrap::default(),
    };
    let justify = Justify {
        h: JustifyH::Left,
        v: JustifyV::Bottom,
    };
    let mut glyphs = layout_text_quads(
        &mut atlas.lock(),
        body(tip),
        tip_rect(window),
        TIP_COLOR,
        justify,
        0,
        font,
        TextSeat::Exact,
    );
    for q in &mut glyphs {
        q.clip = Some(clip);
    }
    // The reference's `(+x, −y)` in its y-up ortho is `(+x, +y)` on a y-down screen.
    let offset = window * TIP_SHADOW_OFFSET;
    let shadow = glyphs.iter().map(|q| UiQuad {
        rect: Rect {
            min: q.rect.min + offset,
            max: q.rect.max + offset,
        },
        color: [0.0, 0.0, 0.0, TIP_COLOR[3]],
        clip: Some(clip),
        ..q.clone()
    });
    shadow.chain(glyphs.iter().cloned()).collect()
}

pub(crate) struct GameTipPlugin;

/// The tip CVars' change callback. A hand-edited cursor lands verbatim; [`raise`] clamps it, as the
/// reference does.
pub(crate) fn on_cvar(
    ev: On<crate::runtime::cvars::CvarChanged>,
    mut setting: ResMut<GameTipSetting>,
) {
    match ev.key().as_str() {
        "showgametips" => setting.show = ev.flag(),
        "gametip" => setting.next = ev.num() as i64,
        _ => {}
    }
}

impl Plugin for GameTipPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(on_cvar);
        app.init_resource::<GameTips>()
            // Initialised here, not by the CVar host: [`on_cvar`] takes it as a plain `ResMut` and
            // panics without it.
            .init_resource::<GameTipSetting>()
            .add_systems(
                Startup,
                load_game_tips.after(benilla_assets::AssetSet::Open),
            )
            // After the loading screen's drive, which dismisses, and before its paint: the loading screen's layer (z 9.0, `0x40aa83`).
            .add_systems(
                PostUpdate,
                drop_dismissed_tip
                    .in_set(crate::ui_host::loading_screen::LoadingCoverLayer)
                    .after(crate::ui_host::loading_screen::drive_loading_screen)
                    .before(crate::ui_host::loading_screen::paint_loading_screen),
            );
    }
}

/// The world entry's tip, picked inside its call ahead of the raise and of `Config.wtf`'s save
/// (`0x4d9bd0`): the row at the `gameTip` cursor, which moves past it, once per entry; the loading
/// screen's paint draws it every frame ([`GameTips::quads`]).
pub(crate) fn pick_for_entry(world: &mut World) {
    let first_login = world
        .get_resource::<benilla_session::char_select::Roster>()
        .is_some_and(|r| r.pending_first_login() == Some(true));
    let Some(setting) = world.get_resource::<GameTipSetting>().copied() else {
        return;
    };
    let Some(mut tips) = world.get_resource_mut::<GameTips>() else {
        return;
    };
    let Some(next) = raise(&mut tips, setting.show, first_login, setting.next) else {
        return;
    };
    info!(
        "loading screen: tip {} of {} on screen",
        next - 1,
        tips.catalog.len()
    );
    // Only a shown tip moves the cursor, which persists through the registry.
    if let Some(mut setting) = world.get_resource_mut::<GameTipSetting>() {
        setting.next = i64::from(next);
    }
    if let Some(mut cvars) = world.get_resource_mut::<crate::runtime::cvars::Cvars>() {
        cvars.set("gameTip", &next.to_string());
    }
}

/// The dismiss takes its screen's tip with it.
pub(crate) fn drop_dismissed_tip(
    mut screen: ResMut<crate::ui_host::loading_screen::LoadingScreen>,
    mut tips: ResMut<GameTips>,
) {
    if screen.tip_dropped {
        screen.tip_dropped = false;
        clear(&mut tips);
    }
}

/// `GameTips.dbc`, loaded once off the patch chain with no reload path, as the reference does.
fn load_game_tips(mut tips: ResMut<GameTips>, assets: Option<Res<benilla_assets::WorldAssets>>) {
    let Some(assets) = assets else { return };
    use benilla_assets::LockRecover;
    let mut chain = assets.chain.lock_recover();
    match benilla_formats::load_game_tips(&mut chain) {
        Ok(cat) => {
            info!("loading screen: {} game tips", cat.len());
            tips.catalog = cat;
        }
        // A missing table is a loading screen with no tip, not a boot failure.
        Err(e) => warn!("GameTips.dbc unavailable — loading screens carry no tip: {e:#}"),
    }
}

/// Picks the row for a rising screen and returns the index to store. `show` is `showGameTips` and
/// `first_login` is the roster entry's nonzero first-login byte; either guard skips the tip and
/// the advance (`0x4d9dfb`, `0x4d9e04`).
pub(crate) fn raise(
    tips: &mut GameTips,
    show: bool,
    first_login: bool,
    stored: i64,
) -> Option<u32> {
    if !show || first_login {
        tips.show(None);
        return None;
    }
    match tips.take(stored).map(|(tip, next)| (tip.to_string(), next)) {
        Some((tip, next)) => {
            tips.show(Some(tip));
            Some(next)
        }
        None => {
            tips.show(None);
            None
        }
    }
}

/// The dismiss, the only thing that takes a tip down.
pub(crate) fn clear(tips: &mut GameTips) {
    tips.show(None);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tips(rows: &[&str]) -> GameTips {
        GameTips {
            catalog: GameTipsCatalog::from_tips(rows.iter().map(|s| (*s).to_string()).collect()),
            ..GameTips::default()
        }
    }

    /// A fresh `"0"` shows row 0 and stores 1.
    #[test]
    fn the_stored_index_is_the_next_one_not_the_shown_one() {
        let mut t = tips(&["a", "b", "c"]);
        assert_eq!(raise(&mut t, true, false, 0), Some(1));
        assert_eq!(t.shown(), Some("a"));
        assert_eq!(raise(&mut t, true, false, 1), Some(2));
        assert_eq!(t.shown(), Some("b"));
    }

    /// Past the count or negative restarts at row 0.
    #[test]
    fn the_clamp_is_the_wrap() {
        let mut t = tips(&["a", "b", "c"]);
        assert_eq!(raise(&mut t, true, false, 3), Some(1), "count wraps to 0");
        assert_eq!(t.shown(), Some("a"));
        assert_eq!(
            raise(&mut t, true, false, 900),
            Some(1),
            "far past, same clamp"
        );
        assert_eq!(raise(&mut t, true, false, -4), Some(1), "and negative");
    }

    /// Both guards suppress the tip and the advance.
    #[test]
    fn a_suppressed_tip_freezes_the_index() {
        let mut t = tips(&["a", "b", "c"]);
        assert_eq!(raise(&mut t, false, false, 1), None, "showGameTips off");
        assert_eq!(t.shown(), None);
        assert_eq!(raise(&mut t, true, true, 1), None, "first login");
        assert_eq!(t.shown(), None);
        // The next armed raise still reads 1.
        assert_eq!(raise(&mut t, true, false, 1), Some(2));
        assert_eq!(t.shown(), Some("b"));
    }

    /// The roster's first-login byte, not its level, gates the world entry's tip and cursor.
    #[test]
    fn first_login_skips_the_entry_tip_and_leaves_the_cursor() {
        use benilla_protocol::{messages, ServerPacket};
        use benilla_session::char_select::Roster;
        let mut world = World::new();
        world.init_resource::<crate::runtime::cvars::Cvars>();
        world.insert_resource(GameTipSetting {
            show: true,
            next: 1,
        });
        let stored = world
            .resource::<crate::runtime::cvars::Cvars>()
            .get("gameTip")
            .map(str::to_owned);
        world.insert_resource(tips(&["a", "b", "c"]));
        world.init_resource::<crate::ui_host::loading_screen::LoadingScreen>();
        // The very same level-1 character, with a nonzero first-login byte, then without it.
        let mut row = crate::glue::char_select::test_character(7, "New");
        for (byte, shown, next, cvar) in [
            (1, None, 1, stored.as_deref()),
            (0x80, None, 1, stored.as_deref()),
            (0, Some("b"), 2, Some("2")),
        ] {
            row.first_login = byte;
            let body = crate::net::io::fake::char_enum_body(std::slice::from_ref(&row));
            let ServerPacket::CharEnum { characters } =
                messages::parse_server(messages::opcode::SMSG_CHAR_ENUM, &body).unwrap()
            else {
                panic!("char enum")
            };
            world.insert_resource(Roster::with_pending_pick(characters, row.guid));
            crate::ui_host::loading_screen::raise_for_entry(&mut world);
            assert_eq!(world.resource::<GameTips>().shown(), shown);
            assert_eq!(world.resource::<GameTipSetting>().next, next);
            assert_eq!(
                world
                    .resource::<crate::runtime::cvars::Cvars>()
                    .get("gameTip"),
                cvar
            );
        }
    }

    /// An empty table bails (`count <= 0`) rather than showing a blank line.
    #[test]
    fn an_empty_table_shows_nothing() {
        let mut t = tips(&[]);
        assert_eq!(raise(&mut t, true, false, 0), None);
        assert_eq!(t.shown(), None);
    }

    /// Every trailing `\r` and `\n` goes (`0x40ac70`), two on one shipped tip; the markup stays for
    /// the layout to colour.
    #[test]
    fn the_trailing_breaks_go_and_the_markup_stays() {
        assert_eq!(
            body("|cffffd100Tip:|r Nearby questgivers.\r\n"),
            "|cffffd100Tip:|r Nearby questgivers."
        );
        assert_eq!(body("Two.\r\n\r\n"), "Two.");
        assert_eq!(body("None."), "None.");
    }

    /// The tip's rect is laid out in window space (`0x40ab70`): at 4:3 where `a = 1`, at 16:9
    /// with wide art (wrap 724 px, left 598), and at 1024² with normal art (wrap 687, left 169,
    /// font 18.4 px) where `a = 0.75 < 1` lifts the bottom to `0.1 + (1-a)/2`.
    #[test]
    fn the_rect_is_the_reference_numbers_in_window_space() {
        // 4:3, a = aspect · 0.75 = 1: wrap 515, left 254.5, bottom 0.1.
        let r = tip_rect(Vec2::new(1024.0, 768.0));
        assert!((r.width() - 515.0).abs() < 0.01, "515·H/768 = 515 px");
        assert!(
            (r.min.x - (1024.0 - 515.0) / 2.0).abs() < 0.01,
            "centred column"
        );
        assert!(
            (r.max.y - 768.0 * 0.9).abs() < 0.01,
            "0.1 of the window height up"
        );
        assert!((tip_font_px(Vec2::new(1024.0, 768.0)) - 768.0 * 0.018).abs() < 1e-4);

        // 16:9 with wide art (area 1728×1080): wrap 724 px, left 598.
        let window = Vec2::new(1920.0, 1080.0);
        let area = Rect::new(96.0, 0.0, 1824.0, 1080.0);
        let r = tip_rect(window);
        assert!((r.width() - 724.0).abs() < 1.0, "wrap {}", r.width());
        assert!((r.min.x - 598.0).abs() < 1.0, "left {}", r.min.x);
        assert!((r.max.y - 1080.0 * 0.9).abs() < 0.01, "16:9 bottom 0.1");
        assert!(area.contains(r.center()), "the clip is the wide art area");

        // 1024², normal art: a = 0.75, wrap 687, left 169, font 18.4, bottom lifted.
        let window = Vec2::new(1024.0, 1024.0);
        let r = tip_rect(window);
        assert!((r.width() - 686.67).abs() < 0.5, "wrap {}", r.width());
        assert!((r.min.x - 168.67).abs() < 0.5, "left {}", r.min.x);
        let bottom = 1024.0 * (0.1 + (1.0 - 0.75) * 0.5);
        assert!(
            (r.max.y - (1024.0 - bottom)).abs() < 0.5,
            "bottom offset {bottom}, max.y {}",
            r.max.y
        );
        assert!((tip_font_px(window) - 18.4).abs() < 0.05, "font 18.4 px");
    }

    /// The wrap is `515 / (a·1024)` of the window width (`0x40abbd`-`0x40abd4`, `515·H/768` px),
    /// and the bottom is the single constant `0.1` at `0x40ac24` plus the aspect offset.
    #[test]
    fn the_wrap_and_bottom_are_the_reference_formulas() {
        for (w, h) in [
            (1024.0, 768.0),
            (1920.0, 1080.0),
            (1440.0, 1080.0),
            (1024.0, 1024.0),
            (1280.0, 1024.0),
        ] {
            let window = Vec2::new(w, h);
            let a = (w / h) * 0.75;
            let r = tip_rect(window);
            let wrap = TIP_WRAP_BASE / (a * TIP_REFERENCE_WIDTH) * w;
            assert!(
                (wrap - 515.0 * h / 768.0).abs() < 1e-3,
                "{w}x{h}: 515·H/768"
            );
            assert!(
                (r.width() - wrap).abs() < 1e-3,
                "{w}x{h}: wrap {}",
                r.width()
            );
            assert!(
                (r.min.x - (w * 0.5 - wrap * 0.5)).abs() < 1e-3,
                "{w}x{h}: left {}",
                r.min.x
            );
            let bottom = TIP_BOTTOM + if a < 1.0 { (1.0 - a) * 0.5 } else { 0.0 };
            assert!(
                (r.max.y - (h - bottom * h)).abs() < 1e-3,
                "{w}x{h}: bottom {}",
                r.max.y
            );
        }
    }

    /// The world entry picks its tip inside the call and moves the cursor with it, ahead of the
    /// save its caller makes; a later raise keeps the line and only the dismiss takes it down.
    #[test]
    fn the_entry_picks_its_tip_and_moves_the_cursor_inside_the_call() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<crate::runtime::cvars::Cvars>();
        app.init_resource::<GameTipSetting>();
        app.insert_resource(tips(&["|cffffd100Tip:|r Talk to the innkeeper.\r\n"]));
        app.init_resource::<crate::ui_host::loading_screen::LoadingScreen>();
        app.add_systems(Update, drop_dismissed_tip);
        // A dismiss just ahead of the entry, whose mark the entry's own tip outlives.
        app.world_mut()
            .resource_mut::<crate::ui_host::loading_screen::LoadingScreen>()
            .tip_dropped = true;
        crate::ui_host::loading_screen::raise_for_entry(app.world_mut());
        let shown = |app: &App| {
            app.world()
                .resource::<GameTips>()
                .shown()
                .map(str::to_string)
        };
        assert_eq!(
            shown(&app).as_deref(),
            Some("|cffffd100Tip:|r Talk to the innkeeper.\r\n")
        );
        assert_eq!(app.world().resource::<GameTipSetting>().next, 1);
        assert_eq!(
            app.world()
                .resource::<crate::runtime::cvars::Cvars>()
                .get("gameTip"),
            Some("1")
        );
        app.update();
        assert!(shown(&app).is_some());
        app.world_mut()
            .resource_mut::<crate::ui_host::loading_screen::LoadingScreen>()
            .tip_dropped = true;
        app.update();
        assert_eq!(shown(&app), None);
        assert_eq!(app.world().resource::<GameTipSetting>().next, 1);
    }

    /// A tip set in the frame's paint has its size in that call, one line and wrapped, at 4:3 and
    /// 16:9: bottom-justified on the bar's top, inside its column, in the client's face.
    #[test]
    fn a_tip_set_this_frame_has_its_size_this_frame() {
        benilla_formats::wow_data_or_skip!();
        let atlas = UiFontAtlas::for_test(1.0).expect("the client faces open");
        let short = "|cffffd100Tip:|r Talk to the innkeeper.\r\n";
        let long = "|cffffd100Tip:|r You can hold down the right mouse button to turn your \
                    character and move the camera, and hold both buttons down to run forward \
                    while steering with the mouse, which many players find easier.\r\n";
        for (w, h) in [(1024.0, 768.0), (1920.0, 1080.0)] {
            let window = Vec2::new(w, h);
            // The 4:3 art box, height-fit and centred, as the loading screen clips to it.
            let bw = h * 4.0 / 3.0;
            let area = Rect::new((w - bw) * 0.5, 0.0, (w + bw) * 0.5, h);
            let column = tip_rect(window);
            let line = tip_font_px(window);
            for (tip, wrapped) in [(short, false), (long, true)] {
                let mut t = tips(&[tip]);
                raise(&mut t, true, false, 0);
                let glyphs = t.quads(&atlas, window, area).to_vec();
                assert!(!glyphs.is_empty(), "{w}x{h}: laid out in the call");
                assert!(glyphs.iter().all(|q| q.clip == Some(area)));
                // The body's half, the shadow's being the first.
                let body = &glyphs[glyphs.len() / 2..];
                let ink = body.iter().fold(body[0].rect, |b, q| b.union(q.rect));
                assert!(
                    ink.min.x >= column.min.x - 1.0,
                    "{w}x{h}: left in its column"
                );
                assert!(
                    ink.max.x <= column.max.x + 1.0,
                    "{w}x{h}: within its wrap width"
                );
                assert!(ink.max.y <= column.max.y + 1.0, "{w}x{h}: on the bar's top");
                assert!(ink.max.y > column.max.y - line, "{w}x{h}: bottom-justified");
                assert_eq!(
                    ink.height() > 2.0 * line,
                    wrapped,
                    "{w}x{h}: {} lines",
                    if wrapped { "several" } else { "one" }
                );
                let shadow = &glyphs[..glyphs.len() / 2];
                assert!(
                    shadow
                        .iter()
                        .all(|q| q.color == [0.0, 0.0, 0.0, TIP_COLOR[3]]),
                    "the shadow's alpha is the font colour's 215/255"
                );
                let offset = shadow[0].rect.min - body[0].rect.min;
                let want = window * TIP_SHADOW_OFFSET;
                assert!(
                    (offset - want).abs().max_element() < 1e-3,
                    "the shadow's offset: {offset} against {want}"
                );
            }
        }
    }

    /// A font-raster scale change with the same logical size lays the tip out again instead of
    /// keeping old-DPI glyphs.
    #[test]
    fn a_dpi_change_re_lays_the_tip_out() {
        benilla_formats::wow_data_or_skip!();
        let atlas = UiFontAtlas::for_test(1.0).expect("the client faces open");
        let mut t = tips(&["|cffffd100Tip:|r Talk to the innkeeper.\r\n"]);
        raise(&mut t, true, false, 0);
        let window = Vec2::new(1024.0, 768.0);
        let clip = Rect::new(0.0, 0.0, 1024.0, 768.0);
        let at_one = t.quads(&atlas, window, clip).to_vec();
        assert!(!at_one.is_empty());
        atlas.set_dpi_for_test(2.0);
        let at_two = t.quads(&atlas, window, clip).to_vec();
        assert!(at_two != at_one, "the dpi change re-lays the glyphs out");
    }
}
