//! Posture: the stand state (the `/sit` family and `X`) and the sheath toggle (`Z`), one
//! mechanism in the reference. A stand state other than 0 or 2 stows drawn weapons through the
//! setter `Z` drives (2 inferred to be the chair sit, vmangos's `UNIT_STAND_STATE_SIT_CHAIR`), and
//! the toggle refuses on the stand state this frame committed. Both refuse silently, with no
//! packet, so the `sit` trace tag ([`super::move_trace::posture`]) records each commit and refusal.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use super::{move_trace, state, BodyQuery, Player};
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
    spells: Option<Res<'w, crate::frames::action::Spells>>,
}

impl SetterUnit<'_, '_> {
    /// Our echoed `UNIT_FIELD_BYTES_1` stand byte, and the setter's first guards: health ≤ 0 or
    /// `UNIT_FIELD_FLAGS_2 & 0x1` (feigning, `0x6dcbac`), without `unit_reads_dead`'s stand state 7.
    fn echoed(&self) -> (u8, bool) {
        self.me.single().map_or((0, false), |(s, ..)| {
            (
                s.0.unit_stand_state(),
                s.0.unit_is_dead() || s.0.unit_feigns_death(),
            )
        })
    }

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

/// The stand our own movement volunteers, read once a frame; every other caller runs the setter in
/// its own turn ([`set_stand`]).
pub(super) fn update(
    player: &mut Player,
    body: &BodyQuery,
    net: &NetCommands,
    commands: &mut Commands,
    moving: bool,
    turned: bool,
    unit: &SetterUnit,
) {
    // The echo into `UNIT_FIELD_BYTES_1` drives every observer's pose; `stand_pending`, the client
    // copy ([`predict`]), overlays it until it lands.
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
    if player.stand_pending == Some(stand_byte) {
        player.stand_pending = None; // the echo landed
    }
    let stand_state = player.committed_stand_state(stand_byte);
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
    if !(moving || turned || knocked_out_of_it) || stand_state == 0 {
        return;
    }
    if refused(player, 0, stand_state, reads_dead, unit) {
        return;
    }
    let changed = send_and_predict(player, 0, stand_state, net);
    commands.queue(move |world: &mut World| local_apply(world, 0, changed));
}

/// The setter's gate ([`SetterUnit`], [`state::stand_state_refused`]), silent and before the
/// packet: no sitting while translating or swimming, no change at all while dead, casting or
/// riding. It covers the posture emotes too, whose `Emotes.dbc` gate has no swim bit. The flags word
/// is the live outbound one, a frame old, the `[[this+0xd8]+0x44]` the cast gates read.
fn refused(player: &Player, s: u8, stand_state: u8, reads_dead: bool, unit: &SetterUnit) -> bool {
    let unit_refuses = unit.refuses();
    if !unit_refuses && !state::stand_state_refused(reads_dead, player.move_flags(), s) {
        return false;
    }
    debug!(
        "stand state {s} refused (dead {reads_dead}, move flags {:#x}, unit {unit_refuses} — the \
         client's gate)",
        player.move_flags(),
    );
    move_trace::posture("REFUSED", s, stand_state, player.move_flags());
    true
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
    classes: Option<Res<crate::runtime::chr_classes::ChrClassTable>>,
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

/// The setter to standing, where our client copy (`0x6d64fa`) does not stand already: the cast
/// send's auto-stand (`0x80aed6` -> `0x71a360`), ahead of the cast it then records (`0x80b573`),
/// which the setter refuses on; a loot click's (`0x70609d`, `0x731353`), a click-to-move's or a
/// follow's (`0x72759b`) and the taxi setup's (`0x5937dc`).
pub(crate) fn stand_up(world: &mut World) {
    if client_copy(world) != 0 {
        set_stand(world, 0);
    }
}

/// A melee start's stand (`0x6e2771`), which tests the echoed byte (`0x6e2764`) and not our client
/// copy: one from a seat the server has not echoed stands nothing, and a second before the echo
/// sends again.
pub(crate) fn stand_for_attack(world: &mut World) {
    if echoed(world) != 0 {
        set_stand(world, 0);
    }
}

/// Our own echoed `UNIT_FIELD_BYTES_1` stand byte.
fn echoed(world: &mut World) -> u8 {
    world
        .query_filtered::<&ObjectStore, With<SelfPlayer>>()
        .iter(world)
        .next()
        .map_or(0, |s| s.0.unit_stand_state())
}

/// Our client copy of the stand state (`[player+0x1920]`), what its getter returns for our own
/// player (`0x6d64fa`).
fn client_copy(world: &mut World) -> u8 {
    let echoed = echoed(world);
    world
        .get_resource::<Player>()
        .map_or(echoed, |p| p.committed_stand_state(echoed))
}

/// The stand-state setter past its gate (`0x6dcb40`), which compares nothing to the current state:
/// it sends (`0x6dcc84`), then writes the client copy, whose change its local apply
/// ([`local_apply`], `0x6dcc8f`) is told.
fn send_and_predict(player: &mut Player, s: u8, stand_state: u8, net: &NetCommands) -> bool {
    move_trace::posture("commit", s, stand_state, player.move_flags());
    let _ = net.0.send(ClientCommand::StandStateChange {
        state: u32::from(s),
    });
    predict(&mut player.stand_pending, s, stand_state)
}

/// The stand-state setter (`0x6dcb40`) in its caller's turn, with the `World` lent: its gate, the
/// send and the local apply. It compares nothing to the current state, so each caller brings its
/// own guard, and two calls before the echo send twice.
pub(crate) fn set_stand(world: &mut World, s: u8) {
    if let Ok(Some((s, changed))) = world.run_system_cached_with(set_stand_now, Some(s)) {
        local_apply(world, s, changed);
    }
}

/// `SitStandOrDescendStart`'s stand toggle inside its call (`0x51b1d0`): skipped while flying
/// (`0x51b207`), else the setter to sitting from an echoed stand byte of 0 (`0x51b216`,
/// `0x51b223`), else to standing (`0x51b22f`).
pub(crate) fn sit_or_stand(world: &mut World) {
    if let Ok(Some((s, changed))) = world.run_system_cached_with(set_stand_now, None) {
        local_apply(world, s, changed);
    }
}

/// The setter to `s` (`0x6dcb40`), or with `None` the stand toggle's pick off the echoed
/// `UNIT_FIELD_BYTES_1` byte (`0x51b216`), not the local prediction. The state sent and whether the
/// client copy changed, for the caller's [`local_apply`]; `None` refused.
fn set_stand_now(
    In(s): In<Option<u8>>,
    player: Option<ResMut<Player>>,
    net: Option<Res<NetCommands>>,
    unit: SetterUnit,
) -> Option<(u8, bool)> {
    let (Some(mut player), Some(net)) = (player, net) else {
        return None;
    };
    let (stand_byte, reads_dead) = unit.echoed();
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
    if refused(&player, s, stand_state, reads_dead, &unit) {
        return None;
    }
    let changed = send_and_predict(&mut player, s, stand_state, &net);
    Some((s, changed))
}

/// `SMSG_STANDSTATE_UPDATE`'s client copy in its handler (`0x73f57a`), ungated and with no packet
/// back: the prediction over `echoed`. Whether it changed, for the handler's [`local_apply`].
pub(super) fn server_stand_state(player: &mut Player, s: u8, echoed: u8) -> bool {
    let stand_now = player.committed_stand_state(echoed);
    move_trace::posture("server", s, stand_now, player.move_flags());
    predict(&mut player.stand_pending, s, stand_now)
}

/// The stand state's local apply (`0x73f060`) past the client copy's write, with the `World` lent,
/// reached from the setter after its send (`0x6dcc8f`) and from `SMSG_STANDSTATE_UPDATE`
/// (`0x73f57a`); it sends no stand state. A change runs its tail ([`changed_tail`], `0x73f083`); any
/// call then stows a drawn weapon while the client copy is neither 0 nor 2 (`0x73f088`-`0x73f0ba`),
/// 2 inferred to be the chair sit; a change the tail did not itself replace ends in the dead
/// state's leg, which drops us as our own target (`0x73f127`), and the re-pick (`0x73f1ad`).
pub(super) fn local_apply(world: &mut World, s: u8, changed: bool) {
    if changed {
        changed_tail(world, s);
    }
    let now = client_copy(world);
    let Some(me) = self_body(world) else {
        return;
    };
    let drawn = world
        .get::<crate::units::creature_anim::AnimDriver>(me)
        .and_then(|d| d.sheath_state())
        .is_some_and(|sheath| sheath != 0);
    if drawn && now != 0 && now != 2 {
        crate::units::creature_anim::set_sheath_state(world, me, 0);
    }
    if !changed || now != s {
        return;
    }
    if s == crate::net::STAND_STATE_DEAD as u8 {
        if let Some(guid) = world
            .get_resource::<benilla_session::net::SelfGuid>()
            .and_then(|g| g.0)
        {
            crate::frames::focus::stand_state_died(world, guid);
        }
    }
    crate::units::creature_anim::RepickBy::STAND.stamp(world, me);
}

fn self_body(world: &mut World) -> Option<Entity> {
    world
        .query_filtered::<Entity, With<SelfPlayer>>()
        .iter(world)
        .next()
}

/// The client copy's change (`0x6e2b30` past its compare, `0x6e2b50`), each step's raises fired as
/// it returns: a change to standing syncs the mover (`0x6e2b71`); any other closes an open loot
/// (`0x71b6b0` at `0x6e2b7a`, `0x523640` at `0x6e2b89`) and tears a melee down (`0x71af90` at
/// `0x6e2b93` -> `0x6e1660`); then, past a chair's height (`0x6e2ba3`), the barber shop's close
/// (`0x6e2bb6`), whose stand-up calls the setter (`0x52ea5f`).
fn changed_tail(world: &mut World, s: u8) {
    let me = self_body(world);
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
            crate::frames::loot::close_on_move_start_now,
        );
        if crate::spell::auto_combat::attack_target_set(world) {
            crate::spell::auto_combat::teardown_ours(world);
        }
    }
    crate::frames::barber::stand_state_set(world, s);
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
        w.insert_resource(super::Player {
            stand_pending: Some(1),
            ..Default::default()
        });
        super::local_apply(&mut w, 1, true);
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
        super::local_apply(&mut w, 0, true);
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
        let channels =
            [(CHANNEL, 0), (SITTABLE_CHANNEL, ATTR_ALLOW_WHILE_SITTING)].map(|(id, attributes)| {
                let row = benilla_formats::SpellDisplay {
                    attributes,
                    ..Default::default()
                };
                (id, row)
            });
        world.insert_resource(crate::frames::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(channels.into()),
            ..crate::frames::action::Spells::empty_for_tests()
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
        world
            .run_system_cached_with(set_stand_now, s)
            .unwrap()
            .map(|(s, _)| s)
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
            set_stand(&mut world, asked);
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
