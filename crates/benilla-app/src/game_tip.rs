//! The loading screen's tip of the day. 1.12's FrameXML only has the `showGameTips` option, so the
//! feature is engine-side: the glue's world entry picks a `GameTips.dbc` row for the screen and
//! writes the next index back to the `gameTip` CVar.
//!
//! Selection: `gameTip` holds the next index, not the shown one, so stored values run 1..=count and
//! never 0. The walk is sequential and wraps by clamping (`i < 0 || i >= count` gives 0), not by
//! modulo; `count <= 0` bails. `showGameTips` off skips the CVar write as well as the draw, so it
//! freezes the index; so does `[selChar+0x10a]`, which the reference sets when `SMSG_CHAR_ENUM`
//! reports level 0 (unreachable against vmangos, honoured anyway).
//!
//! Only the glue-to-world load shows a tip: the setter has one caller, and neither
//! `SMSG_TRANSFER_PENDING` arm sets it. The tip is picked at the entry raise and cleared only at
//! the dismiss, so a later raise such as the `SMSG_LOGIN_VERIFY_WORLD` snap keeps it.
//!
//! Layout (`0x40ab70`), laid out once per raise and drawn between the background and the progress
//! bar, in the screen's `[0,1]` ortho: scale and wrap width `s = 515 / (a·1024)`, where `a` is
//! aspect × 0.75; position `(0.5 − s·0.5, 0.1 + yoff)`, left-justified and bottom-justified, height
//! 0.018 and line gap 0.005; `0xd7c8c8c8` ARGB with an opaque black shadow at `(+0.001, −0.001)`.
//! It is laid out through [`crate::ui_text`], the client's font and pen law, so its size is known
//! in the call that sets it. In a height-fit 4:3 box the `a` cancels, so the box gives the
//! reference's numbers at every aspect:
//!
//! ```text
//! ref wrap  = s·W          = 515·W / (a·1024)          = 515·H / (1024·0.75) = 0.6706·H
//! our wrap  = s₁·(4H/3)    = (515/1024)·(4H/3)                               = 0.6706·H
//! ref left  = (0.5 − s/2)·W                                   = 0.5·W − 0.3353·H
//! our left  = (W − 4H/3)/2 + (0.5 − s₁/2)·(4H/3)              = 0.5·W − 0.3353·H
//! ```
//!
//! `yoff` is `(1 − a)·0.5` only for `a < 1`, zero on any window at least 4:3 wide. Narrower than
//! 4:3 the loading screen's box overflows where the reference letterboxes top and bottom, so the
//! whole screen differs there, the tip with it.
//!
//! The `|cffffd100Tip:|r ` prefix and trailing `\r\n` are in the DBC data: the trailing breaks are
//! cut (`0x40ac70`) and the escapes are interpreted (flags bit `0x800` clear).

use bevy::prelude::*;

use benilla_formats::GameTipsCatalog;
use benilla_ui::script::{JustifyH, JustifyV, Outline, TextWrap};

use crate::ui_pass::UiQuad;
use crate::ui_text::{layout_text_quads, FontSpec, Justify, TextSeat, UiFontAtlas};

/// `s` at `a = 1`, the 4:3 box this draws into: the text's scale and also its wrap width (the
/// reference passes `s` for both). Not a FrameXML length: the reference divides `G44` back out, so
/// the FrameXML-unit helper would be off by 1.25 at 4:3.
const TIP_SCALE: f32 = 515.0 / 1024.0;

/// The block's bottom from the bottom of the `[0,1]` ortho, bottom-justified (`0x40aca8`). The
/// reference builds it as `0.05·0.5 + 0.075`, the progress bar's top edge, so the block sits on
/// the bar.
const TIP_BOTTOM: f32 = 0.1;

/// The font height as a fraction of the viewport height. In the reference's `0.018 · k` the `k` is
/// a unit conversion, not part of the size: height over diagonal (its twin is width over diagonal),
/// the diagonal-normalized units the reference's text works in. Applying its shipped `.data` value,
/// 0.6, would shrink the line.
const TIP_FONT_FRACTION: f32 = 0.018;

/// The line gap in the same units as the height (`0x40ac9a`).
const TIP_SPACING_FRACTION: f32 = 0.005;

/// The loading screen's font, the locale table's face for every Latin locale (`0xab63c8`).
const TIP_FONT: &str = "Fonts\\FRIZQT__.TTF";

/// The body colour `0xd7c8c8c8` (ARGB) and its shadow offset, in the same `[0,1]` space.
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

/// The tips table, the row the screen shows, and its glyphs as last laid out.
#[derive(Resource, Default)]
pub(crate) struct GameTips {
    /// `GameTips.dbc` in file order, the array.
    catalog: GameTipsCatalog,
    /// The row on screen; `None` with tips off, in-world, or with an empty table.
    shown: Option<String>,
    /// The shown row laid out, with the box and the glyph cache's generation it was laid out
    /// for, kept until any of the three moves.
    laid: Option<(Rect, u64, Vec<UiQuad>)>,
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

    /// The shown tip's glyphs in `area`, the loading screen's 4:3 box in logical px, shadow first:
    /// laid out in this call when the tip, the box or the glyph cache moved, so a tip set this
    /// frame draws this frame. Empty with no tip.
    pub(crate) fn quads(&mut self, atlas: &UiFontAtlas, area: Rect) -> &[UiQuad] {
        let Some(tip) = self.shown.as_deref() else {
            return &[];
        };
        let generation = atlas.generation;
        if self
            .laid
            .as_ref()
            .is_none_or(|(at, g, _)| (*at, *g) != (area, generation))
        {
            self.laid = Some((area, generation, lay_out(atlas, tip, area)));
        }
        self.laid.as_ref().map_or(&[], |(.., q)| q.as_slice())
    }
}

/// The tip's text as drawn: the data's trailing line breaks cut, as the reference cuts every
/// trailing `\r` and `\n` before the layout (`0x40ac70`).
fn body(tip: &str) -> &str {
    tip.trim_end_matches(['\r', '\n'])
}

/// The tip's rect in `area`: `s` wide at `0.5 − s/2`, its bottom [`TIP_BOTTOM`] up, its top the
/// box's, which a bottom-justified block never reaches.
pub(crate) fn tip_rect(area: Rect) -> Rect {
    let (w, h) = (area.width(), area.height());
    let left = area.min.x + (0.5 - TIP_SCALE * 0.5) * w;
    Rect::new(
        left,
        area.min.y,
        left + TIP_SCALE * w,
        area.max.y - TIP_BOTTOM * h,
    )
}

/// The tip laid out in `area` with the client's font, the shadow's glyphs first so the stable sort
/// keeps them under the body's (`0x40ad0c`).
fn lay_out(atlas: &UiFontAtlas, tip: &str, area: Rect) -> Vec<UiQuad> {
    let h = area.height();
    let font = FontSpec {
        path: Some(TIP_FONT),
        height: Some(h * TIP_FONT_FRACTION),
        outline: Outline::None,
        alpha_gradient: None,
        spacing: h * TIP_SPACING_FRACTION,
        wrap: TextWrap::default(),
    };
    let justify = Justify {
        h: JustifyH::Left,
        v: JustifyV::Bottom,
    };
    let glyphs = layout_text_quads(
        &mut atlas.lock(),
        body(tip),
        tip_rect(area),
        TIP_COLOR,
        justify,
        0,
        font,
        TextSeat::Exact,
    );
    // The reference's `(+x, −y)` in its y-up ortho is `(+x, +y)` on a y-down screen.
    let offset = Vec2::new(area.width(), h) * TIP_SHADOW_OFFSET;
    let shadow = glyphs.iter().map(|q| UiQuad {
        rect: Rect {
            min: q.rect.min + offset,
            max: q.rect.max + offset,
        },
        color: [0.0, 0.0, 0.0, 1.0],
        ..q.clone()
    });
    shadow.chain(glyphs.iter().cloned()).collect()
}

pub(crate) struct GameTipPlugin;

/// The tip CVars' change callback. A hand-edited cursor lands verbatim; [`raise`] clamps it, as the
/// reference does.
pub(crate) fn on_cvar(ev: On<crate::cvars::CvarChanged>, mut setting: ResMut<GameTipSetting>) {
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
            // After the loading screen's drive, which sets the edge this reads, and before its
            // paint: the loading screen's layer (z 9.0, `0x40aa83`).
            .add_systems(
                PostUpdate,
                drive_game_tip
                    .in_set(crate::loading_screen::LoadingCoverLayer)
                    .after(crate::loading_screen::drive_loading_screen)
                    .before(crate::loading_screen::paint_loading_screen),
            );
    }
}

/// Takes the raise's tip edge: the reference picks the row in the world entry and lays it out once
/// per raise; the loading screen's paint draws it every frame ([`GameTips::quads`]).
fn drive_game_tip(
    mut screen: ResMut<crate::loading_screen::LoadingScreen>,
    mut tips: ResMut<GameTips>,
    mut setting: ResMut<GameTipSetting>,
    roster: Option<Res<crate::char_select::Roster>>,
    // The cursor persists through the registry, which composes the file and feeds the VM's mirror.
    mut cvars: ResMut<crate::cvars::Cvars>,
) {
    let Some(edge) = screen.take_tip_edge() else {
        return;
    };
    let next = match edge {
        crate::loading_screen::TipEdge::Pick => raise(
            &mut tips,
            setting.show,
            roster
                .as_ref()
                .is_some_and(|r| r.pending_level() == Some(0)),
            setting.next,
        ),
        crate::loading_screen::TipEdge::Clear => {
            clear(&mut tips);
            None
        }
    };
    if let Some(next) = next {
        // Only a shown tip moves the cursor, at the pick.
        setting.next = i64::from(next);
        cvars.set("gameTip", &next.to_string());
        info!(
            "loading screen: tip {} of {} on screen",
            next - 1,
            tips.catalog.len()
        );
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
/// `level_is_zero` is `[selChar+0x10a]`; either suppresses the tip and the advance.
pub(crate) fn raise(
    tips: &mut GameTips,
    show: bool,
    level_is_zero: bool,
    stored: i64,
) -> Option<u32> {
    if !show || level_is_zero {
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
        assert_eq!(raise(&mut t, true, true, 1), None, "the level-zero guard");
        assert_eq!(t.shown(), None);
        // The next armed raise still reads 1.
        assert_eq!(raise(&mut t, true, false, 1), Some(2));
        assert_eq!(t.shown(), Some("b"));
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

    /// At 4:3, where `yoff` is zero: `s = 515/1024`, left at `0.5 − s/2`, bottom at `0.1`.
    #[test]
    fn the_rect_is_the_reference_numbers_at_four_three() {
        let r = tip_rect(Rect::new(0.0, 0.0, 1024.0, 768.0));
        assert!((r.width() - 515.0).abs() < 0.01, "s·width = 515 px");
        assert!(
            (r.min.x - (1024.0 - 515.0) / 2.0).abs() < 0.01,
            "centred column"
        );
        assert!(
            (r.max.y - 768.0 * 0.9).abs() < 0.01,
            "0.1 of the box height up"
        );
        // A pillarboxed box keeps the same fractions of itself.
        let r = tip_rect(Rect::new(240.0, 0.0, 1680.0, 1080.0));
        assert!((r.min.x - (240.0 + 1440.0 * (0.5 - TIP_SCALE * 0.5))).abs() < 0.01);
        assert!((r.max.y - 1080.0 * 0.9).abs() < 0.01);
    }

    /// The real system: a pick reaches the shown row and the cursor in its own frame.
    #[test]
    fn a_pick_shows_the_row_and_moves_the_cursor() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<crate::cvars::Cvars>();
        app.init_resource::<GameTipSetting>();
        app.insert_resource(tips(&["|cffffd100Tip:|r Talk to the innkeeper.\r\n"]));
        app.init_resource::<crate::loading_screen::LoadingScreen>();
        app.add_systems(Update, drive_game_tip);
        let edge = |app: &mut App, edge| {
            app.world_mut()
                .resource_mut::<crate::loading_screen::LoadingScreen>()
                .tip_edge = Some(edge);
        };
        edge(&mut app, crate::loading_screen::TipEdge::Pick);
        app.update();
        assert_eq!(
            app.world().resource::<GameTips>().shown(),
            Some("|cffffd100Tip:|r Talk to the innkeeper.\r\n")
        );
        assert_eq!(app.world().resource::<GameTipSetting>().next, 1);
        // A raise with no edge keeps the line and the cursor; only the dismiss takes it down.
        app.update();
        assert!(app.world().resource::<GameTips>().shown().is_some());
        assert_eq!(app.world().resource::<GameTipSetting>().next, 1);
        edge(&mut app, crate::loading_screen::TipEdge::Clear);
        app.update();
        assert_eq!(app.world().resource::<GameTips>().shown(), None);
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
            // The 4:3 box, height-fit and centred, as the loading screen fits it.
            let bw = h * 4.0 / 3.0;
            let area = Rect::new((w - bw) * 0.5, 0.0, (w + bw) * 0.5, h);
            let column = tip_rect(area);
            let line = h * TIP_FONT_FRACTION;
            for (tip, wrapped) in [(short, false), (long, true)] {
                let mut t = tips(&[tip]);
                raise(&mut t, true, false, 0);
                let glyphs = t.quads(&atlas, area).to_vec();
                assert!(!glyphs.is_empty(), "{w}x{h}: laid out in the call");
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
                assert!(shadow.iter().all(|q| q.color == [0.0, 0.0, 0.0, 1.0]));
                let offset = shadow[0].rect.min - body[0].rect.min;
                let want = Vec2::new(area.width(), h) * TIP_SHADOW_OFFSET;
                assert!(
                    (offset - want).abs().max_element() < 1e-3,
                    "the shadow's offset: {offset} against {want}"
                );
            }
        }
    }
}
