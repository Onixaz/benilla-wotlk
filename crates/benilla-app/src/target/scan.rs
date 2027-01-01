//! TAB and nearest-unit targeting, and the attack auto-acquires.
//!
//! Deviation: TAB uses Classic Era's screen-space priority, not 1.12's ±30° facing cone and
//! snapshot cursor, because the cone skips a close mob in front of the camera, which sits behind
//! the character. On-screen candidates come first, the lowest score wins, and each press skips
//! recently tabbed guids; a fighting-me bonus, not Classic's hard combat lock, ranks attackers
//! first without pinning TAB to them.
//!
//! Kept from 1.12: the validity filters ([`can_attack`], critters), the [`commit`] through
//! `SetSelection`, the attack acquire, the ATTACKERSTATEUPDATE acquire and the 41 yd range.

use crate::units::creature_anim::move_flags::MoveFlags;
use benilla_formats::CreatureTypeFlags;
use benilla_protocol::{guid, EntityKind};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::units::creature_anim::Engaged;
use crate::units::names::NameCache;
use benilla_assets::{LockRecover, WorldAssets};
use benilla_session::net::{
    ClientCommand, Guid, GuidIndex, NetEntity, ObjectStore, Reputations, SelfPlayer,
};
use benilla_world::camera_step::WorldViewRect;

use super::relations::{can_assist, can_attack};
use super::ring::reaction_from_player;
use super::{Factions, Selection};

// == The Classic-priority dials ==
// Each names the Classic Era cvar it stands in for; the values are tuned.

/// `targetNearestDistance`, the TAB range in yards: 1.12's default.
const TAB_RANGE: f32 = 41.0;
/// `TargetPriorityFrustumPullInSides`: the viewport width fraction pulled in from each side.
const FRUSTUM_PULL_SIDES: f32 = 0.10;
/// `TargetPriorityFrustumPullInTop`: the viewport height fraction pulled down from the top.
const FRUSTUM_PULL_TOP: f32 = 0.10;
/// `TargetPriorityFrustumPullInBot`: the viewport height fraction pulled up from the bottom.
const FRUSTUM_PULL_BOT: f32 = 0.10;
/// `TargetPriorityHighlightHistoryMs`: how long a tabbed guid is skipped by repeated presses.
const HISTORY_SECS: f64 = 4.0;
/// The weight per unit of off-centerness (0 at the centre, about 1 at a corner).
const W_SCREEN: f32 = 1.0;
/// The weight per unit of `dist / TAB_RANGE`.
const W_DIST: f32 = 1.0;
/// Above the other terms' largest sum, so an attacker outranks anything peaceful.
const COMBAT_WITH_ME_BONUS: f32 = 3.0;

/// `WOW_TAB_TRACE=1`: log each press's verdicts, pool and pick under `tab-trace:`.
fn tab_trace_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_TAB_TRACE").is_some())
}

/// The reference's scan mode: the `TargetNearest*` shims all call one cycler, `(reverse, mode)`,
/// and the mode reaches only the per-candidate filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScanSide {
    /// Mode 0 (`TargetNearest`, `0x525a90`): any unit (`0x518e40` underflows into accept-all).
    Any,
    /// Mode 1: alive by the reads-dead triple, and the attack check.
    Enemy,
    /// [`Self::Enemy`] for players alone (`0x518e40`, type 2).
    EnemyPlayer,
    /// [`Self::Friend`] for players alone (`0x518e40`, type 4).
    FriendPlayer,
    /// Mode 2: the assist check, friendly or better, whose PvP-test leg refuses a creature without
    /// `UNIT_FLAG_PVP`; then health > 0 with no dynflag leg, so a feigning ally counts.
    Friend,
    /// Mode 3: not us, then, a member of our party slots. No health, dead or reaction leg.
    Party,
    /// Mode 4: not us, then, party or raid roster.
    Raid,
}

impl ScanSide {
    /// The side a `TargetNearest*` call's mode names.
    pub(crate) fn of(mode: benilla_ui::script::NearestMode) -> Self {
        use benilla_ui::script::NearestMode;
        match mode {
            NearestMode::Any => Self::Any,
            NearestMode::Enemy => Self::Enemy,
            NearestMode::EnemyPlayer => Self::EnemyPlayer,
            NearestMode::Friend => Self::Friend,
            NearestMode::FriendPlayer => Self::FriendPlayer,
            NearestMode::PartyMember => Self::Party,
            NearestMode::RaidMember => Self::Raid,
        }
    }
}

/// `score`, lower is better, includes the fighting-me bonus; `on_screen` is the tier-1 gate.
#[derive(Clone, Copy, Debug)]
struct Candidate {
    entity: Entity,
    guid: u64,
    on_screen: bool,
    score: f32,
}

/// Off-centerness (none off-screen) plus normalized distance, minus the fighting-me bonus.
fn priority_score(off_center: Option<f32>, dist: f32, combat_with_me: bool) -> f32 {
    off_center.map_or(0.0, |c| W_SCREEN * c) + W_DIST * (dist / TAB_RANGE)
        - if combat_with_me {
            COMBAT_WITH_ME_BONUS
        } else {
            0.0
        }
}

/// On-screen before off-screen, then ascending score.
fn candidate_order(a: &Candidate, b: &Candidate) -> std::cmp::Ordering {
    b.on_screen
        .cmp(&a.on_screen)
        .then(a.score.total_cmp(&b.score))
}

/// The on-screen tier when it is not empty, else every candidate (`AllowAnyOnScreen` = 1).
fn select_pool(cands: &[Candidate]) -> Vec<Candidate> {
    if cands.iter().any(|c| c.on_screen) {
        cands.iter().filter(|c| c.on_screen).copied().collect()
    } else {
        cands.to_vec()
    }
}

/// The best candidate neither current nor visited; else the best non-current, wrapped (the caller
/// clears the history); else the current one itself.
fn pick_forward(
    pool: &[Candidate],
    visited: &[u64],
    current: Option<u64>,
) -> Option<(usize, bool)> {
    if pool.is_empty() {
        return None;
    }
    if let Some(i) = pool
        .iter()
        .position(|c| Some(c.guid) != current && !visited.contains(&c.guid))
    {
        return Some((i, false));
    }
    if let Some(i) = pool.iter().position(|c| Some(c.guid) != current) {
        return Some((i, true));
    }
    Some((0, true))
}

/// The reverse pick: the newest history guid neither current nor gone from the pool, `None` falling
/// through to [`pick_forward`]. The reference steps its snapshot cursor back one slot instead.
fn pick_back(visited: &[u64], pool: &[Candidate], current: Option<u64>) -> Option<usize> {
    visited.iter().rev().find_map(|g| {
        (Some(*g) != current)
            .then(|| pool.iter().position(|c| c.guid == *g))
            .flatten()
    })
}

/// The unit targets me and has `UNIT_FLAG_IN_COMBAT` (bit 19) set.
fn combat_with_me(store: &ObjectStore, me: Option<u64>) -> bool {
    me.is_some() && store.0.unit_target() == me && store.0.unit_flags() & (1 << 19) != 0
}

/// `CreatureType.dbc`'s flags, whose no-TAB bit is set on type 8, Critter, alone (Totem reads 0).
/// Absent after a load failure, when nothing is filtered.
#[derive(Resource)]
pub(crate) struct CreatureTypes(CreatureTypeFlags);

pub(super) fn load_creature_types(mut commands: Commands, world_assets: Option<Res<WorldAssets>>) {
    let Some(world_assets) = world_assets else {
        return;
    };
    let mut chain = world_assets.chain.lock_recover();
    match benilla_formats::load_creature_type_flags(&mut chain) {
        Ok(flags) => {
            info!("creature types: {} rows", flags.len());
            commands.insert_resource(CreatureTypes(flags));
        }
        Err(e) => warn!("CreatureType.dbc unavailable, critters stay TAB-able: {e:#}"),
    }
}

/// Everything the scan reads, shared by TAB, the attack acquire and the pet bar's Attack.
///
/// Deviation: our own body is never a candidate. The reference's friendly scan picks the player at
/// some facings (the assist check of the player on itself is true), but our scoring always puts the
/// player dead centre at distance 0, so CTRL-TAB would pick us on every press.
#[derive(SystemParam)]
#[allow(clippy::type_complexity)] // one bundled system param, the app's convention
pub(crate) struct TargetScan<'w, 's> {
    units: Query<
        'w,
        's,
        (
            Entity,
            &'static NetEntity,
            &'static Guid,
            &'static Transform,
            Option<&'static ObjectStore>,
        ),
        Without<SelfPlayer>,
    >,
    self_q: Query<
        'w,
        's,
        (
            Entity,
            &'static Transform,
            Option<&'static ObjectStore>,
            Option<&'static Guid>,
        ),
        With<SelfPlayer>,
    >,
    /// The in-view check's camera; without one every candidate is fallback tier.
    camera: Query<
        'w,
        's,
        (&'static Camera, &'static Transform),
        (With<benilla_world::view::WorldCamera>, Without<SelfPlayer>),
    >,
    view: Res<'w, WorldViewRect>,
    factions: Option<Res<'w, Factions>>,
    reputations: Res<'w, Reputations>,
    names: Res<'w, NameCache>,
    creature_types: Option<Res<'w, CreatureTypes>>,
    /// Every store, ours included: the assist check's owner chase must reach our body.
    stores: Query<'w, 's, &'static ObjectStore>,
    /// The owner chase's guid → entity map; `Option` because a UI-only harness has no net stack.
    index: Option<Res<'w, GuidIndex>>,
    /// The party slots and raid roster modes 3 and 4 test; `Option` for the same harnesses.
    group: Option<Res<'w, crate::windows::party::GroupState>>,
    /// The setter's head, which the pick's commit reads.
    pub(super) setter: SetterInputs<'w, 's>,
    /// The last scene cull's verdict, which the directional walk's culled skip reads (`0x77f0b0`).
    scene: benilla_world::scene_draw::SceneShown<'w, 's>,
    /// The current map's arena test, for the directional walk's commentator skip.
    arena: crate::windows::items::ArenaMap<'w>,
    /// The modal auto-ranged spell and its range inputs, for `0x6e49e3`'s mounted reach check.
    modal_range: (
        crate::spell::auto_combat::ModalNextSpell<'w>,
        Option<Res<'w, crate::windows::action::Spells>>,
        Option<Res<'w, crate::spell::SpellModifiers>>,
        crate::spell::RangeUnits<'w, 's>,
    ),
}

impl TargetScan<'_, '_> {
    /// The per-candidate filter, the one place [`ScanSide`] forks.
    fn is_valid(
        &self,
        side: ScanSide,
        guid: u64,
        store: Option<&ObjectStore>,
        self_store: Option<&ObjectStore>,
    ) -> bool {
        match side {
            ScanSide::Any => true,
            ScanSide::EnemyPlayer | ScanSide::FriendPlayer
                if !benilla_protocol::guid::is_player(guid) =>
            {
                false
            }
            // Mode 1 (`0x518e6a`-`0x518ea7`): attack check, not dead or a ghost (vtable `+0x128`:
            // signed `UNIT_FIELD_HEALTH <= 0`, or a player's ghost flag, `0x716490` / `0x6dac10`,
            // no max-health leg), no dynamic flag `0x20`, stand state not 7.
            ScanSide::Enemy | ScanSide::EnemyPlayer => {
                if store.is_some_and(|s| {
                    let f = &s.0;
                    (f.unit_health().unwrap_or(0) as i32) <= 0
                        || f.player_is_ghost()
                        || f.unit_dynamic_flags() & benilla_protocol::field::UNIT_DYNFLAG_DEAD != 0
                        || f.unit_stand_state() == 7
                }) {
                    return false;
                }
                can_attack(
                    store,
                    self.factions.as_deref(),
                    &self.reputations,
                    super::party_of(self.group.as_deref()),
                    self_store,
                )
            }
            // Mode 3 (`0x518ec0`-`0x518ed3`): the assist check (`0x7293d0`), then raw
            // `UNIT_FIELD_HEALTH > 0` (signed, no reads-dead triple).
            ScanSide::Friend | ScanSide::FriendPlayer => {
                can_assist(
                    store,
                    self.factions.as_deref(),
                    &self.reputations,
                    super::party_of(self.group.as_deref()),
                    self_store,
                    Some(&self.names),
                ) && store.is_some_and(|s| (s.0.unit_health().unwrap_or(0) as i32) > 0)
            }
            // Modes 3 and 4 open on `cmp esi,ecx`, the candidate is not us, which our own body's
            // absence from [`Self::units`] already gives.
            ScanSide::Party => self
                .group
                .as_ref()
                .is_some_and(|g| g.party_slots().any(|m| m.guid == guid)),
            ScanSide::Raid => self.group.as_ref().is_some_and(|g| {
                g.party_slots().any(|m| m.guid == guid)
                    || (g.group_type == 1 && g.members.iter().any(|m| m.guid == guid))
            }),
        }
    }

    /// A guid's descriptor, whichever entity holds it: the assist check's owner chase.
    fn store_of(&self, guid: u64) -> Option<&ObjectStore> {
        let entity = *self.index.as_ref()?.0.get(&guid)?;
        self.stores.get(entity).ok()
    }

    fn self_store(&self) -> Option<&ObjectStore> {
        self.self_q.single().ok().and_then(|(_, _, store, _)| store)
    }

    fn self_guid(&self) -> Option<u64> {
        self.self_q
            .single()
            .ok()
            .and_then(|(_, _, _, g)| g)
            .map(|g| g.0)
    }

    /// A mounted player past attack reach of `guid`: the modal auto-ranged spell's max range
    /// (`0x6e49e3` -> `0x802c30`) when active, else melee reach (`0x72bdb0`), centre to centre.
    fn mounted_out_of_reach(&self, guid: u64, target: &ObjectStore) -> bool {
        let Ok((_, me_at, Some(me), _)) = self.self_q.single() else {
            return false;
        };
        if me.0.unit_mount_display_id() == 0 {
            return false;
        }
        let Some(&entity) = self.index.as_ref().and_then(|i| i.0.get(&guid)) else {
            return false;
        };
        let Ok((_, _, _, at, _)) = self.units.get(entity) else {
            return false;
        };
        let (modal, spells, spell_mods, range_units) = &self.modal_range;
        let reach = modal
            .get()
            .and_then(|spell| {
                super::cursor_mode::spell_range(
                    spells.as_deref(),
                    spell_mods.as_deref(),
                    range_units,
                    spell,
                    range_units.unit(entity),
                )
            })
            .map_or_else(
                || super::cursor_mode::melee_reach(target, me),
                |(_, max)| max,
            );
        reach * reach < me_at.translation.distance_squared(at.translation)
    }

    fn store_at(&self, entity: Entity) -> Option<&ObjectStore> {
        self.stores.get(entity).ok()
    }

    /// Filter, project, score and sort every known unit, fresh each press.
    fn build(&self, side: ScanSide) -> Vec<Candidate> {
        let Ok((_, self_tf, self_store, self_guid)) = self.self_q.single() else {
            return Vec::new();
        };
        let me = self_guid.map(|g| g.0);
        let cam = self.camera.single().ok();
        // Callers project the root + 1 yd, so feet just below the edge still count.
        let project = |world: Vec3| cam.and_then(|(camera, pose)| off_centre(camera, pose, world));
        let trace = tab_trace_on();
        let trace_unit = |guid: u64, tf: &Transform, verdict: &str| {
            if !trace {
                return;
            }
            info!(
                "tab-trace:   {guid:#x} \"{}\" {:.1} yd — {verdict}",
                self.names.peek(guid).unwrap_or("?"),
                (tf.translation - self_tf.translation).length()
            );
        };
        let mut out = Vec::new();
        for (entity, net, guid_c, tf, store) in &self.units {
            if !matches!(net.kind, EntityKind::Unit | EntityKind::Player) {
                continue;
            }
            if !self.is_valid(side, guid_c.0, store, self_store) {
                trace_unit(
                    guid_c.0,
                    tf,
                    match side {
                        ScanSide::Any => "REJECT",
                        ScanSide::Enemy | ScanSide::EnemyPlayer => "REJECT dead-or-unattackable",
                        ScanSide::Friend | ScanSide::FriendPlayer => "REJECT dead-or-unassistable",
                        ScanSide::Party => "REJECT not-in-party",
                        ScanSide::Raid => "REJECT not-in-party-or-raid",
                    },
                );
                continue;
            }
            // The critter gate; an unresolved type passes, like the client's out-of-range index.
            if guid::is_creature_or_pet(guid_c.0) {
                if let (Some(types), Some(ty)) = (
                    self.creature_types.as_deref(),
                    crate::windows::unit::record_entry(guid_c.0, store)
                        .and_then(|e| self.names.creature_type(e)),
                ) {
                    if types.0.no_tab_target(ty) {
                        trace_unit(guid_c.0, tf, "REJECT critter-type");
                        continue;
                    }
                }
            }
            // Deviation: no scene-attach gate, because the scene cull leaves out every body outside
            // the frustum, which would empty the off-screen tier.
            let dist = (tf.translation - self_tf.translation).length();
            if dist > TAB_RANGE {
                trace_unit(guid_c.0, tf, "REJECT range (41 yd)");
                continue;
            }
            let off_center = project(tf.translation + Vec3::Y);
            // Enemy side only: a healer in combat and targeting you would head the CTRL-TAB pool.
            let enemies = matches!(side, ScanSide::Enemy | ScanSide::EnemyPlayer);
            let cwm = enemies && store.is_some_and(|s| combat_with_me(s, me));
            let score = priority_score(off_center, dist, cwm);
            if trace {
                let screen = off_center
                    .map(|c| format!("center+{c:.2}"))
                    .unwrap_or_else(|| "OFF-SCREEN".into());
                trace_unit(
                    guid_c.0,
                    tf,
                    &format!(
                        "{screen}{} score {score:+.2}",
                        if cwm { " FIGHTING-ME" } else { "" }
                    ),
                );
            }
            out.push(Candidate {
                entity,
                guid: guid_c.0,
                on_screen: off_center.is_some(),
                score,
            });
        }
        out.sort_by(candidate_order);
        if trace {
            for (i, c) in out.iter().enumerate() {
                info!(
                    "tab-trace: list[{i}] {:#x} \"{}\" {} score {:+.2}",
                    c.guid,
                    self.names.peek(c.guid).unwrap_or("?"),
                    if c.on_screen { "on-screen" } else { "fallback" },
                    c.score
                );
            }
        }
        out
    }
}

/// Recently picked guids, skipped by the forward pick: the stand-in for 1.12's snapshot cursor.
#[derive(Resource, Default)]
pub(super) struct TabHistory {
    /// `(guid, when)`, oldest first.
    visited: Vec<(u64, f64)>,
    /// A side switch clears the history, as the reference rebuilds its list on a mode change.
    side: Option<ScanSide>,
}

impl TabHistory {
    fn prune(&mut self, now: f64) {
        self.visited.retain(|&(_, t)| now - t < HISTORY_SECS);
    }
    fn enter(&mut self, side: ScanSide) {
        if self.side != Some(side) {
            self.visited.clear();
            self.side = Some(side);
        }
    }
    fn guids(&self) -> Vec<u64> {
        self.visited.iter().map(|&(g, _)| g).collect()
    }
    /// Record a visit; a re-visit moves the guid to most recent.
    fn push(&mut self, guid: u64, now: f64) {
        self.visited.retain(|&(g, _)| g != guid);
        self.visited.push((guid, now));
    }
}

/// The setter's rest (`0x524f59`-`0x524f98`): only the melee test is read ahead of its event (`0x524efc`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SetterRest {
    pub(crate) melee: bool,
}

/// The setter's rest a step's commit holds for the tail its caller runs after the step.
#[derive(Resource, Default)]
pub(crate) struct SetterRestHold {
    pub(crate) held: bool,
    pub(crate) rest: Option<SetterRest>,
    /// `AssistUnit`'s attack leg at this guid, run after the setter's event and rest (`0x525f25`).
    pub(crate) assist: Option<u64>,
    /// The targeting cursor's click a held step's setter made in place of its write (`0x524ce9`).
    pub(crate) cursor_click: Option<(Entity, u64)>,
}

/// Run `step` with the setter's rest held for the caller's tail, then [`run_setter_rest`] (`0x524f38`-`0x524f98`).
pub(crate) fn hold_setter_rest<R>(
    world: &mut World,
    step: impl FnOnce(&mut World) -> R,
) -> (R, Option<SetterRest>) {
    let was = world
        .get_resource_mut::<SetterRestHold>()
        .map(|mut h| std::mem::replace(&mut h.held, true));
    let out = step(world);
    let (rest, click) = world
        .get_resource_mut::<SetterRestHold>()
        .map(|mut h| {
            h.held = was.unwrap_or(false);
            (h.rest.take(), h.cursor_click.take())
        })
        .unwrap_or_default();
    // The cursor's click on the unit, the setter's last act (`0x524ce9` -> `0x80bc80`).
    if let Some((entity, guid)) = click {
        crate::spell::targeting::click_unit_in_world(world, entity, guid);
    }
    (out, rest)
}

/// The held rest after the tail, reading the CVar, the selection (`0xbd07b0`) and the attack gate live; its raises queue behind the listeners'.
fn run_setter_rest(world: &mut World, rest: Option<SetterRest>) {
    let Some(rest) = rest else {
        return;
    };
    let ran = world.run_system_cached_with(setter_rest_step, rest);
    crate::ui_host::script_calls::step_ran(ran);
}

/// A selection writer's step, the one path every writer takes: the write through the setter
/// (`0x524bf0`) or the targeted clear (`0x5241b0`), then [`setter_tail`].
pub(crate) fn setter_step<R>(world: &mut World, step: impl FnOnce(&mut World) -> R) -> R {
    let (out, rest) = hold_setter_rest(world, step);
    setter_tail(world, rest);
    out
}

/// After a selection write: the tail at the write, `PLAYER_TARGET_CHANGED` with the `World` lent
/// (`0x524f38`-`0x524f54`; the targeted clear's `0x524316`-`0x524321`), then the setter's rest the
/// step held (`0x524f59`-`0x524f98`).
pub(crate) fn setter_tail(world: &mut World, rest: Option<SetterRest>) {
    // Taken first: a listener's nested select runs a tail of its own.
    let assist = world
        .get_resource_mut::<SetterRestHold>()
        .and_then(|mut h| h.assist.take());
    crate::windows::unit::target_set_tail(world);
    run_setter_rest(world, rest);
    if let Some(guid) = assist {
        let ran = world.run_system_cached_with(assist_attack_step, guid);
        crate::ui_host::script_calls::step_ran(ran);
    }
}

/// [`setter_step`] around one run of a writer system; `true` when it ran and did one write's work.
pub(crate) fn setter_system<M, S>(world: &mut World, system: S) -> bool
where
    S: IntoSystem<(), bool, M> + 'static,
{
    setter_step(world, |world| {
        crate::ui_host::script_calls::step_ran(world.run_system_cached(system)).unwrap_or(false)
    })
}

/// The relation tables the rest's attack gate reads.
type GateTables<'w> = (
    Option<Res<'w, Factions>>,
    Option<Res<'w, Reputations>>,
    Option<Res<'w, crate::windows::party::GroupState>>,
);

/// The attack check (`0x729a70`) on `entity` at `guid`: never ourselves, the unit alive or
/// feigning, attackable.
fn attack_check(
    guid: u64,
    entity: Entity,
    self_guid: Option<u64>,
    stores: &Query<&ObjectStore>,
    me: &Query<&ObjectStore, With<SelfPlayer>>,
    (factions, reputations, group): &GateTables,
) -> bool {
    self_guid != Some(guid)
        && attack_target_valid(
            stores.get(entity).ok(),
            factions.as_deref(),
            reputations.as_deref().unwrap_or(&Reputations::default()),
            super::party_of(group.as_deref()),
            me.iter().next(),
        )
}

/// `AssistUnit`'s attack leg after the setter (`0x525f2a`-`0x525f5d`): `assistAttack` read now,
/// then the combat enter at the held object (`0x525f48`), which checks it itself.
fn assist_attack_step(
    In(guid): In<u64>,
    assist_attack: Option<Res<super::AssistAttack>>,
    index: Option<Res<GuidIndex>>,
    self_guid: Option<Res<benilla_session::net::SelfGuid>>,
    stores: Query<&ObjectStore>,
    me: Query<&ObjectStore, With<SelfPlayer>>,
    tables: GateTables,
    mut seam: crate::units::creature_anim::AttackSeam,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    if !assist_attack.is_some_and(|a| a.0) {
        return;
    }
    let Some(entity) = index.and_then(|i| i.0.get(&guid).copied()) else {
        return;
    };
    let self_guid = self_guid.and_then(|g| g.0);
    let attackable = attack_check(guid, entity, self_guid, &stores, &me, &tables);
    seam.enter(guid, attackable, false, &mut *ui);
}

/// [`run_setter_rest`]'s step.
fn setter_rest_step(
    In(rest): In<SetterRest>,
    selection: Res<Selection>,
    self_guid: Option<Res<benilla_session::net::SelfGuid>>,
    stores: Query<&ObjectStore>,
    me: Query<&ObjectStore, With<SelfPlayer>>,
    tables: GateTables,
    mut seam: crate::units::creature_anim::AttackSeam,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    let self_guid = self_guid.and_then(|g| g.0);
    // The combat enter's object at the selection now (`0x6e4982`), none entering nothing, with its
    // attack check (`0x6e26a8`).
    let at = selection.guid.zip(selection.target).map(|(guid, entity)| {
        (
            guid,
            attack_check(guid, entity, self_guid, &stores, &me, &tables),
        )
    });
    seam.run_setter_rest(rest, at, false, &mut *ui);
}

/// Which target memory (`0xbd07c0` / `0xbd07c8`) a selection commit stamps inside `0x524bf0`
/// (`0x524dd9` -> `0x524de5`, else `0x524df7` -> `0x524e03`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TargetMemory {
    #[default]
    None,
    Enemy,
    Friend,
}

/// What the setter's head reads before its write (`0x524bf0`), taken by every [`commit`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SetterHead {
    /// The active player, the highlight test's `UNIT_FIELD_CREATEDBY` compare (`0x71a3a7`).
    pub(crate) me: Option<u64>,
    /// The pet list's head (`0x5d3390` with 0), the highlight test's pet compare (`0x71a3c4`).
    pub(crate) pet: Option<u64>,
    /// The reload byte (`[0xbd0790]`, `0x524c62`): set, the setter returns.
    pub(crate) reloading: bool,
    /// Our `UNIT_FIELD_CHARMEDBY` nonzero (`0x524cb5`-`0x524cbb`): set, the setter returns.
    pub(crate) charmed: bool,
    /// A targeting cursor up (`0x524cdd` -> `0x7fd620`): a held unit becomes its click.
    pub(crate) targeting: bool,
    /// The target memory slot stamped when the selection commits (`0x524de5`, `0x524e03`).
    pub(crate) memory: TargetMemory,
}

impl SetterHead {
    /// A head for `me` with no pet.
    #[cfg(test)]
    pub(crate) fn of(me: Option<u64>) -> Self {
        Self {
            me,
            ..Self::default()
        }
    }
}

/// What a selection writer reads for [`SetterHead`], each read as its commit runs.
#[derive(SystemParam)]
pub(crate) struct SetterInputs<'w, 's> {
    pets: Option<Res<'w, crate::windows::pet::PetList>>,
    reload: Option<Res<'w, crate::ui_host::script::ReloadEntry>>,
    own: Query<'w, 's, &'static ObjectStore, With<SelfPlayer>>,
    targeting: Option<Res<'w, crate::spell::SpellTargeting>>,
    factions: Option<Res<'w, Factions>>,
    reputations: Option<Res<'w, Reputations>>,
    group: Option<Res<'w, crate::windows::party::GroupState>>,
    names: Option<Res<'w, crate::units::names::NameCache>>,
    player: Option<Res<'w, crate::player::Player>>,
    auto_dismount: Option<Res<'w, crate::spell::cast_target::AutoDismount>>,
}

impl SetterInputs<'_, '_> {
    /// The head for the active player `me` committing `target` (`None` on the unheld guid branch
    /// at `0x524ed2`, which stamps neither `0xbd07c0` nor `0xbd07c8`).
    pub(crate) fn head(&self, me: Option<u64>, target: Option<&ObjectStore>) -> SetterHead {
        let me_store = self.own.iter().next();
        let memory = self.classify_memory(me_store, target);
        SetterHead {
            me,
            pet: self
                .pets
                .as_deref()
                .and_then(crate::windows::pet::PetList::head),
            reloading: self.reload.as_deref().is_some_and(|r| r.0),
            charmed: me_store.is_some_and(|s| s.0.unit_charmed_by().is_some()),
            targeting: self
                .targeting
                .as_deref()
                .is_some_and(crate::spell::SpellTargeting::script_active),
            memory,
        }
    }

    /// Classify `target` for `[0xbd07c0]` / `[0xbd07c8]` inside `0x524bf0` (`0x524dce`-`0x524e0f`):
    /// a held unit checked first against `0x729a70` (`0x524dd9` -> `0x524de5`), else against
    /// `0x7293d0` (`0x524df7` -> `0x524e03`).
    fn classify_memory(
        &self,
        me: Option<&ObjectStore>,
        target: Option<&ObjectStore>,
    ) -> TargetMemory {
        let (Some(me), Some(target)) = (me, target) else {
            return TargetMemory::None;
        };
        // `0x524d45`-`0x524d47`: a non-unit never stamps target memory (an absent mask in minimal
        // unit tests is treated as a unit, matching `windows::action::drop_item`).
        let mask = target.0.type_mask();
        if mask != 0 && mask & 0x8 == 0 {
            return TargetMemory::None;
        }
        let default_reps = Reputations::default();
        let reps = self.reputations.as_deref().unwrap_or(&default_reps);
        let party = super::party_of(self.group.as_deref());
        // `0x524dd9` -> `0x729a70`: player alive/not ghost, not refused for being mounted, target
        // alive or feigning (`HEALTH > 0 || dynflag 0x20`), and attackable.
        let mounted = crate::spell::validator::MountedGate::player(
            self.player
                .as_deref()
                .map_or(MoveFlags::empty(), |p| p.move_flags()),
            self.auto_dismount.as_deref(),
        );
        let can_attack_now = !me.0.is_dead_or_ghost()
            && !mounted.refuses(me)
            && (!target.0.unit_is_dead() || target.0.unit_dynflag_dead())
            && can_attack(
                Some(target),
                self.factions.as_deref(),
                reps,
                party,
                Some(me),
            );
        if can_attack_now {
            return TargetMemory::Enemy;
        }
        // `0x524df7` -> `0x7293d0`: skipped when the attack branch stamped (`0x524df0`).
        if can_assist(
            Some(target),
            self.factions.as_deref(),
            reps,
            party,
            Some(me),
            self.names.as_deref(),
        ) {
            return TargetMemory::Friend;
        }
        TargetMemory::None
    }
}

/// What one [`commit`] did; `swung` means the setter swung at the new target at the commit, so a caller must not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct CommitOutcome {
    pub(super) changed: bool,
    pub(super) swung: bool,
}

/// Commit a target through the setter (`0x524bf0`): StopAttack on a held target, `CMSG_SET_SELECTION`, then its rest ([`SetterRest`]).
pub(super) fn commit(
    selection: &mut Selection,
    seam: &mut crate::units::creature_anim::AttackSeam,
    entity: Entity,
    guid: u64,
    target_store: Option<&ObjectStore>,
    engaged: bool,
    head: SetterHead,
    new_attackable: bool,
    sink: &mut dyn crate::windows::action::signals::SignalSink,
) -> CommitOutcome {
    commit_at(
        selection,
        seam,
        Some(entity),
        guid,
        target_store,
        engaged,
        head,
        new_attackable,
        sink,
    )
}

/// [`commit`] for an entity or none: a group member or pet the object manager does not hold is
/// selected by guid alone (`0x524bf0`'s unheld branch at `0x524ed2`).
pub(super) fn commit_at(
    selection: &mut Selection,
    seam: &mut crate::units::creature_anim::AttackSeam,
    entity: Option<Entity>,
    guid: u64,
    target_store: Option<&ObjectStore>,
    engaged: bool,
    head: SetterHead,
    new_attackable: bool,
    sink: &mut dyn crate::windows::action::signals::SignalSink,
) -> CommitOutcome {
    let self_guid = head.me;
    // The reload byte's return (`0x524c62`-`0x524c69`) and the charmed one's (`0x524c8a`-`0x524cbb`): no
    // select, no send, no event. The taint return between them is #1227's.
    if head.reloading || head.charmed {
        return CommitOutcome::default();
    }
    // A held unit under a targeting cursor becomes the cursor's click on it and the selection stays
    // (`0x524cdd`-`0x524ce9` -> `0x80bc80`), run as the setter's step returns.
    if let (Some(entity), true) = (entity, head.targeting) {
        seam.cursor_click(entity, guid);
        return CommitOutcome::default();
    }
    // The selectable test (`0x524cf8` -> `0x6e6ec0`), before the dedup: a non-selectable unit is a
    // complete no-op that keeps the current target, for every selection writer.
    if !super::relations::is_selectable(target_store, self_guid, head.pet) {
        return CommitOutcome::default();
    }
    if selection.guid == Some(guid) {
        return CommitOutcome::default(); // the setter's dedup
    }
    // Stamp last-enemy (`0x524de5` -> `[0xbd07c0]`) or last-friend (`0x524e03` -> `[0xbd07c8]`)
    // before tearing down the outgoing target (`0x524f2b`) and firing `PLAYER_TARGET_CHANGED`
    // (`0x524f54`).
    match head.memory {
        TargetMemory::Enemy => {
            if let Some(last) = seam.last_enemy.as_deref_mut() {
                last.0 = Some(guid);
            }
        }
        TargetMemory::Friend => {
            if let Some(last) = seam.last_friend.as_deref_mut() {
                last.0 = Some(guid);
            }
        }
        TargetMemory::None => {}
    }
    let had_old = selection.guid.is_some();
    // The last-target stamp, past the two early outs.
    selection.last = selection.guid;
    if let Some(old) = selection.guid {
        // The old target's teardown closes its loot first.
        seam.close_loot_on(old, sink);
    }
    selection.target = entity;
    selection.guid = Some(guid);
    // The melee test (`0x524efc` -> `0x5140e0`), read ahead of the clear (`0x524f2b`).
    let melee = seam.in_melee(engaged);
    // The clear runs for a held target alone (`0x5241d4`), ahead of the new one's send.
    if had_old {
        seam.clear_old_target(engaged, sink);
    }
    let _ = seam.net.0.send(ClientCommand::SetSelection { guid });
    // Run at once, the rest sees this selection; the attack check is the caller's `new_attackable`,
    // and an object the manager does not hold enters nothing (`0x6e498f`).
    // An unheld caller (world, plate, right click, arrivals) runs it before the feed's `PLAYER_TARGET_CHANGED` (#1289).
    let at = entity.map(|_| (guid, new_attackable && self_guid != Some(guid)));
    let swung = seam.setter_rest(SetterRest { melee }, at, engaged, sink);
    CommitOutcome {
        changed: true,
        swung,
    }
}

/// One press on either side, as every `TargetNearest*` shim shares: score the live world, pool by
/// tier, walk the history forward or back, and [`commit`].
pub(super) fn cycle(
    side: ScanSide,
    reverse: bool,
    now: f64,
    scan: &TargetScan,
    history: &mut TabHistory,
    selection: &mut Selection,
    seam: &mut crate::units::creature_anim::AttackSeam,
    engaged: bool,
    sink: &mut dyn crate::windows::action::signals::SignalSink,
) {
    history.enter(side);
    history.prune(now);
    let trace = tab_trace_on();
    if trace {
        info!(
            "tab-trace: {side:?} press (reverse={reverse}), selection {:?}, history {}",
            selection.guid.map(|g| format!("{g:#x}")),
            history.visited.len()
        );
    }
    let cands = scan.build(side);
    if cands.is_empty() {
        if trace {
            info!("tab-trace: no candidates — target unchanged");
        }
        return;
    }
    let pool = select_pool(&cands);
    if trace {
        info!(
            "tab-trace: pool {}/{} ({} tier)",
            pool.len(),
            cands.len(),
            if cands.iter().any(|c| c.on_screen) {
                "on-screen"
            } else {
                "fallback"
            }
        );
    }
    // Reverse walks the history back; an empty walk falls through to the forward pick.
    let visited = history.guids();
    let back = reverse
        .then(|| pick_back(&visited, &pool, selection.guid))
        .flatten();
    let (entity, guid, wrapped) = match back {
        Some(i) => (pool[i].entity, pool[i].guid, false),
        None => {
            let Some((i, wrapped)) = pick_forward(&pool, &visited, selection.guid) else {
                return;
            };
            (pool[i].entity, pool[i].guid, wrapped)
        }
    };
    if wrapped {
        history.visited.clear();
    }
    // The outgoing selection joins the history (`TargetPriorityContinueFromManualTarget`).
    if let Some(old) = selection.guid {
        history.push(old, now);
    }
    let target_store = scan.store_at(entity);
    let out = commit(
        selection,
        seam,
        entity,
        guid,
        target_store,
        engaged,
        scan.setter.head(scan.self_guid(), target_store),
        // `Attack`'s validation, which a mode-2 pick fails (reaction >= 4 against the attack
        // check's < 4). A duelling friendly passes the attack check's duel arm, which reads no
        // reaction, so the reference's `Attack` would re-swing at it; here it gets none.
        matches!(side, ScanSide::Enemy | ScanSide::EnemyPlayer),
        sink,
    );
    if out.changed {
        history.push(guid, now);
    }
    if trace {
        info!(
            "tab-trace: pick {guid:#x} \"{}\"{} — {}",
            scan.names.peek(guid).unwrap_or("?"),
            if wrapped { " (wrapped)" } else { "" },
            if out.changed {
                "selection changed"
            } else {
                "NO-OP (already the selection)"
            }
        );
    }
}

/// The target half of the attack validator, shared by the player's Attack and the pet bar's: what
/// it reads beyond the selection, the cycler it runs as `TargetNearestEnemy`, and whether we are
/// swinging, which that cycle's selection switch reads.
#[derive(SystemParam)]
pub(crate) struct AttackPick<'w, 's> {
    scan: TargetScan<'w, 's>,
    history: ResMut<'w, TabHistory>,
    time: Res<'w, Time>,
    engaged: Query<'w, 's, (), (With<Engaged>, With<SelfPlayer>)>,
}

impl AttackPick<'_, '_> {
    /// Whether we are attacking, as the server last echoed it.
    pub(crate) fn engaged(&self) -> bool {
        !self.engaged.is_empty()
    }

    /// Our own descriptor and guid, the actor of the player's Attack.
    pub(crate) fn player(&self) -> (Option<&ObjectStore>, Option<u64>) {
        (self.scan.self_store(), self.scan.self_guid())
    }

    /// A casting pet's or vehicle's store and mounted gate, for the validator's actor checks.
    pub(crate) fn creature(
        &self,
        guid: u64,
    ) -> (Option<&ObjectStore>, crate::spell::validator::MountedGate) {
        let store = self.scan.store_of(guid);
        let gate = store.map_or(
            crate::spell::validator::MountedGate::Creature { type_flags: 0 },
            |s| crate::spell::validator::MountedGate::creature(s, Some(&self.scan.names)),
        );
        (store, gate)
    }

    /// The store whose reaction and attack check the validator asks: the casting unit's.
    fn actor_store(&self, actor: Option<u64>) -> Option<&ObjectStore> {
        match actor {
            Some(guid) => self.scan.store_of(guid),
            None => self.scan.self_store(),
        }
    }

    /// The guid the swing, the pet's order or the cast goes at, or `None` once the refusal is
    /// raised. The candidate is the guid the caller passed, else the selection: `AttackTarget`
    /// passes none; `CastPetAction` passes its unit, the cast attempt the caster on a self-cast
    /// press. A passed unit the actor is not friendly toward becomes the selection (`0x72c183`).
    /// An empty candidate or a unit the actor is friendly toward, the caster included, runs
    /// `TargetNearestEnemy`, which commits its pick before this returns, so a call after this one
    /// reads it. The target is then the selection as it stands: a fruitless scan leaves a friendly
    /// unit selected for the final gate to refuse, and only an empty selection is
    /// `ERR_NO_ATTACK_TARGET`. `messages` is the validator's switch (`[ebp+0x18]` of `0x72bdb0`):
    /// off, a refusal shows no line.
    pub(crate) fn target(
        &mut self,
        passed: Option<u64>,
        selection: &mut Selection,
        seam: &mut crate::units::creature_anim::AttackSeam,
        check_range: bool,
        messages: bool,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) -> Option<u64> {
        self.target_as(
            None,
            true,
            passed,
            selection,
            seam,
            check_range,
            messages,
            sink,
        )
    }

    /// [`Self::target`] for the casting unit `actor` (`None`: the player). With `search` off the
    /// nearest enemy is never selected (`0x72c12c`), and the selection stands for the gate.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn target_as(
        &mut self,
        actor: Option<u64>,
        search: bool,
        passed: Option<u64>,
        selection: &mut Selection,
        seam: &mut crate::units::creature_anim::AttackSeam,
        check_range: bool,
        messages: bool,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) -> Option<u64> {
        if !passed
            .or(selection.guid)
            .is_some_and(|g| self.keeps(actor, g))
        {
            if search {
                let engaged = self.engaged();
                cycle(
                    ScanSide::Enemy,
                    false,
                    self.time.elapsed_secs_f64(),
                    &self.scan,
                    &mut self.history,
                    selection,
                    seam,
                    engaged,
                    sink,
                );
            }
        } else if let Some(guid) = passed {
            self.select(guid, selection, seam, sink);
        }
        self.gated(actor, selection, check_range, messages, sink)
    }

    /// The validator's select of the unit it was passed, held or not (`0x72c183` -> `0x524bf0`).
    fn select(
        &self,
        guid: u64,
        selection: &mut Selection,
        seam: &mut crate::units::creature_anim::AttackSeam,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) {
        let entity = self
            .scan
            .index
            .as_ref()
            .and_then(|index| index.0.get(&guid).copied());
        let store = self.scan.store_of(guid);
        let out = commit_at(
            selection,
            seam,
            entity,
            guid,
            store,
            self.engaged(),
            self.scan.setter.head(self.scan.self_guid(), store),
            self.takes(guid),
            sink,
        );
        // The setter's no-object arm sounds a new selection (`0x524eef`).
        if out.changed && entity.is_none() {
            sink.sound("igCharacterSelect");
        }
    }

    /// The pick's tail, which an explicit target runs alone: the selection as it stands through
    /// the second resolve and the final gate.
    pub(crate) fn gated(
        &mut self,
        actor: Option<u64>,
        selection: &Selection,
        check_range: bool,
        messages: bool,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) -> Option<u64> {
        let mut refuse = |key| {
            if messages {
                sink.line(benilla_ui::frames::action::errors::UiError::key(key));
            }
        };
        let Some(guid) = selection.guid else {
            debug!("attack: nothing to attack (ERR_NO_ATTACK_TARGET)");
            refuse("ERR_NO_ATTACK_TARGET");
            return None;
        };
        // The second resolve: a miss refuses with no message.
        let Some(store) = self.scan.store_of(guid) else {
            debug!("attack: {guid:#x} does not resolve, refused silently");
            return None;
        };
        // The mounted range leg, ahead of the final gate.
        if check_range && self.scan.mounted_out_of_reach(guid, store) {
            debug!("attack: mounted, {guid:#x} is past melee reach (ERR_OUT_OF_RANGE)");
            refuse("ERR_OUT_OF_RANGE");
            return None;
        }
        // The final gate's target legs; its actor legs repeat phase A's dead and mounted refusals,
        // which the caller ran.
        if !attack_target_valid(
            Some(store),
            self.scan.factions.as_deref(),
            &self.scan.reputations,
            super::party_of(self.scan.group.as_deref()),
            self.actor_store(actor),
        ) {
            debug!("attack: {guid:#x} fails the final gate (ERR_INVALID_ATTACK_TARGET)");
            refuse("ERR_INVALID_ATTACK_TARGET");
            return None;
        }
        Some(guid)
    }

    /// Whether a unit passed to the pet's Attack is held (`0x72c1b7`) and passes the final gate (`0x72c275`).
    pub(crate) fn takes(&self, guid: u64) -> bool {
        self.scan.store_of(guid).is_some_and(|store| {
            attack_target_valid(
                Some(store),
                self.scan.factions.as_deref(),
                &self.scan.reputations,
                super::party_of(self.scan.group.as_deref()),
                self.scan.self_store(),
            )
        })
    }

    /// The reference's keep test: the actor's reaction to the held unit alone, not the final gate's
    /// attack check, so a neutral mob is kept. A guid that does not resolve is kept as well, for
    /// the second resolve to refuse. Actor → target is [`reaction_from_player`] (the at-war bit),
    /// never `ring_reaction`. The reference's actor is the caller, a pet on the pet arm, which
    /// vmangos gives its owner's faction (`Pet.cpp:248`). The reaction to oneself is 4 before any
    /// faction rung, so a passed caster is never kept, FFA flag or not.
    fn keeps(&self, actor: Option<u64>, guid: u64) -> bool {
        if actor.or_else(|| self.scan.self_guid()) == Some(guid) {
            return false;
        }
        self.scan.store_of(guid).is_none_or(|store| {
            reaction_from_player(
                self.scan.factions.as_deref(),
                &self.scan.reputations,
                super::party_of(self.scan.group.as_deref()),
                Some(store),
                self.actor_store(actor),
            ) < 4
        })
    }
}

/// The final gate's target legs: alive, where a zero-health target passes iff `UNIT_DYNAMIC_FLAGS`
/// bit 5 is set, and the full attack check. A target with no descriptor fails [`can_attack`]; the
/// reference always holds a live unit here.
pub(super) fn attack_target_valid(
    store: Option<&ObjectStore>,
    factions: Option<&Factions>,
    reputations: &Reputations,
    party: &dyn super::GroupMembers,
    self_store: Option<&ObjectStore>,
) -> bool {
    let alive = store.is_none_or(|s| {
        s.0.unit_health().is_none_or(|h| h > 0) || s.0.unit_dynamic_flags() & (1 << 5) != 0
    });
    alive && can_attack(store, factions, reputations, party, self_store)
}

/// The melee probe's press with nothing selected: the player's Attack, which acquires.
#[derive(Message)]
pub(crate) struct AttackNearestRequest;

/// `TargetLastEnemy`'s memory (`[0xbd07c0]`), stamped inside `0x524bf0` (`0x524de5`); only the
/// target break (`0x5243b0`) and the world leave (`0x528e6e`) forget it: an unresolved guid is a
/// bare `ret` in the select helper, not a deselect.
#[derive(Resource, Default)]
pub(crate) struct LastEnemy(pub(crate) Option<u64>);

/// `TargetLastFriend`'s memory (`[0xbd07c8]`), stamped beside [`LastEnemy`] (`0x524e03`); only the
/// target break (`0x5243cc`) and the world leave (`0x528e62`) forget it.
#[derive(Resource, Default)]
pub(crate) struct LastFriend(pub(crate) Option<u64>);

/// The directional-target latch (`[0xbd07d8]`): written by `TargetDirectionEnemy` /
/// `TargetDirectionFriend` (`0x525514`), blocking further directional picks (`0x5252f2`) until
/// `TargetDirectionFinished` (`0x515560`), `break_target` (`0x52442b`) or world leave (`0x528e86`)
/// zeroes it.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DirectionalTarget(pub(crate) Option<u64>);

/// `PLAYER_FLAGS` bit 19, a commentator (`0x6de9b1`).
const PLAYER_FLAGS_COMMENTATOR: u32 = 1 << 19;
/// `PLAYER_FLAGS` bit 22, an uber commentator (`0x6de9b9`).
const PLAYER_FLAGS_COMMENTATOR_UBER: u32 = 1 << 22;

/// How far off the centre of the world's pulled-in rect `world` is, 0 at the centre and about 1 at
/// a corner, `None` outside it: measured in the camera's viewport, the rect's part of its target.
fn off_centre(camera: &Camera, pose: &Transform, world: Vec3) -> Option<f32> {
    let view = camera.logical_viewport_rect()?;
    let vp = view.size();
    let at = camera.world_to_viewport(&GlobalTransform::from(*pose), world);
    let screen = at.ok()? - view.min;
    let x0 = vp.x * FRUSTUM_PULL_SIDES;
    let x1 = vp.x * (1.0 - FRUSTUM_PULL_SIDES);
    let y0 = vp.y * FRUSTUM_PULL_TOP;
    let y1 = vp.y * (1.0 - FRUSTUM_PULL_BOT);
    if screen.x < x0 || screen.x > x1 || screen.y < y0 || screen.y > y1 {
        return None;
    }
    Some(screen.distance(vp * 0.5) / (vp.length() * 0.5))
}

/// Project `world` to 12340's screen coordinates (`0x4f6d20`): `[0, 1]` across the window, y-up,
/// each axis then scaled as the client's NDC-to-DDC step does (`0x47bff0`, scales set at
/// `0x47bf90`: x by `aspect / sqrt(aspect² + 1)`, y by `1 / sqrt(aspect² + 1)`), with
/// camera-forward depth. A point behind the near plane (`0x4f6da6`-`0x4f6dc2`) or outside the
/// world frame's rect (`0x4f6e4a` on) has none, and the rest are from the frame's bottom left
/// corner (`0x4f6e5a`, `0x4f6e6c`). In headless worlds whose camera has no viewport, a direct
/// pinhole projection off the camera's basis at aspect 1.
fn project_direction_screen(
    camera: &Camera,
    cam_pose: &Transform,
    view: &WorldViewRect,
    world: Vec3,
) -> Option<Vec3> {
    let delta = world - cam_pose.translation;
    let depth = delta.dot(cam_pose.forward().as_vec3());
    if depth <= 0.1 {
        return None;
    }
    let cam_tf = GlobalTransform::from(*cam_pose);
    let rect = view.on(camera);
    let (x, y) = match rect {
        Some(rect) => {
            let p = crate::ui_host::pass::project_overlay(camera, &cam_tf, world, &rect)?;
            let (window, corner) = (rect.window(), rect.corner());
            let from_corner = Vec2::new(p.x - corner.x, window.y - p.y - corner.y) / window;
            (from_corner.x, from_corner.y)
        }
        None => {
            let x = delta.dot(cam_pose.right().as_vec3()) / depth;
            let y = delta.dot(cam_pose.up().as_vec3()) / depth;
            let (x, y) = (0.5 + 0.5 * x, 0.5 + 0.5 * y);
            if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
                return None;
            }
            (x, y)
        }
    };
    let aspect = rect.map_or(1.0, |r| r.window().x / r.window().y);
    let height_scale = 1.0 / (aspect * aspect + 1.0).sqrt();
    Some(Vec3::new(
        x * aspect * height_scale,
        y * height_scale,
        depth,
    ))
}

/// `TargetDirectionEnemy` / `TargetDirectionFriend` (`0x5252d0`, callback `0x518f40`): cone search
/// from the selected unit (or the possessed/active unit if off-screen or unselected), latching the
/// winner into [`DirectionalTarget`] until cleared.
#[allow(clippy::too_many_arguments)]
pub(super) fn target_direction(
    facing: f32,
    cone: f32,
    enemy: bool,
    possessed: Option<Entity>,
    scan: &TargetScan,
    directional: Option<&mut DirectionalTarget>,
    selection: &mut Selection,
    seam: &mut crate::units::creature_anim::AttackSeam,
    engaged: bool,
    sink: &mut dyn crate::windows::action::signals::SignalSink,
) {
    // Latch (`0x5252f2`-`0x5252fd`): hold one pick until `TargetDirectionFinished` or a break.
    if directional.as_deref().is_some_and(|d| d.0.is_some()) {
        return;
    }
    let Ok((self_entity, self_tf, self_store, self_guid)) = scan.self_q.single() else {
        return;
    };
    let self_guid_val = self_guid.map(|g| g.0);
    // Actor (`0x52532c` -> `0x6dd060`): the possessed unit, else the active player.
    let actor = possessed
        .and_then(|e| {
            scan.units
                .get(e)
                .ok()
                .map(|(e, _, g, tf, s)| (e, g.0, *tf, s))
        })
        .unwrap_or((
            self_entity,
            self_guid_val.unwrap_or(0),
            *self_tf,
            self_store,
        ));
    let Ok((camera, cam_pose)) = scan.camera.single() else {
        return;
    };
    // Origin (`0x525348`-`0x5253df`): the selected unit when held and on-screen, else the actor.
    let lookup_unit = |entity: Entity| -> Option<(Entity, u64, Transform, Option<&ObjectStore>)> {
        if entity == self_entity {
            Some((
                self_entity,
                self_guid_val.unwrap_or(0),
                *self_tf,
                self_store,
            ))
        } else {
            scan.units
                .get(entity)
                .ok()
                .filter(|(_, net, ..)| matches!(net.kind, EntityKind::Unit | EntityKind::Player))
                .map(|(e, _, g, tf, s)| (e, g.0, *tf, s))
        }
    };
    let mut origin = selection.target.and_then(lookup_unit).unwrap_or(actor);
    let origin_screen =
        match project_direction_screen(camera, cam_pose, &scan.view, origin.2.translation) {
            Some(screen) => screen,
            None => {
                origin = actor;
                project_direction_screen(camera, cam_pose, &scan.view, actor.2.translation)
                    .unwrap_or(Vec3::ZERO)
            }
        };
    // Camera facing rotated by `TAU - facing` around WoW Z (`0x5253df`-`0x52542a`).
    let cam_fwd_wow = benilla_assets::coords::bevy_to_wow(cam_pose.forward().as_vec3());
    let (sin_f, cos_f) = facing.sin_cos();
    let world_facing = Vec2::new(
        cam_fwd_wow[0] * cos_f + cam_fwd_wow[1] * sin_f,
        -cam_fwd_wow[0] * sin_f + cam_fwd_wow[1] * cos_f,
    );
    let screen_dir = Vec2::new(sin_f, cos_f);
    let origin_wow_v = benilla_assets::coords::bevy_to_wow(origin.2.translation);
    let origin_wow = Vec2::new(origin_wow_v[0], origin_wow_v[1]);
    // Cone minimum `PI / 8` (`0xa02d7c`), half-angle cosine (`0x52547e`-`0x5254df`).
    const MIN_CONE: f32 = std::f32::consts::FRAC_PI_8;
    let cos_half_angle = (cone.max(MIN_CONE) * 0.5).cos();
    let side = if enemy {
        ScanSide::Enemy
    } else {
        ScanSide::Friend
    };
    const MAX_RANGE_SQ: f32 = TAB_RANGE * TAB_RANGE; // 1681.0 (`0x9fe7f8`)

    let mut best: Option<(Entity, u64)> = None;
    let mut best_in_cone = false;
    let mut best_distance = f32::MAX;

    let mut consider = |entity: Entity, guid: u64, tf: &Transform, store: Option<&ObjectStore>| {
        if entity == actor.0 || entity == origin.0 {
            return;
        }
        if !scan.is_valid(side, guid, store, actor.3) {
            return;
        }
        if (tf.translation - actor.2.translation).length_squared() > MAX_RANGE_SQ {
            return;
        }
        if guid::is_creature_or_pet(guid) {
            if let (Some(types), Some(ty)) = (
                scan.creature_types.as_deref(),
                crate::windows::unit::record_entry(guid, store)
                    .and_then(|e| scan.names.creature_type(e)),
            ) {
                if types.0.no_tab_target(ty) {
                    return;
                }
            }
        }
        // A body the last scene cull left out: `0x519019` asks `0x77f0b0` for the byte the cull
        // sets at `0x7930ee` and clears on a kept one at `0x79314a`.
        if !scan.scene.kept(entity) {
            return;
        }
        // An uber commentator, or a commentator in an arena (`0x519039`, `0x6de980`): player flags
        // bit 19 with bit 22 or a map of `InstanceType` 4.
        if guid::is_player(guid) {
            let flags = store.map_or(0, |s| s.0.player_flags());
            if flags & PLAYER_FLAGS_COMMENTATOR != 0
                && (flags & PLAYER_FLAGS_COMMENTATOR_UBER != 0 || scan.arena.in_arena())
            {
                return;
            }
        }
        let Some(cand_screen) =
            project_direction_screen(camera, cam_pose, &scan.view, tf.translation)
        else {
            return;
        };
        let cand_wow_v = benilla_assets::coords::bevy_to_wow(tf.translation);
        let cand_wow = Vec2::new(cand_wow_v[0], cand_wow_v[1]);
        let world_dir = (cand_wow - origin_wow).normalize_or_zero();
        let dot = world_facing.dot(world_dir);
        let s_dir = (cand_screen.truncate() - origin_screen.truncate()).normalize_or_zero();
        if screen_dir.dot(s_dir) < 0.0 {
            return;
        }
        let in_cone = dot >= cos_half_angle;
        if in_cone {
            if !best_in_cone {
                best_distance = f32::MAX;
            }
        } else if best_in_cone {
            return;
        }
        let mut distance = (cand_screen - origin_screen).length_squared();
        if !in_cone {
            let miss = 1.0 - dot;
            distance *= miss * miss;
        }
        if distance <= best_distance {
            best_distance = distance;
            best = Some((entity, guid));
            best_in_cone = in_cone;
        }
    };

    for (entity, net, guid_c, tf, store) in &scan.units {
        if matches!(net.kind, EntityKind::Unit | EntityKind::Player) {
            consider(entity, guid_c.0, tf, store);
        }
    }
    if actor.0 != self_entity {
        if let Some(me_guid) = self_guid_val {
            consider(self_entity, me_guid, self_tf, self_store);
        }
    }

    if let Some((entity, guid)) = best {
        let store = scan.store_at(entity);
        let attackable = attack_target_valid(
            store,
            scan.factions.as_deref(),
            &scan.reputations,
            super::party_of(scan.group.as_deref()),
            self_store,
        );
        commit(
            selection,
            seam,
            entity,
            guid,
            store,
            engaged,
            scan.setter.head(self_guid_val, store),
            attackable,
            sink,
        );
        if let Some(dir) = directional {
            dir.0 = Some(guid);
        }
    }
}

/// The ATTACKERSTATEUPDATE self-defence select (`0x755020`), a step of the round's handler: with no
/// target guid held (`0xbd07b0`) the held attacker is selected through the setter (`0x524bf0`), no
/// counter-attack, the whole setter inside the step: write and send, the tail and
/// `PLAYER_TARGET_CHANGED` (`0x524f38`-`0x524f54`), then its rest (`0x524f59`-`0x524f98`).
pub(crate) fn select_round_attacker(world: &mut World, attacker: u64) {
    use crate::ui_host::script::live::UiEvents;
    let earlier = world.get_resource_or_init::<UiEvents>().set_aside();
    setter_step(world, |world| {
        crate::ui_host::script_calls::step_ran(
            world.run_system_cached_with(select_round_attacker_step, attacker),
        )
    });
    // `PLAYER_TARGET_CHANGED` fired in the tail; the commit's and the rest's queued raises fire here, after its listeners.
    crate::ui_host::script::live::fire_handler_events(world);
    world.resource_mut::<UiEvents>().put_back(earlier);
}

/// The select's commit; `true` when the selection moved.
fn select_round_attacker_step(
    In(guid): In<u64>,
    index: Res<benilla_session::net::GuidIndex>,
    self_guid: Res<benilla_session::net::SelfGuid>,
    stores: Query<&ObjectStore>,
    mut selection: ResMut<Selection>,
    mut seam: crate::units::creature_anim::AttackSeam,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    engaged: Query<(), (With<Engaged>, With<SelfPlayer>)>,
    setter: SetterInputs,
    (factions, reputations, group): (
        Option<Res<Factions>>,
        Res<Reputations>,
        Option<Res<crate::windows::party::GroupState>>,
    ),
) -> bool {
    if selection.guid.is_some() {
        return false;
    }
    let Some(&attacker) = index.0.get(&guid) else {
        return false;
    };
    debug!("auto-target: attacker {guid:#x} (victim = me, no target)");
    // The selection was empty, so no stop; in melee the swing moves to the attacker (`0x524f98`),
    // behind `StartAttack`'s gate as every re-swing.
    let me = self_guid
        .0
        .and_then(|g| index.0.get(&g))
        .and_then(|&e| stores.get(e).ok());
    let target_store = stores.get(attacker).ok();
    let attackable = attack_target_valid(
        target_store,
        factions.as_deref(),
        &reputations,
        super::party_of(group.as_deref()),
        me,
    );
    commit(
        &mut selection,
        &mut seam,
        attacker,
        guid,
        target_store,
        !engaged.is_empty(),
        setter.head(self_guid.0, target_store),
        attackable,
        &mut *ui,
    )
    .changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_session::net::NetCommands;

    /// The direction scan's projection is from the world frame's corner, in the window's scale, and
    /// refused off its rect (`0x4f6d20`).
    #[test]
    fn the_direction_scan_projects_into_the_world_rect() {
        use benilla_world::camera_step::{pick_camera, WorldRect};
        let info = bevy::camera::RenderTargetInfo {
            physical_size: UVec2::new(1600, 900),
            scale_factor: 1.0,
        };
        let seen = |part: Rect, at: Vec3| {
            let rect = WorldRect::new(&info, part);
            let camera = pick_camera(&Camera::default(), &Projection::default(), &rect);
            let view = WorldViewRect(Some(rect));
            project_direction_screen(&camera, &Transform::IDENTITY, &view, at)
        };
        let (ahead, beside) = (Vec3::new(0.0, 0.0, -10.0), Vec3::new(4.0, 0.0, -10.0));
        let whole = Rect::new(0.0, 0.0, 1.0, 1.0);
        let all = seen(whole, ahead).expect("in the window");
        for part in [
            Rect::new(0.0, 0.0, 0.5, 0.5),
            Rect::new(0.25, 0.5, 0.75, 1.0),
        ] {
            let half = seen(part, ahead).expect("in the rect");
            assert!((half.truncate() * 2.0).distance(all.truncate()) < 1e-5);
            assert_eq!(half.z, all.z);
        }
        assert!(seen(whole, beside).is_some());
        assert_eq!(seen(Rect::new(0.0, 0.0, 0.1, 1.0), beside), None);
    }

    /// TAB's pulled-in screen is the world's rect, wherever it lies in the camera's target.
    #[test]
    fn the_tab_scan_measures_from_the_worlds_rect() {
        let info = bevy::camera::RenderTargetInfo {
            physical_size: UVec2::new(1600, 900),
            scale_factor: 1.0,
        };
        let seen = |at: Option<(UVec2, UVec2)>, world: Vec3| {
            let mut camera = Camera {
                viewport: at.map(|(position, size)| bevy::camera::Viewport {
                    physical_position: position,
                    physical_size: size,
                    ..default()
                }),
                ..default()
            };
            benilla_world::camera_step::set_camera(
                &mut camera,
                &mut Projection::default(),
                &GlobalTransform::IDENTITY,
                &mut bevy::camera::primitives::Frustum::default(),
                Some(info.clone()),
            );
            off_centre(&camera, &Transform::IDENTITY, world)
        };
        let half = UVec2::new(800, 450);
        for (world, on) in [
            (Vec3::new(0.0, 0.0, -10.0), true),
            (Vec3::new(3.0, 1.0, -10.0), true),
            (Vec3::new(7.0, 0.0, -10.0), false),
        ] {
            let whole = seen(None, world);
            assert_eq!(whole.is_some(), on, "{world}");
            for corner in [UVec2::ZERO, half] {
                let part = seen(Some((corner, half)), world);
                let same = match (whole, part) {
                    (Some(a), Some(b)) => (a - b).abs() < 1e-5,
                    (a, b) => a.is_none() && b.is_none(),
                };
                assert!(same, "{world} at {corner}: {part:?}, not {whole:?}");
            }
        }
    }

    /// One `commit` through a one-shot system, returning its outcome.
    fn go(
        world: &mut World,
        guid: u64,
        engaged: bool,
        self_guid: Option<u64>,
        attackable: bool,
    ) -> CommitOutcome {
        go_with(world, guid, None, engaged, self_guid, attackable)
    }

    /// `go` with the new target's descriptor; `None` is an unresolved object, which skips the
    /// selectable test.
    fn go_with(
        world: &mut World,
        guid: u64,
        store: Option<ObjectStore>,
        engaged: bool,
        self_guid: Option<u64>,
        attackable: bool,
    ) -> CommitOutcome {
        go_head(
            world,
            guid,
            store,
            engaged,
            SetterHead::of(self_guid),
            attackable,
        )
    }

    /// `go_with` under a whole setter head.
    fn go_head(
        world: &mut World,
        guid: u64,
        store: Option<ObjectStore>,
        engaged: bool,
        head: SetterHead,
        attackable: bool,
    ) -> CommitOutcome {
        use bevy::ecs::system::RunSystemOnce;
        world
            .run_system_once(
                move |mut selection: ResMut<Selection>,
                      mut seam: crate::units::creature_anim::AttackSeam| {
                    commit(
                        &mut selection,
                        &mut seam,
                        Entity::PLACEHOLDER,
                        guid,
                        store.as_ref(),
                        engaged,
                        head,
                        attackable,
                        &mut Vec::new(),
                    )
                },
            )
            .expect("commit runs as a one-shot system")
    }

    /// A world with just what the seams need.
    fn commit_world() -> (World, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut world = World::new();
        world.insert_resource(NetCommands(tx));
        world.init_resource::<crate::spell::QueuedMeleeSpell>();
        world.init_resource::<crate::spell::AutoRepeatActive>();
        world.init_resource::<Messages<crate::units::creature_anim::SheathRequest>>();
        world.init_resource::<Messages<crate::player::StandStateRequest>>();
        world.init_resource::<Selection>();
        world.init_resource::<crate::windows::loot::LootState>();
        world.init_resource::<crate::windows::loot::LootLatch>();
        world.init_resource::<crate::units::creature_anim::SwingFlags>();
        world.spawn(SelfPlayer);
        (world, rx)
    }

    /// The commit's packets, named.
    fn wire(rx: &crossbeam_channel::Receiver<ClientCommand>) -> Vec<&'static str> {
        rx.try_iter()
            .map(|c| match c {
                ClientCommand::SetSelection { .. } => "select",
                ClientCommand::AttackStop => "stop",
                ClientCommand::AttackSwing { .. } => "swing",
                ClientCommand::PetStopAttack { .. } => "pet stop",
                _ => "other",
            })
            .collect()
    }

    /// The bar's pet attacking, `possessed` or only ours, and the body we move.
    fn pet_attacks(world: &mut World, possessed: bool) {
        const ME: u64 = 1;
        const CHARMEDBY: u16 = benilla_protocol::field::FIELD_UNIT_CHARMEDBY;
        let mut pairs = vec![(CHARMEDBY, ME as u32), (CHARMEDBY + 1, 0)];
        if possessed {
            pairs.push((
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                super::super::relations::UNIT_FLAG_POSSESSED,
            ));
        }
        world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        world.insert_resource(crate::windows::pet::PetBar {
            spells: benilla_protocol::messages::PetSpells {
                pet_guid: 0xF14,
                ..Default::default()
            },
            attacking: true,
            ..Default::default()
        });
        world.spawn((
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&pairs)),
            benilla_session::net::ActiveMover,
        ));
    }

    /// The old target's clear (`0x5241b0`): the attack stop (`0x5242b4`), the possessed unit's
    /// (`0x5242c4`), then the selection's send; a first select clears nothing, and a target changed
    /// and changed back is cleared both times.
    #[test]
    fn the_old_targets_clear_calls_a_possessed_unit_off_ahead_of_the_send() {
        let (mut world, rx) = commit_world();
        pet_attacks(&mut world, true);
        go(&mut world, 0xA, false, Some(1), true);
        assert_eq!(wire(&rx), ["select"]);
        go(&mut world, 0xB, true, Some(1), true);
        assert_eq!(wire(&rx), ["stop", "pet stop", "select", "swing"]);
        world
            .resource_mut::<crate::windows::pet::PetBar>()
            .attacking = true;
        go(&mut world, 0xA, true, Some(1), true);
        assert_eq!(
            wire(&rx),
            ["stop", "pet stop", "select", "swing"],
            "changed back"
        );
        // The latch is down: a second clear calls nothing off (`0x5d4650`).
        go(&mut world, 0xB, true, Some(1), true);
        assert_eq!(wire(&rx), ["stop", "select", "swing"]);
    }

    /// A hunter's pet in combat keeps fighting when the player changes the target: the clear stops
    /// a possessed unit alone (`0x5242c2`).
    #[test]
    fn a_target_change_leaves_an_ordinary_pet_fighting() {
        let (mut world, rx) = commit_world();
        pet_attacks(&mut world, false);
        go(&mut world, 0xA, false, Some(1), true);
        go(&mut world, 0xB, false, Some(1), true);
        assert_eq!(wire(&rx), ["select", "select"]);
        assert!(world.resource::<crate::windows::pet::PetBar>().attacking);
    }

    /// The auto-ranged mode's bit (`0x6e4b3f`) is half the setter's melee test (`0x5140e0`): with
    /// it and no attack start, a first select enters combat on the new unit; without it, nothing.
    #[test]
    fn the_auto_mode_bit_alone_enters_combat_at_a_select() {
        let (mut world, rx) = commit_world();
        assert!(!go(&mut world, 0xA, false, Some(1), true).swung);
        assert_eq!(wire(&rx), ["select"]);
        *world.resource_mut::<Selection>() = Selection::default();
        world.insert_resource(crate::spell::auto_combat::CombatModeFlags(
            crate::spell::auto_combat::MODE_AUTO,
        ));
        assert!(go(&mut world, 0xB, false, Some(1), true).swung);
        assert_eq!(wire(&rx), ["select", "swing"]);
        assert!(
            world
                .resource::<crate::units::creature_anim::SwingFlags>()
                .sent
        );
    }

    /// The swing send's gate (`0x6e27b5`-`0x6e27d2`): attacking with no stop since the last
    /// `SMSG_ATTACKSTOP`, a first select skips the duplicate swing; after a stop it goes.
    #[test]
    fn the_swing_resends_only_after_a_stop() {
        let (mut world, rx) = commit_world();
        assert!(go(&mut world, 0xA, true, Some(1), true).swung);
        assert_eq!(wire(&rx), ["select"], "attacking, no stop: no second swing");
        *world.resource_mut::<Selection>() = Selection::default();
        world
            .resource_mut::<crate::units::creature_anim::SwingFlags>()
            .stop = true;
        assert!(go(&mut world, 0xB, true, Some(1), true).swung);
        assert_eq!(
            wire(&rx),
            ["select", "swing"],
            "a stop in flight: the swing goes"
        );
    }

    /// The melee enter's unattackable stop (`0x6e26a8`-`0x6e26c2`): in melee, a first select onto a
    /// vendor or ourselves tears the attack down; out of melee it does nothing.
    #[test]
    fn an_unattackable_first_select_in_melee_stops() {
        let (mut world, rx) = commit_world();
        assert!(!go(&mut world, 0xD, true, Some(1), false).swung);
        assert_eq!(wire(&rx), ["select", "stop"]);
        assert!(
            world
                .resource::<crate::units::creature_anim::SwingFlags>()
                .stop
        );
        *world.resource_mut::<Selection>() = Selection::default();
        assert!(!go(&mut world, 0x1, true, Some(1), true).swung);
        assert_eq!(wire(&rx), ["select", "stop"], "ourselves");
        *world.resource_mut::<Selection>() = Selection::default();
        *world.resource_mut::<crate::units::creature_anim::SwingFlags>() = Default::default();
        assert!(!go(&mut world, 0xE, false, Some(1), false).swung);
        assert_eq!(wire(&rx), ["select"], "not in melee");
    }

    /// The teardown's stop gate (`0x6e167c`-`0x6e168c`): a swing sent but not yet answered by the
    /// server's attack start counts, so a switch then stops and re-swings.
    #[test]
    fn a_swing_sent_before_its_attack_start_is_stopped() {
        let (mut world, rx) = commit_world();
        assert!(go(&mut world, 0xA, false, Some(1), true).changed);
        world
            .resource_mut::<crate::units::creature_anim::SwingFlags>()
            .sent = true;
        let _ = wire(&rx);
        assert!(go(&mut world, 0xB, false, Some(1), true).swung);
        assert_eq!(wire(&rx), ["stop", "select", "swing"]);
    }

    /// The teardown of the outgoing target closes a loot window on it, its release ahead of the new
    /// selection; a window on anything else stays open. The clear runs the same teardown.
    #[test]
    fn a_selection_change_closes_the_loot_on_the_outgoing_target() {
        use bevy::ecs::system::RunSystemOnce;
        const CORPSE: u64 = 0xF130_0000_0000_0042;
        const NEXT: u64 = 0xF130_0000_0000_0043;
        const CHEST: u64 = 0xF110_0000_0000_1234;
        let (mut world, rx) = commit_world();
        let wire = |rx: &crossbeam_channel::Receiver<ClientCommand>| {
            rx.try_iter()
                .map(|c| match c {
                    ClientCommand::LootRelease { guid } => format!("release {guid:#x}"),
                    ClientCommand::SetSelection { guid } => format!("select {guid:#x}"),
                    _ => "other".to_owned(),
                })
                .collect::<Vec<_>>()
        };
        let open = |world: &mut World, guid: u64| {
            world
                .resource_mut::<crate::windows::loot::LootState>()
                .open_for_test(guid, 1, 0, Vec::new());
            world.resource_mut::<crate::windows::loot::LootLatch>().0 = Some(guid);
        };
        let source = |world: &World| world.resource::<crate::windows::loot::LootState>().source();

        // Tab from the looted corpse to the next mob: release, then select.
        assert!(go(&mut world, CORPSE, false, Some(1), false).changed);
        open(&mut world, CORPSE);
        let _ = wire(&rx);
        assert!(go(&mut world, NEXT, false, Some(1), true).changed);
        assert_eq!(
            wire(&rx),
            ["release 0xf130000000000042", "select 0xf130000000000043"]
        );
        assert_eq!(source(&world), None);
        assert_eq!(world.resource::<crate::windows::loot::LootLatch>().0, None);

        // A chest's window is not the selection's: a change leaves it open.
        open(&mut world, CHEST);
        assert!(go(&mut world, CORPSE, false, Some(1), false).changed);
        assert_eq!(wire(&rx), ["select 0xf130000000000042"]);
        assert_eq!(source(&world), Some(CHEST));

        // Clearing the target tears it down the same way.
        open(&mut world, CORPSE);
        world
            .run_system_once(
                |mut selection: ResMut<Selection>,
                 mut seam: crate::units::creature_anim::AttackSeam| {
                    super::super::click::clear(
                        &mut selection,
                        &mut seam,
                        false,
                        &mut Vec::<&'static str>::new(),
                    );
                },
            )
            .expect("clear runs as a one-shot system");
        assert_eq!(wire(&rx), ["release 0xf130000000000042", "select 0x0"]);
        assert_eq!(source(&world), None);
    }

    /// An engaged switch is stop, select, re-swing; the stop un-queues an on-next-swing strike and
    /// the re-swing cancels auto-repeat.
    #[test]
    fn commit_follows_the_stop_select_reswing_law() {
        let (mut world, rx) = commit_world();

        let drain = |rx: &crossbeam_channel::Receiver<ClientCommand>| {
            rx.try_iter()
                .map(|c| match c {
                    ClientCommand::SetSelection { .. } => "select",
                    ClientCommand::AttackStop => "stop",
                    ClientCommand::AttackSwing { .. } => "swing",
                    ClientCommand::CancelCast { .. } => "cancel-cast",
                    ClientCommand::CancelAutoRepeat => "cancel-repeat",
                    _ => "other",
                })
                .collect::<Vec<_>>()
        };

        // Not engaged: first select and a switch are selection-only; a same-guid re-commit dedups.
        assert!(go(&mut world, 0xA, false, Some(1), true).changed);
        assert!(go(&mut world, 0xB, false, Some(1), true).changed);
        assert!(!go(&mut world, 0xB, false, Some(1), true).changed);
        assert_eq!(drain(&rx), ["select", "select"]);

        // Engaged switch onto an attackable unit: stop, select, swing.
        let out = go(&mut world, 0xC, true, Some(1), true);
        assert!(out.changed && out.swung);
        assert_eq!(drain(&rx), ["stop", "select", "swing"]);

        // Engaged switch onto myself (`TargetUnit("player")` mid-combat): the clear's stop, then the
        // enter's unattackable stop, the attack-sent guid still set until `SMSG_ATTACKSTOP`.
        let out = go(&mut world, 0x1, true, Some(1), true);
        assert!(out.changed && !out.swung);
        assert_eq!(drain(&rx), ["stop", "select", "stop"]);

        // Engaged switch onto an unattackable unit (vendor/corpse): the same two stops.
        let out = go(&mut world, 0xD, true, Some(1), false);
        assert!(out.changed && !out.swung);
        assert_eq!(drain(&rx), ["stop", "select", "stop"]);

        // Engaged first select, no old target: no stop, the swing moves to it (`0x524f98`), sent as
        // the stops' flag stands until `SMSG_ATTACKSTOP` (`0x6e27b5`).
        *world.resource_mut::<Selection>() = Selection::default();
        let out = go(&mut world, 0xE, true, Some(1), true);
        assert!(out.changed && out.swung);
        assert_eq!(drain(&rx), ["select", "swing"]);

        // A queued strike and auto-repeat: the stop un-queues one, the re-swing ends the other.
        world
            .resource_mut::<crate::spell::QueuedMeleeSpell>()
            .arm(78, 1);
        world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(75);
        let out = go(&mut world, 0xF, true, Some(1), true);
        assert!(out.changed && out.swung);
        assert_eq!(
            drain(&rx),
            ["stop", "cancel-cast", "select", "swing", "cancel-repeat"]
        );
        assert_eq!(
            world.resource::<crate::spell::QueuedMeleeSpell>().current(),
            None,
            "the switch un-queued Heroic Strike"
        );
        assert_eq!(
            world.resource::<crate::spell::AutoRepeatActive>().0,
            None,
            "and the re-swing killed Auto Shot"
        );
    }

    /// `stopAutoAttackOnTargetChange` on (`0x524f59`): an engaged switch stops and selects but
    /// swings at nothing, and a running Auto Shot is cancelled (`0x807560`).
    #[test]
    fn stop_on_target_change_ends_the_attack_instead_of_moving_it() {
        let (mut world, rx) = commit_world();
        world.insert_resource(crate::target::StopAttackOnTargetChange(true));
        let drain = |rx: &crossbeam_channel::Receiver<ClientCommand>| {
            rx.try_iter()
                .map(|c| match c {
                    ClientCommand::SetSelection { .. } => "select",
                    ClientCommand::AttackStop => "stop",
                    ClientCommand::AttackSwing { .. } => "swing",
                    ClientCommand::CancelAutoRepeat => "cancel-repeat",
                    _ => "other",
                })
                .collect::<Vec<_>>()
        };
        assert!(go(&mut world, 0xA, false, Some(1), true).changed);
        let _ = drain(&rx);
        let out = go(&mut world, 0xB, true, Some(1), true);
        assert!(out.changed && !out.swung);
        assert_eq!(drain(&rx), ["stop", "select"]);
        world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(75);
        let out = go(&mut world, 0xC, false, Some(1), true);
        assert!(out.changed && !out.swung);
        assert_eq!(drain(&rx), ["select", "cancel-repeat"]);
        assert_eq!(world.resource::<crate::spell::AutoRepeatActive>().0, None);
    }

    /// The selectable test refuses the whole commit before the dedup: nothing is sent and the held
    /// target survives. vmangos flags the pre-event Baron Rivendare this way
    /// (`instance_stratholme.cpp:224`).
    /// The setter's three returns ahead of the selectable test (`0x524bf0`): the reload byte
    /// (`0x524c62`), being charmed (`0x524cbb`) and, for a held unit, a targeting cursor up, which takes
    /// the unit as its click (`0x524ce9`); each sends nothing and keeps the target.
    #[test]
    fn the_reload_being_charmed_and_a_cursor_return_before_the_write() {
        let (mut world, rx) = commit_world();
        world.init_resource::<SetterRestHold>();
        let sent = |rx: &crossbeam_channel::Receiver<ClientCommand>| rx.try_iter().count();
        assert!(go_with(&mut world, 0xA, None, false, Some(1), true).changed);
        assert_eq!(sent(&rx), 1);
        for (what, head) in [
            (
                "reloading",
                SetterHead {
                    reloading: true,
                    ..SetterHead::of(Some(1))
                },
            ),
            (
                "charmed",
                SetterHead {
                    charmed: true,
                    ..SetterHead::of(Some(1))
                },
            ),
            (
                "targeting",
                SetterHead {
                    targeting: true,
                    ..SetterHead::of(Some(1))
                },
            ),
        ] {
            let out = go_head(&mut world, 0xB, None, false, head, true);
            assert!(!out.changed && !out.swung, "{what}");
            assert_eq!(sent(&rx), 0, "{what}: no CMSG_SET_SELECTION");
            assert_eq!(world.resource::<Selection>().guid, Some(0xA), "{what}");
        }
        // Held by a step, the cursor's click is kept for the step's return; with none held, dropped.
        assert_eq!(world.resource::<SetterRestHold>().cursor_click, None);
        world.resource_mut::<SetterRestHold>().held = true;
        let head = SetterHead {
            targeting: true,
            ..SetterHead::of(Some(1))
        };
        go_head(&mut world, 0xB, None, false, head, true);
        assert_eq!(
            world.resource::<SetterRestHold>().cursor_click,
            Some((Entity::PLACEHOLDER, 0xB))
        );
    }

    /// A commit of `guid` with the head [`SetterInputs`] reads off our own `fields`.
    fn go_as(world: &mut World, fields: &[(u16, u32)], guid: u64) -> CommitOutcome {
        use bevy::ecs::system::RunSystemOnce;
        let me = world.spawn((SelfPlayer, store(fields))).id();
        let head = world
            .run_system_once(|setter: SetterInputs| setter.head(Some(1), None))
            .expect("the head reads");
        world.despawn(me);
        go_head(world, guid, None, false, head, true)
    }

    #[test]
    fn a_player_who_charms_a_unit_changes_target() {
        const CHARM: u16 = benilla_protocol::field::FIELD_UNIT_CHARM;
        let (mut world, rx) = commit_world();
        assert!(go_as(&mut world, &[(CHARM, 0x99), (CHARM + 1, 0)], 0xA).changed);
        assert_eq!(wire(&rx), ["select"]);
        assert_eq!(world.resource::<Selection>().guid, Some(0xA));
    }

    #[test]
    fn a_charmed_player_keeps_its_target_and_sends_nothing() {
        const CHARMEDBY: u16 = benilla_protocol::field::FIELD_UNIT_CHARMEDBY;
        let (mut world, rx) = commit_world();
        assert!(go_as(&mut world, &[], 0xA).changed);
        assert_eq!(wire(&rx), ["select"]);
        assert!(!go_as(&mut world, &[(CHARMEDBY, 0x99), (CHARMEDBY + 1, 0)], 0xB).changed);
        assert!(wire(&rx).is_empty());
        assert_eq!(world.resource::<Selection>().guid, Some(0xA));
    }

    #[test]
    fn not_selectable_refuses_the_commit_and_keeps_the_old_target() {
        use benilla_protocol::ObjectFields;
        const FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
        const CREATEDBY: u16 = benilla_protocol::field::FIELD_UNIT_CREATEDBY;
        const OBJECT_TYPE: u16 = benilla_protocol::field::FIELD_OBJECT_TYPE;
        const NOT_SELECTABLE: u32 = 1 << 25;
        // `OBJECT_FIELD_TYPE` bit 3, a unit: the only kind whose `+0x58` slot is not the base stub.
        let unit = |pairs: &[(u16, u32)]| {
            let mut all = vec![(OBJECT_TYPE, 0x8u32)];
            all.extend_from_slice(pairs);
            ObjectStore(ObjectFields::from_pairs(&all))
        };

        let (mut world, rx) = commit_world();
        let sent = |rx: &crossbeam_channel::Receiver<ClientCommand>| rx.try_iter().count();

        let plain = unit(&[]);
        assert!(go_with(&mut world, 0xA, Some(plain), false, Some(1), true).changed);
        assert_eq!(sent(&rx), 1);

        // The Baron: flagged, created by nobody, refused; 0xA is still the target.
        let baron = unit(&[(FLAGS, NOT_SELECTABLE | 0x2)]);
        let out = go_with(&mut world, 0xB, Some(baron), true, Some(1), true);
        assert!(!out.changed && !out.swung, "the commit is a complete no-op");
        assert_eq!(sent(&rx), 0, "nothing goes out — not even the stop");
        assert_eq!(
            world.resource::<Selection>().guid,
            Some(0xA),
            "the target already in hand survives the refused click"
        );

        // The pet clause (`0x71a3b1`-`0x71a3d2`): the same flag on our pet, which we created,
        // still selects; on a unit we created that is not the pet list's head, it refuses.
        const GUID: u16 = benilla_protocol::field::FIELD_OBJECT_GUID;
        let mine = |guid: u32| {
            unit(&[
                (GUID, guid),
                (GUID + 1, 0),
                (FLAGS, NOT_SELECTABLE),
                (CREATEDBY, 1),
                (CREATEDBY + 1, 0),
            ])
        };
        let pet_head = SetterHead {
            pet: Some(0xC),
            ..SetterHead::of(Some(1))
        };
        assert!(go_head(&mut world, 0xC, Some(mine(0xC)), false, pet_head, true).changed);
        assert_eq!(sent(&rx), 1);
        let totem = mine(0x10);
        assert!(!go_head(&mut world, 0x10, Some(totem), false, pet_head, true).changed);
        assert_eq!(
            sent(&rx),
            0,
            "a flagged unit we created that is not our pet"
        );

        // Somebody else's flagged creation is not mine to click.
        let theirs = unit(&[(FLAGS, NOT_SELECTABLE), (CREATEDBY, 9), (CREATEDBY + 1, 0)]);
        assert!(!go_with(&mut world, 0xD, Some(theirs), false, Some(1), true).changed);
        assert_eq!(sent(&rx), 0);

        // A non-unit object answers the base stub: a GameObject is never the selection.
        let go_obj = ObjectStore(ObjectFields::from_pairs(&[(OBJECT_TYPE, 0x20)]));
        assert!(!go_with(&mut world, 0xE, Some(go_obj), false, Some(1), true).changed);
        assert_eq!(sent(&rx), 0);

        // An unresolved object (an out-of-range party member) skips the check.
        assert!(go_with(&mut world, 0xF, None, false, Some(1), true).changed);
        assert_eq!(sent(&rx), 1);
    }

    fn cand(guid: u64, score: f32, on_screen: bool) -> Candidate {
        Candidate {
            entity: Entity::PLACEHOLDER,
            guid,
            on_screen,
            score,
        }
    }

    #[test]
    fn priority_score_weighs_center_distance_and_combat() {
        assert!(
            priority_score(Some(0.05), 30.0, false) < priority_score(Some(0.9), 3.0, false),
            "a centered far mob outranks a screen-edge close one"
        );
        // Same centrality: the nearest wins.
        assert!(priority_score(Some(0.2), 5.0, false) < priority_score(Some(0.2), 35.0, false));
        assert!(
            priority_score(Some(0.9), 40.0, true) < priority_score(Some(0.0), 1.0, false),
            "the combat bonus dominates the geometric terms"
        );
    }

    /// No combat lock: an attacker in the pool never shrinks it.
    #[test]
    fn tier_pool_never_locks() {
        let mut v = [cand(1, 0.1, false), cand(2, 5.0, true), cand(3, 0.5, true)];
        v.sort_by(candidate_order);
        assert_eq!(
            v.map(|c| c.guid),
            [3, 2, 1],
            "on-screen first (even at a worse score), then ascending score"
        );

        // Tier: with any on-screen candidate, off-screen ones drop out of the pool.
        let pool = select_pool(&v);
        assert_eq!(pool.iter().map(|c| c.guid).collect::<Vec<_>>(), [3, 2]);
        // No on-screen candidates at all: the fallback tier is everything.
        let off = [cand(1, 0.3, false), cand(2, 0.1, false)];
        assert_eq!(select_pool(&off).len(), 2);

        // With the attacker current and visited, the pick walks onto the peaceful mob.
        let mixed = [cand(1, -2.0, true), cand(2, 0.2, true)];
        let pool = select_pool(&mixed);
        assert_eq!(pool.len(), 2, "no combat lock — the full tier stays");
        assert_eq!(
            pick_forward(&pool, &[1], Some(1)),
            Some((1, false)),
            "TAB moves off the attacker onto the fresh target"
        );
    }

    #[test]
    fn forward_pick_skips_history_then_wraps() {
        let pool = [
            cand(0xA, 0.1, true),
            cand(0xB, 0.2, true),
            cand(0xC, 0.3, true),
        ];
        // Fresh: best.
        assert_eq!(pick_forward(&pool, &[], None), Some((0, false)));
        // Current is best, nothing visited: next-best.
        assert_eq!(pick_forward(&pool, &[0xA], Some(0xA)), Some((1, false)));
        // Two visited: the third.
        assert_eq!(
            pick_forward(&pool, &[0xA, 0xB], Some(0xB)),
            Some((2, false))
        );
        // All visited: wrap to the best non-current.
        assert_eq!(
            pick_forward(&pool, &[0xA, 0xB, 0xC], Some(0xC)),
            Some((0, true))
        );
        // Only the current selection in the pool: itself, wrapped, which the commit dedups.
        let solo = [cand(0xA, 0.1, true)];
        assert_eq!(pick_forward(&solo, &[0xA], Some(0xA)), Some((0, true)));
        assert_eq!(pick_forward(&[], &[], None), None);
    }

    /// A zero-health target is invalid unless dynamic-flag bit 5 is set.
    #[test]
    fn the_attack_orders_final_gate_reads_health_then_can_attack() {
        use benilla_protocol::ObjectFields;
        const HEALTH: u16 = benilla_protocol::field::FIELD_UNIT_HEALTH;
        const DYNFLAGS: u16 = benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS;
        const FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
        const TPL: u16 = benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE;
        let reps = Reputations::default();
        let unit = |pairs: &[(u16, u32)]| ObjectStore(ObjectFields::from_pairs(pairs));
        // With no catalog both reactions are neutral, which the attack check's mixed arm (< 4)
        // admits, so the legs below decide.
        let me = unit(&[(TPL, 1), (FLAGS, 1 << 3)]);
        let valid = |s: &ObjectStore| {
            attack_target_valid(Some(s), None, &reps, &crate::target::NoGroup, Some(&me))
        };

        assert!(valid(&unit(&[(HEALTH, 120)])), "a live mob");
        assert!(!valid(&unit(&[(HEALTH, 0)])), "a corpse");
        assert!(
            valid(&unit(&[(HEALTH, 0), (DYNFLAGS, 1 << 5)])),
            "the reference's second leg, verbatim"
        );
        assert!(
            !valid(&unit(&[(HEALTH, 120), (FLAGS, 1 << 25)])),
            "NOT_SELECTABLE is one of the attack check's disqualifiers"
        );
        // No descriptor on either side is refused.
        assert!(!attack_target_valid(
            None,
            None,
            &reps,
            &crate::target::NoGroup,
            Some(&me)
        ));
        assert!(!attack_target_valid(
            Some(&unit(&[(HEALTH, 120)])),
            None,
            &reps,
            &crate::target::NoGroup,
            None
        ));
    }

    /// `reverse` is the optional Lua argument of `TargetNearestEnemy` and `TargetNearestFriend`
    /// (default 0): back walks the forward order in reverse.
    #[test]
    fn pick_back_walks_the_history_newest_first() {
        let pool = [
            cand(0xA, 0.1, true),
            cand(0xB, 0.2, true),
            cand(0xC, 0.3, true),
        ];
        // Forward over a fresh pool visits A, then B, then C.
        assert_eq!(pick_forward(&pool, &[], None), Some((0, false)));
        assert_eq!(pick_forward(&pool, &[0xA], Some(0xA)), Some((1, false)));
        assert_eq!(
            pick_forward(&pool, &[0xA, 0xB], Some(0xB)),
            Some((2, false))
        );
        // Back from C is B, and back from B is A.
        assert_eq!(pick_back(&[0xA, 0xB, 0xC], &pool, Some(0xC)), Some(1));
        assert_eq!(pick_back(&[0xA, 0xB], &pool, Some(0xB)), Some(0));
        // Nothing behind us: the caller falls through to the forward rule.
        assert_eq!(pick_back(&[], &pool, None), None);
        assert_eq!(pick_back(&[0xA], &pool, Some(0xA)), None);
        // A remembered guid that has left the pool (died, streamed out) is skipped, not picked.
        let shrunk = [cand(0xA, 0.1, true), cand(0xC, 0.3, true)];
        assert_eq!(pick_back(&[0xA, 0xB, 0xC], &shrunk, Some(0xC)), Some(0));
    }

    /// The reference rebuilds its list when the mode changes.
    #[test]
    fn a_side_switch_clears_the_history() {
        let mut h = TabHistory::default();
        h.enter(ScanSide::Enemy);
        h.push(0xA, 0.0);
        h.push(0xB, 1.0);
        h.enter(ScanSide::Enemy); // same side: nothing happens
        assert_eq!(h.guids(), [0xA, 0xB]);
        h.enter(ScanSide::Friend); // the other side: start from nothing
        assert!(h.guids().is_empty());
    }

    /// Field indices, for the store builders below (`benilla-protocol`'s own numbering).
    const F_TYPE: u16 = benilla_protocol::field::FIELD_OBJECT_TYPE;
    const F_HEALTH: u16 = benilla_protocol::field::FIELD_UNIT_HEALTH;
    const F_MAXHEALTH: u16 = benilla_protocol::field::FIELD_UNIT_MAXHEALTH;
    const F_FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
    const F_DYNFLAGS: u16 = benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS;
    const F_MOUNTDISPLAYID: u16 = benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
    const F_DUEL_ARBITER: u16 = benilla_protocol::field::FIELD_PLAYER_DUEL_ARBITER;
    const F_PLAYER_FLAGS: u16 = benilla_protocol::field::FIELD_PLAYER_FLAGS;
    const F_DUEL_TEAM: u16 = benilla_protocol::field::FIELD_PLAYER_DUEL_TEAM;
    /// `UNIT_FLAG_PVP_ATTACKABLE`, always on a player: it selects the player arms of the attack
    /// check and the assist check.
    const CONTROLLED: u32 = 0x8;
    /// `OBJECT_FIELD_TYPE` for a Player object (OBJECT|UNIT|PLAYER).
    const TYPE_PLAYER: u32 = 0x19;

    fn store(pairs: &[(u16, u32)]) -> ObjectStore {
        ObjectStore(benilla_protocol::ObjectFields::from_pairs(pairs))
    }

    /// With no `FactionTemplate.dbc` every reaction is neutral: attackable (the attack check's
    /// mixed arm is < 4), not assistable (the assist check needs >= 4). A same-team duel partner is
    /// friendly from descriptor fields alone. Mode 2 keeps a feigning ally and drops a corpse.
    #[test]
    fn the_two_sides_of_the_scan_never_pick_each_others_units() {
        use bevy::ecs::system::RunSystemOnce;

        const ARBITER: u32 = 7;
        const MOB: u64 = 0xF0E;
        const ALLY: u64 = 0xA11;
        const ALLY_CORPSE: u64 = 0xDEAD;
        const ALLY_FEIGN: u64 = 0xFE16;

        let mut world = World::new();
        world.init_resource::<Reputations>();
        world.init_resource::<NameCache>();
        world.init_resource::<WorldViewRect>();
        // Us: a live player, mid-duel on team 1.
        world.spawn((
            SelfPlayer,
            Transform::default(),
            Guid(1),
            store(&[
                (F_TYPE, TYPE_PLAYER),
                (F_FLAGS, CONTROLLED),
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
                (F_DUEL_ARBITER, ARBITER),
                (F_DUEL_TEAM, 1),
            ]),
        ));
        let unit = |guid: u64, x: f32, fields: &[(u16, u32)]| {
            (
                NetEntity {
                    kind: EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                Guid(guid),
                Transform::from_xyz(x, 0.0, 0.0),
                store(fields),
            )
        };
        let ally_fields = |extra: &[(u16, u32)]| {
            let mut v = vec![
                (F_TYPE, TYPE_PLAYER),
                (F_FLAGS, CONTROLLED),
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
                (F_DUEL_ARBITER, ARBITER),
                (F_DUEL_TEAM, 1),
            ];
            v.extend_from_slice(extra);
            v
        };
        world.spawn(unit(MOB, 5.0, &[(F_HEALTH, 100), (F_MAXHEALTH, 100)]));
        world.spawn(unit(ALLY, 10.0, &ally_fields(&[])));
        world.spawn(unit(ALLY_CORPSE, 15.0, &ally_fields(&[(F_HEALTH, 0)])));
        world.spawn(unit(
            ALLY_FEIGN,
            20.0,
            &ally_fields(&[(F_DYNFLAGS, 1 << 5)]),
        ));

        let pool = |world: &mut World, side: ScanSide| {
            world
                .run_system_once(move |scan: TargetScan| {
                    scan.build(side).iter().map(|c| c.guid).collect::<Vec<_>>()
                })
                .expect("the scan runs as a one-shot system")
        };

        // Mode 1: the neutral mob only; the attack check's player arm refuses every duel-team ally.
        assert_eq!(pool(&mut world, ScanSide::Enemy), [MOB]);
        // Mode 2: with no camera the order is pure distance.
        assert_eq!(pool(&mut world, ScanSide::Friend), [ALLY, ALLY_FEIGN]);

        // #1948 (`0x518e6a`-`0x518ed3`): enemy scan skips ghosts (`PLAYER_FLAGS_GHOST` with
        // health 1), and friend scan requires raw `UNIT_FIELD_HEALTH > 0` even with no max health.
        const ENEMY_GHOST: u64 = 0x6057;
        const ENEMY_ZERO_NO_MAX: u64 = 0x6058;
        const ALLY_ZERO_NO_MAX: u64 = 0xD00D;
        // The dead test is signed health alone (`0x716490`, `0x6dac10`): no max-health leg.
        world.spawn(unit(
            ENEMY_ZERO_NO_MAX,
            3.5,
            &[
                (F_TYPE, TYPE_PLAYER),
                (F_FLAGS, CONTROLLED),
                (F_HEALTH, 0),
                (F_DUEL_ARBITER, ARBITER),
                (F_DUEL_TEAM, 2),
            ],
        ));
        world.spawn(unit(
            ENEMY_GHOST,
            3.0,
            &[
                (F_TYPE, TYPE_PLAYER),
                (F_FLAGS, CONTROLLED),
                (F_HEALTH, 1),
                (F_MAXHEALTH, 100),
                (F_PLAYER_FLAGS, 0x10),
                (F_DUEL_ARBITER, ARBITER),
                (F_DUEL_TEAM, 2),
            ],
        ));
        world.spawn(unit(
            ALLY_ZERO_NO_MAX,
            4.0,
            &[
                (F_TYPE, TYPE_PLAYER),
                (F_FLAGS, CONTROLLED),
                (F_HEALTH, 0),
                (F_DUEL_ARBITER, ARBITER),
                (F_DUEL_TEAM, 1),
            ],
        ));
        assert_eq!(
            pool(&mut world, ScanSide::Enemy),
            [MOB],
            "ghost enemy must not enter TAB enemy pool"
        );
        assert_eq!(
            pool(&mut world, ScanSide::Friend),
            [ALLY, ALLY_FEIGN],
            "zero-health ally without max health must not enter TAB friend pool"
        );
    }

    /// Modes 3 and 4: the party slots, then party or raid roster, with no health or reaction leg,
    /// so a dead party member counts and a stranger never does.
    #[test]
    fn the_party_and_raid_modes_take_only_the_roster() {
        use benilla_protocol::messages::GroupMemberEntry;
        use bevy::ecs::system::RunSystemOnce;

        const PARTY: u64 = 0x11;
        const PARTY_DEAD: u64 = 0x12;
        const RAID: u64 = 0x13;
        const STRANGER: u64 = 0x14;
        let mut world = World::new();
        world.init_resource::<Reputations>();
        world.init_resource::<NameCache>();
        world.init_resource::<WorldViewRect>();
        world.spawn((
            SelfPlayer,
            Transform::default(),
            Guid(1),
            store(&[(F_HEALTH, 100)]),
        ));
        for (guid, x, health) in [
            (PARTY, 5.0, 100),
            (PARTY_DEAD, 6.0, 0),
            (RAID, 7.0, 100),
            (STRANGER, 3.0, 100),
        ] {
            world.spawn((
                NetEntity {
                    kind: EntityKind::Player,
                    display_id: None,
                    scale: 1.0,
                },
                Guid(guid),
                Transform::from_xyz(x, 0.0, 0.0),
                store(&[(F_HEALTH, health), (F_MAXHEALTH, 100)]),
            ));
        }
        let member = |guid, flags| GroupMemberEntry {
            name: String::new(),
            guid,
            status: 1,
            flags,
            roles: 0,
        };
        // A raid: our subgroup 0 holds PARTY and PARTY_DEAD; RAID is in subgroup 1.
        world.insert_resource(
            crate::windows::party::GroupState {
                in_group: true,
                group_type: 1,
                members: vec![member(PARTY, 0), member(PARTY_DEAD, 0), member(RAID, 1)],
                ..Default::default()
            }
            .reseated(),
        );
        let pool = |world: &mut World, side: ScanSide| {
            world
                .run_system_once(move |scan: TargetScan| {
                    scan.build(side).iter().map(|c| c.guid).collect::<Vec<_>>()
                })
                .expect("the scan runs as a one-shot system")
        };
        assert_eq!(pool(&mut world, ScanSide::Party), [PARTY, PARTY_DEAD]);
        assert_eq!(pool(&mut world, ScanSide::Raid), [PARTY, PARTY_DEAD, RAID]);
        // Out of a raid, mode 4's raid half has no roster: it is the party test.
        world
            .resource_mut::<crate::windows::party::GroupState>()
            .group_type = 0;
        assert_eq!(pool(&mut world, ScanSide::Raid), [PARTY, PARTY_DEAD]);
    }

    #[test]
    fn a_body_the_scene_cull_left_out_is_still_a_candidate() {
        use bevy::ecs::system::RunSystemOnce;

        const MOB: u64 = 0xBEEF;
        let mut world = World::new();
        world.init_resource::<Reputations>();
        world.init_resource::<NameCache>();
        world.init_resource::<WorldViewRect>();
        world.spawn((
            SelfPlayer,
            Transform::default(),
            Guid(1),
            store(&[
                (F_TYPE, TYPE_PLAYER),
                (F_FLAGS, CONTROLLED),
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
            ]),
        ));
        world.spawn((
            NetEntity {
                kind: EntityKind::Unit,
                display_id: None,
                scale: 1.0,
            },
            Guid(MOB),
            Transform::from_xyz(0.0, 0.0, 5.0),
            store(&[(F_HEALTH, 100), (F_MAXHEALTH, 100)]),
            // The cull's out-of-view verdict.
            benilla_world::scene_list::SceneKept(false),
        ));
        let pool = world
            .run_system_once(|scan: TargetScan| {
                scan.build(ScanSide::Enemy)
                    .iter()
                    .map(|c| c.guid)
                    .collect::<Vec<_>>()
            })
            .expect("the scan runs as a one-shot system");
        assert_eq!(pool, [MOB]);
    }

    /// `0x524bf0` (`0x524dd9` -> `0x524de5`, `0x524df7` -> `0x524e03`): `LastEnemy` and `LastFriend`
    /// stamp inside the setter commit, survive clears, honour every `0x729a70` gate, and do not
    /// stamp when an already-selected unit changes reaction later without a new select.
    #[test]
    fn last_enemy_and_friend_stamp_inside_commit_across_a_clear() {
        use bevy::ecs::system::RunSystemOnce;

        const ARBITER: u32 = 7;
        const ME_GUID: u64 = 0x1;
        let mut world = World::new();
        let (tx, _rx) = crossbeam_channel::unbounded();
        world.insert_resource(NetCommands(tx));
        world.init_resource::<Reputations>();
        world.init_resource::<Selection>();
        world.init_resource::<LastEnemy>();
        world.init_resource::<LastFriend>();
        world.init_resource::<crate::spell::QueuedMeleeSpell>();
        world.init_resource::<crate::spell::AutoRepeatActive>();
        world.init_resource::<crate::windows::loot::LootState>();
        world.init_resource::<crate::windows::loot::LootLatch>();
        world.init_resource::<Messages<crate::units::creature_anim::SheathRequest>>();
        world.spawn((
            SelfPlayer,
            Guid(ME_GUID),
            store(&[
                (F_TYPE, TYPE_PLAYER),
                (F_FLAGS, CONTROLLED),
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
                (F_DUEL_ARBITER, ARBITER),
                (F_DUEL_TEAM, 1),
            ]),
        ));
        let mob = |world: &mut World| {
            world
                .spawn(store(&[(F_HEALTH, 100), (F_MAXHEALTH, 100)]))
                .id()
        };
        let a = mob(&mut world);
        let b = mob(&mut world);
        // A same-team duel partner: friendly reaction, so the attack check's PvP arm refuses and
        // the assist branch (`0x524df7` -> `0x524e03`) stamps `LastFriend`.
        let friend = world
            .spawn(store(&[
                (F_TYPE, TYPE_PLAYER),
                (F_FLAGS, CONTROLLED),
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
                (F_DUEL_ARBITER, ARBITER),
                (F_DUEL_TEAM, 1),
            ]))
            .id();

        let select = |world: &mut World, target: Option<(Entity, u64)>| {
            match target {
                Some((entity, guid)) => {
                    world
                        .run_system_once_with(
                            |In((entity, guid)): In<(Entity, u64)>,
                             mut selection: ResMut<Selection>,
                             mut seam: crate::units::creature_anim::AttackSeam,
                             stores: Query<&ObjectStore>,
                             setter: SetterInputs| {
                                let target_store = stores.get(entity).ok();
                                let mut sink: Vec<&'static str> = Vec::new();
                                commit(
                                    &mut selection,
                                    &mut seam,
                                    entity,
                                    guid,
                                    target_store,
                                    false,
                                    setter.head(Some(ME_GUID), target_store),
                                    false,
                                    &mut sink,
                                );
                            },
                            (entity, guid),
                        )
                        .expect("commit runs as a one-shot system");
                }
                None => {
                    let mut sel = world.resource_mut::<Selection>();
                    sel.target = None;
                    sel.guid = None;
                }
            }
            (
                world.resource::<LastEnemy>().0,
                world.resource::<LastFriend>().0,
            )
        };

        assert_eq!(
            (
                world.resource::<LastEnemy>().0,
                world.resource::<LastFriend>().0
            ),
            (None, None),
            "nothing targeted yet"
        );
        assert_eq!(select(&mut world, Some((a, 0xA))), (Some(0xA), None));
        assert_eq!(select(&mut world, Some((b, 0xB))), (Some(0xB), None));
        // A friendly selection: `LastEnemy` holds at B and `LastFriend` stamps F.
        assert_eq!(
            select(&mut world, Some((friend, 0xF))),
            (Some(0xB), Some(0xF))
        );
        // So does a clear.
        assert_eq!(select(&mut world, None), (Some(0xB), Some(0xF)));

        // The four conjuncts besides the attack check, one state at a time.
        let dead_mob = world
            .spawn(store(&[(F_HEALTH, 0), (F_MAXHEALTH, 100)]))
            .id();
        assert_eq!(
            select(&mut world, Some((dead_mob, 0xD))).0,
            Some(0xB),
            "a corpse is not remembered — the target's health leg"
        );
        // A feigner, with the dead-looking dynflag, is remembered.
        let feigner = world
            .spawn(store(&[
                (F_HEALTH, 0),
                (F_MAXHEALTH, 100),
                (F_DYNFLAGS, 0x20),
            ]))
            .id();
        assert_eq!(
            select(&mut world, Some((feigner, 0xE))).0,
            Some(0xE),
            "`HEALTH > 0 || dynflag 0x20` is an OR, transcribed not simplified"
        );

        // Our own body's three states: with each set, selecting a live hostile leaves 0xE.
        let with_self = |world: &mut World, fields: &[(u16, u32)]| {
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(world)
                .expect("one self player");
            let mut base = vec![
                (F_TYPE, TYPE_PLAYER),
                (F_FLAGS, CONTROLLED),
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
                (F_DUEL_ARBITER, ARBITER),
                (F_DUEL_TEAM, 1),
            ];
            base.extend_from_slice(fields);
            world.entity_mut(me).insert(store(&base));
        };
        let c = mob(&mut world);
        with_self(&mut world, &[(F_MOUNTDISPLAYID, 1234)]);
        world.insert_resource(crate::player::Player::with_move_flags(
            crate::units::creature_anim::move_flags::FLYING,
        ));
        assert_eq!(
            select(&mut world, Some((c, 0xC))).0,
            Some(0xE),
            "airborne, autoDismountFlying off: the reference does not stamp"
        );
        // Clear selection so the dedup does not short-circuit the next select of `c`.
        select(&mut world, None);
        world.remove_resource::<crate::player::Player>();
        with_self(&mut world, &[(F_HEALTH, 0)]);
        assert_eq!(
            select(&mut world, Some((c, 0xC))).0,
            Some(0xE),
            "dead: the reference does not stamp"
        );
        select(&mut world, None);
        with_self(&mut world, &[(F_PLAYER_FLAGS, 0x10)]);
        assert_eq!(
            select(&mut world, Some((c, 0xC))).0,
            Some(0xE),
            "ghost: a ghost's wire health is 1, so this needs its own leg"
        );
        select(&mut world, None);
        // The control: put the body back and the same selection stamps.
        with_self(&mut world, &[]);
        assert_eq!(
            select(&mut world, Some((c, 0xC))).0,
            Some(0xC),
            "the gate is the three states, not the selection"
        );
        // A grounded mount auto-dismounts, so the gate passes it.
        with_self(&mut world, &[(F_MOUNTDISPLAYID, 1234)]);
        assert_eq!(
            select(&mut world, Some((c, 0x1C))).0,
            Some(0x1C),
            "grounded and mounted: the reference stamps"
        );
        // A selected friendly that later turns hostile without a new selection is NOT stamped:
        // `0x524bf0` stamps only at selection commit, never by per-frame polling.
        with_self(&mut world, &[]);
        assert_eq!(
            select(&mut world, Some((friend, 0xF))),
            (Some(0x1C), Some(0xF))
        );
        world
            .entity_mut(friend)
            .insert(store(&[(F_HEALTH, 100), (F_MAXHEALTH, 100)]));
        assert_eq!(
            world.resource::<LastEnemy>().0,
            Some(0x1C),
            "turning hostile after selection does not overwrite LastEnemy without re-selecting"
        );
    }

    #[test]
    fn history_prunes_and_reorders() {
        let mut h = TabHistory::default();
        h.push(0xA, 0.0);
        h.push(0xB, 1.0);
        h.push(0xA, 2.0); // re-visit: A moves to the back
        assert_eq!(h.guids(), [0xB, 0xA]);
        h.prune(1.0 + HISTORY_SECS); // B (t=1.0) ages out at exactly the window
        assert_eq!(h.guids(), [0xA]);
    }
}
