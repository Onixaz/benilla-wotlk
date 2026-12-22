//! Region protection: explicit XML protection and the parent/anchor dependencies it protects.

use std::collections::HashSet;

use mlua::{Lua, Table};

use crate::script::binding_abi::flag;
use crate::script::region_map::{set_shared, Side};
use crate::script::ModelCell;

/// The protected ids, kept until a write that can change them moves `protection_epoch`, as 12340
/// keeps each node's protection in flags at `+0x40` and re-derives it only when marked stale
/// (`0x489bb0`). Under test each answer is checked against a fresh derivation, which catches a
/// protection input written without moving the epoch.
#[derive(Default)]
pub(crate) struct Cache {
    epoch: Option<u64>,
    protected: HashSet<u32>,
}

impl Cache {
    pub(crate) fn contains(&mut self, model: &ModelCell, id: u32) -> bool {
        if self.epoch != Some(model.protection_epoch) {
            self.protected = derive(model);
            self.epoch = Some(model.protection_epoch);
        } else if cfg!(test) {
            assert_eq!(
                self.protected,
                derive(model),
                "a protection input moved without `Model::touch_protection`"
            );
        }
        self.protected.contains(&id)
    }

    /// Whether the set derived at `epoch` is current and leaves `id` out.
    pub(crate) fn unprotected_at(&self, epoch: u64, id: u32) -> bool {
        self.epoch == Some(epoch) && !self.protected.contains(&id)
    }
}

/// Every protected id: the explicitly protected frames, and what they climb to.
fn derive(model: &ModelCell) -> HashSet<u32> {
    let mut protected = HashSet::new();
    let mut pending: Vec<u32> = model
        .protected_frames
        .iter()
        .filter(|h| model.arena.frame(**h).is_some())
        .filter_map(|h| model.frame_to_id.get(h).copied())
        .collect();
    // `0x489bb0`: a region is protected by a protected child frame (`0x491350`; a region has
    // none, `0x4899f0`) or a protected dependent (`0x489b50`), one anchored to it. So protection
    // climbs to the parent and to every anchor target, never region to owner.
    while let Some(id) = pending.pop() {
        if !protected.insert(id) {
            continue;
        }
        if let Some(h) = model.id_to_frame.get(&id) {
            if let Some(parent) = model.arena.frame(*h).and_then(|f| f.parent) {
                pending.extend(model.frame_to_id.get(&parent).copied());
            }
            if let Some(input) = model.layout_inputs.get(h) {
                pending.extend(input.anchors.iter().map(|a| a.relative_to));
            }
        } else if let Some(rh) = model.id_to_region.get(&id) {
            if let Some(data) = model.region_data.get(rh) {
                pending.extend(data.anchors.iter().map(|a| a.relative_to));
            }
        }
    }
    protected
}

pub(in crate::script) fn install(lua: &Lua, methods: &Table, side: Side) -> mlua::Result<()> {
    // IsProtected (`0x49cad0`): effective and explicit protection (`0x10000`), each 1 or nil.
    set_shared(lua, methods, side, "IsProtected", |lua, this: Table| {
        let id = super::decode_id(&this)?;
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model");
        let explicit = model
            .id_to_frame
            .get(&id)
            .is_some_and(|h| model.protected_frames.contains(h));
        let effective = model.protection_cache.borrow_mut().contains(&model, id);
        Ok((flag(effective), flag(explicit)))
    })?;
    // CanChangeProtectedState (`0x49cb60`): 1 unless protected while protected actions are barred,
    // the flag `InCombatLockdown` reads too.
    set_shared(
        lua,
        methods,
        side,
        "CanChangeProtectedState",
        |lua, this: Table| {
            let id = super::decode_id(&this)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model");
            let allowed = model.protected_actions_allowed;
            let protected = model.protection_cache.borrow_mut().contains(&model, id);
            Ok(flag(allowed || !protected))
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::script::UiScript;

    fn script() -> UiScript {
        let s = UiScript::new().unwrap();
        let doc = crate::framexml::parse(
            r#"<Ui><Frame name="ProtectedTemplate" virtual="true" protected="true"/></Ui>"#,
        )
        .unwrap();
        let report = crate::loader::load(&s, &doc, &|_| None);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        s
    }

    #[test]
    fn protection_distinguishes_explicit_frames_from_their_dependencies() {
        let s = script();
        s.run(
            r#"
            Parent = CreateFrame("Frame")
            Target = CreateFrame("Frame")
            Header = CreateFrame("Frame", nil, Parent, "ProtectedTemplate")
            Header:SetPoint("CENTER", Target)
            Child = CreateFrame("Frame", nil, Header)
            local a,b = Header:IsProtected(); assert(a == 1 and b == 1)
            local a,b = Parent:IsProtected(); assert(a == 1 and b == nil)
            local a,b = Target:IsProtected(); assert(a == 1 and b == nil)
            local a,b = Child:IsProtected(); assert(a == nil and b == nil)
            -- RestrictedFrames.lua queries a surrogate carrying the same engine identity.
            local surrogate = setmetatable({[0]=Header[0]}, getmetatable(Header))
            local a,b = surrogate:IsProtected(); assert(a == 1 and b == 1)
            Header:ClearAllPoints()
            assert(Target:IsProtected() == nil)
            Header:SetParent(nil)
            assert(Parent:IsProtected() == nil)
            assert(Header:IsProtected() == 1)
            "#,
        )
        .unwrap();
        let epoch = s.visual_epoch();
        s.run("for i=1,20 do Header:IsProtected(); Target:IsProtected() end")
            .unwrap();
        assert_eq!(s.visual_epoch(), epoch);
    }

    /// A texture a protected frame anchors to is protected; its owner is not, as a region is no
    /// child frame of it.
    #[test]
    fn a_region_anchor_transmits_protection_and_clearing_it_releases_the_target() {
        let s = script();
        s.run(
            r#"
            local owner = CreateFrame("Frame")
            local target = owner:CreateTexture()
            local header = CreateFrame("Frame", nil, nil, "ProtectedTemplate")
            header:SetPoint("CENTER", target)
            local a,b = target:IsProtected(); assert(a == 1 and b == nil)
            assert(owner:IsProtected() == nil)
            assert(target.IsProtected == owner.IsProtected)
            header:ClearAllPoints()
            assert(target:IsProtected() == nil and owner:IsProtected() == nil)
            "#,
        )
        .unwrap();
    }

    /// Moving a node the warm set holds unprotected keeps the set; moving a protected one, explicit
    /// or by a dependent, re-derives it. Each query between writes runs the test-only check
    /// against a fresh derivation.
    #[test]
    fn a_move_re_derives_protection_only_when_the_moved_node_is_protected() {
        let s = script();
        s.run(
            r#"
            A = CreateFrame("Frame"); B = CreateFrame("Frame"); C = CreateFrame("Frame")
            Header = CreateFrame("Frame", nil, nil, "ProtectedTemplate")
            Header:SetPoint("CENTER", A)
            assert(A:IsProtected() == 1 and B:IsProtected() == nil)
            -- Unprotected movers: nothing they leave or reach changes.
            Plain = CreateFrame("Frame")
            Plain:SetPoint("CENTER", A); assert(A:IsProtected() == 1)
            Plain:ClearAllPoints(); Plain:SetPoint("CENTER", B); assert(B:IsProtected() == nil)
            Plain:SetParent(C); assert(C:IsProtected() == nil)
            Plain:SetPoint("CENTER", Header); assert(Plain:IsProtected() == nil)
            -- A node protected by a dependent carries it on when it moves.
            Middle = CreateFrame("Frame")
            Header:ClearAllPoints(); Header:SetPoint("CENTER", Middle)
            assert(Middle:IsProtected() == 1 and A:IsProtected() == nil)
            Middle:SetPoint("CENTER", B); assert(B:IsProtected() == 1)
            Middle:ClearAllPoints(); assert(B:IsProtected() == nil)
            -- And a node protected by a child, when it is reparented.
            Grand = CreateFrame("Frame"); Other = CreateFrame("Frame")
            Mid = CreateFrame("Frame", nil, Grand)
            Kid = CreateFrame("Frame", nil, Mid, "ProtectedTemplate")
            assert(Grand:IsProtected() == 1 and Other:IsProtected() == nil)
            Mid:SetParent(Other)
            assert(Grand:IsProtected() == nil and Other:IsProtected() == 1)
            Header:ClearAllPoints(); assert(Middle:IsProtected() == nil)
            "#,
        )
        .unwrap();
    }

    #[test]
    fn combat_gates_protected_state_changes_but_not_ordinary_frames() {
        let mut s = script();
        s.run(
            r#"
            Header = CreateFrame("Frame", nil, nil, "ProtectedTemplate")
            Plain = CreateFrame("Frame")
            assert(Header:CanChangeProtectedState() == 1)
            "#,
        )
        .unwrap();
        s.set_regen_enabled(false);
        s.run(
            r#"
            assert(Header:CanChangeProtectedState() == nil)
            assert(Plain:CanChangeProtectedState() == 1)
            "#,
        )
        .unwrap();
        s.set_regen_enabled(true);
        assert_eq!(
            s.eval::<i64>("return Header:CanChangeProtectedState()")
                .unwrap(),
            1
        );
    }
}
