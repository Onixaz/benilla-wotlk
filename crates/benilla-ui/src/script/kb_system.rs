//! The knowledge base's system message of the day, the one part of the help frame's knowledge base
//! the server feeds.

use mlua::Lua;

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    // KBSystem_GetMOTD() (`0x551fb0`): the stored message at the call (`0xbea804`); a null buffer
    // pushes nil (`0x84e356`).
    lua.globals().set(
        "KBSystem_GetMOTD",
        lua.create_function(|_, ()| Ok(super::live::read_live(|l| l.kb_motd()).flatten()))?,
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
        assert_eq!(
            s.eval::<Option<String>>("return KBSystem_GetMOTD()")
                .unwrap(),
            None
        );
        let mut view = TestView::default();
        let unset = s.with_live(&mut view, |s| {
            s.eval::<bool>("return KBSystem_GetMOTD() == nil")
        });
        assert!(
            unset.unwrap(),
            "an unallocated buffer pushes nil (0x84e356)"
        );
        view.notices.motd = Some("one\ntwo".into());
        let motd = s.with_live(&mut view, |s| s.eval::<String>("return KBSystem_GetMOTD()"));
        assert_eq!(motd.unwrap(), "one\ntwo");
    }
}
