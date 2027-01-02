//! Bagnon 2.13.3 (3.3.5a) against the addon corpus, driven as a player drives it: every live bag
//! slot must be drawn (an empty window raises nothing), and every gesture must run without raising.

use std::path::Path;

use benilla_formats::addon_corpus_or_skip as corpus_or_skip;
use benilla_ui::script::{ContainerSlot, ContainerState, QuadContent, UiScript};

use super::corpus_seat::{centre_of, click, item_link, roster};

/// The corpus and a client install, for tests of a stock global sourced off the player's chain
/// ([`super::reference_ui`]), which is nil without an install.
macro_rules! corpus_and_install_or_skip {
    () => {{
        let _data = benilla_formats::wow_data_or_skip!();
        corpus_or_skip!()
    }};
}

/// The installed set: the Bagnon package as it ships, and OmniCC. `Bagnon_Config`,
/// `Bagnon_GuildBank` and `OmniCC_Config` are `LoadOnDemand`: the startup walk skips them and
/// `LoadAddOn` loads them, which is why the registry carries a real root.
const INSTALLED: &[&str] = &[
    "Bagnon",
    "Bagnon_Config",
    "Bagnon_Forever",
    "Bagnon_GuildBank",
    "Bagnon_Tooltips",
    "OmniCC",
    "OmniCC_Config",
];

/// A session's VM with `INSTALLED` loaded over a 16-slot backpack holding one item, carrying an id
/// and a link: `GameTooltip:SetBagItem` and `PickupContainerItem` need both, and an icon alone
/// makes every hover and click a no-op.
fn seat(root: &Path) -> UiScript {
    let (s, load_errors) = super::corpus_seat::seat(root, INSTALLED, |s| {
        s.set_container(0, Some(backpack(1)));
    });
    assert!(
        load_errors.is_empty(),
        "the Bagnon set must load clean: {load_errors:#?}"
    );
    s
}

/// The backpack: 16 slots, slot 1 holding a stack of `count` Small Brown Pouches.
fn backpack(count: u32) -> ContainerState {
    let mut slots = std::collections::HashMap::new();
    slots.insert(
        1,
        ContainerSlot {
            texture: Some("Interface\\Icons\\INV_Misc_Bag_08".into()),
            count,
            item_id: 4496,
            quality: Some(1),
            link: Some(item_link("ffffffff", 4496, "Small Brown Pouch")),
            ..Default::default()
        },
    );
    ContainerState {
        bag_family: 0,
        name: Some("Backpack".into()),
        num_slots: 16,
        slots,
    }
}

/// Bagnon's visible item slots in its inventory window, by name. It reuses the stock
/// `ContainerFrame<n>Item<m>` buttons while every one of its frames is enabled, else makes
/// `BagnonItemSlot<n>` (`Bagnon/components/item.lua:74-92`), and parents each to a per-bag
/// dummy frame inside the window, so a slot is found by ancestry, never by its name alone: the
/// stock container frames own the same names.
fn bagnon_slots(s: &UiScript) -> Vec<String> {
    let mut slots: Vec<String> = s
        .eval(
            r#"local win, out = BagnonFrameinventory, {}
               local function under(f)
                   local p = f:GetParent()
                   while p do
                       if p == win then return true end
                       p = p:GetParent()
                   end
               end
               if win then
                   for name, f in pairs(_G) do
                       if type(name) == "string" and type(f) == "table" and f.IsVisible
                          and (name:match("^ContainerFrame%d+Item%d+$")
                               or name:match("^BagnonItemSlot%d+$"))
                          and f:IsVisible() and under(f) then
                           out[#out + 1] = name
                       end
                   end
               end
               return out"#,
        )
        .expect("the slot scan");
    slots.sort();
    slots
}

/// The item-slot quads Bagnon's slots drew: the `UI-Quickslot2` ring (`ItemButtonTemplate.xml`),
/// which even an empty slot paints. Stock action buttons and Bagnon's own player selector paint
/// it too, so each quad is charged to its nearest named frame ([`UiScript::target_owner_name`])
/// and only a slot of the window counts.
fn bagnon_slot_quads(s: &mut UiScript) -> usize {
    let slots = bagnon_slots(s);
    s.resolve();
    s.extract()
        .iter()
        .filter(|q| {
            matches!(&q.content, QuadContent::Texture { path: Some(p), .. }
                     if p.contains("UI-Quickslot2"))
        })
        .filter(|q| {
            s.target_owner_name(q.target)
                .is_some_and(|n| slots.contains(&n))
        })
        .count()
}

/// Whether Bagnon's inventory window is on screen.
fn bagnon_shown(s: &UiScript) -> bool {
    s.eval::<bool>("return BagnonFrameinventory and BagnonFrameinventory:IsVisible() or false")
        .unwrap()
}

/// Bagnon's window open over the fixture's backpack: its `ToggleBackpack` override
/// (`Bagnon/main.lua:169-176`) toggles the inventory window in place of the stock bags.
fn open_bagnon(root: &Path) -> UiScript {
    let mut s = seat(root);
    s.run("ToggleBackpack()").expect("ToggleBackpack");
    for _ in 0..3 {
        s.tick(0.1);
    }
    assert!(
        bagnon_shown(&s),
        "the window must be on screen before anything is clicked"
    );
    s.resolve();
    s
}

/// The Bagnon slot showing `bag`/`slot`, found by ID: Bagnon orders its buttons itself.
fn bagnon_button_for_slot(s: &UiScript, bag: i64, slot: u32) -> String {
    bagnon_slots(s)
        .into_iter()
        .find(|name| {
            s.eval::<bool>(&format!(
                "local b = getglobal(\"{name}\") \
                 return b:GetID() == {slot} and b:GetParent():GetID() == {bag}"
            ))
            .unwrap_or(false)
        })
        .unwrap_or_else(|| panic!("no Bagnon slot is bag {bag} slot {slot}"))
}

/// Opening the bags with Bagnon installed draws every live slot. The count is the check: a window
/// with no slots raises nothing.
#[test]
fn bagnon_draws_a_slot_for_every_bag_slot() {
    benilla_formats::wow_data_or_skip!();
    let root = corpus_or_skip!();
    let mut s = seat(&root);

    s.run("ToggleBackpack()").expect("ToggleBackpack");
    for _ in 0..3 {
        s.tick(0.1);
    }

    assert!(bagnon_shown(&s), "the window must be on screen");
    // 16: the backpack's. The inventory window's bag set holds the keyring hidden by default
    // (`Bagnon/components/savedFrameSettings.lua:405-414`), which has a window of its own, and the
    // four bag slots are empty.
    assert_eq!(
        bagnon_slots(&s).len(),
        16,
        "Bagnon must size itself off the LIVE backpack (GetContainerNumSlots(0) == 16), not off \
         Bagnon_Forever's empty offline cache — nil UnitName('player') at load is what sends it \
         there"
    );
    assert_eq!(
        bagnon_slot_quads(&mut s),
        16,
        "every live slot must actually be DRAWN — a window with a title, a gold line and no slot \
         is the failure every column of the addon survey calls fine"
    );
    assert!(
        s.errors().is_empty(),
        "and nothing may raise on the way: {:#?}",
        s.errors()
    );
}

/// The stock `SetItemButton*` family (`ItemButtonTemplate.lua`), which ends every Bagnon slot
/// update: a raise there aborts the slot update and the slot never paints.
#[test]
fn the_item_button_helpers_paint_a_slots_icon_and_count() {
    benilla_formats::wow_data_or_skip!();
    let mut s = UiScript::new().expect("VM");
    s.set_screen_size(1024.0, 768.0);
    // The in-game UI loads at world entry, so a player exists before the manifest loads.
    super::test_ui::seat_login(&mut s);
    let failures = super::load_default_ui(&s);
    assert!(failures.is_empty(), "our own FrameXML: {failures:#?}");

    // A button with the children the family finds by name, built as an addon builds it.
    s.run(
        r#"
        local b = CreateFrame("Button", "ProbeItemButton", UIParent)
        b:SetWidth(37) b:SetHeight(37)
        b:SetPoint("CENTER", UIParent, "CENTER", 0, 0)
        local icon = b:CreateTexture("ProbeItemButtonIconTexture", "BORDER")
        icon:SetAllPoints(b)
        local count = b:CreateFontString("ProbeItemButtonCount", "OVERLAY", "NumberFontNormal")
        count:SetPoint("BOTTOMRIGHT", b, "BOTTOMRIGHT", -5, 2)
        count:Hide()
    "#,
    )
    .expect("probe button");

    s.run(r#"SetItemButtonTexture(ProbeItemButton, "Interface\\Icons\\INV_Misc_Bag_08")"#)
        .expect("SetItemButtonTexture");
    s.run("SetItemButtonCount(ProbeItemButton, 5)")
        .expect("SetItemButtonCount");
    s.run("SetItemButtonDesaturated(ProbeItemButton, 1, 0.5, 0.5, 0.5)")
        .expect("SetItemButtonDesaturated");

    // Scoped to the probe button: the action-bar hotkeys also paint "1" to "0".
    let count_text = |s: &UiScript, want: &str| {
        s.extract().iter().any(|q| {
            matches!(&q.content, QuadContent::Text { text, .. } if text.as_deref() == Some(want))
                && s.target_owner_name(q.target).as_deref() == Some("ProbeItemButton")
        })
    };

    s.resolve();
    assert!(
        s.extract().iter().any(|q| matches!(&q.content,
            QuadContent::Texture { path: Some(p), .. } if p.contains("INV_Misc_Bag_08"))),
        "the icon the addon asked for must be on the region"
    );
    assert!(
        count_text(&s, "5"),
        "a stack of 5 shows its count (>1 is the reference's own gate)"
    );
    // `SetDesaturated` answers shader support, so the icon greys and keeps the caller's 0.5 tint.
    let tint = s
        .eval::<Vec<f32>>("return {ProbeItemButtonIconTexture:GetVertexColor()}")
        .expect("GetVertexColor");
    assert_eq!(
        &tint[..3],
        &[0.5, 0.5, 0.5],
        "a locked item keeps the caller's 0.5 grey (ref: with a shader, r, g, b stay as passed)"
    );

    // A count of 1 hides the label again (`ItemButtonTemplate.lua:11`).
    s.run("SetItemButtonCount(ProbeItemButton, 1)").unwrap();
    s.resolve();
    assert!(
        !count_text(&s, "1") && !count_text(&s, "5"),
        "a single item shows no count"
    );
    assert!(s.errors().is_empty(), "script errors: {:?}", s.errors());
}

/// What the roster seat puts in the VM, and `None` with no pick, so a capture loads unchanged.
#[test]
fn the_roster_seat_names_the_character_the_addons_will_meet() {
    let seat = crate::frames::lifecycle::seat_from_roster(&roster())
        .expect("a pending pick seats a player");
    assert_eq!(seat.name.as_deref(), Some("Harness"));
    // 0, not 60: `UnitLevel` has no `"player"` fast path, so with no object it pushes the number 0.
    // The level arrives with the descriptor.
    assert_eq!(seat.level, 0);
    assert_eq!(seat.race_file.as_deref(), Some("Human"));
    assert_eq!(seat.class_file.as_deref(), Some("WARRIOR"));
    assert_eq!(seat.sex, 2, "the wire's 0 is UnitSex's 2");
    assert_eq!(
        seat.faction_group.as_deref(),
        Some("Alliance"),
        "nil here is 24 corpus addons stopping on AceDB-2.0's file-scope concatenation"
    );
    // `UnitExists` takes the GUID off the object; with none, the roster fallback bails on the zero
    // GUID and it pushes nil.
    assert!(!seat.exists);
    assert!(seat.is_player);
    // Left for the descriptor to say.
    assert_eq!((seat.health, seat.max_health), (0, 0));

    assert!(
        crate::frames::lifecycle::seat_from_roster(&benilla_session::char_select::Roster::default()).is_none(),
        "no pick, no seat — a capture must load exactly as it did before"
    );
}

/// A lent view whose `"player"` token resolves to `player_guid`: `Some(7)` with our object up, as at
/// a `/reload`, and `None` at a login's load, which runs before `CMSG_PLAYER_LOGIN` (`0x4db95a`).
struct LiveView {
    player_guid: Option<u64>,
}

impl benilla_ui::script::LiveState for LiveView {
    fn unit_flags(&self, _guid: u64) -> Option<u32> {
        None
    }

    fn unit_health(&self, _guid: u64) -> Option<u32> {
        None
    }

    fn active_player(&self) -> Option<u64> {
        self.player_guid
    }

    fn has_control(&self) -> bool {
        self.player_guid.is_some()
    }

    fn far_sight(&self) -> bool {
        false
    }

    fn unit_token(
        &self,
        base: benilla_ui::script::UnitBase,
        hops: benilla_ui::script::Hops<'_>,
        _focus: u64,
    ) -> Option<Option<u64>> {
        Some(
            if base == benilla_ui::script::UnitBase::Player && hops.is_empty() {
                self.player_guid
            } else {
                None
            },
        )
    }

    fn unit_tables(&self) -> Option<benilla_ui::script::UnitGuids> {
        Some(Default::default())
    }
}

/// `UnitFactionGroup("player")` (`0x60d0a0` → `0x6b1070`) reads the character-select record's race
/// byte directly, never the unit resolver: it answers at addon load both when our object already
/// exists (a `/reload`) and when no object exists yet (a login's load), while `UnitExists("player")` and
/// `UnitIsPlayer("player")` stay nil until the descriptor snapshot lands (#1402).
#[test]
fn the_player_record_answers_faction_group_without_resolving_a_unit() {
    let mut s = UiScript::new().expect("VM");
    let roster = roster();
    let record = crate::frames::lifecycle::record_from_roster(&roster, None)
        .expect("a pending pick seeds a record");
    let seat =
        crate::frames::lifecycle::seat_from_roster(&roster).expect("a pending pick seats a player");
    s.set_player_record(record);
    s.set_unit("player", Some(seat));

    for player_guid in [Some(7), None] {
        let mut live = LiveView { player_guid };
        let (english, localized, race, exists, is_player) = s.with_live(&mut live, |s| {
            s.eval::<(Option<String>, Option<String>, Option<String>, bool, bool)>(
                r#"local e, l = UnitFactionGroup("player")
                   return e, l, (UnitRace("player")), UnitExists("player") ~= nil, UnitIsPlayer("player") ~= nil"#,
            )
            .expect("the getters run")
        });
        assert_eq!(english.as_deref(), Some("Alliance"));
        assert_eq!(localized.as_deref(), Some("Alliance"));
        assert_eq!(race.as_deref(), Some("Human"));
        assert!(
            !exists,
            "UnitExists(\"player\") stays nil before the descriptor"
        );
        assert!(
            !is_player,
            "UnitIsPlayer(\"player\") stays nil before the descriptor"
        );
    }
}

// ── Interaction: hover, click and drag through the engine's mouse path ──

/// Bagnon's slot `OnEnter` (`Bagnon/components/item.lua:239`) ends a hover in stock
/// `ContainerFrameItemButton_OnEnter`.
#[test]
fn hovering_a_bagnon_slot_shows_the_items_tooltip() {
    let root = corpus_and_install_or_skip!();
    let mut s = open_bagnon(&root);
    let occupied = bagnon_button_for_slot(&s, 0, 1);

    let (x, y) = centre_of(&mut s, &occupied);
    s.mouse_move(x, y);

    assert!(
        s.errors().is_empty(),
        "a hover must not raise: {:#?}",
        s.errors()
    );
    assert!(
        s.eval::<bool>(&format!("return GameTooltip:IsOwned({occupied})"))
            .unwrap(),
        "the tooltip must belong to the hovered slot ({occupied})"
    );
    assert!(
        s.eval::<bool>("return GameTooltip:IsShown()").unwrap(),
        "…and be on screen"
    );

    let (ex, ey) = (x, y + 400.0);
    s.mouse_move(ex, ey);
    assert!(
        !s.eval::<bool>("return GameTooltip:IsShown()").unwrap(),
        "moving off the slot hides the tooltip"
    );
    assert!(s.errors().is_empty(), "…without raising: {:#?}", s.errors());
}

/// Bagnon keeps the template's `OnClick` (`ContainerFrame.xml:32-46`), so a plain click reaches the
/// stock `ContainerFrameItemButton_OnClick`, whose left arm is
/// `PickupContainerItem(self:GetParent():GetID(), self:GetID())` (`ContainerFrame.lua:716`).
#[test]
fn left_clicking_a_bagnon_slot_picks_the_item_up() {
    let root = corpus_and_install_or_skip!();
    let mut s = open_bagnon(&root);
    let occupied = bagnon_button_for_slot(&s, 0, 1);

    assert!(
        !s.eval::<bool>("return CursorHasItem()").unwrap(),
        "nothing is held before the click"
    );
    click(&mut s, &occupied, "LeftButton");

    assert!(
        s.errors().is_empty(),
        "a left click must not raise: {:#?}",
        s.errors()
    );
    assert!(
        s.eval::<bool>("return CursorHasItem()").unwrap(),
        "the item is now on the cursor"
    );

    let empty = bagnon_button_for_slot(&s, 0, 2);
    click(&mut s, &empty, "LeftButton");
    assert_eq!(
        s.waiting_moves(),
        vec![benilla_ui::script::ContainerMove {
            src_bag: 0,
            src_slot: 1,
            dst_bag: 0,
            dst_slot: 2,
            count: None,
        }],
        "the place half of the same gesture"
    );
    assert!(s.errors().is_empty(), "…nor the place: {:#?}", s.errors());
}

/// With no merchant open, the stock right-click arm is `UseContainerItem(bag, slot)`
/// (`ContainerFrame.lua:733`).
#[test]
fn right_clicking_a_bagnon_slot_uses_the_item() {
    let root = corpus_and_install_or_skip!();
    let mut s = open_bagnon(&root);
    let occupied = bagnon_button_for_slot(&s, 0, 1);

    click(&mut s, &occupied, "RightButton");

    assert!(
        s.errors().is_empty(),
        "a right click must not raise: {:#?}",
        s.errors()
    );
    assert_eq!(
        s.take_container_uses(),
        vec![(0, 1)],
        "right-click uses the slot"
    );
}

/// The template's `OnDragStart` and `OnReceiveDrag` (`ContainerFrame.xml:62-67`) both call
/// `ContainerFrameItemButton_OnDrag`; driven as press, move past the threshold, release.
#[test]
fn dragging_a_bagnon_slot_picks_the_item_up() {
    let root = corpus_and_install_or_skip!();
    let mut s = open_bagnon(&root);
    let occupied = bagnon_button_for_slot(&s, 0, 1);
    let empty = bagnon_button_for_slot(&s, 0, 2);

    let (sx, sy) = centre_of(&mut s, &occupied);
    let (dx, dy) = centre_of(&mut s, &empty);
    s.mouse_move(sx, sy);
    s.mouse_button(sx, sy, "LeftButton", true);
    s.mouse_move(sx + 12.0, sy + 12.0); // past the drag threshold ⇒ OnDragStart
    s.mouse_move(dx, dy);
    s.mouse_button(dx, dy, "LeftButton", false);

    assert!(
        s.errors().is_empty(),
        "a drag must not raise: {:#?}",
        s.errors()
    );
    assert_eq!(
        s.waiting_moves(),
        vec![benilla_ui::script::ContainerMove {
            src_bag: 0,
            src_slot: 1,
            dst_bag: 0,
            dst_slot: 2,
            count: None,
        }],
        "drag-and-drop moved the item"
    );
}

/// `Button:GetTextWidth` and `GetTextHeight` answer the button's label's natural extent; stock
/// `UIPanelButtonTemplate` gives the label (`<ButtonText name="$parentText"/>`).
#[test]
fn a_button_reports_its_own_label_width() {
    benilla_formats::wow_data_or_skip!();
    let mut s = UiScript::new().expect("VM");
    s.set_screen_size(1024.0, 768.0);
    super::test_ui::seat_login(&mut s);
    let failures = super::load_default_ui(&s);
    assert!(failures.is_empty(), "our own FrameXML: {failures:#?}");

    s.run(
        r#"
        local b = CreateFrame("Button", "ProbeWidthButton", UIParent, "UIPanelButtonTemplate")
        b:SetPoint("CENTER", UIParent, "CENTER", 0, 0)
        b:SetText("ProbeLabelText")
    "#,
    )
    .expect("the probe button");
    s.resolve();

    // Answer the measure for this label alone, so the value read back proves the button forwards
    // to its label; a headless VM otherwise measures 0.
    let req = s
        .fontstrings_needing_measure()
        .into_iter()
        .find(|r| r.text == "ProbeLabelText")
        .expect("the label asks to be measured");
    s.set_measured_text_unwrapped(&[(req.id, 61.0, 12.0, req.key)]);

    assert_eq!(
        s.eval::<f64>("return ProbeWidthButton:GetTextWidth()")
            .expect("Button:GetTextWidth"),
        61.0,
        "the Button reports its LABEL's natural extent"
    );
    assert_eq!(
        s.eval::<f64>("return ProbeWidthButton:GetTextHeight()")
            .expect("Button:GetTextHeight"),
        12.0
    );
    // A Button with no label answers 0; the reference reads a FontString pointer that a bare
    // `CreateFrame("Button")` leaves null, and what it does then is untraced.
    s.run(r#"CreateFrame("Button", "ProbeLabellessButton", UIParent)"#)
        .unwrap();
    assert_eq!(
        s.eval::<f64>("return ProbeLabellessButton:GetTextWidth()")
            .unwrap(),
        0.0
    );
    assert!(s.errors().is_empty(), "{:#?}", s.errors());
}

/// Every Bagnon slot carries the template's stock `CooldownFrameTemplate` child
/// (`ContainerFrame.xml:29`).
#[test]
fn the_reference_cooldown_template_resolves() {
    benilla_formats::wow_data_or_skip!();
    let root = corpus_or_skip!();
    let s = open_bagnon(&root);
    let occupied = bagnon_button_for_slot(&s, 0, 1);

    assert!(
        s.eval::<bool>(&format!("return getglobal(\"{occupied}Cooldown\") ~= nil"))
            .unwrap(),
        "the template's $parentCooldown child must exist"
    );
    s.run(&format!(
        "CooldownFrame_SetTimer(getglobal(\"{occupied}Cooldown\"), GetTime(), 30, 1)"
    ))
    .expect("CooldownFrame_SetTimer on an addon's cooldown child");
    assert!(s.errors().is_empty(), "{:#?}", s.errors());
}

/// The centres of every visible, mouse-enabled frame inside Bagnon's window that is not a slot,
/// named or not: the title, the bag and search toggles, the player selector, the options toggle,
/// the money frame's click layer and, while the bag row shows, the bag buttons. The close button
/// is left out, for the caller to press last.
fn bagnon_furniture(s: &mut UiScript) -> Vec<(f32, f32)> {
    s.resolve();
    let flat: Vec<f32> = s
        .eval(
            r#"local win, out = BagnonFrameinventory, {}
               local function walk(f)
                   for _, c in ipairs({ f:GetChildren() }) do
                       local name = c:GetName() or ""
                       local slot = name:match("^ContainerFrame%d+Item%d+$")
                           or name:match("^BagnonItemSlot%d+$")
                       if c:IsVisible() and not slot and name ~= "BagnonFrameinventoryCloseButton" then
                           if c:IsMouseEnabled() and c:GetLeft() then
                               out[#out + 1] = c:GetLeft() + c:GetWidth() / 2
                               out[#out + 1] = c:GetBottom() + c:GetHeight() / 2
                           end
                           walk(c)
                       end
                   end
               end
               walk(win)
               return out"#,
        )
        .expect("the furniture scan");
    flat.as_chunks::<2>()
        .0
        .iter()
        .map(|&[x, y]| (x, y))
        .collect()
}

/// Every gesture a player makes in Bagnon's window, in one VM, with no error at the end: a scan
/// finds only what it knows to look for, this finds whatever is missing.
#[test]
fn the_whole_bagnon_window_survives_being_used() {
    benilla_formats::wow_data_or_skip!();
    let root = corpus_or_skip!();
    let mut s = open_bagnon(&root);

    // 1 · Every slot, occupied and empty, hovered and left: OnEnter, OnUpdate and OnLeave.
    for name in bagnon_slots(&s) {
        let (x, y) = centre_of(&mut s, &name);
        s.mouse_move(x, y);
        s.tick(0.4);
        s.mouse_move(x, y + 400.0);
    }

    // 2 · The window's furniture, twice: the first pass's bag toggle shows the bag row, whose
    //     buttons (`PutItemInBackpack`, `PutItemInBag`, `PickupBagFromSlot`) the second pass
    //     reaches. Each is hovered, left- and right-clicked, then left.
    for _ in 0..2 {
        for (x, y) in bagnon_furniture(&mut s) {
            s.mouse_move(x, y);
            for button in ["LeftButton", "RightButton"] {
                s.mouse_button(x, y, button, true);
                s.mouse_button(x, y, button, false);
            }
            s.tick(0.1);
            s.mouse_move(x, y + 400.0);
        }
        // A dropdown or options panel a click opened is closed before the next pass aims.
        s.run("CloseDropDownMenus() if InterfaceOptionsFrame:IsShown() then InterfaceOptionsFrame:Hide() end")
            .expect("close what the pass opened");
    }

    // 3 · The bag-bar buttons Bagnon's overrides answer, and the keyring button: hover and click
    //     each.
    for name in [
        "MainMenuBarBackpackButton",
        "CharacterBag0Slot",
        "CharacterBag1Slot",
        "KeyRingButton",
    ] {
        if !s
            .eval::<bool>(&format!(
                "local b = getglobal(\"{name}\") return b ~= nil and b:IsVisible()"
            ))
            .unwrap_or(false)
        {
            continue;
        }
        let (x, y) = centre_of(&mut s, name);
        s.mouse_move(x, y);
        s.mouse_button(x, y, "LeftButton", true);
        s.mouse_button(x, y, "LeftButton", false);
        s.mouse_move(x, y + 400.0);
    }

    // 4 · The close button, last.
    if bagnon_shown(&s) {
        click(&mut s, "BagnonFrameinventoryCloseButton", "LeftButton");
        assert!(!bagnon_shown(&s), "the close button closes the window");
    }

    // A closed list of known gaps, `(name, where)`: an unlisted error fails, and so does a listed
    // one that no longer raises. Each entry states its reason; empty is the list's best state.
    const KNOWN_GAPS: &[(&str, &str)] = &[];

    let raised = s.errors();
    let unexplained: Vec<&String> = raised
        .iter()
        .filter(|e| !KNOWN_GAPS.iter().any(|(name, _)| e.contains(name)))
        .collect();
    assert!(
        unexplained.is_empty(),
        "using Bagnon raised {} error(s) that are NOT on the known-gap list:\n{:#?}",
        unexplained.len(),
        unexplained
    );
    for (name, site) in KNOWN_GAPS {
        assert!(
            raised.iter().any(|e| e.contains(name)),
            "`{name}` is listed as a known gap ({site}) but nothing raised on it — if it is \
             built now, delete the entry"
        );
    }
}

/// Bagnon's window over a stack of 200: `SetItemButtonCount` paints only above 1.
fn open_bagnon_stacked(root: &Path) -> UiScript {
    let mut s = seat(root);
    s.set_container(0, Some(backpack(200)));
    s.run("ToggleBackpack()").expect("ToggleBackpack");
    for _ in 0..3 {
        s.tick(0.1);
    }
    s.resolve();
    s
}

/// The text quad owned by the frame named `owner`.
fn text_quad(s: &mut UiScript, owner: &str) -> QuadContent {
    s.resolve();
    s.extract()
        .iter()
        .find(|q| {
            matches!(&q.content, QuadContent::Text { text: Some(_), .. })
                && s.target_owner_name(q.target).as_deref() == Some(owner)
        })
        .map(|q| q.content.clone())
        .unwrap_or_else(|| panic!("no text quad owned by {owner}"))
}

/// A slot's stack count is the template's `$parentCount`, which inherits `NumberFontNormal`
/// (`ItemButtonTemplate.xml:11`): that font object inherits `NumberFont_Outline_Med`
/// (`FontStyles.xml:130`), Arial Narrow 14 with `outline="NORMAL"` and no `<Shadow>`
/// (`Fonts.xml:198-202`), coloured white.
#[test]
fn a_stack_count_wears_number_font_normal() {
    benilla_formats::wow_data_or_skip!();
    let root = corpus_or_skip!();
    let mut s = open_bagnon_stacked(&root);
    let occupied = bagnon_button_for_slot(&s, 0, 1);

    let QuadContent::Text {
        text,
        font,
        font_height,
        outline,
        shadow,
        color,
        ..
    } = text_quad(&mut s, &occupied)
    else {
        unreachable!("filtered to Text above")
    };

    assert_eq!(text.as_deref(), Some("200"), "the stack count is on screen");
    assert_eq!(
        font.as_deref(),
        Some("Fonts\\ARIALN.TTF"),
        "`inherits=\"NumberFontNormal\"` must resolve through the font object chain"
    );
    assert_eq!(font_height, Some(14.0), "NumberFont_Outline_Med's height");
    assert_eq!(
        outline,
        benilla_ui::script::Outline::Normal,
        "the black ring around a stack count IS `outline=\"NORMAL\"`"
    );
    assert_eq!(
        color,
        Some([1.0, 1.0, 1.0, 1.0]),
        "NumberFontNormal's white"
    );
    assert_eq!(
        shadow, None,
        "and NO drop shadow: NumberFont_Outline_Med has no <Shadow>. The readability is the \
         outline; adding a shadow here would be a divergence"
    );
}

/// Stock `MoneyFrame_Update` sets each coin's text, then its width from `GetTextWidth()` plus the
/// icon (`MoneyFrame.lua:325-331`); the font measurer answers inside that call, so the first open's
/// digits are not cramped. Bagnon's money frame is a stock `SmallMoneyFrameTemplate`
/// (`Bagnon/components/moneyFrame.lua:23`).
#[test]
fn a_money_frame_is_the_right_width_on_the_first_open() {
    benilla_formats::wow_data_or_skip!();
    let root = corpus_or_skip!();
    let mut s = seat(&root);

    // 12345g 67s 89c: three digit counts, so a width that ignores the digits cannot pass.
    s.set_money(123_456_789);
    // Set before any window opens, as the app does; a flat 8px advance keeps the widths exact.
    s.set_text_measurer(Box::new(super::FixedWidthFont(8.0)));

    s.run("ToggleBackpack()").expect("ToggleBackpack");
    for _ in 0..3 {
        s.tick(0.1);
    }
    s.resolve();

    let widths: Vec<f32> = s
        .eval(
            "local o = {} \
             for _, n in ipairs({\"Gold\", \"Silver\", \"Copper\"}) do \
               local b = getglobal(\"BagnonMoneyFrame1\" .. n .. \"Button\") \
               table.insert(o, b and b:GetWidth() or -1) \
             end \
             return o",
        )
        .expect("the three coin buttons");

    // `MONEY_ICON_WIDTH_SMALL` is 13 (`MoneyFrame.lua:3`) and a digit 8px: 5, 2 and 2 digits.
    assert_eq!(
        widths,
        vec![5.0 * 8.0 + 13.0, 2.0 * 8.0 + 13.0, 2.0 * 8.0 + 13.0],
        "each coin must be its digits PLUS its icon on the first open. All three coming back at \
         13.0 — the bare icon width — is the reported cramping: it means the width was taken from \
         a text measure that had not landed yet"
    );
}

/// The font a FontString/Button label actually resolved: `(path, height)`.
fn resolved_font(s: &UiScript, lua_expr: &str) -> (String, String) {
    let r: Vec<String> = s
        .eval(&format!(
            "local fs = {lua_expr} \
             if not fs then return {{ \"MISSING\", \"MISSING\" }} end \
             local p, h = fs:GetFont() \
             return {{ tostring(p), tostring(h) }}"
        ))
        .expect("GetFont");
    (r[0].clone(), r[1].clone())
}

/// The FontString XML load reads `<FontHeight>`, `outline=` and `monochrome=` only on the leg where
/// `font=` names a file; with no `font=` it skips all three. Stock `AutoFollowStatusText`
/// (`ZoneText.xml:81-92`) inherits `GameFontNormal` (12px) beside a dead `<FontHeight val="20">`.
#[test]
fn a_fontheight_with_no_font_attr_beside_it_is_never_read() {
    benilla_formats::wow_data_or_skip!();
    let mut s = UiScript::new().expect("VM");
    super::test_ui::seat_login(&mut s);
    let failures = super::load_default_ui(&s);
    assert!(failures.is_empty(), "our own FrameXML: {failures:#?}");
    assert_eq!(
        resolved_font(&s, "AutoFollowStatusText"),
        ("Fonts\\FRIZQT__.TTF".into(), "12".into()),
        "AutoFollowStatusText inherits GameFontNormal (12) and declares <FontHeight val=20> with \
         no font= — the 20 is dead XML in the reference, so 20 here means we are reading an \
         attribute the client never reaches"
    );
}

/// A stand-in font engine: every character `PER_CHAR` wide, one 12px line tall.
struct BlockFont;

const PER_CHAR: f32 = 7.0;

impl benilla_ui::script::TextMeasure for BlockFont {
    fn measure(&mut self, req: &benilla_ui::script::MeasureRequest) -> (f32, f32, f32) {
        let w = req.text.chars().count() as f32 * PER_CHAR;
        (w, 12.0, w)
    }
}

/// Bagnon's player selector opens Bagnon_Forever's character list (`Bagnon_Forever/ui.lua:96`), a
/// stock dropdown: `UIDropDownMenu_AddButton` sizes each row as its text width + 40, + 10 with an
/// arrow (`UIDropDownMenu.lua:273-277`), and the list's `OnShow` sets its width to the widest
/// row's plus 25 (`UIDropDownMenuTemplates.xml:248`). A measure that answers a tick late leaves the
/// list 65px wide.
#[test]
fn the_character_dropdown_is_as_wide_as_the_names_in_it() {
    benilla_formats::wow_data_or_skip!();
    let root = corpus_or_skip!();
    let mut s = open_bagnon(&root);
    s.set_text_measurer(Box::new(BlockFont));
    // Two more characters on this realm in Bagnon_Forever's store; the longest name has 10 letters.
    s.run(
        "local realm = GetRealmName() \
         BagnonForeverDB[realm][\"Onewarrior\"] = { g = 100 } \
         BagnonForeverDB[realm][\"Onerogue\"] = { g = 200 }",
    )
    .expect("seed the character store");
    // The selector is an anonymous button the window keeps (`Bagnon/components/frame.lua:750-757`).
    s.resolve();
    let at: Vec<f32> = s
        .eval(
            "local b = BagnonFrameinventory.playerSelector \
             return { b:GetLeft() + b:GetWidth() / 2, b:GetBottom() + b:GetHeight() / 2 }",
        )
        .expect("the player selector is up");
    s.mouse_move(at[0], at[1]);
    s.mouse_button(at[0], at[1], "LeftButton", true);
    s.mouse_button(at[0], at[1], "LeftButton", false);
    for _ in 0..3 {
        s.tick(0.1);
    }
    s.resolve();

    assert!(
        s.eval::<bool>("return DropDownList1:IsShown()").unwrap(),
        "the character list is open"
    );
    // A character other than the current one carries the arrow to its Remove submenu
    // (`Bagnon_Forever/ui.lua:70`).
    let widest = "Onewarrior".len() as f32 * PER_CHAR + 40.0 + 10.0;
    assert_eq!(
        s.eval::<f32>("return DropDownList1:GetWidth()").unwrap(),
        widest + 25.0,
        "the list sizes itself from its rows' own text width, read in the call that set it"
    );
    assert!(s.errors().is_empty(), "{:#?}", s.errors());
}

/// Bagnon_Forever scans the backpack and keyring at `PLAYER_LOGIN`, then trusts `BAG_UPDATE`, and
/// `SaveBag` deletes a bag's record when its size reads 0 (`Bagnon_Forever/db.lua:386-406`): the
/// logout despawn frame, with no self store, must not erase the records before the
/// saved-variables write.
#[test]
fn bagnon_forevers_records_survive_the_logout_boundary() {
    benilla_formats::wow_data_or_skip!();
    let root = corpus_or_skip!();
    let mut s = seat(&root);

    // The login scan (PLAYER_LOGIN, in `seat`) recorded the backpack: its size row at index 0
    // (`bag * 100`) and the occupied slot's short link at index 1 (`bag * 100 + slot`).
    let record = "local r = BagnonForeverDB[GetRealmName()][UnitName('player')] \
                  return tostring(r[0]), tostring(r[1])";
    let (size, item) = s
        .eval::<(String, String)>(record)
        .expect("the record reads");
    assert_ne!(
        size, "nil",
        "the login scan records the backpack's size row"
    );
    assert_eq!(
        item, "4496",
        "the login scan records the occupied slot's short link"
    );

    // An equipped bag: the inventory slot (20) first, then the container and its `BAG_UPDATE`. The
    // size row reads the bag item's own link and count, so the other order records the bag
    // without its link.
    let mut inv: benilla_ui::script::InventorySlots = Default::default();
    inv[20] = Some(benilla_ui::script::InvSlotView {
        item_id: 4497,
        count: 1,
        quality: 1,
        name: Some("Small Green Pouch".into()),
        link: Some(item_link("ffffffff", 4497, "Small Green Pouch")),
        ..Default::default()
    });
    s.set_inventory_slots(inv);
    s.set_container(
        1,
        Some(ContainerState {
            bag_family: 0,
            name: Some("Small Green Pouch".into()),
            num_slots: 6,
            slots: Default::default(),
        }),
    );
    s.fire_event("BAG_UPDATE", vec![benilla_ui::script::ScriptValue::Int(1)]);
    let bag_row = s
        .eval::<String>("return tostring(BagnonForeverDB[GetRealmName()][UnitName('player')][100])")
        .expect("the bag row reads");
    assert_eq!(
        bag_row, "6,4497,1",
        "an equipped bag's size row is `size,link,count` (`Bagnon_Forever/db.lua:399-400`)"
    );

    // The logout boundary: the despawn fires no bag event, then the shutdown events.
    s.fire_event("PLAYER_LEAVING_WORLD", Vec::new());
    s.fire_event("PLAYER_LOGOUT", Vec::new());
    let (after_size, after_item) = s
        .eval::<(String, String)>(record)
        .expect("the record reads");
    assert_eq!(
        after_size, size,
        "the logout boundary must not erase the size row"
    );
    assert_eq!(
        after_item, "4496",
        "the logout boundary must not erase the slot"
    );
    assert!(s.errors().is_empty(), "{:#?}", s.errors());
}

/// Bagnon overrides the global `ToggleBag` (`Bagnon/main.lua:179-187`). Stock
/// `BagSlotButton_OnClick` (`MainMenuBarBagButtons.lua:15-23`) calls the global `ToggleBag`, then
/// lights the button only for a shown native container frame, so with Bagnon a slot click toggles
/// Bagnon and stays unlit.
#[test]
fn a_bag_slot_click_toggles_bagnon_not_the_native_window() {
    // The install too: stock `IsBagOpen` (`ContainerFrame.lua:212`) answers whether a native
    // window shows; the windows are recycled, so none can be named.
    let root = corpus_and_install_or_skip!();
    let mut s = open_bagnon(&root);

    // An equipped bag behind `CharacterBag1Slot` (bag 2, inventory slot 21): its record (held, as
    // for anything worn; Bagnon colours the bag's slots off `GetItemFamily`,
    // `Bagnon/utility/bagSlotInfo.lua:133-135`), then the item, then the container.
    s.set_item_template(
        4497,
        benilla_ui::script::ItemTemplateView {
            name: "Small Green Pouch".into(),
            quality: 1,
            inventory_type: 18,
            bag_family: 0,
            ..Default::default()
        },
    );
    let mut inv: benilla_ui::script::InventorySlots = Default::default();
    inv[21] = Some(benilla_ui::script::InvSlotView {
        item_id: 4497,
        count: 1,
        quality: 1,
        name: Some("Small Green Pouch".into()),
        link: Some(item_link("ffffffff", 4497, "Small Green Pouch")),
        icon: Some("Interface\\Icons\\INV_Misc_Bag_10_Green".into()),
        ..Default::default()
    });
    s.set_inventory_slots(inv);
    s.set_container(
        2,
        Some(ContainerState {
            bag_family: 0,
            name: Some("Small Green Pouch".into()),
            num_slots: 6,
            slots: Default::default(),
        }),
    );
    s.fire_event("BAG_UPDATE", vec![benilla_ui::script::ScriptValue::Int(2)]);
    s.resolve();

    // Bagnon is open. A click must close it through the `ToggleBag` override the stock handler
    // calls.
    let (x, y) = centre_of(&mut s, "CharacterBag1Slot");
    s.mouse_move(x, y);
    s.mouse_button(x, y, "LeftButton", true);
    s.mouse_button(x, y, "LeftButton", false);
    assert!(
        !bagnon_shown(&s),
        "the slot click must reach Bagnon's ToggleBag override and close its window"
    );
    assert!(
        !super::test_ui::bag_open(&s, 2),
        "the native bag window must NOT open — the click belongs to the addon's override"
    );

    s.mouse_button(x, y, "LeftButton", true);
    s.mouse_button(x, y, "LeftButton", false);
    for _ in 0..2 {
        s.tick(0.1);
    }
    assert!(
        bagnon_shown(&s),
        "the second click re-opens Bagnon through the same override"
    );
    assert!(
        !super::test_ui::bag_open(&s, 2),
        "the native window stays shut on the re-open too"
    );
    assert!(
        !s.eval::<bool>("return CharacterBag1Slot:GetChecked() and true or false")
            .unwrap(),
        "the slot button stays unlit with an addon holding the bags (the ref scan is native-only)"
    );
    let raised = s.errors();
    assert!(
        raised.is_empty(),
        "the click round-trip raised: {raised:#?}"
    );
}

/// Bagnon 2 never lights `MainMenuBarBackpackButton`, and stock `BackpackButton_OnClick`
/// (`MainMenuBarBagButtons.lua:51-56`) ends in `BackpackButton_UpdateChecked`, which scans only the
/// native container frames: with Bagnon holding the bags, the button stays unlit on the `B`
/// binding's bare `ToggleBackpack()` and on every click.
#[test]
fn the_backpack_button_lit_state_with_bagnon_holding_the_bags() {
    benilla_formats::wow_data_or_skip!();
    let root = corpus_or_skip!();
    let mut s = open_bagnon(&root);
    let lit = |s: &UiScript| {
        s.eval::<bool>("return MainMenuBarBackpackButton:GetChecked() and true or false")
            .unwrap()
    };

    assert!(
        !lit(&s),
        "the bare ToggleBackpack() path (the B binding) lights nothing"
    );

    let (x, y) = centre_of(&mut s, "MainMenuBarBackpackButton");
    s.mouse_move(x, y);
    s.mouse_button(x, y, "LeftButton", true);
    s.mouse_button(x, y, "LeftButton", false);
    assert!(
        !bagnon_shown(&s),
        "the click must toggle Bagnon closed through its override"
    );
    assert!(!lit(&s), "closed ⇒ unlit");

    s.mouse_button(x, y, "LeftButton", true);
    s.mouse_button(x, y, "LeftButton", false);
    assert!(bagnon_shown(&s), "the second click re-opens Bagnon");
    assert!(
        !lit(&s),
        "open by click ⇒ unlit: the stock BackpackButton_OnClick tail's native scan is the last \
         word, as on the reference, since the bag bar is the stock file"
    );
    assert!(s.errors().is_empty(), "{:#?}", s.errors());
}
