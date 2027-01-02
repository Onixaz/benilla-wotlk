//! The dressing room: the `DressUpModel` verbs and `SetUnit`/`RefreshUnit` on a dressing-room
//! pane, each editing the pane's own model inside its call through the lent view, as 12340's do
//! (`0x597e90`, `0x597ed0`, `0x598830`). Order matters: on a closed window `DressUpItemLink`
//! resets, then tries on (`DressUpFrame.lua:2-10`).

use mlua::{Lua, Table, Value};

use super::item_link::{reference_atoi, ItemLinkFields};
use super::item_search::{find_item, ItemQuery};
use super::object::frame_handle_of;
use crate::widget::{FrameHandle, FrameKind};

/// Registry key of the `DressUpModel` method table, its own three; the rest come by the chain.
pub(super) const REG_DRESSUPMODEL_METHODS: &str = "__benilla_dressupmodel_methods";

/// One edit of a dressing-room pane's model.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DressUpIntent {
    /// The copy of the pane's stored, held unit (`SetUnit`, `RefreshUnit`, `Dress` and each show:
    /// `0x5975e0`): the model rebuilt from the unit, dropping every substitution.
    Dress,
    /// `Undress()`: bodyslots `0..0xc` and both hand lanes cleared, worn and tried-on alike
    /// (`0x597bc7`, `0x597bfa`, `0x597c35`).
    Undress,
    /// `TryOn(item)`: the item in its `InventoryType`'s slot, with no class, level or proficiency
    /// check, and the enchant ids a link names, the first with a visual glowing an item with no
    /// visual of its own (`0x597fc0`).
    TryOn(u32, [i32; 4]),
}

/// The pane's model edited now through the lent view; with none lent, as a VM outside the app has, there is no model to edit. The pane's stored unit guid rides along so the try-on's dual-wield read can gate on it (`0x5984ee`).
fn dress(lua: &Lua, pane: FrameHandle, intent: DressUpIntent) {
    let unit = lua
        .app_data_ref::<crate::script::ModelCell>()
        .and_then(|m| match &m.arena.frame(pane)?.kind_state {
            crate::widget::KindState::Model(m) => m.unit_guid,
            _ => None,
        });
    super::write_live(|l| l.dress_up(pane, intent, unit));
}

/// The copy of a stored, held unit landing on a `DressUpModel` (the setter's `0x5975e0` from
/// `SetUnit`, `RefreshUnit` and `Dress`, or the show's at `0x5978ab`): its `SetModel` (`0x5989e0`)
/// builds a new outfit from the unit, so every try-on and undress goes. The show's runs inside the
/// show call, before the base show (`0x5978b3`) and so before `OnShow`: `DressUpItemLink`'s
/// `ShowUIPanel`, `SetUnit` and `TryOn` keep their order. Other model kinds have no outfit.
pub(super) fn redress(lua: &Lua, h: FrameHandle) {
    let is_dressup = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data")
        .arena
        .frame(h)
        .is_some_and(|f| f.kind == FrameKind::DressUpModel);
    if is_dressup {
        dress(lua, h, DressUpIntent::Dress);
    }
}

/// `TryOn`'s string forms: `None` is the refusal.
fn try_on_text(lua: &Lua, text: &str) -> Option<DressUpIntent> {
    if text.contains("item:") {
        let (id, f) = ItemLinkFields::parse(text)?;
        return Some(DressUpIntent::TryOn(id, enchant_ids(&f)));
    }
    if let Some(at) = text.find("enchant:") {
        let spell = u32::try_from(reference_atoi(&text[at + 8..])).ok()?;
        let source = crate::script::model_mut_of(lua).spell_info.clone()?;
        let e = source.spell_stat_effects(spell)?;
        let product = (e.attributes & 0x20 != 0 && e.item_type != 0).then_some(e.item_type)?;
        return Some(DressUpIntent::TryOn(product, [0; 4]));
    }
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    let held = find_item(&model, &ItemQuery::Name(text.to_string()), 0)?;
    let fields = held.link_fields().unwrap_or_default();
    Some(DressUpIntent::TryOn(held.item_id, enchant_ids(&fields)))
}

fn enchant_ids(f: &ItemLinkFields) -> [i32; 4] {
    f.enchant_slots().map(|(_, id)| id)
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let m = lua.create_table()?;

    m.set(
        "Undress",
        lua.create_function(|lua, this: Table| {
            dress(lua, frame_handle_of(lua, &this)?, DressUpIntent::Undress);
            Ok(())
        })?,
    )?;

    // The Reset button (`DressUpFrame.xml:182`): the setter on the stored guid (`0x597ed0` →
    // `0x5977e0` at `0x597f0b`), as `RefreshUnit`.
    m.set(
        "Dress",
        lua.create_function(|lua, this: Table| super::modelframe::run_setter(lua, &this))?,
    )?;

    // TryOn(itemID | "link" | "name") (`0x598830`): a number is the item id, an `item:` link its
    // item with the enchants it names, an `enchant:` link the product of its trade-skill spell and
    // a name an item the player holds; anything else answers ERR_NOT_EQUIPPABLE.
    m.set(
        "TryOn",
        lua.create_function(|lua, (this, item): (Table, Value)| {
            let h = frame_handle_of(lua, &this)?;
            // `lua_isnumber` first, so a digit string is an id, then `_ftol2` (`0x59887f`): its
            // dword is the id asked for, so a negative is an id past 2^31 and NaN or a number past
            // the i32 range is 0x8000_0000.
            if let Some(n) = lua.coerce_number(item.clone())? {
                let id = super::binding_abi::ftol(n) as u32;
                if id != 0 {
                    dress(lua, h, DressUpIntent::TryOn(id, [0; 4]));
                }
                return Ok(());
            }
            let intent = match &item {
                Value::String(s) => try_on_text(lua, &s.to_string_lossy()),
                _ => None,
            };
            match intent {
                Some(intent) => dress(lua, h, intent),
                None => crate::script::ui_errors::show_now(lua, "ERR_NOT_EQUIPPABLE"),
            }
            Ok(())
        })?,
    )?;

    lua.set_named_registry_value(REG_DRESSUPMODEL_METHODS, m)
}

#[cfg(test)]
mod tests {
    use super::DressUpIntent;
    use crate::script::UiScript;

    fn room() -> UiScript {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s.run(r#"dm = CreateFrame("DressUpModel", "DM", UIParent)"#)
            .unwrap();
        s
    }

    #[test]
    fn a_dress_up_model_is_a_player_model_plus_three_and_the_chain_runs_one_way() {
        let s = room();
        s.run(r#"pm = CreateFrame("PlayerModel", "PMOnly", UIParent)"#)
            .unwrap();
        for verb in [
            "TryOn",
            "Dress",
            "Undress",
            "SetUnit",
            "RefreshUnit",
            "SetRotation",
            "SetCamera",
        ] {
            assert_eq!(
                s.eval::<String>(&format!("return type(DM.{verb})"))
                    .unwrap(),
                "function",
                "DressUpModel answers {verb}"
            );
        }
        for verb in ["TryOn", "Dress", "Undress"] {
            assert_eq!(
                s.eval::<String>(&format!("return type(PMOnly.{verb})"))
                    .unwrap(),
                "nil",
                "a PlayerModel must NOT answer {verb}"
            );
        }
        assert_eq!(
            s.eval::<String>("return DM:GetObjectType()").unwrap(),
            "DressUpModel"
        );
        for t in ["DressUpModel", "PlayerModel", "Model", "Frame", "Region"] {
            assert!(
                s.eval::<bool>(&format!("return DM:IsObjectType(\"{t}\") == 1"))
                    .unwrap(),
                "IsObjectType({t})"
            );
        }
    }

    /// A number is `_ftol2` (`0x59887f`) and its dword the id asked for: NaN and every number past
    /// the i32 range ask for 0x8000_0000, a negative for the id 2^32 above it, where a 64-bit
    /// truncation asked for 2^31 + 5 as itself and dropped the rest.
    #[test]
    fn try_on_takes_12340s_ftol_id() {
        let mut s = room();
        s.set_unit_guids(&crate::script::UnitGuids {
            player: 10,
            ..Default::default()
        });
        let mut loan_v = crate::script::live::TestView::default();
        loan_v.unit_model_alphas.insert(10, 1.0);
        crate::script::live::lending(&mut loan_v, || {
            s.run(
                "DM:TryOn(117.9) DM:TryOn('0x75') DM:TryOn(2 ^ 31 + 5) DM:TryOn(2 ^ 32 + 117) \
                 DM:TryOn(0 / 0) DM:TryOn(-5) DM:TryOn(0.5)",
            )
            .unwrap();
            let asked = crate::script::live::test_view(|v| std::mem::take(&mut v.dressup))
                .into_iter()
                .map(|(_, i)| i)
                .collect::<Vec<_>>();
            assert_eq!(
                asked,
                [117, 117, 0x8000_0000, 0x8000_0000, 0x8000_0000, 0xffff_fffb]
                    .map(|id| DressUpIntent::TryOn(id, [0; 4]))
                    .to_vec(),
                "0.5 is id 0, which asks for nothing"
            );
        });
    }

    /// Stock `DressUpItemLink` passes the link itself: a digit string is an id, a link its item's,
    /// and nothing it can read answers ERR_NOT_EQUIPPABLE (`0x598830`); each edit reaches the lent
    /// view inside its own call, naming its pane.
    #[test]
    fn the_verbs_edit_the_pane_in_their_call_and_try_on_reads_its_argument_like_the_client() {
        let mut s = room();
        s.set_unit_guids(&crate::script::UnitGuids {
            player: 10,
            ..Default::default()
        });
        let mut loan_v = crate::script::live::TestView::default();
        // The player is held, so the copies find it (`0x597823`).
        loan_v.unit_model_alphas.insert(10, 1.0);
        crate::script::live::lending(&mut loan_v, || {
            let edits = || {
                crate::script::live::test_view(|v| std::mem::take(&mut v.dressup))
                    .into_iter()
                    .map(|(_, i)| i)
                    .collect::<Vec<_>>()
            };
            s.run(r#"DM:TryOn(117)"#).unwrap();
            assert_eq!(
                edits(),
                vec![DressUpIntent::TryOn(117, [0; 4])],
                "the edit lands before the call returns"
            );
            s.run(
                r#"
            DM:SetUnit("player")
            DM:TryOn("117")
            DM:TryOn(1234.7)
            DM:Undress()
            DM:RefreshUnit()
            DM:Dress()
            DM:TryOn("|cffffffff|Hitem:117|h[Tough Jerky]|h|r")
            DM:TryOn(0)
            DM:TryOn(nil)
            DM:TryOn(-5)
            "#,
            )
            .unwrap();
            assert_eq!(
                edits(),
                vec![
                    DressUpIntent::Dress,
                    DressUpIntent::TryOn(117, [0; 4]),
                    DressUpIntent::TryOn(1234, [0; 4]),
                    DressUpIntent::Undress,
                    DressUpIntent::Dress,
                    DressUpIntent::Dress,
                    DressUpIntent::TryOn(117, [0; 4]),
                    // -5 is `_ftol2`'s dword 2^32 - 5 (`0x59887f`), an id like any other.
                    DressUpIntent::TryOn(0xffff_fffb, [0; 4]),
                ]
            );
            assert_eq!(
                s.take_shown(),
                vec!["ERR_NOT_EQUIPPABLE"],
                "the nil argument"
            );
            // The same two PlayerModel verbs on a paper-doll pane edit nothing.
            s.run(r#"pm = CreateFrame("PlayerModel", "PMOnly", UIParent) pm:SetUnit("player") pm:RefreshUnit()"#)
            .unwrap();
            assert!(edits().is_empty());
            // Two panes are two models: each edit names its own.
            s.run(r#"dm2 = CreateFrame("DressUpModel", "DM2", UIParent) DM2:Dress()"#)
                .unwrap();
            assert!(
                edits().is_empty(),
                "Dress with no stored unit copies nothing"
            );
            s.run(r#"DM2:SetUnit("player")"#).unwrap();
            let _ = edits();
            s.run("DM:Dress() DM2:Dress()").unwrap();
            let panes: Vec<_> = crate::script::live::test_view(|v| std::mem::take(&mut v.dressup));
            assert_eq!(panes.len(), 2);
            assert_ne!(panes[0].0, panes[1].0, "each pane is its own model");
            // Its yaw is its own facing, read by name like every other pane's.
            s.run("DM:SetRotation(0.61)").unwrap();
            assert!((s.model_pane_facing("DM") - 0.61).abs() < 1e-6);
        });
    }

    /// Each edit carries the pane's stored unit guid (`+0x368`): none before `SetUnit`, and the
    /// unit's guid after, which the try-on's dual-wield read gates on (`0x5984ee`).
    #[test]
    fn each_edit_carries_the_panes_stored_unit_guid() {
        let mut s = room();
        s.set_unit_guids(&crate::script::UnitGuids {
            player: 10,
            party: [11, 0, 0, 0],
            ..Default::default()
        });
        let mut loan_v = crate::script::live::TestView::default();
        loan_v.unit_model_alphas.insert(10, 1.0);
        loan_v.unit_model_alphas.insert(11, 1.0);
        crate::script::live::lending(&mut loan_v, || {
            let units = || crate::script::live::test_view(|v| std::mem::take(&mut v.dressup_units));
            s.run("DM:TryOn(117)").unwrap();
            assert_eq!(units(), vec![None]);
            s.run("DM:SetUnit('party1')").unwrap();
            let _ = units();
            s.run("DM:TryOn(117)").unwrap();
            assert_eq!(units(), vec![Some(11)]);
        });
    }

    /// The show override (`0x597870`): a `DressUpModel` not yet visible with a stored unit builds a
    /// new outfit from it (`0x5978ab` → `0x5975e0` → `0x5989e0`), as `Dress` does, inside the show
    /// call and before `OnShow`; a show that reaches a visible pane, or a pane with no unit, edits
    /// nothing. The unit is the guid `SetUnit` stored (`0x5977f3`): a later `SetUnit` whose token
    /// names nobody changes nothing (`0x597945`), and the show and `RefreshUnit` copy the stored
    /// unit (`0x59787c`, `0x597b28`).
    #[test]
    fn each_show_of_a_dress_up_pane_dresses_it_again_from_its_unit_before_its_on_show() {
        let mut s = room();
        // A parent of its own, which the bare VM has no `UIParent` for.
        s.run(r#"Root = CreateFrame("Frame", "Root") DM:SetParent(Root)"#)
            .unwrap();
        s.set_unit_guids(&crate::script::UnitGuids {
            player: 10,
            ..Default::default()
        });
        let mut loan_v = crate::script::live::TestView::default();
        // The player is held, so the copies find it (`0x597823`).
        loan_v.unit_model_alphas.insert(10, 1.0);
        crate::script::live::lending(&mut loan_v, || {
            let edits = || {
                crate::script::live::test_view(|v| std::mem::take(&mut v.dressup))
                    .into_iter()
                    .map(|(_, i)| i)
                    .collect::<Vec<_>>()
            };
            s.run("DM:Hide() DM:Show()").unwrap();
            assert!(edits().is_empty(), "no unit set: nothing to copy");

            s.run(r#"DM:SetUnit("player") DM:TryOn(117)"#).unwrap();
            assert_eq!(
                edits(),
                vec![DressUpIntent::Dress, DressUpIntent::TryOn(117, [0; 4])]
            );

            // A try-on on the hidden pane edits its model; the next show drops it.
            s.run("DM:Hide() DM:TryOn(118) DM:Show()").unwrap();
            assert_eq!(
                edits(),
                vec![DressUpIntent::TryOn(118, [0; 4]), DressUpIntent::Dress]
            );

            // The parent's show reaches the pane (the interface toggled off and on).
            s.run("Root:Hide() Root:Show()").unwrap();
            assert_eq!(edits(), vec![DressUpIntent::Dress]);

            // Already visible: no show edge, no rebuild.
            s.run("DM:Show() Root:Show()").unwrap();
            assert!(edits().is_empty());

            // The rebuild comes before `OnShow`, so a try-on made there stays.
            s.run(
                r#"DM:SetScript("OnShow", function(self) self:TryOn(119) end)
                   DM:Hide() DM:Show()"#,
            )
            .unwrap();
            assert_eq!(
                edits(),
                vec![DressUpIntent::Dress, DressUpIntent::TryOn(119, [0; 4])]
            );

            // A token that names nobody stores nothing and edits nothing (`0x597943`-`0x597945`):
            // the pane keeps the unit it stored, and the next show copies that one
            // (`0x59787c`-`0x5978ab`).
            s.run(r#"DM:TryOn(118) DM:SetUnit("party1")"#).unwrap();
            assert_eq!(
                edits(),
                vec![DressUpIntent::TryOn(118, [0; 4])],
                "the SetUnit drops no try-on"
            );
            s.run("DM:Hide() DM:Show()").unwrap();
            assert_eq!(
                edits(),
                vec![DressUpIntent::Dress, DressUpIntent::TryOn(119, [0; 4])],
                "the stored player's outfit, then OnShow's"
            );
            s.run("DM:RefreshUnit()").unwrap();
            assert_eq!(
                edits(),
                vec![DressUpIntent::Dress],
                "RefreshUnit copies the stored unit"
            );

            // The stored unit out of view: the copies' lookup misses (`0x597823`, `0x5978a6`).
            crate::script::live::test_view(|v| v.unit_model_alphas.clear());
            s.run("DM:Hide() DM:Show()").unwrap();
            assert_eq!(
                edits(),
                vec![DressUpIntent::TryOn(119, [0; 4])],
                "the show copies nothing, OnShow's try-on lands"
            );
            s.run("DM:Dress() DM:RefreshUnit()").unwrap();
            assert!(edits().is_empty(), "nor does the setter");
        });
    }

    /// The copy's two model tests (`0x5975e0`): every kind needs the unit's world model
    /// (`0x617a60` → `0x5975f8`), and a `DressUpModel` also its native display's model, which its
    /// getter builds (`0x597e10`, null → `0x597610`). Either one missing, no caller of the copy
    /// (`SetUnit`, `RefreshUnit`, `Dress`, the show) sends a redress or takes the unit's alpha; a
    /// `PlayerModel`'s and a `TabardModel`'s getter takes the world model (`0x5975b0`), so their
    /// native display is never read.
    #[test]
    fn a_dress_up_pane_copies_only_a_unit_whose_native_display_and_world_model_are_there() {
        let mut s = room();
        s.set_unit_guids(&crate::script::UnitGuids {
            player: 10,
            ..Default::default()
        });
        s.run(r#"pm = CreateFrame("PlayerModel", "PM", UIParent) tm = CreateFrame("TabardModel", "TM", UIParent)"#)
            .unwrap();
        let mut loan_v = crate::script::live::TestView::default();
        crate::script::live::lending(&mut loan_v, || {
            let edits = || {
                crate::script::live::test_view(|v| std::mem::take(&mut v.dressup))
                    .into_iter()
                    .map(|(_, i)| i)
                    .collect::<Vec<_>>()
            };
            let byte = |s: &UiScript, pane: &str| {
                (s.eval::<f64>(&format!("return {pane}:GetAlpha()")).unwrap() * 255.0).round()
                    as u32
            };
            // Each caller of the copy, on the dressing room, with the script's alpha set first.
            let callers = |s: &mut UiScript| {
                let mut seen = Vec::new();
                for (name, chunk) in [
                    ("SetUnit", r#"DM:SetUnit("player")"#),
                    ("RefreshUnit", "DM:RefreshUnit()"),
                    ("Dress", "DM:Dress()"),
                    ("show", "DM:Hide() DM:Show()"),
                ] {
                    s.run("DM:SetAlpha(0.5)").unwrap();
                    s.run(chunk).unwrap();
                    seen.push((name, edits(), byte(s, "DM")));
                }
                seen
            };
            let copied = |name| (name, vec![DressUpIntent::Dress], 51);
            let none = |name| (name, vec![], 127);
            let names = ["SetUnit", "RefreshUnit", "Dress", "show"];

            // Both there: every caller copies, the alpha and the outfit.
            crate::script::live::test_view(|v| {
                v.unit_model_alphas.insert(10, 51.0 / 255.0);
            });
            assert_eq!(callers(&mut s), names.map(copied).to_vec(), "both models");

            // The world model there, the native display with none: the getter is null.
            crate::script::live::test_view(|v| {
                v.unit_native_unmodelled.insert(10);
            });
            assert_eq!(callers(&mut s), names.map(none).to_vec(), "no native model");

            // The native display's model there, no world model: the copy is deferred.
            crate::script::live::test_view(|v| {
                v.unit_native_unmodelled.clear();
                v.unit_model_alphas.clear();
            });
            assert_eq!(callers(&mut s), names.map(none).to_vec(), "no world model");

            // A PlayerModel needs only the world model: a native display with none still copies.
            crate::script::live::test_view(|v| {
                v.unit_model_alphas.insert(10, 51.0 / 255.0);
                v.unit_native_unmodelled.insert(10);
            });
            s.run(r#"pm:SetAlpha(0.5) pm:SetUnit("player")"#).unwrap();
            assert_eq!(byte(&s, "pm"), 51, "the PlayerModel's setter copies");
            s.run("pm:SetAlpha(0.5) pm:Hide() pm:Show()").unwrap();
            assert_eq!(byte(&s, "pm"), 51, "and its show");
            // A TabardModel's getter is the PlayerModel's too (`0x5975b0` at slot `+0xfc`,
            // `0xa14a6c`).
            s.run(r#"tm:SetAlpha(0.5) tm:SetUnit("player")"#).unwrap();
            assert_eq!(byte(&s, "tm"), 51, "the TabardModel's setter copies");
            s.run("tm:SetAlpha(0.5) tm:Hide() tm:Show()").unwrap();
            assert_eq!(byte(&s, "tm"), 51, "and its show");
            crate::script::live::test_view(|v| v.unit_model_alphas.clear());
            s.run("pm:SetAlpha(0.5) pm:RefreshUnit()").unwrap();
            assert_eq!(byte(&s, "pm"), 127, "with no world model it copies nothing");
            s.run("tm:SetAlpha(0.5) tm:RefreshUnit()").unwrap();
            assert_eq!(byte(&s, "tm"), 127, "nor into a TabardModel");
            assert!(edits().is_empty(), "neither ever redresses");
        });
    }

    /// `IsDressableItem` (`0x517530`): a cached template with an InventoryType, or a recipe whose
    /// product is one, by id, link or cached name; nil otherwise.
    #[test]
    fn is_dressable_item_reads_the_template_or_the_recipe_product() {
        let mut s = room();
        let template = |inventory_type, recipe_creates| crate::script::ItemTemplateView {
            inventory_type,
            recipe_creates,
            ..Default::default()
        };
        s.set_item_template(
            7000,
            crate::script::ItemTemplateView {
                name: "Old Loop".into(),
                ..template(11, 0)
            },
        );
        s.set_item_template(7001, template(0, 7000));
        s.set_item_template(7002, template(0, 9999));
        s.set_item_template(7003, template(0, 0));
        assert!(s
            .eval::<bool>(
                r#"return IsDressableItem(7000) == 1 and IsDressableItem(7001) == 1
                    and IsDressableItem(7002) == nil and IsDressableItem(7003) == nil
                    and IsDressableItem(9999) == nil
                    and IsDressableItem("|cffa335ee|Hitem:7000:0:0:0|h[Old Loop]|h|r") == 1
                    and IsDressableItem("Old Loop") == nil and IsDressableItem("Nobody") == nil"#
            )
            .unwrap());
        assert!(
            s.take_item_stat_asks().is_empty(),
            "both reads pass no callback (`0x517530`): a miss asks nothing"
        );
    }

    /// `IsDressableItem` reads a number with `is-number` and `lua_tointeger` (`0x517546`,
    /// `0x517555`): a numeric string is an id, a fraction rounds half to even, and anything past
    /// the i32 range is 0x80000000. The old read truncated, kept the low 32 bits of a 64-bit cast
    /// and looked a numeric string up as a name.
    #[test]
    fn is_dressable_item_reads_its_number_with_lua_tointeger() {
        let mut s = room();
        let template = |inventory_type, recipe_creates| crate::script::ItemTemplateView {
            inventory_type,
            recipe_creates,
            ..Default::default()
        };
        s.set_item_template(7000, template(11, 0));
        s.set_item_template(7001, template(0, 7000));
        s.set_item_template(7002, template(0, 0));
        s.run(
            r#"
            assert(IsDressableItem("7000") == 1, "a numeric string is an id")
            assert(IsDressableItem(" 7001 ") == 1, "with spaces too")
            assert(IsDressableItem(7000.6) == 1 and IsDressableItem(7000.4) == 1)
            assert(IsDressableItem(6999.6) == 1, "rounds up to 7000")
            assert(IsDressableItem(7001.5) == nil, "half to even: 7002")
            assert(IsDressableItem(7000.5) == 1, "half to even: 7000")
            assert(IsDressableItem(2 ^ 32 + 7000) == nil, "past i32 is 0x80000000")
            assert(IsDressableItem(-(2 ^ 32) + 7000) == nil)
            "#,
        )
        .unwrap();
    }
}
