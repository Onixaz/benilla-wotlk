use mlua::{ObjectLike, Table};

use crate::framexml::{self, Element};

use super::{abs_dim, abs_value, children_named, color_of, Loader};

impl Loader<'_> {
    /// `<StatusBar>`: `minValue` with `maxValue` run the bound and the setter (`0x961800`), which
    /// clamps a reversed pair, and gate `defaultValue`; `drawLayer` is the bar texture's layer,
    /// ARTWORK by default.
    pub(super) fn apply_statusbar(&mut self, el: &Element, wrapper: &Table, dbg: &str) {
        if !el.tag.eq_ignore_ascii_case("StatusBar") {
            return;
        }
        if let Some(o) = el.attr("orientation") {
            self.call(wrapper, "SetOrientation", o.to_string(), dbg);
        }
        let layer = el.attr("drawLayer").map(str::to_string);
        for raw in children_named(el, "BarTexture") {
            let expanded = self.expand_region(raw);
            let bar = &expanded;
            // The bar texture goes through `0x815f40` → `0x485f40`: `nil` creates the slot
            // unpainted on the bar's layer, then the shared texture visual load handles `file=`
            // (with green fallback on failure), `<Color>`, `<TexCoords>`, tint and `alpha=`; a
            // `<BarColor>`, read later, replaces the tint.
            self.call(
                wrapper,
                "SetStatusBarTexture",
                (mlua::Value::Nil, layer.clone()),
                dbg,
            );
            if let Ok(Some(region)) =
                wrapper.call_method::<Option<Table>>("GetStatusBarTexture", ())
            {
                self.bind_parent_key(bar, wrapper, &region);
                if let Ok(rh) = crate::script::region::region_handle_of(self.lua(), &region) {
                    self.apply_xml_texture_visuals(bar, rh, bar.name());
                }
            }
        }
        for bc in children_named(el, "BarColor") {
            let c = color_of(bc);
            self.call(wrapper, "SetStatusBarColor", (c[0], c[1], c[2], c[3]), dbg);
        }
        self.load_statusbar_range(el, wrapper, dbg);
    }

    /// The range and `defaultValue`, node by node of the template chain (`0x961f05`-`0x962035`).
    fn load_statusbar_range(&mut self, el: &Element, wrapper: &Table, dbg: &str) {
        for node in el.range_nodes().iter() {
            // Without both bounds the node's `defaultValue` is unread too (`0x961f13`-`0x961f42`
            // jump to `0x96203a`).
            let (Some(min), Some(max)) = (&node.min_value, &node.max_value) else {
                continue;
            };
            // The minimum is spilled to f32 before the bounds test, the maximum is not.
            let (min, max) = (xml_number(min) as f32, xml_number(max));
            match crate::script::statusbar::range_error(f64::from(min), max) {
                // A rejected range leaves the last one, and `defaultValue` still loads against it
                // (`0x961fb9`, `0x961fdc` reach `0x96200a`).
                Some(message) => self.warn_once(dbg, format!("Frame {dbg}: {message}")),
                None => {
                    let set =
                        crate::script::statusbar::set_min_max(self.lua(), wrapper, min, max as f32);
                    if let Err(e) = set {
                        self.report
                            .errors
                            .push(format!("{dbg}: SetMinMaxValues: {e}"));
                    }
                }
            }
            if let Some(v) = &node.default_value {
                self.call(wrapper, "SetValue", xml_number(v) as f32, dbg);
            }
        }
    }

    /// `<Button>` and `<CheckButton>` (`0x96fed0`, after the frame's XML load, `0x4932c0`): the
    /// label, the state textures with their own layout, `checked`, the per-state fonts and `text=`.
    /// `$parent` in a child's anchors is this button.
    pub(super) fn apply_button(
        &mut self,
        el: &Element,
        wrapper: &Table,
        self_name: &str,
        dbg: &str,
    ) {
        let is_check = el.tag.eq_ignore_ascii_case("CheckButton");
        if !is_check && !el.tag.eq_ignore_ascii_case("Button") {
            return;
        }
        let tex = |tag: &str, method: &str, this: &mut Self| {
            for raw in children_named(el, tag) {
                // A state texture may inherit a virtual `<Texture>`, the stock button kit's only
                // form (`UIPanelButtonUpTexture`); it expands like a `<Layers>` region.
                let expanded = this.expand_region(raw);
                let t = &expanded;
                // Each element is a fresh texture (`0x815f40` → `0x485f40`), and the set deletes
                // the one an inherited level made, name and all (`0x96f920`): the pet buttons'
                // `$parentNormalTexture2` leaves no `PetActionButton1NormalTexture`. `""` creates
                // the fresh slot unpainted so the shared XML texture load runs `file=`, `<Color>`,
                // `<TexCoords>`, `alphaMode`, `alpha=` and the missing-file green fallback.
                let getter = method.replacen("Set", "Get", 1);
                let old_name = match wrapper.call_method::<Option<Table>>(getter.as_str(), ()) {
                    Ok(Some(old)) => {
                        let name = old
                            .call_method::<Option<String>>("GetName", ())
                            .ok()
                            .flatten();
                        this.call(wrapper, method, mlua::Value::Nil, dbg);
                        name
                    }
                    _ => None,
                };
                this.call(wrapper, method, String::new(), dbg);
                if let Ok(region) = wrapper.call_method::<Table>(getter.as_str(), ()) {
                    let rname = t.name().map(|raw| framexml::resolve_name(raw, self_name));
                    this.bind_parent_key(t, wrapper, &region);
                    // The setter gave the region the runtime path's implicit anchors, but the XML
                    // path places the authored ones first and the implicit step after: clear, lay
                    // out, then re-run it, or a leftover implicit corner would pin it.
                    this.call_region(&region, "ClearAllPoints", (), dbg);
                    this.apply_region_layout(t, &region, self_name, dbg);
                    if let Err(e) = crate::script::implicit_creation_anchor_lua(this.lua, &region) {
                        this.report
                            .errors
                            .push(format!("{dbg}: implicit anchor: {e}"));
                    }
                    if let Ok(rh) = crate::script::region::region_handle_of(this.lua(), &region) {
                        this.apply_xml_texture_visuals(t, rh, rname.as_deref());
                    }
                    // A named state texture is published both ways: the region registry for its
                    // `GetName()`, `_G` for `getglobal` and a sibling's `relativeTo`.
                    if let Some(rname) = rname {
                        crate::script::region::publish_region_name(this.lua(), &rname, &region);
                        // The reference makes the new texture before it deletes the old, so a
                        // level reusing the name ends with no global.
                        let global =
                            (old_name.as_deref() != Some(rname.as_str())).then_some(region);
                        if let Err(e) = this.lua().globals().set(rname.clone(), global) {
                            this.report
                                .warnings
                                .push(format!("{dbg}: state-texture global '{rname}': {e}"));
                        }
                    }
                }
            }
        };
        // `<ButtonText>` is the one label element, an ordinary FontString (`0x815fa0` →
        // `0x4873e0`); 3.3.5a has no `<NormalText>` spelling (`0x96ffe1`).
        for raw in children_named(el, "ButtonText") {
            let expanded = self.expand_region(raw);
            let bt = &expanded;
            // `SetText` creates the label even with no text, so its layout lands on a real region;
            // `text=` is a global-string key.
            let label = match bt.attr("text") {
                Some(raw) => self.resolve_text(raw, dbg),
                None => String::new(),
            };
            // Each element is a fresh label (`0x815fa0`), named or not, and `SetFontString`
            // deletes the one an inherited level made, name and all: `TradeFrameTradeButton`'s
            // unnamed `<ButtonText>` leaves no `TradeFrameTradeButtonText`.
            let bt_name = bt.name().map(|raw| framexml::resolve_name(raw, self_name));
            let old_name = wrapper
                .call_method::<Option<Table>>("GetFontString", ())
                .ok()
                .flatten()
                .and_then(|old| {
                    old.call_method::<Option<String>>("GetName", ())
                        .ok()
                        .flatten()
                });
            match wrapper.call_method::<Table>(
                "CreateFontString",
                (bt_name.clone(), Option::<String>::None),
            ) {
                Ok(fs) => self.call(wrapper, "SetFontString", fs, dbg),
                Err(e) => self
                    .report
                    .warnings
                    .push(format!("{dbg}: ButtonText CreateFontString: {e}")),
            }
            self.call(wrapper, "SetText", label, dbg);
            if let Ok(region) = wrapper.call_method::<Table>("GetFontString", ()) {
                // Its font, flags, `alpha=` and `<Color>`, as a `<FontString>`'s (`0x4873e0`): the
                // title picker's label is `inherits="GameFontHighlightSmallLeft"`
                // (PaperDollFrame.xml:112).
                self.apply_fontstring_font(bt, &region, dbg);
                if let Ok(rh) = crate::script::region::region_handle_of(self.lua(), &region) {
                    self.apply_fontstring_flags_handle(bt, rh);
                    self.apply_fontstring_color_and_alpha(bt, Some(raw), rh);
                }
                // `parentKey` binds the label like any region: stock 3.3.5a reads a quest row's
                // `.normalText` (`QuestLogFrame.xml:86`, `QuestLogFrame.lua:187`).
                self.bind_parent_key(bt, wrapper, &region);
                // Clear, lay out, then the implicit step by the label's own justify (the post-load
                // step, `0x4836d0`), so the button's adopter anchor never fires on it.
                self.call_region(&region, "ClearAllPoints", (), dbg);
                self.apply_region_layout(bt, &region, self_name, dbg);
                if let Err(e) = crate::script::implicit_creation_anchor_lua(self.lua, &region) {
                    self.report
                        .errors
                        .push(format!("{dbg}: implicit anchor: {e}"));
                }
                // Published both ways, like a named state texture, and as there a name the
                // deleted label also held ends with no global.
                if let Some(rname) = bt_name {
                    crate::script::region::publish_region_name(self.lua(), &rname, &region);
                    let global = (old_name.as_deref() != Some(rname.as_str())).then_some(region);
                    if let Err(e) = self.lua().globals().set(rname.clone(), global) {
                        self.report
                            .warnings
                            .push(format!("{dbg}: ButtonText global '{rname}': {e}"));
                    }
                }
            }
        }
        tex("NormalTexture", "SetNormalTexture", self);
        tex("PushedTexture", "SetPushedTexture", self);
        tex("DisabledTexture", "SetDisabledTexture", self);
        tex("HighlightTexture", "SetHighlightTexture", self);
        if is_check {
            tex("CheckedTexture", "SetCheckedTexture", self);
            tex("DisabledCheckedTexture", "SetDisabledCheckedTexture", self);
            // The checkbox's XML load (`0x9624c0`) reads it as a boolean.
            if let Some(checked) = el.attr_bool_opt("checked") {
                self.call(wrapper, "SetChecked", checked, dbg);
            }
        }
        // The per-state fonts: each element reads `style=` alone and stores the named font object,
        // no copy (`0x97001d`, `0x970088`, `0x9700ec` → the font lookup, `0x496f70`). A name with
        // no font object warns and empties the slot (`0x97005f`, `0x9700c6`, `0x970121`).
        for (tag, method, state) in [
            ("NormalFont", "SetNormalFontObject", "NORMAL"),
            ("DisabledFont", "SetDisabledFontObject", "DISABLED"),
            ("HighlightFont", "SetHighlightFontObject", "HIGHLIGHT"),
        ] {
            for f in children_named(el, tag) {
                let Some(style) = f.attr("style").filter(|s| !s.is_empty()) else {
                    continue;
                };
                let found = self.model().font_object(style).is_some();
                let font = found.then(|| style.to_string());
                self.call(wrapper, method, font, dbg);
                if !found {
                    self.report
                        .warnings
                        .push(format!("{dbg}: Couldn't find {state} font: {style}"));
                }
            }
        }
        // All three colours write the shared normal font, when the button has one by then
        // (`0x96f8d0`, branches `0x970162`, `0x970198`, `0x9701d1`), and later ones win.
        for tag in ["NormalColor", "HighlightColor", "DisabledColor"] {
            for c in children_named(el, tag).map(color_of) {
                if let Ok(h) = crate::script::object::frame_handle_of(self.lua(), wrapper) {
                    let mut model = self.model();
                    let font = match model.arena.frame(h).map(|f| &f.kind_state) {
                        Some(crate::widget::KindState::Button(bs)) => bs.normal_font.clone(),
                        _ => None,
                    };
                    if let Some(font) = font {
                        crate::script::font::set_object_color(&mut model, &font, c);
                    }
                }
            }
        }
        if let Some(o) = children_named(el, "PushedTextOffset").last() {
            if let (Some(x), Some(y)) = abs_dim(o) {
                self.call(wrapper, "SetPushedTextOffset", (x, y), dbg);
            }
        }
        // After the fonts, as the label is attached after the child loop (`0x970150`): a label
        // `text=` creates is anchored by the normal font's justify (`SetFontString 0x96f7b0`).
        if let Some(text) = el.attr("text") {
            // A global-string key: `text="DELETE"` reads "Delete".
            let text = self.resolve_text(text, dbg);
            self.call(wrapper, "SetText", text, dbg);
        }
        if let Some(on) = el.attr_bool_opt("motionScriptsWhileDisabled") {
            self.call(wrapper, "SetMotionScriptsWhileDisabled", on, dbg);
        }
        // `registerForClicks=` (`0x9702b1`): names split on space or comma, OR'd into 32 bits and
        // stored with the high word zeroed (`0x970321`/`0x97032a`), so no Up bit past the left's.
        if let Some(names) = el.attr("registerForClicks").filter(|n| !n.is_empty()) {
            let mask = names
                .split([' ', ','])
                .map(crate::widget::click_mask_of)
                .fold(0, |m, b| m | b)
                & 0xffff_ffff;
            if let Ok(h) = crate::script::object::frame_handle_of(self.lua(), wrapper) {
                if let Some(crate::widget::KindState::Button(bs)) =
                    self.model().arena.frame_mut(h).map(|f| &mut f.kind_state)
                {
                    bs.click_mask = mask;
                }
            }
        }
    }

    /// `<EditBox>`. An absent flag keeps the ctor's, where `autoFocus` is on and the rest off, so
    /// flags are read presence-aware: `autoFocus="false"` clears. The reference also skips an empty
    /// `autoFocus`, which clears here. `blinkSpeed` is the caret half-period (`E+0x2f8`).
    pub(super) fn apply_editbox(&mut self, el: &Element, wrapper: &Table, dbg: &str) {
        if !el.tag.eq_ignore_ascii_case("EditBox") {
            return;
        }
        if let Some(n) = el
            .attr("letters")
            .and_then(|v| v.trim().parse::<i64>().ok())
        {
            self.call(wrapper, "SetMaxLetters", n, dbg);
        }
        if let Some(n) = el
            .attr("historyLines")
            .and_then(|v| v.trim().parse::<i64>().ok())
        {
            // Not through `SetHistoryLines`, which raises for a count not above 0 where the
            // loader (`0x9674b4`) stores 0: stock `historyLines="0"` (the money input boxes).
            if let Err(e) = crate::script::apply_editbox_history_lines(self.lua, wrapper, n) {
                self.report_error(format!("{dbg}: historyLines: {e}"), &e);
            }
        }
        if let Some(s) = el
            .attr("blinkSpeed")
            .and_then(|v| v.trim().parse::<f32>().ok())
        {
            self.call(wrapper, "SetBlinkSpeed", s, dbg);
        }
        if let Some(ins) = children_named(el, "TextInsets").next() {
            let src = children_named(ins, "AbsInset").next().unwrap_or(ins);
            let get = |k: &str| {
                src.attr(k)
                    .and_then(|v| v.trim().parse::<f32>().ok())
                    .unwrap_or(0.0)
            };
            let (l, r, t, b) = (get("left"), get("right"), get("top"), get("bottom"));
            self.call(wrapper, "SetTextInsets", (l, r, t, b), dbg);
        }
        for (attr, method) in [
            ("autoFocus", "SetAutoFocus"),
            ("countInvisibleLetters", "SetCountInvisibleLetters"),
            ("numeric", "SetNumeric"),
            ("password", "SetPassword"),
            ("multiLine", "SetMultiLine"),
            // One flag behind both spellings (bit 0x10).
            ("ignoreArrows", "SetAltArrowKeyMode"),
        ] {
            if let Some(on) = el.attr_bool_opt(attr) {
                self.call(wrapper, method, on, dbg);
            }
        }
    }

    /// `<Cooldown>` (`0x5eb0c0`, after the frame's XML load): `reverse` and `drawEdge`, each set
    /// only when non-empty. Stock `TargetFrame.xml` turns both on for every aura sweep.
    pub(super) fn apply_cooldown(&mut self, el: &Element, wrapper: &Table, dbg: &str) {
        if !el.tag.eq_ignore_ascii_case("Cooldown") {
            return;
        }
        for (attr, method) in [("reverse", "SetReverse"), ("drawEdge", "SetDrawEdge")] {
            if let Some(on) = el.attr_bool_opt(attr) {
                self.call(wrapper, method, on, dbg);
            }
        }
    }

    /// `<Minimap>`: the two model files for the ctor's nine `Model` children, each the stock model
    /// when the attribute is absent, as the reference reads a default string.
    pub(super) fn apply_minimap(&mut self, el: &Element, wrapper: &Table, dbg: &str) {
        if !el.tag.eq_ignore_ascii_case("Minimap") {
            return;
        }
        let arrow = el
            .attr("minimapArrowModel")
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::widget::MINIMAP_DEFAULT_ARROW_MODEL);
        let player = el
            .attr("minimapPlayerModel")
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::widget::MINIMAP_DEFAULT_PLAYER_MODEL);
        if let Err(e) = crate::script::apply_minimap_model_attrs(self.lua, wrapper, arrow, player) {
            self.warn_once(
                "minimap:models",
                format!("{dbg}: <Minimap> model attributes: {e}"),
            );
        }
    }

    /// `<ScrollingMessageFrame>` and `<MessageFrame>`, two loaders: both take `displayDuration` and
    /// `fadeDuration` (only when > 0), `fade` and `insertMode`; only the scrolling one has `maxLines`
    /// (> 0). The line font and its `justifyH` come from the direct-child
    /// `<FontString>`.
    pub(super) fn apply_messageframe(&mut self, el: &Element, wrapper: &Table, dbg: &str) {
        let scrolling = el.tag.eq_ignore_ascii_case("ScrollingMessageFrame");
        let plain = el.tag.eq_ignore_ascii_case("MessageFrame");
        if !scrolling && !plain {
            return;
        }
        if scrolling {
            if let Some(n) = el
                .attr("maxLines")
                .and_then(|v| v.trim().parse::<i64>().ok())
            {
                if n > 0 {
                    self.call(wrapper, "SetMaxLines", n, dbg);
                }
            }
        }
        if let Some(mode) = el.attr("insertMode").filter(|m| !m.is_empty()) {
            // The scrolling loader (`0x96ac50`) takes "TOP" as TOP and any other value as BOTTOM,
            // where its Lua setter raises on one; the plain setter reads it as it is.
            let mode = if scrolling && !mode.eq_ignore_ascii_case("TOP") {
                "BOTTOM".to_string()
            } else {
                mode.trim().to_string()
            };
            self.call(wrapper, "SetInsertMode", mode, dbg);
        }
        if let Some(s) = el
            .attr("displayDuration")
            .and_then(|v| v.trim().parse::<f32>().ok())
        {
            if s > 0.0 {
                self.call(wrapper, "SetTimeVisible", s, dbg);
            }
        }
        if let Some(s) = el
            .attr("fadeDuration")
            .and_then(|v| v.trim().parse::<f32>().ok())
        {
            if s > 0.0 {
                self.call(wrapper, "SetFadeDuration", s, dbg);
            }
        }
        if let Some(fade) = el.attr("fade") {
            let on = fade.eq_ignore_ascii_case("true") || fade == "1";
            self.call(wrapper, "SetFading", on, dbg);
        }
    }

    /// `<Slider>`, VERTICAL from the ctor: `valueStep` applies on every node, the range and
    /// `defaultValue` only when both bounds are present, and a reversed pair is not swapped;
    /// `drawLayer` is the thumb's layer, OVERLAY by default.
    pub(super) fn apply_slider(
        &mut self,
        el: &Element,
        wrapper: &Table,
        self_name: &str,
        dbg: &str,
    ) {
        if !el.tag.eq_ignore_ascii_case("Slider") {
            return;
        }
        if let Some(o) = el.attr("orientation") {
            self.call(wrapper, "SetOrientation", o.to_string(), dbg);
        }
        self.load_slider_range(el, wrapper, dbg);
        let layer = el.attr("drawLayer").map(str::to_string);
        for raw in children_named(el, "ThumbTexture") {
            // As for a Button's state textures: `inherits=` expands, and a named thumb is
            // published (`ScrollFrame_OnScrollRangeChanged` reads it by name).
            let expanded = self.expand_region(raw);
            let tt = &expanded;
            self.call(
                wrapper,
                "SetThumbTexture",
                (mlua::Value::Nil, layer.clone()),
                dbg,
            );
            if let Ok(region) = wrapper.call_method::<Table>("GetThumbTexture", ()) {
                let rname = tt.name().map(|raw| framexml::resolve_name(raw, self_name));
                // `parentKey` binds it like any region: `HybridScrollFrame_Update` reads the bar's
                // `.thumbTexture` (`HybridScrollFrame.xml:128`).
                self.bind_parent_key(tt, wrapper, &region);
                self.apply_region_layout(tt, &region, self_name, dbg);
                if let Ok(rh) = crate::script::region::region_handle_of(self.lua(), &region) {
                    self.apply_xml_texture_visuals(tt, rh, rname.as_deref());
                }
                if let Some(rname) = rname {
                    crate::script::region::publish_region_name(self.lua(), &rname, &region);
                    if let Err(e) = self.lua().globals().set(rname.clone(), region) {
                        self.report
                            .warnings
                            .push(format!("{dbg}: thumb-texture global '{rname}': {e}"));
                    }
                }
            }
        }
    }

    /// `valueStep`, the range and `defaultValue`, node by node of the template chain
    /// (`0x96c5ca`-`0x96c6b8`).
    fn load_slider_range(&mut self, el: &Element, wrapper: &Table, dbg: &str) {
        for node in el.range_nodes().iter() {
            // Every node sets a step: its own, or 0.001 (`[0x9e1134]`) over what a template gave,
            // at least `FLT_EPSILON` (`[0x9ea624]`), stored if it moves by two of them.
            let step = node
                .value_step
                .as_deref()
                .map_or(0.001, |v| xml_number(v) as f32)
                .max(f32::EPSILON);
            let held = wrapper
                .call_method::<f32>("GetValueStep", ())
                .unwrap_or(0.0);
            if (step - held).abs() >= 2.0 * f32::EPSILON {
                self.call(wrapper, "SetValueStep", step, dbg);
            }
            let (Some(min), Some(max)) = (&node.min_value, &node.max_value) else {
                continue;
            };
            // The setter, not the binding: a reversed XML pair stores, as it never raises.
            let (min, max) = (xml_number(min) as f32, xml_number(max) as f32);
            if let Err(e) = crate::script::slider::set_min_max(self.lua(), wrapper, min, max) {
                self.report
                    .errors
                    .push(format!("{dbg}: SetMinMaxValues: {e}"));
            }
            if let Some(v) = &node.default_value {
                self.call(wrapper, "SetValue", xml_number(v) as f32, dbg);
            }
        }
    }

    /// `<ColorSelect>`'s four textures: the hue wheel, the value strip and a thumb for each. The
    /// client generates the wheel and the strip, so a file-less element still creates its region,
    /// for layout, hit tests and paint.
    pub(super) fn apply_colorselect(
        &mut self,
        el: &Element,
        wrapper: &Table,
        self_name: &str,
        dbg: &str,
    ) {
        if !el.tag.eq_ignore_ascii_case("ColorSelect") {
            return;
        }
        let layer = el.attr("drawLayer").map(str::to_string);
        for (tag, setter, getter) in [
            (
                "ColorWheelTexture",
                "SetColorWheelTexture",
                "GetColorWheelTexture",
            ),
            (
                "ColorWheelThumbTexture",
                "SetColorWheelThumbTexture",
                "GetColorWheelThumbTexture",
            ),
            (
                "ColorValueTexture",
                "SetColorValueTexture",
                "GetColorValueTexture",
            ),
            (
                "ColorValueThumbTexture",
                "SetColorValueThumbTexture",
                "GetColorValueThumbTexture",
            ),
        ] {
            for raw in children_named(el, tag) {
                let expanded = self.expand_region(raw);
                let tt = &expanded;
                self.call(wrapper, setter, (mlua::Value::Nil, layer.clone()), dbg);
                if let Ok(region) = wrapper.call_method::<Table>(getter, ()) {
                    let rname = tt.name().map(|raw| framexml::resolve_name(raw, self_name));
                    self.apply_region_layout(tt, &region, self_name, dbg);
                    if let Ok(rh) = crate::script::region::region_handle_of(self.lua(), &region) {
                        self.apply_xml_texture_visuals(tt, rh, rname.as_deref());
                    }
                    if let Some(rname) = rname {
                        // Published both ways: the stock `<ColorValueTexture>` anchors to
                        // `ColorPickerWheel` by name.
                        crate::script::region::publish_region_name(self.lua(), &rname, &region);
                        if let Err(e) = self.lua().globals().set(rname.clone(), region) {
                            self.report
                                .warnings
                                .push(format!("{dbg}: {tag} global '{rname}': {e}"));
                        }
                    }
                }
            }
        }
    }

    /// `<SimpleHTML>` (`0x96da40`): `font=` for all four element fonts, the `<FontString>` and
    /// `<FontStringHeader1..3>` children one each, `file=`, a document whose whole text is set as
    /// the frame's (the attribute verbatim), and last `hyperlinkFormat`, which the document's own
    /// links therefore do not take (`0x96dbcf`, `0x96dbdd`). A file that does not open leaves the
    /// frame empty.
    pub(super) fn apply_simplehtml(&mut self, el: &Element, wrapper: &Table, dbg: &str) {
        if !el.tag.eq_ignore_ascii_case("SimpleHTML") {
            return;
        }
        // Read before the children, which may override it.
        if let Some(name) = el.attr("font").filter(|n| !n.is_empty()) {
            if self.is_font_object(name) {
                for elem in ["P", "H1", "H2", "H3"] {
                    self.call(wrapper, "SetFontObject", (elem, name.to_string()), dbg);
                }
            } else {
                self.warn_once(
                    &format!("shtmlfont:{name}"),
                    format!("{dbg}: <SimpleHTML font=\"{name}\">: couldn't find font object"),
                );
            }
        }
        for child in &el.children {
            let Some(elem) = crate::script::simplehtml_element_of_xml_tag(&child.tag) else {
                continue;
            };
            let child = &self.expand_region(child);
            self.apply_element_font(child, wrapper, elem, dbg);
            // The element font's `indented` (`0x497070`), by the element's name.
            if let Some(on) = super::regions::xml_flag(child, "indented") {
                let name = ["P", "H1", "H2", "H3"][elem];
                self.call(wrapper, "SetIndentedWordWrap", (name, on), dbg);
            }
        }
        if let Some(raw) = el.attr("file") {
            if let Some(bytes) = (self.files)(raw) {
                let text = crate::source::decode(&bytes).into_owned();
                self.call(wrapper, "SetText", text, dbg);
            }
        }
        if let Some(fmt) = el.attr("hyperlinkFormat") {
            self.call(wrapper, "SetHyperlinkFormat", fmt.to_string(), dbg);
        }
    }

    /// One `<SimpleHTML>` font child's element font, with the same `font=` gate as
    /// [`Self::apply_fontstring_font`].
    fn apply_element_font(&mut self, el: &Element, wrapper: &Table, elem: usize, dbg: &str) {
        let name = ["P", "H1", "H2", "H3"][elem];
        if let Some(inherits) = el.attr("inherits").filter(|n| !n.is_empty()) {
            let resolved = self
                .font_object_through_templates(inherits)
                .unwrap_or_else(|| inherits.to_string());
            self.call(wrapper, "SetFontObject", (name, resolved), dbg);
        }
        match el.attr("font") {
            Some(f) if self.is_font_object(f) => {
                self.call(wrapper, "SetFontObject", (name, f.to_string()), dbg);
            }
            Some(path) => {
                let height = children_named(el, "FontHeight").last().and_then(abs_value);
                let outline = el.attr("outline").map(str::to_string);
                if let Err(e) = crate::script::apply_simplehtml_font_parts(
                    self.lua,
                    wrapper,
                    elem,
                    Some(path.to_string()),
                    height,
                    outline,
                ) {
                    self.report
                        .errors
                        .push(format!("{dbg}: <SimpleHTML> {name} font attrs: {e}"));
                }
            }
            None => {}
        }
        if let Some(c) = children_named(el, "Color").last().map(color_of) {
            self.call(wrapper, "SetTextColor", (name, c[0], c[1], c[2], c[3]), dbg);
        }
        if let Some(sh) = children_named(el, "Shadow").last() {
            if let Some(c) = children_named(sh, "Color").next().map(color_of) {
                self.call(
                    wrapper,
                    "SetShadowColor",
                    (name, c[0], c[1], c[2], c[3]),
                    dbg,
                );
            }
            if let Some((x, y)) = children_named(sh, "Offset").next().map(abs_dim) {
                self.call(
                    wrapper,
                    "SetShadowOffset",
                    (name, x.unwrap_or(0.0), y.unwrap_or(0.0)),
                    dbg,
                );
            }
        }
        if let Some(j) = el.attr("justifyH") {
            self.call(wrapper, "SetJustifyH", (name, j.to_string()), dbg);
        }
        if let Some(j) = el.attr("justifyV") {
            self.call(wrapper, "SetJustifyV", (name, j.to_string()), dbg);
        }
        if let Some(sp) = el
            .attr("spacing")
            .and_then(|v| v.trim().parse::<f32>().ok())
        {
            self.call(wrapper, "SetSpacing", (name, sp), dbg);
        }
    }
}

/// The XML load's string-to-number (`0x76fb80`): an optional `-`, digits, `.` and digits, then `e`
/// or `E`, an optional `+`, an optional `-` and digits, up to the first other byte. It skips no
/// space and takes no leading `+`; text that starts with no number is 0.
fn xml_number(text: &str) -> f64 {
    let b = text.as_bytes();
    let digits = |from: usize| from + b[from..].iter().take_while(|c| c.is_ascii_digit()).count();
    let mut end = digits(usize::from(b.first() == Some(&b'-')));
    if b.get(end) == Some(&b'.') {
        end = digits(end + 1);
    }
    let Ok(mantissa) = text[..end].parse::<f64>() else {
        return 0.0;
    };
    if !matches!(b.get(end), Some(b'e' | b'E')) {
        return mantissa;
    }
    let mut from = end + 1;
    from += usize::from(b.get(from) == Some(&b'+'));
    let to = digits(from + usize::from(b.get(from) == Some(&b'-')));
    format!("{}e{}", &text[..end], &text[from..to])
        .parse()
        .unwrap_or(mantissa)
}

#[cfg(test)]
mod tests {
    use super::xml_number;

    #[test]
    fn xml_number_reads_as_0x76fb80_does() {
        for (text, want) in [
            ("100", 100.0),
            ("-2.5", -2.5),
            (".5", 0.5),
            ("-.5", -0.5),
            ("5.", 5.0),
            ("5abc", 5.0),
            ("1,5", 1.0),
            ("0x10", 0.0),
            ("abc", 0.0),
            ("", 0.0),
            ("-", 0.0),
            (".", 0.0),
            (" 5", 0.0),
            ("+5", 0.0),
            ("inf", 0.0),
            ("nan", 0.0),
            ("1e3", 1000.0),
            ("1E+2", 100.0),
            ("5.e3", 5000.0),
            ("25e-2", 0.25),
            ("1e+-1", 0.1),
            ("2e", 2.0),
            ("2ex", 2.0),
        ] {
            assert_eq!(xml_number(text), want, "{text:?}");
        }
    }
}
