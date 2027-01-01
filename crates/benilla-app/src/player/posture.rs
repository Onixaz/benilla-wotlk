//! Posture: the stand state (the `/sit` family and `X`) and the sheath toggle (`Z`), one
//! mechanism in the reference. A stand state other than 0 or 2 stows drawn weapons through the
//! setter `Z` drives (2 inferred to be the chair sit, vmangos's `UNIT_STAND_STATE_SIT_CHAIR`), and
//! the toggle refuses on the stand state this frame committed. Both refuse silently, with no
//! packet, so the `sit` trace tag ([`super::move_trace::posture`]) records each commit and refusal.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use super::{move_trace, state, BodyQuery, Player, StandStateRequest};
use crate::units::creature_anim::Casting;
use benilla_session::net::{ClientCommand, NetCommands};
use benilla_session::net::{ObjectStore, SelfPlayer};

/// `SPELL_ATTR0_ALLOW_WHILE_SITTING`: a channel that leaves the setter open (`0x6dcc11`).
const ATTR_ALLOW_WHILE_SITTING: u32 = 0x0800_0000;

/// What the stand-state setter (`0x6dcb40`) reads of our own player ahead of its movement tests.
#[derive(SystemParam)]
#[allow(clippy::type_complexity)] // one bundled param, our player's own facts
pub(super) struct SetterUnit<'w, 's> {
    me: Query<
        'w,
        's,
        (
            &'static ObjectStore,
            Has<super::wire_in::LocalControl>,
            Option<&'static crate::units::vehicle::Passenger>,
            Has<Casting>,
        ),
        With<SelfPlayer>,
    >,
    spells: Option<Res<'w, crate::windows::action::Spells>>,
}

impl SetterUnit<'_, '_> {
    /// Whether the setter refuses every state, standing up included.
    fn refuses(&self) -> bool {
        let Ok((store, controlled, seat, casting)) = self.me.single() else {
            return false;
        };
        let channel = store.0.unit_channel_spell();
        // A spell with no row reads no attributes.
        let channel_holds = channel != 0
            && self
                .spells
                .as_deref()
                .and_then(|s| s.catalog.get(channel))
                .is_none_or(|d| d.attributes & ATTR_ALLOW_WHILE_SITTING == 0);
        store.0.unit_is_mounted() // `0x6dcb75`-`0x6dcb88`
            || store.0.unit_flags() & super::UNIT_FLAG_TAXI_FLIGHT != 0 // `0x6dcb9d`
            || seat.is_some_and(|p| p.state != 0) // `0x56c220`
            // The precast hold (`0x6dcbc0`) is set and cleared with the running cast (`0x8053f8`,
            // `0x72e44c`), so the cast answers both; our anim hold is reaped later.
            || casting // `0x6dcbcc`
            || !controlled // `0x6dcbd6`
            || channel_holds // `0x6dcbe5`-`0x6dcc21`
    }
}

/// Runs this frame's stand-state decision.
pub(super) fn update(
    player: &mut Player,
    body: &BodyQuery,
    net: &NetCommands,
    sheath: &mut MessageWriter<crate::units::creature_anim::SheathRequest>,
    asks: &mut MessageReader<StandStateRequest>,
    server: &mut MessageReader<super::ServerStandState>,
    commands: &mut Commands,
    moving: bool,
    turned: bool,
    unit: &SetterUnit,
) {
    // The echo into `UNIT_FIELD_BYTES_1` drives every observer's pose; `stand_pending`, the local
    // commit ([`apply_locally`]), overlays it until it lands.
    let (stand_byte, reads_dead) = body
        .single()
        .ok()
        .and_then(|(.., store, _, _, _, _, _, _)| {
            // The stand-state setter's first guards, health ≤ 0 or `UNIT_FIELD_FLAGS_2 & 0x1`
            // (feigning, `0x6dcbac`), without `unit_reads_dead`'s stand state 7.
            store.map(|s| {
                (
                    s.0.unit_stand_state(),
                    s.0.unit_is_dead() || s.0.unit_feigns_death(),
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
    // The reference stand-state setter's gates ([`SetterUnit`], [`state::stand_state_refused`]),
    // silent and before the packet: no sitting while translating or swimming, no change at all
    // while dead, casting or riding. It covers
    // the posture emotes too, whose `Emotes.dbc` gate has no swim bit. The flags word is the live
    // outbound one, a frame old, the `[[this+0xd8]+0x44]` the cast gates read.
    if let Some(s) = request_stand.filter(|&s| {
        unit.refuses() || state::stand_state_refused(reads_dead, player.move_flags(), s)
    }) {
        debug!(
            "stand state {s} refused (dead {reads_dead}, move flags {:#x}, unit {} — the \
              client's gate)",
            player.move_flags(),
            unit.refuses()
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
    if let Some(mut drv) = world.get_mut::<crate::units::creature_anim::AnimDriver>(body) {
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
fn toggle_sheath_pick(
    player: Option<Res<Player>>,
    body: BodyQuery,
    anim_data: Option<Res<crate::units::creature_anim::AnimData>>,
    classes: Option<Res<crate::host::chr_classes::ChrClassTable>>,
) -> Option<(Entity, u8)> {
    let player = player?;
    let Ok((e, _, _, Some(drv), store, engaged, _, _, wielded, _, _)) = body.single() else {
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
    // getter's held read for all three slots (`0x6e253e`, `0x6e2550`, `0x6e2563`): a disarmed one
    // is not worn, the ranged by `UNIT_FIELD_FLAGS_2 & 0x400` (`0x71f516`).
    let w = wielded.copied().unwrap_or_default();
    let class_flags = crate::units::creature_anim::class_flags(store, classes.as_deref());
    // `0x6e2565`-`0x6e2586`: the flag `0x8` clears the ranged candidate.
    let worn = (
        w.armed_main().is_some() || w.armed_off().is_some(),
        w.armed_ranged().is_some()
            && class_flags & crate::units::creature_anim::CLASS_FLAG_NO_RANGED_SHEATH == 0,
    );
    let cur = drv.sheath_state().unwrap_or(0);
    let next = crate::units::creature_anim::toggle_sheath_next(cur, worn)?;
    let gate = crate::units::creature_anim::SheathGate {
        catalog: anim_data.as_deref().map(|d| &d.0),
        wielded: Some(&w),
        class_flags,
        never_sheathe: false,
    };
    gate.admit(drv.sheath_anim(), cur, next, false)
        .map(|state| (e, state))
}

/// The cast send's auto-stand in its turn (`0x80aed6` -> `0x71a360`), ahead of the cast it then
/// records (`0x80b573`), which the setter refuses on.
pub(crate) fn stand_for_cast(world: &mut World) {
    if world
        .run_system_cached(reads_standing)
        .is_ok_and(|standing| !standing)
    {
        set_stand(world, 0);
    }
}

fn reads_standing(player: Option<Res<Player>>, body: BodyQuery) -> bool {
    let echoed = body
        .single()
        .ok()
        .and_then(|(.., store, _, _, _, _, _, _)| store.map(|s| s.0.unit_stand_state()))
        .unwrap_or(0);
    player.is_none_or(|p| p.committed_stand_state(echoed) == 0)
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
    sheath: &mut MessageWriter<crate::units::creature_anim::SheathRequest>,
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
    sheath: &mut MessageWriter<crate::units::creature_anim::SheathRequest>,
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
    mut sheath: MessageWriter<crate::units::creature_anim::SheathRequest>,
    unit: SetterUnit,
) -> Option<u8> {
    let (Some(mut player), Some(net)) = (player, net) else {
        return None;
    };
    let (stand_byte, reads_dead) = body
        .single()
        .ok()
        .and_then(|(.., store, _, _, _, _, _, _)| {
            store.map(|s| {
                (
                    s.0.unit_stand_state(),
                    s.0.unit_is_dead() || s.0.unit_feigns_death(),
                )
            })
        })
        .unwrap_or((0, false));
    let stand_state = player.committed_stand_state(stand_byte);
    let s = match s {
        Some(s) => s,
        None if player
            .move_flags()
            .intersects(crate::units::creature_anim::move_flags::FLYING) =>
        {
            return None
        }
        None => u8::from(stand_byte == 0),
    };
    if unit.refuses() || state::stand_state_refused(reads_dead, player.move_flags(), s) {
        move_trace::posture("REFUSED", s, stand_state, player.move_flags());
        return None;
    }
    send_and_apply(&mut player, s, stand_state, &body, &net, &mut sheath).then_some(s)
}

/// The stand state's local apply, as the reference's, reached from the stand-state setter after its
/// send and from `SMSG_STANDSTATE_UPDATE`; it sends nothing. A change writes the prediction
/// (`[player+0x1920]`) and owes [`changed_tail`]; any call stows a drawn weapon for a state but 0
/// or 2 (`0x73f0ba`). Returns whether the state changed, the compare that gates the tail
/// (`0x6e2b50`).
fn apply_locally(
    player: &mut Player,
    s: u8,
    stand_now: u8,
    body: &BodyQuery,
    sheath: &mut MessageWriter<crate::units::creature_anim::SheathRequest>,
) -> bool {
    let changed = predict(&mut player.stand_pending, s, stand_now);
    stow(s, body, sheath);
    changed
}

/// A stand state but 0 or 2 stows a drawn weapon.
fn stow(
    s: u8,
    body: &BodyQuery,
    sheath: &mut MessageWriter<crate::units::creature_anim::SheathRequest>,
) {
    if s != 0 && s != 2 {
        if let Ok((e, _, _, drv, _, _, _, _, _, _, _)) = body.single() {
            if drv.and_then(|d| d.sheath_state()).unwrap_or(0) != 0 {
                sheath.write(crate::units::creature_anim::SheathRequest {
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
/// barber shop's close (`0x6e2bb6`), whose stand-up calls the setter (`0x52ea5f`). Back in the
/// apply, a state still dead (`0x73f0e1`) drops us as our own target (`0x73f127`).
pub(crate) fn changed_tail(world: &mut World, s: u8) {
    let me = world
        .query_filtered::<Entity, With<benilla_session::net::SelfPlayer>>()
        .iter(world)
        .next();
    // Our body reads the client copy, set ahead of the tail (`0x6e2b5a`, read by `0x6d64fa`).
    if let Some(mut body) =
        me.and_then(|me| world.get_mut::<crate::units::creature_anim::MovementState>(me))
    {
        body.stand_state = s;
    }
    if s == 0 {
        super::mover_sync::sync_at_site(world, true);
    } else {
        crate::ui_host::script_calls::in_call_step(
            world,
            crate::windows::loot::close_on_move_start_now,
        );
        if crate::spell::auto_combat::attack_target_set(world) {
            crate::spell::auto_combat::teardown_ours(world);
        }
    }
    // The barber close skips a chair's height itself (`0x6e2ba3`), and restores the view to our
    // facing (`0x52ea2f`).
    let facing = world.get_resource::<Player>().map_or(0.0, Player::facing);
    let closed = crate::ui_host::script_calls::in_call_step(world, |world| {
        world
            .run_system_cached_with(
                |In((s, facing)): In<(u8, f32)>,
                 mut barber: crate::windows::barber::BarberStand,
                 mut view: crate::windows::barber::BarberViewRestore| {
                    barber.stand_state_set(s, &mut view, facing)
                },
                (s, facing),
            )
            .unwrap_or(false)
    });
    if closed {
        set_stand(world, 0);
    }
    let dead = crate::net::STAND_STATE_DEAD as u8;
    let still = world
        .get_resource::<Player>()
        .is_some_and(|p| p.stand_pending == Some(dead));
    if s == dead && still {
        if let Some(me) = world
            .get_resource::<benilla_session::net::SelfGuid>()
            .and_then(|g| g.0)
        {
            crate::windows::focus::stand_state_died(world, me);
        }
    }
    // The change's own play follows its tail (`0x73f083`, `0x73f1ad`).
    if let Some(me) = me {
        crate::units::creature_anim::RepickBy::STAND.stamp(world, me);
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
        let me = w.spawn(benilla_session::net::SelfPlayer).id();
        w.init_resource::<crate::units::creature_anim::PlaySeq>();
        let before = w
            .resource_mut::<crate::units::creature_anim::PlaySeq>()
            .next();
        super::changed_tail(&mut w, 1);
        let cue = w.get::<crate::units::creature_anim::RepickCue>(me).unwrap();
        assert!(cue.stand > before);
        assert_eq!((cue.always, cue.enter), (0, 0));
    }

    /// A stand inside its caller's call reaches our body there (`0x6e2b5a`, read by `0x6d64fa`), so
    /// its re-pick finds the new state (`0x73f1ad`).
    #[test]
    fn our_own_change_is_on_the_body_as_the_call_returns() {
        use bevy::prelude::*;
        let mut w = World::new();
        let seated = crate::units::creature_anim::MovementState {
            stand_state: 1,
            ..Default::default()
        };
        let me = w.spawn((benilla_session::net::SelfPlayer, seated)).id();
        super::changed_tail(&mut w, 0);
        let body = w
            .get::<crate::units::creature_anim::MovementState>(me)
            .unwrap();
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

#[cfg(test)]
mod refusal_tests {
    use bevy::ecs::system::SystemState;
    use crossbeam_channel::Receiver;

    use super::*;
    use crate::player::wire_in::LocalControl;
    use benilla_protocol::field::{
        FIELD_UNIT_BYTES_1, FIELD_UNIT_CHANNEL_SPELL, FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH,
        FIELD_UNIT_MOUNTDISPLAYID,
    };
    use benilla_protocol::ObjectFields;
    use benilla_session::net::Embodied;

    const CHANNEL: u32 = 100;
    const SITTABLE_CHANNEL: u32 = 101;

    /// Our own body, alive, standing and in control, with `fields` over it.
    fn rig(fields: &[(u16, u32)]) -> (World, Entity, Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut world = World::new();
        world.insert_resource(NetCommands(tx));
        world.init_resource::<Player>();
        world.init_resource::<Messages<StandStateRequest>>();
        world.init_resource::<Messages<super::super::ServerStandState>>();
        world.init_resource::<Messages<crate::units::creature_anim::SheathRequest>>();
        let channels =
            [(CHANNEL, 0), (SITTABLE_CHANNEL, ATTR_ALLOW_WHILE_SITTING)].map(|(id, attributes)| {
                let row = benilla_formats::SpellDisplay {
                    attributes,
                    ..Default::default()
                };
                (id, row)
            });
        world.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(channels.into()),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        let mut all = vec![(FIELD_UNIT_HEALTH, 100)];
        all.extend_from_slice(fields);
        let me = world
            .spawn((
                SelfPlayer,
                Embodied,
                LocalControl,
                Transform::default(),
                ObjectStore(ObjectFields::from_pairs(&all)),
            ))
            .id();
        (world, me, rx)
    }

    fn hold(spell_id: u32) -> crate::units::creature_anim::CastHold {
        crate::units::creature_anim::CastHold {
            anim_id: 51,
            spell_id,
            ranged: false,
            start_anim: None,
            seq: 0,
            play: Default::default(),
        }
    }

    fn casting() -> Casting {
        Casting {
            spell_id: 8690,
            cast_count: 1,
            until: None,
            listed: true,
            hidden: true,
        }
    }

    /// The setter past the X key's pick or with a named state: what it committed.
    fn set(world: &mut World, s: Option<u8>) -> Option<u8> {
        world.run_system_cached_with(set_stand_now, s).unwrap()
    }

    /// The queued asks' path (the `/sit` family), its tail left unapplied.
    fn ask(world: &mut World, s: u8) {
        world.write_message(StandStateRequest { state: s });
        let mut state = SystemState::<(
            ResMut<Player>,
            BodyQuery,
            Res<NetCommands>,
            MessageWriter<crate::units::creature_anim::SheathRequest>,
            MessageReader<StandStateRequest>,
            MessageReader<super::super::ServerStandState>,
            Commands,
            SetterUnit,
        )>::new(world);
        let (mut player, body, net, mut sheath, mut asks, mut server, mut commands, unit) =
            state.get_mut(world);
        update(
            &mut player,
            &body,
            &net,
            &mut sheath,
            &mut asks,
            &mut server,
            &mut commands,
            false,
            false,
            &unit,
        );
        world.resource_mut::<Messages<StandStateRequest>>().clear();
    }

    #[track_caller]
    fn assert_refused(fields: &[(u16, u32)], put: impl Fn(&mut World, Entity)) {
        // Seated or standing by the echo: the refusals hold for standing up too.
        for (echoed, asked) in [(0, 1u8), (1, 0)] {
            let mut all = fields.to_vec();
            all.push((FIELD_UNIT_BYTES_1, echoed));
            let (mut world, me, rx) = rig(&all);
            put(&mut world, me);
            assert_eq!(set(&mut world, Some(asked)), None);
            assert_eq!(set(&mut world, None), None, "the X key");
            ask(&mut world, asked);
            assert!(rx.try_recv().is_err(), "asked {asked}: no packet");
            assert_eq!(world.resource::<Player>().stand_pending, None);
        }
    }

    #[track_caller]
    fn assert_sits(fields: &[(u16, u32)], put: impl Fn(&mut World, Entity)) {
        let (mut world, me, rx) = rig(fields);
        put(&mut world, me);
        assert_eq!(set(&mut world, Some(1)), Some(1));
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::StandStateChange { state: 1 })
        ));
    }

    #[test]
    fn a_free_body_in_our_control_sits() {
        assert_sits(&[], |_, _| {});
    }

    #[test]
    fn the_setter_refuses_on_a_mount_and_not_on_one_kept_for_its_passengers() {
        assert_refused(&[(FIELD_UNIT_MOUNTDISPLAYID, 2404)], |_, _| {});
        assert_sits(&[(FIELD_UNIT_MOUNTDISPLAYID, 2404)], |world, me| {
            let mut store = world.get_mut::<ObjectStore>(me).unwrap();
            store.0.hold_mount(2404);
        });
    }

    /// By the unit flag alone: `UNIT_DYNAMIC_FLAGS & 0x20`, a body that only looks dead, sits.
    #[test]
    fn the_setter_refuses_a_feigner() {
        use benilla_protocol::field::{FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_FLAGS_2};
        assert_refused(&[(FIELD_UNIT_FLAGS_2, 0x1)], |_, _| {});
        assert_sits(&[(FIELD_UNIT_DYNAMIC_FLAGS, 0x20)], |_, _| {});
    }

    #[test]
    fn the_setter_refuses_on_a_taxi() {
        assert_refused(
            &[(FIELD_UNIT_FLAGS, super::super::UNIT_FLAG_TAXI_FLIGHT)],
            |_, _| {},
        );
    }

    #[test]
    fn the_setter_refuses_a_passenger() {
        let seat = |state| crate::units::vehicle::Passenger {
            vehicle: 9,
            seat: 0,
            state,
        };
        assert_refused(&[], |world, me| {
            world
                .entity_mut(me)
                .insert(seat(crate::units::vehicle::SEATED));
        });
        assert_sits(&[], |world, me| {
            world.entity_mut(me).insert(seat(0));
        });
    }

    #[test]
    fn the_setter_refuses_while_a_cast_runs_its_precast_held_or_not() {
        assert_refused(&[], |world, me| {
            world.entity_mut(me).insert(casting());
        });
        assert_refused(&[], |world, me| {
            world.entity_mut(me).insert((casting(), hold(8690)));
        });
        // A cancel ends the cast inside its call and the anim hold is reaped after it: the sit
        // key behind a cancel sits.
        assert_sits(&[], |world, me| {
            world.entity_mut(me).insert(hold(8690));
        });
    }

    #[test]
    fn the_setter_refuses_a_unit_out_of_our_control() {
        assert_refused(&[], |world, me| {
            world.entity_mut(me).remove::<LocalControl>();
        });
    }

    #[test]
    fn the_setter_refuses_a_channel_unless_its_spell_allows_sitting() {
        assert_refused(&[(FIELD_UNIT_CHANNEL_SPELL, CHANNEL)], |_, _| {});
        // A spell with no row.
        assert_refused(&[(FIELD_UNIT_CHANNEL_SPELL, 7)], |_, _| {});
        assert_sits(&[(FIELD_UNIT_CHANNEL_SPELL, SITTABLE_CHANNEL)], |_, _| {});
    }

    /// The sheath toggle offers a ranged weapon only while the unit is not disarmed of it
    /// (`0x71f516`): from melee it goes to the ranged state, or stows, and a stowed unit with
    /// nothing else to draw stays as it is.
    #[test]
    fn the_sheath_toggle_skips_a_disarmed_ranged_weapon() {
        use crate::units::creature_anim::{AnimDriver, Wielded};
        let toggled = |cur: u8, melee: bool, disarm_ranged: bool| {
            let (mut world, me, _rx) = rig(&[]);
            world.entity_mut(me).insert((
                AnimDriver::sheathed_as(cur),
                Wielded {
                    main: melee.then_some((2, 7)),
                    ranged: Some((2, 2)),
                    disarm_ranged,
                    ..Default::default()
                },
            ));
            world
                .run_system_cached(toggle_sheath_pick)
                .unwrap()
                .map(|(_, state)| state)
        };
        assert_eq!(toggled(1, true, false), Some(2), "the bow");
        assert_eq!(toggled(1, true, true), Some(0), "disarmed of it: stowed");
        assert_eq!(toggled(0, false, false), Some(2), "the bow alone");
        assert_eq!(toggled(0, false, true), None, "nothing to draw");
    }

    /// `SMSG_STANDSTATE_UPDATE` does not go through the setter.
    #[test]
    fn the_servers_stand_state_applies_during_a_cast() {
        let (mut world, me, _rx) = rig(&[]);
        world.entity_mut(me).insert(casting());
        assert!(server_stand_state(
            &mut world.resource_mut::<Player>(),
            1,
            0
        ));
    }
}
