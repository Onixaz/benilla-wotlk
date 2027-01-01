//! The account data, host side: [`store::AccountData`] opened at the account login and the world
//! entry, fed by the server's times and bytes, its requests and uploads sent through the world
//! writer in the world and through the character park outside it.
//!
//! As 12340: the account scope opens at the world server's authentication (`0x6b1fcd`), the
//! character scope in the game init, ahead of the UI init (`0x4055cf`), and the character scope
//! closes after the logout's flush (`0x406665`). The character screen asks for the account's times
//! (`CMSG_READY_FOR_ACCOUNT_DATA_TIMES`); the server sends the character's after the login, which
//! the UI init precedes.
//!
//! A slot's load (`0x6b9050`) reads its file at once unless the slot waits for the server; then it
//! is owed, and runs at the step of the times or bytes packet that frees the slot (`0x6b963d`,
//! `0x6b98df`). So at a fresh login every character slot's loader waits for the character's
//! times: the CVar slot 1 and with it `VARIABLES_LOADED` (`0x518bf0`), the character's key set,
//! the macros, the placed frames and the chat windows. The UI shutdown saves (`0x512890`), after
//! which `Config.wtf` is saved, the character's rows dropped and the pending uploads sent
//! (`0x5290a0`-`0x5290bb`).

pub(crate) mod store;

use benilla_protocol::{SessionEvent, SessionEventKind};
use benilla_ui::script::UiScript;
use bevy::prelude::*;

use crate::host::cvars::{Cvars, Scope};
use crate::net::NetHandlerApp;
pub(crate) use store::{AccountData, SlotDef};

pub(crate) struct AccountDataPlugin;

impl Plugin for AccountDataPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AccountData>()
            .init_resource::<ActiveCharacter>()
            .net_handler(SessionEventKind::AccountDataTimes, on_times)
            .net_handler(SessionEventKind::AccountDataUpdate, on_update)
            .init_resource::<ConfigSlotsOwed>()
            .net_handler(SessionEventKind::WorldAuthenticated, open_account_scope);
        // A quit from the world never leaves `InWorld`: the shutdown's saves run on the exit
        // edge, after the UI's own exit tail fired `PLAYER_LOGOUT`.
        crate::shutdown::on_app_exit(
            app,
            save_on_exit
                .after(crate::ui_host::script::shutdown_on_exit)
                .into_configs(),
        );
    }
}

/// The character entering the world, whose slots a server update may name.
#[derive(Resource, Default)]
pub(crate) struct ActiveCharacter(pub(crate) u64);

/// The sync gate as the CVars stand: `synchronizeSettings`, then the slot's own.
pub(crate) fn gate(cvars: &Cvars) -> impl Fn(&SlotDef) -> bool + '_ {
    move |slot: &SlotDef| {
        cvars.flag("synchronizeSettings").unwrap_or(true)
            && slot.gate.is_none_or(|g| cvars.flag(g).unwrap_or(true))
    }
}

/// The world server took the account: its scope opens, waiting for the times, and the account's
/// rows go back to their defaults (`0x7673a0`).
fn open_account_scope(
    In(ev): In<SessionEvent>,
    intent: Res<crate::glue::login::LoginIntent>,
    mut data: ResMut<AccountData>,
    mut cvars: ResMut<Cvars>,
) {
    if !matches!(ev, SessionEvent::WorldAuthenticated { .. }) {
        return;
    }
    if let Some(account) = intent.account() {
        crate::host::local_state::set_account(account);
    }
    let dir =
        crate::host::local_state::account().and_then(|a| crate::host::local_state::account_dir(&a));
    data.initialize(true, dir);
    cvars.reset_scope(Scope::Account);
}

/// The game init's character scope (`0x4055cf`, ahead of the UI init): its slots open under the
/// realm and the char-enum row's name, waiting for the character's times, which only come after
/// the login.
pub(crate) fn open_character_scope(world: &mut World, guid: u64, name: &str) {
    let realm = world
        .get_resource::<benilla_session::char_select::Roster>()
        .and_then(|r| r.realm.as_ref().map(|r| r.name.clone()))
        .unwrap_or_default();
    let dir = crate::host::local_state::account()
        .and_then(|a| crate::host::local_state::character_dir(&a, &realm, name));
    if let Some(mut active) = world.get_resource_mut::<ActiveCharacter>() {
        active.0 = guid;
    }
    if let Some(mut data) = world.get_resource_mut::<AccountData>() {
        data.initialize(false, dir);
    }
}

/// `SMSG_ACCOUNT_DATA_TIMES` (`0x6b94c0`), then each load it frees, in slot order, at its step.
fn on_times(In(ev): In<SessionEvent>, world: &mut World) {
    let SessionEvent::AccountDataTimes(times) = ev else {
        return;
    };
    let due = world.resource_scope(|world, mut data: Mut<AccountData>| {
        let cvars = world.resource::<Cvars>();
        data.on_times(&times, &gate(cvars))
    });
    send_outbox(world);
    run_due_loads(world, due);
}

/// `SMSG_UPDATE_ACCOUNT_DATA` (`0x6b9730`), then the load it frees (`0x6b98df`).
fn on_update(In(ev): In<SessionEvent>, world: &mut World) {
    let SessionEvent::AccountDataUpdate(update) = ev else {
        return;
    };
    let active = world.get_resource::<ActiveCharacter>().map_or(0, |a| a.0);
    let due = world
        .resource_mut::<AccountData>()
        .on_update(&update, active);
    run_due_loads(world, due);
}

/// Run each owed load the packet freed, in turn after the events queued so far, into the in-game
/// UI that asked for it: the slot's callback (`0x6b963d`, `0x6b98df`).
fn run_due_loads(world: &mut World, due: Vec<usize>) {
    if due.is_empty() {
        return;
    }
    crate::ui_host::script::live::in_turn(world, move |world| {
        if !crate::ui_host::script::ingame_ui_up_in(world) {
            return;
        }
        for slot in due {
            if slot == store::CHAT {
                crate::ui_host::script::with_vm_out(
                    world,
                    crate::windows::chat::restore_chat_looks,
                );
                continue;
            }
            let bytes = world
                .get_resource_mut::<AccountData>()
                .and_then(|mut d| d.load(slot))
                .unwrap_or_default();
            crate::ui_host::script::with_vm_out(world, |world, script| match slot {
                store::CONFIG_ACCOUNT | store::CONFIG_CHARACTER => {
                    config_slot_loaded(world, script, slot, &bytes);
                }
                store::BINDINGS_ACCOUNT | store::BINDINGS_CHARACTER => {
                    crate::host::bindings::slot_loaded(world, script, slot, &bytes);
                }
                store::MACROS_ACCOUNT | store::MACROS_CHARACTER => {
                    crate::windows::macros::slot_loaded(world, script, slot, &bytes);
                }
                store::LAYOUT => crate::ui_host::layout::slot_loaded(world, script, &bytes),
                _ => {}
            });
        }
    });
}

/// What the store queued for the server, sent where it was queued: through the world writer in
/// the world, else through the character park, which holds the socket there; whether any went.
pub(crate) fn send_outbox(world: &mut World) -> bool {
    let Some(wires) = world
        .get_resource_mut::<AccountData>()
        .filter(|d| d.has_outbox())
        .map(|mut d| d.take_outbox())
    else {
        return false;
    };
    let in_world = world
        .get_resource::<State<benilla_session::char_select::ClientState>>()
        .is_some_and(|s| *s.get() == benilla_session::char_select::ClientState::InWorld);
    for wire in wires {
        if in_world {
            if let Some(net) = world.get_resource::<benilla_session::net::NetCommands>() {
                let _ = net
                    .0
                    .send(benilla_session::net::ClientCommand::AccountData(wire));
            }
        } else if let Some(park) = world.get_resource::<benilla_session::net::CharPick>() {
            let _ = park
                .0
                .send(benilla_session::net::CharRequest::AccountData(wire));
        }
    }
    true
}

/// When the earliest slot's save timer comes due on the client timers' clock.
pub(crate) fn save_timer_due(world: &World) -> Option<f64> {
    world.get_resource::<AccountData>()?.save_due()
}

/// The earliest slot's save timer (`0x6b9340`), run from the client timers' dispatch: its check,
/// and the upload it queued sent.
pub(crate) fn run_save_timer(world: &mut World) {
    if let Some(mut data) = world.get_resource_mut::<AccountData>() {
        data.run_save_timer();
    }
    send_outbox(world);
}

/// `UploadSettings()` (`0x511f90` -> `0x6b9c60`): flush, queue uploads, and send them now.
pub(crate) fn upload_settings(world: &mut World) {
    if let Some(mut data) = world.get_resource_mut::<AccountData>() {
        data.upload_all();
    }
    send_outbox(world);
}

/// `DownloadSettings()` (`0x511fa0` -> `0x6b9ca0`): flush, queue downloads, and send them now.
pub(crate) fn download_settings(world: &mut World) {
    if let Some(mut data) = world.get_resource_mut::<AccountData>() {
        data.download_all();
    }
    send_outbox(world);
}

/// The account variables' join (`0xbcfb88`): the CVar slots the UI init's load still waits on,
/// one bit per slot.
#[derive(Resource, Default)]
pub(crate) struct ConfigSlotsOwed(u8);

/// The account variables' load (`0x518c80`, at the UI init's `0x52ade7`, after the saved
/// variables): slot 0 then slot 1, each now or when the server frees it ([`config_slot_loaded`]),
/// `VARIABLES_LOADED` once both are in.
pub(crate) fn load_account_variables(world: &mut World, script: &mut UiScript) {
    world.insert_resource(ConfigSlotsOwed(0b11));
    for slot in [store::CONFIG_ACCOUNT, store::CONFIG_CHARACTER] {
        let bytes = match world.get_resource_mut::<AccountData>() {
            Some(mut data) => data.load(slot),
            None => Some(Vec::new()),
        };
        if let Some(bytes) = bytes {
            config_slot_loaded(world, script, slot, &bytes);
        }
    }
}

/// One CVar slot in (`0x518bf0`): its rows into the registry and the VM, the camera from its rows
/// after the character's (`0x518c4c`), and once both are in the view (`0x518c5b`), the tracked
/// state (`0x5128d0`) and `VARIABLES_LOADED` (`0x518c6d`).
fn config_slot_loaded(world: &mut World, script: &mut UiScript, slot: usize, bytes: &[u8]) {
    let scope = if slot == store::CONFIG_ACCOUNT {
        Scope::Account
    } else {
        Scope::Character
    };
    let events = world.get_resource_mut::<Cvars>().map(|mut cvars| {
        if !bytes.is_empty() {
            cvars.load_scope(scope, &String::from_utf8_lossy(bytes));
        }
        for (name, value) in cvars.take_outbox() {
            script.set_cvar_host(&name, &value);
        }
        cvars.take_events()
    });
    for event in events.into_iter().flatten() {
        world.trigger(event);
    }
    let owed = {
        let mut owed = world.get_resource_or_init::<ConfigSlotsOwed>();
        owed.0 &= !(1 << slot);
        owed.0
    };
    if slot == store::CONFIG_CHARACTER {
        crate::player::restore_camera_from_cvars(world);
    }
    if owed != 0 {
        return;
    }
    crate::player::camera_view::load_from_cvars(world);
    // The minimap's town type (`0x57ea60`) and the tracked achievements (`0x5b3840`): character
    // CVars, so only now. A tracking spell the session already holds clears the town type, as its
    // setter did (`0x57ea41`).
    let class_id = world
        .get_resource::<benilla_session::char_select::Roster>()
        .and_then(|r| r.pending_row().map(|row| row.class))
        .unwrap_or(0);
    let tracking = world
        .get_resource::<crate::units::unit_auras::TrackingSpell>()
        .map_or(0, |t| t.0);
    crate::ui_host::script::live::lend_world(world, script, |script| {
        script.load_tracked_state(class_id);
        script.load_tracked_achievements();
        if tracking != 0 {
            script.tracking_spell_moved(tracking);
        }
        script.set_instruction_budget(crate::ui_host::script::addons::LOAD_INSTRUCTION_BUDGET);
        script.fire_event("VARIABLES_LOADED", vec![]);
        script.clear_instruction_budget();
    });
}

/// The slot save (`0x6b9be0`) for each `(slot, bytes)`: written now, uploaded per the gate.
pub(crate) fn save_slots(world: &mut World, slots: &[(usize, Vec<u8>)]) {
    let now = crate::game_loop::timer_clock_now(world);
    let Some(cvars) = world.get_resource::<Cvars>() else {
        return;
    };
    let allowed: Vec<bool> = slots
        .iter()
        .map(|(slot, _)| gate(cvars)(&store::SLOTS[*slot]))
        .collect();
    let Some(mut data) = world.get_resource_mut::<AccountData>() else {
        return;
    };
    for ((slot, bytes), allow) in slots.iter().zip(allowed) {
        data.save(*slot, bytes, &move |_: &SlotDef| allow, now);
    }
}

/// The UI shutdown's writes (`0x528f00`), in its order: the chat cache, the macros, the bindings,
/// the placed frames, then the CVar slots, `Config.wtf` and the flush ([`shutdown`]); whether the
/// flush sent an upload.
pub(crate) fn save_ui(world: &mut World) -> bool {
    crate::windows::chat::settings::save_to_account_data(world);
    crate::windows::macros::save_to_account_data(world);
    crate::host::bindings::save_to_account_data(world);
    crate::ui_host::layout::save_to_account_data(world);
    shutdown(world)
}

/// The CVar half of the UI shutdown (`0x5290a0`-`0x5290bb`): the camera into its rows, the
/// account's and the character's `config-cache.wtf`, `Config.wtf`, the character's rows dropped,
/// and every pending upload sent now: the flush (`0x6b9b90`) kills each pending slot's timer and
/// runs its save (`0x6b9340`), which sends the upload in the call, on every shutdown root; whether
/// one went.
pub(crate) fn shutdown(world: &mut World) -> bool {
    crate::player::save_camera_to_cvars(world);
    let bodies = world.get_resource::<Cvars>().map(|c| {
        (
            c.compose_scope(Scope::Account),
            c.compose_scope(Scope::Character),
        )
    });
    let now = crate::game_loop::timer_clock_now(world);
    if let Some((account, character)) = bodies {
        world.resource_scope(|world, mut data: Mut<AccountData>| {
            let cvars = world.resource::<Cvars>();
            let gate = gate(cvars);
            data.save(store::CONFIG_ACCOUNT, account.as_bytes(), &gate, now);
            data.save(store::CONFIG_CHARACTER, character.as_bytes(), &gate, now);
        });
    }
    crate::host::cvars::save_config_now(world);
    crate::host::cvars::drop_character_cvars(world);
    if let Some(mut data) = world.get_resource_mut::<AccountData>() {
        data.flush();
    }
    send_outbox(world)
}

/// The logout's end: the character's slots close, after [`shutdown`] sent their uploads.
pub(crate) fn release_character(world: &mut World) {
    if let Some(mut data) = world.get_resource_mut::<AccountData>() {
        data.release_character();
    }
    if let Some(mut active) = world.get_resource_mut::<ActiveCharacter>() {
        active.0 = 0;
    }
}

/// The exit edge from the world: the dying VM's last writes folded, then [`shutdown`]; from the
/// glue only `Config.wtf`, which the CVar plugin's own exit save writes.
fn save_on_exit(world: &mut World) {
    let in_ui = world
        .get_resource::<crate::ui_host::script::AddOnIdentity>()
        .is_some_and(|id| id.0.is_some());
    if !in_ui {
        return;
    }
    crate::host::cvars::fold_dying_vm_cvars(world);
    // The uploads the flush sent reach the socket before the process ends: its threads are not
    // joined, so the exit waits on a barrier behind them, bounded for a link that is gone.
    if !save_ui(world) {
        return;
    }
    let Some(net) = world.get_resource::<benilla_session::net::NetCommands>() else {
        return;
    };
    let (done, written) = crossbeam_channel::bounded(1);
    if net
        .0
        .send(benilla_session::net::ClientCommand::Flush(done))
        .is_ok()
        && written.recv_timeout(EXIT_FLUSH_WAIT).is_err()
    {
        warn!("account data: the exit's uploads were not confirmed written");
    }
}

/// How long the exit waits for its uploads to reach the socket.
const EXIT_FLUSH_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// A store whose account config slot has a save armed to come due at `due` on the timer clock, its
/// files under `dir`.
#[cfg(test)]
pub(crate) fn armed_for_test(dir: std::path::PathBuf, due: f64) -> AccountData {
    let mut data = AccountData::default();
    data.initialize(true, Some(dir));
    let mut times = [None; 8];
    times[store::CONFIG_ACCOUNT] = Some(0);
    data.on_times(
        &benilla_protocol::messages::AccountDataTimes {
            server_time: 5000,
            flag: 1,
            mask: 0x15,
            times,
        },
        &|_: &SlotDef| true,
    );
    // A save arms its slot's timer 30 s out (`0x6b94a1`).
    assert!(data.save(
        store::CONFIG_ACCOUNT,
        b"SET a \"1\"\n",
        &|_: &SlotDef| true,
        due - 30.0
    ));
    assert_eq!(data.save_due(), Some(due));
    data
}

#[cfg(test)]
mod shutdown_tests {
    use super::*;
    use benilla_session::account_data::store::Wire;

    /// The flush (`0x6b9b90`) runs each pending slot's save (`0x6b9340`), which sends its upload in
    /// the call: a `/reload`'s shutdown, like a logout's, has it on the wire before it returns.
    #[test]
    fn the_shutdown_sends_the_flushs_uploads_in_the_call() {
        let dir =
            std::env::temp_dir().join(format!("benilla-acct-shutdown-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut world = World::new();
        world.insert_resource(armed_for_test(dir.clone(), 30.0));
        world.insert_resource(State::new(
            benilla_session::char_select::ClientState::InWorld,
        ));
        let (tx, rx) = crossbeam_channel::unbounded();
        world.insert_resource(benilla_session::net::NetCommands(tx));

        assert!(shutdown(&mut world), "the flush sent its upload");
        assert!(matches!(
            rx.try_recv(),
            Ok(benilla_session::net::ClientCommand::AccountData(
                Wire::Upload { slot: 0, .. }
            ))
        ));
        assert!(!world.resource::<AccountData>().has_outbox());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
