//! The 3.3.5a combat log: every combat packet's handler, as 12340 reads it, and the producers the
//! client runs itself (casts, auras, deaths, missile arrivals). Each builds its entries
//! ([`entries`]) and fires what the reference fires beside them: the centre text, `UNIT_COMBAT`
//! and the floating word or number ([`producers`]). The few chat lines 3.3.5a still prints are
//! [`chat`]'s.
//!
//! The environmental-damage log also drives animation; that handler
//! ([`crate::units::creature_anim::net`]) registers after this one. The completed swing's log runs
//! behind the round's handler, which registers it (`0x756800` -> `0x7512b0`).

use benilla_protocol::{SessionEvent, SessionEventKind};
use benilla_ui::script::MissType;
use bevy::prelude::*;

use crate::net::NetHandlerApp;
use crate::units::combat_text::CombatTextSpawn;
use crate::units::creature_anim::{defends, DefenseAnim, SpellClang};
use crate::windows::chat::ChatSink as _;
use benilla_session::net::{GuidIndex, ObjectStore, SelfGuid, ServerSoundMessage};

pub(crate) mod chat;
pub(crate) mod entries;
mod producers;
mod progress;
mod store;
#[cfg(test)]
mod tests;

pub(crate) use producers::Log;
pub(crate) use store::{cancel_waits, gameobject_landed, record_landed, CombatLog};

/// The combat log's handler registration. Added ahead of
/// [`crate::units::creature_anim::CreatureAnimPlugin`] and
/// [`crate::units::unit_auras::UnitAurasPlugin`], so the aura handler reads the table before the
/// packet lands in it.
pub(crate) struct CombatLogPlugin;

impl Plugin for CombatLogPlugin {
    fn build(&self, app: &mut App) {
        use SessionEventKind as K;
        app.init_resource::<CombatLog>()
            .init_resource::<entries::CombatLogClock>()
            .init_resource::<entries::CombatLogBackdate>()
            .add_message::<crate::units::entities::MissileMiss>()
            // The arrivals' misses log in the world update's missile lists (`0x703b00` at
            // `0x4faa88`), after every object's display (`0x4d4b30` at `0x4faa74`) and ahead of
            // the world at the camera (`0x7831a0` at `0x4faadf`).
            .add_systems(
                Update,
                log_missile_misses
                    .run_if(
                        |misses: MessageReader<crate::units::entities::MissileMiss>| {
                            !misses.is_empty()
                        },
                    )
                    .in_set(crate::game_loop::WorldStep::Lists),
            );
        app.net_handler(K::Connected, on_login)
            .net_handler(K::CombatLogBackdate, on_backdate)
            .net_handler(K::SpellDamageLog, on_spell_damage_log)
            .net_handler(K::PeriodicAuraLog, on_periodic_aura_log)
            .net_handler(K::SpellHealLog, on_spell_heal_log)
            .net_handler(K::SpellEnergizeLog, on_spell_energize_log)
            .net_handler(K::DamageShield, on_damage_shield)
            .net_handler(K::SpellLogMiss, on_spell_log_miss)
            .net_handler(K::PartyKillLog, on_party_kill_log)
            .net_handler(K::SpellInstaKillLog, on_spell_insta_kill_log)
            .net_handler(K::ProcResist, on_proc_resist)
            .net_handler(K::SpellOrDamageImmune, on_spell_or_damage_immune)
            .net_handler(K::SpellRemoveLog, on_spell_remove_log)
            .net_handler(K::DispelFailed, on_dispel_failed)
            .net_handler(K::EnchantmentLog, on_enchantment_log)
            .net_handler(K::SpellLogExecute, on_spell_log_execute)
            .net_handler(K::EnvironmentalDamageLog, on_environmental_predicted_health)
            .net_handler(K::EnvironmentalDamageLog, on_environmental_damage_log)
            .net_handler(K::BuildingDamage, on_building_damage)
            .net_handler(K::DestroyedOnDeath, on_destroyed_on_death)
            .net_handler(K::AuraUpdate, on_aura_update)
            .net_handler(K::XpGain, on_xp_gain)
            .net_handler(K::ExplorationXp, on_exploration_xp)
            .net_handler(K::LevelUp, on_level_up)
            .net_handler(K::PvpCredit, on_pvp_credit);
    }
}

/// A login clears the log and takes its timestamp base (`0x756bd0` -> `0x7538a0`).
fn on_login(In(ev): In<SessionEvent>, mut ui: ResMut<crate::ui_host::script::live::UiEvents>) {
    if let SessionEvent::Connected { .. } = ev {
        ui.world(store::reset);
    }
}

fn on_backdate(In(ev): In<SessionEvent>, mut backdate: ResMut<entries::CombatLogBackdate>) {
    if let SessionEvent::CombatLogBackdate { ms } = ev {
        backdate.0 = ms;
    }
}

fn on_spell_damage_log(In(ev): In<SessionEvent>, mut log: Log) {
    if let SessionEvent::SpellDamageLog(s) = ev {
        if benilla_assets::trace::enabled() {
            benilla_assets::trace::line(
                "fct",
                &format!(
                    "recv spelldmg atk={:#x} target={:#x} dmg={} crit={}",
                    s.caster,
                    s.target,
                    s.damage,
                    s.hit_info & benilla_protocol::messages::spell_hit_info::CRIT != 0
                ),
            );
        }
        log.spell_damage_log(&s);
    }
}

fn on_periodic_aura_log(In(ev): In<SessionEvent>, mut log: Log) {
    if let SessionEvent::PeriodicAuraLog(l) = ev {
        log.periodic_aura_log(&l);
    }
}

fn on_spell_heal_log(In(ev): In<SessionEvent>, mut log: Log) {
    if let SessionEvent::SpellHealLog(h) = ev {
        log.spell_heal_log(&h);
    }
}

fn on_spell_energize_log(In(ev): In<SessionEvent>, mut log: Log) {
    if let SessionEvent::SpellEnergizeLog(e) = ev {
        log.spell_energize_log(&e);
    }
}

fn on_damage_shield(In(ev): In<SessionEvent>, mut log: Log) {
    if let SessionEvent::DamageShield(s) = ev {
        log.damage_shield(&s);
    }
}

fn on_spell_log_miss(In(ev): In<SessionEvent>, mut log: Log) {
    if let SessionEvent::SpellLogMiss(m) = ev {
        log.spell_log_miss(&m);
    }
}

fn on_party_kill_log(In(ev): In<SessionEvent>, mut log: Log) {
    if let SessionEvent::PartyKillLog(k) = ev {
        log.party_kill(&k);
    }
}

fn on_spell_insta_kill_log(In(ev): In<SessionEvent>, mut log: Log) {
    if let SessionEvent::SpellInstaKillLog(k) = ev {
        log.instakill(&k);
    }
}

fn on_proc_resist(In(ev): In<SessionEvent>, mut log: Log) {
    if let SessionEvent::ProcResist(o) = ev {
        log.proc_resist(&o);
    }
}

/// `0x6ce3d0`: an immunity, a periodic one when the byte says so, else a damage shield's.
fn on_spell_or_damage_immune(In(ev): In<SessionEvent>, mut log: Log) {
    if let SessionEvent::SpellOrDamageImmune(o) = ev {
        log.spell_missed(o.caster, o.target, o.spell_id, 7, !o.periodic, o.periodic);
    }
}

fn on_spell_remove_log(In(ev): In<SessionEvent>, mut log: Log) {
    if let SessionEvent::SpellRemoveLog(l) = ev {
        log.spell_remove_log(&l);
    }
}

fn on_dispel_failed(In(ev): In<SessionEvent>, mut log: Log) {
    if let SessionEvent::DispelFailed(f) = ev {
        log.dispel_failed(&f);
    }
}

fn on_enchantment_log(In(ev): In<SessionEvent>, mut log: Log) {
    if let SessionEvent::EnchantmentLog(e) = ev {
        log.enchantment(&e);
    }
}

fn on_spell_log_execute(In(ev): In<SessionEvent>, mut log: Log) {
    if let SessionEvent::SpellLogExecute(x) = ev {
        log.spell_log_execute(&x);
    }
}

/// `SMSG_ENVIRONMENTALDAMAGELOG` (`0x751182`-`0x751187`): lowers the victim's predicted health
/// through `0x71c260` before plate feedback (`0x75118e`) and the combat-log entry.
fn on_environmental_predicted_health(
    In(ev): In<SessionEvent>,
    index: Res<GuidIndex>,
    mut stores: Query<&mut ObjectStore>,
) {
    let SessionEvent::EnvironmentalDamageLog(e) = ev else {
        return;
    };
    if e.damage == 0 && e.absorb == 0 && e.resist == 0 {
        return;
    }
    nudge_predicted_health(
        e.victim,
        (e.damage as i32).wrapping_neg(),
        &index,
        &mut stores,
    );
}

/// A log's predicted-health update (`0x71c260`), for a streamed unit (an object lookup, mask 8).
fn nudge_predicted_health(
    guid: u64,
    delta: i32,
    index: &GuidIndex,
    stores: &mut Query<&mut ObjectStore>,
) {
    let Some(mut store) = index
        .0
        .get(&guid)
        .and_then(|&ent| stores.get_mut(ent).ok())
        .filter(|s| s.0.is_unit())
    else {
        return;
    };
    if store
        .bypass_change_detection()
        .0
        .nudge_predicted_health(delta)
    {
        store.set_changed();
    }
}

/// [`nudge_predicted_health`] queued by a producer, at its step among the events around it.
fn queue_predicted_health(ui: &mut crate::ui_host::script::live::UiEvents, guid: u64, delta: i32) {
    ui.world(move |world| run_log(world, predicted_health_step, (guid, delta)));
}

fn predicted_health_step(
    In((guid, delta)): In<(u64, i32)>,
    index: Res<GuidIndex>,
    mut stores: Query<&mut ObjectStore>,
) {
    nudge_predicted_health(guid, delta, &index, &mut stores);
}

fn on_environmental_damage_log(In(ev): In<SessionEvent>, mut log: Log) {
    if let SessionEvent::EnvironmentalDamageLog(e) = ev {
        log.environmental(&e);
    }
}

fn on_building_damage(In(ev): In<SessionEvent>, mut log: Log) {
    if let SessionEvent::BuildingDamage(b) = ev {
        log.building_damage(&b);
    }
}

fn on_destroyed_on_death(
    In(ev): In<SessionEvent>,
    mut log: Log,
    passengers: Query<&crate::units::vehicle::Passenger>,
) {
    if let SessionEvent::DestroyedOnDeath(guid) = ev {
        // The passenger record's seated state (`[unit+0xf60]` == 3, read at `0x729277`).
        let seated = log
            .ctx
            .entity(guid)
            .and_then(|e| passengers.get(e).ok())
            .is_some_and(|p| p.state == crate::units::vehicle::SEATED);
        log.destroyed_on_death(guid, seated);
    }
}

/// The start handler's log (`0x8069e0`), queued by the cast's handler at its step: after the start's
/// `UNIT_SPELLCAST_START` (`0x806961`) and ahead of the rest of the handler; a hidden start logs
/// nothing (`0x8069c4`).
pub(crate) fn queue_cast_start(
    ui: &mut crate::ui_host::script::live::UiEvents,
    caster: u64,
    spell_id: u32,
    cast_flags: u32,
) {
    if cast_flags & 0x1 == 0 {
        ui.world(move |world| run_log(world, log_cast_start, (caster, spell_id)));
    }
}

fn log_cast_start(In((caster, spell_id)): In<(u64, u32)>, mut log: Log) {
    log.cast_start(caster, spell_id);
}

/// What the go handler's log reads off the packet (`0x80e9f3`-`0x80ec6c`).
pub(crate) struct SpellGoLog {
    pub(crate) caster: u64,
    pub(crate) item_caster: Option<u64>,
    pub(crate) spell_id: u32,
    pub(crate) cast_flags: u32,
    pub(crate) object: u64,
    pub(crate) misses: Vec<(u64, u8)>,
    pub(crate) reflects: Vec<(u64, u8)>,
}

/// The go handler's log block (`0x80e9f3`: the cast or proc entry, `0x80ec6c` / `0x80ea21`, then
/// the misses, `0x80ea7f`), queued by the cast's handler at its step: after the end's
/// `UNIT_SPELLCAST_SUCCEEDED` (`0x80e763`) and ahead of the visuals and the effect loop.
pub(crate) fn queue_spell_go(ui: &mut crate::ui_host::script::live::UiEvents, go: SpellGoLog) {
    ui.world(move |world| run_log(world, log_spell_go, go));
}

fn log_spell_go(In(go): In<SpellGoLog>, mut log: Log, mut defenses: CastDefenses) {
    log.spell_go(
        go.caster,
        go.item_caster,
        go.spell_id,
        go.cast_flags,
        go.object,
        &go.misses,
        &go.reflects,
    );
    if log.words_misses(go.spell_id) {
        let source = log.go_source(go.caster, go.item_caster);
        defenses.play(source, &go.misses);
    }
}

/// What a cast with no travel time plays on the units that dodged, parried or blocked it
/// (`0x80ebc7` -> `0x755850`): the clip, and for a parry or a block the clang.
#[derive(bevy::ecs::system::SystemParam)]
struct CastDefenses<'w, 's> {
    index: Res<'w, GuidIndex>,
    stores: Query<'w, 's, &'static ObjectStore>,
    clips: Option<ResMut<'w, Messages<DefenseAnim>>>,
    clangs: Option<ResMut<'w, Messages<SpellClang>>>,
}

impl CastDefenses<'_, '_> {
    fn play(&mut self, source: u64, misses: &[(u64, u8)]) {
        let attacker = self.index.0.get(&source).copied();
        for &(guid, code) in misses {
            // The victim states of the melee round's own clips.
            let victim_state = match MissType::from_code(code) {
                Some(MissType::Dodge) => 2,
                Some(MissType::Parry) => 3,
                Some(MissType::Block) => 5,
                _ => continue,
            };
            let Some(&victim) = self.index.0.get(&guid) else {
                continue;
            };
            if !self.stores.get(victim).is_ok_and(defends) {
                continue;
            }
            if let Some(clips) = self.clips.as_mut() {
                clips.write(DefenseAnim {
                    victim,
                    victim_state,
                });
            }
            if let Some(clangs) = self.clangs.as_mut().filter(|_| victim_state != 2) {
                clangs.write(SpellClang {
                    attacker,
                    victim,
                    block: victim_state == 5,
                });
            }
        }
    }
}

/// Runs a log step where the combat log is built; a world without it (a handler test) logs nothing.
fn run_log<I, M, S>(world: &mut World, system: S, input: I::Inner<'_>)
where
    I: bevy::ecs::system::SystemInput + 'static,
    S: IntoSystem<I, (), M> + 'static,
{
    if !world.contains_resource::<CombatLog>() {
        return;
    }
    if let Err(e) = world.run_system_cached_with(system, input) {
        error!("combat log: a cast's log step did not run: {e}");
    }
}

/// `OnAuraUpdate`'s log (`0x72f5d0`): the unit's table before the packet, diffed against it.
fn on_aura_update(
    In(ev): In<SessionEvent>,
    mut log: Log,
    auras: Query<&crate::units::unit_auras::UnitAuras>,
    clock: Res<Time<bevy::time::Real>>,
) {
    use crate::units::unit_auras::{AuraEdge, UnitAuras};
    let SessionEvent::AuraUpdate(update) = ev else {
        return;
    };
    let Some(entity) = log.ctx.entity(update.unit) else {
        return;
    };
    if !log.ctx.store(update.unit).is_some_and(ObjectStore::is_unit) {
        return;
    }
    let empty = UnitAuras::default();
    let table = auras.get(entity).unwrap_or(&empty);
    let unit = update.unit;
    for edge in table.edges(&update, clock.elapsed_secs_f64()) {
        match edge {
            AuraEdge::Added(a) => {
                log.aura_added_or_removed(unit, a.caster, a.spell_id, a.is_harmful(), true)
            }
            AuraEdge::Removed(a) => {
                log.aura_added_or_removed(unit, a.caster, a.spell_id, a.is_harmful(), false)
            }
            AuraEdge::Dose { old, aura } => log.aura_dose(
                unit,
                aura.caster,
                aura.spell_id,
                old,
                aura.stacks,
                aura.is_harmful(),
            ),
            AuraEdge::Refreshed(a) => {
                log.aura_refreshed(unit, a.caster, a.spell_id, a.is_harmful())
            }
        }
    }
}

/// A unit's death log (`0x7561ed` -> `0x752ed0`), at its death's step in the update's field watch.
pub(crate) fn unit_dead(world: &mut World, guid: u64) {
    run_producer(world, guid, |log, guid| log.unit_dead(guid));
}

/// The player's spell failure (`0x751ad0`), logged by the refusal display behind its line
/// (`0x808200`).
pub(crate) fn spell_fail(world: &mut World, spell: u32, reason: String) {
    run_producer(world, (spell, reason), |log, (spell, reason)| {
        log.spell_fail(spell, &reason);
    });
}

/// A producer and its input.
type Producer<I> = (I, fn(&mut Log, I));

/// Run one producer at the caller's step; what it queues runs in the caller's turn.
fn run_producer<I: Send + Sync + 'static>(world: &mut World, input: I, producer: fn(&mut Log, I)) {
    let ran = world.run_system_cached_with(
        |In((input, producer)): In<Producer<I>>, mut log: Log| producer(&mut log, input),
        (input, producer),
    );
    if let Err(e) = ran {
        warn!("combat_log: a producer did not run: {e}");
    }
}

/// The frame's missile arrivals that missed, each logged at its arrival (`0x702fc0`): the word,
/// the feedback and the entry, whose events fire before the next arrival's.
pub(crate) fn log_missile_misses(world: &mut World) {
    let misses = world
        .run_system_cached(
            |mut arrivals: MessageReader<crate::units::entities::MissileMiss>| {
                arrivals.read().copied().collect::<Vec<_>>()
            },
        )
        .unwrap_or_default();
    for m in misses {
        if let Err(e) = world.run_system_cached_with(missile_missed, m) {
            warn!("combat_log: a missile miss was not logged: {e}");
        }
        crate::ui_host::script::live::fire_handler_events(world);
    }
}

fn missile_missed(
    In(m): In<crate::units::entities::MissileMiss>,
    guids: Query<&benilla_session::net::Guid>,
    mut log: Log,
) {
    let (Ok(caster), Ok(target)) = (guids.get(m.caster), guids.get(m.anchor)) else {
        return;
    };
    log.cast_missed(caster.0, target.0, m.spell_id, m.code);
}

/// The XP number and line, off their own sinks.
#[derive(bevy::ecs::system::SystemParam)]
struct Progress<'w, 's> {
    index: Res<'w, GuidIndex>,
    self_guid: Res<'w, SelfGuid>,
    stores: Query<'w, 's, &'static ObjectStore>,
    text: MessageWriter<'w, CombatTextSpawn>,
    chat: ResMut<'w, crate::ui_host::script::live::UiEvents>,
}

fn on_xp_gain(
    In(ev): In<SessionEvent>,
    mut p: Progress,
    rest_states: Option<Res<crate::windows::unit::RestStates>>,
) {
    if let SessionEvent::XpGain(x) = ev {
        let me = p.self_guid.0.and_then(|g| p.index.0.get(&g).copied());
        let line = progress::xp_line(
            &x,
            p.self_guid.0,
            me.and_then(|e| p.stores.get(e).ok()),
            |guid| {
                p.index
                    .0
                    .get(&guid)
                    .and_then(|&e| p.stores.get(e).ok())
                    .is_some_and(|s| s.0.is_unit())
            },
            rest_states.as_deref(),
        );
        progress::xp_gain(x, me, line, &mut p.text, &mut p.chat);
    }
}

fn on_exploration_xp(
    In(ev): In<SessionEvent>,
    mut p: Progress,
    area_table: Option<Res<crate::game_world::area::AreaTableRes>>,
    exploration_sounds: Option<Res<crate::sound::ExplorationSounds>>,
    mut server_sounds: MessageWriter<ServerSoundMessage>,
) {
    if let SessionEvent::ExplorationXp(x) = ev {
        progress::exploration_xp(
            x,
            area_table.as_deref(),
            exploration_sounds.as_deref(),
            &p.index,
            &p.self_guid,
            &p.stores,
            &mut server_sounds,
            &mut p.chat,
        );
    }
}

fn on_level_up(In(ev): In<SessionEvent>, mut ui: ResMut<crate::ui_host::script::live::UiEvents>) {
    if let SessionEvent::LevelUp(lv) = ev {
        progress::level_tutorials(lv.level, &mut ui);
        progress::level_up(lv, &mut ui);
    }
}

/// An honor award: the line (its victim's name read in the call) and the `HONOR_GAINED` number.
/// A dishonorable kill carries negative honor, passed signed.
fn on_pvp_credit(In(ev): In<SessionEvent>, mut p: Progress) {
    if let SessionEvent::PvpCredit(credit) = ev {
        // The line, then its `HONOR_GAINED` combat text when it shows (`0x50b6d0`).
        p.chat
            .push_pvp_credit(credit.honor, credit.victim_guid, credit.victim_rank, true);
    }
}

#[cfg(test)]
mod predicted_health_tests {
    use super::*;
    use benilla_protocol::{field, messages::EnvironmentalDamageLog, ObjectFields};
    use bevy::ecs::system::RunSystemOnce;

    /// `#1845` (`0x751182`-`0x751187`): `SMSG_ENVIRONMENTALDAMAGELOG` decrements the unit's
    /// predicted health before the combat log entry is built, clamping to 1.
    #[test]
    fn environmental_damage_updates_predicted_health() {
        const VICTIM: u64 = 0x10;
        let mut world = World::new();
        let e = world
            .spawn(ObjectStore(ObjectFields::from_pairs(&[
                (field::FIELD_OBJECT_TYPE, 0x8),
                (field::FIELD_UNIT_HEALTH, 100),
                (field::FIELD_UNIT_MAXHEALTH, 100),
            ])))
            .id();
        let mut index = GuidIndex::default();
        index.0.insert(VICTIM, e);
        world.insert_resource(index);

        let ev = SessionEvent::EnvironmentalDamageLog(EnvironmentalDamageLog {
            victim: VICTIM,
            damage_type: 1, // Falling
            damage: 40,
            absorb: 0,
            resist: 0,
        });
        world
            .run_system_once_with(on_environmental_predicted_health, ev)
            .unwrap();
        assert_eq!(
            world
                .get::<ObjectStore>(e)
                .unwrap()
                .0
                .unit_predicted_health(),
            Some(60)
        );
    }
}
