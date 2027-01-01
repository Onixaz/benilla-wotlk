//! A GameObject's use range (`0x70fa70`): our position, in the object's own space, against its
//! model's box grown by the reach. The grayed cursor, the right-click, a walk's arrival and the
//! interact target's watchdog all ask it, so a large object is in range from its sides, however
//! far its centre is.

use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use bevy::prelude::*;

use super::lock::LockOutcome;
use benilla_session::net::ObjectStore;

const GO_TYPE_DOOR: i32 = 0;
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

/// A clip's bounds, kept in the mesh's frame, as a box in the model's own (WoW) axes.
fn model_box(min: Vec3, max: Vec3) -> [[f32; 3]; 2] {
    let (a, b) = (bevy_to_wow(min), bevy_to_wow(max));
    [
        std::array::from_fn(|i| a[i].min(b[i])),
        std::array::from_fn(|i| a[i].max(b[i])),
    ]
}

/// Whether `player` is strictly within `reach` of one of a chair's `seats`: a row along the
/// object's own y axis, one yard apart and centred on its origin, scaled with it (`0x4f55f0`).
fn seat_within(seats: u32, scale: f32, reach: f32, placement: &Transform, player: Vec3) -> bool {
    let first = -((seats as f32 - 1.0) * 0.5);
    (0..seats).any(|k| {
        let along = (first + k as f32) * scale;
        let seat = placement.translation + placement.rotation * wow_to_bevy([0.0, along, 0.0]);
        seat.distance_squared(player) < reach * reach
    })
}

/// What the range check reads beside the object. Everything but the object lookups is optional:
/// a harness without the `GameObjectDisplayInfo` catalog measures from the object's origin.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct GoUseRange<'w, 's> {
    templates: Option<Res<'w, crate::game_world::go_templates::GameObjectTemplates>>,
    locks: Option<Res<'w, crate::game_world::go_templates::Locks>>,
    spells: Option<Res<'w, crate::windows::action::Spells>>,
    skill_lines: Option<Res<'w, crate::windows::spellbook::SkillLines>>,
    items: Option<Res<'w, crate::items::Items>>,
    objects: crate::net::Objects<'w, 's>,
    known: Option<Res<'w, crate::windows::action::PlayerActions>>,
    spell_mods: Option<Res<'w, crate::spell::SpellModifiers>>,
    range_units: crate::spell::RangeUnits<'w, 's>,
    gameobjects: Option<Res<'w, crate::units::entities::GameObjects>>,
    anims: Query<'w, 's, &'static crate::game_world::go_anim::GoAnim>,
    playing: Query<
        'w,
        's,
        (
            &'static benilla_world::rig_anim::AnimPlayer,
            &'static benilla_assets::ModelAnimations,
        ),
    >,
}

impl GoUseRange<'_, '_> {
    /// Whether the GameObject `entity` is within use range of us at `player`.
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
        let state = crate::game_world::go_anim::go_state(self.anims.get(entity).ok(), store);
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
        if go_type == GO_TYPE_SPELL_FOCUS {
            return placement.translation.distance_squared(player) <= reach * reach;
        }
        let geo_box = if go_type == GO_TYPE_DOOR {
            self.sequence_box(entity)
        } else {
            match self.object_box(template, store) {
                Some(geo_box) => geo_box,
                None => return false,
            }
        };
        let scale = store.0.object_scale_x().unwrap_or(1.0);
        if !in_box(geo_box, scale, reach, placement, player) {
            return false;
        }
        match go_type {
            // A chair then wants a seat within its own distance (`0x711db0`); a barber chair has
            // the one (`0x8c8de0`). A template not yet answered reads one seat.
            GO_TYPE_CHAIR | GO_TYPE_BARBER_CHAIR => {
                let seats = match go_type {
                    GO_TYPE_BARBER_CHAIR => 1,
                    _ => template.map_or(1, |t| t.seats),
                };
                seat_within(
                    seats,
                    scale,
                    go_interact_distance(go_type),
                    placement,
                    player,
                )
            }
            _ => true,
        }
    }

    /// The box of any type but a door: the template display's `GameObjectDisplayInfo` row
    /// (`0x70fb9b`), else the loaded model's header box (`0x70fbe6`); `None`, out of range, while
    /// the model has not loaded (`0x70fbd7`). Without the catalog, an empty box.
    fn object_box(
        &self,
        template: Option<&crate::game_world::go_templates::GoTemplate>,
        store: &ObjectStore,
    ) -> Option<[[f32; 3]; 2]> {
        let Some(gameobjects) = self.gameobjects.as_deref() else {
            return Some(Default::default());
        };
        template
            .and_then(|t| gameobjects.geo_box(t.display_id))
            .or_else(|| {
                let display = store.0.gameobject_displayid()?;
                let [min, max] = gameobjects.loaded_box(u32::try_from(display).ok()?)?;
                Some(model_box(min, max))
            })
    }

    /// A door's box: the bounds of the sequence its model is playing (`0x70fb3f`-`0x70fb8c`), so an
    /// open door's swung leaf counts. A model not loaded yet, or with nothing armed, reads an
    /// empty box, as a sequence the reference cannot find does (`0x82ced0`'s miss); the reference
    /// waits for the load instead.
    fn sequence_box(&self, entity: Entity) -> [[f32; 3]; 2] {
        let Some(clip) = self
            .playing
            .get(entity)
            .ok()
            .and_then(|(player, anims)| crate::game_world::go_anim::newest_clip(player, anims))
        else {
            return Default::default();
        };
        model_box(clip.bounds_min, clip.bounds_max)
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
            LockOutcome::OpenByKey(entry) => key_opener(
                self.items.as_deref()?.template_cached(entry)?,
                &self.spells.as_deref()?.catalog,
            ),
            LockOutcome::Unlocked | LockOutcome::Unmet => None,
        }
    }
}

/// A key's opener (`0x707c60`): its first ON_USE spell with an `OPEN_LOCK` effect. A key without
/// one names no opener, so the type's distance holds.
fn key_opener(
    key: &benilla_protocol::messages::ItemInfo,
    catalog: &benilla_formats::SpellCatalog,
) -> Option<u32> {
    key.spells
        .iter()
        .filter(|s| s.trigger == 0)
        .map(|s| s.spell_id)
        .find(|&id| catalog.get(id).is_some_and(|s| s.open_lock.is_some()))
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// A door reads the bounds of the sequence it plays: a leaf swung open along the model's y
    /// reaches further that way than the closed box.
    #[test]
    fn a_doors_box_is_its_playing_sequence_in_the_models_axes() {
        let (closed_min, closed_max) = ([-0.5, -2.0, 0.0], [0.5, 2.0, 4.0]);
        let (open_min, open_max) = ([-0.5, -2.0, 0.0], [0.5, 6.0, 4.0]);
        // The clips keep their bounds in the mesh's frame, min and max re-derived per axis.
        let clip = |min: [f32; 3], max: [f32; 3]| {
            let (a, b) = (wow_to_bevy(min), wow_to_bevy(max));
            model_box(a.min(b), a.max(b))
        };
        assert_eq!(clip(closed_min, closed_max), [closed_min, closed_max]);
        let placement = Transform::default();
        let past_the_leaf = wow_to_bevy([0.0, 9.0, 1.0]);
        assert!(!in_box(
            clip(closed_min, closed_max),
            1.0,
            5.0,
            &placement,
            past_the_leaf
        ));
        assert!(in_box(
            clip(open_min, open_max),
            1.0,
            5.0,
            &placement,
            past_the_leaf
        ));
    }

    /// A bench's seats run along its own y, a yard apart and scaled with it; the reach is strict.
    #[test]
    fn a_chair_wants_a_seat_within_its_distance() {
        let placement = Transform::from_translation(wow_to_bevy([10.0, 20.0, 0.0]))
            .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
        // Turned a quarter, the bench's y runs along world x; three seats at -1, 0 and +1.
        let at = |x: f32, y: f32| wow_to_bevy([10.0 + x, 20.0 + y, 0.0]);
        assert!(seat_within(3, 1.0, 3.0, &placement, at(3.9, 0.0)));
        assert!(!seat_within(1, 1.0, 3.0, &placement, at(3.9, 0.0)));
        assert!(!seat_within(3, 1.0, 3.0, &placement, at(0.0, 3.9)));
        // Scaled by two, the end seats sit two yards out.
        assert!(seat_within(3, 2.0, 3.0, &placement, at(-4.9, 0.0)));
        // Exactly the reach is out, and no seats is never in reach.
        assert!(!seat_within(1, 1.0, 3.0, &placement, at(0.0, 3.0)));
        assert!(!seat_within(0, 1.0, 3.0, &placement, at(0.0, 0.0)));
    }

    /// A key's opener is its first ON_USE spell that opens a lock; any other use spell, or an
    /// equip spell that opens one, names none.
    #[test]
    fn a_keys_opener_is_its_on_use_open_lock_spell() {
        use benilla_formats::{OpenLock, SpellCatalog, SpellDisplay};
        use benilla_protocol::messages::ItemSpellEntry;
        let opens = || SpellDisplay {
            open_lock: Some(OpenLock {
                lock_type: 0,
                effect: 0,
            }),
            ..Default::default()
        };
        let catalog = SpellCatalog::from_displays(
            [(10, SpellDisplay::default()), (20, opens()), (30, opens())]
                .into_iter()
                .collect(),
        );
        let entry = |index, spell_id, trigger| ItemSpellEntry {
            index,
            spell_id,
            trigger,
            charges: 0,
            cooldown_ms: -1,
            category: 0,
            category_cooldown_ms: -1,
        };
        let key = |spells| benilla_protocol::messages::ItemInfo {
            spells,
            ..crate::items::test_template("Key")
        };
        assert_eq!(key_opener(&key(vec![]), &catalog), None);
        assert_eq!(
            key_opener(&key(vec![entry(0, 10, 0)]), &catalog),
            None,
            "a use spell that opens nothing"
        );
        assert_eq!(
            key_opener(&key(vec![entry(0, 20, 1)]), &catalog),
            None,
            "an equip spell"
        );
        assert_eq!(
            key_opener(
                &key(vec![entry(0, 10, 0), entry(1, 30, 0), entry(2, 20, 0)]),
                &catalog
            ),
            Some(30)
        );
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
