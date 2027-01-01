//! Unit animation: a per-unit state machine that picks an `AnimationData.dbc` clip from movement
//! state (the gait by speed and flags, the stand-state and jump Specials; one-shots), cross-fades
//! into it, and plays a locomotion clip at `speed / sequence.moveSpeed`. A one-shot plays full-body
//! on a standing idle unit and on the SpineLow torso-masked overlay while moving, seated or
//! airborne in combat. Death overrides everything.

use std::time::Instant;

use benilla_assets::{AnimClip, ModelAnimations};
use benilla_formats::AnimDataCatalog;
use bevy::prelude::*;

use benilla_assets::AssetSet;

/// The move events that re-pick the base (`0x73ed10`).
pub(crate) mod move_event;
/// The pure selection logic: the tables, the gait, swing and ready picks, the rate math.
pub(crate) mod select;
pub(crate) use select::{
    ease_strafe_yaw, ease_swim_pitch, ease_swim_roll, move_flags, smoothed_swim_rotation,
    strafe_body_offset, swim_body_rotation, AirState, FallStart, MovementState,
};
pub(crate) use select::{walks, DEFAULT_WALK_SPEED};
use select::{Mode, Special};

/// The strafe body counter-twist, composed onto SpineLow and Head after animation.
mod twist;
pub(crate) use twist::{wrap_pi, BodyTwist};

/// The wheel spin, composed onto the wheel key bones (27-34) as the unit drives.
mod wheels;
pub(crate) use wheels::Wheels;

/// Parks an off-frustum rig's pose while its clocks run; the keys follow the scene's culls, not
/// the park.
mod lod;

/// Wielded `(item class, subclass)` per hand as worn (the weapon getter's worn read, what the
/// paperdoll shows); behaviour reads `armed_main`/`armed_off`, which apply the disarm ladder.
#[derive(Component, Clone, Copy, Default, PartialEq, Eq)]
#[component(storage = "SparseSet")]
pub(crate) struct Wielded {
    pub(crate) main: Option<(u8, u8)>,
    pub(crate) off: Option<(u8, u8)>,
    /// The ranged-slot item's `(class, subclass)`, the auto-repeat idle's selector.
    pub(crate) ranged: Option<(u8, u8)>,
    /// The hand items' sheath types (0 none, 1 back 2H, 2 back staff, 3 hip, 4 shield); each picks
    /// its arm's draw/stow clip, HipSheath 90 for types 3 and 7, else Sheath 89.
    pub(crate) main_sheath: u8,
    pub(crate) off_sheath: u8,
    /// The ranged sheath type: it picks the draw clip, but the stow is always Sheath 89.
    pub(crate) ranged_sheath: u8,
    /// The off-hand `InventoryType` (0 when empty), which the setter's unarmed rewrite reads.
    pub(crate) off_inv: u32,
    /// The ranged `InventoryType` (0 when empty): `0x1a` and `0x19` draw with the right arm,
    /// anything else (`0x0f`, a bow) with the left.
    pub(crate) ranged_inv: u32,
    /// Each held slot's `Material` (main, off, ranged), the draw/stow sound's only key; off the
    /// wire, since the weapon class does not determine it.
    pub(crate) materials: [u8; 3],
    /// Each melee hand's sound override (main, off): the weapon subclass its hit and clang sound
    /// as (`0x4d068a`, `0x4d056a`), `None` for its own.
    pub(crate) sound_override: [Option<u8>; 2],
    /// `UNIT_FIELD_FLAGS & UNIT_FLAG_DISARMED`, replicated for every unit; the reference reads it
    /// inside the weapon getter (`[[unit+0x110]+0xa0] & 0x200000`), for creatures as for players.
    pub(crate) disarmed: bool,
    /// `UNIT_FIELD_FLAGS_2`'s off-hand and ranged disarm bits, read by the same weapon getter.
    pub(crate) disarm_offhand: bool,
    pub(crate) disarm_ranged: bool,
}

/// `UNIT_FIELD_FLAGS` bit 21 (vmangos `UnitDefines.h:566`), tested inside the weapon getter, the
/// player's and the unit's alike.
pub(crate) const UNIT_FLAG_DISARMED: u32 = 0x0020_0000;
/// `UNIT_FIELD_FLAGS_2` bit 7: disarm the off hand without testing for a weapon.
pub(crate) const UNIT_FLAG2_DISARM_OFFHAND: u32 = 0x0000_0080;
/// `UNIT_FIELD_FLAGS_2` bit 10: disarm the ranged hand.
pub(crate) const UNIT_FLAG2_DISARM_RANGED: u32 = 0x0000_0400;

/// `ItemClass` 2, weapon: the disarm ladder's whole test, so a shield is never the hand it hides.
pub(crate) const ITEM_CLASS_WEAPON: u8 = 2;

/// The disarm test (`0x718fc0`) for melee `hand` (0 main, 1 off) over the hands' item classes:
/// under `UNIT_FLAG_DISARMED` the main hand if it holds a weapon, else the off hand if it does;
/// the off hand also under `UNIT_FIELD_FLAGS_2 & 0x80` with no weapon test (`0x719038`). Hand 2
/// is never disarmed here (`0x718fc8`); the weapon getter tests its own flag.
pub(crate) fn hand_disarmed(
    hand: usize,
    disarmed: bool,
    disarm_offhand: bool,
    main_class: Option<u8>,
    off_class: Option<u8>,
) -> bool {
    let main_weapon = main_class == Some(ITEM_CLASS_WEAPON);
    match hand {
        0 => disarmed && main_weapon,
        1 => (disarmed && !main_weapon && off_class == Some(ITEM_CLASS_WEAPON)) || disarm_offhand,
        _ => false,
    }
}

impl Wielded {
    /// The held slots (main, off, ranged) the weapon getter reads as empty (`0x71f440`): the
    /// melee hands by [`hand_disarmed`], ranged by `UNIT_FIELD_FLAGS_2 & 0x400`.
    pub(crate) fn disarmed_hands(&self) -> [bool; 3] {
        let hand = |h| {
            hand_disarmed(
                h,
                self.disarmed,
                self.disarm_offhand,
                self.main.map(|(c, _)| c),
                self.off.map(|(c, _)| c),
            )
        };
        [hand(0), hand(1), self.disarm_ranged]
    }

    /// The main hand as the weapon getter's held read sees it, read by the swing, the Ready idle,
    /// the parry table, the sheath machine and the swing sound.
    pub(crate) fn armed_main(&self) -> Option<(u8, u8)> {
        self.main.filter(|_| !self.disarmed_hands()[0])
    }

    /// The off hand as the weapon getter's held read sees it.
    pub(crate) fn armed_off(&self) -> Option<(u8, u8)> {
        self.off.filter(|_| !self.disarmed_hands()[1])
    }

    /// The ranged hand as the weapon getter's held read sees it.
    pub(crate) fn armed_ranged(&self) -> Option<(u8, u8)> {
        self.ranged.filter(|_| !self.disarm_ranged)
    }
}

/// Auto-attacking (`SMSG_ATTACKSTART` to `ATTACKSTOP`), holding the target guid, the reference's
/// `[+0xa20]` (`0x71afb0`): the Ready idle gates on it, not on sheath; the reference's reach check
/// reads it.
#[derive(Component)]
pub(crate) struct Engaged(pub(crate) u64);

/// The local player's auto-repeat is armed: the reference's `[+0xa38] & 0x200`, set only by the
/// local cast-send; with the ranged sheath drawn a standing unit idles on the Load clip. Cleared
/// by the auto-repeat cancel, and by `SMSG_CANCEL_AUTO_REPEAT` for the unit it names. A remote shooter plays LoadBow once
/// at its `SMSG_SPELL_START` (`CastHold`), then the fire clip per GO; the reference holds HoldBow
/// (109) from the end of the Load until the first GO.
#[derive(Component)]
pub(crate) struct AutoRepeatArmed;

/// The ranged weapon-visual hold, `[+0xa38] & 0x400`, set for any caster whose ranged visual plays;
/// cleared by a non-ranged visual, the local cancel, melee attack-start or a spline move, never by
/// a sheath change or volley end. It gates nothing here: the reference re-arms the Hold at each
/// completion while it holds, ours loops the Hold once armed. It is no entry into the drawn idle:
/// read as one, it leaves a shooter aiming after a single Serpent Sting.
#[derive(Component)]
pub(crate) struct RangedHold;

/// The displayed nocked ammo, the reference's `[+0xd28]`/`[+0xd2c]` (the ammo display update): an
/// `ItemDisplayInfo` model at HandArrow (35), bow only, set per shot from the `SMSG_SPELL_START`
/// ammo tail. Removed by the un-nock: the local cancel, leaving the ranged sheath, or a weapon
/// change.
#[derive(Component, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NockedAmmo {
    /// Never 0: an id-0 refresh removes the component.
    pub(crate) display_id: u32,
}

/// The nock latch, the unit's `[+0xa38] & 0x4000`: set at `$BWP` (`0x75667a`), cleared at `$BWR`
/// and on un-nock (`0x72afe3`); its edges attach and detach the arrow model.
#[derive(Component)]
#[component(
    on_insert = crate::units::entities::show_nocked_ammo,
    on_remove = crate::units::entities::hide_nocked_ammo
)]
pub(crate) struct NockLatch;

/// `$BWP` latches a unit with `NockedAmmo` cached (`0x75667a`), `$BWR` clears, inside the scene
/// walk's key handlers ([`UnitKeyHandlers`]), so the arrow changes in the frame the key fires.
pub(crate) fn drive_nock_latch(
    mut events: MessageReader<AnimSoundEvent>,
    nocked: Query<Has<NockedAmmo>>,
    mut commands: Commands,
) {
    for ev in events.read() {
        match &ev.ident {
            b"$BWP" if nocked.get(ev.entity) == Ok(true) => {
                // `try_insert`: the unit may be despawned by the time the commands apply.
                commands.entity(ev.entity).try_insert(NockLatch);
            }
            b"$BWR" => {
                if let Ok(mut e) = commands.get_entity(ev.entity) {
                    e.remove::<NockLatch>();
                }
            }
            _ => {}
        }
    }
}

/// The one local auto-repeat cancel (`0x807560`): the send, the ranged mode's end, the repeating
/// spell's pending records (`0x806440`), then the repeat's clear and stop; the sheath stays drawn.
pub(crate) fn cancel_auto_repeat_local(
    entity: Option<Entity>,
    auto_repeat: &mut crate::spell::AutoRepeatActive,
    commands: &mut Commands,
    net: &benilla_session::net::NetCommands,
    sink: &mut dyn crate::windows::action::signals::SignalSink,
) {
    let _ = crate::spell::press_cancel_auto_repeat(
        true,
        entity,
        auto_repeat,
        commands,
        Some(net),
        sink,
    );
}

/// The cancel without its send, the server-ordered form (`0x807560` with argument 0): `false`, and
/// nothing touched, when no auto-repeat runs.
pub(crate) fn clear_auto_repeat(
    entity: Option<Entity>,
    auto_repeat: &mut crate::spell::AutoRepeatActive,
    commands: &mut Commands,
    sink: &mut dyn crate::windows::action::signals::SignalSink,
) -> bool {
    crate::spell::press_cancel_auto_repeat(false, entity, auto_repeat, commands, None, sink)
}

/// A unit's ranged mode ends (`0x72afe0`), with its auto-repeat bit (`0x72d187`): the nock latch
/// and the nocked ammo model drop.
pub(crate) fn end_ranged_mode(entity: Entity, commands: &mut Commands) {
    commands
        .entity(entity)
        .try_remove::<(AutoRepeatArmed, NockedAmmo, NockLatch)>();
}

/// The dismount ahead of a mounted swing, loot or use (`0x51a230`, `0x7412e0`): nothing on foot,
/// held for passengers or on a taxi. Whether it sent; the sender then queues the copy's drop
/// ([`crate::units::entities::queue_drop_own_mount`]), the local dismount's tail.
#[must_use]
pub(crate) fn dismount_first(
    own: &benilla_session::net::ObjectStore,
    net: &benilla_session::net::NetCommands,
) -> bool {
    if own.0.unit_is_mounted() && own.0.unit_flags() & crate::player::UNIT_FLAG_TAXI_FLIGHT == 0 {
        debug!("dismounts first (CMSG_CANCEL_MOUNT_AURA)");
        let _ = net
            .0
            .send(benilla_session::net::ClientCommand::CancelMountAura);
        return true;
    }
    false
}

/// Our player's swing-sent target, `[unit+0xa20]`: written at the melee enter's swing send
/// (`0x6e281e` -> `0x98e540`), cleared by `SMSG_ATTACKSTOP` (`0x75677c`) and our death
/// (`0x729241`). The melee test (`0x71af90`) reads it.
#[derive(Component, Clone, Copy, Debug)]
pub(crate) struct AttackSent;

/// Our player's attack block past its attack-sent guid: the swing-sent flag `[+0xa28]` and the
/// stop flag `[+0xa2c]`.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SwingFlags {
    /// `[+0xa28]`: set with the swing send (`0x98e54e`), cleared by our `SMSG_ATTACKSTART`
    /// (`0x755009`), our own round (`0x7568fe`), `SMSG_ATTACKSTOP` (`0x756788`) and our death
    /// (`0x72924d`).
    pub(crate) sent: bool,
    /// `[+0xa2c]`: set by the attack stop (`0x755a26`), cleared only by `SMSG_ATTACKSTOP` (`0x75678e`),
    /// our death (`0x729253`) and the constructor (`0x73f87c`).
    pub(crate) stop: bool,
}

impl SwingFlags {
    /// The swing send's gate (`0x6e27b5`-`0x6e27d2`): a stop went out, or no swing is sent
    /// (`attacking`, the attack-sent guid `[+0xa20]`) and the swing-sent flag is clear.
    pub(crate) fn swing_goes(self, attacking: bool) -> bool {
        self.stop || (!attacking && !self.sent)
    }
}

/// What the melee enter (`0x6e2610`) reads of us besides its target, as its caller sees it now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MeleeRead {
    /// The attack-target test (`0x71af90`): the attack-sent guid `[+0xa20]`.
    pub(crate) attacking: bool,
    /// Our flags, read where the caller does not hold them to write.
    pub(crate) seen: SwingFlags,
    /// A combat start interrupts our cast (`0x8038f0`).
    pub(crate) cast_skip: bool,
    /// A cast of a ranged spell is pending, which the enter cancels first (`0x806550`).
    pub(crate) ranged_cast: bool,
}

#[cfg(test)]
impl MeleeRead {
    /// The attack-target test alone, no flag set and no cast running.
    pub(crate) fn attacking(attacking: bool) -> Self {
        Self {
            attacking,
            ..Self::default()
        }
    }
}

/// Write our [`SwingFlags`]: in place when the caller holds them, else once its commands apply.
fn write_swing(
    swing: Option<&mut SwingFlags>,
    ecs: &mut Commands,
    write: impl FnOnce(&mut SwingFlags) + Send + 'static,
) {
    match swing {
        Some(flags) => write(flags),
        None => ecs.queue(move |world: &mut World| {
            if let Some(mut flags) = world.get_resource_mut::<SwingFlags>() {
                write(&mut flags);
            }
        }),
    }
}

/// The melee leave (`0x6d5f70`): with `gate`, its callers' test (`0x6d5f8c`-`0x6d5f9c`, the same in
/// the teardown at `0x6e167c`-`0x6e168c`: the attack-target test `0x71af90` or the swing-sent flag
/// `[+0xa28]`), the attack stop (`0x7559e0`): `CMSG_ATTACKSTOP` and the stop flag (`0x755a26`), then
/// the queued-cast cancel (`0x806480`) drops a queued on-next-swing spell with `CMSG_CANCEL_CAST`,
/// which is why Auto Shot darkens a Raptor Strike ring. `Engaged` stays until the
/// `SMSG_ATTACKSTOP` echo. The combat mode stays: [`set_combat_mode_local`] leaves it.
pub(crate) fn stop_attack_local(
    gate: bool,
    swing: Option<&mut SwingFlags>,
    ecs: &mut Commands,
    queued_melee: &mut crate::spell::QueuedMeleeSpell,
    net: &benilla_session::net::NetCommands,
) {
    if !gate {
        // Nothing sent: a queued strike survives.
        return;
    }
    let _ = net.0.send(benilla_session::net::ClientCommand::AttackStop);
    write_swing(swing, ecs, |f| f.stop = true);
    if let (Some(spell_id), Some(count)) = (queued_melee.current(), queued_melee.count()) {
        // The queued strike's record names its own count (`0x8062de`).
        let _ = net
            .0
            .send(benilla_session::net::ClientCommand::CancelCast { spell_id, count });
        queued_melee.clear_if(spell_id);
    }
}

/// The combat-mode teardown (`0x6e1660`): the melee leave's stop under `gate` (`0x6e167a`-`0x6e1695`),
/// then the auto-ranged combat mode's end ([`crate::spell::auto_combat::leave_mode`]). `modal` is
/// the auto-ranged spell `0x6d71e0` answers now.
#[allow(clippy::too_many_arguments)]
pub(crate) fn set_combat_mode_local(
    gate: bool,
    swing: Option<&mut SwingFlags>,
    modal: Option<u32>,
    entity: Option<Entity>,
    queued_melee: &mut crate::spell::QueuedMeleeSpell,
    auto_repeat: &mut crate::spell::AutoRepeatActive,
    ecs: &mut Commands,
    net: &benilla_session::net::NetCommands,
    sink: &mut dyn crate::windows::action::signals::SignalSink,
) {
    stop_attack_local(gate, swing, ecs, queued_melee, net);
    crate::spell::auto_combat::leave_mode(modal, entity, auto_repeat, ecs, net, sink);
}

/// The combat-mode enter (`0x6e4950`). With an auto-ranged spell (`modal`, `0x6e4995`-`0x6e49a3`)
/// it takes the auto-ranged path (`0x6e4a94` -> `0x6e4aa7`): no stand, swing or sheath here, its
/// idle handler decides each frame ([`crate::spell::auto_combat::enter`]); `queue_ranged` is the
/// attack icon's target-changed flag. Else the melee enter (`0x6e4a99` -> `0x6e2610`): past the
/// stand, a cast a combat start interrupts ends it with no swing sent (`0x6e2797`-`0x6e27af`); the
/// swing send is gated by [`SwingFlags::swing_goes`] on the attack-target test (`0x71af90`), our
/// flags read from `swing` when held, else `read.seen`. The tail, melee sheath snap, the
/// auto-ranged spell's clear, the auto-repeat cancel and the auto-ranged reason's clear, runs past
/// the cast test, so melee and auto-shot are exclusive. Callers own the entry checks: the
/// attackability walk and the world gate.
#[allow(clippy::too_many_arguments)]
pub(crate) fn start_attack_local(
    entity: Entity,
    target: u64,
    read: MeleeRead,
    swing: Option<&mut SwingFlags>,
    modal: Option<u32>,
    queue_ranged: bool,
    auto_repeat: &mut crate::spell::AutoRepeatActive,
    sheath: &mut MessageWriter<SheathRequest>,
    commands: &mut Commands,
    net: &benilla_session::net::NetCommands,
    sink: &mut dyn crate::windows::action::signals::SignalSink,
) {
    if modal.is_some() {
        commands.queue(move |world: &mut World| {
            crate::spell::auto_combat::enter(world, target, queue_ranged);
        });
        return;
    }
    // Pending ranged casts are cancelled ahead of the stand (`0x6e2759`), and the rest of the enter reads the list after that.
    if read.ranged_cast {
        commands.queue(move |world: &mut World| {
            // The cancel's handlers run before the enter continues, as `0x806200` fires them inside `0x806550`.
            crate::ui_host::script_calls::in_call_step(world, |world| {
                crate::spell::cancel_ranged_casts(world);
            });
            crate::spell::auto_combat::enter_melee(world, entity, target);
        });
        return;
    }
    // Starting an attack stands you up, after the attackability check but before the range logic
    // and the already-attacking skip, so a re-issued or out-of-reach attack stands you too.
    commands.write_message(crate::player::StandStateRequest { state: 0 });
    // Our cast a combat start interrupts, with no swing sent, ends the enter here (`0x6e2797`-`0x6e27af`).
    if read.cast_skip && !read.attacking {
        return;
    }
    if swing
        .as_deref()
        .copied()
        .unwrap_or(read.seen)
        .swing_goes(read.attacking)
    {
        let _ = net
            .0
            .send(benilla_session::net::ClientCommand::AttackSwing { guid: target });
        // The swing-sent target and flag (`0x6e281e` -> `0x98e540`).
        commands.entity(entity).try_insert(AttackSent);
        write_swing(swing, commands, |f| f.sent = true);
    }
    // Idempotent, matching the reference's unconditional call.
    sheath.write(SheathRequest { entity, state: 1 });
    // The auto-ranged spell's clear (`0x6e283a`), our running cast's interrupt (`0x6e2853`), then
    // the auto-repeat cancel (`0x6e285a`).
    auto_repeat.set_ranged(None, sink);
    commands.queue(move |world: &mut World| {
        if world.get::<Casting>(entity).is_some() {
            crate::ui_host::script_calls::in_call_step(
                world,
                crate::player::cast_track::interrupted,
            );
        }
    });
    cancel_auto_repeat_local(Some(entity), auto_repeat, commands, net, sink);
    // The auto-ranged reason's clear (`0x6e2862` -> `0x7fe190`).
    commands.queue(|world: &mut World| {
        if let Some(mut last) = world.get_resource_mut::<crate::windows::action::LastFailure>() {
            last.clear_auto_ranged_reason();
        }
    });
    // Its tail re-picks our base (`0x6e286d`).
    commands.queue(move |world: &mut World| RepickBy::ENTER.stamp(world, entity));
}

/// The attack icon (`0x72c2b0`), the Attack pseudo-spell: in combat mode (`in_mode`, the melee test
/// `0x5140e0`: the auto-ranged mode's bit or attacking) the teardown (`0x72c3f3` -> `0x6e1660`),
/// else the combat-mode enter at `target` (`0x72c406`), `queue_ranged` when the icon's pick moved
/// the selection (`0x72c2f0`-`0x72c2fa`). Only the enter cancels auto-repeat, so toggling melee
/// off leaves Auto Shot running. The stop arm's world gate is not modelled. `read` is what the
/// enter reads; the teardown stops on the attack-target test or the swing-sent flag
/// (`0x6e167c`-`0x6e168c`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn toggle_attack_local(
    entity: Entity,
    target: u64,
    read: MeleeRead,
    in_mode: bool,
    swing: Option<&mut SwingFlags>,
    modal: Option<u32>,
    queue_ranged: bool,
    queued_melee: &mut crate::spell::QueuedMeleeSpell,
    auto_repeat: &mut crate::spell::AutoRepeatActive,
    sheath: &mut MessageWriter<SheathRequest>,
    commands: &mut Commands,
    net: &benilla_session::net::NetCommands,
    sink: &mut dyn crate::windows::action::signals::SignalSink,
) {
    if in_mode {
        let sent = swing.as_deref().copied().unwrap_or(read.seen).sent;
        set_combat_mode_local(
            read.attacking || sent,
            swing,
            modal,
            Some(entity),
            queued_melee,
            auto_repeat,
            commands,
            net,
            sink,
        );
    } else {
        start_attack_local(
            entity,
            target,
            read,
            swing,
            modal,
            queue_ranged,
            auto_repeat,
            sheath,
            commands,
            net,
            sink,
        );
    }
}

/// The attack seams' write set as one param, for the selection writers that run the reference's
/// stop, select, re-swing, and the loot its teardown closes.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct AttackSeam<'w, 's> {
    pub(crate) net: Res<'w, benilla_session::net::NetCommands>,
    /// The cast records' count, which a cast sent from here takes (`0x8050dc`); a harness without the spell plugin has none.
    pub(crate) pending: Option<ResMut<'w, crate::spell::PendingCast>>,
    pub(crate) queued_melee: ResMut<'w, crate::spell::QueuedMeleeSpell>,
    pub(crate) auto_repeat: ResMut<'w, crate::spell::AutoRepeatActive>,
    pub(crate) sheath: MessageWriter<'w, SheathRequest>,
    pub(crate) ecs: Commands<'w, 's>,
    /// Our own entity.
    pub(crate) me: Query<'w, 's, Entity, With<benilla_session::net::SelfPlayer>>,
    /// The open loot, which the selection teardown closes when it loots the outgoing target.
    pub(crate) loot: ResMut<'w, crate::windows::loot::LootState>,
    /// The loot latch: the teardown's close drops it, and the right-click loot legs arm it.
    pub(crate) loot_latch: ResMut<'w, crate::windows::loot::LootLatch>,
    /// `stopAutoAttackOnTargetChange`; a harness without it reads the default, off.
    pub(crate) stop_on_change: Option<Res<'w, crate::target::StopAttackOnTargetChange>>,
    /// The setter's rest held for its tail; a harness without it runs the rest at the commit.
    pub(crate) setter_rest: Option<ResMut<'w, crate::target::SetterRestHold>>,
    /// The auto-ranged spell the combat-mode enter and teardown read (`0x6d71e0`).
    pub(crate) modal: crate::spell::auto_combat::ModalNextSpell<'w>,
    /// The combat-mode bits (`[player+0x1858]`); a harness without them reads none set.
    pub(crate) mode: Option<Res<'w, crate::spell::auto_combat::CombatModeFlags>>,
    /// Our swing-sent and stop flags (`[+0xa28]`, `[+0xa2c]`); a harness without them reads none set.
    pub(crate) swing: Option<ResMut<'w, SwingFlags>>,
    /// The server's attack start on us and our swing sent: the attack-sent guid `[+0xa20]`.
    attack: Query<'w, 's, (Has<Engaged>, Has<AttackSent>), With<benilla_session::net::SelfPlayer>>,
    /// The spell rows and our channel the enter's cast test reads (`0x8038f0`).
    spells: Option<Res<'w, crate::windows::action::Spells>>,
    own: Query<
        'w,
        's,
        &'static benilla_session::net::ObjectStore,
        With<benilla_session::net::SelfPlayer>,
    >,
    /// `TargetLastEnemy`'s memory (`[0xbd07c0]`), stamped inside the setter (`0x524de5`).
    pub(crate) last_enemy: Option<ResMut<'w, crate::target::LastEnemy>>,
    /// `TargetLastFriend`'s memory (`[0xbd07c8]`), stamped inside the setter (`0x524e03`).
    pub(crate) last_friend: Option<ResMut<'w, crate::target::LastFriend>>,
    /// The pet bar the old target's clear stops a possessed unit through (`0x5242c4`).
    pub(crate) pet: crate::windows::pet::ClearedPet<'w, 's>,
}

impl AttackSeam<'_, '_> {
    /// The selection teardown's loot close: a window looting the outgoing selection closes as
    /// `CloseLoot` does, its release ahead of anything the new selection sends. The close's
    /// dead-unit deselect targets the selection already being torn down, so none is asked; the
    /// reference's nested teardown there also sends a `CMSG_SET_SELECTION` 0, which this does not.
    pub(crate) fn close_loot_on(
        &mut self,
        outgoing: u64,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) {
        if self.loot.source() == Some(outgoing) {
            debug!("target: the selection teardown closes the loot on {outgoing:#x}");
            crate::windows::loot::close_interaction(
                &mut self.loot,
                &mut self.loot_latch,
                &self.net,
                true,
                sink,
            );
        }
    }

    /// The old target's clear past its loot (`0x5241b0`): the combat-mode teardown, for any held
    /// target, attacking or not (`0x5242b4`; its stop gates itself, `0x6e167c`-`0x6e168c`, and the
    /// auto-ranged mode ends), the real StopAttack, which also un-queues a next-swing strike; then
    /// the possessed unit called off (`0x5242c4`).
    pub(crate) fn clear_old_target(
        &mut self,
        engaged: bool,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) {
        self.stop(engaged, sink);
        self.pet.stop(&self.net);
    }

    /// Whether a new target stops the attack instead of swinging on (`0x524f59`).
    pub(crate) fn stops_on_target_change(&self) -> bool {
        self.stop_on_change.as_deref().is_some_and(|s| s.0)
    }

    /// The auto-repeat cancel (`0x807560`), its stop fired into `sink`.
    pub(crate) fn cancel_auto_repeat(
        &mut self,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) {
        let me = self.me.single().ok();
        cancel_auto_repeat_local(
            me,
            self.auto_repeat.as_mut(),
            &mut self.ecs,
            &self.net,
            sink,
        );
    }

    /// The melee leave's gate (`0x6d5f8c`-`0x6d5f9c`): the attack-target test or the swing-sent flag.
    pub(crate) fn melee_leave_gate(&self) -> bool {
        let (engaged, sent) = self.attack.single().unwrap_or((false, false));
        engaged || sent || self.swing.as_deref().is_some_and(|s| s.sent)
    }

    /// The setter's targeting-cursor leg (`0x524ce9`): the cursor's click on the held unit, run as the held step returns ([`crate::target::hold_setter_rest`]); with no step held there is no cursor to click.
    pub(crate) fn cursor_click(&mut self, entity: Entity, guid: u64) {
        if let Some(hold) = self.setter_rest.as_deref_mut().filter(|h| h.held) {
            hold.cursor_click = Some((entity, guid));
        }
    }

    /// The setter's rest: held for the step's tail ([`crate::target::hold_setter_rest`]), else run
    /// now at `at`, the object at the selection with its attack check; true when it swung.
    pub(crate) fn setter_rest(
        &mut self,
        rest: crate::target::SetterRest,
        at: Option<(u64, bool)>,
        engaged: bool,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) -> bool {
        if let Some(hold) = self.setter_rest.as_deref_mut().filter(|h| h.held) {
            debug_assert!(hold.rest.is_none(), "a held step holds one setter rest");
            hold.rest = Some(rest);
            return false;
        }
        self.run_setter_rest(rest, at, engaged, sink)
    }

    /// The setter's rest: the CVar read now (`0x524f59`), on the auto-repeat cancel (`0x524f76`),
    /// off and in melee the combat enter at the selection's object `at` (`0x524f98`); true when it
    /// swung.
    pub(crate) fn run_setter_rest(
        &mut self,
        rest: crate::target::SetterRest,
        at: Option<(u64, bool)>,
        engaged: bool,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) -> bool {
        if self.stops_on_target_change() {
            self.cancel_auto_repeat(sink);
            return false;
        }
        let Some((guid, attackable)) = at.filter(|_| rest.melee) else {
            return false;
        };
        self.enter(guid, attackable, engaged, sink)
    }

    /// The combat-mode enter (`0x6e4950`) at a held object, `attackable` its attack check
    /// (`0x729a70`): the auto-ranged path checks it itself (`0x6e4b0f`); the melee enter's refusal
    /// tears the mode down when attacking (`0x6e26a8`-`0x6e26c2`), else does nothing. True when it
    /// went on to the swing.
    pub(crate) fn enter(
        &mut self,
        guid: u64,
        attackable: bool,
        engaged: bool,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) -> bool {
        if self.modal.get().is_none() && !attackable {
            if self.attacking(engaged) {
                self.stop(engaged, sink);
            }
            return false;
        }
        self.start(guid, engaged, sink);
        true
    }

    /// Whether the auto-ranged combat mode's bit is set (`[player+0x1858] & 2`), half of the melee
    /// test `0x5140e0`.
    pub(crate) fn in_auto_mode(&self) -> bool {
        self.mode.as_deref().is_some_and(|m| m.auto())
    }

    /// The attack-target test (`0x71af90`), the attack-sent guid `[+0xa20]`: written by the server's
    /// attack start (`0x754ff0`; `engaged`, or our `Engaged`) and our swing send (`0x98e540`).
    pub(crate) fn attacking(&self, engaged: bool) -> bool {
        engaged
            || self.swing.as_deref().is_some_and(|f| f.sent)
            || self.attack.single().is_ok_and(|(e, sent)| e || sent)
    }

    /// What the melee enter reads of us now: the attack-target test, and whether a combat start
    /// interrupts our cast (`0x8038f0`).
    pub(crate) fn melee_read(&self, engaged: bool) -> MeleeRead {
        let channel = self.own.single().map_or(0, |s| s.0.unit_channel_spell());
        MeleeRead {
            attacking: self.attacking(engaged),
            seen: self.swing.as_deref().copied().unwrap_or_default(),
            cast_skip: crate::spell::cast_interrupted_by_combat(
                self.pending.as_deref(),
                channel,
                self.spells.as_deref(),
            ),
            ranged_cast: crate::spell::ranged_cast_pending(
                self.pending.as_deref(),
                self.spells.as_deref(),
            ),
        }
    }

    /// The melee test (`0x5140e0`): the auto-ranged mode's bit, else [`Self::attacking`].
    pub(crate) fn in_melee(&self, engaged: bool) -> bool {
        self.in_auto_mode() || self.attacking(engaged)
    }

    /// The combat-mode teardown (`0x6e1660`), its stop gated on the attack-target test or the
    /// swing-sent flag (`0x6e167c`-`0x6e168c`), its signals fired into `sink`.
    pub(crate) fn stop(
        &mut self,
        engaged: bool,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) {
        let me = self.me.single().ok();
        let gate = self.attacking(engaged);
        set_combat_mode_local(
            gate,
            self.swing.as_deref_mut(),
            self.modal.get(),
            me,
            self.queued_melee.as_mut(),
            self.auto_repeat.as_mut(),
            &mut self.ecs,
            &self.net,
            sink,
        );
    }

    /// The combat-mode enter (`0x6e4950`); a no-op before our own entity streams in. The swing
    /// reads the attack-target test and our flags now (`0x6e27b5`-`0x6e27d2`); its auto-repeat
    /// cancel fires into `sink`.
    pub(crate) fn start(
        &mut self,
        target: u64,
        engaged: bool,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
    ) {
        let Ok(e) = self.me.single() else { return };
        let read = self.melee_read(engaged);
        start_attack_local(
            e,
            target,
            read,
            self.swing.as_deref_mut(),
            self.modal.get(),
            false,
            self.auto_repeat.as_mut(),
            &mut self.sheath,
            &mut self.ecs,
            &self.net,
            sink,
        );
    }
}

/// The unit's cast state (`+0xa60`): set by a start (`0x805330`), cleared by its spell and count's
/// end (`0x7fed81`).
#[derive(Component, Clone, Copy)]
#[component(storage = "SparseSet")]
pub(crate) struct Casting {
    pub(crate) spell_id: u32,
    /// The start's `castCount`, which an interrupt must match (`0x72ed80`).
    pub(crate) cast_count: u8,
    #[allow(dead_code)]
    pub(crate) until: Option<Instant>,
    /// Its pending cast is still listed, which `IsCurrentSpell` tests (`0x805f30`).
    pub(crate) listed: bool,
    /// Set at the send, before the server's start: its pending cast's hidden byte (`0x805344`).
    pub(crate) hidden: bool,
}

impl Casting {
    /// Whether an end of this spell and count ends the state (`0x7fed81`); a sent state keeps no count, so it matches by spell.
    pub(crate) fn ended_by(&self, spell_id: u32, cast_count: u8) -> bool {
        self.spell_id == spell_id && (self.hidden || self.cast_count == cast_count)
    }
}

/// The reference's animation play order: handlers run in packet order and the later play wins
/// bone 0. benilla's swing and cast pipelines are separate streams, so each animation-bearing
/// message carries a stamp (the wire in packet order, scene-time emitters when they fire), and the
/// driver resolves a same-frame collision by the highest.
#[derive(Resource, Default)]
pub(crate) struct PlaySeq(u64);

impl PlaySeq {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

/// The [`PlaySeq`] stamps of the unit's last re-picks of the base (`0x73ac30`) by what called them,
/// 0 for none, which order each among the frame's kit plays.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct RepickCue {
    /// The stand state's write, whose handler picks only on a change (`0x73f0d1`).
    pub(crate) stand: u64,
    /// A handler that picks whatever the state is now.
    pub(crate) always: u64,
    /// Our melee enter, whose flag `0x40` spares a running swing (`0x6e286d`, `0x71e0ff`).
    pub(crate) enter: u64,
    /// The interact target's set to the unit or its clear (`0x51fdaf`, `0x518db0`).
    pub(crate) interact: u64,
}

/// What of a unit's change re-picks its base.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct RepickBy {
    pub(crate) stand: bool,
    pub(crate) always: bool,
    pub(crate) enter: bool,
    pub(crate) interact: bool,
}

impl RepickBy {
    pub(crate) const STAND: Self = Self {
        stand: true,
        always: false,
        enter: false,
        interact: false,
    };
    pub(crate) const ENTER: Self = Self {
        stand: false,
        always: false,
        enter: true,
        interact: false,
    };
    pub(crate) const ALWAYS: Self = Self {
        stand: false,
        always: true,
        enter: false,
        interact: false,
    };
    pub(crate) const INTERACT: Self = Self {
        stand: false,
        always: false,
        enter: false,
        interact: true,
    };

    pub(crate) fn any(self) -> bool {
        self != Self::default()
    }

    /// Stamps the unit's re-picks as the next play of the order.
    pub(crate) fn stamp(self, world: &mut World, entity: Entity) {
        if !self.any() || world.get_entity(entity).is_err() {
            return;
        }
        let seq = world.get_resource_or_init::<PlaySeq>().next();
        self.stamp_at(world, entity, seq);
    }

    /// Stamps them with `seq`, unless a later one stands.
    pub(crate) fn stamp_at(self, world: &mut World, entity: Entity, seq: u64) {
        let Ok(mut e) = world.get_entity_mut(entity) else {
            return;
        };
        let mut cue = e.get::<RepickCue>().copied().unwrap_or_default();
        for (hit, at) in [
            (self.stand, &mut cue.stand),
            (self.always, &mut cue.always),
            (self.enter, &mut cue.enter),
            (self.interact, &mut cue.interact),
        ] {
            if hit {
                *at = seq.max(*at);
            }
        }
        e.insert(cue);
    }
}

/// Our own base re-picked by a handler or call at its step: our loot's plays and clears (`0x6dad5d`,
/// `0x6daf2e`, `0x6d654b`, `0x6cede1`).
pub(crate) fn repick_ours(world: &mut World) {
    let me = world
        .query_filtered::<Entity, With<benilla_session::net::SelfPlayer>>()
        .iter(world)
        .next();
    if let Some(me) = me {
        RepickBy::ALWAYS.stamp(world, me);
    }
}

/// The unit's base re-picked by the interact target's set to it or clear of it, at its step
/// (`0x51fdaf`, `0x518db0`); a unit not held has none.
pub(crate) fn repick_interact(world: &mut World, guid: u64) {
    let unit = world
        .get_resource::<benilla_session::net::GuidIndex>()
        .and_then(|index| index.0.get(&guid).copied());
    if let Some(unit) = unit {
        RepickBy::INTERACT.stamp(world, unit);
    }
}

/// What of a unit's moved descriptor field re-picks its base: the stand state (`0x73f060`), the
/// creep flag (`0x73c856`), the state emote (`0x73f4d9`), the loot flag (`0x73c391`) but on our own
/// player (`0x73c35d`), the channel's end (`0x73ecdc`), the mount (`0x73d8f3`, `0x73d9fd`), the
/// health back above 0 (`0x73d56a`) and the dead flag's clear (`0x73c64b`, its word is #2061).
pub(crate) fn field_repicks(e: &benilla_session::net::FieldChanged, own: bool) -> RepickBy {
    use benilla_protocol::field::{
        FIELD_UNIT_BYTES_1, FIELD_UNIT_CHANNEL_SPELL, FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_FLAGS,
        FIELD_UNIT_HEALTH, FIELD_UNIT_MOUNTDISPLAYID, FIELD_UNIT_NPC_EMOTESTATE, UNIT_DYNFLAG_DEAD,
    };
    if !e.is_unit() {
        return RepickBy::default();
    }
    let moved = e.old ^ e.new;
    let always = match e.index {
        FIELD_UNIT_BYTES_1 => moved & 0x0002_0000 != 0,
        FIELD_UNIT_FLAGS => !own && moved & select::UNIT_FLAG_LOOTING != 0,
        FIELD_UNIT_NPC_EMOTESTATE | FIELD_UNIT_MOUNTDISPLAYID => moved != 0,
        // A channel set runs its kit instead (`0x73ecf4`).
        FIELD_UNIT_CHANNEL_SPELL => moved != 0 && e.new == 0,
        // The value is signed (`0x73f401`-`0x73f434`).
        FIELD_UNIT_HEALTH => (e.old as i32) <= 0 && (e.new as i32) > 0,
        FIELD_UNIT_DYNAMIC_FLAGS => moved & e.old & UNIT_DYNFLAG_DEAD != 0,
        _ => false,
    };
    RepickBy {
        stand: e.index == FIELD_UNIT_BYTES_1 && moved & 0xff != 0,
        always,
        ..RepickBy::default()
    }
}

/// A cast lifecycle edge on a streamed unit, off the wire.
#[derive(Message, Clone, Copy)]
pub(crate) struct CastEvent {
    pub(crate) entity: Entity,
    pub(crate) spell_id: u32,
    pub(crate) kind: CastEventKind,
    /// The packet's `castCount`; 0 where the edge has none.
    pub(crate) cast_count: u8,
    /// `PlaySeq` stamp, carried to the kit's `EmoteAnim`.
    pub(crate) seq: u64,
}

/// Which cast edge fired.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum CastEventKind {
    /// `SMSG_SPELL_START`; `visuals` when it set the cast state and so starts the precast kit
    /// (`0x8053f8`, `0x80547d`).
    Start { visuals: bool },
    /// A cast sent with visuals took the free cast state: its precast starts at the press, ahead
    /// of the server's start (`0x80b573`).
    Sent,
    /// A start took the cast state of another cast, which it cleared first (`0x805392`, `0x80545c`);
    /// its [`Self::Start`] follows.
    Replaced,
    /// `SMSG_SPELL_GO`: plays the cast kit; `ends_cast` when it ended the unit's cast state, which
    /// takes the precast with it (`0x7fed81`).
    Go { ends_cast: bool },
    /// The end ahead of a [`Self::Go`] that is not the unit's running cast (`0x80e763`); a hidden go
    /// has none (`0x80e741`).
    OtherEnd,
    /// Died without release, through the end-cast (`0x7fecc0`) with the reason byte as sent;
    /// `interrupt` when `SMSG_SPELL_FAILURE` names the unit's running cast (`0x72ed80`), `ends_cast`
    /// when it ended the unit's cast state (`0x7fed81`).
    Fail {
        interrupt: bool,
        wire_reason: u8,
        ends_cast: bool,
    },
    /// A missile landed: `on_caster` picks the kit (`0x800d00`), `at` is its point (`0x702e5a`);
    /// `caster` is the guid both of its kit plays carry (`0x702f5f`).
    Impact {
        on_caster: bool,
        at: Option<Vec3>,
        caster: Entity,
    },
    /// A projectile with no live target at arrival (a located cast, a target gone, an object): the
    /// impact area kit plays through `entity`, the caster or our player, at `pos` (`0x700e20`).
    GroundImpact {
        pos: Vec3,
        /// The aim's transport and the point in its frame, which the kit rides (`0x700e20`).
        deck: Option<(Entity, Vec3)>,
    },
    /// A missile landing on its area reached this listed unit (`0x70105d`): its impact kit and,
    /// under the hit's aura test, its state kit, both carrying `caster`, with no flinch.
    AreaImpact { caster: Entity },
    /// A missile landing on its area reached this extra point: the target kit plays there through
    /// the caster (`0x701150`).
    PointImpact {
        pos: Vec3,
        /// The point's transport and the point in its frame, which the kit rides (`0x701150`).
        deck: Option<(Entity, Vec3)>,
    },
}

/// The kit anims a cast or a channel offers the base's pick (`0x724330`), an instant's too (bit
/// `0x400`, `0x7fa3b4`); its start plays apart ([`PrecastAnim`]). Reaped by `spell_id`.
#[derive(Component, Clone, Copy)]
pub(crate) struct CastHold {
    /// The kit's anim, 0 for none to offer (`0x722597`).
    pub(crate) anim_id: u16,
    pub(crate) spell_id: u32,
    /// A ranged wind-up (`Attributes & 0x2`): the reference brackets it with ranged snaps, so the
    /// sheath reconcile's force-stow never survives the frame.
    pub(crate) ranged: bool,
    /// The precast kit's start anim (`SpellVisualKit` column 1), offered once in place of
    /// [`Self::anim_id`] until its clip ends: the latch `0x73b207` sets and `0x73bc77` clears.
    pub(crate) start_anim: Option<u16>,
    /// The cast edge's `PlaySeq` stamp, which tells this hold's start latch from an earlier one's.
    pub(crate) seq: u64,
    /// The hold kit's play flags (`0x724398`).
    pub(crate) play: AnimPlayFlags,
}

/// A hand's fingers close (`HandsClosed`, 15) purely because a weapon occupies its attach point,
/// not on combat or sheath; a shield or empty hand stays open.
#[derive(Component, Default, Clone, Copy, PartialEq, Eq)]
#[component(storage = "SparseSet")]
pub(crate) struct HandGrip {
    /// A weapon on the right-hand attach point (id 1).
    pub(crate) right: bool,
    /// A weapon on the left-hand attach point (id 2), not a shield.
    pub(crate) left: bool,
}

/// One melee swing (`SMSG_ATTACKERSTATEUPDATE`): one packet, one animation.
#[derive(Message, Clone, Copy)]
pub(crate) struct SwingMessage {
    pub(crate) attacker: Entity,
    /// The swing's target, when streamed.
    pub(crate) victim: Option<Entity>,
    pub(crate) hit_info: u32,
    /// vmangos `VictimState`: 1 hit, 2 dodge, 3 parry, 4 interrupt, 5 block, 6 evade, 7 immune,
    /// 8 deflect.
    pub(crate) victim_state: u32,
    pub(crate) damage: u32,
    /// The amount a shield took, nonzero for a partial or a full block (`0x755748`).
    pub(crate) blocked: u32,
    /// `0x754fd0`'s display verdict: it gates the floating number and the weapon's hit sound (`0x755a87`) alone.
    pub(crate) displayed: bool,
    /// The first sub-damage's school mask, the round's `UNIT_COMBAT` school (`0x5133b0`).
    pub(crate) school: u32,
    /// `PlaySeq` stamp, in packet order.
    pub(crate) seq: u64,
}

/// A one-shot anim emote over the gait; its clip's WeaponFlags (`0x10`) stow a drawn weapon, and
/// the stow persists after it.
#[derive(Message, Clone, Copy)]
pub(crate) struct EmoteAnim {
    pub(crate) entity: Entity,
    pub(crate) anim_id: u16,
    /// `PlaySeq` stamp; a kit anim inherits its `CastEvent`'s.
    pub(crate) seq: u64,
    /// Came through the shared one-shot emote player (`SMSG_EMOTE`, the gesture dispatcher),
    /// which skips an id already armed on the key bone or bone 0. A kit anim and `DoEmote`'s local
    /// play call directly and take no such test.
    pub(crate) via_player: bool,
    /// The play flags a kit passes ([`AnimPlayFlags`]); none for every other caller.
    pub(crate) play: AnimPlayFlags,
}

/// The animation play's flags a kit passes from its own (`0x73b198`, `0x714ce0`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AnimPlayFlags(pub(crate) u8);

impl AnimPlayFlags {
    /// The id plays as authored: no Special remap, no tier resolve (`0x7385c0`).
    pub(crate) const RAW: u8 = 0x2;
    /// No tier resolve through the unit's anim tier (`0x7176f0`).
    pub(crate) const NO_TIER: u8 = 0x4;
    /// No Special remap from the held hands.
    pub(crate) const NO_SPECIAL: u8 = 0x8;
    /// The clip's WeaponFlags stow is skipped (`0x738180`).
    pub(crate) const KEEP_WEAPONS: u8 = 0x20;
    /// Not a play flag: a cast kit's play (kit player type 0, `0x7453f2`), whose anim the unit
    /// latches after it (`0x73b38e`).
    pub(crate) const LATCHES: u8 = 0x10;
    /// Not a play flag: a passenger's enter or exit anim on its vehicle, played past the base play
    /// (`0x756fd7`).
    pub(crate) const SEAT: u8 = 0x40;
    /// Not a play flag: a play of the kit player, which ends the precast start's turn (`0x73b406`) and
    /// lays a wound id as a flinch (`0x73b367`).
    pub(crate) const KIT: u8 = 0x1;
    /// Not a play flag: kit flag `0x40`, which the hold's pick reads at the base anim's end
    /// (`0x7243d4`).
    pub(crate) const HOLD_REPICK: u8 = 0x80;

    /// A kit's flags as its anim play passes them (`0x714ce0`).
    pub(crate) fn from_kit(kit_flags: u32) -> Self {
        use benilla_formats::kit_flag as k;
        let bits = [
            (k::RAW_ANIM, Self::RAW),
            (k::NO_TIER_RESOLVE, Self::NO_TIER),
            (k::NO_SPECIAL_REMAP, Self::NO_SPECIAL),
            (k::KEEP_WEAPONS, Self::KEEP_WEAPONS),
            (k::REPICK_HELD_ANIM, Self::HOLD_REPICK),
        ];
        Self(
            bits.iter()
                .filter(|(kit, _)| kit_flags & kit != 0)
                .fold(0, |acc, (_, play)| acc | play),
        )
    }

    /// The Special1H/2H remap from the held hands applies.
    pub(crate) fn remap_special(self) -> bool {
        self.0 & (Self::RAW | Self::NO_SPECIAL) == 0
    }

    /// The id this play arms ahead of any resolve: Special1H/2H remapped from the held hands unless
    /// the play skips it (`0x73870a`).
    pub(crate) fn special(self, id: u16, wielded: Option<&Wielded>) -> u16 {
        if !self.remap_special() {
            return id;
        }
        let w = wielded.copied().unwrap_or_default();
        select::special_anim(id, w.armed_main(), w.armed_off())
    }

    /// The unit's anim tier resolves the id.
    pub(crate) fn tier_resolve(self) -> bool {
        self.0 & (Self::RAW | Self::NO_TIER) == 0
    }

    /// The played clip's WeaponFlags stow is skipped.
    pub(crate) fn keep_weapons(self) -> bool {
        self.0 & Self::KEEP_WEAPONS != 0
    }

    /// The play is a seat's.
    pub(crate) fn seat(self) -> bool {
        self.0 & Self::SEAT != 0
    }

    /// The play is the kit player's.
    pub(crate) fn kit(self) -> bool {
        self.0 & Self::KIT != 0
    }

    /// The play latches its anim as the unit's special idle.
    pub(crate) fn latches(self) -> bool {
        self.0 & Self::LATCHES != 0
    }

    /// A held kit anim is played again when its clip ends.
    pub(crate) fn hold_repick(self) -> bool {
        self.0 & Self::HOLD_REPICK != 0
    }
}

/// A state kit's `AnimID`: both field-4 callers pass stage 2, which the kit player diverts, and a
/// mismatch with the torso anim recomputes the base, playing the id first only when it is dead or
/// dying (`0x73b32b`). So it cuts: Charge's Knockdown (121) gives way to the recomputed base,
/// which the kit's own [`AnimKitEffects`] entry overrides to its Stun (14). An in-place aura
/// refresh emits nothing.
#[derive(Message, Clone, Copy)]
pub(crate) struct BaseAnimRecompute {
    pub(crate) entity: Entity,
    /// The right side of the reference's torso-id compare (`0x73b326`).
    pub(crate) anim_id: u16,
    /// The kit play's flags, which a dead or dying id is played with (`0x73b33e`).
    pub(crate) play: AnimPlayFlags,
}

/// A cast start's own anim play (`0x73b140`): the precast kit's start anim whatever the cast time
/// (`0x73b202`), else its anim under a cast time (`0x73b356`, `0x73b389`); or that anim's end.
#[derive(Message, Clone, Copy, Debug, PartialEq)]
pub(crate) struct PrecastAnim {
    pub(crate) entity: Entity,
    pub(crate) anim_id: u16,
    /// `PlaySeq` stamp, the cast edge's.
    pub(crate) seq: u64,
    pub(crate) play: AnimPlayFlags,
    pub(crate) kind: PrecastKind,
}

/// Which of a precast kit's two anims a [`PrecastAnim`] is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PrecastKind {
    /// The start anim, one pass.
    Start,
    /// The anim, held while the cast runs; the spell's cast kit's anim, when the unit plays it, keeps
    /// it off (`0x73b220`-`0x73b263`).
    Hold { cast_kit: Option<u16> },
    /// No play: a cast's end ends the anim on a torso that plays it (`0x7fed3b`-`0x7fed79`).
    End,
}

/// A live kit effect's `AnimID` and the play flags its own kit flags give (`0x73e79d`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct KitAnim {
    pub(crate) anim_id: u16,
    pub(crate) play: AnimPlayFlags,
}

impl KitAnim {
    /// A kit's anim with its flags; `None` for a kit with no anim.
    pub(crate) fn of(kit: &benilla_formats::VisualKit) -> Option<Self> {
        let play = AnimPlayFlags::from_kit(kit.flags).0 & !AnimPlayFlags::HOLD_REPICK;
        kit.anim_id.map(|anim_id| Self {
            anim_id,
            play: AnimPlayFlags(play),
        })
    }
}

/// The flags of an anim-kit effect on a unit's effect list (`0x6f7fd0`, `0x73b140`).
pub(crate) mod anim_kit_flag {
    /// The override's play bit, tested alone (`0x71e43e`).
    pub(crate) const STATE_OVERRIDE: u32 = 0x1000;
    /// The state stage's play bits (`0x745409`): `0x1000` with the aura-stage `0x20000`.
    pub(crate) const STATE_STAGE: u32 = 0x2_0000 | STATE_OVERRIDE;
    /// A spell with a mount aura in any of its three effect slots (`0x74542a`-`0x74544c`).
    pub(crate) const MOUNT_AURA: u32 = 0x80_0000;
    /// A kit flagged `0x4` or `0x8` (`0x7453b5`-`0x7453c1`, OR at `0x7453c1`): its anim is used raw.
    pub(crate) const RAW_ANIM: u32 = 0x100_0000;
    /// `0x6f802d` ORs this into every anim-kit effect.
    pub(crate) const ADDED: u32 = 0x800;
    /// The one-shot kit bits: `0x745402` sets `0x20` (the cast case `0x7453f2` also sets `0x80`,
    /// the impact path clears `0x1` at `0x7453f8` before it); the spell clear spares these
    /// (`0x743b7a`).
    pub(crate) const ONCE: u32 = 0x20;
}

/// One anim-kit effect on a unit's effect list: the reference's effect object for a kit's anim
/// (`0x6f7fd0`), carrying the kit, its anim and the effect's flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AnimKitEffect {
    /// The spell that added it, which the spell-keyed clear compares (`0x743b60`).
    pub(crate) spell_id: u32,
    /// The kit that added it, which the kit clear matches (`0x744ca0`).
    pub(crate) kit_id: u32,
    /// The kit's anim and its own flags as play flags (`0x73b198`).
    pub(crate) anim: KitAnim,
    /// The effect's fade stamp (`[effect+0xa0]`, stored at `0x6f8033`): the targeting kit's flight
    /// stamp (`0x70292c`), 0 for the plays that carry none; the fade-filtered kit clear reads it
    /// (`0x744cc8`).
    pub(crate) fade: u32,
    /// The effect flags (`0x6f7fd0`), which the override (`0x71e400`) and the clears read.
    pub(crate) flags: u32,
}

/// A unit's anim-kit effects in the reference's effect-list order: newest first, as `0x6f76c0`
/// links a new effect at the head and `0x71e400` walks from the head.
#[derive(Component, Default, Clone, Debug)]
#[component(storage = "SparseSet")]
pub(crate) struct AnimKitEffects(pub(crate) Vec<AnimKitEffect>, KitPicks);

/// Where a kit's play re-picks the unit's base (`0x73b34b`) about the add of its effect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum KitRepick {
    /// Nowhere: the torso has the kit's anim already (`0x73b328`), or it is no state kit's.
    #[default]
    None,
    /// Behind the add (`0x73b30d`).
    After,
    /// Ahead of it, over the anim of the spell's cast kit (`0x73b2bc`, `0x73b3fa`).
    Before,
}

/// What of an effect list's changes re-picks the unit's base.
#[derive(Default, Clone, Copy, Debug)]
struct KitPicks {
    /// The override the last re-pick of a kit's play (`0x73b34b`) or a spell's clear (`0x73c20b`) read.
    asked: Option<AnimKitEffect>,
    /// This frame's last such re-pick came ahead of its effect's add (`0x73b3fa`).
    behind: bool,
    /// The spell's clears so far that dropped an effect with an anim and `0x1000` (`0x73c1e1`,
    /// `0x73c1e7`).
    spell_clears: u64,
}

impl AnimKitEffects {
    /// A unit's list as its kit plays left it.
    #[cfg(test)]
    pub(crate) fn of(effects: Vec<AnimKitEffect>) -> Self {
        let mut list = Self(effects, KitPicks::default());
        list.1.asked = list.override_anim();
        list
    }

    /// Link a new effect at the head of the list (`0x6f76c0`, `0x6f7fd0`), newest first.
    pub(crate) fn add(&mut self, effect: AnimKitEffect, repick: KitRepick) {
        if repick == KitRepick::Before {
            self.1.asked = self.override_anim();
            self.1.behind = true;
        }
        self.0.insert(0, effect);
        if repick == KitRepick::After {
            self.1.asked = self.override_anim();
            self.1.behind = false;
        }
    }

    /// The override as the last change that re-picks left it.
    pub(crate) fn asked(&self) -> Option<AnimKitEffect> {
        self.1.asked
    }

    /// The override this frame's picks read: ahead of an effect added behind its re-pick (`0x73b3fa`).
    pub(crate) fn picked(&self) -> Option<AnimKitEffect> {
        if self.1.behind {
            self.1.asked
        } else {
            self.override_anim()
        }
    }

    /// The last frame's picks are over: the next ones read every effect.
    pub(crate) fn settle(&mut self) {
        self.1.behind = false;
    }

    /// Whether [`Self::settle`] has something to do.
    pub(crate) fn unsettled(&self) -> bool {
        self.1.behind
    }

    /// The spell's clears so far that re-pick the base (`0x73c20b`).
    pub(crate) fn spell_clears(&self) -> u64 {
        self.1.spell_clears
    }

    /// The spell-keyed clear (`0x743b40`, force 1): `0x743b60` compares the spell id and
    /// `0x743b7a` spares each effect whose flags carry `0x20`.
    /// One that drops an effect with an anim and `0x1000` re-picks the base (`0x743b8b`, `0x73c20b`).
    pub(crate) fn clear_spell(&mut self, spell_id: u32) {
        let mut re_picks = false;
        self.0.retain(|e| {
            let keeps = e.spell_id != spell_id || e.flags & anim_kit_flag::ONCE != 0;
            re_picks |=
                !keeps && e.anim.anim_id > 0 && e.flags & anim_kit_flag::STATE_OVERRIDE != 0;
            keeps
        });
        if re_picks {
            self.1.asked = self.override_anim();
            self.1.spell_clears += 1;
        }
    }

    /// The kit-keyed clear (`0x744bd0`), which re-picks nothing (`0x6f87da`): drops each effect of
    /// `kit_id` (`0x744ca0`), optionally only those of `spell_id` (`0x744cb3`-`0x744cbf`, when `Some`)
    /// and of the fade stamp `fade` (`0x744cc1`-`0x744cce`, when `Some`).
    pub(crate) fn clear_kit(&mut self, kit_id: u32, spell_id: Option<u32>, fade: Option<u32>) {
        self.0.retain(|e| {
            e.kit_id != kit_id
                || spell_id.is_some_and(|s| e.spell_id != s)
                || fade.is_some_and(|f| e.fade != f)
        });
    }

    /// The effect-list clear (`0x744ac0`), which re-picks nothing (`0x6f87da`): drops each effect
    /// unless `keep` spares its spell.
    pub(crate) fn clear_list(&mut self, keep: impl Fn(u32) -> bool) {
        self.0.retain(|e| keep(e.spell_id));
    }

    /// The effect the attachment override picks (`0x71e400`): the first without `0x800000`
    /// (`0x71e423`) whose kit anim is above 0 and whose flags carry `0x1000` (`0x71e43e`).
    pub(crate) fn override_anim(&self) -> Option<AnimKitEffect> {
        self.0
            .iter()
            .find(|e| {
                e.flags & anim_kit_flag::MOUNT_AURA == 0
                    && e.anim.anim_id > 0
                    && e.flags & anim_kit_flag::STATE_OVERRIDE != 0
            })
            .copied()
    }
}

/// Adds an anim-kit effect to a unit's list, applied before the driver by
/// [`spell_visual::apply_anim_kit_effects`].
#[derive(Message, Clone, Copy, Debug)]
pub(crate) struct AnimKitEffectAdd {
    pub(crate) entity: Entity,
    pub(crate) effect: AnimKitEffect,
    pub(crate) repick: KitRepick,
}

/// What a display swap carries to the rebuilt driver (`0x73e410`): a dying anim under half played
/// restarts, and a falling unit keeps its torso anim.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[component(storage = "SparseSet")]
pub(crate) struct SwapReplay {
    /// The dying anim's BehaviorID, played again from its start (`0x73e496`).
    pub(crate) restart: Option<u16>,
    /// The old torso anim, played again if the unit is falling (`0x73e75a`).
    pub(crate) torso: Option<u16>,
}

/// Reads a unit's driver as its display swap tears it down, for [`SwapReplay`].
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct SwapCarry<'w, 's> {
    units: Query<
        'w,
        's,
        (
            &'static AnimDriver,
            &'static benilla_world::rig_anim::AnimPlayer,
            &'static ModelAnimations,
        ),
    >,
    clock: Option<Res<'w, benilla_world::rig_anim::AnimClock>>,
    time: Option<Res<'w, Time>>,
    data: Option<Res<'w, AnimData>>,
}

impl SwapCarry<'_, '_> {
    /// Leave `entity` the replay its rebuilt driver plays; a unit with no driver carries none.
    pub(crate) fn carry(&self, commands: &mut Commands, entity: Entity) {
        let Ok((drv, player, anims)) = self.units.get(entity) else {
            return;
        };
        let now_ms = self.clock.as_deref().map_or_else(
            || {
                self.time
                    .as_deref()
                    .map_or(0, |t| t.elapsed().as_millis() as i64)
            },
            |c| c.now_ms,
        );
        let replay = drv.swap_replay(player, anims, self.data.as_deref().map(|d| &d.0), now_ms);
        if replay != SwapReplay::default() {
            commands.entity(entity).insert(replay);
        }
    }
}

/// Rears a rider's mount: MountSpecial (94) on the mount child while the rider holds Mount (91);
/// dropped when there is no mount child.
#[derive(Message, Clone, Copy)]
pub(crate) struct MountFlourish {
    pub(crate) unit: Entity,
}

/// `MountFlourish` to an `EmoteAnim` on the unit's mount child.
fn flourish_to_anim(
    mut msgs: MessageReader<MountFlourish>,
    mut out: MessageWriter<EmoteAnim>,
    mut play_seq: ResMut<PlaySeq>,
    mounts: Query<&crate::units::entities::mount::MountChild>,
) {
    for m in msgs.read() {
        let Ok(child) = mounts.get(m.unit) else {
            debug!("flourish: {:?} has no mount child — dropped", m.unit);
            continue; // dismounted before the flourish landed
        };
        debug!(
            "flourish: MountSpecial(94) one-shot on {:?} (mount of {:?})",
            child.0, m.unit
        );
        out.write(EmoteAnim {
            entity: child.0,
            anim_id: select::MOUNT_SPECIAL,
            seq: play_seq.next(),
            via_player: false,
            play: Default::default(),
        });
    }
}

/// A spell hit's wound flinch, severity 0: CombatWound (9) or StandWound (8) by engagement, in the
/// secondary-blend slot. A kit's own wound id comes as its [`EmoteAnim`] or [`PrecastAnim`].
#[derive(Message, Clone, Copy)]
pub(crate) struct WoundAnim {
    pub(crate) entity: Entity,
    /// `PlaySeq` stamp, the hit's.
    pub(crate) seq: u64,
    /// Laid behind the hit's kit, an instant's (`0x73b41d`), not ahead of it, a missile's (`0x702de9`).
    pub(crate) after_kit: bool,
}

/// One `SMSG_SPELL_GO`'s target lists: impacts inline for `Spell.dbc` Speed 0, else missiles.
#[derive(Message, Clone)]
pub(crate) struct SpellGoTargets {
    pub(crate) caster: Entity,
    pub(crate) spell_id: u32,
    /// Units the spell landed on; each gets the impact hand-off.
    pub(crate) hits: Vec<Entity>,
    /// Missed units with `SpellMissInfo`: no impact kit; the flight's route is
    /// `crate::units::entities::missile`'s.
    pub(crate) misses: Vec<(Entity, u8)>,
    /// Every listed guid with its outcome (0 a hit) and a reflect's outcome on the caster, hits
    /// first unless cast flag `0x400`; a list missile resolves them as it lands (`0x8001ee`).
    pub(crate) list: Vec<(u64, u8, u8)>,
    /// The targets' flag mask, which picks the missiles' kind (`0x7fffb0`).
    pub(crate) target_mask: u32,
    /// The source point, in bevy coords: its world place at the GO.
    pub(crate) src: Option<Vec3>,
    /// The source point's transport and the point in its frame.
    pub(crate) src_deck: Option<(Entity, Vec3)>,
    /// A dest-targeted cast's ground point, in bevy coords: its world place at the GO.
    pub(crate) dest: Option<Vec3>,
    /// The dest point's transport and the point in its frame, which its effects ride (`0x80f031`).
    pub(crate) dest_deck: Option<(Entity, Vec3)>,
    /// The extra target points, in bevy coords; one whose transport is not here is dropped.
    pub(crate) points: Vec<crate::units::entities::DeckPoint>,
    /// The GO's ammo block (`castFlags & 0x20`), a missile's model for column 8's 0, -4 and -5.
    pub(crate) ammo: Option<ItemModel>,
    /// `PlaySeq` stamp, the GO's `CastEvent`'s.
    pub(crate) seq: u64,
    /// The GO's trajectory (`castFlags & 0x20000`).
    pub(crate) trajectory: Option<Trajectory>,
    /// Reflects with no outcome of their own, each the caster's impact kit on it (`0x80f467`).
    pub(crate) reflected: u8,
    /// Each reflecting unit and the outcome on the caster of the spell it sends back.
    pub(crate) reflects: Vec<(Entity, u8)>,
    pub(crate) caster_guid: u64,
    /// The server's clock at the launch.
    pub(crate) server_time: u32,
}

/// An item a missile flies as its model: its `ItemDisplayInfo` id and the `InventoryType` that
/// picks the model's folder (`0x732100`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ItemModel {
    pub(crate) display_id: u32,
    pub(crate) inventory_type: u32,
}

/// A dest-location cast's visuals, from `SMSG_NOTIFY_DEST_LOC_SPELL_CAST` (`0x810050`), in bevy
/// coords: no caster entity is needed.
#[derive(Message, Clone, Copy, Debug, PartialEq)]
pub(crate) struct DestLocCast {
    pub(crate) spell_id: u32,
    pub(crate) src: Vec3,
    pub(crate) dest: Vec3,
    pub(crate) delay_ms: u32,
    /// The packet's trajectory, at a missile speed above 0 (`0x802641`).
    pub(crate) trajectory: Option<Trajectory>,
}

/// A trajectory missile's launch off its GO (`0x732ff0`): the pitch it leaves at and the time it
/// lands, with the caster and cast id `SMSG_SET_PROJECTILE_POSITION` names it by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Trajectory {
    pub(crate) pitch: f32,
    /// The launch speed an arc with no solution falls back to (`0x700880`), 0 for none.
    pub(crate) speed: f32,
    /// Seconds from the GO to the landing.
    pub(crate) delay: f32,
    pub(crate) caster: u64,
    pub(crate) cast_id: u8,
}

/// The sheath policy: requests, ceremony overlays, the `AnimationData.dbc` table.
mod sheath;
pub(crate) use sheath::{
    class_flags, toggle_sheath_next, AnimData, SheathGate, SheathRequest, SheathSwapMessage,
    VisualSheath, CLASS_FLAG_NO_RANGED_SHEATH,
};
use sheath::{load_anim_data, SheathSwap};

/// The `SMSG_EMOTE` to `EmoteAnim` consumer.
mod emote_anim;

/// The per-unit emote queue the questgiver panels fill.
mod emote_queue;
/// The client-local gestures (chat, NPC interact), as the reference plays them.
mod gesture;
use emote_anim::emote_to_anim;
pub(crate) use emote_anim::{local_play_eligible, LocalPlay};
pub(crate) use emote_queue::QueueNpcEmotes;
pub(crate) use gesture::{select_gesture, Gesture, GestureQueue};

/// The Bevy systems that execute the state machine `select` picks.
mod driver;
// A monster move's anim tier, applied at its effect start.
mod spline_tier;
pub(crate) use driver::wound::KeyWound;
use driver::{
    drive_animations, drive_ended_units, drive_hand_grip, play_keys, wound::play_key_wounds,
};
pub(crate) use driver::{live_oneshot_id, oneshot_is_live, refuses_wound_anim};
pub(crate) use spline_tier::{
    fly_to_ground_ms, landing_start, PendingSplineTier, SplineDrowns, SplineTier,
};

/// The model event-keyframe scanner.
pub(crate) mod events;
pub(crate) use events::{
    footfall_culls, footfall_side, footfall_spray_culls, is_footstep_sound, AnimSoundEvent,
    EffectSound, EventFrame,
};

/// The `$BTH` breath: drunk and underwater bubbles, cold vapour.
mod breath;
use breath::{classify_breath, fire_breath};

mod impact;
pub(crate) use impact::route_swing_impacts;
pub(crate) use impact::{
    defends, DefenseAnim, KeyPlay, PendingImpacts, SpellClang, SwingImpact, UnansweredHit,
};

/// The melee blood spurt.
mod blood;
mod env_damage;
pub(crate) mod net;
pub(crate) mod spell_visual;
use blood::{blood_spurts, load_blood_tables};
use env_damage::{bump_flight_ceiling, hard_landing_dust, load_env_damage_table};
pub(crate) use env_damage::{
    lands_hard, CeilingBump, EnvDamageTable, HardLanding, HARD_LANDING_DESCENT,
};
use spell_visual::{
    apply_anim_kit_effects, arm_aura_state_fx, arm_go_loot_fx, arm_loot_fx, arm_morph_latch,
    arm_mount_poof_fx, arm_unit_edge_fx, load_spell_visuals, play_delayed_area_kits,
    play_dest_loc_casts, play_state_done_kits, replay_morph_kit, route_cast_visuals,
    track_violence_level, MorphLatch, StateDoneKit,
};
pub(crate) use spell_visual::{area_kit_models, kit_makes_no_model};
// `crate::spell::aura_visual`'s tests drive the aura-slot watcher directly.
#[cfg(test)]
pub(crate) use spell_visual::arm_aura_state_fx as arm_aura_state_fx_for_test;
pub(crate) use spell_visual::{
    effect_order, BeamKitWaits, ChainProcPlay, ChannelSpellLeft, EffectListClear, FxClass, FxStage,
    KitEffectClear, KitPush, LoopHold, MissileRelease, MissileSpawn, ReleaseKind, SpellEffectClear,
    SpellKitFx, SpellKitShake, SpellKitSound, SpellVisuals, StrikeSounds, UnitEffectClear,
    UnitKitLanes,
};

/// The death play `e` runs as it stands (`0x73af80`), off its live movement ([`select::death_play`]).
pub(crate) fn death_play_of(world: &World, e: Entity) -> u16 {
    let path = world.get(e).and_then(crate::net::path_gait);
    let view = select::unify(
        world.get(e),
        world.get(e),
        world.get(e),
        path,
        world.get::<crate::net::CreatureSwimming>(e).is_some(),
        world.get(e),
    );
    select::death_play(view.flags, world.get::<SplineDrowns>(e).is_some())
}

/// The unit's own variation stream ([`benilla_assets::AnimRng::stream`]), cut on its first frame
/// from the session seed and the entity, so the driver's rolls do not depend on the unit order.
#[derive(Component, Default)]
#[component(storage = "SparseSet")]
pub(crate) struct UnitAnimRng(Option<benilla_assets::AnimRng>);

impl UnitAnimRng {
    /// The stream, cut from `session` for `entity` on first use.
    fn stream(
        &mut self,
        session: &benilla_assets::AnimRng,
        entity: Entity,
    ) -> &mut benilla_assets::AnimRng {
        self.0
            .get_or_insert_with(|| session.stream(entity.to_bits()))
    }
}

fn drop_keyed_unit(
    mut world: bevy::ecs::world::DeferredWorld,
    ctx: bevy::ecs::lifecycle::HookContext,
) {
    world
        .commands()
        .entity(ctx.entity)
        .try_remove::<benilla_scene::scene_cull::SceneKeyedUnit>();
}

/// The per-unit animation state machine; `Transform` is required, its scale divides the rate.
#[derive(Component)]
#[require(Transform, UnitAnimRng, benilla_scene::scene_cull::SceneKeyedUnit)]
#[component(storage = "SparseSet", on_remove = drop_keyed_unit)]
pub(crate) struct AnimDriver {
    mode: Mode,
    /// The targeted gait id, to cross-fade only on a change; `None` forces a fresh pick.
    gait: Option<u16>,
    /// The clear's re-pick runs while the reference's interact-NPC global still names the NPC, so
    /// it picks Stand; the global is zeroed after. The state returns at the next re-pick: the Stand
    /// window's end, a move event, or leaving Gait.
    interact_hold: bool,
    /// The word `[unit+0xa38]`'s lock and hold bits and the kit latch `[unit+0xfa4]`: a base play is
    /// refused while a lock holds (`0x73869b`), so a stun's knockdown survives the root's Stand.
    arm: driver::play::BaseArm,
    /// The re-pick events' inputs as last observed: a change is an event that re-picks the base
    /// (`0x73ac30`); between events the pick holds. The [`RepickCue`] forces one.
    pick_key: Option<driver::mode::PickKey>,
    /// The move events seen on the unit (`0x73ed10`), each a re-pick.
    moves: move_event::MovesSeen,
    /// The committed sheath state `[unit+0xb5c]`: seeded from the descriptor, set by the setter.
    sheath_cur: Option<u8>,
    /// The state before it `[unit+0xb58]`, which a body clip's end restores after a queued emote.
    sheath_prev: u8,
    /// `[unit+0xa38] & 0x8000`: the emote queue drained, so the next body clip end restores.
    sheath_restore: bool,
    /// The last descriptor sheath byte, to detect changes.
    sheath_byte: Option<u8>,
    /// The pending mid-animation weapon swap while a draw/stow one-shot plays.
    sheath_swap: Option<SheathSwap>,
    /// The state the manual toggle left, committed in its call, whose draw/stow the next display
    /// update plays (the setter's animate, `0x736b60`).
    sheath_animate_from: Option<u8>,
    /// A masked upper-body one-shot on the SpineLow bone while bone 0 drives the legs; a
    /// full-body one lives in `Mode::Swing` until locomotion transplants it here.
    overlay: Option<Overlay>,
    /// `[unit+0xa30] & 0x10000`: the last sheath reconcile to decide it let held props show.
    clip_allows_props: bool,
    /// What a wound a model's key raises later in the frame plays from; `None` while dead.
    flinch: Option<driver::wound::Flinch>,
    /// What started last frame's fall, whose change to a jump is the jump event (`0x73ed7b`).
    fall: Option<select::FallStart>,
    /// Bit `0x1000000` of `[unit+0xa38]`: the fall a seat exit started lands loud (`0x74b9f9`).
    fall_loud: bool,
    /// The fall stage's own Fall 40 (`0x724266`) is on the base, whatever Special the arc has.
    fall_picked: bool,
    /// Last frame's airborne Special, mounted or not, whose change is a direct play (`0x73ed7f`,
    /// `0x73edab`).
    last_arc: Option<Special>,
    /// The move a halt's re-pick found still set ([`move_event::Found::walk`]), until that pick.
    halted_walk: Option<(select::move_flags::MoveFlags, f32)>,
    /// The reference's `unit+0xb88`: a combat clip requested over another doubles the playing
    /// clip's rate and parks here until no one-shot is live; any normal arm clears it.
    deferred: Option<u16>,
    /// The looping arm's clip and the pass whose end the unit answers next: each one
    /// (`0x832364`-`0x8323a7`), however many the arm rolled. `None` for a one-shot or a freeze.
    pub(crate) loop_end: Option<(u16, u32)>,
    /// The rate last written to the base slot, recorded for the hover inspector.
    gait_rate: f32,
    /// The last mount display id: any change arms bone 0, like the reference's field watcher: Mount
    /// 91 or Stand 0, displacing a one-shot.
    mount_display: u32,
    /// The Special wanted last frame. Its edge is a play in the reference and clears the deferred
    /// cache; its level must not, so a fast-path park survives mid-air.
    last_special: Option<Special>,
    /// The base clip index, the base id requested for it and the direction mode its fallback gave
    /// it (`0x826350`), so the per-frame rate write re-resolves only on a change.
    base_dir: Option<(u16, u16, u16)>,
    /// The [`CastHold::seq`] whose start anim has played out, the cleared start latch.
    start_spent: Option<u64>,
    /// The [`CastHold::seq`] whose start latch a later kit play cleared (`0x73b406`): its start plays on
    /// where it runs and no pick offers it.
    start_over: Option<u64>,
    /// The [`CastHold::seq`] of the last pass, behind which any play of this pass comes.
    hold_seen: Option<u64>,
    /// The seat anims last offered, whose change clears the start flags below (`0x7489c0`).
    seat: Option<crate::units::vehicle::SeatPose>,
    /// The stand state the last pick ran from (`[unit+0x9f8]`, stored at `0x73acf1`): the submerge
    /// stage's previous state (`0x71dff0`).
    anim_stand_state: u8,
    /// The first observation is the create baseline, not a field-update edge (`0x73f460` fires
    /// nothing on a create block).
    anim_stand_seen: bool,
    /// The seat's base start has ended or been cut (the passenger's flag `0x2`, `0x7484e0`).
    seat_lower_spent: bool,
    /// The seat's upper start has ended or been cut (flag `0x4`, `0x748535`).
    seat_upper_spent: bool,
    /// The base re-pick of this pass, `None` with none.
    repicked: Option<Repick>,
    /// The base's anim ended and its re-pick is yet to come: the enable bit `0x20` is clear for that
    /// one (`0x73bee8`).
    base_ended: bool,
    /// This pass is not the scene walk's, which alone hears a loop's pass end (`0x8323dc`): a model
    /// off the animate list loops on, and its next end back on the list is answered.
    unwalked: bool,
    /// Whether the last pass saw a fall not yet far.
    near_fall: bool,
    /// The directions the last pass travelled in.
    travelled: select::move_flags::MoveFlags,
    /// The [`RepickCue`] last seen.
    repick_cue: RepickCue,
    /// The spell's clears last seen of the effects ([`AnimKitEffects::spell_clears`]).
    kit_clears: u64,
    /// The base's anim when an anim-kit effect put it there (`0x738db0`), whose going leaves it playing.
    kit_on_base: Option<u16>,
    /// Read dead by a dying kit's effect alone on the last pass (`0x71f591`).
    kit_lies: bool,
    /// An exit's end, owed once the seat anims are gone (`0x74b9c0`).
    seat_end: Option<u16>,
    /// Read dead or dying on the last pass (`0x71f560`), for a display swap's replay.
    dead: bool,
    /// Whether a pass has run on this model.
    passed: bool,
    /// On a dead unit, whether its death play (`0x73af80`) is still to come.
    death_owed: Option<bool>,
    /// Killed seated without its death play (`0x729299`), which its seat's exit owes (`0x748cf2`).
    dead_in_seat: bool,
    /// Dead by the feign flag or stand state 7 on the last pass, whose plays ask for no seat.
    lies_down: bool,
    /// The [`LoadAnim`] offered or playing (`[unit+0xb90]`).
    load_anim: Option<u16>,
    /// The seats' ride loops last seen on this vehicle, whose new one plays at once.
    rides: crate::units::vehicle::VehicleSeatLoop,
    /// A death's plays, which a finished clip or a landing moves on.
    death: Option<DeathRun>,
}

/// A base re-pick (`0x73ac30`).
#[derive(Clone, Copy)]
struct Repick {
    /// The stand state before it.
    prev: u8,
    /// Whether an event asked for it, not the base's own end alone.
    event: bool,
}

/// The last anim asked of a unit while its model loaded (`[unit+0xb8c]`, `0x738637`), for the base
/// pick of the model's first pass, and the [`crate::net::MoveEventCue::stamp`] it was asked at.
#[derive(Component, Clone, Copy, Debug)]
struct LoadAnim(u16, u64);

/// The [`crate::net::MoveEventCue::stamp`] a unit's model was asked for at, 0 for the one it came
/// with: a loud landing after it is kept for the model's load (`0x7395a6`), one before it is not played.
#[derive(Component, Clone, Copy, Debug, Default)]
pub(crate) struct ModelAsked(u64);

impl ModelAsked {
    pub(crate) fn now() -> Self {
        Self(crate::net::MoveEventCue::stamp())
    }
}

/// The seat anims asked of a model while it loads, never `[unit+0xb8c]` picks: it queues each at
/// the tail with its key bone (`0x832ae4`-`0x832b4a`) and plays them from the head as it loads,
/// each as of its ask (`0x834330`). Nothing takes one out again, and the queue goes with its model.
#[derive(Component, Clone, Debug, Default)]
pub(crate) struct LoadSeat(pub(crate) Vec<QueuedSeat>);

impl LoadSeat {
    pub(crate) fn push(world: &mut World, model: Entity, ask: QueuedSeat) {
        debug!("anim: loading model {model} queues {ask:?}");
        if let Ok(mut e) = world.get_entity_mut(model) {
            e.entry::<LoadSeat>().or_default().get_mut().0.push(ask);
        }
    }
}

/// One seat anim in a loading model's queue.
#[derive(Clone, Copy, Debug)]
pub(crate) struct QueuedSeat {
    pub(crate) anim: u16,
    /// The key-bone slot, or `None` for the whole model.
    pub(crate) key_bone: Option<u8>,
    /// For a seated passenger's ride loop, else an enter's or exit's anim.
    pub(crate) ride: Option<QueuedRide>,
    /// The animation clock at the ask.
    pub(crate) at_ms: i64,
}

/// Whose ride loop a queued anim is.
#[derive(Clone, Copy, Debug)]
pub(crate) struct QueuedRide {
    pub(crate) rider: Entity,
    pub(crate) seat: u8,
    /// Whether it still holds its key bone: not once it left, or its exit plays there.
    pub(crate) claims: bool,
}

/// What a death's next play reads.
#[derive(Clone, Copy)]
struct DeathRun {
    /// `[unit+0xa38] & 0x4000000`: the fall loop follows, and a landing plays the impact.
    falls: bool,
    /// Falling on the last pass, for the landing.
    falling: bool,
    /// That fall was a server path's drop.
    path: bool,
}

impl AnimDriver {
    /// The torso anim, the key bone's else bone 0's, under half played and dying on a dead unit
    /// (`0x73e484`), and as the falling replay's id (`0x73e513`).
    fn swap_replay(
        &self,
        player: &benilla_world::rig_anim::AnimPlayer,
        anims: &ModelAnimations,
        catalog: Option<&AnimDataCatalog>,
        now_ms: i64,
    ) -> SwapReplay {
        let Some((clip, bone)) = self.torso_clip(player, anims) else {
            return SwapReplay::default();
        };
        let progress = player.bone(bone).map_or(1.0, |s| {
            let dur = clip.duration_ms();
            if dur > 0 {
                s.current.sample_time_ms(now_ms) as f32 / dur as f32
            } else {
                1.0
            }
        });
        // The model answers with the id asked for, not the clip it fell back to (`0x826862`).
        let asked = match self.overlay {
            Some(_) => self.arm.asked_key(),
            None => self.arm.asked_base(),
        }
        .unwrap_or(clip.anim_id);
        // The requested id decides (`0x73e44c`): a corpse past its dying clip asks for a lying
        // pose, whatever clip holds it.
        let lying = self
            .gait
            .is_some_and(|g| select::is_dead_or_dying(g, catalog) && !select::is_dying(g, catalog));
        let restart = self.dead && !lying && select::is_dying(asked, catalog) && progress < 0.5;
        SwapReplay {
            restart: restart.then(|| select::behavior_of(asked, catalog)),
            torso: Some(asked),
        }
    }

    /// The torso's clip and bone (`0x717260`): the key bone's sequence (`[+0xb84]`), else bone 0's.
    fn torso_clip<'a>(
        &self,
        player: &benilla_world::rig_anim::AnimPlayer,
        anims: &'a ModelAnimations,
    ) -> Option<(&'a AnimClip, u16)> {
        if let Some(ov) = self.overlay {
            return anims.clip(ov.clip).map(|c| (c, ov.bone));
        }
        if let Some(upper) = anims.pose.upper_bone {
            if let Some(clip_idx) = player.bone_clip(upper) {
                if let Some(c) = anims.clip(clip_idx) {
                    return Some((c, upper));
                }
            }
        }
        let clip_idx = player.root_clip()?;
        anims.clip(clip_idx).map(|c| (c, 0))
    }

    /// The unit's current torso anim id (`0x717260`); `None` with no clip on either.
    pub(crate) fn torso_anim(
        &self,
        player: &benilla_world::rig_anim::AnimPlayer,
        anims: &ModelAnimations,
    ) -> Option<u16> {
        // By the id asked for, not its fallback (`0x826862`).
        let asked = match self.overlay {
            Some(ov) => Some(ov.id),
            None => self.arm.asked_base(),
        };
        asked.or_else(|| Some(self.torso_clip(player, anims)?.0.anim_id))
    }

    /// The requested `(base, masked overlay)` ids, for the inspector.
    pub(crate) fn playing(&self) -> (Option<u16>, Option<u16>) {
        let base = match self.mode {
            Mode::Gait => self.gait,
            Mode::Entering(s) => Some(s.enter()),
            Mode::Looping(s) => Some(s.loop_id()),
            Mode::Land { id, .. } => Some(id),
            Mode::Swing { id, .. } => Some(id),
        };
        (base, self.overlay.map(|o| o.id))
    }

    /// The base slot's playback rate, for the inspector.
    pub(crate) fn rate(&self) -> f32 {
        self.gait_rate
    }

    /// The latched special idle, which holds a caster's missiles (`0x73442f`) and refuses a
    /// trajectory press of the same kit anim (`0x809f80`).
    pub(crate) fn special_idle(&self) -> Option<u16> {
        self.arm.latch()
    }

    /// A driver whose key bone plays `id` on `clip`, for a reader's test.
    #[cfg(test)]
    pub(crate) fn on_torso(clip: u16, id: u16) -> Self {
        Self {
            overlay: Some(Overlay {
                clip,
                bone: 1,
                id,
                looping: false,
                passes: 1,
                picked: false,
                kit: false,
                lifted: false,
            }),
            ..Self::default()
        }
    }

    /// A driver with `anim` latched, for a reader's test.
    #[cfg(test)]
    pub(crate) fn latched(anim: u16) -> Self {
        let mut drv = Self::default();
        drv.arm.set_latch(anim);
        drv
    }
}

/// A masked upper-body play: its clip index, key bone and requested id; `looping` marks a cast
/// hold, released only by the driver's hold logic.
#[derive(Clone, Copy)]
struct Overlay {
    clip: u16,
    bone: u16,
    id: u16,
    looping: bool,
    /// The pass whose end a looping play is over at: its first, or none once it is told so.
    passes: u32,
    /// The chooser's own pick over a seat's lower anim, which any other pick replaces.
    picked: bool,
    /// The anim-kit effect's anim, laid over a live torso's (`0x71e528`) or at one's end (`0x737ead`).
    kit: bool,
    /// Lifted off the base for a pick that is still to come, which found the torso free (`0x71e52c`).
    lifted: bool,
}

impl Default for AnimDriver {
    fn default() -> Self {
        Self {
            mode: Mode::Gait,
            gait: None,
            interact_hold: false,
            arm: driver::play::BaseArm::default(),
            pick_key: None,
            kit_on_base: None,
            moves: Default::default(),
            sheath_cur: None,
            sheath_prev: 0,
            sheath_restore: false,
            sheath_byte: None,
            sheath_swap: None,
            sheath_animate_from: None,
            overlay: None,
            // The first play's reconcile settles it.
            clip_allows_props: true,
            flinch: None,
            fall: None,
            fall_loud: false,
            fall_picked: false,
            last_arc: None,
            halted_walk: None,
            deferred: None,
            loop_end: None,
            gait_rate: 1.0,
            mount_display: 0,
            last_special: None,
            base_dir: None,
            start_spent: None,
            start_over: None,
            hold_seen: None,
            seat: None,
            anim_stand_state: 0,
            anim_stand_seen: false,
            seat_lower_spent: false,
            seat_upper_spent: false,
            repicked: None,
            base_ended: false,
            unwalked: false,
            near_fall: false,
            travelled: select::move_flags::MoveFlags::empty(),
            repick_cue: RepickCue::default(),
            kit_clears: 0,
            kit_lies: false,
            seat_end: None,
            dead: false,
            passed: false,
            death_owed: None,
            dead_in_seat: false,
            lies_down: false,
            load_anim: None,
            rides: Default::default(),
            death: None,
        }
    }
}

impl AnimDriver {
    /// A driver already playing gait `id`, for tests of what reads the playing sequence.
    #[cfg(test)]
    pub(crate) fn playing_gait(id: u16) -> Self {
        Self {
            gait: Some(id),
            ..Self::default()
        }
    }

    /// A driver in the full-body one-shot `id`, for the same.
    #[cfg(test)]
    pub(crate) fn in_one_shot(id: u16) -> Self {
        Self {
            mode: Mode::Swing { id, under: None },
            ..Self::default()
        }
    }

    /// The requested id playing now; the mouse pick's bounds follow it.
    pub(crate) fn active_anim(&self) -> Option<u16> {
        match self.mode {
            Mode::Gait => self.gait,
            Mode::Entering(sp) => Some(sp.enter()),
            Mode::Looping(sp) => Some(sp.loop_id()),
            Mode::Land { id, .. } => Some(id),
            Mode::Swing { id, .. } => Some(id),
        }
    }

    /// `active_anim` through the model's fallback, the sequence actually playing (what the
    /// reconcile reads); the mode machine keeps comparing the requested id.
    pub(crate) fn resolved_anim(
        &self,
        anims: &ModelAnimations,
        catalog: Option<&AnimDataCatalog>,
    ) -> Option<u16> {
        self.active_anim().map(|id| resolved_id(anims, id, catalog))
    }

    /// The client-side sheath state (0 stowed, 1 melee, 2 ranged), `None` until driven.
    pub(crate) fn sheath_state(&self) -> Option<u8> {
        self.sheath_cur
    }

    /// The anim the setter's unarmed test reads (`0x721ed0`): the upper key bone's, else the base's.
    pub(crate) fn sheath_anim(&self) -> Option<u16> {
        self.overlay.map(|o| o.id).or_else(|| self.active_anim())
    }

    /// The setter's commit (`0x737019`-`0x73702b`): a change keeps the old state as PREV.
    fn commit_sheath(&mut self, state: u8) {
        if self.sheath_cur != Some(state) {
            self.sheath_prev = self.sheath_cur.unwrap_or(state);
            self.sheath_cur = Some(state);
        }
    }

    /// The emote setter's hand-off (`0x71a30c`-`0x71a31c`): drop a pending restore, re-base PREV.
    fn hand_off_sheath(&mut self) {
        self.sheath_restore = false;
        self.sheath_prev = self.sheath_cur.unwrap_or(self.sheath_prev);
    }

    /// Stands in for the driver's sheath state in a consumer's test.
    #[cfg(test)]
    pub(crate) fn sheathed_as(state: u8) -> Self {
        Self {
            sheath_cur: Some(state),
            ..Self::default()
        }
    }

    /// A draw/stow ceremony is in flight, or set by a toggle and not yet played: the toggle's
    /// debounce on the bones' sheath sequences (`0x6e23a0`), which the setter starts in its call.
    pub(crate) fn sheath_ceremony_active(&self) -> bool {
        self.sheath_swap.is_some() || self.sheath_animate_from.is_some()
    }

    /// The manual toggle's set inside its call (`0x736d30`, `bInstant = 0`): the state committed,
    /// the old one kept for the draw/stow the display update plays.
    pub(crate) fn toggle_sheath_to(&mut self, state: u8) {
        let old = self.sheath_cur.unwrap_or(0);
        self.commit_sheath(state);
        self.sheath_animate_from = Some(old);
    }

    /// The draw/stow a toggle set, for the display update to play.
    fn take_sheath_animate(&mut self) -> Option<u8> {
        self.sheath_animate_from.take()
    }
}

/// A unit's display in the objects' display update (`0x4d4b30` at `0x4faa74`): its gestures,
/// emotes, driver and grip, which the objects' later legs read as its walk left it.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct UnitDisplaySet;

/// A unit's pre-animate in the world render's sorted-models pass (`0x73dab0`, from `0x793450` at
/// `0x79ab2f`), ahead of the time advance that fires its keys.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct UnitPreAnimate;

/// The units' key handlers that run inside the time advance's walk (`0x81c9c0` at `0x79ac08`),
/// behind the keys and ahead of the render's other readers.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct UnitKeyHandlers;

/// The rounds of the units' keys inside [`UnitKeyHandlers`], behind the handlers that only ready a
/// model: a grab or a throw, a combat key's round, and the clips and effects that these and a
/// breath or a step start, each in the keys' order.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct KeyRounds;

/// The effect models the units' keys play, made and attached last in [`KeyRounds`].
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct KeyEffects;

/// Adds the units' completion callback (`0x73b510`) behind the walk that ends their sequences: ahead
/// of the handlers, which hear the keys at the start of what it plays, and of the animate. Nothing
/// behind it in the frame reads what it queues, so it waits for no flush.
fn answer_sequence_ends(app: &mut App) {
    app.add_systems(
        PostUpdate,
        drive_ended_units
            .run_if(|ended: Res<crate::units::scene_keys::EndedUnits>| !ended.0.is_empty())
            .in_set(benilla_world::schedule::WorldWork::Scene)
            .after(crate::game_world::go_anim::AnimKeyFire)
            .before_ignore_deferred(UnitKeyHandlers)
            .before_ignore_deferred(benilla_world::rig_anim::step_anim_players),
    );
}

/// Adds the units' key rounds ([`KeyRounds`]).
fn answer_keys(app: &mut App) {
    app.configure_sets(
        PostUpdate,
        (
            KeyRounds.in_set(UnitKeyHandlers),
            KeyEffects.in_set(KeyRounds),
        ),
    );
    app.add_systems(
        PostUpdate,
        (
            // The impact keys' round (`0x755e40` -> `0x755a60`), its `UNIT_COMBAT` raised in the
            // walk, after the world update's missile lists logged their misses.
            route_swing_impacts,
            // What the keys start on the units, a grab's or a throw's held move among it.
            play_keys.run_if(on_message::<KeyPlay>),
            blood_spurts.run_if(on_message::<SwingImpact>),
        )
            .chain()
            .in_set(KeyRounds)
            .before(KeyEffects),
    );
    app.add_message::<AnimSoundEvent>()
        .add_message::<SwingImpact>()
        .add_message::<UnansweredHit>()
        .add_message::<KeyPlay>()
        .init_resource::<PendingImpacts>();
}

/// Drives unit animation in the objects' display (`0x4d4b30`), after the frame's movement.
pub(crate) struct CreatureAnimPlugin;

impl Plugin for CreatureAnimPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SwingFlags>();
        net::register(app);
        twist::plugin(app);
        wheels::plugin(app);
        lod::plugin(app);
        breath::register(app);
        // The world render's scene (`0x4f8ea0` at `0x4fb03d`): the unit's pre-animate classifies its
        // breath (`0x71fa90` at `0x73dadc`, from the sorted-models pass `0x793450` at `0x79ab2f`) off
        // the area this frame's world update located, ahead of the time advance that fires its
        // keys (`0x81c9c0` at `0x79ac08`); the keys' handlers run inside that walk, so the ranged
        // prop's flex, the release key's latch, the nock latch, the breath's effect and the swing
        // impacts follow it.
        app.add_systems(
            PostUpdate,
            (
                classify_breath.in_set(UnitPreAnimate),
                (
                    // A wound off an attached effect's key, posed by the animate that follows.
                    play_key_wounds.run_if(on_message::<KeyWound>),
                    // The ranged prop's clip off the keys: the bow bends on `$BWP` (`0x756631`), ahead
                    // of the ammo's attach (`0x756675`); `$BWR` relaxes a bow (`0x732ebf`) or plays a
                    // gun's BowRelease (161) blast (`0x732f28`), ahead of the latch and the un-nock.
                    crate::units::ranged_flex::flex_ranged_props,
                    // `crate::units::entities`' release latch runs here (`0x715a50` at `0x732f49`).
                    drive_nock_latch,
                    // The un-nock reset, off the same `$BWR`: after the arm, or its
                    // skip-while-releasing guard cancels a gun's blast on its first frame.
                    crate::units::ranged_flex::reset_ranged_props_on_unnock,
                    fire_breath,
                )
                    .chain()
                    .in_set(UnitKeyHandlers)
                    .before(KeyRounds),
            ),
        );
        answer_keys(app);
        answer_sequence_ends(app);
        app.add_message::<SwingMessage>()
            .add_message::<DefenseAnim>()
            .add_message::<SpellClang>()
            .init_resource::<PlaySeq>()
            .init_resource::<gesture::GestureQueue>()
            .add_message::<EmoteAnim>()
            .add_message::<QueueNpcEmotes>()
            .add_message::<BaseAnimRecompute>()
            .add_message::<PrecastAnim>()
            .add_message::<MountFlourish>()
            .add_message::<WoundAnim>()
            .add_message::<KeyWound>()
            .add_message::<SheathSwapMessage>()
            .add_message::<SheathRequest>()
            .add_message::<CastEvent>()
            .add_message::<SpellGoTargets>()
            .add_message::<DestLocCast>()
            .add_message::<SpellKitSound>()
            .add_message::<SpellKitShake>()
            .add_message::<SpellKitFx>()
            .add_message::<StateDoneKit>()
            .add_message::<MissileSpawn>()
            .add_message::<MissileRelease>()
            .add_message::<spell_visual::DelayedAreaKit>()
            .add_message::<ChainProcPlay>()
            .add_message::<ChannelSpellLeft>()
            .add_message::<SpellEffectClear>()
            .add_message::<KitEffectClear>()
            .add_message::<UnitEffectClear>()
            .add_message::<AnimKitEffectAdd>()
            .add_message::<KitPush>()
            // The aura CharProc edges, drained by `crate::spell::aura_visual`.
            .add_message::<crate::spell::aura_visual::AuraProc>()
            .add_message::<crate::spell::aura_visual::BodyProcPlay>()
            .add_message::<HardLanding>()
            .add_message::<CeilingBump>()
            // The pending-morph latch, the reference's per-unit `[+0xd54]`.
            .init_resource::<MorphLatch>()
            // The kit plays waiting on a beam, held and played by the cast router.
            .init_resource::<BeamKitWaits>()
            // The held props a drawn weapon or a cast has cleared.
            .init_resource::<spell_visual::held_prop::HandProps>()
            .add_systems(
                Startup,
                (
                    load_anim_data,
                    load_spell_visuals,
                    load_blood_tables,
                    load_env_damage_table,
                )
                    .after(AssetSet::Open),
            )
            .add_observer(track_violence_level)
            .add_systems(
                Update,
                (
                    route_cast_visuals,
                    (
                        arm_loot_fx,
                        arm_go_loot_fx,
                        play_dest_loc_casts,
                        play_delayed_area_kits,
                        arm_unit_edge_fx,
                        arm_mount_poof_fx,
                    )
                        .chain(),
                    // The removal core reaps the state kit, then plays the state-done kit; the
                    // anim-kit effects apply their adds and clears before the driver reads them.
                    (
                        (arm_aura_state_fx, play_state_done_kits).chain(),
                        apply_anim_kit_effects,
                    )
                        .chain(),
                    // The reference arms the latch and replays it on a display swap; arm first,
                    // since the swap crosses from last frame's teardown, armed by the same wire
                    // burst.
                    (arm_morph_latch, replay_morph_kit).chain(),
                    (hard_landing_dust, bump_flight_ceiling).chain(),
                    emote_to_anim,
                    gesture::drive_gestures,
                    emote_queue::set_emote_queues,
                    emote_queue::drive_emote_queues,
                    // Before the driver, so the flourish lands the frame it arrived.
                    // The move's tier and its ToFly/ToGround one-shot, before the driver reads them.
                    (spline_tier::apply_spline_tiers, flourish_to_anim).chain(),
                    drive_animations,
                    // Behind the driver, whose sheath state and reconcile it reads.
                    spell_visual::held_prop::gate_held_props,
                    // Behind the driver, whose plays set the sheath state it tests (`0x715ba3`).
                    crate::units::weapon_trail::fire_weapon_trails,
                    drive_hand_grip,
                )
                    .chain()
                    // The objects' display update (`0x4d4b30` at `0x4faa74`), after the frame's
                    // packets, presses, movement and `OnUpdate` calls.
                    .in_set(UnitDisplaySet)
                    .in_set(crate::game_loop::WorldStep::Objects)
                    // Same frame as the loot kneel: the reference force-plays Loot 50 in the
                    // handler that arms the latch.
                    .after(crate::windows::loot::resolve_loot_kneel)
                    // `VisualSheath` must land before `resolve_equipment` reads it, or a sheath
                    // change double-swaps the weapon placement for a frame.
                    .before(crate::units::entities::EntityVisualsSet),
            )
            // The CharProc 11 freeze marks after the driver and the aura layer's tick, in the
            // world step ahead of the advance whose clocks it holds. `AnimRateFreeze` component
            // hooks toggle `AnimPlayer::set_frozen` (`0x735dd0`) directly.
            .add_systems(
                Update,
                crate::spell::aura_visual::apply_aura_anim_rate
                    .in_set(crate::game_loop::WorldStep::World)
                    .after(drive_animations)
                    // A freeze takes at its effect's start (`0x6f80b0`), ahead of the unit's
                    // pre-animate that reads the same node list for its tint (`0x73dc1a`).
                    .after(crate::spell::aura_visual::tick_body_procs),
            );
    }
}

/// The id this model plays for `id` (`0x826350`); identity until `AnimationData.dbc` loads.
pub(crate) fn resolved_id(
    anims: &ModelAnimations,
    id: u16,
    catalog: Option<&AnimDataCatalog>,
) -> u16 {
    resolved(anims, id, catalog).id
}

/// The id and direction mode this model plays for `id` (`0x826350`); forward identity until
/// `AnimationData.dbc` loads.
fn resolved(
    anims: &ModelAnimations,
    id: u16,
    catalog: Option<&AnimDataCatalog>,
) -> benilla_assets::ResolvedAnim {
    catalog.map_or(benilla_assets::ResolvedAnim { id, dir_flags: 0 }, |cat| {
        anims.resolve(id, cat)
    })
}

/// The BehaviorID the routing sets read for `id` on this model (`0x7176f0`, then `row+0x18`).
fn routed_behavior(anims: &ModelAnimations, id: u16, catalog: Option<&AnimDataCatalog>) -> u16 {
    select::behavior_of(resolved_id(anims, id, catalog), catalog)
}

/// The clip for a requested id, through the `AnimationData.dbc` fallback.
fn find_resolved<'a>(
    anims: &'a ModelAnimations,
    id: u16,
    catalog: Option<&AnimDataCatalog>,
) -> Option<&'a AnimClip> {
    anims.find(resolved_id(anims, id, catalog))
}

/// The clip index in `anims.clips` (and `anims.pose.clips`) for `id` after fallback resolution.
pub(crate) fn resolved_clip_index(
    anims: &ModelAnimations,
    id: u16,
    catalog: Option<&AnimDataCatalog>,
) -> Option<usize> {
    let want = resolved_id(anims, id, catalog);
    anims.clips.iter().position(|c| c.anim_id == want)
}

#[cfg(test)]
mod attack_stand_tests {
    use super::*;
    use crate::windows::cast::CastBarEdge;
    use benilla_session::net::{ClientCommand, NetCommands};

    /// StartAttack stands a seated player even on the already-engaged skip, which jumps past the
    /// stand to the auto-repeat cancel and sends no `CMSG_ATTACKSWING`.
    #[test]
    fn starting_an_attack_stands_you_even_when_the_swing_is_skipped() {
        let mut app = App::new();
        app.add_message::<SheathRequest>()
            .add_message::<crate::player::StandStateRequest>();
        // A dead-letter net channel: no packet is under test.
        let (tx, _rx) = crossbeam_channel::unbounded();
        app.insert_resource(benilla_session::net::NetCommands(tx));
        app.insert_resource(crate::spell::AutoRepeatActive(None, None, None));

        let me = app.world_mut().spawn_empty().id();
        app.add_systems(
            Update,
            move |mut commands: Commands,
                  mut auto_repeat: ResMut<crate::spell::AutoRepeatActive>,
                  mut sheath: MessageWriter<SheathRequest>,
                  net: Res<benilla_session::net::NetCommands>| {
                start_attack_local(
                    me,
                    0xdead_beef,
                    MeleeRead::attacking(true), // already engaged: the skip leg
                    None,
                    None,
                    false,
                    &mut auto_repeat,
                    &mut sheath,
                    &mut commands,
                    &net,
                    &mut Vec::new(),
                );
            },
        );
        app.update();

        let stands: Vec<u8> = app
            .world_mut()
            .resource_mut::<bevy::ecs::message::Messages<crate::player::StandStateRequest>>()
            .drain()
            .map(|r| r.state)
            .collect();
        assert_eq!(
            stands,
            vec![0],
            "StartAttack asks for stand state 0 exactly once, even on the leg that sends no swing"
        );
    }

    /// Aimed Shot's kind of row here: ranged slot, with a cast time and `InterruptFlags & 0x8`.
    const SHOT: u32 = 19434;
    const FIREBALL: u32 = 133;
    const AUTO_SHOT: u32 = 75;

    /// Us, with a pending cast of `spell_id` under count 3.
    fn casting(spell_id: u32) -> (World, crossbeam_channel::Receiver<ClientCommand>, Entity) {
        use benilla_formats::{SpellCastTime, SpellCastTimeCatalog, SpellCatalog, SpellDisplay};
        const ME: u64 = 0x10;
        let row = |attributes| SpellDisplay {
            attributes,
            casting_time_index: 5,
            interrupt_flags: 0x8,
            ..Default::default()
        };
        let mut world = World::new();
        let (tx, rx) = crossbeam_channel::unbounded();
        world.insert_resource(NetCommands(tx));
        world.insert_resource(crate::windows::action::Spells {
            catalog: SpellCatalog::from_displays(std::collections::HashMap::from([
                (SHOT, row(0x2)),
                (FIREBALL, row(0)),
            ])),
            cast_times: SpellCastTimeCatalog::from_rows([(
                5,
                SpellCastTime {
                    base_ms: 2000,
                    per_level_ms: 0,
                    minimum_ms: 0,
                },
            )]),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        let me = world
            .spawn((
                benilla_session::net::SelfPlayer,
                benilla_session::net::Guid(ME),
                benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_OBJECT_TYPE,
                    0x19,
                )])),
            ))
            .id();
        world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        world.init_resource::<benilla_session::net::GuidIndex>();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(ME, me);
        let mut pending = crate::spell::PendingCast::default();
        pending.file(crate::spell::PendingRecord::player(spell_id, 3, ME));
        world.insert_resource(pending);
        world.init_resource::<crate::spell::QueuedMeleeSpell>();
        world.insert_resource(crate::spell::AutoRepeatActive(None, None, None));
        world.init_resource::<Messages<SheathRequest>>();
        world.init_resource::<Messages<crate::player::StandStateRequest>>();
        world.init_resource::<Messages<CastEvent>>();
        world.init_resource::<crate::windows::loot::LootState>();
        world.init_resource::<crate::windows::loot::LootLatch>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        (world, rx, me)
    }

    /// The casts cancelled and the swings, in send order.
    fn sent(rx: &crossbeam_channel::Receiver<ClientCommand>) -> Vec<String> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::CancelCast { spell_id, count } => {
                    Some(format!("cancel {spell_id} {count}"))
                }
                ClientCommand::AttackSwing { .. } => Some("swing".into()),
                _ => None,
            })
            .collect()
    }

    fn enter_melee(world: &mut World) {
        world
            .run_system_cached(
                |mut seam: AttackSeam, mut ui: ResMut<crate::ui_host::script::live::UiEvents>| {
                    seam.start(0xdead_beef, false, &mut *ui);
                },
            )
            .unwrap();
        world.flush();
    }

    /// The melee enter's walk (`0x806550`): a pending ranged cast is cancelled ahead of the swing,
    /// with no repeat stop (`0x8065f6`), and no longer holds the swing back (`0x6e2797`).
    #[test]
    fn starting_a_melee_attack_cancels_a_pending_ranged_cast() {
        let (mut world, rx, _) = casting(SHOT);
        enter_melee(&mut world);
        assert_eq!(sent(&rx), [format!("cancel {SHOT} 3"), "swing".into()]);
        assert!(world
            .resource::<crate::spell::PendingCast>()
            .records()
            .is_empty());
        let edges = world
            .resource::<crate::ui_host::script::live::UiEvents>()
            .cast_edges();
        assert!(edges.iter().any(|e| matches!(
            e,
            CastBarEdge::Failed {
                spell_id: SHOT,
                cast_count: 3,
                ..
            }
        )));
        assert!(!edges.contains(&CastBarEdge::RecastStop));
    }

    /// A pending cast without the attribute is left alone.
    #[test]
    fn starting_a_melee_attack_leaves_a_pending_spell_cast() {
        let (mut world, rx, _) = casting(FIREBALL);
        enter_melee(&mut world);
        assert!(sent(&rx).is_empty(), "no cancel, and combat interrupts it");
        assert_eq!(
            world
                .resource::<crate::spell::PendingCast>()
                .records()
                .len(),
            1
        );
    }

    /// The auto-ranged path (`0x6e4a94` -> `0x6e4aa7`) is not the melee enter and walks nothing.
    #[test]
    fn the_auto_ranged_path_keeps_a_pending_ranged_cast() {
        let (mut world, rx, me) = casting(SHOT);
        world
            .run_system_cached_with(
                |In(me): In<Entity>,
                 mut seam: AttackSeam,
                 mut ui: ResMut<crate::ui_host::script::live::UiEvents>| {
                    let read = seam.melee_read(false);
                    assert!(read.ranged_cast);
                    start_attack_local(
                        me,
                        0xdead_beef,
                        read,
                        None,
                        Some(AUTO_SHOT),
                        false,
                        &mut seam.auto_repeat,
                        &mut seam.sheath,
                        &mut seam.ecs,
                        &seam.net,
                        &mut *ui,
                    );
                },
                me,
            )
            .unwrap();
        world.flush();
        assert!(sent(&rx).is_empty());
        assert_eq!(
            world
                .resource::<crate::spell::PendingCast>()
                .records()
                .len(),
            1
        );
    }

    /// The melee enter past its stand (`0x6e2797`-`0x6e27af`): a cast that combat interrupts, with
    /// no attack target, ends it before the swing; with none, the swing goes.
    #[test]
    fn a_cast_combat_interrupts_skips_the_swing_but_not_the_stand() {
        let swings = |cast_skip: bool| {
            let mut app = App::new();
            app.add_message::<SheathRequest>()
                .add_message::<crate::player::StandStateRequest>();
            let (tx, rx) = crossbeam_channel::unbounded();
            app.insert_resource(benilla_session::net::NetCommands(tx));
            app.insert_resource(crate::spell::AutoRepeatActive(None, None, None));
            let me = app.world_mut().spawn_empty().id();
            app.add_systems(
                Update,
                move |mut commands: Commands,
                      mut auto_repeat: ResMut<crate::spell::AutoRepeatActive>,
                      mut sheath: MessageWriter<SheathRequest>,
                      net: Res<benilla_session::net::NetCommands>| {
                    let read = MeleeRead {
                        cast_skip,
                        ..MeleeRead::attacking(false)
                    };
                    start_attack_local(
                        me,
                        0xdead_beef,
                        read,
                        None,
                        None,
                        false,
                        &mut auto_repeat,
                        &mut sheath,
                        &mut commands,
                        &net,
                        &mut Vec::new(),
                    );
                },
            );
            app.update();
            let stood = app
                .world_mut()
                .resource_mut::<bevy::ecs::message::Messages<crate::player::StandStateRequest>>()
                .drain()
                .count();
            assert_eq!(stood, 1, "the stand runs ahead of the skip");
            let sent = app.world().entity(me).contains::<AttackSent>();
            let swung = rx
                .try_iter()
                .filter(|c| matches!(c, benilla_session::net::ClientCommand::AttackSwing { .. }))
                .count();
            (swung, sent)
        };
        assert_eq!(swings(true), (0, false));
        assert_eq!(swings(false), (1, true));
    }
}

#[cfg(test)]
mod nock_latch_tests {
    use super::*;

    /// The `$BWP`/`$BWR` nock cycle.
    #[test]
    fn bwp_latches_and_bwr_clears_the_nock() {
        let mut app = App::new();
        app.add_message::<AnimSoundEvent>();
        app.add_systems(Update, drive_nock_latch);
        let unit = app.world_mut().spawn(NockedAmmo { display_id: 5996 }).id();
        app.world_mut().write_message(AnimSoundEvent {
            entity: unit,
            ident: *b"$BWP",
            data: 0,
            anim_id: 0,
            pos: None,
            effect: None,
        });
        app.update();
        assert!(
            app.world().entity(unit).contains::<NockLatch>(),
            "$BWP latches a unit with a cached ammo display"
        );
        app.world_mut().write_message(AnimSoundEvent {
            entity: unit,
            ident: *b"$BWR",
            data: 0,
            anim_id: 0,
            pos: None,
            effect: None,
        });
        app.update();
        assert!(
            !app.world().entity(unit).contains::<NockLatch>(),
            "$BWR clears — the arrow leaves with the shot"
        );
        let bare = app.world_mut().spawn_empty().id();
        app.world_mut().write_message(AnimSoundEvent {
            entity: bare,
            ident: *b"$BWP",
            data: 0,
            anim_id: 0,
            pos: None,
            effect: None,
        });
        app.update();
        assert!(
            !app.world().entity(bare).contains::<NockLatch>(),
            "no ammo display, no latch"
        );
    }
}

#[cfg(test)]
mod disarm_tests {
    use super::*;

    /// The ladder hides one weapon, main hand first: a disarmed dual-wielder punches with the main
    /// hand and still swings its off-hand weapon.
    #[test]
    fn disarm_hides_one_weapon_main_hand_first() {
        let worn = Wielded {
            main: Some((2, 0x7)),   // 1H sword
            off: Some((2, 0xf)),    // dagger
            ranged: Some((2, 0x2)), // bow
            ..Default::default()
        };
        let disarmed = Wielded {
            disarmed: true,
            ..worn
        };

        assert_eq!(worn.disarmed_hands(), [false; 3]);
        assert_eq!(select::swing_anim_main(worn.armed_main()), 17); // Attack1H
        assert_eq!(select::swing_anim_off(worn.armed_off()), 88); // AttackOffPierce
        assert_eq!(select::ready_anim(worn.armed_main(), worn.armed_off()), 26); // Ready1H

        // The main hand's claim skips the off-hand probe.
        assert_eq!(disarmed.disarmed_hands(), [true, false, false]);
        assert_eq!(disarmed.armed_main(), None);
        assert_eq!(disarmed.armed_off(), Some((2, 0xf)), "the off hand is KEPT");
        assert_eq!(select::swing_anim_main(disarmed.armed_main()), 16); // AttackUnarmed
        assert_eq!(select::swing_anim_off(disarmed.armed_off()), 88); // still the dagger

        // The Ready idle falls to the off-hand dagger.
        assert_eq!(
            select::ready_anim(disarmed.armed_main(), disarmed.armed_off()),
            26
        );

        // The main flag leaves the ranged slot alone (`0x718fc8`).
        assert_eq!(disarmed.armed_ranged(), Some((2, 0x2)));
        assert_eq!(select::ranged_load_anim(disarmed.ranged), 105); // LoadBow

        assert_eq!(disarmed.main, worn.main);
    }

    /// Only a weaponless main hand passes the disarm to the off hand: AttackUnarmedOff (117,
    /// `AnimationData.dbc` fallback 87).
    #[test]
    fn an_empty_main_hand_hands_the_disarm_to_the_off_hand() {
        let off_only = Wielded {
            main: None,
            off: Some((2, 0xf)),
            disarmed: true,
            ..Default::default()
        };
        assert_eq!(off_only.disarmed_hands(), [false, true, false]);
        assert_eq!(off_only.armed_off(), None);
        assert_eq!(select::swing_anim_off(off_only.armed_off()), 117);

        let torch = Wielded {
            main: Some((15, 0)), // class 15 = miscellaneous
            off: Some((2, 0xf)),
            disarmed: true,
            ..Default::default()
        };
        assert_eq!(torch.disarmed_hands(), [false, true, false]);
        assert_eq!(
            torch.armed_main(),
            Some((15, 0)),
            "a non-weapon is not taken"
        );
        assert_eq!(torch.armed_off(), None);
    }

    /// Neither hand holds a weapon: the flag hides nothing.
    #[test]
    fn the_ladder_takes_weapons_and_leaves_the_rest() {
        let shielded = Wielded {
            main: None,
            off: Some((4, 6)), // class 4 = ARMOR, subclass 6 = shield
            disarmed: true,
            ..Default::default()
        };
        assert_eq!(shielded.disarmed_hands(), [false; 3]);
        assert_eq!(shielded.armed_off(), Some((4, 6)));
    }

    /// The pure ladder over classes (`0x718fc0`), as the equipped-item search reads it.
    #[test]
    fn the_ladder_over_classes() {
        let hands = |main, off, offhand_flag| {
            [0, 1].map(|h| hand_disarmed(h, true, offhand_flag, main, off))
        };
        assert_eq!(hands(Some(2), Some(2), false), [true, false]);
        assert_eq!(hands(Some(2), None, false), [true, false]);
        assert_eq!(hands(None, Some(2), false), [false, true]);
        assert_eq!(hands(Some(4), Some(2), false), [false, true]);
        assert_eq!(hands(None, None, false), [false, false]);
        assert_eq!(hands(Some(4), Some(4), false), [false, false]);
        assert!(
            !hand_disarmed(2, true, true, Some(2), Some(2)),
            "hand 2 never"
        );
    }

    /// `UNIT_FIELD_FLAGS_2 & 0x80` takes the off hand whatever it holds (`0x719038`), alone or
    /// beside the main flag's main hand.
    #[test]
    fn the_off_hand_flag_takes_the_off_hand_with_no_weapon_test() {
        let shield = Wielded {
            main: None,
            off: Some((4, 6)),
            disarm_offhand: true,
            ..Default::default()
        };
        assert_eq!(shield.disarmed_hands(), [false, true, false]);
        assert_eq!(shield.armed_off(), None);

        let both = Wielded {
            main: Some((2, 7)),
            off: Some((2, 15)),
            disarmed: true,
            disarm_offhand: true,
            ..Default::default()
        };
        assert_eq!(both.disarmed_hands(), [true, true, false]);
        assert_eq!(both.armed_main(), None);
        assert_eq!(both.armed_off(), None);
    }

    /// `UNIT_FIELD_FLAGS_2 & 0x400` takes the ranged slot alone, and beside the main flag both go.
    #[test]
    fn the_ranged_flag_takes_the_ranged_slot_beside_the_melee_ladder() {
        let ranged = Wielded {
            main: Some((2, 7)),
            off: Some((2, 15)),
            ranged: Some((2, 2)),
            disarm_ranged: true,
            ..Default::default()
        };
        assert_eq!(ranged.disarmed_hands(), [false, false, true]);
        assert_eq!(ranged.armed_main(), ranged.main);
        assert_eq!(ranged.armed_off(), ranged.off);
        assert_eq!(ranged.armed_ranged(), None);

        let all = Wielded {
            disarmed: true,
            ..ranged
        };
        assert_eq!(all.disarmed_hands(), [true, false, true]);
        assert_eq!(all.armed_main(), None);
        assert_eq!(all.armed_off(), all.off);
    }
}
