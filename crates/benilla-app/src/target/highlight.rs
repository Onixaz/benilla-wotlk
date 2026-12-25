//! The mouseover and target model brighten, the reference's per-model highlight emissive.
//!
//! The reference sets it on a change, not per frame: the highlight set and clear keep a per-object
//! reason mask (bit 0 target, bit 1 mouseover), and the glow drops when the last reason clears. The
//! set samples the scene's committed ambient into the model, and every batch adds it before the
//! final clamp (`c29`), lit or unlit, attachments included; `0xff404040` is only the fallback
//! before a map's light loads.
//!
//! benilla carries the flag in bit 31 of the per-instance `MeshTag` (`benilla_world::mesh_tag`),
//! and `wow_model.wgsl` adds the scene ambient when it is set.

use bevy::mesh::MeshTag;
use bevy::prelude::*;

use benilla_world::mesh_tag::HIGHLIGHT_BIT;

use super::{go_is_nearest, Hovered, HoveredObject, Selection};

/// `unitHighlights` (`[0xbd09dc]`, default "1"): on, the brighten stays while the UI is hidden.
#[derive(Resource)]
pub(crate) struct UnitHighlights(pub(crate) bool);

impl Default for UnitHighlights {
    fn default() -> Self {
        Self(true)
    }
}

/// The bit's only writer: ORs [`HIGHLIGHT_BIT`] onto every part of the hovered and targeted roots
/// and clears it on roots that left the set, the reason mask collapsed to set membership. Runs in
/// PostUpdate, after the Update writers that overwrite the whole tag. The mouseover reason covers
/// any hoverable object, so a GameObject lights like a unit, through the click's nearer-pick.
pub(super) fn apply_highlight(
    hovered: Res<Hovered>,
    hovered_go: Res<HoveredObject>,
    selection: Res<Selection>,
    stores: Query<&crate::net::ObjectStore>,
    templates: Option<Res<crate::go_templates::GameObjectTemplates>>,
    destructibles: Option<Res<crate::entities::destructible::Destructibles>>,
    doodad_props: Query<(), With<crate::entities::WmoDoodadProp>>,
    children: Query<&Children>,
    mut tags: Query<&mut MeshTag>,
    mut was_lit: Local<Vec<Entity>>,
    (world_ui, unit_highlights): (Res<crate::ui_script::WorldUiShown>, Res<UnitHighlights>),
) {
    // Both reasons are set while the UI shows or `unitHighlights` is on (`0x51f84a`, `0x524d1b`),
    // and re-tested when either moves (`0x513cf0`).
    let lit = world_ui.0 || unit_highlights.0;
    // A GameObject's own suppression check runs for the mouseover and the target reason alike, and
    // a suppressed one sets no glow (`0x743c70`, `0x70ca90`); a unit or a corpse is never gated.
    let allowed = |e: Entity, guid: Option<u64>| {
        let Some(guid) = guid.filter(|&g| benilla_protocol::guid::is_gameobject(g)) else {
            return true;
        };
        stores.get(e).map_or(true, |store| {
            crate::entities::destructible::highlight_allowed(
                store,
                templates.as_deref().and_then(|t| t.get(guid)),
                destructibles.as_deref(),
            )
        })
    };
    // `any`, not `target`: a hovered corpse also holds the brighten off a farther GameObject.
    let go_pick = hovered_go
        .target
        .filter(|_| hovered.any().is_none() || go_is_nearest(&hovered, &hovered_go));
    // A suppressed GameObject still holds the mouseover, so a unit behind it stays dark.
    let unit_hover = hovered.target.filter(|_| go_pick.is_none());
    // A hovered corpse brightens too: the mouseover brighten runs before the publisher's type
    // switch. Gated like its name plate: a bone pile with nothing to take publishes no mouseover.
    let corpse_hover = hovered
        .corpse
        .filter(|_| go_pick.is_none())
        .filter(|e| stores.get(*e).is_ok_and(super::corpse_mouseover_eligible));
    let go = go_pick.filter(|&e| allowed(e, hovered_go.guid));
    let target = selection.target.filter(|&e| allowed(e, selection.guid));
    let mut want: Vec<Entity> = Vec::new();
    for root in [unit_hover, corpse_hover, go, target]
        .into_iter()
        .flatten()
        .filter(|_| lit)
    {
        if !want.contains(&root) {
            want.push(root);
        }
    }
    for &root in was_lit.iter() {
        if !want.contains(&root) {
            set_bit(root, false, &doodad_props, &children, &mut tags);
        }
    }
    // Every frame, not on change: the Update writers overwrite the whole tag without the bit.
    for &root in &want {
        set_bit(root, true, &doodad_props, &children, &mut tags);
    }
    *was_lit = want;
}

/// Sets or clears the bit on `root` and every descendant `MeshTag`, attachments included, stopping
/// at [`WmoDoodadProp`] subtrees so a hovered WMO GameObject brightens only its WMO groups
/// (`0x7964a0`).
fn set_bit(
    root: Entity,
    on: bool,
    doodad_props: &Query<(), With<crate::entities::WmoDoodadProp>>,
    children: &Query<&Children>,
    tags: &mut Query<&mut MeshTag>,
) {
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        if doodad_props.contains(e) {
            continue;
        }
        if let Ok(mut tag) = tags.get_mut(e) {
            let bits = if on {
                tag.0 | HIGHLIGHT_BIT
            } else {
                tag.0 & !HIGHLIGHT_BIT
            };
            if tag.0 != bits {
                tag.0 = bits;
            }
        }
        if let Ok(kids) = children.get(e) {
            stack.extend(kids.iter());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entities::destructible::Destructibles;
    use crate::entities::WmoDoodadProp;
    use crate::net::ObjectStore;
    use benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1;
    use benilla_protocol::ObjectFields;

    /// A hovered WMO GameObject lights its WMO group parts and leaves its M2 doodad props
    /// unhighlighted (`0x7964a0`), and a type-33 building lights only in GO state 1 (`0x70ca90`),
    /// hovered or targeted, while still holding the mouseover off a unit behind it.
    #[test]
    fn wmo_go_highlight_skips_doodad_props_and_gates_type33_state_for_hover_and_target() {
        let mut app = App::new();
        app.init_resource::<Hovered>()
            .init_resource::<HoveredObject>()
            .init_resource::<Selection>()
            .init_resource::<Destructibles>()
            .init_resource::<crate::ui_script::WorldUiShown>()
            .init_resource::<UnitHighlights>()
            .add_systems(Update, apply_highlight);

        let go_root = app
            .world_mut()
            .spawn(ObjectStore(ObjectFields::from_pairs(&[(
                FIELD_GAMEOBJECT_BYTES_1,
                (33 << 8) | 1, // type 33, state 1
            )])))
            .id();
        let wmo_group = app.world_mut().spawn((MeshTag(0), ChildOf(go_root))).id();
        let prop_root = app
            .world_mut()
            .spawn((MeshTag(0), WmoDoodadProp, ChildOf(go_root)))
            .id();
        let prop_child = app.world_mut().spawn((MeshTag(0), ChildOf(prop_root))).id();

        // A GameObject guid: high word `HIGH_GAMEOBJECT`.
        let go_guid = (u64::from(benilla_protocol::guid::HIGH_GAMEOBJECT) << 48) | 0x1234;
        {
            let mut hovered_go = app.world_mut().resource_mut::<HoveredObject>();
            hovered_go.target = Some(go_root);
            hovered_go.guid = Some(go_guid);
            hovered_go.distance = 5.0;
        }
        // A unit behind the building: the nearer GameObject holds the mouseover.
        let unit = app.world_mut().spawn(MeshTag(0)).id();
        {
            let mut hovered = app.world_mut().resource_mut::<Hovered>();
            hovered.target = Some(unit);
            hovered.distance = 10.0;
        }
        app.update();

        assert_ne!(
            app.world().get::<MeshTag>(wmo_group).unwrap().0 & HIGHLIGHT_BIT,
            0,
            "state-1 building WMO group must highlight"
        );
        assert_eq!(
            app.world().get::<MeshTag>(prop_root).unwrap().0 & HIGHLIGHT_BIT,
            0,
            "WMO doodad prop must not highlight"
        );
        assert_eq!(
            app.world().get::<MeshTag>(prop_child).unwrap().0 & HIGHLIGHT_BIT,
            0,
            "child of WMO doodad prop must not highlight"
        );

        // State 0 or 2 suppresses highlight on a type-33 building.
        for state in [0u32, 2u32] {
            app.world_mut().get_mut::<ObjectStore>(go_root).unwrap().0 =
                ObjectFields::from_pairs(&[(FIELD_GAMEOBJECT_BYTES_1, (33 << 8) | state)]);
            app.update();
            assert_eq!(
                app.world().get::<MeshTag>(wmo_group).unwrap().0 & HIGHLIGHT_BIT,
                0,
                "state-{state} building must not highlight"
            );
            assert_eq!(
                app.world().get::<MeshTag>(unit).unwrap().0 & HIGHLIGHT_BIT,
                0,
                "a suppressed building still holds the mouseover off the unit behind it"
            );
        }

        // The target reason is gated the same way (`0x743c70`).
        *app.world_mut().resource_mut::<HoveredObject>() = HoveredObject::default();
        *app.world_mut().resource_mut::<Hovered>() = Hovered::default();
        {
            let mut selection = app.world_mut().resource_mut::<Selection>();
            selection.target = Some(go_root);
            selection.guid = Some(go_guid);
        }
        app.update();
        assert_eq!(
            app.world().get::<MeshTag>(wmo_group).unwrap().0 & HIGHLIGHT_BIT,
            0,
            "a targeted state-2 building must not highlight"
        );
        app.world_mut().get_mut::<ObjectStore>(go_root).unwrap().0 =
            ObjectFields::from_pairs(&[(FIELD_GAMEOBJECT_BYTES_1, (33 << 8) | 1)]);
        app.update();
        assert_ne!(
            app.world().get::<MeshTag>(wmo_group).unwrap().0 & HIGHLIGHT_BIT,
            0,
            "a targeted state-1 building highlights"
        );
    }

    /// A hidden UI ends the brighten only with `unitHighlights` off (`0x513cf0`).
    #[test]
    fn a_hidden_ui_keeps_the_brighten_under_unit_highlights() {
        let mut app = App::new();
        app.init_resource::<Hovered>()
            .init_resource::<HoveredObject>()
            .init_resource::<Selection>()
            .init_resource::<crate::ui_script::WorldUiShown>()
            .init_resource::<UnitHighlights>()
            .add_systems(Update, apply_highlight);
        let hovered = app.world_mut().spawn(MeshTag(0)).id();
        let target = app.world_mut().spawn(MeshTag(0)).id();
        app.world_mut().resource_mut::<Hovered>().target = Some(hovered);
        app.world_mut().resource_mut::<Selection>().target = Some(target);
        for (shown, highlights, lit) in [
            (true, true, true),
            (false, true, true),
            (true, false, true),
            (false, false, false),
            (true, false, true),
        ] {
            app.world_mut()
                .resource_mut::<crate::ui_script::WorldUiShown>()
                .0 = shown;
            app.world_mut().resource_mut::<UnitHighlights>().0 = highlights;
            app.update();
            for unit in [hovered, target] {
                let bit = app.world().get::<MeshTag>(unit).unwrap().0 & HIGHLIGHT_BIT;
                assert_eq!(bit != 0, lit, "UI {shown}, unitHighlights {highlights}");
            }
        }
    }
}
