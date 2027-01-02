//! `talent:` links of the install's own `Talent.dbc` rows through `SetHyperlink`: a warrior's, with
//! no talent state lent, as for another class.

use std::sync::Arc;

use benilla_ui::script::UiScript;
use bevy::prelude::World;

use super::spell_view::build_view;
use super::tests::TestCtx;
use crate::frames::talent::tests::catalogs;

#[test]
fn a_talent_link_of_the_install_reads_as_12340() {
    let Some(spells) = crate::frames::action::real_spells() else {
        return;
    };
    let (talents, _) = catalogs();
    let mut s = UiScript::new().expect("VM");
    crate::ui_host::script::load_ui_for_test(&s, "Interface\\FrameXML\\GlobalStrings.lua");

    // The spell views the fill reads: Improved Heroic Strike's and Deep Wounds' first two ranks
    // and Mortal Strike.
    let mut t = TestCtx::new();
    let mut objects = crate::frames::items::TestObjects::new();
    let objects = objects.get();
    // The views are a level 80 player's with nothing equipped.
    let player = benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
        (benilla_protocol::field::FIELD_UNIT_LEVEL, 80),
    ]));
    let sub_classes = {
        let data = benilla_formats::wow_data().expect("install");
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        benilla_formats::load_item_sub_classes(&mut chain).expect("ItemSubClass.dbc")
    };
    for (talent, rank) in [(124, 0), (124, 1), (135, 0), (121, 0)] {
        let spell = talents.talent_by_id(talent).expect("the talent").ranks[rank];
        let mut ctx = t.ctx_for(&objects, 0, Some(&sub_classes), Some(&player));
        let view = build_view(spell, &spells, &mut ctx).expect("the spell");
        s.set_spell_tooltip(spell, view);
    }
    let mut world = World::new();
    world.insert_resource(spells);
    world.insert_resource(crate::frames::talent::Talents {
        catalog: Arc::new(talents),
    });
    crate::frames::spell_info::seed_spell_info_for_vm(&world, &mut s);

    s.run(
        r#"
        CreateFrame("GameTooltip", "LT")
        LTA = CreateFrame("Frame")
        function hex(c) return math.floor(c * 255 + 0.5) end
        function link(l)
            LT:SetOwner(LTA, "ANCHOR_PRESERVE")
            LT:SetHyperlink(l)
            local out = {}
            for i = 1, LT:NumLines() do
                local left = getglobal("LTTextLeft" .. i)
                local right = getglobal("LTTextRight" .. i):GetText()
                local r, g, b = left:GetTextColor()
                table.insert(out, string.format("%s%s %02x%02x%02x", left:GetText(),
                    right and (" / " .. right) or "", hex(r), hex(g), hex(b)))
            end
            return table.concat(out, "\n")
        end
    "#,
    )
    .unwrap();
    // `a…b` pins a line by its start and end: a description's text, and the range cell.
    let link = |l: &str, want: &[&str]| {
        let text: String = s.eval(&format!("return link(\"{l}\")")).unwrap();
        let got: Vec<&str> = text.lines().collect();
        assert_eq!(got.len(), want.len(), "{l}: {got:#?}");
        for (got, want) in got.iter().zip(want) {
            match want.split_once('…') {
                Some((start, end)) => assert!(
                    got.starts_with(start) && got.ends_with(end),
                    "{l}: {got:?} is not {want:?}"
                ),
                None => assert_eq!(got, want, "{l}"),
            }
        }
    };
    link(
        "talent:124:0",
        &[
            "Improved Heroic Strike ffffff",
            "Rank 1/3 ffffff",
            "Reduces the cost… ffd200",
            "  ffd200",
            "Next rank: ffffff",
            "Reduces the cost… ffd200",
        ],
    );
    link(
        "talent:135:0",
        &[
            "Mortal Strike ffffff",
            "Rank 1/1 ffffff",
            "30 Rage / … ffffff",
            "Instant / 6 sec cooldown ffffff",
            "Requires Melee Weapon ff2020",
            "A vicious strike… ffd200",
        ],
    );
    link(
        "talent:121:-1",
        &[
            "Deep Wounds ffffff",
            "Rank 0/3 ffffff",
            "Requires 2 points in Impale ff2020",
            "Your critical strikes… ffd200",
        ],
    );
    assert!(s.take_errors().is_empty());
}
