//! The stable master's packet handlers: they write [`StableOpen`] and fire the window's events once their changes apply.

use benilla_protocol::messages::StabledPet;
use benilla_protocol::{SessionEvent, SessionEventKind};
use bevy::prelude::*;

use super::{StableOpen, SPELL_AURA_OPEN_STABLE};
use crate::net::NetHandlerApp;
use crate::ui_host::script::live::UiEvents;
use crate::units::names::NameCache;
use crate::units::unit_auras::UnitAuras;
use crate::windows::action::Spells;
use crate::windows::session::NpcSession;
use benilla_session::net::{ClientCommand, NetCommands, SelfPlayer};
use benilla_ui::frames::action::errors::UiError;

/// Register the stable handlers and the session-end listener.
pub(super) fn register(app: &mut App) {
    use SessionEventKind as K;
    app.net_handler(K::ListStabledPets, on_list)
        .net_handler(K::StableResult, on_result)
        .net_handler(K::Disconnected, on_session_end);
}

/// The connection's end leaves the world (`0x528d5a`): a held master closes as the world leave closes it, then the globals and the record asks go with the session.
fn on_session_end(
    In(_): In<SessionEvent>,
    mut stable_open: ResMut<StableOpen>,
    mut name_waits: Option<ResMut<crate::units::names::NameWaits>>,
    ui: Option<ResMut<UiEvents>>,
) {
    // Its close re-enters through the stable leg of the interaction close it runs (`0x5a0f2c`, `0x513065`).
    let closed = stable_open.close();
    let Some(mut ui) = ui.filter(|_| closed) else {
        stable_open.clear();
        if let Some(waits) = name_waits.as_deref_mut() {
            waits.cancel(|w| matches!(w, crate::units::names::NameWait::Stable(_)));
        }
        return;
    };
    ui.fire("PET_STABLE_CLOSED", vec![]);
    ui.fire("PET_STABLE_CLOSED", vec![]);
    // The close leaves the list for its listeners (`0x5a0f10` clears the master alone); the session's teardown follows them.
    ui.world(|world| {
        if let Some(mut stable_open) = world.get_resource_mut::<StableOpen>() {
            stable_open.clear();
        }
        if let Some(mut waits) = world.get_resource_mut::<crate::units::names::NameWaits>() {
            waits.cancel(|w| matches!(w, crate::units::names::NameWait::Stable(_)));
        }
    });
}

/// A creature record's callback for a stable verb: an unknown entry fails it, which fires nothing (`0x5a0e80`, `0x5a0ea0`).
pub(crate) fn creature_callback(
    world: &mut World,
    callback: benilla_ui::script::StableCallback,
    found: bool,
) {
    if found {
        crate::ui_host::script::safe_world::raise(world, callback.event(), vec![]);
    }
}

fn on_list(
    In(ev): In<SessionEvent>,
    mut stable_open: ResMut<StableOpen>,
    mut names: ResMut<NameCache>,
    ui: Option<ResMut<UiEvents>>,
) {
    if let SessionEvent::ListStabledPets {
        npc,
        num_stable_slots,
        pets,
    } = ev
    {
        let Some(mut ui) = ui else {
            list_stabled_pets(npc, num_stable_slots, pets, &mut stable_open, &mut names);
            return;
        };
        // Another master than the held one takes the interact target before the list is stored (`0x5a11d9`).
        ui.world(move |world| crate::windows::stable::set_master(world, npc));
        ui.world(move |world| {
            world.resource_scope(|world, mut names: Mut<NameCache>| {
                if let Some(mut open) = world.get_resource_mut::<StableOpen>() {
                    list_stabled_pets(npc, num_stable_slots, pets, &mut open, &mut names);
                }
            });
        });
        // The selection resets with the list, then `PET_STABLE_SHOW` (`0x5a11fa`, `0x5a131a`).
        ui.write(benilla_ui::script::UiScript::reset_stable_selection);
        ui.fire("PET_STABLE_SHOW", vec![]);
    }
}

fn on_result(
    In(ev): In<SessionEvent>,
    stable_open: ResMut<StableOpen>,
    commands: Res<NetCommands>,
    self_auras: Query<&UnitAuras, With<SelfPlayer>>,
    spells: Option<Res<Spells>>,
    ui: Option<ResMut<UiEvents>>,
) {
    if let SessionEvent::StableResult { result } = ev {
        let open_stable_aura = || {
            let catalog = spells.as_ref().map(|s| &s.catalog);
            self_auras
                .single()
                .ok()
                .zip(catalog)
                .is_some_and(|(auras, catalog)| {
                    auras.iter().any(|a| {
                        catalog.get(a.spell_id).is_some_and(|rec| {
                            rec.effect_apply_aura.contains(&SPELL_AURA_OPEN_STABLE)
                        })
                    })
                })
        };
        let mut errors = Vec::new();
        let mut tame_failures = Vec::new();
        let update = stable_result(
            result,
            stable_open,
            &mut errors,
            &mut tame_failures,
            &commands,
            open_stable_aura,
        );
        let Some(mut ui) = ui else {
            return;
        };
        // Each refusal shows at the display (`0x5216f0`) in the handler's turn.
        for line in errors {
            crate::windows::action::show_in_turn(&mut ui, "ui_stable", line);
        }
        // The exotic refusal's line shows in the handler's turn, as the tame failure's does.
        for reason in tame_failures {
            crate::windows::action::show_in_turn(
                &mut ui,
                "ui_stable",
                crate::windows::pet::tame_failure_line(reason),
            );
        }
        if update {
            ui.fire("PET_STABLE_UPDATE", vec![]);
        }
    }
}

/// `MSG_LIST_STABLED_PETS`, sent unprompted for the gossip stable option, which opens the window,
/// and in answer to a refresh.
fn list_stabled_pets(
    npc: u64,
    num_stable_slots: u8,
    pets: Vec<StabledPet>,
    stable_open: &mut StableOpen,
    names: &mut NameCache,
) {
    debug!(
        "net: stable master {npc:#x} listed {} pets ({num_stable_slots} slots bought)",
        pets.len()
    );
    // Seed the pet-name cache from the rows, the pair `SMSG_PET_NAME_QUERY_RESPONSE` would carry:
    // stock `PetStable.lua:163` hands `UnitName("pet")` to a tooltip whose `SetText` raises on nil,
    // and this cache starts each world session empty, as 12340's pet-name cache does (persistence
    // off, cleared at world entry, `0x52b7c4`).
    for pet in &pets {
        // A held record of the same name keeps its timestamp, which the rows do not carry.
        if !pet.name.is_empty() && names.cached_pet(pet.pet_number) != Some(pet.name.as_str()) {
            names.insert_pet(pet.pet_number, pet.name.clone());
        }
    }
    stable_open.open(npc, num_stable_slots, pets);
}

/// `SMSG_STABLE_RESULT`, handled as the reference's jump table does (`0x5a181a`): 1 shows `ERR_NOT_ENOUGH_MONEY`, 8 and 9 re-request the list, as no success carries one, 10 counts a bought slot and re-requests, 11 owes `PET_STABLE_UPDATE` (`0x5a1904`), 12 shows the exotic tame failure, and 2-7 show nothing. With no stable master held, the re-request goes out only under an open-stable aura, aimed at no master (`0x5a1879`). Whether the update is owed.
fn stable_result(
    result: u8,
    mut stable_open: impl std::ops::DerefMut<Target = StableOpen>,
    errors: &mut Vec<UiError>,
    tame_failures: &mut Vec<u8>,
    net_commands: &NetCommands,
    open_stable_aura: impl FnOnce() -> bool,
) -> bool {
    use benilla_protocol::messages::stable_result as code;
    // Before the guid test, as in the reference: the count moves even with no stable open.
    if result == code::SUCCESS_BUY_SLOT {
        stable_open.num_stable_slots = stable_open.num_stable_slots.saturating_add(1);
    }
    match result {
        code::ERR_MONEY => {
            debug!("net: stable purchase refused — not enough money");
            errors.push(UiError::key("ERR_NOT_ENOUGH_MONEY"));
        }
        code::SUCCESS_STABLE | code::SUCCESS_UNSTABLE | code::SUCCESS_BUY_SLOT => {
            let npc = match stable_open.npc() {
                Some(npc) => npc,
                None if open_stable_aura() => 0,
                None => {
                    debug!("net: stable success {result} with no stable master — no re-list");
                    return false;
                }
            };
            debug!("net: stable action succeeded (code {result}) — re-listing");
            let _ = net_commands.0.send(ClientCommand::ListStabledPets { npc });
        }
        code::UPDATE => return true,
        code::ERR_EXOTIC => tame_failures.push(result),
        _ => debug!("net: stable result {result} — no client-visible effect"),
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::messages::stable_result as code;

    /// The session end's close keeps the list for its `PET_STABLE_CLOSED` listeners (`0x5a0f10` clears the master alone); the teardown empties it after them.
    #[test]
    fn the_session_ends_close_listeners_read_the_list() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        let mut open = StableOpen::default();
        let pet = StabledPet {
            pet_number: 7,
            creature_entry: 1,
            level: 80,
            name: "Rex".into(),
            flags: 0,
        };
        open.open(0x42, 1, vec![pet]);
        world.insert_resource(open);
        world.init_resource::<UiEvents>();
        world
            .run_system_once_with(on_session_end, SessionEvent::LoggedOut)
            .unwrap();
        assert_eq!(world.resource::<StableOpen>().pets.len(), 1);
        assert_eq!(
            world.resource::<UiEvents>().names(),
            ["PET_STABLE_CLOSED", "PET_STABLE_CLOSED", "<world>"]
        );
        crate::ui_host::script::live::fire_handler_events(&mut world);
        assert!(world.resource::<StableOpen>().pets.is_empty());
    }

    #[test]
    fn a_re_listed_pet_keeps_its_records_name_timestamp() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let mut names = NameCache::default();
        names.insert_pet(7, "Rex".into());
        names.set_pet_stamp(7, 100);
        let rows = vec![StabledPet {
            pet_number: 7,
            creature_entry: 1,
            level: 80,
            name: "Rex".into(),
            flags: 0,
        }];
        list_stabled_pets(0x42, 1, rows, &mut StableOpen::default(), &mut names);
        let pet = 0xF140_0000_0700_002A;
        let store =
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_PETNUMBER, 7),
                (benilla_protocol::field::FIELD_UNIT_PET_NAME_TIMESTAMP, 100),
            ]));
        assert_eq!(
            names.resolve_unit(pet, Some(&store), &commands),
            Some("Rex")
        );
        assert!(rx.try_iter().next().is_none());
    }

    fn run(
        result: u8,
        open: &mut StableOpen,
        aura: bool,
    ) -> (bool, Vec<UiError>, Vec<u8>, Vec<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let mut errors = Vec::new();
        let mut tame = Vec::new();
        let update = stable_result(result, open, &mut errors, &mut tame, &commands, || aura);
        (update, errors, tame, rx.try_iter().collect())
    }

    #[test]
    fn a_success_re_lists_with_the_master_or_under_the_open_stable_aura() {
        let mut open = StableOpen::default();
        let (_, _, _, sent) = run(code::SUCCESS_STABLE, &mut open, false);
        assert!(sent.is_empty(), "no master, no aura");
        let (_, _, _, sent) = run(code::SUCCESS_UNSTABLE, &mut open, true);
        assert!(matches!(
            sent[..],
            [ClientCommand::ListStabledPets { npc: 0 }]
        ));
        open.open(0x42, 0, Vec::new());
        let (_, _, _, sent) = run(code::SUCCESS_BUY_SLOT, &mut open, false);
        assert!(matches!(
            sent[..],
            [ClientCommand::ListStabledPets { npc: 0x42 }]
        ));
        assert_eq!(open.num_stable_slots, 1);
    }

    #[test]
    fn eleven_owes_the_update_and_twelve_is_the_exotic_tame_failure() {
        let mut open = StableOpen::default();
        let (update, _, tame, sent) = run(code::UPDATE, &mut open, false);
        assert!(update && tame.is_empty() && sent.is_empty());
        let (update, errors, tame, _) = run(code::ERR_EXOTIC, &mut open, false);
        assert!(!update);
        assert_eq!(tame, vec![12]);
        assert!(errors.is_empty());
        let (_, errors, _, _) = run(code::ERR_MONEY, &mut open, false);
        assert_eq!(errors[0].key, "ERR_NOT_ENOUGH_MONEY");
    }
}
