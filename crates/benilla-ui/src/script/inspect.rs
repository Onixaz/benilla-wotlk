//! The inspect bindings. `NotifyInspect` sends `CMSG_INSPECT` and sets the inspect target inside
//! its call (`0x522870`), `ClearInspectPlayer` clears it (`0x5e7890`), and the unit-keyed
//! `GetInventoryItem*` verbs read the inspected unit at the call when it is the target
//! (`0x5e7a00`). `CanInspect`, `CheckInteractDistance` and `UnitInRange` resolve their token and
//! measure the unit at the call through the lent view (`0x51b240`, `0x612f10`).

use std::cmp::Ordering;
use std::collections::HashMap;

use mlua::{Lua, Value};

/// `CheckInteractDistance`'s squared thresholds for types 1..=4, built from `[0xac8a6c]`,
/// `[0xac8a68]`, `[0xac8a64]` and `[0xac8a70]` on its first call (`0x51b279`-`0x51b2aa`):
/// `{30², 11.1111², 10², 30²}`.
pub const INTERACT_DIST_SQ: [f64; 4] = [900.0, 123.45678, 100.0, 900.0];

/// The inspect gate's threshold squared, `[0xac8a6c]` (`0x520410`): 30 yards.
pub const CAN_INSPECT_DIST_SQ: f64 = 900.0;

/// One unit at the call, as the range verbs read it. It exists only for a live unit object: the
/// reference maps the token to a GUID and answers nil when the object manager has no such unit, as
/// for a party member out of the area, whose GUID comes from the roster.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitReach {
    /// Squared distance from the player.
    pub dist_sq: f64,
    /// Squared distance from the active mover, a ridden vehicle while seated, which `UnitInRange`
    /// measures from (`0x612f99`).
    pub mover_dist_sq: f64,
    /// A player, and not attackable: the inspect gate's legs besides distance (`0x520410`). Only
    /// the inspect verbs read it: `CheckInteractDistance` is a pure distance test, so a creature or
    /// an enemy player still answers it.
    pub inspectable: bool,
}

/// A test's inspected unit, read where no view is lent: the token it answers for, its guid, its
/// slots by inventory id and its worn gems by colour.
#[derive(Clone, Debug, PartialEq)]
pub struct InspectView {
    pub unit: String,
    pub guid: u64,
    pub slots: super::char_stats::InventorySlots,
    pub gem_counts: [i32; 4],
}

impl super::UiScript {
    /// A test's inspected unit, read where no view is lent.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_inspect(&mut self, view: Option<InspectView>) {
        self.model_mut().fixture_inspect = view;
    }

    /// A test's reach per guid, read where no view holds units; a guid absent from it answers as
    /// no unit.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_unit_reach(&mut self, reach: HashMap<u64, UnitReach>) {
        set_field!(self, unit_reach, reach);
    }
}

/// The guid `token` names and its reach; the guid alone when no live unit is held for it.
fn resolve(lua: &Lua, token: &str) -> (Option<u64>, Option<UnitReach>) {
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    let guid = model.resolve_token(token).ok().flatten();
    (guid, guid.and_then(|g| unit_reach(&model, g)))
}

/// The reach of `guid` at the call through the lent view, else a test's.
fn unit_reach(model: &super::Model, guid: u64) -> Option<UnitReach> {
    match super::read_live(|l| l.unit_reach(guid)).flatten() {
        Some(reach) => reach,
        #[cfg(any(test, feature = "fixtures"))]
        None => model.unit_reach.get(&guid).copied(),
        #[cfg(not(any(test, feature = "fixtures")))]
        None => {
            let _ = model;
            None
        }
    }
}

/// The reach of the unit `token` names, through the resolver.
fn reach(lua: &Lua, token: &Option<String>) -> Option<UnitReach> {
    resolve(lua, token.as_deref()?).1
}

/// The inspect gate's distance leg (`0x520410`): in range unless `900.0 < d²`; `test ah,0x41`
/// counts an unordered compare as in range, so a NaN distance passes.
fn in_inspect_range(r: &UnitReach) -> bool {
    matches!(
        r.dist_sq.partial_cmp(&CAN_INSPECT_DIST_SQ),
        Some(Ordering::Less | Ordering::Equal) | None
    )
}

/// The inspect gate (`0x520410`): a player, not attackable, in range.
fn inspectable(r: &UnitReach) -> bool {
    r.inspectable && in_inspect_range(r)
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // CanInspect(unit [, showError]) (`0x522710`): 1 or nil from the inspect gate (`0x522834`).
    // With `showError` true, a refusal shows its line inside the call (`0x52282b`): no unit,
    // `ERR_GENERIC_NO_TARGET` for an empty or `"target"` token, else `ERR_UNIT_NOT_FOUND`; no
    // player or an attackable unit, `ERR_INVALID_INSPECT_TARGET`; out of range,
    // `ERR_OUT_OF_RANGE`. The stock `InspectFrame_Show` passes it (`Blizzard_InspectUI.lua:8`).
    g.set(
        "CanInspect",
        lua.create_function(|lua, (unit, show_error): (Value, Value)| {
            let Some(unit) = super::binding_abi::optional_string(lua, &unit) else {
                return Err(mlua::Error::runtime(
                    "Usage: CanInspect(unit [, showError])",
                ));
            };
            let show_error = super::binding_abi::bool_or_default(Some(&show_error), false);
            let refusal = match resolve(lua, &unit).1 {
                None if unit.is_empty() || unit.eq_ignore_ascii_case("target") => {
                    Some("ERR_GENERIC_NO_TARGET")
                }
                None => Some("ERR_UNIT_NOT_FOUND"),
                Some(r) if !r.inspectable => Some("ERR_INVALID_INSPECT_TARGET"),
                Some(r) if !in_inspect_range(&r) => Some("ERR_OUT_OF_RANGE"),
                Some(_) => None,
            };
            if let (Some(key), true) = (refusal, show_error) {
                super::ui_errors::show_now(lua, key);
            }
            Ok(super::binding_abi::flag(refusal.is_none()))
        })?,
    )?;

    // CheckInteractDistance(unit, type) → 1/nil: in range only when `d² < table[type-1]`, strictly,
    // unlike `CanInspect` (`test ah,0x5; jp`). A token with no unit answers nil, as does a `type`
    // outside 1..=4 once truncated toward zero, the compare being unsigned; a missing or non-number
    // `type` raises. The reference also raises for a missing unit or an unknown token, where this
    // answers nil.
    g.set(
        "CheckInteractDistance",
        lua.create_function(|lua, (unit, kind): (Option<String>, Option<f64>)| {
            let Some(kind) = kind else {
                return Err(mlua::Error::RuntimeError(
                    "Usage: CheckInteractDistance(\"unit\", distIndex)".into(),
                ));
            };
            let thr = usize::try_from(kind.trunc() as i64)
                .ok()
                .and_then(|k| k.checked_sub(1))
                .and_then(|i| INTERACT_DIST_SQ.get(i).copied());
            let ok = match (reach(lua, &unit), thr) {
                (Some(r), Some(thr)) => r.dist_sq < thr,
                _ => false,
            };
            Ok(if ok { Value::Integer(1) } else { Value::Nil })
        })?,
    )?;

    // UnitInRange(unit) (`0x612f10`): 1 within 40 yards for the player, their pet and the group
    // with its pets, else nil.
    g.set(
        "UnitInRange",
        lua.create_function(|lua, unit: Value| {
            let unit = super::binding_abi::string_arg(lua, unit, "Usage: UnitInRange(\"unit\")")?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let Some(guid) = model.resolve_token(&unit).ok().flatten() else {
                return Ok(Value::Nil);
            };
            let ours = model.tokens().is_member_or_pet(guid);
            let near = unit_reach(&model, guid).is_some_and(|r| r.mover_dist_sq <= 1600.0);
            Ok(super::binding_abi::flag(ours && near))
        })?,
    )?;

    // NotifyInspect(unit) (`0x522870`): a string or the usage error; the unit past the inspect
    // gate (`0x5228b3`) is sent for and set as the target inside the call (`0x5228c3`,
    // `0x52291a`), which on a move drops the honor latch, the pending ask, the teams and the talent
    // tabs (`0x5e76d9`-`0x5e76f2`). It sends again for the same unit.
    g.set(
        "NotifyInspect",
        lua.create_function(|lua, unit: Value| {
            let Some(unit) = super::binding_abi::optional_string(lua, &unit) else {
                return Err(mlua::Error::runtime("Usage: NotifyInspect(unit)"));
            };
            let guid = match resolve(lua, &unit) {
                (Some(guid), Some(r)) if inspectable(&r) => guid,
                _ => return Ok(()),
            };
            super::live::write_live(|l| l.notify_inspect(guid));
            Ok(())
        })?,
    )?;

    // ClearInspectPlayer() (`0x5e7890`): with a target held, the target, the honor latch and
    // pending ask, the teams and the talent tabs clear inside the call; no send, no event.
    g.set(
        "ClearInspectPlayer",
        lua.create_function(|_, ()| {
            super::live::write_live(|l| l.clear_inspect_target());
            Ok(())
        })?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::script::{UiScript, UnitGuids};

    const ME: u64 = 0x10;
    const MOB: u64 = 0xF130_0000_0000_0001;
    const P1: u64 = 0x21;
    const P1_PET: u64 = 0xF140_0000_0000_0021;
    const OUT: u64 = 0x44;

    fn reach(dist_sq: f64, inspectable: bool) -> UnitReach {
        UnitReach {
            dist_sq,
            mover_dist_sq: dist_sq,
            inspectable,
        }
    }

    /// Us at the origin targeting a mob 20 yards off, which targets party1 5 yards off, who
    /// targets us; party1's pet targets nobody. `OUT` is a roster member with no object.
    fn seeded() -> UiScript {
        let mut s = UiScript::new().unwrap();
        s.set_unit_guids(&UnitGuids {
            player: ME,
            pet: P1_PET,
            target: MOB,
            mouseover: MOB,
            party: [P1, OUT, 0, 0],
            party_pets: [P1_PET, 0, 0, 0],
            raid: vec![ME, P1],
            held: HashMap::from([(ME, MOB), (MOB, P1), (P1, ME), (P1_PET, 0)]),
            ..Default::default()
        });
        s.set_unit_reach(HashMap::from([
            (ME, reach(0.0, true)),
            (MOB, reach(400.0, false)),
            (P1, reach(25.0, true)),
            (P1_PET, reach(2500.0, false)),
        ]));
        s
    }

    /// `NotifyInspect` sets the target inside the call for a unit past the inspect gate
    /// (`0x5228b3`); a refused unit, here an attackable mob, sets nothing (`0x5228bd`); a
    /// non-string raises (`0x52287d`).
    #[test]
    fn notify_inspect_sets_the_target_at_the_call() {
        let s = seeded();
        let mut live_v = crate::script::live::TestView::default();
        crate::script::live::lending(&mut live_v, || {
            let target = || crate::script::live::test_view(|v| v.inspect_target.get());
            s.run(r#"NotifyInspect("party1")"#).unwrap();
            assert_eq!(target(), P1);
            s.run(r#"NotifyInspect("target")"#).unwrap();
            assert_eq!(target(), P1, "the mob is refused");
            s.run(r#"ClearInspectPlayer()"#).unwrap();
            assert_eq!(target(), 0);
            assert!(s.run("NotifyInspect()").is_err());
        });
    }

    /// `CanInspect(unit, true)` shows its refusal inside the call (`0x52282b`): an empty or
    /// `"target"` token with no unit, a unit not found, an invalid target, out of range.
    #[test]
    fn can_inspect_shows_its_refusal_with_show_error() {
        let mut s = seeded();
        s.set_unit_reach(HashMap::from([
            (P1, reach(25.0, true)),
            (MOB, reach(400.0, false)),
            (P1_PET, reach(2500.0, true)),
        ]));
        assert!(answers(&s, r#"CanInspect("party1", true)"#));
        assert!(!answers(&s, r#"CanInspect("target", true)"#));
        assert!(!answers(&s, r#"CanInspect("partypet1", true)"#));
        assert!(!answers(&s, r#"CanInspect("party2", true)"#));
        assert!(
            !answers(&s, r#"CanInspect("party2")"#),
            "silent without the flag"
        );
        assert_eq!(
            s.take_shown(),
            [
                "ERR_INVALID_INSPECT_TARGET",
                "ERR_OUT_OF_RANGE",
                "ERR_UNIT_NOT_FOUND"
            ]
        );
        assert!(s.run("CanInspect()").is_err());
    }

    fn answers(s: &UiScript, expr: &str) -> bool {
        s.eval::<bool>(&format!("return {expr} ~= nil")).unwrap()
    }

    /// A token reads the reach of the unit it names, the `target` chain included: the verbs
    /// resolve through [`UnitGuids`], so a chain is asked for no entry of its own.
    #[test]
    fn a_target_chain_reads_the_reach_of_the_unit_it_names() {
        let s = seeded();
        // The base, then each hop: MOB is 20 yards off, outside the 10-yard row (type 3), inside
        // the 30-yard rows (types 1 and 4).
        assert!(!answers(&s, r#"CheckInteractDistance("target", 3)"#));
        assert!(answers(&s, r#"CheckInteractDistance("target", 1)"#));
        assert!(answers(&s, r#"CheckInteractDistance("target", 4)"#));
        assert!(!answers(&s, r#"CheckInteractDistance("playertarget", 3)"#));
        assert!(answers(&s, r#"CheckInteractDistance("playertarget", 4)"#));
        // party1 is 5 yards off, and so is whom the target targets.
        assert!(answers(&s, r#"CheckInteractDistance("targettarget", 1)"#));
        assert!(answers(&s, r#"CheckInteractDistance("party1", 1)"#));
        // party1 targets us: distance 0, where `party1` itself is 5 yards.
        assert!(answers(&s, r#"CheckInteractDistance("party1target", 1)"#));
        assert!(answers(&s, r#"CheckInteractDistance("raid2target", 1)"#));
        assert!(answers(
            &s,
            r#"CheckInteractDistance("targettargettarget", 1)"#
        ));
        // The mouseover is the mob, so its target is party1 again.
        assert!(answers(
            &s,
            r#"CheckInteractDistance("mouseovertarget", 1)"#
        ));
        // Four hops come back round to the mob.
        assert!(!answers(
            &s,
            r#"CheckInteractDistance("targettargettargettarget", 3)"#
        ));
        // The pet is 50 yards off, outside every row.
        assert!(!answers(&s, r#"CheckInteractDistance("partypet1", 4)"#));
    }

    /// The other range verb reads the same entry, and its player-only refusal rides in it.
    #[test]
    fn can_inspect_reads_the_chain_too() {
        let s = seeded();
        // party1 is a player in range, and the mob is a creature, which inspect refuses.
        assert!(answers(&s, r#"CanInspect("party1")"#));
        assert!(answers(&s, r#"CanInspect("targettarget")"#));
        assert!(answers(&s, r#"CanInspect("party1target")"#));
        assert!(!answers(&s, r#"CanInspect("target")"#));
        assert!(!answers(&s, r#"CanInspect("party1targettarget")"#));
    }

    /// A chain that ends at nobody, a unit with no object, text after the chain and a token the
    /// resolver does not read as a chain each answer nil, and the compares fold case.
    #[test]
    fn a_chain_that_names_nobody_answers_nil_and_case_folds() {
        let s = seeded();
        for token in [
            // The pet targets nobody, so a hop off it names nobody.
            "partypet1target",
            "pettarget",
            // A roster member with no object, and a hop off it.
            "party2",
            "party2target",
            "party3target",
            "party1foo",
            "party1targetfoo",
            // `npc` is an exact compare with no chain.
            "npctarget",
            "bogus",
            "",
        ] {
            let call = format!(r#"CheckInteractDistance("{token}", 4)"#);
            assert!(!answers(&s, &call), "{call}");
            let call = format!(r#"CanInspect("{token}")"#);
            assert!(!answers(&s, &call), "{call}");
        }
        assert!(answers(&s, r#"CheckInteractDistance("PARTY1TARGET", 1)"#));
        assert!(answers(&s, r#"CanInspect("Party1Target")"#));
    }
}
