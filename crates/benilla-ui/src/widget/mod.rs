//! The widget object model: the frame arena, its regions, and the reference's propagation of
//! show, strata, level, scale and alpha down the frame tree. It runs no Lua: a mutation that
//! moves visibility returns the frames that changed, for the caller to fire `OnShow`/`OnHide`.

use std::collections::HashMap;

use crate::order::{DrawLayer, Strata};

/// The effective-scale epsilon: the client's constant (`0x34800000`, about 2.384e-7), the same one
/// the layout's `OnSizeChanged` gate uses.
pub const SCALE_EPS: f64 = crate::layout::SIZE_EPS;

// ── Handles ──────────────────────────────────────────────────────────────────────────────────

/// A generational handle to a [`Frame`]: it stops resolving once the frame is destroyed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FrameHandle {
    index: u32,
    generation: u32,
}

impl FrameHandle {
    /// Index and generation in one integer, a host's key for the frame's own state.
    #[inline]
    pub fn bits(self) -> u64 {
        (u64::from(self.generation) << 32) | u64::from(self.index)
    }
}

/// A generational handle to a [`Region`] (a texture or fontstring leaf).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RegionHandle {
    index: u32,
    generation: u32,
}

impl RegionHandle {
    /// Index and generation in one integer: the layout gate's fingerprint must see a region swap.
    #[inline]
    pub(crate) fn fingerprint_bits(self) -> u64 {
        (u64::from(self.generation) << 32) | u64::from(self.index)
    }
}

// ── The generational arena ───────────────────────────────────────────────────────────────────

struct Slot<T> {
    generation: u32,
    value: Option<T>,
}

/// `remove` bumps the slot's generation, so an old handle stops resolving.
struct Arena<T> {
    slots: Vec<Slot<T>>,
    free: Vec<u32>,
}

impl<T> Arena<T> {
    fn new() -> Arena<T> {
        Arena {
            slots: Vec::new(),
            free: Vec::new(),
        }
    }

    fn insert(&mut self, value: T) -> (u32, u32) {
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.value = Some(value);
            (index, slot.generation)
        } else {
            let index = self.slots.len() as u32;
            self.slots.push(Slot {
                generation: 0,
                value: Some(value),
            });
            (index, 0)
        }
    }

    fn remove(&mut self, index: u32, generation: u32) -> Option<T> {
        let slot = self.slots.get_mut(index as usize)?;
        if slot.generation != generation {
            return None;
        }
        let taken = slot.value.take();
        if taken.is_some() {
            slot.generation = slot.generation.wrapping_add(1);
            self.free.push(index);
        }
        taken
    }

    fn get(&self, index: u32, generation: u32) -> Option<&T> {
        let slot = self.slots.get(index as usize)?;
        if slot.generation != generation {
            return None;
        }
        slot.value.as_ref()
    }

    fn get_mut(&mut self, index: u32, generation: u32) -> Option<&mut T> {
        let slot = self.slots.get_mut(index as usize)?;
        if slot.generation != generation {
            return None;
        }
        slot.value.as_mut()
    }

    fn iter(&self) -> impl Iterator<Item = (u32, u32, &T)> + '_ {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.value.as_ref().map(|v| (i as u32, s.generation, v)))
    }

    fn iter_mut(&mut self) -> impl Iterator<Item = (u32, u32, &mut T)> + '_ {
        self.slots
            .iter_mut()
            .enumerate()
            .filter_map(|(i, s)| s.value.as_mut().map(|v| (i as u32, s.generation, v)))
    }
}

// ── Widget kinds ─────────────────────────────────────────────────────────────────────────────

mod handle_hash;
mod kinds;
pub use handle_hash::{HandleHasher, HandleMap, HandleSet};
pub use kinds::{
    click_mask_of, minimap_view_radius, model_key, mouse_button_bit, slider_fraction, slider_grab,
    slider_set_value, swipe_rim, ArmedSequence, BlobGroup, BlobHover, BlobPaintKey, BlobRender,
    ButtonState, ButtonVisualState, ColorSelectState, CooldownFlash, CooldownPaint, CooldownState,
    CooldownStep, EditAction, EditBoxState, EditOutcome, EditUnit, FrameKind, InsertMode,
    KindState, LineTags, MessageFrameState, MessageLine, MinimapState, ModelFileFacts, ModelFog,
    ModelLight, ModelPlayHead, ModelState, MovieCaption, MovieState, QuestBlobCache, QuestBlobMesh,
    QuestBlobPaint, QuestPoiState, RegionKind, ScrollFrameState, ScrollingMessageState,
    SequenceFacts, SliderState, StatusBarState, TooltipAnchor, TooltipState, CLICK_LEFT_UP,
    COOLDOWN_FLASH_MS, COOLDOWN_FLASH_RGB, COOLDOWN_SWIPE_ALPHA, MINIMAP_DEFAULT_ARROW_MODEL,
    MINIMAP_DEFAULT_MASK, MINIMAP_DEFAULT_PLAYER_MODEL, MINIMAP_DEFAULT_ZOOM,
    MINIMAP_ENGINE_CHILDREN, MINIMAP_INDOOR_ZOOM_RADIUS, MINIMAP_OUTDOOR_ZOOM_CHUNKS,
    MINIMAP_ZOOM_LEVELS, TOOLTIP_DOUBLE_GAP, TOOLTIP_FADE_SECS, TOOLTIP_LINE_GAP, TOOLTIP_PAD,
    TOOLTIP_TEXTURE_GAP, TOOLTIP_TEXTURE_SLOTS, TOOLTIP_WRAP_WIDTH,
};

// ── Frame and Region nodes ───────────────────────────────────────────────────────────────────

/// A frame slot's few hot facts, mirrored from its node by the arena's mutators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glance {
    generation: u32,
    live: bool,
    pub visible: bool,
    pub kind: FrameKind,
    pub strata: Strata,
    pub level: u16,
    /// [`Frame::insertion_seq`].
    pub seq: u32,
}

impl Glance {
    /// The frame's place in the strata walk: stratum, level, then link order, oldest first.
    #[inline]
    pub fn walk_key(&self) -> (Strata, u16, u32) {
        (self.strata, self.level, self.seq)
    }
}

/// A frame node, the modelled subset of the client's frame object. The `effective_*` fields and the
/// tree links belong to the [`WidgetArena`] mutators: change state through them so it propagates.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub kind: FrameKind,
    /// Layers switched off by `DisableDrawLayer` and back on by `EnableDrawLayer`, bit `n` for
    /// [`DrawLayer::index`] `n`: a frame-level mask, so each region keeps its own shown state
    /// underneath. The hover and `LockHighlight` write HIGHLIGHT's bit too.
    pub disabled_layers: u8,
    /// The global name, which a later duplicate carries without owning ([`WidgetArena::lookup`]).
    pub name: Option<String>,
    pub parent: Option<FrameHandle>,
    /// Child frames in link order, oldest first (the client's child list at `+0x300`).
    pub children: Vec<FrameHandle>,
    /// Owned regions in link order, a detached one included so `destroy` frees it.
    pub regions: Vec<RegionHandle>,
    /// The title region (frame `+0xA8`), also in `regions`. One per frame: a second
    /// `CreateTitleRegion` returns it with its anchors cleared.
    pub title_region: Option<RegionHandle>,
    /// The draw stratum (`frameStrata +0xc0`, default MEDIUM).
    pub strata: Strata,
    /// The level within the stratum (`frameLevel +0xc4`, default 0).
    pub level: u16,
    /// This frame's own alpha byte (`+0xbc`, default 255), which only its own set writes.
    pub alpha: u8,
    /// The parent's effective alpha byte (`+0xbd`), 255 for a top-level frame.
    pub inherited_alpha: u8,
    /// The frame's own Show/Hide bit (`+0xd0`, default true).
    pub shown: bool,
    /// `shown` and every ancestor effectively visible (`+0xd4`).
    pub effective_visible: bool,
    /// `EnableMouse`: the mouse bit (bit 2) of the input mask `[frame+0xcc]`.
    pub mouse_enabled: bool,
    /// `EnableMouseWheel`, or an `<OnMouseWheel>` script at XML load: the mask's wheel bit (3).
    /// A frame with the script but not the bit is transparent to the wheel.
    pub mouse_wheel_enabled: bool,
    /// The separate char and key bits tested at `0x4a0f98` and `0x4a0f93`.
    pub char_enabled: bool,
    pub key_enabled: bool,
    /// `SetClampedToScreen`, geometry flags bit 4: the reference shifts the rect back on screen.
    /// Every GameTooltip is born with it here; the stock tooltips get it from their template,
    /// `GameTooltipTemplate.xml:3`.
    pub clamped_to_screen: bool,
    /// `IgnoreDepth` (`0x4a1d80`, `+0xcc`), the opt-out from the UI's stereo depth.
    pub ignore_depth: bool,
    /// `SetDepth` (`0x4a1c40`, `+0xc4`, default 0): the frame's stereo depth, added to its
    /// ancestors' for `GetEffectiveDepth`. Stored, not drawn: benilla renders no stereo UI.
    pub depth: f32,
    /// `SetDontSavePosition`, frame flag `0x80000`, also XML `dontSavePosition`. Stored: no reader
    /// of the flag is traced in 12340.
    pub dont_save_position: bool,
    /// `SetClampRectInsets` (`0x48eb00`), `[left, right, top, bottom]` in frame units: the clamp
    /// (`0x48944e`) lets the frame that far past each screen edge, scaled by the frame's scale.
    pub clamp_rect_insets: [f32; 4],
    /// `SetHitRectInsets` or `<HitRectInsets>`: the mouse rect's `[left, right, top, bottom]`
    /// inset. Only the hit test reads it; drawing, anchoring and `GetLeft`/`GetWidth` do not.
    pub hit_rect_insets: [f32; 4],
    /// `SetMovable`: only a guard, as `StartMoving` errors without it.
    pub movable: bool,
    /// `SetResizable`: the guard `StartSizing` checks.
    pub resizable: bool,
    /// `SetMinResize` (`GetMinResize`): the resize drag's floor, `(width, height)` in `SetWidth`
    /// units. `0.0` is unbounded per axis; a negative bound clamps. Only the drag reads it, never
    /// `SetWidth` or the layout.
    pub min_resize: (f32, f32),
    /// `SetMaxResize` (`GetMaxResize`): the ceiling, same rules.
    pub max_resize: (f32, f32),
    /// `SetUserPlaced`: the layout cache keeps this frame's position. Every drag stamps it, so the
    /// cache also requires `movable` or `resizable`, at write and at apply.
    pub user_placed: bool,
    /// `SetToplevel`: bit `0x1` of the flag word `[frame+0xb4]` (`movable` `0x100`, `resizable`
    /// `0x200`). It raises nothing; the UI root's raise lifts the nearest toplevel self-or-ancestor
    /// of a clicked or shown frame.
    pub toplevel: bool,
    /// This frame's own scale (`ownScale +0xb8`, default 1.0).
    pub scale: f32,
    /// `layoutScale` = `parentEffective * ownScale`, ε-gated.
    pub effective_scale: f32,
    /// A later client's `ignoreParentScale`, not 1.12: nothing sets it.
    pub ignore_parent_scale: bool,
    /// `GetID`/`SetID` and XML `id`, at `+0xb0`: data for handlers, such as a tab index, not the
    /// script model's frame id. Default 0.
    pub wow_id: i64,
    /// The link position in the `(strata, level)` bucket, re-stamped at the tail on each relink.
    /// Drawing puts the later-linked frame on top; the hit test probes the earlier-linked first.
    pub insertion_seq: u32,
    /// The place in its strata's mouse list, never renumbered: set at each link, where the client
    /// registers a shown frame's events (`0x4960f0`), and when the mouse turns on for a shown frame,
    /// which joins the tail of its level there (`0x48f6d0` -> `0x495670`) but keeps its draw link.
    pub mouse_seq: u64,
    /// The place in its strata's wheel list, kept as [`Self::mouse_seq`] for `EnableMouseWheel`.
    pub wheel_seq: u64,
    /// The place in its strata's char and key lists, kept as [`Self::mouse_seq`] for
    /// `EnableKeyboard`, which registers both (`0x4a0f2b`, `0x4a0f36`).
    pub char_seq: u64,
    pub key_seq: u64,
    /// The creation stamp: the order of the client's frame registry, which each frame joins at its
    /// tail when constructed (`0x494f90`) and level compaction walks.
    pub created_seq: u32,
    pub kind_state: KindState,
    next_decl: u32,
}

impl Frame {
    /// Whether the regions in `layer` draw.
    pub fn draws_layer(&self, layer: DrawLayer) -> bool {
        self.disabled_layers & (1 << layer.index()) == 0
    }

    /// Turn `layer` on or off.
    pub fn set_draw_layer(&mut self, layer: DrawLayer, on: bool) {
        let bit = 1 << layer.index();
        if on {
            self.disabled_layers &= !bit;
        } else {
            self.disabled_layers |= bit;
        }
    }
}

/// A region leaf: a texture or font string owned by one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    pub kind: RegionKind,
    pub owner: FrameHandle,
    pub draw_layer: DrawLayer,
    /// The engine's own order within a layer, which only the EditBox caret sets, to draw over the
    /// text; 1.12 gives Lua and XML no sub-level.
    pub sub_level: i8,
    /// The index within the owner frame, the last within-layer draw tiebreak.
    pub decl_seq: u32,
    /// `Region:SetParent(nil)`: unlinked and not drawn, but not destroyed. The owner's `regions`
    /// keeps it so `destroy` frees it; `SetParent(frame)` relinks.
    pub detached: bool,
}

// ── The arena ────────────────────────────────────────────────────────────────────────────────

/// The frame arena: frames, regions, the name registry and the propagation mutators. The screen
/// root is not a node: a frame with no parent hangs off it. Within a bucket the client's list is a
/// head insert walked tail to head, the same order as the ascending [`Frame::insertion_seq`].
pub struct WidgetArena {
    frames: Arena<Frame>,
    regions: Arena<Region>,
    names: HashMap<String, FrameHandle>,
    /// Names more than one frame was created under: [`Self::frames_named`] scans for these, as
    /// [`Self::names`] holds only the first.
    shared_names: std::collections::HashSet<String>,
    next_insertion: u32,
    next_mouse: u64,
    next_created: u32,
    /// Each stratum's level bound, indexed by [`Strata::index`]: one past the highest level a frame
    /// linked into since the last compaction, which alone lowers it.
    top_level: [u16; Strata::ALL.len()],
    /// The draw list's fingerprint cache ([`crate::order::traversal`]).
    pub(crate) order_cache: crate::order::OrderCache,
    /// Minimap frames ever created, so the state feed notices a new one without a walk.
    minimap_created: u64,
    /// The live frames the host ticks (message fades, model scene clocks, cooldown sweeps), so the tick skips the
    /// rest of the arena. Added at creation, as kinds never change; `destroy` removes its own.
    ticked_kinds: Vec<FrameHandle>,
    /// The live GameTooltips, kept the same way, for the layout pre-pass, fade tick and unit push.
    tooltip_kinds: Vec<FrameHandle>,
    /// The live Minimaps, kept the same way, for the containment, zoom and arrow-facing feeds.
    minimap_kinds: Vec<FrameHandle>,
    /// The live EditBoxes, kept the same way, for the resize re-seat (`reseat_resized`) and the
    /// tick's walk, which flushes every shown box.
    editbox_kinds: Vec<FrameHandle>,
    /// The live WorldFrames, kept the same way, for the tick's walk, which runs the world frame's
    /// own update in its slot.
    world_frame_kinds: Vec<FrameHandle>,
    /// The live ScrollFrames, kept the same way, for the scroll-range pump.
    scroll_kinds: Vec<FrameHandle>,
    /// Each frame slot's generation, kind and effective visibility, beside the arena: the per-tick
    /// walks filter hundreds of rostered frames on these alone, without touching a frame node.
    glances: Vec<Glance>,
    /// Bumped by every link into a level list and every unlink from one ([`Self::link_epoch`]).
    link_epoch: u64,
    /// Bumped by every show or hide that changed what is visible, a frame's or a region's: a
    /// scroll child's span moves with it (`0x48fea0`).
    visibility_epoch: u64,
}

impl Frame {
    /// The own byte times the inherited one over 255, truncated (`0x482e60`).
    pub fn effective_alpha_byte(&self) -> u8 {
        (u16::from(self.alpha) * u16::from(self.inherited_alpha) / 255) as u8
    }

    /// The alpha the frame and its regions draw at, 0.0..=1.0.
    pub fn effective_alpha(&self) -> f32 {
        f32::from(self.effective_alpha_byte()) / 255.0
    }
}

impl Default for WidgetArena {
    fn default() -> WidgetArena {
        WidgetArena::new()
    }
}

/// Whether this kind's constructor enables the mouse, so it takes clicks with no `enableMouse` and
/// no mouse script: the base ctor zeroes the input mask `[frame+0xcc]`, and Button (CheckButton
/// through it), Slider, ColorSelect, EditBox (with char and key) and Minimap set its mouse bit. The
/// ScrollFrame and ScrollingMessageFrame ctors set none; a chat link takes clicks through a
/// mouse-enabled child per span, which `script::pointer` models as rects.
pub fn mouse_enabled_by_ctor(kind: FrameKind) -> bool {
    matches!(
        kind,
        FrameKind::Button
            | FrameKind::CheckButton
            | FrameKind::EditBox
            // The world frame's constructor enables key, mouse, wheel.
            | FrameKind::WorldFrame
            | FrameKind::Slider
            | FrameKind::ColorSelect
            | FrameKind::Minimap
    )
}

impl WidgetArena {
    pub fn new() -> WidgetArena {
        WidgetArena {
            frames: Arena::new(),
            regions: Arena::new(),
            names: HashMap::new(),
            shared_names: Default::default(),
            next_insertion: 0,
            next_mouse: 0,
            next_created: 0,
            top_level: [0; Strata::ALL.len()],
            minimap_created: 0,
            order_cache: Default::default(),
            ticked_kinds: Vec::new(),
            tooltip_kinds: Vec::new(),
            minimap_kinds: Vec::new(),
            editbox_kinds: Vec::new(),
            world_frame_kinds: Vec::new(),
            scroll_kinds: Vec::new(),
            glances: Vec::new(),
            link_epoch: 0,
            visibility_epoch: 0,
        }
    }

    /// Minimap frames ever created, a cheap signal that a new one exists.
    pub fn minimap_created(&self) -> u64 {
        self.minimap_created
    }

    /// The frames the host advances each tick.
    pub fn ticked_kinds(&self) -> &[FrameHandle] {
        &self.ticked_kinds
    }

    pub fn tooltip_kinds(&self) -> &[FrameHandle] {
        &self.tooltip_kinds
    }

    pub fn minimap_kinds(&self) -> &[FrameHandle] {
        &self.minimap_kinds
    }

    pub fn editbox_kinds(&self) -> &[FrameHandle] {
        &self.editbox_kinds
    }

    pub fn world_frame_kinds(&self) -> &[FrameHandle] {
        &self.world_frame_kinds
    }

    pub fn scroll_kinds(&self) -> &[FrameHandle] {
        &self.scroll_kinds
    }

    /// A live frame's kind and effective visibility, read off the compact side table.
    #[inline]
    pub fn glance(&self, h: FrameHandle) -> Option<Glance> {
        self.glances
            .get(h.index as usize)
            .copied()
            .filter(|g| g.live && g.generation == h.generation)
    }

    /// Whether `h` is live and effectively visible ([`Self::glance`]).
    #[inline]
    pub fn is_visible(&self, h: FrameHandle) -> bool {
        self.glance(h).is_some_and(|g| g.visible)
    }

    /// How many times a frame has linked into or unlinked from a level list: a walk over the lists
    /// compares it to notice a handler's show, hide, raise, strata or level change.
    pub fn link_epoch(&self) -> u64 {
        self.link_epoch
    }

    /// Copy `h`'s visibility and walk key from its node into its glance.
    fn sync_glance(&mut self, h: FrameHandle) {
        let Some(f) = self.frames.get(h.index, h.generation) else {
            return;
        };
        let g = &mut self.glances[h.index as usize];
        g.visible = f.effective_visible;
        g.strata = f.strata;
        g.level = f.level;
        g.seq = f.insertion_seq;
    }

    /// How many shows and hides have changed what is visible ([`Self::note_visibility_change`]).
    pub fn visibility_epoch(&self) -> u64 {
        self.visibility_epoch
    }

    /// Count a show or hide that changed what is visible.
    pub fn note_visibility_change(&mut self) {
        self.visibility_epoch = self.visibility_epoch.wrapping_add(1);
    }

    // ── Read access ────────────────────────────────────────────────────────────────────────────

    pub fn frame(&self, h: FrameHandle) -> Option<&Frame> {
        self.frames.get(h.index, h.generation)
    }

    /// Direct edits skip propagation: shown, strata, level, scale, alpha and parent go through
    /// the mutators.
    pub fn frame_mut(&mut self, h: FrameHandle) -> Option<&mut Frame> {
        self.frames.get_mut(h.index, h.generation)
    }

    pub fn region(&self, h: RegionHandle) -> Option<&Region> {
        self.regions.get(h.index, h.generation)
    }

    pub fn region_mut(&mut self, h: RegionHandle) -> Option<&mut Region> {
        self.regions.get_mut(h.index, h.generation)
    }

    /// Every live frame, in arena order, not draw order.
    pub fn iter_frames(&self) -> impl Iterator<Item = (FrameHandle, &Frame)> + '_ {
        self.frames
            .iter()
            .map(|(index, generation, f)| (FrameHandle { index, generation }, f))
    }

    /// Every live frame, mutably, for [`Frame::kind_state`].
    pub fn iter_frames_mut(&mut self) -> impl Iterator<Item = (FrameHandle, &mut Frame)> + '_ {
        self.frames
            .iter_mut()
            .map(|(index, generation, f)| (FrameHandle { index, generation }, f))
    }

    /// Move `h` to its bucket's tail and grow its stratum's level bound, as the client's level-list
    /// add does (`0x495de0`): show on becoming visible, and strata or
    /// level on a visible frame.
    pub(crate) fn resequence_to_tail(&mut self, h: FrameHandle) {
        if let Some(f) = self.frame(h) {
            self.grow_top_level(f.strata, f.level);
        }
        // The stamp is `INSERTION_BITS` wide in the packed `ZKey`: at the cap, renumber every
        // frame in its current order, which changes no draw order.
        if self.next_insertion >= (1 << crate::order::INSERTION_BITS) {
            let mut order: Vec<FrameHandle> =
                self.iter_frames().map(|(handle, _)| handle).collect();
            order.sort_by_key(|&fh| self.frame(fh).map_or(0, |f| f.insertion_seq));
            for (i, fh) in order.iter().enumerate() {
                if let Some(f) = self.frame_mut(*fh) {
                    f.insertion_seq = i as u32;
                }
                self.sync_glance(*fh);
            }
            self.next_insertion = order.len() as u32;
        }
        let (seq, mouse) = (self.next_insertion, self.next_mouse);
        if let Some(f) = self.frame_mut(h) {
            f.insertion_seq = seq;
            f.mouse_seq = mouse;
            f.wheel_seq = mouse;
            f.char_seq = mouse;
            f.key_seq = mouse;
            self.next_insertion += 1;
            self.next_mouse += 1;
        }
        self.sync_glance(h);
        self.link_epoch = self.link_epoch.wrapping_add(1);
    }

    /// A stratum's level bound ([`Self::compress_strata`]).
    pub fn top_level(&self, strata: Strata) -> u16 {
        self.top_level[usize::from(strata.index())]
    }

    /// A link at `level` lifts the bound past it (`0x495de0`).
    fn grow_top_level(&mut self, strata: Strata, level: u16) {
        let top = &mut self.top_level[usize::from(strata.index())];
        *top = (*top).max(level.saturating_add(1));
    }

    /// The first frame created with `name`; a later duplicate never takes it over.
    pub fn lookup(&self, name: &str) -> Option<FrameHandle> {
        self.names.get(name).copied()
    }

    /// Every live frame named `name`, in arena order: the index's one frame for a name created
    /// once, a scan for a name created more than once.
    pub fn frames_named<'a>(
        &'a self,
        name: &'a str,
    ) -> Box<dyn Iterator<Item = (FrameHandle, &'a Frame)> + 'a> {
        if self.shared_names.contains(name) {
            Box::new(
                self.iter_frames()
                    .filter(move |(_, f)| f.name.as_deref() == Some(name)),
            )
        } else {
            Box::new(
                self.lookup(name)
                    .and_then(|h| self.frame(h).map(|f| (h, f)))
                    .into_iter(),
            )
        }
    }

    // ── Create / destroy ────────────────────────────────────────────────────────────────────────

    /// Create a frame as the client's ctor does, whatever the parent: shown, MEDIUM, level 0, own
    /// scale and alpha 1.0. A dead `parent` makes a top-level frame.
    pub fn create(
        &mut self,
        kind: FrameKind,
        name: Option<String>,
        parent: Option<FrameHandle>,
    ) -> FrameHandle {
        let parent = parent.filter(|&p| self.frame(p).is_some());
        let parent_visible = parent.is_none_or(|p| self.frame(p).unwrap().effective_visible);
        let parent_scale = parent.map_or(1.0, |p| self.frame(p).unwrap().effective_scale);

        let insertion_seq = self.next_insertion;
        self.next_insertion += 1;
        let mouse_seq = self.next_mouse;
        self.next_mouse += 1;
        let created_seq = self.next_created;
        self.next_created += 1;

        let shown = true;
        let scale = 1.0f32;
        // The ctor parents the frame through `SetParent`'s core (`0x492621`), which inherits.
        let inherited_alpha = parent.map_or(255, |p| self.frame(p).unwrap().effective_alpha_byte());

        let frame = Frame {
            // The constructor turns every layer on but HIGHLIGHT (`0x492626`-`0x49263e`).
            disabled_layers: 1 << DrawLayer::Highlight.index(),
            kind,
            name: name.clone(),
            parent,
            children: Vec::new(),
            regions: Vec::new(),
            title_region: None,
            // The WorldFrame ctor alone writes stratum 0, WORLD; the rest start MEDIUM.
            strata: if kind == FrameKind::WorldFrame {
                Strata::World
            } else {
                Strata::default()
            },
            level: 0,
            alpha: 255,
            inherited_alpha,
            shown,
            effective_visible: shown && parent_visible,
            mouse_enabled: mouse_enabled_by_ctor(kind),
            // The WorldFrame ctor takes the wheel; the reference's ScrollFrame and
            // ScrollingMessageFrame ctors do not, and a stock one takes it from `<OnMouseWheel>`.
            mouse_wheel_enabled: matches!(
                kind,
                FrameKind::ScrollingMessageFrame | FrameKind::ScrollFrame | FrameKind::WorldFrame
            ),
            // The EditBox ctor enables its char and key events (`0x966b70`), so a box is in the
            // key walk from birth and answers there before a keyboard frame below it.
            char_enabled: kind == FrameKind::EditBox,
            key_enabled: kind == FrameKind::EditBox,
            clamped_to_screen: matches!(kind, FrameKind::GameTooltip),
            ignore_depth: false,
            depth: 0.0,
            dont_save_position: false,
            clamp_rect_insets: [0.0; 4],
            hit_rect_insets: [0.0; 4],
            movable: false,
            resizable: false,
            min_resize: (0.0, 0.0),
            max_resize: (0.0, 0.0),
            user_placed: false,
            toplevel: false,
            scale,
            effective_scale: parent_scale * scale,
            ignore_parent_scale: false,
            wow_id: 0,
            insertion_seq,
            mouse_seq,
            wheel_seq: mouse_seq,
            char_seq: mouse_seq,
            key_seq: mouse_seq,
            created_seq,
            kind_state: match kind {
                FrameKind::StatusBar => KindState::StatusBar(StatusBarState::default()),
                // The check button class extends the button class by one field,
                // `ButtonState::checked`.
                FrameKind::Button | FrameKind::CheckButton => {
                    KindState::Button(ButtonState::default())
                }
                FrameKind::EditBox => KindState::EditBox(EditBoxState::default()),
                FrameKind::ScrollingMessageFrame => {
                    KindState::ScrollingMessage(kinds::ScrollingMessageState::default())
                }
                FrameKind::MessageFrame => KindState::Message(kinds::MessageFrameState::default()),
                FrameKind::ScrollFrame => KindState::Scroll(kinds::ScrollFrameState::default()),
                FrameKind::Slider => KindState::Slider(kinds::SliderState::default()),
                FrameKind::ColorSelect => {
                    KindState::ColorSelect(kinds::ColorSelectState::default())
                }
                // The character model base extends the model class, adding only a turn-animation
                // pair, which is not modelled.
                k if k.is_model() => KindState::Model(kinds::ModelState::default()),
                FrameKind::Minimap => KindState::Minimap(kinds::MinimapState::default()),
                FrameKind::GameTooltip => KindState::Tooltip(kinds::TooltipState::default()),
                FrameKind::Cooldown => KindState::Cooldown(CooldownState::default()),
                FrameKind::QuestPoiFrame => KindState::QuestPoi(kinds::QuestPoiState::default()),
                FrameKind::MovieFrame => KindState::Movie(kinds::MovieState::default()),
                _ => KindState::None,
            },
            next_decl: 0,
        };

        if matches!(kind, FrameKind::Minimap) {
            self.minimap_created += 1;
        }
        let ticked = matches!(
            kind,
            FrameKind::ScrollingMessageFrame
                | FrameKind::MessageFrame
                | FrameKind::Model
                | FrameKind::PlayerModel
                | FrameKind::DressUpModel
                | FrameKind::TabardModel
                | FrameKind::Cooldown
        );
        let visible = frame.effective_visible;
        if visible {
            self.grow_top_level(frame.strata, frame.level);
            self.link_epoch = self.link_epoch.wrapping_add(1);
        }
        let glance_order = (frame.strata, frame.level, frame.insertion_seq);
        let (index, generation) = self.frames.insert(frame);
        let handle = FrameHandle { index, generation };
        let glance = Glance {
            generation,
            live: true,
            visible,
            kind,
            strata: glance_order.0,
            level: glance_order.1,
            seq: glance_order.2,
        };
        match self.glances.get_mut(index as usize) {
            Some(g) => *g = glance,
            None => self.glances.push(glance),
        }
        if ticked {
            self.ticked_kinds.push(handle);
        }
        if matches!(kind, FrameKind::GameTooltip) {
            self.tooltip_kinds.push(handle);
        }
        if matches!(kind, FrameKind::ScrollFrame) {
            self.scroll_kinds.push(handle);
        }
        if let Some(p) = parent {
            self.frame_mut(p)
                .expect("live parent")
                .children
                .push(handle);
        }
        if let Some(n) = name {
            match self.names.entry(n) {
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(handle);
                }
                std::collections::hash_map::Entry::Occupied(o) => {
                    self.shared_names.insert(o.key().clone());
                }
            }
        }
        if matches!(kind, FrameKind::EditBox) {
            self.editbox_kinds.push(handle);
            self.build_editbox_engine_regions(handle);
        }
        if matches!(kind, FrameKind::WorldFrame) {
            self.world_frame_kinds.push(handle);
        }
        if matches!(kind, FrameKind::Minimap) {
            self.minimap_kinds.push(handle);
            // The `CMinimap` ctor's last act, so a `CreateFrame("Minimap")` has its nine children
            // before its `OnLoad` too.
            self.build_minimap_engine_children(handle);
        }
        handle
    }

    /// Build the five regions the edit box constructor gives every EditBox, in its order: the text
    /// FontString `E+0x2b0` (`(E, 2, 1)`), three selection quads `E+0x2d8/0x2dc/0x2e0`
    /// (`(E, 2, 0)`) and the caret `E+0x2f0` (`(E, 3, 1)`). `GetRegions` lists them first, hidden
    /// or not, so authored `<Layers>` regions start at index 6. The quads carry no texture: caret
    /// and selection paint host-side.
    fn build_editbox_engine_regions(&mut self, eb: FrameHandle) {
        // OVERLAY here; the reference ctor puts the text in layer 2, ARTWORK (`(E, 2, 1)`).
        let text = self.create_region(eb, RegionKind::FontString, DrawLayer::Overlay, 0);
        let mut selection = [None; 3];
        for slot in &mut selection {
            *slot = self.create_region(eb, RegionKind::Texture, DrawLayer::Artwork, 0);
        }
        let caret = self.create_region(eb, RegionKind::Texture, DrawLayer::Overlay, 1);
        if let Some(KindState::EditBox(s)) = self.frame_mut(eb).map(|f| &mut f.kind_state) {
            s.text_region = text;
            s.selection_regions = selection;
            s.caret_region = caret;
        }
    }

    /// Build a Minimap's nine engine `Model` children, the ninth its player arrow. They are born
    /// anonymous and without a model file; the minimap's XML load assigns the paths.
    fn build_minimap_engine_children(&mut self, minimap: FrameHandle) {
        let mut ninth = None;
        for _ in 0..kinds::MINIMAP_ENGINE_CHILDREN {
            ninth = Some(self.create(FrameKind::Model, None, Some(minimap)));
        }
        if let Some(KindState::Minimap(m)) = self.frame_mut(minimap).map(|f| &mut f.kind_state) {
            m.player_arrow = ninth;
        }
    }

    /// Destroy a frame and its subtree, with their regions and the names they own.
    pub fn destroy(&mut self, h: FrameHandle) {
        let Some(frame) = self.frame(h) else {
            return;
        };
        let children = frame.children.clone();
        let regions = frame.regions.clone();
        let parent = frame.parent;
        let name = frame.name.clone();
        // Each recursive call removes its own handle, so the registries hold no dead frame.
        self.ticked_kinds.retain(|&t| t != h);
        self.tooltip_kinds.retain(|&t| t != h);
        self.minimap_kinds.retain(|&t| t != h);
        self.editbox_kinds.retain(|&t| t != h);
        self.world_frame_kinds.retain(|&t| t != h);
        self.scroll_kinds.retain(|&t| t != h);

        for c in children {
            self.destroy(c);
        }
        for r in regions {
            self.regions.remove(r.index, r.generation);
        }
        if let Some(p) = parent {
            if let Some(pf) = self.frame_mut(p) {
                pf.children.retain(|&c| c != h);
            }
        }
        if let Some(n) = name {
            if self.names.get(&n) == Some(&h) {
                self.names.remove(&n);
            }
        }
        if let Some(f) = self.frames.remove(h.index, h.generation) {
            self.glances[h.index as usize].live = false;
            if f.effective_visible {
                self.link_epoch = self.link_epoch.wrapping_add(1);
            }
        }
    }

    pub fn create_region(
        &mut self,
        owner: FrameHandle,
        kind: RegionKind,
        draw_layer: DrawLayer,
        sub_level: i8,
    ) -> Option<RegionHandle> {
        if self
            .frame(owner)
            .is_some_and(|f| f.next_decl >= 1 << crate::order::DECL_BITS)
        {
            self.renumber_decls(owner);
        }
        let decl_seq = {
            let f = self.frame_mut(owner)?;
            let d = f.next_decl;
            f.next_decl += 1;
            d
        };
        let (index, generation) = self.regions.insert(Region {
            kind,
            owner,
            draw_layer,
            sub_level,
            decl_seq,
            detached: false,
        });
        let handle = RegionHandle { index, generation };
        self.frame_mut(owner)
            .expect("live owner")
            .regions
            .push(handle);
        Some(handle)
    }

    /// Close the `decl_seq` gaps freed regions left, keeping their order, so a frame that keeps
    /// rebuilding its backdrop never overflows the sort key's declaration field.
    fn renumber_decls(&mut self, owner: FrameHandle) {
        let Some(regions) = self.frame(owner).map(|f| f.regions.clone()) else {
            return;
        };
        for (i, rh) in regions.iter().enumerate() {
            if let Some(r) = self.regions.get_mut(rh.index, rh.generation) {
                r.decl_seq = i as u32;
            }
        }
        if let Some(f) = self.frame_mut(owner) {
            f.next_decl = regions.len() as u32;
        }
    }

    /// Free one region, as only the SimpleHTML text set does in the client, pool-freeing the last
    /// parse's blocks. The caller drops the region's script-model state too, and never frees a
    /// region some state holds by handle.
    pub fn destroy_region(&mut self, h: RegionHandle) -> bool {
        let Some(region) = self.region(h) else {
            return false;
        };
        let owner = region.owner;
        if let Some(f) = self.frame_mut(owner) {
            f.regions.retain(|&r| r != h);
            if f.title_region == Some(h) {
                f.title_region = None;
            }
        }
        self.regions.remove(h.index, h.generation).is_some()
    }
}

/// The two walks the reference registers separately.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyboardChannel {
    /// Kind-0 buckets, vtable `+0xa0` (`0x4942f0`), fires `OnChar` with the literal character.
    Char,
    /// Kind-1 buckets, vtable `+0xa4` (`0x494450`), fires `OnKeyDown` with the key name.
    KeyDown,
}

mod propagation;

#[cfg(test)]
mod tests;
