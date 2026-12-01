//! Vehicles as the interface reads them: each unit's passenger state and the seat it rides, read
//! at the call through [`VehicleRead`], and the `Unit*` verbs over them: `UnitInVehicle`
//! (`0x6133d0`), `UnitUsingVehicle` (`0x6134a0`), `UnitControllingVehicle` (`0x613570`),
//! `UnitInVehicleControlSeat` (`0x613700`), `UnitHasVehicleUI` (`0x613740`),
//! `UnitTargetsVehicleInRaidUI` (`0x613780`) and `UnitVehicleSkin` (`0x6137d0`).

use std::collections::HashMap;
use std::sync::Arc;

use mlua::{Lua, Value};

use super::binding_abi::{flag, optional_string, string_arg};

mod aim;
mod seats;

pub use aim::{AimRec, AimUnit};
pub use seats::{VehicleIndicatorView, VehicleRequest, VehicleTree, VirtualSeat};

/// The `VehicleSeat.dbc` facts the verbs read off a seat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VehicleSeatView {
    /// Column 1.
    pub flags: u32,
    /// Column 45.
    pub flags_b: u32,
    /// Column 44, `UnitVehicleSkin`'s index.
    pub skin: i32,
}

/// One unit's vehicle facts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VehicleUnitView {
    /// A held unit's passenger state, 0 none to 3 seated; 0 for an unheld party member.
    pub state: u8,
    /// The seat it rides (`0x613600`): a held unit's seat on its vehicle transport, else the
    /// party record's seat id.
    pub seat: Option<VehicleSeatView>,
    /// Seated, on a transport that is its own `UNIT_FIELD_CHARM` (`0x6135b8`-`0x6135db`).
    pub controlling: bool,
    /// Its own vehicle's three `PowerDisplay.dbc` ids, where the record sets flag `0x100000`.
    pub power_displays: [u32; 3],
}

/// The `PowerDisplay.dbc` facts `UnitPowerType` returns.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PowerDisplayView {
    pub actual_type: u32,
    pub tag: String,
    pub rgb: [u8; 3],
}

/// The vehicle state the verbs read at the call: the app's units, their seats and vehicle tables,
/// the active mover and the launch power, read where 12340's verbs read them.
pub trait VehicleRead {
    /// `guid`'s vehicle facts (`0x613600`): a held unit's passenger state and seat, an unheld
    /// group member's party-record seat, a vehicle's power displays; `None` for none of them.
    fn unit(&self, guid: u64) -> Option<VehicleUnitView>;
    /// The top of `guid`'s vehicle chain (`0x74c650` with no stop): a unit riding none is its own
    /// root when it has a vehicle; `None` for no vehicle.
    fn root(&self, guid: u64) -> Option<u64>;
    /// Root `root`'s seats, the count `0x757470` reckons and the walk `0x757550` makes.
    fn tree(&self, root: u64) -> Option<VehicleTree>;
    /// The active mover (`[0xca1238]`), 0 for none.
    fn mover(&self) -> u64;
    /// The vehicle the player is a passenger of, its transport (`0x60ac87`).
    fn player_vehicle(&self) -> Option<u64>;
    /// The player's seat flags while `0x5fb560` reads them: the player seated, and its transport
    /// or itself the mover.
    fn input_seat_flags(&self) -> Option<u32>;
    /// The aim verbs' unit (`0x5f9d20`): the mover, or the vehicle it sits in a control seat of.
    fn aim(&self) -> Option<AimUnit>;
    /// The mover's own aim, which `VehicleAimRequestAngle` asks (`0x5fb820`).
    fn mover_aim(&self) -> Option<AimUnit>;
    /// The launch power (`[0xc24958]`), which only `VehicleAimSetNormPower` writes.
    fn aim_power(&self) -> f32;
    /// A seat indicator's `VehicleUIIndicator.dbc` row.
    fn indicator(&self, id: u32) -> Option<VehicleIndicatorView>;
    /// A `PowerDisplay.dbc` row.
    fn power_display(&self, id: u32) -> Option<PowerDisplayView>;
}

/// A fixture's vehicle facts, which the VM's own tests set where no view is lent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VehicleView {
    /// Every unit with vehicle facts, by guid; a guid missing here rides nothing.
    pub units: HashMap<u64, VehicleUnitView>,
    /// Each held unit's root vehicle.
    pub roots: HashMap<u64, u64>,
    /// Each root with a vehicle record, and its seats.
    pub trees: HashMap<u64, VehicleTree>,
    pub mover: u64,
    pub player_vehicle: Option<u64>,
    pub input_seat_flags: Option<u32>,
    pub aim: Option<AimUnit>,
    pub mover_aim: Option<AimUnit>,
    pub aim_power: f32,
    pub indicators: Arc<HashMap<u32, VehicleIndicatorView>>,
    pub power_displays: Arc<HashMap<u32, PowerDisplayView>>,
}

impl VehicleRead for VehicleView {
    fn unit(&self, guid: u64) -> Option<VehicleUnitView> {
        self.units.get(&guid).copied()
    }

    fn root(&self, guid: u64) -> Option<u64> {
        self.roots.get(&guid).copied()
    }

    fn tree(&self, root: u64) -> Option<VehicleTree> {
        self.trees.get(&root).cloned()
    }

    fn mover(&self) -> u64 {
        self.mover
    }

    fn player_vehicle(&self) -> Option<u64> {
        self.player_vehicle
    }

    fn input_seat_flags(&self) -> Option<u32> {
        self.input_seat_flags
    }

    fn aim(&self) -> Option<AimUnit> {
        self.aim
    }

    fn mover_aim(&self) -> Option<AimUnit> {
        self.mover_aim
    }

    fn aim_power(&self) -> f32 {
        self.aim_power
    }

    fn indicator(&self, id: u32) -> Option<VehicleIndicatorView> {
        self.indicators.get(&id).cloned()
    }

    fn power_display(&self, id: u32) -> Option<PowerDisplayView> {
        self.power_displays.get(&id).cloned()
    }
}

#[cfg(any(test, feature = "fixtures"))]
impl super::UiScript {
    /// A fixture's `PowerDisplay.dbc` rows by id.
    pub fn set_power_displays(&mut self, rows: Arc<HashMap<u32, PowerDisplayView>>) {
        self.model_mut().vehicles.power_displays = rows;
    }

    /// A fixture's vehicle facts; its rows and indicators stay.
    pub fn set_vehicles(&mut self, view: VehicleView) {
        let mut model = self.model_mut();
        let (indicators, power_displays) = (
            model.vehicles.indicators.clone(),
            model.vehicles.power_displays.clone(),
        );
        model.vehicles = VehicleView {
            indicators,
            power_displays,
            ..view
        };
    }

    /// A fixture's vehicle facts, as set.
    pub fn fixture_vehicles(&self) -> VehicleView {
        self.model_ref().vehicles.clone()
    }
}

/// `f` over the vehicle state at the call: the lent view's, else a fixture's.
pub(super) fn read<R>(model: &super::Model, f: impl FnOnce(&dyn VehicleRead) -> R) -> R {
    let mut f = Some(f);
    if let Some(Some(r)) =
        super::read_live(|l| l.vehicles().map(|v| (f.take().expect("run once"))(v)))
    {
        return r;
    }
    fixture(model, f.take().expect("not run"))
}

#[cfg(any(test, feature = "fixtures"))]
fn fixture<R>(model: &super::Model, f: impl FnOnce(&dyn VehicleRead) -> R) -> R {
    f(&model.vehicles)
}

#[cfg(not(any(test, feature = "fixtures")))]
fn fixture<R>(_: &super::Model, f: impl FnOnce(&dyn VehicleRead) -> R) -> R {
    f(&VehicleView::default())
}

/// `f` over the vehicle state at the call, for a verb.
pub(super) fn read_in<R>(lua: &Lua, f: impl FnOnce(&dyn VehicleRead) -> R) -> R {
    let model = lua
        .app_data_ref::<super::ModelCell>()
        .expect("model app_data");
    read(&model, f)
}

/// Make the request a verb asks, inside its call.
pub(super) fn request(lua: &Lua, request: VehicleRequest) {
    super::calls::make(lua, super::ScriptCall::Vehicle(request));
}

/// The unit `token` names and its facts: whether the object manager holds it, its party status
/// bit `0x200`, and its entry.
fn lookup(lua: &Lua, token: Option<&str>) -> Option<(bool, bool, VehicleUnitView)> {
    let model = lua
        .app_data_ref::<super::ModelCell>()
        .expect("model app_data");
    let u = model.unit(token?)?;
    let held = read(&model, |v| v.unit(u.guid));
    let facts = held.unwrap_or_default();
    let seated = held.is_some_and(|f| f.state != 0);
    Some((u.has_object || seated, u.in_vehicle, facts))
}

/// The seat `0x613600` finds for the first argument, through `lua_tolstring` and the
/// non-raising resolver, so any argument answers.
fn seat_of(lua: &Lua, token: &Value) -> Option<VehicleSeatView> {
    lookup(lua, optional_string(lua, token).as_deref()).and_then(|(_, _, f)| f.seat)
}

/// A seat-flag verb: a Lua boolean, false with no seat.
fn seat_flag(lua: &Lua, name: &str, test: fn(&VehicleSeatView) -> bool) -> mlua::Result<()> {
    lua.globals().set(
        name,
        lua.create_function(move |lua, token: Value| {
            Ok(seat_of(lua, &token).is_some_and(|s| test(&s)))
        })?,
    )
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    // `UnitInVehicle` and `UnitUsingVehicle`: a string argument or the usage error, then 1 or nil,
    // a held unit's passenger state (seated, and any but none), else the party record's status
    // bit `0x200` (`0x61347b`).
    for (name, usage, held) in [
        (
            "UnitInVehicle",
            r#"Usage: UnitInVehicle("unit")"#,
            (|state| state == 3) as fn(u8) -> bool,
        ),
        (
            "UnitUsingVehicle",
            r#"Usage: UnitUsingVehicle("unit")"#,
            |state| state != 0,
        ),
    ] {
        g.set(
            name,
            lua.create_function(move |lua, token: Value| {
                let token = string_arg(lua, token, usage)?;
                Ok(flag(lookup(lua, Some(&token)).is_some_and(
                    |(has_object, party_bit, f)| {
                        if has_object {
                            held(f.state)
                        } else {
                            party_bit
                        }
                    },
                )))
            })?,
        )?;
    }
    // `UnitControllingVehicle`: a Lua boolean, a held unit seated on its own charm; the
    // non-raising token path, and no party leg.
    g.set(
        "UnitControllingVehicle",
        lua.create_function(|lua, token: Value| {
            let token = optional_string(lua, &token);
            Ok(lookup(lua, token.as_deref())
                .is_some_and(|(has_object, _, f)| has_object && f.controlling))
        })?,
    )?;
    seats::install(lua)?;
    aim::install(lua)?;
    seat_flag(lua, "UnitInVehicleControlSeat", |s| s.flags & 0x800 != 0)?;
    seat_flag(lua, "UnitHasVehicleUI", |s| s.flags & 0x2000_0000 != 0)?;
    seat_flag(lua, "UnitTargetsVehicleInRaidUI", |s| s.flags_b & 0x8 != 0)?;
    // `UnitVehicleSkin`: nothing with no seat, else the skin's word (`0xad8660`), `""` past it.
    g.set(
        "UnitVehicleSkin",
        lua.create_function(|lua, token: Value| {
            let Some(seat) = seat_of(lua, &token) else {
                return Ok(mlua::MultiValue::new());
            };
            let word = match seat.skin {
                0 => "Natural",
                1 => "Mechanical",
                _ => "",
            };
            Ok(mlua::MultiValue::from_iter([Value::String(
                lua.create_string(word)?,
            )]))
        })?,
    )?;
    Ok(())
}

/// The macro conditions `vehicleui` (`0x5ef430`) and `unithasvehicleui` (`0x5ef470`): the seat
/// flag `0x20000000` of the unit's seat, as `UnitHasVehicleUI`.
pub(super) fn has_vehicle_ui(model: &super::Model, token: &str) -> bool {
    let Some(guid) = model.unit(token).map(|u| u.guid) else {
        return false;
    };
    read(model, |v| v.unit(guid))
        .and_then(|f| f.seat)
        .is_some_and(|s| s.flags & 0x2000_0000 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::{UiScript, UnitState};

    const ME: u64 = 0x10;
    const P1: u64 = 0x21;

    fn script() -> UiScript {
        let mut s = UiScript::new().unwrap();
        s.set_unit(
            "player",
            Some(UnitState {
                exists: true,
                has_object: true,
                guid: ME,
                ..Default::default()
            }),
        );
        // An unheld party member on a seat, status bit `0x200` set.
        s.set_unit(
            "party1",
            Some(UnitState {
                exists: true,
                guid: P1,
                in_vehicle: true,
                ..Default::default()
            }),
        );
        s.set_vehicles(VehicleView {
            units: HashMap::from([
                (
                    ME,
                    VehicleUnitView {
                        state: 3,
                        seat: Some(VehicleSeatView {
                            flags: 0x2000_0800,
                            flags_b: 0x8,
                            skin: 1,
                        }),
                        controlling: true,
                        ..Default::default()
                    },
                ),
                (
                    P1,
                    VehicleUnitView {
                        state: 0,
                        seat: Some(VehicleSeatView {
                            skin: 7,
                            ..Default::default()
                        }),
                        controlling: false,
                        ..Default::default()
                    },
                ),
            ]),
            ..Default::default()
        });
        s
    }

    fn eval(s: &UiScript, code: &str) -> String {
        s.eval::<String>(&format!("return tostring({code})"))
            .unwrap()
    }

    #[test]
    fn unit_power_type_shows_a_vehicles_display_only_over_its_live_power() {
        let mut s = UiScript::new().unwrap();
        s.set_unit(
            "target",
            Some(UnitState {
                exists: true,
                guid: 7,
                power_type: 3,
                ..Default::default()
            }),
        );
        s.set_power_displays(std::sync::Arc::new(HashMap::from([
            (
                41,
                PowerDisplayView {
                    actual_type: 3,
                    tag: "POWER_TYPE_PYRITE".into(),
                    rgb: [0, 255, 51],
                },
            ),
            (
                1,
                PowerDisplayView {
                    actual_type: 0,
                    tag: "AMMOSLOT".into(),
                    rgb: [1, 2, 3],
                },
            ),
        ])));
        s.set_vehicles(VehicleView {
            units: HashMap::from([(
                7,
                VehicleUnitView {
                    power_displays: [41, 1, 0],
                    ..Default::default()
                },
            )]),
            ..Default::default()
        });
        let row = |code: &str| {
            s.eval::<String>(&format!(
                "local t = {{UnitPowerType({code})}}
                 for i = 1, #t do
                     t[i] = i > 2 and string.format('%.3f', t[i]) or tostring(t[i])
                 end
                 return table.concat(t, ',')"
            ))
            .unwrap()
        };
        assert_eq!(row("'target'"), "3,POWER_TYPE_PYRITE,0.000,1.000,0.200");
        assert_eq!(row("'target', 1"), "3,POWER_TYPE_PYRITE,0.000,1.000,0.200");
        assert_eq!(row("'target', 2"), "0,", "a row over another power");
        assert_eq!(row("'target', 3"), "0,", "no row");
        assert_eq!(row("'target', 4"), "0,", "past the three slots");
        assert_eq!(row("'nobody'"), "0,");
    }

    #[test]
    fn unit_power_type_without_a_display_answers_the_power_and_its_token() {
        let mut s = UiScript::new().unwrap();
        s.set_unit(
            "target",
            Some(UnitState {
                exists: true,
                guid: 7,
                power_type: 1,
                ..Default::default()
            }),
        );
        let n: i64 = s.eval("return (UnitPowerType('target'))").unwrap();
        let t: String = s
            .eval("return (select(2, UnitPowerType('target')))")
            .unwrap();
        assert_eq!((n, t.as_str()), (1, "RAGE"));
    }

    #[test]
    fn a_seated_player_answers_from_its_seat() {
        let s = script();
        for (code, want) in [
            ("UnitInVehicle('player')", "1"),
            ("UnitUsingVehicle('player')", "1"),
            ("UnitControllingVehicle('player')", "true"),
            ("UnitInVehicleControlSeat('player')", "true"),
            ("UnitHasVehicleUI('player')", "true"),
            ("UnitTargetsVehicleInRaidUI('player')", "true"),
            ("UnitVehicleSkin('player')", "Mechanical"),
        ] {
            assert_eq!(eval(&s, code), want, "{code}");
        }
    }

    /// An unheld member reads the party record: the status bit and the seat id's seat, and is
    /// never controlling.
    #[test]
    fn an_unheld_member_answers_from_the_party_record() {
        let s = script();
        assert_eq!(eval(&s, "UnitInVehicle('party1')"), "1");
        assert_eq!(eval(&s, "UnitControllingVehicle('party1')"), "false");
        assert_eq!(eval(&s, "UnitHasVehicleUI('party1')"), "false");
        assert_eq!(eval(&s, "UnitVehicleSkin('party1')"), "");
    }

    /// `[vehicleui]` reads the player's seat, `[unithasvehicleui]` the group's unit's.
    #[test]
    fn the_macro_conditions_read_the_seat_flag() {
        let s = script();
        for (code, want) in [
            ("SecureCmdOptionParse('[vehicleui] a; b')", "a"),
            ("SecureCmdOptionParse('[@party1,vehicleui] a; b')", "a"),
            (
                "SecureCmdOptionParse('[@party1,unithasvehicleui] a; b')",
                "b",
            ),
            (
                "SecureCmdOptionParse('[@player,unithasvehicleui] a; b')",
                "a",
            ),
        ] {
            assert_eq!(eval(&s, code), want, "{code}");
        }
    }

    #[test]
    fn nobody_rides_nothing_and_the_usage_raises() {
        let s = script();
        assert_eq!(eval(&s, "UnitInVehicle('target')"), "nil");
        assert_eq!(eval(&s, "UnitHasVehicleUI(nil)"), "false");
        assert_eq!(
            s.eval::<i64>("return select('#', UnitVehicleSkin('target'))")
                .unwrap(),
            0
        );
        assert!(s
            .run("UnitInVehicle()")
            .unwrap_err()
            .to_string()
            .contains(r#"Usage: UnitInVehicle("unit")"#));
    }
}
