//! The `Button` and `CheckButton` methods. The shown state texture latches at each state edge, not
//! at paint. Lookup runs
//! CheckButton's table, then Button's, then the frame table, the client's class chain, so
//! `SetChecked` is nil on a plain Button and `GetText` on a plain Frame.

use mlua::{Lua, MultiValue, ObjectLike, Table, Value};

use super::object::frame_handle_of;
use super::region::region_wrapper;
use super::{event, Model, RegionData};
use crate::justify::Justify;
use crate::order::DrawLayer;
use crate::widget::{
    ButtonState, ButtonVisualState, FrameHandle, FrameKind, KindState, RegionHandle, RegionKind,
};

pub(super) const REG_BUTTON_METHODS: &str = "__benilla_button_methods";
pub(super) const REG_CHECKBUTTON_METHODS: &str = "__benilla_checkbutton_methods";

/// A Button's texture and label slots, each an arena region created on first set.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Normal,
    Pushed,
    Disabled,
    Highlight,
    Checked,
    DisabledChecked,
    Text,
}

impl Slot {
    fn get(self, bs: &ButtonState) -> Option<crate::widget::RegionHandle> {
        match self {
            Slot::Normal => bs.normal,
            Slot::Pushed => bs.pushed,
            Slot::Disabled => bs.disabled,
            Slot::Highlight => bs.highlight,
            Slot::Checked => bs.checked_tex,
            Slot::DisabledChecked => bs.disabled_checked,
            Slot::Text => bs.text,
        }
    }

    /// The three state slots go through [`ButtonState::set_state_slot`], which also shows the
    /// texture when it is the current state's; the others are plain fields.
    fn set(self, bs: &mut ButtonState, rh: Option<crate::widget::RegionHandle>) {
        match self {
            Slot::Normal => bs.set_state_slot(ButtonVisualState::Normal, rh),
            Slot::Pushed => bs.set_state_slot(ButtonVisualState::Pushed, rh),
            Slot::Disabled => bs.set_state_slot(ButtonVisualState::Disabled, rh),
            Slot::Highlight => bs.highlight = rh,
            Slot::Checked => bs.checked_tex = rh,
            Slot::DisabledChecked => bs.disabled_checked = rh,
            Slot::Text => bs.text = rh,
        }
    }

    /// The region kind and default layer: state textures under the label, the highlight in its own
    /// layer, the checked marks above the state.
    fn shape(self) -> (RegionKind, DrawLayer) {
        match self {
            Slot::Normal | Slot::Pushed | Slot::Disabled => {
                (RegionKind::Texture, DrawLayer::Artwork)
            }
            Slot::Checked | Slot::DisabledChecked => (RegionKind::Texture, DrawLayer::Overlay),
            Slot::Highlight => (RegionKind::Texture, DrawLayer::Highlight),
            Slot::Text => (RegionKind::FontString, DrawLayer::Overlay),
        }
    }
}

/// The normal font's justify, its font object's or CENTER: the slot holds the shared object
/// (`[button+0x2b0]`), whose style flags the label adopter reads (`SetFontString 0x96f7b0`).
fn normal_font_justify(model: &Model, bs: &ButtonState) -> Justify {
    let mut word = Justify::default();
    if let Some(j) = bs
        .normal_font
        .as_deref()
        .and_then(|n| model.font_object(n))
        .and_then(|fo| fo.justify_h)
    {
        word.set_h(j);
    }
    word
}

/// `SetFontString`'s tail (`0x96f7b0`), which `SetText` also creates its label through
/// (`0x96f860`): an unanchored label anchors LEFT, RIGHT or CENTER by the normal font's justify,
/// never its own, then takes the per-state font (the text-state update, `0x96f4a0`).
fn adopt_label(model: &mut Model, owner: FrameHandle, rh: RegionHandle) {
    let point = {
        let Some(frame) = model.arena.frame(owner) else {
            return;
        };
        let KindState::Button(bs) = &frame.kind_state else {
            return;
        };
        super::region::justify_anchor_point(normal_font_justify(model, bs).0)
    };
    super::region::anchor_unanchored_at(model, rh, point);
    update_text_state(model, owner);
}

/// Link the button's label to the current state's font object (`0x96f4a0` → `0x485160` →
/// `0x4872f0`): disabled, else highlight while the HIGHLIGHT layer is on (`0x96f4d4`), else normal.
/// Re-linking to the same object is a no-op (`0x485160`); an empty slot unlinks and keeps the
/// last paint.
pub(super) fn update_text_state(model: &mut Model, owner: FrameHandle) {
    let (rh, name) = {
        let Some(frame) = model.arena.frame(owner) else {
            return;
        };
        let KindState::Button(bs) = &frame.kind_state else {
            return;
        };
        let Some(rh) = bs.text else {
            return;
        };
        let name = if !bs.enabled() {
            bs.disabled_font.clone()
        } else if frame.draws_layer(DrawLayer::Highlight) {
            bs.highlight_font.clone()
        } else {
            bs.normal_font.clone()
        };
        (rh, name)
    };
    // An unregistered name is no error here: the setter accepted it and the loader reports it.
    let fo = name.as_deref().and_then(|n| model.font_object(n).cloned());
    let changed = {
        let d = model.region_data.entry(rh).or_default();
        match (&name, fo) {
            (None, _) => {
                let was = d.font_object.is_some();
                d.font_object = None;
                was
            }
            (Some(_), None) => false,
            (Some(name), Some(fo)) => {
                if d.font_object
                    .as_deref()
                    .is_some_and(|cur| cur.eq_ignore_ascii_case(name))
                {
                    false
                } else {
                    d.font_object = Some(name.clone());
                    super::font::repaint(d, &fo);
                    true
                }
            }
        }
    };
    if changed {
        model.touch_measure(rh);
    }
}

/// Reads one of the three per-state font slots.
type FontSlot = fn(&ButtonState) -> Option<String>;

/// Read a frame's Button state under a shared borrow (leaves the mutation count put).
fn with_button_ref<T>(
    lua: &Lua,
    this: &Table,
    f: impl FnOnce(&ButtonState) -> T,
) -> mlua::Result<T> {
    let h = frame_handle_of(lua, this)?;
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    let frame = model
        .arena
        .frame(h)
        .ok_or_else(|| mlua::Error::runtime("stale frame handle"))?;
    match &frame.kind_state {
        KindState::Button(bs) => Ok(f(bs)),
        _ => Err(mlua::Error::runtime("not a Button")),
    }
}

/// Run `f` over a frame's Button state under one short write borrow. It moves no state, only an
/// edge does: re-registering a held button's clicks does not un-press it, as in the reference.
fn with_button<T>(
    lua: &Lua,
    this: &Table,
    f: impl FnOnce(&mut ButtonState) -> T,
) -> mlua::Result<T> {
    let h = frame_handle_of(lua, this)?;
    let mut model = crate::script::model_mut_of(lua);
    let frame = model
        .arena
        .frame_mut(h)
        .ok_or_else(|| mlua::Error::runtime("stale frame handle"))?;
    match &mut frame.kind_state {
        KindState::Button(bs) => Ok(f(bs)),
        _ => Err(mlua::Error::runtime("not a Button")),
    }
}

/// `Enable()`/`Disable()` (`0x970440`), a no-op in the state it asks for. `Disable` also turns draw
/// layer 4, HIGHLIGHT, off (`0x9704be`), so every region in that layer goes dark, not only the
/// HighlightTexture; `Enable` turns it on where the button is hovered (`0x970480`) or
/// highlight-locked (`0x97048f`).
fn set_enabled(lua: &Lua, this: &Table, on: bool) -> mlua::Result<()> {
    let h = frame_handle_of(lua, this)?;
    // Already in the requested state: no-op, epoch stays put.
    {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        let frame = model
            .arena
            .frame(h)
            .ok_or_else(|| mlua::Error::runtime("stale frame handle"))?;
        match &frame.kind_state {
            KindState::Button(bs) => {
                if bs.enabled() == on {
                    return Ok(());
                }
            }
            _ => return Err(mlua::Error::runtime("not a Button")),
        }
    }
    let fire = {
        let mut model = crate::script::model_mut_of(lua);
        let hovered = model.mouseover == Some(h);
        let frame = model
            .arena
            .frame_mut(h)
            .ok_or_else(|| mlua::Error::runtime("stale frame handle"))?;
        let (changed, locked) = match &mut frame.kind_state {
            KindState::Button(bs) => (bs.set_enabled(on), bs.locked_highlight),
            _ => return Err(mlua::Error::runtime("not a Button")),
        };
        frame.set_draw_layer(DrawLayer::Highlight, on && (hovered || locked));
        update_text_state(&mut model, h);
        // A change runs `OnEnable`/`OnDisable` (`0x9704eb`), unless the frame is still in its XML
        // load (`+0x130`, `0x9704fe`).
        (changed && !model.xml_loading.contains(&h)).then(|| model.frame_id(h))
    };
    if let Some(id) = fire {
        let script = if on { "OnEnable" } else { "OnDisable" };
        if let Err(e) = event::fire_widget_handler(lua, id, script, Vec::new()) {
            crate::script::model_mut_of(lua).record_lua_error(&e);
        }
    }
    Ok(())
}

/// Run an engine state edge over frame `h` if it is a live Button. The reference has six, all of
/// the reference's call sites but Lua's: enable, disable, hide, press, release and drag start; the
/// cursor entering or leaving a button is not one.
pub(super) fn edge(model: &mut Model, h: FrameHandle, f: impl FnOnce(&mut ButtonState)) {
    let mut ran = false;
    if let Some(frame) = model.arena.frame_mut(h) {
        if let KindState::Button(bs) = &mut frame.kind_state {
            f(bs);
            ran = true;
        }
    }
    if ran {
        update_text_state(model, h);
    }
}

/// The mouse focus entering or leaving `h`, any frame type, ahead of its `OnEnter`/`OnLeave`: the
/// HIGHLIGHT layer goes on (`0x490938`) or off (`0x4909d5`), unless `LockHighlight` holds
/// (`0x49092b`, `0x4909c9`) or `h` is a disabled Button (`0x96fca6`, `0x96fd06`), whatever its
/// motion scripts do. A button's label then takes its state's font (`0x96fcc7`, `0x96fd2d`).
pub(super) fn hover_step(model: &mut Model, h: FrameHandle, entered: bool) {
    if let Some(frame) = model.arena.frame_mut(h) {
        let runs = match &frame.kind_state {
            KindState::Button(bs) => bs.enabled() && !bs.locked_highlight,
            _ => true,
        };
        if runs {
            frame.set_draw_layer(DrawLayer::Highlight, entered);
        }
    }
    update_text_state(model, h);
}

/// `LockHighlight`/`UnlockHighlight` (`0x962120`): a change of the lock turns the HIGHLIGHT layer on
/// (`0x490a4a`), or off unless the button is the mouse focus (`0x490a63`, `0x490a6a`).
fn set_highlight_lock(lua: &Lua, this: &Table, on: bool) -> mlua::Result<()> {
    let changed = with_button(lua, this, |bs| {
        std::mem::replace(&mut bs.locked_highlight, on) != on
    })?;
    let h = frame_handle_of(lua, this)?;
    let mut model = crate::script::model_mut_of(lua);
    if changed && (on || model.mouseover != Some(h)) {
        if let Some(frame) = model.arena.frame_mut(h) {
            frame.set_draw_layer(DrawLayer::Highlight, on);
        }
    }
    update_text_state(&mut model, h);
    Ok(())
}

/// Whether a hover edge on `h` runs the Lua `<OnEnter>`/`<OnLeave>`: `OnEnter`/`OnLeave` skip it on a DISABLED Button that does not run its
/// motion scripts while disabled, leaving only the hover sound. Every hover path goes through that pair (the mouse-focus set), and the Hyperlink
/// and NamePlate overrides chain back. The hover target still moves, so `GetMouseFocus()` answers a
/// disabled button.
pub(super) fn hover_notify_runs(model: &Model, h: Option<FrameHandle>) -> bool {
    let Some(h) = h else { return true };
    match model.arena.frame(h).map(|f| &f.kind_state) {
        Some(KindState::Button(bs)) => bs.enabled() || bs.motion_scripts_while_disabled,
        _ => true,
    }
}

/// Get-or-create the region behind `slot`; returns its id.
fn ensure_slot(lua: &Lua, this: &Table, slot: Slot) -> mlua::Result<u32> {
    let h = frame_handle_of(lua, this)?;
    // Fast path: the slot already holds a region with an id — no mutable borrow, epoch stays put.
    {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        match &model
            .arena
            .frame(h)
            .ok_or_else(|| mlua::Error::runtime("stale frame handle"))?
            .kind_state
        {
            KindState::Button(bs) => {
                if let Some(id) = slot
                    .get(bs)
                    .and_then(|rh| model.region_to_id.get(&rh).copied())
                {
                    return Ok(id);
                }
            }
            _ => return Err(mlua::Error::runtime("not a Button")),
        }
    }
    let mut model = crate::script::model_mut_of(lua);
    let quiet = model.epoch();
    let existing = match &model
        .arena
        .frame(h)
        .ok_or_else(|| mlua::Error::runtime("stale frame handle"))?
        .kind_state
    {
        KindState::Button(bs) => slot.get(bs),
        _ => return Err(mlua::Error::runtime("not a Button")),
    };
    let rh = match existing {
        Some(rh) => {
            let id = model.region_id(rh);
            // Minting an id for an existing region changes nothing the extract reads.
            model.set_epoch(quiet);
            return Ok(id);
        }
        None => {
            let (kind, layer) = slot.shape();
            let rh = model
                .arena
                .create_region(h, kind, layer, 0)
                .ok_or_else(|| mlua::Error::runtime("stale frame handle"))?;
            // A new highlight blends ADD, `SetHighlightTexture`'s default. The reference applies
            // that mode, or a third argument's, on every call and to a handed-in Texture too; here
            // only a new region takes it.
            model.region_data.insert(
                rh,
                RegionData {
                    blend: if slot == Slot::Highlight {
                        crate::script::BlendMode::Add
                    } else {
                        crate::script::BlendMode::default()
                    },
                    ..Default::default()
                },
            );
            // Unanchored, it is no layout node yet: its anchor below adopts it.
            model.region_id(rh);
            if let Some(frame) = model.arena.frame_mut(h) {
                if let KindState::Button(bs) = &mut frame.kind_state {
                    slot.set(bs, Some(rh));
                }
            }
            // Only a new region gets an implicit anchor: a state texture fills the button, a label
            // goes to the adopter (`0x96f860` → `0x96f7b0`).
            match slot {
                Slot::Text => adopt_label(&mut model, h, rh),
                _ => super::region::implicit_creation_anchor(&mut model, rh),
            }
            rh
        }
    };
    Ok(model.region_id(rh))
}

/// Point `slot` at `rh` or at nothing, returning the different region it held for the caller to
/// free, as the slot store destroys the outgoing object.
fn swap_slot(
    model: &mut Model,
    h: FrameHandle,
    slot: Slot,
    rh: Option<RegionHandle>,
) -> mlua::Result<Option<RegionHandle>> {
    let frame = model
        .arena
        .frame_mut(h)
        .ok_or_else(|| mlua::Error::runtime("stale frame handle"))?;
    let KindState::Button(bs) = &mut frame.kind_state else {
        return Err(mlua::Error::runtime("not a Button"));
    };
    let outgoing = slot.get(bs).filter(|old| Some(*old) != rh);
    slot.set(bs, rh);
    // Which slot holds a region is no layout input; freeing the outgoing one is the structural
    // change, and `free_region` touches for it.
    Ok(outgoing)
}

/// Delete the region a slot gave up, never the one that moved in.
fn free_outgoing(lua: &Lua, outgoing: Option<RegionHandle>, incoming: RegionHandle) {
    if let Some(old) = outgoing.filter(|old| *old != incoming) {
        super::region::delete_region(lua, old);
    }
}

/// `Set<State>Texture(texture | "path" | nil)`, forked on the argument's type. The object and nil
/// legs never touch the slot's own region, so they run before [`ensure_slot`] would create one.
/// There is no colour form: a number takes the path leg through `lua_isstring` and loads as its own
/// decimal name, so `(1, 1, 1, 0)` is the file `"1"`; anything else, no argument included, raises
/// `Usage: <name>:<usage>`.
fn set_slot_texture(
    lua: &Lua,
    this: &Table,
    slot: Slot,
    usage: &str,
    args: &MultiValue,
) -> mlua::Result<()> {
    match args.front() {
        // A Texture object is itself installed into the slot.
        Some(Value::Table(t)) => {
            let rh = super::region::region_handle_of(lua, t)?;
            let h = frame_handle_of(lua, this)?;
            let mut model = crate::script::model_mut_of(lua);
            // Any other widget raises.
            if model.arena.region(rh).map(|r| r.kind) != Some(RegionKind::Texture) {
                return Err(mlua::Error::runtime("Wrong object type, expected texture"));
            }
            let outgoing = swap_slot(&mut model, h, slot, Some(rh))?;
            drop(model);
            free_outgoing(lua, outgoing, rh);
            return Ok(());
        }
        // nil clears the slot and destroys the old region: unhooked but alive, it would draw in
        // every state. No argument is not nil and clears nothing.
        Some(Value::Nil) => {
            let h = frame_handle_of(lua, this)?;
            let mut model = crate::script::model_mut_of(lua);
            let outgoing = swap_slot(&mut model, h, slot, None)?;
            drop(model);
            if let Some(old) = outgoing {
                super::region::delete_region(lua, old);
            }
            return Ok(());
        }
        _ => {}
    }

    // `lua_tostring`: a number converts as `%.14g`, as the stack's coercion does.
    let path = match args.front() {
        Some(v @ (Value::String(_) | Value::Number(_) | Value::Integer(_))) => {
            lua.coerce_string(v.clone())?.map(|s| s.to_string_lossy())
        }
        _ => None,
    };
    let Some(path) = path else {
        let who = {
            let h = frame_handle_of(lua, this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            model
                .arena
                .frame(h)
                .and_then(|f| f.name.clone())
                .unwrap_or_else(|| "<unnamed>".to_string())
        };
        return Err(mlua::Error::runtime(format!("Usage: {who}:{usage}")));
    };
    let id = ensure_slot(lua, this, slot)?;
    // `""` clears the texture, which `QuestLogFrame.lua:165` relies on.
    let target = (!path.is_empty()).then_some(path);
    {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        let rh = *model.id_to_region.get(&id).expect("slot region id");
        if model
            .region_data
            .get(&rh)
            .is_some_and(|d| d.texture == target && d.fill.is_none())
        {
            return Ok(());
        }
    }
    let mut model = crate::script::model_mut_of(lua);
    let rh = *model.id_to_region.get(&id).expect("slot region id");
    let data = model.region_data.entry(rh).or_default();
    data.texture = target;
    data.fill = None;
    Ok(())
}

/// `Get<State>Texture`: the region wrapper, or nil while unset.
fn get_slot_texture(lua: &Lua, this: &Table, slot: Slot) -> mlua::Result<Value> {
    let Some(rh) = with_button_ref(lua, this, |bs| slot.get(bs))? else {
        return Ok(Value::Nil);
    };
    let cached = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data")
        .region_to_id
        .get(&rh)
        .copied();
    let id = match cached {
        Some(id) => id,
        None => {
            let mut model = crate::script::model_mut_of(lua);
            let quiet = model.epoch();
            let id = model.region_id(rh);
            model.set_epoch(quiet);
            id
        }
    };
    Ok(Value::Table(region_wrapper(lua, id)?))
}

/// Register one `Set<X>Texture`/`Get<X>Texture` pair on `m`.
fn texture_pair(lua: &Lua, m: &Table, name: &str, slot: Slot) -> mlua::Result<()> {
    let method = format!("Set{name}Texture");
    // The highlight setter's own line names its blend argument, unclosed as in the reference; the
    // others share.
    let usage = if slot == Slot::Highlight {
        format!("{method}(texture or \"texture\" or nil [, \"blendmode\")")
    } else {
        format!("{method}(texture or \"texture\" or nil)")
    };
    m.set(
        method.as_str(),
        lua.create_function(move |lua, (this, args): (Table, MultiValue)| {
            set_slot_texture(lua, &this, slot, &usage, &args)
        })?,
    )?;
    m.set(
        format!("Get{name}Texture"),
        lua.create_function(move |lua, this: Table| get_slot_texture(lua, &this, slot))?,
    )?;
    Ok(())
}

/// `text` into the button's label, created on first use, through the label's grammar pass
/// (`0x96f860` sets it with the process flag).
fn set_label(lua: &Lua, this: &Table, text: String) -> mlua::Result<()> {
    let id = ensure_slot(lua, this, Slot::Text)?;
    let mut model = crate::script::model_mut_of(lua);
    let rh = *model.id_to_region.get(&id).expect("text region id");
    model.set_region_text(rh, Some(crate::language::process_owned(text)));
    Ok(())
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let m = lua.create_table()?;

    texture_pair(lua, &m, "Normal", Slot::Normal)?;
    texture_pair(lua, &m, "Pushed", Slot::Pushed)?;
    texture_pair(lua, &m, "Disabled", Slot::Disabled)?;
    texture_pair(lua, &m, "Highlight", Slot::Highlight)?;

    // SetText/GetText go to the ButtonText fontstring, as the `text` attribute does (`0x96f860`).
    m.set(
        "SetText",
        lua.create_function(|lua, (this, text): (Table, Option<Value>)| {
            let text = super::binding_abi::text_arg(lua, text)?;
            // A nil returns at once: no clear, no label created. The guard is the button's own;
            // `FontString:SetText(nil)` clears.
            let Some(text) = text else { return Ok(()) };
            set_label(lua, &this, text)
        })?,
    )?;
    // 3.3.5a's `Button:SetFormattedText(fmt, ...)` (`0x9779b0`). Its setter (`0x96f860`)
    // creates no label for an empty string.
    m.set(
        "SetFormattedText",
        lua.create_function(|lua, (this, args): (Table, MultiValue)| {
            let text = super::formatted_text::format(lua, &args)?;
            if text.is_empty() && with_button_ref(lua, &this, |bs| bs.text)?.is_none() {
                return Ok(());
            }
            set_label(lua, &this, text)
        })?,
    )?;
    // GetText: nil for no label, and for an empty one.
    m.set(
        "GetText",
        lua.create_function(|lua, this: Table| {
            let rh = with_button_ref(lua, &this, |bs| bs.text)?;
            let text = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                rh.and_then(|rh| model.region_data.get(&rh))
                    .and_then(|d| d.text.clone())
                    .filter(|t| !t.is_empty())
            };
            match text {
                Some(t) => Ok(Value::String(lua.create_string(&t)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    m.set(
        "GetFontString",
        lua.create_function(|lua, this: Table| get_slot_texture(lua, &this, Slot::Text))?,
    )?;

    // SetFontString(fontString) (`0x9777c0` → `0x96f7b0`) raises, naming the button, on a
    // non-table, nil included, so Lua cannot clear the label; on a non-widget; on a non-FontString.
    // The same label is a no-op; otherwise the old one is destroyed and the new one moves to the
    // button at ARTWORK and is adopted.
    m.set(
        "SetFontString",
        lua.create_function(|lua, args: MultiValue| {
            let mut it = args.into_iter();
            let this = match it.next() {
                Some(Value::Table(t)) => t,
                _ => return Err(mlua::Error::runtime("expected a button")),
            };
            let who = {
                let h = frame_handle_of(lua, &this)?;
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                model
                    .arena
                    .frame(h)
                    .and_then(|f| f.name.clone())
                    .unwrap_or_else(|| "<unnamed>".to_string())
            };
            let Some(Value::Table(fs)) = it.next() else {
                return Err(mlua::Error::runtime(format!(
                    "Usage: {who}:SetFontString(fontstring)"
                )));
            };
            // Two checks in the reference's order, a widget at all, then a FontString, so a Frame
            // or a Texture gets the second message.
            let rh = {
                let not_an_object = || {
                    mlua::Error::runtime(format!(
                        "{who}:SetFontString(): Couldn't find 'this' in fontstring"
                    ))
                };
                let id = super::object::decode_id(&fs).map_err(|_| not_an_object())?;
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                let known_widget =
                    model.id_to_frame.contains_key(&id) || model.id_to_region.contains_key(&id);
                if !known_widget {
                    return Err(not_an_object());
                }
                match model.id_to_region.get(&id).copied() {
                    Some(rh)
                        if model.arena.region(rh).map(|r| r.kind)
                            == Some(RegionKind::FontString) =>
                    {
                        rh
                    }
                    _ => {
                        return Err(mlua::Error::runtime(format!(
                            "{who}:SetFontString(): Wrong object type, expected fontstring"
                        )))
                    }
                }
            };
            let old = with_button(lua, &this, |bs| bs.text)?;
            if old == Some(rh) {
                return Ok(());
            }
            let owner = frame_handle_of(lua, &this)?;
            with_button(lua, &this, |bs| bs.text = Some(rh))?;
            if let Some(dead) = old {
                super::region::unregister_region_name(lua, dead);
            }
            let mut model = crate::script::model_mut_of(lua);
            // A node of the cached graph that dies or changes owner moves the graph's shape; a
            // label that was none is adopted by its anchor below.
            let is_node = |model: &Model, rh: RegionHandle| {
                model
                    .region_to_id
                    .get(&rh)
                    .is_some_and(|&id| model.layout_scope.has_node(id))
            };
            let reshaped = is_node(&model, rh) || old.is_some_and(|dead| is_node(&model, dead));
            if let Some(dead) = old {
                // Destroyed, not orphaned.
                super::region::free_region(&mut model, dead);
            }
            model.arena.set_region_owner(rh, Some(owner));
            if let Some(r) = model.arena.region_mut(rh) {
                r.draw_layer = DrawLayer::Artwork;
            }
            adopt_label(&mut model, owner, rh);
            if reshaped {
                model.touch_layout();
            }
            // `GetTextWidth` reads the new label's extents.
            model.touch_measure(rh);
            Ok(())
        })?,
    )?;

    // GetTextWidth/GetTextHeight (`0x9780d0`/`0x978150`) answer the label's `GetWidth`/`GetHeight`
    // (`0x483f30` through vtable `0x9ea2a0`: the declared width, else the measured string's), 0
    // with no label (`0x978112`).
    for (name, region_getter) in [("GetTextWidth", "GetWidth"), ("GetTextHeight", "GetHeight")] {
        m.set(
            name,
            lua.create_function(move |lua, this: Table| {
                let label = get_slot_texture(lua, &this, Slot::Text)?;
                match label {
                    Value::Table(t) => t.call_method::<f32>(region_getter, ()),
                    _ => Ok(0.0),
                }
            })?,
        )?;
    }

    // The per-state label fonts, and `<NormalFont>` and kin through the loader. Each takes a font
    // object, its name or nil, stored by name in the shared slots (`+0x2b0`, `+0x2b4`, `+0x2b8`)
    // and pushed into the label via `0x96f4a0` on every setter and state transition.
    m.set(
        "SetNormalFontObject",
        lua.create_function(|lua, (this, font): (Table, Value)| {
            let font = super::font::resolve("SetNormalFontObject", &font)?;
            let owner = frame_handle_of(lua, &this)?;
            with_button(lua, &this, |bs| bs.normal_font = font)?;
            let mut model = crate::script::model_mut_of(lua);
            update_text_state(&mut model, owner);
            Ok(())
        })?,
    )?;
    // The slot's font object, or nothing at all when it is empty (`0x977450`, `0x977750`,
    // `0x9775d0`).
    let slots: [(&str, FontSlot); 3] = [
        ("GetNormalFontObject", |bs| bs.normal_font.clone()),
        ("GetHighlightFontObject", |bs| bs.highlight_font.clone()),
        ("GetDisabledFontObject", |bs| bs.disabled_font.clone()),
    ];
    for (name, slot) in slots {
        m.set(
            name,
            lua.create_function(move |lua, this: Table| {
                let font = with_button_ref(lua, &this, slot)?.filter(|n| {
                    lua.app_data_ref::<crate::script::ModelCell>()
                        .expect("model app_data")
                        .font_object(n)
                        .is_some()
                });
                match font {
                    Some(n) => Ok(MultiValue::from_iter([Value::Table(super::font::wrapper(
                        lua, &n,
                    )?)])),
                    None => Ok(MultiValue::new()),
                }
            })?,
        )?;
    }
    m.set(
        "SetHighlightFontObject",
        lua.create_function(|lua, (this, font): (Table, Value)| {
            let name = super::font::resolve("SetHighlightFontObject", &font)?;
            let owner = frame_handle_of(lua, &this)?;
            with_button(lua, &this, |bs| bs.highlight_font = name)?;
            let mut model = crate::script::model_mut_of(lua);
            update_text_state(&mut model, owner);
            Ok(())
        })?,
    )?;
    m.set(
        "SetDisabledFontObject",
        lua.create_function(|lua, (this, font): (Table, Value)| {
            let name = super::font::resolve("SetDisabledFontObject", &font)?;
            let owner = frame_handle_of(lua, &this)?;
            with_button(lua, &this, |bs| bs.disabled_font = name)?;
            let mut model = crate::script::model_mut_of(lua);
            update_text_state(&mut model, owner);
            Ok(())
        })?,
    )?;

    // SetPushedTextOffset(x, y) (`0x977f60`): numbers or a usage error; the label takes it while
    // the button is pushed (`0x96f4a0`).
    m.set(
        "SetPushedTextOffset",
        lua.create_function(|lua, (this, x, y): (Table, Value, Value)| {
            let (Some(x), Some(y)) = (lua.coerce_number(x)?, lua.coerce_number(y)?) else {
                let name = this
                    .get::<mlua::Function>("GetName")
                    .and_then(|f| f.call::<Option<String>>(this.clone()))
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "<unnamed>".to_string());
                return Err(mlua::Error::runtime(format!(
                    "Usage: {name}:SetPushedTextOffset(x, y)"
                )));
            };
            with_button(lua, &this, |bs| {
                bs.pushed_text_offset = [x as f32, y as f32];
            })
        })?,
    )?;
    m.set(
        "GetPushedTextOffset",
        lua.create_function(|lua, this: Table| {
            let [x, y] = with_button_ref(lua, &this, |bs| bs.pushed_text_offset)?;
            Ok((f64::from(x), f64::from(y)))
        })?,
    )?;

    // The disabled button's motion scripts (`0x9783b0`), a Lua boolean read back.
    m.set(
        "SetMotionScriptsWhileDisabled",
        lua.create_function(|lua, (this, on): (Table, Value)| {
            let on = super::binding_abi::bool_or_default(Some(&on), false);
            with_button(lua, &this, |bs| bs.motion_scripts_while_disabled = on)
        })?,
    )?;
    m.set(
        "GetMotionScriptsWhileDisabled",
        lua.create_function(|lua, this: Table| {
            with_button_ref(lua, &this, |bs| bs.motion_scripts_while_disabled)
        })?,
    )?;

    m.set(
        "LockHighlight",
        lua.create_function(|lua, this: Table| set_highlight_lock(lua, &this, true))?,
    )?;
    m.set(
        "UnlockHighlight",
        lua.create_function(|lua, this: Table| set_highlight_lock(lua, &this, false))?,
    )?;

    // Enable/Disable (`0x977090`/`0x977100`), behind the protected gate.
    m.set(
        "Enable",
        lua.create_function(|lua, this: Table| {
            if !crate::script::taint::gate(lua, &this)? {
                return Ok(());
            }
            set_enabled(lua, &this, true)
        })?,
    )?;
    m.set(
        "Disable",
        lua.create_function(|lua, this: Table| {
            if !crate::script::taint::gate(lua, &this)? {
                return Ok(());
            }
            set_enabled(lua, &this, false)
        })?,
    )?;
    // IsEnabled() → the number 1 or 0 from the state at `+0x328`, never a boolean: 0 is truthy in
    // Lua, and the stock UI tests `== 0` (`FriendsFrame.lua:404`) and `== 1`
    // (`StaticPopup.lua:713`).
    m.set(
        "IsEnabled",
        lua.create_function(|lua, this: Table| {
            with_button_ref(lua, &this, |bs| i64::from(bs.enabled()))
        })?,
    )?;

    // RegisterForClicks(...) (`0x9781d0`) replaces the mask with the OR of its names' bits
    // (`0x96e9c0`), reading arguments while each is a string or number; [`wants_click`] reads it.
    m.set(
        "RegisterForClicks",
        lua.create_function(|lua, (this, args): (Table, MultiValue)| {
            let mut mask = 0;
            for v in args.iter() {
                match v {
                    Value::String(s) => mask |= crate::widget::click_mask_of(&s.to_str()?),
                    Value::Integer(_) | Value::Number(_) => {}
                    _ => break,
                }
            }
            with_button(lua, &this, |bs| bs.click_mask = mask)
        })?,
    )?;

    // SetButtonState(state [, lock]): DISABLED, NORMAL or PUSHED in any case, else a usage error;
    // `lock` reads as a boolean with default 0, so the `1` of `MainMenuBarMicroButtons.lua:22` sets
    // it. While locked, presses and releases leave the state alone; unlocked, the next release
    // un-pushes a scripted push.
    m.set(
        "SetButtonState",
        lua.create_function(|lua, (this, state, lock): (Table, String, MultiValue)| {
            let new = if state.eq_ignore_ascii_case("PUSHED") {
                ButtonVisualState::Pushed
            } else if state.eq_ignore_ascii_case("NORMAL") {
                ButtonVisualState::Normal
            } else if state.eq_ignore_ascii_case("DISABLED") {
                ButtonVisualState::Disabled
            } else {
                return Err(mlua::Error::runtime(format!(
                    "Usage: SetButtonState(\"state\", lock) — unknown state '{state}'"
                )));
            };
            let first = lock.into_iter().next();
            let locked = super::binding_abi::bool_or_default(first.as_ref(), false);
            let owner = frame_handle_of(lua, &this)?;
            with_button(lua, &this, |bs| bs.set_button_state(new, locked))?;
            let mut model = crate::script::model_mut_of(lua);
            update_text_state(&mut model, owner);
            Ok(())
        })?,
    )?;
    m.set(
        "GetButtonState",
        lua.create_function(|lua, this: Table| {
            // The latched state (the reference reads `+0x328`): a held button answers PUSHED
            // because its press wrote it, which the chat scroll repeat reads
            // (`ChatFrame.lua:1588`).
            let h = frame_handle_of(lua, &this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let Some(KindState::Button(bs)) = model.arena.frame(h).map(|f| &f.kind_state) else {
                return Err(mlua::Error::runtime("not a Button"));
            };
            Ok(match bs.button_state() {
                ButtonVisualState::Disabled => "DISABLED",
                ButtonVisualState::Pushed => "PUSHED",
                ButtonVisualState::Normal => "NORMAL",
            })
        })?,
    )?;

    // Click([button[, down]]) (`0x978260`): the button's click itself, so a disabled CheckButton
    // still flips. A button that is no string or number is "LeftButton".
    m.set(
        "Click",
        lua.create_function(|lua, (this, args): (Table, MultiValue)| {
            let h = frame_handle_of(lua, &this)?;
            let id = {
                let mut model = crate::script::model_mut_of(lua);
                model.frame_id(h)
            };
            let button = args
                .front()
                .and_then(|v| super::binding_abi::optional_string(lua, v))
                .unwrap_or_else(|| "LeftButton".to_string());
            let down = super::binding_abi::bool_or_default(args.get(1), false);
            click_button(lua, id, &button, down);
            Ok(())
        })?,
    )?;

    lua.set_named_registry_value(REG_BUTTON_METHODS, m)?;

    // CheckButton's own table, consulted before Button's.
    let c = lua.create_table()?;
    texture_pair(lua, &c, "Checked", Slot::Checked)?;
    texture_pair(lua, &c, "DisabledChecked", Slot::DisabledChecked)?;
    c.set(
        "SetChecked",
        lua.create_function(|lua, (this, args): (Table, MultiValue)| {
            // The boolean argument (`0x815500`, an absent one on, `0x976b75`); the stock UI passes
            // `"true"`/`"false"` (`SpellBookFrame.lua:296-303`).
            let checked = super::binding_abi::bool_or_default(args.front(), true);
            with_button(lua, &this, |bs| bs.checked = checked)
        })?,
    )?;
    c.set(
        // GetChecked() → the number 1 or nil, never a boolean: `UIOptionsFrame.xml:310` saves
        // `tostring(this:GetChecked())` and `BuffFrame.lua:71` compares it with `"1"`.
        "GetChecked",
        lua.create_function(|lua, this: Table| {
            let checked = with_button_ref(lua, &this, |bs| bs.checked)?;
            Ok(crate::script::binding_abi::flag(checked))
        })?,
    )?;
    lua.set_named_registry_value(REG_CHECKBUTTON_METHODS, c)?;

    Ok(())
}

/// Whether `h` fires `OnClick` for `button`'s release (`up`) or press: a Button tests its click
/// mask ([`ButtonState::wants_click`]); any other kind fires on release only.
pub(super) fn wants_click(model: &Model, h: FrameHandle, button: &str, up: bool) -> bool {
    match model.arena.frame(h).map(|f| &f.kind_state) {
        Some(KindState::Button(bs)) => bs.wants_click(button, up),
        _ => up,
    }
}

/// Whether a release may click `h`: a Button only while PUSHED (`0x96fb60`); any other kind has no
/// such state.
pub(super) fn release_can_click(model: &Model, h: FrameHandle) -> bool {
    match model.arena.frame(h).map(|f| &f.kind_state) {
        Some(KindState::Button(bs)) => bs.is_pushed(),
        _ => true,
    }
}

/// Whether a press on `h` pushes the art: any Button, whatever its click mask, since The layer
/// mouse-down (`0x96fb34`) sets PUSHED after the mask test, not under it.
pub(super) fn wants_press_visual(model: &Model, h: FrameHandle) -> bool {
    matches!(
        model.arena.frame(h).map(|f| &f.kind_state),
        Some(KindState::Button(_))
    )
}

/// A `CLICK` binding's half (`0x563150`): the frame's `OnMouseDown` or `OnMouseUp`, then the click
/// when the frame registered that half of `button`.
pub(super) fn binding_click(
    lua: &Lua,
    frame: &Table,
    button: &str,
    down: bool,
) -> mlua::Result<()> {
    let h = frame_handle_of(lua, frame)?;
    let (id, wants) = {
        let mut model = crate::script::model_mut_of(lua);
        (model.frame_id(h), wants_click(&model, h, button, !down))
    };
    let script = if down { "OnMouseDown" } else { "OnMouseUp" };
    let name = Value::String(lua.create_string(button)?);
    super::event::fire_widget_handler(lua, id, script, vec![name])?;
    if wants {
        // The button's own mouse handler raises the flag again and drops it (`0x96fbf5`).
        super::taint::with_hardware_event(lua, || input_click(lua, id, button, down));
    }
    Ok(())
}

/// A click from the mouse or a `CLICK` binding, which reaches no disabled Button (`0x96fac8`,
/// `0x96fb80`), so a disabled CheckButton keeps its check.
pub(super) fn input_click(lua: &Lua, id: u32, button: &str, down: bool) {
    let disabled = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        let frame = model.id_to_frame.get(&id);
        matches!(
            frame.and_then(|&h| model.arena.frame(h)).map(|f| &f.kind_state),
            Some(KindState::Button(bs)) if !bs.enabled()
        )
    };
    if !disabled {
        click_button(lua, id, button, down);
    }
}

/// A click itself: a CheckButton flips its check before any test (`0x9623c0`), then `PreClick`,
/// `OnClick` and `PostClick` each get `(button, down)` (`0x96f090`).
fn click_button(lua: &Lua, id: u32, button: &str, down: bool) {
    {
        let mut model = crate::script::model_mut_of(lua);
        let Some(&h) = model.id_to_frame.get(&id) else {
            return;
        };
        if let Some(frame) = model.arena.frame_mut(h) {
            let is_check = frame.kind == FrameKind::CheckButton;
            if let KindState::Button(bs) = &mut frame.kind_state {
                bs.checked ^= is_check;
            }
        }
    }
    let Ok(name) = lua.create_string(button) else {
        return;
    };
    let name = Value::String(name);
    run_click(lua, id, button, || {
        // The secure bar's order: its `OnClick` casts and its `PostClick` re-checks the button
        // (`ActionBarFrame.xml:15-17`).
        for script in ["PreClick", "OnClick", "PostClick"] {
            if let Err(e) = event::fire_widget_handler(
                lua,
                id,
                script,
                vec![name.clone(), Value::Boolean(down)],
            ) {
                crate::script::model_mut_of(lua).record_lua_error(&e);
            }
        }
    });
}

/// Run a click's or double click's scripts (`0x96fd70`, `0x96fdd0`): a Button that is disabled or
/// already inside either runs none, and `button` stands as the current click's button meanwhile,
/// which `IsModifiedClick` reads.
pub(super) fn run_click(lua: &Lua, id: u32, button: &str, scripts: impl FnOnce()) {
    let (h, outer) = {
        let mut model = crate::script::model_mut_of(lua);
        let Some(&h) = model.id_to_frame.get(&id) else {
            return;
        };
        match model.arena.frame_mut(h).map(|f| &mut f.kind_state) {
            None => return,
            Some(KindState::Button(bs)) => {
                if !bs.enabled() || bs.clicking {
                    return;
                }
                bs.clicking = true;
            }
            // Any other kind with an `OnClick` just fires.
            Some(_) => {}
        }
        (h, model.click_button.replace(button.to_string()))
    };
    scripts();
    let mut model = crate::script::model_mut_of(lua);
    model.click_button = outer;
    if let Some(KindState::Button(bs)) = model.arena.frame_mut(h).map(|f| &mut f.kind_state) {
        bs.clicking = false;
    }
}
