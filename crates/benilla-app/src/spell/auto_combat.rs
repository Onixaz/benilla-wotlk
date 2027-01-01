//! The auto-ranged combat mode. With `autoRangedCombat` on and an auto-ranged spell known (the
//! modal next spell, `0x6d71e0`), the combat-mode enter (`0x6e4950`) registers the auto-combat idle
//! handler (`0x6e2be0`, at `0x6e4b3a`) instead of entering melee. Each idle the handler swings in
//! melee reach and, beyond it, leaves melee and repeats the auto-ranged spell while facing the
//! target, standing still and inside its range. The teardown (`0x6e1660`), the exit (`0x6cf2a0`)
//! and our destroy (`0x6e5142`) unregister it.

use crate::units::creature_anim::move_flags::MoveFlags;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::game_loop::IdleHandler;
use crate::ui_host::script::live::UiEvents;
use crate::units::creature_anim::move_flags;
use crate::units::creature_anim::{AttackSent, Engaged};
use benilla_session::net::{ObjectStore, SelfPlayer};

/// `autoRangedCombat` (`[0xbd091c]`, stored at `0x51dbf3`, registered "1").
#[derive(Resource, Debug)]
pub(crate) struct AutoRangedCombat(pub(crate) bool);

impl Default for AutoRangedCombat {
    fn default() -> Self {
        Self(true)
    }
}

/// The CVar's change callback; a script's set runs it inside its call
/// (`crate::host::cvars::set_in_call`), as 12340 reads the row at each use (`0x6e4995`, `0x6e2c38`,
/// `0x6e16aa`).
fn on_cvar(ev: On<crate::host::cvars::CvarChanged>, mut cvar: ResMut<AutoRangedCombat>) {
    if ev.is("autoRangedCombat") {
        cvar.0 = ev.flag();
    }
}

/// The combat-mode bits, `[player+0x1858]`.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CombatModeFlags(pub(crate) u32);

/// Far sight engaged: set by the toggle's engage (`0x6e29b5`), cleared by its release (`0x6e2a65`) and
/// the player's construction (`0x6e6b97`), and kept by the teardown's mask (`0x6e16ea`).
pub(crate) const MODE_FAR_SIGHT: u32 = 0x1;
/// In the auto-ranged combat mode (`0x6e4b3f`); the melee test `0x5140e0` reads it.
pub(crate) const MODE_AUTO: u32 = 0x2;
/// Ranged: entered beyond melee reach (`0x6e4b66`) or the spell taken up (`0x6e2d7f`).
pub(crate) const MODE_RANGED: u32 = 0x4;
/// The enter's target was not the selection's (`0x6e4b5f`): beyond melee reach the mode exits
/// (`0x6e2cce`).
pub(crate) const MODE_EXIT_RANGED: u32 = 0x8;
/// The bits the exit and the teardown clear (`0x6cf2b9`, `0x6e16ea`).
const MODE_BITS: u32 = MODE_AUTO | MODE_RANGED | MODE_EXIT_RANGED;

impl CombatModeFlags {
    /// The auto-ranged mode's bit.
    pub(crate) fn auto(self) -> bool {
        self.0 & MODE_AUTO != 0
    }
}

/// The modal next spell (`0x6d71e0`): the known auto-ranged spell while `autoRangedCombat` is on.
#[derive(SystemParam)]
pub(crate) struct ModalNextSpell<'w> {
    cvar: Option<Res<'w, AutoRangedCombat>>,
    learned: Option<Res<'w, crate::windows::action::LearnedAbilities>>,
}

impl ModalNextSpell<'_> {
    /// The spell, `None` for 0.
    pub(crate) fn get(&self) -> Option<u32> {
        modal(self.cvar.as_deref(), self.learned.as_deref())
    }
}

/// `0x6d71e0` over its two reads; a harness without the CVar reads its default, on.
fn modal(
    cvar: Option<&AutoRangedCombat>,
    learned: Option<&crate::windows::action::LearnedAbilities>,
) -> Option<u32> {
    if cvar.is_some_and(|c| !c.0) {
        return None;
    }
    learned?.auto_ranged
}

/// The teardown's mode half (`0x6e169a`-`0x6e16f4`): with an auto-ranged spell set, its clear
/// (`0x6e16a5`) and the auto-repeat cancel when the repeating spell is the modal one
/// (`0x6e16bf`-`0x6e16ca`); then the auto-ranged reason's clear (`0x6e16d2` -> `0x7fe190`), the
/// handler's unregister and the bits' clear (`0x6e16e5`, `0x6e16ea`), once the system's commands
/// apply.
pub(crate) fn leave_mode(
    modal: Option<u32>,
    entity: Option<Entity>,
    auto_repeat: &mut crate::spell::AutoRepeatActive,
    ecs: &mut Commands,
    net: &benilla_session::net::NetCommands,
    sink: &mut dyn crate::windows::action::signals::SignalSink,
) {
    if auto_repeat.ranged().is_some() {
        auto_repeat.set_ranged(None, sink);
        if auto_repeat.0 == modal {
            crate::units::creature_anim::cancel_auto_repeat_local(
                entity,
                auto_repeat,
                ecs,
                net,
                sink,
            );
        }
    }
    ecs.queue(|world: &mut World| {
        if let Some(mut last) = world.get_resource_mut::<crate::windows::action::LastFailure>() {
            last.clear_auto_ranged_reason();
        }
        if let Some(mut flags) = world.get_resource_mut::<CombatModeFlags>() {
            flags.0 &= !MODE_BITS;
        }
        crate::game_loop::unregister_idle(world, IdleHandler::AutoCombat);
        crate::host::bindings::refresh_combat_binding_layer(world);
    });
}

/// Our destroy's mode half (`0x6e5133`-`0x6e5151`), after the world leave: the auto-ranged spell's
/// clear (`0x6e5136` -> `0x7fe140`), the handler's unregister (`0x6e5142`), the bits' clear
/// (`0x6e5147`), and combat binding mode update (`0x6e5151`).
pub(crate) fn at_destroy(world: &mut World) {
    step(world, clear_ranged_spell, ());
    crate::game_loop::unregister_idle(world, IdleHandler::AutoCombat);
    if let Some(mut flags) = world.get_resource_mut::<CombatModeFlags>() {
        flags.0 &= !MODE_BITS;
    }
    crate::host::bindings::refresh_combat_binding_layer(world);
}

/// The auto-ranged spell's clear (`0x7fe140` with 0), in a world that may have no spell state.
fn clear_ranged_spell(
    auto_repeat: Option<ResMut<crate::spell::AutoRepeatActive>>,
    mut ui: ResMut<UiEvents>,
) {
    if let Some(mut auto_repeat) = auto_repeat {
        auto_repeat.set_ranged(None, &mut *ui);
    }
}

/// Our player as the steps read it: entity, place, fields, `Engaged`, the swing-sent target.
type Us = (
    Entity,
    &'static Transform,
    &'static ObjectStore,
    Has<Engaged>,
    Has<AttackSent>,
);

/// What the enter and the handler read of us and the unit they act on, at the step.
#[derive(SystemParam)]
struct Sight<'w, 's> {
    me: Query<'w, 's, Us, With<SelfPlayer>>,
    units: Query<'w, 's, (&'static Transform, &'static ObjectStore)>,
    index: Option<Res<'w, benilla_session::net::GuidIndex>>,
    selection: Option<Res<'w, crate::target::Selection>>,
    modal: ModalNextSpell<'w>,
    mode: Option<Res<'w, CombatModeFlags>>,
    auto_repeat: Option<Res<'w, crate::spell::AutoRepeatActive>>,
    player: Option<Res<'w, crate::player::Player>>,
    auto_dismount: Option<Res<'w, crate::spell::cast_target::AutoDismount>>,
    factions: Option<Res<'w, crate::target::Factions>>,
    reputations: Option<Res<'w, benilla_session::net::Reputations>>,
    group: Option<Res<'w, crate::windows::party::GroupState>>,
    spells: Option<Res<'w, crate::windows::action::Spells>>,
    spell_mods: Option<Res<'w, crate::spell::SpellModifiers>>,
    range_units: crate::spell::RangeUnits<'w, 's>,
}

/// One look at us and a unit.
#[derive(Clone, Copy, Debug)]
struct Look {
    me: Entity,
    target: u64,
    /// `UNIT_FLAG_PACIFIED` on us (`0x6e4aca`).
    pacified: bool,
    /// `SMSG_CLIENT_CONTROL_UPDATE` took our control (`[0xbcfb8c]`, `0x6e4ada`).
    no_control: bool,
    /// `PLAYER_FLAGS & 0x1000000` (`0x6e4aed`).
    locked_out: bool,
    /// The attack-now check (`0x729a70`).
    can_attack: bool,
    /// In melee reach (`0x71b820`): `max(rA + rB + 4/3, 5)` past the 3D distance.
    in_reach: bool,
    /// The melee test's attack bit (`0x71af90`), our swing-sent target.
    attacking: bool,
    /// The server's attack start on us, the stop's own gate.
    engaged: bool,
    flags: u32,
    /// The auto-repeating spell (`0x7fe130`) and the auto-ranged one (`0x7fe180`).
    repeating: Option<u32>,
    ranged: Option<u32>,
    modal: Option<u32>,
    /// The modal spell's min and max range toward the unit (`0x802c30`).
    range: (f32, f32),
    /// The 3D distance squared.
    d2: f32,
    /// The move direction against the way to the unit (`0x6e2d86`-`0x6e2daa`).
    facing: bool,
    /// A forward, back or turn bit (`[+0x44] & 0x33`, `0x6e2dbd`).
    moving: bool,
}

/// The move direction (`0x987e30`, `0x987ef0`) where the handler's gate lets it count, with no
/// forward or back bit: the strafe axis while strafing, else the facing, pitched while swimming or
/// flying.
fn move_direction(flags: MoveFlags, facing: f32, pitch: f32) -> [f32; 3] {
    let (c, s) = (facing.cos(), facing.sin());
    if flags.intersects(move_flags::STRAFE_LEFT) {
        return [-s, c, 0.0];
    }
    if flags.intersects(move_flags::STRAFE_RIGHT) {
        return [s, -c, 0.0];
    }
    if flags.intersects(move_flags::SWIMMING | move_flags::FLYING) && pitch.abs() >= 9.536_743e-7 {
        let (pc, ps) = (pitch.cos(), pitch.sin());
        return [pc * c, pc * s, ps];
    }
    [c, s, 0.0]
}

/// Look at us and `target` (the selection's unit when `None`); `None` without our player or the
/// unit, the handler's and the enter's object lookups (`0x6e2c07`, `0x6e2c32`, `0x6e498f`).
fn look(In(target): In<Option<u64>>, sight: Sight) -> Option<Look> {
    let (me, at, own, engaged, attacking) = sight.me.single().ok()?;
    let selection = sight.selection.as_deref();
    let guid = target.or_else(|| selection.and_then(|s| s.guid))?;
    let entity = sight
        .index
        .as_deref()
        .and_then(|i| i.0.get(&guid).copied())
        .or_else(|| selection.filter(|s| s.guid == Some(guid))?.target)?;
    let (there, store) = sight.units.get(entity).ok()?;
    let fields = &own.0;
    let player = sight.player.as_deref();
    let move_word = player.map_or(MoveFlags::empty(), crate::player::Player::move_flags);
    let mounted =
        crate::spell::validator::MountedGate::player(move_word, sight.auto_dismount.as_deref());
    let none = benilla_session::net::Reputations::default();
    // `0x729a70`: alive, not refused for being mounted, the unit alive or feigning, attackable.
    let can_attack = !fields.is_dead_or_ghost()
        && !mounted.refuses(own)
        && (!store.0.unit_is_dead() || store.0.unit_dynflag_dead())
        && crate::target::can_attack(
            Some(store),
            sight.factions.as_deref(),
            sight.reputations.as_deref().unwrap_or(&none),
            crate::target::party_of(sight.group.as_deref()),
            Some(own),
        );
    let reach = crate::target::cursor_mode::melee_reach(store, own);
    let way = benilla_assets::coords::bevy_to_wow(there.translation - at.translation);
    let d2 = way[0] * way[0] + way[1] * way[1] + way[2] * way[2];
    let modal = sight.modal.get();
    let range = modal
        .and_then(|spell| {
            crate::target::cursor_mode::spell_range(
                sight.spells.as_deref(),
                sight.spell_mods.as_deref(),
                &sight.range_units,
                spell,
                sight.range_units.unit(entity),
            )
        })
        .unwrap_or((0.0, 0.0));
    let dir = move_direction(
        move_word,
        player.map_or(0.0, crate::player::Player::facing),
        player.map_or(0.0, crate::player::Player::mover_pitch),
    );
    let repeat = sight.auto_repeat.as_deref();
    Some(Look {
        me,
        target: guid,
        pacified: fields.unit_flags() & UNIT_FLAG_PACIFIED != 0,
        no_control: player.is_some_and(|p| p.control_lost),
        locked_out: fields.player_flags() & PLAYER_FLAGS_LOCKED_OUT != 0,
        can_attack,
        in_reach: reach * reach > d2,
        attacking,
        engaged,
        flags: sight.mode.as_deref().map_or(0, |m| m.0),
        repeating: repeat.and_then(|r| r.0),
        ranged: repeat.and_then(|r| r.ranged()),
        modal,
        range,
        d2,
        facing: dir[0] * way[0] + dir[1] * way[1] + dir[2] * way[2] > 0.0,
        moving: move_word.intersects(
            move_flags::FORWARD | move_flags::BACKWARD | move_flags::LEFT | move_flags::RIGHT,
        ),
    })
}

/// `UNIT_FLAG_PACIFIED`.
const UNIT_FLAG_PACIFIED: u32 = 0x2_0000;
/// The player flag the enter refuses with `ERR_CLIENT_LOCKED_OUT` (`0x6e4aed`).
pub(crate) const PLAYER_FLAGS_LOCKED_OUT: u32 = 0x100_0000;

/// Run one step of the mode with the `World` lent, its raises fired at it.
fn step<I, O, M, S>(world: &mut World, system: S, input: I::Inner<'_>) -> Option<O>
where
    I: bevy::ecs::system::SystemInput + 'static,
    O: 'static,
    S: IntoSystem<I, O, M> + 'static,
{
    crate::ui_host::script_calls::press_step(world, system, input)
}

/// Look at us and the unit, `None` without either.
fn look_now(world: &mut World, target: Option<u64>) -> Option<Look> {
    world.run_system_cached_with(look, target).ok().flatten()
}

/// The combat-mode enter's auto-ranged path (`0x6e4aa7`-`0x6e4b6d`): the pacified and control
/// gates, the locked-out refusal, the attack-now check (a refusal in the melee test tears the mode
/// down, `0x6e4b0f`-`0x6e4b25`), then the handler's registration (`0x6e4b3a`) with the mode's bit
/// (`0x6e4b3f`), and beyond melee reach the ranged bit, with the exit bit when `queue_ranged`
/// (`0x6e4b4e`-`0x6e4b66`).
pub(crate) fn enter(world: &mut World, target: u64, queue_ranged: bool) {
    let Some(look) = look_now(world, Some(target)) else {
        return;
    };
    if look.pacified || look.no_control {
        return;
    }
    if look.locked_out {
        step(world, refuse_locked_out, ());
        return;
    }
    if !look.can_attack {
        if look.flags & MODE_AUTO != 0 || look.attacking {
            step(world, teardown, look.engaged || look.attacking);
        }
        return;
    }
    crate::game_loop::register_idle(world, IdleHandler::AutoCombat);
    let mut bits = MODE_AUTO;
    if !look.in_reach {
        if queue_ranged {
            bits |= MODE_EXIT_RANGED;
        }
        bits |= MODE_RANGED;
    }
    world.get_resource_or_init::<CombatModeFlags>().0 |= bits;
    crate::host::bindings::refresh_combat_binding_layer(world);
}

/// `ERR_CLIENT_LOCKED_OUT` (`0x6e4af8`).
fn refuse_locked_out(mut ui: ResMut<UiEvents>) {
    crate::windows::action::signals::SignalSink::line(
        &mut *ui,
        benilla_ui::frames::action::errors::UiError::key("ERR_CLIENT_LOCKED_OUT"),
    );
}

/// The combat-mode teardown (`0x6e1660`) on our own look, as the far sight's engage runs it
/// (`0x6e29c9`): its stop gated on our engaged or swing-sent state (`0x6e167c`-`0x6e168c`).
pub(crate) fn teardown_ours(world: &mut World) {
    let attacking = attack_target_set(world);
    step(world, teardown, attacking);
}

/// The melee test on our player (`0x71af90`): its attack target set, by the server's attack start
/// or our swing send.
pub(crate) fn attack_target_set(world: &mut World) -> bool {
    world
        .query_filtered::<(Has<Engaged>, Has<AttackSent>), With<SelfPlayer>>()
        .iter(world)
        .next()
        .is_some_and(|(engaged, sent)| engaged || sent)
}

/// The combat-mode teardown (`0x6e1660`), its stop gated on `attacking`.
fn teardown(
    In(attacking): In<bool>,
    mut seam: crate::units::creature_anim::AttackSeam,
    mut ui: ResMut<UiEvents>,
) {
    seam.stop(attacking, &mut *ui);
}

/// The exit (`0x6cf2a0`): the auto-ranged spell's clear (`0x6cf2a5`), the unregister (`0x6cf2b1`)
/// and the bits' clear (`0x6cf2b9`).
fn exit(
    mut auto_repeat: ResMut<crate::spell::AutoRepeatActive>,
    mut flags: ResMut<CombatModeFlags>,
    mut ui: ResMut<UiEvents>,
    mut ecs: Commands,
) {
    auto_repeat.set_ranged(None, &mut *ui);
    flags.0 &= !MODE_BITS;
    ecs.queue(|world: &mut World| {
        crate::game_loop::unregister_idle(world, IdleHandler::AutoCombat);
        crate::host::bindings::refresh_combat_binding_layer(world);
    });
}

/// The auto-ranged spell set or cleared (`0x7fe140`), with the ranged bit for a set (`0x6e2d7f`).
fn set_ranged(
    In(spell): In<Option<u32>>,
    mut auto_repeat: ResMut<crate::spell::AutoRepeatActive>,
    mut flags: ResMut<CombatModeFlags>,
    mut ui: ResMut<UiEvents>,
) {
    auto_repeat.set_ranged(spell, &mut *ui);
    if spell.is_some() {
        flags.0 |= MODE_RANGED;
    }
}

/// [`melee_enter`] for a caller with the `World` lent.
pub(crate) fn enter_melee(world: &mut World, me: Entity, target: u64) {
    step(world, melee_enter, (me, target));
}

/// The melee enter at `target` (`0x6e2c8c` -> `0x6e2610`), reading us as it runs.
fn melee_enter(
    In((me, target)): In<(Entity, u64)>,
    mut seam: crate::units::creature_anim::AttackSeam,
    mut ui: ResMut<UiEvents>,
) {
    let read = seam.melee_read(false);
    let swing = seam.swing.as_deref_mut();
    crate::units::creature_anim::start_attack_local(
        me,
        target,
        read,
        swing,
        None,
        false,
        seam.auto_repeat.as_mut(),
        &mut seam.sheath,
        &mut seam.ecs,
        &seam.net,
        &mut *ui,
    );
}

/// The melee leave (`0x6e2d62` -> `0x6d5f70`): attacking, so the stop goes out.
fn melee_leave(mut seam: crate::units::creature_anim::AttackSeam) {
    crate::units::creature_anim::stop_attack_local(
        true,
        seam.swing.as_deref_mut(),
        &mut seam.ecs,
        seam.queued_melee.as_mut(),
        &seam.net,
    );
}

/// The melee leave after the stop handler restarted the repeat (`0x807616`): the gate alone.
fn melee_leave_restarted(mut seam: crate::units::creature_anim::AttackSeam) {
    let gate = seam.melee_leave_gate();
    crate::units::creature_anim::stop_attack_local(
        gate,
        seam.swing.as_deref_mut(),
        &mut seam.ecs,
        seam.queued_melee.as_mut(),
        &seam.net,
    );
}

/// `0x6d5f70` from a world caller (`0x807616`).
pub(crate) fn melee_leave_now(world: &mut World) {
    step(world, melee_leave_restarted, ());
}

/// The ranged bit's clear in melee reach (`0x6e2c91`).
fn clear_ranged_bit(mut flags: ResMut<CombatModeFlags>) {
    flags.0 &= !MODE_RANGED;
}

/// The handler's cast (`0x6e2de7` -> `0x80da40`) of the auto-ranged spell at the selection.
fn cast(
    In(spell): In<u32>,
    targeting: crate::spell::cast_target::CastTargeting,
    mut ladder: crate::spell::CastLadder,
    mut ui: ResMut<UiEvents>,
) {
    ladder.send(spell, &targeting.context(), crate::spell::CastCommit::Spell);
    ladder.press.defer(&mut ui);
}

/// The auto-combat idle handler (`0x6e2be0`), each idle while registered, on the selection.
pub(crate) fn idle(world: &mut World) {
    let Some(look) = look_now(world, None) else {
        return;
    };
    // The CVar off or no auto-ranged spell: the spell's clear alone (`0x6e2c38`-`0x6e2c4e`).
    let Some(spell) = look.modal else {
        step(world, set_ranged, None);
        return;
    };
    // In melee reach: the melee enter unless attacking, the ranged bit off (`0x6e2c61`-`0x6e2c91`).
    if look.in_reach {
        // The melee enter's own gates (`0x6e2633`-`0x6e26c2`): not attacking, its refusal tears
        // nothing down.
        if !look.attacking
            && look.can_attack
            && !look.pacified
            && !look.no_control
            && !look.locked_out
        {
            step(world, melee_enter, (look.me, look.target));
        }
        step(world, clear_ranged_bit, ());
        return;
    }
    // A spell auto-repeats: nothing (`0x6e2ca3`).
    if look.repeating.is_some() {
        return;
    }
    // The attack-now check's refusal tears the mode down (`0x6e2cb3`-`0x6e2cbe`).
    if !look.can_attack {
        step(world, teardown, look.engaged || look.attacking);
        return;
    }
    // The exit bit ends the mode beyond melee reach (`0x6e2cce`-`0x6e2cd7`).
    if look.flags & MODE_EXIT_RANGED != 0 {
        step(world, exit, ());
        return;
    }
    let (min, max) = look.range;
    // Inside the min range while attacking, the swing goes on (`0x6e2d38`-`0x6e2d4f`).
    if (min * min).partial_cmp(&look.d2) != Some(std::cmp::Ordering::Less) && look.attacking {
        return;
    }
    if look.attacking {
        step(world, melee_leave, ());
    }
    if look.ranged.is_none() {
        step(world, set_ranged, Some(spell));
    }
    // Facing it, not moving and inside the max range, the cast (`0x6e2daa`-`0x6e2de7`).
    if look.facing && !look.moving && max * max > look.d2 {
        let count = world
            .get_resource::<crate::spell::PendingCast>()
            .map(|p| p.next_count());
        step(world, cast, spell);
        // A cast that went clears the auto-ranged reason (`0x6e2def`-`0x6e2df3` -> `0x7fe190`); one
        // refused before it took its count never went.
        let went = count.is_some_and(|c| {
            let pending = world.resource::<crate::spell::PendingCast>();
            pending.next_count() != c && pending.went(c)
        });
        if went {
            if let Some(mut last) = world.get_resource_mut::<crate::windows::action::LastFailure>()
            {
                last.clear_auto_ranged_reason();
            }
        }
    }
}

/// The CVar, the mode's bits and the handler's work in its idle slot, and the far-sight bit's world leg.
pub(crate) struct AutoCombatPlugin;

impl Plugin for AutoCombatPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AutoRangedCombat>()
            .init_resource::<CombatModeFlags>()
            .init_resource::<crate::player::far_sight::FarSightCamera>()
            .add_observer(on_cvar)
            .add_systems(crate::game_loop::IdleWork(IdleHandler::AutoCombat), idle)
            // The world update's far-sight leg, ahead of the passengers' walk (`0x4fa76c`, `0x4fa7ae`).
            .add_systems(
                Update,
                crate::player::far_sight::world_update_leg
                    .run_if(crate::player::far_sight::camera_on_subject)
                    .in_set(crate::game_loop::WorldStep::Passengers),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The direction the handler tests (`0x987e30`, `0x987ef0`): the facing, the strafe axes, and
    /// the pitch only while swimming or flying.
    #[test]
    fn the_move_direction_takes_the_strafe_axis_and_the_swimming_pitch() {
        use std::f32::consts::FRAC_PI_2;
        let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5);
        assert!(near(
            move_direction(MoveFlags::empty(), 0.0, 0.5),
            [1.0, 0.0, 0.0]
        ));
        assert!(near(
            move_direction(move_flags::STRAFE_LEFT, 0.0, 0.0),
            [0.0, 1.0, 0.0]
        ));
        assert!(near(
            move_direction(move_flags::STRAFE_RIGHT, FRAC_PI_2, 0.0),
            [1.0, 0.0, 0.0]
        ));
        let p = 0.5_f32;
        assert!(near(
            move_direction(move_flags::SWIMMING, 0.0, p),
            [p.cos(), 0.0, p.sin()]
        ));
    }

    /// `0x6d71e0`: the learned auto-ranged spell while the CVar is on, none while it is off; a
    /// harness without the CVar reads its default, on.
    #[test]
    fn the_modal_next_spell_reads_the_cvar_and_the_learned_spell() {
        let learned = crate::windows::action::LearnedAbilities {
            auto_ranged: Some(75),
            ..Default::default()
        };
        assert_eq!(
            modal(Some(&AutoRangedCombat(true)), Some(&learned)),
            Some(75)
        );
        assert_eq!(modal(Some(&AutoRangedCombat(false)), Some(&learned)), None);
        assert_eq!(modal(None, Some(&learned)), Some(75));
        assert_eq!(modal(None, None), None);
    }

    /// The auto-ranged cell signals only while no spell auto-repeats, and the repeating cell only
    /// while no auto-ranged spell is set (`0x7fe14e`, `0x800a0e`, `0x8075f4`).
    #[test]
    fn each_auto_repeat_cell_signals_only_while_the_other_is_empty() {
        let mut cells = crate::spell::AutoRepeatActive::default();
        let mut seen: Vec<&'static str> = Vec::new();
        cells.set_ranged(Some(75), &mut seen);
        cells.set(75, &mut seen);
        cells.set_ranged(None, &mut seen);
        cells.clear(&mut seen);
        assert_eq!(seen, ["START_AUTOREPEAT_SPELL", "STOP_AUTOREPEAT_SPELL"]);
    }
}
