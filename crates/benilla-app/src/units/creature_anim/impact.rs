//! The melee impact frame. At receive a resolved attacker caches the swing record
//! (`attacker+0xb98`, one slot, overwritten) and plays its clip; the victim's feedback fires once,
//! when the clip crosses a `$AH0`-`$AH3` or `$CAH` key, its `UNIT_COMBAT` at that key (`0x755e40`). `$HIT` is no impact key: it re-fires only
//! the flinch and rides hit-reaction clips. `$CPP` plays the victim's defense clip and clears
//! `HitInfo & 0x2` in the record, so no flinch or blood, unless an impact key consumed the record
//! first. A whiff plays the rest of the attacker's swing at half speed (bone 0 at 0.5). A
//! superseding swing or `SMSG_ATTACKSTOP` flushes the old record through the hit feedback alone
//! (`0x755a60`), a `text_only` [`SwingImpact`]. A clip with no impact key never fires: there is no
//! timer fallback.

use bevy::prelude::*;

use super::events::AnimSoundEvent;
use super::SwingMessage;
use crate::units::names::type_flags::NO_DEFENSE_ANIM;
use benilla_session::net::ObjectStore;

/// The victim dispatcher's lootable gate (`UNIT_DYNAMIC_FLAGS` bit `0x1`): the dispatcher bails
/// before every consequence it owns, the floating number included, so a corpse you can loot shows
/// no hits. The supersede and attack-stop flushes call the number emitter directly and the whiff
/// slow-down is outside the dispatcher, so only a full dispatch is gated.
pub(crate) fn lootable_victim(stores: &Query<&ObjectStore>, victim: Option<Entity>) -> bool {
    victim.is_some_and(|v| stores.get(v).is_ok_and(|s| s.0.unit_lootable()))
}

/// A melee swing's impact moment, at the clip's attack-hit key or a flush.
#[derive(Message, Clone, Copy)]
pub(crate) struct SwingImpact {
    pub(crate) swing: SwingMessage,
    /// A supersede or attack-stop flush (the `0x14a` overwrite): the hit feedback (`0x755a60`)
    /// alone, its floating text and hit or miss sound.
    pub(crate) text_only: bool,
    /// The `$AH0`-`$AH3` digit, the attacker's `CustomAttack` column (`0x756319`); `None` for any other hit.
    pub(crate) natural: Option<u8>,
    /// The firing tag's world point, which the reference carries from the tag handler into both
    /// weapon-sound legs; `None` when no tag fired.
    pub(crate) pos: Option<Vec3>,
}

/// An attack-hit key of a unit with no round waiting (`0x7563dd`), at the key's point.
#[derive(Message, Clone, Copy, Debug, PartialEq)]
pub(crate) struct UnansweredHit {
    pub(crate) unit: Entity,
    pub(crate) pos: Option<Vec3>,
}

/// The victim's defense clip (`$CPP`), resolved in the driver by [`super::select::defense_anim`],
/// which requires the victim alive, as the client does.
#[derive(Message, Clone, Copy)]
pub(crate) struct DefenseAnim {
    pub(crate) victim: Entity,
    pub(crate) victim_state: u32,
}

/// A cast that its victim parried or blocked (`0x755850`): the clang beside its [`DefenseAnim`].
#[derive(Message, Clone, Copy)]
pub(crate) struct SpellClang {
    /// The caster, or the unit that carried its item; `None` when not streamed.
    pub(crate) attacker: Option<Entity>,
    pub(crate) victim: Entity,
    pub(crate) block: bool,
}

/// Whether a unit takes a defense clip: not feigning death, and not in the dead stand state
/// (`0x7564c6`-`0x7564e2`, `0x75585f`-`0x755879`).
pub(crate) fn defends(store: &ObjectStore) -> bool {
    !store.0.unit_feigns_death() && store.0.unit_stand_state() != 7
}

/// What a unit's event key starts on a unit's animation inside its handler, played in the keys'
/// order by [`super::driver::play_keys`].
#[derive(Message, Clone, Copy)]
pub(crate) enum KeyPlay {
    /// A whiff: the attacker's swing runs at half speed for its remainder.
    Slow(Entity),
    /// The victim's defense clip (`$CPP`).
    Defense(DefenseAnim),
    /// The victim's flinch under a hit of `hit_info` (`0x736640`).
    Flinch { victim: Entity, hit_info: u32 },
    /// A monster move the unit held ran in the handler, which re-picks its base (`0x73d28c`).
    Moved(Entity),
}

/// A swing awaiting its clip's keys (`attacker+0xb98`); `defended` latches the one `$CPP`, so a
/// variation wrap cannot defend it twice.
pub(crate) struct PendingSwing {
    pub(crate) swing: SwingMessage,
    defended: bool,
}

/// Pending swing records, one per attacker (`attacker+0xb98`).
#[derive(Resource, Default)]
pub(crate) struct PendingImpacts(pub(crate) bevy::ecs::entity::EntityHashMap<PendingSwing>);

/// The reference's attack-hit tags: `$AH0`-`$AH3`, or `$CAH`, which every character attack clip
/// authors beside an inert `$HIT`; never `$HIT`. The inner value is [`SwingImpact::natural`].
fn impact_tag(ident: &[u8; 4]) -> Option<Option<u8>> {
    match ident {
        b"$AH0" => Some(Some(0)),
        b"$AH1" => Some(Some(1)),
        b"$AH2" => Some(Some(2)),
        b"$AH3" => Some(Some(3)),
        b"$CAH" => Some(None),
        _ => None,
    }
}

/// The whiff gate: miss, dodge or evade; a parry or block still makes contact.
fn is_whiff(victim_state: u32) -> bool {
    matches!(victim_state, 0 | 2 | 6)
}

/// The round's record flushed as text only (`0x756180`).
fn flushed(swing: SwingMessage) -> SwingImpact {
    SwingImpact {
        swing,
        text_only: true,
        natural: None,
        pos: None,
    }
}

/// The handler's round for a resolved attacker (`0x756800`): the record it held flushes first
/// (`0x756180`), then `swing` waits for its clip's key; the flushed record, if one waited.
pub(crate) fn cache_swing(
    pending: &mut PendingImpacts,
    swing: SwingMessage,
) -> Option<SwingImpact> {
    let old = pending.0.insert(
        swing.attacker,
        PendingSwing {
            swing,
            defended: false,
        },
    )?;
    if benilla_assets::trace::enabled() {
        benilla_assets::trace::line(
            "fct",
            &format!(
                "flush supersede atk={:?} dmg={}",
                swing.attacker, old.swing.damage
            ),
        );
    }
    Some(flushed(old.swing))
}

/// `SMSG_ATTACKSTOP`'s flush of the attacker's record (`0x756770` -> `0x756180`); death and stun
/// arrive as it.
pub(crate) fn flush_swing(pending: &mut PendingImpacts, attacker: Entity) -> Option<SwingImpact> {
    let p = pending.0.remove(&attacker)?;
    if benilla_assets::trace::enabled() {
        benilla_assets::trace::line(
            "fct",
            &format!("flush stop atk={:?} dmg={}", attacker, p.swing.damage),
        );
    }
    Some(flushed(p.swing))
}

/// Fire the cached swings on their impact keys, the victim's `UNIT_COMBAT` at the key
/// (`0x755e40` -> `0x755a60`). Runs after the scene walk's keys ([`crate::units::scene_keys`]) so a
/// key fires the frame it is crossed. The keys' `UNIT_COMBAT` fire inside the step, in key order,
/// as the victim round raises them (`0x755a60`).
pub(crate) fn route_swing_impacts(world: &mut World) {
    crate::ui_host::script_calls::raising_step(world, route_swing_impacts_body);
}

/// [`route_swing_impacts`]'s body: what it raises fires as the step returns.
fn route_swing_impacts_body(
    mut events: MessageReader<AnimSoundEvent>,
    mut pending: ResMut<PendingImpacts>,
    entities: Query<(), With<benilla_session::net::NetEntity>>,
    stores: Query<&ObjectStore>,
    guids: Query<&benilla_session::net::Guid>,
    mounts: Query<&crate::units::entities::mount::MountBody>,
    (mut out, mut unanswered): (MessageWriter<SwingImpact>, MessageWriter<UnansweredHit>),
    mut plays: MessageWriter<KeyPlay>,
    mut ui: Option<ResMut<crate::ui_host::script::live::UiEvents>>,
    names: Option<Res<crate::units::names::NameCache>>,
) {
    for ev in events.read() {
        // A mount model's keys are its rider's (`0x734a40`).
        let unit = mounts.get(ev.entity).map_or(ev.entity, |m| m.host);
        if let Some(natural) = impact_tag(&ev.ident) {
            // The key consumes the record.
            if let Some(p) = pending.0.remove(&unit) {
                if benilla_assets::trace::enabled() {
                    benilla_assets::trace::line(
                        "fct",
                        &format!(
                            "impact tag={} atk={:?} dmg={}",
                            String::from_utf8_lossy(&ev.ident),
                            unit,
                            p.swing.damage
                        ),
                    );
                }
                if is_whiff(p.swing.victim_state) {
                    // Not behind the lootable gate: the slow-down is outside the dispatcher.
                    plays.write(KeyPlay::Slow(unit));
                }
                // A lootable victim takes nothing, not even the number; the record is consumed all
                // the same, as the reference's tag handler clears it whatever the dispatcher does.
                if lootable_victim(&stores, p.swing.victim) {
                    continue;
                }
                if let (Some(ui), Some(victim)) = (
                    ui.as_deref_mut(),
                    p.swing.victim.and_then(|v| guids.get(v).ok()),
                ) {
                    crate::frames::unit::melee_unit_combat(ui, victim.0, &p.swing);
                }
                if let Some(victim) = p.swing.victim.filter(|_| p.swing.hit_info & 0x2 != 0) {
                    plays.write(KeyPlay::Flinch {
                        victim,
                        hit_info: p.swing.hit_info,
                    });
                }
                out.write(SwingImpact {
                    swing: p.swing,
                    text_only: false,
                    natural,
                    pos: ev.pos,
                });
            } else {
                unanswered.write(UnansweredHit { unit, pos: ev.pos });
                if benilla_assets::trace::enabled() {
                    benilla_assets::trace::line(
                        "fct",
                        &format!(
                            "impact tag={} atk={:?} NO-PENDING",
                            String::from_utf8_lossy(&ev.ident),
                            unit
                        ),
                    );
                }
            }
        } else if &ev.ident == b"$CPP" {
            // The defense edits the cached record and never consumes it.
            if let Some(p) = pending.0.get_mut(&unit) {
                let store = p.swing.victim.and_then(|v| stores.get(v).ok());
                if !p.defended && store.is_none_or(defends) {
                    p.defended = true;
                    // A parry, dodge or deflect plays its own clip; in any other state a blocked
                    // amount, partial or full, plays ShieldBlock (`0x756527`).
                    let own_clip = matches!(p.swing.victim_state, 2 | 3 | 8);
                    if own_clip || p.swing.blocked != 0 {
                        // A template can refuse the clip: a parry's (`0x7564fd`), a block's
                        // (`0x75653e`) and a dodge's or deflect's (`0x75656c`).
                        let refused = store
                            .and_then(|s| s.0.object_entry())
                            .zip(names.as_deref())
                            .and_then(|(entry, n)| n.creature_record(entry))
                            .is_some_and(|r| r.type_flags & NO_DEFENSE_ANIM != 0);
                        if let Some(victim) = p.swing.victim.filter(|_| !refused) {
                            plays.write(KeyPlay::Defense(DefenseAnim {
                                victim,
                                victim_state: if own_clip { p.swing.victim_state } else { 5 },
                            }));
                        }
                        // 0x75650d clears 0x2 in the hit info (attacker+0xba8): a defended hit never flinches or bleeds.
                        p.swing.hit_info &= !0x2;
                    }
                }
            }
        }
    }
    // A despawned attacker's record drops without a flush, as the client's destructor clears it.
    if !pending.0.is_empty() {
        pending.0.retain(|e, _| entities.contains(*e));
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::message::MessageCursor;

    use super::*;

    fn swing(attacker: Entity, victim: Option<Entity>, victim_state: u32) -> SwingMessage {
        SwingMessage {
            attacker,
            victim,
            hit_info: 0x2,
            victim_state,
            damage: if victim_state == 1 { 42 } else { 0 },
            blocked: if victim_state == 5 { 30 } else { 0 },
            displayed: true,
            school: 1,
            seq: 1,
        }
    }

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<PendingImpacts>();
        app.add_message::<SwingMessage>();
        app.add_message::<AnimSoundEvent>();
        app.add_message::<SwingImpact>();
        app.add_message::<UnansweredHit>();
        app.add_message::<KeyPlay>();
        app.add_systems(Update, route_swing_impacts);
        app
    }

    /// The handler's round: the record cached, a superseded one flushed as its impact.
    fn send(app: &mut App, s: SwingMessage) {
        let flushed = cache_swing(&mut app.world_mut().resource_mut::<PendingImpacts>(), s);
        if let Some(impact) = flushed {
            app.world_mut().write_message(impact);
        }
    }

    /// `SMSG_ATTACKSTOP`'s flush, as its handler runs it.
    fn stop(app: &mut App, attacker: Entity) {
        let flushed = flush_swing(
            &mut app.world_mut().resource_mut::<PendingImpacts>(),
            attacker,
        );
        if let Some(impact) = flushed {
            app.world_mut().write_message(impact);
        }
    }

    fn unit(app: &mut App) -> Entity {
        app.world_mut()
            .spawn(benilla_session::net::NetEntity {
                kind: benilla_protocol::EntityKind::Unit,
                display_id: None,
                scale: 1.0,
            })
            .id()
    }

    fn tag(app: &mut App, entity: Entity, ident: [u8; 4]) {
        app.world_mut().write_message(AnimSoundEvent {
            entity,
            ident,
            data: 0,
            anim_id: 0,
            pos: None,
            effect: None,
        });
        app.update();
    }

    /// The impacts since the last call; one cursor per test, as a fresh one would re-read the
    /// previous frame.
    #[allow(clippy::type_complexity)]
    fn drain(
        app: &mut App,
        cursor: &mut MessageCursor<SwingImpact>,
    ) -> Vec<(u32, u32, bool, Option<u8>)> {
        let msgs = app.world().resource::<Messages<SwingImpact>>();
        cursor
            .read(msgs)
            .map(|i| {
                (
                    i.swing.hit_info,
                    i.swing.victim_state,
                    i.text_only,
                    i.natural,
                )
            })
            .collect()
    }

    fn drain_plays(app: &mut App, cursor: &mut MessageCursor<KeyPlay>) -> Vec<KeyPlay> {
        let msgs = app.world().resource::<Messages<KeyPlay>>();
        cursor.read(msgs).copied().collect()
    }

    fn drain_defenses(app: &mut App, cursor: &mut MessageCursor<KeyPlay>) -> Vec<u32> {
        let plays = drain_plays(app, cursor);
        let state = |play: &KeyPlay| match play {
            KeyPlay::Defense(d) => Some(d.victim_state),
            _ => None,
        };
        plays.iter().filter_map(state).collect()
    }

    fn drain_slows(app: &mut App, cursor: &mut MessageCursor<KeyPlay>) -> usize {
        let plays = drain_plays(app, cursor);
        let slow = |play: &&KeyPlay| matches!(play, KeyPlay::Slow(_));
        plays.iter().filter(slow).count()
    }

    /// `UNIT_DYNAMIC_FLAGS`'s UpdateField index; bit `0x1` is LOOTABLE.
    const FIELD_DYNAMIC_FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS;

    /// Give `entity` a store carrying `flags` in `UNIT_DYNAMIC_FLAGS`.
    fn dynamic_flags(app: &mut App, entity: Entity, flags: u32) {
        app.world_mut()
            .entity_mut(entity)
            .insert(benilla_session::net::ObjectStore(
                benilla_protocol::messages::ObjectFields::from_pairs(&[(
                    FIELD_DYNAMIC_FLAGS,
                    flags,
                )]),
            ));
    }

    /// The lootable gate drops the whole dispatch; the tag still consumes the record.
    #[test]
    fn a_lootable_victim_takes_no_full_dispatch() {
        let mut app = app();
        let (attacker, victim) = (unit(&mut app), unit(&mut app));
        dynamic_flags(&mut app, victim, 0x1);
        let mut cursor = MessageCursor::<SwingImpact>::default();
        send(&mut app, swing(attacker, Some(victim), 1));
        app.update();
        drain(&mut app, &mut cursor);

        tag(&mut app, attacker, *b"$CAH");
        assert!(
            drain(&mut app, &mut cursor).is_empty(),
            "a lootable victim gets nothing — not even the number",
        );
        assert!(
            !app.world()
                .resource::<PendingImpacts>()
                .0
                .contains_key(&attacker),
            "the record is still consumed by the tag",
        );
    }

    #[test]
    fn a_non_lootable_victim_still_takes_the_full_dispatch() {
        let mut app = app();
        let (attacker, victim) = (unit(&mut app), unit(&mut app));
        dynamic_flags(&mut app, victim, 0x20); // dead-looking, not lootable
        let mut cursor = MessageCursor::<SwingImpact>::default();
        send(&mut app, swing(attacker, Some(victim), 1));
        app.update();
        drain(&mut app, &mut cursor);

        tag(&mut app, attacker, *b"$CAH");
        assert_eq!(drain(&mut app, &mut cursor), vec![(0x2, 1, false, None)]);
    }

    /// A hit key with no round waiting asks for the unit's own sound, a mount's its rider's (`0x7563dd`); one that takes a round asks none.
    #[test]
    fn a_hit_key_without_a_round_is_unanswered() {
        let mut app = app();
        let (attacker, victim) = (unit(&mut app), unit(&mut app));
        let body = crate::units::entities::mount::MountBody { host: attacker };
        let mount = app.world_mut().spawn(body).id();
        let mut cursor = MessageCursor::<SwingImpact>::default();
        let mut asked = MessageCursor::<UnansweredHit>::default();
        for model in [attacker, mount] {
            for (pending, natural) in [(true, None), (false, Some(1))] {
                if pending {
                    send(&mut app, swing(attacker, Some(victim), 1));
                }
                let ident = if natural.is_some() { b"$AH1" } else { b"$CAH" };
                tag(&mut app, model, *ident);
                let impacts = drain(&mut app, &mut cursor).len();
                assert_eq!(impacts, usize::from(pending));
                let messages = app.world().resource::<Messages<UnansweredHit>>();
                let units: Vec<_> = asked.read(messages).map(|h| h.unit).collect();
                let expected: &[Entity] = if pending { &[] } else { &[attacker] };
                assert_eq!(units, expected, "pending {pending}");
            }
        }
        tag(&mut app, attacker, *b"$HIT");
        let messages = app.world().resource::<Messages<UnansweredHit>>();
        assert_eq!(asked.read(messages).count(), 0, "no attack-hit key");
    }

    /// The flushes call the number emitter directly.
    #[test]
    fn a_lootable_victim_still_gets_the_supersede_and_stop_flushes() {
        let mut app = app();
        let (attacker, victim) = (unit(&mut app), unit(&mut app));
        dynamic_flags(&mut app, victim, 0x1);
        let mut cursor = MessageCursor::<SwingImpact>::default();

        // The second swing supersedes the first, which flushes as text only.
        send(&mut app, swing(attacker, Some(victim), 1));
        app.update();
        drain(&mut app, &mut cursor);
        send(&mut app, swing(attacker, Some(victim), 1));
        app.update();
        assert_eq!(
            drain(&mut app, &mut cursor),
            vec![(0x2, 1, true, None)],
            "the superseded record still texts, gate or no gate",
        );

        // `SMSG_ATTACKSTOP` flushes the survivor the same way.
        stop(&mut app, attacker);
        app.update();
        assert_eq!(drain(&mut app, &mut cursor), vec![(0x2, 1, true, None)]);
    }

    /// The whiff slow-down is not the dispatcher's, so the gate does not stop it.
    #[test]
    fn the_whiff_slowdown_survives_the_lootable_gate() {
        let mut app = app();
        let (attacker, victim) = (unit(&mut app), unit(&mut app));
        dynamic_flags(&mut app, victim, 0x1);
        let mut impacts = MessageCursor::<SwingImpact>::default();
        let mut slows = MessageCursor::<KeyPlay>::default();
        send(&mut app, swing(attacker, Some(victim), 2)); // dodged
        app.update();
        drain(&mut app, &mut impacts);
        drain_slows(&mut app, &mut slows);

        tag(&mut app, attacker, *b"$CAH");
        assert_eq!(
            drain_slows(&mut app, &mut slows),
            1,
            "the whiff still slows"
        );
        assert!(
            drain(&mut app, &mut impacts).is_empty(),
            "but nothing dispatches"
        );
    }

    /// The first `$AH`/`$CAH` fires a swing in full, once; `$HIT` and `$CSS` never do.
    #[test]
    fn impact_fires_full_on_ah_or_cah_never_on_hit() {
        let mut app = app();
        let mut cursor = MessageCursor::<SwingImpact>::default();
        let a = unit(&mut app);
        send(&mut app, swing(a, None, 1));
        app.update();
        tag(&mut app, a, *b"$CSS");
        tag(&mut app, a, *b"$HIT");
        assert_eq!(
            drain(&mut app, &mut cursor),
            vec![],
            "$HIT must not fire it"
        );
        tag(&mut app, a, *b"$CAH");
        assert_eq!(drain(&mut app, &mut cursor), vec![(0x2, 1, false, None)]);
        app.update();
        assert!(drain(&mut app, &mut cursor).is_empty(), "fires once");
    }

    /// `$CPP` first: the defense fires once, the record loses `0x2`, and the impact still fires.
    #[test]
    fn cpp_defends_clears_flinch_then_impact_texts() {
        let mut app = app();
        let mut cursor = MessageCursor::<SwingImpact>::default();
        let mut d_cursor = MessageCursor::<KeyPlay>::default();
        let a = unit(&mut app);
        let v = unit(&mut app);
        send(&mut app, swing(a, Some(v), 3));
        app.update();
        tag(&mut app, a, *b"$CPP");
        assert_eq!(drain_defenses(&mut app, &mut d_cursor), vec![3]);
        tag(&mut app, a, *b"$CPP");
        assert_eq!(
            drain_defenses(&mut app, &mut d_cursor),
            Vec::<u32>::new(),
            "defended latch: a second $CPP is a no-op"
        );
        tag(&mut app, a, *b"$AH0");
        assert_eq!(
            drain(&mut app, &mut cursor),
            vec![(0x0, 3, false, Some(0))],
            "the impact fires with the flinch bit cleared"
        );
    }

    /// A template flagged `0x200000` refuses the parry, the block, the dodge and the deflect alike
    /// (`0x7564fd`, `0x75653e`, `0x75656c`), and the flinch bit goes all the same (`0x75650d`,
    /// `0x756552`, `0x756580`).
    #[test]
    fn a_flagged_template_plays_no_defense_clip() {
        const OBJECT_FIELD_ENTRY: u16 = 3;
        const FLAGGED: u32 = 1;
        const PLAIN: u32 = 2;
        let mut app = app();
        let mut names = crate::units::names::NameCache::default();
        for (entry, type_flags) in [(FLAGGED, NO_DEFENSE_ANIM), (PLAIN, 0)] {
            names.insert_creature(
                entry,
                Some(crate::units::names::CreatureRecord {
                    type_flags,
                    ..Default::default()
                }),
            );
        }
        app.insert_resource(names);
        let mut impacts = MessageCursor::<SwingImpact>::default();
        let mut defenses = MessageCursor::<KeyPlay>::default();
        // A partly blocked hit is state 1 with a blocked amount.
        for (state, blocked, clip) in [(2, 0, 2), (3, 0, 3), (5, 30, 5), (8, 0, 8), (1, 30, 5)] {
            for (entry, clips) in [(FLAGGED, vec![]), (PLAIN, vec![clip])] {
                let (attacker, victim) = (unit(&mut app), unit(&mut app));
                app.world_mut()
                    .entity_mut(victim)
                    .insert(benilla_session::net::ObjectStore(
                        benilla_protocol::messages::ObjectFields::from_pairs(&[(
                            OBJECT_FIELD_ENTRY,
                            entry,
                        )]),
                    ));
                let round = SwingMessage {
                    blocked,
                    ..swing(attacker, Some(victim), state)
                };
                send(&mut app, round);
                app.update();
                tag(&mut app, attacker, *b"$CPP");
                assert_eq!(
                    drain_defenses(&mut app, &mut defenses),
                    clips,
                    "victim state {state}, template {entry}"
                );
                tag(&mut app, attacker, *b"$AH0");
                assert_eq!(
                    drain(&mut app, &mut impacts),
                    vec![(0x0, state, false, Some(0))],
                    "the flinch bit is cleared, victim state {state}, template {entry}"
                );
            }
        }
    }

    /// A blocked amount plays ShieldBlock on a full block and on a partial one, which stays state 1,
    /// and drops the flinch (`0x756527`-`0x756552`); state 5 with no amount does neither.
    #[test]
    fn a_blocked_amount_defends_whatever_the_state() {
        let mut app = app();
        let mut impacts = MessageCursor::<SwingImpact>::default();
        let mut defenses = MessageCursor::<KeyPlay>::default();
        for (state, blocked, clips, hit_info) in [
            (5, 30, vec![5], 0x0),
            (1, 30, vec![5], 0x0),
            (1, 0, vec![], 0x2),
            (5, 0, vec![], 0x2),
        ] {
            let (attacker, victim) = (unit(&mut app), unit(&mut app));
            let round = SwingMessage {
                blocked,
                ..swing(attacker, Some(victim), state)
            };
            send(&mut app, round);
            app.update();
            tag(&mut app, attacker, *b"$CPP");
            let case = format!("victim state {state}, blocked {blocked}");
            assert_eq!(drain_defenses(&mut app, &mut defenses), clips, "{case}");
            tag(&mut app, attacker, *b"$AH0");
            assert_eq!(
                drain(&mut app, &mut impacts),
                vec![(hit_info, state, false, Some(0))],
                "{case}"
            );
        }
    }

    #[test]
    fn impact_first_consumes_no_late_defense() {
        let mut app = app();
        let mut cursor = MessageCursor::<SwingImpact>::default();
        let mut d_cursor = MessageCursor::<KeyPlay>::default();
        let a = unit(&mut app);
        let v = unit(&mut app);
        send(&mut app, swing(a, Some(v), 5));
        app.update();
        tag(&mut app, a, *b"$CAH");
        assert_eq!(drain(&mut app, &mut cursor), vec![(0x2, 5, false, None)]);
        tag(&mut app, a, *b"$CPP");
        assert_eq!(
            drain_defenses(&mut app, &mut d_cursor),
            Vec::<u32>::new(),
            "consumed record: no late defense"
        );
    }

    #[test]
    fn whiff_slows_on_impact_tag() {
        let mut app = app();
        let mut s_cursor = MessageCursor::<KeyPlay>::default();
        let a = unit(&mut app);
        let v = unit(&mut app);
        send(&mut app, swing(a, Some(v), 2));
        app.update();
        tag(&mut app, a, *b"$AH1");
        assert_eq!(drain_slows(&mut app, &mut s_cursor), 1, "a dodge slows");
        send(&mut app, swing(a, Some(v), 1));
        app.update();
        tag(&mut app, a, *b"$AH1");
        assert_eq!(drain_slows(&mut app, &mut s_cursor), 0, "a hit never slows");
    }

    /// The superseding swing still waits for its own key and fires in full.
    #[test]
    fn superseded_swing_flushes_text_only() {
        let mut app = app();
        let mut cursor = MessageCursor::<SwingImpact>::default();
        let a = unit(&mut app);
        send(&mut app, swing(a, None, 1));
        app.update();
        send(&mut app, swing(a, None, 5));
        app.update();
        assert_eq!(drain(&mut app, &mut cursor), vec![(0x2, 1, true, None)]);
        tag(&mut app, a, *b"$AH1");
        assert_eq!(drain(&mut app, &mut cursor), vec![(0x2, 5, false, Some(1))]);
    }

    /// An untagged record with no stop waits: there is no timer fallback.
    #[test]
    fn attack_stop_flushes_text_only() {
        let mut app = app();
        let mut cursor = MessageCursor::<SwingImpact>::default();
        let a = unit(&mut app);
        send(&mut app, swing(a, None, 1));
        app.update();
        app.update();
        assert!(drain(&mut app, &mut cursor).is_empty(), "no timer fallback");
        stop(&mut app, a);
        app.update();
        assert_eq!(drain(&mut app, &mut cursor), vec![(0x2, 1, true, None)]);
    }

    /// A key's `UNIT_COMBAT` fires inside the step, in key order, before any later system
    /// (`0x755a60`).
    #[test]
    fn each_keys_unit_combat_fires_inside_the_step() {
        let mut rig = crate::frames::lua_api::calls::raise_step_tests::RaiseRig::new(
            &["UNIT_COMBAT"],
            "(...), (select(2, ...)), (select(4, ...))",
        );
        let me = rig.me;
        let world = rig.world();
        for damage in [11, 22] {
            let attacker = world
                .spawn(benilla_session::net::NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                })
                .id();
            let hit = SwingMessage {
                damage,
                blocked: 0,
                ..swing(attacker, Some(me), 1)
            };
            cache_swing(&mut world.resource_mut::<PendingImpacts>(), hit);
            world.write_message(AnimSoundEvent {
                entity: attacker,
                ident: *b"$AH0",
                data: 0,
                anim_id: 0,
                pos: None,
                effect: None,
            });
        }
        assert_eq!(
            rig.frame(route_swing_impacts),
            [
                "UNIT_COMBAT player WOUND 11 1",
                "UNIT_COMBAT player WOUND 22 1"
            ]
        );
    }
}
