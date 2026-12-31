//! The session verbs: the game menu's Logout and Exit Game, their dialogs' answers, `ReloadUI`
//! and the cinematic skip. Each is a [`super::ScriptCall::Session`] the host runs inside the call,
//! as 12340's verbs send or set before they return (`0x510430`, `0x510450`, `0x51ac90`,
//! `0x5109f0`, `0x510a00`, `0x5222e0`); the server decides whether a logout is instant or a
//! 20-second countdown. `CancelLogout` and `ReloadUI` take tainted code only inside a hardware
//! event ([`super::taint::hardware_event_allows`]).

use mlua::Lua;

/// A session verb, run by the host inside its call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionRequest {
    /// `Logout()` (`0x510430`): the logout request, quit byte 0 (`0x6b1930`).
    Logout,
    /// `Quit()` (`0x510450`): the same request with the quit byte set, so the completion exits.
    Quit,
    /// `CancelLogout()` (`0x51ac90`): `CMSG_LOGOUT_CANCEL` and the pending byte cleared (`0x6b18c0`).
    CancelLogout,
    /// `ForceQuit()` (`0x510a00`): the process closes, with no server round trip.
    ForceQuit,
    /// `ForceLogout()` (`0x5109f0`): the request's instant flavour, `CMSG_PLAYER_LOGOUT`, past the
    /// pending bail and leaving the pending byte alone (`0x6b21f0`).
    ForceLogout,
    /// `ReloadUI()` (`0x5222e0`) only sets the request byte; the next frame tears the VM down and
    /// rebuilds it, so it is never destroyed mid-call.
    ReloadUi,
    /// `StopCinematic()`, the only skip: no native caller and no binding, so ESC reaches it only
    /// through `CinematicFrame`'s `OnKeyDown`; playback therefore waits for the in-game UI.
    StopCinematic,
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    for (name, request) in [
        ("Logout", SessionRequest::Logout),
        ("Quit", SessionRequest::Quit),
        ("CancelLogout", SessionRequest::CancelLogout),
        ("ForceQuit", SessionRequest::ForceQuit),
        ("ForceLogout", SessionRequest::ForceLogout),
        ("ReloadUI", SessionRequest::ReloadUi),
        ("StopCinematic", SessionRequest::StopCinematic),
    ] {
        g.set(
            name,
            lua.create_function(move |lua, _: mlua::MultiValue| {
                let gated = matches!(
                    request,
                    SessionRequest::CancelLogout | SessionRequest::ReloadUi
                );
                if gated && !super::taint::hardware_event_allows(lua) {
                    return Ok(());
                }
                super::calls::make(lua, super::ScriptCall::Session(request));
                Ok(())
            })?,
        )?;
    }

    // The number 1 while the cinematic flag stands, read at the call (`0x516763`), else nil.
    g.set(
        "InCinematic",
        lua.create_function(|lua, ()| {
            let live = crate::script::live::read_live(|l| l.in_cinematic()).flatten();
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(if live.unwrap_or(model.in_cinematic) {
                mlua::Value::Integer(1)
            } else {
                mlua::Value::Nil
            })
        })?,
    )?;

    Ok(())
}
