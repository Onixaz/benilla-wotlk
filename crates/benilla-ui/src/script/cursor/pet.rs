//! The pet bar's one drag verb, `PickupPetAction`: a pickup with an empty cursor, a drop with a pet
//! payload held (`PetActionBarFrame.lua:252-283`). Only a pet slot makes or takes the payload, a
//! word carried verbatim, so a drag only rearranges the bar the server sent. A drop clears the
//! cursor before deciding and only a write that relocated nothing refills it, so a refused drop
//! loses the payload, as in the reference. Both bar writes, the drop's and the pickup's blank, ask
//! the pet's usability predicate first: on an unusable pet the drop writes nothing and refills
//! nothing, and the pickup holds its action with the slot left as it was.

use crate::script::binding_abi::NumArg;
use mlua::Lua;

use super::{CursorPayload, CursorPetAction};

/// Pet bar slots (`NUM_PET_ACTION_SLOTS`, vmangos `MAX_UNIT_ACTION_BAR_INDEX`). Deviation: slot 11
/// is refused, because the reference's gate (`cmp esi,0xa; jbe`) admits it and neither nor
/// bounds-checks again, so it writes one dword past the array.
const PET_SLOTS: u32 = 10;

/// The slot type as the client masks it.
fn kind(packed: u32) -> u8 {
    ((packed >> 24) & 0x3F) as u8
}

/// A command (7) or reaction (6) word, which the core treats alike.
fn is_token(packed: u32) -> bool {
    matches!(kind(packed), 6 | 7)
}

/// The word as a payload, if it can be one: the reference's jump table takes types 1-7 only, so
/// displacing an empty slot carries nothing.
fn payload_word(packed: u32) -> Option<u32> {
    (1..=7).contains(&kind(packed)).then_some(packed)
}

/// The duplicate scan's compare: all but the autocast bits, any type.
fn same_action(a: u32, b: u32) -> bool {
    a & 0x3FFF_FFFF == b & 0x3FFF_FFFF
}

/// The word a spell pickup leaves in its slot: type 1, id 0. The duplicate scan skips this source,
/// which would otherwise match every other blanked slot.
fn is_blanked_spell(packed: u32) -> bool {
    kind(packed) == 1 && packed & 0xFFFF == 0
}

/// A slot a token occupant may move to, such as an empty or blanked-spell slot.
fn is_relocation_candidate(packed: u32) -> bool {
    !is_token(packed) && packed & 0xFFFF == 0
}

/// What one accepted assignment did.
struct Assigned {
    /// The slot the target's previous occupant was moved to, if it was moved.
    reloc: Option<usize>,
    /// The occupant with nowhere to go, for the cursor; `None` if it was relocated or empty.
    displaced: Option<u32>,
}

/// The assign core, the whole of a drop; `None` is no write and no send. In order: an identical
/// dword is a no-op, a passive spell is refused silently, a duplicate's slot takes the occupant,
/// which makes a drag a swap, else a token occupant needs a candidate slot or the drop aborts. The
/// reference's return, 1 only when nothing was relocated, cannot tell an abort from a relocation;
/// this one can.
fn assign(slots: &mut [u32], target: usize, source: u32, passive: bool) -> Option<Assigned> {
    let occupant = *slots.get(target)?;
    if occupant == source {
        return None;
    }
    if kind(source) == 1 && passive {
        return None;
    }

    let mut reloc = None;
    if !is_blanked_spell(source) {
        reloc = (0..slots.len()).find(|&i| i != target && same_action(slots[i], source));
    }
    if reloc.is_none() && is_token(occupant) {
        // No `j != target` guard, as in the reference: the target's token is never a candidate.
        reloc = (0..slots.len()).find(|&j| is_relocation_candidate(slots[j]));
        reloc?; // the abort: a token with nowhere to go writes and sends nothing
    }

    if let Some(j) = reloc {
        slots[j] = occupant;
    }
    slots[target] = source;
    Some(Assigned {
        reloc,
        displaced: reloc.is_none().then(|| payload_word(occupant)).flatten(),
    })
}

/// The pet bar as one `PickupPetAction` call reads it: the bar-wide state and the ten slots, both read live at the call's start (`0x5d6020` reads the words in place).
struct BarRead {
    bar: crate::script::pet::PetBarLive,
    slots: Vec<crate::script::PetActionView>,
}

/// The held pet action (`0xbd07e4`), read before the clear.
fn held_pet_action(lua: &Lua) -> Option<CursorPetAction> {
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    match &model.cursor {
        Some(CursorPayload::PetAction(held)) => Some(held.clone()),
        _ => None,
    }
}

/// `PickupPetAction(slot)` (`0x5d65c0`), 1-based. A pet whose object does not resolve or is `UNIT_FLAG_POSSESSED` blocks both ends, the gate sitting above the cursor fork. Past it the cursor clears whatever it held (`0x5d6692`): a pet action held before drops on the slot (`0x5d66a0`), else the slot's action goes up through its setter (`0x5d66bf`) and a spell slot blanks, sent and signalled (`0x5d66d5`), so a dragged token is copied, not moved. Returns whether it took or placed.
fn pickup_pet_action(lua: &Lua, read: &mut BarRead, slot: u32) -> bool {
    if !read.bar.pickup_allowed {
        return false;
    }
    let held = held_pet_action(lua);
    super::clear_cursor(&mut crate::script::model_mut_of(lua));
    if let Some(held) = held {
        return place_pet_action(lua, read, slot, held);
    }
    // The pickup's setter refuses without player control (`0x520a80`, `0x520a89`); the clear and
    // a held action's drop above still run. Deviates: 12340 still empties a spell slot after the
    // refused set (`0x5d66c4`-`0x5d66d5`), losing the action with nothing on the cursor; benilla
    // leaves the slot.
    if !crate::script::live::has_control() {
        return false;
    }
    let Some(index) = slot_index(read, slot) else {
        return false;
    };
    let view = read.slots[index].clone();
    let Some(packed) = payload_word(view.packed) else {
        return false;
    };
    let texture = token_icon(lua, packed, view.texture.clone());
    super::set_cursor(
        &mut crate::script::model_mut_of(lua),
        CursorPayload::PetAction(CursorPetAction {
            src_slot: slot,
            packed,
            passive: view.passive,
            texture,
        }),
    );
    // A spell slot keeps its type and autocast bits with id 0, and the server is told. `false` is
    // right: the passive gate reads the source's spell record, and id 0 has none.
    if kind(packed) == 1 {
        if let Some((_, entries)) = write_slot(read, index, packed & 0xFFFF_0000, false) {
            apply_write(lua, &entries);
        }
    }
    true
}

/// The drop of the pet action held before the caller's clear (`0x5d6020`): the bar is written, sent and signalled (`0x5d6257`), then a homeless occupant goes up through the setter. Returns whether anything was written.
fn place_pet_action(lua: &Lua, read: &mut BarRead, slot: u32, held: CursorPetAction) -> bool {
    let Some(index) = slot_index(read, slot) else {
        return false;
    };
    // Read before the write: a displaced word's passive bit and icon are its slot's.
    let occupant_view = read.slots[index].clone();
    let Some((assigned, entries)) = write_slot(read, index, held.packed, held.passive) else {
        return false;
    };
    apply_write(lua, &entries);
    if let Some(packed) = assigned.displaced {
        let texture = token_icon(lua, packed, occupant_view.texture.clone());
        super::set_cursor(
            &mut crate::script::model_mut_of(lua),
            CursorPayload::PetAction(CursorPetAction {
                src_slot: slot,
                packed,
                passive: occupant_view.passive,
                texture,
            }),
        );
    }
    true
}

/// The 0-based index of a 1-based slot on a bar that exists.
fn slot_index(read: &BarRead, slot: u32) -> Option<usize> {
    if !read.bar.has_bar || slot == 0 || slot > PET_SLOTS {
        return None;
    }
    let index = slot as usize - 1;
    (index < read.slots.len()).then_some(index)
}

/// Run [`assign`] on the ten words as read, for the caller's write and send, the pickup's blank too; it asks the usability predicate first, as both callers' send flag makes it (`0x5d5af5`).
fn write_slot(
    read: &mut BarRead,
    target: usize,
    source: u32,
    passive: bool,
) -> Option<(Assigned, Vec<(u32, u32)>)> {
    if !read.bar.actions_usable {
        return None;
    }
    let mut words: Vec<u32> = read.slots.iter().map(|s| s.packed).collect();
    let assigned = assign(&mut words, target, source, passive)?;

    // One `CMSG_PET_SET_ACTION`: the relocation pair first whenever there was one, changed or not,
    // then the target pair.
    let mut entries: Vec<(u32, u32)> = Vec::with_capacity(2);
    if let Some(j) = assigned.reloc {
        entries.push((j as u32, words[j]));
    }
    entries.push((target as u32, words[target]));

    for (i, word) in words.into_iter().enumerate() {
        read.slots[i].packed = word;
    }
    Some((assigned, entries))
}

/// A token's texture is a global's name (`GetPetActionInfo`), which the bar resolves with
/// `getglobal` (`PetActionBarFrame.lua:102`); the cursor holds the path, resolved here.
fn token_icon(lua: &Lua, packed: u32, texture: Option<String>) -> Option<String> {
    if !is_token(packed) {
        return texture;
    }
    lua.globals().get(texture?.as_str()).unwrap_or_default()
}

/// The bar as one call reads it at its start.
fn bar_read(lua: &Lua) -> BarRead {
    BarRead {
        bar: crate::script::pet::live_bar(),
        slots: (1..=PET_SLOTS)
            .map_while(|i| crate::script::pet::live_slot(lua, i))
            .collect(),
    }
}

/// Land a bar write in the pet's words inside the call and signal the bar there (the pickup's `0x5d5ce6`, the drop's `0x5d6257`).
fn apply_write(lua: &Lua, entries: &[(u32, u32)]) {
    crate::script::live::write_live(|l| l.pet_place_action(entries));
    crate::script::tick::fire_event_into(lua, "PET_BAR_UPDATE", Vec::new());
}

/// The cursor fork of `TogglePetAutocast` (`0x5d6763`-`0x5d6781`) and `CastPetAction` (`0x5d6867`-`0x5d687f`): the cursor clears whatever it held, and a pet action held before drops on `slot` with no pickup gate; whether one was held.
pub(crate) fn drop_held_on(lua: &Lua, slot: u32) -> bool {
    let held = held_pet_action(lua);
    super::clear_cursor(&mut crate::script::model_mut_of(lua));
    let Some(held) = held else {
        return false;
    };
    let mut read = bar_read(lua);
    place_pet_action(lua, &mut read, slot, held);
    true
}

/// Register the pet bar's one cursor global.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    lua.globals().set(
        "PickupPetAction",
        lua.create_function(|lua, slot: NumArg| {
            // `is-number` or the usage error, then the inline cast, its low dword handed on (`0x5d660c`);
            // `slot - 1` past 10, unsigned, raises before anything else (`0x5d6615`).
            let slot =
                crate::script::binding_abi::chop_arg(lua, slot, "Usage: PickupPetAction(index)")?
                    as u32;
            if slot.wrapping_sub(1) > 10 {
                return Err(mlua::Error::runtime("Invalid slot in PickupPetAction"));
            }
            let mut read = bar_read(lua);
            Ok(pickup_pet_action(lua, &mut read, slot))
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::{PetActionView, UiScript};

    /// A hunter's bar words. `FILLER` is vmangos's unused slot, `ACT_DISABLED` with spell 0: type
    /// 1, not a zero word, so it must stay as sent.
    const ATTACK: u32 = 0x0700_0002;
    const FOLLOW: u32 = 0x0700_0001;
    const DEFENSIVE: u32 = 0x0600_0001;
    const CLAW: u32 = 0xC100_0BC2;
    const GROWL: u32 = 0x8100_0EC0;
    const BITE: u32 = 0x8100_0EC1;
    const FILLER: u32 = 0x8100_0000;

    /// A token drag always takes this path: a token pickup leaves its slot as it was.
    #[test]
    fn a_source_still_on_the_bar_swaps_with_its_destination() {
        let mut bar = [CLAW, GROWL, FILLER, ATTACK];
        let a = assign(&mut bar, 1, CLAW, false).unwrap();
        assert_eq!(bar[1], CLAW, "the source word landed");
        assert_eq!(a.reloc, Some(0), "and its own old slot took the occupant");
        assert_eq!(bar[0], GROWL);
        assert_eq!(a.displaced, None, "nothing left over to carry");
    }

    /// The pickup's blank (the duplicate scan skips it) leaves no copy to swap with.
    #[test]
    fn a_blanked_source_displaces_the_occupant_instead_of_swapping() {
        let mut bar = [CLAW, GROWL, FILLER, ATTACK];
        assign(&mut bar, 0, CLAW & 0xFFFF_0000, false).unwrap();
        assert_eq!(bar[0], CLAW & 0xFFFF_0000, "the pickup blanked slot 0");
        let a = assign(&mut bar, 1, CLAW, false).unwrap();
        assert_eq!(bar[1], CLAW);
        assert_eq!(a.reloc, None);
        assert_eq!(a.displaced, Some(GROWL));
    }

    #[test]
    fn a_token_occupant_is_relocated_not_displaced() {
        let mut bar = [CLAW, ATTACK, FILLER, DEFENSIVE];
        let a = assign(&mut bar, 1, BITE, false).unwrap();
        assert_eq!(bar[1], BITE);
        assert_eq!(a.reloc, Some(2), "ATTACK moved to the filler slot");
        assert_eq!(bar[2], ATTACK);
        assert_eq!(a.displaced, None, "nothing is left over to carry");
    }

    #[test]
    fn a_token_occupant_with_no_candidate_aborts_entirely() {
        let mut bar = [CLAW, ATTACK, GROWL, DEFENSIVE];
        let before = bar;
        assert!(assign(&mut bar, 1, BITE, false).is_none());
        assert_eq!(bar, before, "nothing written");
    }

    #[test]
    fn the_self_drop_and_the_passive_source_are_no_ops() {
        let mut bar = [CLAW, GROWL, FILLER, ATTACK];
        assert!(assign(&mut bar, 0, CLAW, false).is_none());
        assert!(assign(&mut bar, 1, CLAW, true).is_none(), "passive source");
        // The autocast bit is part of the compare: flipped, the same spell writes.
        assert!(assign(&mut bar, 0, CLAW & !0x4000_0000, false).is_some());
    }

    fn view(packed: u32, name: &str) -> PetActionView {
        PetActionView {
            name: (packed != 0).then(|| name.to_string()),
            packed,
            ..Default::default()
        }
    }

    /// A token slot as fed: `name` and `texture` are global names, as from `GetPetActionInfo`.
    fn token_view(packed: u32, name: &str, texture: &str) -> PetActionView {
        PetActionView {
            is_token: true,
            texture: Some(texture.to_string()),
            ..view(packed, name)
        }
    }

    /// A hunter's default bar, as vmangos `CharmInfo::InitPetActionBar` lays it out.
    fn hunter_bar() -> Vec<PetActionView> {
        vec![
            token_view(ATTACK, "PET_ACTION_ATTACK", "PET_ATTACK_TEXTURE"),
            token_view(FOLLOW, "PET_ACTION_FOLLOW", "PET_FOLLOW_TEXTURE"),
            token_view(0x0700_0003, "PET_ACTION_WAIT", "PET_WAIT_TEXTURE"),
            view(CLAW, "Claw"),
            view(GROWL, "Growl"),
            view(FILLER, ""),
            view(FILLER, ""),
            token_view(0x0600_0002, "PET_MODE_AGGRESSIVE", "PET_AGGRESSIVE_TEXTURE"),
            token_view(DEFENSIVE, "PET_MODE_DEFENSIVE", "PET_DEFENSIVE_TEXTURE"),
            token_view(0x0600_0000, "PET_MODE_PASSIVE", "PET_PASSIVE_TEXTURE"),
        ]
    }

    fn bar_script() -> (UiScript, crate::script::live::TestView) {
        let s = UiScript::new().unwrap();
        let pets = crate::script::live::lend_pets(true, true, true, hunter_bar());
        (s, pets)
    }

    #[test]
    fn picking_up_a_spell_blanks_its_slot_and_sends() {
        let (s, mut pets_v) = bar_script();
        crate::script::live::lending(&mut pets_v, || {
            assert!(s.eval::<bool>("return PickupPetAction(4)").unwrap());
            assert!(
                matches!(s.cursor_payload(), Some(crate::script::CursorPayload::PetAction(c)) if c.src_slot == 4),
                "{:?}",
                s.cursor_payload()
            );
            assert_eq!(
                crate::script::live::take_test_pet_writes(),
                vec![vec![(3, CLAW & 0xFFFF_0000)]],
                "one pair, 0-based, the id zeroed and everything else kept"
            );
        });
    }

    /// `CastPetAction` with a pet action held drops it on the slot and presses nothing (`0x5d6854`-`0x5d688c`), unless the pet is possessed or missing.
    #[test]
    fn a_press_with_a_pet_action_held_drops_it() {
        for allowed in [true, false] {
            let s = UiScript::new().unwrap();
            let mut pets_v = crate::script::live::lend_pets(true, true, true, hunter_bar());
            crate::script::live::lending(&mut pets_v, || {
                s.run("PickupPetAction(4)").unwrap();
            });
            crate::script::live::take_test_pet_writes();
            // The pickup blanked slot 4.
            let mut bar = hunter_bar();
            bar[3] = view(CLAW & 0xFFFF_0000, "");
            let mut pets_v = crate::script::live::lend_pets(true, true, allowed, bar);
            crate::script::live::lending(&mut pets_v, || {
                s.run("CastPetAction(5)").unwrap();
            });
            let wrote = crate::script::live::take_test_pet_writes();
            assert_eq!(!wrote.is_empty(), allowed, "{wrote:?}");
            let held = match s.cursor_payload() {
                Some(CursorPayload::PetAction(held)) => held.packed,
                other => panic!("{other:?}"),
            };
            assert_eq!(held, if allowed { GROWL } else { CLAW });
        }
    }

    #[test]
    fn a_dragged_token_carries_a_resolved_icon_path() {
        let s = UiScript::new().unwrap();
        let mut pets_v = crate::script::live::lend_pets(true, true, true, hunter_bar());
        crate::script::live::lending(&mut pets_v, || {
            s.run(r#"PET_ATTACK_TEXTURE = "Interface\\Icons\\Ability_GhoulFrenzy""#)
                .unwrap();

            s.run("PickupPetAction(1)").unwrap();
            let Some(CursorPayload::PetAction(p)) = s.cursor_payload() else {
                panic!("the command word is on the cursor")
            };
            assert_eq!(
                p.texture.as_deref(),
                Some("Interface\\Icons\\Ability_GhoulFrenzy"),
                "the global was resolved, not carried as a name"
            );

            // An unset global resolves to no icon, not to its own name.
            s.run("ClearCursor() PET_ATTACK_TEXTURE = nil PickupPetAction(1)")
                .unwrap();
            let Some(CursorPayload::PetAction(p)) = s.cursor_payload() else {
                panic!("still picked up")
            };
            assert_eq!(p.texture, None);
        });
    }

    /// The write asks the pet's usability predicate first, and the app's answer is the one the bar
    /// last pushed. The pickup still lifts its action, but its blank is refused, so the slot keeps
    /// the word and nothing is sent; the drop clears the cursor before it decides, and its refused
    /// write refills nothing.
    #[test]
    fn an_unusable_bar_writes_nothing_at_either_end() {
        let s = UiScript::new().unwrap();
        let mut pets_v = crate::script::live::lend_pets(true, false, true, hunter_bar());
        crate::script::live::lending(&mut pets_v, || {
            assert!(s.eval::<bool>("return PickupPetAction(4)").unwrap());
            assert!(
                matches!(s.cursor_payload(), Some(crate::script::CursorPayload::PetAction(c))
                if c.src_slot == 4 && c.packed == CLAW),
                "the pickup lifted Claw: {:?}",
                s.cursor_payload()
            );
            assert!(
                crate::script::live::take_test_pet_writes().is_empty(),
                "but its blank was refused, so nothing is sent"
            );

            s.run("PickupPetAction(5)").unwrap();
            assert!(
                s.cursor_payload().is_none(),
                "the drop cleared the cursor and nothing refilled it"
            );
            assert!(
                crate::script::live::take_test_pet_writes().is_empty(),
                "and wrote nothing"
            );

            // Slot 4 was never blanked: a second pickup lifts the whole word, autocast bits and all,
            // where a blanked slot would give the type with id 0.
            s.run("PickupPetAction(4)").unwrap();
            assert!(
                matches!(s.cursor_payload(), Some(crate::script::CursorPayload::PetAction(c))
                if c.packed == CLAW),
                "{:?}",
                s.cursor_payload()
            );
            // Growl kept its slot too: the refused drop never displaced it.
            s.run("ClearCursor() PickupPetAction(5)").unwrap();
            assert!(matches!(
                s.cursor_payload(),
                Some(crate::script::CursorPayload::PetAction(c)) if c.packed == GROWL
            ));
            assert!(crate::script::live::take_test_pet_writes().is_empty());
        });
    }

    /// The same bar made usable takes the same two writes, which is what the test above stops.
    #[test]
    fn a_usable_bar_takes_both_writes() {
        let (s, mut pets_v) = bar_script();
        crate::script::live::lending(&mut pets_v, || {
            s.run("PickupPetAction(4) PickupPetAction(5)").unwrap();
            assert_eq!(
                crate::script::live::take_test_pet_writes().len(),
                2,
                "the pickup's blank and the drop"
            );
        });
    }

    #[test]
    fn picking_up_a_token_leaves_the_slot_alone() {
        let (s, mut pets_v) = bar_script();
        crate::script::live::lending(&mut pets_v, || {
            assert!(s.eval::<bool>("return PickupPetAction(1)").unwrap());
            assert!(
                crate::script::live::take_test_pet_writes().is_empty(),
                "nothing was written, so nothing is sent"
            );
        });
    }

    #[test]
    fn a_drag_between_two_spell_slots_sends_twice_and_carries_the_occupant() {
        let (s, mut pets_v) = bar_script();
        crate::script::live::lending(&mut pets_v, || {
            s.run("PickupPetAction(4) PickupPetAction(5)").unwrap();
            assert_eq!(
                crate::script::live::take_test_pet_writes(),
                vec![vec![(3, CLAW & 0xFFFF_0000)], vec![(4, CLAW)]]
            );
            assert!(
                matches!(s.cursor_payload(), Some(crate::script::CursorPayload::PetAction(c)) if c.src_slot == 5),
                "Growl was displaced and is now held, addressed as the slot it came from: {:?}",
                s.cursor_payload()
            );
        });
    }

    /// The relocation and the write share one send: the server counts the pairs by body size
    /// (vmangos `Server/Packets/Pet.cpp:56`).
    #[test]
    fn dropping_onto_a_token_relocates_it_in_one_send() {
        let (s, mut pets_v) = bar_script();
        crate::script::live::lending(&mut pets_v, || {
            s.run("PickupPetAction(4) PickupPetAction(1)").unwrap();
            let sends = crate::script::live::take_test_pet_writes();
            assert_eq!(sends.len(), 2, "the pickup's blank, then the drop");
            assert_eq!(
            sends[1],
            vec![(3, ATTACK), (0, CLAW)],
            "the relocation pair FIRST, then the write — the binary's own order. And the slot the \
             spell was just picked OUT of is the first candidate, so Attack lands there."
        );
            assert!(s.cursor_payload().is_none());
        });
    }

    /// The reachable refusal is a passive spell, which the pickup does not gate; its blank
    /// already went to the server, which is how a pet spell is taken off the bar.
    #[test]
    fn a_refused_drop_eats_the_payload() {
        let s = UiScript::new().unwrap();
        let mut bar = hunter_bar();
        bar[3] = PetActionView {
            passive: true,
            ..view(CLAW, "Claw")
        };
        let mut pets_v = crate::script::live::lend_pets(true, true, true, bar);
        crate::script::live::lending(&mut pets_v, || {
            s.run("PickupPetAction(4) PickupPetAction(5)").unwrap();
            assert_eq!(
                crate::script::live::take_test_pet_writes(),
                vec![vec![(3, CLAW & 0xFFFF_0000)]],
                "the pickup's own blank went through; the drop wrote and sent nothing"
            );
            assert!(
                s.cursor_payload().is_none(),
                "and the cursor is empty — the reference cleared it before it ever decided"
            );
        });
    }

    #[test]
    fn slot_eleven_is_refused_rather_than_written_past_the_array() {
        let (s, mut pets_v) = bar_script();
        crate::script::live::lending(&mut pets_v, || {
            assert!(!s.eval::<bool>("return PickupPetAction(11)").unwrap());
            for bad in ["0", "-1", "12", "0/0", "2^31"] {
                let err = s
                    .eval::<bool>(&format!("return PickupPetAction({bad})"))
                    .unwrap_err();
                assert!(
                    err.to_string().contains("Invalid slot in PickupPetAction"),
                    "slot {bad} raises before the cursor is touched (`0x5d6615`): {err}"
                );
            }
            assert!(crate::script::live::take_test_pet_writes().is_empty());
            assert!(s.cursor_payload().is_none());
            // The inline cast keeps the low dword: 2^32 + 1 is slot 1, where `_ftol2` would give
            // 0x80000000 and raise.
            assert!(s.eval::<bool>("return PickupPetAction(2^32 + 1)").unwrap());
            assert!(
                matches!(s.cursor_payload(), Some(crate::script::CursorPayload::PetAction(c)) if c.src_slot == 1),
                "{:?}",
                s.cursor_payload()
            );
        });
    }

    /// The third flag, `pickup_allowed`, is false for a pet that is out of view or possessed.
    #[test]
    fn a_possessed_bar_takes_no_drag_at_all() {
        let s = UiScript::new().unwrap();
        let mut pets_v = crate::script::live::lend_pets(true, true, false, hunter_bar());
        crate::script::live::lending(&mut pets_v, || {
            assert!(!s.eval::<bool>("return PickupPetAction(4)").unwrap());
            assert!(crate::script::live::take_test_pet_writes().is_empty());
        });
    }

    #[test]
    fn the_pet_payload_and_the_action_bar_refuse_each_other() {
        let (mut s, mut pets_v) = bar_script();
        crate::script::live::lending(&mut pets_v, || {
            s.set_action(
                1,
                Some(crate::script::ActionSlot {
                    texture: Some("Interface\\Icons\\Spell_A".into()),
                    kind: 0,
                    action: 133,
                    count: 0,
                    consumable: false,
                    stackable: false,
                    pet_spell: None,
                }),
            );

            s.run(
                r#"
            petshows, barshows = 0, 0
            local f = CreateFrame("Frame", "PetGridListener")
            f:RegisterEvent("PET_BAR_SHOWGRID")
            f:RegisterEvent("ACTIONBAR_SHOWGRID")
            f:SetScript("OnEvent", function()
                if event == "PET_BAR_SHOWGRID" then petshows = petshows + 1 end
                if event == "ACTIONBAR_SHOWGRID" then barshows = barshows + 1 end
            end)
            "#,
            )
            .unwrap();

            s.run("PickupPetAction(4)").unwrap();
            s.tick(0.01);
            assert_eq!(s.eval::<i64>("return petshows").unwrap(), 1);
            assert_eq!(
                s.eval::<i64>("return barshows").unwrap(),
                0,
                "the action bar's grid stays down — nothing can land there"
            );
            // PlaceAction refuses it outright and leaves it held.
            assert!(!s.eval::<bool>("return PlaceAction(1)").unwrap());
            assert!(matches!(
                s.cursor_payload(),
                Some(crate::script::CursorPayload::PetAction(_))
            ));
            assert!(
                s.take_action_sets().is_empty(),
                "and writes nothing to the action bar"
            );
        });
    }
}
