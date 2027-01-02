//! The money cursor, payload mode 2: coins taken off a money frame; the purse is never debited.
//! The setter's clear signals `CURSOR_UPDATE` before the coins land (`0x5208a1`), and the coins signal their frame (`0x5208da`).

use mlua::{Lua, Value};

use super::{CursorMoney, CursorPayload};
use crate::script::binding_abi::{chop_arg, flag, ftol_arg};
use crate::script::Model;

/// The coin icon for an amount of copper: `GetCoinIcon`'s table, thresholds signed. The loot
/// window's coin slot and the money cursor use it too.
pub fn coin_icon(copper: i64) -> &'static str {
    if copper < 10 {
        "Interface\\Icons\\INV_Misc_Coin_05"
    } else if copper < 100 {
        "Interface\\Icons\\INV_Misc_Coin_06"
    } else if copper < 1_000 {
        "Interface\\Icons\\INV_Misc_Coin_03"
    } else if copper < 10_000 {
        "Interface\\Icons\\INV_Misc_Coin_04"
    } else if copper < 100_000 {
        "Interface\\Icons\\INV_Misc_Coin_01"
    } else {
        "Interface\\Icons\\INV_Misc_Coin_02"
    }
}

/// The cursor money `GetCursorMoney` reads, shared by modes 2 and 12 (`0x5208f0`).
pub(crate) fn cursor_money(model: &Model) -> u32 {
    match &model.cursor {
        Some(CursorPayload::Money(m) | CursorPayload::GuildBankMoney(m)) => m.copper,
        _ => 0,
    }
}

/// Put coins on the cursor through the money setter (`0x520880`): the clear's `CURSOR_UPDATE`, after its own `PLAYER_MONEY` if coins were already held, then the payload and `PLAYER_MONEY`.
fn install_money(model: &mut crate::script::ModelGuard<'_>, copper: u32) {
    super::set_cursor(model, CursorPayload::Money(CursorMoney { copper }));
}

/// `PickupPlayerMoney` after the argument gate; each refusal is silent.
pub(crate) fn pickup_player_money(model: &mut crate::script::ModelGuard<'_>, copper: u32) -> bool {
    if copper == 0
        || !crate::script::live::has_control()
        || u64::from(copper) > crate::script::live::money(model)
    {
        return false;
    }
    install_money(model, copper);
    true
}

/// `DropCursorMoney`: `PLAYER_MONEY`, then the clear's `CURSOR_UPDATE`, and no packet.
pub(crate) fn drop_cursor_money(model: &mut crate::script::ModelGuard<'_>) -> bool {
    if !matches!(model.cursor, Some(CursorPayload::Money(_))) || !crate::script::live::has_control()
    {
        return false;
    }
    super::clear_cursor(model);
    true
}

/// `AddTradeMoney`'s add (`0x704220`), also run first by `ClickTradeButton`, `ClickTargetTradeButton` and the trade window's open: the offer (`0xca0b74`) becomes offer plus cursor and goes out if the purse covers it (`0x704293`), with or without a window.
pub(crate) fn add_trade_money(model: &mut crate::script::ModelGuard<'_>) -> bool {
    let copper = cursor_money(model);
    if copper == 0 {
        return false;
    }
    // The sum wraps as the reference's 32-bit add does (`0x70423c`).
    let total = model.trade_offer_gold.wrapping_add(copper);
    if u64::from(total) > crate::script::live::money(model) {
        return false;
    }
    model.trade_offer_gold = total;
    model.call(crate::script::ScriptCall::Trade(
        crate::script::TradeRequest::Gold(total),
    ));
    // `ClearCursor(1, 0)`: no PLAYER_MONEY, the clear's own CURSOR_UPDATE.
    super::clear_cursor_with(model, true, false);
    true
}

/// `PickupTradeMoney` after the argument gate (`0x586810`): signed gates against the offer (`0xca0b74`), with or without a window, then `CMSG_SET_TRADE_GOLD` with the trimmed offer (`0x704320`), then the coins onto the cursor (`0x58685f`).
pub(crate) fn pickup_trade_money(model: &mut crate::script::ModelGuard<'_>, amount: i32) -> bool {
    let offer = model.trade_offer_gold as i32;
    if amount <= 0 || amount > offer {
        return false;
    }
    let left = (offer - amount) as u32;
    model.trade_offer_gold = left;
    model.call(crate::script::ScriptCall::Trade(
        crate::script::TradeRequest::Gold(left),
    ));
    install_money(model, amount as u32);
    true
}

/// The coin text (`0x7e7d80`, [`crate::strings::coin_text`]) into a buffer of `size` bytes,
/// each template through the engine's string lookup.
pub(crate) fn currency_text(lua: &Lua, amount: i32, separator: &str, size: usize) -> String {
    crate::strings::coin_text(amount, separator, size, &|key| {
        crate::script::get_text::global_text(lua, key)
    })
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    g.set(
        "GetCursorMoney",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(i64::from(cursor_money(&model)))
        })?,
    )?;
    g.set(
        "CursorHasMoney",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(flag(matches!(model.cursor, Some(CursorPayload::Money(_)))))
        })?,
    )?;
    g.set(
        "PickupPlayerMoney",
        lua.create_function(|lua, amount: Value| {
            let n = chop_arg(lua, amount, "Usage: PickupPlayerMoney(amount)")? as u32;
            let mut model = crate::script::model_mut_of(lua);
            pickup_player_money(&mut model, n);
            Ok(())
        })?,
    )?;
    g.set(
        "DropCursorMoney",
        lua.create_function(|lua, ()| {
            let mut model = crate::script::model_mut_of(lua);
            drop_cursor_money(&mut model);
            Ok(())
        })?,
    )?;
    g.set(
        "AddTradeMoney",
        lua.create_function(|lua, ()| {
            let mut model = crate::script::model_mut_of(lua);
            add_trade_money(&mut model);
            Ok(())
        })?,
    )?;
    g.set(
        "PickupTradeMoney",
        lua.create_function(|lua, amount: Value| {
            let n = ftol_arg(lua, amount, "Usage: PickupTradeMoney(amount)")?;
            let mut model = crate::script::model_mut_of(lua);
            pickup_trade_money(&mut model, n);
            Ok(())
        })?,
    )?;
    // GetCoinText(amount [, separator]) (`0x510c60` → `0x7e7d80`): each denomination present
    // through `GOLD_AMOUNT`, `SILVER_AMOUNT` or `COPPER_AMOUNT`, gold first, joined by the
    // separator, `", "` when absent.
    g.set(
        "GetCoinText",
        lua.create_function(|lua, (amount, separator): (Value, Option<mlua::String>)| {
            let n = chop_arg(lua, amount, "Usage: GetCoinText(amount [,separator])")?;
            let separator = separator.map_or_else(|| ", ".to_string(), |s| s.to_string_lossy());
            // The binding's buffer is 1024 bytes (`0x510ca4`).
            Ok(currency_text(lua, n, &separator, 0x400))
        })?,
    )?;
    // GetCoinTextureString(amount [, fontHeight]) (`0x510d00` → `0x7e7e10`): the coin texture
    // text ([`crate::strings::coin_texture_text`]), each template through the engine's string
    // lookup. The height is 14 unless the second argument is a number, truncated. The usage
    // names `GetCoinText`, as the reference's does.
    g.set(
        "GetCoinTextureString",
        lua.create_function(|lua, args: mlua::MultiValue| {
            let mut args = args.into_iter();
            let amount = args.next().unwrap_or(Value::Nil);
            let n = chop_arg(lua, amount, "Usage: GetCoinText(amount, fontHeight)")?;
            let height = match args.next() {
                // `_ftol2` (`0x510d4a`), where the amount is cast inline (`0x510d69`).
                Some(v) => lua
                    .coerce_number(v)?
                    .map_or(14, crate::script::binding_abi::ftol),
                None => 14,
            };
            // The binding's buffer is 1024 bytes (`0x510d5a`).
            Ok(crate::strings::coin_texture_text(
                n,
                height,
                0x400,
                &|key| crate::script::get_text::global_text(lua, key),
            ))
        })?,
    )?;
    g.set(
        "GetCoinIcon",
        lua.create_function(|lua, amount: Value| {
            let n = chop_arg(lua, amount, "Usage: GetCoinIcon(amount)")?;
            Ok(coin_icon(i64::from(n)))
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::coin_icon;

    #[test]
    fn coin_text_names_each_denomination_present() {
        let s = crate::script::UiScript::new().unwrap();
        s.run(r#"GOLD_AMOUNT = "%d Gold" SILVER_AMOUNT = "%d Silver" COPPER_AMOUNT = "%d Copper""#)
            .unwrap();
        assert_eq!(
            s.eval::<String>("return GetCoinText(1020304)").unwrap(),
            "102 Gold, 3 Silver, 4 Copper"
        );
        assert_eq!(
            s.eval::<String>("return GetCoinText(50000, ' ')").unwrap(),
            "5 Gold"
        );
        assert_eq!(s.eval::<String>("return GetCoinText(0)").unwrap(), "");
        assert!(s.eval::<String>("return GetCoinText('x')").is_err());
    }

    /// `0x7e7dcb`: each template is the engine's string lookup (`0x819d40`, -1, 0): the plural
    /// twin first, a number as its text; and the separator goes in only after a text
    /// (`0x7e7dac`).
    #[test]
    fn coin_text_reads_its_templates_through_the_string_lookup() {
        let s = crate::script::UiScript::new().unwrap();
        s.run(
            r#"GOLD_AMOUNT = "%d Gold" GOLD_AMOUNT_P1 = "%d Golds"
               SILVER_AMOUNT = 7 COPPER_AMOUNT = "%d Copper""#,
        )
        .unwrap();
        assert_eq!(
            s.eval::<String>("return GetCoinText(20304)").unwrap(),
            "2 Golds, 7, 4 Copper"
        );
        s.run(r#"GOLD_AMOUNT_P1 = "" "#).unwrap();
        assert_eq!(
            s.eval::<String>("return GetCoinText(20304)").unwrap(),
            "7, 4 Copper"
        );
    }

    /// `0x7e7e31`, `0x7e7e9a`: `GetCoinTextureString` reads each template through the engine's
    /// string lookup (`0x819d40`, -1, 0): the plural twin first (enUS `_P1`), a number as its
    /// text; and keeps to its 1024-byte buffer (`0x510d5a`).
    #[test]
    fn coin_texture_string_reads_its_templates_through_the_string_lookup() {
        let s = crate::script::UiScript::new().unwrap();
        s.run(
            r#"GOLD_AMOUNT_TEXTURE = "%dG" GOLD_AMOUNT_TEXTURE_P1 = "%dG+"
               SILVER_AMOUNT_TEXTURE = 7 COPPER_AMOUNT_TEXTURE = "%dC:%d:%d""#,
        )
        .unwrap();
        assert_eq!(
            s.eval::<String>("return GetCoinTextureString(20304, 12)")
                .unwrap(),
            "2G+ 7 4C:12:12"
        );
        s.run(r#"COPPER_AMOUNT_TEXTURE_P1 = "" "#).unwrap();
        assert_eq!(
            s.eval::<String>("return GetCoinTextureString(0)").unwrap(),
            ""
        );
        s.run(r#"GOLD_AMOUNT_TEXTURE_P1 = string.rep("x", 2000) .. "%d""#)
            .unwrap();
        assert_eq!(
            s.eval::<String>("return GetCoinTextureString(10000)")
                .unwrap(),
            "x".repeat(1023)
        );
        s.run(r#"SILVER_AMOUNT_TEXTURE = GOLD_AMOUNT_TEXTURE_P1"#)
            .unwrap();
        assert_eq!(
            s.eval::<String>("return GetCoinTextureString(10100)")
                .unwrap(),
            "x".repeat(1023)
        );
    }
    use crate::script::cursor::CursorPayload;
    use crate::script::UiScript;

    /// The money and cursor events heard since the last read.
    fn events(s: &mut UiScript) -> Vec<String> {
        s.run(
            r#"EV = EV or {} if not F then F = CreateFrame("Frame") F:RegisterEvent("PLAYER_MONEY")
               F:RegisterEvent("CURSOR_UPDATE") F:SetScript("OnEvent", function() table.insert(EV, event) end) end"#,
        )
        .unwrap();
        s.eval::<Vec<String>>("local heard = EV EV = {} return heard")
            .unwrap()
    }

    #[test]
    fn coins_ride_the_cursor_without_leaving_the_purse() {
        let mut s = UiScript::new().unwrap();
        s.set_money(12_345);
        assert!(s.eval::<bool>("return CursorHasMoney() == nil").unwrap());
        s.run("PickupPlayerMoney(2345)").unwrap();
        assert_eq!(s.eval::<i64>("return GetCursorMoney()").unwrap(), 2345);
        assert_eq!(s.eval::<i64>("return CursorHasMoney()").unwrap(), 1);
        assert_eq!(
            s.eval::<i64>("return GetMoney() - GetCursorMoney()")
                .unwrap(),
            10_000
        );
        assert_eq!(s.eval::<i64>("return GetMoney()").unwrap(), 12_345);
        assert!(s.cursor_item().is_none(), "coins are not an item cursor");
        s.run("DropCursorMoney()").unwrap();
        assert_eq!(s.eval::<i64>("return GetCursorMoney()").unwrap(), 0);
        assert_eq!(s.eval::<i64>("return GetMoney()").unwrap(), 12_345);
    }

    #[test]
    fn the_pickup_gates_and_raises_as_the_reference_does() {
        let mut s = UiScript::new().unwrap();
        s.set_money(1_000);
        assert!(
            s.run("PickupPlayerMoney(nil)").is_err(),
            "a non-number raises"
        );
        assert!(s.run(r#"PickupPlayerMoney("x")"#).is_err());
        s.run(r#"PickupPlayerMoney(0) PickupPlayerMoney(1001) PickupPlayerMoney(-5)"#)
            .unwrap();
        assert_eq!(
            s.eval::<i64>("return GetCursorMoney()").unwrap(),
            0,
            "zero, more than the purse, and a negative (unsigned: huge) all refuse silently"
        );
        s.run(r#"PickupPlayerMoney("250")"#).unwrap();
        assert_eq!(
            s.eval::<i64>("return GetCursorMoney()").unwrap(),
            250,
            "a numeric string"
        );
        let mut lost = crate::script::live::TestView {
            control_lost: true,
            ..Default::default()
        };
        s.with_live(&mut lost, |s| s.run("DropCursorMoney()"))
            .unwrap();
        assert_eq!(
            s.eval::<i64>("return GetCursorMoney()").unwrap(),
            250,
            "neither pickup nor drop while control is lost"
        );
        s.run("DropCursorMoney()").unwrap();
        assert_eq!(s.eval::<i64>("return GetCursorMoney()").unwrap(), 0);
        s.run("DropCursorMoney()").unwrap();
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    #[test]
    fn the_pickup_and_drop_fire_player_money_around_the_clear() {
        let mut s = UiScript::new().unwrap();
        s.set_money(1_000);
        let _ = events(&mut s);
        s.run("PickupPlayerMoney(10)").unwrap();
        assert_eq!(
            events(&mut s),
            vec!["CURSOR_UPDATE", "PLAYER_MONEY"],
            "the inner clear's CURSOR_UPDATE, then the money's PLAYER_MONEY"
        );
        s.run("PickupPlayerMoney(20)").unwrap();
        assert_eq!(
            events(&mut s),
            vec!["PLAYER_MONEY", "CURSOR_UPDATE", "PLAYER_MONEY"],
            "coins already held: the mode-2 arm's PLAYER_MONEY first"
        );
        s.run("DropCursorMoney()").unwrap();
        assert_eq!(events(&mut s), vec!["PLAYER_MONEY", "CURSOR_UPDATE"]);
    }

    #[test]
    fn the_trade_pair_moves_coins_between_the_cursor_and_the_offer() {
        let mut s = UiScript::new().unwrap();
        s.set_money(1_000);
        s.open_trade_partner(0x7, false);
        s.run("PickupPlayerMoney(300) AddTradeMoney()").unwrap();
        assert_eq!(
            s.take_trade_money(),
            Some(300),
            "an ABSOLUTE offer + cursor"
        );
        assert_eq!(s.eval::<i64>("return GetCursorMoney()").unwrap(), 0);
        assert_eq!(s.eval::<i64>("return GetPlayerTradeMoney()").unwrap(), 300);
        // The purse cannot cover offer + cursor: refused, the coins stay held.
        s.run("PickupPlayerMoney(800) AddTradeMoney()").unwrap();
        assert_eq!(s.take_trade_money(), None);
        assert_eq!(s.eval::<i64>("return GetCursorMoney()").unwrap(), 800);
        s.run("DropCursorMoney()").unwrap();
        // Back off the offer: signed gates, the trimmed offer on the wire, coins on the cursor.
        assert!(s.run("PickupTradeMoney(nil)").is_err());
        s.run("PickupTradeMoney(0) PickupTradeMoney(301) PickupTradeMoney(-1)")
            .unwrap();
        assert_eq!(s.take_trade_money(), None);
        assert_eq!(s.eval::<i64>("return GetCursorMoney()").unwrap(), 0);
        s.run("PickupTradeMoney(100)").unwrap();
        assert_eq!(s.take_trade_money(), Some(200));
        assert_eq!(s.eval::<i64>("return GetCursorMoney()").unwrap(), 100);
        assert!(matches!(s.cursor_payload(), Some(CursorPayload::Money(_))));
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    #[test]
    fn the_coin_icon_table() {
        assert!(s_icon(-3).ends_with("_05"));
        assert!(s_icon(9).ends_with("_05"));
        assert!(s_icon(10).ends_with("_06"));
        assert!(s_icon(999).ends_with("_03"));
        assert!(s_icon(1_000).ends_with("_04"));
        assert!(s_icon(99_999).ends_with("_01"));
        assert!(s_icon(100_000).ends_with("_02"));
        let s = UiScript::new().unwrap();
        assert!(s.run("GetCoinIcon(nil)").is_err(), "a non-number raises");
        assert_eq!(
            s.eval::<String>("return GetCoinIcon(12345)").unwrap(),
            "Interface\\Icons\\INV_Misc_Coin_01"
        );
    }

    fn s_icon(n: i64) -> &'static str {
        coin_icon(n)
    }

    /// `0x7e7c70` breaks down signed `i32`, so negative amounts stay in copper.
    #[test]
    fn negative_amounts_stay_in_copper() {
        let s = UiScript::new().unwrap();
        s.run(
            "GOLD_AMOUNT = '%d Gold'\n\
             SILVER_AMOUNT = '%d Silver'\n\
             COPPER_AMOUNT = '%d Copper'\n\
             COPPER_AMOUNT_TEXTURE = '%d|TInterface\\\\MoneyFrame\\\\UI-CopperIcon:%d:%d:2:0|t'",
        )
        .unwrap();
        assert_eq!(
            s.eval::<String>("return GetCoinText(-5)").unwrap(),
            "-5 Copper"
        );
        assert_eq!(
            s.eval::<String>("return GetCoinText(-12345)").unwrap(),
            "-12345 Copper"
        );
        assert_eq!(
            s.eval::<String>("return GetCoinTextureString(-5)").unwrap(),
            "-5|TInterface\\MoneyFrame\\UI-CopperIcon:14:14:2:0|t"
        );
    }
}
