//! A GameObject's use range (`0x70fa70`): our position, in the object's own space, against its
//! model's box grown by the reach. The grayed cursor, the right-click, a walk's arrival and the
//! interact target's watchdog all ask it, so a large object is in range from its sides, however
//! far its centre is.

use std::collections::HashMap;

use benilla_assets::coords::bevy_to_wow;
use bevy::prelude::*;

use super::lock::LockOutcome;
use crate::net::ObjectStore;

const GO_TYPE_QUESTGIVER: i32 = 2;
const GO_TYPE_BINDER: i32 = 4;
const GO_TYPE_CHAIR: i32 = 7;
const GO_TYPE_SPELL_FOCUS: i32 = 8;
const GO_TYPE_TEXT: i32 = 9;
const GO_TYPE_AREADAMAGE: i32 = 12;
const GO_TYPE_FISHINGNODE: i32 = 17;
const GO_TYPE_FLAGSTAND: i32 = 24;
const GO_TYPE_FLAGDROP: i32 = 26;
const GO_TYPE_MINI_GAME: i32 = 27;
const GO_TYPE_BARBER_CHAIR: i32 = 32;

/// Each type's interact distance, which its constructor sets over the base 5.0 (`0x712770`'s
/// siblings). A barber chair is a chair.
pub(crate) fn go_interact_distance(type_id: i32) -> f32 {
    match type_id {
        GO_TYPE_QUESTGIVER | GO_TYPE_TEXT | GO_TYPE_FLAGSTAND | GO_TYPE_FLAGDROP
        | GO_TYPE_MINI_GAME => 5.555_555_3,
        GO_TYPE_BINDER => 10.0,
        GO_TYPE_CHAIR | GO_TYPE_BARBER_CHAIR => 3.0,
        GO_TYPE_AREADAMAGE => 0.0,
        GO_TYPE_FISHINGNODE => 100.0,
        _ => 5.0,
    }
}

/// `GameObjectDisplayInfo`'s `GeoBoxMin` and `GeoBoxMax` by display id, in model space.
#[derive(Resource, Default)]
pub(crate) struct GoGeoBoxes(pub(crate) HashMap<u32, [[f32; 3]; 2]>);

/// Whether `player` is strictly inside `geo_box` scaled by `scale` and grown by `reach` on every
/// side, in the object's own space (`0x70fc08`-`0x70fcaf`). Both positions are Bevy's.
fn in_box(
    geo_box: [[f32; 3]; 2],
    scale: f32,
    reach: f32,
    placement: &Transform,
    player: Vec3,
) -> bool {
    let local = bevy_to_wow(placement.rotation.inverse() * (player - placement.translation));
    let [min, max] = geo_box;
    (0..3).all(|i| min[i] * scale - reach < local[i] && local[i] < max[i] * scale + reach)
}

/// What the range check reads beside the object. Everything but the object lookups is optional,
/// so a harness without the client tables measures from the object's origin.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct GoUseRange<'w, 's> {
    templates: Option<Res<'w, crate::go_templates::GameObjectTemplates>>,
    locks: Option<Res<'w, crate::go_templates::Locks>>,
    spells: Option<Res<'w, crate::ui_action::Spells>>,
    skill_lines: Option<Res<'w, crate::ui_spellbook::SkillLines>>,
    items: Option<Res<'w, crate::items::Items>>,
    objects: crate::net::Objects<'w, 's>,
    known: Option<Res<'w, crate::ui_action::PlayerActions>>,
    spell_mods: Option<Res<'w, crate::spell::SpellModifiers>>,
    range_units: crate::spell::RangeUnits<'w, 's>,
    boxes: Option<Res<'w, GoGeoBoxes>>,
    anims: Query<'w, 's, &'static crate::go_anim::GoAnim>,
}

impl GoUseRange<'_, '_> {
    /// Whether the GameObject `entity` is within use range of us at `player`.
    ///
    /// Deviations: a door takes its display's box where the reference reads the current
    /// sequence's bounds, and a chair is measured to its origin where the reference also asks
    /// for the nearest seat. A display with no box row reads an empty box.
    pub(crate) fn within(
        &self,
        entity: Entity,
        guid: Option<u64>,
        store: &ObjectStore,
        placement: &Transform,
        me: Option<&ObjectStore>,
        player: Vec3,
    ) -> bool {
        let go_type = store.0.gameobject_type_id();
        let state = crate::go_anim::go_state(self.anims.get(entity).ok(), store);
        let template = guid.and_then(|g| self.templates.as_deref()?.get(g));
        let lock_id = template.map_or(0, |t| t.lock_id);
        let opener = self.opener_spell(lock_id, store, state, me);
        let reach = match opener {
            Some(spell) => super::cursor_mode::spell_max_range(
                self.spells.as_deref(),
                self.spell_mods.as_deref(),
                &self.range_units,
                spell,
                None,
            ),
            // With no opener, an object in its alternative state is out of reach (`0x70faeb`).
            None if state == benilla_formats::GO_STATE_ACTIVE_ALTERNATIVE => return false,
            None => go_interact_distance(go_type),
        };
        let dist_sq = placement.translation.distance_squared(player);
        match go_type {
            GO_TYPE_SPELL_FOCUS => dist_sq <= reach * reach,
            GO_TYPE_CHAIR | GO_TYPE_BARBER_CHAIR => dist_sq <= reach * reach,
            _ => {
                // The template's display (`0x70fb9b`), else the object's own.
                let display = template
                    .map(|t| t.display_id)
                    .or_else(|| store.0.gameobject_displayid().map(|d| d as u32));
                let geo_box = display
                    .and_then(|d| self.boxes.as_deref()?.0.get(&d).copied())
                    .unwrap_or_default();
                let scale = store.0.object_scale_x().unwrap_or(1.0);
                in_box(geo_box, scale, reach, placement, player)
            }
        }
    }

    /// The spell that would open the object's lock, whose range then replaces the type's
    /// (`0x70facb`); `None` for no lock and for one nothing of ours satisfies.
    fn opener_spell(
        &self,
        lock_id: u32,
        store: &ObjectStore,
        state: u32,
        me: Option<&ObjectStore>,
    ) -> Option<u32> {
        let slots = self
            .locks
            .as_deref()?
            .0
            .slots(lock_id)
            .filter(|_| lock_id != 0)?;
        let outcome = super::lock::resolve_lock(
            slots,
            &self.known.as_deref()?.spells,
            self.spells.as_deref(),
            self.skill_lines.as_ref().map(|s| &*s.catalog),
            me,
            &self.objects,
            super::lock::go_facts(Some((store, state))),
            &mut None,
        );
        match outcome {
            LockOutcome::OpenBySpell(spell) => Some(spell),
            LockOutcome::OpenByKey(entry) => self
                .items
                .as_deref()?
                .template_cached(entry)?
                .use_spell
                .as_ref()
                .map(|u| u.spell_id),
            LockOutcome::Unlocked | LockOutcome::Unmet => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_assets::coords::wow_to_bevy;

    /// The Titan Relic: `GameObjectDisplayInfo` 7967's box at the template's 0.7 scale.
    const ORB: [[f32; 3]; 2] = [[-14.7, -34.2, -33.7], [14.6, 34.4, 33.7]];

    #[test]
    fn a_large_object_is_in_reach_from_its_side() {
        let placement = Transform::from_translation(wow_to_bevy([100.0, 200.0, 50.0]));
        let at = |x: f32, y: f32, z: f32| wow_to_bevy([100.0 + x, 200.0 + y, 50.0 + z]);
        // 12 yd out along x: past any centre reach, inside the box grown by 5.
        assert!(in_box(ORB, 0.7, 5.0, &placement, at(12.0, 0.0, 0.0)));
        assert!(!in_box(ORB, 0.7, 5.0, &placement, at(15.5, 0.0, 0.0)));
        // The box is longer along y.
        assert!(in_box(ORB, 0.7, 5.0, &placement, at(0.0, 28.0, 0.0)));
        assert!(!in_box(ORB, 0.7, 5.0, &placement, at(0.0, -29.5, 0.0)));
    }

    #[test]
    fn the_box_turns_with_the_object() {
        // A quarter turn about the vertical swaps which world axis the long side runs along.
        let placement =
            Transform::from_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
        assert!(in_box(
            ORB,
            0.7,
            5.0,
            &placement,
            wow_to_bevy([28.0, 0.0, 0.0])
        ));
        assert!(!in_box(
            ORB,
            0.7,
            5.0,
            &placement,
            wow_to_bevy([0.0, 28.0, 0.0])
        ));
    }

    #[test]
    fn an_empty_box_is_a_cube_of_the_reach() {
        let placement = Transform::default();
        let empty = [[0.0; 3]; 2];
        assert!(in_box(
            empty,
            1.0,
            5.0,
            &placement,
            Vec3::new(4.9, 0.0, 4.9)
        ));
        assert!(!in_box(
            empty,
            1.0,
            5.0,
            &placement,
            Vec3::new(5.0, 0.0, 0.0)
        ));
    }

    #[test]
    fn each_type_has_its_constructors_distance() {
        for (types, want) in [
            (&[0, 1, 3, 5, 6, 10, 19, 34][..], 5.0),
            (&[2, 9, 24, 26, 27][..], 5.555_555_3),
            (&[4][..], 10.0),
            (&[7, 32][..], 3.0),
            (&[12][..], 0.0),
            (&[17][..], 100.0),
        ] {
            for &t in types {
                assert_eq!(go_interact_distance(t), want, "type {t}");
            }
        }
    }
}
