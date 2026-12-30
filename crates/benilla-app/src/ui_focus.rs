//! The engine's focus clears. `FocusUnit` and `ClearFocus` live in the VM, which owns the guid;
//! here the engine clears it at the step where 12340 does: the target break (`0x524350`) when a
//! unit leaves the object manager (`0x734fd0`), turns unselectable (`0x73c330`) or
//! `SMSG_BREAK_TARGET` names it (`0x526586`); the pet-change handler (`0x6d1970`) for a departed
//! pet; and the world leave (`0x528c30`). Each clear fires `PLAYER_FOCUS_CHANGED` inside it
//! (`0x51ff20`), with the `World` lent.

use benilla_protocol::field::UNIT_DYNFLAG_DEAD;
use benilla_protocol::field::{FIELD_UNIT_CHARM, FIELD_UNIT_SUMMON};
use benilla_protocol::{guid, SessionEvent, SessionEventKind};
use benilla_ui::script::UiScript;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::creature_anim::Engaged;
use crate::net::{GuidIndex, NetHandlerApp, ObjectStore, SelfGuid, SelfPlayer};
use crate::target::DeselectGuid;
use crate::ui_party::GroupState;

/// `UNIT_FLAG_NOT_SELECTABLE`, whose rise breaks the target (`0x73c5b4`).
pub(crate) const UNIT_FLAG_NOT_SELECTABLE: u32 = 0x0200_0000;

/// What the group exemption reads.
#[derive(SystemParam)]
pub(crate) struct GroupGate<'w, 's> {
    group: Res<'w, GroupState>,
    self_guid: Res<'w, SelfGuid>,
    index: Res<'w, GuidIndex>,
    stores: Query<'w, 's, &'static ObjectStore>,
}

impl GroupGate<'_, '_> {
    fn store(&self, guid: u64) -> Option<&ObjectStore> {
        self.stores.get(*self.index.0.get(&guid)?).ok()
    }

    /// The group-member-or-pet test (`0x512a30`): the active player (`0x52d321`-`0x52d333`), its
    /// charm else summon (`0x52d33b`-`0x52d376`), a party slot or raid row, or its pet.
    fn member_or_pet(&self, guid: u64) -> bool {
        group_member_or_pet(&self.group, self.self_guid.0, guid, |m| {
            self.store(m).map(|s| &s.0)
        })
    }

    /// The duel test (`0x71f5c0`), its player arm: one arbiter, opposite teams.
    fn dueling_us(&self, guid: u64) -> bool {
        let (Some(me), Some(other)) = (
            self.self_guid.0.and_then(|g| self.store(g)),
            self.store(guid),
        ) else {
            return false;
        };
        let (me, other) = (&me.0, &other.0);
        me.player_duel_arbiter() != 0
            && me.player_duel_arbiter() == other.player_duel_arbiter()
            && me.player_duel_team() != other.player_duel_team()
    }

    /// The exemption the target break's gated callers apply (`0x735127`, `0x5265be`): a group
    /// member or pet keeps its target and focus unless it is dueling us.
    fn breaks(&self, guid: u64) -> bool {
        !self.member_or_pet(guid) || self.dueling_us(guid)
    }
}

/// The group-member-or-pet test (`0x512a30` = `0x52d310` OR `0x573200`): the active player, its
/// charm else summon, each party slot and its charm else summon or online record's pet, and each
/// raid row and its charm else summon or online record's pet (`0x573273`, `row+0x18 & 0x1`).
pub(crate) fn group_member_or_pet<'a>(
    group: &GroupState,
    me: Option<u64>,
    guid: u64,
    live: impl Fn(u64) -> Option<&'a benilla_protocol::ObjectFields>,
) -> bool {
    if guid == 0 {
        return false;
    }
    let own_pet = me.and_then(&live).and_then(|f| f.unit_pet_guid());
    group.party_names_member_or_pet(guid, me, own_pet, &live)
        || crate::ui_party::raid_row_guids(group, me)
            .into_iter()
            .any(|m| m == guid || group.party_pet_guid(m, live(m)) == Some(guid))
}

/// The focus set to nobody where it is `guid`, its `PLAYER_FOCUS_CHANGED` fired inside with the
/// `World` lent (`0x51ff20`).
fn clear_focus(world: &mut World, guid: u64) {
    let Some(mut script) = world
        .get_non_send_resource::<UiScript>()
        .map(UiScript::share)
    else {
        return;
    };
    if guid == 0 || script.focus_guid() != guid {
        return;
    }
    crate::ui_script::safe_world::lend_to(world, &mut script, |s| s.set_focus_guid(0));
}

/// The target break (`0x524350`) at its caller's step: on our target the auto-repeat cancel with
/// its send (`0x524358`-`0x52436e`), the target's clear (`0x52437a`) with its tail's
/// `PLAYER_TARGET_CHANGED`, the last-target memories, the mouseover track's drop
/// (`0x5243d8`-`0x5243f4`), the focus's clear (`0x524413`) with `PLAYER_FOCUS_CHANGED`, and the
/// direction-target memory's zero when it names `guid` (`0x52441b`-`0x52442b`).
pub(crate) fn break_target(world: &mut World, guid: u64) {
    let targeted = world
        .get_resource::<crate::target::Selection>()
        .is_some_and(|s| s.guid == Some(guid));
    if targeted {
        cancel_auto_repeat(world);
    }
    clear_target(world, guid);
    forget_last(world, guid);
    crate::ui_tooltip::drop_track(world, guid);
    clear_focus(world, guid);
    if let Some(mut dir) = world.get_resource_mut::<crate::target::DirectionalTarget>() {
        if dir.0 == Some(guid) {
            dir.0 = None;
        }
    }
}

/// The UI's targeted clear (`0x5241b0`, argument 1) at the step, with its tail.
fn clear_target(world: &mut World, guid: u64) {
    if !crate::target::deselect_guid_now(world, guid) {
        world.write_message(DeselectGuid(guid));
    }
}

/// The UI shutdown's target leg (`0x528f3b`-`0x528f76`), nothing without a target: the target kept
/// as the last one (`0x528f58`), its clear (`0x528f63` -> `0x5241b0`), then the auto-repeat cancel
/// with its send (`0x528f76`). With no object manager (`held` false) the clear only zeroes the
/// target (`0x5241b7`, `0x52428b`); the loot it would close is the world leave's (`0x528cd8`).
pub(crate) fn shutdown_clear_target(world: &mut World, held: bool) {
    let Some(mut selection) = world.get_resource_mut::<crate::target::Selection>() else {
        return;
    };
    let Some(guid) = selection.guid else {
        return;
    };
    selection.last = Some(guid);
    if held {
        clear_target(world, guid);
    } else {
        selection.target = None;
        selection.guid = None;
    }
    cancel_auto_repeat(world);
}

/// The auto-repeat cancel with its send (`0x807560`, argument 1), its `STOP_AUTOREPEAT_SPELL`
/// fired at the step with the `World` lent.
fn cancel_auto_repeat(world: &mut World) {
    let fired = world
        .run_system_cached(|mut seam: crate::creature_anim::AttackSeam| {
            let mut fired: Vec<&'static str> = Vec::new();
            seam.cancel_auto_repeat(&mut fired);
            fired
        })
        .unwrap_or_default();
    fire_signals(world, fired);
    crate::spell::auto_repeat_melee_leave(world);
}

/// The cancel's and the stop's signals, fired with the `World` lent.
fn fire_signals(world: &mut World, fired: Vec<&'static str>) {
    if fired.is_empty() {
        return;
    }
    // Never scheduled: it runs inside a handler step, whose VM is the in-world one.
    crate::ui_script::safe_world::lend(world, |s| {
        for event in fired {
            crate::ui_action::signals::SignalSink::signal(s, event);
        }
    });
}

/// A unit's death (`0x729220`) on our casts and target, each as its own step: the cast walk
/// (`0x7292e7`), then the target leg (`0x7292f1`).
pub(crate) fn unit_died(ui: &mut crate::ui_script::live::UiEvents, guid: u64) {
    ui.world(move |world| {
        if !death_spares(world, guid) {
            crate::spell::cancel_casts_at(world, guid);
        }
    });
    ui.world(move |world| death_target(world, guid));
}

/// A dead unit under `UNIT_DYNFLAG_DEAD` in our group (`0x512a30`) keeps our casts and our target (`0x7292a2`-`0x7292d1`, `0x71eed0`-`0x71ef02`).
fn death_spares(world: &mut World, guid: u64) -> bool {
    world
        .run_system_cached_with(
            |In(guid): In<u64>, gate: GroupGate| {
                gate.store(guid)
                    .is_some_and(|s| s.0.unit_dynamic_flags() & UNIT_DYNFLAG_DEAD != 0)
                    && gate.member_or_pet(guid)
            },
            guid,
        )
        .unwrap_or(false)
}

/// A unit's stand state changed to dead (`0x73f0e8`): the death's target leg (`0x73f127`), our casts at it kept.
pub(crate) fn stand_state_died(world: &mut World, guid: u64) {
    death_target(world, guid);
}

/// The death's target leg (`0x71ee70`), for our target alone: the attack stop while we hold an attack (`0x71eeb4`), the auto-repeat cancel with its send (`0x71eecb`), then the selection set to nothing (`0x71ef08`), which keeps it as the last target (`0x524c25`).
fn death_target(world: &mut World, guid: u64) {
    let targeted = world
        .get_resource::<crate::target::Selection>()
        .is_some_and(|s| s.guid == Some(guid));
    if !targeted {
        return;
    }
    let fired = world
        .run_system_cached(
            |mut seam: crate::creature_anim::AttackSeam,
             engaged: Query<(), (With<Engaged>, With<SelfPlayer>)>| {
                let engaged = !engaged.is_empty();
                let mut fired: Vec<&'static str> = Vec::new();
                if seam.attacking(engaged) {
                    seam.stop(engaged, &mut fired);
                }
                seam.cancel_auto_repeat(&mut fired);
                fired
            },
        )
        .unwrap_or_default();
    fire_signals(world, fired);
    crate::spell::auto_repeat_melee_leave(world);
    if death_spares(world, guid) {
        return;
    }
    if let Some(mut selection) = world.get_resource_mut::<crate::target::Selection>() {
        selection.last = Some(guid);
    }
    clear_target(world, guid);
}

/// `SMSG_DESTROY_OBJECT`'s death byte on a unit above 0 health runs its death ahead of the destroy (`0x4d7661`-`0x4d7682`).
fn on_destroyed_on_death(
    In(ev): In<SessionEvent>,
    index: Res<GuidIndex>,
    stores: Query<&ObjectStore>,
    mut ui: ResMut<crate::ui_script::live::UiEvents>,
) {
    let SessionEvent::DestroyedOnDeath(guid) = ev else {
        return;
    };
    let alive = index
        .0
        .get(&guid)
        .and_then(|&e| stores.get(e).ok())
        .is_some_and(|s| s.0.is_unit() && s.0.unit_health().unwrap_or(0) > 0);
    if alive {
        unit_died(&mut ui, guid);
    }
}

/// The break's last-target, last-enemy and last-friend memories forgotten where they name `guid`
/// (`0x524384`-`0x5243d2`), after the target's clear and before the focus's.
fn forget_last(world: &mut World, guid: u64) {
    let forget = |slot: &mut Option<u64>| {
        if *slot == Some(guid) {
            *slot = None;
        }
    };
    if let Some(mut s) = world.get_resource_mut::<crate::target::Selection>() {
        forget(&mut s.last);
    }
    if let Some(mut s) = world.get_resource_mut::<crate::target::LastEnemy>() {
        forget(&mut s.0);
    }
    if let Some(mut s) = world.get_resource_mut::<crate::target::LastFriend>() {
        forget(&mut s.0);
    }
}

/// Whether the gated callers break `guid` (`0x735127`, `0x5265be`), read at the step.
fn breaks(world: &mut World, guid: u64) -> bool {
    world
        .run_system_cached_with(|In(guid): In<u64>, gate: GroupGate| gate.breaks(guid), guid)
        .unwrap_or(true)
}

/// The unit teardown (`0x734fd0`), the unit leaving the object manager: the gated break
/// (`0x735164`) at the handler's step, target then focus. No other object's teardown breaks, so a
/// tracked GameObject or corpse stays published until the next track.
fn on_unit_left(In(ev): In<SessionEvent>, mut ui: ResMut<crate::ui_script::live::UiEvents>) {
    let guids = match ev {
        SessionEvent::ObjectDestroyed(guid) => vec![guid],
        SessionEvent::ObjectsRemoved(guids) => guids,
        _ => return,
    };
    ui.world(move |world| {
        for guid in guids {
            if (guid::is_player(guid) || guid::is_creature_or_pet(guid)) && breaks(world, guid) {
                break_target(world, guid);
            }
        }
    });
}

/// `SMSG_BREAK_TARGET` (`0x526586`): the gated break at the handler's step, which for a group
/// member also needs its object (`0x5265cc`).
fn on_break_target(In(ev): In<SessionEvent>, mut ui: ResMut<crate::ui_script::live::UiEvents>) {
    if let SessionEvent::BreakTarget { guid } = ev {
        ui.world(move |world| {
            if breaks(world, guid) {
                break_target(world, guid);
            }
        });
    }
}

/// A unit's flags watch (`0x73c330`): `UNIT_FLAG_NOT_SELECTABLE` rising breaks it (`0x73c5b4`).
pub(crate) fn unselectable_watch(ui: &mut crate::ui_script::live::UiEvents, guid: u64) {
    ui.world(move |world| break_target(world, guid));
}

/// The pet-change handler (`0x6d1970`) for our player or a party member: each of its charm and
/// summon that moved off a pet no longer an object (`0x6d1a0e`) clears the target (`0x6d1a30`)
/// and the focus (`0x6d1a57`) naming it. `edges` are the moved halves, `(field, old, new)`.
pub(crate) fn pet_watch(
    ui: &mut crate::ui_script::live::UiEvents,
    owner: u64,
    edges: Vec<(u16, u32, u32)>,
) {
    ui.world(move |world| {
        let watched = world.get_resource::<SelfGuid>().and_then(|g| g.0) == Some(owner)
            || world
                .get_resource::<GroupState>()
                .is_some_and(|g| g.party_slots().any(|m| m.guid == owner));
        if !watched {
            return;
        }
        let gone = |world: &World, guid: u64| {
            !world
                .get_resource::<GuidIndex>()
                .is_some_and(|i| i.0.contains_key(&guid))
        };
        for field in [FIELD_UNIT_CHARM, FIELD_UNIT_SUMMON] {
            let half = |f: u16| edges.iter().find(|e| e.0 == f).map(|e| (e.1, e.2));
            let (lo, hi) = (half(field), half(field + 1));
            if lo.is_none() && hi.is_none() {
                continue;
            }
            let new = world
                .get_resource::<GuidIndex>()
                .and_then(|i| i.0.get(&owner).copied())
                .and_then(|e| world.get::<ObjectStore>(e))
                .and_then(|s| {
                    if field == FIELD_UNIT_CHARM {
                        s.0.unit_charm()
                    } else {
                        s.0.unit_summon()
                    }
                })
                .unwrap_or(0);
            let old_lo = lo.map_or(new as u32, |e| e.0);
            let old_hi = hi.map_or((new >> 32) as u32, |e| e.0);
            let old = (u64::from(old_hi) << 32) | u64::from(old_lo);
            // The target clear and the focus clear alone: the last-target memories stay.
            if old != 0 && old != new && gone(world, old) {
                clear_target(world, old);
                clear_focus(world, old);
            }
        }
    });
}

/// The world leave's focus leg (`0x528e32`-`0x528e5a`): a focus other than us, our pet, the group
/// and its pets cleared, after the target's (`0x528e17`); then the last-friend, last-enemy,
/// last-target and directional-target memories zeroed whatever they name (`0x528e62`-`0x528e8c`).
pub(crate) fn leave_world(world: &mut World) {
    let focus = world
        .get_non_send_resource::<UiScript>()
        .map_or(0, UiScript::focus_guid);
    if focus != 0 {
        let member = world
            .run_system_cached_with(
                |In(guid): In<u64>, gate: GroupGate| gate.member_or_pet(guid),
                focus,
            )
            .unwrap_or(false);
        if !member {
            clear_focus(world, focus);
        }
    }
    if let Some(mut s) = world.get_resource_mut::<crate::target::LastFriend>() {
        s.0 = None;
    }
    if let Some(mut s) = world.get_resource_mut::<crate::target::LastEnemy>() {
        s.0 = None;
    }
    if let Some(mut s) = world.get_resource_mut::<crate::target::Selection>() {
        s.last = None;
    }
    if let Some(mut dir) = world.get_resource_mut::<crate::target::DirectionalTarget>() {
        dir.0 = None;
    }
}

pub(crate) struct UiFocusPlugin;

impl Plugin for UiFocusPlugin {
    fn build(&self, app: &mut App) {
        use SessionEventKind as K;
        app.net_handler(K::ObjectDestroyed, on_unit_left)
            .net_handler(K::ObjectsRemoved, on_unit_left)
            .net_handler(K::BreakTarget, on_break_target)
            .net_handler(K::DestroyedOnDeath, on_destroyed_on_death);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::messages::{GroupMemberEntry, PartyMemberStatsInfo};

    /// `0x573200` (`0x573273`, `row+0x18 & 0x1`): an offline raid member's cached pet does not
    /// count as a group pet; an online raid member's cached pet does.
    #[test]
    fn group_member_or_pet_skips_offline_raid_members_cached_pet() {
        const ME: u64 = 0x10;
        const RAIDER: u64 = 0x20;
        const PET: u64 = 0xF140_0000_0000_0099;

        let mut group = GroupState {
            in_group: true,
            group_type: 1,
            members: vec![GroupMemberEntry {
                guid: RAIDER,
                name: "Raider".into(),
                status: 0,
                flags: 0,
                roles: 0,
            }],
            ..Default::default()
        };
        group.stats.insert(
            RAIDER,
            PartyMemberStatsInfo {
                status: Some(0), // offline
                pet_guid: Some(PET),
                ..Default::default()
            },
        );
        assert!(
            !group_member_or_pet(&group, Some(ME), PET, |_| None),
            "offline raid member's cached pet must not match"
        );

        group.stats.get_mut(&RAIDER).unwrap().status = Some(1); // online
        assert!(
            group_member_or_pet(&group, Some(ME), PET, |_| None),
            "online raid member's cached pet matches"
        );
    }

    /// Only a unit's teardown breaks (`0x734fd0` -> `0x735164`): a tracked GameObject or corpse
    /// leaving the object manager stays published until the next track, a unit does not.
    #[test]
    fn only_a_departed_unit_drops_the_mouseover() {
        use crate::target::MouseoverGuid;

        let mut app = App::new();
        app.init_resource::<GroupState>()
            .init_resource::<SelfGuid>()
            .init_resource::<GuidIndex>()
            .init_resource::<MouseoverGuid>()
            .init_resource::<crate::ui_script::live::UiEvents>()
            .init_resource::<Messages<DeselectGuid>>();
        for (guid, kept) in [
            (0xF110_0000_0000_0004, true),
            (0xF101_0000_0000_0003, true),
            (0xF130_0000_0000_0001, false),
            (0xF150_0000_0000_0001, false),
            (0x51, false),
        ] {
            for left in [
                SessionEvent::ObjectDestroyed(guid),
                SessionEvent::ObjectsRemoved(vec![guid]),
            ] {
                let world = app.world_mut();
                world.resource_mut::<MouseoverGuid>().0 = Some(guid);
                world.run_system_cached_with(on_unit_left, left).unwrap();
                crate::ui_script::live::fire_handler_events(world);
                let want = kept.then_some(guid);
                assert_eq!(world.resource::<MouseoverGuid>().0, want, "{guid:#x}");
            }
        }
    }
}
