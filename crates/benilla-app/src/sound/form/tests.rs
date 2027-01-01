use benilla_protocol::field::FIELD_UNIT_BYTES_2;
use benilla_protocol::messages::ObjectType;
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};

use super::super::test_rig::{kit, Rig};
use super::*;
use benilla_session::net::{ObjectStore, SelfGuid};

const ME: u64 = 0x0000_0000_0000_0007;
const OTHER: u64 = 0x0000_0000_0000_0009;
const CUTOFF: f32 = 50.0;

/// The client with the install's form rows, our player and another, the kit on a mock device.
fn client(data: &std::path::Path) -> (Rig, Entity) {
    let mut chain = benilla_formats::open_chain(data).expect("open chain");
    let forms = benilla_formats::load_shapeshift_forms(&mut chain).expect("SpellShapeshiftForm");
    let mut rig = Rig::in_client([kit(LEAVE_KIT, CUTOFF)], []);
    rig.world.insert_resource(crate::windows::action::Spells {
        forms,
        ..crate::windows::action::Spells::empty_for_tests()
    });
    let me = rig.object(ME, EntityKind::Player, None);
    rig.world.entity_mut(me).insert(SelfPlayer);
    rig.world.resource_mut::<SelfGuid>().0 = Some(ME);
    let other = rig.object(OTHER, EntityKind::Player, None);
    for unit in [me, other] {
        created(&mut rig.world, unit);
    }
    (rig, me)
}

/// Gives `unit`'s store the kind a create gives it, which the field watches ask.
fn created(world: &mut World, unit: Entity) {
    let mut store = world.get_mut::<ObjectStore>(unit).expect("a store");
    store.0 = std::mem::take(&mut store.0).into_created(ObjectType::Player);
}

/// `guid`'s form byte, as a values update brings it.
fn set_form(rig: &mut Rig, guid: u64, form: u8) {
    let fields = ObjectFields::from_pairs(&[(FIELD_UNIT_BYTES_2, u32::from(form) << 24)]);
    let values = SessionEvent::ObjectValues { guid, fields };
    crate::net::handlers::dispatch(&mut rig.world, vec![values]);
}

/// The morph kit's plays since the last take, as `(priority, volume)`.
fn take(rig: &mut Rig) -> Vec<(Priority, f32)> {
    let channels = std::mem::take(&mut rig.out().channels);
    channels
        .iter()
        .filter(|c| c.tag().kit == LEAVE_KIT)
        .map(|c| (c.tag().priority, c.shot_volume()))
        .collect()
}

/// How often the kit plays as `guid`'s form byte goes from `old` to `new`.
fn plays(rig: &mut Rig, guid: u64, old: u8, new: u8) -> usize {
    set_form(rig, guid, old);
    take(rig);
    set_form(rig, guid, new);
    take(rig).len()
}

/// The form list of `0x6da29f`-`0x6da2bd`, against every form of the install and back to none.
#[test]
fn leaving_one_of_the_eight_druid_forms_plays_the_morph_sound_once() {
    let data = benilla_formats::wow_data_or_skip!();
    let (mut rig, _) = client(&data);
    let forms = &rig.world.resource::<crate::windows::action::Spells>().forms;
    let mut ids: Vec<u8> = forms.keys().map(|&f| f as u8).collect();
    ids.sort_unstable();
    for old in [1, 2, 3, 4, 5, 8, 17, 18, 19, 27, 29, 30, 31] {
        assert!(ids.contains(&old), "the install has form {old}");
    }
    let sounding: Vec<u8> = ids
        .into_iter()
        .filter(|&old| match plays(&mut rig, ME, old, 0) {
            0 => false,
            n => {
                assert_eq!(n, 1, "form {old}");
                true
            }
        })
        .collect();
    assert_eq!(sounding, [1, 2, 3, 4, 5, 8, 29, 31]);
}

/// `0x721ca0` asks the new form: none and a stance are not shapeshifted.
#[test]
fn a_change_to_another_form_sounds_only_into_a_stance() {
    let data = benilla_formats::wow_data_or_skip!();
    let (mut rig, _) = client(&data);
    for (old, new, heard) in [
        (5, 1, 0),  // bear to cat
        (1, 29, 0), // cat to flight
        (5, 31, 1), // bear to Moonkin, a stance
        (1, 2, 1),  // cat to Tree of Life, a stance
        (31, 5, 0), // Moonkin to bear
        (0, 31, 0), // into Moonkin
        (0, 5, 0),  // into bear
    ] {
        assert_eq!(plays(&mut rig, ME, old, new), heard, "{old} -> {new}");
    }
    assert_eq!(plays(&mut rig, OTHER, 5, 0), 0, "another druid's bear form");
}

/// Our own play (`0x6da2f5`-`0x6da35a`): priority 110, and with `Sound_ListenerAtCharacter` on no
/// position at 0.65, off at our unit in full.
#[test]
fn the_morph_sound_is_our_own_units() {
    let data = benilla_formats::wow_data_or_skip!();
    let (mut rig, me) = client(&data);
    let at = Vec3::new(10.0, 0.0, 0.0);
    rig.world.get_mut::<Transform>(me).unwrap().translation = at;
    let far = at + Vec3::X * (CUTOFF + 1.0);
    for (at_character, listener, heard) in [
        (true, far, vec![(Priority::OWN, 0.65)]),
        (false, at, vec![(Priority::OWN, 1.0)]),
        (false, far, vec![]),
    ] {
        rig.world
            .resource_mut::<SoundConfig>()
            .listener_at_character = at_character;
        rig.listen_at(listener);
        set_form(&mut rig, ME, 5);
        take(&mut rig);
        set_form(&mut rig, ME, 0);
        assert_eq!(take(&mut rig), heard, "{at_character} {listener}");
    }
}
