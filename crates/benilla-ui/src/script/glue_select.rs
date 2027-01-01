//! The character select's glue verbs (table `0xac4378`) and the roster they read: the record array
//! (stride `0x120`) and its count, the selection, the model frame, the facing and the build
//! counter.
//!
//! The host seeds the roster where the reference walks its list reply and tears it down where the
//! reference does; the verbs that only read it answer here, and `SelectCharacter` fires
//! `UPDATE_SELECTED_CHARACTER` as it returns, as the reference does. Indices are 1-based in Lua and
//! 0-based inside, converted at the `SelectCharacter` binding.
//!
//! The 3-D side of the reference (its model build into the scene) is the host's scene drive; what
//! it reads is kept here: the shown `ModelFFX` pane's scene ([`GlueScenePane`]), the character
//! standing on the scene's attachment 0 ([`super::UiScript::glue_standing_guid`]), and the facing.
//! What a build leaves behind for Lua to see is kept here too: the facing reset and the build
//! counter that gates `SetCharacterSelectFacing`.

use crate::script::binding_abi::nth_arg;
use crate::script::model_mut_of;
use mlua::{Lua, MultiValue, Value};

use super::binding_abi::{ftol, ftol_arg, string_arg};
use super::glue_core::{leading_int, queue, GlueRequest};
use super::{Model, ScriptValue};

/// One character of the roster as `GetCharacterInfo` (`0x4e3170`) reads the record. The host
/// resolves the DBC-backed strings; an absent row is the empty string where the reference pushes
/// one and `None` where it pushes nil.
#[derive(Clone, Debug, PartialEq)]
pub struct GlueCharacter {
    /// `+0x00`.
    pub guid: u64,
    /// `+0x08`.
    pub name: String,
    /// The `ChrRaces` row's `Name_Lang` for the race byte at `+0x100`; empty without a row.
    pub race: String,
    /// The `ChrClasses` row's `Name_Lang` for the class byte at `+0x101`; empty without a row.
    pub class: String,
    /// `+0x108`.
    pub level: u8,
    /// The `AreaTable` row's name for the id at `+0x3c`; `None` without a row.
    pub zone: Option<String>,
    /// The race row's file string (`ChrRaces+0x3c`); empty without a row.
    pub file_string: String,
    /// `+0x102`.
    pub gender: u8,
    /// `+0xfc`: bit `0x2000` is a ghost.
    pub flags: u32,
    /// The paid-service flags: `0x1` customize, `0x10000` faction change, `0x100000` race
    /// change.
    pub customize_flags: u32,
    /// The stage `GetSelectBackgroundModel` names for the record: the class's file name for a
    /// Death Knight, else the race row's file string, Gnome read as Dwarf and Troll as Orc.
    pub background: String,
    /// Whether the race and gender have a character model (a row with a model path): the build for
    /// a record only goes ahead with one.
    pub model: bool,
    /// The race and class bytes (`+0x100`, `+0x101`), the create screen's paid-change reads.
    pub race_id: u8,
    pub class_id: u8,
    /// The appearance bytes: skin, face, hair style, hair colour, facial hair.
    pub dials: [u8; 5],
}

/// The selection cells that outlive a glue VM: the reference keeps them in C globals, so a glue
/// rebuild finds them as they were. The host carries them from one glue VM to the next.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlueSelectCells {
    /// 0-based; -1 at load (the image's `.data`), written only by the select.
    pub selected: i32,
    /// Radians.
    pub facing: f32,
    /// The build counter is nonzero: a select model has been built this process, which opens
    /// `SetCharacterSelectFacing`'s gate and nothing closes.
    pub built: bool,
}

impl Default for GlueSelectCells {
    fn default() -> Self {
        GlueSelectCells {
            selected: -1,
            facing: 0.0,
            built: false,
        }
    }
}

/// The scene a shown `ModelFFX` pane draws, as the host's scene drive reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct GlueScenePane {
    /// The pane, whose `OnShow` resets the glue glow when it appears.
    pub handle: crate::widget::FrameHandle,
    /// The pane's rect as fractions of the screen, `[left, right, top, bottom]` from the top-left:
    /// the scene's viewport, whose `w/h` is the projection's aspect. `None` until the layout has
    /// placed it.
    pub rect: Option<[f32; 4]>,
    /// The instance the pane's last `SetModel` made ([`crate::widget::ModelState::instance`]).
    pub instance: u64,
    /// The file the pane's last `SetModel` gave it: the XML `file`, `Model:SetModel`, or
    /// `SetCharSelectBackground`'s (the pane's own `SetModel`).
    pub path: String,
    /// The fog the scene draws with ([`crate::widget::ModelState::armed_fog`]).
    pub fog: Option<crate::widget::ModelFog>,
    /// The pane is the select screen's model frame, whose scene the selected character stands in.
    pub select: bool,
    /// The pane is the create screen's customize frame, whose scene the character being built
    /// stands in.
    pub create: bool,
    /// The pane's custom light sets ([`crate::widget::ModelState::ffx_lights`]): the background's,
    /// the character's and the pet's, each live then ghost. A set with any light replaces the
    /// scene's directional lights for its model (the generic lighting callback, `0x4e3a20`).
    pub lights: [[Vec<crate::widget::ModelLight>; 2]; 3],
}

/// A record of the array: the character and whether `+0x110`, the built composite, is set.
#[derive(Clone, Debug)]
struct Record {
    character: GlueCharacter,
    built: bool,
}

/// The roster and the select screen's cells the verbs read.
#[derive(Default)]
pub(crate) struct GlueRoster {
    records: Vec<Record>,
    cells: GlueSelectCells,
    /// The name of the model frame `SetCharSelectModelFrame` found.
    model_frame: Option<String>,
    /// The stage for an index off the roster: race 2's file string.
    pub(super) default_background: String,
    /// The number of the last free of every record ([`Self::clear`]), unique in the process
    /// ([`ROSTER_FREES`]), so a new glue VM's never repeats an old one's.
    freed: u64,
}

/// Counts the frees of every record, for [`GlueRoster::freed`].
static ROSTER_FREES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `rad = deg · 0.017453292` (a float).
const DEG_TO_RAD: f32 = f32::from_bits(0x3c8e_fa35);
/// `deg = rad · 57.29578` (a float).
const RAD_TO_DEG: f32 = f32::from_bits(0x4265_2ee1);

impl GlueRoster {
    /// The roster's characters in record order.
    pub(super) fn characters(&self) -> Vec<GlueCharacter> {
        self.records.iter().map(|r| r.character.clone()).collect()
    }

    /// Every record freed and the count set to 0 (`0x4e37e0(0)`, from the list ask `0x4e4530`, the
    /// teardown `0x4e47f0` and the load `0x4e4610`): each record's model goes with it (`0x824ed0`
    /// at `0x4e38a0`, `0x4f16c0` at `0x4e38b0`), so the next select builds it again.
    fn clear(&mut self) {
        self.records.clear();
        self.freed = ROSTER_FREES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    }

    /// The select: a negative index reads 0, so does one past the end, then the cell is stored and
    /// the build runs. Returns the event's argument, the stored index plus one, re-read from the
    /// cell, not the caller's.
    ///
    /// The build, for what Lua sees: an index off the roster exits before touching anything;
    /// otherwise the facing is zeroed (ahead of the built test and not gated), and a record with no
    /// composite yet that has a model gets one, which is the one place the build counter rises.
    fn select(&mut self, index: i32) -> i32 {
        let clamped = if index < 0 { 0 } else { index };
        let stored = if (clamped as usize) < self.records.len() {
            clamped
        } else {
            0
        };
        self.cells.selected = stored;
        if let Some(record) = self.records.get_mut(stored as usize) {
            self.cells.facing = 0.0;
            if !record.built && record.character.model {
                record.built = true;
                self.cells.built = true;
            }
        }
        stored + 1
    }

    /// `SetCharacterSelectFacing`'s body: the store is inside the build counter's gate.
    fn set_facing(&mut self, radians: f32) {
        if self.cells.built {
            self.cells.facing = radians;
        }
    }
}

impl super::UiScript {
    /// The selection cells as the VM holds them.
    pub fn glue_select_cells(&self) -> GlueSelectCells {
        self.model_ref().glue.roster.cells
    }

    /// Carry the selection cells over from the last glue VM.
    pub fn set_glue_select_cells(&mut self, cells: GlueSelectCells) {
        self.model_mut().glue.roster.cells = cells;
    }

    /// The file `SetCharSelectBackground` gave the model frame, while its scene still holds it: a
    /// later `SetModel` on the frame replaces the scene and its lighting callback with it.
    pub fn glue_select_background(&self) -> Option<String> {
        let model = self.model_ref();
        let h = model_frame_handle(&model)?;
        match &model.arena.frame(h)?.kind_state {
            crate::widget::KindState::Model(m) if m.select_lighting => m.path.clone(),
            _ => None,
        }
    }

    /// The character standing on the select scene's attachment 0: the selected record once the
    /// reference has built its composite (`+0x110`) and attached it. The list ask and the teardown
    /// free the records and then detach; the load frees them and detaches later in the same call,
    /// through the select's build or, for an empty roster, directly. World entry's free detaches
    /// nothing, and the glue screens go with it.
    pub fn glue_standing_guid(&self) -> Option<u64> {
        let model = self.model_ref();
        let roster = &model.glue.roster;
        usize::try_from(roster.cells.selected)
            .ok()
            .and_then(|i| roster.records.get(i))
            .filter(|r| r.built)
            .map(|r| r.character.guid)
    }

    /// The number of the roster's last free of every record: it changes with each list ask, teardown
    /// and load, whose free takes every record's model with it (`0x4e37e0(0)` at `0x4e4537`,
    /// `0x4e47f7`, `0x4e4622`), so a host keeping the records' models frees them all when it does.
    pub fn glue_roster_freed(&self) -> u64 {
        self.model_ref().glue.roster.freed
    }

    /// The scene of the shown `ModelFFX` pane, the topmost by (strata, level) if more than one is
    /// shown; `None` with none shown, or one holding no file.
    pub fn glue_scene(&self) -> Option<GlueScenePane> {
        let model = self.model_ref();
        let select = model_frame_handle(&model);
        let create = super::glue_create::customize_frame_handle(&model);
        let (sw, sh) = (model.screen.width(), model.screen.height());
        model
            .arena
            .ticked_kinds()
            .iter()
            .filter_map(|&h| {
                let f = model.arena.frame(h)?;
                let crate::widget::KindState::Model(m) = &f.kind_state else {
                    return None;
                };
                if !m.ffx || !f.effective_visible {
                    return None;
                }
                Some((
                    (f.strata, f.level),
                    GlueScenePane {
                        handle: h,
                        rect: model
                            .resolved
                            .get(&h)
                            .filter(|_| sw > 0.0 && sh > 0.0)
                            .map(|r| {
                                [
                                    r.left / sw,
                                    r.right / sw,
                                    1.0 - r.top / sh,
                                    1.0 - r.bottom / sh,
                                ]
                            }),
                        instance: m.instance,
                        path: m.path.clone()?,
                        fog: m.armed_fog(),
                        select: select == Some(h),
                        create: create == Some(h),
                        lights: m.ffx_lights.clone(),
                    },
                ))
            })
            .max_by_key(|(order, _)| *order)
            .map(|(_, pane)| pane)
    }

    /// The selected character's guid, none off the roster.
    pub fn glue_selected_guid(&self) -> Option<u64> {
        let model = self.model_ref();
        let roster = &model.glue.roster;
        usize::try_from(roster.cells.selected)
            .ok()
            .and_then(|i| roster.records.get(i))
            .map(|r| r.character.guid)
    }

    /// The roster's guids in order.
    pub fn glue_roster_guids(&self) -> Vec<u64> {
        self.model_ref()
            .glue
            .roster
            .records
            .iter()
            .map(|r| r.character.guid)
            .collect()
    }

    /// The roster teardown: the records freed, the count 0, the selection reset, which clamps to 0
    /// and fires `UPDATE_SELECTED_CHARACTER` with 1 on the empty roster whatever it held, the model
    /// frame's `SetCamera(0)`, then `CHARACTER_LIST_UPDATE`.
    pub fn teardown_glue_roster(&mut self) {
        self.model_mut().glue.roster.clear();
        self.select_glue_character(-1);
        {
            let mut model = self.model_mut();
            if let Some(h) = model_frame_handle(&model) {
                model.set_pane_camera(h, 0);
            }
        }
        self.fire_event("CHARACTER_LIST_UPDATE", Vec::new());
    }

    /// The roster load, run when the character list reply completes: the old records freed,
    /// `roster` appended in order, then an empty roster selects -1 and, with no realm chosen this
    /// session (-1), skips `CHARACTER_LIST_UPDATE` and asks the host to raise the realm list (the
    /// return value, `RequestRealmList(1)`); otherwise the cell is set to 0, the
    /// `lastCharacterIndex` CVar's integer is selected and `CHARACTER_LIST_UPDATE` fires. Seed the
    /// stage `GetSelectBackgroundModel` names for an index off the roster.
    pub fn set_glue_default_background(&mut self, stage: &str) {
        self.model_mut().glue.roster.default_background = stage.to_string();
    }

    pub fn load_glue_roster(&mut self, roster: Vec<GlueCharacter>) -> bool {
        let last = self
            .cvar("lastCharacterIndex")
            .map_or(0, |v| i32::try_from(leading_int(&v)).unwrap_or(0));
        let count = roster.len();
        {
            let mut model = self.model_mut();
            model.glue.roster.clear();
            model.glue.roster.records = roster
                .into_iter()
                .map(|character| Record {
                    character,
                    built: false,
                })
                .collect();
        }
        if count == 0 {
            self.select_glue_character(-1);
            if self.model_ref().glue.realms.cells.chosen.is_none() {
                return true;
            }
        } else {
            self.model_mut().glue.realms.cells.chosen = Some(0);
            self.select_glue_character(last);
        }
        self.fire_event("CHARACTER_LIST_UPDATE", Vec::new());
        false
    }

    /// A paid service's answer applied to its record (`0x4e2870`, `0x4e29e0`): the record with the
    /// same guid replaced and rebuilt, then `CHARACTER_LIST_UPDATE`; no record, nothing.
    pub fn update_glue_character(&mut self, character: GlueCharacter) {
        {
            let mut model = self.model_mut();
            let Some(record) = model
                .glue
                .roster
                .records
                .iter_mut()
                .find(|r| r.character.guid == character.guid)
            else {
                return;
            };
            *record = Record {
                character,
                built: false,
            };
        }
        self.fire_event("CHARACTER_LIST_UPDATE", Vec::new());
    }

    /// The select from the host: the selection stored and `UPDATE_SELECTED_CHARACTER` fired.
    fn select_glue_character(&mut self, index: i32) {
        let arg = self.model_mut().glue.roster.select(index);
        self.fire_event(
            "UPDATE_SELECTED_CHARACTER",
            vec![ScriptValue::Number(f64::from(arg))],
        );
    }
}

/// The select screen's model frame, while the name `SetCharSelectModelFrame` took still names a
/// model pane.
fn model_frame_handle(model: &Model) -> Option<crate::widget::FrameHandle> {
    let h = model
        .arena
        .lookup(model.glue.roster.model_frame.as_deref()?)?;
    matches!(
        model.arena.frame(h).map(|f| &f.kind_state),
        Some(crate::widget::KindState::Model(_))
    )
    .then_some(h)
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // `GetSelectBackgroundModel(index)` (`0x4e3620`): the usage error for a non-number, then the
    // 1-based record's stage, race 2's for an index off the roster.
    g.set(
        "GetSelectBackgroundModel",
        lua.create_function(|lua, index: Value| {
            let Some(n) = lua.coerce_number(index)? else {
                return Err(mlua::Error::runtime(
                    "Usage: GetSelectBackgroundModel(index)",
                ));
            };
            let m = model_mut_of(lua);
            let roster = &m.glue.roster;
            let i = ftol(n).wrapping_sub(1);
            let stage = usize::try_from(i)
                .ok()
                .and_then(|i| roster.records.get(i))
                .map_or(roster.default_background.as_str(), |r| {
                    r.character.background.as_str()
                });
            lua.create_string(stage)
        })?,
    )?;

    // `0x4e2f60`: a string or number or the usage error; the global of that name castable to the
    // model type becomes the frame, else the call changes nothing.
    g.set(
        "SetCharSelectModelFrame",
        lua.create_function(|lua, args: MultiValue| {
            let name = string_arg(
                lua,
                nth_arg(&args, 0),
                "Usage: SetCharSelectModelFrame(\"frameName\")",
            )?;
            let mut m = model_mut_of(lua);
            let is_model = m
                .arena
                .lookup(&name)
                .and_then(|h| m.arena.frame(h))
                .is_some_and(|f| f.kind == crate::widget::FrameKind::Model);
            if is_model {
                m.glue.roster.model_frame = Some(name);
            }
            Ok(())
        })?,
    )?;

    // `0x4e44e0`: a string or its usage error, into the background set, which needs the frame set
    // and a non-empty name, skips the file the scene already holds (any case), hands any other to
    // the frame's own `SetModel` (vtable `+0xe8`) and puts the select screen's lighting callback on
    // the new scene; the pane's fog is left as it is.
    g.set(
        "SetCharSelectBackground",
        lua.create_function(|lua, args: MultiValue| {
            let file = string_arg(
                lua,
                nth_arg(&args, 0),
                "Usage: SetCharSelectBackground(\"filename\")",
            )?;
            let mut m = model_mut_of(lua);
            let Some(h) = model_frame_handle(&m).filter(|_| !file.is_empty()) else {
                return Ok(());
            };
            let held = match m.arena.frame(h).map(|f| &f.kind_state) {
                Some(crate::widget::KindState::Model(pane)) => pane
                    .path
                    .as_deref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(&file)),
                _ => false,
            };
            if held {
                return Ok(());
            }
            m.set_pane_model(h, file);
            if let Some(crate::widget::KindState::Model(pane)) =
                m.arena.frame_mut(h).map(|f| &mut f.kind_state)
            {
                pane.select_lighting = true;
            }
            Ok(())
        })?,
    )?;

    // `0x4e4530`: every record freed and the count 0 in the call, so a `GetNumCharacters` straight
    // after reads 0; then the list ask, the host's: state 3, the dialog and the list request.
    g.set(
        "GetCharacterListUpdate",
        lua.create_function(|lua, _: MultiValue| {
            model_mut_of(lua).glue.roster.clear();
            queue(lua, GlueRequest::GetCharacterList);
            Ok(())
        })?,
    )?;

    // `0x4e3140`: the count, a number.
    g.set(
        "GetNumCharacters",
        lua.create_function(|lua, _: MultiValue| {
            Ok(model_mut_of(lua).glue.roster.records.len() as f64)
        })?,
    )?;

    // `0x4e3170`: one number or `Usage: GetCharacterInfo(index)`, then ten values on every
    // returning path; off the roster the tuple is nil, nil, nil, 0, nil, nil, 0, nil.
    g.set(
        "GetCharacterInfo",
        lua.create_function(|lua, args: MultiValue| {
            let index =
                ftol_arg(lua, nth_arg(&args, 0), "Usage: GetCharacterInfo(index)")?.wrapping_sub(1);
            let m = model_mut_of(lua);
            let Some(record) = usize::try_from(index)
                .ok()
                .and_then(|i| m.glue.roster.records.get(i))
            else {
                return Ok(MultiValue::from_vec(vec![
                    Value::Nil,
                    Value::Nil,
                    Value::Nil,
                    Value::Number(0.0),
                    Value::Number(0.0),
                    Value::Nil,
                    Value::Nil,
                    Value::Nil,
                    Value::Nil,
                    Value::Nil,
                ]));
            };
            let c = &record.character;
            let text = |s: &str| lua.create_string(s).map(Value::String);
            Ok(MultiValue::from_vec(vec![
                text(&c.name)?,
                text(&c.race)?,
                text(&c.class)?,
                Value::Number(f64::from(c.level)),
                match &c.zone {
                    Some(zone) => text(zone)?,
                    None => Value::Nil,
                },
                // The script layer's sex index: male 2, female 3, none 1.
                Value::Number(match c.gender {
                    0 => 2.0,
                    1 => 3.0,
                    _ => 1.0,
                }),
                Value::Boolean(c.flags & 0x2000 != 0),
                Value::Boolean(c.customize_flags & 0x1 != 0),
                Value::Boolean(c.customize_flags & 0x10_0000 != 0),
                Value::Boolean(c.customize_flags & 0x1_0000 != 0),
            ]))
        })?,
    )?;

    // One number or `Usage: SelectCharacter(index)`, decremented and clamped to -1 outside
    // `[0, count)`, into the select, which stores and fires `UPDATE_SELECTED_CHARACTER` whatever
    // was selected before: the gate against a repeat is the Lua caller's. The binding's clamp and
    // the select's own land on the same 0, so only the latter is kept.
    g.set(
        "SelectCharacter",
        lua.create_function(|lua, args: MultiValue| {
            let index =
                ftol_arg(lua, nth_arg(&args, 0), "Usage: SelectCharacter(index)")?.wrapping_sub(1);
            let selected = model_mut_of(lua).glue.roster.select(index);
            super::tick::fire_event_into(
                lua,
                "UPDATE_SELECTED_CHARACTER",
                vec![ScriptValue::Number(f64::from(selected))],
            );
            Ok(())
        })?,
    )?;

    // `DeleteCharacter(index)` (`0x4e33a0`): a number or the usage error; a row on the roster asks
    // the host to delete it, any other index nothing.
    g.set(
        "DeleteCharacter",
        lua.create_function(|lua, args: MultiValue| {
            let index =
                ftol_arg(lua, nth_arg(&args, 0), "Usage: DeleteCharacter(index)")?.wrapping_sub(1);
            let guid = usize::try_from(index).ok().and_then(|i| {
                model_mut_of(lua)
                    .glue
                    .roster
                    .records
                    .get(i)
                    .map(|r| r.character.guid)
            });
            if let Some(guid) = guid {
                super::glue_core::queue(lua, super::glue_core::GlueRequest::DeleteCharacter(guid));
            }
            Ok(())
        })?,
    )?;

    // `RenameCharacter(index, name)` (`0x4e3410`): a number or the usage error; with a name, a
    // record flagged for a rename (`0x4000`) asks the host for it, answering 1, unless the name is
    // its own (`FORCE_RENAME_CHARACTER` with `CHAR_CREATE_NAME_IN_USE`) or fails the client's
    // check (`0x4d8d20`: the check's token, answering nil).
    g.set(
        "RenameCharacter",
        lua.create_function(|lua, args: MultiValue| {
            let index = ftol_arg(
                lua,
                nth_arg(&args, 0),
                "Usage: RenameCharacter(index, name)",
            )?
            .wrapping_sub(1);
            let name = match nth_arg(&args, 1) {
                v @ (Value::String(_) | Value::Integer(_) | Value::Number(_)) => {
                    lua.coerce_string(v)?.map(|s| s.to_string_lossy())
                }
                _ => None,
            };
            let Some(name) = name.filter(|n| !n.is_empty()) else {
                return Ok(Value::Nil);
            };
            let record = usize::try_from(index).ok().and_then(|i| {
                let m = model_mut_of(lua);
                m.glue.roster.records.get(i).map(|r| {
                    (
                        r.character.guid,
                        r.character.name.clone(),
                        r.character.flags,
                    )
                })
            });
            let Some((guid, own, flags)) = record else {
                return Ok(Value::Nil);
            };
            if flags & 0x4000 == 0 {
                return Ok(Value::Nil);
            }
            let fail = |token: &str| {
                super::tick::fire_event_into(
                    lua,
                    "FORCE_RENAME_CHARACTER",
                    vec![ScriptValue::Str(token.to_string())],
                );
            };
            if own.to_lowercase() == name.to_lowercase() {
                fail("CHAR_CREATE_NAME_IN_USE");
                return Ok(Value::Nil);
            }
            if let Some(token) = super::glue_create::validate_character_name(&name) {
                fail(token);
                return Ok(Value::Nil);
            }
            queue(lua, GlueRequest::RenameCharacter { guid, name });
            Ok(Value::Number(1.0))
        })?,
    )?;

    // `DeclineCharacter(index, c1, c2, c3, c4, c5)` (`0x4e3530`): a number or the usage error; five
    // non-empty forms for a record without flag `0x2000000` ask the host, answering 1. Deviation:
    // the forms are not checked against the name's declension rules (`0x6b0fc0`), which benilla
    // does not have; the server checks them.
    g.set(
        "DeclineCharacter",
        lua.create_function(|lua, args: MultiValue| {
            let index = ftol_arg(
                lua,
                nth_arg(&args, 0),
                "Usage: DeclineCharacter(index, ...)",
            )?
            .wrapping_sub(1);
            let mut cases: [String; 5] = Default::default();
            for (i, case) in cases.iter_mut().enumerate() {
                let form = match nth_arg(&args, i + 1) {
                    v @ (Value::String(_) | Value::Integer(_) | Value::Number(_)) => {
                        lua.coerce_string(v)?.map(|s| s.to_string_lossy())
                    }
                    _ => None,
                };
                match form {
                    Some(f) if !f.is_empty() => *case = f,
                    _ => return Ok(Value::Nil),
                }
            }
            let record = usize::try_from(index).ok().and_then(|i| {
                let m = model_mut_of(lua);
                m.glue.roster.records.get(i).map(|r| {
                    (
                        r.character.guid,
                        r.character.name.clone(),
                        r.character.flags,
                    )
                })
            });
            match record {
                Some((guid, name, flags)) if flags & 0x0200_0000 == 0 => {
                    queue(lua, GlueRequest::DeclineCharacter { guid, name, cases });
                    Ok(Value::Number(1.0))
                }
                _ => Ok(Value::Nil),
            }
        })?,
    )?;

    // `0x4e2fd0`: the selected record's composite (`+0x110`) is handed to the character bake, once
    // per `OnUpdateModel` (`CharacterSelect.lua:208`). The composite is the scene drive's, which
    // bakes when the selection or the look changes, so there is nothing for the call to do on the
    // Lua side.
    g.set(
        "UpdateSelectionCustomizationScene",
        lua.create_function(|_, _: MultiValue| Ok(()))?,
    )?;

    // `0x4e3000`: the cell (a float) times 57.29578, pushed as a double.
    g.set(
        "GetCharacterSelectFacing",
        lua.create_function(|lua, _: MultiValue| {
            let radians = model_mut_of(lua).glue.roster.cells.facing;
            Ok(f64::from(radians) * f64::from(RAD_TO_DEG))
        })?,
    )?;

    // `0x4e3030`: one number or `Usage: SetCharacterSelectFacing(degrees)`, times 0.017453292 and
    // stored as a float, with no wrap or clamp, once a model has been built. It returns one value
    // (`mov eax,1`) with nothing pushed since the arguments, so the value is the top of the stack:
    // the last argument, the degrees as the caller wrote them.
    g.set(
        "SetCharacterSelectFacing",
        lua.create_function(|lua, args: MultiValue| {
            let degrees = match lua.coerce_number(nth_arg(&args, 0))? {
                Some(n) => n,
                None => {
                    return Err(mlua::Error::RuntimeError(
                        "Usage: SetCharacterSelectFacing(degrees)".into(),
                    ))
                }
            };
            let radians = (degrees * f64::from(DEG_TO_RAD)) as f32;
            model_mut_of(lua).glue.roster.set_facing(radians);
            Ok(args.back().cloned().unwrap_or(Value::Nil))
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::UiScript;

    fn character(guid: u64, name: &str) -> GlueCharacter {
        GlueCharacter {
            guid,
            name: name.into(),
            race: "Night Elf".into(),
            class: "Druid".into(),
            level: 12,
            zone: Some("Teldrassil".into()),
            file_string: "NightElf".into(),
            gender: 1,
            flags: 0,
            customize_flags: 0,
            background: "NightElf".into(),
            model: true,
            race_id: 4,
            class_id: 11,
            dials: [0; 5],
        }
    }

    /// A VM with the three characters loaded and `FIRED` recording the select events.
    fn vm(roster: Vec<GlueCharacter>) -> UiScript {
        let mut s = UiScript::new_glue().unwrap();
        s.register_cvars([("lastCharacterIndex", "0")]);
        s.run(
            "FIRED = {} local f = CreateFrame('Frame', 'Listener') \
             f:SetScript('OnEvent', function(self, event, arg1, arg2) \
               table.insert(FIRED, event .. ' ' .. tostring(arg1)) end) \
             f:RegisterEvent('UPDATE_SELECTED_CHARACTER') \
             f:RegisterEvent('CHARACTER_LIST_UPDATE')",
        )
        .unwrap();
        let _ = s.load_glue_roster(roster);
        s.run("FIRED = {}").unwrap();
        s
    }

    fn three() -> Vec<GlueCharacter> {
        vec![
            character(1, "Alpha"),
            character(2, "Bravo"),
            character(3, "Charlie"),
        ]
    }

    /// A chunk returning how many values `call` returns.
    fn count(call: &str) -> String {
        format!("local function n(...) return arg.n end return n({call})")
    }

    fn fired(s: &UiScript) -> Vec<String> {
        s.eval::<Vec<String>>("return FIRED").unwrap()
    }

    #[test]
    fn the_count_and_the_ten_values_of_a_character() {
        let mut roster = three();
        roster[1].zone = None;
        roster[1].flags = 0x2000;
        roster[1].gender = 0;
        roster[1].customize_flags = 0x1_0001;
        let s = vm(roster);
        assert_eq!(s.eval::<f64>("return GetNumCharacters()").unwrap(), 3.0);
        assert_eq!(
            s.eval::<(
                String,
                String,
                String,
                f64,
                String,
                f64,
                bool,
                bool,
                bool,
                bool
            )>("return GetCharacterInfo(1)")
                .unwrap(),
            (
                "Alpha".into(),
                "Night Elf".into(),
                "Druid".into(),
                12.0,
                "Teldrassil".into(),
                3.0,
                false,
                false,
                false,
                false
            )
        );
        // No zone row is nil in the fifth place; the sex index is 2 for male; a ghost is true;
        // the paid-service flags are customize, race change and faction change.
        assert_eq!(
            s.eval::<(String, Option<String>, f64, bool, bool, bool, bool)>(
                "local n, _, _, _, zone, sex, ghost, pcc, prc, pfc = GetCharacterInfo(2) \
                 return n, zone, sex, ghost, pcc, prc, pfc"
            )
            .unwrap(),
            ("Bravo".into(), None, 2.0, true, true, false, true)
        );
        assert_eq!(s.eval::<f64>(&count("GetCharacterInfo(3)")).unwrap(), 10.0);
    }

    /// An index off the roster answers ten values: nil, nil, nil, 0, 0 and five nils.
    #[test]
    fn an_index_off_the_roster_answers_the_ten_tuple() {
        let s = vm(three());
        for call in [
            "GetCharacterInfo(0)",
            "GetCharacterInfo(4)",
            "GetCharacterInfo(-7)",
        ] {
            assert_eq!(
                s.eval::<(
                    Option<String>,
                    Option<String>,
                    Option<String>,
                    f64,
                    f64,
                    Option<f64>
                )>(&format!("return {call}"))
                    .unwrap(),
                (None, None, None, 0.0, 0.0, None),
                "{call}"
            );
            assert_eq!(s.eval::<f64>(&count(call)).unwrap(), 10.0);
        }
        // A numeric string passes `is-number`; 2.9 truncates to 2.
        assert_eq!(
            s.eval::<String>("return (GetCharacterInfo('2'))").unwrap(),
            "Bravo"
        );
        assert_eq!(
            s.eval::<String>("return (GetCharacterInfo(2.9))").unwrap(),
            "Bravo"
        );
        for call in ["GetCharacterInfo()", "GetCharacterInfo('x')"] {
            let err = s.run(call).unwrap_err().to_string();
            assert!(err.contains("Usage: GetCharacterInfo(index)"), "{err}");
        }
    }

    /// The reference clamps a negative or a past-the-end index to 0 and fires with the STORED index
    /// plus one, whatever the caller passed or the cell held: a bad index fires 1.
    #[test]
    fn select_character_clamps_and_fires_the_stored_index() {
        let s = vm(three());
        for (call, want) in [
            ("SelectCharacter(2)", "UPDATE_SELECTED_CHARACTER 2"),
            ("SelectCharacter(3)", "UPDATE_SELECTED_CHARACTER 3"),
            ("SelectCharacter(0)", "UPDATE_SELECTED_CHARACTER 1"),
            ("SelectCharacter(-5)", "UPDATE_SELECTED_CHARACTER 1"),
            ("SelectCharacter(4)", "UPDATE_SELECTED_CHARACTER 1"),
            ("SelectCharacter(1.9)", "UPDATE_SELECTED_CHARACTER 1"),
        ] {
            s.run("FIRED = {}").unwrap();
            s.run(call).unwrap();
            assert_eq!(fired(&s), [want], "{call}");
        }
        // No "already selected" test: the same index fires again.
        s.run("FIRED = {} SelectCharacter(2) SelectCharacter(2)")
            .unwrap();
        assert_eq!(fired(&s), ["UPDATE_SELECTED_CHARACTER 2"; 2]);
        assert_eq!(s.glue_selected_guid(), Some(2));
        let err = s.run("SelectCharacter()").unwrap_err().to_string();
        assert!(err.contains("Usage: SelectCharacter(index)"), "{err}");
        assert!(fired(&s).len() == 2, "a usage error fires nothing");
    }

    /// An empty roster still fires, with 1, and stores 0.
    #[test]
    fn select_character_on_an_empty_roster_fires_one() {
        let s = vm(Vec::new());
        s.run("SelectCharacter(1)").unwrap();
        assert_eq!(fired(&s), ["UPDATE_SELECTED_CHARACTER 1"]);
        assert_eq!(s.glue_select_cells().selected, 0);
        assert_eq!(s.glue_selected_guid(), None);
    }

    /// The facing store is inside the build counter's gate: nothing before a model has been built,
    /// and then degrees in, degrees out through the float cell, unwrapped.
    #[test]
    fn the_facing_stores_only_once_a_model_has_been_built() {
        let facing = |s: &UiScript| s.eval::<f64>("return GetCharacterSelectFacing()").unwrap();
        // A fresh process: nothing built, the gate shut.
        let s = UiScript::new_glue().unwrap();
        s.run("SetCharacterSelectFacing(90)").unwrap();
        assert_eq!(facing(&s), 0.0);

        // No record builds without a model, so selecting one leaves the gate shut.
        let mut roster = three();
        for c in &mut roster {
            c.model = false;
        }
        let s = vm(roster);
        s.run("SelectCharacter(1) SetCharacterSelectFacing(90)")
            .unwrap();
        assert_eq!(facing(&s), 0.0);
        assert!(!s.glue_select_cells().built);

        // The roster load selects the last character, which builds its model.
        let s = vm(three());
        assert!(s.glue_select_cells().built);
        s.run("SetCharacterSelectFacing(90)").unwrap();
        let got = facing(&s);
        assert!((got - 90.0).abs() < 1e-4, "{got}");
        // One value back, the argument itself, as the caller wrote it.
        assert_eq!(
            s.eval::<(f64, String, f64)>(
                "local n = function(...) return arg.n end \
                 return n(SetCharacterSelectFacing(5)), SetCharacterSelectFacing('45'), \
                 SetCharacterSelectFacing(1, 7)"
            )
            .unwrap(),
            (1.0, "45".to_string(), 7.0)
        );
        // No wrap or clamp.
        s.run("SetCharacterSelectFacing(-725.5)").unwrap();
        let got = facing(&s);
        assert!((got + 725.5).abs() < 1e-3, "{got}");
        // Every select zeroes it first, already-built records included.
        s.run("SelectCharacter(1)").unwrap();
        assert_eq!(facing(&s), 0.0);
        // The gate stays open: a teardown does not close it.
        let mut s = s;
        s.teardown_glue_roster();
        s.run("SetCharacterSelectFacing(10)").unwrap();
        assert!((facing(&s) - 10.0).abs() < 1e-4);
        let err = s
            .run("SetCharacterSelectFacing('x')")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Usage: SetCharacterSelectFacing(degrees)"),
            "{err}"
        );
    }

    /// An index off the roster exits before the facing reset, so an empty roster keeps the facing
    /// the player left.
    #[test]
    fn an_empty_select_keeps_the_facing() {
        let mut s = UiScript::new_glue().unwrap();
        s.set_glue_select_cells(GlueSelectCells {
            selected: 0,
            facing: 1.5,
            built: true,
        });
        s.run("SelectCharacter(1)").unwrap();
        assert_eq!(s.glue_select_cells().facing, 1.5);
    }

    #[test]
    fn the_model_frame_and_the_background() {
        let s = vm(three());
        s.run("CreateFrame('Frame', 'Plain') CreateFrame('ModelFFX', 'Scene')")
            .unwrap();
        // No frame set yet: the call records nothing.
        s.run("SetCharSelectBackground('a.mdx')").unwrap();
        assert_eq!(s.glue_select_background(), None);
        // A frame that is not a model is not taken, a missing name is not either.
        s.run("SetCharSelectModelFrame('Plain') SetCharSelectModelFrame('Nope')")
            .unwrap();
        s.run("SetCharSelectBackground('a.mdx')").unwrap();
        assert_eq!(s.glue_select_background(), None);
        s.run("SetCharSelectModelFrame('Scene') SetCharSelectBackground('a.mdx')")
            .unwrap();
        assert_eq!(s.glue_select_background().as_deref(), Some("a.mdx"));
        // It is the frame's own `SetModel`.
        assert_eq!(
            s.eval::<String>("return Scene:GetModel()").unwrap(),
            "a.mdx"
        );
        // An empty name is ignored.
        s.run("SetCharSelectBackground('')").unwrap();
        assert_eq!(s.glue_select_background().as_deref(), Some("a.mdx"));
        // The frame's own `SetModel` replaces the scene, and the select lighting with it.
        s.run("Scene:SetModel('b.mdx')").unwrap();
        assert_eq!(s.glue_select_background(), None);
        s.run("SetCharSelectBackground('a.mdx')").unwrap();
        for (call, usage) in [
            (
                "SetCharSelectModelFrame()",
                "Usage: SetCharSelectModelFrame(\"frameName\")",
            ),
            (
                "SetCharSelectBackground({})",
                "Usage: SetCharSelectBackground(\"filename\")",
            ),
        ] {
            let err = s.run(call).unwrap_err().to_string();
            assert!(err.contains(usage), "{err}");
        }
        s.run("UpdateSelectionCustomizationScene()").unwrap();
    }

    /// The select scene fogs with the fog its fields hold, before and after a background (swaps the
    /// lighting callback alone); the file the scene already holds is no new scene, any other is.
    #[test]
    fn the_select_scene_keeps_its_fog_and_its_held_background() {
        let s = UiScript::new_glue().unwrap();
        s.run(
            "local f = CreateFrame('ModelFFX', 'Scene') \
             f:SetModel('UI_Orc.mdx') f:SetFogColor(0.5, 0.5, 0.5) f:SetFogNear(0) \
             f:SetFogFar(270) SetCharSelectModelFrame('Scene')",
        )
        .unwrap();
        let pane = s.glue_scene().expect("the shown ModelFFX");
        assert_eq!(pane.path, "UI_Orc.mdx");
        assert!(pane.select);
        let fog = pane.fog.expect("the OnLoad scene fogs");
        assert_eq!((fog.near, fog.far), (0.0, 270.0));
        assert_eq!(fog.rgb().map(|c| (c * 255.0).round()), [128.0; 3]);

        s.run(
            "SetCharSelectBackground('UI_Human.mdx') \
             Scene:SetFogColor(0.8, 0.65, 0.73) Scene:SetFogFar(222)",
        )
        .unwrap();
        let pane = s.glue_scene().unwrap();
        assert_eq!(pane.path, "UI_Human.mdx");
        assert_eq!(pane.fog.map(|f| f.far), Some(222.0));
        let first = pane.instance;
        s.run("SetCharSelectBackground('ui_human.MDX')").unwrap();
        assert_eq!(s.glue_scene().unwrap().instance, first);
        s.run("SetCharSelectBackground('UI_Orc.mdx')").unwrap();
        assert!(s.glue_scene().unwrap().instance > first);

        s.run("Scene:SetModel('UI_Dwarf.mdx')").unwrap();
        let pane = s.glue_scene().unwrap();
        assert_eq!(pane.path, "UI_Dwarf.mdx");
        assert_eq!(pane.fog.map(|f| f.far), Some(222.0));
    }

    /// `GlueParent.lua`'s `SetLighting` resets the pane's light sets and adds each race light to
    /// the character's, the background's and the pet's live array; the pane carries them to the
    /// scene drive. A disabled light still lands in its array (`0x960a10` accepts it).
    #[test]
    fn the_scene_carries_the_panes_custom_lights() {
        let s = UiScript::new_glue().unwrap();
        s.run(
            "local f = CreateFrame('ModelFFX', 'Scene') f:SetModel('UI_Orc.mdx')              f:AddLight(0, 1, 0, 0, 0, -1, 1.0, 0.15, 0.15, 0.15, 1.0, 0, 0, 0)              f:ResetLights()              for _, add in ipairs({ f.AddCharacterLight, f.AddLight, f.AddPetLight }) do                add(f, 0, 1, 0, 0, 0, -2, 1.0, 0.15, 0.15, 0.15, 1.0, 0, 0, 0)                add(f, 0, 1, 0, 0.53, -0.84, 0.08, 1.0, 0, 0, 0, 2.0, 0.55, 0.338625, 0.148825)              end              f:AddCharacterLight(1, 0)",
        )
        .unwrap();
        let pane = s.glue_scene().expect("the shown ModelFFX");
        for set in &pane.lights {
            assert_eq!(set[0].len(), 2, "two live lights in each set");
        }
        let [ambient, warm] = [pane.lights[1][0][0], pane.lights[1][0][1]];
        assert_eq!(
            ambient.vector,
            [0.0, 0.0, -1.0],
            "a direction is normalised"
        );
        assert_eq!(ambient.ambient.map(|c| (c * 255.0).round()), [38.0; 3]);
        assert_eq!(ambient.diffuse, [0.0; 3]);
        assert!(!warm.omni);
        assert!(
            (warm.diffuse[0] - 2.0 * 140.0 / 255.0).abs() < 1e-6,
            "{:?}",
            warm.diffuse
        );
        assert_eq!(
            pane.lights[1][1].len(),
            1,
            "the ghost array took the disabled light"
        );
        assert!(!pane.lights[1][1][0].enabled);
        assert!(pane.lights[0][1].is_empty() && pane.lights[2][1].is_empty());

        s.run("Scene:ResetLights()").unwrap();
        let pane = s.glue_scene().unwrap();
        assert!(
            pane.lights.iter().flatten().all(Vec::is_empty),
            "all six cleared"
        );
    }

    /// The scene is the shown `ModelFFX`'s, the topmost when two are shown; a hidden one, a plain
    /// `Model` and a pane with no file are none.
    #[test]
    fn the_scene_is_the_topmost_shown_model_ffx() {
        let mut s = UiScript::new_glue().unwrap();
        s.set_screen_size(1024.0, 768.0);
        assert_eq!(s.glue_scene(), None);
        s.run(
            "local low = CreateFrame('ModelFFX', 'Low') low:SetModel('low.mdx') \
             low:SetFrameLevel(2) \
             local high = CreateFrame('ModelFFX', 'High') high:SetModel('high.mdx') \
             high:SetFrameLevel(5) \
             local plain = CreateFrame('Model', 'Plain') plain:SetModel('plain.mdx') \
             plain:SetFrameLevel(9) \
             CreateFrame('ModelFFX', 'Empty'):SetFrameLevel(9)",
        )
        .unwrap();
        let pane = s.glue_scene().unwrap();
        assert_eq!(pane.path, "high.mdx");
        assert!(!pane.select && pane.fog.is_none());
        assert_eq!(pane.rect, None, "not laid out yet");
        s.run("High:SetPoint('TOPLEFT', 256, -192) High:SetWidth(512) High:SetHeight(384)")
            .unwrap();
        s.resolve();
        assert_eq!(
            s.glue_scene().unwrap().rect,
            Some([0.25, 0.75, 0.25, 0.75]),
            "the rect as screen fractions from the top-left"
        );
        s.run("High:Hide()").unwrap();
        assert_eq!(s.glue_scene().unwrap().path, "low.mdx");
        s.run("Low:Hide()").unwrap();
        assert_eq!(s.glue_scene(), None);
    }

    /// The character on the scene's attachment 0 is the selected record once its composite is
    /// built: none for a record with no model, none once the records are freed.
    #[test]
    fn the_standing_character_is_the_built_selection() {
        let mut roster = three();
        roster[1].model = false;
        let mut s = vm(roster);
        assert_eq!(s.glue_standing_guid(), Some(1));
        s.run("SelectCharacter(2)").unwrap();
        assert_eq!(s.glue_selected_guid(), Some(2));
        assert_eq!(s.glue_standing_guid(), None, "no model, nothing built");
        s.run("SelectCharacter(3)").unwrap();
        assert_eq!(s.glue_standing_guid(), Some(3));
        s.run("GetCharacterListUpdate()").unwrap();
        assert_eq!(s.glue_standing_guid(), None);
        let _ = s.load_glue_roster(three());
        assert_eq!(s.glue_standing_guid(), Some(1));
        s.teardown_glue_roster();
        assert_eq!(s.glue_standing_guid(), None);
    }

    /// Each free of every record takes a new number, an identical roster's load included, so the
    /// host frees the records' models with it (`0x4e37e0(0)` at `0x4e4537`, `0x4e47f7`,
    /// `0x4e4622`); a select alone frees nothing.
    #[test]
    fn every_free_of_the_records_takes_a_new_number() {
        let mut s = vm(three());
        let loaded = s.glue_roster_freed();
        assert_ne!(loaded, 0, "the load frees the records it replaces");
        s.run("SelectCharacter(2)").unwrap();
        assert_eq!(s.glue_roster_freed(), loaded, "a select frees nothing");
        let _ = s.load_glue_roster(three());
        let reloaded = s.glue_roster_freed();
        assert_ne!(reloaded, loaded, "the same list, loaded again");
        s.run("GetCharacterListUpdate()").unwrap();
        let asked = s.glue_roster_freed();
        assert_ne!(asked, reloaded, "the list ask");
        s.teardown_glue_roster();
        assert_ne!(s.glue_roster_freed(), asked, "the teardown");
        let other = vm(three());
        assert_ne!(
            other.glue_roster_freed(),
            loaded,
            "another VM's never repeats"
        );
    }

    /// The roster teardown ends with the model frame's `SetCamera(0)`.
    #[test]
    fn the_teardown_puts_the_model_frame_back_on_camera_zero() {
        let mut s = vm(three());
        s.set_model_facts(
            "a.mdx",
            crate::widget::ModelFileFacts {
                sequences: Vec::new(),
                bbox: ([0.0; 3], [1.0; 3]),
                cameras: 2,
            },
        );
        s.run(
            "CreateFrame('ModelFFX', 'Scene'):SetModel('a.mdx') Scene:SetCamera(1) \
             SetCharSelectModelFrame('Scene')",
        )
        .unwrap();
        let camera = |s: &UiScript| {
            let model = s.model_ref();
            let h = model.arena.lookup("Scene").unwrap();
            match &model.arena.frame(h).unwrap().kind_state {
                crate::widget::KindState::Model(m) => m.camera,
                _ => unreachable!(),
            }
        };
        assert_eq!(camera(&s), Some(1));
        s.teardown_glue_roster();
        assert_eq!(camera(&s), Some(0));
    }

    /// The list ask clears at the call: the count reads 0 straight after, and the host is asked for
    /// the list.
    #[test]
    fn get_character_list_update_clears_and_asks_the_host() {
        let mut s = vm(three());
        s.take_glue_asks();
        s.run("GetCharacterListUpdate()").unwrap();
        assert_eq!(s.eval::<f64>("return GetNumCharacters()").unwrap(), 0.0);
        assert!(matches!(
            s.take_glue_asks().as_slice(),
            [GlueRequest::GetCharacterList]
        ));
        assert!(fired(&s).is_empty(), "the clear fires nothing");
    }

    /// Whatever the roster held, an empty one is selected through the clamp, which fires with 1,
    /// then `CHARACTER_LIST_UPDATE`.
    #[test]
    fn the_teardown_fires_select_one_then_the_list_update() {
        let mut s = vm(three());
        s.run("SelectCharacter(3)").unwrap();
        s.run("FIRED = {}").unwrap();
        s.teardown_glue_roster();
        assert_eq!(
            fired(&s),
            ["UPDATE_SELECTED_CHARACTER 1", "CHARACTER_LIST_UPDATE nil"]
        );
        assert_eq!(s.eval::<f64>("return GetNumCharacters()").unwrap(), 0.0);
        assert_eq!(s.glue_select_cells().selected, 0);
    }

    /// The roster load with characters: the realm marked chosen, `lastCharacterIndex` selected
    /// (0-based into the roster, one more in the event), then the list update; out of range reads
    /// 0.
    #[test]
    fn the_load_selects_the_last_character_then_updates_the_list() {
        let mut s = UiScript::new_glue().unwrap();
        s.register_cvars([("lastCharacterIndex", "0")]);
        s.run(
            "FIRED = {} local f = CreateFrame('Frame', 'Listener') \
             f:SetScript('OnEvent', function(self, event, arg1) table.insert(FIRED, event .. ' ' .. tostring(arg1)) end) \
             f:RegisterEvent('UPDATE_SELECTED_CHARACTER') f:RegisterEvent('CHARACTER_LIST_UPDATE')",
        )
        .unwrap();
        s.set_cvar_engine("lastCharacterIndex", "2");
        assert!(!s.load_glue_roster(three()));
        assert_eq!(
            fired(&s),
            ["UPDATE_SELECTED_CHARACTER 3", "CHARACTER_LIST_UPDATE nil"]
        );
        assert_eq!(s.glue_realm_cells().chosen, Some(0));
        assert_eq!(s.glue_selected_guid(), Some(3));

        s.run("FIRED = {}").unwrap();
        s.set_cvar_engine("lastCharacterIndex", "9");
        assert!(!s.load_glue_roster(three()));
        assert_eq!(fired(&s)[0], "UPDATE_SELECTED_CHARACTER 1");
        s.run("FIRED = {}").unwrap();
        s.set_cvar_engine("lastCharacterIndex", "-3");
        assert!(!s.load_glue_roster(three()));
        assert_eq!(fired(&s)[0], "UPDATE_SELECTED_CHARACTER 1");
    }

    /// The roster load with none: -1 is selected (the event carries 1), then with no realm chosen
    /// the load asks for the realm list and fires no list update; with one it fires the update.
    #[test]
    fn an_empty_load_asks_for_the_realm_list_unless_one_is_chosen() {
        let mut s = vm(Vec::new());
        assert!(s.load_glue_roster(Vec::new()));
        assert_eq!(fired(&s), ["UPDATE_SELECTED_CHARACTER 1"]);

        s.run("FIRED = {}").unwrap();
        let mut cells = s.glue_realm_cells();
        cells.chosen = Some(4);
        s.set_glue_realm_cells(cells);
        assert!(!s.load_glue_roster(Vec::new()));
        assert_eq!(
            fired(&s),
            ["UPDATE_SELECTED_CHARACTER 1", "CHARACTER_LIST_UPDATE nil"]
        );
        assert_eq!(s.glue_realm_cells().chosen, Some(4), "a choice stands");
    }

    /// `RenameCharacter` (`0x4e3410`): only a record flagged `0x4000` asks, its own name and a
    /// failed check answer `FORCE_RENAME_CHARACTER` with the token, a request answers 1.
    #[test]
    fn rename_asks_only_for_a_flagged_record_with_a_valid_new_name() {
        let mut roster = three();
        roster[1].flags = 0x4000;
        let mut s = vm(roster);
        s.run(
            "f = CreateFrame('Frame') f:RegisterEvent('FORCE_RENAME_CHARACTER') \
             f:SetScript('OnEvent', function(self, event, arg1) table.insert(FIRED, arg1) end)",
        )
        .unwrap();
        assert!(s
            .eval::<Option<f64>>("return RenameCharacter(1, 'Zulu')")
            .unwrap()
            .is_none());
        assert!(s.take_glue_asks().is_empty(), "record 1 is not flagged");
        assert!(s
            .eval::<Option<f64>>("return RenameCharacter(2, 'bravo')")
            .unwrap()
            .is_none());
        assert!(s
            .eval::<Option<f64>>("return RenameCharacter(2, 'Z')")
            .unwrap()
            .is_none());
        assert!(s
            .eval::<Option<f64>>("return RenameCharacter(2, 'Zzz9')")
            .unwrap()
            .is_none());
        assert_eq!(
            fired(&s),
            [
                "CHAR_CREATE_NAME_IN_USE",
                "CHAR_NAME_TOO_SHORT",
                "CHAR_NAME_INVALID_CHARACTER"
            ]
        );
        assert!(s.take_glue_asks().is_empty());
        assert_eq!(
            s.eval::<Option<f64>>("return RenameCharacter(2, 'Zulu')")
                .unwrap(),
            Some(1.0)
        );
        assert!(matches!(
            &s.take_glue_asks()[..],
            [GlueRequest::RenameCharacter { guid: 2, name }] if name == "Zulu"
        ));
        assert!(s.eval::<()>("RenameCharacter('x', 'Zulu')").is_err());
    }

    /// `DeclineCharacter` (`0x4e3530`): five non-empty forms for a record not yet declined ask.
    #[test]
    fn decline_asks_with_five_forms_for_an_undeclined_record() {
        let mut roster = three();
        roster[2].flags = 0x0200_0000;
        let mut s = vm(roster);
        assert!(s
            .eval::<Option<f64>>("return DeclineCharacter(1, 'a', 'b', 'c', 'd')")
            .unwrap()
            .is_none());
        assert!(s
            .eval::<Option<f64>>("return DeclineCharacter(3, 'a', 'b', 'c', 'd', 'e')")
            .unwrap()
            .is_none());
        assert!(s.take_glue_asks().is_empty());
        assert_eq!(
            s.eval::<Option<f64>>("return DeclineCharacter(1, 'a', 'b', 'c', 'd', 'e')")
                .unwrap(),
            Some(1.0)
        );
        assert!(matches!(
            &s.take_glue_asks()[..],
            [GlueRequest::DeclineCharacter { guid: 1, name, cases }]
                if name == "Alpha" && cases[4] == "e"
        ));
    }

    /// `0x4e29e0`: an answer replaces the record with its guid and fires `CHARACTER_LIST_UPDATE`.
    #[test]
    fn an_update_replaces_its_record_and_redraws_the_list() {
        let mut s = vm(three());
        s.update_glue_character(character(2, "Zulu"));
        assert_eq!(s.model_ref().glue.roster.records[1].character.name, "Zulu");
        assert_eq!(fired(&s), ["CHARACTER_LIST_UPDATE nil"]);
        s.run("FIRED = {}").unwrap();
        s.update_glue_character(character(9, "Nobody"));
        assert!(fired(&s).is_empty());
    }
}
