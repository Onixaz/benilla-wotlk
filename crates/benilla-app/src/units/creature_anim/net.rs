//! The animation layer's packet handlers: each resolves a guid and writes one message to play on a
//! streamed unit. The environmental-damage log also feeds [`crate::spell::combat_log`], whose
//! handler is registered first and so runs first; the swing's log runs behind the round
//! (`0x756800`).

use crate::windows::chat::ChatSink as _;
use benilla_protocol::messages::{AttackSwingError, AttackerState, EnvironmentalDamageLog};
use benilla_protocol::{SessionEvent, SessionEventKind};
use bevy::prelude::*;

use super::{
    Engaged, EnvDamageTable, KitPush, MountFlourish, PendingImpacts, PlaySeq, RangedHold,
    SheathRequest, SwingImpact, SwingMessage,
};
use crate::net::NetHandlerApp;
use crate::spell::swing_refusal::SwingRefusalEdge;
use benilla_session::net::{AiReactionMessage, EmoteKind, EmoteMessage, GuidIndex, SelfGuid};
use benilla_ui::frames::action::errors::UiError;

/// Register the layer's handlers, from [`super::CreatureAnimPlugin`].
pub(super) fn register(app: &mut App) {
    use SessionEventKind as K;
    app.net_handler(K::AttackStart, on_attack_start)
        .net_handler(K::AttackStop, on_attack_stop)
        .net_handler(K::AiReaction, on_ai_reaction)
        .net_handler(K::AttackSwingError, on_swing_refusal)
        .net_handler(K::CancelCombat, on_swing_refusal)
        .net_handler(K::FeignDeathResisted, on_feign_death_resisted)
        .net_handler(K::MountSpecial, on_mount_special)
        .net_handler(K::TextEmote, on_text_emote)
        .net_handler(K::Emote, on_emote)
        .net_handler(K::PlaySpellVisual, on_play_spell_visual)
        .net_handler(K::PlaySpellImpact, on_play_spell_visual)
        .net_handler(K::AttackerState, on_attacker_state)
        // The round's log last, behind the victim's feedback (`0x756800` -> `0x7512b0`).
        .net_handler(K::AttackerState, on_attacker_state_log)
        .net_handler(K::EnvironmentalDamageLog, on_environmental_damage_log)
        .net_handler(K::AchievementEarned, on_achievement_earned)
        .net_handler(K::TitleEarned, on_title_earned);
}

fn on_attack_start(
    In(ev): In<SessionEvent>,
    mut commands: Commands,
    index: Res<GuidIndex>,
    self_guid: Res<SelfGuid>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    swing: Option<ResMut<super::SwingFlags>>,
) {
    if let SessionEvent::AttackStart { attacker, victim } = ev {
        // Our attack start clears the swing-sent flag (`0x755009`).
        if let Some(mut swing) = swing.filter(|_| self_guid.0 == Some(attacker)) {
            swing.sent = false;
        }
        attack_start(attacker, victim, &mut commands, &index, &self_guid, &mut ui);
    }
}

fn on_attack_stop(
    In(ev): In<SessionEvent>,
    mut commands: Commands,
    index: Res<GuidIndex>,
    self_guid: Res<SelfGuid>,
    transforms: Query<&Transform>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    mut flush: SwingFlushes,
    swing: Option<ResMut<super::SwingFlags>>,
) {
    if let SessionEvent::AttackStop {
        attacker,
        victim,
        face_victim,
    } = ev
    {
        // Our attack stop clears the swing-sent and stop flags (`0x756788`, `0x75678e`).
        if let Some(mut swing) = swing.filter(|_| self_guid.0 == Some(attacker)) {
            *swing = super::SwingFlags::default();
        }
        attack_stop(
            AttackStop {
                attacker,
                victim,
                face_victim,
            },
            &mut commands,
            &index,
            &self_guid,
            &transforms,
            &mut ui,
            &mut flush,
        );
    }
}

/// What a flush of an attacker's round writes (`0x756180`): the record, its text-only impact,
/// and the victims' guids its feedback signals by.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct SwingFlushes<'w, 's> {
    pending: ResMut<'w, PendingImpacts>,
    impacts: MessageWriter<'w, SwingImpact>,
    guids: Query<'w, 's, &'static benilla_session::net::Guid>,
}

impl SwingFlushes<'_, '_> {
    /// The attacker's round flushed (`0x756180`): its victim's feedback (`0x755a60`) signals at
    /// this step, and its floating text takes the text-only impact.
    fn flushed(
        &mut self,
        flushed: Option<SwingImpact>,
        ui: &mut crate::ui_host::script::live::UiEvents,
    ) {
        let Some(impact) = flushed else {
            return;
        };
        // The victim held as a unit (`0x7561b5`).
        if let Some(victim) = impact.swing.victim.and_then(|v| self.guids.get(v).ok()) {
            crate::windows::unit::melee_unit_combat(ui, victim.0, &impact.swing);
        }
        self.impacts.write(impact);
    }
}

/// The round's log (`0x7512b0`), behind the round's own handler, as `0x756800` logs last.
fn on_attacker_state_log(In(ev): In<SessionEvent>, mut log: crate::spell::combat_log::Log) {
    if let SessionEvent::AttackerState(s) = ev {
        log.swing(&s);
    }
}

/// `SMSG_AI_REACTION` (`0x716b10`).
fn on_ai_reaction(
    In(ev): In<SessionEvent>,
    index: Res<GuidIndex>,
    mut reactions: MessageWriter<AiReactionMessage>,
) {
    if let SessionEvent::AiReaction { unit, reaction } = ev {
        ai_reaction(unit, reaction, &index, &mut reactions);
    }
}

/// The swing errors and `SMSG_CANCEL_COMBAT`: a latching refusal as an edge; the silent arm
/// (`0x756a41` -> `0x756a50`) and the cancel (`0x6e2231`) run the combat-mode teardown (`0x6e1660`)
/// in the packet's turn, its stop sent and its signals fired before the next packet's handler.
fn on_swing_refusal(
    In(ev): In<SessionEvent>,
    mut edges: MessageWriter<SwingRefusalEdge>,
    mut seam: super::AttackSeam,
    engaged: Query<(), (With<benilla_session::net::SelfPlayer>, With<Engaged>)>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    let tears_down = match ev {
        SessionEvent::AttackSwingError(AttackSwingError::DeadOrUnattackable) => true,
        SessionEvent::AttackSwingError(e) => {
            attack_swing_error(e, &mut edges);
            false
        }
        SessionEvent::CancelCombat => true,
        _ => false,
    };
    // With our player present (`0x756a46`, `0x6e222d`); the stop's own engaged guard decides
    // whether it sends.
    if tears_down && !seam.me.is_empty() {
        debug!("swing stopped by the server — silently ({ev:?})");
        seam.stop(!engaged.is_empty(), &mut *ui);
    }
}

fn on_feign_death_resisted(
    In(ev): In<SessionEvent>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    if let SessionEvent::FeignDeathResisted = ev {
        feign_death_resisted(&mut *ui);
    }
}

fn on_mount_special(
    In(ev): In<SessionEvent>,
    self_guid: Res<SelfGuid>,
    index: Res<GuidIndex>,
    // Absent before a world streams, which reads as dry.
    world: Option<benilla_world::world_point::WorldPoint>,
    units: Query<(
        &GlobalTransform,
        Option<&crate::units::entities::CollisionHeight>,
    )>,
    mut out: MessageWriter<MountFlourish>,
) {
    if let SessionEvent::MountSpecial { guid } = ev {
        let deep = |e: Entity| {
            let Ok((tf, height)) = units.get(e) else {
                return false;
            };
            let wow = benilla_assets::coords::bevy_to_wow(tf.translation());
            let surface = world
                .as_ref()
                .and_then(|w| w.liquid_at(benilla_world::world_point::Subject::Unit(e), wow))
                .map(|hit| hit.surface_z);
            let h = height.copied().unwrap_or_default().0;
            deep_in_liquid(surface, wow[2], h)
        };
        mount_special(guid, &self_guid, &index, deep, &mut out);
    }
}

pub(crate) fn on_text_emote(
    In(ev): In<SessionEvent>,
    index: Res<GuidIndex>,
    mut out: MessageWriter<EmoteMessage>,
    mut chat_log: ResMut<crate::ui_host::script::live::UiEvents>,
    social: Option<Res<crate::windows::social::SocialState>>,
    mut play_seq: ResMut<PlaySeq>,
) {
    if let SessionEvent::TextEmote {
        guid,
        text_emote,
        file_index,
        target_name,
    } = ev
    {
        // An ignored performer's text emote shows nothing (`0x5040cc`).
        let ignored = social.is_some_and(|s| s.is_ignored(guid));
        self::text_emote(
            guid,
            text_emote,
            file_index,
            target_name,
            play_seq.next(),
            &index,
            &mut out,
            (!ignored).then_some(&mut *chat_log),
        );
    }
}

fn on_emote(
    In(ev): In<SessionEvent>,
    index: Res<GuidIndex>,
    mut play_seq: ResMut<PlaySeq>,
    mut out: MessageWriter<EmoteMessage>,
) {
    if let SessionEvent::Emote { guid, emote_id } = ev {
        emote(guid, emote_id, play_seq.next(), &index, &mut out);
    }
}

fn on_attacker_state(
    In(ev): In<SessionEvent>,
    index: Res<GuidIndex>,
    self_guid: Res<SelfGuid>,
    mut swings: MessageWriter<SwingMessage>,
    mut flush: SwingFlushes,
    mut sheaths: MessageWriter<SheathRequest>,
    mut edges: MessageWriter<SwingRefusalEdge>,
    stores: Query<&mut benilla_session::net::ObjectStore>,
    mut play_seq: ResMut<PlaySeq>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    if let SessionEvent::AttackerState(s) = ev {
        let (attacker, victim) = (s.attacker, s.victim);
        let on_us = self_guid.0 == Some(victim);
        attacker_state(
            s,
            &index,
            &self_guid,
            &mut swings,
            &mut flush,
            &mut sheaths,
            &mut edges,
            &stores,
            play_seq.next(),
            &mut ui,
        );
        if !index.0.contains_key(&attacker) {
            return;
        }
        if self_guid.0 == Some(attacker) {
            ui.world(move |world| own_round(world, attacker, victim));
        }
        // A held attacker's round on us selects it, a step after the round's feedback
        // (`0x756970`-`0x756990` -> `0x755020`).
        if on_us {
            ui.world(move |world| crate::target::select_round_attacker(world, attacker));
        }
        // Our own round ends the auto-move after the select (`0x75699a`, `0x7569b6`).
        ui.world(move |world| end_auto_move_on_own_round(world, attacker));
    }
}

/// Our own round clears the swing-sent flag (`0x7568fe`), and one on a victim four times the melee
/// reach away or more stops the attack (`0x756951` -> `0x6d4ad0`, `0x6d4b7c`), a queued strike
/// kept.
fn own_round(world: &mut World, me: u64, victim: u64) {
    let far = {
        let world = &*world;
        let of = |guid: u64| {
            let e = *world.get_resource::<GuidIndex>()?.0.get(&guid)?;
            let store = world.get::<benilla_session::net::ObjectStore>(e)?;
            Some((world.get::<Transform>(e)?.translation, store))
        };
        of(me)
            .zip(of(victim))
            .is_some_and(|((at, own), (to, theirs))| {
                let reach = 4.0 * crate::target::cursor_mode::melee_reach(theirs, own);
                reach * reach <= at.distance_squared(to)
            })
    };
    if let Some(mut swing) = world.get_resource_mut::<super::SwingFlags>() {
        swing.sent = false;
        swing.stop |= far;
    }
    if far {
        if let Some(net) = world.get_resource::<benilla_session::net::NetCommands>() {
            let _ = net.0.send(benilla_session::net::ClientCommand::AttackStop);
        }
    }
}

/// Our own round on the active mover ends any auto-move but the facing turn (`0x75699a`,
/// `0x7569a3`) through the tracking clear with both flags (`0x7272c0(1, 1)` at `0x7569b6`), which
/// acts on the mover global alone (`0x7272ce`): its `AUTOFOLLOW_END` and its bits' syncs run here,
/// inside the handler; the swing request does not.
fn end_auto_move_on_own_round(world: &mut World, attacker: u64) {
    let mover = world
        .get_resource::<crate::units::vehicle::MoverGlobal>()
        .map(|g| g.0);
    let ends = world
        .get_resource::<crate::player::Approach>()
        .zip(world.get_resource::<crate::player::FollowState>())
        .is_some_and(|(a, f)| a.ends_on_own_round(f));
    if Some(attacker) == mover && ends {
        crate::player::mover_sync::drop_auto_move(world, true);
    }
}

fn on_environmental_damage_log(
    In(ev): In<SessionEvent>,
    index: Res<GuidIndex>,
    table: Option<Res<EnvDamageTable>>,
    mut play_seq: ResMut<PlaySeq>,
    mut out: MessageWriter<KitPush>,
) {
    if let SessionEvent::EnvironmentalDamageLog(e) = ev {
        environmental_damage_log(e, &index, table.as_deref(), &mut play_seq, &mut out);
    }
}

fn on_play_spell_visual(
    In(ev): In<SessionEvent>,
    index: Res<GuidIndex>,
    mut play_seq: ResMut<PlaySeq>,
    mut out: MessageWriter<KitPush>,
) {
    // `SMSG_PLAY_SPELL_IMPACT` plays at stage 1 (`0x8006c0`), the visual's at stage 0 (`0x800610`).
    // Both are the same discrete play; stage 0 adds flag `0x80`, which latches the kit's anim as the
    // unit's special idle (`0x73b38e`).
    match ev {
        SessionEvent::PlaySpellVisual { unit, kit_id } => {
            play_spell_visual(unit, kit_id, 0, &index, &mut play_seq, &mut out);
        }
        SessionEvent::PlaySpellImpact { unit, kit_id } => {
            play_spell_visual(unit, kit_id, 1, &index, &mut play_seq, &mut out);
        }
        _ => {}
    }
}

/// A unit began melee auto-attack (`SMSG_ATTACKSTART`, including our own echo). Ours fires
/// `PLAYER_ENTER_COMBAT` on every packet, a new victim's too (`0x756897`).
fn attack_start(
    attacker: u64,
    victim: u64,
    commands: &mut Commands,
    index: &GuidIndex,
    self_guid: &SelfGuid,
    ui: &mut crate::ui_host::script::live::UiEvents,
) {
    // The victim's guid alone (`0x754ff0`): the Ready stage reads it at the next re-pick (`0x71e0e3`).
    debug!("net: attack start {attacker:#x} → {victim:#x}");
    // An unstreamed attacker does nothing (`0x75686c`).
    let Some(&e) = index.0.get(&attacker) else {
        return;
    };
    // Melee start drops the `0x400` weapon-visual hold: a shooter closing to melee leaves the
    // drawn idle.
    commands
        .entity(e)
        .insert(Engaged(victim))
        .remove::<RangedHold>();
    if self_guid.0 == Some(attacker) {
        ui.fire("PLAYER_ENTER_COMBAT", Vec::new());
        ui.world(crate::host::bindings::refresh_combat_binding_layer);
    }
}

/// One `SMSG_ATTACKSTOP` or `SMSG_COMBAT_EVENT_FAILED`.
struct AttackStop {
    attacker: u64,
    victim: u64,
    face_victim: bool,
}

/// A unit stopped melee auto-attack (`0x756770`): the swing ends, a set `face_victim` holds the
/// attacker's facing toward a streamed victim, and ours fires `PLAYER_LEAVE_COMBAT` on every packet
/// (`0x756b86`).
fn attack_stop(
    stop: AttackStop,
    commands: &mut Commands,
    index: &GuidIndex,
    self_guid: &SelfGuid,
    transforms: &Query<&Transform>,
    ui: &mut crate::ui_host::script::live::UiEvents,
    flush: &mut SwingFlushes,
) {
    let AttackStop {
        attacker,
        victim,
        face_victim,
    } = stop;
    debug!("net: attack stop {attacker:#x} → {victim:#x} face={face_victim}");
    let Some(&e) = index.0.get(&attacker) else {
        return;
    };
    // The victim's guid clears (`0x75677c`), read at the next re-pick. The combat
    // mode stays, so a hunter's auto-ranged outlives its leave's echo.
    commands.entity(e).remove::<(Engaged, super::AttackSent)>();
    // A pending swing flushes as text only, its feedback signalled here (`0x756770` -> `0x756180`);
    // death and stun arrive as this packet.
    let flushed = super::impact::flush_swing(&mut flush.pending, e);
    flush.flushed(flushed, ui);
    // `0x7567a5`-`0x7567ec`: the bearing from the attacker to the victim.
    let held = (face_victim && victim != 0)
        .then(|| index.0.get(&victim))
        .flatten()
        .and_then(|&v| Some((transforms.get(e).ok()?, transforms.get(v).ok()?)))
        .and_then(|(a, v)| {
            crate::net::facing_bearing(
                benilla_assets::coords::bevy_to_wow(a.translation),
                benilla_assets::coords::bevy_to_wow(v.translation),
            )
        });
    if let Some(yaw) = held {
        commands.entity(e).insert(crate::net::FacingHold::new(yaw));
    }
    if self_guid.0 == Some(attacker) {
        ui.fire("PLAYER_LEAVE_COMBAT", Vec::new());
        ui.world(crate::host::bindings::refresh_combat_binding_layer);
    }
}

/// The server refused our swing (`SMSG_ATTACKSWING_*`); [`crate::spell::swing_refusal`] owns the
/// rest.
fn attack_swing_error(error: AttackSwingError, edges: &mut MessageWriter<SwingRefusalEdge>) {
    edges.write(SwingRefusalEdge::Refused(error));
}

/// `SMSG_FEIGN_DEATH_RESISTED`: one red "Resisted" line and nothing else. The reference's handler
/// is a bare error display of 421, with no latch and no state. vmangos sends it together with
/// `SMSG_CANCEL_COMBAT` (`Unit.cpp:9469-9470`).
fn feign_death_resisted(sink: &mut dyn crate::windows::action::signals::SignalSink) {
    debug!("net: feign death resisted");
    sink.line(UiError::key("ERR_FEIGN_DEATH_RESISTED"));
}

/// A creature flared aggro or a stealth pre-aggro alert (`SMSG_AI_REACTION`).
fn ai_reaction(
    unit: u64,
    reaction: u32,
    index: &GuidIndex,
    reactions: &mut MessageWriter<AiReactionMessage>,
) {
    // Audio only: 2 hostile and 0 alert flare; any other value does nothing.
    debug!("net: ai reaction {reaction} on {unit:#x}");
    if matches!(reaction, 0 | 2) {
        if let Some(&e) = index.0.get(&unit) {
            reactions.write(AiReactionMessage {
                unit: e,
                hostile: reaction == 2,
            });
        }
    }
}

/// One melee swing (`SMSG_ATTACKERSTATEUPDATE`): the attacker's swing plays now and the victim's
/// feedback waits for the clip's attack-hit key; the log entry and the centre text are the combat
/// log's (`0x7512b0`).
fn attacker_state(
    mut s: AttackerState,
    index: &GuidIndex,
    self_guid: &SelfGuid,
    swings: &mut MessageWriter<SwingMessage>,
    flush: &mut SwingFlushes,
    sheaths: &mut MessageWriter<SheathRequest>,
    edges: &mut MessageWriter<SwingRefusalEdge>,
    stores: &Query<&mut benilla_session::net::ObjectStore>,
    seq: u64,
    ui: &mut crate::ui_host::script::live::UiEvents,
) {
    let victim = index.0.get(&s.victim).copied();
    // Our landed swing clears the refusal latch when we are the attacker and the victim resolves;
    // sent from here to keep packet order.
    if self_guid.0 == Some(s.attacker) && victim.is_some() {
        edges.write(SwingRefusalEdge::Landed);
    }
    if benilla_assets::trace::enabled() {
        benilla_assets::trace::line(
            "fct",
            &format!(
                "recv swing atk={:#x} victim={:#x} dmg={} vstate={} hit={:#x}",
                s.attacker, s.victim, s.damage, s.victim_state, s.hit_info
            ),
        );
    }
    // The full-block synthesis: a resolved victim, no damage and a blocked amount read as state 5,
    // BLOCK, before any consumer; a partial block stays state 1.
    if victim.is_some() && s.damage == 0 && s.blocked != 0 {
        s.victim_state = 5;
    }
    let swing = SwingMessage {
        attacker: Entity::PLACEHOLDER, // filled per branch below
        victim,
        hit_info: s.hit_info,
        victim_state: s.victim_state,
        damage: s.damage,
        blocked: s.blocked,
        displayed: s.displayed(),
        school: s.school_mask,
        seq,
    };
    if let Some(&e) = index.0.get(&s.attacker) {
        // A resolved attacker draws melee (sheath state 1) before any hit-info handling, even when
        // `HitInfo & 0x10000` suppresses the swing's animation; the per-animation reconcile never
        // forces melee over a drawn bow.
        sheaths.write(SheathRequest {
            entity: e,
            state: 1,
        });
        let swing = SwingMessage {
            attacker: e,
            ..swing
        };
        // The attacker's last round flushes, then this one waits for its key (`0x756904`).
        let flushed = super::impact::cache_swing(&mut flush.pending, swing);
        flush.flushed(flushed, ui);
        swings.write(swing);
    } else if swing.victim.is_some_and(|v| {
        // The unresolved-attacker leg calls the gated dispatcher, so the lootable gate applies here
        // too.
        !stores.get(v).is_ok_and(|s| s.0.unit_lootable())
    }) {
        // An attacker we cannot resolve cannot swing, so the victim's feedback fires now, in
        // full (`0x756a01` -> `0x755e40`). The placeholder attacker resolves nowhere (blood
        // defaults to the front).
        crate::windows::unit::melee_unit_combat(ui, s.victim, &swing);
        flush.impacts.write(SwingImpact {
            swing,
            text_only: false,
            natural: None,
            pos: None,
        });
    }
}

/// `SMSG_TEXT_EMOTE`: the animation needs the performer streamed, the chat line only needs their
/// name, so an off-screen emote still prints.
fn text_emote(
    guid: u64,
    text_emote: u32,
    file_index: i32,
    target_name: String,
    seq: u64,
    index: &GuidIndex,
    out: &mut MessageWriter<EmoteMessage>,
    chat_log: Option<&mut crate::ui_host::script::live::UiEvents>,
) {
    if benilla_assets::trace::enabled() {
        benilla_assets::trace::line(
            "emote",
            &format!("recv guid={guid:#x} text={text_emote} index={file_index}"),
        );
    }
    out.write(EmoteMessage {
        source: index.0.get(&guid).copied(),
        kind: EmoteKind::Text {
            text_id: text_emote,
        },
        seq,
    });
    if let Some(chat_log) = chat_log {
        chat_log.push_text_emote(guid, text_emote, target_name, file_index);
    }
}

/// `SMSG_EMOTE` (`0x6cfe70`): an `Emotes.dbc` id to play on a unit (NPC scripts, a `/`-emote's
/// animation).
fn emote(
    guid: u64,
    emote_id: u32,
    seq: u64,
    index: &GuidIndex,
    out: &mut MessageWriter<EmoteMessage>,
) {
    out.write(EmoteMessage {
        source: index.0.get(&guid).copied(),
        kind: EmoteKind::Anim(emote_id),
        seq,
    });
}

/// `SMSG_PLAY_SPELL_VISUAL` (stage 0: eating, drinking, mid-channel swaps) and
/// `SMSG_PLAY_SPELL_IMPACT` (stage 1: a trainer's learn effect): a kit play on the unit. Only a
/// streamed unit takes a [`PlaySeq`] stamp (unit typemask).
fn play_spell_visual(
    unit: u64,
    kit_id: u32,
    stage: u8,
    index: &GuidIndex,
    play_seq: &mut PlaySeq,
    out: &mut MessageWriter<KitPush>,
) {
    if let Some(&e) = index.0.get(&unit) {
        out.write(KitPush {
            entity: e,
            kit_id,
            seq: play_seq.next(),
            stage,
        });
    }
}

/// `SMSG_ENVIRONMENTALDAMAGELOG`'s visual: the damage type's kit plays on the victim like any kit
/// push. The packet plays no sound: a fall's pain grunt is the client's own landing predictor
/// (`creature_anim::env_damage`).
fn environmental_damage_log(
    e: EnvironmentalDamageLog,
    index: &GuidIndex,
    table: Option<&EnvDamageTable>,
    play_seq: &mut PlaySeq,
    out: &mut MessageWriter<KitPush>,
) {
    if let Some(&ent) = index.0.get(&e.victim) {
        if let Some(kit_id) = table.and_then(|t| t.0.kit_id(e.damage_type)) {
            debug!(
                "net: environmental damage on {:#x} (type {}, {} dmg) → kit {kit_id}",
                e.victim, e.damage_type, e.damage
            );
            // The damage handler plays its kit at stage 0 (`0x755365`).
            out.write(KitPush {
                entity: ent,
                kit_id,
                seq: play_seq.next(),
                stage: 0,
            });
        }
    }
}

/// `SMSG_MOUNTSPECIAL_ANIM`: a nearby rider rears their mount (MountSpecial, 94), unless the rider
/// is deep in liquid (`0x71cb67`). Our own guid is dropped, as we played it at send
/// (`0x71cb70`-`0x71cb81`): vmangos asks for no echo (`MovementHandler.cpp:972`) but delivers one
/// anyway unless its per-player broadcaster is on (`Object.cpp:2274`).
fn mount_special(
    guid: u64,
    self_guid: &SelfGuid,
    index: &GuidIndex,
    deep: impl Fn(Entity) -> bool,
    out: &mut MessageWriter<MountFlourish>,
) {
    if self_guid.0 != Some(guid) {
        if let Some(&e) = index.0.get(&guid) {
            if !deep(e) {
                out.write(MountFlourish { unit: e });
            }
        }
    }
}

/// The deep-in-liquid test (`0x718a20`): the liquid surface over the unit's feet stands higher
/// than half its collision height (`0x718a65`-`0x718a6c`); no liquid is a depth of 0. The depth is
/// never rounded to an f32 (`0x718a5a`-`0x718a5d`, on the 53-bit x87), and NaN is not deep. Read by
/// `SMSG_MOUNTSPECIAL_ANIM` for other riders (`0x71cb67`) and by our jump key (`0x72ec79`).
pub(crate) fn deep_in_liquid(surface_z: Option<f32>, feet_z: f32, collision_height: f32) -> bool {
    let depth = surface_z.map_or(0.0, |s| f64::from(s) - f64::from(feet_z));
    f64::from(collision_height) * 0.5 < depth
}

/// `SMSG_ACHIEVEMENT_EARNED`'s earn effect on the earning player, any player in view (`0x5b3020`).
pub(super) fn on_achievement_earned(
    In(ev): In<SessionEvent>,
    index: Res<GuidIndex>,
    db: Option<Res<crate::windows::achievement::Achievements>>,
    visuals: Option<Res<super::spell_visual::SpellVisuals>>,
    mut fx: MessageWriter<super::spell_visual::SpellKitFx>,
) {
    let SessionEvent::AchievementEarned(e) = ev else {
        return;
    };
    let plays = super::spell_visual::earn_effect_plays(
        db.as_deref().map(|d| &*d.0),
        e.achievement,
        e.silent,
    );
    let (true, Some(&entity), Some(visuals)) = (plays, index.0.get(&e.player), visuals) else {
        return;
    };
    if let Some(begin) = super::spell_visual::achievement_earn_fx(&visuals, entity) {
        debug!(
            "anim: {:#x} earned {}, the earn effect plays ({entity})",
            e.player, e.achievement
        );
        fx.write(begin);
    }
}

/// `SMSG_TITLE_EARNED`'s effect on our player, for an earned title only (`0x50c63c`).
pub(super) fn on_title_earned(
    In(ev): In<SessionEvent>,
    me: Query<Entity, With<benilla_session::net::SelfPlayer>>,
    visuals: Option<Res<super::spell_visual::SpellVisuals>>,
    mut fx: MessageWriter<super::spell_visual::SpellKitFx>,
) {
    let SessionEvent::TitleEarned { earned: true, .. } = ev else {
        return;
    };
    let (Ok(entity), Some(visuals)) = (me.single(), visuals) else {
        return;
    };
    if let Some(begin) = super::spell_visual::reputation_fx(&visuals, entity) {
        debug!("anim: title earned, the earn effect plays ({entity})");
        fx.write(begin);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    /// `0x718a20`: deep once the surface stands more than half the collision height over the feet.
    #[test]
    fn a_rider_is_deep_past_half_its_height_under_a_surface() {
        assert!(
            !deep_in_liquid(None, 10.0, 2.0),
            "no liquid is a depth of 0"
        );
        assert!(
            !deep_in_liquid(Some(11.0), 10.0, 2.0),
            "exactly half is not deep"
        );
        assert!(deep_in_liquid(Some(11.01), 10.0, 2.0));
        assert!(
            !deep_in_liquid(Some(9.0), 10.0, 2.0),
            "a surface below the feet"
        );
    }

    /// `0x718a20` never rounds the depth to an f32 (`0x718a5a`-`0x718a6c`, on the 53-bit x87): a
    /// depth of 1.01549997926 is over half of 2.031 (1.01549994946), though as an f32 it is that
    /// half exactly; and NaN is not deep.
    #[test]
    fn the_deep_test_takes_its_depth_unrounded() {
        let (level, feet) = (f32::from_bits(0x3fa9_4251), f32::from_bits(0x3e9d_19a7));
        assert_eq!(level - feet, 2.031_f32 * 0.5, "as an f32, exactly half");
        assert!(deep_in_liquid(Some(level), feet, 2.031));
        assert!(!deep_in_liquid(Some(level), feet.next_up(), 2.031));
        assert!(!deep_in_liquid(Some(f32::NAN), 0.0, 2.0), "NaN");
        assert!(!deep_in_liquid(Some(5.0), f32::NAN, 2.0), "NaN feet");
    }

    /// `0x71cb67`: a rider deep in liquid does not rear; one on land does; our own echo never.
    #[test]
    fn a_deep_rider_does_not_rear_its_mount() {
        const ME: u64 = 0x7;
        const RIDER: u64 = 0x8;
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        world.insert_resource(SelfGuid(Some(ME)));
        world.init_resource::<Messages<MountFlourish>>();
        let rider = world.spawn_empty().id();
        let me = world.spawn_empty().id();
        world.resource_mut::<GuidIndex>().0.insert(RIDER, rider);
        world.resource_mut::<GuidIndex>().0.insert(ME, me);
        for (guid, deep) in [(RIDER, true), (RIDER, false), (ME, false)] {
            world
                .run_system_once(
                    move |s: Res<SelfGuid>,
                          i: Res<GuidIndex>,
                          mut out: MessageWriter<MountFlourish>| {
                        mount_special(guid, &s, &i, |_| deep, &mut out);
                    },
                )
                .unwrap();
        }
        assert_eq!(world.resource::<Messages<MountFlourish>>().len(), 1);
    }

    /// `0x8006c0` and `0x800610` both play on a streamed unit only, and AzerothCore's trainer buy
    /// sends kit 362 on the buyer through the impact.
    #[test]
    fn the_impact_and_the_visual_both_push_their_kit_on_a_streamed_unit() {
        const BUYER: u64 = 0x42;
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        world.init_resource::<PlaySeq>();
        world.init_resource::<Messages<KitPush>>();
        let e = world.spawn_empty().id();
        world.resource_mut::<GuidIndex>().0.insert(BUYER, e);

        for ev in [
            SessionEvent::PlaySpellImpact {
                unit: BUYER,
                kit_id: 362,
            },
            SessionEvent::PlaySpellVisual {
                unit: BUYER,
                kit_id: 179,
            },
            SessionEvent::PlaySpellImpact {
                unit: 0x99,
                kit_id: 362,
            },
        ] {
            world
                .run_system_once_with(on_play_spell_visual, ev)
                .expect("the handler runs as a one-shot system");
        }
        let pushes = world.resource::<Messages<KitPush>>();
        let got: Vec<(Entity, u32, u8)> = pushes
            .iter_current_update_messages()
            .map(|p| (p.entity, p.kit_id, p.stage))
            .collect();
        assert_eq!(
            got,
            [(e, 362, 1), (e, 179, 0)],
            "the impact is stage 1, the visual stage 0, and an unstreamed unit plays nothing"
        );
    }

    /// `0x756800`: every start and stop of ours fires its combat event from the handler (`0x756897`,
    /// `0x756b86`), a new victim's start too; a stop with its flag set holds the attacker's facing toward a streamed victim
    /// (`0x7567a5`); an unstreamed attacker does nothing.
    #[test]
    fn each_attack_start_and_stop_of_ours_queues_its_event_and_a_flagged_stop_holds_the_facing() {
        use benilla_assets::coords::wow_to_bevy;
        const ME: u64 = 10;
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        world.init_resource::<SelfGuid>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<Messages<SwingImpact>>();
        world.init_resource::<PendingImpacts>();
        world.init_resource::<PlaySeq>();
        world.resource_mut::<SelfGuid>().0 = Some(ME);
        let me = world.spawn(Transform::default()).id();
        let mob = world.spawn(Transform::default()).id();
        let victim = world
            .spawn(Transform::from_translation(wow_to_bevy([0.0, 5.0, 0.0])))
            .id();
        for (g, e) in [(ME, me), (0x42, mob), (0x43, victim)] {
            world.resource_mut::<GuidIndex>().0.insert(g, e);
        }
        let start = |attacker, victim| SessionEvent::AttackStart { attacker, victim };
        let stop = |attacker, victim, face_victim| SessionEvent::AttackStop {
            attacker,
            victim,
            face_victim,
        };
        for ev in [
            start(ME, 0x42),
            start(ME, 0x43),
            stop(ME, 0x43, false),
            start(ME, 0x42),
            start(0x42, ME),
            stop(0x42, 0x43, true),
            stop(0x99, 0x43, true),
            stop(0x43, 0x99, true),
        ] {
            match ev {
                SessionEvent::AttackStart { .. } => world.run_system_once_with(on_attack_start, ev),
                _ => world.run_system_once_with(on_attack_stop, ev),
            }
            .expect("the handler runs as a one-shot system");
        }
        assert_eq!(
            world
                .resource::<crate::ui_host::script::live::UiEvents>()
                .names(),
            [
                "PLAYER_ENTER_COMBAT",
                "<world>",
                "PLAYER_ENTER_COMBAT",
                "<world>",
                "PLAYER_LEAVE_COMBAT",
                "<world>",
                "PLAYER_ENTER_COMBAT",
                "<world>",
            ],
            "ENTER per start, a new victim's too, LEAVE per stop, each followed by the binding \
             mode's update (`0x756b93`); another unit's fire nothing"
        );
        assert!(world.entity(mob).contains::<crate::net::FacingHold>());
        assert!(
            !world.entity(victim).contains::<crate::net::FacingHold>(),
            "an unstreamed victim holds nothing"
        );
        assert!(!world.entity(me).contains::<crate::net::FacingHold>());
    }

    /// `0x7568fe`, `0x6d4ad0`: our round clears the swing-sent flag, and stops the attack from four
    /// times the melee reach on, by the larger of 5 yards and both reaches; a victim not held stops
    /// nothing.
    #[test]
    fn our_round_on_a_victim_out_of_all_reach_stops_the_attack() {
        use super::super::SwingFlags;
        use benilla_protocol::{field::FIELD_UNIT_COMBATREACH, ObjectFields};
        use benilla_session::net::{ClientCommand, NetCommands, ObjectStore};
        const ME: u64 = 10;
        const MOB: u64 = 0x42;
        for (reach, yards, victim, stops) in [
            (1.5_f32, 19.9, MOB, false),
            (1.5, 20.0, MOB, true),
            // 1.5 + 6 + 4/3, four times.
            (6.0, 35.0, MOB, false),
            (6.0, 35.5, MOB, true),
            (1.5, 90.0, 0x99, false),
        ] {
            let (tx, rx) = crossbeam_channel::unbounded();
            let mut world = World::new();
            world.insert_resource(NetCommands(tx));
            world.init_resource::<GuidIndex>();
            world.insert_resource(SwingFlags {
                sent: true,
                stop: false,
            });
            for (guid, reach, x) in [(ME, 1.5_f32, 0.0), (MOB, reach, yards)] {
                let store = ObjectFields::from_pairs(&[(FIELD_UNIT_COMBATREACH, reach.to_bits())]);
                let e = world
                    .spawn((Transform::from_xyz(x, 0.0, 0.0), ObjectStore(store)))
                    .id();
                world.resource_mut::<GuidIndex>().0.insert(guid, e);
            }
            own_round(&mut world, ME, victim);
            let case = format!("reach {reach}, {yards} yd, victim {victim:#x}");
            assert_eq!(
                *world.resource::<SwingFlags>(),
                SwingFlags {
                    sent: false,
                    stop: stops
                },
                "{case}"
            );
            let sent: Vec<_> = rx.try_iter().collect();
            assert_eq!(sent.len(), usize::from(stops), "{case}");
            assert!(sent.iter().all(|c| matches!(c, ClientCommand::AttackStop)));
        }
    }

    /// An attacker we do not hold has no swing and no `$CPP`: the victim's round runs at once, with
    /// the blocked amount and the flinch bit as sent (`0x756a01`).
    #[test]
    fn an_unseen_attackers_partial_block_keeps_its_amount_and_flinch() {
        const MOB: u64 = 0x42;
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        world.init_resource::<SelfGuid>();
        world.init_resource::<PlaySeq>();
        world.init_resource::<PendingImpacts>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<Messages<SwingMessage>>();
        world.init_resource::<Messages<SwingImpact>>();
        world.init_resource::<Messages<SheathRequest>>();
        world.init_resource::<Messages<SwingRefusalEdge>>();
        let victim = world.spawn(Transform::default()).id();
        world.resource_mut::<GuidIndex>().0.insert(MOB, victim);
        let round = AttackerState {
            hit_info: 0x2002,
            attacker: 0x99,
            victim: MOB,
            damage: 5,
            overkill: 0,
            victim_state: 1,
            absorb: 0,
            resist: 0,
            blocked: 30,
            melee_spell_id: 0,
            school_mask: 1,
        };
        world
            .run_system_once_with(on_attacker_state, SessionEvent::AttackerState(round))
            .expect("the handler runs as a one-shot system");
        let impacts = world.resource::<Messages<SwingImpact>>();
        let got: Vec<_> = impacts
            .iter_current_update_messages()
            .map(|i| (i.swing.blocked, i.swing.hit_info, i.swing.victim_state))
            .collect();
        assert_eq!(got, [(30, 0x2002, 1)]);
    }

    /// `SMSG_ATTACK_STOP` flushes the attacker's waiting round (`0x756770` -> `0x756180`): the
    /// victim's `UNIT_COMBAT` signals in the handler, ahead of our `PLAYER_LEAVE_COMBAT`
    /// (`0x756b86`); a second stop has nothing left to flush.
    #[test]
    fn an_attack_stop_signals_the_waiting_rounds_feedback_before_leave_combat() {
        const ME: u64 = 10;
        const MOB: u64 = 0x42;
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        world.init_resource::<SelfGuid>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<Messages<SwingImpact>>();
        world.init_resource::<PendingImpacts>();
        world.init_resource::<PlaySeq>();
        world.resource_mut::<SelfGuid>().0 = Some(ME);
        let me = world
            .spawn((Transform::default(), benilla_session::net::Guid(ME)))
            .id();
        let mob = world
            .spawn((Transform::default(), benilla_session::net::Guid(MOB)))
            .id();
        for (g, e) in [(ME, me), (MOB, mob)] {
            world.resource_mut::<GuidIndex>().0.insert(g, e);
        }
        let swing = SwingMessage {
            attacker: me,
            victim: Some(mob),
            hit_info: 0x2,
            victim_state: 1,
            damage: 7,
            blocked: 0,
            displayed: true,
            school: 1,
            seq: 1,
        };
        assert!(super::super::impact::cache_swing(
            &mut world.resource_mut::<PendingImpacts>(),
            swing
        )
        .is_none());
        let stop = SessionEvent::AttackStop {
            attacker: ME,
            victim: MOB,
            face_victim: false,
        };
        for _ in 0..2 {
            world
                .run_system_once_with(on_attack_stop, stop.clone())
                .expect("the handler runs as a one-shot system");
        }
        assert_eq!(
            world
                .resource::<crate::ui_host::script::live::UiEvents>()
                .lines(),
            [
                "UNIT_COMBAT@0x42 WOUND  7 1",
                "PLAYER_LEAVE_COMBAT",
                "<world>",
                "PLAYER_LEAVE_COMBAT",
                "<world>",
            ]
        );
    }
}
