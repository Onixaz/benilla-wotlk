//! The stance bar's casts behind `CastShapeshiftForm`, `CancelShapeshiftForm` and `Dismount`.
//! The bar itself is the stance list the registrar keeps (`[0xbe8e2c]`,
//! [`crate::windows::action::usable_cache`]), read at the call through the live view.

use bevy::prelude::*;

use crate::spell::CastCommit;
use benilla_session::net::ClientCommand;

/// `Dismount()` (`0x51d170`): alive, then the local dismount (`0x7412e0`), its send and the
/// copy's drop or hold in the call.
pub(crate) fn dismount(world: &mut World) {
    let mut me = world.query_filtered::<&benilla_session::net::ObjectStore, With<benilla_session::net::SelfPlayer>>();
    if me.single(world).is_ok_and(|s| !s.0.is_dead_or_ghost()) {
        crate::units::entities::local_dismount(world);
    }
}

/// The cancelable auras holding `form`, as the auto-unshift's cancel walks them.
pub(crate) fn form_auras(
    form: u8,
    auras: &crate::units::unit_auras::UnitAuras,
    catalog: &benilla_formats::SpellCatalog,
) -> Vec<u32> {
    auras
        .iter()
        .filter(|a| {
            a.is_cancelable()
                && catalog
                    .get(a.spell_id)
                    .is_some_and(|d| d.shapeshift_form == Some(u32::from(form)))
        })
        .map(|a| a.spell_id)
        .collect()
}

/// The aura cancel's early form drop (`0x80324d` -> `0x721cf0`): a form row without flag `0x2` drops at once and signals `UPDATE_SHAPESHIFT_FORM` (`0x721d89`); its display override (`0x721d6b`) holds the native display, and is read only while the native display is shown (`0x72d94a`, `0x717a37`), so it changes nothing; it is cleared when the form byte moves (`0x6da18c`) or on a display change (`0x7168b1`).
pub(crate) fn preempt_form_cancel(world: &mut World, spell_id: u32) {
    let form = world
        .get_resource::<crate::windows::action::Spells>()
        .and_then(|s| {
            let form = s.catalog.get(spell_id)?.shapeshift_form?;
            let row = s.forms.get(&form)?;
            (row.flags & 0x2 == 0).then_some(form)
        });
    let Some(form) = form.filter(|&f| f != 0) else {
        return;
    };
    let mut q =
        world.query_filtered::<&mut benilla_session::net::ObjectStore, With<benilla_session::net::SelfPlayer>>();
    let Ok(mut store) = q.single_mut(world) else {
        return;
    };
    if u32::from(store.0.unit_shapeshift_form()) != form {
        return;
    }
    store.0.suppress_form();
    if let Some(mut ui) = world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() {
        ui.fire("UPDATE_SHAPESHIFT_FORM", Vec::new());
    }
}

/// Our aura cancel (`0x802f80`) at a step with the `World` lent: the non-cancelable form guard
/// (`0x803173`-`0x803209`), then the early form drop whose listeners run before `CMSG_CANCEL_AURA`
/// (`0x80324d`, `0x803458`).
pub(crate) fn cancel_aura_step(world: &mut World, spell_id: u32) {
    if is_form_cancel_blocked(world, spell_id) {
        return;
    }
    preempt_form_cancel(world, spell_id);
    if !takes_far_sight_leg(world, spell_id) {
        send_after_raises(world, ClientCommand::CancelAura { spell_id });
        return;
    }
    // The far-sight leg after the drop's listeners: a toggle that engaged or released returns
    // without the send (`0x803270`-`0x80327b`).
    let leg = move |w: &mut World| {
        if !crate::player::far_sight::switch_view(w, false) {
            if let Some(net) = w.get_resource::<benilla_session::net::NetCommands>() {
                let _ = net.0.send(ClientCommand::CancelAura { spell_id });
            }
        }
    };
    match world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() {
        Some(mut ui) => ui.world(leg),
        None => leg(world),
    }
}

/// Whether `0x803173`-`0x803209` blocks canceling `spell_id` on the active player's current form.
fn is_form_cancel_blocked(world: &mut World, spell_id: u32) -> bool {
    let mut q = world.query_filtered::<&benilla_session::net::ObjectStore, With<benilla_session::net::SelfPlayer>>();
    let Ok(store) = q.single(world) else {
        return false;
    };
    let form_byte = store.0.unit_shapeshift_form();
    world
        .get_resource::<crate::windows::action::Spells>()
        .and_then(|s| {
            let d = s.catalog.get(spell_id)?;
            Some(crate::windows::action::toggle::form_cancel_blocked(
                d, form_byte, &s.forms,
            ))
        })
        .unwrap_or(false)
}

/// The aura cancel's far-sight test on our player (`0x803255`-`0x80326e`): `AttributesEx & 0x2000`
/// without `AttributesEx & 0x4`.
fn takes_far_sight_leg(world: &World, spell_id: u32) -> bool {
    world
        .get_resource::<crate::windows::action::Spells>()
        .and_then(|s| s.catalog.get(spell_id))
        .is_some_and(|d| d.attributes_ex & 0x2000 != 0 && d.attributes_ex & 0x4 == 0)
}

/// Send `cmd` once the raises queued before it have reached their listeners; at once with no queue.
pub(crate) fn send_after_raises(world: &mut World, cmd: ClientCommand) {
    let send = move |w: &mut World| {
        if let Some(net) = w.get_resource::<benilla_session::net::NetCommands>() {
            let _ = net.0.send(cmd);
        }
    };
    match world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() {
        Some(mut ui) => ui.world(send),
        None => send(world),
    }
}

/// `CancelShapeshiftForm()` (`0x726ce0`): every cancelable aura of the active form's spell, unless
/// charmed or the form's row forbids it (`0x802f80`).
pub(crate) fn cancel_form(cast: &mut crate::spell::ScriptCast) {
    let crate::spell::ScriptCast {
        targeting, ladder, ..
    } = cast;
    let Some(store) = targeting.self_store.iter().next() else {
        return;
    };
    let form_byte = store.0.unit_shapeshift_form();
    if form_byte == 0 || store.0.unit_charmed_by().is_some() {
        return;
    }
    let Some(spells) = ladder.spells.as_ref() else {
        return;
    };
    let Some(auras) = targeting.self_auras.iter().next() else {
        return;
    };
    let cancels: Vec<u32> = auras
        .iter()
        .filter(|a| a.is_cancelable())
        .filter(|a| {
            spells.catalog.get(a.spell_id).is_some_and(|d| {
                d.shapeshift_form == Some(u32::from(form_byte))
                    && !crate::windows::action::toggle::form_cancel_blocked(
                        d,
                        form_byte,
                        &spells.forms,
                    )
            })
        })
        .map(|a| a.spell_id)
        .collect();
    for spell_id in cancels {
        ladder.cancel_aura(spell_id);
    }
}

/// `CastShapeshiftForm` (`0x53c0f0` -> `0x80da80`): asks the click's active-spell test
/// (`0x802cb0` at `0x80dae0`); active keeps a fresh toggle (`0x80daec`) or runs the aura cancel
/// (`0x802f80`, where `SpellShapeshiftForm.dbc` flag `0x2` blocks the cancel at `0x803205`);
/// otherwise casts.
pub(crate) fn cast_form(cast: &mut crate::spell::ScriptCast, spell_id: u32) {
    let crate::spell::ScriptCast {
        targeting, ladder, ..
    } = cast;
    let store = targeting.self_store.iter().next();
    let auras = targeting.self_auras.iter().next();
    if ladder.is_active_spell(spell_id, store, auras) {
        if ladder.keeps_fresh_toggle(spell_id) {
            debug!("ui_shapeshift: form {spell_id} was just cast, kept");
            return;
        }
        debug!("ui_shapeshift: cancel active form {spell_id}");
        ladder.cancel_active_spell(spell_id, store, auras);
        return;
    }
    debug!("ui_shapeshift: cast form {spell_id}");
    ladder.send(spell_id, &targeting.context(), CastCommit::Spell);
}
