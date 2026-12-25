//! Posture: the stand state (the `/sit` family and `X`) and the sheath toggle (`Z`), one
//! mechanism in the reference. A stand state other than 0 or 2 stows drawn weapons through the
//! setter `Z` drives (2 inferred to be the chair sit, vmangos's `UNIT_STAND_STATE_SIT_CHAIR`), and
//! the toggle refuses on the stand state this frame committed. Both refuse silently, with no
//! packet, so the `sit` trace tag ([`super::move_trace::posture`]) records each commit and refusal.

use bevy::prelude::*;

use super::{move_trace, state, BodyQuery, ClientCommand, NetCommands, Player, StandStateRequest};

/// Runs this frame's stand-state decision.
pub(super) fn update(
    player: &mut Player,
    body: &BodyQuery,
    net: &NetCommands,
    sheath: &mut MessageWriter<crate::creature_anim::SheathRequest>,
    asks: &mut MessageReader<StandStateRequest>,
    server: &mut MessageReader<super::ServerStandState>,
    commands: &mut Commands,
    moving: bool,
    turned: bool,
) {
    // The echo into `UNIT_FIELD_BYTES_1` drives every observer's pose; `stand_pending`, the local
    // commit ([`apply_locally`]), overlays it until it lands.
    let (stand_byte, reads_dead) = body
        .single()
        .ok()
        .and_then(|(.., store, _, _, _, _, _, _, _)| {
            // The stand-state setter's first guards, health ≤ 0 or `UNIT_DYNAMIC_FLAGS & 0x20`
            // (feigning), without `unit_reads_dead`'s stand state 7.
            store.map(|s| {
                (
                    s.0.unit_stand_state(),
                    s.0.unit_is_dead() || s.0.unit_dynflag_dead(),
                )
            })
        })
        .unwrap_or((0, false));
    if player.stand_pending == Some(stand_byte) {
        player.stand_pending = None; // the echo landed
    }
    // `SMSG_STANDSTATE_UPDATE`'s handler committed its state in its turn ([`server_stand_state`]);
    // its weapon stow runs here, with the body, before the volunteered logic below.
    if let Some(s) = server.read().last().map(|m| m.state) {
        stow(s, body, sheath);
    }
    let stand_state = player.stand_pending.unwrap_or(stand_byte);
    // The queued asks (the `/sit` family): the last writer wins, on the single commit below. The X
    // key's toggle commits inside its call ([`sit_or_stand`]).
    let mut request_stand = asks.read().last().map(|r| r.state);
    // Movement stands us up, volunteered, as the server never does: translation and a keyboard turn
    // reach the stand wrapper from any nonzero state (a key's and a jump's inside their call,
    // [`super::mover_sync`]); a left-drag orbit does not, nor a
    // right-drag turn (the reference skips its stand arm while the button is held), though a
    // release within 200 ms is a right-click, whose action stands you. A knockback's move event
    // stands us too (through the stand wrapper's state read), read off its queued event, as the
    // mover runs later.
    let knocked_out_of_it = !player.knockback.is_empty()
        || player
            .driven
            .queue
            .server()
            .any(|a| matches!(a, super::movement_net::OwedAck::Knock(_)));
    if (moving || turned || knocked_out_of_it) && stand_state != 0 && request_stand.is_none() {
        request_stand = Some(0);
    }
    // The reference stand-state setter's gate ([`state::stand_state_refused`]), silent and before
    // the packet: no sitting while translating or swimming, no change at all while dead. It covers
    // the posture emotes too, whose `Emotes.dbc` gate has no swim bit. The flags word is the live
    // outbound one, a frame old, the `[[this+0xd8]+0x44]` the cast gates read.
    if let Some(s) =
        request_stand.filter(|&s| state::stand_state_refused(reads_dead, player.move_flags(), s))
    {
        debug!(
            "stand state {s} refused (dead {reads_dead}, move flags {:#x} — the client's \
              gate)",
            player.move_flags()
        );
        move_trace::posture("REFUSED", s, stand_state, player.move_flags());
        request_stand = None;
    }
    if let Some(s) = request_stand {
        commit(player, s, stand_state, body, net, sheath, commands);
    }
}

/// `ToggleSheath` inside its call (`0x6e23a0`, called at `0x51a6d1`): past its silent guards, the
/// next state through the one sheath setter (`0x736d30`), which commits it and sends
/// `CMSG_SETSHEATHED` there; the draw/stow it starts plays in the display update. Of the 12
/// guards: dead, in combat, any nonzero stand state, mid-ceremony (clip 89/90) and mounted; its
/// stunned and channeling guards are not tested here.
pub(crate) fn toggle_sheath(world: &mut World) {
    let Ok(Some((body, state))) = world.run_system_cached(toggle_sheath_pick) else {
        return;
    };
    if let Some(mut drv) = world.get_mut::<crate::creature_anim::AnimDriver>(body) {
        drv.toggle_sheath_to(state);
    }
    if let Some(net) = world.get_resource::<NetCommands>() {
        let _ = net.0.send(ClientCommand::SetSheathed {
            state: u32::from(state),
        });
    }
}

/// [`toggle_sheath`]'s guards and pick: our body and the state it sets, `None` where the toggle
/// makes no call.
fn toggle_sheath_pick(player: Option<Res<Player>>, body: BodyQuery) -> Option<(Entity, u8)> {
    let player = player?;
    let Ok((e, _, _, _, Some(drv), store, engaged, _, _, wielded, _, _, _)) = body.single() else {
        return None;
    };
    let stand_now = player.committed_stand_state(store.map_or(0, |s| s.0.unit_stand_state()));
    let dead = store.is_some_and(|s| s.0.unit_is_dead());
    let mounted = store.is_some_and(|s| s.0.unit_mount_display_id() != 0);
    if dead || mounted || engaged || stand_now != 0 || drv.sheath_ceremony_active() {
        debug!(
            "sheath toggle refused (dead {dead}, mounted {mounted}, engaged {engaged}, \
             stand {stand_now}, mid-ceremony {})",
            drv.sheath_ceremony_active()
        );
        return None;
    }
    // Melee, ranged, stowed, skipping what is not worn; `None` makes no call at all. The weapon
    // getter's held read: a disarmed hand is not worn.
    let w = wielded.copied().unwrap_or_default();
    let worn = (
        w.armed_main().is_some() || w.armed_off().is_some(),
        w.ranged.is_some(),
    );
    crate::creature_anim::toggle_sheath_next(drv.sheath_state().unwrap_or(0), worn)
        .map(|state| (e, state))
}

/// The queued asks' commit: a change only, through the setter past its gate ([`send_and_apply`]);
/// a change of the client copy queues the local apply's tail ([`changed_tail`]) on the step's
/// commands. 12340 calls the setter in each caller's turn with no compare; #1712 moves them.
fn commit(
    player: &mut Player,
    s: u8,
    stand_state: u8,
    body: &BodyQuery,
    net: &NetCommands,
    sheath: &mut MessageWriter<crate::creature_anim::SheathRequest>,
    commands: &mut Commands,
) {
    if s == stand_state {
        return;
    }
    if send_and_apply(player, s, stand_state, body, net, sheath) {
        commands.queue(move |world: &mut World| changed_tail(world, s));
    }
}

/// The stand-state setter past its gate (`0x6dcb40`), which compares nothing to the current state:
/// it sends (`0x6dcc84`), then applies locally (`0x6dcc8f`). Whether the client copy changed
/// (`0x6e2b50`), which owes the local apply's tail ([`changed_tail`]).
fn send_and_apply(
    player: &mut Player,
    s: u8,
    stand_state: u8,
    body: &BodyQuery,
    net: &NetCommands,
    sheath: &mut MessageWriter<crate::creature_anim::SheathRequest>,
) -> bool {
    move_trace::posture("commit", s, stand_state, player.move_flags());
    // The reference sends, then calls the local apply.
    let _ = net.0.send(ClientCommand::StandStateChange {
        state: u32::from(s),
    });
    apply_locally(player, s, stand_state, body, sheath)
}

/// The stand-state setter (`0x6dcb40`) inside its caller's call, with the `World` lent: its gate,
/// the send and the local apply, then the apply's tail ([`changed_tail`]). The UI idle's sit leg
/// calls it (`0x52b31b`), so the change leaves in that idle's turn.
pub(crate) fn set_stand(world: &mut World, s: u8) {
    if let Ok(Some(s)) = world.run_system_cached_with(set_stand_now, Some(s)) {
        changed_tail(world, s);
    }
}

/// The cast send's stand (`0x80ae9c`-`0x80aed6`), ahead of the cast's packet and start visuals
/// (`0x80b4ee`, `0x80b573`): the setter to standing from any other state the client copy holds.
pub(crate) fn stand_for_cast(world: &mut World) {
    let seated = world.run_system_cached(
        |player: Option<Res<Player>>,
         me: Query<&crate::net::ObjectStore, With<crate::net::SelfPlayer>>| {
            let byte = me.iter().next().map_or(0, |s| s.0.unit_stand_state());
            player.is_some_and(|p| p.committed_stand_state(byte) != 0)
        },
    );
    if seated.unwrap_or(false) {
        set_stand(world, 0);
    }
}

/// `SitStandOrDescendStart`'s stand toggle inside its call (`0x51b1d0`): skipped while flying
/// (`0x51b207`), else the setter to sitting from an echoed stand byte of 0 (`0x51b216`,
/// `0x51b223`), else to standing (`0x51b22f`).
pub(crate) fn sit_or_stand(world: &mut World) {
    if let Ok(Some(s)) = world.run_system_cached_with(set_stand_now, None) {
        changed_tail(world, s);
    }
}

/// The setter to `s` (`0x6dcb40`), or with `None` the stand toggle's pick off the echoed
/// `UNIT_FIELD_BYTES_1` byte (`0x51b216`), not the local prediction; the setter sends with no
/// compare to the current state, so two sits before the echo send twice. The state set when the
/// client copy changed, whose tail is the caller's.
fn set_stand_now(
    In(s): In<Option<u8>>,
    player: Option<ResMut<Player>>,
    body: BodyQuery,
    net: Option<Res<NetCommands>>,
    mut sheath: MessageWriter<crate::creature_anim::SheathRequest>,
) -> Option<u8> {
    let (Some(mut player), Some(net)) = (player, net) else {
        return None;
    };
    let (stand_byte, reads_dead) = body
        .single()
        .ok()
        .and_then(|(.., store, _, _, _, _, _, _, _)| {
            store.map(|s| {
                (
                    s.0.unit_stand_state(),
                    s.0.unit_is_dead() || s.0.unit_dynflag_dead(),
                )
            })
        })
        .unwrap_or((0, false));
    let stand_state = player.committed_stand_state(stand_byte);
    let s = match s {
        Some(s) => s,
        None if player
            .move_flags()
            .intersects(crate::creature_anim::move_flags::FLYING) =>
        {
            return None
        }
        None => u8::from(stand_byte == 0),
    };
    if state::stand_state_refused(reads_dead, player.move_flags(), s) {
        move_trace::posture("REFUSED", s, stand_state, player.move_flags());
        return None;
    }
    send_and_apply(&mut player, s, stand_state, &body, &net, &mut sheath).then_some(s)
}

/// The stand state's local apply, as the reference's, reached from the stand-state setter after its
/// send and from `SMSG_STANDSTATE_UPDATE`; it sends nothing. A change writes the prediction
/// (`[player+0x1d68]`) and owes [`changed_tail`]; any call stows a drawn weapon for a state but 0
/// or 2 (`0x73f0ba`). Returns whether the state changed, the compare that gates the tail
/// (`0x6e2b50`).
fn apply_locally(
    player: &mut Player,
    s: u8,
    stand_now: u8,
    body: &BodyQuery,
    sheath: &mut MessageWriter<crate::creature_anim::SheathRequest>,
) -> bool {
    let changed = predict(&mut player.stand_pending, s, stand_now);
    stow(s, body, sheath);
    changed
}

/// A stand state but 0 or 2 stows a drawn weapon.
fn stow(s: u8, body: &BodyQuery, sheath: &mut MessageWriter<crate::creature_anim::SheathRequest>) {
    if s != 0 && s != 2 {
        if let Ok((e, _, _, _, drv, _, _, _, _, _, _, _, _)) = body.single() {
            if drv.and_then(|d| d.sheath_state()).unwrap_or(0) != 0 {
                sheath.write(crate::creature_anim::SheathRequest {
                    entity: e,
                    state: 0,
                });
            }
        }
    }
}

/// `SMSG_STANDSTATE_UPDATE`'s local apply in its handler (`0x73f57a`), ungated and with no packet
/// back: the prediction over `echoed`. Whether it changed, which owes [`changed_tail`] in the
/// handler's step. The weapon stow waits for [`update`].
pub(super) fn server_stand_state(player: &mut Player, s: u8, echoed: u8) -> bool {
    let stand_now = player.committed_stand_state(echoed);
    move_trace::posture("server", s, stand_now, player.move_flags());
    predict(&mut player.stand_pending, s, stand_now)
}

/// The local apply's tail past its compare (`0x6e2b30`), with the `World` lent, each step's raises
/// fired as it returns: a change to standing syncs the mover (`0x6e2b71`); any other closes an
/// open loot (`0x71b6b0` at `0x6e2b7a`, `0x523640` at `0x6e2b89`) and tears a melee down
/// (`0x71af90` at `0x6e2b93` -> `0x6e1660`); then, past a chair's height (`0x6e2ba3`), the
/// barber shop's close (`0x6e2bb6`), whose stand-up calls the setter (`0x52ea5f`).
pub(crate) fn changed_tail(world: &mut World, s: u8) {
    let me = world
        .query_filtered::<Entity, With<crate::net::SelfPlayer>>()
        .iter(world)
        .next();
    // Our body reads the client copy, set ahead of the tail (`0x6e2b5a`, read by `0x6d64fa`).
    if let Some(mut body) =
        me.and_then(|me| world.get_mut::<crate::creature_anim::MovementState>(me))
    {
        body.stand_state = s;
    }
    if s == 0 {
        super::mover_sync::sync_at_site(world, true);
    } else {
        crate::script_calls::in_call_step(world, crate::ui_loot::close_on_move_start_now);
        if crate::auto_combat::attack_target_set(world) {
            crate::auto_combat::teardown_ours(world);
        }
    }
    // The barber close skips a chair's height itself (`0x6e2ba3`), and restores the view to our
    // facing (`0x52ea2f`).
    let facing = world.get_resource::<Player>().map_or(0.0, Player::facing);
    let closed = crate::script_calls::in_call_step(world, |world| {
        world
            .run_system_cached_with(
                |In((s, facing)): In<(u8, f32)>,
                 mut barber: crate::ui_barber::BarberStand,
                 mut view: crate::ui_barber::BarberViewRestore| {
                    barber.stand_state_set(s, &mut view, facing)
                },
                (s, facing),
            )
            .unwrap_or(false)
    });
    if closed {
        set_stand(world, 0);
    }
    // The change's own play follows its tail (`0x73f083`, `0x73f1ad`).
    if let Some(me) = me {
        crate::creature_anim::RepickBy::STAND.stamp(world, me);
    }
}

/// The reference's local-apply early-out: the predicted stand state is written only on a change.
/// Returns whether it was.
fn predict(pending: &mut Option<u8>, s: u8, stand_now: u8) -> bool {
    if s == stand_now {
        return false;
    }
    *pending = Some(s);
    true
}

#[cfg(test)]
mod setter_tests {
    use super::predict;

    /// Our own stand change re-picks our base behind its tail (`0x73f083`, `0x73f1ad`), in its turn
    /// among the packets' plays.
    #[test]
    fn our_own_change_stamps_its_re_pick() {
        use bevy::prelude::*;
        let mut w = World::new();
        let me = w.spawn(crate::net::SelfPlayer).id();
        w.init_resource::<crate::creature_anim::PlaySeq>();
        let before = w.resource_mut::<crate::creature_anim::PlaySeq>().next();
        super::changed_tail(&mut w, 1);
        let cue = w.get::<crate::creature_anim::RepickCue>(me).unwrap();
        assert!(cue.stand > before);
        assert_eq!((cue.always, cue.enter), (0, 0));
    }

    /// A stand inside its caller's call reaches our body there (`0x6e2b5a`, read by `0x6d64fa`), so
    /// its re-pick finds the new state (`0x73f1ad`).
    #[test]
    fn our_own_change_is_on_the_body_as_the_call_returns() {
        use bevy::prelude::*;
        let mut w = World::new();
        let seated = crate::creature_anim::MovementState {
            stand_state: 1,
            ..Default::default()
        };
        let me = w.spawn((crate::net::SelfPlayer, seated)).id();
        super::changed_tail(&mut w, 0);
        let body = w.get::<crate::creature_anim::MovementState>(me).unwrap();
        assert_eq!(body.stand_state, 0);
    }

    #[test]
    fn the_local_half_writes_the_prediction_only_on_a_change() {
        // Seated by the server (a drink) while the echo still says standing: predicted.
        let mut pending = None;
        assert!(predict(&mut pending, 1, 0));
        assert_eq!(pending, Some(1));
        // vmangos's same-state re-send (its camera re-acquire): nothing written.
        let mut pending = None;
        assert!(!predict(&mut pending, 0, 0));
        assert_eq!(pending, None);
        // A stand from the server while we predicted a sit: the newer state wins.
        let mut pending = Some(1);
        assert!(predict(&mut pending, 0, 1));
        assert_eq!(pending, Some(0));
    }
}
