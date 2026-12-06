//! Characterization of the binding verbs' and the input calls' timing (#1392, batch 2): when a
//! binding setter's `UPDATE_BINDINGS` fires, and in which frame a handler's input call reaches the
//! engine, read off the observer's log and the `login_full` tap.

use benilla_protocol::field::FIELD_PLAYER_BYTES_2;
use benilla_protocol::SessionEvent;
use crossbeam_channel::Receiver;

use super::characterization_tests::{pin, self_values, Rig, Seen, OBJECT_TYPE_PLAYER};
use crate::net::ClientCommand;

/// Run `chunk` with the `World` lent, as a script call between frames runs, and what the observer
/// saw inside it.
fn lua(rig: &mut Rig, chunk: &str) -> Vec<Seen> {
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(chunk)?;
        s.eval::<Vec<String>>("local t = CHARZ_LOG or {}; CHARZ_LOG = {}; return t")
    })
    .expect("a VM")
    .expect("the chunk runs")
    .iter()
    .map(|l| Seen::parse(l))
    .collect()
}

/// The binding setters' signal: `SetBinding` signals `UPDATE_BINDINGS` once per change.
#[test]
fn a_binding_setters_update_bindings() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    rig.take();
    let inside = lua(
        &mut rig,
        r#"SetBinding("F7", "JUMP") SetBindingSpell("F8", "Sprint")"#,
    );
    rig.run(2);
    let after = rig.take();
    assert_eq!(
        pin(&inside, &["UPDATE_BINDINGS"], &[]),
        Vec::<String>::new()
    );
    assert_eq!(pin(&after, &["UPDATE_BINDINGS"], &[]), ["UPDATE_BINDINGS"]);
}

/// `LoadBindings` of a set into the live one signals `UPDATE_BINDINGS`; an override does not
/// (`0x563a90`).
#[test]
fn load_bindings_and_an_override_update_bindings() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    rig.take();
    let inside = lua(&mut rig, "LoadBindings(0)");
    rig.run(2);
    let after = rig.take();
    assert_eq!(
        pin(&inside, &["UPDATE_BINDINGS"], &[]),
        Vec::<String>::new()
    );
    assert_eq!(pin(&after, &["UPDATE_BINDINGS"], &[]), ["UPDATE_BINDINGS"]);
    let inside = lua(
        &mut rig,
        r#"SetOverrideBinding(UIParent, false, "F9", "JUMP")"#,
    );
    rig.run(2);
    let after = rig.take();
    assert_eq!(
        pin(&inside, &["UPDATE_BINDINGS"], &[]),
        Vec::<String>::new()
    );
    assert_eq!(pin(&after, &["UPDATE_BINDINGS"], &[]), Vec::<String>::new());
}

/// The stand state sends the tap saw.
fn stands(rx: &Receiver<ClientCommand>) -> usize {
    rx.try_iter()
        .filter(|c| matches!(c, ClientCommand::StandStateChange { .. }))
        .count()
}

/// A handler's `SitStandOrDescendStart()`, whose posture arm passes no hardware gate (`0x51b1d0`):
/// the frame whose packet ran the handler, or the next, sends the stand state.
#[test]
fn a_handlers_sit_goes_out() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    lua(
        &mut rig,
        r#"local f = CreateFrame("Frame")
           f:RegisterEvent("PLAYERBANKBAGSLOTS_CHANGED")
           f:SetScript("OnEvent", function() SitStandOrDescendStart() end)"#,
    );
    rig.run(1);
    stands(&rx);
    rig.packets(vec![self_values(&[(FIELD_PLAYER_BYTES_2, 1 << 16)])], 1);
    let same_frame = stands(&rx);
    rig.run(1);
    let next_frame = stands(&rx);
    assert_eq!((same_frame, next_frame), (0, 1));
}

/// A clean right click on empty world (the press pick names nothing) clears the cursor, whose
/// `CURSOR_UPDATE` (`0x519280`) lands against the same frame's `OnUpdate`.
#[test]
fn a_right_click_on_empty_world_clears_the_cursor_against_the_frames_on_update() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    lua(
        &mut rig,
        r#"local f = CreateFrame("Frame")
           f:SetScript("OnUpdate", function()
               if CHARZ_TICK then
                   CHARZ_TICK = nil
                   CHARZ_LOG[#CHARZ_LOG + 1] = "ONUPDATE\t\t"
               end
           end)"#,
    );
    rig.run(1);
    rig.take();
    lua(&mut rig, "CHARZ_TICK = true");
    rig.app
        .world_mut()
        .write_message(benilla_world::interact::WorldRightClick);
    rig.run(1);
    let seen = rig.take();
    assert_eq!(
        pin(&seen, &["ONUPDATE", "CURSOR_UPDATE"], &[]),
        ["ONUPDATE", "CURSOR_UPDATE"]
    );
}

/// Characterization: a lent call's binding functions only queue their input; the one-shots and a
/// key body's Start and Stop reach the binding state at the next binding pass.
#[test]
fn a_lent_binding_call_against_the_binding_pass() {
    use crate::bindings::{BindingsState, Input};
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    lua(&mut rig, "ToggleSheath()");
    let in_call = rig
        .app
        .world()
        .resource::<BindingsState>()
        .fired(Input::ToggleSheath);
    let key = |rig: &mut Rig, down: bool| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.execute_binding("MOVEFORWARD", down)
        })
        .expect("a VM")
        .expect("the body runs")
    };
    assert!(key(&mut rig, true));
    let start_in_call = rig
        .app
        .world()
        .resource::<BindingsState>()
        .pressed(Input::MoveForward);
    rig.run(1);
    let start_at_pass = rig
        .app
        .world()
        .resource::<BindingsState>()
        .pressed(Input::MoveForward);
    assert_eq!(
        (in_call, start_in_call, start_at_pass),
        (false, false, true)
    );
}
