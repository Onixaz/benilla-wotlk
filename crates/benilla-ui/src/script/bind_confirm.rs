//! The soulbind confirmations other than loot's: `EQUIP_BIND`, `AUTOEQUIP_BIND` and `USE_BIND`.
//! They are client-local: the client reads the cached template's bonding and defers its own send,
//! and an accept re-issues that action with a suppress flag; there is no confirm packet. The app
//! owns the pending records, and each answer runs inside the call that gave it.

use crate::script::binding_abi::NumArg;
use mlua::Lua;

/// One answer to a pending-equip question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingEquipAnswer {
    /// The event's `arg1`, not a slot: a 0-based index into the reference's pending-equip array
    /// (stride `0x20`), kept untranslated because Lua only hands it back.
    pub index: u32,
    /// Accept re-issues the action; cancel sends nothing and only releases the item locks.
    pub accept: bool,
}

impl super::UiScript {
    /// The client's item-usable predicate, which the app's equip deferral asks: an item the player
    /// cannot equip is never asked about. Entry `0` and an unanswered template read usable.
    pub fn item_usable(&self, item_id: u32) -> bool {
        super::item_stats::item_usable_by_id(&self.model_ref(), item_id)
    }

    /// The item use's refusal (`0x6dc3f0` at `0x708eb9`): the message key to show, with nothing
    /// sent. Entry `0` and an unanswered template are refused nothing.
    pub fn item_use_refusal(&self, item_id: u32) -> Option<&'static str> {
        super::item_stats::item_use_refusal_by_id(&self.model_ref(), item_id)
    }

    /// The player's value in a skill as the item-use checks read it (`0x51a250`), 0 for a skill
    /// not held; `None` until the requirement state is pushed.
    pub fn skill_value(&self, skill: u32) -> Option<u32> {
        use crate::script::ReqFields;
        let req = crate::script::item_stats::player_req();
        (req.level() != 0).then(|| req.skill(skill).unwrap_or(0))
    }
}

/// A pending equip's answer, run inside the call that gave it.
fn answer(lua: &Lua, index: u32, accept: bool) {
    super::calls::make(
        lua,
        super::ScriptCall::Bag(super::BagRequest::EquipAnswer(PendingEquipAnswer {
            index,
            accept,
        })),
    );
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // The `OnAccept` of `EQUIP_BIND` and `AUTOEQUIP_BIND` (`StaticPopup.lua:612-647`).
    g.set(
        "EquipPendingItem",
        lua.create_function(|lua, index: NumArg| {
            // `is-number` or the usage error, the inline cast's low dword as it is (`0x51a5a1`).
            let index =
                crate::script::binding_abi::chop_arg(lua, index, "Usage: EquipPendingItem(index)")?
                    as u32;
            // The accept re-runs the equip inside the call (`0x51a530` -> `0x6e01a0`); an index
            // with no record does nothing, as the reference bounds-checks it.
            answer(lua, index, true);
            Ok(())
        })?,
    )?;

    // Their `OnCancel` and also their `OnHide`: a second bind question hides the standing dialog
    // (`exclusive = 1`), and that cancel releases the superseded item's locks.
    g.set(
        "CancelPendingEquip",
        lua.create_function(|lua, index: NumArg| {
            // `is-number` or the usage error, the inline cast's low dword as it is (`0x51a631`).
            let index = crate::script::binding_abi::chop_arg(
                lua,
                index,
                "Usage: CancelPendingEquip(index)",
            )? as u32;
            // The cancel unlocks the record's items inside the call (`0x51a5c0` -> `0x6e0273`, `0x6e02cd`).
            answer(lua, index, false);
            Ok(())
        })?,
    )?;

    // `USE_BIND`'s `OnAccept`, with no argument and no cancel: the use arm's pending state is two
    // globals, and declining drops it.
    g.set(
        "ConfirmBindOnUse",
        lua.create_function(|lua, ()| {
            // The use is re-issued inside the call (`0x510db0` -> `0x7093f0`).
            super::calls::make(
                lua,
                super::ScriptCall::Bag(super::BagRequest::ConfirmBindOnUse),
            );
            Ok(())
        })?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::script::{BagRequest, PendingEquipAnswer, UiScript};

    /// Order matters: a supersede is a cancel of one record arriving between two others. With no
    /// host lent a fixture records each answer, in call order.
    #[test]
    fn the_equip_answers_wait_in_call_order_with_their_verdicts() {
        let mut s = UiScript::new().unwrap();
        s.run("EquipPendingItem(0) CancelPendingEquip(1) EquipPendingItem(2) ConfirmBindOnUse()")
            .unwrap();
        let answer = |index, accept| BagRequest::EquipAnswer(PendingEquipAnswer { index, accept });
        assert_eq!(
            s.take_bag_requests(),
            vec![
                answer(0, true),
                answer(1, false),
                answer(2, true),
                BagRequest::ConfirmBindOnUse,
            ]
        );
        assert!(s.take_bag_requests().is_empty(), "taken");
    }

    /// With a host lent each answer applies inside its call, before the next line runs.
    #[test]
    fn each_answer_applies_inside_its_call() {
        let mut s = UiScript::new().unwrap();
        crate::script::tick::fired::take();
        crate::script::calls::in_call::run(&mut s, None, "EquipPendingItem(3) ConfirmBindOnUse()");
        let applied: Vec<String> = crate::script::tick::fired::names()
            .into_iter()
            .filter(|n| n.starts_with("APPLIED"))
            .collect();
        assert_eq!(applied.len(), 2, "{applied:?}");
        assert!(s.take_bag_requests().is_empty(), "nothing waits");
    }
}
