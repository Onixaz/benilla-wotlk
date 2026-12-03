//! `FollowUnit(nameOrUnit [, exactMatch])` (`0x5224c0`): the whole follow arm runs inside the call
//! ([`super::ScriptCall::Follow`]), its lines and `AUTOFOLLOW_END`/`AUTOFOLLOW_BEGIN` fired in it.
//! It takes a unit token or a name: the stock `/follow` passes its text (`""` bare, which names the
//! target) and the unit popup the unit's name with `1` (`UnitPopup.lua:1325`). 12340 has no
//! `FollowByName`.

use mlua::Lua;

/// A follow call: the first argument as given, and the second as the resolver's exact-only flag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FollowRequest {
    pub name: String,
    pub exact: bool,
}

impl super::UiScript {
    /// The follow calls queued with no view lent to apply them.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_follow_requests(&mut self) -> Vec<FollowRequest> {
        self.take_calls_where(|c| match c {
            super::ScriptCall::Follow(request) => Some(request.clone()),
            _ => None,
        })
    }
}

/// Register the follow globals.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    // Argument 2 as a boolean, default false (`0x5224eb`); a nil first argument reads as the empty
    // string, the target.
    let follow = |lua: &Lua, args: mlua::MultiValue| {
        let mut args = args.into_iter();
        let name = match args.next() {
            Some(v) => lua.coerce_string(v)?.map(|s| s.to_string_lossy()),
            None => None,
        };
        let exact = super::binding_abi::bool_or_default(args.next().as_ref(), false);
        super::calls::make(
            lua,
            super::ScriptCall::Follow(FollowRequest {
                name: name.unwrap_or_default(),
                exact,
            }),
        );
        Ok(())
    };
    lua.globals()
        .set("FollowUnit", lua.create_function(follow)?)?;
    Ok(())
}
