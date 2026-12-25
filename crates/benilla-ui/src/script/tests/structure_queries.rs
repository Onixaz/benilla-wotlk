//! The structure queries `GetChildren`, `GetNumChildren`, `GetRegions` and `GetNumRegions`: they
//! walk `[frame+0x300]` and `[frame+0x1b8]`, whose linkers append at the tail, so values come back
//! oldest first as multiple returns, hidden ones included.

use super::common::script;

#[test]
fn the_structure_queries_report_the_structure() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        host = CreateFrame("Frame", "SQHost", UIParent)
        -- children, in creation order; one of them hidden, because a structure query is not a
        -- visibility query and an addon reskinning a frame must still see what is hidden.
        a = CreateFrame("Frame",  "SQChildA", host)
        b = CreateFrame("Button", "SQChildB", host)
        b:Hide()
        c = CreateFrame("Frame",  "SQChildC", host)
        -- regions, in creation order, across two draw layers: a BACKGROUND texture declared FIRST
        -- and an OVERLAY fontstring declared second, so a draw-ordered walk and a creation-ordered
        -- one are distinguishable.
        t1 = host:CreateTexture("SQTexA", "BACKGROUND")
        fs = host:CreateFontString("SQFontB", "OVERLAY")
        t2 = host:CreateTexture("SQTexC", "BACKGROUND")
    "#,
    )
    .unwrap();

    // ── The lists, by name and in order.
    assert_eq!(
        s.eval::<String>(
            "local n = '' for _, v in ipairs({ SQHost:GetChildren() }) do \
             n = n .. v:GetName() .. ' ' end return n"
        )
        .unwrap(),
        "SQChildA SQChildB SQChildC ",
        "children come back in the arena's insertion order — the client's +0x300 child-list order"
    );
    assert_eq!(
        s.eval::<String>(
            "local n = '' for _, v in ipairs({ SQHost:GetRegions() }) do \
             n = n .. v:GetName() .. ' ' end return n"
        )
        .unwrap(),
        "SQTexA SQFontB SQTexC ",
        "regions come back in CREATION order, not draw order — the OVERLAY fontstring stays second"
    );

    // ── The counts are the same walk.
    assert_eq!(
        s.eval::<(usize, usize)>(
            "return SQHost:GetNumChildren(), table.getn({ SQHost:GetChildren() })"
        )
        .unwrap(),
        (3, 3)
    );
    assert_eq!(
        s.eval::<(usize, usize)>(
            "return SQHost:GetNumRegions(), table.getn({ SQHost:GetRegions() })"
        )
        .unwrap(),
        (3, 3)
    );

    // ── Usable objects: pfUI's `StripTextures` tests `v.SetTexture`, then calls it.
    assert_eq!(
        s.eval::<String>(
            "local out = '' for _, v in ipairs({ SQHost:GetRegions() }) do \
             if v.SetTexture then v:SetTexture(nil) out = out .. 'T' else out = out .. 'F' end \
             end return out"
        )
        .unwrap(),
        "TFT",
        "a texture answers SetTexture and a fontstring does not — the StripTextures branch"
    );

    // ── An empty frame returns no values and counts zero.
    assert_eq!(
        s.eval::<(usize, usize, usize)>(
            "local e = CreateFrame(\"Frame\", \"SQEmpty\", UIParent) \
             return e:GetNumChildren(), e:GetNumRegions(), table.getn({ e:GetRegions() })"
        )
        .unwrap(),
        (0, 0, 0)
    );

    // ── A detached region leaves both verbs: `Region:SetParent(nil)` unlinks it from the draw
    //    layer and the region list; our arena keeps the entry, unseen here.
    s.run("SQFontB:SetParent(nil)").unwrap();
    assert_eq!(
        s.eval::<String>(
            "local n = '' for _, v in ipairs({ SQHost:GetRegions() }) do \
             n = n .. v:GetName() .. ' ' end return n"
        )
        .unwrap(),
        "SQTexA SQTexC ",
        "a detached region is gone from the list"
    );
    assert_eq!(
        s.eval::<usize>("return SQHost:GetNumRegions()").unwrap(),
        2,
        "...and from the count, which is the same walk"
    );

    // ── The title region is not in the list: its creation sets `[this+0x9c] = parent` without
    //    the region linker, and `Hide`/`Show` handle `[frame+0xa8]` separately.
    s.run("SQHost:CreateTitleRegion()").unwrap();
    assert_eq!(
        s.eval::<usize>("return SQHost:GetNumRegions()").unwrap(),
        2,
        "a title region does not join the region list"
    );
    assert_eq!(
        s.eval::<String>(
            "local n = '' for _, v in ipairs({ SQHost:GetRegions() }) do \
             n = n .. v:GetName() .. ' ' end return n"
        )
        .unwrap(),
        "SQTexA SQTexC ",
        "...and does not appear in it"
    );

    // ── A reparented child leaves its old parent's list.
    s.run("SQChildB:SetParent(UIParent)").unwrap();
    assert_eq!(
        s.eval::<String>(
            "local n = '' for _, v in ipairs({ SQHost:GetChildren() }) do \
             n = n .. v:GetName() .. ' ' end return n"
        )
        .unwrap(),
        "SQChildA SQChildC ",
        "a reparented child is gone from its old parent's list"
    );
}

/// A ScrollingMessageFrame's regions are its declared ones and its line strings, a pool of
/// ARTWORK FontStrings in link order, newest placed line first: a placed line's string holds its
/// text and is shown, a string past them is hidden and keeps its last text, and `Clear` frees the
/// pool. A line is placed only if it wholly fits at the frame's scale; the frame's font is no
/// region (`0x969fa0`).
#[test]
fn a_scrolling_message_frame_lists_its_line_strings() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        smf = CreateFrame("ScrollingMessageFrame", "SQChat", UIParent)
        smf:SetPoint("CENTER")
        smf:SetSize(300, 50)
        smf:SetFont("Fonts\\ARIALN.TTF", 10)
        smf:SetMaxLines(20)
        bg = smf:CreateTexture("SQChatBg", "BACKGROUND")
        for i = 1, 8 do smf:AddMessage("line " .. i) end
    "#,
    )
    .unwrap();
    s.resolve();
    let listed = |s: &mut crate::script::UiScript| {
        s.resolve();
        s.eval::<String>(
            "local out = {} for _, r in ipairs({ SQChat:GetRegions() }) do \
             out[#out + 1] = r:GetObjectType() == 'FontString' \
             and (tostring(r:GetText()) .. (r:IsShown() and '' or '~')) \
             or r:GetName() end return table.concat(out, ',')",
        )
        .unwrap()
    };
    // 50 px at a 10 px pitch: the newest five lines.
    assert_eq!(
        listed(&mut s),
        "SQChatBg,line 8,line 7,line 6,line 5,line 4"
    );
    assert_eq!(s.eval::<usize>("return SQChat:GetNumRegions()").unwrap(), 6);
    assert_eq!(
        s.eval::<String>("return (select(2, SQChat:GetRegions())):GetDrawLayer()")
            .unwrap(),
        "ARTWORK"
    );

    // A tiny font places every line and grows the pool; restored, the strings past the placed
    // lines stay, hidden, with their last text.
    s.run("SQChat:SetFont(\"Fonts\\\\ARIALN.TTF\", 0.01)")
        .unwrap();
    assert_eq!(
        listed(&mut s),
        "SQChatBg,line 8,line 7,line 6,line 5,line 4,line 3,line 2,line 1"
    );
    s.run("SQChat:SetFont(\"Fonts\\\\ARIALN.TTF\", 10)")
        .unwrap();
    assert_eq!(
        listed(&mut s),
        "SQChatBg,line 8,line 7,line 6,line 5,line 4,line 3~,line 2~,line 1~"
    );

    // Scrolled back, the placed lines start at the anchored one.
    s.run("SQChat:ScrollUp() SQChat:ScrollUp()").unwrap();
    assert_eq!(
        listed(&mut s),
        "SQChatBg,line 6,line 5,line 4,line 3,line 2,line 3~,line 2~,line 1~"
    );
    s.run("SQChat:ScrollToBottom()").unwrap();
    assert_eq!(
        listed(&mut s),
        "SQChatBg,line 8,line 7,line 6,line 5,line 4,line 3~,line 2~,line 1~"
    );

    // A line that only partly fits is not placed; the scale does not change the count.
    s.run("SQChat:SetHeight(45)").unwrap();
    assert_eq!(
        listed(&mut s),
        "SQChatBg,line 8,line 7,line 6,line 5,line 4~,line 3~,line 2~,line 1~"
    );
    s.run("SQChat:SetHeight(50) SQChat:SetScale(2)").unwrap();
    assert_eq!(
        listed(&mut s),
        "SQChatBg,line 8,line 7,line 6,line 5,line 4,line 3~,line 2~,line 1~"
    );

    // Clear frees the pool: only the declared regions are left, and a held string is stale.
    s.run("held = select(2, SQChat:GetRegions()) SQChat:Clear()")
        .unwrap();
    assert_eq!(listed(&mut s), "SQChatBg");
    assert!(!s
        .eval::<bool>("return (pcall(held.GetText, held))")
        .unwrap());
}
