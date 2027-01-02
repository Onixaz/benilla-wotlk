//! Weapon sheath state: the one setter, which every caller runs in its own turn
//! ([`set_sheath_state`]), the draw/stow ceremony overlays and the `AnimationData.dbc` weapon
//! flags; `drive_animations` plays what a change starts.

use benilla_assets::ModelAnimations;
use benilla_formats::AnimDataCatalog;
use benilla_protocol::messages::ObjectType;
use benilla_world::rig_anim::{AnimClock, AnimPlayer, ArmParams};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_assets::{LockRecover, WorldAssets};

use super::{resolved, select, AnimDriver, Wielded, ITEM_CLASS_WEAPON};
use crate::runtime::chr_classes::ChrClassTable;
use benilla_session::net::{ClientCommand, NetCommands, ObjectStore, SelfPlayer};

/// A unit's visual sheath state per arm while a draw/stow ceremony plays: each weapon moves at its
/// own clip's `$SHL`/`$SHR` key, not when the state changes. Absent, the committed state rules.
#[derive(Component, Clone, Copy)]
pub(crate) struct VisualSheath(pub(crate) [u8; 2]);

impl VisualSheath {
    /// The state placing one held slot: mainhand right, offhand left, ranged by [`ranged_arm`].
    pub(crate) fn for_slot(self, slot: usize, inv_type: u32) -> u8 {
        self.0[match slot {
            0 => ARM_RIGHT,
            1 => ARM_LEFT,
            _ if matches!(inv_type, 0x1a | 0x19) => ARM_RIGHT,
            _ => ARM_LEFT,
        }]
    }
}

/// A ceremony leg in flight: a per-bone one-shot on one arm over whatever the body does.
pub(super) struct SheathArm {
    bone: u16,
    clip: u16,
    /// The authored `$SHL`/`$SHR` time, when this arm's weapon moves.
    swap_at: f32,
    /// The clip ends with the weapon in hand (the client's `+0xa38` phase bit); a stow is `false`.
    drawing: bool,
    /// The held slot this leg moves: 0 mainhand, 1 offhand, 2 ranged.
    slot: u8,
    crossed: bool,
}

/// The draw/stow ceremony in flight: up to one leg per arm, each advancing on its own.
pub(super) struct SheathSwap {
    arms: [Option<SheathArm>; 2],
    /// The state the ceremony left (the client's `+0xd3c` PREV); phase 2's gate.
    prev: u8,
}

impl SheathSwap {
    /// The state one arm shows: its leg's side of the swap, or `cur` with no leg.
    fn arm_state(&self, arm: usize, cur: u8) -> u8 {
        match &self.arms[arm] {
            None => cur,
            Some(a) if a.drawing => {
                if a.crossed {
                    cur
                } else {
                    0
                }
            }
            Some(a) => {
                if a.crossed {
                    0
                } else {
                    self.prev
                }
            }
        }
    }
}

/// The one sheath-state setter (`0x736d30`) in its caller's turn, `bInstant = 1`: past its gate the
/// state is committed (`0x737022`) and, for our own player, `CMSG_SETSHEATHED` sent (`0x737087`)
/// before it returns. `state` is 0 stowed, 1 melee drawn, 2 ranged drawn. The manual toggle, the
/// one call site passing `bInstant = 0`, sets through [`super::AnimDriver::toggle_sheath_to`].
pub(crate) fn set_sheath_state(world: &mut World, unit: Entity, state: u8) {
    let _ = world.run_system_cached_with(set_sheath_now, (unit, state));
}

/// [`set_sheath_state`] from a system whose own queries hold the units: each call runs as the
/// system returns, in the order made.
#[derive(SystemParam)]
pub(crate) struct SheathCalls<'w, 's>(Commands<'w, 's>);

impl SheathCalls<'_, '_> {
    pub(crate) fn set(&mut self, unit: Entity, state: u8) {
        self.0
            .queue(move |world: &mut World| set_sheath_state(world, unit, state));
    }
}

#[allow(clippy::type_complexity)]
fn set_sheath_now(
    In((unit, state)): In<(Entity, u8)>,
    mut units: Query<(
        &mut AnimDriver,
        Option<&ObjectStore>,
        Option<&Wielded>,
        Has<SelfPlayer>,
    )>,
    anim_data: Option<Res<AnimData>>,
    classes: Option<Res<ChrClassTable>>,
    names: Option<Res<crate::units::names::NameCache>>,
    net: Option<Res<NetCommands>>,
) {
    // A unit whose model still loads has no driver, and the setter returns on no model
    // (`0x736df8`).
    let Ok((mut drv, store, wielded, is_self)) = units.get_mut(unit) else {
        return;
    };
    let gate = SheathGate {
        catalog: anim_data.as_deref().map(|d| &d.0),
        wielded,
        class_flags: class_flags(store, classes.as_deref()),
        never_sheathe: !is_self && never_sheathe(store, names.as_deref()),
    };
    // A byte the server changed ahead of this call was adopted in its own update (`0x737b05`).
    let byte = store.and_then(|s| s.0.unit_sheath_state()).unwrap_or(0);
    adopt_sheath_byte(&mut drv, byte, is_self, gate);
    let mounted = store.is_some_and(|s| s.0.unit_mount_display_id() != 0);
    if let Some(cur) = commit_sheath_state(&mut drv, state, mounted, is_self, gate, net.as_deref())
    {
        debug!(
            "sheath: unit {unit} {cur} -> {:?} (asked {state})",
            drv.sheath_cur
        );
    }
}

/// Whether the unit's creature template refuses every draw and stow (`0x736dde`).
fn never_sheathe(
    store: Option<&ObjectStore>,
    names: Option<&crate::units::names::NameCache>,
) -> bool {
    store
        .and_then(|s| s.0.object_entry())
        .zip(names)
        .and_then(|(entry, n)| n.creature_record(entry))
        .is_some_and(|r| r.type_flags & crate::units::names::type_flags::NEVER_SHEATHE != 0)
}

/// The descriptor's sheath byte into the committed state: the unit is built on it (`0x73fa02`), and
/// a later change goes through the setter with no-send 1 (`0x737b05`), for our own unit only while
/// it holds the byte's old state (`0x737ae9`): the echo of an older ask leaves a newer third state
/// alone.
pub(super) fn adopt_sheath_byte(drv: &mut AnimDriver, byte: u8, is_self: bool, gate: SheathGate) {
    let cur = drv.sheath_cur.unwrap_or(0);
    if drv.sheath_cur.is_none() {
        drv.commit_sheath(byte);
    } else if drv.sheath_byte != Some(byte) && (!is_self || drv.sheath_byte == Some(cur)) {
        if let Some(state) = gate.admit(drv.sheath_anim(), cur, byte, true) {
            drv.commit_sheath(state);
        }
    }
    drv.sheath_byte = Some(byte);
}

/// The setter's gate ([`SheathGate`]), commit and `CMSG_SETSHEATHED`, returning the state left;
/// `None` where it changes nothing. Every caller passes no-send 0.
pub(super) fn commit_sheath_state(
    drv: &mut AnimDriver,
    requested: u8,
    mounted: bool,
    is_self: bool,
    gate: SheathGate,
    net: Option<&NetCommands>,
) -> Option<u8> {
    let cur = drv.sheath_cur.unwrap_or(0);
    let state = gate.admit(drv.sheath_anim(), cur, requested, false)?;
    // Deviation: a mounted draw is refused, as our rider track never replays the force-stow.
    if mounted && state != 0 {
        return None;
    }
    drv.commit_sheath(state);
    // A snap unsets both arms' sequences (`0x736e46`, `0x736f54`), a toggle's unplayed draw with
    // them.
    drv.sheath_animate_from = None;
    if let Some(net) = net.filter(|_| is_self) {
        let _ = net.0.send(ClientCommand::SetSheathed {
            state: u32::from(state),
        });
    }
    Some(cur)
}

/// `ChrClasses.dbc` flag `0x8`, relics in the ranged slot: such a player never holds state 2.
pub(crate) const CLASS_FLAG_NO_RANGED_SHEATH: u32 = 0x8;

/// The class flags the sheath setter reads: a player's (`0x736d7a`-`0x736dbe`), 0 for any other.
pub(crate) fn class_flags(store: Option<&ObjectStore>, classes: Option<&ChrClassTable>) -> u32 {
    let player = store.filter(|s| s.0.object_type() == Some(ObjectType::Player));
    match (player.and_then(|s| s.0.unit_class()), classes) {
        (Some(class), Some(table)) => table.0.flags(u32::from(class)),
        _ => 0,
    }
}

/// What the one sheath-state setter (`0x736d30`) reads of a unit before it commits a state.
#[derive(Clone, Copy)]
pub(crate) struct SheathGate<'a> {
    pub(crate) catalog: Option<&'a AnimDataCatalog>,
    pub(crate) wielded: Option<&'a Wielded>,
    /// [`class_flags`].
    pub(crate) class_flags: u32,
    /// The creature template's `type_flags` carry `0x10000000`.
    pub(crate) never_sheathe: bool,
}

impl SheathGate<'_> {
    /// The state the setter commits for `requested` over `cur` while `anim` plays, or `None` where
    /// it returns early: nothing committed, nothing sent. The server byte's call passes `no_send`.
    pub(crate) fn admit(
        self,
        anim: Option<u16>,
        cur: u8,
        requested: u8,
        no_send: bool,
    ) -> Option<u8> {
        // An unarmed anim rewrites the request (`0x736d39`-`0x736d6f`).
        let state = if anim.is_some_and(|id| self.unarmed_anim(id)) {
            self.unarmed_state(requested)
        } else {
            requested
        };
        // `0x736d75`-`0x736dc2`.
        if state == 2 && self.class_flags & CLASS_FLAG_NO_RANGED_SHEATH != 0 {
            return None;
        }
        // `0x736dc8`, then `0x736dd4`-`0x736deb`, which no-send switches off.
        if state == cur || (self.never_sheathe && !no_send) {
            return None;
        }
        Some(state)
    }

    /// `0x721ed0`: the row's BehaviorID is AttackUnarmed 16, ParryUnarmed 20, ReadyUnarmed 25,
    /// AttackUnarmedOff 117 or SpecialUnarmed 118 (`0x71d450`), or a combat one (`0x71d590`) with
    /// the main hand empty.
    fn unarmed_anim(self, anim: u16) -> bool {
        let Some(behavior) = self.catalog.and_then(|c| c.behavior(anim)) else {
            return false;
        };
        matches!(behavior, 16 | 20 | 25 | 117 | 118)
            || (matches!(
                behavior,
                10 | 16..=24 | 30 | 36 | 57..=59 | 85..=88 | 95 | 117 | 118 | 170..=179 | 212
            ) && self.wielded.and_then(Wielded::armed_main).is_none())
    }

    /// `0x715d00`: melee with nothing but a holdable (`InventoryType` 23) or less becomes stowed;
    /// stowed with a shield (14) or a weapon in hand becomes melee.
    fn unarmed_state(self, requested: u8) -> u8 {
        let w = self.wielded.copied().unwrap_or_default();
        let (main, off) = (w.armed_main(), w.armed_off());
        match requested {
            1 if main.is_none() && (off.is_none() || w.off_inv == 23) => 0,
            0 if (off.is_some() && w.off_inv == 14)
                || [main, off]
                    .into_iter()
                    .flatten()
                    .any(|(class, _)| class == ITEM_CLASS_WEAPON) =>
            {
                1
            }
            state => state,
        }
    }
}

/// The state a Z press asks for next, or `None` where the reference makes no call (`ToggleSheath`,
/// over the committed state `[unit+0xb5c]`): melee, then ranged, then stowed, each gated on what is
/// worn in each slot; the caller clears ranged for a class flagged `0x8` (`0x6e2580`).
pub(crate) fn toggle_sheath_next(cur: u8, (melee, ranged): (bool, bool)) -> Option<u8> {
    match cur {
        0 if melee => Some(1),
        0 if ranged => Some(2),
        0 => None,
        1 if ranged => Some(2),
        1 | 2 => Some(0),
        _ => None, // no call for a state outside {0, 1, 2} (the `dec ecx; jne` tail)
    }
}

/// One arm's planned leg: the clip, and whether the arm ends with its weapon in hand (the client's
/// `+0xa38` phase bit, set by the drawers and cleared by the stows).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct ArmLeg {
    pub(super) clip: u16,
    pub(super) drawing: bool,
}

/// Arm indices; the client plays the mainhand on sub-sequence 3, the offhand on 2.
pub(super) const ARM_RIGHT: usize = 0;
pub(super) const ARM_LEFT: usize = 1;

/// The arm a worn ranged weapon occupies: `InventoryType` 0x1a (gun, crossbow, wand) or 0x19
/// (thrown) the right, a bow (0x0f) the left.
fn ranged_arm(w: &Wielded) -> Option<usize> {
    w.ranged.map(|_| {
        if matches!(w.ranged_inv, 0x1a | 0x19) {
            ARM_RIGHT
        } else {
            ARM_LEFT
        }
    })
}

/// The draw leg one arm plays for a committed state, as the drawers (right), (left) and (both) pick
/// it; `None` releases the arm to its idle.
fn draw_leg(arm: usize, cur: u8, w: &Wielded) -> Option<ArmLeg> {
    let (item, sheath) = match (cur, arm) {
        // The drawers take the weapon getter's held read: a disarmed hand has nothing to draw.
        (1, ARM_RIGHT) => (w.armed_main(), w.main_sheath),
        (1, ARM_LEFT) => (w.armed_off(), w.off_sheath),
        // The ranged weapon draws on exactly one arm; the other has no leg at all.
        (2, _) if ranged_arm(w) == Some(arm) => (w.ranged, w.ranged_sheath),
        _ => return None,
    };
    item.map(|_| ArmLeg {
        clip: select::sheath_clip(sheath),
        drawing: true,
    })
}

/// Phase 2, the deferred draw: when a stow clip (89/90) finishes on sub-sequence 2 or 3 with the
/// arm's phase bit clear, the finish handler calls that arm's drawer (`0x7367b0` the right,
/// `0x7368b0` the left). The drawers refuse out of
/// `prev == 0`, a draw phase 1 already played.
pub(super) fn sheath_phase2(arm: usize, prev: u8, cur: u8, w: &Wielded) -> Option<ArmLeg> {
    (prev != 0).then(|| draw_leg(arm, cur, w)).flatten()
}

/// Phase 1, what the setter plays by PREV (the `bInstant == 0` fork): out of stowed both arms draw
/// at once; otherwise an arm holding something stows it and defers its draw to [`sheath_phase2`],
/// and a free arm draws now. A ranged weapon always stows with a literal Sheath 89, never its own
/// pick.
pub(super) fn sheath_phase1(prev: u8, cur: u8, w: &Wielded) -> [Option<ArmLeg>; 2] {
    const RANGED_STOW: ArmLeg = ArmLeg {
        clip: 89,
        drawing: false,
    };
    let stow = |sheath: u8| {
        Some(ArmLeg {
            clip: select::sheath_clip(sheath),
            drawing: false,
        })
    };
    match prev {
        // Nothing in hand to put away: both arms draw at once.
        0 => [draw_leg(ARM_RIGHT, cur, w), draw_leg(ARM_LEFT, cur, w)],
        1 => [
            match w.armed_main() {
                Some(_) => stow(w.main_sheath),
                None => sheath_phase2(ARM_RIGHT, prev, cur, w),
            },
            match w.armed_off() {
                Some(_) => stow(w.off_sheath),
                None => sheath_phase2(ARM_LEFT, prev, cur, w),
            },
        ],
        2 => match ranged_arm(w) {
            None => [draw_leg(ARM_RIGHT, cur, w), draw_leg(ARM_LEFT, cur, w)],
            Some(ARM_LEFT) => [sheath_phase2(ARM_RIGHT, prev, cur, w), Some(RANGED_STOW)],
            Some(_) => [Some(RANGED_STOW), sheath_phase2(ARM_LEFT, prev, cur, w)],
        },
        _ => [None, None],
    }
}

/// A ceremony arm crossing its `$SHL`/`$SHR` key, once per arm; `sound::sheathe` rings the slot's
/// item off it. A snap plays no clip and so is silent, as in the reference.
#[derive(Message, Clone, Copy)]
pub(crate) struct SheathSwapMessage {
    pub(crate) entity: Entity,
    /// The held slot whose model just moved: 0 mainhand, 1 offhand, 2 ranged.
    pub(crate) slot: u8,
    /// Whether this arm drew its weapon rather than putting it away.
    pub(crate) drawing: bool,
}

/// `AnimationData.dbc`'s rows, whose WeaponFlags drive the per-animation sheath reconcile; absent,
/// only the engaged draw and the remote server-byte pull apply.
#[derive(Resource)]
pub(crate) struct AnimData(pub(crate) benilla_formats::AnimDataCatalog);

/// Load `AnimationData.dbc` off the patch chain at startup.
pub(super) fn load_anim_data(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_anim_data_catalog(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            info!("anim: {} AnimationData policy rows", cat.len());
            commands.insert_resource(AnimData(cat));
        }
        Err(e) => warn!("anim: AnimationData failed to load: {e:#}"),
    }
}

/// Play an [`ArmLeg`] on one shoulder key-bone (`0x7367b0` right, `0x7368b0` left); `None` (no
/// clip or no arm key-bone) snaps it.
fn arm_leg(
    arm: usize,
    leg: ArmLeg,
    state: u8,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    clock: &AnimClock,
) -> Option<SheathArm> {
    let (right, left) = anims.pose.arm_bones?;
    let bone = if arm == ARM_RIGHT { right } else { left };
    let dir = resolved(anims, leg.clip, catalog);
    let clip_idx = anims.find_index(dir.id)?;
    let c = &anims.clips[clip_idx as usize];
    player.arm_bone(
        bone,
        clip_idx,
        c,
        ArmParams {
            requested_id: Some(leg.clip),
            dir_flags: dir.dir_flags,
            blend: true,
            looping: Some(false),
            ..ArmParams::default()
        },
        clock,
    );
    Some(SheathArm {
        bone,
        clip: clip_idx,
        swap_at: c
            .events
            .iter()
            .find(|e| matches!(&e.ident, b"$SHL" | b"$SHR"))
            .map(|e| e.time)
            .unwrap_or(c.duration * 0.5),
        drawing: leg.drawing,
        // A ranged state moves the ranged slot; otherwise the arm is the slot.
        slot: if state == 2 { 2 } else { arm as u8 },
        crossed: false,
    })
}

/// Start a requested ceremony's phase 1 ([`sheath_phase1`]); with no playable leg it all snaps.
#[allow(clippy::too_many_arguments)]
pub(super) fn start_sheath_ceremony(
    commands: &mut Commands,
    entity: Entity,
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    wielded: Option<&Wielded>,
    old_state: u8,
    new_state: u8,
    catalog: Option<&AnimDataCatalog>,
    clock: &AnimClock,
) {
    let w = wielded.copied().unwrap_or_default();
    let legs = sheath_phase1(old_state, new_state, &w);
    let mut arms: [Option<SheathArm>; 2] = [None, None];
    for (arm, leg) in legs.into_iter().enumerate() {
        let Some(leg) = leg else { continue };
        // A stow leg moves the old state's item; a draw leg, the new state's.
        let state = if leg.drawing { new_state } else { old_state };
        arms[arm] = arm_leg(arm, leg, state, player, anims, catalog, clock);
    }
    if arms.iter().any(Option::is_some) {
        let swap = SheathSwap {
            arms,
            prev: old_state,
        };
        commands.entity(entity).insert(VisualSheath([
            swap.arm_state(0, new_state),
            swap.arm_state(1, new_state),
        ]));
        drv.sheath_swap = Some(swap);
    }
}

/// Advance a ceremony: cross each arm's swap point, hand a finished stow to [`sheath_phase2`], and
/// drop [`VisualSheath`] once no arm has a leg left.
#[allow(clippy::too_many_arguments)]
pub(super) fn advance_sheath_ceremony(
    commands: &mut Commands,
    entity: Entity,
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    wielded: Option<&Wielded>,
    cur: u8,
    catalog: Option<&AnimDataCatalog>,
    clock: &AnimClock,
    swaps: &mut Vec<SheathSwapMessage>,
) {
    let Some(mut swap) = drv.sheath_swap.take() else {
        return;
    };
    let w = wielded.copied().unwrap_or_default();
    let prev = swap.prev;
    for arm in [ARM_RIGHT, ARM_LEFT] {
        let Some(leg) = &mut swap.arms[arm] else {
            continue;
        };
        // An arm bone lost to a model rebuild or cleared counts as finished.
        let (crossed, finished) = match player
            .bone(leg.bone)
            .filter(|s| s.current.clip == Some(leg.clip))
        {
            Some(s) => (
                s.current.sample_time_secs(clock.now_ms) >= leg.swap_at,
                s.current.is_finished(clock.now_ms),
            ),
            None => (true, true),
        };

        if crossed && !leg.crossed {
            leg.crossed = true;
            swaps.push(SheathSwapMessage {
                entity,
                slot: leg.slot,
                drawing: leg.drawing,
            });
        }
        if !finished {
            continue;
        }
        let (bone, drawing) = (leg.bone, leg.drawing);
        // Phase 2: a finished stow hands the arm to its drawer; a finished draw releases it to its
        // idle (`0x832840` with blend on).
        let next = (!drawing)
            .then(|| sheath_phase2(arm, prev, cur, &w))
            .flatten()
            .and_then(|next| arm_leg(arm, next, cur, player, anims, catalog, clock));
        if next.is_none() {
            player.clear_bone(bone, true, true, clock);
        }
        swap.arms[arm] = next;
    }
    if swap.arms.iter().any(Option::is_some) {
        commands.entity(entity).insert(VisualSheath([
            swap.arm_state(0, cur),
            swap.arm_state(1, cur),
        ]));
        drv.sheath_swap = Some(swap);
    } else {
        commands.entity(entity).remove::<VisualSheath>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SWORD: (u8, u8) = (2, 7);
    const SHIELD: (u8, u8) = (4, 6);

    /// Rows by id: each anim stands for its own BehaviorID.
    fn behaviors() -> AnimDataCatalog {
        AnimDataCatalog::from_rows([0u16, 16, 17, 20, 24, 25, 117, 118].map(|id| {
            let row = benilla_formats::AnimEntry {
                weapon_flags: 0,
                fallback: 0,
                flags: 0,
                behavior: id,
                tier: 0,
            };
            (id, row)
        }))
    }

    fn held(main: Option<(u8, u8)>, off: Option<(u8, u8)>, off_inv: u32) -> Wielded {
        Wielded {
            main,
            off,
            off_inv,
            ..Default::default()
        }
    }

    fn admit(w: &Wielded, anim: u16, cur: u8, requested: u8) -> Option<u8> {
        let catalog = behaviors();
        SheathGate {
            catalog: Some(&catalog),
            wielded: Some(w),
            class_flags: 0,
            never_sheathe: false,
        }
        .admit(Some(anim), cur, requested, false)
    }

    #[test]
    fn an_unarmed_anim_rewrites_the_request_by_what_is_held() {
        let sword = held(Some(SWORD), None, 0);
        for anim in [16, 20, 25, 117, 118] {
            assert_eq!(
                admit(&sword, anim, 1, 0),
                None,
                "anim {anim} keeps the sword"
            );
            assert_eq!(admit(&sword, anim, 0, 0), Some(1), "anim {anim} draws it");
        }
        assert_eq!(admit(&sword, 0, 1, 0), Some(0), "Stand rewrites nothing");
        // A shield counts, a holdable alone does not and cannot be drawn.
        let shield = held(None, Some(SHIELD), 14);
        assert_eq!(admit(&shield, 25, 1, 0), None);
        let holdable = held(None, Some((4, 0)), 23);
        assert_eq!(admit(&holdable, 25, 1, 0), Some(0));
        assert_eq!(admit(&holdable, 25, 1, 1), Some(0));
        assert_eq!(admit(&Wielded::default(), 25, 0, 1), None);
        // Ranged is left as asked.
        assert_eq!(admit(&sword, 25, 0, 2), Some(2));
        // A disarmed weapon is not held.
        let disarmed = Wielded {
            disarmed: true,
            ..sword
        };
        assert_eq!(admit(&disarmed, 25, 1, 0), Some(0));
    }

    #[test]
    fn a_combat_anim_is_unarmed_only_with_the_main_hand_empty() {
        let off = held(None, Some(SWORD), 22);
        let both = held(Some(SWORD), Some(SWORD), 22);
        for anim in [16, 17, 24] {
            assert_eq!(
                admit(&off, anim, 1, 0),
                None,
                "anim {anim}, empty main hand"
            );
        }
        for anim in [17, 24] {
            assert_eq!(admit(&both, anim, 1, 0), Some(0), "anim {anim}, armed");
        }
    }

    #[test]
    fn a_class_without_ranged_sheathing_is_refused_state_two_with_or_without_no_send() {
        let gate = SheathGate {
            catalog: None,
            wielded: None,
            class_flags: CLASS_FLAG_NO_RANGED_SHEATH,
            never_sheathe: false,
        };
        for no_send in [false, true] {
            assert_eq!(gate.admit(None, 1, 2, no_send), None);
            assert_eq!(gate.admit(None, 1, 0, no_send), Some(0));
        }
    }

    #[test]
    fn the_z_press_walks_melee_then_ranged_then_stowed() {
        const MELEE_AND_BOW: (bool, bool) = (true, true);
        const MELEE_ONLY: (bool, bool) = (true, false);
        const BOW_ONLY: (bool, bool) = (false, true);
        const EMPTY: (bool, bool) = (false, false);

        // Sword + bow: the full three-state walk, and round.
        assert_eq!(toggle_sheath_next(0, MELEE_AND_BOW), Some(1));
        assert_eq!(toggle_sheath_next(1, MELEE_AND_BOW), Some(2));
        assert_eq!(toggle_sheath_next(2, MELEE_AND_BOW), Some(0));

        // No ranged weapon: CUR 1 falls through to the stow.
        assert_eq!(toggle_sheath_next(0, MELEE_ONLY), Some(1));
        assert_eq!(toggle_sheath_next(1, MELEE_ONLY), Some(0));

        // Nothing in either hand: the draw goes straight to ranged.
        assert_eq!(toggle_sheath_next(0, BOW_ONLY), Some(2));
        assert_eq!(toggle_sheath_next(2, BOW_ONLY), Some(0));

        // Nothing worn: no call at all.
        assert_eq!(toggle_sheath_next(0, EMPTY), None);
        assert_eq!(toggle_sheath_next(1, EMPTY), Some(0));
        assert_eq!(toggle_sheath_next(2, EMPTY), Some(0));
    }

    /// Sword, shield and bow: sheath types 3 (hip, 90), 4 (back, 89) and 1 (back, 89).
    fn warrior() -> Wielded {
        Wielded {
            main: Some((2, 7)),   // one-handed sword
            off: Some((4, 6)),    // shield
            ranged: Some((2, 2)), // bow
            main_sheath: 3,
            off_sheath: 4,
            off_inv: 14,
            ranged_sheath: 1,
            ranged_inv: 0x0f,     // INVTYPE_RANGED, the left arm
            materials: [1, 6, 2], // metal sword, plate shield, wood bow (real 5875 values)
            sound_override: [None; 2],
            disarmed: false,
            disarm_offhand: false,
            disarm_ranged: false,
        }
    }

    const STOW_HIP: ArmLeg = ArmLeg {
        clip: 90,
        drawing: false,
    };
    const STOW_BACK: ArmLeg = ArmLeg {
        clip: 89,
        drawing: false,
    };
    const DRAW_HIP: ArmLeg = ArmLeg {
        clip: 90,
        drawing: true,
    };
    const DRAW_BACK: ArmLeg = ArmLeg {
        clip: 89,
        drawing: true,
    };

    #[test]
    fn a_full_pair_of_hands_stows_first_and_only_then_reaches_for_the_bow() {
        let w = warrior();

        // Phase 1 of melee → ranged: two stows, no draw.
        assert_eq!(sheath_phase1(1, 2, &w), [Some(STOW_HIP), Some(STOW_BACK)]);
        // Phase 2: the right arm is released to its idle; the left draws the bow.
        assert_eq!(sheath_phase2(ARM_RIGHT, 1, 2, &w), None);
        assert_eq!(sheath_phase2(ARM_LEFT, 1, 2, &w), Some(DRAW_BACK));

        // Back: the bow stows with a literal 89, the free right hand draws at once, and the shield
        // waits for phase 2.
        assert_eq!(sheath_phase1(2, 1, &w), [Some(DRAW_HIP), Some(STOW_BACK)]);
        assert_eq!(sheath_phase2(ARM_LEFT, 2, 1, &w), Some(DRAW_BACK));
    }

    #[test]
    fn drawing_from_stowed_is_a_single_movement() {
        let w = warrior();

        // 0 → 1 draws both hands at once; 0 → 2 puts the bow in the left and leaves the right out.
        assert_eq!(sheath_phase1(0, 1, &w), [Some(DRAW_HIP), Some(DRAW_BACK)]);
        assert_eq!(sheath_phase1(0, 2, &w), [None, Some(DRAW_BACK)]);
        // The drawers' `if (PREV == 0) return 0`: nothing deferred.
        for arm in [ARM_RIGHT, ARM_LEFT] {
            assert_eq!(sheath_phase2(arm, 0, 1, &w), None);
            assert_eq!(sheath_phase2(arm, 0, 2, &w), None);
        }

        // Stowing: phase 1 puts both away, and phase 2 finds nothing to draw for state 0.
        assert_eq!(sheath_phase1(1, 0, &w), [Some(STOW_HIP), Some(STOW_BACK)]);
        assert_eq!(sheath_phase1(2, 0, &w), [None, Some(STOW_BACK)]);
        for arm in [ARM_RIGHT, ARM_LEFT] {
            assert_eq!(sheath_phase2(arm, 1, 0, &w), None);
            assert_eq!(sheath_phase2(arm, 2, 0, &w), None);
        }
    }

    /// No offhand: the left arm draws during the right's stow.
    #[test]
    fn a_free_hand_draws_without_waiting() {
        let w = Wielded {
            off: None,
            ..warrior()
        };
        assert_eq!(sheath_phase1(1, 2, &w), [Some(STOW_HIP), Some(DRAW_BACK)]);

        // A gun sits on the right arm (`[+3] == 0x1a`): the mainhand stows, the gun's draw defers.
        let g = Wielded {
            ranged_inv: 0x1a,
            ..w
        };
        assert_eq!(sheath_phase1(1, 2, &g), [Some(STOW_HIP), None]);
        assert_eq!(sheath_phase2(ARM_RIGHT, 1, 2, &g), Some(DRAW_BACK));
    }
}
