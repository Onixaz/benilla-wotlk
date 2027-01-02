use super::RegionHandle;

/// The text span a cursor motion or deletion operates over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditUnit {
    /// One character, a whole link counting as one: plain arrow, Backspace, Delete.
    Char,
    /// One whitespace-split word ([`EditBoxState::move_by_word`], [`EditBoxState::delete_word`]):
    /// Ctrl/Option+arrow, Ctrl+Backspace and Ctrl+Delete.
    Word,
    /// The caret's line, which ends at a newline: HOME/END, and Cmd+Left/Right on a Mac.
    Line,
    /// Text start going back, text end going forward: Ctrl+HOME/END, and Cmd+Up/Down on a Mac.
    Edge,
    /// One wrapped row up or down: UP/DOWN in a multi-line box. A single-line box recalls its
    /// history instead, older going back.
    Row,
}

/// One semantic editing operation for [`EditBoxState::apply`]: the host's per-OS keymap picks the
/// action, the reference's edit-box law decides its effect. Clipboard operations stay host-side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditAction {
    /// Move the caret one `unit`; `extend` (Shift) drags the selection by the reference's rule
    /// ([`EditBoxState::extend_to`]). The alt-arrow gate acts upstream, on the key.
    Move {
        unit: EditUnit,
        back: bool,
        extend: bool,
    },
    /// Delete one `unit` from the caret, or the selection if any; `Edge` back is Cmd+Backspace.
    Delete { unit: EditUnit, back: bool },
    /// Ctrl+U (`back`) or Ctrl+K: delete from the caret to the text's edge with no selection test,
    /// so a selection only clears.
    DeleteToEdge { back: bool },
    /// Ctrl+P (`older`) or Ctrl+N: the history step UP and DOWN take, in a multi-line box too.
    History { older: bool },
    /// Ctrl+A: select all (`HighlightText(0, -1)`), the caret left where it is.
    SelectAll,
}

/// An `EditBox`'s runtime state; `E+` offsets are from the reference object's script-object base.
/// Byte offsets stay on char boundaries, as the client's boundary snap keeps them, but for the
/// caret `SetCursorPosition` stores unsnapped, which each edit and move settles first.
#[derive(Clone, Debug, PartialEq)]
pub struct EditBoxState {
    /// The real text (`E+0x2b4`); `password` masks only the display (`E+0x2bc`).
    pub text: String,
    /// The caret, a byte offset into the text (`E+0x2f4`, clamped to `[0, len]`). It can sit
    /// anywhere against the selection: `HighlightText` writes only the selection.
    pub cursor: usize,
    /// Selection start (`E+0x2e4`); equal to `sel_end` when nothing is selected.
    pub sel_start: usize,
    /// Selection end (`E+0x2e8`); an insert replaces a non-empty selection first.
    pub sel_end: usize,
    /// `autoFocus` (`E+0x2a0` bit 0): take the focus when shown if nothing holds it and on a key or
    /// char event while nothing is focused.
    pub auto_focus: bool,
    /// `multiLine` (bit 1): Enter inserts a newline unless the box has an `OnEnterPressed` script.
    pub multi_line: bool,
    /// `numeric` (bit 2): one insert with any non-digit is refused whole; a paste is one insert per
    /// character.
    pub numeric: bool,
    /// `password` (bit 3): the display is one `*` per character (`E+0x2bc`); the text is untouched.
    pub password: bool,
    /// Alt-arrow mode (bit 4; XML `ignoreArrows`, Lua `SetAltArrowKeyMode`): a focused box lets the
    /// four arrows through to their bindings unless Alt is held, so you can turn while typing. It
    /// consumes every other key.
    pub alt_arrow_key_mode: bool,
    /// `countInvisibleLetters` (bit 5): `maxLetters` and `GetNumLetters` count every character of
    /// the raw text, escapes included, instead of the visible letters.
    pub count_invisible_letters: bool,
    /// `maxLetters` (`E+0x2c8`), a signed dword as `SetMaxLetters` and the loader store it: 0 is
    /// unlimited. A negative cap is unlimited too, Benilla's choice: the reference's trim
    /// (`0x965b1a`..`0x965c09`) trims toward it and never ends.
    pub max_letters: i32,
    /// `maxBytes` (`E+0x2c4`); the client's `-1`, unlimited, is `None`.
    pub max_bytes: Option<usize>,
    /// The implicit FontString the text renders through (`E+0x2b0`).
    pub text_region: Option<RegionHandle>,
    /// The three selection-highlight textures (`E+0x2d8`/`0x2dc`/`0x2e0`). They paint nothing: the
    /// host draws the highlight from `sel_start`/`sel_end`.
    pub selection_regions: [Option<RegionHandle>; 3],
    /// The caret texture (`E+0x2f0`), a solid quad above the text. It paints nothing: the host
    /// draws the caret from `caret_shown`.
    pub caret_region: Option<RegionHandle>,
    /// The submitted lines, oldest first, which UP and DOWN recall in a single-line box
    /// ([`Self::history_step`]).
    pub history: Vec<String>,
    /// `historyLines`, the most lines kept; 0 (the default) is no history.
    pub history_max: usize,
    /// The recall position, `None` while editing. `SetText` must not end the browse: the chat
    /// parser rewrites a recalled slash line through it.
    pub history_pos: Option<usize>,
    /// The live line stashed when browsing starts, restored when DOWN walks past the newest entry.
    pub history_draft: Option<String>,
    /// `SetTextInsets(l, r, t, b)` (`+0x374`, `+0x37c`, `+0x378`, `+0x370`), which seat the text
    /// region and pad a multi-line box's height.
    pub text_insets: [f32; 4],
    /// One line's measured height in the text region's font (a one-line measure of the font
    /// string), the height of an empty multi-line box's text, with the measure key it was taken
    /// under.
    pub line_height: Option<(u64, f32)>,
    /// The box's rect when its resize was last checked, the rect apply's old rect; `None` before
    /// its first resolve, which compares against the ctor's zero rect.
    pub notified_rect: Option<crate::layout::Rect>,
    /// The host-measured width of `display[..i]` per byte `i`, a continuation byte repeating its
    /// lead's; hit-testing and the scroll window read it. Empty until answered.
    pub advances: Vec<f32>,
    /// Hash of the display text and font [`Self::advances`] was measured for.
    pub advances_key: u64,
    /// The display byte each wrapped row starts at, measured by the host with the draw's wrap pass;
    /// at least `[0]`. Bytes swallowed at a break (the space, the `\n`) belong to the row they end.
    pub rows: Vec<usize>,
    /// The row pitch in pixels (the snapped font em), answered with the advances; 0 until then.
    pub cell_h: f32,
    /// The dirty word (`[E+0x2a4]`) the box's flush drains: [`Self::DIRTY_TEXT`],
    /// [`Self::DIRTY_CURSOR`] and [`Self::DIRTY_USER_INPUT`]. The ctor sets bit 0 alone, so a box
    /// fires `OnTextChanged` at its first flush once shown, with `userInput` false.
    pub dirty: u8,
    /// A multi-line relayout that found its text's measure pending, retried at each flush until it
    /// lands; with no font engine installed the measure arrives from the host a tick later.
    pub relayout_owed: bool,
    /// A caret leg that found the advance table pending, retried at each flush until it lands: the
    /// flush clears bit 2 before the leg, so the bit cannot carry the retry.
    pub caret_owed: bool,
    /// The first visible display byte of a single-line box (`E+0x2d0`), scrolled by whole chars to
    /// keep the caret in view; hides a caret outside the window.
    pub scroll_start: usize,
    /// A press in the box is held (`E+0x2ec`), any button; moves extend the selection.
    pub drag_active: bool,
    /// Caret blink half-period in seconds (`E+0x2f8`; ctor 0.5, XML `blinkSpeed`).
    pub blink_period: f32,
    /// Blink accumulator (`E+0x2fc`): grows while focused; crossing the period toggles the caret.
    pub blink_accum: f32,
    /// The caret shows this half-period. The flush's caret leg, which every caret move, edit and
    /// focus change raises, turns it on in the focused box, off in others.
    pub caret_shown: bool,
    /// The selection tint (`SetHighlightColor`), RGBA 0..1; the ctor default is `0xFF606060`.
    pub highlight_color: [f32; 4],
    /// The bits of `Set/GetJustifyH` and `Set/GetJustifyV`, kept on the box and not drawn. For V
    /// that is the reference: `SetMultiLine` makes the text's V bits local, so a `SetJustifyV` is
    /// masked out and only the getter sees it. Whether the draw reads H is untraced.
    pub justify: u32,
}

impl EditBoxState {
    /// The horizontal justify bits (0-2).
    pub const JUSTIFY_H_MASK: u32 = crate::justify::H_MASK;
    /// The vertical justify bits (3-5).
    pub const JUSTIFY_V_MASK: u32 = crate::justify::V_MASK;
    /// Dirty bit 0, the text changed: every edit raises it, and the flush relayouts and fires
    /// `OnTextChanged`.
    pub const DIRTY_TEXT: u8 = 1;
    /// Dirty bit 2, the caret: the cursor setter, a step that moves it, an edit, a focus change and
    /// a re-seat of the text raise it, and the flush runs the caret leg, which fires
    /// `OnCursorChanged`. Bit 1, the highlight's, has no counterpart: the host paints the selection
    /// each frame.
    pub const DIRTY_CURSOR: u8 = 4;
    /// Dirty bit 3, `OnTextChanged`'s `userInput` (`0x965460`): an insert or delete not from
    /// `SetText` raises it, a landed `SetText` clears it, and the flush clears it after the script
    /// (`0x9670cd`). So a re-seat, which does not touch it, reports `false` unless an edit waits.
    pub const DIRTY_USER_INPUT: u8 = 8;

    /// A justify token's bit; `None` makes the caller raise the reference's
    /// `Usage: %s:SetJustifyH("justify")`.
    pub fn justify_bit(token: &str) -> Option<u32> {
        crate::justify::parse_bits(token)
    }

    /// Replace one axis's bits with `parsed`'s. `SetJustifyH("TOP")` parses but clears the H bits,
    /// so `GetJustifyH()` then answers `"UNKNOWN"`, with no error.
    pub fn set_justify_axis(&mut self, mask: u32, parsed: u32) {
        self.justify = crate::justify::set_axis(self.justify, mask, parsed);
    }

    /// The token for one axis.
    pub fn justify_token(&self, mask: u32) -> &'static str {
        crate::justify::name_of(self.justify, mask)
    }
}

impl Default for EditBoxState {
    fn default() -> Self {
        EditBoxState {
            text: String::new(),
            cursor: 0,
            sel_start: 0,
            sel_end: 0,
            // The ctor sets the flags to 1, autoFocus alone, so a box that says nothing
            // self-focuses when shown.
            auto_focus: true,
            multi_line: false,
            numeric: false,
            password: false,
            alt_arrow_key_mode: false,
            count_invisible_letters: false,
            max_letters: 0,
            max_bytes: None,
            text_region: None,
            history: Vec::new(),
            history_max: 0,
            history_pos: None,
            history_draft: None,
            text_insets: [0.0; 4],
            line_height: None,
            notified_rect: None,
            advances: Vec::new(),
            advances_key: 0,
            rows: vec![0],
            cell_h: 0.0,
            dirty: Self::DIRTY_TEXT,
            relayout_owed: false,
            caret_owed: false,
            scroll_start: 0,
            drag_active: false,
            blink_period: 0.5,
            blink_accum: 0.0,
            caret_shown: true,
            // Filled by `WidgetArena::create`'s ctor pass, which `Default` cannot reach.
            selection_regions: [None; 3],
            caret_region: None,
            highlight_color: [96.0 / 255.0, 96.0 / 255.0, 96.0 / 255.0, 1.0],
            // The ctor's `0x211` less the unread bit 0x200: LEFT | MIDDLE, since the ctor overrides
            // the font default's CENTER.
            justify: 0x01 | 0x10,
        }
    }
}

impl EditBoxState {
    /// The history cap's store (`0x966fd0`), shared by `SetHistoryLines` and the XML
    /// `historyLines`: keeps at most `n` lines, dropping the oldest; 0 keeps none.
    pub fn set_history_lines(&mut self, n: usize) {
        self.history_max = n;
        let over = self.history.len().saturating_sub(self.history_max);
        if over > 0 {
            self.history.drain(..over);
        }
    }

    /// `AddHistoryLine`: append the line, dropping the oldest past the cap, and end any browse.
    pub fn add_history_line(&mut self, line: &str) {
        if self.history_max == 0 || line.is_empty() {
            return;
        }
        self.history.push(line.to_string());
        let over = self.history.len().saturating_sub(self.history_max);
        if over > 0 {
            self.history.drain(..over);
        }
        self.history_pos = None;
        self.history_draft = None;
    }

    /// One UP (`older`) or DOWN step, returning the text to show: the first UP stashes the draft,
    /// and DOWN past the newest entry restores it.
    ///
    /// Deviation: the history browses as a shell's does, a small everyday gain: the first UP
    /// stashes the line being typed and DOWN past the newest line brings it back, UP holds at the
    /// oldest, DOWN does nothing when not browsing, typing or a focus gain ends the browse, and an
    /// empty line is not kept. The reference's history is a ring of `historyLines` slots that keeps
    /// any line; UP scans back for the previous filled slot, wrapping, DOWN forward with `idiv`,
    /// each a `SetText`, with no draft and no stop at either end.
    pub fn history_step(&mut self, older: bool) -> Option<String> {
        if self.history.is_empty() {
            return None;
        }
        match (self.history_pos, older) {
            (None, true) => {
                self.history_draft = Some(self.text.clone());
                self.history_pos = Some(self.history.len() - 1);
            }
            (None, false) => return None,
            (Some(0), true) => return None, // at the oldest: hold
            (Some(p), true) => self.history_pos = Some(p - 1),
            (Some(p), false) if p + 1 < self.history.len() => self.history_pos = Some(p + 1),
            (Some(_), false) => {
                // Past the newest: back to the stashed draft.
                self.history_pos = None;
                return Some(self.history_draft.take().unwrap_or_default());
            }
        }
        self.history_pos.map(|p| self.history[p].clone())
    }

    /// End any history browse; `SetText` must not call this (see [`Self::history_pos`]).
    pub fn end_history_browse(&mut self) {
        self.history_pos = None;
        self.history_draft = None;
    }

    // ── selection / geometry law ─────────────────────────────────────────────────────────────

    /// What the box draws and hit-tests: the text, or one `*` per character under `password`
    /// (`E+0x2bc`; the draw and the hit-test both branch on the flag).
    pub fn display(&self) -> String {
        if self.password {
            "*".repeat(self.text.chars().count())
        } else {
            self.text.clone()
        }
    }

    /// A text byte offset as a display byte offset.
    pub fn text_to_display(&self, byte: usize) -> usize {
        if self.password {
            self.text[..snap_down(&self.text, byte)].chars().count()
        } else {
            byte
        }
    }

    /// A display byte offset as a text byte offset.
    pub fn display_to_text(&self, dbyte: usize) -> usize {
        if self.password {
            self.text
                .char_indices()
                .nth(dbyte)
                .map_or(self.text.len(), |(b, _)| b)
        } else {
            dbyte
        }
    }

    /// The display index nearest pixel `x` from the text origin, the caller adding the scroll
    /// offset. It rounds to the nearest stop; the reference's hit test's rounding is untraced.
    pub fn index_at_x(&self, x: f32) -> usize {
        let display = self.display();
        self.index_at_x_in(x, 0, display.len(), &display)
    }

    /// [`Self::index_at_x`] within `[start, end]`, `x` measured from `advances[start]`. It lands
    /// only on cursor stops: the hit-test walks tokens with `atomicLinks = 0`, so a click reaches
    /// each visible character of a link but never an escape.
    fn index_at_x_in(&self, x: f32, start: usize, end: usize, display: &str) -> usize {
        if self.advances.len() != display.len() + 1 {
            return end;
        }
        let origin = self.advances[start];
        let mut prev = start;
        for b in self.stops_in(start, end, display) {
            if self.advances[b] - origin >= x {
                // x lies between stops `prev` and `b`: pick the nearer.
                return if x - (self.advances[prev] - origin) <= (self.advances[b] - origin) - x {
                    prev
                } else {
                    b
                };
            }
            prev = b;
        }
        end
    }

    /// The cursor stops in `(start, end]`, in order, walked with links not atomic (the mouse walk);
    /// always ends at `end`.
    fn stops_in(&self, start: usize, end: usize, display: &str) -> Vec<usize> {
        let map = crate::markup::ClassMap::new(display);
        let mut stops = Vec::new();
        let mut at = start;
        loop {
            let next = map.advance(at, 1, false).min(end);
            if next <= at {
                break;
            }
            stops.push(next);
            at = next;
        }
        if stops.last() != Some(&end) {
            stops.push(end);
        }
        stops
    }

    /// The wrapped row holding display byte `b`; a byte on a wrap boundary heads the new row.
    pub fn row_of(&self, b: usize) -> usize {
        match self.rows.binary_search(&b) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        }
    }

    /// Row `i`'s display byte range, with the break bytes it swallowed at its tail.
    pub fn row_range(&self, i: usize, display_len: usize) -> (usize, usize) {
        let start = self.rows.get(i).copied().unwrap_or(0);
        let end = self.rows.get(i + 1).copied().unwrap_or(display_len);
        (start, end.max(start))
    }

    /// The caret's wrapped `(row, x)`, `x` measured from the row's start.
    pub fn caret_row_x(&self, cursor_d: usize) -> (usize, f32) {
        let display = self.display();
        if self.advances.len() != display.len() + 1 {
            return (0, 0.0);
        }
        let cursor_d = cursor_d.min(display.len());
        let row = self.row_of(cursor_d);
        let start = self.rows.get(row).copied().unwrap_or(0).min(display.len());
        (row, self.advances[cursor_d] - self.advances[start])
    }

    /// The display index nearest `(x, y)`: `y`, down from the text top, picks the row by the pitch
    /// and `x` walks that row. Without rows it is [`Self::index_at_x`].
    pub fn index_at_pos(&self, x: f32, y: f32) -> usize {
        let display = self.display();
        if self.rows.len() <= 1 || self.cell_h <= 0.0 {
            return self.index_at_x(x);
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = ((y / self.cell_h).floor().max(0.0) as usize).min(self.rows.len() - 1);
        let (start, end) = self.row_range(row, display.len());
        self.index_at_x_in(
            x,
            start.min(display.len()),
            end.min(display.len()),
            &display,
        )
    }

    /// Show the caret and restart its blink, as the flush's caret leg does for the focused box; the
    /// glue fields, which have no flush, call it on each change.
    pub fn reset_blink(&mut self) {
        self.caret_shown = true;
        self.blink_accum = 0.0;
    }

    /// Scroll the single-line window (`E+0x2d0`) by whole chars to keep the caret in `avail` px.
    pub fn clamp_scroll(&mut self, avail: f32) {
        if self.multi_line {
            // A multiline box wraps; its parent ScrollFrame scrolls it.
            self.scroll_start = 0;
            return;
        }
        let display = self.display();
        if self.advances.len() != display.len() + 1 || avail <= 0.0 {
            return;
        }
        let cursor_d = self.text_to_display(self.cursor);
        // Snap a stale start back onto a char boundary.
        self.scroll_start = self.scroll_start.min(display.len());
        while self.scroll_start > 0 && !display.is_char_boundary(self.scroll_start) {
            self.scroll_start -= 1;
        }
        if cursor_d < self.scroll_start {
            self.scroll_start = cursor_d;
            return;
        }
        while self.advances[cursor_d] - self.advances[self.scroll_start] > avail {
            // Advance the window one char; the loop is bounded by cursor_d.
            let mut next = self.scroll_start + 1;
            while next < display.len() && !display.is_char_boundary(next) {
                next += 1;
            }
            if next > cursor_d {
                break;
            }
            self.scroll_start = next;
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────────────────────
// The editing law: pure over the state, no Lua, no widget tree
// ─────────────────────────────────────────────────────────────────────────────────────────────
//
// `script::editbox` wraps these and fires the Lua events an `EditOutcome` names; the glue
// screens use them with no Lua at all.

/// What an edit changed, for the FrameXML wrapper's text sync and `OnChar`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EditOutcome {
    /// The text changed: `OnTextChanged`.
    pub text_changed: bool,
    /// An insert went in, so `OnChar` fires; a `numeric` abort that only deleted the selection did
    /// not.
    pub inserted: bool,
}

impl EditOutcome {
    /// An outcome with nothing inserted.
    fn changed(text_changed: bool) -> Self {
        EditOutcome {
            text_changed,
            ..EditOutcome::default()
        }
    }
}

impl EditBoxState {
    /// Apply one [`EditAction`] from the host's per-OS chord table.
    pub fn apply(&mut self, action: EditAction) -> EditOutcome {
        match action {
            EditAction::Move { unit, back, extend } => {
                match unit {
                    // The alt-arrow gate is on the key: the host declines a gated arrow before
                    // it becomes an action (`UiScript::editbox_alt_arrow_mode`).
                    EditUnit::Char => self.move_by_char(!back, extend),
                    EditUnit::Word => self.move_by_word(!back, extend),
                    EditUnit::Line => self.move_to_line_edge(!back, extend),
                    EditUnit::Edge => self.move_to_edge(!back, extend),
                    EditUnit::Row if self.multi_line => self.move_by_row(!back, extend),
                    // The caller recalls history through `SetText`, so `OnTextSet` fires.
                    EditUnit::Row => {}
                }
                EditOutcome::default()
            }
            EditAction::Delete { unit, back } => EditOutcome::changed(match unit {
                EditUnit::Char => self.delete_dir(!back),
                EditUnit::Word => self.delete_word(!back),
                EditUnit::Edge => {
                    let t = if back { 0 } else { self.text.len() };
                    self.delete_to(t)
                }
                // No keymap deletes by line or row.
                EditUnit::Line | EditUnit::Row => false,
            }),
            EditAction::DeleteToEdge { back } => EditOutcome::changed(self.delete_to_edge(back)),
            // The caller recalls history through `SetText`, so `OnTextSet` fires.
            EditAction::History { .. } => EditOutcome::default(),
            EditAction::SelectAll => {
                self.highlight_text(0, -1);
                EditOutcome::default()
            }
        }
    }

    /// Insert at the cursor, in its order: the link guard, the selection's deletion, then the
    /// `numeric` test, which refuses the whole insert on any non-digit and leaves the deletion
    /// standing.
    pub fn insert(&mut self, ins: &str) -> EditOutcome {
        self.settle_caret();
        // Typing with the caret inside a hyperlink, where only the mouse can put it, is swallowed:
        // the opening guard.
        if !crate::markup::ClassMap::new(&self.text).insert_allowed(self.cursor) {
            return EditOutcome::default();
        }
        let replaced = self.sel_start != self.sel_end;
        self.delete_selection();
        if self.numeric && !ins.chars().all(|c| c.is_ascii_digit()) {
            if replaced {
                self.end_history_browse();
                self.reset_blink();
            }
            return EditOutcome::changed(replaced);
        }
        self.end_history_browse();
        self.text.insert_str(self.cursor, ins);
        self.cursor += ins.len();
        self.collapse();
        self.enforce_caps();
        self.reset_blink();
        self.dirty |= Self::DIRTY_TEXT | Self::DIRTY_CURSOR | Self::DIRTY_USER_INPUT;
        EditOutcome {
            text_changed: true,
            inserted: true,
        }
    }

    /// `SetText`, in order: collapse the selection even when the text is equal; stop if equal (a
    /// case-sensitive compare), firing nothing; else clear all, then `Insert` with its gates. So a
    /// `numeric` box given a non-digit, as by `SetNumber(-5)`, ends empty and still reports a
    /// change.
    pub fn set_text(&mut self, s: &str) -> bool {
        self.collapse(); // even when the text is equal
        if self.text == s {
            return false;
        }
        // Clear all, then Insert, whose `numeric` gate refuses the whole string before its write
        // of bit 3 (`0x965a9c`), so a refused `SetText` leaves `userInput` as it stood.
        let refused = self.numeric && !s.chars().all(|c| c.is_ascii_digit());
        self.text = if refused {
            String::new()
        } else {
            s.to_string()
        };
        self.cursor = self.text.len();
        self.collapse();
        self.enforce_caps();
        self.reset_blink();
        self.dirty |= Self::DIRTY_TEXT | Self::DIRTY_CURSOR;
        if !refused {
            self.dirty &= !Self::DIRTY_USER_INPUT;
        }
        true
    }

    /// The selection for Ctrl+C; a password box yields its mask, never the text.
    pub fn selected_text(&self) -> Option<String> {
        if self.sel_start == self.sel_end {
            return None;
        }
        let (a, b) = (
            self.sel_start.min(self.sel_end),
            self.sel_start.max(self.sel_end),
        );
        Some(if self.password {
            "*".repeat(self.text[a..b].chars().count())
        } else {
            self.text[a..b].to_string()
        })
    }

    /// Ctrl+X: [`selected_text`](Self::selected_text), then delete the selection.
    pub fn cut_selection(&mut self) -> Option<String> {
        self.settle_caret();
        let taken = self.selected_text()?;
        self.end_history_browse();
        self.delete_selection();
        self.reset_blink();
        Some(taken)
    }

    /// `HighlightText` with the client's clamp, so `(0, -1)` selects all. It writes only the
    /// selection (`+0x2e4`/`+0x2e8`) and raises bit 1: the caret stays put, so no `OnCursorChanged`
    /// fires and the blink runs on.
    pub fn highlight_text(&mut self, start: i64, end: i64) {
        let len = self.text.len() as i64;
        let s = start.clamp(0, len);
        let mut e = if end < 0 || end > len { len } else { end };
        if e < s {
            e = len;
        }
        self.sel_start = snap_down(&self.text, s as usize);
        self.sel_end = snap_down(&self.text, e as usize);
    }

    /// Backspace (`forward = false`) or Delete: the selection if any, else one step.
    pub fn delete_dir(&mut self, forward: bool) -> bool {
        self.settle_caret();
        self.end_history_browse();
        let did = if self.sel_start != self.sel_end {
            self.delete_selection();
            true
        } else {
            self.delete_step(forward)
        };
        if did {
            self.reset_blink();
        }
        did
    }

    /// One atomic token step (`atomicLinks = 1`), then the span snap: one Backspace takes a whole
    /// item link, escapes and `|r` included. `false` with nothing that way.
    fn delete_step(&mut self, forward: bool) -> bool {
        let target = crate::markup::ClassMap::new(&self.text).advance(
            self.cursor,
            if forward { 1 } else { -1 },
            true,
        );
        if target == self.cursor {
            return false;
        }
        self.delete_span(target.min(self.cursor)..target.max(self.cursor));
        true
    }

    /// Ctrl+Delete (`0x963a10`) or Ctrl+Backspace (`0x963b60`): the selection if any and no more,
    /// else one step at a time while the next character is whitespace, then while it is not. Both
    /// take the whitespace first, where Ctrl+Right ends on it.
    pub fn delete_word(&mut self, forward: bool) -> bool {
        self.settle_caret();
        self.end_history_browse();
        let before = self.text.len();
        if self.sel_start != self.sel_end {
            self.delete_selection();
        } else {
            let space = |eb: &Self| {
                if forward {
                    space_at(&eb.text, eb.cursor)
                } else {
                    space_before(&eb.text, eb.cursor)
                }
            };
            while space(self) && self.delete_step(forward) {}
            while !space(self) && self.delete_step(forward) {}
        }
        let did = self.text.len() != before;
        if did {
            self.reset_blink();
        }
        did
    }

    /// Cmd+Backspace and Cmd+Delete: the selection if any, else the span from the caret to `target`.
    pub fn delete_to(&mut self, target: usize) -> bool {
        self.settle_caret();
        self.end_history_browse();
        let did = if self.sel_start != self.sel_end {
            self.delete_selection();
            true
        } else {
            let (a, b) = (target.min(self.cursor), target.max(self.cursor));
            if a == b {
                false
            } else {
                self.delete_span(a..b);
                true
            }
        };
        if did {
            self.reset_blink();
        }
        did
    }

    /// Ctrl+U (`0x963c60`) or Ctrl+K (`0x963c90`): one atomic step back or on for each letter that
    /// way, deleted as one span with no selection test (`0x963950`), which only clears a selection;
    /// with no letter that way nothing runs.
    pub fn delete_to_edge(&mut self, back: bool) -> bool {
        self.settle_caret();
        self.end_history_browse();
        let map = crate::markup::ClassMap::new(&self.text);
        let (start, bytes) = if back {
            (0, self.cursor)
        } else {
            (self.cursor, self.text.len() - self.cursor)
        };
        let letters = map.letters(start, bytes) as isize;
        if letters == 0 {
            return false;
        }
        let target = map.advance(self.cursor, if back { -letters } else { letters }, true);
        self.delete_span(target.min(self.cursor)..target.max(self.cursor));
        self.reset_blink();
        true
    }

    /// Left or Right one step, `extend` dragging the selection ([`Self::extend_to`]). Bit 2 and the
    /// blink's restart come only when the caret moved: the helpers step it only while it can
    /// (`cursor < len`, `cursor > 0`), and the step raises the bit, whose flush restarts the blink.
    pub fn move_by_char(&mut self, right: bool, extend: bool) {
        self.settle_caret();
        let from = self.cursor;
        // One token step, links atomic (`atomicLinks = 1`): a press crosses a whole link, never
        // into an escape, and Shift+arrow selects all of it.
        let target = crate::markup::ClassMap::new(&self.text).advance(
            self.cursor,
            if right { 1 } else { -1 },
            true,
        );
        if extend {
            self.extend_to(target);
        } else if self.sel_start != self.sel_end {
            // Deviation: a plain Left or Right with a selection collapses it to that edge, as every
            // OS's own text fields do; the reference clears the selection and steps once from the
            // caret.
            self.cursor = if right { self.sel_end } else { self.sel_start };
            self.collapse();
        } else {
            self.cursor = target;
            self.collapse();
        }
        if self.cursor != from {
            self.reset_blink();
            self.dirty |= Self::DIRTY_CURSOR;
        }
    }

    /// Ctrl/Option+arrow, by single atomic steps. Right (`0x963e40`) steps while the caret is on no
    /// whitespace, then while it is, so it lands at the next word's start. Left (`0x964050`) steps
    /// back while the byte before the caret is whitespace, then while it is not; that loop decodes
    /// one byte, so only ASCII whitespace stops it.
    pub fn move_by_word(&mut self, right: bool, extend: bool) {
        if right {
            self.walk(true, extend, |text, at| !space_at(text, at));
            self.walk(true, extend, space_at);
        } else {
            self.walk(false, extend, ascii_space_before);
            self.walk(false, extend, |text, at| !ascii_space_before(text, at));
        }
    }

    /// HOME/END: the caret back to its line's start or on to its end, a step at a time while the
    /// byte before the caret, or at it, is not a newline. With no newline it goes to the text's
    /// edge, as in a single-line box whose text was typed: typing drops a newline there, though
    /// `SetText` keeps one.
    pub fn move_to_line_edge(&mut self, end: bool, extend: bool) {
        self.walk(end, extend, |text, at| {
            let bytes = text.as_bytes();
            if end {
                bytes.get(at) != Some(&b'\n')
            } else {
                at > 0 && bytes[at - 1] != b'\n'
            }
        });
    }

    /// Ctrl+HOME/END and Cmd+Up/Down: the caret to `0` / `len`, a step at a time.
    pub fn move_to_edge(&mut self, end: bool, extend: bool) {
        self.walk(end, extend, |_, _| true);
    }

    /// UP/DOWN in a multi-line box: the caret to the same column of the wrapped row above or below.
    /// The column is the letters from the row's start to the caret, walked out from the target
    /// row's start with links not atomic (`atomicLinks = 0` pushed). A walk that reaches the next
    /// row's start steps back one stop. On the first or last row the caret stays, and without
    /// `extend` the selection clears. The rows are the draw's ([`Self::rows`]), one while they are
    /// unmeasured.
    ///
    /// Deviation: on the last row a walk may end at the text's end, because the end starts no row;
    /// the reference steps back from it as from a row's start (its line table ends with the text's
    /// length), so DOWN onto a short last line stops before its last letter.
    pub fn move_by_row(&mut self, down: bool, extend: bool) {
        self.settle_caret();
        let len = self.text.len();
        let display_len = self.display().len();
        let measured = self.advances.len() == display_len + 1
            && self.rows.first() == Some(&0)
            && self.rows.windows(2).all(|w| w[0] < w[1])
            && self.rows.last().is_some_and(|&r| r <= display_len);
        // Each row's first text byte, then the text's length.
        let mut starts: Vec<usize> = if measured {
            self.rows
                .iter()
                .map(|&d| snap_down(&self.text, self.display_to_text(d)))
                .collect()
        } else {
            vec![0]
        };
        let rows = starts.len();
        starts.push(len);
        // The caret's row: a caret on a row's start heads that row.
        let mut row = 0;
        while row + 1 < rows && self.cursor >= starts[row + 1] {
            row += 1;
        }
        let target = if down {
            (row + 1).min(rows - 1)
        } else {
            row.saturating_sub(1)
        };
        if target == row {
            if !extend {
                self.collapse();
            }
            return;
        }
        let map = crate::markup::ClassMap::new(&self.text);
        let column = map.letters(starts[row], self.cursor - starts[row]);
        let (start, next) = (starts[target], starts[target + 1]);
        let mut to = map.advance(start, column as isize, false);
        if target + 1 < rows && next > start && to >= next {
            to = map.advance(next, -1, false);
        }
        if extend {
            self.extend_to(to);
        } else {
            self.cursor = to;
            self.collapse();
        }
        self.reset_blink();
        self.dirty |= Self::DIRTY_CURSOR; //
    }

    /// The loops of single steps behind the word, line and edge moves (links atomic): the caret
    /// steps while `take(text, caret)` holds, each extending step dragging the selection by
    /// [`Self::extend_to`]; a plain move collapses it at the end.
    fn walk(&mut self, right: bool, extend: bool, take: impl Fn(&str, usize) -> bool) {
        self.settle_caret();
        let from = self.cursor;
        let map = crate::markup::ClassMap::new(&self.text);
        loop {
            let next = map.advance(self.cursor, if right { 1 } else { -1 }, true);
            if next == self.cursor || !take(&self.text, self.cursor) {
                break;
            }
            if extend {
                self.extend_to(next);
            } else {
                self.cursor = next;
            }
        }
        if !extend {
            self.collapse();
        }
        if self.cursor != from {
            self.reset_blink();
            self.dirty |= Self::DIRTY_CURSOR;
        }
    }

    /// One extending caret move to `to`, the Shift leg: an empty selection first collapses onto the
    /// caret, then the reference's extend step moves one edge by the move's delta. A move left past
    /// `sel_start` moves `sel_start`, any other move left moves `sel_end`, and a move right mirrors
    /// that, so a caret inside a selection trims it.
    pub fn extend_to(&mut self, to: usize) {
        self.settle_caret();
        if self.sel_start == self.sel_end {
            self.collapse();
        }
        if to < self.cursor {
            if to < self.sel_start {
                self.sel_start = to;
            } else {
                self.sel_end = to;
            }
        } else if to > self.cursor {
            if to > self.sel_end {
                self.sel_end = to;
            } else {
                self.sel_start = to;
            }
        }
        self.cursor = to;
    }

    /// Place the caret at `target`, extending the selection from its anchor when `extend`: the
    /// click and the drag. Bit 2 rises only when the caret moved; a click raises it on its own.
    ///
    /// Deviation: the drag selects from its anchor, as every OS's own text fields do, where the
    /// reference applies its extend step to each mouse move's whole delta. The two part in two
    /// cases. One move that carries the caret across the anchor keeps the far end selected too in
    /// the reference. And a drag that starts with the caret inside a selection, as after a focus
    /// that selects all, gives `(0, t)` here dragging right to `t`, where the reference gives `(t,
    /// len)`.
    pub fn move_caret_to(&mut self, target: usize, extend: bool) {
        self.settle_caret();
        let from = self.cursor;
        let target = snap_down(&self.text, target.min(self.text.len()));
        if extend {
            let anchor = self.selection_anchor();
            self.cursor = target;
            self.set_span(anchor, target);
        } else {
            self.cursor = target;
            self.collapse();
        }
        self.reset_blink();
        if self.cursor != from {
            self.dirty |= Self::DIRTY_CURSOR;
        }
    }

    fn delete_selection(&mut self) {
        if self.sel_start == self.sel_end {
            return;
        }
        let (a, b) = (
            self.sel_start.min(self.sel_end),
            self.sel_start.max(self.sel_end),
        );
        self.delete_span(a..b);
    }

    /// Remove a byte span widened to whole hyperlinks, so a drag selection that clips a link
    /// deletes all of it; the caret lands at the span's start.
    fn delete_span(&mut self, span: std::ops::Range<usize>) {
        let span = crate::markup::ClassMap::new(&self.text).snap_delete_range(span);
        self.cursor = span.start;
        self.text.replace_range(span, "");
        self.collapse();
        self.dirty |= Self::DIRTY_TEXT | Self::DIRTY_CURSOR | Self::DIRTY_USER_INPUT;
    }

    /// Collapse the selection onto the caret, as every delete does and as a screen losing the
    /// keyboard does to the box it leaves.
    pub fn collapse(&mut self) {
        self.sel_start = self.cursor;
        self.sel_end = self.cursor;
    }

    /// Snap the caret and selection down to char boundaries before an edit or move. The setter
    /// (`0x963350`) stores a byte offset unchecked and the client's insert (`0x965960`) moves the
    /// tail from that byte (`0x965a41`), splitting the character; a `String` cannot, so the caret settles on its start.
    fn settle_caret(&mut self) {
        let len = self.text.len();
        self.cursor = snap_down(&self.text, self.cursor.min(len));
        self.sel_start = snap_down(&self.text, self.sel_start.min(len));
        self.sel_end = snap_down(&self.text, self.sel_end.min(len));
    }

    /// The selection end that is not the caret.
    fn selection_anchor(&self) -> usize {
        if self.sel_start == self.cursor {
            self.sel_end
        } else {
            self.sel_start
        }
    }

    fn set_span(&mut self, a: usize, b: usize) {
        self.sel_start = a.min(b);
        self.sel_end = a.max(b);
    }

    /// The letter count `maxLetters` and `GetNumLetters` read (`0x9766cc`): the visible letters, or
    /// with `countInvisibleLetters` every UTF-8 character of the raw text.
    pub fn num_letters(&self) -> usize {
        if self.count_invisible_letters {
            self.text.chars().count()
        } else {
            crate::markup::ClassMap::new(&self.text).num_letters()
        }
    }

    /// After an edit, trim from the end to `maxBytes`, then `maxLetters`.
    fn enforce_caps(&mut self) {
        if let Some(mb) = self.max_bytes {
            while self.text.len() > mb {
                self.text.pop();
            }
        }
        // 0 is no cap, and a negative one too (Benilla's choice, see the field).
        if let Some(max_letters) = usize::try_from(self.max_letters).ok().filter(|&m| m > 0) {
            // Each pass deletes as many Backspace steps (links atomic) as there are letters over the
            // cap, then re-counts (`0x965ba3`), so a link at the end goes with the letters before it.
            loop {
                let letters = self.num_letters();
                if letters <= max_letters {
                    break;
                }
                let excess = (letters - max_letters) as isize;
                let map = crate::markup::ClassMap::new(&self.text);
                let cut = map.advance(self.text.len(), -excess, true);
                if cut >= self.text.len() {
                    break;
                }
                self.text.truncate(cut);
            }
        }
        let len = self.text.len();
        self.cursor = snap_down(&self.text, self.cursor.min(len));
        self.sel_start = snap_down(&self.text, self.sel_start.min(len));
        self.sel_end = snap_down(&self.text, self.sel_end.min(len));
    }
}

/// The word keys' `iswspace` (`0x415e76`): the CRT's table leaves U+0085 out, and the OS's class
/// answers above U+00FF.
fn is_space(c: char) -> bool {
    c != '\u{85}' && c.is_whitespace()
}

/// Whether the character at byte `at` is whitespace.
fn space_at(text: &str, at: usize) -> bool {
    text.get(at..)
        .and_then(|t| t.chars().next())
        .is_some_and(is_space)
}

/// Whether the character before byte `at` is whitespace.
fn space_before(text: &str, at: usize) -> bool {
    text.get(..at)
        .and_then(|t| t.chars().next_back())
        .is_some_and(is_space)
}

/// Whether the byte before `at`, decoded alone (`0x96407f`), is whitespace: a multi-byte
/// character's last byte decodes to nothing.
fn ascii_space_before(text: &str, at: usize) -> bool {
    at > 0 && text.as_bytes()[at - 1] < 0x80 && is_space(text.as_bytes()[at - 1] as char)
}

/// The char boundary at or below `i`.
fn snap_down(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

#[cfg(test)]
mod row_law_tests {
    use super::*;

    /// "the quick brown" wrapped after "quick" (the break's space swallowed): rows [0, 10],
    /// advances 7 px per byte, 14 px pitch.
    fn two_row_box() -> EditBoxState {
        EditBoxState {
            text: "the quick brown".into(),
            multi_line: true,
            advances: (0..=15).map(|i| i as f32 * 7.0).collect(),
            rows: vec![0, 10],
            cell_h: 14.0,
            ..EditBoxState::default()
        }
    }

    #[test]
    fn the_caret_seats_by_row_and_row_local_x() {
        let eb = two_row_box();
        assert_eq!(eb.caret_row_x(5), (0, 35.0));
        // A cursor on the wrap boundary heads the new row.
        assert_eq!(eb.caret_row_x(10), (1, 0.0));
        assert_eq!(eb.caret_row_x(15), (1, 35.0));
    }

    #[test]
    fn a_click_picks_its_row_then_walks_it() {
        let eb = two_row_box();
        // Row 1 (y past one pitch), x 21: the row's third stop, byte 13.
        assert_eq!(eb.index_at_pos(21.0, 20.0), 13);
        // Above the block clamps to row 0; below clamps to the last row.
        assert_eq!(eb.index_at_pos(0.0, -5.0), 0);
        assert_eq!(eb.index_at_pos(9999.0, 999.0), 15);
        // Clicking past a wrapped row's ink lands at its wrap point, not the next row.
        assert_eq!(eb.index_at_pos(9999.0, 5.0), 10);
    }

    #[test]
    fn a_single_line_box_degrades_to_the_1d_walk() {
        let eb = EditBoxState {
            text: "abc".into(),
            advances: vec![0.0, 7.0, 14.0, 21.0],
            ..EditBoxState::default()
        };
        assert_eq!(eb.index_at_pos(15.0, 500.0), 2);
    }
}

#[cfg(test)]
#[path = "editbox_move_tests.rs"]
mod move_law_tests;
