//! `ShowHelm`/`ShowingHelm` and `ShowCloak`/`ShowingCloak`, over our `PLAYER_FLAGS` bits
//! `HIDE_HELM` (`0x400`) and `HIDE_CLOAK` (`0x800`), which the server keeps per character, so no
//! CVar backs them. The getters read the bit on our player at the call (`0x51bfd0`, `0x51c040`);
//! the setters send `CMSG_SHOWING_HELM`/`CMSG_SHOWING_CLOAK` with the state asked for inside the
//! call, only while the bit says otherwise (`0x6e0e00`, `0x6dd0f0`, `0x6e0ef0`, `0x6dd1b0`).

use mlua::{Lua, MultiValue};

use super::VerbSend;

/// `PLAYER_FLAGS_HIDE_HELM`.
const HIDE_HELM: u32 = 0x400;
/// `PLAYER_FLAGS_HIDE_CLOAK`.
const HIDE_CLOAK: u32 = 0x800;
/// `PLAYER_FLAGS_ALLOW_LOW_LEVEL_RAID` (`0x51d5c8`: byte `+0xa` bit 0 of player fields at `+0x8`).
const ALLOW_LOW_LEVEL_RAID: u32 = 0x10000;

impl super::UiScript {
    /// A test's `PLAYER_FLAGS` for our player, read where no view is lent.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_fixture_player_flags(&mut self, flags: u32) {
        self.model_mut().fixture_player_flags = flags;
    }

    /// A test's helm and cloak sends, made where no view has a wire, taken.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_worn_display_sends(&mut self) -> Vec<VerbSend> {
        self.take_calls_where(|c| match c {
            super::ScriptCall::Send(
                send @ (VerbSend::ShowingHelm(_) | VerbSend::ShowingCloak(_)),
            ) => Some(*send),
            _ => None,
        })
    }
}

/// Our player's `PLAYER_FLAGS` at the call, the active player looked up with the player mask
/// (`0x4d3790`, `0x4d4db0`); `None` without our player object.
fn our_flags(lua: &Lua) -> Option<u32> {
    match super::read_live(|l| l.active_player().and_then(|g| l.player_flags(g))) {
        Some(flags) => flags,
        #[cfg(any(test, feature = "fixtures"))]
        None => Some(
            lua.app_data_ref::<super::ModelCell>()
                .expect("model app_data")
                .fixture_player_flags,
        ),
        #[cfg(not(any(test, feature = "fixtures")))]
        None => {
            let _ = lua;
            None
        }
    }
}

/// Send `send` inside the call (`0x6e0e5c` gates it).
fn send(lua: &Lua, send: VerbSend) {
    super::live::send_in_call(lua, send);
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // The argument through the string-to-bool read with a default of true (`0x51c0dd`), so a
    // missing one shows and the Options panel's `"0"` hides; the bit gates the send (`0x6e0e5c`).
    let helm: fn(bool) -> VerbSend = VerbSend::ShowingHelm;
    let cloak: fn(bool) -> VerbSend = VerbSend::ShowingCloak;
    for (name, bit, wire) in [
        ("ShowHelm", HIDE_HELM, helm),
        ("ShowCloak", HIDE_CLOAK, cloak),
    ] {
        g.set(
            name,
            lua.create_function(move |lua, args: MultiValue| {
                let Some(flags) = our_flags(lua) else {
                    return Ok(());
                };
                let show = super::binding_abi::bool_or_default(args.front(), true);
                // Our model re-dressed at the call, before and whatever the send (`0x6e0e49`,
                // `0x6dd10e`, `0x6e0f3d`, `0x6dd1d1`).
                super::write_live(|l| l.dress_worn(bit == HIDE_CLOAK, show));
                if show == (flags & bit != 0) {
                    send(lua, wire(show));
                }
                Ok(())
            })?,
        )?;
    }

    // `1` or nil, which the Options row feeds straight into `SetChecked`.
    for (name, bit) in [("ShowingHelm", HIDE_HELM), ("ShowingCloak", HIDE_CLOAK)] {
        g.set(
            name,
            lua.create_function(move |lua, ()| {
                Ok(our_flags(lua).is_some_and(|f| f & bit == 0).then_some(1u32))
            })?,
        )?;
    }

    // `GetAllowLowLevelRaid()` (`0x51d5a0`): `PLAYER_FLAGS & 0x10000` on our active player, 1 or nil.
    g.set(
        "GetAllowLowLevelRaid",
        lua.create_function(|lua, ()| {
            Ok(super::binding_abi::flag(
                our_flags(lua).is_some_and(|f| f & ALLOW_LOW_LEVEL_RAID != 0),
            ))
        })?,
    )?;

    // `SetAllowLowLevelRaid(allow)` (`0x51d600`): while our active player is held, reads arg 1 as
    // a boolean defaulting to true (`0x815500(L, 1, 1)`) and sends `0x508` and `0x509`.
    g.set(
        "SetAllowLowLevelRaid",
        lua.create_function(|lua, args: MultiValue| {
            if our_flags(lua).is_some() {
                let allow = super::binding_abi::bool_or_default(args.front(), true);
                send(lua, VerbSend::AllowLowLevelRaid(allow));
            }
            Ok(())
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::script::{UiScript, VerbSend};

    /// The setter reads its argument as the string-to-bool read does, the string `"0"` hiding and a
    /// missing one showing (`0x51c0dd`), and sends the state asked for only while the bit says
    /// otherwise (`0x6e0e5c`); the getter reads the bit, which only the server moves.
    #[test]
    fn the_setter_sends_the_state_asked_for_only_while_the_bit_differs() {
        let mut s = UiScript::new().unwrap();
        assert!(
            s.eval::<bool>("return ShowingHelm() == 1").unwrap(),
            "shown with the bit clear"
        );
        s.run(r#"ShowHelm("1") ShowHelm() ShowCloak(1)"#).unwrap();
        assert!(s.take_worn_display_sends().is_empty(), "already shown");

        s.run(r#"ShowHelm("0") ShowCloak(nil)"#).unwrap();
        assert_eq!(
            s.take_worn_display_sends(),
            [VerbSend::ShowingHelm(false), VerbSend::ShowingCloak(false)]
        );
        assert!(
            s.eval::<bool>("return ShowingHelm() == 1").unwrap(),
            "the getter waits for the server's bit"
        );

        s.set_fixture_player_flags(0x400 | 0x800);
        assert!(s
            .eval::<bool>("return ShowingHelm() == nil and ShowingCloak() == nil")
            .unwrap());
        s.run(r#"ShowHelm(0) ShowCloak("0")"#).unwrap();
        assert!(s.take_worn_display_sends().is_empty(), "already hidden");
        s.run("ShowHelm(1) ShowCloak()").unwrap();
        assert_eq!(
            s.take_worn_display_sends(),
            [VerbSend::ShowingHelm(true), VerbSend::ShowingCloak(true)]
        );
    }
}
