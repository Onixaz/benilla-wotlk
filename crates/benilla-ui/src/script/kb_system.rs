//! The knowledge base's system message of the day, the one part of the help frame's knowledge base
//! the server feeds.

use mlua::Lua;

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    // KBSystem_GetMOTD() (`0x551fb0`): the stored message at the call (`0xbea7fc`), "" before any.
    lua.globals().set(
        "KBSystem_GetMOTD",
        lua.create_function(|lua, ()| {
            lua.create_string(super::live::read_live(|l| l.kb_motd()).unwrap_or_default())
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::script::live::TestView;
    use crate::script::UiScript;

    #[test]
    fn the_motd_reads_the_view_at_the_call() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(s.eval::<String>("return KBSystem_GetMOTD()").unwrap(), "");
        let mut view = TestView::default();
        view.notices.motd = "one
two"
        .into();
        let motd = s.with_live(&mut view, |s| s.eval::<String>("return KBSystem_GetMOTD()"));
        assert_eq!(
            motd.unwrap(),
            "one
two"
        );
    }
}
