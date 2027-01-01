//! The per-unit collision height ([`CollisionHeight`]), the movement object's `+0xcc`, derived
//! from the unit's display id and stamped on every streamed entity.

use bevy::prelude::*;

use benilla_session::net::{NetEntity, ObjectStore};

use super::model_scale::ModelScale;
use super::Creatures;

/// A unit's collision height in yards, the movement object's `+0xcc`: the `h` whose fractions
/// are the depth lines (swim `0.75·h`, splash `0.4·h`, foam gate `max(2·h, 1.0)`). It is
/// `CreatureModelData.collisionHeight`, the MD20 collision box's Z extent in model units, times the
/// native display's model scale and `max(SCALE_X, 1)` (`0x726061`, a player's `0x6cf350`). An NPC
/// whose template lacks the model-collision type flag takes the default box (`0x725fb8`).
///
/// The display is the native one (`UNIT_FIELD_NATIVEDISPLAYID`), so a transform keeps the unit's
/// own depth lines.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
#[component(storage = "SparseSet")]
pub(crate) struct CollisionHeight(pub(crate) f32);

impl Default for CollisionHeight {
    /// The movement object's constructor default, never `0.0`, at which every depth line collapses
    /// and the unit swims on dry land.
    fn default() -> Self {
        Self(crate::player::DEFAULT_COLLISION_HEIGHT)
    }
}

/// The display the collision height derives from: `UNIT_FIELD_NATIVEDISPLAYID`, else the rendered
/// display when that is absent or `0` (no descriptor block yet, a synthetic mount child).
pub(crate) fn prism_display_id(store: Option<&ObjectStore>, rendered: Option<u32>) -> Option<u32> {
    store
        .and_then(|s| s.0.unit_native_displayid())
        .and_then(|id| u32::try_from(id).ok())
        .filter(|id| *id != 0)
        .or(rendered)
}

/// [`CollisionHeight`]'s one derivation, shared by the first stamp and the live restamp
/// ([`super::live_display::refresh_live_display`]) so the two cannot disagree.
/// An unstamped entity (a mount child, which has no descriptor) keeps the model box at scale 1.
/// The box setter stores the height times the scale (`0x6e9570`).
pub(crate) fn collision_height_for(
    creatures: Option<&Creatures>,
    display_id: Option<u32>,
    scale: f32,
    model: Option<&ModelScale>,
) -> CollisionHeight {
    let Some(model_scale) = model.map_or(Some(1.0), |m| m.collision) else {
        return CollisionHeight::default();
    };
    let raw = creatures
        .zip(display_id)
        .and_then(|(c, id)| c.collision_height(id))
        // A zero column (67 rows: invisible triggers and the like) means no authored box, so it
        // falls back like a missing row.
        .filter(|h| *h > 0.0)
        .unwrap_or(crate::player::DEFAULT_COLLISION_HEIGHT);
    CollisionHeight(raw * prism_scale(scale, model_scale))
}

/// A unit's collision radius in yards, the movement object's `+0xc8`: half the display's
/// `CreatureModelData.CollisionWidth` times the box's scale (`0x6e95af`), or half the default
/// box's width, `2/3` (`0x725fd7`).
#[derive(Component, Clone, Copy, Debug, PartialEq)]
#[component(storage = "SparseSet")]
pub(crate) struct CollisionRadius(pub(crate) f32);

/// The default box's width (`0x725fd7`).
const DEFAULT_COLLISION_WIDTH: f32 = 2.0 / 3.0;

/// [`CollisionRadius`]'s one derivation, beside [`collision_height_for`]'s.
pub(crate) fn collision_radius_for(
    creatures: Option<&Creatures>,
    display_id: Option<u32>,
    scale: f32,
    model: Option<&ModelScale>,
) -> CollisionRadius {
    let Some(model_scale) = model.map_or(Some(1.0), |m| m.collision) else {
        return CollisionRadius(DEFAULT_COLLISION_WIDTH * 0.5);
    };
    let raw = creatures
        .zip(display_id)
        .and_then(|(c, id)| c.collision_width(id))
        .filter(|w| *w > 0.0)
        .unwrap_or(DEFAULT_COLLISION_WIDTH);
    CollisionRadius(raw * prism_scale(scale, model_scale) * 0.5)
}

/// Whether a client drives the unit (`0x716710`): never one held still by `0x4`, `0x400000` or
/// `0x800000` short of `0x2`; a possessed one (`0x1000000`) when its charmer (else creator) is a
/// player the server does not control (`0x1`); else a player with no charmer, not `0x1` itself.
pub(crate) fn client_controlled<'a>(
    unit: &benilla_protocol::ObjectFields,
    lookup: impl Fn(u64) -> Option<&'a benilla_protocol::ObjectFields>,
) -> bool {
    use benilla_protocol::messages::ObjectType::Player;
    let flags = unit.unit_flags();
    if flags & 0x2 == 0 && flags & 0xc0_0004 != 0 {
        return false;
    }
    if flags & 0x100_0000 != 0 {
        return unit
            .unit_owner(benilla_protocol::OwnerFallback::CreatedBy)
            .and_then(lookup)
            .is_some_and(|c| c.object_type() == Some(Player) && c.unit_flags() & 0x1 == 0);
    }
    unit.object_type() == Some(Player) && unit.unit_charmed_by().is_none() && flags & 0x1 == 0
}

/// A mounted player's box height (`0x6d7720`): the mount display's `creatureModelScale` × its
/// `MountHeight` plus half the rider's own height, never under that height, times the box scale.
pub(crate) fn mounted_collision_height(
    creatures: Option<&Creatures>,
    display_id: Option<u32>,
    mount_display: u32,
    scale: f32,
    model: Option<&ModelScale>,
) -> CollisionHeight {
    let own = collision_height_for(creatures, display_id, scale, model);
    let Some(model_scale) = model.map_or(Some(1.0), |m| m.collision) else {
        return own;
    };
    let box_scale = prism_scale(scale, model_scale);
    let Some((mount_scale, mount_height)) = creatures.and_then(|c| {
        Some((
            c.catalog.display_scale(mount_display)?,
            c.catalog.mount_height(mount_display)?,
        ))
    }) else {
        return own;
    };
    CollisionHeight(seat_height(own.0 / box_scale, mount_scale, mount_height) * box_scale)
}

/// `0x6d77a4`-`0x6d77ca`: the mount's scale × its `MountHeight` plus half the rider's raw height;
/// the rider's height wins when the seat sits lower.
fn seat_height(raw: f32, mount_scale: f32, mount_height: f32) -> f32 {
    let seat = mount_scale * mount_height + raw * 0.5;
    if seat < raw {
        raw
    } else {
        seat
    }
}

/// `model scale × max(SCALE_X, 1)`, the box's scale (`0x726030`). Never 0, at which every depth
/// line collapses.
fn prism_scale(scale: f32, model_scale: f32) -> f32 {
    (model_scale * scale.max(1.0)).max(f32::MIN_POSITIVE)
}

/// What a unit's box was last derived from: a later box call fires only on a move of one of these
/// (the scale `0x72a560`, a mount `0x7404dd` or dismount `0x73da5e`, a model `0x72ce56`).
#[derive(Component, Clone, Copy, Debug, PartialEq)]
#[component(storage = "SparseSet")]
pub(crate) struct BoxInputs {
    pub(crate) display: Option<u32>,
    pub(crate) scale: f32,
    pub(crate) model: Option<f32>,
    pub(crate) mount: u32,
}

impl BoxInputs {
    pub(crate) fn of(
        display: Option<u32>,
        scale: f32,
        model: Option<&ModelScale>,
        mount: u32,
    ) -> Self {
        Self {
            display,
            scale,
            model: model.and_then(|m| m.collision),
            mount,
        }
    }
}

/// A unit's box height as its last box call computes it: a mounted player's rides the mount
/// (`0x72a5e7` -> `0x6d7720`), a player's on foot is its own (`0x6d78c0`), as any other unit's is
/// (`0x725f50`).
pub(crate) fn box_height(
    creatures: Option<&Creatures>,
    kind: benilla_protocol::EntityKind,
    inputs: BoxInputs,
    model: Option<&ModelScale>,
) -> CollisionHeight {
    if kind == benilla_protocol::EntityKind::Player && inputs.mount != 0 {
        return mounted_collision_height(
            creatures,
            inputs.display,
            inputs.mount,
            inputs.scale,
            model,
        );
    }
    collision_height_for(creatures, inputs.display, inputs.scale, model)
}

/// Stamp each streamed unit's first [`CollisionHeight`], at the ctor default when its display
/// misses the DBCs; only the unstamped are queried, so it heals if `Creatures` loads late.
#[allow(clippy::type_complexity)] // one query: the unstamped units and their two optional inputs
pub(super) fn stamp_collision_heights(
    mut commands: Commands,
    creatures: Option<Res<Creatures>>,
    units: Query<
        (
            Entity,
            &NetEntity,
            Option<&ObjectStore>,
            Option<&ModelScale>,
        ),
        Without<CollisionHeight>,
    >,
) {
    for (entity, net, store, model) in &units {
        let display = prism_display_id(store, net.display_id);
        let mount = store.map_or(0, |s| s.0.unit_mount_display_id());
        let inputs = BoxInputs::of(display, net.scale, model, mount);
        // The create writes the height whoever drives the unit, a mounted player's over its mount
        // (`0x73febf`, `0x73ff74` -> `0x73d8be`).
        let h = box_height(creatures.as_deref(), net.kind, inputs, model);
        let r = collision_radius_for(creatures.as_deref(), display, net.scale, model);
        commands.entity(entity).insert((h, r, inputs));
    }
}

#[cfg(test)]
mod native_display {
    use super::prism_display_id;
    use benilla_protocol::ObjectFields;
    use benilla_session::net::ObjectStore;

    /// `UNIT_FIELD_NATIVEDISPLAYID`, between DISPLAYID (131) and MOUNTDISPLAYID (133).
    const NATIVE: u16 = benilla_protocol::field::FIELD_UNIT_NATIVEDISPLAYID;

    fn store(pairs: &[(u16, u32)]) -> ObjectStore {
        ObjectStore(ObjectFields::from_pairs(pairs))
    }

    /// A druid in bear form: rendered display 2281, native still the night elf's 55.
    #[test]
    fn a_shapeshifted_unit_keeps_its_native_display() {
        let shifted = store(&[(NATIVE, 55)]);
        assert_eq!(prism_display_id(Some(&shifted), Some(2281)), Some(55));
    }

    #[test]
    fn an_absent_or_zero_native_falls_back_to_the_rendered_display() {
        assert_eq!(prism_display_id(None, Some(2281)), Some(2281));
        let empty = store(&[]);
        assert_eq!(prism_display_id(Some(&empty), Some(2281)), Some(2281));
        let zeroed = store(&[(NATIVE, 0)]);
        assert_eq!(prism_display_id(Some(&zeroed), Some(2281)), Some(2281));
        assert_eq!(prism_display_id(Some(&empty), None), None);
    }

    #[test]
    fn an_unshifted_unit_is_unaffected() {
        let plain = store(&[(NATIVE, 4945)]);
        assert_eq!(prism_display_id(Some(&plain), Some(4945)), Some(4945));
    }
}

#[cfg(test)]
mod prism {
    use super::prism_scale;

    /// `0x726030`: the model scale times `SCALE_X` floored at 1.
    #[test]
    fn the_box_scale_is_the_model_scale_times_scale_x_floored_at_one() {
        // The Shore Strider (display 4945): model scale 1.75 at `SCALE_X` 1.
        assert_eq!(prism_scale(1.0, 1.75), 1.75);
        // A shrink under 1 is floored: the box keeps the model's size.
        assert_eq!(prism_scale(0.5, 1.75), 1.75);
        // A growth above 1 multiplies.
        assert_eq!(prism_scale(2.0, 1.75), 3.5);
        assert!(prism_scale(0.0, 0.0) > 0.0, "never collapses");
    }

    /// An NPC without the model-collision flag takes the default box whatever its model.
    #[test]
    fn an_npc_without_the_model_box_takes_the_default() {
        let npc = super::ModelScale {
            render: 3.0,
            collision: None,
        };
        let h = super::collision_height_for(None, Some(4945), 2.0, Some(&npc));
        assert_eq!(h, super::CollisionHeight::default());
        let player = super::ModelScale {
            render: 1.0,
            collision: Some(1.0),
        };
        let h = super::collision_height_for(None, None, 1.0, Some(&player));
        assert_eq!(h.0, crate::player::DEFAULT_COLLISION_HEIGHT);
    }
}

#[cfg(test)]
mod box_calls {
    use super::{client_controlled, seat_height};
    use benilla_protocol::field::{FIELD_OBJECT_TYPE, FIELD_UNIT_CHARMEDBY, FIELD_UNIT_FLAGS};
    use benilla_protocol::ObjectFields;

    const PLAYER: u32 = 0x19;
    const UNIT: u32 = 0x9;

    fn unit(kind: u32, flags: u32, charmer: u64) -> ObjectFields {
        ObjectFields::from_pairs(&[
            (FIELD_OBJECT_TYPE, kind),
            (FIELD_UNIT_FLAGS, flags),
            (FIELD_UNIT_CHARMEDBY, charmer as u32),
            (FIELD_UNIT_CHARMEDBY + 1, (charmer >> 32) as u32),
        ])
    }

    /// `0x716710`: a free player is driven by its client, an NPC is not, a held one never; a
    /// possessed unit is when its charmer is a player the server does not control.
    #[test]
    fn a_client_drives_free_players_and_what_they_possess() {
        let none = |_| None;
        assert!(client_controlled(&unit(PLAYER, 0, 0), none));
        assert!(!client_controlled(&unit(PLAYER, 0x1, 0), none));
        assert!(!client_controlled(&unit(PLAYER, 0x4, 0), none));
        assert!(client_controlled(&unit(PLAYER, 0x6, 0), none));
        assert!(!client_controlled(&unit(PLAYER, 0, 0x99), none));
        assert!(!client_controlled(&unit(UNIT, 0, 0), none));
        let me = unit(PLAYER, 0, 0);
        let possessed = unit(UNIT, 0x100_0000, 0x99);
        assert!(client_controlled(&possessed, |g| (g == 0x99).then_some(&me)));
        let npc = unit(UNIT, 0, 0);
        assert!(!client_controlled(&possessed, |g| (g == 0x99).then_some(&npc)));
        assert!(!client_controlled(&possessed, none));
    }

    /// `0x6d7720`: the seat rides the mount's scaled height over half the rider; a low seat keeps
    /// the rider's own height.
    #[test]
    fn a_mounted_box_rises_by_the_seat() {
        assert_eq!(seat_height(2.0, 1.5, 2.0), 4.0);
        assert_eq!(seat_height(2.0, 1.0, 0.25), 2.0);
        assert_eq!(seat_height(2.0, 1.0, 1.0), 2.0);
    }
}
