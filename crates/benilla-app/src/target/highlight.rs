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

use bevy::ecs::entity::EntityHashSet;
use bevy::mesh::MeshTag;
use bevy::prelude::*;

use benilla_protocol::EntityKind;
use benilla_session::net::NetEntity;
use benilla_world::billboard::BillboardCard;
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
/// and clears it on what left their trees, the reason mask collapsed to set membership. Runs in
/// PostUpdate, after the Update writers that overwrite the whole tag. The mouseover reason covers
/// any hoverable object, so a GameObject lights like a unit, through the click's nearer-pick.
///
/// A model's billboard cards are world roots outside its tree, so one pass over the scene's cards,
/// only while a root is lit or has just left, lights those that follow an entity of a lit tree and
/// darkens all others, one whose anchor has left a tree that stays lit among them. A card that
/// follows nothing, a fixed placement or a quest giver's mark, stays dark. The reference composes
/// the colour per model and excepts no batch (`0x82e2e1`-`0x82e30c`).
pub(super) fn apply_highlight(
    hovered: Res<Hovered>,
    hovered_go: Res<HoveredObject>,
    selection: Res<Selection>,
    stores: Query<&benilla_session::net::ObjectStore>,
    templates: Option<Res<crate::game_world::go_templates::GameObjectTemplates>>,
    destructibles: Option<Res<crate::units::entities::destructible::Destructibles>>,
    no_glow: Query<(), NoGlow>,
    (units, creatures): (
        Query<&NetEntity>,
        Option<Res<crate::units::entities::Creatures>>,
    ),
    children: Query<&Children>,
    mut cards: Query<(&BillboardCard, &mut MeshTag)>,
    mut tags: Query<&mut MeshTag, Without<BillboardCard>>,
    // The entities of the trees lit in the last frame and of those lit now, kept for their capacity.
    (mut was_glowing, mut glowing): (Local<EntityHashSet>, Local<EntityHashSet>),
    (world_ui, unit_highlights): (
        Res<crate::ui_host::script::WorldUiShown>,
        Res<UnitHighlights>,
    ),
) {
    // Both reasons are set while the UI shows or `unitHighlights` is on (`0x51f84a`, `0x524d1b`),
    // and re-tested when either moves (`0x513cf0`).
    let lit = world_ui.0 || unit_highlights.0;
    // The set asks the object for both reasons and leaves a refusing one's model alone
    // (`0x743c90`). A unit or a player refuses by its current display's model flag (`0x6e6ed0`),
    // a GameObject by its own check (`0x70ca90`), a corpse never (`0x8e5250`).
    let model_lights = |e: Entity| {
        let display = units
            .get(e)
            .ok()
            .filter(|net| matches!(net.kind, EntityKind::Unit | EntityKind::Player))
            .and_then(|net| net.display_id);
        !display.is_some_and(|d| creatures.as_deref().is_some_and(|c| c.refuses_highlight(d)))
    };
    let allowed = |e: Entity, guid: Option<u64>| {
        let Some(guid) = guid.filter(|&g| benilla_protocol::guid::is_gameobject(g)) else {
            return true;
        };
        stores.get(e).map_or(true, |store| {
            crate::units::entities::destructible::highlight_allowed(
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
    let unit_hover = hovered
        .target
        .filter(|&e| go_pick.is_none() && model_lights(e));
    // A hovered corpse brightens too: the mouseover brighten runs before the publisher's type
    // switch. Gated like its name plate: a bone pile with nothing to take publishes no mouseover.
    let corpse_hover = hovered
        .corpse
        .filter(|_| go_pick.is_none())
        .filter(|e| stores.get(*e).is_ok_and(super::corpse_mouseover_eligible));
    let go = go_pick.filter(|&e| allowed(e, hovered_go.guid));
    let target = selection
        .target
        .filter(|&e| model_lights(e) && allowed(e, selection.guid));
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
    std::mem::swap(&mut *was_glowing, &mut *glowing);
    glowing.clear();
    // Every frame, not on change: the Update writers can overwrite the whole tag without the bit.
    for &root in &want {
        set_tree(root, &mut glowing, &no_glow, &children, &mut tags);
    }
    // What left the lit trees goes dark, a passenger's gear off a vehicle that stays lit too.
    for &e in was_glowing.iter().filter(|e| !glowing.contains(*e)) {
        if let Ok(tag) = tags.get_mut(e) {
            set_bit(tag, false);
        }
    }
    if !(was_glowing.is_empty() && glowing.is_empty()) {
        for (of, tag) in &mut cards {
            set_bit(tag, of.follows().is_some_and(|a| glowing.contains(&a)));
        }
    }
}

/// The subtrees the highlight stops at: a WMO GameObject's props, so that it brightens only its
/// groups (`0x7964a0`), and an attached model with its own look, which adds none of its parent's
/// glow (`0x82e1d0`).
type NoGlow = Or<(
    With<crate::units::entities::WmoDoodadProp>,
    With<benilla_world::model_fade::OwnLook>,
)>;

/// Sets the bit on `root` and every descendant `MeshTag`, attachments included, but for the
/// [`NoGlow`] subtrees, and notes every entity it passes in `glowing`, for the cards that follow
/// one.
fn set_tree(
    root: Entity,
    glowing: &mut EntityHashSet,
    no_glow: &Query<(), NoGlow>,
    children: &Query<&Children>,
    tags: &mut Query<&mut MeshTag, Without<BillboardCard>>,
) {
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        if no_glow.contains(e) {
            continue;
        }
        glowing.insert(e);
        if let Ok(tag) = tags.get_mut(e) {
            set_bit(tag, true);
        }
        if let Ok(kids) = children.get(e) {
            stack.extend(kids.iter());
        }
    }
}

/// Sets or clears the bit on one tag, which counts as changed only if the bit did.
fn set_bit(mut tag: Mut<MeshTag>, on: bool) {
    let bits = if on {
        tag.0 | HIGHLIGHT_BIT
    } else {
        tag.0 & !HIGHLIGHT_BIT
    };
    if tag.0 != bits {
        tag.0 = bits;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::entities::destructible::Destructibles;
    use crate::units::entities::WmoDoodadProp;
    use benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1;
    use benilla_protocol::ObjectFields;
    use benilla_session::net::ObjectStore;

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
            .init_resource::<crate::ui_host::script::WorldUiShown>()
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

    /// A unit or player display whose model has `CreatureModelData.Flags & 0x40` takes no glow as
    /// mouseover or target (`0x743c90`, `0x6e6ed0`); a corpse is never asked (`0x8e5250`).
    #[test]
    fn a_unit_of_a_flagged_model_never_brightens() {
        const PLAIN: u32 = 1;
        const FLAGGED: u32 = 2;
        let mut app = app_with_highlight();
        app.insert_resource(crate::units::entities::Creatures::from_catalog(
            benilla_formats::CreatureCatalog::from_worn_flags([
                (PLAIN, 0, None),
                (FLAGGED, 0x40, None),
            ]),
        ));
        let spawn = |app: &mut App, kind, display| {
            let net = NetEntity {
                kind,
                display_id: Some(display),
                scale: 1.0,
            };
            app.world_mut().spawn((net, MeshTag(0))).id()
        };
        let lit =
            |app: &App, e: Entity| app.world().get::<MeshTag>(e).unwrap().0 & HIGHLIGHT_BIT != 0;
        for (kind, display, glows) in [
            (EntityKind::Unit, PLAIN, true),
            (EntityKind::Unit, FLAGGED, false),
            (EntityKind::Player, FLAGGED, false),
        ] {
            let unit = spawn(&mut app, kind, display);
            app.world_mut().resource_mut::<Hovered>().target = Some(unit);
            app.update();
            assert_eq!(
                lit(&app, unit),
                glows,
                "{kind:?} display {display}, hovered"
            );
            *app.world_mut().resource_mut::<Hovered>() = Hovered::default();
            app.world_mut().resource_mut::<Selection>().target = Some(unit);
            app.update();
            assert_eq!(
                lit(&app, unit),
                glows,
                "{kind:?} display {display}, targeted"
            );
            *app.world_mut().resource_mut::<Selection>() = Selection::default();
        }
        let corpse = spawn(&mut app, EntityKind::Corpse, FLAGGED);
        app.world_mut()
            .entity_mut(corpse)
            .insert(ObjectStore(ObjectFields::from_pairs(&[])));
        app.world_mut().resource_mut::<Hovered>().corpse = Some(corpse);
        app.update();
        assert!(lit(&app, corpse), "a corpse is never asked");
    }

    /// A hidden UI ends the brighten only with `unitHighlights` off (`0x513cf0`).
    #[test]
    fn a_hidden_ui_keeps_the_brighten_under_unit_highlights() {
        let mut app = App::new();
        app.init_resource::<Hovered>()
            .init_resource::<HoveredObject>()
            .init_resource::<Selection>()
            .init_resource::<crate::ui_host::script::WorldUiShown>()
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
                .resource_mut::<crate::ui_host::script::WorldUiShown>()
                .0 = shown;
            app.world_mut().resource_mut::<UnitHighlights>().0 = highlights;
            app.update();
            for unit in [hovered, target] {
                let bit = app.world().get::<MeshTag>(unit).unwrap().0 & HIGHLIGHT_BIT;
                assert_eq!(bit != 0, lit, "UI {shown}, unitHighlights {highlights}");
            }
        }
    }

    fn app_with_highlight() -> App {
        let mut app = App::new();
        app.init_resource::<Hovered>()
            .init_resource::<HoveredObject>()
            .init_resource::<Selection>()
            .init_resource::<crate::ui_host::script::WorldUiShown>()
            .init_resource::<UnitHighlights>()
            .add_systems(Update, apply_highlight);
        app
    }

    /// A card that follows `anchor`, a world root as in the scene.
    fn card_on(world: &mut World, anchor: Entity) -> Entity {
        let info = benilla_assets::BillboardInfo {
            pivot: Vec3::ZERO,
            bone: 0,
            kind: benilla_formats::BillboardKind::Spherical,
            scale_anim: None,
            seq_translations: Vec::new(),
        };
        world.spawn(BillboardCard::following(&info, anchor)).id()
    }

    /// An object with a card on a joint, one on a worn item's root and one on a building's M2 prop.
    fn object_with_cards(world: &mut World) -> (Entity, [Entity; 3]) {
        let root = world.spawn(ObjectStore(ObjectFields::from_pairs(&[]))).id();
        let joint = world.spawn(ChildOf(root)).id();
        let item = world.spawn(ChildOf(joint)).id();
        let prop = world.spawn((WmoDoodadProp, ChildOf(root))).id();
        let cards = [joint, item, prop].map(|anchor| card_on(world, anchor));
        (root, cards)
    }

    fn lit(app: &App, card: Entity) -> bool {
        app.world().get::<MeshTag>(card).unwrap().0 & HIGHLIGHT_BIT != 0
    }

    /// Billboard cards light and go dark with the unit, corpse or GameObject they belong to, hovered
    /// or selected, its worn items' too: 12340 composes the colour for the whole model and what hangs
    /// on it (`0x82e2e1`-`0x82e30c`). A building's props and other models' cards stay dark.
    #[test]
    fn billboard_cards_light_with_their_model() {
        type Reason = fn(&mut World, Entity);
        let reasons: [(&str, Reason); 5] = [
            ("a hovered unit", |w, e| {
                w.resource_mut::<Hovered>().target = Some(e);
            }),
            ("a hovered corpse", |w, e| {
                w.resource_mut::<Hovered>().corpse = Some(e);
            }),
            ("a hovered GameObject", |w, e| {
                w.resource_mut::<HoveredObject>().target = Some(e);
            }),
            ("a selected unit", |w, e| {
                w.resource_mut::<Selection>().target = Some(e);
            }),
            ("a unit hovered and selected", |w, e| {
                w.resource_mut::<Hovered>().target = Some(e);
                w.resource_mut::<Selection>().target = Some(e);
            }),
        ];
        let mut app = app_with_highlight();
        let (root, cards) = object_with_cards(app.world_mut());
        let (_, others) = object_with_cards(app.world_mut());
        for (what, set) in reasons {
            set(app.world_mut(), root);
            app.update();
            assert_eq!(cards.map(|c| lit(&app, c)), [true, true, false], "{what}");
            assert_eq!(others.map(|c| lit(&app, c)), [false; 3], "beside {what}");
            *app.world_mut().resource_mut::<Hovered>() = Hovered::default();
            *app.world_mut().resource_mut::<HoveredObject>() = HoveredObject::default();
            *app.world_mut().resource_mut::<Selection>() = Selection::default();
            app.update();
            assert_eq!(cards.map(|c| lit(&app, c)), [false; 3], "{what}, over");
        }
    }

    /// The cards follow the set from frame to frame: one spawned on a lit unit lights, one that goes
    /// away is no trouble, a mouseover that ends takes its glow along, and a new target takes it over.
    #[test]
    fn billboard_cards_follow_a_change_while_lit() {
        let mut app = app_with_highlight();
        let (a, [on_a, item_on_a, _]) = object_with_cards(app.world_mut());
        let (b, [on_b, ..]) = object_with_cards(app.world_mut());
        app.world_mut().resource_mut::<Selection>().target = Some(a);
        app.world_mut().resource_mut::<Hovered>().target = Some(b);
        app.update();
        assert_eq!([on_a, on_b].map(|c| lit(&app, c)), [true, true]);

        let late = card_on(app.world_mut(), a);
        app.world_mut().despawn(item_on_a);
        app.update();
        assert_eq!([on_a, late, on_b].map(|c| lit(&app, c)), [true; 3]);

        app.world_mut().resource_mut::<Hovered>().target = None;
        app.update();
        assert_eq!(
            [on_a, late, on_b].map(|c| lit(&app, c)),
            [true, true, false]
        );

        app.world_mut().resource_mut::<Selection>().target = Some(b);
        app.update();
        assert_eq!(
            [on_a, late, on_b].map(|c| lit(&app, c)),
            [false, false, true]
        );
    }

    /// Of two nested models the one that stays lit keeps its cards when the outer one goes dark.
    #[test]
    fn a_lit_model_inside_one_that_left_keeps_its_cards() {
        let mut app = app_with_highlight();
        let world = app.world_mut();
        let outer = world.spawn_empty().id();
        let inner = world.spawn(ChildOf(outer)).id();
        let cards = [outer, inner].map(|anchor| card_on(world, anchor));
        world.resource_mut::<Selection>().target = Some(inner);
        world.resource_mut::<Hovered>().target = Some(outer);
        app.update();
        assert_eq!(cards.map(|c| lit(&app, c)), [true, true]);
        app.world_mut().resource_mut::<Hovered>().target = None;
        app.update();
        assert_eq!(cards.map(|c| lit(&app, c)), [false, true]);
    }

    /// A card goes dark with an anchor that leaves a tree which stays lit, and lights with one that
    /// comes in: a passenger's joints hang in its vehicle's tree while it rides, a rider's in its
    /// mount's. One moved within the lit tree stays lit. An item's mesh on a joint does the same.
    #[test]
    fn a_card_goes_with_its_anchor_while_the_unit_stays_lit() {
        let mut app = app_with_highlight();
        let world = app.world_mut();
        let [vehicle, passenger] = [(); 2].map(|()| world.spawn_empty().id());
        let [seat, other_seat] = [(); 2].map(|()| world.spawn(ChildOf(vehicle)).id());
        let joint = world.spawn(ChildOf(seat)).id();
        let item = world.spawn(ChildOf(joint)).id();
        let mesh = world.spawn((MeshTag(0), ChildOf(item))).id();
        let cards = [vehicle, joint, item].map(|anchor| card_on(world, anchor));
        world.resource_mut::<Selection>().target = Some(vehicle);
        app.update();
        assert_eq!(cards.map(|c| lit(&app, c)), [true; 3], "seated");
        for (what, parent, on) in [
            ("in another seat", Some(other_seat), true),
            ("got off", Some(passenger), false),
            ("got on again", Some(seat), true),
            ("loose", None, false),
        ] {
            let mut joint = app.world_mut().entity_mut(joint);
            match parent {
                Some(parent) => joint.insert(ChildOf(parent)),
                None => joint.remove::<ChildOf>(),
            };
            app.update();
            assert_eq!(cards.map(|c| lit(&app, c)), [true, on, on], "{what}");
            assert_eq!(lit(&app, mesh), on, "{what}, the item's mesh");
        }
    }

    /// The unit is removed, with its tree, while it is lit: no card that is still there stays lit.
    #[test]
    fn no_card_stays_lit_after_its_unit_is_removed() {
        let mut app = app_with_highlight();
        let (unit, cards) = object_with_cards(app.world_mut());
        app.world_mut().resource_mut::<Selection>().target = Some(unit);
        app.update();
        assert_eq!(cards.map(|c| lit(&app, c)), [true, true, false]);
        app.world_mut().despawn(unit);
        app.update();
        assert_eq!(cards.map(|c| lit(&app, c)), [false; 3]);
    }

    /// An attached model on a targeted unit glows with it, but for one with its own look, which adds
    /// none of its parent's highlight (`0x82e1d0`), its cards and what hangs on it included.
    #[test]
    fn a_model_with_its_own_look_takes_no_highlight() {
        let mut app = app_with_highlight();
        let unit = app.world_mut().spawn_empty().id();
        let mut attached = |own_look: bool| {
            let world = app.world_mut();
            let root = world.spawn(ChildOf(unit)).id();
            if own_look {
                world
                    .entity_mut(root)
                    .insert(benilla_world::model_fade::OwnLook);
            }
            let mesh = world.spawn((MeshTag(0), ChildOf(root))).id();
            let glow = world.spawn(ChildOf(root)).id();
            [mesh, card_on(world, root), card_on(world, glow)]
        };
        let (plain, own) = (attached(false), attached(true));
        app.world_mut().resource_mut::<Selection>().target = Some(unit);
        app.update();
        assert_eq!(plain.map(|e| lit(&app, e)), [true; 3]);
        assert_eq!(own.map(|e| lit(&app, e)), [false; 3]);
    }
}
