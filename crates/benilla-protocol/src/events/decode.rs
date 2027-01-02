//! The [`ServerPacket`] to [`SessionEvent`] mapping: pure functions of the packet, no state.

use crate::messages::{CastOutcome, Object, ObjectFields, ObjectType, ServerPacket};
use crate::wire::Vector3d;

use super::{EntityKind, MoveSpeeds, SessionEvent};

fn v3(v: Vector3d) -> [f32; 3] {
    [v.x, v.y, v.z]
}

/// The caster of `SMSG_SPELL_START`/`SMSG_SPELL_GO`. vmangos writes the caster slot from
/// `m_casterUnit`, null for a GameObject caster (`Spell.cpp:102`, `Spell.cpp:4491`), so a
/// GameObject's spell (Lightwell, GO 181102) arrives as 0; the first slot then holds the caster
/// itself, as it does whenever no item is cast (`Spell.cpp:4487-4489`).
fn spell_caster(item_or_caster: u64, caster_slot: u64) -> u64 {
    if caster_slot == 0 {
        item_or_caster
    } else {
        caster_slot
    }
}

/// Decode one server packet into zero or more [`SessionEvent`]s. No wildcard arm: a new
/// `ServerPacket` variant must be a compile error here, never a silent no-op.
pub fn decode(packet: ServerPacket) -> Vec<SessionEvent> {
    match packet {
        ServerPacket::UpdateObject { objects } => decode_objects(objects),
        // In order, each move as if alone: the app rebuilds a mover's arc from packet order.
        ServerPacket::CompressedMoves { packets } | ServerPacket::PacketBatch { packets, .. } => {
            packets.into_iter().flat_map(decode).collect()
        }
        // Each entry as if alone, behind its backdate; the clock returns to now after the batch.
        ServerPacket::CombatLogBatch { entries } => {
            let mut out = Vec::new();
            for (ms, packet) in entries {
                out.push(SessionEvent::CombatLogBackdate { ms });
                out.extend(decode(packet));
            }
            if !out.is_empty() {
                out.push(SessionEvent::CombatLogBackdate { ms: 0 });
            }
            out
        }
        ServerPacket::FlightSplineSync { guid, progress } => {
            vec![SessionEvent::FlightSplineSync { guid, progress }]
        }
        ServerPacket::CharEnum { characters } => vec![SessionEvent::CharacterList {
            characters,
            realm: None,
            cause: super::RosterCause::Park,
            epoch: 0,
            generation: 0,
        }],
        ServerPacket::CharacterLoginFailed { result } => {
            vec![SessionEvent::CharacterLoginFailed { result }]
        }
        ServerPacket::LogoutComplete => vec![SessionEvent::LoggedOut],
        ServerPacket::LogoutResponse { reason, instant } => {
            vec![SessionEvent::LogoutResponse { reason, instant }]
        }
        ServerPacket::LogoutCancelAck => vec![SessionEvent::LogoutCancelled],
        ServerPacket::PlaySound { sound_id } => vec![SessionEvent::PlaySound { sound_id }],
        ServerPacket::PlayMusic { music_id } => vec![SessionEvent::PlayMusic { music_id }],
        ServerPacket::PlayObjectSound { sound_id, guid } => {
            vec![SessionEvent::PlayObjectSound { sound_id, guid }]
        }
        ServerPacket::Weather {
            weather_id,
            grade,
            instant,
        } => vec![SessionEvent::Weather {
            weather_id,
            grade,
            instant,
        }],
        ServerPacket::TextEmote {
            guid,
            text_emote,
            file_index,
            target_name,
        } => {
            vec![SessionEvent::TextEmote {
                guid,
                text_emote,
                file_index,
                target_name,
            }]
        }
        ServerPacket::Emote { guid, emote_id } => vec![SessionEvent::Emote { guid, emote_id }],
        ServerPacket::InitialSpells {
            spell_ids,
            cooldowns,
        } => vec![SessionEvent::SpellBook {
            spell_ids,
            cooldowns,
        }],
        ServerPacket::ActionButtons { state, buttons } => {
            vec![SessionEvent::ActionButtons { state, buttons }]
        }
        ServerPacket::LearnedSpell { spell_id } => {
            vec![SessionEvent::SpellLearned { spell_id }]
        }
        ServerPacket::RemovedSpell { spell_id } => {
            vec![SessionEvent::SpellRemoved { spell_id }]
        }
        ServerPacket::SupercededSpell {
            old_spell_id,
            new_spell_id,
        } => vec![SessionEvent::SpellSuperceded {
            old_spell_id,
            new_spell_id,
        }],
        ServerPacket::CastResult {
            cast_count,
            spell_id,
            outcome,
        } => vec![SessionEvent::CastResult {
            cast_count,
            spell_id,
            success: outcome == CastOutcome::Ok,
            reason: match outcome {
                CastOutcome::Ok => None,
                CastOutcome::Failed { reason, .. } => Some(reason),
            },
            arg: match outcome {
                CastOutcome::Ok => None,
                CastOutcome::Failed { arg, .. } => arg,
            },
            arg2: match outcome {
                CastOutcome::Ok => None,
                CastOutcome::Failed { arg2, .. } => arg2,
            },
            wire_reason: match outcome {
                CastOutcome::Ok => None,
                CastOutcome::Failed { wire, .. } => Some(wire),
            },
        }],
        ServerPacket::PetSpells(spells) => vec![SessionEvent::PetSpells(Box::new(spells))],
        ServerPacket::PetMode(mode) => vec![SessionEvent::PetMode(mode)],
        ServerPacket::PetActionFeedback { reason, spell } => {
            vec![SessionEvent::PetActionFeedback { reason, spell }]
        }
        ServerPacket::PetCastFailed {
            cast_count,
            spell_id,
            outcome,
        } => match outcome {
            CastOutcome::Ok => Vec::new(),
            CastOutcome::Failed {
                reason,
                arg,
                arg2,
                wire,
            } => vec![SessionEvent::PetCastFailed {
                cast_count,
                spell_id,
                reason,
                arg,
                arg2,
                wire_reason: wire,
            }],
        },
        ServerPacket::PetTameFailure { reason } => vec![SessionEvent::PetTameFailure { reason }],
        ServerPacket::PetNameInvalid {
            code,
            name,
            declensions,
        } => vec![SessionEvent::PetNameInvalid {
            code,
            name,
            declensions,
        }],
        ServerPacket::PetBroken => vec![SessionEvent::PetBroken],
        ServerPacket::PetActionSound { pet_guid, talk } => {
            vec![SessionEvent::PetActionSound { pet_guid, talk }]
        }
        ServerPacket::PetDismissSound { model_id, position } => {
            vec![SessionEvent::PetDismissSound {
                model_id,
                position: [position.x, position.y, position.z],
            }]
        }
        ServerPacket::PetLearnedSpell { spell_id } => {
            vec![SessionEvent::PetLearnedSpell { spell_id }]
        }
        ServerPacket::PetUnlearnedSpell { spell_id } => {
            vec![SessionEvent::PetUnlearnedSpell { spell_id }]
        }
        ServerPacket::PetRenameable => vec![SessionEvent::PetRenameable],
        ServerPacket::PetGuids(guids) => vec![SessionEvent::PetGuids(guids)],
        ServerPacket::ItemQueryResponse { entry, info } => {
            vec![SessionEvent::ItemTemplate { entry, info }]
        }
        // Each record lands in the item cache (`0x67cbd0`) and its file, as a single answer does.
        ServerPacket::ItemQueryMultiple(records) => records
            .into_iter()
            .flat_map(|r| {
                [
                    SessionEvent::QueryAnswer {
                        opcode: crate::messages::opcode::SMSG_ITEM_QUERY_SINGLE_RESPONSE,
                        body: r.wire,
                    },
                    SessionEvent::ItemTemplate {
                        entry: r.entry,
                        info: r.info,
                    },
                ]
            })
            .collect(),
        ServerPacket::ClientCacheVersion { version } => {
            vec![SessionEvent::ClientCacheVersion { version }]
        }
        ServerPacket::AccountDataTimes(t) => vec![SessionEvent::AccountDataTimes(t)],
        ServerPacket::AccountDataUpdate(u) => vec![SessionEvent::AccountDataUpdate(u)],
        ServerPacket::MessageChat(m) => vec![SessionEvent::Chat(m)],
        ServerPacket::ChannelNotify(n) => vec![SessionEvent::ChannelNotify {
            notice: n.notice,
            channel: n.channel,
            tail: n.tail,
        }],
        ServerPacket::ChannelList {
            display,
            channel,
            flags,
            members,
        } => vec![SessionEvent::ChannelList {
            display,
            channel,
            flags,
            members,
        }],
        ServerPacket::ChannelUserList(u) => vec![SessionEvent::ChannelUserList(u)],
        ServerPacket::ChatPlayerNotFound { name } => {
            vec![SessionEvent::ChatPlayerNotFound { name }]
        }
        ServerPacket::ChatWrongFaction => vec![SessionEvent::ChatWrongFaction],
        ServerPacket::Notification { text } => vec![SessionEvent::Notification { text }],
        ServerPacket::AreaTriggerMessage { text } => {
            vec![SessionEvent::AreaTriggerMessage { text }]
        }
        ServerPacket::ServerMessage { message_type, text } => {
            vec![SessionEvent::ServerMessage { message_type, text }]
        }
        ServerPacket::TriggerMovie { movie_id } => vec![SessionEvent::TriggerMovie { movie_id }],
        ServerPacket::DestLocSpellCast(c) => vec![SessionEvent::DestLocSpellCast(c)],
        ServerPacket::ZoneUnderAttack { area_id } => {
            vec![SessionEvent::ZoneUnderAttack { area_id }]
        }
        ServerPacket::Lfg(packet) => vec![SessionEvent::Lfg(packet)],
        ServerPacket::Calendar(packet) => vec![SessionEvent::Calendar(packet)],
        ServerPacket::InstanceDifficulty {
            difficulty,
            dynamic,
        } => vec![SessionEvent::InstanceDifficulty {
            difficulty,
            dynamic,
        }],
        ServerPacket::DifficultyChangeResult(result) => {
            vec![SessionEvent::DifficultyChangeResult(result)]
        }
        ServerPacket::KickReason { reason } => vec![SessionEvent::KickReason { reason }],
        ServerPacket::DefenseMessage { zone_id, text } => {
            vec![SessionEvent::DefenseMessage { zone_id, text }]
        }
        ServerPacket::ChatRestricted { kind } => vec![SessionEvent::ChatRestricted { kind }],
        ServerPacket::PlayedTime { total, level, show } => {
            vec![SessionEvent::PlayedTime { total, level, show }]
        }
        ServerPacket::RandomRoll {
            min,
            max,
            roll,
            guid,
        } => vec![SessionEvent::RandomRoll {
            min,
            max,
            roll,
            guid,
        }],
        // Reason 0 ends the handler (`0x6e30ba`): no failure.
        ServerPacket::InventoryChangeFailure(f) if f.reason != 0 => {
            vec![SessionEvent::InventoryFailure(f)]
        }
        ServerPacket::InventoryChangeFailure(_) => Vec::new(),
        ServerPacket::AttackStart { attacker, victim } => {
            vec![SessionEvent::AttackStart { attacker, victim }]
        }
        ServerPacket::AttackStop {
            attacker,
            victim,
            face_victim,
        } => vec![SessionEvent::AttackStop {
            attacker,
            victim,
            face_victim,
        }],
        ServerPacket::AttackerState(s) => vec![SessionEvent::AttackerState(s)],
        ServerPacket::AttackSwingError(e) => vec![SessionEvent::AttackSwingError(e)],
        ServerPacket::CancelCombat => vec![SessionEvent::CancelCombat],
        ServerPacket::FeignDeathResisted => vec![SessionEvent::FeignDeathResisted],
        ServerPacket::AiReaction { unit, reaction } => {
            vec![SessionEvent::AiReaction { unit, reaction }]
        }
        ServerPacket::SpellStart(s) => {
            let caster = spell_caster(s.item_or_caster, s.caster);
            let mut events = vec![SessionEvent::SpellStart {
                caster,
                cast_count: s.cast_count,
                spell_id: s.spell_id,
                cast_flags: s.cast_flags,
                cast_time_ms: s.cast_time_ms,
                // The cast's one object target (`0x72ab60` stores it at `+0xa70`): a unit, or the
                // GameObject an open-lock cast opens.
                target: s.targets.unit_target.or(s.targets.go_target),
                target_mask: s.targets.mask,
                power: s.power,
                ammo_display_id: s.ammo_display_id,
                immunities: s.immunities,
            }];
            events.extend(s.runes.map(|runes| SessionEvent::CastRunes {
                caster,
                spell_id: s.spell_id,
                cast_flags: s.cast_flags,
                runes,
                start: true,
            }));
            events
        }
        ServerPacket::SpellGo(s) => {
            let caster = spell_caster(s.item_or_caster, s.caster);
            let runes = s.runes.map(|runes| SessionEvent::CastRunes {
                caster,
                spell_id: s.spell_id,
                cast_flags: s.cast_flags,
                runes,
                start: false,
            });
            let mut events = vec![SessionEvent::SpellGo {
                caster,
                cast_count: s.cast_count,
                spell_id: s.spell_id,
                cast_flags: s.cast_flags,
                server_time: s.server_time,
                hits: s.hits,
                misses: s.misses,
                reflects: s.reflects,
                target: s.targets.unit_target,
                go_target: s.targets.go_target,
                target_mask: s.targets.mask,
                src: s
                    .targets
                    .src
                    .map(|d| ([d.x, d.y, d.z], s.targets.src_transport)),
                dest: s
                    .targets
                    .dest
                    .map(|d| ([d.x, d.y, d.z], s.targets.dest_transport)),
                power: s.power,
                ammo: s.ammo,
                // Against the resolved caster: a GameObject's own guid in slot 1 is not an item.
                item_caster: (s.item_or_caster != caster).then_some(s.item_or_caster),
                trajectory: s.trajectory,
                dest_counter: s.dest_counter,
                points: s
                    .points
                    .iter()
                    .map(|(d, t)| ([d.x, d.y, d.z], *t))
                    .collect(),
            }];
            events.extend(runes);
            events
        }
        ServerPacket::SpellChainTargets(c) => vec![SessionEvent::SpellChainTargets {
            caster: c.caster,
            spell_id: c.spell_id,
            targets: c.targets,
        }],
        ServerPacket::SpellDelayed { caster, delay_ms } => {
            vec![SessionEvent::SpellDelayed { caster, delay_ms }]
        }
        ServerPacket::SpellFailed {
            other,
            caster,
            cast_count,
            spell_id,
            reason,
            wire_reason,
        } => vec![SessionEvent::SpellFailed {
            other,
            caster,
            cast_count,
            spell_id,
            reason,
            wire_reason,
        }],
        ServerPacket::CancelAutoRepeat { guid } => vec![SessionEvent::CancelAutoRepeat { guid }],
        ServerPacket::SpellCooldownList {
            caster,
            flags,
            cooldowns,
        } => vec![SessionEvent::SpellCooldowns {
            caster,
            flags,
            cooldowns,
        }],
        ServerPacket::ItemCooldown {
            item_guid,
            spell_id,
        } => vec![SessionEvent::ItemCooldown {
            item_guid,
            spell_id,
        }],
        // The talents first: 12340 reads them and fires `INSPECT_TALENT_READY` before the items.
        ServerPacket::InspectTalent {
            guid,
            talents,
            items,
        } => vec![
            SessionEvent::InspectTalents { guid, talents },
            SessionEvent::InspectItems { guid, items },
        ],
        ServerPacket::SocketGemsResult { item, enchants } => {
            vec![SessionEvent::SocketGemsResult { item, enchants }]
        }
        ServerPacket::ItemRefundInfo { item, record } => {
            vec![SessionEvent::ItemRefundInfo { item, record }]
        }
        ServerPacket::ItemRefundResult { item, result, cost } => {
            vec![SessionEvent::ItemRefundResult { item, result, cost }]
        }
        ServerPacket::ReadItemOk { item } => vec![SessionEvent::ReadItemOk { item }],
        ServerPacket::ReadItemFailed { item, failure } => {
            vec![SessionEvent::ReadItemFailed { item, failure }]
        }
        ServerPacket::GameObjectPageText { guid } => {
            vec![SessionEvent::GameObjectPageText { guid }]
        }
        ServerPacket::ItemNameQueryResponse { entry, name } => {
            vec![SessionEvent::ItemName { entry, name }]
        }
        ServerPacket::ItemTime { item_guid, seconds } => {
            vec![SessionEvent::ItemTime { item_guid, seconds }]
        }
        ServerPacket::ItemEnchantTime {
            item_guid,
            slot,
            seconds,
        } => vec![SessionEvent::ItemEnchantTime {
            item_guid,
            slot,
            seconds,
        }],
        ServerPacket::SpellModifier {
            flat,
            mask_bit,
            op,
            value,
        } => vec![SessionEvent::SpellModifier {
            flat,
            mask_bit,
            op,
            value,
        }],
        ServerPacket::CooldownEvent { spell_id, caster } => {
            vec![SessionEvent::CooldownEvent { spell_id, caster }]
        }
        ServerPacket::ClearCooldown { spell_id, caster } => {
            vec![SessionEvent::ClearCooldown { spell_id, caster }]
        }
        ServerPacket::CooldownCheat { caster } => vec![SessionEvent::CooldownCheat { caster }],
        ServerPacket::ModifyCooldown {
            spell_id,
            caster,
            delay_ms,
        } => vec![SessionEvent::ModifyCooldown {
            spell_id,
            caster,
            delay_ms,
        }],
        ServerPacket::PowerUpdate {
            guid,
            power_type,
            value,
        } => vec![SessionEvent::PowerUpdate {
            guid,
            power_type,
            value,
        }],
        ServerPacket::ComboPoints { target, points } => {
            vec![SessionEvent::ComboPoints { target, points }]
        }
        ServerPacket::HealthUpdate { guid, value } => {
            vec![SessionEvent::HealthUpdate { guid, value }]
        }
        ServerPacket::ForceDisplayUpdate { guid } => {
            vec![SessionEvent::ForceDisplayUpdate { guid }]
        }
        ServerPacket::CameraShake { group, sound_kit } => {
            vec![SessionEvent::CameraShake { group, sound_kit }]
        }
        ServerPacket::PlayerSkinned { flag } => vec![SessionEvent::PlayerSkinned { flag }],
        ServerPacket::ResurrectFailed => vec![SessionEvent::ResurrectFailed],
        ServerPacket::ForcedDeathUpdate => vec![SessionEvent::ForcedDeathUpdate],
        ServerPacket::ClearFarSightImmediate => vec![SessionEvent::ClearFarSight],
        ServerPacket::PetComboPoints {
            pet,
            target,
            points,
        } => vec![SessionEvent::PetComboPoints {
            pet,
            target,
            points,
        }],
        ServerPacket::ClearTarget { guid } => vec![SessionEvent::ClearTarget { guid }],
        ServerPacket::ThreatUpdate(u) => vec![SessionEvent::ThreatUpdate(u)],
        ServerPacket::ThreatRemove { unit, victim } => {
            vec![SessionEvent::ThreatRemove { unit, victim }]
        }
        ServerPacket::ThreatClear { unit } => vec![SessionEvent::ThreatClear { unit }],
        ServerPacket::PlayerVehicleData { guid, vehicle_id } => {
            vec![SessionEvent::PlayerVehicleData { guid, vehicle_id }]
        }
        ServerPacket::CancelExpectedRideVehicleAura => {
            vec![SessionEvent::CancelExpectedRideVehicleAura]
        }
        ServerPacket::SetProjectilePosition {
            caster,
            cast_id,
            position,
        } => vec![SessionEvent::SetProjectilePosition {
            caster,
            cast_id,
            position: [position.x, position.y, position.z],
        }],
        ServerPacket::Dismount { guid } => vec![SessionEvent::Dismount { guid }],
        ServerPacket::MirrorImageData { guid, image } => {
            vec![SessionEvent::MirrorImageData { guid, image }]
        }
        ServerPacket::ForcedReactions { reactions } => {
            vec![SessionEvent::ForcedReactions { reactions }]
        }
        ServerPacket::ChannelStart {
            caster,
            spell_id,
            duration_ms,
        } => vec![SessionEvent::ChannelStart {
            caster,
            spell_id,
            duration_ms,
        }],
        ServerPacket::ResumeCastBar(r) => vec![SessionEvent::ResumeCastBar(r)],
        ServerPacket::ResetRangedCombatTimer { time_ms } => {
            vec![SessionEvent::ResetRangedCombatTimer { time_ms }]
        }
        ServerPacket::ChannelUpdate {
            caster,
            remaining_ms,
        } => vec![SessionEvent::ChannelUpdate {
            caster,
            remaining_ms,
        }],
        // 12340's 0x137 is no aura duration: its handler (`0x5af6c0`) reads a `u32` and a packed
        // guid into `0x5ae760`. Durations ride `SMSG_AURA_UPDATE`.
        ServerPacket::AuraUpdate(u) => vec![SessionEvent::AuraUpdate(u)],
        ServerPacket::PlaySpellVisual { unit, kit_id } => {
            vec![SessionEvent::PlaySpellVisual { unit, kit_id }]
        }
        ServerPacket::PlaySpellImpact { unit, kit_id } => {
            vec![SessionEvent::PlaySpellImpact { unit, kit_id }]
        }
        ServerPacket::SpellDamageLog(s) => vec![SessionEvent::SpellDamageLog(s)],
        ServerPacket::PeriodicAuraLog(s) => vec![SessionEvent::PeriodicAuraLog(s)],
        ServerPacket::SpellHealLog(s) => vec![SessionEvent::SpellHealLog(s)],
        ServerPacket::SpellEnergizeLog(s) => vec![SessionEvent::SpellEnergizeLog(s)],
        ServerPacket::DamageShield(s) => vec![SessionEvent::DamageShield(s)],
        ServerPacket::EnvironmentalDamageLog(s) => vec![SessionEvent::EnvironmentalDamageLog(s)],
        ServerPacket::SpellLogMiss(s) => vec![SessionEvent::SpellLogMiss(s)],
        ServerPacket::PartyKillLog(s) => vec![SessionEvent::PartyKillLog(s)],
        ServerPacket::SpellInstaKillLog(s) => vec![SessionEvent::SpellInstaKillLog(s)],
        ServerPacket::ProcResist(s) => vec![SessionEvent::ProcResist(s)],
        ServerPacket::SpellOrDamageImmune(s) => vec![SessionEvent::SpellOrDamageImmune(s)],
        ServerPacket::SpellRemoveLog(s) => vec![SessionEvent::SpellRemoveLog(s)],
        ServerPacket::DispelFailed(s) => vec![SessionEvent::DispelFailed(s)],
        ServerPacket::EnchantmentLog(s) => vec![SessionEvent::EnchantmentLog(s)],
        ServerPacket::SpellLogExecute(s) => vec![SessionEvent::SpellLogExecute(s)],
        ServerPacket::BuildingDamage(s) => vec![SessionEvent::BuildingDamage(s)],
        ServerPacket::XpGain(s) => vec![SessionEvent::XpGain(s)],
        ServerPacket::ExplorationXp(s) => vec![SessionEvent::ExplorationXp(s)],
        ServerPacket::LevelUp(l) => vec![SessionEvent::LevelUp(l)],
        ServerPacket::GossipMessage(menu) => vec![SessionEvent::GossipMenu(menu)],
        ServerPacket::QuestGiverStatus { npc, status } => {
            vec![SessionEvent::QuestGiverStatus { npc, status }]
        }
        ServerPacket::QuestGiverStatusMultiple(all) => all
            .into_iter()
            .map(|(npc, status)| SessionEvent::QuestGiverStatus { npc, status })
            .collect(),
        ServerPacket::QuestGiverQuestList(l) => vec![SessionEvent::QuestGreeting(l)],
        ServerPacket::QuestGiverDetails(d) => vec![SessionEvent::QuestDetail(d)],
        ServerPacket::QuestGiverRequestItems(p) => vec![SessionEvent::QuestProgress(p)],
        ServerPacket::QuestGiverOfferReward(o) => vec![SessionEvent::QuestOffer(o)],
        ServerPacket::QuestGiverComplete(c) => vec![SessionEvent::QuestComplete(c)],
        ServerPacket::QuestQueryResponse(t) => vec![SessionEvent::QuestTemplate(t)],
        ServerPacket::QuestPoiQueryResponse(p) => vec![SessionEvent::QuestPoi(p)],
        ServerPacket::QuestUpdateAddKill {
            quest_id,
            entry,
            count,
            required,
            guid: _, // the killed unit; the toast keys on the entry
        } => vec![SessionEvent::QuestObjectiveKill {
            quest_id,
            entry,
            count,
            required,
        }],
        ServerPacket::QuestUpdateAddItem { item_id, count } => {
            vec![SessionEvent::QuestObjectiveItem { item_id, count }]
        }
        ServerPacket::QuestUpdateComplete { quest_id } => {
            vec![SessionEvent::QuestObjectivesComplete { quest_id }]
        }
        ServerPacket::QuestUpdateFailed { quest_id } => vec![SessionEvent::QuestFailed {
            quest_id,
            timed: false,
        }],
        ServerPacket::QuestUpdateFailedTimer { quest_id } => vec![SessionEvent::QuestFailed {
            quest_id,
            timed: true,
        }],
        ServerPacket::QuestUpdateAddPvpKill { quest_id, count } => {
            vec![SessionEvent::QuestObjectivePvpKill { quest_id, count }]
        }
        ServerPacket::QuestForceRemove { quest_id } => {
            vec![SessionEvent::QuestForceRemoved { quest_id }]
        }
        ServerPacket::QuestsCompleted(ids) => vec![SessionEvent::QuestsCompleted(ids)],
        ServerPacket::QuestLogFull => vec![SessionEvent::QuestLogFull],
        ServerPacket::QuestPushResult(r) => vec![SessionEvent::QuestPushResult {
            member: r.member,
            msg: r.msg,
        }],
        ServerPacket::QuestConfirmAccept(c) => vec![SessionEvent::QuestConfirmAccept(c)],
        ServerPacket::QuestGiverInvalid { msg } => {
            vec![SessionEvent::QuestGiverInvalid { reason: msg }]
        }
        ServerPacket::QuestGiverFailed { quest_id, reason } => {
            vec![SessionEvent::QuestGiverFailed { quest_id, reason }]
        }
        ServerPacket::GossipComplete => vec![SessionEvent::GossipComplete],
        ServerPacket::GossipPoi(poi) => vec![SessionEvent::GossipPoi(poi)],
        ServerPacket::NpcText { text_id, blocks } => {
            vec![SessionEvent::NpcGreeting { text_id, blocks }]
        }
        ServerPacket::NpcTextMiss { text_id } => vec![SessionEvent::NpcTextMiss { text_id }],
        ServerPacket::VendorList {
            vendor,
            items,
            error,
        } => vec![SessionEvent::VendorInventory {
            vendor,
            items,
            error,
        }],
        ServerPacket::TrainerList {
            trainer,
            trainer_type,
            services,
            title,
        } => vec![SessionEvent::TrainerList {
            trainer,
            trainer_type,
            services,
            greeting: title,
        }],
        ServerPacket::InvalidatePlayer { guid } => vec![SessionEvent::InvalidatePlayer { guid }],
        ServerPacket::ListStabledPets {
            npc,
            num_stable_slots,
            pets,
        } => vec![SessionEvent::ListStabledPets {
            npc,
            num_stable_slots,
            pets,
        }],
        ServerPacket::StableResult { result } => vec![SessionEvent::StableResult { result }],
        ServerPacket::TrainerBuySucceeded { trainer, spell_id } => {
            vec![SessionEvent::TrainerBuySucceeded { trainer, spell_id }]
        }
        ServerPacket::TrainerBuyFailed {
            trainer,
            spell_id,
            error,
        } => vec![SessionEvent::TrainerBuyFailed {
            trainer,
            spell_id,
            error,
        }],
        ServerPacket::BuyItem {
            vendor,
            slot,
            new_count,
            purchase_count,
        } => vec![SessionEvent::VendorBuyResult {
            vendor,
            slot,
            new_count,
            purchase_count,
        }],
        ServerPacket::SellItemResult {
            vendor,
            item_guid,
            reason,
        } => vec![SessionEvent::VendorSellFailed {
            vendor,
            item_guid,
            reason,
        }],
        ServerPacket::BuyFailed {
            vendor,
            item_entry,
            reason,
        } => vec![SessionEvent::VendorBuyFailed {
            vendor,
            item_entry,
            reason,
        }],
        ServerPacket::ShowBank { banker } => vec![SessionEvent::ShowBank { banker }],
        ServerPacket::BuyBankSlotResult { result } => {
            vec![SessionEvent::BuyBankSlotResult { result }]
        }
        ServerPacket::LootResponse {
            guid,
            loot_type,
            gold,
            items,
        } => vec![SessionEvent::LootResponse {
            guid,
            loot_type,
            gold,
            items,
        }],
        ServerPacket::LootError { guid, error } => vec![SessionEvent::LootError { guid, error }],
        ServerPacket::LootReleaseResponse { guid, result } => {
            vec![SessionEvent::LootReleaseResponse { guid, result }]
        }
        ServerPacket::LootRemoved { slot } => vec![SessionEvent::LootRemoved { slot }],
        ServerPacket::LootMoneyNotify { amount, solo } => {
            vec![SessionEvent::LootMoneyNotify { amount, solo }]
        }
        ServerPacket::LootClearMoney => vec![SessionEvent::LootClearMoney],
        ServerPacket::LootStartRoll(p) => vec![SessionEvent::LootStartRoll(p)],
        ServerPacket::LootRoll(p) => vec![SessionEvent::LootRoll(p)],
        ServerPacket::LootRollWon(p) => vec![SessionEvent::LootRollWon(p)],
        ServerPacket::LootAllPassed(p) => vec![SessionEvent::LootAllPassed(p)],
        ServerPacket::LootList(p) => vec![SessionEvent::LootList(p)],
        ServerPacket::LootSlotChanged(p) => vec![SessionEvent::LootSlotChanged(p)],
        ServerPacket::OverrideLight(p) => vec![SessionEvent::OverrideLight(p)],
        ServerPacket::UiTime(t) => vec![SessionEvent::UiTime(t)],
        ServerPacket::ArenaError { error, team_type } => {
            vec![SessionEvent::ArenaError { error, team_type }]
        }
        ServerPacket::ProposeLevelGrant { granter } => {
            vec![SessionEvent::ProposeLevelGrant { granter }]
        }
        ServerPacket::ReferAFriendFailure { error, name } => {
            vec![SessionEvent::ReferAFriendFailure { error, name }]
        }
        ServerPacket::Notice(n) => vec![SessionEvent::Notice(n)],
        ServerPacket::UnlearnSpells(s) => vec![SessionEvent::UnlearnSpells(s)],
        ServerPacket::InebriationThreshold(p) => vec![SessionEvent::InebriationThreshold(p)],
        ServerPacket::LearnedDanceMoves(m) => vec![SessionEvent::LearnedDanceMoves(m)],
        ServerPacket::DanceQueryResponse { id, record } => {
            vec![SessionEvent::DanceRecord { id, record }]
        }
        ServerPacket::InvalidateDance { id } => vec![SessionEvent::InvalidateDance { id }],
        ServerPacket::RWhois(w) => vec![SessionEvent::RWhois(w)],
        // 12340 answers after running its own built-in check on the key (`0x86faf0`); that belongs
        // with the Warden work, so the challenge goes unanswered.
        ServerPacket::CheckForBots { .. } => Vec::new(),
        ServerPacket::CharRename(r) => vec![SessionEvent::CharRename(r)],
        ServerPacket::CharCustomize(r) => vec![SessionEvent::CharCustomize(r)],
        ServerPacket::CharFactionChange(r) => vec![SessionEvent::CharFactionChange(r)],
        ServerPacket::DeclinedNamesResult(r) => vec![SessionEvent::DeclinedNamesResult(r)],
        ServerPacket::Motd(lines) => vec![SessionEvent::Motd(lines)],
        // `0x4fb540` reads the channel, flags and count, and does nothing with them.
        ServerPacket::ChannelMemberCount { .. } => Vec::new(),
        ServerPacket::Whois(text) => vec![SessionEvent::Whois(text)],
        ServerPacket::RealmSplit(s) => vec![SessionEvent::RealmSplit(s)],
        ServerPacket::ServerFirstAchievement(a) => vec![SessionEvent::ServerFirstAchievement(a)],
        ServerPacket::GuildEventLog(rows) => vec![SessionEvent::GuildEventLog(rows)],
        ServerPacket::LootMasterList { candidates } => {
            vec![SessionEvent::LootMasterList { candidates }]
        }
        ServerPacket::ItemPushResult(p) => vec![SessionEvent::ItemPushResult(p)],
        ServerPacket::CorpseQuery(loc) => vec![SessionEvent::CorpseQuery {
            found: loc.found,
            display_map: loc.display_map,
            position: loc.position,
            corpse_map: loc.corpse_map,
            transport: loc.transport,
        }],
        ServerPacket::CorpseReclaimDelay { delay_ms } => {
            vec![SessionEvent::CorpseReclaimDelay { delay_ms }]
        }
        ServerPacket::DurabilityDamageDeath => vec![SessionEvent::DurabilityDamageDeath],
        ServerPacket::DeathReleaseLoc { map, position } => {
            vec![SessionEvent::DeathReleaseLoc { map, position }]
        }
        ServerPacket::PreResurrect { guid } => vec![SessionEvent::PreResurrect { guid }],
        ServerPacket::CorpseMapPosition { position, facing } => {
            vec![SessionEvent::CorpseMapPosition { position, facing }]
        }
        ServerPacket::CorpseNotInInstance => vec![SessionEvent::CorpseNotInInstance],
        ServerPacket::ResurrectRequest(r) => vec![SessionEvent::ResurrectRequest {
            caster: r.caster,
            name: r.name,
            sickness: r.sickness,
            has_timer: r.has_timer,
        }],
        ServerPacket::SpiritHealerConfirm { npc } => {
            vec![SessionEvent::SpiritHealerConfirm { npc }]
        }
        ServerPacket::MoveSetCollisionHeight {
            guid,
            counter,
            height,
        } => vec![SessionEvent::MoveSetCollisionHeight {
            guid,
            counter,
            height,
        }],
        ServerPacket::MoveMode {
            guid,
            counter,
            mode,
            apply,
        } => vec![SessionEvent::MoveMode {
            guid,
            counter,
            mode,
            apply,
        }],
        ServerPacket::SplineMoveMode { guid, mode, apply } => {
            vec![SessionEvent::SplineMoveMode { guid, mode, apply }]
        }
        ServerPacket::KnockBack {
            guid,
            counter,
            launch,
        } => vec![SessionEvent::KnockBack {
            guid,
            counter,
            launch,
        }],
        ServerPacket::GroupInvite {
            can_accept,
            inviter,
        } => vec![SessionEvent::GroupInvite {
            can_accept,
            inviter,
        }],
        ServerPacket::GroupDecline { name } => vec![SessionEvent::GroupDecline { name }],
        ServerPacket::GroupCancel { inviter } => vec![SessionEvent::GroupCancel { inviter }],
        ServerPacket::GroupActionThrottled => vec![SessionEvent::GroupActionThrottled],
        ServerPacket::GroupUninvited => vec![SessionEvent::GroupUninvited],
        ServerPacket::GroupLeaderChanged { name } => {
            vec![SessionEvent::GroupLeaderChanged { name }]
        }
        ServerPacket::GroupDestroyed => vec![SessionEvent::GroupDestroyed],
        ServerPacket::GroupList {
            group_type,
            own_flags,
            own_assignments,
            own_roles,
            members,
            leader,
            loot,
            difficulties,
            lfg_restricted,
            lfg_status,
            lfg_slot,
            battleground,
            group_guid,
            counter,
        } => vec![SessionEvent::GroupList {
            group_type,
            own_flags,
            own_assignments,
            own_roles,
            members,
            leader,
            loot,
            difficulties,
            lfg_restricted,
            lfg_status,
            lfg_slot,
            battleground,
            group_guid,
            counter,
        }],
        ServerPacket::RealGroupUpdate {
            flags,
            count,
            leader,
        } => vec![SessionEvent::RealGroupUpdate {
            flags,
            count,
            leader,
        }],
        ServerPacket::PartyCommandResult {
            operation,
            member,
            result,
            value,
        } => vec![SessionEvent::PartyCommandResult {
            operation,
            member,
            result,
            value,
        }],
        ServerPacket::PartyMemberStats { guid, full, info } => {
            vec![SessionEvent::PartyMemberStats { guid, full, info }]
        }
        ServerPacket::MinimapPing { guid, x, y } => {
            vec![SessionEvent::MinimapPing { guid, x, y }]
        }
        ServerPacket::RaidTargetSet { setter, marks } => {
            vec![SessionEvent::RaidTargetSet { setter, marks }]
        }
        ServerPacket::RaidTargetList { entries } => {
            vec![SessionEvent::RaidTargetList { entries }]
        }
        ServerPacket::ReadyCheckStarted { initiator } => {
            vec![SessionEvent::ReadyCheckStarted { initiator }]
        }
        ServerPacket::ReadyCheckConfirm { guid, ready } => {
            vec![SessionEvent::ReadyCheckConfirm { guid, ready }]
        }
        ServerPacket::ReadyCheckFinished => vec![SessionEvent::ReadyCheckFinished],
        ServerPacket::ReadyCheckError => vec![SessionEvent::ReadyCheckError],
        ServerPacket::PartySquelch { silenced } => vec![SessionEvent::PartySquelch { silenced }],
        ServerPacket::EchoPartySquelch { guid, silenced } => {
            vec![SessionEvent::EchoPartySquelch { guid, silenced }]
        }
        ServerPacket::RaidInstanceInfo { entries } => {
            vec![SessionEvent::RaidInstanceInfo { entries }]
        }
        ServerPacket::DuelRequested {
            arbiter,
            challenger,
        } => vec![SessionEvent::DuelRequested {
            arbiter,
            challenger,
        }],
        // Lockouts; ownership narrows to a bool: the reference reads it with `test eax,eax`.
        ServerPacket::RaidInstanceMessage { message } => {
            vec![SessionEvent::RaidInstanceMessage { message }]
        }
        ServerPacket::EncounterUnit { update } => vec![SessionEvent::EncounterUnit { update }],
        ServerPacket::InstanceLockWarning { warning } => {
            vec![SessionEvent::InstanceLockWarning { warning }]
        }
        ServerPacket::ResetFailedNotify => vec![SessionEvent::ResetFailedNotify],
        ServerPacket::InstanceSaveCreated { flag } => {
            vec![SessionEvent::InstanceSaveCreated { flag }]
        }
        ServerPacket::InstanceReset { map } => vec![SessionEvent::InstanceReset { map }],
        ServerPacket::InstanceResetFailed { failure } => {
            vec![SessionEvent::InstanceResetFailed { failure }]
        }
        ServerPacket::UpdateLastInstance { map } => vec![SessionEvent::UpdateLastInstance { map }],
        ServerPacket::UpdateInstanceOwnership { owns } => {
            vec![SessionEvent::UpdateInstanceOwnership { owns: owns != 0 }]
        }
        ServerPacket::DuelOutOfBounds => vec![SessionEvent::DuelOutOfBounds],
        ServerPacket::DuelInBounds => vec![SessionEvent::DuelInBounds],
        ServerPacket::DuelComplete { started } => vec![SessionEvent::DuelComplete { started }],
        ServerPacket::DuelWinner {
            fled,
            winner,
            loser,
        } => vec![SessionEvent::DuelWinner {
            fled,
            winner,
            loser,
        }],
        ServerPacket::DuelCountdown { seconds } => vec![SessionEvent::DuelCountdown { seconds }],
        ServerPacket::DungeonDifficulty(set) => vec![SessionEvent::DungeonDifficulty(set)],
        ServerPacket::RaidDifficulty(set) => vec![SessionEvent::RaidDifficulty(set)],
        ServerPacket::BreakTarget { guid } => vec![SessionEvent::BreakTarget { guid }],
        ServerPacket::InspectHonorStats(stats) => vec![SessionEvent::InspectHonorStats(stats)],
        ServerPacket::InspectArenaTeam(t) => vec![SessionEvent::InspectArenaTeam(t)],
        ServerPacket::PvpCredit(credit) => vec![SessionEvent::PvpCredit(credit)],
        ServerPacket::MirrorTimerStart(start) => vec![SessionEvent::MirrorTimerStart(start)],
        ServerPacket::MirrorTimerPause { kind, paused } => {
            vec![SessionEvent::MirrorTimerPause { kind, paused }]
        }
        ServerPacket::MirrorTimerStop { kind } => vec![SessionEvent::MirrorTimerStop { kind }],
        ServerPacket::ContactList(list) => vec![SessionEvent::ContactList(list)],
        ServerPacket::ComplaintResult(r) => vec![SessionEvent::ComplaintResult(r)],
        ServerPacket::FeatureSystemStatus { complaints } => {
            vec![SessionEvent::ComplaintStatus { status: complaints }]
        }
        ServerPacket::FriendStatus(status) => vec![SessionEvent::FriendStatus(status)],
        ServerPacket::WhoResults(results) => vec![SessionEvent::WhoResults(results)],
        ServerPacket::GuildQueryResponse(response) => {
            vec![SessionEvent::GuildQueryResponse(response)]
        }
        ServerPacket::GuildRoster(roster) => vec![SessionEvent::GuildRoster(roster)],
        ServerPacket::GuildPermissions(p) => vec![SessionEvent::GuildPermissions(p)],
        ServerPacket::GuildEvent(notice) => vec![SessionEvent::GuildEvent(notice)],
        ServerPacket::GuildCommandResult(result) => vec![SessionEvent::GuildCommandResult(result)],
        ServerPacket::GuildInvite { inviter, guild } => {
            vec![SessionEvent::GuildInvite { inviter, guild }]
        }
        ServerPacket::GuildDecline { name } => vec![SessionEvent::GuildDecline { name }],
        ServerPacket::GuildInfo(info) => vec![SessionEvent::GuildInfo(info)],
        ServerPacket::GuildBankWithdrawMoney { remaining } => {
            vec![SessionEvent::GuildBankWithdrawMoney { remaining }]
        }
        ServerPacket::GuildBankList(list) => vec![SessionEvent::GuildBankList(list)],
        ServerPacket::GuildBankLog(log) => vec![SessionEvent::GuildBankLog(log)],
        ServerPacket::GuildBankText { tab, text } => {
            vec![SessionEvent::GuildBankText { tab, text }]
        }
        ServerPacket::PetitionShowList(list) => vec![SessionEvent::PetitionShowList(list)],
        ServerPacket::PetitionShowSignatures(sigs) => {
            vec![SessionEvent::PetitionShowSignatures(sigs)]
        }
        ServerPacket::PetitionSignResults(results) => {
            vec![SessionEvent::PetitionSignResults(results)]
        }
        ServerPacket::PetitionQueryResponse(response) => {
            vec![SessionEvent::PetitionQueryResponse(response)]
        }
        ServerPacket::TurnInPetitionResults { result } => {
            vec![SessionEvent::TurnInPetitionResults { result }]
        }
        ServerPacket::PetitionDeclined { player } => {
            vec![SessionEvent::PetitionDeclined { player }]
        }
        ServerPacket::PetitionRenamed(rename) => vec![SessionEvent::PetitionRenamed(rename)],
        ServerPacket::DestroyObject { guid, on_death } => {
            let mut events = Vec::with_capacity(2);
            if on_death {
                events.push(SessionEvent::DestroyedOnDeath(guid));
            }
            events.push(SessionEvent::ObjectDestroyed(guid));
            events
        }
        ServerPacket::TriggerCinematic { cinematic_id } => {
            vec![SessionEvent::CinematicTriggered { cinematic_id }]
        }
        ServerPacket::MoveTimeSkipped { guid, lag_ms } => {
            vec![SessionEvent::MoveTimeSkipped { guid, lag_ms }]
        }
        ServerPacket::MonsterMove {
            guid,
            transport,
            seat,
            exit_voluntary,
            start,
            spline_id,
            path,
            facing,
            stop,
            duration_ms,
            flying,
            run_mode,
            arc,
            facing_fixed,
            falling,
            animation,
            cycle,
            spline_flags,
            waypoints,
        } => vec![SessionEvent::MonsterMove {
            guid,
            transport,
            seat,
            exit_voluntary,
            start: v3(start),
            spline_id,
            path: path.into_iter().map(v3).collect(),
            waypoints: waypoints.into_iter().map(v3).collect(),
            spline_flags,
            facing,
            stop,
            duration_ms,
            flying,
            run_mode,
            arc,
            facing_fixed,
            falling,
            animation,
            cycle,
        }],
        ServerPacket::PlayerMove {
            guid,
            opcode,
            flags,
            flags2,
            position,
            orientation,
            pitch,
            time,
            fall_time,
            jump,
            transport,
            spline_elevation,
        } => vec![SessionEvent::UnitMove {
            guid,
            position: v3(position),
            orientation,
            flags,
            pitch,
            time,
            verb: crate::messages::RelayVerb::of(opcode, flags2),
            fall_time,
            jump,
            transport,
            flags2,
            spline_elevation,
        }],
        ServerPacket::Teleport {
            guid,
            counter,
            position,
            orientation,
            transport,
        } => vec![SessionEvent::Teleport {
            guid,
            counter,
            position: v3(position),
            orientation,
            transport,
        }],
        ServerPacket::NewWorld {
            map,
            position,
            orientation,
        } => vec![SessionEvent::Worldport {
            map_id: map,
            position: v3(position),
            orientation,
            needs_ack: true,
        }],
        ServerPacket::LoginVerifyWorld {
            map,
            position,
            orientation,
        } => vec![SessionEvent::Worldport {
            map_id: map,
            position: v3(position),
            orientation,
            needs_ack: false,
        }],
        ServerPacket::TransferPending { map, transport } => vec![SessionEvent::TransferPending {
            map_id: map,
            transport_entry: transport.map(|(entry, _)| entry),
            transport_map: transport.map(|(_, old_map)| old_map),
        }],
        ServerPacket::TransferAborted { map, reason, arg } => {
            vec![SessionEvent::TransferAborted { map, reason, arg }]
        }
        ServerPacket::TimeSpeed {
            hours,
            minutes,
            day_serial,
            timescale,
            packed,
            zone,
        } => vec![SessionEvent::TimeSpeed {
            hours,
            minutes,
            day_serial,
            timescale,
            packed,
            zone,
        }],
        ServerPacket::GameTimeUpdate(clock) => vec![SessionEvent::GameTimeSync(clock)],
        ServerPacket::GameTimeSet(clock) => vec![SessionEvent::GameTimeSet(clock)],
        ServerPacket::GameSpeed { timescale } => vec![SessionEvent::GameSpeed { timescale }],
        ServerPacket::QueryTimeResponse {
            unix_time,
            reset_in,
        } => {
            vec![SessionEvent::ServerUnixTime {
                unix_time,
                reset_in,
            }]
        }
        ServerPacket::BindPoint { area, .. } => vec![SessionEvent::BindPoint { area }],
        ServerPacket::GmTicketAnswer { status, ticket } => {
            vec![SessionEvent::GmTicket { status, ticket }]
        }
        ServerPacket::GmTicketCreated { response } => {
            vec![SessionEvent::GmTicketCreated { response }]
        }
        ServerPacket::GmTicketUpdated { response } => {
            vec![SessionEvent::GmTicketUpdated { response }]
        }
        ServerPacket::GmTicketDeleted { response } => {
            vec![SessionEvent::GmTicketDeleted { response }]
        }
        ServerPacket::GmTicketSystemStatus { status } => {
            vec![SessionEvent::GmTicketSystemStatus { status }]
        }
        ServerPacket::GmTicketStatusUpdate { status } => {
            vec![SessionEvent::GmTicketStatusUpdate { status }]
        }
        ServerPacket::GmResponseDbError => vec![SessionEvent::GmResponseDbError],
        ServerPacket::GmResponseReceived { response } => {
            vec![SessionEvent::GmResponseReceived { response }]
        }
        ServerPacket::GmResponseStatusUpdate { show_survey } => {
            vec![SessionEvent::GmResponseStatusUpdate { show_survey }]
        }
        ServerPacket::BinderConfirm { binder } => vec![SessionEvent::BinderConfirm { binder }],
        ServerPacket::SummonRequest {
            summoner,
            zone,
            delay_ms,
        } => vec![SessionEvent::SummonRequest {
            summoner,
            zone,
            delay_ms,
        }],
        ServerPacket::SummonCancel => vec![SessionEvent::SummonCancel],
        ServerPacket::TalentsInfo(info) => vec![SessionEvent::TalentsInfo(info)],
        ServerPacket::AllAchievementData(d) => vec![SessionEvent::AllAchievementData(d)],
        ServerPacket::TotemCreated(t) => vec![SessionEvent::TotemCreated(t)],
        ServerPacket::ConvertRune(c) => vec![SessionEvent::ConvertRune(c)],
        ServerPacket::ResyncRunes(r) => vec![SessionEvent::ResyncRunes(r)],
        ServerPacket::AddRunePower { mask } => vec![SessionEvent::AddRunePower { mask }],
        ServerPacket::EquipmentSetList(sets) => vec![SessionEvent::EquipmentSetList(sets)],
        ServerPacket::EquipmentSetSaved { id, guid } => {
            vec![SessionEvent::EquipmentSetSaved { id, guid }]
        }
        ServerPacket::EquipmentSetUseResult { result } => {
            vec![SessionEvent::EquipmentSetUseResult { result }]
        }
        ServerPacket::TitleEarned { mask_id, earned } => {
            vec![SessionEvent::TitleEarned { mask_id, earned }]
        }
        ServerPacket::AchievementEarned(e) => vec![SessionEvent::AchievementEarned(e)],
        ServerPacket::CriteriaUpdate(c) => vec![SessionEvent::CriteriaUpdate(c)],
        ServerPacket::InspectAchievements(i) => vec![SessionEvent::InspectAchievements(i)],
        ServerPacket::CriteriaDeleted(id) => vec![SessionEvent::CriteriaDeleted(id)],
        ServerPacket::AchievementDeleted(id) => vec![SessionEvent::AchievementDeleted(id)],
        ServerPacket::TalentWipeConfirm { trainer, cost } => {
            vec![SessionEvent::TalentWipeConfirm { trainer, cost }]
        }
        // 12340 registers no handler for 0x2F1: the packet is dropped.
        ServerPacket::PetUnlearnConfirm { .. } => Vec::new(),
        ServerPacket::RaidGroupOnly { delay_ms, reason } => {
            vec![SessionEvent::RaidGroupOnly { delay_ms, reason }]
        }
        ServerPacket::AreaSpiritHealerTime { healer, ms } => {
            vec![SessionEvent::AreaSpiritHealerTime { healer, ms }]
        }
        ServerPacket::BattlefieldStatus(status) => vec![SessionEvent::BattlefieldStatus(status)],
        ServerPacket::PvpLogData(data) => vec![SessionEvent::PvpLogData(data)],
        ServerPacket::BattlefieldList(list) => vec![SessionEvent::BattlefieldList(list)],
        ServerPacket::BattlefieldPositions(p) => vec![SessionEvent::BattlefieldPositions(p)],
        ServerPacket::TabardVendorActivate(g) => vec![SessionEvent::TabardVendorActivate(g)],
        ServerPacket::SaveGuildEmblemResult(r) => vec![SessionEvent::SaveGuildEmblemResult(r)],
        ServerPacket::GroupJoinedBattleground(j) => vec![SessionEvent::GroupJoinedBattleground(j)],
        ServerPacket::BattlefieldPortDenied => vec![SessionEvent::BattlefieldPortDenied],
        ServerPacket::EnableBarberShop => vec![SessionEvent::EnableBarberShop],
        ServerPacket::BarberShopResult(r) => vec![SessionEvent::BarberShopResult(r)],
        ServerPacket::ArenaUnitDestroyed(g) => vec![SessionEvent::ArenaUnitDestroyed(g)],
        ServerPacket::BattlefieldMgr(n) => vec![SessionEvent::BattlefieldMgr(n)],
        ServerPacket::ArenaTeamQueryResponse(t) => vec![SessionEvent::ArenaTeamQueryResponse(t)],
        ServerPacket::ArenaTeamRoster(t) => vec![SessionEvent::ArenaTeamRoster(t)],
        ServerPacket::ArenaTeamStats(t) => vec![SessionEvent::ArenaTeamStats(t)],
        ServerPacket::ArenaTeamCommandResult(t) => vec![SessionEvent::ArenaTeamCommandResult(t)],
        ServerPacket::ArenaTeamEvent(t) => vec![SessionEvent::ArenaTeamEvent(t)],
        ServerPacket::ArenaTeamInvite { inviter, team } => {
            vec![SessionEvent::ArenaTeamInvite { inviter, team }]
        }
        ServerPacket::BattlegroundPlayer { guid, joined } => {
            vec![SessionEvent::BattlegroundPlayer { guid, joined }]
        }
        ServerPacket::ChatNotInParty { chat_type } => {
            vec![SessionEvent::ChatNotInParty { chat_type }]
        }
        ServerPacket::TutorialFlags(flags) => vec![SessionEvent::TutorialFlags(flags.bytes)],
        ServerPacket::PlayerBound { binder, area } => {
            vec![SessionEvent::PlayerBound { binder, area }]
        }
        ServerPacket::SetProficiency {
            item_class,
            subclass_mask,
        } => vec![SessionEvent::Proficiency {
            item_class: u32::from(item_class),
            subclass_mask,
        }],
        ServerPacket::InitializeFactions { standings } => {
            vec![SessionEvent::Reputations { standings }]
        }
        ServerPacket::SetFactionStanding {
            bonus,
            show_effect,
            standings,
        } => vec![SessionEvent::ReputationDelta {
            bonus,
            show_effect,
            standings,
        }],
        ServerPacket::SetFactionAtWar { list_id, at_war } => {
            vec![SessionEvent::ReputationAtWar { list_id, at_war }]
        }
        ServerPacket::ExpectedSpamRecords(patterns) => {
            vec![SessionEvent::ExpectedSpamRecords(patterns)]
        }
        ServerPacket::SetFactionVisible { list_id } => {
            vec![SessionEvent::ReputationVisible { list_id }]
        }
        ServerPacket::NameQueryResponse {
            guid,
            name,
            realm,
            race,
            gender,
            class,
            declensions,
        } => vec![SessionEvent::PlayerName {
            guid,
            name,
            realm,
            race,
            gender,
            class,
            declensions,
        }],
        ServerPacket::NameQueryMiss { guid, miss } => {
            vec![SessionEvent::PlayerNameMiss { guid, miss }]
        }
        ServerPacket::PetNameQueryResponse {
            pet_number,
            name,
            name_timestamp,
            declensions,
        } => vec![SessionEvent::PetName {
            pet_number,
            name,
            name_timestamp,
            declensions,
        }],
        ServerPacket::CreatureQueryResponse { entry, info } => {
            let (
                name,
                subname,
                cursor_name,
                creature_type,
                pet_family,
                rank,
                type_flags,
                display_id,
                other_display_ids,
                civilian,
                racial_leader,
                modifiers,
                kill_credits,
                quest_items,
                movement_id,
            ) = match info {
                Some(i) => (
                    Some(i.name),
                    // An empty subname is none: the reference draws no line for it.
                    Some(i.subname).filter(|s| !s.is_empty()),
                    Some(i.cursor_name).filter(|s| !s.is_empty()),
                    Some(i.creature_type),
                    // Not an `Option`: `CreatureFamily.dbc` has no row 0, so 0 means none.
                    i.pet_family,
                    i.rank,
                    i.type_flags,
                    i.display_id,
                    i.other_display_ids,
                    i.civilian,
                    i.racial_leader,
                    (i.health_modifier, i.power_modifier),
                    i.kill_credits,
                    i.quest_items,
                    i.movement_id,
                ),
                None => (
                    None,
                    None,
                    None,
                    None,
                    0,
                    0,
                    0,
                    0,
                    [0; 3],
                    false,
                    false,
                    (0.0, 0.0),
                    [0; 2],
                    [0; 6],
                    0,
                ),
            };
            vec![SessionEvent::CreatureName {
                entry,
                name,
                subname,
                cursor_name,
                creature_type,
                pet_family,
                rank,
                type_flags,
                display_id,
                other_display_ids,
                civilian,
                racial_leader,
                modifiers,
                kill_credits,
                quest_items,
                movement_id,
            }]
        }
        ServerPacket::PageTextQueryResponse {
            page_id,
            text,
            next_page_id,
        } => vec![SessionEvent::PageText {
            page_id,
            text,
            next_page_id,
        }],
        ServerPacket::PageTextMiss { page_id } => vec![SessionEvent::PageTextMiss { page_id }],
        ServerPacket::GameObjectQueryResponse { entry, info } => {
            let event = match info {
                Some(i) => SessionEvent::GameObjectInfo {
                    entry,
                    type_id: i.type_id,
                    display_id: i.display_id,
                    name: i.name,
                    cursor_name: i.icon,
                    open_text: i.cast_bar_caption,
                    close_text: i.close_text,
                    data: i.data,
                    size: i.scale,
                    quest_items: i.quest_items,
                },
                None => SessionEvent::GameObjectInfo {
                    entry,
                    type_id: 0,
                    display_id: 0,
                    name: String::new(),
                    cursor_name: String::new(),
                    open_text: String::new(),
                    close_text: String::new(),
                    data: [0; 24],
                    size: 0.0,
                    quest_items: [0; 6],
                },
            };
            vec![event]
        }
        ServerPacket::GameObjectCustomAnim { guid, anim_id } => {
            vec![SessionEvent::GameObjectCustomAnim { guid, anim_id }]
        }
        ServerPacket::GameObjectDespawnAnim { guid } => {
            vec![SessionEvent::GameObjectDespawnAnim { guid }]
        }
        ServerPacket::GameObjectResetState { guid } => {
            vec![SessionEvent::GameObjectResetState { guid }]
        }
        ServerPacket::OpenContainer { item } => vec![SessionEvent::OpenContainer { item }],
        ServerPacket::TimeSyncReq { counter } => vec![SessionEvent::TimeSyncReq { counter }],
        ServerPacket::StandStateUpdate { state } => {
            vec![SessionEvent::StandStateUpdate { state }]
        }
        // Nothing: the reference's discards the echoed guid, and the inspect window reads the
        // target's `PLAYER_VISIBLE_ITEM_*` fields. Parsed so no tally calls it dropped.
        ServerPacket::InspectResultsUpdate { guid, items } => {
            vec![SessionEvent::InspectItems { guid, items }]
        }
        ServerPacket::FishNotHooked => vec![SessionEvent::FishNotHooked],
        ServerPacket::FishEscaped => vec![SessionEvent::FishEscaped],
        ServerPacket::Pong { sequence } => vec![SessionEvent::Pong { sequence }],
        ServerPacket::ForceSpeedChange {
            guid,
            kind,
            counter,
            speed,
        } => vec![SessionEvent::ForceSpeedChange {
            guid,
            kind,
            counter,
            speed,
        }],
        ServerPacket::SplineSpeedChange { guid, kind, speed } => {
            vec![SessionEvent::SpeedChanged {
                guid,
                kind,
                speed,
                from_spline: true,
            }]
        }
        // `MSG_MOVE_SET_*_SPEED` is a speed and a fresh pose: emit both, for the same drain.
        // Another unit takes the pose, then the speed (`0x6edbe0` for the run speed).
        ServerPacket::MoveSetSpeed {
            guid,
            kind,
            flags,
            position,
            orientation,
            pitch,
            time,
            fall_time,
            jump,
            transport,
            speed,
            flags2,
            spline_elevation,
        } => vec![
            SessionEvent::UnitMove {
                guid,
                position: v3(position),
                orientation,
                flags,
                pitch,
                time,
                // The opcode's meaning is the speed, carried by its own event.
                verb: crate::messages::RelayVerb::Value(Some(kind)),
                fall_time,
                jump,
                transport,
                flags2,
                spline_elevation,
            },
            SessionEvent::SpeedChanged {
                guid,
                kind,
                speed,
                from_spline: false,
            },
        ],
        // Another unit takes the pose, then the height (`0x6ee810`).
        ServerPacket::MoveCollisionHeight {
            guid,
            flags,
            position,
            orientation,
            pitch,
            time,
            fall_time,
            jump,
            transport,
            height,
            flags2,
            spline_elevation,
        } => vec![
            SessionEvent::UnitMove {
                guid,
                position: v3(position),
                orientation,
                flags,
                pitch,
                time,
                verb: crate::messages::RelayVerb::Value(None),
                fall_time,
                jump,
                transport,
                flags2,
                spline_elevation,
            },
            SessionEvent::CollisionHeightChanged { guid, height },
        ],
        ServerPacket::MountResult { mount, code } => {
            vec![SessionEvent::MountResult { mount, code }]
        }
        ServerPacket::MountSpecialAnim { guid } => {
            vec![SessionEvent::MountSpecial { guid }]
        }
        ServerPacket::ClientControlUpdate { mover, allow_move } => {
            vec![SessionEvent::ClientControl { mover, allow_move }]
        }
        ServerPacket::ShowTaxiNodes {
            window,
            flightmaster,
            nearest_node,
            known,
        } => {
            // The show flag: zero opens nothing (`0x6d61af`); AzerothCore sends 1.
            if window == 0 {
                vec![]
            } else {
                vec![SessionEvent::TaxiNodesShown {
                    flightmaster,
                    nearest_node,
                    known_mask: known,
                }]
            }
        }
        ServerPacket::TaxiNodeStatus { guid, known } => {
            vec![SessionEvent::TaxiNodeStatus { guid, known }]
        }
        ServerPacket::ActivateTaxiReply { code } => {
            vec![SessionEvent::ActivateTaxiReply { code }]
        }
        ServerPacket::NewTaxiPath => vec![SessionEvent::NewTaxiPath],
        ServerPacket::MailList(list) => vec![SessionEvent::MailList(list)],
        ServerPacket::SendMailResult(result) => vec![SessionEvent::SendMailResult(result)],
        ServerPacket::ItemTextQueryResponse { text } => text
            .map(|(item_guid, text)| SessionEvent::ItemText { item_guid, text })
            .into_iter()
            .collect(),
        ServerPacket::ReceivedMail { seconds } => vec![SessionEvent::ReceivedMail { seconds }],
        ServerPacket::NextMailTime { seconds, senders } => {
            vec![SessionEvent::NextMailTime { seconds, senders }]
        }
        ServerPacket::ShowMailbox { mailbox } => vec![SessionEvent::ShowMailbox { mailbox }],
        ServerPacket::AuctionHello {
            auctioneer,
            house_id,
            enabled,
        } => vec![SessionEvent::AuctionHello {
            auctioneer,
            house_id,
            enabled,
        }],
        ServerPacket::AuctionCommandResult {
            auction_id,
            action,
            error,
            tail,
        } => vec![SessionEvent::AuctionCommandResult {
            auction_id,
            action,
            error,
            tail,
        }],
        ServerPacket::AuctionListResult(page) => vec![SessionEvent::AuctionListResult(page)],
        ServerPacket::AuctionOwnerListResult(page) => {
            vec![SessionEvent::AuctionOwnerListResult(page)]
        }
        ServerPacket::AuctionBidderListResult(page) => {
            vec![SessionEvent::AuctionBidderListResult(page)]
        }
        ServerPacket::AuctionPendingSales { sales } => {
            vec![SessionEvent::AuctionPendingSales { sales }]
        }
        ServerPacket::AuctionBidderNotification(n) => {
            vec![SessionEvent::AuctionBidderNotification(n)]
        }
        ServerPacket::AuctionOwnerNotification(n) => {
            vec![SessionEvent::AuctionOwnerNotification(n)]
        }
        ServerPacket::AuctionRemovedNotification {
            auction_id,
            item_entry,
            random_property_id,
        } => vec![SessionEvent::AuctionRemovedNotification {
            auction_id,
            item_entry,
            random_property_id,
        }],
        ServerPacket::TradeStatus { status } => vec![SessionEvent::TradeStatus { status }],
        ServerPacket::TradeStatusExtended { state } => {
            vec![SessionEvent::TradeStatusExtended { state }]
        }
        ServerPacket::InitWorldStates(w) => vec![SessionEvent::WorldStates {
            scope: Some((w.map, w.zone, w.area)),
            states: w.states,
        }],
        ServerPacket::UpdateWorldState { id, value } => vec![SessionEvent::WorldStates {
            scope: None,
            states: vec![(id, value)],
        }],
        ServerPacket::SetPhaseShift { mask } => vec![SessionEvent::PhaseShift { mask }],
        ServerPacket::Ignored { .. } => Vec::new(),
        // No parse arm at all: surfaced for the app's dropped-opcode tally.
        ServerPacket::Other { opcode } => vec![SessionEvent::PacketDropped {
            opcode,
            unparseable: false,
        }],
        // Handshake-only: `world::session` consumes these before the world loop reaches here.
        ServerPacket::AuthChallenge { .. }
        | ServerPacket::AuthResponse { .. }
        | ServerPacket::CharCreate { .. }
        | ServerPacket::CharDelete { .. }
        | ServerPacket::AddonInfo { .. } => Vec::new(),
    }
}

/// Fan an object-update list out into create/move/remove/values events, moving each mask, closed
/// by the update's end.
fn decode_objects(mut objects: Vec<Object>) -> Vec<SessionEvent> {
    after_its_far_sight_subject(&mut objects);
    let mut out = Vec::new();
    for object in objects {
        match object {
            Object::Create {
                guid,
                object_type,
                movement,
                mask,
                spawned,
            } => {
                // Items have no pose: route them before the placement gate, which would drop them.
                if matches!(object_type, ObjectType::Item | ObjectType::Container) {
                    out.push(SessionEvent::ItemCreate {
                        guid,
                        container: object_type == ObjectType::Container,
                        fields: mask,
                    });
                    continue;
                }
                if let Some((position, orientation)) = movement.position {
                    let display = display_id(object_type, &mask);
                    let scale = object_scale(object_type, &mask);
                    let speeds = movement.speeds.map(MoveSpeeds::from_wire);
                    out.push(SessionEvent::ObjectCreate {
                        guid,
                        kind: entity_kind(object_type),
                        display_id: display,
                        position: v3(position),
                        orientation,
                        scale,
                        speeds,
                        mover: movement.mover,
                        transport_progress: movement.transport_progress,
                        transport: movement.transport,
                        spline: movement.spline,
                        vehicle: movement.vehicle,
                        attack_target: movement.attack_target,
                        spawned,
                        fields: mask,
                    });
                }
            }
            Object::Movement { guid, movement } => {
                if let (Some((position, orientation)), Some(mover), Some(speeds)) =
                    (movement.position, movement.mover, movement.speeds)
                {
                    out.push(SessionEvent::ObjectMove {
                        guid,
                        position: v3(position),
                        orientation,
                        mover,
                        speeds: MoveSpeeds::from_wire(speeds),
                        transport: movement.transport,
                        spline: movement.spline,
                    });
                }
            }
            Object::OutOfRange { guids } => {
                out.push(SessionEvent::ObjectsRemoved(guids));
            }
            // `Values`: a descriptor delta with no position.
            Object::Values { guid, mask } => {
                if !mask.is_empty() {
                    out.push(SessionEvent::ObjectValues { guid, fields: mask });
                }
            }
            Object::Near { guids } => {
                out.push(SessionEvent::ObjectsNear(guids));
            }
        }
    }
    out.push(SessionEvent::ObjectUpdateEnd);
    out
}

/// 12340 creates every object of an update before it runs a field watch (`0x4d73f8`, then
/// `0x4d7412`), so values naming a later create as `PLAYER_FARSIGHT` go after it, for the watch to
/// find the subject held (`0x6e5020`).
fn after_its_far_sight_subject(objects: &mut [Object]) {
    let named = objects.iter().enumerate().find_map(|(at, o)| match o {
        Object::Values { mask, .. } => mask.player_farsight().map(|subject| (at, subject)),
        _ => None,
    });
    let Some((at, subject)) = named else {
        return;
    };
    let created = objects[at..]
        .iter()
        .position(|o| matches!(o, Object::Create { guid, .. } if *guid == subject));
    if let Some(past) = created {
        objects[at..=at + past].rotate_left(1);
    }
}

fn entity_kind(t: ObjectType) -> EntityKind {
    match t {
        ObjectType::Player => EntityKind::Player,
        ObjectType::Unit => EntityKind::Unit,
        ObjectType::GameObject => EntityKind::GameObject,
        ObjectType::DynamicObject => EntityKind::DynamicObject,
        ObjectType::Corpse => EntityKind::Corpse,
        _ => EntityKind::Other,
    }
}

/// A create's display id. A player resolves like a unit (the 1.12 client's player object inherits
/// the unit's display build); a corpse's is the player's native display. A bone pile's id is still
/// reported: `entities::corpse` swaps in `<Race><Sex>DeathSkeleton`, and `None` would hide the
/// flesh-to-bones flip the reference reloads the model on.
fn display_id(t: ObjectType, mask: &ObjectFields) -> Option<u32> {
    match t {
        ObjectType::Unit | ObjectType::Player => {
            mask.unit_displayid().filter(|&d| d > 0).map(|d| d as u32)
        }
        ObjectType::GameObject => mask
            .gameobject_displayid()
            .filter(|&d| d > 0)
            .map(|d| d as u32),
        ObjectType::Corpse => mask.corpse_display_id(),
        _ => None,
    }
}

/// `OBJECT_FIELD_SCALE_X`, the wire's factor of the true scale: a game object renders at it alone
/// (`0x4d5f90`), a unit and a corpse multiply their display's model scale in (`0x71c0e0`, `0x706570`).
fn object_scale(t: ObjectType, mask: &ObjectFields) -> f32 {
    let raw = match t {
        ObjectType::Unit | ObjectType::Player | ObjectType::GameObject | ObjectType::Corpse => {
            mask.object_scale_x()
        }
        _ => None,
    };
    raw.filter(|s| *s > 0.0).unwrap_or(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::{SpellCastTargets, SpellStart};

    /// The template's icon name reaches the client as its cursor name.
    #[test]
    fn a_gameobject_template_keeps_its_cursor_name() {
        let info = crate::messages::GameObjectQueryInfo {
            type_id: 10,
            display_id: 0,
            name: "Dedication of Honor".into(),
            icon: "Inspect".into(),
            cast_bar_caption: String::new(),
            close_text: String::new(),
            data: [0; 24],
            scale: 1.0,
            quest_items: [0; 6],
        };
        let events = decode(ServerPacket::GameObjectQueryResponse {
            entry: 202443,
            info: Some(info),
        });
        assert!(matches!(
            events.as_slice(),
            [SessionEvent::GameObjectInfo { cursor_name, .. }] if cursor_name == "Inspect"
        ));
    }

    /// An open-lock cast names its chest through `TARGET_FLAG_GAMEOBJECT` (0x800); the start's
    /// target is the cast's one object target, as `0x72ab60` stores it at `+0xa70`.
    #[test]
    fn a_spell_start_at_a_gameobject_carries_its_guid() {
        const CHEST: u64 = 0xF110_0000_7B00_0001;
        let start = |mask: u32, unit_target, go_target| SpellStart {
            item_or_caster: 0x10,
            caster: 0x10,
            cast_count: 1,
            spell_id: 3365,
            cast_flags: 0,
            cast_time_ms: 5000,
            targets: SpellCastTargets {
                mask,
                unit_target,
                go_target,
                src: None,
                dest: None,
                src_transport: 0,
                dest_transport: 0,
            },
            power: None,
            ammo_display_id: None,
            runes: None,
            immunities: None,
        };
        let target_of = |s| match decode(ServerPacket::SpellStart(s)).first() {
            Some(SessionEvent::SpellStart { target, .. }) => *target,
            other => panic!("not a start: {other:?}"),
        };
        assert_eq!(target_of(start(0x800, None, Some(CHEST))), Some(CHEST));
        assert_eq!(target_of(start(0x2, Some(0x20), None)), Some(0x20));
        assert_eq!(target_of(start(0, None, None)), None);
    }

    /// The far-sight watch must find a subject the same update creates, in either block order; an
    /// update that creates none keeps its order.
    #[test]
    fn far_sight_values_go_after_the_create_of_their_subject() {
        use crate::messages::MovementBlock;
        const ME: u64 = 0x7;
        const EYE: u64 = 0xF130_0000_0000_0001;
        let farsight = crate::messages::field::FIELD_PLAYER_FARSIGHT;
        let values = || Object::Values {
            guid: ME,
            mask: ObjectFields::from_pairs(&[
                (farsight, EYE as u32),
                (farsight + 1, (EYE >> 32) as u32),
            ]),
        };
        let create = |guid| Object::Create {
            guid,
            object_type: ObjectType::Unit,
            movement: MovementBlock {
                position: Some((
                    Vector3d {
                        x: 0.0,
                        y: 0.0,
                        z: 0.0,
                    },
                    0.0,
                )),
                mover: None,
                speeds: None,
                transport_progress: None,
                transport: None,
                spline: None,
                vehicle: None,
                attack_target: None,
            },
            mask: ObjectFields::from_pairs(&[]),
            spawned: false,
        };
        let order = |objects| -> Vec<u64> {
            decode_objects(objects)
                .iter()
                .filter_map(|e| match e {
                    SessionEvent::ObjectCreate { guid, .. }
                    | SessionEvent::ObjectValues { guid, .. } => Some(*guid),
                    _ => None,
                })
                .collect()
        };
        let other = EYE + 1;
        assert_eq!(
            order(vec![values(), create(EYE), create(other)]),
            [EYE, ME, other]
        );
        assert_eq!(
            order(vec![values(), create(other), create(EYE)]),
            [other, EYE, ME]
        );
        assert_eq!(order(vec![create(EYE), values()]), [EYE, ME]);
        assert_eq!(order(vec![values(), create(other)]), [ME, other]);
    }
}
