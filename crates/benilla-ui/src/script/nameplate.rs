//! The nameplate widgets: the reference's nameplate frame (`0x98f790`), an anonymous plain frame
//! with its mouse disabled, parented to the `WorldFrame` at strata WORLD, stepped to level 20 for
//! the target's plate and 10 for any other (`0x98ea16`-`0x98ea22`). The pointer never lands on one:
//! the world frame's layer update picks the plate under it ([`UiScript::pick_nameplate_focus`]).
//! 3.3.5a plate addons find it in `WorldFrame:GetChildren()` and read it positionally: eleven
//! regions in the constructor's creation order, then two children, the health bar and the cast
//! bar. Addons take plates over, so static properties are written once, anchors when the window
//! changes and state when it moves.

use crate::layout::{Anchor, Point};
use crate::order::DrawLayer;
use crate::widget::{FrameHandle, FrameKind, KindState, RegionHandle, RegionKind};

use super::model::Model;
use super::UiScript;
use super::{BlendMode, FontShadow, JustifyV, RegionData, TexCoords};

/// Region 1's art, the threat flash; addons identify a plate by it or by region 2's.
pub const FLASH_TEXTURE: &str = "Interface\\TargetingFrame\\UI-TargetingFrame-Flash";
/// Region 2's art, and region 3's mirrored.
pub const BORDER_TEXTURE: &str = "Interface\\Tooltips\\Nameplate-Border";
/// Region 6's art, the highlight; addons read mouseover from its `IsShown()`.
pub const GLOW_TEXTURE: &str = "Interface\\Tooltips\\Nameplate-Glow";
/// Region 9's art, the boss and out-of-range skull.
pub const SKULL_TEXTURE: &str = "Interface\\TargetingFrame\\UI-TargetingFrame-Skull";
/// Region 10's art, a 4-column atlas.
pub const RAID_ICON_TEXTURE: &str = "Interface\\TargetingFrame\\UI-RaidTargetingIcons";
/// Region 11's art, the elite dragon beside the level.
pub const ELITE_TEXTURE: &str = "Interface\\Tooltips\\EliteNameplateIcon";
/// The health bar's fill, which `GetStatusBarTexture()` returns.
pub const BAR_FILL_TEXTURE: &str = "Interface\\TargetingFrame\\UI-TargetingFrame-BarFill";
/// Region 4's art, the cast bar's when the cast cannot be interrupted, in place of the border.
pub const CAST_SHIELD_TEXTURE: &str = "Interface\\Tooltips\\Nameplate-CastBar-Shield";
/// `NAMEPLATE_FONT`: Friz Quadrata.
pub const PLATE_FONT: &str = "Fonts\\FRIZQT__.TTF";

/// The per-frame step's plate levels (`0x98ea16`-`0x98ea22`): the target's plate over every
/// other, each moving its bars with it. The draw walks levels outermost and each level's layers
/// inside, so a bar a level under its plate draws before the border that caps it.
const TARGET_PLATE_LEVEL: u16 = 20;
const PLATE_LEVEL: u16 = 10;

/// The plate geometry that follows from the window rather than the unit, in FrameXML units with
/// the seam scale divided out. Written only when it changes, so an addon's bar anchor survives.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlateGeometry {
    pub width: f32,
    pub height: f32,
    /// The health bar, from the plate's BOTTOMLEFT.
    pub bar_off_x: f32,
    pub bar_off_y: f32,
    pub bar_width: f32,
    pub bar_height: f32,
    /// The level text's CENTER, from the plate's BOTTOMRIGHT (x is subtracted, y added).
    pub level_off_x: f32,
    pub level_off_y: f32,
    /// The skull's side; its CENTER is the level text's.
    pub skull_size: f32,
    pub raid_size: f32,
    /// The threat flash's size and its TOP's offset from the plate's TOP.
    pub flash_width: f32,
    pub flash_height: f32,
    pub flash_off_x: f32,
    pub flash_off_y: f32,
    /// The elite icon's size and its CENTER's offset from the level text's CENTER.
    pub elite_width: f32,
    pub elite_height: f32,
    pub elite_off_x: f32,
    pub elite_off_y: f32,
    /// The cast bar's inset from its border's BOTTOMRIGHT, 0.003125 gx (`[0xaa3528]`).
    pub cast_off: f32,
    /// The cast icon's side, 0.01 gx.
    pub cast_icon_size: f32,
    pub name_height: f32,
    pub level_height: f32,
    /// The text's drop-shadow step, seam divided out like the rest: one logical pixel at any
    /// window size, since the text path multiplies it by the seam.
    pub shadow_offset: f32,
}

/// One plate's per-frame state: everything that can move while the plate is alive.
#[derive(Clone, Debug, PartialEq)]
pub struct PlateState {
    /// The unit's GUID and the plate's identity: a plate is bound to its unit for its life
    /// (`[unit+0xc38]`), and addons cache per-plate state on the frame.
    pub key: u64,
    /// Where the plate's top centre lands, in FrameXML units from the screen's bottom-left; the
    /// plate hangs below it.
    pub top_centre: (f32, f32),
    /// `UNIT_FIELD_HEALTH` and `UNIT_FIELD_MAXHEALTH`, raw: `GetValue()` is the health, not a
    /// fraction, and `GetMinMaxValues()` is `(0, max)`; plate addons divide.
    pub health: f32,
    pub max_health: f32,
    /// The bar's reaction colour, exact: addons read the unit's reaction from `GetStatusBarColor`.
    pub bar_colour: [f32; 3],
    pub name: String,
    /// The level to show, or `None` before `UNIT_FIELD_LEVEL` arrives: an empty seat, not a skull.
    /// The level seat is written from these three at a bind and at a walk with the levels flag
    /// set alone ([`UiScript::set_nameplate_levels`]); between them it holds what was written.
    pub level: Option<u32>,
    /// Show the skull in the level's seat instead of a number.
    pub skull: bool,
    pub level_colour: [f32; 3],
    /// The elite icon shows (`0x98e6e0`): the boss flag, or an elite or rare-elite rank. Written
    /// by a bind alone, as its only caller is the initialise (`0x98f390`).
    pub elite: bool,
    /// The raid-target mark, 0-based, or `None`.
    pub raid_icon: Option<u8>,
    /// The plate's alpha: exactly 1.0 for the target, dimmed otherwise. Addons find the target
    /// plate by `GetAlpha() == 1`.
    pub alpha: f32,
    /// Mouseover or target: the bar brightens.
    pub lit: bool,
    /// The unit is the player's target: its plate steps to the higher level (`0x98e9ff`), and the
    /// focus pick passes over it (`0x72720e`-`0x727227`).
    pub target: bool,
    /// The plate's depth, the view-space z of its projected point (`0x715720` -> `0x4f6dc9`): the
    /// focus pick's key, where the smaller wins an overlap (`[plate+0x2e8]`, `0x727258`).
    pub depth: f32,
    /// The cast bar as last pushed; `None` is the stop's bar, hidden over 0..0 at 0 (`0x715b40`).
    pub cast: Option<PlateCast>,
    /// The player's status on the unit's threat list as `0x7374c0` answers it, 0 off the list:
    /// past 1, with the threat warning on, the flash shows in its colour (`0x98e9f0`).
    pub threat: u8,
}

impl PlateState {
    /// The level seat's view this state carries.
    pub fn level_view(&self) -> PlateLevel {
        PlateLevel {
            level: self.level,
            skull: self.skull,
            colour: self.level_colour,
        }
    }
}

/// The level seat as the level writer (`0x98ef10`) decides it: the number in its con colour, or
/// the skull, which leaves the number's text and colour as they stood.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlateLevel {
    pub level: Option<u32>,
    pub skull: bool,
    pub colour: [f32; 3],
}

/// The plate cast bar as the frame draws it this frame.
#[derive(Clone, Debug, PartialEq)]
pub struct PlateCast {
    /// The bar shows; clear on a bar hidden over the range it was pushed (`0x98e7e0`).
    pub shown: bool,
    pub min: f32,
    pub max: f32,
    pub value: f32,
    /// The bar's colour and alpha.
    pub colour: [f32; 4],
    /// Not interruptible: the shield shows in place of the border and the bar and icon move.
    pub shielded: bool,
    /// The spell's icon path.
    pub icon: Option<String>,
    /// The border, shield and icon alpha.
    pub alpha: f32,
    /// The writer's count of pushes (`0x98f040`): a view whose count moved was pushed, one that
    /// kept it is the per-frame step's (`0x98e9f0`), which sets the value and fades and never shows.
    pub push: u32,
}

/// One unit of the render's plate walk, in the walk's order (`0x4f90af` -> `0x4f6a77`): the unit's
/// guid and, when its gate passed (`0x72b36d`), its entry in the frame's states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlateVisit {
    pub key: u64,
    /// The index into the sync's states, `None` for a unit the gate refused.
    pub state: Option<u32>,
}

/// One pooled plate's widgets: the regions in the constructor's creation order, then the bars.
#[derive(Debug)]
struct Plate {
    frame: FrameHandle,
    flash: RegionHandle,
    border: RegionHandle,
    cast_border: RegionHandle,
    cast_shield: RegionHandle,
    cast_icon: RegionHandle,
    glow: RegionHandle,
    name: RegionHandle,
    level: RegionHandle,
    skull: RegionHandle,
    raid: RegionHandle,
    elite: RegionHandle,
    bar: FrameHandle,
    fill: RegionHandle,
    cast_bar: FrameHandle,
    cast_fill: RegionHandle,
    /// Last frame's state, so [`Plate::drive`] writes only what moved; `None` while retired.
    last: Option<PlateState>,
    /// The seat its anchor holds, `None` while retired: the seat pass writes it only when it moved.
    seated: Option<(f32, f32)>,
    /// The walk that last visited the plate's unit ([`NamePlates::walk`]).
    visited: u32,
    /// The geometry its anchors were written under, `None` before the first lay-out. Kept per
    /// plate, so a plate the pool grows later is laid out too.
    laid_out: Option<PlateGeometry>,
    /// The damage timer in ms, `[plate+0x2f0]`: set to [`DAMAGE_FEEDBACK_MS`] by a hit, run down
    /// by the per-frame step, which restores the name's colour once it reaches 0.
    damage_ms: i32,
}

impl Plate {
    fn key(&self) -> Option<u64> {
        self.last.as_ref().map(|s| s.key)
    }
}

/// The plate pool, grown on demand and never shrunk or reordered: addons scan only the children
/// past the count they last saw, so a compacted list would hide every later plate from them.
#[derive(Debug, Default)]
pub(crate) struct NamePlates {
    plates: Vec<Plate>,
    /// Each live unit's pool slot, by [`PlateState::key`]: the reference's `[unit+0xc38]`.
    assigned: std::collections::HashMap<u64, usize>,
    /// Frame to pool slot, never removed: plates are never destroyed.
    by_frame: std::collections::HashMap<FrameHandle, usize>,
    /// The live plates' slots in the last walk's seat order, the list the focus pick walks
    /// (`[0xadaa88]` through `[plate+0x2a0]`).
    seat_order: Vec<usize>,
    /// The focused plate's slot, `[0xca1204]`: the plate the pointer picked, its glow up.
    focus: Option<usize>,
    geometry: Option<PlateGeometry>,
    /// The walk's count, which stamps each plate its walk visits.
    walk: u32,
    /// The walk's entries that bind, write or release a plate, the buffer kept across frames.
    stops: Vec<u32>,
    /// The levels flag, bit `0x2` of `[0xca1208]` (`0x7153a0`): set, the walk rewrites every held
    /// plate's level seat (`0x72576e` -> `0x725778`).
    levels_due: bool,
    /// The UI clock at the last sync, so each sync's per-frame step runs its plates' damage
    /// timers down by the frame's elapsed time.
    clock: Option<f64>,
    /// This sync's elapsed ms, truncated as the step's conversion does (`0x98ea31`-`0x98ea3a`).
    step_ms: i32,
}

/// What one model write fires once its borrow ends: `OnShow`/`OnHide` for frames whose visibility
/// flipped.
#[derive(Default)]
struct SyncEffects {
    visibility: Vec<FrameHandle>,
}

/// What one unit's step still owes once its first write's borrow ends, each written and its script run in the bind's order ([`finish_step`]).
struct PlateStep {
    slot: usize,
    frame: FrameHandle,
    bar: FrameHandle,
    cast_bar: FrameHandle,
    /// A plate the pool grew: its frames' first hides.
    effects: SyncEffects,
    /// The unit took the plate this step: the cast bar's reset, the look and the show are owed.
    fresh: bool,
    /// The health or its max moved since the last step: the bar's load is owed.
    health: bool,
    /// The cast moved: the cast bar's write is owed, from the cast the plate last showed.
    cast: Option<Option<PlateCast>>,
}

/// The damage timer a hit sets, 5000 ms (`0x98e5c7`).
const DAMAGE_FEEDBACK_MS: i32 = 5000;

/// The cast bar's colour after the initialise's reset: a=1, r=0.7, g=0, b=1 (`0x98f663`-`0x98f686`).
const RESET_CAST_COLOUR: [f32; 4] = [0.7, 0.0, 1.0, 1.0];

/// The rest of one unit's step, in the bind's order with no model borrow held across a script. A bind runs the plate's initialise (`0x7256ee` -> `0x98f390`) on a plate that holds its new guid (`0x98f3a2`, `0x98f3c4`) and a whitened name (`0x98f3ca`, [`bind_and_drive`]) over its previous look: the bar's load (`0x98f47f` -> `0x990280`, the value at `0x990300`), the cast bar's reset to 0..0 and 0 (`0x98f648`, `0x98f661`) and to [`RESET_CAST_COLOUR`], and only then the unit's look, from the name's text (`0x98f746`) to the raid mark (`0x98f778`); the show follows (`0x7256f9`), then the cast bar's feed (`0x725755`), all ahead of the next unit's plate.
fn finish_step(lua: &mlua::Lua, step: PlateStep, state: &PlateState) {
    fire_effects(lua, step.effects);
    if step.health {
        super::statusbar::engine_load(lua, step.bar, 0.0, state.max_health, state.health);
    }
    if step.fresh {
        super::statusbar::engine_load(lua, step.cast_bar, 0.0, 0.0, 0.0);
        let shown = {
            let mut model = crate::script::model_mut_of(lua);
            // The reset's fill colour through the bar's colour setter (`0x98f689`, `0x98f69c`).
            let fill = model.nameplates.plates[step.slot].cast_fill;
            model.region_data.entry(fill).or_default().vertex_color = Some(RESET_CAST_COLOUR);
            Plate::drive(&mut model, step.slot, state, true);
            model.arena.set_shown(step.frame, true)
        };
        super::event::fire_visibility_changes(lua, shown);
    }
    if let Some(was) = step.cast {
        Plate::drive_cast(lua, step.slot, was.as_ref(), state.cast.as_ref());
    }
    // The level's and flash's first writes are the per-frame step's (`0x98e9f0`), after the show
    // and the cast feed, so the bind's scripts still read the constructor's or last unit's.
    if step.fresh {
        Plate::step(&mut crate::script::model_mut_of(lua), step.slot, state);
    }
}

/// Fire one write's effects with no model borrow held: the hide (`0x725870`) runs its script in the call, ahead of the next unit's plate.
fn fire_effects(lua: &mlua::Lua, effects: SyncEffects) {
    if !effects.visibility.is_empty() {
        super::event::fire_visibility_changes(lua, effects.visibility);
    }
}

impl UiScript {
    /// The render's plate step over the frame's units (`0x4f8ea0`): `walk` names every unit in the
    /// walk's order and `states` the shown plates in seat order. A unit whose gate passed binds a
    /// plate and shows it or writes what moved (`0x72b37d` -> `0x7256c0`), one it refused releases
    /// its plate (`0x72b38c` -> `0x725840`), each with its handlers run before the next unit's; the
    /// seats follow the whole walk (`0x4f90dd` -> `0x725890`), so an `OnShow` reads the plate ahead
    /// of this frame's seat. A caller that runs Lua lends its state around this. An unchanged
    /// `geometry` costs nothing.
    pub fn sync_nameplates(
        &mut self,
        geometry: PlateGeometry,
        walk: &[PlateVisit],
        states: &[PlateState],
    ) {
        let lua = self.lua();
        let (world, relayout) = {
            let mut model = crate::script::model_mut_of(lua);
            // No WorldFrame (no interface loaded), no plates: no addon walks an invented root.
            let Some(world) = model.arena.lookup("WorldFrame") else {
                return;
            };
            let relayout = model.nameplates.geometry != Some(geometry);
            model.nameplates.geometry = Some(geometry);
            let now = model.now;
            let elapsed = model
                .nameplates
                .clock
                .map_or(0.0, |was| (now - was).max(0.0));
            model.nameplates.clock = Some(now);
            model.nameplates.step_ms = (elapsed * 1000.0) as i32;
            (world, relayout)
        };
        walk_plates(lua, Some((world, geometry)), walk, states);
        let mut model = crate::script::model_mut_of(lua);
        // The seat pass (`0x725890`): each live plate's point (`0x725916`), in the list's order,
        // the order the focus pick walks.
        let mut order = std::mem::take(&mut model.nameplates.seat_order);
        order.clear();
        for state in states {
            if let Some(&slot) = model.nameplates.assigned.get(&state.key) {
                Plate::seat(&mut model, slot, world, state.top_centre);
                order.push(slot);
            }
        }
        model.nameplates.seat_order = order;
        // A geometry change reaches retired plates too: addons still read them in the child list.
        if relayout {
            for i in 0..model.nameplates.plates.len() {
                if model.nameplates.plates[i].laid_out != Some(geometry) {
                    Plate::lay_out(&mut model, i, geometry);
                }
            }
        }
    }

    /// Whether a plate is live or bound: `false` once every plate is retired, when a retire has
    /// nothing to hide and no handler to run.
    pub fn nameplates_live(&self) -> bool {
        let model = self.model_ref();
        !model.nameplates.assigned.is_empty()
            || model.nameplates.plates.iter().any(|p| p.last.is_some())
    }

    /// The focus pick (`0x7271d0`), from the world frame's layer update while it holds the mouse
    /// focus (`0x4fa0ee`). With `input_held` (`[input+4] & 0x6000003`, `0x7271db`) it returns at
    /// once and the old focus stands. Else it walks the live plates in seat order, passes over the
    /// target's (`0x72720e`-`0x727227`), tests `point` in each plate's rect (`0x72722d`) and keeps a
    /// later candidate only when the best's depth is strictly greater (`0x727258`-`0x72727b`): the
    /// nearer plate wins, an equal depth keeps the earlier. A change runs the old plate's lose step
    /// (`0x727298` -> `0x98e980`) and the new one's gain step (`0x7272a9` -> `0x98e910`). Answers
    /// the focused plate's unit, the world frame's kind-2 hit (`0x4fa0ff`-`0x4fa11a`). The rects are
    /// those the last layout resolved.
    pub fn pick_nameplate_focus(
        &mut self,
        point: (f32, f32),
        target: Option<u64>,
        input_held: bool,
    ) -> Option<u64> {
        if input_held {
            return self.nameplate_focus();
        }
        let (old, picked) = {
            let model = self.model_ref();
            let plates = &model.nameplates;
            let mut best: Option<(usize, f32)> = None;
            for &slot in &plates.seat_order {
                let plate = &plates.plates[slot];
                let Some(state) = plate.last.as_ref() else {
                    continue;
                };
                if Some(state.key) == target {
                    continue;
                }
                let inside = model
                    .resolved
                    .get(&plate.frame)
                    .is_some_and(|r| super::pointer::point_in_rect(*r, point.0, point.1));
                if inside && best.is_none_or(|(_, depth)| depth > state.depth) {
                    best = Some((slot, state.depth));
                }
            }
            (plates.focus, best.map(|(slot, _)| slot))
        };
        if old != picked {
            let mut model = crate::script::model_mut_of(self.lua());
            if let Some(slot) = old {
                Plate::focus_look(&mut model, slot, false);
            }
            model.nameplates.focus = picked;
            if let Some(slot) = picked {
                Plate::focus_look(&mut model, slot, true);
            }
        }
        self.nameplate_focus()
    }

    /// The focus clear (`0x715c40`), the layer update's leg while a spell is targeting that takes
    /// terrain and no unit (`0x4fa0c8`-`0x4fa0e3`): the focused plate's lose step, then no focus.
    pub fn clear_nameplate_focus(&mut self) {
        let Some(slot) = self.model_ref().nameplates.focus else {
            return;
        };
        let mut model = crate::script::model_mut_of(self.lua());
        Plate::focus_look(&mut model, slot, false);
        model.nameplates.focus = None;
    }

    /// The focused plate's unit (`0x715c30`), `None` with no plate focused.
    pub fn nameplate_focus(&self) -> Option<u64> {
        let model = self.model_ref();
        let slot = model.nameplates.focus?;
        model.nameplates.plates.get(slot)?.key()
    }

    /// The pointer's position as the last move walked it, in root units, y-up: the point the
    /// world frame's layer update tests the plates at.
    pub fn cursor_position(&self) -> (f32, f32) {
        self.model_ref().cursor_pos
    }

    /// The render's plate step with every gate refusing (the master toggles off, the game UI
    /// hidden `0x72b0a0`): each unit of `walk` releases its plate in the walk's order (`0x72b38c` ->
    /// `0x725840`), its `OnHide` run at its own hide (`0x725870`) before the next unit's. The app's
    /// every early return owes this, since a widget stays up until hidden.
    pub fn retire_nameplates(&mut self, walk: &[PlateVisit]) {
        let lua = self.lua();
        // Every frame with plates off comes here: an already-retired pool moves nothing.
        let quiet = crate::script::model_mut_of(lua).epoch();
        if !walk_plates(lua, None, walk, &[]) {
            crate::script::model_mut_of(lua).set_epoch(quiet);
        }
    }

    /// The unit's plate back to the pool, hidden, for the next sync to bind afresh (`0x725840`): its slot freed (`0x725865`), the plate hidden (`0x725870`).
    pub fn release_nameplate(&mut self, key: u64) {
        let lua = self.lua();
        let effects = {
            let mut model = crate::script::model_mut_of(lua);
            let Some(i) = model.nameplates.assigned.remove(&key) else {
                return;
            };
            let mut effects = SyncEffects::default();
            Plate::retire(&mut model, i, &mut effects);
            effects
        };
        fire_effects(lua, effects);
    }

    /// Set or clear the levels flag (`0x7153a0`): our level's handler sets it (`0x6d6709`), the
    /// render clears it after the walk (`0x4f90bd`), and a held plate's step in a walk with it set
    /// rewrites the plate's level seat (`0x72576e` -> `0x725778`).
    pub fn set_nameplate_levels(&mut self, due: bool) {
        // Every frame clears it: an unmoved flag takes no mutable borrow, and the extract never
        // reads it, so the mutation count stays.
        if self.model_ref().nameplates.levels_due == due {
            return;
        }
        let quiet = self.visual_epoch();
        let mut model = crate::script::model_mut_of(self.lua());
        model.nameplates.levels_due = due;
        model.set_epoch(quiet);
    }

    /// Whether the levels flag (bit `0x2` of `[0xca1208]`) is set.
    pub fn nameplate_levels(&self) -> bool {
        self.model_ref().nameplates.levels_due
    }

    /// A unit's level handler (`0x72e3a0`) on a unit holding a plate (`0x72e41a`): its level seat
    /// rewritten now (`0x72e425` -> `0x98ef10`); a unit with none writes nothing.
    pub fn update_nameplate_level(&mut self, key: u64, view: PlateLevel) {
        let lua = self.lua();
        let mut model = crate::script::model_mut_of(lua);
        let Some(&i) = model.nameplates.assigned.get(&key) else {
            return;
        };
        let Some(last) = model.nameplates.plates[i].last.as_mut() else {
            return;
        };
        last.level = view.level;
        last.skull = view.skull;
        last.level_colour = view.colour;
        Plate::write_level(&mut model, i, view);
    }

    /// A hit on `key`'s unit (`0x715d60` -> `0x98e5b0`): with a plate held, its name turns red and
    /// its damage timer starts at 5000 ms; a unit with none writes nothing.
    pub fn nameplate_damage_feedback(&mut self, key: u64) {
        let lua = self.lua();
        let mut model = crate::script::model_mut_of(lua);
        let Some(&i) = model.nameplates.assigned.get(&key) else {
            return;
        };
        let plate = &mut model.nameplates.plates[i];
        plate.damage_ms = DAMAGE_FEEDBACK_MS;
        let name = plate.name;
        model.region_data.entry(name).or_default().vertex_color = Some([1.0, 0.0, 0.0, 1.0]);
    }

    /// How many plate widgets the pool holds.
    pub fn nameplate_pool_len(&self) -> usize {
        let lua = self.lua();
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        model.nameplates.plates.len()
    }
}

/// A click on `id`, if it is a live plate, acts on its unit: the default action with a plate under
/// the pointer runs the unit's left click or its right one (`0x4f78be`, `0x4f78db`, `0x4f78ea`).
/// Unreached while the plate is a plain frame, which takes no click.
pub(super) fn note_click(lua: &mlua::Lua, id: u32, button: &str, pointer: bool) {
    let key = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        let Some(frame) = model.id_to_frame.get(&id).copied() else {
            return;
        };
        let Some(&slot) = model.nameplates.by_frame.get(&frame) else {
            return;
        };
        let Some(key) = model.nameplates.plates.get(slot).and_then(Plate::key) else {
            return;
        };
        key
    };
    super::calls::make(
        lua,
        super::calls::ScriptCall::PlateClick {
            key,
            right: button == "RightButton",
            pointer,
        },
    );
}

/// The walk both plate steps share; `true` when a plate was released or bound. A plate whose unit
/// the walk does not name is released at the head, in pool order: its unit left the world, and the
/// unit's destruction releases its plate (`0x734bd0`) ahead of the render. The walk's own order is
/// the caller's, not yet the object list's (#1769).
fn walk_plates(
    lua: &mlua::Lua,
    bind: Option<(FrameHandle, PlateGeometry)>,
    walk: &[PlateVisit],
    states: &[PlateState],
) -> bool {
    let (stamp, stops, pool) = {
        let mut model = crate::script::model_mut_of(lua);
        let plates = &mut model.nameplates;
        plates.walk = plates.walk.wrapping_add(1);
        let stamp = plates.walk;
        let mut stops = std::mem::take(&mut plates.stops);
        stops.clear();
        let mut named = 0;
        for (i, visit) in walk.iter().enumerate() {
            let slot = plates.assigned.get(&visit.key).copied();
            if let Some(slot) = slot {
                plates.plates[slot].visited = stamp;
                named += 1;
            }
            if slot.is_some() || visit.state.is_some() {
                stops.push(i as u32);
            }
        }
        // The head's pass only when a bound unit is missing from the walk.
        let pool = if named == plates.assigned.len() {
            0
        } else {
            plates.plates.len()
        };
        (stamp, stops, pool)
    };
    let mut moved = false;
    for slot in 0..pool {
        let effects = {
            let mut model = crate::script::model_mut_of(lua);
            let plate = &model.nameplates.plates[slot];
            let Some(key) = plate.key().filter(|_| plate.visited != stamp) else {
                continue;
            };
            model.nameplates.assigned.remove(&key);
            let mut effects = SyncEffects::default();
            Plate::retire(&mut model, slot, &mut effects);
            effects
        };
        moved = true;
        fire_effects(lua, effects);
    }
    for &stop in &stops {
        let visit = walk[stop as usize];
        let state = visit.state.and_then(|i| states.get(i as usize));
        if let (Some(state), Some((world, geometry))) = (state, bind) {
            let step = {
                let mut model = crate::script::model_mut_of(lua);
                moved |= !model.nameplates.assigned.contains_key(&state.key);
                bind_and_drive(&mut model, world, geometry, state)
            };
            // A plate nothing moved on owes nothing: one borrow for it.
            if step.fresh || step.health || step.cast.is_some() {
                finish_step(lua, step, state);
            }
            continue;
        }
        let effects = {
            let mut model = crate::script::model_mut_of(lua);
            let mut effects = SyncEffects::default();
            if let Some(slot) = model.nameplates.assigned.remove(&visit.key) {
                Plate::retire(&mut model, slot, &mut effects);
                moved = true;
            }
            effects
        };
        fire_effects(lua, effects);
    }
    crate::script::model_mut_of(lua).nameplates.stops = stops;
    moved
}

/// One unit's plate step in the walk: bind it a plate when it has none, lay it out, write the look that moved on a plate it already held and name what the step still owes; a bind's look waits for the bar's load ([`finish_step`]).
fn bind_and_drive(
    model: &mut Model,
    world: FrameHandle,
    geometry: PlateGeometry,
    state: &PlateState,
) -> PlateStep {
    let mut effects = SyncEffects::default();
    let slot = match model.nameplates.assigned.get(&state.key) {
        Some(&i) => i,
        None => {
            // The lowest free slot, else a new one at the tail. Deviation: the reference's
            // free list is FIFO; either keeps every index stable, all an addon can observe.
            let free = (0..model.nameplates.plates.len())
                .find(|i| model.nameplates.plates[*i].last.is_none());
            let i = free.unwrap_or_else(|| {
                let plate = Plate::create(model, world, &mut effects);
                model.nameplates.plates.push(plate);
                model.nameplates.plates.len() - 1
            });
            model.nameplates.assigned.insert(state.key, i);
            i
        }
    };
    if model.nameplates.plates[slot].laid_out != Some(geometry) {
        Plate::lay_out(model, slot, geometry);
    }
    let p = &model.nameplates.plates[slot];
    let mut step = PlateStep {
        slot,
        frame: p.frame,
        bar: p.bar,
        cast_bar: p.cast_bar,
        effects,
        fresh: p.last.is_none(),
        health: true,
        cast: Some(None),
    };
    if step.fresh {
        // The initialise whitens the name right after the guid (`0x98f3ca`), ahead of the bars'
        // loads, and zeroes the damage timer (`0x98f730`), so the first step writes the name.
        let name = p.name;
        model.nameplates.plates[slot].damage_ms = 0;
        model.region_data.entry(name).or_default().vertex_color = Some([1.0, 1.0, 1.0, 1.0]);
    } else {
        let levels = model.nameplates.levels_due;
        (step.health, step.cast) = Plate::drive(model, slot, state, levels);
        Plate::step(model, slot, state);
    }
    step
}

impl Plate {
    /// Build one plate as the constructor (`0x98f790`) does: its eleven regions in its creation
    /// order, with the health bar made after the border and the cast bar after the shield, so the
    /// children are the health bar then the cast bar. Written once, so a region an addon blanks
    /// stays blank.
    fn create(model: &mut Model, world: FrameHandle, effects: &mut SyncEffects) -> Plate {
        // Anonymous, as the reference's name is zeroed: plate addons reject a named `WorldFrame`
        // child. A plain frame (`0x98f7ad`) with its mouse event disabled (`0x98ffb5`, `0x98ffb9`):
        // the pointer passes through to the world frame, which picks the plate itself.
        let frame = model.arena.create(FrameKind::Frame, None, Some(world));
        model.arena.set_mouse_enabled(frame, false);
        // The frame constructor leaves the HIGHLIGHT layer off (`0x49263e`); the gain turns it on.
        if let Some(f) = model.arena.frame_mut(frame) {
            f.disabled_layers |= 1 << DrawLayer::Highlight.index();
        }
        // The plate constructor (`0x98f790`) marks it explicitly protected, so `WorldFrame` is too.
        model.protected_frames.insert(frame);
        let strata = model
            .arena
            .frame(world)
            .map(|f| f.strata)
            .unwrap_or_default();
        model.arena.set_frame_strata(frame, strata);
        // The parent's level plus one, as the frame constructor's parent set gives (`0x491234`).
        let level = model.arena.frame(world).map_or(0, |f| f.level) + 1;
        model.arena.set_frame_level(frame, level, true);

        // 1. The threat flash, BACKGROUND, its BLEND set ahead of its art; the texcoords are the
        // atlas's left 0..0.555 and its 0.53..0.6 band.
        let flash = texture(
            model,
            frame,
            DrawLayer::Background,
            FLASH_TEXTURE,
            BlendMode::Blend,
        );
        model.region_data.entry(flash).or_default().tex_coords =
            Some(TexCoords::Rect([0.0, 0.555, 0.53, 0.6]));
        // 2. The border, ARTWORK; then the health bar.
        let border = texture(
            model,
            frame,
            DrawLayer::Artwork,
            BORDER_TEXTURE,
            BlendMode::Blend,
        );
        let (bar, fill) = status_bar(model, frame, strata);
        // 3. The cast bar's border, the plate border mirrored; 4. its shield; then the cast bar.
        let cast_border = texture(
            model,
            frame,
            DrawLayer::Artwork,
            BORDER_TEXTURE,
            BlendMode::Blend,
        );
        model.region_data.entry(cast_border).or_default().tex_coords =
            Some(TexCoords::Rect([1.0, 0.0, 0.0, 1.0]));
        let cast_shield = texture(
            model,
            frame,
            DrawLayer::Artwork,
            CAST_SHIELD_TEXTURE,
            BlendMode::Blend,
        );
        let (cast_bar, cast_fill) = status_bar(model, frame, strata);
        effects
            .visibility
            .extend(model.arena.set_shown(cast_bar, false));
        // 5. The spell icon, OVERLAY, no art until a cast.
        let cast_icon = model
            .arena
            .create_region(frame, RegionKind::Texture, DrawLayer::Overlay, 0)
            .expect("live plate");
        // 6. The highlight, ADD, which [`is_unpainted_glow`] depends on: the one region the
        // constructor hides.
        let glow = texture(
            model,
            frame,
            DrawLayer::Highlight,
            GLOW_TEXTURE,
            BlendMode::Add,
        );
        model.region_data.entry(glow).or_default().hidden = true;
        // 7. The name and 8. the level, created ARTWORK and moved to OVERLAY in the same breath.
        let name = font_string(model, frame, JustifyV::Bottom);
        let level = font_string(model, frame, JustifyV::Middle);
        // 9. The skull, OVERLAY; 10. the raid mark, ARTWORK.
        let skull = texture(
            model,
            frame,
            DrawLayer::Overlay,
            SKULL_TEXTURE,
            BlendMode::Blend,
        );
        let raid = texture(
            model,
            frame,
            DrawLayer::Artwork,
            RAID_ICON_TEXTURE,
            BlendMode::Blend,
        );
        // 11. The elite icon, BORDER, with no blend call: the texture's own BLEND.
        let elite = model
            .arena
            .create_region(frame, RegionKind::Texture, DrawLayer::Border, 0)
            .expect("live plate");
        let elite_data = model.region_data.entry(elite).or_default();
        elite_data.texture = Some(ELITE_TEXTURE.to_string());
        elite_data.tex_coords = Some(TexCoords::Rect([0.0, 0.578125, 0.0, 0.84375]));
        // The order above is the ABI addons walk and the draw order within a layer.

        // Hides the constructor lacks. The skull and the raid mark are written by the initialise
        // ahead of the show, so no script sees this one; the cast bar and its art are first hidden
        // after the show, by the cast feed for the target (`0x725755`) or the per-frame step
        // (`0x98e9f0`) for any other plate, both through `0x98e7e0`, so an `OnShow` reads them
        // hidden a step early.
        for rh in [skull, raid, cast_border, cast_shield, cast_icon] {
            model.region_data.entry(rh).or_default().hidden = true;
        }

        // Born retired and hidden: addons tell a live plate from a pooled one by `IsShown()`.
        effects
            .visibility
            .extend(model.arena.set_shown(frame, false));

        model
            .nameplates
            .by_frame
            .insert(frame, model.nameplates.plates.len());

        Plate {
            frame,
            flash,
            border,
            cast_border,
            cast_shield,
            cast_icon,
            glow,
            name,
            level,
            skull,
            raid,
            elite,
            bar,
            fill,
            cast_bar,
            cast_fill,
            last: None,
            seated: None,
            visited: 0,
            laid_out: None,
            damage_ms: 0,
        }
    }

    /// Write the window-derived sizes and anchors, on the first drive and a geometry change. The
    /// reference's are real anchors too, through `SetPoint`'s own store.
    fn lay_out(model: &mut Model, i: usize, g: PlateGeometry) {
        let p = &model.nameplates.plates[i];
        let (frame, bar) = (p.frame, p.bar);
        let (flash, border, glow, name, level, skull, raid, elite) = (
            p.flash, p.border, p.glow, p.name, p.level, p.skull, p.raid, p.elite,
        );
        let plate_id = model.frame_id(frame);

        // The plate's size; its position is per-frame, in `seat`.
        let input = model.layout_inputs.entry(frame).or_default();
        input.width = g.width;
        input.height = g.height;

        // The threat flash's TOP on the plate's TOP (`0x98f790`).
        let flash_data = model.region_data.entry(flash).or_default();
        flash_data.anchors = vec![Anchor::new(
            Point::Top,
            plate_id,
            Point::Top,
            g.flash_off_x,
            g.flash_off_y,
        )];
        flash_data.size = Some((g.flash_width, g.flash_height));

        for rh in [border, glow] {
            model.region_data.entry(rh).or_default().anchors = vec![
                Anchor::new(Point::TopLeft, plate_id, Point::TopLeft, 0.0, 0.0),
                Anchor::new(Point::BottomRight, plate_id, Point::BottomRight, 0.0, 0.0),
            ];
        }

        let bar_input = model.layout_inputs.entry(bar).or_default();
        bar_input.anchors = vec![Anchor::new(
            Point::BottomLeft,
            plate_id,
            Point::BottomLeft,
            g.bar_off_x,
            g.bar_off_y,
        )];
        bar_input.width = g.bar_width;
        bar_input.height = g.bar_height;

        // The name's and level's anchors, which `_Nameplates` checks.
        let name_data = model.region_data.entry(name).or_default();
        name_data.anchors = vec![Anchor::new(
            Point::Bottom,
            plate_id,
            Point::Center,
            0.0,
            0.0,
        )];
        name_data.font_height = Some(g.name_height);

        for rh in [name, level] {
            model.region_data.entry(rh).or_default().font_shadow = Some(FontShadow {
                offset: [g.shadow_offset, -g.shadow_offset],
                color: [0.0, 0.0, 0.0, 1.0],
            });
        }

        let level_data = model.region_data.entry(level).or_default();
        level_data.anchors = vec![Anchor::new(
            Point::Center,
            plate_id,
            Point::BottomRight,
            -g.level_off_x,
            g.level_off_y,
        )];
        level_data.font_height = Some(g.level_height);
        level_data.font_explicit.height = true;
        model.touch_measure(level);

        // The skull's and the elite icon's CENTERs on the level text's, the elite's offset; the
        // raid mark's RIGHT on the border's LEFT (`0x98f790`).
        let level_id = model.region_id(level);
        let border_id = model.region_id(border);
        let skull_data = model.region_data.entry(skull).or_default();
        skull_data.anchors = vec![Anchor::new(
            Point::Center,
            level_id,
            Point::Center,
            0.0,
            0.0,
        )];
        skull_data.size = Some((g.skull_size, g.skull_size));

        let elite_data = model.region_data.entry(elite).or_default();
        elite_data.anchors = vec![Anchor::new(
            Point::Center,
            level_id,
            Point::Center,
            g.elite_off_x,
            g.elite_off_y,
        )];
        elite_data.size = Some((g.elite_width, g.elite_height));

        let raid_data = model.region_data.entry(raid).or_default();
        raid_data.anchors = vec![Anchor::new(Point::Right, border_id, Point::Left, 0.0, 0.0)];
        raid_data.size = Some((g.raid_size, g.raid_size));

        // The cast border is the plate's size, its centre half a plate below the plate's; the
        // shield's half a plate below the border's (`0x98f4eb`, `0x98f592`).
        let p = &model.nameplates.plates[i];
        let (cast_border, cast_shield, cast_icon, cast_bar) =
            (p.cast_border, p.cast_shield, p.cast_icon, p.cast_bar);
        let shielded = p
            .last
            .as_ref()
            .and_then(|l| l.cast.as_ref())
            .is_some_and(|c| c.shielded);
        let border_data = model.region_data.entry(cast_border).or_default();
        border_data.anchors = vec![Anchor::new(
            Point::Center,
            plate_id,
            Point::Center,
            0.0,
            -g.height * 0.5,
        )];
        border_data.size = Some((g.width, g.height));
        let border_id = model.region_id(cast_border);
        let shield_data = model.region_data.entry(cast_shield).or_default();
        shield_data.anchors = vec![Anchor::new(
            Point::Center,
            border_id,
            Point::Center,
            0.0,
            -g.height * 0.5,
        )];
        shield_data.size = Some((g.width, g.height));
        model.region_data.entry(cast_icon).or_default().size =
            Some((g.cast_icon_size, g.cast_icon_size));
        let cast_input = model.layout_inputs.entry(cast_bar).or_default();
        cast_input.width = g.bar_width;
        cast_input.height = g.bar_height;
        seat_cast(model, i, g, shielded);

        // The first lay-out adds anchor targets, so the full touch; once per geometry change.
        model.touch_layout();
        model.nameplates.plates[i].laid_out = Some(g);
    }

    /// The plate's point in the seat pass (`0x725916`), written whenever it moved. A moved offset
    /// keeps the graph's edges, so the precise touch; the first seat adds an edge, so the retarget.
    fn seat(model: &mut Model, i: usize, world: FrameHandle, top_centre: (f32, f32)) {
        let plate = &mut model.nameplates.plates[i];
        if plate.seated == Some(top_centre) {
            return;
        }
        plate.seated = Some(top_centre);
        let frame = plate.frame;
        let world_id = model.frame_id(world);
        let fresh = model
            .layout_inputs
            .get(&frame)
            .is_none_or(|i| i.anchors.is_empty());
        let input = model.layout_inputs.entry(frame).or_default();
        input.anchors = vec![Anchor::new(
            Point::Top,
            world_id,
            Point::BottomLeft,
            top_centre.0,
            top_centre.1,
        )];
        if fresh {
            model.touch_layout_retarget_frame(frame, &[], &[world_id]);
        } else {
            model.touch_layout_frame(frame);
        }
    }

    /// The unit's look on its plate, each property only when it moved; the seat is the seat
    /// pass's ([`Plate::seat`]). The level seat is written at the bind (`0x98f756`) and, on a held
    /// plate, only with `levels`, the walk's levels flag (`0x72576e` -> `0x725778`): a reaction or
    /// level moving alone leaves it as written. Answers whether the bar's load is owed and the cast
    /// the plate last showed when the cast bar's write is: both are [`finish_step`]'s, each with
    /// its script. The bar and the per-frame look are written in the walk until #1768.
    fn drive(
        model: &mut Model,
        i: usize,
        state: &PlateState,
        levels: bool,
    ) -> (bool, Option<Option<PlateCast>>) {
        let p = &model.nameplates.plates[i];
        let frame = p.frame;
        let (name, raid, fill) = (p.name, p.raid, p.fill);
        // The kept state leaves its slot for the write and goes back below: no copy of it.
        let mut last = model.nameplates.plates[i].last.take();

        if last.as_ref().is_none_or(|l| l.alpha != state.alpha) {
            model.arena.set_alpha(frame, state.alpha);
        }

        // Raw health on the bar, loaded past this borrow; the fill's reaction colour brightens
        // while lit (`LIT_BOOST`).
        let health = last
            .as_ref()
            .is_none_or(|l| l.health != state.health || l.max_health != state.max_health);
        if last
            .as_ref()
            .is_none_or(|l| l.bar_colour != state.bar_colour || l.lit != state.lit)
        {
            let boost = if state.lit { LIT_BOOST } else { 1.0 };
            let c = state.bar_colour;
            model.region_data.entry(fill).or_default().vertex_color =
                Some([c[0] * boost, c[1] * boost, c[2] * boost, 1.0]);
        }

        if last.as_ref().is_none_or(|l| l.name != state.name) {
            model.region_data.entry(name).or_default().text = Some(state.name.clone());
            model.touch_measure(name);
            model.touch_layout_region(name);
        }

        // A bind's write or the flag's, whatever the seat held: an addon's text goes too.
        let levels = levels || last.is_none();
        if levels {
            Plate::write_level(model, i, state.level_view());
        }

        // The elite icon, after the colour and the level and ahead of the raid mark (`0x98f75e`);
        // written by a bind alone.
        if last.is_none() {
            let elite = model.nameplates.plates[i].elite;
            model.region_data.entry(elite).or_default().hidden = !state.elite;
        }

        if last.as_ref().is_none_or(|l| l.raid_icon != state.raid_icon) {
            match state.raid_icon {
                Some(idx) => {
                    let (u0, v0) = (f32::from(idx & 3) * 0.25, f32::from(idx >> 2) * 0.25);
                    let data = model.region_data.entry(raid).or_default();
                    data.tex_coords = Some(TexCoords::Rect([u0, u0 + 0.25, v0, v0 + 0.25]));
                    data.hidden = false;
                }
                None => model.region_data.entry(raid).or_default().hidden = true,
            }
        }

        let cast = match &mut last {
            Some(l) if l.cast == state.cast => None,
            Some(l) => Some(l.cast.take()),
            None => Some(None),
        };
        // The new state over the kept one, the name into the buffer it already holds.
        model.nameplates.plates[i].last = Some(match last {
            Some(mut l) => {
                l.name.clone_from(&state.name);
                let seat = if levels {
                    state.level_view()
                } else {
                    l.level_view()
                };
                PlateState {
                    name: l.name,
                    cast: state.cast.clone(),
                    level: seat.level,
                    skull: seat.skull,
                    level_colour: seat.colour,
                    ..*state
                }
            }
            None => state.clone(),
        });
        (health, cast)
    }

    /// The level writer (`0x98ef10`): the skull shows and the number hides, its text and colour
    /// left as they stood (`0x98ef5a`-`0x98ef79`); else the number shows in its con colour
    /// (`0x98efbb`-`0x98f032`). A unit with no level yet leaves the seat empty.
    fn write_level(model: &mut Model, i: usize, view: PlateLevel) {
        let p = &model.nameplates.plates[i];
        let (level, skull) = (p.level, p.skull);
        match (view.level, view.skull) {
            (_, true) => {
                model.region_data.entry(level).or_default().hidden = true;
                model.region_data.entry(skull).or_default().hidden = false;
            }
            (Some(n), false) => {
                let c = view.colour;
                let data = model.region_data.entry(level).or_default();
                data.text = Some(n.to_string());
                data.vertex_color = Some([c[0], c[1], c[2], 1.0]);
                data.hidden = false;
                model.region_data.entry(skull).or_default().hidden = true;
                model.touch_measure(level);
                model.touch_layout_region(level);
            }
            (None, false) => {
                model.region_data.entry(level).or_default().hidden = true;
                model.region_data.entry(skull).or_default().hidden = true;
            }
        }
    }

    /// The cast bar's write with no model borrow held across a script. A push is the writer (`0x98f040`): the range and the value through the bar's own setters (`0x98f071` -> `0x961800`, `0x98f08b` -> `0x961890`), then either the look, both points (`0x98f237` or `0x98f2be`, `0x98f2fa`) and the bar's show (`0x98f305`) with the icon after it (`0x98f316`, `0x98f347`), or the hide (`0x98f361`); no cast is the stop's all-zero push (`0x715b40`). A view the writer did not push is the per-frame step's ([`Plate::tick_cast`]).
    fn drive_cast(lua: &mlua::Lua, i: usize, last: Option<&PlateCast>, cast: Option<&PlateCast>) {
        let pushed = match (last, cast) {
            (Some(l), Some(c)) => l.push != c.push,
            (None, None) => false,
            _ => true,
        };
        if !pushed {
            match (last, cast) {
                (Some(last), Some(cast)) => Plate::tick_cast(lua, i, last, cast),
                // A bind with no cast: the reset bar stands, and a bar left shown hides.
                _ => Plate::hide_cast(lua, i),
            }
            return;
        }
        let (min, max, value) = cast.map_or((0.0, 0.0, 0.0), |c| (c.min, c.max, c.value));
        // A value past the max leaves the bar as it stands (`0x98f057` -> `0x98f379`).
        if max < value {
            return;
        }
        let bar = crate::script::model_mut_of(lua).nameplates.plates[i].cast_bar;
        super::statusbar::engine_load(lua, bar, min, max, value);
        let Some(cast) = cast.filter(|c| c.shown) else {
            Plate::hide_cast(lua, i);
            return;
        };
        let shown = {
            let mut model = crate::script::model_mut_of(lua);
            let p = &model.nameplates.plates[i];
            let (border, shield, icon, fill) =
                (p.cast_border, p.cast_shield, p.cast_icon, p.cast_fill);
            model.region_data.entry(fill).or_default().vertex_color = Some(cast.colour);
            let art = Some([1.0, 1.0, 1.0, cast.alpha]);
            // The icon's colour ahead of the border's and the shield's (`0x98f166`).
            model.region_data.entry(icon).or_default().vertex_color = art;
            let border_data = model.region_data.entry(border).or_default();
            border_data.hidden = cast.shielded;
            border_data.vertex_color = art;
            let shield_data = model.region_data.entry(shield).or_default();
            shield_data.hidden = !cast.shielded;
            shield_data.vertex_color = art;
            // Every shown push writes the bar's and the icon's points, whatever the plate last held.
            if let Some(g) = model.nameplates.geometry {
                seat_cast(&mut model, i, g, cast.shielded);
            }
            let shown = model.arena.set_shown(bar, true);
            // No script to run: the icon in the same borrow.
            if shown.is_empty() {
                Plate::cast_icon(&mut model, i, cast);
            }
            shown
        };
        if !shown.is_empty() {
            super::event::fire_visibility_changes(lua, shown);
            Plate::cast_icon(&mut crate::script::model_mut_of(lua), i, cast);
        }
    }

    /// The per-frame step on a pushed cast bar (`0x98e9f0`): the hide with no setter (`0x98ee0c`), else the value alone through the bar's setter (`0x98edfe`), the fill's colour (`0x98ed77`, `0x98eddc`, `0x98ecf0`) and the art's alphas (`0x98ec17`, `0x98ec59`, `0x98ec9b`). It never shows the bar: one a script hid stays hidden until the next push.
    fn tick_cast(lua: &mlua::Lua, i: usize, last: &PlateCast, cast: &PlateCast) {
        if !cast.shown {
            Plate::hide_cast(lua, i);
            return;
        }
        if last.value != cast.value {
            let bar = crate::script::model_mut_of(lua).nameplates.plates[i].cast_bar;
            super::statusbar::engine_value(lua, bar, cast.value);
        }
        if last.colour == cast.colour && last.alpha == cast.alpha {
            return;
        }
        let mut model = crate::script::model_mut_of(lua);
        let p = &model.nameplates.plates[i];
        let (art, fill) = ([p.cast_border, p.cast_shield, p.cast_icon], p.cast_fill);
        model.region_data.entry(fill).or_default().vertex_color = Some(cast.colour);
        for rh in art {
            let colour = &mut model.region_data.entry(rh).or_default().vertex_color;
            colour.get_or_insert([1.0, 1.0, 1.0, 1.0])[3] = cast.alpha;
        }
    }

    /// The cast bar's hide (`0x98e7e0`): nothing on a bar whose own shown flag is clear (`0x98e7e9`); else the bar first, its `OnHide` in the call (`0x98e7f2`), then the border, the shield and the icon (`0x98e804`, `0x98e816`, `0x98e828`).
    fn hide_cast(lua: &mlua::Lua, i: usize) {
        let hidden = {
            let mut model = crate::script::model_mut_of(lua);
            let bar = model.nameplates.plates[i].cast_bar;
            if !model.arena.frame(bar).is_some_and(|f| f.shown) {
                return;
            }
            model.arena.set_shown(bar, false)
        };
        if !hidden.is_empty() {
            super::event::fire_visibility_changes(lua, hidden);
        }
        let mut model = crate::script::model_mut_of(lua);
        let p = &model.nameplates.plates[i];
        for rh in [p.cast_border, p.cast_shield, p.cast_icon] {
            model.region_data.entry(rh).or_default().hidden = true;
        }
    }

    /// The per-frame step's level, damage timer and threat flash writes (`0x98e9f0`), every step
    /// once the plate is up, so a bind's `OnShow` reads the level and flash the plate last held.
    /// The level comes first: 20 for the target's plate, 10 for any other, its children shifted
    /// with it (`0x98e9f9`-`0x98ea22`), so an addon's level holds only until the next step. Then a
    /// timer not below 0 runs down by the frame's ms, and at 0 or under the name takes yellow while
    /// the glow is drawn, else white (`0x98ea27`-`0x98ea7e`). Then a status past 1 with the warning
    /// flag (`[0xbd08c0]`) on sets the status's colour and shows (`0x98eb23`-`0x98eb44`), anything
    /// else hides (`0x98eb58`).
    fn step(model: &mut Model, i: usize, state: &PlateState) {
        let (frame, flash, glow, name, damage_ms) = {
            let p = &model.nameplates.plates[i];
            (p.frame, p.flash, p.glow, p.name, p.damage_ms)
        };
        let level = if state.target {
            TARGET_PLATE_LEVEL
        } else {
            PLATE_LEVEL
        };
        model.arena.set_frame_level(frame, level, true);
        if damage_ms >= 0 {
            let left = damage_ms - model.nameplates.step_ms;
            model.nameplates.plates[i].damage_ms = left;
            if left <= 0 {
                // The glow's drawn bit (`+0xcc & 0x20`): the glow shown on a visible plate.
                let lit = model.arena.is_visible(frame)
                    && model.region_data.get(&glow).is_some_and(|d| !d.hidden);
                let b = if lit { 0.0 } else { 1.0 };
                model.region_data.entry(name).or_default().vertex_color = Some([1.0, 1.0, b, 1.0]);
            }
        }
        let status = state.threat;
        let shown = status > 1 && super::instance::threat_warning_enabled(model);
        let data = model.region_data.entry(flash).or_default();
        data.hidden = !shown;
        if shown {
            data.vertex_color = Some(super::threat::threat_status_color(status));
        }
    }

    /// The focus steps: the gain (`0x98e910`) shows the glow, turns the name yellow and enables the
    /// HIGHLIGHT layer; the lose (`0x98e980`) hides the glow, turns the name white and disables the
    /// layer. The name is written only while the damage timer `[plate+0x2f0]` is not above 0
    /// (`0x98e929`, `0x98e999`), so a hit's red stands through a hover.
    fn focus_look(model: &mut Model, i: usize, focused: bool) {
        let p = &model.nameplates.plates[i];
        let (frame, glow, name, damage_ms) = (p.frame, p.glow, p.name, p.damage_ms);
        // The glow really shows, as addons read mouseover from it; it only paints nothing.
        model.region_data.entry(glow).or_default().hidden = !focused;
        if damage_ms <= 0 {
            let colour = if focused {
                [1.0, 1.0, 0.0, 1.0]
            } else {
                [1.0, 1.0, 1.0, 1.0]
            };
            model.region_data.entry(name).or_default().vertex_color = Some(colour);
        }
        if let Some(f) = model.arena.frame_mut(frame) {
            let bit = 1u8 << DrawLayer::Highlight.index();
            if focused {
                f.disabled_layers &= !bit;
            } else {
                f.disabled_layers |= bit;
            }
        }
    }

    /// The cast icon, shown and given the spell's art after the bar's show (`0x98f316`, `0x98f347`).
    fn cast_icon(model: &mut Model, i: usize, cast: &PlateCast) {
        let icon = model.nameplates.plates[i].cast_icon;
        let icon_data = model.region_data.entry(icon).or_default();
        icon_data.hidden = false;
        if icon_data.texture != cast.icon {
            icon_data.texture = cast.icon.clone();
        }
    }

    /// Retire a plate: hide it, never destroy it, so it keeps its child-list index and comes back
    /// as the same Lua object addons key their per-plate state by. A focused plate drops the focus
    /// with no lose step (`0x72584d`-`0x725855`), so its glow and highlight layer stay as they were.
    fn retire(model: &mut Model, i: usize, effects: &mut SyncEffects) {
        if model.nameplates.plates[i].last.is_none() {
            return;
        }
        if model.nameplates.focus == Some(i) {
            model.nameplates.focus = None;
        }
        let frame = model.nameplates.plates[i].frame;
        effects
            .visibility
            .extend(model.arena.set_shown(frame, false));
        let plate = &mut model.nameplates.plates[i];
        plate.last = None;
        plate.seated = None;
    }
}

/// The vertex colour the plate in pool slot `slot` holds on its name.
#[cfg(test)]
pub(crate) fn name_colour(lua: &mlua::Lua, slot: usize) -> Option<[f32; 4]> {
    let model = crate::script::model_mut_of(lua);
    let name = model.nameplates.plates.get(slot)?.name;
    model.region_data.get(&name)?.vertex_color
}

/// Whether the plate in pool slot `slot` draws its HIGHLIGHT layer.
#[cfg(test)]
pub(crate) fn highlight_enabled(lua: &mlua::Lua, slot: usize) -> bool {
    let model = crate::script::model_mut_of(lua);
    let Some(frame) = model.nameplates.plates.get(slot).map(|p| p.frame) else {
        return false;
    };
    model
        .arena
        .frame(frame)
        .is_some_and(|f| f.disabled_layers & (1 << DrawLayer::Highlight.index()) == 0)
}

/// The cast bar and the cast icon on the cast border (`0x98f217`-`0x98f2fa`): the bar's
/// BOTTOMRIGHT inset 0.003125 gx left and up, or down when shielded; the icon's CENTER 0.0092 gx
/// right of the border's BOTTOMLEFT and 0.0071 up, or level with it when shielded.
fn seat_cast(model: &mut Model, i: usize, g: PlateGeometry, shielded: bool) {
    let p = &model.nameplates.plates[i];
    let (border, icon, bar) = (p.cast_border, p.cast_icon, p.cast_bar);
    let border_id = model.region_id(border);
    let bar_y = if shielded { -g.cast_off } else { g.cast_off };
    model.layout_inputs.entry(bar).or_default().anchors = vec![Anchor::new(
        Point::BottomRight,
        border_id,
        Point::BottomRight,
        -g.cast_off,
        bar_y,
    )];
    let icon_y = if shielded { 0.0 } else { g.level_off_y };
    model.region_data.entry(icon).or_default().anchors = vec![Anchor::new(
        Point::Center,
        border_id,
        Point::BottomLeft,
        g.level_off_x,
        icon_y,
    )];
    model.touch_layout();
}

/// A plate status bar: a child a level under the plate (`0x98fa1a`-`0x98fa2c`), filled with the
/// bar-fill texture.
fn status_bar(
    model: &mut Model,
    frame: FrameHandle,
    strata: crate::order::Strata,
) -> (FrameHandle, RegionHandle) {
    let bar = model.arena.create(FrameKind::StatusBar, None, Some(frame));
    model.arena.set_frame_strata(bar, strata);
    let level = model
        .arena
        .frame(frame)
        .map_or(1, |f| f.level)
        .saturating_sub(1);
    model.arena.set_frame_level(bar, level, true);
    let fill = model
        .arena
        .create_region(bar, RegionKind::Texture, DrawLayer::Artwork, 0)
        .expect("live bar");
    let fill_data = model.region_data.entry(fill).or_default();
    fill_data.texture = Some(BAR_FILL_TEXTURE.to_string());
    // The fill keeps a texture's default BLEND, written out as a fact.
    fill_data.blend = BlendMode::Blend;
    if let Some(KindState::StatusBar(sb)) = model.arena.frame_mut(bar).map(|f| &mut f.kind_state) {
        sb.bar = Some(fill);
        sb.min = 0.0;
        sb.max = 1.0;
        sb.range_set = true;
        // A range and a value held from birth; a bind writes the real ones ([`finish_step`]).
        sb.value_set = true;
        sb.value = 0.0;
    }
    (bar, fill)
}

/// One of the plate's textures, with its path and the blend mode the ctor sets.
fn texture(
    model: &mut Model,
    frame: FrameHandle,
    layer: DrawLayer,
    path: &str,
    blend: BlendMode,
) -> RegionHandle {
    let rh = model
        .arena
        .create_region(frame, RegionKind::Texture, layer, 0)
        .expect("live plate");
    let data = model.region_data.entry(rh).or_default();
    data.texture = Some(path.to_string());
    data.blend = blend;
    rh
}

/// One of the plate's two FontStrings, OVERLAY as the ctor re-layers them. `justify_v` seats the
/// name by its ink: our shaper's Friz line box is ascent-heavy and would drop it ~8 px below where
/// the reference's metrics put it.
fn font_string(model: &mut Model, frame: FrameHandle, justify_v: JustifyV) -> RegionHandle {
    let rh = model
        .arena
        .create_region(frame, RegionKind::FontString, DrawLayer::Overlay, 0)
        .expect("live plate");
    let data = model.region_data.entry(rh).or_default();
    data.font_path = Some(PLATE_FONT.to_string());
    data.font_explicit.face = true;
    data.justify.set_v(justify_v);
    rh
}

/// Whether a text's owner is a plate. A plate's rect snaps to device pixels as it slides, and its
/// text must follow that rect, not the UI's coarser grid, or it jumps. Asked of the frame so an
/// addon's strings on the plate get it too; a string on the plate's health bar does not.
pub(super) fn is_world_seated(model: &Model, frame: FrameHandle) -> bool {
    model.nameplates.by_frame.contains_key(&frame)
}

/// Whether this is the plate's own glow art on its ADD mode, which the quad walk
/// ([`super::extract`]) skips. Deviation: the reference adds this rim over the bar; we brighten
/// the bar ([`LIT_BOOST`]), because the rim reads as hard edge lines in our linear-blending
/// pipeline. The art has no alpha and is mostly black, so as BLEND it would be an opaque box.
pub(super) fn is_unpainted_glow(data: &RegionData) -> bool {
    data.blend == BlendMode::Add && data.texture.as_deref() == Some(GLOW_TEXTURE)
}

/// The lit bar's brighten, a multiply of the fill tint in encoded sRGB like the client's modulate:
/// 255/215 takes the fill texture's encoded peak exactly to white, so no gradient row clips.
const LIT_BOOST: f32 = 255.0 / 215.0;
