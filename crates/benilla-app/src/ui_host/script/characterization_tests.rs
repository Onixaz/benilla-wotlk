//! Characterization: whole headless frames with the production in-game UI loaded through the real
//! world-entry path, scripted packets sent through `apply_net_updates`, and a Lua observer addon
//! recording every event its frame sees with the verb answers a handler would read at that moment.
//! The pins are today's results; a change to one cites the 12340 behaviour it moves toward.

use std::collections::BTreeMap;

use benilla_protocol::field::{FIELD_UNIT_HEALTH, FIELD_UNIT_LEVEL, FIELD_UNIT_MAXHEALTH};
use benilla_protocol::messages::ObjectType;
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
use bevy::prelude::*;
use crossbeam_channel::Sender;

use crate::host::local_state::test_env::{EnvGuard, ENV_LOCK};
use benilla_session::net::NetEvents;

/// Our character's guid.
pub(super) const ME: u64 = 0x10;

const OBSERVER_TOC: &str = "## Interface: 30300\n## Title: CharzObserver\nObserver.lua\n";

/// The observer: every event, its arguments, and each probe verb's answer at that moment.
const OBSERVER_LUA: &str = r##"
CHARZ_LOG = {}
local function popup()
    for i = 1, 4 do
        local p = _G["StaticPopup" .. i]
        if p and p:IsShown() and p.which == "DEATH" then
            local t = _G["StaticPopup" .. i .. "Text"]
            return t and t:GetText()
        end
    end
end
local function button2()
    for i = 1, 4 do
        local p = _G["StaticPopup" .. i]
        if p and p:IsShown() and p.which == "DEATH" then
            local b = _G["StaticPopup" .. i .. "Button2"]
            return b:IsShown() and b:GetText()
        end
    end
end
local VERBS = {
    { "taxi", function() return UnitOnTaxi("player") end },
    { "mirror", function() local t, v, _, sc = GetMirrorTimerInfo(2) return t .. "/" .. v .. "/" .. sc end },
    { "mirror0", function() local t, v, _, sc = GetMirrorTimerInfo(1) return t .. "/" .. v .. "/" .. sc end },
    { "lock", function() return (GetInstanceLockTimeRemaining()) end },
    { "friends", function() return table.concat({ GetNumFriends() }, ",") end },
    { "friend1", function() local n, _, _, _, on = GetFriendInfo(1) return tostring(n) .. "/" .. tostring(on) end },
    { "friend2", function() local n, _, _, _, on = GetFriendInfo(2) return tostring(n) .. "/" .. tostring(on) end },
    { "ignores", function() return GetNumIgnores() end },
    { "ignore1", function() return GetIgnoreName(1) end },
    { "who", function() return table.concat({ GetNumWhoResults() }, ",") end },
    { "who1", function() return (GetWhoInfo(1)) end },
    { "gmembers", function() return GetNumGuildMembers() .. "," .. GetNumGuildMembers(1) end },
    { "gmotd", function() return GetGuildRosterMOTD() end },
    { "grow1", function() local n, r = GetGuildRosterInfo(1) return tostring(n) .. "/" .. tostring(r) end },
    { "granks", function() return GuildControlGetNumRanks() end },
    { "ginvite", function() return CanGuildInvite() end },
    { "gevents", function() return GetNumGuildEvents() end },
    { "gevent1", function() local t, a, b = GetGuildEventInfo(1) return t and (t .. "/" .. tostring(a) .. "/" .. tostring(b)) end },
    { "chan1", function() return (select(2, GetChannelName(1))) end },
    { "chann", function() return select("#", GetChannelList()) end },
    { "chanl", function() return table.concat({ GetChannelList() }, ",") end },
    { "roster1", function() return CHARZ_CHAN and (GetChannelRosterInfo(CHARZ_CHAN, 1)) end },
    { "achcan", function() return CanShowAchievementUI() end },
    { "achcrit", function() return CHARZ_CRIT and (select(4, GetAchievementCriteriaInfo(CHARZ_CRIT))) end },
    { "achtracked", function() return GetNumTrackedAchievements() end },
    { "achdone", function() return (select(2, GetNumCompletedAchievements())) end },
    { "achtotal", function() return (GetNumCompletedAchievements()) end },
    { "achpts", function() return GetTotalAchievementPoints() end },
    { "repn", function() return GetNumFactions() end },
    { "repsw", function() return (select(6, GetFactionInfoByID(72))) end },
    { "repwar", function() return (select(7, GetFactionInfoByID(72))) end },
    { "repwatch", function() return (GetWatchedFactionInfo()) end },
    { "titles", function() return GetNumTitles() end },
    { "titlecur", function() return GetCurrentTitle() end },
    { "known1", function() return IsTitleKnown(1) end },
    { "known70", function() return IsTitleKnown(70) end },
    { "known40", function() return IsTitleKnown(40) end },
    { "skills", function() return GetNumSkillLines() end },
    { "skill2", function() return (select(4, GetSkillLineInfo(2))) end },
    { "tailor", function() local _, t = GetSpellLink(3908) return t and t:match("Htrade:%d+:(%d+:%d+)") end },
    { "alch", function() local _, t = GetSpellLink(2259) return t and t:match("Htrade:%d+:(%d+:%d+)") end },
    { "tsline", function() local n, r, m = GetTradeSkillLine() return n .. ":" .. r .. ":" .. m end },
    { "tsnum", function() return GetNumTradeSkills() end },
    { "ts2", function() local n, t, a = GetTradeSkillInfo(2) return n and (n .. ":" .. t .. ":" .. a) end },
    { "ts1", function() local n, t, a = GetTradeSkillInfo(1) return n and (n .. ":" .. t .. ":" .. (a or "")) end },
    { "tsr2", function() local n, _, _, h = GetTradeSkillReagentInfo(2, 1) return h and ((n or "nil") .. ":" .. h) end },
    { "tslink", function() local l = GetTradeSkillListLink() return l and l:match("Htrade:[^|]*") end },
    { "rating6", function() return GetCombatRating(6) end },
    { "spdmg", function() return GetSpellBonusDamage(2) end },
    { "mainatk", function() return (UnitAttackBothHands("player")) end },
    { "offatk", function() return (select(3, UnitAttackBothHands("player"))) end },
    { "wand", function() return HasWandEquipped() end },
    { "regen", function() return math.floor(GetManaRegen()) end },
    { "str", function() return (UnitStat("player", 1)) end },
    { "ap", function() return (UnitAttackPower("player")) end },
    { "link16", function() return GetInventoryItemLink("player", 16) ~= nil end },
    { "dur16", function() local c, m = GetInventoryItemDurability(16) return c and (c .. "/" .. m) end },
    { "ammo", function() return GetInventoryItemQuality("player", 0) ~= nil end },
    { "skillpts", function() return GetAdjustedSkillPoints() end },
    { "titlename", function() return GetTitleName(1) end },
    { "rep5", function() return (GetFactionInfo(5)) end },
    { "control", function() return HasFullControl() end },
    { "dead", function() return UnitIsDeadOrGhost("player") end },
    { "isdead", function() return UnitIsDead("player") end },
    { "ghost", function() return UnitIsGhost("player") end },
    { "arena", function() return IsActiveBattlefieldArena() end },
    { "mounted", function() return IsMounted() end },
    { "combo", function() return GetComboPoints("player", "target") end },
    { "petcombo", function() return GetComboPoints("pet", "target") end },
    { "nlang", function() return GetNumLanguages() end },
    { "lang1", function() return GetLanguageByIndex(1) end },
    { "deflang", function() return GetDefaultLanguage() end },
    { "combat", function() return UnitAffectingCombat("player") end },
    { "lockdown", function() return InCombatLockdown() end },
    { "zone", function() return GetZoneText() end },
    { "quests", function() return GetNumQuestLogEntries() end },
    { "pet", function() return UnitExists("pet") end },
    { "petui", function() return HasPetUI() end },
    { "mounts", function() return GetNumCompanions("MOUNT") end },
    { "critters", function() return GetNumCompanions("CRITTER") end },
    { "mount1", function() return (select(2, GetCompanionInfo("MOUNT", 1))) end },
    { "abandon", function() return PetCanBeAbandoned() end },
    { "happy", function() return (GetPetHappiness()) end },
    { "xp", function() local c, m = GetPetExperience(); return c .. "/" .. m end },
    { "critter1on", function() return (select(5, GetCompanionInfo("CRITTER", 1))) end },
    { "mount1cd", function() return (select(2, GetCompanionCooldown("MOUNT", 1))) end },
    { "possess", function() return IsPossessBarVisible() end },
    { "petattack", function() return IsPetAttackActive() end },
    { "petname", function() return (UnitName("pet")) end },
    { "petfollow", function() return (select(5, GetPetActionInfo(2))) end },
    { "petcd", function() return (GetPetActionCooldown(4)) > 0 end },
    { "petbar", function() return PetHasActionBar() end },
    { "petbook", function() return (HasPetSpells()) end },
    { "possname", function() return (select(2, GetPossessInfo(1))) end },
    { "npm", function() return GetNumPartyMembers() end },
    { "nrm", function() return GetNumRaidMembers() end },
    { "plead", function() return IsPartyLeader() end },
    { "rlead", function() return IsRaidLeader() end },
    { "loot", function() local m, p = GetLootMethod() return m .. ":" .. tostring(p) end },
    { "party1", function() return (UnitName("party1")) end },
    { "mark", function() return GetRaidTargetIndex("player") end },
    { "saved", function() return GetNumSavedInstances() end },
    { "inst", function() return (select(2, IsInInstance())) end },
    { "popup", popup },
    { "button2", button2 },
    { "soulstone", function() return HasSoulstone() end },
    { "special", function() local l, t = GetQuestLogSpecialItemInfo(2) return l ~= nil and t ~= nil end },
    { "watchitem", function() return WatchFrameItem1 ~= nil and WatchFrameItem1:IsShown() end },
    { "release", function() return GetReleaseTimeRemaining() end },
    { "reclaim", function() return GetCorpseRecoveryDelay() end },
    { "summon", function() return GetSummonConfirmTimeLeft() end },
    { "summoner", function() return GetSummonConfirmSummoner() end },
    { "falling", function() return IsFalling() end },
    { "nores", function() return CannotBeResurrected() end },
    { "healer", function() return CheckSpiritHealerDist() end },
    { "restimer", function() return ResurrectHasTimer() end },
    { "reset", function() return GetQuestResetTime() end },
    { "bf1", function() return (GetBattlefieldStatus(1)) end },
    { "bfrun", function() return GetBattlefieldInstanceRunTime() > 0 end },
    { "scores", function() return GetNumBattlefieldScores() end },
    { "winner", function() return GetBattlefieldWinner() end },
    { "score1", function() return (GetBattlefieldScore(1)) end },
    { "bfcount", function() return GetNumBattlefields() end },
    { "wpvp", function() return (GetWorldPVPQueueStatus(1)) end },
    { "opps", function() return GetNumArenaOpponents() end },
    { "p1", function() return UnitGUID("party1") end },
    { "veh", function() return UnitGUID("vehicle") end },
    { "inveh", function() return UnitInVehicle("player") end },
    { "ctlveh", function() return UnitControllingVehicle("player") end },
    { "vui", function() return UnitHasVehicleUI("player") end },
    { "vskin", function() return UnitVehicleSkin("player") end },
    { "vseats", function() return UnitVehicleSeatCount("player") end },
    { "vseat2", function() local t, n = UnitVehicleSeatInfo("player", 2) return t and (t .. "/" .. tostring(n)) end },
    { "canexit", function() return CanExitVehicle() end },
    { "canswitch", function() return CanSwitchVehicleSeat() end },
    { "aimadj", function() return IsVehicleAimAngleAdjustable() end },
    { "poweradj", function() return IsVehicleAimPowerAdjustable() end },
    { "aimang", function() return string.format("%.3f", VehicleAimGetAngle()) end },
    { "aimpow", function() return string.format("%.2f", VehicleAimGetNormPower()) end },
    { "vehui", function() return SecureCmdOptionParse("[vehicleui] 1; 0") end },
    { "p1veh", function() return UnitInVehicle("party1") end },
    { "p1vui", function() return UnitHasVehicleUI("party1") end },
    { "a1name", function() return (UnitName("arena1")) end },
    { "kills", function() return (GetPVPSessionStats()) end },
    { "honorpts", function() return (GetHonorCurrency()) end },
    { "pvptimer", function() return GetPVPTimer() end },
    { "inspecthonor", function() return HasInspectHonorData() end },
    { "inteam", function() return IsInArenaTeam() end },
    { "team1", function() return (GetArenaTeam(1)) end },
    { "rating1", function() return (select(3, GetArenaTeam(1))) end },
    { "members1", function() return GetNumArenaTeamMembers(1) end },
    { "inspteam", function() return (GetInspectArenaTeamData(1)) end },
    { "a2name", function() return (UnitName("arena2")) end },
    { "bfpos", function() return GetNumBattlefieldPositions() end },
    { "bfpos1", function() return (select(3, GetBattlefieldPosition(1))) end },
    { "bfstats", function() return GetNumBattlefieldStats() end },
    { "ap1", function() return UnitExists("arenapet1") end },
    { "a1hp", function() return UnitHealth("arena1") end },
    { "a1x", function() return UnitExists("arena1") end },
    { "wsui", function() return GetNumWorldStateUI() end },
    { "lb", function() return (GetQuestLogLeaderBoard(1, 2)) end },
    { "lbdone", function() return (select(3, GetQuestLogLeaderBoard(1, 2))) end },
    { "qtitle", function() return GetTitleText() end },
    { "qdone", function() return IsQuestCompletable() end },
    { "qreward", function() return GetRewardMoney() end },
    { "bankslots", function() return (GetNumBankSlots()) end },
    { "bankcost", function() return GetBankSlotCost() end },
    { "bankopen", function() return GetContainerFreeSlots(-1) ~= nil end },
    { "ws", function()
        local t = {}
        for i = 1, GetNumWorldStateUI() do t[#t + 1] = (select(3, GetWorldStateUIInfo(i))) end
        return table.concat(t, ",")
    end },
    { "atstable", function() return IsAtStableMaster() end },
    { "stabled", function() return GetNumStablePets() end },
    { "stablesel", function() return GetSelectedStablePet() end },
    { "rune2", function() return GetRuneType(2) end },
    { "rune2dur", function() return (select(2, GetRuneCooldown(2))) end },
    { "rune2ready", function() return (select(3, GetRuneCooldown(2))) end },
    { "totem1", function() return (GetTotemInfo(1)) end },
    { "totem1name", function() return (select(2, GetTotemInfo(1))) end },
    { "totem1left", function() return GetTotemTimeLeft(1) end },
    { "casting", function() return (UnitCastingInfo("player")) end },
    { "castid", function() return (select(8, UnitCastingInfo("player"))) end },
    { "castlen", function() local _, _, _, _, a, b = UnitCastingInfo("player") return a and b - a end },
    { "chan", function() return (UnitChannelInfo("player")) end },
    { "chanlen", function() local _, _, _, _, a, b = UnitChannelInfo("player") return a and b - a end },
    { "act1", function() local t, id = GetActionInfo(1) return tostring(t) .. ":" .. tostring(id) end },
    { "usable1", function() return (IsUsableAction(1)) end },
    { "cd1", function() return (select(2, GetActionCooldown(1))) end },
    { "current1", function() return IsCurrentAction(1) end },
    { "page", function() return GetActionBarPage() end },
    { "bonus", function() return GetBonusBarOffset() end },
    { "stopcast", function() return SpellStopCasting ~= nil end },
    { "targeting", function() return SpellIsTargeting() end },
    { "tabs", function() return GetNumSpellTabs() end },
    { "book1", function() return (GetSpellName(1, "spell")) end },
    { "book2", function() return (GetSpellName(2, "spell")) end },
    { "tip2", function()
        if not GetSpellName(2, "spell") then return nil end
        GameTooltip:SetOwner(UIParent, "ANCHOR_NONE")
        GameTooltip:SetSpell(2, "spell")
        local n, last = GameTooltip:NumLines(), GameTooltipTextLeft1:GetText()
        for i = 2, n do last = _G["GameTooltipTextLeft" .. i]:GetText() end
        GameTooltip:Hide()
        return n .. ":" .. tostring(last)
    end },
    { "greenrange", function() return GetQuestGreenRange() end },
    { "cursize", function() return GetCurrencyListSize() end },
    { "cur2", function() local n, _, _, _, _, c = GetCurrencyListInfo(2) return tostring(n) .. "x" .. tostring(c) end },
    { "free0", function() return (GetContainerNumFreeSlots(0)) end },
    { "cnt01", function() return (select(2, GetContainerItemInfo(0, 1))) end },
    { "lock01", function() return (select(3, GetContainerItemInfo(0, 1))) end },
    { "lock02", function() return (select(3, GetContainerItemInfo(0, 2))) end },
    { "lock05", function() return (select(3, GetContainerItemInfo(0, 5))) end },
    { "cnt11", function() return (select(2, GetContainerItemInfo(1, 1))) end },
    { "lock11", function() return (select(3, GetContainerItemInfo(1, 1))) end },
    { "lock12", function() return (select(3, GetContainerItemInfo(1, 2))) end },
    { "slots1", function() return GetContainerNumSlots(1) end },
    { "slots5", function() return GetContainerNumSlots(5) end },
    { "name5", function() return GetBagName(5) end },
    { "refund01", function() return (select(2, GetContainerItemPurchaseInfo(0, 1))) end },
    { "binderdist", function() return CheckBinderDist() end },
    { "talentdist", function() return CheckTalentMasterDist() end },
    { "ttabs", function() return GetNumTalentTabs() end },
    { "tgroups", function() return GetNumTalentGroups() end },
    { "tactive", function() return GetActiveTalentGroup() end },
    { "tunspent", function() return GetUnspentTalentPoints() end },
    { "tunspent2", function() return GetUnspentTalentPoints(false, false, 2) end },
    { "trank11", function() return (select(5, GetTalentInfo(1, 1))) end },
    { "tspent1", function() return (select(3, GetTalentTabInfo(1))) end },
    { "tpreview", function() return GetGroupPreviewTalentPointsSpent() end },
    { "cp", function() local a, b = UnitCharacterPoints("player") return a .. "/" .. b end },
    { "petgroups", function() return GetNumTalentGroups(false, true) end },
    { "petunspent", function() return GetUnspentTalentPoints(false, true) end },
    { "itabs", function() return GetNumTalentTabs(true) end },
    { "iunspent", function() return GetUnspentTalentPoints(true) end },
    { "irank11", function() return (select(5, GetTalentInfo(1, 1, true))) end },
    { "glyen2", function() return (GetGlyphSocketInfo(2)) end },
    { "glyspell2", function() return (select(3, GetGlyphSocketInfo(2))) end },
    { "glyen6", function() return (GetGlyphSocketInfo(6)) end },
    { "boot", function() return GetInstanceBootTimeRemaining() end },
    { "spirittime", function() return GetAreaSpiritHealerTime() end },
    { "gbtabs", function() return GetNumGuildBankTabs() end },
    { "gbtab1", function() return (GetGuildBankTabInfo(1)) end },
    { "gbtab2", function() return (GetGuildBankTabInfo(2)) end },
    { "gbleft", function() return (select(6, GetGuildBankTabInfo(1))) end },
    { "gbcount4", function() return (select(2, GetGuildBankItemInfo(1, 4))) end },
    { "gbmoney", function() return GetGuildBankMoney() end },
    { "gbwithdraw", function() return GetGuildBankWithdrawMoney() end },
    { "gblog", function() return GetNumGuildBankTransactions(1) end },
    { "gblogname", function() return (select(2, GetGuildBankTransaction(1, 1))) end },
    { "gbtext", function() return GetGuildBankText(1) end },
    { "cansave", function() return TabardModel and TabardModel:CanSaveTabardNow() end },
    { "barberinfo", function() return select("#", GetBarberShopStyleInfo(2)) end },
    { "barbercost", function() return GetBarberShopTotalCost() end },
    { "gossiptext", function() return GetGossipText() end },
    { "gossipopts", function() return GetNumGossipOptions() end },
    { "ittext", function() return ItemTextGetText() end },
    { "itpage", function() return ItemTextGetPage() end },
    { "itnext", function() return ItemTextHasNextPage() end },
    { "merchantn", function() return GetMerchantNumItems() end },
    { "npc", function() return UnitGUID("npc") end },
    { "tt1", function() return (GetTradeTargetItemInfo(1)) end },
    { "tt1n", function() return (select(3, GetTradeTargetItemInfo(1))) end },
    { "tt3", function() return (GetTradeTargetItemInfo(3)) end },
    { "tgold", function() return GetTargetTradeMoney() end },
    { "pgold", function() return GetPlayerTradeMoney() end },
    { "lootn", function() return GetNumLootItems() end },
    { "roll0", function() return (select(2, GetLootRollItemInfo(0))) end },
    { "qgreet", function() return GetGreetingText() end },
    { "roll1", function() return (select(2, GetLootRollItemInfo(1))) end },
    { "roll2", function() return (select(2, GetLootRollItemInfo(2))) end },
    { "rleft1", function() return GetLootRollTimeLeft(1) > 0 end },
    { "need0", function() return (select(9, GetLootRollItemInfo(0))) end },
    { "need1", function() return (select(9, GetLootRollItemInfo(1))) end },
    { "l1", function() return (select(2, GetLootSlotInfo(1))) end },
    { "l2", function() return (select(2, GetLootSlotInfo(2))) end },
    { "l3", function() return (select(2, GetLootSlotInfo(3))) end },
    { "l3q", function() return (select(4, GetLootSlotInfo(3))) end },
    { "coin1", function() return LootSlotIsCoin(1) end },
    { "item2", function() return LootSlotIsItem(2) end },
    { "mailn", function() local n, t = GetInboxNumItems() return n .. "/" .. t end },
    { "m1from", function() return (select(3, GetInboxHeaderInfo(1))) end },
    { "m1money", function() return (select(5, GetInboxHeaderInfo(1))) end },
    { "m1read", function() return (select(9, GetInboxHeaderInfo(1))) end },
    { "m2subj", function() return (select(4, GetInboxHeaderInfo(2))) end },
    { "hasnew", function() return HasNewMail() end },
    { "aucn", function() local n, t = GetNumAuctionItems("list") return n .. "/" .. t end },
    { "auc1", function() return (GetAuctionItemInfo("list", 1)) end },
    { "auc1bid", function() return (select(10, GetAuctionItemInfo("list", 1))) end },
    { "aucown", function() local n, t = GetNumAuctionItems("owner") return n .. "/" .. t end },
    { "canq", function() return CanSendAuctionQuery() end },
    { "npcname", function() return UnitName("npc") end },
    { "focus", function() return UnitGUID("focus") end },
    { "tgt", function() return UnitGUID("target") end },
    { "focushp", function() return UnitHealth("focus") end },
    { "tgthp", function() return UnitHealth("target") end },
    { "ttname", function() return (UnitName("targettarget")) end },
    { "pxp", function() return UnitXP("player") end },
    { "exh", function() return GetXPExhaustion() end },
    { "resting", function() return IsResting() end },
    { "buybackn", function() return GetNumBuybackItems() end },
    { "repaircost", function() return GetRepairAllCost() end },
    { "money", function() return GetMoney() end },
    { "trainn", function() return GetNumTrainerServices() end },
    { "trainsel", function() return GetTrainerSelectionIndex() end },
    { "taxin", function() return NumTaxiNodes() end },
    { "charter", function() return GetGuildCharterCost() end },
    { "petnames", function() return GetNumPetitionNames() end },
    { "pettitle", function() local _, t = GetPetitionInfo() return t end },
    { "petitems", function() return GetNumPetitionItems() end },
    { "thr", function() return UnitThreatSituation("player") end },
    { "thrt", function() return UnitThreatSituation("player", "target") end },
    { "thrd", function()
        local t, s, p, r, v = UnitDetailedThreatSituation("player", "target")
        return s and (tostring(t) .. "/" .. s .. "/" .. string.format("%.1f", p) .. "/" .. r .. "/" .. v)
    end },
    { "clnum", function() return CombatLogGetNumEntries(1) end },
    { "clpass", function() return CombatLogGetNumEntries() end },
    { "gametime", function() return string.format("%d:%02d", GetGameTime()) end },
    { "caldate", function() return string.format("%d/%d/%d/%d", CalendarGetDate()) end },
    { "pingpos", function() return string.format("%.3f,%.3f", Minimap:GetPingPosition()) end },
    { "mmzoom", function() return Minimap:GetZoom() end },
    { "mmzoomin", function() return MinimapZoomIn:IsEnabled() end },
    { "facing", function() return string.format("%.3f", GetPlayerFacing()) end },
    { "kbmotd", function() local m = KBSystem_GetMOTD() return m and (m:gsub("%c", "/")) end },
    { "tutreset", function() return CanResetTutorials() end },
    { "tutflag55", function() return IsTutorialFlagged(55) end },
    { "sets", function() return GetNumEquipmentSets() end },
    { "mapcont", function() return GetCurrentMapContinent() end },
    { "mapzone", function() return GetCurrentMapZone() end },
    { "mappos", function() return string.format("%.4f,%.4f", GetPlayerMapPosition("player")) end },
    { "mapparty", function() return string.format("%.4f,%.4f", GetPlayerMapPosition("party1")) end },
    { "mapraid", function() return string.format("%.4f,%.4f", GetPlayerMapPosition("raid2")) end },
    { "corpsepos", function() return string.format("%.4f,%.4f", GetCorpseMapPosition()) end },
    { "releasepos", function() return string.format("%.4f,%.4f", GetDeathReleasePosition()) end },
    { "mapovl", function() return GetNumMapOverlays() end },
    { "mapovlinfo", function()
        local t = {}
        for i = 1, GetNumMapOverlays() do
            t[i] = string.format("%s|%d|%d|%d|%d|%d|%d", GetMapOverlayInfo(i))
        end
        return table.concat(t, " || ")
    end },
    { "mapland", function() return GetNumMapLandmarks() end },
    { "maplandinfo", function()
        local t = {}
        for i = 1, GetNumMapLandmarks() do
            local name, desc, icon, x, y, link, battle = GetMapLandmarkInfo(i)
            t[i] = tostring(name) .. "|" .. tostring(desc) .. "|" .. tostring(icon) .. "|"
                .. string.format("%.4f,%.4f", x, y) .. "|" .. tostring(link) .. "|" .. tostring(battle)
        end
        return table.concat(t, " || ")
    end },
    { "incin", function() return InCinematic() end },
    { "taxicost", function()
        for i = 1, NumTaxiNodes() do
            if TaxiNodeName(i) == "Sentinel Hill, Westfall" then return TaxiNodeCost(i) end
        end
    end },
}
local function answers()
    local verbs = {}
    for _, v in ipairs(VERBS) do
        local ok, a = pcall(v[2])
        verbs[#verbs + 1] = v[1] .. "=" .. (ok and tostring(a) or "error")
    end
    return table.concat(verbs, ";")
end
CHARZ_ANSWERS = answers
local f = CreateFrame("Frame")
f:RegisterAllEvents()
f:SetScript("OnEvent", function(_, e, ...)
    local args = {}
    for i = 1, select("#", ...) do args[#args + 1] = tostring((select(i, ...))) end
    CHARZ_LOG[#CHARZ_LOG + 1] = e .. "\t" .. table.concat(args, " ") .. "\t" .. answers()
end)
"##;

/// One event as the observer saw it.
#[derive(Debug, Clone)]
pub(crate) struct Seen {
    pub event: String,
    pub args: String,
    pub verbs: BTreeMap<String, String>,
}

impl Seen {
    pub(super) fn parse(line: &str) -> Self {
        let mut parts = line.splitn(3, '\t');
        let event = parts.next().unwrap_or_default().to_string();
        let args = parts.next().unwrap_or_default().to_string();
        let verbs = parts
            .next()
            .unwrap_or_default()
            .split(';')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Self { event, args, verbs }
    }

    /// `EVENT args | k=v ...` over `verbs`, in the order given.
    pub fn line(&self, verbs: &[&str]) -> String {
        let mut s = self.event.clone();
        if !self.args.is_empty() {
            s.push(' ');
            s.push_str(&self.args);
        }
        if !verbs.is_empty() {
            s.push_str(" |");
            for v in verbs {
                let a = self.verbs.get(*v).map_or("?", String::as_str);
                s.push_str(&format!(" {v}={a}"));
            }
        }
        s
    }
}

/// The lines of `seen` whose event is in `events`, with the `verbs` answers.
pub(super) fn pin(seen: &[Seen], events: &[&str], verbs: &[&str]) -> Vec<String> {
    seen.iter()
        .filter(|s| events.contains(&s.event.as_str()))
        .map(|s| s.line(verbs))
        .collect()
}

/// Set in the child process that runs one rig test; the parent only launches it.
const CHILD: &str = "BENILLA_CHARZ_CHILD";

/// The most children at once, whatever the machine.
const MOST_CHILDREN: u64 = 6;

/// Free memory kept for each child: one takes under 1 GB, the rest is headroom.
const CHILD_MEMORY: u64 = 2 << 30;

/// The children running now, and the signal that one ended.
static CHILD_RUNS: (std::sync::Mutex<u64>, std::sync::Condvar) =
    (std::sync::Mutex::new(0), std::sync::Condvar::new());

/// How many children `free` bytes of memory and `cores` hold at once; one at the least.
fn children_at_once(free: u64, cores: u64) -> u64 {
    (free / CHILD_MEMORY).min(cores / 2).clamp(1, MOST_CHILDREN)
}

/// [`children_at_once`] of this machine as the first child starts, or `CHECK_UI_JOBS`.
fn child_limit() -> u64 {
    static LIMIT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        if let Ok(asked) = std::env::var("CHECK_UI_JOBS") {
            let n = asked.parse::<u64>().ok().filter(|n| *n > 0);
            return n.expect("CHECK_UI_JOBS is a whole number from 1");
        }
        let mut system = sysinfo::System::new();
        system.refresh_memory();
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get() as u64);
        children_at_once(system.available_memory(), cores)
    })
}

/// A running child's place among [`child_limit`], given back as it drops.
struct ChildPlace;

impl ChildPlace {
    fn wait() -> Self {
        let (running, ended) = &CHILD_RUNS;
        let running = running.lock().unwrap_or_else(|e| e.into_inner());
        let mut running = ended
            .wait_while(running, |n| *n >= child_limit())
            .unwrap_or_else(|e| e.into_inner());
        *running += 1;
        Self
    }
}

impl Drop for ChildPlace {
    fn drop(&mut self) {
        let (running, ended) = &CHILD_RUNS;
        *running.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        ended.notify_one();
    }
}

#[test]
fn a_machine_short_of_memory_or_cores_runs_one_child_at_a_time() {
    const GB: u64 = 1 << 30;
    assert_eq!(children_at_once(GB, 16), 1);
    assert_eq!(children_at_once(5 * GB, 16), 2);
    assert_eq!(children_at_once(64 * GB, 16), MOST_CHILDREN);
    assert_eq!(children_at_once(64 * GB, 2), 1);
    assert_eq!(children_at_once(64 * GB, 1), 1);
}

/// Runs the calling test alone in a child copy of this test binary, so the rig's process-wide
/// state (environment, statics, parked materials) never reaches the tests running beside it.
fn run_in_child() {
    let name = std::thread::current()
        .name()
        .expect("a test runs on a thread named after it")
        .to_string();
    let _place = ChildPlace::wait();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([&name, "--exact", "--include-ignored", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let report = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && report.contains("1 passed"),
        "the child run of {name}:\n{report}"
    );
}

/// The headless client logged in with the production UI and the observer, and the packet line.
pub(crate) struct Rig {
    pub app: App,
    tx: Sender<SessionEvent>,
    seen: Vec<Seen>,
    /// When the login's packets went on the line, ahead of the frame whose handlers take them.
    pub injected: std::time::Instant,
    _env: (EnvGuard, EnvGuard),
    tmp: std::path::PathBuf,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        // The app first: it holds files under the scratch home open.
        drop(std::mem::replace(&mut self.app, App::empty()));
        let _ = std::fs::remove_dir_all(&self.tmp);
    }
}

impl Rig {
    /// A client in the world: `Connected`, the account data times, our create, and frames until the
    /// in-game UI has loaded and `PLAYER_LOGIN` has fired. `None` (a skip) with no install.
    pub fn login(fields: &[(u16, u32)]) -> Option<Self> {
        Self::login_after(Vec::new(), fields)
    }

    /// [`Self::login`] with `before` on the wire ahead of our create, in the same frame.
    pub fn login_after(before: Vec<SessionEvent>, fields: &[(u16, u32)]) -> Option<Self> {
        Self::login_around(before, fields, Vec::new())
    }

    /// [`Self::login`] with `before` ahead of our create and `after` behind it, in the same frame.
    pub fn login_around(
        before: Vec<SessionEvent>,
        fields: &[(u16, u32)],
        after: Vec<SessionEvent>,
    ) -> Option<Self> {
        Self::login_full(before, fields, after, None)
    }

    /// [`Self::login_after`] with every command the client sends from the first frame on.
    pub fn login_tapped(
        before: Vec<SessionEvent>,
        fields: &[(u16, u32)],
    ) -> Option<(
        Self,
        crossbeam_channel::Receiver<benilla_session::net::ClientCommand>,
    )> {
        let (tx, rx) = crossbeam_channel::unbounded();
        Some((Self::login_full(before, fields, Vec::new(), Some(tx))?, rx))
    }

    /// [`Self::login_around`] with every command the client sends from the first frame on.
    pub fn login_around_tapped(
        before: Vec<SessionEvent>,
        fields: &[(u16, u32)],
        after: Vec<SessionEvent>,
    ) -> Option<(
        Self,
        crossbeam_channel::Receiver<benilla_session::net::ClientCommand>,
    )> {
        let (tx, rx) = crossbeam_channel::unbounded();
        Some((Self::login_full(before, fields, after, Some(tx))?, rx))
    }

    fn login_full(
        before: Vec<SessionEvent>,
        fields: &[(u16, u32)],
        after: Vec<SessionEvent>,
        tap: Option<Sender<benilla_session::net::ClientCommand>>,
    ) -> Option<Self> {
        Self::login_entry(before, fields, after, tap, false)
    }

    /// The headless client at its first frame, on the login screen, in a child process with a
    /// scratch home and a stub device. `None` (a skip) with no install, and in the parent.
    pub fn headless(tap: Option<Sender<benilla_session::net::ClientCommand>>) -> Option<Self> {
        benilla_formats::wow_data_or_skip!(None);
        if std::env::var_os(CHILD).is_none() {
            run_in_child();
            return None;
        }
        let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!(
            "benilla-charz-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let home = tmp.join("benilla-config");
        let dir = home.join("Interface/AddOns/CharzObserver");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("CharzObserver.toc"), OBSERVER_TOC).unwrap();
        std::fs::write(dir.join("Observer.lua"), OBSERVER_LUA).unwrap();
        let env = (
            EnvGuard::unset("WOW_CAPTURE"),
            EnvGuard::set("BENILLA_HOME", home.to_str().unwrap()),
        );

        let mut app = crate::game_plugins::schedule_tests::headless_client();
        // Every rig frame ends in the check that every node and view is drawn where this frame's
        // writes put it.
        crate::dev::drawn_frame::frame_check::install(&mut app);
        // The map's WMO defs the link cast reads, of the placements a test spawns as they stand,
        // as the streamed tiles would make them.
        app.add_systems(First, benilla_world::wmo_portal::mirror_link_defs);
        // A stub device, so every main-world system that makes GPU resources (the world store's light
        // buffer, the model and portrait targets) runs, and the world store opens the install's
        // tables; nothing renders. A system whose parameter is still missing panics the frame.
        let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        app.insert_resource(bevy::render::renderer::RenderDevice::from(device))
            .insert_resource(bevy::render::renderer::RenderQueue(std::sync::Arc::new(
                bevy::render::renderer::WgpuWrapper::new(queue),
            )));
        // The primary window winit would make: the player controller, which applies the server's
        // control and movement edges, takes it as a `Single`.
        app.world_mut().spawn((
            Window::default(),
            bevy::window::CursorOptions::default(),
            bevy::window::PrimaryWindow,
        ));
        // The rest of what `register_asset_loaders` adds in the real app (the headless client has
        // the WMO and ADT stores already); nothing loads into them here.
        app.init_asset::<benilla_assets::M2Model>()
            .init_asset::<benilla_assets::WdtIndex>();
        // The reference's relative moves, one per window message, on every host: the macOS poll
        // would read this machine's mouse.
        app.insert_resource(crate::host::bindings::RelativeMoves::Messages);
        // A UI load in one slice however long it takes: the game's 250 ms of wall clock would spread
        // it over as many frames as the machine is slow, and a rig counts frames.
        app.insert_resource(super::lifecycle::EntryLoadSlice(std::time::Duration::MAX));
        let (tx, rx) = crossbeam_channel::unbounded();
        app.insert_resource(NetEvents(rx));
        if let Some(tap) = tap {
            app.insert_resource(benilla_session::net::NetCommands(tap));
        }
        Some(Self {
            app,
            tx,
            seen: Vec::new(),
            injected: std::time::Instant::now(),
            _env: env,
            tmp,
            _lock: lock,
        })
    }

    /// The login from Enter World's commit: the world, the UI init behind the cover, then the
    /// login's burst (`Connected`, the character's account data times, `before`, our create,
    /// `after`), as 12340 orders them (`0x4db8f5`, then `0x4db95a`). With `row`, the roster carries
    /// our char-enum row, so the game init opens the character's account-data scope and its loads
    /// wait for the times; without, the UI reads no row and loads every slot at once.
    pub fn login_entry(
        before: Vec<SessionEvent>,
        fields: &[(u16, u32)],
        after: Vec<SessionEvent>,
        tap: Option<Sender<benilla_session::net::ClientCommand>>,
        row: bool,
    ) -> Option<Self> {
        let mut rig = Self::headless(tap)?;
        if row {
            rig.app
                .world_mut()
                .resource_mut::<benilla_session::char_select::Roster>()
                .chars = vec![crate::glue::char_select::test_character(ME, "Probesix")];
        }
        // The glue's call, its raise ahead of the commit.
        rig.app
            .world_mut()
            .resource_mut::<benilla_session::char_select::Roster>()
            .pending_pick = Some(ME);
        crate::glue::loading_screen::raise_for_entry(rig.app.world_mut());
        rig.app
            .world_mut()
            .write_message(benilla_session::char_select::WorldEntryCommitted { guid: ME });
        for _ in 0..30 {
            rig.run(1);
            if crate::ui_host::script::ingame_ui_up_in(rig.app.world()) {
                break;
            }
        }
        assert!(
            crate::ui_host::script::ingame_ui_up_in(rig.app.world()),
            "the UI init runs before the login"
        );
        rig.send(SessionEvent::Connected {
            self_guid: ME,
            name: "Probesix".into(),
            billing_time_rested: 0,
            expansion: 2,
            tutorial_flags: None,
            addon_info: Some(Default::default()),
        });
        rig.send(SessionEvent::AccountDataTimes(
            benilla_protocol::messages::AccountDataTimes {
                server_time: 1,
                flag: 1,
                mask: 0xff,
                times: [Some(0); 8],
            },
        ));
        for ev in before {
            rig.send(ev);
        }
        rig.send(self_create(fields));
        for ev in after {
            rig.send(ev);
        }
        rig.injected = std::time::Instant::now();
        for _ in 0..30 {
            rig.run(1);
            if rig.seen.iter().any(|s| s.event == "PLAYER_LOGIN") {
                break;
            }
        }
        // The frames after the load: the first feed push and the entering-world burst.
        rig.run(3);
        Some(rig)
    }

    pub fn send(&self, ev: SessionEvent) {
        self.tx.send(ev).unwrap();
    }

    /// `n` whole frames, the observer drained after each.
    pub fn run(&mut self, n: usize) {
        for _ in 0..n {
            self.app.update();
            let lines = self
                .app
                .world()
                .get_non_send_resource::<benilla_ui::script::UiScript>()
                .and_then(|s| {
                    s.eval::<Vec<String>>("local t = CHARZ_LOG or {}; CHARZ_LOG = {}; return t")
                        .ok()
                })
                .unwrap_or_default();
            self.seen.extend(lines.iter().map(|l| Seen::parse(l)));
        }
    }

    /// The probe verbs' answers now, outside any event, as `Seen` with the event `NOW`.
    pub fn now(&mut self) -> Seen {
        // With the `World` lent, as a verb called from Lua reads it.
        let answers: String = super::live::with_live_world(self.app.world_mut(), |s| {
            s.eval::<String>("return CHARZ_ANSWERS()")
        })
        .expect("a VM")
        .expect("the observer is loaded");
        Seen::parse(&format!("NOW		{answers}"))
    }

    /// The probe verbs' answers with the `World` lent, as a script call between frames reads them.
    pub fn live_now(&mut self) -> Seen {
        let answers = super::live::with_live_world(self.app.world_mut(), |s| {
            s.eval::<String>("return CHARZ_ANSWERS()")
        })
        .expect("a VM")
        .expect("the observer is loaded");
        Seen::parse(&format!("NOW		{answers}"))
    }

    /// Everything seen since the last take.
    pub fn take(&mut self) -> Vec<Seen> {
        std::mem::take(&mut self.seen)
    }

    /// `ReloadUI()`, then the frames up to the one its load ends on. 12340's reload blocks its
    /// loop inside the UI idle's call until the new UI is up (`0x52b043`-`0x52b052`), so the
    /// whole reload is one frame; ours loads in slices with the loop held between them
    /// ([`crate::game_loop::UiInitInFlight`]), and the frame the load ends on stands for that one.
    pub fn reload(&mut self) {
        super::live::with_live_world(self.app.world_mut(), |s| s.run("ReloadUI()"))
            .expect("a VM")
            .expect("the reload");
        self.run(1);
        for _ in 0..100 {
            if self
                .app
                .world()
                .get_resource::<crate::game_loop::UiInitInFlight>()
                .is_none()
            {
                return;
            }
            self.run(1);
        }
        panic!("the reload's load never ended");
    }

    /// Send `events` as one frame's packets and run `frames` frames; what the observer saw.
    pub fn packets(&mut self, events: Vec<SessionEvent>, frames: usize) -> Vec<Seen> {
        self.take();
        for ev in events {
            self.send(ev);
        }
        self.run(frames);
        self.take()
    }
}

/// `OBJECT_FIELD_TYPE` as a server sends it for a player (object, unit, player), which the live
/// view's unit lookup tests; a scenario whose verbs read the view sends it.
pub(super) const OBJECT_TYPE_PLAYER: (u16, u32) = (2, 0x19);

/// Our own create block, with `extra` fields over a live level-80 body.
pub(super) fn self_create(extra: &[(u16, u32)]) -> SessionEvent {
    // Every create carries its type mask, which the unit lookups test (`0x4d4db0`).
    let mut pairs = vec![
        OBJECT_TYPE_PLAYER,
        (FIELD_UNIT_HEALTH, 1000),
        (FIELD_UNIT_MAXHEALTH, 1000),
        (FIELD_UNIT_LEVEL, 80),
    ];
    pairs.extend_from_slice(extra);
    SessionEvent::ObjectCreate {
        guid: ME,
        kind: EntityKind::Player,
        display_id: None,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: false,
        fields: ObjectFields::from_pairs(&pairs).into_created(ObjectType::Player),
    }
}

/// Our own values delta.
pub(super) fn self_values(pairs: &[(u16, u32)]) -> SessionEvent {
    SessionEvent::ObjectValues {
        guid: ME,
        fields: ObjectFields::from_pairs(pairs),
    }
}

// ── Scenarios: today's results, pinned ───────────────────────────────────────────────────────────

use benilla_protocol::field::{
    FIELD_PLAYER_FLAGS, FIELD_PLAYER_INV_SLOT_HEAD, FIELD_PLAYER_QUEST_LOG_1_1, FIELD_UNIT_FLAGS,
    FIELD_UNIT_MOUNTDISPLAYID, FIELD_UNIT_SUMMON,
};

/// The pet's guid.
const PET: u64 = 0xF140_0000_0100_0001;
/// The quest the quest scenarios accept.
const QUEST: u32 = 7;
/// `PLAYER_FLAGS_GHOST`.
const GHOST: u32 = 0x10;
use benilla_protocol::field::FIELD_PLAYER_SELF_RES_SPELL;

fn flags(f: u32) -> SessionEvent {
    self_values(&[(FIELD_UNIT_FLAGS, f)])
}

fn control(allow_move: bool) -> SessionEvent {
    SessionEvent::ClientControl {
        mover: ME,
        allow_move,
    }
}

fn quest_template(src_item_id: u32) -> SessionEvent {
    SessionEvent::QuestTemplate(Box::new(benilla_protocol::messages::QuestTemplate {
        quest_id: QUEST,
        level: 80,
        zone_or_sort: 12,
        title: "Charz".into(),
        src_item_id,
        ..Default::default()
    }))
}

/// The UI loads before the login (`0x4db8f5`, then `0x4db95a`), so the load runs with no active
/// player and `HasFullControl()` answers nil there (`0x611612`); our create comes in the burst.
#[test]
fn login_fires_the_load_events_in_order() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let seen = rig.take();
    assert_eq!(
        pin(
            &seen,
            &[
                "VARIABLES_LOADED",
                "PLAYER_LOGIN",
                "PLAYER_ENTERING_WORLD",
                "ADDON_LOADED"
            ],
            &["control", "dead"]
        ),
        vec![
            "ADDON_LOADED CharzObserver | control=nil dead=nil",
            "ADDON_LOADED Blizzard_DebugTools | control=nil dead=nil",
            "VARIABLES_LOADED | control=nil dead=nil",
            "ADDON_LOADED Blizzard_CombatLog | control=1 dead=nil",
            "PLAYER_LOGIN | control=1 dead=nil",
            "ADDON_LOADED Blizzard_TimeManager | control=1 dead=nil",
            "ADDON_LOADED Blizzard_CombatText | control=1 dead=nil",
            "PLAYER_ENTERING_WORLD | control=1 dead=nil",
        ]
    );
}

/// A fresh login loads the UI before the login (`0x4db8f5`, then `0x4db95a`): the addons load
/// with no active player, so `HasFullControl` answers nil (`0x611612`). The character's slots wait
/// for its times (`0x6b9970` at `0x4055cf`), so `VARIABLES_LOADED` fires at that packet's step
/// (`0x6b963d` -> `0x518bf0`), still before our create, and the login's achievement list then
/// raises into the loaded UI with `CanShowAchievementUI()` true (`0x5b3478`, `0x5b3484`).
/// `Blizzard_DebugTools` loads at the first script error (`BasicControls.xml`'s `_ERRORMESSAGE`):
/// the rig's bare descriptor has no rest state, so `ExhaustionTick_OnEvent` errors at our create's
/// `PLAYER_ENTERING_WORLD`, the first event it hears: a create runs no field watch.
#[test]
fn a_fresh_login_raises_the_burst_into_a_loaded_ui() {
    use benilla_protocol::messages::AllAchievementData;
    let list = SessionEvent::AllAchievementData(AllAchievementData {
        achievements: Vec::new(),
        criteria: Vec::new(),
    });
    let Some(mut rig) = Rig::login_entry(vec![list], &[OBJECT_TYPE_PLAYER], Vec::new(), None, true)
    else {
        return;
    };
    let seen = rig.take();
    assert_eq!(
        pin(
            &seen,
            &[
                "VARIABLES_LOADED",
                "CRITERIA_UPDATE",
                "RECEIVED_ACHIEVEMENT_LIST",
                "PLAYER_LOGIN",
                "PLAYER_ENTERING_WORLD",
                "ADDON_LOADED"
            ],
            &["control", "achcan"]
        ),
        vec![
            "ADDON_LOADED CharzObserver | control=nil achcan=false",
            "VARIABLES_LOADED | control=nil achcan=false",
            "CRITERIA_UPDATE | control=nil achcan=true",
            "RECEIVED_ACHIEVEMENT_LIST | control=nil achcan=true",
            "ADDON_LOADED Blizzard_CombatLog | control=1 achcan=true",
            "PLAYER_LOGIN | control=1 achcan=true",
            "ADDON_LOADED Blizzard_TimeManager | control=1 achcan=true",
            "ADDON_LOADED Blizzard_CombatText | control=1 achcan=true",
            "ADDON_LOADED Blizzard_DebugTools | control=1 achcan=true",
            "PLAYER_ENTERING_WORLD | control=1 achcan=true",
        ]
    );
}

#[test]
fn reload_fires_the_load_events_again() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.take();
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    let seen = rig.take();
    assert_eq!(
        pin(
            &seen,
            &[
                "VARIABLES_LOADED",
                "PLAYER_LOGIN",
                "PLAYER_ENTERING_WORLD",
                "ADDON_LOADED"
            ],
            &["control", "dead"]
        ),
        vec![
            "ADDON_LOADED CharzObserver | control=1 dead=nil",
            "ADDON_LOADED Blizzard_DebugTools | control=1 dead=nil",
            "VARIABLES_LOADED | control=1 dead=nil",
            "ADDON_LOADED Blizzard_CombatLog | control=1 dead=nil",
            "PLAYER_LOGIN | control=1 dead=nil",
            "ADDON_LOADED Blizzard_TimeManager | control=1 dead=nil",
            "ADDON_LOADED Blizzard_CombatText | control=1 dead=nil",
            "PLAYER_ENTERING_WORLD | control=1 dead=nil",
        ]
    );
}

/// `UnitIsDead` (`0x60f480`), `UnitIsDeadOrGhost` (`0x60f680`) and `UnitIsGhost` (`0x60f580`) read
/// the held unit at call time, so each death event reads the update its handler just applied.
#[test]
fn death_release_and_resurrection() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let events = &[
        "PLAYER_DEAD",
        "PLAYER_ALIVE",
        "PLAYER_UNGHOST",
        "UNIT_HEALTH",
    ];
    let verbs = &["isdead", "dead", "ghost", "popup"];
    let died = rig.packets(vec![self_values(&[(FIELD_UNIT_HEALTH, 0)])], 3);
    let released = rig.packets(
        vec![self_values(&[
            (FIELD_UNIT_HEALTH, 1),
            (FIELD_PLAYER_FLAGS, GHOST),
        ])],
        3,
    );
    let revived = rig.packets(
        vec![self_values(&[
            (FIELD_UNIT_HEALTH, 1000),
            (FIELD_PLAYER_FLAGS, 0),
        ])],
        3,
    );
    assert_eq!(
        pin(&died, events, verbs),
        vec![
            "PLAYER_DEAD | isdead=1 dead=1 ghost=nil popup=You have died. Release to the nearest graveyard?",
            "UNIT_HEALTH player | isdead=1 dead=1 ghost=nil popup=You have died. Release to the nearest graveyard?",
        ]
    );
    assert_eq!(
        pin(&released, events, verbs),
        vec![
            "PLAYER_ALIVE | isdead=nil dead=1 ghost=1 popup=nil",
            "UNIT_HEALTH player | isdead=nil dead=1 ghost=1 popup=nil",
        ]
    );
    assert_eq!(
        pin(&revived, events, verbs),
        vec![
            // Field order: health's watch, then `PLAYER_FLAGS`' ghost edge.
            "UNIT_HEALTH player | isdead=nil dead=nil ghost=nil popup=nil",
            "PLAYER_UNGHOST | isdead=nil dead=nil ghost=nil popup=nil",
        ]
    );
}

/// A death and the release in one frame: 12340 handles each update's health watcher in wire order
/// (`0x73f330`), so `PLAYER_DEAD` fires for the first with its release timer derived just before
/// it (`0x6dc0f0` -> `0x6dc070`, no timer bit: -1), then `PLAYER_ALIVE` for the second's health 1
/// (`0x73d5bc`), before the ghost bit's watcher asks for the corpse.
#[test]
fn death_and_release_in_one_frame_fire_in_wire_order() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let seen = rig.packets(
        vec![
            self_values(&[(FIELD_UNIT_HEALTH, 0)]),
            self_values(&[(FIELD_UNIT_HEALTH, 1), (FIELD_PLAYER_FLAGS, GHOST)]),
        ],
        3,
    );
    assert_eq!(
        pin(
            &seen,
            &["PLAYER_DEAD", "PLAYER_ALIVE", "PLAYER_UNGHOST"],
            &["release"]
        ),
        vec!["PLAYER_DEAD | release=-1", "PLAYER_ALIVE | release=-1"]
    );
}

/// A Reincarnation owed at death, its field one flush ahead of health 0: `HasSoulstone`
/// (`0x51acd0`) reads it at call time, so the `DEATH` popup `UIParent` raises on `PLAYER_DEAD`
/// shows its second button with the spell's name.
#[test]
fn a_self_res_owed_at_death_shows_on_the_death_popup() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let seen = rig.packets(
        vec![
            self_values(&[(FIELD_PLAYER_SELF_RES_SPELL, 21169)]),
            self_values(&[(FIELD_UNIT_HEALTH, 0)]),
        ],
        3,
    );
    assert_eq!(
        pin(&seen, &["PLAYER_DEAD"], &["soulstone", "button2"]),
        vec!["PLAYER_DEAD | soulstone=Reincarnation button2=Reincarnation"]
    );
}

/// A `/reload` while dead: the UI load enters the world but never refreshes the dead or alive
/// signal (`0x52a980` calls `0x528010` alone), and it zeroes the release timer (`0x52a9f6`).
#[test]
fn reloading_dead_fires_no_player_dead() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let died = rig.packets(vec![self_values(&[(FIELD_UNIT_HEALTH, 0)])], 3);
    assert_eq!(
        pin(&died, &["PLAYER_DEAD"], &["release"]),
        vec!["PLAYER_DEAD | release=-1"]
    );
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    let seen = rig.take();
    assert_eq!(
        pin(
            &seen,
            &["PLAYER_ENTERING_WORLD", "PLAYER_DEAD", "PLAYER_ALIVE"],
            &["release", "popup"]
        ),
        vec!["PLAYER_ENTERING_WORLD | release=0 popup=nil"]
    );
}

/// A `/reload` zeroes the countdowns the UI load owns (`0x52a9f6`-`0x52aa20`): reclaim, instance
/// boot, instance lock and summon all read 0 after it.
#[test]
fn a_reload_zeroes_the_countdowns() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let armed = rig.packets(
        vec![
            SessionEvent::CorpseReclaimDelay { delay_ms: 30_000 },
            SessionEvent::RaidGroupOnly {
                delay_ms: 60_000,
                reason: 0,
            },
            SessionEvent::InstanceLockWarning {
                warning: benilla_protocol::messages::InstanceLockWarning {
                    ms: 90_000,
                    completed_mask: 0,
                    extending: false,
                },
            },
            SessionEvent::SummonRequest {
                summoner: 0x20,
                zone: 1519,
                delay_ms: 120_000,
            },
        ],
        3,
    );
    assert_eq!(
        pin(&armed, &["CONFIRM_SUMMON"], &["reclaim", "summon"]),
        vec!["CONFIRM_SUMMON | reclaim=30 summon=120"]
    );
    // Read with the `World` lent, as a script call reads the boot deadline (`0x5162e0`).
    let clocks = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<String>(
                "return GetInstanceBootTimeRemaining() .. ',' .. GetInstanceLockTimeRemaining()",
            )
        })
        .expect("a VM")
        .unwrap()
    };
    assert_eq!(clocks(&mut rig), "59,89", "the boot and lock clocks run");
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    let seen = rig.take();
    assert_eq!(
        pin(&seen, &["PLAYER_ENTERING_WORLD"], &["reclaim", "summon"]),
        vec!["PLAYER_ENTERING_WORLD | reclaim=0 summon=0"]
    );
    assert_eq!(clocks(&mut rig), "0,0");
}

/// The summon offer and its withdrawal in one frame and apart: `CONFIRM_SUMMON` fires from the
/// request's handler (`0x6d8680` -> `0x513c21`) with the deadline already latched, which
/// `GetSummonConfirmTimeLeft` reads at call time (`0x5164b0`), and `CANCEL_SUMMON` from the
/// cancel's (`0x6cbcf0`), in wire order.
#[test]
fn summon_offer_and_cancel_fire_from_their_handlers() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let request = || SessionEvent::SummonRequest {
        summoner: 0x20,
        zone: 1519,
        delay_ms: 120_500,
    };
    let events = &["CONFIRM_SUMMON", "CANCEL_SUMMON"];
    let both = rig.packets(vec![request(), SessionEvent::SummonCancel], 3);
    assert_eq!(
        pin(&both, events, &["summon"]),
        vec!["CONFIRM_SUMMON | summon=120", "CANCEL_SUMMON | summon=120"]
    );
    let ask = rig.packets(vec![request()], 3);
    assert_eq!(
        pin(&ask, events, &["summon"]),
        vec!["CONFIRM_SUMMON | summon=120"]
    );
}

/// A named caster's offer while dead asks at once from its handler (`0x6dbd00` -> `0x512511`);
/// alive, the offer only latches.
#[test]
fn a_resurrect_offer_asks_only_while_dead() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let offer = || SessionEvent::ResurrectRequest {
        caster: 0x20,
        name: "Charzpriest".into(),
        sickness: false,
        has_timer: true,
    };
    let alive = rig.packets(vec![offer()], 3);
    assert!(pin(&alive, &["RESURRECT_REQUEST"], &[]).is_empty());
    let dead = rig.packets(vec![self_values(&[(FIELD_UNIT_HEALTH, 0)]), offer()], 3);
    assert_eq!(
        pin(&dead, &["PLAYER_DEAD", "RESURRECT_REQUEST"], &[]),
        vec!["PLAYER_DEAD", "RESURRECT_REQUEST Charzpriest"]
    );
}

/// The flags packet ahead of the control update: 12340 fires `UNIT_FLAGS` from the flags packet's
/// field handler (`0x60c240`), still in control, then the control events from the control
/// update's (`0x520fe0`), and `UnitOnTaxi` reads the flags the earlier packet set.
#[test]
fn flight_start_and_end_with_the_flags_ahead_of_the_control_update() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let events = &["UNIT_FLAGS", "PLAYER_CONTROL_LOST", "PLAYER_CONTROL_GAINED"];
    let verbs = &["taxi", "control"];
    let start = rig.packets(
        vec![flags(crate::player::UNIT_FLAG_TAXI_FLIGHT), control(false)],
        3,
    );
    let end = rig.packets(vec![flags(0), control(true)], 3);
    assert_eq!(
        pin(&start, events, verbs),
        vec![
            "UNIT_FLAGS player | taxi=1 control=1",
            "PLAYER_CONTROL_LOST | taxi=1 control=nil",
        ]
    );
    assert_eq!(
        pin(&end, events, verbs),
        vec![
            "UNIT_FLAGS player | taxi=nil control=nil",
            "PLAYER_CONTROL_GAINED | taxi=nil control=1",
        ]
    );
}

#[test]
fn quest_accept_and_complete() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let events = &[
        "UNIT_QUEST_LOG_CHANGED",
        "QUEST_LOG_UPDATE",
        "QUEST_ACCEPTED",
        "QUEST_WATCH_UPDATE",
    ];
    let verbs = &["quests"];
    let accept = rig.packets(
        vec![
            quest_template(0),
            self_values(&[(FIELD_PLAYER_QUEST_LOG_1_1, QUEST)]),
        ],
        3,
    );
    let complete = rig.packets(
        vec![
            self_values(&[(FIELD_PLAYER_QUEST_LOG_1_1, 0)]),
            SessionEvent::QuestComplete(benilla_protocol::messages::QuestComplete {
                quest_id: QUEST,
                xp: 100,
                ..Default::default()
            }),
        ],
        3,
    );
    // The slot watcher rebuilds the rows (`0x6df3bb`) and fires `QUEST_ACCEPTED` for a cached template at once (`0x6df49c`); the rebuild's `QUEST_LOG_UPDATE` waits for the frame's flush (`0x5e6cb9`, `0x614760`).
    assert_eq!(
        pin(&accept, events, verbs),
        vec![
            "UNIT_QUEST_LOG_CHANGED player | quests=0",
            "QUEST_ACCEPTED 2 | quests=2",
            "QUEST_LOG_UPDATE | quests=2",
        ]
    );
    assert_eq!(
        pin(&complete, events, verbs),
        vec![
            "UNIT_QUEST_LOG_CHANGED player | quests=2",
            "QUEST_LOG_UPDATE | quests=0",
        ]
    );
}

/// An accept whose template is not cached waits for its answer (`0x6df429`), its rebuild counting the miss and still signalling (`0x5e6a98`, `0x5e6cb9`); the answer rebuilds the rows first, its ask made first (`0x6df3bb`, `0x5de921`), so `QUEST_ACCEPTED` names the quest's row (`0x6df49c`).
#[test]
fn an_accept_waiting_on_its_template_names_the_rebuilt_row() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let events = &["QUEST_LOG_UPDATE", "QUEST_ACCEPTED"];
    let verbs = &["quests"];
    let slot = rig.packets(vec![self_values(&[(FIELD_PLAYER_QUEST_LOG_1_1, QUEST)])], 2);
    let answer = rig.packets(vec![quest_template(0)], 3);
    assert_eq!(pin(&slot, events, verbs), ["QUEST_LOG_UPDATE | quests=0"]);
    assert_eq!(
        pin(&answer, events, verbs),
        vec!["QUEST_ACCEPTED 2 | quests=2", "QUEST_LOG_UPDATE | quests=2"]
    );
}

#[test]
fn pet_summon_and_dismiss() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let events = &["UNIT_PET", "PET_BAR_UPDATE"];
    let verbs = &["pet", "petui"];
    let pet = SessionEvent::ObjectCreate {
        guid: PET,
        kind: EntityKind::Unit,
        display_id: None,
        position: [-8949.0, -132.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        fields: ObjectFields::from_pairs(&[
            (FIELD_UNIT_HEALTH, 500),
            (FIELD_UNIT_MAXHEALTH, 500),
            (FIELD_UNIT_LEVEL, 80),
        ])
        .into_created(ObjectType::Unit),
    };
    let summon = rig.packets(
        vec![
            pet,
            self_values(&[
                (FIELD_UNIT_SUMMON, PET as u32),
                (FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            ]),
            SessionEvent::PetSpells(Box::new(benilla_protocol::messages::PetSpells {
                pet_guid: PET,
                ..Default::default()
            })),
        ],
        3,
    );
    let dismiss = rig.packets(
        vec![
            self_values(&[(FIELD_UNIT_SUMMON, 0), (FIELD_UNIT_SUMMON + 1, 0)]),
            SessionEvent::PetSpells(Box::default()),
            SessionEvent::ObjectDestroyed(PET),
        ],
        3,
    );
    // Our summon field's watch fires `UNIT_PET` (`0x614190` slot 2), the token already our summon (`0x60acd0`); the packet's setter fires its own on the new guid (`0x5d6aca`), then the temporary bar's `PET_BAR_UPDATE` (`0x5d6ad2` -> `0x5d4c1b`).
    assert_eq!(
        pin(&summon, events, verbs),
        vec![
            "UNIT_PET player | pet=1 petui=nil",
            "UNIT_PET player | pet=1 petui=nil",
            "PET_BAR_UPDATE | pet=1 petui=nil",
        ]
    );
    assert_eq!(
        pin(&dismiss, events, verbs),
        vec![
            "UNIT_PET player | pet=nil petui=nil",
            "UNIT_PET player | pet=nil petui=nil",
            "PET_BAR_UPDATE | pet=nil petui=nil",
        ]
    );
}

#[test]
fn mount_and_dismount() {
    // `IsMounted` finds our object by the player mask (`0x4d4db0`), so the create carries the type.
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let verbs = &["mounted"];
    let all = |seen: &[Seen]| seen.iter().map(|s| s.line(verbs)).collect::<Vec<_>>();
    let mount = rig.packets(vec![self_values(&[(FIELD_UNIT_MOUNTDISPLAYID, 2404)])], 3);
    // `IsMounted` reads our object at the call (`0x6125c2`), so the read between frames lends the World.
    let on = rig.live_now().line(verbs);
    let dismount = rig.packets(vec![self_values(&[(FIELD_UNIT_MOUNTDISPLAYID, 0)])], 3);
    let off = rig.live_now().line(verbs);
    // No event fires for either edge; only a later read sees it.
    assert_eq!(
        (all(&mount), on.as_str()),
        (Vec::<String>::new(), "NOW | mounted=1")
    );
    assert_eq!(
        (all(&dismount), off.as_str()),
        (Vec::<String>::new(), "NOW | mounted=nil")
    );
}

/// Seed the terrain tile under the player's feet with `area`, the zone update's live source.
pub(super) fn place_in_area(rig: &mut Rig, area: u32) {
    let world = rig.app.world_mut();
    let wow = benilla_assets::coords::bevy_to_wow(world.resource::<crate::player::Player>().pos);
    let mut streamer = world
        .remove_resource::<benilla_world::terrain_stream::TerrainStreamer>()
        .expect("streamer");
    let mut tiles = world
        .remove_resource::<bevy::prelude::Assets<benilla_assets::AdtTile>>()
        .expect("tiles");
    benilla_world::terrain_stream::seed_test_area(&mut streamer, &mut tiles, wow, area);
    world.insert_resource(streamer);
    world.insert_resource(tiles);
    world.insert_resource(benilla_world::terrain_stream::CurrentArea(Some(area)));
    {
        let mut player = world.resource_mut::<crate::player::Player>();
        player.settling = false;
        player.world_stale = false;
    }
    let wow = benilla_assets::coords::bevy_to_wow(world.resource::<crate::player::Player>().pos);
    world.insert_resource(benilla_world::terrain_stream::ViewFocus::body(wow, true));
}

/// The area lookup is the client's own (the terrain under the player).
#[test]
fn zone_change() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let events = &[
        "ZONE_CHANGED_NEW_AREA",
        "ZONE_CHANGED",
        "ZONE_CHANGED_INDOORS",
    ];
    let verbs = &["zone"];
    rig.take();
    let area = |rig: &mut Rig, id: u32| {
        place_in_area(rig, id);
        rig.app
            .world_mut()
            .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
            .0 = 9;
        rig.run(1);
        rig.take()
    };
    let elwynn = area(&mut rig, 12);
    let stormwind = area(&mut rig, 1519);
    assert_eq!(
        pin(&elwynn, events, verbs),
        vec!["ZONE_CHANGED_NEW_AREA | zone=Elwynn Forest",]
    );
    assert_eq!(
        pin(&stormwind, events, verbs),
        vec!["ZONE_CHANGED_NEW_AREA | zone=Stormwind City",]
    );
}

/// The zone update (`0x6d7bb0`) reads the active mover (`0x6d7be2`), else the active player (`0x6d7c01`), and skips with neither held (`0x6d7c0b`): an area under no unit of ours fires nothing until a mover is held.
#[test]
fn no_zone_event_fires_without_our_player() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let events = &[
        "ZONE_CHANGED_NEW_AREA",
        "ZONE_CHANGED",
        "ZONE_CHANGED_INDOORS",
    ];
    let verbs = &["zone"];
    rig.packets(vec![SessionEvent::ObjectDestroyed(ME)], 2);
    place_in_area(&mut rig, 12);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    let alone = rig.take();
    // A unit of the server's that we steer (the Eye of Acherus' case) is the active mover.
    let eye = SessionEvent::ObjectCreate {
        guid: PET,
        kind: EntityKind::Unit,
        display_id: None,
        position: [-8949.0, -132.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        fields: ObjectFields::from_pairs(&[(FIELD_UNIT_HEALTH, 500), (FIELD_UNIT_MAXHEALTH, 500)])
            .into_created(ObjectType::Unit),
    };
    rig.packets(vec![eye], 1);
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .foreign_mover = Some(PET);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::area::ZoneUpdateCounter>()
        .0 = 9;
    rig.run(1);
    let moved = rig.take();
    assert_eq!(pin(&alone, events, verbs), Vec::<String>::new());
    assert_eq!(
        pin(&moved, events, verbs),
        vec!["ZONE_CHANGED_NEW_AREA | zone=Elwynn Forest"]
    );
}

/// `UnitAffectingCombat` reads the live flags word (`0x60f8ac`), so the create names its type. Our
/// flags step runs the regen edge (`0x728fc5` -> `0x524600`) ahead of the field's `UNIT_FLAGS`.
#[test]
fn combat_enter_and_leave() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let events = &[
        "PLAYER_REGEN_DISABLED",
        "PLAYER_REGEN_ENABLED",
        "UNIT_FLAGS",
    ];
    let verbs = &["combat", "lockdown"];
    let enter = rig.packets(vec![flags(crate::player::UNIT_FLAG_IN_COMBAT)], 3);
    let leave = rig.packets(vec![flags(0)], 3);
    assert_eq!(
        pin(&enter, events, verbs),
        vec![
            "PLAYER_REGEN_DISABLED | combat=1 lockdown=nil",
            "UNIT_FLAGS player | combat=1 lockdown=1",
        ]
    );
    assert_eq!(
        pin(&leave, events, verbs),
        vec![
            "PLAYER_REGEN_ENABLED | combat=nil lockdown=nil",
            "UNIT_FLAGS player | combat=nil lockdown=nil",
        ]
    );
}

/// A death in combat: the server clears the in-combat flag in the update that zeroes health, and
/// 12340 runs the mirror handlers in field order (`0x4d5550`), so health's `PLAYER_DEAD`
/// (`0x73f330`) fires before the flags word's `UNIT_FLAGS` (`0x60c240`).
#[test]
fn a_death_in_combat_fires_player_dead_before_unit_flags() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![flags(crate::player::UNIT_FLAG_IN_COMBAT)], 3);
    let seen = rig.packets(
        vec![self_values(&[
            (FIELD_UNIT_HEALTH, 0),
            (FIELD_UNIT_FLAGS, 0),
        ])],
        3,
    );
    assert_eq!(
        pin(&seen, &["PLAYER_DEAD", "UNIT_FLAGS"], &[]),
        vec!["PLAYER_DEAD", "UNIT_FLAGS player"]
    );
}

// ── The known order bugs: the 12340 result, ignored until the migration (#1245) un-ignores ─────

/// Logged in dead inside an arena, the battlefield status on the wire ahead of our create: 12340
/// handles the status first, so `IsActiveBattlefieldArena` (`0x549ad0`, the state word at
/// `0xbea570`) already answers true when our create's init fires `PLAYER_DEAD` after
/// `PLAYER_ENTERING_WORLD` (`0x6e818b`). The UI load zeroed the release timer (`0x52a9f6`) and no
/// death edge armed it, so `GetReleaseTimeRemaining` reads 0 and `UIParent`'s handler shows no
/// `DEATH` popup; the entry sends the automatic release instead (`0x528010` -> `0x6d2950` with 1).
#[test]
fn logging_in_dead_in_an_arena_fires_player_dead_with_the_arena_up() {
    use benilla_protocol::messages::{BattlefieldActive, BattlefieldStatus};
    // A 2v2 queue word (team size 2, type 6: all arenas), active on Nagrand Arena, map 559.
    let status = SessionEvent::BattlefieldStatus(BattlefieldStatus {
        slot: 0,
        queue: (6 << 16) | 2,
        status: 3,
        active: Some(BattlefieldActive {
            map_id: 559,
            joined_queue: 0,
            shutdown_ms: 0,
            run_ms: 30_000,
            arena_faction: 0,
        }),
        ..Default::default()
    });
    let Some(mut rig) = Rig::login_after(vec![status], &[(FIELD_UNIT_HEALTH, 0)]) else {
        return;
    };
    let seen = rig.take();
    assert_eq!(
        pin(
            &seen,
            &["PLAYER_ENTERING_WORLD", "PLAYER_DEAD", "PLAYER_ALIVE"],
            &["arena", "release", "popup"]
        ),
        vec![
            "PLAYER_ENTERING_WORLD | arena=1 release=0 popup=nil",
            "PLAYER_DEAD | arena=1 release=0 popup=nil",
        ]
    );
    assert_eq!(rig.now().verbs["popup"], "nil");
}

/// The world entry's tutorials at their step in the real entry (`0x528010`): after
/// `PLAYER_ENTERING_WORLD` (`0x5281a6`) and the corpse update (`0x528362` -> `0x524a30`), whose held
/// range latch fires `CORPSE_OUT_OF_RANGE`, Welcome, Movement, Cameras and Questgivers trigger
/// (`0x52837d`-`0x528393`); dead, the automatic release request goes out behind them
/// (`0x52841f`), so the flags the triggers cause (`0x530889`, or the stock frame's) reach the wire
/// first; our create's
/// `PLAYER_DEAD` comes last (`0x6e818b`).
#[test]
fn the_world_entry_triggers_its_tutorials_between_the_corpse_step_and_the_release() {
    use benilla_protocol::field::FIELD_PLAYER_FLAGS;
    use benilla_session::net::ClientCommand;
    let Some((mut rig, rx)) = Rig::login_tapped(
        vec![SessionEvent::TutorialFlags(vec![0; 32])],
        &[OBJECT_TYPE_PLAYER, (FIELD_UNIT_HEALTH, 0)],
    ) else {
        return;
    };
    let events = &[
        "PLAYER_ENTERING_WORLD",
        "CORPSE_IN_RANGE",
        "CORPSE_OUT_OF_RANGE",
        "TUTORIAL_TRIGGER",
        "PLAYER_DEAD",
    ];
    let wire = |rx: &crossbeam_channel::Receiver<ClientCommand>| {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::TutorialFlag { id } => Some(format!("flag {id}")),
                ClientCommand::RepopRequest { automatic } => Some(format!("release {automatic}")),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let reload = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
            .unwrap()
            .unwrap();
        rig.run(4);
        rig.take()
    };
    assert_eq!(
        pin(&rig.take(), events, &[]),
        vec![
            "PLAYER_ENTERING_WORLD",
            "TUTORIAL_TRIGGER 42",
            "TUTORIAL_TRIGGER 2",
            "TUTORIAL_TRIGGER 3",
            "TUTORIAL_TRIGGER 1",
            "PLAYER_DEAD",
        ],
        "the login, dead, the latch clear"
    );
    // The stock frame shows Welcome from its `TUTORIAL_TRIGGER` and flags it there, ahead of the release.
    assert_eq!(wire(&rx), ["flag 41", "release true"]);

    // Tutorials off: the same entry flags each one instead, ahead of the release request. The
    // write reaches the engine table inside the call, with the `World` lent (`0x7668c0`).
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("SetCVar('showTutorials', '0')")
    })
    .unwrap()
    .unwrap();
    rig.packets(vec![SessionEvent::TutorialFlags(vec![0; 32])], 2);
    wire(&rx);
    let seen = reload(&mut rig);
    assert_eq!(
        pin(&seen, events, &[]),
        vec!["PLAYER_ENTERING_WORLD"],
        "a reload, dead, tutorials off"
    );
    assert_eq!(
        wire(&rx),
        ["flag 41", "flag 1", "flag 2", "flag 0", "release true"]
    );

    // A ghost beside its corpse holds the range latch into the next entry.
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("SetCVar('showTutorials', '1')")
    })
    .unwrap()
    .unwrap();
    rig.packets(
        vec![self_values(&[
            (FIELD_UNIT_HEALTH, 1),
            (FIELD_PLAYER_FLAGS, GHOST),
        ])],
        2,
    );
    let latched = rig.packets(
        vec![SessionEvent::CorpseQuery {
            found: true,
            display_map: 0,
            position: [-8949.95, -132.493, 83.5312],
            corpse_map: 0,
            transport: 0,
        }],
        3,
    );
    assert_eq!(pin(&latched, events, &[]), vec!["CORPSE_IN_RANGE"]);
    rig.packets(vec![SessionEvent::TutorialFlags(vec![0; 32])], 2);
    wire(&rx);
    let seen = reload(&mut rig);
    assert_eq!(
        pin(&seen, events, &[]),
        vec![
            "PLAYER_ENTERING_WORLD",
            "CORPSE_OUT_OF_RANGE",
            "TUTORIAL_TRIGGER 42",
            "TUTORIAL_TRIGGER 2",
            "TUTORIAL_TRIGGER 3",
            "TUTORIAL_TRIGGER 1",
        ],
        "a reload, a ghost, the latch held"
    );
    assert_eq!(
        wire(&rx),
        ["flag 41"],
        "a ghost at health 1 asks no release"
    );
}

/// The control update ahead of the flags in one frame: 12340 fires `PLAYER_CONTROL_LOST` inside
/// the control update's handler (`0x520fe0`), before the flags packet is handled, so `UnitOnTaxi`
/// (`0x60f350`, bit 20 of the live flags word at `0x60f390`-`0x60f39f`) still answers false there,
/// and `PLAYER_CONTROL_GAINED` at the end still finds the ride.
#[test]
fn flight_start_with_the_control_update_ahead_of_the_flags() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let events = &["PLAYER_CONTROL_LOST", "PLAYER_CONTROL_GAINED"];
    let start = rig.packets(
        vec![control(false), flags(crate::player::UNIT_FLAG_TAXI_FLIGHT)],
        3,
    );
    let end = rig.packets(vec![control(true), flags(0)], 3);
    assert_eq!(
        pin(&start, events, &["taxi", "control"]),
        vec!["PLAYER_CONTROL_LOST | taxi=nil control=nil".to_string()]
    );
    assert_eq!(
        pin(&end, events, &["taxi", "control"]),
        vec!["PLAYER_CONTROL_GAINED | taxi=1 control=1".to_string()]
    );
}

/// Accepting a quest whose source item is already carried: 12340's `GetQuestLogSpecialItemInfo` (`0x5e52d0`) reads the quest and the bags at call time, so the tracker's `QUEST_LOG_UPDATE` redraw already finds the special item.
#[test]
fn quest_accept_shows_the_special_item_with_the_log_update() {
    let Some((_, accept)) = accept_with_the_source_item(false) else {
        return;
    };
    let first = accept
        .iter()
        .find(|s| s.event == "QUEST_LOG_UPDATE")
        .expect("QUEST_LOG_UPDATE");
    assert_eq!(first.verbs["special"], "true");
}

/// The accept's `QUEST_ACCEPTED` (`0x6df49c`) and the flushed `QUEST_LOG_UPDATE` after it (`0x614760`) both read the special item: the verb reads the quest and the bags when called (`0x5e0da0`), as do the calls after the frames.
#[test]
fn quest_accept_with_a_carried_source_item() {
    let Some((mut rig, accept)) = accept_with_the_source_item(false) else {
        return;
    };
    assert_eq!(
        pin(
            &accept,
            &["QUEST_LOG_UPDATE", "QUEST_ACCEPTED"],
            &["special"]
        ),
        vec![
            "QUEST_ACCEPTED 2 | special=true",
            "QUEST_LOG_UPDATE | special=true",
        ]
    );
    assert_eq!(rig.live_now().verbs["special"], "true");
}

/// The source item's create, its bag slot and the quest slot in one frame, as a server's accept sends them: `QUEST_ACCEPTED` and the flushed `QUEST_LOG_UPDATE` already read the item's link and art, which `0x5e52d0` builds from the instance at the call (`0x5e533d`, `0x5e536a`), no bag pass between.
#[test]
fn quest_accept_reads_a_source_item_created_in_the_same_frame() {
    let Some((mut rig, accept)) = accept_with_the_source_item(true) else {
        return;
    };
    assert_eq!(
        pin(
            &accept,
            &["QUEST_LOG_UPDATE", "QUEST_ACCEPTED"],
            &["special"]
        ),
        vec![
            "QUEST_ACCEPTED 2 | special=true",
            "QUEST_LOG_UPDATE | special=true",
        ]
    );
    assert_eq!(rig.live_now().verbs["special"], "true");
}

/// A required item's create and destroy run the stack watch's walk (`0x5e1250`): the create's post-init with its record, at once with the record cached (`0x70af37` -> `0x70adfc`) or at the record's answer (`0x70ae90`), and the disable on a destroy (`0x70b0eb`); each on an item we own (`0x70ad20`-`0x70ad2f`, `0x70b0b5`-`0x70b0be`) queues `QUEST_LOG_UPDATE` and re-asks every giver's status (`0x5e12e5`). Another owner's item does neither.
#[test]
fn a_required_items_create_and_destroy_signal_the_log_and_reask_the_givers() {
    use benilla_protocol::field::{FIELD_ITEM_OWNER, FIELD_OBJECT_ENTRY};
    const ITEM: u32 = 5100;
    const LATE: u32 = 5101;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let mut t = benilla_protocol::messages::QuestTemplate {
        quest_id: QUEST,
        level: 80,
        zone_or_sort: 12,
        title: "Charz".into(),
        ..Default::default()
    };
    t.required_items[0] = (ITEM, 5);
    t.required_items[1] = (LATE, 1);
    rig.packets(
        vec![
            SessionEvent::QuestTemplate(Box::new(t)),
            self_values(&[(FIELD_PLAYER_QUEST_LOG_1_1, QUEST)]),
            SessionEvent::ItemTemplate {
                entry: ITEM,
                info: Some(Box::new(crate::items::test_template("Charz Pelt"))),
            },
        ],
        3,
    );
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let reasks = |rx: &crossbeam_channel::Receiver<benilla_session::net::ClientCommand>| {
        rx.try_iter()
            .filter(|c| {
                matches!(
                    c,
                    benilla_session::net::ClientCommand::QuestgiverStatusMultipleQuery
                )
            })
            .count()
    };
    let item = |guid: u64, entry: u32, owner: u64| SessionEvent::ItemCreate {
        guid,
        container: false,
        fields: ObjectFields::from_pairs(&[
            (FIELD_OBJECT_ENTRY, entry),
            (FIELD_ITEM_OWNER, owner as u32),
            (FIELD_ITEM_OWNER + 1, (owner >> 32) as u32),
        ])
        .into_created(ObjectType::Item),
    };
    let updates = |seen: &[Seen]| fired(seen, &["QUEST_LOG_UPDATE"]).len();

    let seen = rig.packets(vec![item(0x4000_0000_0000_0200, ITEM, ME)], 2);
    assert_eq!(
        updates(&seen),
        1,
        "a cached record: the post-init at the create"
    );
    assert_eq!(reasks(&rx), 1);

    let seen = rig.packets(vec![item(0x4000_0000_0000_0201, ITEM, 0x99)], 2);
    assert_eq!(updates(&seen), 0, "another owner's item");
    assert_eq!(reasks(&rx), 0);

    let seen = rig.packets(vec![item(0x4000_0000_0000_0202, LATE, ME)], 2);
    assert_eq!(updates(&seen), 0, "the record is asked for, not cached");
    assert_eq!(reasks(&rx), 0);
    let seen = rig.packets(
        vec![SessionEvent::ItemTemplate {
            entry: LATE,
            info: Some(Box::new(crate::items::test_template("Charz Tooth"))),
        }],
        2,
    );
    assert_eq!(updates(&seen), 1, "the record's answer runs the post-init");
    assert_eq!(reasks(&rx), 1);

    let seen = rig.packets(
        vec![SessionEvent::ObjectDestroyed(0x4000_0000_0000_0200)],
        2,
    );
    assert_eq!(updates(&seen), 1, "the destroy's disable");
    assert_eq!(reasks(&rx), 1);
    let seen = rig.packets(
        vec![SessionEvent::ObjectDestroyed(0x4000_0000_0000_0201)],
        2,
    );
    assert_eq!(updates(&seen), 0, "another owner's item");
    assert_eq!(reasks(&rx), 0);
}

/// Every write to one of our quest slots runs the slot watch (`0x6df370`): it re-asks every giver's status first (`0x6df3b4`), then after the rebuild and the accept an auto-complete quest (`0x6df4d6`) on a log row whose slot now passes the completion test (`0x6df4e2`) is completed toward the player itself (`0x6df505`). A kill counter short of its count, or a finished quest without the flag, sends no completion.
#[test]
fn the_slot_watch_reasks_then_auto_completes_a_finished_quest() {
    use benilla_protocol::messages::{quest_flags, QuestTemplate, QUEST_LOG_SLOT_FIELDS};
    use benilla_session::net::ClientCommand;
    const PLAIN: u32 = QUEST + 1;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let template = |quest_id: u32, flags: u32| {
        let mut t = QuestTemplate {
            quest_id,
            level: 80,
            zone_or_sort: 12,
            title: "Charz".into(),
            flags,
            ..Default::default()
        };
        t.objectives[0].creature_or_go = 299;
        t.objectives[0].required_count = 2;
        SessionEvent::QuestTemplate(Box::new(t))
    };
    rig.packets(
        vec![
            template(QUEST, quest_flags::AUTO_COMPLETE),
            template(PLAIN, 0),
        ],
        2,
    );
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let sends = |rx: &crossbeam_channel::Receiver<ClientCommand>| {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::QuestgiverStatusMultipleQuery => Some("reask".to_string()),
                ClientCommand::QuestgiverComplete { npc, quest } => {
                    Some(format!("complete {npc:#x} {quest}"))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let counter = FIELD_PLAYER_QUEST_LOG_1_1 + 2;
    let plain = FIELD_PLAYER_QUEST_LOG_1_1 + QUEST_LOG_SLOT_FIELDS;

    rig.packets(vec![self_values(&[(FIELD_PLAYER_QUEST_LOG_1_1, QUEST)])], 2);
    assert_eq!(sends(&rx), ["reask"], "the accept, no kill yet");
    rig.packets(vec![self_values(&[(counter, 1)])], 2);
    assert_eq!(sends(&rx), ["reask"], "one kill of two");
    rig.packets(vec![self_values(&[(counter, 2)])], 2);
    assert_eq!(
        sends(&rx),
        ["reask".to_string(), format!("complete {ME:#x} {QUEST}")],
        "the second kill finishes it: the re-ask, then the completion toward ourselves"
    );
    rig.packets(vec![self_values(&[(plain, PLAIN), (plain + 2, 2)])], 2);
    assert_eq!(sends(&rx), ["reask"], "a finished quest without the flag");
}

/// The givers' status is asked again by the watches of our money (`0x6da0b7`), a daily slot each (`0x6d9f67`), a profession's or secondary skill's value (`0x6da5ee`), our reaction (`0x71f94b`), our life (`0x73d5ab`) and the ghost bit, which updates our reaction too (`0x6df76e`), and by the forced reactions (`0x5d15d0`); a level, the resting flag, a weapon skill and the quest packets ask nothing.
#[test]
fn each_watch_that_moves_the_offers_asks_the_givers_and_no_other() {
    use benilla_protocol::field::{
        FIELD_PLAYER_DAILY_QUESTS_1 as DAILY, FIELD_PLAYER_FIELD_COINAGE,
        FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0, FIELD_UNIT_FACTIONTEMPLATE,
    };
    let rank = |value: u32| value | 450 << 16;
    // A human warrior with Swords (43), Mining (186) and First Aid (129).
    let Some(mut rig) = Rig::login(&[
        OBJECT_TYPE_PLAYER,
        (FIELD_UNIT_BYTES_0, 1 | 1 << 8 | 1 << 24),
        (FIELD_UNIT_FACTIONTEMPLATE, 1),
        (SKILL, 43),
        (SKILL + 1, rank(100)),
        (SKILL + 3, 186),
        (SKILL + 4, rank(100)),
        (SKILL + 6, 129),
        (SKILL + 7, rank(100)),
    ]) else {
        return;
    };
    rig.run(2);
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let asks = |rig: &mut Rig, ev: SessionEvent| {
        rig.packets(vec![ev], 2);
        rx.try_iter()
            .filter(|c| {
                matches!(
                    c,
                    benilla_session::net::ClientCommand::QuestgiverStatusMultipleQuery
                )
            })
            .count()
    };
    for (what, field, value, want) in [
        ("money", FIELD_PLAYER_FIELD_COINAGE, 900, 1),
        ("a daily done", DAILY, 11377, 1),
        ("a weapon skill", SKILL + 1, rank(101), 0),
        ("a profession", SKILL + 4, rank(101), 1),
        ("a secondary skill", SKILL + 7, rank(101), 1),
        ("a level", FIELD_UNIT_LEVEL, 79, 0),
        ("the resting flag", FIELD_PLAYER_FLAGS, 0x20, 0),
        ("our faction", FIELD_UNIT_FACTIONTEMPLATE, 2, 1),
        ("death", FIELD_UNIT_HEALTH, 0, 0),
        ("the ghost bit", FIELD_PLAYER_FLAGS, 0x30, 2),
        ("life", FIELD_UNIT_HEALTH, 500, 1),
        ("the ghost bit's clear", FIELD_PLAYER_FLAGS, 0x20, 2),
    ] {
        assert_eq!(
            asks(&mut rig, self_values(&[(field, value)])),
            want,
            "{what}"
        );
    }
    assert_eq!(
        asks(&mut rig, self_values(&[(DAILY, 0), (DAILY + 1, 11380)])),
        2,
        "two daily slots, a watch each"
    );
    assert_eq!(
        asks(
            &mut rig,
            SessionEvent::ForcedReactions { reactions: vec![] }
        ),
        1
    );
    assert_eq!(
        asks(
            &mut rig,
            SessionEvent::QuestObjectivesComplete { quest_id: QUEST }
        ),
        0
    );
}

/// A moved daily slot tells the dailies left of 25 (`0x6da057`), a day with none done once for all its slots (`0xc9ec6c`).
#[test]
fn a_daily_slot_tells_the_dailies_left() {
    use benilla_protocol::field::FIELD_PLAYER_DAILY_QUESTS_1 as DAILY;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let mut lines = |pairs: &[(u16, u32)]| {
        let seen = rig.packets(vec![self_values(pairs)], 2);
        fired(&seen, &["CHAT_MSG_SYSTEM"]).len()
    };
    assert_eq!(lines(&[(DAILY, 11377)]), 1, "one done");
    assert_eq!(lines(&[(DAILY + 1, 11380)]), 1, "two done");
    assert_eq!(
        lines(&[(DAILY, 0), (DAILY + 1, 0)]),
        1,
        "the reset, told once"
    );
}

/// Two POI responses in one frame: each handler writes the store in turn (`0x5e7370`) and queues `QUEST_POI_UPDATE` as a unique signal (`0x5e7628`), which fires once, at the frame's flush (`0x614760`), never per response.
#[test]
fn two_poi_responses_in_one_frame_fire_one_poi_update() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let seen = rig.packets(vec![poi(QUEST), poi(QUEST + 1)], 3);
    assert_eq!(
        pin(&seen, &["QUEST_POI_UPDATE"], &[]),
        vec!["QUEST_POI_UPDATE"]
    );
}

fn poi(quest_id: u32) -> SessionEvent {
    SessionEvent::QuestPoi(vec![benilla_protocol::messages::QuestPoi {
        quest_id,
        blobs: Vec::new(),
    }])
}

fn server_time() -> SessionEvent {
    SessionEvent::ServerUnixTime {
        unix_time: 1_000_000,
        reset_in: 3_600,
    }
}

/// What [`charz_poi_seen`] read of the POI store, one answer per control update.
#[derive(Resource, Clone, Default)]
struct PoiSeen(std::sync::Arc<std::sync::Mutex<Vec<bool>>>);

/// A test handler on the control update reading whether the POI store holds [`QUEST`] at its turn.
fn charz_poi_seen(
    In(ev): In<SessionEvent>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    seen: Res<PoiSeen>,
) {
    if let SessionEvent::ClientControl { .. } = ev {
        let seen = seen.0.clone();
        ui.write(move |s| {
            seen.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(s.quest_poi_held(QUEST))
        });
    }
}

/// The POI response writes its store from the handler (`0x5e7370`), so the next packet's handler in the same frame already finds it; nothing waits for a per-frame pass.
#[test]
fn the_next_packets_handler_finds_the_poi_response_stored() {
    use crate::net::handlers::NetHandlerApp;
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let seen = PoiSeen::default();
    rig.app.insert_resource(seen.clone());
    rig.app.net_handler(
        benilla_protocol::SessionEventKind::ClientControl,
        charz_poi_seen,
    );
    rig.packets(vec![control(true)], 1);
    rig.packets(vec![poi(QUEST), control(true)], 1);
    assert_eq!(*seen.0.lock().unwrap(), vec![false, true]);
}

/// `QUEST_POI_UPDATE` (`0x5e7628`) and the time response's `QUEST_LOG_UPDATE` (`0x5dff89`) are queued by their handlers and flushed in queue order (`0x614760`): wire order, either way round.
#[test]
fn the_poi_and_time_responses_signal_in_wire_order() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let events = &["QUEST_POI_UPDATE", "QUEST_LOG_UPDATE"];
    let poi_first = rig.packets(vec![poi(QUEST), server_time()], 3);
    let time_first = rig.packets(vec![server_time(), poi(QUEST + 1)], 3);
    assert_eq!(
        pin(&poi_first, events, &[]),
        vec!["QUEST_POI_UPDATE", "QUEST_LOG_UPDATE"]
    );
    assert_eq!(
        pin(&time_first, events, &[]),
        vec!["QUEST_LOG_UPDATE", "QUEST_POI_UPDATE"]
    );
}

/// The quest-slot watch rebuilds the log (`0x6df3bb`), queueing `QUEST_LOG_UPDATE` (`0x5e6cb9`) from the update handler, so it keeps wire order with a POI response's `QUEST_POI_UPDATE` (`0x5e7628`) at the flush (`0x614760`).
#[test]
fn the_slot_watch_and_the_poi_response_signal_in_wire_order() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let events = &["QUEST_POI_UPDATE", "QUEST_LOG_UPDATE"];
    rig.packets(vec![quest_template(0)], 3);
    let slot_first = rig.packets(
        vec![
            self_values(&[(FIELD_PLAYER_QUEST_LOG_1_1, QUEST)]),
            poi(QUEST),
        ],
        3,
    );
    let poi_first = rig.packets(
        vec![
            poi(QUEST + 1),
            self_values(&[(FIELD_PLAYER_QUEST_LOG_1_1, 0)]),
        ],
        3,
    );
    assert_eq!(
        pin(&slot_first, events, &["quests"]),
        vec!["QUEST_LOG_UPDATE | quests=2", "QUEST_POI_UPDATE | quests=2"]
    );
    assert_eq!(
        pin(&poi_first, events, &["quests"]),
        vec!["QUEST_POI_UPDATE | quests=0", "QUEST_LOG_UPDATE | quests=0"]
    );
}

/// The time response sets the offset and the reset (`0x5dff40`) and queues `QUEST_LOG_UPDATE` (`0x5dff89`); `GetQuestResetTime` reads them when called (`0x5e6de0`), 0 before any response.
#[test]
fn the_time_response_updates_the_log_with_the_reset_already_read() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    assert_eq!(rig.live_now().verbs["reset"], "0");
    let seen = rig.packets(vec![server_time()], 3);
    assert_eq!(
        pin(&seen, &["QUEST_LOG_UPDATE"], &["reset"]),
        vec!["QUEST_LOG_UPDATE | reset=3600"]
    );
    assert_eq!(rig.live_now().verbs["reset"], "3600");
}

/// A logged-in rig carrying an on-use item in the backpack's first slot, then the accept of the
/// quest whose source item it is; what the accept's frames saw.
fn accept_with_the_source_item(same_frame: bool) -> Option<(Rig, Vec<Seen>)> {
    const ITEM: u32 = 5000;
    const ITEM_GUID: u64 = 0x4000_0000_0000_0100;
    let mut rig = Rig::login(&[OBJECT_TYPE_PLAYER])?;
    let mut info = crate::items::test_template("Charz Relic");
    info.use_spell = Some(benilla_protocol::messages::ItemUseSpell {
        spell_id: 1000,
        cooldown_ms: -1,
        category: 0,
        category_cooldown_ms: -1,
    });
    let item = vec![
        SessionEvent::ItemTemplate {
            entry: ITEM,
            info: Some(Box::new(info)),
        },
        SessionEvent::ItemCreate {
            guid: ITEM_GUID,
            container: false,
            // `OBJECT_FIELD_ENTRY`, word 3.
            fields: ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_OBJECT_ENTRY,
                ITEM,
            )])
            .into_created(ObjectType::Item),
        },
        // The backpack's first slot, after the 23 equipment and bag slots.
        self_values(&[
            (FIELD_PLAYER_INV_SLOT_HEAD + 46, ITEM_GUID as u32),
            (FIELD_PLAYER_INV_SLOT_HEAD + 47, (ITEM_GUID >> 32) as u32),
        ]),
    ];
    let quest = vec![
        quest_template(ITEM),
        self_values(&[(FIELD_PLAYER_QUEST_LOG_1_1, QUEST)]),
    ];
    if same_frame {
        let accept = rig.packets(item.into_iter().chain(quest).collect(), 3);
        return Some((rig, accept));
    }
    rig.packets(item, 3);
    let accept = rig.packets(quest, 3);
    Some((rig, accept))
}

/// The kill quest the progress pins accept: one creature objective, five to kill.
fn kill_quest_template() -> SessionEvent {
    let mut t = benilla_protocol::messages::QuestTemplate {
        quest_id: QUEST,
        level: 80,
        zone_or_sort: 12,
        title: "Charz".into(),
        ..Default::default()
    };
    t.objectives[0] = benilla_protocol::messages::QuestObjective {
        creature_or_go: 299,
        required_count: 5,
        ..Default::default()
    };
    SessionEvent::QuestTemplate(Box::new(t))
}

/// The kill's two packets: the slot's counter word (`PLAYER_QUEST_LOG_1_3`) and the add-kill line.
fn kill(count: u32) -> [SessionEvent; 2] {
    [
        self_values(&[(FIELD_PLAYER_QUEST_LOG_1_1 + 2, count)]),
        SessionEvent::QuestObjectiveKill {
            quest_id: QUEST,
            entry: 299,
            count,
            required: 5,
        },
    ]
}

const PROGRESS_EVENTS: &[&str] = &[
    "UNIT_QUEST_LOG_CHANGED",
    "QUEST_WATCH_UPDATE",
    "QUEST_LOG_UPDATE",
    "UI_INFO_MESSAGE",
];

/// A kill's progress, the counter word and the add-kill line in either wire order: what fires and what the leaderboard reads at each event, pinned ahead of the progress move (#1276).
#[test]
fn quest_progress_in_both_packet_orders() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            // The add-kill handler names the creature from its cached record (`0x6d82bc`).
            SessionEvent::CreatureName {
                entry: 299,
                name: Some("Wolf".into()),
                subname: None,
                cursor_name: None,
                creature_type: Some(1),
                pet_family: 0,
                rank: 0,
                type_flags: 0,
                display_id: 0,
                civilian: false,
                racial_leader: false,
                modifiers: (1.0, 1.0),
                kill_credits: [0; 2],
                quest_items: [0; 6],
                movement_id: 0,
                other_display_ids: [0; 3],
            },
            kill_quest_template(),
            self_values(&[(FIELD_PLAYER_QUEST_LOG_1_1, QUEST)]),
        ],
        3,
    );
    let [values, line] = kill(1);
    let values_first = rig.packets(vec![values, line], 3);
    let [values, line] = kill(2);
    let line_first = rig.packets(vec![line, values], 3);
    assert_eq!(
        (
            pin(&values_first, PROGRESS_EVENTS, &["lb", "lbdone"]),
            pin(&line_first, PROGRESS_EVENTS, &["lb", "lbdone"]),
            fired(&values_first, &["UI_ERROR_MESSAGE", "CHAT_MSG_SYSTEM"]),
        ),
        (
            vec![
                // The counter word fires the log window's watch (`0x60c280`); the add-kill handler's line and watch event (`0x6d82e9`, `0x6d8241`) read the slot at the call (`0x5e1460`).
                "UNIT_QUEST_LOG_CHANGED player | lb=Wolf slain: 1/5 lbdone=nil",
                "UI_INFO_MESSAGE Wolf slain: 1/5 | lb=Wolf slain: 1/5 lbdone=nil",
                "QUEST_WATCH_UPDATE 2 | lb=Wolf slain: 1/5 lbdone=nil",
                "QUEST_LOG_UPDATE | lb=Wolf slain: 1/5 lbdone=nil",
            ]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>(),
            vec![
                "UI_INFO_MESSAGE Wolf slain: 2/5 | lb=Wolf slain: 1/5 lbdone=nil",
                "QUEST_WATCH_UPDATE 2 | lb=Wolf slain: 1/5 lbdone=nil",
                "UNIT_QUEST_LOG_CHANGED player | lb=Wolf slain: 2/5 lbdone=nil",
                "QUEST_LOG_UPDATE | lb=Wolf slain: 2/5 lbdone=nil",
            ]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>(),
            Vec::<String>::new(),
        )
    );
}

const DIALOG_EVENTS: &[&str] = &[
    "QUEST_DETAIL",
    "QUEST_PROGRESS",
    "QUEST_COMPLETE",
    "QUEST_FINISHED",
    "QUEST_ITEM_UPDATE",
    "QUEST_ACCEPT_CONFIRM",
];

/// The quest dialogs as their packets arrive one frame apart and two in one frame, and the escort confirm: what fires and what the dialog verbs read at each event, pinned ahead of the dialog move (#1276).
#[test]
fn quest_dialogs_and_the_escort_confirm() {
    use benilla_protocol::messages::{
        QuestConfirmAccept, QuestDetails, QuestOfferReward, QuestRequestItems,
    };
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    const NPC: u64 = 0xF130_0000_0100_0001;
    let detail = || {
        SessionEvent::QuestDetail(QuestDetails {
            npc: NPC,
            quest_id: QUEST,
            title: "Charz".into(),
            details: "Go.".into(),
            objectives: "Kill.".into(),
            ..Default::default()
        })
    };
    let progress = || {
        SessionEvent::QuestProgress(QuestRequestItems {
            npc: NPC,
            quest_id: QUEST,
            title: "Charz".into(),
            request_text: "Well?".into(),
            is_complete: true,
            ..Default::default()
        })
    };
    let offer = || {
        SessionEvent::QuestOffer(QuestOfferReward {
            npc: NPC,
            quest_id: QUEST,
            title: "Charz".into(),
            offer_text: "Thanks.".into(),
            ..Default::default()
        })
    };
    let verbs = &["qtitle", "qdone"];
    // The giver held, as the setter needs (`0x58c5bb`).
    rig.packets(vec![npc_create(NPC, 0x2)], 1);
    let mut seen = Vec::new();
    for ev in [detail(), progress(), offer()] {
        seen.push(pin(&rig.packets(vec![ev], 2), DIALOG_EVENTS, verbs));
    }
    seen.push(pin(
        &rig.packets(
            vec![SessionEvent::QuestComplete(
                benilla_protocol::messages::QuestComplete {
                    quest_id: QUEST,
                    xp: 100,
                    ..Default::default()
                },
            )],
            2,
        ),
        DIALOG_EVENTS,
        verbs,
    ));
    seen.push(pin(
        &rig.packets(vec![detail(), progress()], 2),
        DIALOG_EVENTS,
        verbs,
    ));
    seen.push(pin(
        &rig.packets(
            vec![
                name_answer(0x99, "Escort"),
                SessionEvent::QuestConfirmAccept(QuestConfirmAccept {
                    quest_id: QUEST,
                    title: "Charz".into(),
                    sender: 0x99,
                }),
            ],
            2,
        ),
        DIALOG_EVENTS,
        &[],
    ));
    // The giver is held, so each panel takes the interact target and closes the window open on it first (`0x58c6cc` -> `0x518d50`).
    let lines = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        seen,
        vec![
            lines(&["QUEST_DETAIL | qtitle=Charz qdone=nil"]),
            lines(&[
                "QUEST_FINISHED | qtitle=Charz qdone=nil",
                "QUEST_PROGRESS | qtitle=Charz qdone=1",
            ]),
            lines(&[
                "QUEST_FINISHED | qtitle=Charz qdone=1",
                "QUEST_COMPLETE | qtitle=Charz qdone=nil",
            ]),
            // The template is not cached: the turn-in waits for its answer (`0x6d1192`).
            lines(&[]),
            // Each handler fires its panel's event in its turn (`0x58dfb5`, then `0x58bb4c`).
            lines(&[
                "QUEST_FINISHED | qtitle=Charz qdone=nil",
                "QUEST_DETAIL | qtitle=Charz qdone=nil",
                "QUEST_FINISHED | qtitle=Charz qdone=nil",
                "QUEST_PROGRESS | qtitle=Charz qdone=1",
            ]),
            lines(&["QUEST_ACCEPT_CONFIRM Escort Charz"]),
        ]
    );
}

/// A dialog and a quest-slot update in one frame, in either wire order: the dialog's event fires before the frame's `QUEST_LOG_UPDATE`, which waits for the idle tail after every handler (`0x52b247` -> `0x614760`).
#[test]
fn a_dialog_and_a_slot_update_in_one_frame_fire_the_log_update_last() {
    use benilla_protocol::messages::QuestDetails;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let detail = || {
        SessionEvent::QuestDetail(QuestDetails {
            npc: 0xF130_0000_0100_0001,
            quest_id: QUEST,
            title: "Charz".into(),
            ..Default::default()
        })
    };
    let events = &["QUEST_DETAIL", "QUEST_LOG_UPDATE"];
    // The giver held, as the setter needs (`0x58c5bb`).
    rig.packets(
        vec![quest_template(0), npc_create(0xF130_0000_0100_0001, 0x2)],
        3,
    );
    let dialog_first = rig.packets(
        vec![
            detail(),
            self_values(&[(FIELD_PLAYER_QUEST_LOG_1_1, QUEST)]),
        ],
        1,
    );
    let slot_first = rig.packets(
        vec![self_values(&[(FIELD_PLAYER_QUEST_LOG_1_1, 0)]), detail()],
        1,
    );
    assert_eq!(
        fired(&dialog_first, events),
        ["QUEST_DETAIL", "QUEST_LOG_UPDATE"]
    );
    assert_eq!(
        fired(&slot_first, events),
        ["QUEST_DETAIL", "QUEST_LOG_UPDATE"]
    );
}

/// The events the progress, completed-quest and escort handlers fire, beside the control handler's, in one frame.
const TURN_EVENTS: &[&str] = &[
    "UI_INFO_MESSAGE",
    "QUEST_WATCH_UPDATE",
    "QUEST_QUERY_COMPLETE",
    "QUEST_ACCEPT_CONFIRM",
    "PLAYER_CONTROL_LOST",
    "PLAYER_CONTROL_GAINED",
];

/// The add-kill line and `QUEST_WATCH_UPDATE` (`0x6d82e9`, `0x6d8241`), `QUEST_QUERY_COMPLETE` (`0x5b5270`) and `QUEST_ACCEPT_CONFIRM` (`0x58bc50`) fire in their packet's turn: ahead of a later packet's handler event in the same frame, behind an earlier one's.
#[test]
fn progress_completed_and_confirm_fire_in_their_packets_turn() {
    use benilla_protocol::messages::QuestConfirmAccept;
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    rig.packets(
        vec![
            name_answer(0x99, "Escort"),
            SessionEvent::CreatureName {
                entry: 299,
                name: Some("Wolf".into()),
                subname: None,
                cursor_name: None,
                creature_type: Some(1),
                pet_family: 0,
                rank: 0,
                type_flags: 0,
                display_id: 0,
                civilian: false,
                racial_leader: false,
                modifiers: (1.0, 1.0),
                kill_credits: [0; 2],
                quest_items: [0; 6],
                movement_id: 0,
                other_display_ids: [0; 3],
            },
            kill_quest_template(),
            self_values(&[(FIELD_PLAYER_QUEST_LOG_1_1, QUEST)]),
        ],
        3,
    );
    let [counter, line] = kill(1);
    rig.packets(vec![counter], 2);
    let line_first = rig.packets(vec![line, control(false)], 1);
    let [counter, line] = kill(2);
    rig.packets(vec![counter], 2);
    let control_first = rig.packets(vec![control(true), line], 1);
    let completed = || SessionEvent::QuestsCompleted(vec![QUEST]);
    let confirm = |sender| {
        SessionEvent::QuestConfirmAccept(QuestConfirmAccept {
            quest_id: QUEST,
            title: "Charz".into(),
            sender,
        })
    };
    let answers_first = rig.packets(vec![completed(), confirm(0x99), control(false)], 1);
    let control_ahead = rig.packets(vec![control(true), completed(), confirm(0x99)], 1);
    assert_eq!(
        (
            fired(&line_first, TURN_EVENTS),
            fired(&control_first, TURN_EVENTS),
            fired(&answers_first, TURN_EVENTS),
            fired(&control_ahead, TURN_EVENTS),
        ),
        (
            vec![
                "UI_INFO_MESSAGE".to_string(),
                "QUEST_WATCH_UPDATE".into(),
                "PLAYER_CONTROL_LOST".into(),
            ],
            vec![
                "PLAYER_CONTROL_GAINED".to_string(),
                "UI_INFO_MESSAGE".into(),
                "QUEST_WATCH_UPDATE".into(),
            ],
            vec![
                "QUEST_QUERY_COMPLETE".to_string(),
                "QUEST_ACCEPT_CONFIRM".into(),
                "PLAYER_CONTROL_LOST".into(),
            ],
            vec![
                "PLAYER_CONTROL_GAINED".to_string(),
                "QUEST_QUERY_COMPLETE".into(),
                "QUEST_ACCEPT_CONFIRM".into(),
            ],
        )
    );
}

/// The escort confirm and the push verdict read the member's name with no callback (`0x58bc85`, `0x6e3a61`): a name not cached drops them, and its answer later in the frame raises nothing; a cached name shows the verdict's line.
#[test]
fn an_unnamed_member_drops_the_confirm_and_the_verdict() {
    use benilla_protocol::messages::{QuestConfirmAccept, QuestShareMsg};
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let confirm = SessionEvent::QuestConfirmAccept(QuestConfirmAccept {
        quest_id: QUEST,
        title: "Charz".into(),
        sender: 0x77,
    });
    let verdict = |member| SessionEvent::QuestPushResult {
        member,
        msg: QuestShareMsg::SHARING_QUEST,
    };
    let unnamed = rig.packets(vec![confirm, verdict(0x77), name_answer(0x77, "Late")], 3);
    let named = rig.packets(vec![verdict(0x77)], 3);
    let events = &["QUEST_ACCEPT_CONFIRM", "CHAT_MSG_SYSTEM"];
    assert_eq!(fired(&unnamed, events), Vec::<String>::new());
    let lines: Vec<&str> = named
        .iter()
        .filter(|s| s.event == "CHAT_MSG_SYSTEM")
        .map(|s| s.args.split(' ').take(4).collect::<Vec<_>>().join(" "))
        .map(|l| {
            if l.starts_with("Sharing quest with Late") {
                "shared"
            } else {
                "other"
            }
        })
        .collect();
    assert_eq!(lines, ["shared"], "{named:?}");
}

// ── The live infrastructure end to end ───────────────────────────────────────────────────────────

/// A test handler on the control update firing `CHARZ_HANDLER`, as the reference's handler fires
/// its event (`0x520fe0`).
fn charz_control(In(ev): In<SessionEvent>, mut ui: ResMut<crate::ui_host::script::live::UiEvents>) {
    if let SessionEvent::ClientControl { allow_move, .. } = ev {
        let edge = if allow_move { "gained" } else { "lost" };
        ui.fire(
            "CHARZ_HANDLER",
            vec![benilla_ui::script::ScriptValue::Str(edge.into())],
        );
    }
}

/// A logged-in rig with [`charz_control`] registered after the stock control handler, the test verb
/// `CharzLiveTaxi` installed, and a frame logging each `CHARZ_HANDLER` with our taxi bit as the
/// lent view reads it and as `UnitOnTaxi` answers it.
fn login_with_handler_event() -> Option<Rig> {
    use crate::net::handlers::NetHandlerApp;
    let mut rig = Rig::login(&[OBJECT_TYPE_PLAYER])?;
    rig.app.net_handler(
        benilla_protocol::SessionEventKind::ClientControl,
        charz_control,
    );
    let script = rig
        .app
        .world()
        .non_send_resource::<benilla_ui::script::UiScript>();
    super::live_tests::install_live_taxi(script);
    script
        .run(&format!(
            r#"
            CHARZ_LIVE = {{}}
            local f = CreateFrame("Frame")
            f:RegisterEvent("CHARZ_HANDLER")
            f:SetScript("OnEvent", function(_, _, edge)
                CHARZ_LIVE[#CHARZ_LIVE + 1] = edge .. " live=" .. CharzLiveTaxi({ME})
                    .. " verb=" .. tostring(UnitOnTaxi("player"))
            end)
            "#
        ))
        .unwrap();
    Some(rig)
}

/// The `CHARZ_LIVE` lines since the last call.
fn take_live(rig: &Rig) -> Vec<String> {
    rig.app
        .world()
        .non_send_resource::<benilla_ui::script::UiScript>()
        .eval("local t = CHARZ_LIVE; CHARZ_LIVE = {}; return t")
        .unwrap()
}

/// A handler-fired event reaches Lua inside the drain, in wire order: after every earlier packet's
/// change (the flags ahead of it), before any later one's (the flags behind it), and a verb its
/// handler calls reads the `World` through the lent view, `UnitOnTaxi` among them.
#[test]
fn a_handler_event_sees_the_packets_before_it_and_none_after() {
    let Some(mut rig) = login_with_handler_event() else {
        return;
    };
    let taxi = crate::player::UNIT_FLAG_TAXI_FLIGHT;
    let ahead = rig.packets(vec![flags(taxi), control(false)], 1);
    assert_eq!(take_live(&rig), vec!["lost live=1 verb=1"]);
    rig.packets(vec![flags(0), control(true)], 1);
    assert_eq!(take_live(&rig), vec!["gained live=nil verb=nil"]);
    rig.packets(vec![control(false), flags(taxi)], 1);
    assert_eq!(take_live(&rig), vec!["lost live=nil verb=nil"]);
    rig.packets(vec![flags(0), control(true), flags(taxi)], 1);
    assert_eq!(take_live(&rig), vec!["gained live=nil verb=nil"]);
    // The observer sees it too, inside the drain ahead of every feed, after the stock control
    // handler registered before it and the flags packet's `UNIT_FLAGS` (`0x60c240`) ahead of both;
    // the stock handler's flag half ends in the usable update (`0x52102a`), then its mover setter
    // stores none and runs its tail, the sliders bare (`0x72cd0f` -> `0x729010` -> `0x747f40`).
    assert_eq!(
        pin(&ahead, &["CHARZ_HANDLER"], &["taxi"]),
        vec!["CHARZ_HANDLER lost | taxi=1"]
    );
    // The loss clears the cursor first, which signals even with nothing held (`0x521010` ->
    // `0x519280`, `CURSOR_UPDATE` at `0x519476`).
    let first: Vec<&str> = ahead.iter().take(7).map(|s| s.event.as_str()).collect();
    assert_eq!(
        first,
        [
            "UNIT_FLAGS",
            "CURSOR_UPDATE",
            "PLAYER_CONTROL_LOST",
            "SPELL_UPDATE_USABLE",
            "VEHICLE_ANGLE_SHOW",
            "VEHICLE_POWER_SHOW",
            "CHARZ_HANDLER"
        ]
    );
}

/// The OnUpdate tick lends the view too: a verb there reads the flags the frame's packet set;
/// outside any call into Lua nothing is lent.
#[test]
fn an_on_update_reads_the_world_through_the_lent_view() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let script = rig
        .app
        .world()
        .non_send_resource::<benilla_ui::script::UiScript>();
    super::live_tests::install_live_taxi(script);
    script
        .run(&format!(
            r#"
            CHARZ_TICK = {{}}
            local f = CreateFrame("Frame")
            f:SetScript("OnUpdate", function()
                CHARZ_TICK[#CHARZ_TICK + 1] = CharzLiveTaxi({ME})
            end)
            "#
        ))
        .unwrap();
    let tick = |rig: &mut Rig| -> Vec<String> {
        rig.app
            .world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .eval("local t = CHARZ_TICK; CHARZ_TICK = {}; return t")
            .unwrap()
    };
    rig.packets(vec![flags(crate::player::UNIT_FLAG_TAXI_FLIGHT)], 1);
    assert_eq!(tick(&mut rig), vec!["1"]);
    rig.packets(vec![flags(0)], 1);
    assert_eq!(tick(&mut rig), vec!["nil"]);
    let outside: String = rig
        .app
        .world()
        .non_send_resource::<benilla_ui::script::UiScript>()
        .eval(&format!("return CharzLiveTaxi({ME})"))
        .unwrap();
    assert_eq!(outside, "unlent");
}

/// A feed lends the view for its calls into Lua: the `UNIT_HEALTH` the unit feed fires beside a
/// taxi flags change reads the `World` there, never an unlent view, and reads the flags the
/// frame's packets set.
#[test]
fn a_feed_fired_event_reads_the_world_through_the_lent_view() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let script = rig
        .app
        .world()
        .non_send_resource::<benilla_ui::script::UiScript>();
    super::live_tests::install_live_taxi(script);
    script
        .run(&format!(
            r#"
            CHARZ_FEED = {{}}
            local f = CreateFrame("Frame")
            f:RegisterEvent("UNIT_HEALTH")
            f:SetScript("OnEvent", function(_, e, unit)
                CHARZ_FEED[#CHARZ_FEED + 1] = e .. " " .. tostring(unit) .. " live="
                    .. CharzLiveTaxi({ME})
            end)
            "#
        ))
        .unwrap();
    let feed = |rig: &mut Rig| -> Vec<String> {
        rig.app
            .world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .eval("local t = CHARZ_FEED; CHARZ_FEED = {}; return t")
            .unwrap()
    };
    rig.packets(
        vec![self_values(&[
            (FIELD_UNIT_FLAGS, crate::player::UNIT_FLAG_TAXI_FLIGHT),
            (FIELD_UNIT_HEALTH, 900),
        ])],
        1,
    );
    assert_eq!(feed(&mut rig), vec!["UNIT_HEALTH player live=1"]);
    rig.packets(
        vec![self_values(&[
            (FIELD_UNIT_FLAGS, 0),
            (FIELD_UNIT_HEALTH, 800),
        ])],
        1,
    );
    assert_eq!(feed(&mut rig), vec!["UNIT_HEALTH player live=nil"]);
}

/// The death verbs read the `World` when called: a change made between frames, before any system
/// runs, reads at once in `IsFalling` (`0x612430`, the mover's flags word), `HasSoulstone`
/// (`0x51acd0`), `CannotBeResurrected` (`0x802270`, our aura effects), `CheckSpiritHealerDist`
/// (`0x6d1fc0`, both positions) and `ResurrectHasTimer`'s arena test (`0x515a00`, `[0xbea570]`).
#[test]
fn the_death_verbs_read_the_world_between_frames() {
    use crate::units::creature_anim::move_flags::{MoveFlags, FALLING, ROOT};
    use benilla_protocol::messages::{BattlefieldActive, BattlefieldStatus};
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let me = |rig: &mut Rig| {
        let world = rig.app.world_mut();
        world
            .query_filtered::<Entity, With<benilla_session::net::SelfPlayer>>()
            .single(world)
            .expect("our player")
    };
    let read = |rig: &mut Rig, verb: &str| rig.live_now().verbs[verb].clone();

    let fall = |rig: &mut Rig, flags: MoveFlags| {
        rig.app
            .world_mut()
            .resource_mut::<crate::player::Player>()
            .set_move_flags(flags);
    };
    fall(&mut rig, FALLING);
    assert_eq!(read(&mut rig, "falling"), "1", "the fall reads at once");
    fall(&mut rig, FALLING | ROOT);
    assert_eq!(read(&mut rig, "falling"), "nil", "a rooted fall is no fall");
    fall(&mut rig, MoveFlags::empty());

    assert_eq!(read(&mut rig, "soulstone"), "nil");
    let entity = me(&mut rig);
    rig.app
        .world_mut()
        .get_mut::<benilla_session::net::ObjectStore>(entity)
        .unwrap()
        .0
        .merge(ObjectFields::from_pairs(&[
            (FIELD_PLAYER_SELF_RES_SPELL, 21169),
            (FIELD_UNIT_HEALTH, 0),
        ]));
    assert_eq!(
        read(&mut rig, "soulstone"),
        "Reincarnation",
        "dead with one owed"
    );

    assert_eq!(read(&mut rig, "nores"), "nil");
    let (spell, effect) = rig
        .app
        .world()
        .resource::<crate::windows::action::Spells>()
        .catalog
        .iter()
        .find_map(|(id, d)| {
            let i = d.effect_apply_aura.iter().position(|&a| a == 314)?;
            Some((id, i))
        })
        .expect("a spell applying aura 314");
    rig.app
        .world_mut()
        .entity_mut(entity)
        .insert(crate::units::unit_auras::UnitAuras::of(
            ME,
            &[(0, spell, 1 << effect)],
        ));
    assert_eq!(
        read(&mut rig, "nores"),
        "1",
        "the aura's effect reads at once"
    );

    const HEALER: u64 = 0xF130_0000_0000_6767;
    rig.packets(
        vec![SessionEvent::ObjectCreate {
            guid: HEALER,
            kind: EntityKind::Unit,
            display_id: None,
            position: [-8949.0, -132.0, 83.5],
            orientation: 0.0,
            scale: 1.0,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            vehicle: None,
            attack_target: None,
            spawned: true,
            // `OBJECT_FIELD_TYPE` object and unit, which the verbs' unit lookup tests.
            fields: ObjectFields::from_pairs(&[
                (2, 0x9),
                (FIELD_UNIT_HEALTH, 500),
                (FIELD_UNIT_MAXHEALTH, 500),
                (FIELD_UNIT_LEVEL, 80),
            ])
            .into_created(ObjectType::Unit),
        }],
        2,
    );
    let place = |rig: &mut Rig, yards: f32| {
        let e = me(rig);
        let world = rig.app.world_mut();
        let at = world.get::<Transform>(e).unwrap().translation;
        let healer = world.resource::<benilla_session::net::GuidIndex>().0[&HEALER];
        world.get_mut::<Transform>(healer).unwrap().translation = at + Vec3::X * yards;
        world
            .resource_mut::<crate::player::death::DeathGlobals>()
            .spirit_healer = Some(HEALER);
    };
    place(&mut rig, 3.0);
    assert_eq!(
        read(&mut rig, "healer"),
        "1",
        "the healer stands within its reach"
    );
    place(&mut rig, 50.0);
    assert_eq!(
        read(&mut rig, "healer"),
        "nil",
        "and its move out reads at once"
    );

    rig.app
        .world_mut()
        .resource_mut::<crate::player::death::DeathGlobals>()
        .resurrect = Some(crate::player::death::ResurrectOffer {
        caster: 0x20,
        name: "Brisca".into(),
        sickness: false,
        has_timer: true,
        awaiting_name: false,
        offerer: None,
    });
    assert_eq!(read(&mut rig, "restimer"), "1");
    // A 2v2 queue word, active on Nagrand Arena, map 559.
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::battlefield::BattlefieldQueue>()
        .apply(
            BattlefieldStatus {
                slot: 0,
                queue: (6 << 16) | 2,
                status: 3,
                active: Some(BattlefieldActive {
                    map_id: 559,
                    joined_queue: 0,
                    shutdown_ms: 0,
                    run_ms: 30_000,
                    arena_faction: 0,
                }),
                ..Default::default()
            },
            Some(4),
        );
    assert_eq!(
        read(&mut rig, "restimer"),
        "nil",
        "inside an arena the offer has no timer"
    );
}

/// A slot queued then active on an arena map in one frame: each status fires its event as it applies (`0x54ae40`, `0x54b1a9`).
#[test]
fn battlefield_statuses_in_one_frame_fire_in_wire_order() {
    use benilla_protocol::messages::{BattlefieldActive, BattlefieldStatus};
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let queue = (6 << 16) | 2;
    let queued = SessionEvent::BattlefieldStatus(BattlefieldStatus {
        slot: 0,
        queue,
        status: 1,
        queued: Some((60_000, 0)),
        ..Default::default()
    });
    let active = SessionEvent::BattlefieldStatus(BattlefieldStatus {
        slot: 0,
        queue,
        status: 3,
        active: Some(BattlefieldActive {
            map_id: 559,
            joined_queue: 0,
            shutdown_ms: 0,
            run_ms: 30_000,
            arena_faction: 0,
        }),
        ..Default::default()
    });
    let seen = rig.packets(vec![queued, active], 2);
    assert_eq!(
        pin(
            &seen,
            &["UPDATE_BATTLEFIELD_STATUS", "UPDATE_BATTLEFIELD_SCORE"],
            &["bf1", "arena", "bfrun"]
        ),
        vec![
            "UPDATE_BATTLEFIELD_STATUS 1 | bf1=queued arena=nil bfrun=false",
            "UPDATE_BATTLEFIELD_SCORE | bf1=active arena=1 bfrun=true",
            "UPDATE_BATTLEFIELD_STATUS 1 | bf1=active arena=1 bfrun=true",
        ]
    );
}

/// The duel's packets around a status fire in wire order (`0x5cf910`, `0x54ae40`, `0x5cf930`).
#[test]
fn duel_and_battlefield_events_fire_in_wire_order() {
    use benilla_protocol::messages::BattlefieldStatus;
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let queued = SessionEvent::BattlefieldStatus(BattlefieldStatus {
        slot: 1,
        queue: (2 << 16) | 0x80,
        status: 1,
        queued: Some((60_000, 0)),
        ..Default::default()
    });
    let seen = rig.packets(
        vec![
            SessionEvent::DuelRequested {
                arbiter: 0xF110_0000_0000_0001,
                challenger: 0x99,
            },
            SessionEvent::DuelOutOfBounds,
            queued,
            SessionEvent::DuelInBounds,
            SessionEvent::DuelComplete { started: true },
        ],
        2,
    );
    assert_eq!(
        pin(
            &seen,
            &[
                "DUEL_REQUESTED",
                "DUEL_OUTOFBOUNDS",
                "UPDATE_BATTLEFIELD_STATUS",
                "DUEL_INBOUNDS",
                "DUEL_FINISHED"
            ],
            &[]
        ),
        vec![
            "DUEL_OUTOFBOUNDS",
            "UPDATE_BATTLEFIELD_STATUS 2",
            "DUEL_INBOUNDS",
            "DUEL_FINISHED",
        ],
        "a challenger no object holds raises no popup (`0x5cfd73`)"
    );
}

/// The world-state handler fires `ARENA_SEASON_WORLD_STATE` from the setter (`0x5494db`), refreshes the map (`0x5269c5`) and fires `UPDATE_WORLD_STATES` (`0x5269d1`, `0x526a17`) before the next packet's handler runs, and a moved phase fires it too (`0x51397f`); the readout reads the values each handler just wrote.
#[test]
fn world_state_events_fire_from_their_handlers_in_wire_order() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let seen = rig.packets(
        vec![
            SessionEvent::WorldStates {
                scope: Some((489, 3277, 3277)),
                states: vec![(1581, 2), (0xc77, 8)],
            },
            SessionEvent::DuelOutOfBounds,
            SessionEvent::PhaseShift { mask: 0x41 },
            SessionEvent::PhaseShift { mask: 0x41 },
            SessionEvent::WorldStates {
                scope: None,
                states: vec![(1581, 3), (0xc77, 8)],
            },
        ],
        2,
    );
    assert_eq!(
        pin(
            &seen,
            &[
                "ARENA_SEASON_WORLD_STATE",
                "UPDATE_WORLD_STATES",
                "DUEL_OUTOFBOUNDS",
                "WORLD_MAP_UPDATE",
            ],
            &["ws"]
        ),
        vec![
            "ARENA_SEASON_WORLD_STATE | ws=Time Remaining: 0 min.,2/0,0/0",
            "WORLD_MAP_UPDATE | ws=Time Remaining: 0 min.,2/0,0/0",
            "UPDATE_WORLD_STATES | ws=Time Remaining: 0 min.,2/0,0/0",
            "DUEL_OUTOFBOUNDS | ws=Time Remaining: 0 min.,2/0,0/0",
            "UPDATE_WORLD_STATES | ws=Time Remaining: 0 min.,2/0,0/0",
            "WORLD_MAP_UPDATE | ws=Time Remaining: 0 min.,3/0,0/0",
            "UPDATE_WORLD_STATES | ws=Time Remaining: 0 min.,3/0,0/0",
        ],
        "the second phase shift moves nothing and the second season write moves nothing"
    );
}

/// The event names of `seen` that are in `events`, in order.
fn fired(seen: &[Seen], events: &[&str]) -> Vec<String> {
    seen.iter()
        .filter(|s| events.contains(&s.event.as_str()))
        .map(|s| s.event.clone())
        .collect()
}

/// A queued status on the first slot.
fn queued_status() -> SessionEvent {
    SessionEvent::BattlefieldStatus(benilla_protocol::messages::BattlefieldStatus {
        slot: 0,
        queue: (2 << 16) | 0x80,
        status: 1,
        queued: Some((60_000, 0)),
        ..Default::default()
    })
}

/// The port denial (`0x54d4d4`) and the join verdict (`0x54b1c0`) show their lines through the message display in their handler's turn (`0x52188a`, `0x521863`), around a status in either order.
#[test]
fn battlefield_handler_lines_fire_in_wire_order() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let events = [
        "UI_ERROR_MESSAGE",
        "UI_INFO_MESSAGE",
        "UPDATE_BATTLEFIELD_STATUS",
    ];
    let too_many = SessionEvent::GroupJoinedBattleground(
        benilla_protocol::messages::GroupJoinedBattleground {
            result: -4,
            player: None,
        },
    );
    let deserters = SessionEvent::GroupJoinedBattleground(
        benilla_protocol::messages::GroupJoinedBattleground {
            result: -2,
            player: None,
        },
    );
    let seen = rig.packets(
        vec![
            SessionEvent::BattlefieldPortDenied,
            queued_status(),
            too_many,
            deserters,
        ],
        2,
    );
    assert_eq!(
        fired(&seen, &events),
        [
            "UI_ERROR_MESSAGE",
            "UPDATE_BATTLEFIELD_STATUS",
            "UI_ERROR_MESSAGE",
            "UI_INFO_MESSAGE",
        ]
    );
    let seen = rig.packets(
        vec![queued_status(), SessionEvent::BattlefieldPortDenied],
        2,
    );
    assert_eq!(
        fired(&seen, &events),
        ["UPDATE_BATTLEFIELD_STATUS", "UI_ERROR_MESSAGE"]
    );
}

/// An unstarted duel's completion shows `ERR_DUEL_CANCELLED` (`0x5cfabe`, an info line) before `DUEL_FINISHED` (`0x5cfad8`), both ahead of a later status.
#[test]
fn a_cancelled_duel_shows_its_line_before_it_finishes() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let seen = rig.packets(
        vec![
            SessionEvent::DuelRequested {
                arbiter: 0xF110_0000_0000_0001,
                challenger: 0x99,
            },
            SessionEvent::DuelComplete { started: false },
            queued_status(),
        ],
        2,
    );
    assert_eq!(
        fired(
            &seen,
            &[
                "UI_INFO_MESSAGE",
                "DUEL_FINISHED",
                "UPDATE_BATTLEFIELD_STATUS"
            ]
        ),
        [
            "UI_INFO_MESSAGE",
            "DUEL_FINISHED",
            "UPDATE_BATTLEFIELD_STATUS"
        ]
    );
}

/// A held player of `guid`, as a stream create sends it.
pub(super) fn player_create(guid: u64) -> SessionEvent {
    player_create_with(guid, &[])
}

/// [`player_create`] with `extra` fields.
pub(super) fn player_create_with(guid: u64, extra: &[(u16, u32)]) -> SessionEvent {
    let mut pairs = vec![
        OBJECT_TYPE_PLAYER,
        (FIELD_UNIT_HEALTH, 500),
        (FIELD_UNIT_MAXHEALTH, 500),
        (FIELD_UNIT_LEVEL, 80),
    ];
    pairs.extend_from_slice(extra);
    SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Player,
        display_id: None,
        position: [-8949.0, -132.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        fields: ObjectFields::from_pairs(&pairs).into_created(ObjectType::Player),
    }
}

/// A name answer for `guid`: a human warrior.
pub(super) fn name_answer(guid: u64, name: &str) -> SessionEvent {
    SessionEvent::PlayerName {
        guid,
        name: name.into(),
        realm: String::new(),
        race: 1,
        class: 1,
        gender: 0,
        declensions: None,
    }
}

/// A finished one-row log for `guid`.
fn pvp_log(guid: u64) -> SessionEvent {
    SessionEvent::PvpLogData(benilla_protocol::messages::PvpLogData {
        ended: true,
        winner: Some(1),
        rows: vec![benilla_protocol::messages::PvpLogRow {
            guid,
            killing_blows: 5,
            ..Default::default()
        }],
        ..Default::default()
    })
}

/// A named log rebuilds in its handler (`0x54d495`), the stock filter call nesting its event (`0x54c120`), before a later status (`0x54b1a9`).
#[test]
fn a_log_and_a_status_in_one_frame_read_the_log_just_stored() {
    use benilla_protocol::messages::{BattlefieldActive, BattlefieldStatus};
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let active = SessionEvent::BattlefieldStatus(BattlefieldStatus {
        slot: 0,
        queue: (2 << 16) | 2,
        status: 3,
        active: Some(BattlefieldActive {
            map_id: 489,
            joined_queue: 0,
            shutdown_ms: 0,
            run_ms: 30_000,
            arena_faction: 0,
        }),
        ..Default::default()
    });
    let seen = rig.packets(vec![name_answer(0x77, "Rival"), pvp_log(0x77), active], 2);
    assert_eq!(
        pin(
            &seen,
            &["UPDATE_BATTLEFIELD_STATUS", "UPDATE_BATTLEFIELD_SCORE"],
            &["scores", "winner", "score1", "bf1"]
        ),
        vec![
            "UPDATE_BATTLEFIELD_SCORE | scores=1 winner=1 score1=Rival bf1=none",
            "UPDATE_BATTLEFIELD_SCORE | scores=1 winner=1 score1=Rival bf1=none",
            "UPDATE_BATTLEFIELD_SCORE | scores=1 winner=1 score1=Rival bf1=active",
            "UPDATE_BATTLEFIELD_STATUS 1 | scores=1 winner=1 score1=Rival bf1=active",
        ]
    );
}

/// An uncached row holds the rebuild (`0x54aa39`) until the answer's callback runs it (`0x54ca30`).
#[test]
fn the_score_event_waits_for_the_last_name() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let seen = rig.packets(vec![pvp_log(0x88)], 2);
    assert!(
        pin(&seen, &["UPDATE_BATTLEFIELD_SCORE"], &[]).is_empty(),
        "no rebuild with a name pending"
    );
    let now = rig.live_now();
    assert_eq!(
        now.line(&["scores", "winner", "score1"]),
        "NOW | scores=0 winner=1 score1=nil"
    );
    let seen = rig.packets(vec![name_answer(0x88, "Late")], 2);
    assert_eq!(
        pin(
            &seen,
            &["UPDATE_BATTLEFIELD_SCORE"],
            &["scores", "winner", "score1"]
        ),
        vec![
            "UPDATE_BATTLEFIELD_SCORE | scores=1 winner=1 score1=Late",
            "UPDATE_BATTLEFIELD_SCORE | scores=1 winner=1 score1=Late",
        ]
    );
}

/// Each `SMSG_BATTLEFIELD_LIST` fires its source's event (`0x54e390`); the stock close nests its `BATTLEFIELDS_CLOSED` (`0x549b55`). The anywhere list's battlemaster holds the interact target, so the same battlemaster's list re-sets it and the clear's walk closes that battlemaster first (`0x54970f` -> `0x51fd1c` -> `0x51309f` -> `0x5496dc`).
#[test]
fn each_battlefield_list_fires_its_source_event_with_its_instances() {
    use benilla_protocol::messages::BattlefieldList;
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let list = |battlemaster: u64, from_anywhere: bool, bg_type: u32, n: u32| {
        SessionEvent::BattlefieldList(BattlefieldList {
            battlemaster,
            from_anywhere,
            bg_type,
            instances: (1..=n).collect(),
            ..Default::default()
        })
    };
    const BM: u64 = 0xF130_0000_0000_4242;
    let seen = rig.packets(
        vec![
            list(BM, false, benilla_ui::script::RANDOM_BATTLEGROUND, 1),
            list(0, true, 2, 2),
            list(BM, false, 2, 3),
            list(0, false, 3, 4),
        ],
        2,
    );
    assert_eq!(
        pin(
            &seen,
            &[
                "NPC_PVPQUEUE_ANYWHERE",
                "PVPQUEUE_ANYWHERE_SHOW",
                "BATTLEFIELDS_SHOW",
                "BATTLEFIELDS_CLOSED"
            ],
            &["bfcount"]
        ),
        vec![
            "NPC_PVPQUEUE_ANYWHERE | bfcount=1",
            "PVPQUEUE_ANYWHERE_SHOW | bfcount=2",
            "BATTLEFIELDS_CLOSED | bfcount=2",
            "BATTLEFIELDS_SHOW | bfcount=3",
            "BATTLEFIELDS_CLOSED | bfcount=4",
            "BATTLEFIELDS_CLOSED | bfcount=4",
            "BATTLEFIELDS_SHOW | bfcount=4",
        ]
    );
}

/// The battle-manager notices fire in wire order, each reading its own write (`0x54993d`, `0x549a15`).
#[test]
fn battle_manager_notices_fire_in_wire_order() {
    use benilla_protocol::messages::BattlefieldMgrNotice as N;
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let seen = rig.packets(
        vec![
            N::QueueRequestResponse {
                queue_id: 7,
                area_id: 4197,
                accepted: true,
                logging_in: false,
                warmup: 0,
            },
            N::QueueInvite {
                queue_id: 7,
                warmup: 0,
            },
            N::EntryInvite {
                queue_id: 7,
                area_id: 4197,
                expire: 0,
            },
            N::Entered {
                queue_id: 7,
                invited: true,
                on_offense: false,
                cleared_afk: true,
            },
            N::StateChange { old: 1, new: 2 },
            N::EjectPending {
                queue_id: 7,
                remote: false,
            },
            N::Ejected {
                queue_id: 7,
                reason: 0,
                battle_status: 0,
                relocated: false,
            },
        ]
        .into_iter()
        .map(SessionEvent::BattlefieldMgr)
        .collect(),
        2,
    );
    let mgr: Vec<String> = seen
        .iter()
        .filter(|s| s.event.starts_with("BATTLEFIELD_MGR_"))
        .map(|s| s.line(&["wpvp"]))
        .collect();
    assert_eq!(
        mgr,
        vec![
            "BATTLEFIELD_MGR_QUEUE_REQUEST_RESPONSE 7 true false false false | wpvp=queued",
            "BATTLEFIELD_MGR_QUEUE_INVITE 7 false | wpvp=queued",
            "BATTLEFIELD_MGR_ENTRY_INVITE 7 | wpvp=confirm",
            "BATTLEFIELD_MGR_ENTERED 7 true false | wpvp=none",
            "BATTLEFIELD_MGR_STATE_CHANGE 1 2 | wpvp=none",
            "BATTLEFIELD_MGR_EJECT_PENDING 7 false | wpvp=none",
            "BATTLEFIELD_MGR_EJECTED 7 false false false false | wpvp=none",
        ]
    );
}

/// `DUEL_REQUESTED` only for a held player (`0x5cfd73`), `UNKNOWNOBJECT` while uncached (`0x5cfd7b`).
#[test]
fn a_held_challenger_raises_the_duel_with_its_name() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    rig.packets(vec![player_create(0x99), player_create(0x9a)], 2);
    let arbiter = 0xF110_0000_0000_0001;
    let seen = rig.packets(
        vec![
            name_answer(0x99, "Rival"),
            SessionEvent::DuelRequested {
                arbiter,
                challenger: 0x99,
            },
            SessionEvent::DuelComplete { started: false },
            SessionEvent::DuelRequested {
                arbiter,
                challenger: 0x9a,
            },
        ],
        2,
    );
    assert_eq!(
        pin(&seen, &["DUEL_REQUESTED", "DUEL_FINISHED"], &[]),
        vec![
            "DUEL_REQUESTED Rival",
            "DUEL_FINISHED",
            "DUEL_REQUESTED Unknown",
        ]
    );
}

/// A party-stats opponent signals from the handler (`0x54b840`); the world entry clears the slots (`0x54cbd9`), a reload's skips it (`0x54cb51`).
#[test]
fn arena_opponents_signal_from_the_handler_and_clear_at_world_entry() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let seen = rig.packets(
        vec![SessionEvent::PartyMemberStats {
            guid: 0x55,
            full: true,
            info: Box::new(benilla_protocol::messages::PartyMemberStatsInfo {
                arena_opponent: true,
                ..Default::default()
            }),
        }],
        2,
    );
    assert_eq!(
        pin(&seen, &["ARENA_OPPONENT_UPDATE"], &["opps"]),
        vec![
            "ARENA_OPPONENT_UPDATE arena1 seen | opps=1",
            "ARENA_OPPONENT_UPDATE arena1 unseen | opps=1",
        ]
    );
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    let seen = rig.take();
    assert!(
        pin(&seen, &["PLAYER_ENTERING_WORLD"], &[]).len() == 1
            && pin(&seen, &["ARENA_OPPONENT_UPDATE"], &[]).is_empty(),
        "a reload's world entry keeps the slots"
    );
    assert_eq!(rig.live_now().line(&["opps"]), "NOW | opps=1");
}

/// A player of the other arena side, held, as a stream create inside an arena sends it.
fn opponent_create(guid: u64) -> SessionEvent {
    player_create_with(
        guid,
        &[(benilla_protocol::field::FIELD_PLAYER_BYTES_3, 1 << 24)],
    )
}

/// The party stats' arena byte for `guid` (`0x6cf9fa`).
fn arena_stats(guid: u64) -> SessionEvent {
    SessionEvent::PartyMemberStats {
        guid,
        full: true,
        info: Box::new(benilla_protocol::messages::PartyMemberStatsInfo {
            arena_opponent: true,
            ..Default::default()
        }),
    }
}

/// A rig inside Nagrand Arena (map 559) on side 0, with two opponents' names cached.
fn arena_rig() -> Option<Rig> {
    use benilla_protocol::messages::{BattlefieldActive, BattlefieldStatus};
    let mut rig = Rig::login(&[OBJECT_TYPE_PLAYER])?;
    rig.packets(
        vec![
            SessionEvent::BattlefieldStatus(BattlefieldStatus {
                slot: 0,
                queue: (6 << 16) | 2,
                status: 3,
                active: Some(BattlefieldActive {
                    map_id: 559,
                    joined_queue: 0,
                    shutdown_ms: 0,
                    run_ms: 30_000,
                    arena_faction: 0,
                }),
                ..Default::default()
            }),
            name_answer(0x55, "Rival"),
            name_answer(0x56, "Other"),
        ],
        2,
    );
    Some(rig)
}

/// `arenaN` reads the slot just written at its event (`0x608180`), in wire order.
#[test]
fn an_arena_event_reads_its_token_at_the_event() {
    let Some(mut rig) = arena_rig() else {
        return;
    };
    let seen = rig.packets(vec![opponent_create(0x56), arena_stats(0x55)], 2);
    assert_eq!(
        pin(
            &seen,
            &["ARENA_OPPONENT_UPDATE"],
            &["opps", "a1name", "a2name"]
        ),
        vec![
            "ARENA_OPPONENT_UPDATE arena1 seen | opps=1 a1name=Other a2name=nil",
            "ARENA_OPPONENT_UPDATE arena2 seen | opps=2 a1name=Other a2name=Rival",
            "ARENA_OPPONENT_UPDATE arena2 unseen | opps=2 a1name=Other a2name=Rival",
        ]
    );
}

/// The other order: the stats name the opponent first, the create signals it again (`0x54d100`, `0x54b840`).
#[test]
fn an_arena_opponent_seen_before_it_streams_in_reads_its_unit_at_the_create() {
    let Some(mut rig) = arena_rig() else {
        return;
    };
    let seen = rig.packets(vec![arena_stats(0x56), opponent_create(0x56)], 2);
    assert_eq!(
        pin(&seen, &["ARENA_OPPONENT_UPDATE"], &["opps", "a1name"]),
        vec![
            "ARENA_OPPONENT_UPDATE arena1 seen | opps=1 a1name=Other",
            "ARENA_OPPONENT_UPDATE arena1 unseen | opps=1 a1name=Other",
            "ARENA_OPPONENT_UPDATE arena1 seen | opps=1 a1name=Other",
        ]
    );
    // Later in the frame and the next, the per-frame push agrees with the event's.
    assert_eq!(
        rig.live_now().line(&["opps", "a1name"]),
        "NOW | opps=1 a1name=Other"
    );
}

/// The party stats' opponent signals before its pet lands (`0x6cf9fa` -> `0x54b840`, then `0x6cfc45`).
#[test]
fn an_arena_opponents_pet_lands_after_the_opponents_signals() {
    let Some(mut rig) = arena_rig() else {
        return;
    };
    const ARENA_PET: u64 = 0xF140_0000_0200_0001;
    let pet = SessionEvent::ObjectCreate {
        guid: ARENA_PET,
        kind: EntityKind::Unit,
        display_id: None,
        position: [-8949.0, -132.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        fields: ObjectFields::from_pairs(&[
            (2, 0x9),
            (FIELD_UNIT_HEALTH, 500),
            (FIELD_UNIT_MAXHEALTH, 500),
            (FIELD_UNIT_LEVEL, 80),
        ])
        .into_created(ObjectType::Unit),
    };
    let stats = SessionEvent::PartyMemberStats {
        guid: 0x55,
        full: true,
        info: Box::new(benilla_protocol::messages::PartyMemberStatsInfo {
            arena_opponent: true,
            pet_guid: Some(ARENA_PET),
            ..Default::default()
        }),
    };
    let seen = rig.packets(vec![pet, stats], 2);
    assert_eq!(
        pin(&seen, &["ARENA_OPPONENT_UPDATE"], &["opps", "ap1"]),
        vec![
            "ARENA_OPPONENT_UPDATE arena1 seen | opps=1 ap1=nil",
            "ARENA_OPPONENT_UPDATE arena1 unseen | opps=1 ap1=nil",
            "ARENA_OPPONENT_UPDATE arenapet1 seen | opps=1 ap1=1",
        ]
    );
}

/// The full stats that add an unheld opponent fill its own record (`0x6cf9fa` adds it, then
/// `0x6cfdfe` stores the packet through `0x5497c0`); the add's signals read the record as it
/// stood, cleared by the add (`0x54b840`).
#[test]
fn an_unheld_arena_opponents_full_stats_land_in_its_record() {
    let Some(mut rig) = arena_rig() else {
        return;
    };
    let stats = SessionEvent::PartyMemberStats {
        guid: 0x56,
        full: true,
        info: Box::new(benilla_protocol::messages::PartyMemberStatsInfo {
            arena_opponent: true,
            cur_hp: Some(4000),
            max_hp: Some(5000),
            level: Some(80),
            ..Default::default()
        }),
    };
    let seen = rig.packets(vec![stats], 2);
    assert_eq!(
        pin(&seen, &["ARENA_OPPONENT_UPDATE"], &["opps", "a1hp"]),
        vec![
            "ARENA_OPPONENT_UPDATE arena1 seen | opps=1 a1hp=0",
            "ARENA_OPPONENT_UPDATE arena1 unseen | opps=1 a1hp=0",
        ]
    );
    assert_eq!(
        rig.live_now().line(&["opps", "a1hp"]),
        "NOW | opps=1 a1hp=4000"
    );
}

/// A held opponent going out of range signals `"unseen"` while the object is still held
/// (`0x4d72ce` -> `0x54abf0`, before the disable at `0x4d72d6`), and is gone after the handler.
#[test]
fn an_arena_opponent_leaving_range_reads_held_at_unseen() {
    let Some(mut rig) = arena_rig() else {
        return;
    };
    rig.packets(vec![opponent_create(0x56)], 2);
    let seen = rig.packets(vec![SessionEvent::ObjectsRemoved(vec![0x56])], 2);
    assert_eq!(
        pin(&seen, &["ARENA_OPPONENT_UPDATE"], &["opps", "a1x"]),
        vec!["ARENA_OPPONENT_UPDATE arena1 unseen | opps=1 a1x=1"]
    );
    assert_eq!(
        rig.live_now().line(&["opps", "a1x"]),
        "NOW | opps=1 a1x=nil"
    );
}

/// Our honor watches fire in field order, each reading its update (`0x6e5671`, `0x6e55fc`, `0x6da3c0`).
#[test]
fn honor_watches_fire_in_field_order_with_the_values_just_applied() {
    use benilla_protocol::field::{
        FIELD_PLAYER_BYTES_3, FIELD_PLAYER_FIELD_HONOR_CURRENCY, FIELD_PLAYER_FIELD_KILLS,
    };
    let Some(mut rig) = Rig::login(&[
        OBJECT_TYPE_PLAYER,
        (FIELD_PLAYER_FIELD_KILLS, 2),
        (FIELD_PLAYER_FIELD_HONOR_CURRENCY, 100),
    ]) else {
        return;
    };
    assert_eq!(
        rig.live_now().line(&["kills", "honorpts"]),
        "NOW | kills=2 honorpts=100"
    );
    let events = [
        "PLAYER_PVP_RANK_CHANGED",
        "PLAYER_PVP_KILLS_CHANGED",
        "HONOR_CURRENCY_UPDATE",
        "CURRENCY_DISPLAY_UPDATE",
    ];
    let seen = rig.packets(
        vec![self_values(&[
            (FIELD_PLAYER_FIELD_HONOR_CURRENCY, 150),
            (FIELD_PLAYER_FIELD_KILLS, 3),
            (FIELD_PLAYER_BYTES_3, 1 << 24),
        ])],
        2,
    );
    assert_eq!(
        pin(&seen, &events, &["kills", "honorpts"]),
        vec![
            "PLAYER_PVP_RANK_CHANGED player | kills=3 honorpts=150",
            "PLAYER_PVP_KILLS_CHANGED player | kills=3 honorpts=150",
            "HONOR_CURRENCY_UPDATE | kills=3 honorpts=150",
            "CURRENCY_DISPLAY_UPDATE | kills=3 honorpts=150",
        ]
    );
    let seen = rig.packets(
        vec![self_values(&[(FIELD_PLAYER_FIELD_KILLS, 3 | (9 << 16))])],
        2,
    );
    assert!(
        pin(&seen, &events, &[]).is_empty(),
        "yesterday's half has no watch"
    );
}

/// `GetPVPTimer` reads the stamp the flags watch set (`0x6e103a`).
#[test]
fn the_pvp_timer_reads_the_stamp_the_flags_watch_set() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER, (FIELD_PLAYER_FLAGS, 0x200)]) else {
        return;
    };
    assert_eq!(rig.live_now().line(&["pvptimer"]), "NOW | pvptimer=301000");
    rig.packets(vec![self_values(&[(FIELD_PLAYER_FLAGS, 0x40000)])], 1);
    let timer: i64 = rig
        .live_now()
        .verbs
        .get("pvptimer")
        .and_then(|v| v.parse().ok())
        .expect("a number");
    assert!(
        (290_000..=301_000).contains(&timer),
        "five minutes from the flag's edge: {timer}"
    );
}

/// The inspect target's honor reply is held and signalled from its handler (`0x5e7a50`); another's is dropped.
#[test]
fn the_inspect_honor_reply_signals_from_its_handler() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::inspect::InspectGuid>()
        .set(0x56);
    let reply = |guid| {
        SessionEvent::InspectHonorStats(benilla_protocol::messages::InspectHonorStats {
            player_guid: guid,
            highest_rank: 0,
            today_hk: 4,
            yesterday_hk: 0,
            today_honor: 0,
            yesterday_honor: 0,
            lifetime_hk: 0,
        })
    };
    let seen = rig.packets(vec![reply(0x99), reply(0x56)], 2);
    assert_eq!(
        pin(&seen, &["INSPECT_HONOR_UPDATE"], &["inspecthonor"]),
        vec!["INSPECT_HONOR_UPDATE | inspecthonor=1"]
    );
}

/// Arena-team events fire from their handlers in wire order (`0x5a28c0`, `0x5a37a2`, `0x5a2d50`, `0x5a3e10`).
#[test]
fn arena_team_events_fire_from_their_handlers_in_wire_order() {
    use benilla_protocol::field::FIELD_PLAYER_FIELD_ARENA_TEAM_INFO_1_1 as INFO;
    use benilla_protocol::messages::{
        ArenaTeamMember, ArenaTeamRecord, ArenaTeamRoster, ArenaTeamStats,
    };
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let seen = rig.packets(
        vec![
            SessionEvent::ArenaTeamQueryResponse(ArenaTeamRecord {
                team_id: 9,
                name: "Probes".into(),
                team_type: 2,
                ..Default::default()
            }),
            self_values(&[(INFO, 9), (INFO + 1, 2), (INFO + 6, 1500)]),
            SessionEvent::ArenaTeamStats(ArenaTeamStats {
                team_id: 9,
                rating: 1520,
                ..Default::default()
            }),
            SessionEvent::ArenaTeamRoster(ArenaTeamRoster {
                team_id: 9,
                team_type: 2,
                members: vec![ArenaTeamMember {
                    guid: 0x56,
                    name: "Other".into(),
                    ..Default::default()
                }],
            }),
        ],
        2,
    );
    assert_eq!(
        pin(
            &seen,
            &["ARENA_TEAM_UPDATE", "ARENA_TEAM_ROSTER_UPDATE"],
            &["inteam", "team1", "rating1", "members1"]
        ),
        vec![
            "ARENA_TEAM_UPDATE | inteam=false team1=nil rating1=0 members1=0",
            "ARENA_TEAM_UPDATE | inteam=true team1=Probes rating1=0 members1=0",
            "ARENA_TEAM_UPDATE | inteam=true team1=Probes rating1=1520 members1=0",
            "ARENA_TEAM_ROSTER_UPDATE | inteam=true team1=Probes rating1=1520 members1=1",
        ]
    );
}

/// The inspect target's team reply writes its slot and signals from its handler (`0x5e7b57`, `0x5e7bdb`). The observer's `GetInspectArenaTeamData` at that event misses the team cache and links the inspect callback (`0x5e7640`), so the record's answer fires `INSPECT_HONOR_UPDATE` after the cache's own callback (`0x5e7650`).
#[test]
fn the_inspect_arena_team_reply_signals_from_its_handler() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::inspect::InspectGuid>()
        .set(0x56);
    let team = |guid| {
        SessionEvent::InspectArenaTeam(benilla_protocol::messages::InspectArenaTeam {
            player_guid: guid,
            slot: 0,
            team_id: 9,
            rating: 1600,
            games: 0,
            wins: 0,
            played: 0,
            personal_rating: 0,
        })
    };
    let seen = rig.packets(
        vec![
            team(0x99),
            team(0x56),
            SessionEvent::ArenaTeamQueryResponse(benilla_protocol::messages::ArenaTeamRecord {
                team_id: 9,
                name: "Probes".into(),
                team_type: 2,
                ..Default::default()
            }),
        ],
        2,
    );
    assert_eq!(
        pin(
            &seen,
            &["INSPECT_HONOR_UPDATE", "ARENA_TEAM_UPDATE"],
            &["inspteam"]
        ),
        vec![
            "INSPECT_HONOR_UPDATE | inspteam=nil",
            "ARENA_TEAM_UPDATE | inspteam=Probes",
            "INSPECT_HONOR_UPDATE | inspteam=Probes",
        ]
    );
}

/// A battleground status 3 on map `map` for slot 0, Warsong Gulch's queue word.
fn active_status(map: u32) -> SessionEvent {
    use benilla_protocol::messages::{BattlefieldActive, BattlefieldStatus};
    SessionEvent::BattlefieldStatus(BattlefieldStatus {
        slot: 0,
        queue: (2 << 16) | 2,
        status: 3,
        active: Some(BattlefieldActive {
            map_id: map,
            joined_queue: 0,
            shutdown_ms: 0,
            run_ms: 30_000,
            arena_faction: 0,
        }),
        ..Default::default()
    })
}

/// `SMSG_BATTLEFIELD_STATUS` for slot 0 with `status`, or the queue-0 clear with `None`.
fn slot0(status: Option<u32>) -> SessionEvent {
    use benilla_protocol::messages::BattlefieldStatus;
    SessionEvent::BattlefieldStatus(BattlefieldStatus {
        slot: 0,
        queue: status.map_or(0, |_| (2 << 16) | 2),
        status: status.unwrap_or(0),
        ..Default::default()
    })
}

/// `PLAYER_ENTERING_WORLD` reads the held status: the world entry zeroes after it (`0x5281a6`, then `0x528230` -> `0x54cb57`, `0x54cb5d`).
#[test]
fn player_entering_world_reads_the_held_status_on_a_reload() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    rig.packets(vec![slot0(Some(1))], 2);
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    let seen = rig.take();
    assert_eq!(
        pin(&seen, &["PLAYER_ENTERING_WORLD"], &["bf1"]),
        vec!["PLAYER_ENTERING_WORLD | bf1=queued"]
    );
    assert_eq!(rig.live_now().line(&["bf1"]), "NOW | bf1=none");
    let seen = rig.packets(vec![slot0(Some(1))], 2);
    assert_eq!(
        pin(&seen, &["UPDATE_BATTLEFIELD_STATUS"], &["bf1"]),
        vec!["UPDATE_BATTLEFIELD_STATUS 1 | bf1=queued"]
    );
}

/// The other order: a status ahead of our create at login is held at `PLAYER_ENTERING_WORLD`, then zeroed.
#[test]
fn player_entering_world_reads_a_status_from_before_the_login() {
    let Some(mut rig) = Rig::login_after(vec![slot0(Some(1))], &[]) else {
        return;
    };
    let seen = rig.take();
    assert_eq!(
        pin(&seen, &["PLAYER_ENTERING_WORLD"], &["bf1"]),
        vec!["PLAYER_ENTERING_WORLD | bf1=queued"]
    );
    assert_eq!(rig.live_now().line(&["bf1"]), "NOW | bf1=none");
}

/// `MSG_BATTLEGROUND_PLAYER_POSITIONS` naming `guids`, no carrier.
fn positions(guids: &[u64]) -> SessionEvent {
    use benilla_protocol::messages::{BattlefieldPosition, BattlefieldPositions};
    SessionEvent::BattlefieldPositions(BattlefieldPositions {
        players: guids
            .iter()
            .map(|&guid| BattlefieldPosition {
                guid,
                x: 1000.0,
                y: 1400.0,
            })
            .collect(),
        carriers: Vec::new(),
    })
}

/// A party list with `member` in our subgroup.
fn party_with(member: u64) -> SessionEvent {
    SessionEvent::GroupList {
        group_type: 0,
        own_flags: 0,
        own_assignments: 0,
        own_roles: 0,
        members: vec![benilla_protocol::messages::GroupMemberEntry {
            name: "Mate".into(),
            guid: member,
            status: 1,
            flags: 0,
            roles: 0,
        }],
        leader: ME,
        loot: Some(benilla_protocol::messages::GroupLootInfo {
            method: 3,
            master: 0,
            threshold: 2,
        }),
        difficulties: None,
        lfg_restricted: false,
        lfg_status: 0,
        lfg_slot: 0,
        battleground: false,
        group_guid: 0,
        counter: 0,
    }
}

/// The position verbs read the list, group and names when called (`0x54c2e0`), one `WORLD_MAP_NAME_UPDATE` per ask (`0x5496c0`).
#[test]
fn battlefield_positions_read_the_group_and_names_when_called() {
    for party_first in [false, true] {
        let Some(mut rig) = Rig::login(&[]) else {
            return;
        };
        let pos = positions(&[0x50, 0x60, ME]);
        let frame = if party_first {
            vec![party_with(0x50), pos, active_status(489)]
        } else {
            vec![pos, active_status(489), party_with(0x50)]
        };
        let seen = rig.packets(frame, 2);
        let status = pin(&seen, &["UPDATE_BATTLEFIELD_STATUS"], &["bfpos"]);
        let want = if party_first { "1" } else { "2" };
        assert_eq!(
            status,
            vec![format!("UPDATE_BATTLEFIELD_STATUS 1 | bfpos={want}")],
            "party first: {party_first}"
        );
        assert_eq!(
            rig.live_now().line(&["bfpos", "bfpos1"]),
            "NOW | bfpos=1 bfpos1=nil",
            "the member drops out the moment its list lands"
        );
        let seen = rig.packets(vec![name_answer(0x60, "Rival")], 2);
        let updates = pin(&seen, &["WORLD_MAP_NAME_UPDATE"], &["bfpos1"]);
        assert!(!updates.is_empty(), "the answer runs the callbacks");
        assert!(
            updates
                .iter()
                .all(|l| l == "WORLD_MAP_NAME_UPDATE | bfpos1=Rival"),
            "{updates:?}"
        );
        let again = rig.packets(vec![name_answer(0x60, "Rival")], 2);
        assert!(
            pin(&again, &["WORLD_MAP_NAME_UPDATE"], &[]).is_empty(),
            "an answered ask is gone"
        );
    }
}

/// The active slot's queue-0 arm zeroes positions, columns and type before its event (`0x54b165`, `0x54b174`, `0x54b17e`).
#[test]
fn the_queue_zero_arm_clears_the_active_instance_before_its_event() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let seen = rig.packets(vec![active_status(559), positions(&[0x60]), slot0(None)], 2);
    assert_eq!(
        pin(
            &seen,
            &["UPDATE_BATTLEFIELD_STATUS"],
            &["bf1", "arena", "bfpos", "bfstats"]
        ),
        vec![
            "UPDATE_BATTLEFIELD_STATUS 1 | bf1=active arena=1 bfpos=0 bfstats=0",
            "UPDATE_BATTLEFIELD_STATUS 1 | bf1=none arena=nil bfpos=0 bfstats=0",
        ]
    );
    let seen = rig.packets(
        vec![
            active_status(489),
            positions(&[0x60]),
            slot0(Some(1)),
            slot0(None),
        ],
        2,
    );
    let lines = pin(
        &seen,
        &["UPDATE_BATTLEFIELD_STATUS"],
        &["bf1", "arena", "bfpos", "bfstats"],
    );
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[0].starts_with("UPDATE_BATTLEFIELD_STATUS 1 | bf1=active arena=nil bfpos=0"));
    let columns = lines[0].rsplit_once(' ').unwrap().1;
    assert_ne!(columns, "bfstats=0", "Warsong Gulch has score columns");
    assert_eq!(
        lines[1],
        format!("UPDATE_BATTLEFIELD_STATUS 1 | bf1=queued arena=nil bfpos=1 {columns}")
    );
    assert_eq!(
        lines[2],
        format!("UPDATE_BATTLEFIELD_STATUS 1 | bf1=none arena=nil bfpos=1 {columns}"),
        "no active slot left for the arm"
    );
}

/// `CloseQuest` and `AcceptQuest` close inside their call (`0x58d35a` -> `0x58ca70`, `0x58cdc5`): the rest of the chunk already sees `QUEST_FINISHED` fired, the giver and its `"questnpc"` gone and the panel's text kept (`0x58cb6b`, `0x58cb98`, `0x58cded`).
#[test]
fn close_and_accept_finish_the_window_inside_their_call() {
    use benilla_protocol::messages::QuestDetails;
    // The accept looks our player up with the player mask (`0x58cd47`, `0x58cd53`), so the create carries the type.
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    const NPC: u64 = 0xF130_0000_0100_0001;
    let detail = || {
        SessionEvent::QuestDetail(QuestDetails {
            npc: NPC,
            quest_id: QUEST,
            title: "Charz".into(),
            ..Default::default()
        })
    };
    let chunk = |verb: &str| {
        format!(
            "local before = #(CHARZ_LOG or {{}}) {verb}() local fired = 0 \
             for i = before + 1, #(CHARZ_LOG or {{}}) do \
               if CHARZ_LOG[i]:find('QUEST_FINISHED', 1, true) then fired = fired + 1 end end \
             return fired .. '|' .. tostring(GetTitleText()) .. '|' .. tostring(UnitExists('questnpc'))"
        )
    };
    // The giver held beside us, so the window's range guard keeps it open.
    rig.packets(vec![npc_create(NPC, 0x2)], 1);
    for verb in ["CloseQuest", "AcceptQuest"] {
        let opened = rig.packets(vec![detail()], 1);
        assert_eq!(
            fired(&opened, &["QUEST_DETAIL", "QUEST_FINISHED"]),
            ["QUEST_DETAIL"],
            "{verb}: the window is open"
        );
        assert!(rig
            .app
            .world()
            .non_send_resource::<crate::windows::quest::QuestGiver>()
            .is_open());
        let read =
            super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<String>(&chunk(verb)))
                .expect("a VM")
                .expect("the chunk runs");
        assert_eq!(read, "1|Charz|nil", "{verb}");
        assert!(!rig
            .app
            .world()
            .non_send_resource::<crate::windows::quest::QuestGiver>()
            .is_open());
        // The next frames drain the log: the call's own `QUEST_FINISHED`, and no second one.
        rig.run(2);
        assert_eq!(
            fired(&rig.take(), &["QUEST_FINISHED"]),
            ["QUEST_FINISHED"],
            "{verb}"
        );
    }
}

/// The banker's guid.
const BANKER: u64 = 0xF130_0000_0200_0001;

/// The banker as a stream create sends it, with `npc_flags`.
fn banker_create(npc_flags: u32) -> SessionEvent {
    npc_create(BANKER, npc_flags)
}

/// `UNIT_NPC_FLAG_GOSSIP`: a flag the interact target's watchdog wants to keep a unit held (`0x7295cc`).
pub(super) const GOSSIP_NPC: u32 = crate::target::cursor_mode::npc_flags::GOSSIP;

/// A creature as a stream create sends it, with `npc_flags`.
pub(super) fn npc_create(guid: u64, npc_flags: u32) -> SessionEvent {
    npc_create_with(guid, npc_flags, &[])
}

/// [`npc_create`] with `extra` fields.
fn npc_create_with(guid: u64, npc_flags: u32, extra: &[(u16, u32)]) -> SessionEvent {
    let mut pairs = vec![
        (2, 0x9),
        (FIELD_UNIT_HEALTH, 500),
        (FIELD_UNIT_MAXHEALTH, 500),
        (FIELD_UNIT_LEVEL, 30),
        (benilla_protocol::field::FIELD_UNIT_NPC_FLAGS, npc_flags),
    ];
    pairs.extend_from_slice(extra);
    SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Unit,
        display_id: None,
        position: [-8949.0, -132.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        fields: ObjectFields::from_pairs(&pairs).into_created(ObjectType::Unit),
    }
}

/// Our purchased bank bag slots, `PLAYER_BYTES_2` byte 2.
fn bank_slots(n: u32) -> SessionEvent {
    self_values(&[(benilla_protocol::field::FIELD_PLAYER_BYTES_2, n << 16)])
}

const BANK_EVENTS: &[&str] = &[
    "BANKFRAME_OPENED",
    "BANKFRAME_CLOSED",
    "PLAYERBANKBAGSLOTS_CHANGED",
    "UI_ERROR_MESSAGE",
];

/// `SMSG_SHOW_BANK` sets the banker and fires `BANKFRAME_OPENED` in its handler (`0x6e352a` -> `0x57b926`); the slot byte's watch fires `PLAYERBANKBAGSLOTS_CHANGED` whether a banker is open or not, its count read live (`0x57b8b0`, `0x57bab0`); a buy refusal shows in its handler's turn (`0x6e355d`).
#[test]
fn bank_open_slot_byte_and_refusal_fire_from_their_handlers() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let verbs = &["bankslots", "bankopen"];
    // The byte moves with no bank open: the watch fires all the same.
    let seen = rig.packets(vec![bank_slots(1)], 2);
    assert_eq!(
        pin(&seen, BANK_EVENTS, verbs),
        ["PLAYERBANKBAGSLOTS_CHANGED | bankslots=1 bankopen=false"]
    );
    let seen = rig.packets(
        vec![
            banker_create(0x20000),
            SessionEvent::ShowBank { banker: BANKER },
            bank_slots(2),
            SessionEvent::BuyBankSlotResult { result: 1 },
        ],
        2,
    );
    assert_eq!(
        pin(&seen, BANK_EVENTS, verbs),
        [
            "BANKFRAME_OPENED | bankslots=1 bankopen=true",
            "PLAYERBANKBAGSLOTS_CHANGED | bankslots=2 bankopen=true",
            "UI_ERROR_MESSAGE You can't afford that. | bankslots=2 bankopen=true",
        ]
    );
    // The other packet order: the byte first, then the bank.
    let seen = rig.packets(
        vec![bank_slots(3), SessionEvent::ShowBank { banker: BANKER }],
        2,
    );
    assert_eq!(
        pin(&seen, BANK_EVENTS, verbs),
        [
            "PLAYERBANKBAGSLOTS_CHANGED | bankslots=3 bankopen=true",
            "BANKFRAME_CLOSED | bankslots=3 bankopen=true",
            "BANKFRAME_CLOSED | bankslots=3 bankopen=false",
            "BANKFRAME_OPENED | bankslots=3 bankopen=true",
        ],
        "a second banker over an open bank closes it through the interaction close first; the stock frame's OnHide calls CloseBankFrame inside that fire, ahead of the observer"
    );
}

/// `CloseBankFrame` fires `BANKFRAME_CLOSED` with the banker still set, then again from the interaction close's bank leg, then clears it, all inside its call (`0x57b9c0` -> `0x57b8d0`, `0x512fa7`).
#[test]
fn close_bank_frame_closes_inside_its_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let seen = rig.packets(
        vec![
            banker_create(0x20000),
            SessionEvent::ShowBank { banker: BANKER },
        ],
        2,
    );
    assert_eq!(fired(&seen, &["BANKFRAME_OPENED"]), ["BANKFRAME_OPENED"]);
    let read = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<String>(
            "local before = #(CHARZ_LOG or {}) CloseBankFrame() local t = {}              for i = before + 1, #(CHARZ_LOG or {}) do                if CHARZ_LOG[i]:find('BANKFRAME_CLOSED', 1, true) then t[#t + 1] = CHARZ_LOG[i]:match('bankopen=(%a+)') end end              return table.concat(t, ',') .. '|' .. tostring(GetContainerFreeSlots(-1) ~= nil)",
        )
    })
    .expect("a VM")
    .expect("the chunk runs");
    // The stock `BankFrame` hears the first fire ahead of the observer and its `OnHide` calls `CloseBankFrame` again, which fires twice with the banker set and clears it; the outer call's second fire is gone with the interact target.
    assert_eq!(read, "true,true,false|false");
    assert!(!rig
        .app
        .world()
        .non_send_resource::<crate::windows::bank::BankOpen>()
        .is_open());
}

/// `PurchaseSlot` (`0x57bbc0`): no banker, no control or seven slots send nothing and show nothing (`0x57bbeb`-`0x57bc10`); a coinage below the next row's price shows `ERR_BANKSLOT_INSUFFICIENT_FUNDS` inside the call (`0x57bc2a` -> `0x57bc2c`); a coinage at the price sends `CMSG_BUY_BANK_SLOT` naming the interact target, the banker (`0x57bc54`).
#[test]
fn purchase_slot_gates_refuses_and_sends_at_its_call() {
    use benilla_protocol::field::FIELD_PLAYER_FIELD_COINAGE;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let sends = |rx: &crossbeam_channel::Receiver<benilla_session::net::ClientCommand>| {
        rx.try_iter()
            .filter_map(|c| match c {
                benilla_session::net::ClientCommand::BuyBankSlot { guid } => Some(guid),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    // The refusal lines the call logged before it returned, then the marker.
    let call = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<String>(
                "local before = #(CHARZ_LOG or {}) PurchaseSlot() local t = {} \
                 for i = before + 1, #(CHARZ_LOG or {}) do \
                   if CHARZ_LOG[i]:find('UI_ERROR_MESSAGE', 1, true) then \
                     t[#t + 1] = CHARZ_LOG[i]:match('\t([^\t]*)\t') end end \
                 t[#t + 1] = 'returned' return table.concat(t, '|')",
            )
        })
        .expect("a VM")
        .expect("the chunk runs")
    };
    let coinage = |c: u32| self_values(&[(FIELD_PLAYER_FIELD_COINAGE, c)]);
    rig.packets(vec![bank_slots(1), coinage(1_000_000_000)], 2);
    assert_eq!(call(&mut rig), "returned", "no banker");
    assert!(sends(&rx).is_empty());

    rig.packets(
        vec![
            banker_create(0x20000),
            SessionEvent::ShowBank { banker: BANKER },
        ],
        2,
    );
    let cost = rig_price(&rig, 1);
    assert!(cost > 0, "the price row after one slot");
    rig.packets(vec![coinage(cost - 1)], 2);
    assert_eq!(
        call(&mut rig),
        "You can't afford that.|returned",
        "one copper short: the line inside the call"
    );
    assert!(sends(&rx).is_empty());
    rig.packets(vec![coinage(cost)], 2);
    assert_eq!(call(&mut rig), "returned", "exactly the price");
    assert_eq!(sends(&rx), [BANKER]);

    // The stock `UIParent` closes every window on `PLAYER_CONTROL_LOST`, so the bank opens again with control lost.
    rig.packets(
        vec![control(false), SessionEvent::ShowBank { banker: BANKER }],
        2,
    );
    assert_eq!(call(&mut rig), "returned", "no control, at the price");
    assert!(sends(&rx).is_empty());
    rig.packets(vec![control(true), bank_slots(7), coinage(0)], 2);
    assert_eq!(call(&mut rig), "returned", "seven slots, even when short");
    assert!(sends(&rx).is_empty());
    rig.packets(vec![bank_slots(6), coinage(rig_price(&rig, 6))], 2);
    assert_eq!(call(&mut rig), "returned", "the sixth row's price");
    assert_eq!(sends(&rx), [BANKER]);
}

/// The next slot's price after `n` purchased, as the client's table holds it.
fn rig_price(rig: &Rig, n: u8) -> u32 {
    rig.app
        .world()
        .get_resource::<crate::windows::bank::BankPrices>()
        .and_then(|p| p.0.next_slot_price(n))
        .expect("BankBagSlotPrices.dbc")
}

/// Another window's open takes the interact target from the banker: the setter's interaction close fires `BANKFRAME_CLOSED` and clears the banker ahead of that window (`0x51fce0` -> `0x51fd1c` -> `0x512fa7`); a vendor's empty refusal opens nothing and leaves the bank open (`0x6d9ad2`-`0x6d9af8`).
#[test]
fn another_window_taking_the_interact_target_closes_the_bank() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            banker_create(0x20000),
            SessionEvent::ShowBank { banker: BANKER },
        ],
        2,
    );
    let refusal = SessionEvent::VendorInventory {
        vendor: BANKER + 1,
        items: Vec::new(),
        error: Some(2),
    };
    let seen = rig.packets(vec![refusal], 2);
    assert!(fired(&seen, BANK_EVENTS).is_empty(), "nothing opened");
    let seen = rig.packets(
        vec![SessionEvent::VendorInventory {
            vendor: BANKER + 1,
            items: Vec::new(),
            error: Some(0),
        }],
        2,
    );
    let order: Vec<String> = seen
        .iter()
        .filter(|s| ["BANKFRAME_CLOSED", "MERCHANT_SHOW"].contains(&s.event.as_str()))
        .map(|s| s.event.clone())
        .collect();
    assert_eq!(
        order.first().map(String::as_str),
        Some("BANKFRAME_CLOSED"),
        "the bank closes ahead of the vendor: {order:?}"
    );
    assert!(!rig
        .app
        .world()
        .non_send_resource::<crate::windows::bank::BankOpen>()
        .is_open());
    let seen = rig.packets(vec![SessionEvent::ShowBank { banker: BANKER }], 2);
    assert_eq!(
        fired(&seen, &["BANKFRAME_OPENED", "BANKFRAME_CLOSED"]),
        ["BANKFRAME_OPENED"],
        "the next open finds no bank to close"
    );
    // A dialog that fires in its own handler: the setter runs at the start of its open, so the bank closes first (`0x58c5a0`).
    let seen = rig.packets(
        vec![
            npc_create(BANKER + 2, 0),
            SessionEvent::QuestDetail(benilla_protocol::messages::QuestDetails {
                npc: BANKER + 2,
                quest_id: QUEST,
                title: "Charz".into(),
                ..Default::default()
            }),
        ],
        2,
    );
    assert_eq!(
        fired(&seen, &["BANKFRAME_CLOSED", "QUEST_DETAIL"])
            .first()
            .map(String::as_str),
        Some("BANKFRAME_CLOSED")
    );
    assert_eq!(fired(&seen, &["QUEST_DETAIL"]).len(), 1);
}

/// A window opened on the banker itself keeps the interact target: the setter zeroes it before the bank's leg runs (`0x512e89`), so the bank's close finds no target and closes nothing else (`0x57b8f1`); the gossip menu then closes at the next bank open (`0x51fce0` -> `0x512ef6`).
#[test]
fn a_window_on_the_banker_itself_stays_open_after_the_bank_closes() {
    use crate::windows::session::NpcSession;
    use benilla_protocol::messages::GossipMenu;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let gossip_npc = |rig: &Rig| {
        rig.app
            .world()
            .resource::<crate::windows::gossip::GossipState>()
            .npc
    };
    rig.packets(
        vec![
            banker_create(0x20001),
            SessionEvent::ShowBank { banker: BANKER },
        ],
        2,
    );
    let menu = SessionEvent::GossipMenu(GossipMenu {
        npc: BANKER,
        menu_id: 1,
        text_id: 1,
        options: Vec::new(),
        quests: Vec::new(),
    });
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let greeting = SessionEvent::NpcGreeting {
        text_id: 1,
        blocks: vec![benilla_protocol::messages::NpcTextBlock {
            probability: 1.0,
            male: "Charz".into(),
            ..Default::default()
        }],
    };
    let seen = rig.packets(vec![menu, greeting], 4);
    assert_eq!(
        fired(&seen, &["BANKFRAME_CLOSED", "GOSSIP_SHOW", "GOSSIP_CLOSED"]),
        ["BANKFRAME_CLOSED", "BANKFRAME_CLOSED", "GOSSIP_SHOW"],
        "the stock frame's OnHide closes the bank again inside the first fire"
    );
    assert_eq!(gossip_npc(&rig), Some(BANKER), "the menu keeps its state");
    let seen = rig.packets(vec![SessionEvent::ShowBank { banker: BANKER }], 2);
    assert_eq!(
        fired(&seen, &["GOSSIP_CLOSED", "BANKFRAME_OPENED"]),
        ["GOSSIP_CLOSED", "BANKFRAME_OPENED"],
        "the bank's setter closes the menu it finds before the bank opens (`0x57b909` -> `0x512ef6`)"
    );
    assert_eq!(gossip_npc(&rig), None);
    // A vendor on the banker: the same.
    let seen = rig.packets(
        vec![SessionEvent::VendorInventory {
            vendor: BANKER,
            items: Vec::new(),
            error: Some(0),
        }],
        4,
    );
    assert_eq!(
        fired(
            &seen,
            &["BANKFRAME_CLOSED", "MERCHANT_SHOW", "MERCHANT_CLOSED"]
        ),
        ["BANKFRAME_CLOSED", "BANKFRAME_CLOSED", "MERCHANT_SHOW"]
    );
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::windows::merchant::MerchantOpen>()
            .npc(),
        Some(BANKER)
    );
}

/// Only an open that reaches the setter closes the bank: a taxi map with one known node shows `ERR_TAXINOPATHS` instead (`0x6d61b5`-`0x6d61d1`); a quest panel from a giver not held opens without it (`0x58c5c7`); a guild bank list closes it only as the answer to a hello with no banker open (`0x5a76b3`-`0x5a772b`); the random battleground's list from a battlemaster takes it even for the PvP window (`0x54e509`-`0x54e52e`); a mailbox opened in the client takes it before `MAIL_SHOW` (`0x56da67`).
#[test]
fn only_an_open_reaching_the_setter_closes_the_bank() {
    use benilla_protocol::messages::{BattlefieldList, GuildBankList, TaxiMask};
    const CLOSED: &[&str] = &["BANKFRAME_CLOSED"];
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let open = |rig: &mut Rig| {
        rig.packets(vec![SessionEvent::ShowBank { banker: BANKER }], 2);
        assert!(rig
            .app
            .world()
            .non_send_resource::<crate::windows::bank::BankOpen>()
            .is_open());
    };
    let closes = |seen: &[Seen], before: &str| -> bool {
        let order = fired(seen, &["BANKFRAME_CLOSED", before]);
        order.first().map(String::as_str) == Some("BANKFRAME_CLOSED")
    };
    rig.packets(vec![banker_create(0x20000)], 2);
    open(&mut rig);

    let taxi = |nodes: &[u32]| {
        let mut known_mask = TaxiMask::default();
        for &n in nodes {
            known_mask.set(n);
        }
        SessionEvent::TaxiNodesShown {
            flightmaster: BANKER + 3,
            nearest_node: 2,
            known_mask,
        }
    };
    let seen = rig.packets(vec![taxi(&[2])], 2);
    assert!(
        fired(&seen, CLOSED).is_empty(),
        "one known node: no map, no setter"
    );
    assert_eq!(
        fired(&seen, &["UI_ERROR_MESSAGE"]).len(),
        1,
        "ERR_TAXINOPATHS"
    );
    let seen = rig.packets(vec![taxi(&[2, 4])], 2);
    assert!(
        closes(&seen, "TAXIMAP_OPENED"),
        "{:?}",
        fired(&seen, &["BANKFRAME_CLOSED", "TAXIMAP_OPENED"])
    );
    open(&mut rig);

    let greeting = |npc: u64| {
        SessionEvent::QuestGreeting(benilla_protocol::messages::QuestGiverList {
            npc,
            ..Default::default()
        })
    };
    let seen = rig.packets(vec![greeting(BANKER + 4)], 2);
    assert!(fired(&seen, CLOSED).is_empty(), "a giver not held");
    assert_eq!(fired(&seen, &["QUEST_GREETING"]).len(), 1);
    let seen = rig.packets(vec![npc_create(BANKER + 4, 0), greeting(BANKER + 4)], 2);
    assert!(closes(&seen, "QUEST_GREETING"));
    open(&mut rig);

    let list = || SessionEvent::GuildBankList(GuildBankList::default());
    let seen = rig.packets(vec![list()], 2);
    assert!(fired(&seen, CLOSED).is_empty(), "no hello: nothing opens");
    {
        let world = rig.app.world_mut();
        let net = benilla_session::net::NetCommands(
            world
                .resource::<benilla_session::net::NetCommands>()
                .0
                .clone(),
        );
        world
            .non_send_resource_mut::<crate::windows::guild_bank::GuildBankState>()
            .talk(BANKER + 5, &net);
    }
    let seen = rig.packets(vec![list()], 2);
    assert!(
        closes(&seen, "GUILDBANKFRAME_OPENED"),
        "{:?}",
        fired(&seen, &["BANKFRAME_CLOSED", "GUILDBANKFRAME_OPENED"])
    );
    open(&mut rig);
    let seen = rig.packets(vec![list()], 2);
    assert!(
        fired(&seen, CLOSED).is_empty(),
        "a list for the open guild bank opens nothing"
    );

    let bf = |from_anywhere: bool, bg_type: u32| {
        SessionEvent::BattlefieldList(BattlefieldList {
            battlemaster: BANKER + 6,
            from_anywhere,
            bg_type,
            instances: vec![1],
            ..Default::default()
        })
    };
    let seen = rig.packets(vec![bf(true, 2)], 2);
    assert!(fired(&seen, CLOSED).is_empty(), "a list for the PvP window");
    let seen = rig.packets(vec![bf(true, benilla_ui::script::RANDOM_BATTLEGROUND)], 2);
    assert!(closes(&seen, "NPC_PVPQUEUE_ANYWHERE"));
    open(&mut rig);

    crate::windows::mail::talk_to_mailbox(rig.app.world_mut(), BANKER + 7);
    let seen = rig.packets(Vec::new(), 2);
    assert!(
        closes(&seen, "MAIL_SHOW"),
        "{:?}",
        fired(&seen, &["BANKFRAME_CLOSED", "MAIL_SHOW"])
    );
    assert!(!rig
        .app
        .world()
        .non_send_resource::<crate::windows::bank::BankOpen>()
        .is_open());
}

/// The interact target's clears outside the windows close the open bank through its leg (`0x512fa7`): our own death (`0x6dc17a`), ahead of `PLAYER_DEAD`; the banker's death (`0x7293bf`); and a form without the NPC-interact bit (`0x6da1dc`), where a stance or a form with the bit keeps it.
#[test]
fn the_interact_target_clears_close_the_bank() {
    use benilla_protocol::field::FIELD_UNIT_BYTES_2;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let open = |rig: &mut Rig| {
        rig.packets(vec![SessionEvent::ShowBank { banker: BANKER }], 2);
    };
    let closed = |seen: &[Seen]| pin(seen, &["BANKFRAME_CLOSED", "PLAYER_DEAD"], &["bankopen"]);
    rig.packets(vec![banker_create(0x20000)], 1);
    open(&mut rig);
    let seen = rig.packets(vec![self_values(&[(FIELD_UNIT_HEALTH, 0)])], 3);
    assert_eq!(
        closed(&seen),
        [
            "BANKFRAME_CLOSED | bankopen=true",
            "BANKFRAME_CLOSED | bankopen=false",
            "PLAYER_DEAD | bankopen=false",
        ],
        "our death: the stock OnHide closes it again inside the first fire"
    );
    rig.packets(vec![self_values(&[(FIELD_UNIT_HEALTH, 100)])], 2);
    open(&mut rig);
    let seen = rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: BANKER,
            fields: ObjectFields::from_pairs(&[(FIELD_UNIT_HEALTH, 0)]),
        }],
        2,
    );
    assert_eq!(
        closed(&seen),
        [
            "BANKFRAME_CLOSED | bankopen=true",
            "BANKFRAME_CLOSED | bankopen=false",
        ],
        "the banker's death"
    );
    let forms: Vec<(u32, u32)> = rig
        .app
        .world()
        .get_resource::<crate::windows::action::Spells>()
        .map(|s| s.forms.iter().map(|(&id, f)| (id, f.flags)).collect())
        .unwrap_or_default();
    let keeps = forms.iter().find(|(id, f)| *id < 256 && f & 0x9 != 0);
    let clears = forms.iter().find(|(id, f)| *id < 256 && f & 0x9 == 0);
    let (Some(&(keeps, _)), Some(&(clears, _))) = (keeps, clears) else {
        panic!("SpellShapeshiftForm has a form of each kind: {forms:?}");
    };
    rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: BANKER,
            fields: ObjectFields::from_pairs(&[(FIELD_UNIT_HEALTH, 500)]),
        }],
        1,
    );
    open(&mut rig);
    let seen = rig.packets(vec![self_values(&[(FIELD_UNIT_BYTES_2, keeps << 24)])], 2);
    assert!(closed(&seen).is_empty(), "form {keeps} keeps the bank");
    let seen = rig.packets(vec![self_values(&[(FIELD_UNIT_BYTES_2, clears << 24)])], 2);
    assert_eq!(
        closed(&seen),
        [
            "BANKFRAME_CLOSED | bankopen=true",
            "BANKFRAME_CLOSED | bankopen=false",
        ],
        "form {clears} clears the interact target"
    );
}

/// `SMSG_DESTROY_OBJECT` with its death byte on the living banker closes the bank inside the destroy's handler (`0x4d7682` -> `0x7293bf`), ahead of the next packet's events; on a banker already at 0 health it runs no death.
#[test]
fn the_bankers_destroy_on_death_closes_the_bank_in_its_handler() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let events = &["BANKFRAME_CLOSED", "UI_ERROR_MESSAGE"];
    rig.packets(
        vec![
            banker_create(0x20000),
            SessionEvent::ShowBank { banker: BANKER },
        ],
        2,
    );
    let seen = rig.packets(
        vec![
            SessionEvent::DestroyedOnDeath(BANKER),
            SessionEvent::ObjectDestroyed(BANKER),
            SessionEvent::BuyBankSlotResult { result: 1 },
        ],
        2,
    );
    assert_eq!(
        pin(&seen, events, &["bankopen"]),
        [
            "BANKFRAME_CLOSED | bankopen=true",
            "BANKFRAME_CLOSED | bankopen=false",
            "UI_ERROR_MESSAGE You can't afford that. | bankopen=false",
        ]
    );
    // A banker destroyed at 0 health with no interaction held runs nothing more.
    rig.packets(
        vec![
            banker_create(0x20000),
            SessionEvent::ShowBank { banker: BANKER },
            SessionEvent::ObjectValues {
                guid: BANKER,
                fields: ObjectFields::from_pairs(&[(FIELD_UNIT_HEALTH, 0)]),
            },
        ],
        2,
    );
    let seen = rig.packets(
        vec![
            SessionEvent::DestroyedOnDeath(BANKER),
            SessionEvent::ObjectDestroyed(BANKER),
        ],
        2,
    );
    assert!(pin(&seen, events, &[]).is_empty(), "{seen:?}");
}

/// The banker flag lost on the open bank's banker closes it from the NPC-flag watch (`0x71a1a8`-`0x71a1db`): `BANKFRAME_CLOSED` with the banker set, again from the interaction close, then the banker clears.
#[test]
fn the_banker_flag_lost_closes_the_bank_from_the_flag_watch() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            banker_create(0x20000),
            SessionEvent::ShowBank { banker: BANKER },
        ],
        2,
    );
    let seen = rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: BANKER,
            fields: ObjectFields::from_pairs(&[(benilla_protocol::field::FIELD_UNIT_NPC_FLAGS, 0)]),
        }],
        2,
    );
    assert_eq!(
        pin(&seen, BANK_EVENTS, &["bankopen"]),
        [
            "BANKFRAME_CLOSED | bankopen=true",
            "BANKFRAME_CLOSED | bankopen=true",
            "BANKFRAME_CLOSED | bankopen=false",
        ],
        "the stock frame's OnHide closes it inside the first fire, as `CloseBankFrame` does"
    );
    assert!(!rig
        .app
        .world()
        .non_send_resource::<crate::windows::bank::BankOpen>()
        .is_open());
}

/// Brown Horse (458) rides creature 284, Bombay Cat (10673) summons creature 7385.
const HORSE: u32 = 458;
const CAT: u32 = 10673;

fn creature_answer(entry: u32, name: &str) -> SessionEvent {
    SessionEvent::CreatureName {
        entry,
        name: Some(name.into()),
        subname: None,
        cursor_name: None,
        creature_type: None,
        pet_family: 0,
        rank: 0,
        type_flags: 0,
        display_id: 0,
        civilian: false,
        racial_leader: false,
        modifiers: (0.0, 0.0),
        kill_credits: [0; 2],
        quest_items: [0; 6],
        movement_id: 0,
        other_display_ids: [0; 3],
    }
}

pub(super) fn own_aura(slot: u8, spell_id: u32) -> SessionEvent {
    own_auras(false, &[(slot, spell_id)])
}

/// An aura packet for us, `SMSG_AURA_UPDATE_ALL` with `all`.
fn own_auras(all: bool, slots: &[(u8, u32)]) -> SessionEvent {
    SessionEvent::AuraUpdate(benilla_protocol::messages::AuraUpdate {
        unit: ME,
        all,
        slots: slots
            .iter()
            .map(|&(slot, spell_id)| {
                (
                    slot,
                    (spell_id != 0).then_some(benilla_protocol::messages::AuraRecord {
                        spell_id,
                        flags: 0x1,
                        level: 80,
                        stacks: 1,
                        caster: None,
                        duration_ms: None,
                    }),
                )
            })
            .collect(),
    })
}

/// `SMSG_INITIAL_SPELLS` with `spell_ids`.
fn book(spell_ids: &[u32]) -> SessionEvent {
    SessionEvent::SpellBook {
        spell_ids: spell_ids.to_vec(),
        cooldowns: Vec::new(),
    }
}

/// The companion lists fill as the spell handlers add the known spells (`0x5426a5`) and every companion event fires from the handler that causes it: our create's init replays the book and its update waits on the mount's record, firing from its answer (`0x6e7f50`, `0x53ebc0`); a live learn's line and `COMPANION_LEARNED` wait on the critter's; the mount aura's arrival and removal fire `"MOUNT"` (`0x724a6b`, `0x71e9b2`), and an `ALL` packet re-applies the mount we hold (`0x72f904`); an unlearn updates and fires `COMPANION_UNLEARNED` (`0x53fad0`).
#[test]
fn companion_events_fire_from_the_spell_and_creature_handlers() {
    // `OBJECT_FIELD_TYPE` with the unit bit: the aura handler skips a non-unit (`0x4d4db0`).
    let Some(mut rig) = Rig::login_after(vec![book(&[HORSE])], &[(2, 0x19)]) else {
        return;
    };
    let events = &[
        "COMPANION_UPDATE",
        "COMPANION_LEARNED",
        "COMPANION_UNLEARNED",
    ];
    let verbs = &["mounts", "critters", "mount1"];
    let seen = rig.packets(
        vec![
            creature_answer(284, "Brown Horse"),
            SessionEvent::SpellLearned { spell_id: CAT },
            creature_answer(7385, "Bombay Cat"),
            own_aura(3, HORSE),
            own_auras(true, &[(3, HORSE)]),
            own_aura(3, 0),
            SessionEvent::SpellRemoved { spell_id: CAT },
        ],
        3,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "COMPANION_UPDATE | mounts=1 critters=0 mount1=Brown Horse",
            "COMPANION_UPDATE | mounts=1 critters=1 mount1=Brown Horse",
            "COMPANION_LEARNED | mounts=1 critters=1 mount1=Brown Horse",
            "COMPANION_UPDATE MOUNT | mounts=1 critters=1 mount1=Brown Horse",
            "COMPANION_UPDATE MOUNT | mounts=1 critters=1 mount1=Brown Horse",
            "COMPANION_UPDATE MOUNT | mounts=1 critters=1 mount1=Brown Horse",
            "COMPANION_UPDATE | mounts=1 critters=0 mount1=Brown Horse",
            "COMPANION_UNLEARNED | mounts=1 critters=0 mount1=Brown Horse",
        ]
    );
}

/// Another unit's mount aura fires `COMPANION_UPDATE "MOUNT"` as it arrives (`0x7249bd` -> `0x724a6b`); its removal fires nothing, that arm being ours alone (`0x71e964`).
#[test]
fn another_units_mount_aura_updates_the_companions_as_it_arrives() {
    const OTHER: u64 = 0x99;
    let Some(mut rig) = Rig::login_after(vec![book(&[HORSE])], &[(2, 0x19)]) else {
        return;
    };
    let mut create = self_create(&[]);
    let mut aura = [own_aura(3, HORSE), own_aura(3, 0)];
    if let SessionEvent::ObjectCreate { guid, .. } = &mut create {
        *guid = OTHER;
    }
    for ev in &mut aura {
        if let SessionEvent::AuraUpdate(u) = ev {
            u.unit = OTHER;
        }
    }
    rig.packets(vec![create], 2);
    let [on, off] = aura;
    let events = &["COMPANION_UPDATE"];
    let seen = rig.packets(vec![on], 2);
    assert_eq!(
        pin(&seen, events, &["mounts"]),
        ["COMPANION_UPDATE MOUNT | mounts=1"]
    );
    let seen = rig.packets(vec![off], 2);
    assert!(fired(&seen, events).is_empty(), "{seen:?}");
}

/// Our object's re-create, as a far teleport makes it, runs the init again: the lists clear and refill from the buffer the login set, and with the record cached the update fires at once (`0x6e8378` -> `0x6e7fe3`). A spell learned live since never entered the buffer (`0x6e7d60`).
#[test]
fn our_recreate_replays_the_login_book_into_the_companion_lists() {
    let Some(mut rig) = Rig::login_after(vec![book(&[HORSE])], &[(2, 0x19)]) else {
        return;
    };
    let events = &["COMPANION_UPDATE", "COMPANION_LEARNED"];
    let verbs = &["mounts", "critters", "mount1"];
    let seen = rig.packets(
        vec![
            creature_answer(284, "Brown Horse"),
            creature_answer(7385, "Bombay Cat"),
            SessionEvent::SpellLearned { spell_id: CAT },
        ],
        3,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "COMPANION_UPDATE | mounts=1 critters=0 mount1=Brown Horse",
            "COMPANION_UPDATE | mounts=1 critters=1 mount1=Brown Horse",
            "COMPANION_LEARNED | mounts=1 critters=1 mount1=Brown Horse",
        ]
    );
    let seen = rig.packets(
        vec![SessionEvent::ObjectDestroyed(ME), self_create(&[(2, 0x19)])],
        3,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        vec!["COMPANION_UPDATE | mounts=1 critters=0 mount1=Brown Horse"]
    );
}

/// A learn or an unlearn landing in the same frame as our create, after it, files into the lists at once: the handlers ask the object manager for our object, which holds it from the create on (`0x6e7d60`, `0x6e7840`), not from the frame's player tag.
#[test]
fn a_learn_and_an_unlearn_after_our_create_in_one_frame_reach_the_lists() {
    let Some(mut rig) = Rig::login_after(vec![book(&[HORSE])], &[(2, 0x19)]) else {
        return;
    };
    rig.packets(
        vec![
            creature_answer(284, "Brown Horse"),
            creature_answer(7385, "Bombay Cat"),
        ],
        3,
    );
    let events = &[
        "COMPANION_UPDATE",
        "COMPANION_LEARNED",
        "COMPANION_UNLEARNED",
    ];
    let verbs = &["mounts", "critters"];
    let seen = rig.packets(
        vec![
            SessionEvent::ObjectDestroyed(ME),
            self_create(&[(2, 0x19)]),
            SessionEvent::SpellLearned { spell_id: CAT },
        ],
        3,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "COMPANION_UPDATE | mounts=1 critters=0",
            "COMPANION_UPDATE | mounts=1 critters=1",
            "COMPANION_LEARNED | mounts=1 critters=1",
        ]
    );
    let seen = rig.packets(
        vec![
            SessionEvent::ObjectDestroyed(ME),
            self_create(&[(2, 0x19)]),
            SessionEvent::SpellRemoved { spell_id: HORSE },
        ],
        3,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "COMPANION_UPDATE | mounts=1 critters=0",
            // Both lists empty: the update sorts nothing and stays silent.
            "COMPANION_UNLEARNED | mounts=0 critters=0",
        ]
    );
}

/// The bar's `PET_BAR_UPDATE` handler re-tests the Pets tab off `GetNumCompanions` (#1244): it reads the lists the spell handler filled, whichever of the mount's record and the pet packet lands first. `COMPANION_UPDATE` fires from the record's answer, `PET_BAR_UPDATE` from the pet packet's setter (`0x5d6ad2` -> `0x5d4c1b`), each in its own packet's turn.
#[test]
fn the_pet_bar_reads_the_mounts_the_spell_handler_filed_in_both_orders() {
    let events = &["COMPANION_UPDATE", "PET_BAR_UPDATE"];
    let verbs = &["mounts", "petui"];
    let bar = || {
        SessionEvent::PetSpells(Box::new(benilla_protocol::messages::PetSpells {
            pet_guid: PET,
            ..Default::default()
        }))
    };
    let Some(mut rig) = Rig::login_after(vec![book(&[HORSE])], &[]) else {
        return;
    };
    let answer_last = rig.packets(vec![bar(), creature_answer(284, "Brown Horse")], 3);
    assert_eq!(
        pin(&answer_last, events, verbs),
        vec![
            "PET_BAR_UPDATE | mounts=1 petui=nil",
            "COMPANION_UPDATE | mounts=1 petui=nil",
        ]
    );
    drop(rig);
    let Some(mut rig) = Rig::login_after(vec![book(&[HORSE])], &[]) else {
        return;
    };
    let answer_first = rig.packets(vec![creature_answer(284, "Brown Horse"), bar()], 3);
    assert_eq!(
        pin(&answer_first, events, verbs),
        vec![
            "COMPANION_UPDATE | mounts=1 petui=nil",
            "PET_BAR_UPDATE | mounts=1 petui=nil",
        ]
    );
}

/// A Hunter's pet: its unit type, pet number, creator and summoner us, happiness, experience and the abandon flag.
fn hunter_pet(happiness: u32, xp: u32) -> SessionEvent {
    use benilla_protocol::field::{
        FIELD_UNIT_BYTES_2, FIELD_UNIT_CREATEDBY, FIELD_UNIT_PETEXPERIENCE,
        FIELD_UNIT_PETNEXTLEVELEXP, FIELD_UNIT_PETNUMBER, FIELD_UNIT_POWER1, FIELD_UNIT_SUMMONEDBY,
    };
    SessionEvent::ObjectCreate {
        guid: PET,
        kind: EntityKind::Unit,
        display_id: None,
        position: [-8949.0, -132.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        fields: ObjectFields::from_pairs(&[
            (2, 0x9),
            (FIELD_UNIT_HEALTH, 500),
            (FIELD_UNIT_MAXHEALTH, 500),
            (FIELD_UNIT_LEVEL, 80),
            (FIELD_UNIT_PETNUMBER, 42),
            (FIELD_UNIT_CREATEDBY, ME as u32),
            (FIELD_UNIT_CREATEDBY + 1, (ME >> 32) as u32),
            (FIELD_UNIT_SUMMONEDBY, ME as u32),
            (FIELD_UNIT_SUMMONEDBY + 1, (ME >> 32) as u32),
            (FIELD_UNIT_POWER1 + 4, happiness),
            (FIELD_UNIT_PETEXPERIENCE, xp),
            (FIELD_UNIT_PETNEXTLEVELEXP, 8000),
            // The pet flags' abandon bit (`UNIT_FIELD_BYTES_2` byte 2).
            (
                FIELD_UNIT_BYTES_2,
                u32::from(crate::windows::pet::PET_FLAG_ABANDON) << 16,
            ),
        ])
        .into_created(ObjectType::Unit),
    }
}

/// The pet frame's unit signals fire from the field handler of the unit the `"pet"` token names, one per changed field, each after the delta applies (`0x614190`, event slots 23 and 71-72): `UNIT_HAPPINESS` on every happiness change, the bucket kept or not, and `UNIT_PET_EXPERIENCE` on the experience fields; the stat and menu verbs read the pet list's head at each.
#[test]
fn pet_stat_events_fire_from_the_pets_field_handler() {
    use benilla_protocol::field::{
        FIELD_UNIT_BYTES_0, FIELD_UNIT_PETEXPERIENCE, FIELD_UNIT_POWER1,
    };
    // A Hunter (class 3), held as a player so the creator test finds it (`0x71b656`).
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER, (FIELD_UNIT_BYTES_0, 1 | 3 << 8)]) else {
        return;
    };
    let events = &["UNIT_HAPPINESS", "UNIT_PET_EXPERIENCE"];
    let verbs = &["petui", "happy", "xp", "abandon"];
    rig.packets(
        vec![
            hunter_pet(1_000_000, 4200),
            self_values(&[
                (FIELD_UNIT_SUMMON, PET as u32),
                (FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            ]),
            SessionEvent::PetSpells(Box::new(benilla_protocol::messages::PetSpells {
                pet_guid: PET,
                ..Default::default()
            })),
        ],
        3,
    );
    let pet_values = |pairs: &[(u16, u32)]| SessionEvent::ObjectValues {
        guid: PET,
        fields: ObjectFields::from_pairs(pairs),
    };
    let seen = rig.packets(
        vec![
            pet_values(&[(FIELD_UNIT_POWER1 + 4, 999_999)]),
            pet_values(&[(FIELD_UNIT_POWER1 + 4, 100_000)]),
            pet_values(&[(FIELD_UNIT_PETEXPERIENCE, 5000)]),
        ],
        3,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "UNIT_HAPPINESS pet | petui=1 happy=3 xp=4200/8000 abandon=1",
            "UNIT_HAPPINESS pet | petui=1 happy=1 xp=4200/8000 abandon=1",
            "UNIT_PET_EXPERIENCE pet | petui=1 happy=1 xp=5000/8000 abandon=1",
        ]
    );
}

/// `PET_ATTACK_START`/`STOP` fire from the flags field handler of a unit we charm, else summon, on each move of its `0x800` bit, in field order with the pet's other signals (`0x73f29b` -> `0x73c503`-`0x73c53d` -> `0x5d30a0`); another bit, or another owner's unit, fires none.
#[test]
fn pet_attack_events_fire_from_the_flags_field_handler() {
    use benilla_protocol::field::{FIELD_UNIT_POWER1, FIELD_UNIT_SUMMONEDBY};
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            hunter_pet(1_000_000, 4200),
            self_values(&[
                (FIELD_UNIT_SUMMON, PET as u32),
                (FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            ]),
            SessionEvent::PetSpells(Box::new(benilla_protocol::messages::PetSpells {
                pet_guid: PET,
                ..Default::default()
            })),
        ],
        3,
    );
    let pet_values = |pairs: &[(u16, u32)]| SessionEvent::ObjectValues {
        guid: PET,
        fields: ObjectFields::from_pairs(pairs),
    };
    let events = &["PET_ATTACK_START", "PET_ATTACK_STOP", "UNIT_HAPPINESS"];
    let seen = rig.packets(
        vec![
            pet_values(&[(FIELD_UNIT_FLAGS, 0x800), (FIELD_UNIT_POWER1 + 4, 999_999)]),
            pet_values(&[(FIELD_UNIT_FLAGS, 0x1800)]),
            pet_values(&[(FIELD_UNIT_FLAGS, 0x1000)]),
            pet_values(&[
                (FIELD_UNIT_SUMMONEDBY, 0x99),
                (FIELD_UNIT_SUMMONEDBY + 1, 0),
                (FIELD_UNIT_FLAGS, 0x800),
            ]),
        ],
        3,
    );
    // The setter writes the pet-attacking global after its signal (`0x5d30b2` then `0x5d30ba`), so a handler reads the old value; `IsPetAttackActive` reads the global whatever its argument.
    assert_eq!(
        pin(&seen, events, &["petattack"]),
        vec![
            "UNIT_HAPPINESS pet | petattack=false",
            "PET_ATTACK_START | petattack=false",
            "PET_ATTACK_STOP | petattack=true",
        ]
    );
}

/// The pet number's field handler (`0x72cff0`) runs on each move of a held unit's `UNIT_FIELD_PETNUMBER` after the delta applies: `UNIT_CLASSIFICATION_CHANGED` to each token naming the unit (`0x72d034`), then `PET_UI_UPDATE` only for the pet list's head (`0x72d041`, `0x72d05f`); another unit's move fires no `PET_UI_UPDATE`, an unheld guid's delta reaches no handler, and the name re-read asks the new number's name (`0x72d01c`).
#[test]
fn the_pet_number_handler_signals_its_tokens_and_updates_the_pet_ui() {
    use benilla_protocol::field::FIELD_UNIT_PETNUMBER;
    const OTHER: u64 = 0xF130_0000_0000_0099;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let other = SessionEvent::ObjectCreate {
        guid: OTHER,
        kind: EntityKind::Unit,
        display_id: None,
        position: [-8950.0, -133.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        fields: ObjectFields::from_pairs(&[
            (2, 0x9),
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_MAXHEALTH, 100),
            (FIELD_UNIT_LEVEL, 10),
        ])
        .into_created(ObjectType::Unit),
    };
    let pet_name = |pet_number: u32, name: &str| SessionEvent::PetName {
        pet_number,
        name: name.into(),
        name_timestamp: 0,
        declensions: None,
    };
    rig.packets(
        vec![
            pet_name(42, "Rex"),
            pet_name(43, "Fang"),
            hunter_pet(1_000_000, 4200),
            other,
            self_values(&[
                (FIELD_UNIT_SUMMON, PET as u32),
                (FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            ]),
            SessionEvent::PetSpells(Box::new(benilla_protocol::messages::PetSpells {
                pet_guid: PET,
                ..Default::default()
            })),
        ],
        3,
    );
    assert_eq!(rig.now().line(&["petname"]), "NOW | petname=Rex");
    let values = |guid: u64, number: u32| SessionEvent::ObjectValues {
        guid,
        fields: ObjectFields::from_pairs(&[(FIELD_UNIT_PETNUMBER, number)]),
    };
    let events = &["UNIT_CLASSIFICATION_CHANGED", "PET_UI_UPDATE"];
    let seen = rig.packets(
        vec![
            values(PET, 43),
            values(OTHER, 7),
            values(0xF130_0000_0000_0123, 5),
        ],
        3,
    );
    // The handler re-reads the name first (`0x72d01c`) and `UnitName` reads the object at the call (`0x60c1f0`), so it answers Fang at both.
    assert_eq!(
        pin(&seen, events, &["petui", "petname"]),
        vec![
            "UNIT_CLASSIFICATION_CHANGED pet | petui=1 petname=Fang",
            "PET_UI_UPDATE | petui=1 petname=Fang",
        ]
    );
    assert_eq!(rig.now().line(&["petname"]), "NOW | petname=Fang");
}

/// An empty `SMSG_PET_GUIDS` (`0x5d6550`) empties the list and leaves the book: `HasPetSpells` reads the count the last `SMSG_PET_SPELLS` left (`0x53dd34`), until a zero-guid one clears it (`0x5d6d88`).
#[test]
fn the_pet_book_outlives_an_empty_pet_list() {
    use benilla_protocol::messages::{PetActionEntry, PetSpells};
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let mut spells = PetSpells {
        pet_guid: PET,
        ..Default::default()
    };
    // Growl, a book spell, as its packed word.
    spells.spells = vec![PetActionEntry::from(0xC100_0000 | 2649)];
    rig.packets(
        vec![
            hunter_pet(1_000_000, 4200),
            self_values(&[
                (FIELD_UNIT_SUMMON, PET as u32),
                (FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            ]),
            SessionEvent::PetSpells(Box::new(spells)),
        ],
        3,
    );
    assert_eq!(
        rig.live_now().line(&["petbar", "petbook"]),
        "NOW | petbar=1 petbook=1"
    );
    rig.packets(vec![SessionEvent::PetGuids(Vec::new())], 3);
    assert_eq!(
        rig.live_now().line(&["petbar", "petbook"]),
        "NOW | petbar=nil petbook=1"
    );
    rig.packets(vec![SessionEvent::PetSpells(Box::default())], 3);
    assert_eq!(
        rig.live_now().line(&["petbar", "petbook"]),
        "NOW | petbar=nil petbook=nil"
    );
}

/// The pet's packets fire their events from their handlers in wire order, each after its change: `SMSG_PET_MODE`'s `PET_BAR_UPDATE` (`0x5d3689`), a pet-addressed `SMSG_SPELL_COOLDOWN`'s flush (`0x80702e`, `0x807039`), and `SMSG_PET_SPELLS`' temporary bar `PET_BAR_UPDATE` then `SPELLS_CHANGED` (`0x5d6ad2`, `0x5d6d70`); both orders of the first two.
#[test]
fn the_pet_packets_fire_their_events_in_wire_order() {
    use benilla_protocol::messages::{PetActionEntry, PetMode, PetSpells};
    const GROWL: u32 = 2649;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let bar = |state: u32| {
        let mut spells = PetSpells {
            pet_guid: PET,
            state,
            ..Default::default()
        };
        for (i, word) in [
            0x0700_0002,
            0x0700_0001,
            0x0700_0000,
            0xC100_0000 | GROWL,
            0,
            0,
            0,
            0x0600_0002,
            0x0600_0001,
            0x0600_0000,
        ]
        .into_iter()
        .enumerate()
        {
            spells.bar[i] = PetActionEntry::from(word);
        }
        SessionEvent::PetSpells(Box::new(spells))
    };
    rig.packets(
        vec![
            hunter_pet(1_000_000, 4200),
            self_values(&[
                (FIELD_UNIT_SUMMON, PET as u32),
                (FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            ]),
            bar(0x0001),
        ],
        3,
    );
    let mode = SessionEvent::PetMode(PetMode {
        pet_guid: PET,
        state: 0x0101,
    });
    let cooldown = SessionEvent::SpellCooldowns {
        caster: PET,
        flags: 0,
        cooldowns: vec![(GROWL, 30_000)],
    };
    let events = &[
        "PET_BAR_UPDATE",
        "ACTIONBAR_UPDATE_COOLDOWN",
        "SPELL_UPDATE_COOLDOWN",
        "PET_BAR_UPDATE_COOLDOWN",
        "SPELLS_CHANGED",
        "UNIT_PET",
    ];
    let verbs = &["petfollow", "petcd"];
    let seen = rig.packets(vec![mode.clone(), cooldown.clone(), bar(0x0001)], 3);
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "PET_BAR_UPDATE | petfollow=1 petcd=false",
            "ACTIONBAR_UPDATE_COOLDOWN | petfollow=1 petcd=true",
            "SPELL_UPDATE_COOLDOWN | petfollow=1 petcd=true",
            "PET_BAR_UPDATE_COOLDOWN | petfollow=1 petcd=true",
            "PET_BAR_UPDATE | petfollow=nil petcd=false",
            "SPELLS_CHANGED | petfollow=nil petcd=false",
        ]
    );
    let seen = rig.packets(vec![cooldown, mode], 3);
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "ACTIONBAR_UPDATE_COOLDOWN | petfollow=nil petcd=true",
            "SPELL_UPDATE_COOLDOWN | petfollow=nil petcd=true",
            "PET_BAR_UPDATE_COOLDOWN | petfollow=nil petcd=true",
            "PET_BAR_UPDATE | petfollow=1 petcd=true",
        ]
    );
}

/// A refused pet order or cast refunds the start cooldown on the pet history (`0x804780`, `0x806d41`): the spellbook's flush when a record of the spell matched (`0x80476d`), then `PET_BAR_UPDATE_COOLDOWN` always (`0x804792`, `0x806d46`); the order's line shows first (`0x5d4e3c`).
#[test]
fn a_refused_pet_order_or_cast_flushes_the_cooldowns_from_its_handler() {
    use benilla_protocol::messages::{PetActionEntry, PetSpells};
    const GROWL: u32 = 2649;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let mut spells = PetSpells {
        pet_guid: PET,
        state: 0x0001,
        ..Default::default()
    };
    spells.bar[3] = PetActionEntry::from(0xC100_0000 | GROWL);
    rig.packets(
        vec![
            hunter_pet(1_000_000, 4200),
            self_values(&[
                (FIELD_UNIT_SUMMON, PET as u32),
                (FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            ]),
            SessionEvent::PetSpells(Box::new(spells)),
            SessionEvent::SpellCooldowns {
                caster: PET,
                flags: 0,
                cooldowns: vec![(GROWL, 30_000)],
            },
        ],
        3,
    );
    let events = &[
        "UI_ERROR_MESSAGE",
        "ACTIONBAR_UPDATE_COOLDOWN",
        "SPELL_UPDATE_COOLDOWN",
        "PET_BAR_UPDATE_COOLDOWN",
    ];
    let verbs = &["petcd"];
    let feedback = |reason, spell| SessionEvent::PetActionFeedback { reason, spell };
    // Growl holds a record: the line, the spellbook's flush, the pet bar's.
    let seen = rig.packets(vec![feedback(2, GROWL)], 2);
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "UI_ERROR_MESSAGE There is nothing to attack. | petcd=true",
            "ACTIONBAR_UPDATE_COOLDOWN | petcd=true",
            "SPELL_UPDATE_COOLDOWN | petcd=true",
            "PET_BAR_UPDATE_COOLDOWN | petcd=true",
        ]
    );
    // A spell with no record: the pet bar's flush alone; reason 1 refunds nothing.
    let seen = rig.packets(vec![feedback(3, 1), feedback(1, 0)], 2);
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "UI_ERROR_MESSAGE You cannot attack that target. | petcd=true",
            "PET_BAR_UPDATE_COOLDOWN | petcd=true",
            "UI_ERROR_MESSAGE Your pet is dead. | petcd=true",
        ]
    );
    // The cast refusal's refund flushes before its failure line.
    let failed = |spell_id| SessionEvent::PetCastFailed {
        cast_count: 1,
        spell_id,
        reason: 0x0c,
        arg: None,
        arg2: None,
        wire_reason: 0x0c,
    };
    let seen = rig.packets(vec![failed(GROWL), failed(1)], 2);
    let flushes: Vec<_> = pin(&seen, events, verbs)
        .into_iter()
        .filter(|l| !l.starts_with("UI_ERROR_MESSAGE"))
        .collect();
    assert_eq!(
        flushes,
        vec![
            "ACTIONBAR_UPDATE_COOLDOWN | petcd=true",
            "SPELL_UPDATE_COOLDOWN | petcd=true",
            "PET_BAR_UPDATE_COOLDOWN | petcd=true",
            "PET_BAR_UPDATE_COOLDOWN | petcd=true",
        ]
    );
}

/// A pet created already fighting fires no `PET_ATTACK_START`: a new object's create runs no field handler (`0x4d64a4`, only a re-enabled one reaches `0x4d64be`), and the setter takes the pet's combat test into the attacking global instead (`0x5d6a80`).
#[test]
fn a_pet_created_in_combat_fires_no_attack_start_and_reads_attacking() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let mut pet = hunter_pet(1_000_000, 4200);
    if let SessionEvent::ObjectCreate { fields, .. } = &mut pet {
        fields.merge(ObjectFields::from_pairs(&[(FIELD_UNIT_FLAGS, 0x800)]));
    }
    let events = &["PET_ATTACK_START", "PET_ATTACK_STOP", "PET_BAR_UPDATE"];
    let seen = rig.packets(
        vec![
            pet,
            self_values(&[
                (FIELD_UNIT_SUMMON, PET as u32),
                (FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            ]),
            SessionEvent::PetSpells(Box::new(benilla_protocol::messages::PetSpells {
                pet_guid: PET,
                ..Default::default()
            })),
        ],
        3,
    );
    assert_eq!(
        pin(&seen, events, &["petattack"]),
        vec!["PET_BAR_UPDATE | petattack=true"]
    );
}

/// `COMPANION_UPDATE "CRITTER"` fires from our `UNIT_FIELD_CRITTER` watch after the field applies (`0x6cf722`), so the critter's active flag reads the new critter at it.
#[test]
fn the_critter_update_fires_from_our_critter_field() {
    use benilla_protocol::field::FIELD_UNIT_CRITTER;
    let Some(mut rig) = Rig::login_after(vec![book(&[CAT])], &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![creature_answer(7385, "Bombay Cat")], 3);
    // A Bombay Cat's guid: the creature entry in bits 24..51 (`0x802dd8`).
    let critter = 0xF130_0000_0000_0001 | (7385u64 << 24);
    let events = &["COMPANION_UPDATE"];
    let verbs = &["critters", "critter1on"];
    let seen = rig.packets(
        vec![
            self_values(&[
                (FIELD_UNIT_CRITTER, critter as u32),
                (FIELD_UNIT_CRITTER + 1, (critter >> 32) as u32),
            ]),
            self_values(&[(FIELD_UNIT_CRITTER, 0), (FIELD_UNIT_CRITTER + 1, 0)]),
        ],
        3,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "COMPANION_UPDATE CRITTER | critters=1 critter1on=1",
            "COMPANION_UPDATE CRITTER | critters=1 critter1on=nil",
        ]
    );
}

/// `UPDATE_BONUS_ACTIONBAR` fires from our field handler once the possess spell changes: our charm's move looks it up in our auras (`0x6d1ab1`), a far sight on a held subject looks again and finds the same (`0x6e5034`), and one with no held subject clears it (`0x6e5042`); the possess verbs read the held spell at each.
#[test]
fn the_possess_spell_follows_our_charm_and_far_sight_in_the_handler() {
    use benilla_protocol::field::{FIELD_PLAYER_FARSIGHT, FIELD_UNIT_CHARM};
    const MIND_CONTROL: u32 = 605;
    const VICTIM: u64 = 0xF130_0000_0000_0077;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let victim = SessionEvent::ObjectCreate {
        guid: VICTIM,
        kind: EntityKind::Unit,
        display_id: None,
        position: [-8949.0, -132.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: false,
        fields: ObjectFields::from_pairs(&[(2, 0x9), (FIELD_UNIT_HEALTH, 50)])
            .into_created(ObjectType::Unit),
    };
    let guid =
        |index: u16, g: u64| self_values(&[(index, g as u32), (index + 1, (g >> 32) as u32)]);
    let events = &["UPDATE_BONUS_ACTIONBAR"];
    let verbs = &["possess", "possname"];
    let seen = rig.packets(
        vec![
            victim,
            own_aura(0, MIND_CONTROL),
            guid(FIELD_UNIT_CHARM, VICTIM),
            guid(FIELD_PLAYER_FARSIGHT, VICTIM),
            guid(FIELD_PLAYER_FARSIGHT, 0),
        ],
        3,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "UPDATE_BONUS_ACTIONBAR | possess=true possname=Mind Control",
            "UPDATE_BONUS_ACTIONBAR | possess=false possname=nil",
        ]
    );
    // A far sight on a subject we do not hold misses its lookup (`0x6e5020`) and clears too (`0x6e5042`), after one on the held victim found the spell again (`0x6e5034`).
    const UNHELD: u64 = 0xF130_0000_0000_0099;
    let unheld = rig.packets(
        vec![
            guid(FIELD_PLAYER_FARSIGHT, VICTIM),
            guid(FIELD_PLAYER_FARSIGHT, UNHELD),
        ],
        3,
    );
    assert_eq!(
        pin(&unheld, events, verbs),
        vec![
            "UPDATE_BONUS_ACTIONBAR | possess=true possname=Mind Control",
            "UPDATE_BONUS_ACTIONBAR | possess=false possname=nil",
        ]
    );
}

/// A `/reload` with our charm and its aura held looks the possess spell up after `PLAYER_ENTERING_WORLD` and before the reputation's `UPDATE_FACTION` (`0x52ae84` -> `0x5281a6`, `0x5281fe` -> `0x5d6ede`, `0x528208`), so the bonus bar's handler runs after the UI's world entry; at the login create the aura had not landed, so that entry's lookup found nothing.
#[test]
fn the_world_entry_looks_the_possess_spell_up_after_entering_the_world() {
    use benilla_protocol::field::FIELD_UNIT_CHARM;
    const MIND_CONTROL: u32 = 605;
    const VICTIM: u64 = 0xF130_0000_0000_0077;
    let Some(mut rig) = Rig::login_around(
        Vec::new(),
        &[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_CHARM, VICTIM as u32),
            (FIELD_UNIT_CHARM + 1, (VICTIM >> 32) as u32),
        ],
        vec![own_aura(0, MIND_CONTROL)],
    ) else {
        return;
    };
    rig.take();
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    let seen = rig.take();
    assert_eq!(
        pin(
            &seen,
            &[
                "PLAYER_ENTERING_WORLD",
                "UNIT_PET",
                "PET_BAR_UPDATE",
                "UPDATE_BONUS_ACTIONBAR",
                "UPDATE_FACTION"
            ],
            &["possess", "possname"]
        ),
        // The faction list's world entry raises at its fold's sort and at its own sort (`0x5d2e0f`,
        // `0x5d2e17` -> `0x5d1bfa`).
        vec![
            "PLAYER_ENTERING_WORLD | possess=false possname=nil",
            "PET_BAR_UPDATE | possess=false possname=nil",
            "UPDATE_BONUS_ACTIONBAR | possess=true possname=Mind Control",
            "UPDATE_FACTION | possess=true possname=Mind Control",
            "UPDATE_FACTION | possess=true possname=Mind Control",
        ]
    );
}

/// The UI's entry runs the pet setter with no pet after `PLAYER_ENTERING_WORLD` (`0x5281fe` -> `0x5d6e6d`), ahead of the ask's gate: a bar that beat our create still reads at the entry's event, then the setter's `UNIT_PET` and `PET_BAR_UPDATE` drop it, before `UPDATE_FACTION`; the pet book keeps the packet's count throughout (`0x53dd34`).
#[test]
fn the_world_entry_runs_the_pet_setter_after_entering_the_world() {
    let mut spells = benilla_protocol::messages::PetSpells {
        pet_guid: PET,
        ..Default::default()
    };
    // Growl, a book spell, as its packed word.
    spells.spells = vec![benilla_protocol::messages::PetActionEntry::from(
        0xC100_0000 | 2649,
    )];
    let Some((_rig, seen)) = ported(vec![SessionEvent::PetSpells(Box::new(spells))], Vec::new())
    else {
        return;
    };
    let entry: Vec<String> = pin(
        &seen,
        &[
            "PLAYER_ENTERING_WORLD",
            "UNIT_PET",
            "PET_BAR_UPDATE",
            "UPDATE_FACTION",
        ],
        &["petbar", "petbook"],
    )
    .into_iter()
    .skip_while(|l| !l.starts_with("PLAYER_ENTERING_WORLD"))
    .collect();
    assert_eq!(
        entry,
        vec![
            "PLAYER_ENTERING_WORLD | petbar=1 petbook=1",
            "UNIT_PET player | petbar=nil petbook=1",
            "PET_BAR_UPDATE | petbar=nil petbook=1",
            // The list's world entry: the fold's sort, then its own (`0x5d2e0f`, `0x5d2e17`).
            "UPDATE_FACTION | petbar=nil petbook=1",
            "UPDATE_FACTION | petbar=nil petbook=1",
        ]
    );
}

/// Logged in, ported to another map and our create sent again in one frame with `before` ahead of it and `after` behind it: the in-game UI is up at the create, as 12340's always is; what the observer saw from that frame on.
fn ported(before: Vec<SessionEvent>, after: Vec<SessionEvent>) -> Option<(Rig, Vec<Seen>)> {
    let mut rig = Rig::login(&[OBJECT_TYPE_PLAYER])?;
    rig.packets(
        vec![SessionEvent::Worldport {
            map_id: 0,
            position: [-8949.95, -132.493, 83.5312],
            orientation: 0.0,
            needs_ack: true,
        }],
        3,
    );
    let frame = before
        .into_iter()
        .chain([self_create(&[OBJECT_TYPE_PLAYER])])
        .chain(after)
        .collect();
    let seen = rig.packets(frame, 4);
    Some((rig, seen))
}

/// A worldport's create with the UI up runs the UI's entry before the packet behind it, as 12340's create calls it inside (`0x6e8186` -> `0x528010`): `PLAYER_ENTERING_WORLD`, the setter's clear and its `PET_BAR_UPDATE` (`0x5d6e6d`), `UPDATE_FACTION` (`0x528208`), then that `SMSG_PET_SPELLS`'s `UNIT_PET` (`0x5d6aca`).
#[test]
fn a_pet_bar_set_behind_our_create_lands_after_the_entry() {
    let Some((_rig, seen)) = ported(
        Vec::new(),
        vec![SessionEvent::PetSpells(Box::new(
            benilla_protocol::messages::PetSpells {
                pet_guid: PET,
                ..Default::default()
            },
        ))],
    ) else {
        return;
    };
    let entry: Vec<String> = pin(
        &seen,
        &[
            "PLAYER_ENTERING_WORLD",
            "UNIT_PET",
            "PET_BAR_UPDATE",
            "UPDATE_FACTION",
        ],
        &["petbar"],
    )
    .into_iter()
    .skip_while(|l| !l.starts_with("PLAYER_ENTERING_WORLD"))
    .collect();
    assert_eq!(
        entry,
        vec![
            "PLAYER_ENTERING_WORLD | petbar=nil",
            "PET_BAR_UPDATE | petbar=nil",
            // The list's world entry: the fold's sort, then its own (`0x5d2e0f`, `0x5d2e17`).
            "UPDATE_FACTION | petbar=nil",
            "UPDATE_FACTION | petbar=nil",
            "UNIT_PET player | petbar=1",
            "PET_BAR_UPDATE | petbar=1",
        ]
    );
}

/// With no pet at all the setter's tail still runs at the entry: no `UNIT_PET`, the temporary bar's `PET_BAR_UPDATE` (`0x5d6a34` -> `0x5d6ad2` -> `0x5d4c1b`).
#[test]
fn the_world_entry_signals_the_pet_bar_with_no_pet() {
    let Some((_rig, seen)) = ported(Vec::new(), Vec::new()) else {
        return;
    };
    let entry: Vec<String> = pin(
        &seen,
        &[
            "PLAYER_ENTERING_WORLD",
            "UNIT_PET",
            "PET_BAR_UPDATE",
            "UPDATE_FACTION",
        ],
        &["petbar"],
    )
    .into_iter()
    .skip_while(|l| !l.starts_with("PLAYER_ENTERING_WORLD"))
    .collect();
    assert_eq!(
        entry,
        vec![
            "PLAYER_ENTERING_WORLD | petbar=nil",
            "PET_BAR_UPDATE | petbar=nil",
            // The list's world entry: the fold's sort, then its own (`0x5d2e0f`, `0x5d2e17`).
            "UPDATE_FACTION | petbar=nil",
            "UPDATE_FACTION | petbar=nil",
        ]
    );
}

/// The setter closes the pet UI for a new pet that can gain experience (`0x5d6a85` -> `0x71b630`, `0x5d6a94`), before its `UNIT_PET`: never on a re-send, for a pet with no pet number, or for one whose creator is not held.
#[test]
fn the_pet_setter_closes_the_pet_ui_for_a_new_hunter_pet() {
    use benilla_protocol::field::{FIELD_UNIT_BYTES_0, FIELD_UNIT_CREATEDBY, FIELD_UNIT_PETNUMBER};
    const MINION: u64 = 0xF140_0000_0100_0002;
    const STRAY: u64 = 0xF140_0000_0100_0003;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER, (FIELD_UNIT_BYTES_0, 1 | 3 << 8)]) else {
        return;
    };
    let create = |guid: u64, pairs: &[(u16, u32)]| {
        let mut fields = vec![
            (2, 0x9),
            (FIELD_UNIT_HEALTH, 500),
            (FIELD_UNIT_MAXHEALTH, 500),
        ];
        fields.extend_from_slice(pairs);
        SessionEvent::ObjectCreate {
            guid,
            kind: EntityKind::Unit,
            display_id: None,
            position: [-8949.0, -132.0, 83.5],
            orientation: 0.0,
            scale: 1.0,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            vehicle: None,
            attack_target: None,
            spawned: true,
            fields: ObjectFields::from_pairs(&fields).into_created(ObjectType::Unit),
        }
    };
    let spells = |guid: u64| {
        SessionEvent::PetSpells(Box::new(benilla_protocol::messages::PetSpells {
            pet_guid: guid,
            ..Default::default()
        }))
    };
    let events = &["PET_UI_CLOSE", "UNIT_PET", "PET_BAR_UPDATE"];
    let lines = |seen: &[Seen]| pin(seen, events, &[]);
    let hunter = rig.packets(vec![hunter_pet(1_000_000, 0), spells(PET)], 3);
    let again = rig.packets(vec![spells(PET)], 3);
    let minion = rig.packets(
        vec![
            create(
                MINION,
                &[
                    (FIELD_UNIT_CREATEDBY, ME as u32),
                    (FIELD_UNIT_CREATEDBY + 1, 0),
                ],
            ),
            spells(MINION),
        ],
        3,
    );
    let stray = rig.packets(
        vec![
            create(
                STRAY,
                &[
                    (FIELD_UNIT_PETNUMBER, 7),
                    (FIELD_UNIT_CREATEDBY, 0x99),
                    (FIELD_UNIT_CREATEDBY + 1, 0),
                ],
            ),
            spells(STRAY),
        ],
        3,
    );
    // The pet names us its summoner, so its create signals first (`0x740127`).
    assert_eq!(
        lines(&hunter),
        vec![
            "UNIT_PET player",
            "PET_UI_CLOSE",
            "UNIT_PET player",
            "PET_BAR_UPDATE"
        ]
    );
    assert_eq!(
        lines(&again),
        vec!["PET_BAR_UPDATE"],
        "a re-send closes nothing"
    );
    assert_eq!(
        lines(&minion),
        vec!["UNIT_PET player", "PET_BAR_UPDATE"],
        "no pet number"
    );
    assert_eq!(
        lines(&stray),
        vec!["UNIT_PET player", "PET_BAR_UPDATE"],
        "an unheld creator"
    );
}

/// `GetCompanionCooldown` (`0x53e490`) reads the cooldown history a `SMSG_SPELL_COOLDOWN` of an earlier frame wrote, both from a handler's event and between frames.
#[test]
fn the_companion_cooldown_reads_the_history_an_earlier_frame_wrote() {
    let Some(mut rig) = Rig::login_after(vec![book(&[HORSE])], &[(2, 0x19)]) else {
        return;
    };
    rig.packets(
        vec![
            creature_answer(284, "Brown Horse"),
            SessionEvent::SpellCooldowns {
                caster: ME,
                flags: 0,
                cooldowns: vec![(HORSE, 30_000)],
            },
        ],
        3,
    );
    let between = rig.live_now();
    assert_eq!(between.verbs["mount1cd"], "30");
    let seen = rig.packets(vec![own_aura(3, HORSE)], 3);
    assert_eq!(
        pin(&seen, &["COMPANION_UPDATE"], &["mount1cd"]),
        vec!["COMPANION_UPDATE MOUNT | mount1cd=30"]
    );
}

/// A `SMSG_SPELL_COOLDOWN` and the mount's aura in one frame: the aura handler's `COMPANION_UPDATE` reads the history the cooldown packet just wrote, as `GetCompanionCooldown` asks it at the call (`0x53e54c`), not the frame before's.
#[test]
fn the_companion_cooldown_reads_the_history_the_same_frame_wrote() {
    let Some(mut rig) = Rig::login_after(vec![book(&[HORSE])], &[(2, 0x19)]) else {
        return;
    };
    rig.packets(vec![creature_answer(284, "Brown Horse")], 3);
    assert_eq!(rig.live_now().verbs["mount1cd"], "0");
    let seen = rig.packets(
        vec![
            SessionEvent::SpellCooldowns {
                caster: ME,
                flags: 0,
                cooldowns: vec![(HORSE, 30_000)],
            },
            own_aura(3, HORSE),
        ],
        3,
    );
    assert_eq!(
        pin(&seen, &["COMPANION_UPDATE"], &["mount1cd"]),
        vec!["COMPANION_UPDATE MOUNT | mount1cd=30"]
    );
}

/// The stable master guid the stable scenarios list.
const STABLE_MASTER: u64 = 0xF130_0000_0000_0042;

/// A creature record of `pet_family`, as the stable verbs read it.
fn family_answer(entry: u32, pet_family: u32) -> SessionEvent {
    let SessionEvent::CreatureName {
        entry,
        name,
        subname,
        cursor_name,
        creature_type,
        rank,
        type_flags,
        display_id,
        civilian,
        racial_leader,
        modifiers,
        movement_id,
        ..
    } = creature_answer(entry, "Wolf")
    else {
        unreachable!()
    };
    SessionEvent::CreatureName {
        entry,
        name,
        subname,
        cursor_name,
        creature_type,
        pet_family,
        rank,
        type_flags,
        display_id,
        civilian,
        racial_leader,
        modifiers,
        kill_credits: [0; 2],
        quest_items: [0; 6],
        movement_id,
        other_display_ids: [0; 3],
    }
}

/// The stable master beside us, so the interact target's watchdog keeps the stable open.
fn stable_master_create() -> SessionEvent {
    stable_master_at(STABLE_MASTER)
}

/// A stable master `guid` beside us.
fn stable_master_at(guid: u64) -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Unit,
        display_id: None,
        position: [-8949.0, -132.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        fields: ObjectFields::from_pairs(&[
            (2, 0x9),
            (FIELD_UNIT_HEALTH, 500),
            (FIELD_UNIT_MAXHEALTH, 500),
            (FIELD_UNIT_LEVEL, 80),
            (
                benilla_protocol::field::FIELD_UNIT_NPC_FLAGS,
                crate::target::cursor_mode::npc_flags::STABLEMASTER,
            ),
        ])
        .into_created(ObjectType::Unit),
    }
}

/// `MSG_LIST_STABLED_PETS`: Rex out on entry 299, Bruiser stabled on entry 300, two slots bought.
fn stable_list() -> SessionEvent {
    use benilla_protocol::messages::StabledPet;
    SessionEvent::ListStabledPets {
        npc: STABLE_MASTER,
        num_stable_slots: 2,
        pets: vec![
            StabledPet {
                pet_number: 1,
                creature_entry: 299,
                level: 70,
                name: "Rex".into(),
                flags: 1,
            },
            StabledPet {
                pet_number: 2,
                creature_entry: 300,
                level: 60,
                name: "Bruiser".into(),
                flags: 3,
            },
        ],
    }
}

/// A frame logging each stable event with the first stabled pet's family as `GetStablePetInfo` answers it inside that event.
const STABLE_LOG: &str = r#"
STABLE_LOG = {}
local f = CreateFrame("Frame")
for _, e in ipairs({ "PET_STABLE_SHOW", "PET_STABLE_UPDATE", "PET_STABLE_UPDATE_PAPERDOLL", "PET_STABLE_CLOSED" }) do
    f:RegisterEvent(e)
end
f:SetScript("OnEvent", function(_, e)
    STABLE_LOG[#STABLE_LOG + 1] = e .. " " .. tostring((select(4, GetStablePetInfo(1))))
end)
"#;

/// Run `lua` with the `World` lent, as a script call between frames.
fn lua(rig: &mut Rig, lua: &str) -> Vec<String> {
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(lua).unwrap();
        s.eval::<Vec<String>>("local t = STABLE_LOG or {} STABLE_LOG = {} return t")
            .unwrap()
    })
    .expect("a VM")
}

/// The stable list's handler stores the globals and fires `PET_STABLE_SHOW` (`0x5a131a`); its verbs read the globals when called. A record missed by `GetStablePetInfo` fires `PET_STABLE_UPDATE` from its answer (`0x5a0e80`), once per ask, with the record read; a record cached before the list answers inside `PET_STABLE_SHOW`, with no update. Result 11 fires the update from its handler (`0x5a1904`).
#[test]
fn stable_events_fire_from_the_list_and_the_record_answer_in_wire_order() {
    let Some(mut rig) = Rig::login_around(
        Vec::new(),
        &[OBJECT_TYPE_PLAYER],
        vec![stable_master_create()],
    ) else {
        return;
    };
    lua(&mut rig, STABLE_LOG);
    let events = &["PET_STABLE_SHOW", "PET_STABLE_UPDATE", "PET_STABLE_CLOSED"];
    let verbs = &["atstable", "stabled", "stablesel"];
    // The list, then the record's answer, in one frame.
    let seen = rig.packets(vec![stable_list(), family_answer(300, 1)], 3);
    let log = lua(&mut rig, "");
    let shows = pin(&seen, events, verbs);
    assert_eq!(
        shows.first().map(String::as_str),
        Some("PET_STABLE_SHOW | atstable=true stabled=1 stablesel=-1")
    );
    assert_eq!(log.first().map(String::as_str), Some("PET_STABLE_SHOW nil"));
    assert!(
        shows[1..]
            .iter()
            .all(|l| l == "PET_STABLE_UPDATE | atstable=true stabled=1 stablesel=1"),
        "{shows:#?}"
    );
    assert!(shows.len() > 1, "the answer runs the asks: {shows:#?}");
    assert!(
        log[1..].iter().all(|l| l == "PET_STABLE_UPDATE Wolf"),
        "{log:#?}"
    );

    // The record cached before the next list: the show reads it, and no update follows; the stock window's re-pick (`PetStable.lua:48-63`) finds the family and selects before we read.
    let seen = rig.packets(vec![stable_list()], 3);
    assert_eq!(
        pin(&seen, events, verbs),
        vec!["PET_STABLE_SHOW | atstable=true stabled=1 stablesel=1"]
    );
    assert_eq!(lua(&mut rig, ""), vec!["PET_STABLE_SHOW Wolf"]);

    // Result 11.
    let seen = rig.packets(vec![SessionEvent::StableResult { result: 11 }], 2);
    assert_eq!(
        pin(&seen, events, &["atstable"]),
        vec!["PET_STABLE_UPDATE | atstable=true"]
    );
}

/// `ClosePetStables` clears the master and fires `PET_STABLE_CLOSED` inside the call, so the next verb in the same chunk reads it gone, while the list stays (`0x5a1996`, `0x5a19aa`); a second close fires nothing. The master is the interact target the list set (`0x5a11d9`), so its clear runs the interaction close's stable arm first, which fires too (`0x5a198a`, `0x513065`, `0x5a0f4c`). The connection's end leaves the world, closing a held stable the same two ways (`0x528d5a`, `0x5a1174`, `0x5a1194`).
#[test]
fn the_stable_close_fires_inside_the_call_and_the_session_end_closes() {
    let Some(mut rig) = Rig::login_around(
        Vec::new(),
        &[OBJECT_TYPE_PLAYER],
        vec![stable_master_create()],
    ) else {
        return;
    };
    lua(&mut rig, STABLE_LOG);
    rig.packets(vec![family_answer(300, 1), stable_list()], 3);
    lua(&mut rig, "");
    let after = lua(
        &mut rig,
        "ClosePetStables() STABLE_LOG[#STABLE_LOG + 1] = 'after ' .. tostring(IsAtStableMaster()) .. ' ' .. GetNumStablePets() ClosePetStables()",
    );
    assert_eq!(
        after,
        vec![
            "PET_STABLE_CLOSED Wolf",
            "PET_STABLE_CLOSED Wolf",
            "after false 1"
        ]
    );

    rig.packets(vec![stable_list()], 3);
    lua(&mut rig, "");
    // The handler takes the VM down with the game, so the closes are kept through a `SetCVar`.
    lua(
        &mut rig,
        "RegisterCVar('charzStable', '') local f = CreateFrame('Frame') f:RegisterEvent('PET_STABLE_CLOSED') f:SetScript('OnEvent', function(_, e) SetCVar('charzStable', GetCVar('charzStable') .. e .. ' ' .. tostring(IsAtStableMaster()) .. ' ') end)",
    );
    rig.packets(
        vec![SessionEvent::Disconnected {
            reason: "socket".into(),
            end: benilla_protocol::SessionEnd::Lost,
        }],
        1,
    );
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::host::cvars::Cvars>()
            .get("charzStable"),
        Some("PET_STABLE_CLOSED false PET_STABLE_CLOSED false ")
    );
}

/// A list from another master moves the interact target (`0x5a11d9` -> `0x51fd1c`), whose clear runs the interaction close's stable arm on the held master (`0x518db7` -> `0x512e60` -> `0x513065` -> `0x5a0f10`): `PET_STABLE_CLOSED` (`0x5a0f4c`) before the new list's `PET_STABLE_SHOW` (`0x5a131a`), the close with no master held, so the stock window's hide (`ClosePetStables`) clears nothing. The same master's list closes nothing.
#[test]
fn another_masters_list_closes_the_held_stable_before_its_show() {
    let Some(mut rig) = Rig::login_around(
        Vec::new(),
        &[OBJECT_TYPE_PLAYER],
        vec![stable_master_create(), stable_master_at(STABLE_MASTER + 1)],
    ) else {
        return;
    };
    lua(&mut rig, STABLE_LOG);
    let events = &["PET_STABLE_SHOW", "PET_STABLE_CLOSED"];
    rig.packets(vec![family_answer(300, 1), stable_list()], 3);
    lua(&mut rig, "");
    let seen = rig.packets(vec![stable_list()], 3);
    assert_eq!(
        pin(&seen, events, &["atstable"]),
        vec!["PET_STABLE_SHOW | atstable=true"]
    );
    let SessionEvent::ListStabledPets {
        num_stable_slots,
        pets,
        ..
    } = stable_list()
    else {
        unreachable!()
    };
    let other = SessionEvent::ListStabledPets {
        npc: STABLE_MASTER + 1,
        num_stable_slots,
        pets,
    };
    let seen = rig.packets(vec![other], 3);
    assert_eq!(
        pin(&seen, events, &["atstable"]),
        vec![
            "PET_STABLE_CLOSED | atstable=false",
            "PET_STABLE_SHOW | atstable=true"
        ]
    );
}

/// An open-stable aura's removal closes the stable forced: `PET_STABLE_CLOSED` fires from the aura handler with no master held too (`0x71ea25`); its arrival fires nothing.
#[test]
fn an_open_stable_auras_removal_closes_the_stable() {
    /// Call Stabled Pet, whose aura opens the stable.
    const CALL_STABLED_PET: u32 = 62757;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let seen = rig.packets(vec![own_aura(4, CALL_STABLED_PET), own_aura(4, 0)], 2);
    assert_eq!(
        pin(&seen, &["PET_STABLE_CLOSED"], &["atstable"]),
        vec!["PET_STABLE_CLOSED | atstable=false"]
    );
}

/// A supersede with our object held runs the removal's companion arm, then the registrar's with notify set (`0x542eba`, `0x542ec6`): the old mount leaves, the new critter joins and is learned.
#[test]
fn a_supersede_unlearns_the_old_companion_and_learns_the_new() {
    let Some(mut rig) = Rig::login_after(vec![book(&[HORSE])], &[(2, 0x19)]) else {
        return;
    };
    rig.packets(
        vec![
            creature_answer(284, "Brown Horse"),
            creature_answer(7385, "Bombay Cat"),
        ],
        3,
    );
    let seen = rig.packets(
        vec![SessionEvent::SpellSuperceded {
            old_spell_id: HORSE,
            new_spell_id: CAT,
        }],
        3,
    );
    assert_eq!(
        pin(
            &seen,
            &[
                "COMPANION_UPDATE",
                "COMPANION_LEARNED",
                "COMPANION_UNLEARNED"
            ],
            &["mounts", "critters"]
        ),
        // The emptied lists sort nothing, so the removal fires no update; the handler's events fire once its changes apply, so each reads both lists moved.
        vec![
            "COMPANION_UNLEARNED | mounts=0 critters=1",
            "COMPANION_UPDATE | mounts=0 critters=1",
            "COMPANION_LEARNED | mounts=0 critters=1",
        ]
    );
}

// ── Runes and totems (#1281) ─────────────────────────────────────────────────────────────────────

use benilla_protocol::field::FIELD_PLAYER_RUNE_REGEN_1;

/// A death knight's rates on our create: ten seconds a rune for every kind.
fn rune_rates() -> Vec<(u16, u32)> {
    let mut f = vec![OBJECT_TYPE_PLAYER];
    f.extend((0..4).map(|k| (FIELD_PLAYER_RUNE_REGEN_1 + k, 0.1f32.to_bits())));
    f
}

/// The rune packets apply in their handlers and fire there, in wire order: the resync's six
/// `RUNE_POWER_UPDATE`s each fire before the next rune is written (`0x5ee440`), so the first reads
/// rune 2 still ready, its last-used time zero (`0x613020`), the convert's
/// `RUNE_TYPE_UPDATE` the new kind (`0x5ee020`), and the power add's `ACTIONBAR_UPDATE_COOLDOWN`
/// comes last (`0x5ee520`). The cooldown's duration is the player's rate read at the call
/// (`0x613098`).
#[test]
fn rune_packets_fire_from_their_handlers_in_wire_order() {
    let Some(mut rig) = Rig::login(&rune_rates()) else {
        return;
    };
    let seen = rig.packets(
        vec![
            SessionEvent::ResyncRunes(benilla_protocol::messages::ResyncRunes {
                count: 6,
                runes: vec![(0, 255), (0, 0), (1, 255), (1, 255), (2, 255), (2, 255)],
            }),
            SessionEvent::ConvertRune(benilla_protocol::messages::ConvertRune { rune: 1, kind: 3 }),
            SessionEvent::AddRunePower { mask: 0x2 },
        ],
        2,
    );
    let events = &[
        "RUNE_POWER_UPDATE",
        "RUNE_TYPE_UPDATE",
        "ACTIONBAR_UPDATE_COOLDOWN",
    ];
    let verbs = &["rune2", "rune2dur", "rune2ready"];
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "RUNE_POWER_UPDATE 1 false | rune2=1 rune2dur=10 rune2ready=true",
            "RUNE_POWER_UPDATE 2 false | rune2=1 rune2dur=10 rune2ready=false",
            "RUNE_POWER_UPDATE 3 false | rune2=1 rune2dur=10 rune2ready=false",
            "RUNE_POWER_UPDATE 4 false | rune2=1 rune2dur=10 rune2ready=false",
            "RUNE_POWER_UPDATE 5 false | rune2=1 rune2dur=10 rune2ready=false",
            "RUNE_POWER_UPDATE 6 false | rune2=1 rune2dur=10 rune2ready=false",
            "RUNE_TYPE_UPDATE 2 | rune2=4 rune2dur=10 rune2ready=false",
            "ACTIONBAR_UPDATE_COOLDOWN | rune2=4 rune2dur=10 rune2ready=false",
        ]
    );
}

/// The world entry resets the rune table after `PLAYER_ENTERING_WORLD` (`0x5281a6`, then
/// `0x528294` -> `0x5edef0`), so the entry's handlers read the table the packets left, and the
/// verbs after it the game start's.
#[test]
fn the_world_entry_resets_the_runes_after_entering_the_world() {
    let Some(mut rig) = Rig::login(&rune_rates()) else {
        return;
    };
    let convert =
        SessionEvent::ConvertRune(benilla_protocol::messages::ConvertRune { rune: 1, kind: 3 });
    rig.packets(vec![convert, SessionEvent::ObjectDestroyed(ME)], 2);
    let seen = rig.packets(vec![self_create(&rune_rates())], 3);
    assert_eq!(
        pin(&seen, &["PLAYER_ENTERING_WORLD"], &["rune2"]),
        vec!["PLAYER_ENTERING_WORLD | rune2=4"]
    );
    assert_eq!(rig.live_now().line(&["rune2"]), "NOW | rune2=1");
}

/// The totem guid.
const TOTEM: u64 = 0xF130_0000_0000_0050;

fn totem_unit() -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid: TOTEM,
        kind: EntityKind::Unit,
        display_id: None,
        position: [-8949.0, -132.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        fields: ObjectFields::from_pairs(&[
            (FIELD_UNIT_HEALTH, 5),
            (FIELD_UNIT_MAXHEALTH, 5),
            (FIELD_UNIT_LEVEL, 80),
        ])
        .into_created(ObjectType::Unit),
    }
}

/// `SMSG_TOTEM_CREATED` stores its slot silently (`0x526d4c`); the totem unit's create announces
/// it (`0x740140`), and its destroy's disable sends, clears and announces it (`0x73574a`), each
/// in its handler's turn. The verbs read the table the handler left.
#[test]
fn totem_events_fire_from_the_unit_create_and_disable() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let created = SessionEvent::TotemCreated(benilla_protocol::messages::TotemCreated {
        slot: 0,
        guid: TOTEM,
        duration_ms: 60_000,
        spell_id: 3599,
    });
    let summoned = rig.packets(vec![created, totem_unit()], 2);
    let gone = rig.packets(vec![SessionEvent::ObjectDestroyed(TOTEM)], 2);
    assert_eq!(
        pin(
            &summoned,
            &["PLAYER_TOTEM_UPDATE"],
            &["totem1", "totem1name"]
        ),
        vec!["PLAYER_TOTEM_UPDATE 1 | totem1=true totem1name=nil"]
    );
    let verbs = &["totem1", "totem1left"];
    assert_eq!(
        pin(&gone, &["PLAYER_TOTEM_UPDATE"], verbs),
        vec!["PLAYER_TOTEM_UPDATE 1 | totem1=false totem1left=0"]
    );
}

/// `DestroyTotem` sends, clears and announces inside the call (`0x51d562` -> `0x5197d0`): the
/// same chunk reads the slot empty, and the event has fired before the verb returned.
#[test]
fn destroy_totem_acts_inside_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let created = SessionEvent::TotemCreated(benilla_protocol::messages::TotemCreated {
        slot: 2,
        guid: TOTEM,
        duration_ms: 60_000,
        spell_id: 3599,
    });
    rig.packets(vec![created], 2);
    let answers = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<(bool, usize, bool)>(
            "local before = (GetTotemInfo(3)) DestroyTotem(3) \
             local fired = 0 for _, l in ipairs(CHARZ_LOG) do \
               if l:find('^PLAYER_TOTEM_UPDATE') then fired = fired + 1 end end \
             return before, fired, (GetTotemInfo(3))",
        )
    })
    .expect("a VM")
    .expect("the chunk runs");
    assert_eq!(answers, (true, 1, false));
}

/// Our attack start and stop fire `PLAYER_ENTER_COMBAT` and `PLAYER_LEAVE_COMBAT` from their
/// handlers (`0x756897`, `0x756b86`), so a flags update between them fires its `UNIT_FLAGS`
/// between them, in wire order. The flags field's type handler runs the active player's regen edge
/// (`0x73c36f` -> `0x728fc5` -> `0x524600`) ahead of its script watch (`0x4d5661` before
/// `0x4d567b`), so `PLAYER_REGEN_DISABLED` comes before `UNIT_FLAGS`.
#[test]
fn attack_start_and_stop_fire_from_their_handlers_in_wire_order() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    const MOB: u64 = 0xF130_0000_0000_0099;
    let seen = rig.packets(
        vec![
            SessionEvent::AttackStart {
                attacker: ME,
                victim: MOB,
            },
            flags(crate::player::UNIT_FLAG_IN_COMBAT),
            SessionEvent::AttackStop {
                attacker: ME,
                victim: MOB,
                face_victim: false,
            },
        ],
        3,
    );
    let events = &[
        "PLAYER_ENTER_COMBAT",
        "PLAYER_LEAVE_COMBAT",
        "UNIT_FLAGS",
        "PLAYER_REGEN_DISABLED",
    ];
    assert_eq!(
        pin(&seen, events, &["combat"]),
        vec![
            "PLAYER_ENTER_COMBAT | combat=nil",
            "PLAYER_REGEN_DISABLED | combat=1",
            "UNIT_FLAGS player | combat=1",
            "PLAYER_LEAVE_COMBAT | combat=1",
        ]
    );
}

/// A cast's edges apply in their handlers and fire there, in wire order: `SMSG_SPELL_START` opens
/// our cast and fires `UNIT_SPELLCAST_START` with it already readable (`0x805409`), and
/// `SMSG_SPELL_GO` fires `SUCCEEDED` with the cast still running, then `STOP` with it gone
/// (`0x7fecc0`, `0x7fee38`); a flags update between them fires between them.
#[test]
fn cast_bar_events_fire_from_the_spell_handlers_in_wire_order() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    const FIREBALL: u32 = 133;
    let start = SessionEvent::SpellStart {
        caster: ME,
        cast_count: 4,
        spell_id: FIREBALL,
        cast_flags: 0,
        cast_time_ms: 1500,
        target: None,
        target_mask: 0,
        power: None,
        ammo_display_id: None,
        immunities: None,
    };
    let go = SessionEvent::SpellGo {
        caster: ME,
        cast_count: 4,
        spell_id: FIREBALL,
        cast_flags: 0,
        server_time: 0,
        hits: vec![],
        misses: vec![],
        reflects: vec![],
        target: None,
        go_target: None,
        target_mask: 0,
        src: None,
        dest: None,
        power: None,
        ammo: None,
        item_caster: None,
        trajectory: None,
        dest_counter: 0,
        points: vec![],
    };
    let seen = rig.packets(
        vec![start, flags(crate::player::UNIT_FLAG_IN_COMBAT), go],
        2,
    );
    let events = &[
        "UNIT_SPELLCAST_START",
        "UNIT_FLAGS",
        "UNIT_SPELLCAST_SUCCEEDED",
        "UNIT_SPELLCAST_STOP",
    ];
    assert_eq!(
        pin(&seen, events, &["casting", "castid"]),
        vec![
            "UNIT_SPELLCAST_START player Fireball Rank 1 4 | casting=Fireball castid=4",
            "UNIT_FLAGS player | casting=Fireball castid=4",
            "UNIT_SPELLCAST_SUCCEEDED player Fireball Rank 1 4 | casting=Fireball castid=4",
            "UNIT_SPELLCAST_STOP player Fireball Rank 1 4 | casting=nil castid=nil",
        ]
    );
}

/// A cast's log entries fire inside the cast's handlers behind its unit events: the start's
/// `UNIT_SPELLCAST_START` (`0x806961` -> `0x8054b8`) before its `SPELL_CAST_START` (`0x8069e0`),
/// and the go's `UNIT_SPELLCAST_SUCCEEDED` (`0x80e763`) before its `SPELL_CAST_SUCCESS`
/// (`0x80ec6c`), each before the next packet's events.
#[test]
fn a_casts_log_entries_fire_behind_its_unit_events() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    const FIREBALL: u32 = 133;
    const RENEW: u32 = 139;
    let start = SessionEvent::SpellStart {
        caster: ME,
        cast_count: 4,
        spell_id: FIREBALL,
        cast_flags: 0,
        cast_time_ms: 1500,
        target: None,
        target_mask: 0,
        power: None,
        ammo_display_id: None,
        immunities: None,
    };
    let go = SessionEvent::SpellGo {
        caster: ME,
        cast_count: 5,
        spell_id: RENEW,
        cast_flags: 0,
        server_time: 0,
        hits: vec![ME],
        misses: vec![],
        reflects: vec![],
        target: Some(ME),
        go_target: None,
        target_mask: 0x2,
        src: None,
        dest: None,
        power: None,
        ammo: None,
        item_caster: None,
        trajectory: None,
        dest_counter: 0,
        points: vec![],
    };
    let seen = rig.packets(vec![start, control(false), go, control(true)], 2);
    let events = &[
        "UNIT_SPELLCAST_START",
        "UNIT_SPELLCAST_SUCCEEDED",
        "PLAYER_CONTROL_LOST",
        "PLAYER_CONTROL_GAINED",
    ];
    assert_eq!(
        log_pin(&seen, events, &["clnum"]),
        vec![
            "UNIT_SPELLCAST_START player Fireball Rank 1 4 | clnum=0",
            "COMBAT_LOG_EVENT_UNFILTERED SPELL_CAST_START nil 133 | clnum=1",
            "PLAYER_CONTROL_LOST | clnum=1",
            "UNIT_SPELLCAST_SUCCEEDED player Renew Rank 1 5 | clnum=1",
            "COMBAT_LOG_EVENT_UNFILTERED SPELL_CAST_SUCCESS Probesix 139 | clnum=2",
            "PLAYER_CONTROL_GAINED | clnum=2",
        ]
    );
}

/// A go whose dest lies on a transport not here ends at the pending cast's release (`0x80e647` ->
/// `0x80e66e`): it jumps past the end and the log block, so nothing logs.
#[test]
fn a_go_on_a_transport_not_here_logs_nothing() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    const RENEW: u32 = 139;
    let go = |dest| SessionEvent::SpellGo {
        caster: ME,
        cast_count: 0,
        spell_id: RENEW,
        cast_flags: 0,
        server_time: 0,
        hits: vec![ME],
        misses: vec![],
        reflects: vec![],
        target: Some(ME),
        go_target: None,
        target_mask: 0x40,
        src: None,
        dest,
        power: None,
        ammo: None,
        item_caster: None,
        trajectory: None,
        dest_counter: 0,
        points: vec![],
    };
    const NO_TRANSPORT: u64 = 0x1FC0_0000_0000_0099;
    let seen = rig.packets(
        vec![go(Some(([0.0; 3], NO_TRANSPORT))), go(Some(([0.0; 3], 0)))],
        2,
    );
    assert_eq!(
        log_pin(&seen, &["UNIT_SPELLCAST_SUCCEEDED"], &["clnum"]),
        vec![
            "UNIT_SPELLCAST_SUCCEEDED player Renew Rank 1 0 | clnum=0",
            "COMBAT_LOG_EVENT_UNFILTERED SPELL_CAST_SUCCESS Probesix 139 | clnum=1",
        ]
    );
}

/// The requirement state is the active player's, read at the call: a level update's own events read the new level's green band (`0x5e28a1`) with no frame between.
#[test]
fn a_level_update_reads_the_new_level_in_its_own_events() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER, (FIELD_UNIT_LEVEL, 1)]) else {
        return;
    };
    let seen = rig.packets(vec![self_values(&[(FIELD_UNIT_LEVEL, 40)])], 2);
    assert_eq!(
        pin(&seen, &["UNIT_LEVEL", "PLAYER_LEVEL_UP"], &["greenrange"]),
        vec!["UNIT_LEVEL player | greenrange=8"]
    );
}

/// The currency list is built at 12340's triggers and its events fire from their handlers: the world entry's (`0x528299`) after `UPDATE_FACTION` (`0x528208`); the known-currencies watch's `KNOWN_CURRENCY_TYPES_UPDATE` (`0x6e5401` -> `0x5b0640`) with the row's record asked; that record's landing (`0x5b0260` -> `0x5b0660`); a token slot's (`0x5d991f`) and our token's count (`0x707832`), each read at its own event.
#[test]
fn currency_triggers_build_the_list_and_fire_from_their_handlers() {
    use benilla_protocol::field::{
        FIELD_ITEM_OWNER, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_CURRENCY_TOKEN_SLOT_1, FIELD_PLAYER_KNOWN_CURRENCIES,
    };
    const BADGE: u32 = 29434;
    const BADGE_GUID: u64 = 0x4000_0000_0000_0300;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let login = fired(
        &rig.take(),
        &[
            "PLAYER_ENTERING_WORLD",
            "UPDATE_FACTION",
            "CURRENCY_DISPLAY_UPDATE",
        ],
    );
    assert_eq!(
        login,
        [
            "PLAYER_ENTERING_WORLD",
            "UPDATE_FACTION",
            "UPDATE_FACTION",
            "CURRENCY_DISPLAY_UPDATE"
        ],
        "the faction list's world entry raises at its fold's sort and at its own sort (`0x5d2e0f`, `0x5d2e17` -> `0x5d1bfa`)"
    );
    let bit = rig
        .app
        .world()
        .resource::<crate::windows::currency::Currencies>()
        .0
        .types
        .iter()
        .find(|t| t.item_id == BADGE)
        .map(|t| t.bit_index)
        .expect("the badge's row");
    let known = 1u64 << (bit - 1);
    let events = &["KNOWN_CURRENCY_TYPES_UPDATE", "CURRENCY_DISPLAY_UPDATE"];
    let verbs = &["cursize", "cur2"];
    let seen = rig.packets(
        vec![self_values(&[
            (FIELD_PLAYER_KNOWN_CURRENCIES, known as u32),
            (FIELD_PLAYER_KNOWN_CURRENCIES + 1, (known >> 32) as u32),
        ])],
        2,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        ["KNOWN_CURRENCY_TYPES_UPDATE | cursize=2 cur2=nilx0"],
        "one watch for the pair; the record is not cached yet"
    );
    let mut badge = crate::items::test_template("Badge of Justice");
    badge.class = 10;
    let seen = rig.packets(
        vec![SessionEvent::ItemTemplate {
            entry: BADGE,
            info: Some(Box::new(badge)),
        }],
        2,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        ["CURRENCY_DISPLAY_UPDATE | cursize=2 cur2=Badge of Justicex0"]
    );
    let seen = rig.packets(
        vec![
            SessionEvent::ItemCreate {
                guid: BADGE_GUID,
                container: false,
                fields: ObjectFields::from_pairs(&[
                    (FIELD_OBJECT_ENTRY, BADGE),
                    (FIELD_ITEM_OWNER, ME as u32),
                    (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
                    (FIELD_ITEM_STACK_COUNT, 5),
                ])
                .into_created(ObjectType::Item),
            },
            self_values(&[
                (FIELD_PLAYER_CURRENCY_TOKEN_SLOT_1, BADGE_GUID as u32),
                (
                    FIELD_PLAYER_CURRENCY_TOKEN_SLOT_1 + 1,
                    (BADGE_GUID >> 32) as u32,
                ),
            ]),
        ],
        2,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        ["CURRENCY_DISPLAY_UPDATE | cursize=2 cur2=Badge of Justicex5"],
        "one watch for the slot's two words"
    );
    // The token slot's watch updates our contents before the currency leg (`0x5d98e3`, `0x5d991f`).
    assert_eq!(
        fired(&seen, &["BAG_UPDATE", "CURRENCY_DISPLAY_UPDATE"]),
        [
            "BAG_UPDATE",
            "BAG_UPDATE",
            "BAG_UPDATE",
            "CURRENCY_DISPLAY_UPDATE"
        ]
    );
    let seen = rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: BADGE_GUID,
            fields: ObjectFields::from_pairs(&[(FIELD_ITEM_STACK_COUNT, 7)]),
        }],
        2,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        ["CURRENCY_DISPLAY_UPDATE | cursize=2 cur2=Badge of Justicex7"]
    );
    // One update moving a packed token's count and enchants: the count handler's currency leg fires before the enchant handler runs (`0x707832`, `0x708bd0`), each handler's `BAG_UPDATE`s, our backpack, keyring and tokens (`0x5d7098`-`0x5d70ba`), in its turn (`0x707805`, `0x707fe4`).
    const PACKED: u64 = 0x4000_0000_0000_0302;
    let slot2 = benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1 + 2;
    rig.packets(
        vec![
            SessionEvent::ItemCreate {
                guid: PACKED,
                container: false,
                fields: ObjectFields::from_pairs(&[
                    (FIELD_OBJECT_ENTRY, BADGE),
                    (FIELD_ITEM_OWNER, ME as u32),
                    (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
                    (benilla_protocol::field::FIELD_ITEM_CONTAINED, ME as u32),
                    (
                        benilla_protocol::field::FIELD_ITEM_CONTAINED + 1,
                        (ME >> 32) as u32,
                    ),
                    (FIELD_ITEM_STACK_COUNT, 1),
                ])
                .into_created(ObjectType::Item),
            },
            self_values(&[(slot2, PACKED as u32), (slot2 + 1, (PACKED >> 32) as u32)]),
        ],
        2,
    );
    let seen = rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: PACKED,
            fields: ObjectFields::from_pairs(&[
                (FIELD_ITEM_STACK_COUNT, 2),
                (benilla_protocol::field::FIELD_ITEM_ENCHANTMENT_1_1, 1),
            ]),
        }],
        2,
    );
    assert_eq!(
        fired(&seen, &["BAG_UPDATE", "CURRENCY_DISPLAY_UPDATE"]),
        [
            "BAG_UPDATE",
            "BAG_UPDATE",
            "BAG_UPDATE",
            "CURRENCY_DISPLAY_UPDATE",
            "BAG_UPDATE",
            "BAG_UPDATE",
            "BAG_UPDATE"
        ]
    );
    // A pack slot's leg reads the old item's class inside the field handler, before the same frame's destroy of it (`0x5d97fd`).
    const LOOSE: u64 = 0x4000_0000_0000_0301;
    let pack = benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1;
    rig.packets(
        vec![
            SessionEvent::ItemCreate {
                guid: LOOSE,
                container: false,
                fields: ObjectFields::from_pairs(&[
                    (FIELD_OBJECT_ENTRY, BADGE),
                    (FIELD_ITEM_STACK_COUNT, 1),
                ])
                .into_created(ObjectType::Item),
            },
            self_values(&[(pack, LOOSE as u32), (pack + 1, (LOOSE >> 32) as u32)]),
        ],
        2,
    );
    let seen = rig.packets(
        vec![
            self_values(&[(pack, 0), (pack + 1, 0)]),
            SessionEvent::ObjectDestroyed(LOOSE),
        ],
        2,
    );
    assert_eq!(
        fired(&seen, &["CURRENCY_DISPLAY_UPDATE"]),
        ["CURRENCY_DISPLAY_UPDATE"],
        "the old item is still held when its slot's handler runs"
    );
}

/// A verb's lock is the item's own bit, written through the lent view: the pickup locks (`0x5d822f`), the delete's clear unlocks (`0x522429`) and the delete locks again (`0x52244a`), each edge read at its event, and the send adds none.
#[test]
fn a_delete_locks_the_item_again_in_the_item_store() {
    use benilla_protocol::field::{
        FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_PACK_SLOT_1,
    };
    const ARROWS: u64 = 0x4000_0000_0000_0400;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let pairs = [
        (FIELD_OBJECT_ENTRY, 2512),
        (FIELD_ITEM_OWNER, ME as u32),
        (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
        (FIELD_ITEM_CONTAINED, ME as u32),
        (FIELD_ITEM_CONTAINED + 1, (ME >> 32) as u32),
        (FIELD_ITEM_STACK_COUNT, 20),
    ];
    rig.packets(
        vec![
            SessionEvent::ItemCreate {
                guid: ARROWS,
                container: false,
                fields: ObjectFields::from_pairs(&pairs).into_created(ObjectType::Item),
            },
            self_values(&[
                (FIELD_PLAYER_PACK_SLOT_1, ARROWS as u32),
                (FIELD_PLAYER_PACK_SLOT_1 + 1, (ARROWS >> 32) as u32),
            ]),
        ],
        2,
    );
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("PickupContainerItem(0, 1) DeleteCursorItem()")
    })
    .expect("a VM")
    .expect("the delete runs");
    let seen = rig.packets(Vec::new(), 2);
    assert_eq!(
        pin(
            &seen,
            &["ITEM_LOCK_CHANGED", "ITEM_LOCKED", "ITEM_UNLOCKED"],
            &["lock01"]
        ),
        [
            "ITEM_LOCK_CHANGED 0 1 | lock01=1",
            "ITEM_LOCKED 0 1 | lock01=1",
            "ITEM_LOCK_CHANGED 0 1 | lock01=nil",
            "ITEM_UNLOCKED 0 1 | lock01=nil",
            "ITEM_LOCK_CHANGED 0 1 | lock01=1",
            "ITEM_LOCKED 0 1 | lock01=1",
        ]
    );
    assert!(rig
        .app
        .world()
        .resource::<crate::items::pending_item_ops::PendingItemOps>()
        .is_locked(ARROWS));
}

/// The bag watches fire from the update's handler in field order, each read at its own event: a pack slot's watch (`0x5d9790`) unlocks the moved item (`0x5d9863`) before our `BAG_UPDATE`s (`0x5d98e3` -> `0x5d7070`); a bag slot's inventory watch (`0x6dedd0`) runs ahead of the containers' (`0x5d9b40`), whose refresh closes the old bag before the new one's update (`0x5d9a87`, `0x5d9b16`); a vault or bank-bag slot fires its bank slot (`0x6deed6`).
#[test]
fn the_bag_watches_fire_from_the_update_in_field_order() {
    use benilla_protocol::field::{
        FIELD_CONTAINER_NUM_SLOTS, FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER, FIELD_ITEM_STACK_COUNT,
        FIELD_OBJECT_ENTRY, FIELD_PLAYER_BANK_BAG_SLOT_1, FIELD_PLAYER_BANK_SLOT_1,
        FIELD_PLAYER_INV_SLOT_HEAD, FIELD_PLAYER_PACK_SLOT_1,
    };
    const ARROWS: u64 = 0x4000_0000_0000_0400;
    const POUCH: u64 = 0x4000_0000_0000_0401;
    const SACK: u64 = 0x4000_0000_0000_0402;
    const STONE: u64 = 0x4000_0000_0000_0403;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let item = |guid: u64, entry: u32, slots: Option<u32>| {
        let mut pairs = vec![
            (FIELD_OBJECT_ENTRY, entry),
            (FIELD_ITEM_OWNER, ME as u32),
            (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
            (FIELD_ITEM_CONTAINED, ME as u32),
            (FIELD_ITEM_CONTAINED + 1, (ME >> 32) as u32),
            (FIELD_ITEM_STACK_COUNT, 20),
        ];
        if let Some(n) = slots {
            pairs.push((FIELD_CONTAINER_NUM_SLOTS, n));
        }
        let kind = if slots.is_some() {
            ObjectType::Container
        } else {
            ObjectType::Item
        };
        SessionEvent::ItemCreate {
            guid,
            container: slots.is_some(),
            fields: ObjectFields::from_pairs(&pairs).into_created(kind),
        }
    };
    let slot = |field: u16, guid: u64| [(field, guid as u32), (field + 1, (guid >> 32) as u32)];
    let events = &[
        "BAG_UPDATE",
        "BAG_CLOSED",
        "ITEM_LOCK_CHANGED",
        "PLAYERBANKSLOTS_CHANGED",
    ];
    let verbs = &["free0", "cnt01", "lock01", "slots1"];

    let seen = rig.packets(
        vec![
            item(ARROWS, 2512, None),
            self_values(&slot(FIELD_PLAYER_PACK_SLOT_1, ARROWS)),
        ],
        2,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        [
            "BAG_UPDATE 0 | free0=15 cnt01=20 lock01=nil slots1=0",
            "BAG_UPDATE -2 | free0=15 cnt01=20 lock01=nil slots1=0",
            "BAG_UPDATE -4 | free0=15 cnt01=20 lock01=nil slots1=0",
        ],
        "a pack slot's watch, read at its event"
    );

    // The pickup locks the item (`0x5d822f`); the put-down's clear leaves it locked and signals no unlock (`0x6dfc0d`), and the send locks nothing more.
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("PickupContainerItem(0, 1) PickupContainerItem(0, 2)")
    })
    .expect("a VM")
    .expect("the move runs");
    let seen = rig.packets(Vec::new(), 2);
    let lock_events = &["ITEM_LOCK_CHANGED", "ITEM_LOCKED", "ITEM_UNLOCKED"];
    let locks = pin(&seen, lock_events, &["lock01"]);
    assert_eq!(
        locks,
        [
            "ITEM_LOCK_CHANGED 0 1 | lock01=1",
            "ITEM_LOCKED 0 1 | lock01=1"
        ],
        "one lock edge, read locked at its events"
    );
    // Slot 1's watch unlocks its new item, none (`0x5d9863` -> `0x513770`), then our updates; slot 2's unlocks the arrows at their new place, then ours again.
    let mut words = slot(FIELD_PLAYER_PACK_SLOT_1, 0).to_vec();
    words.extend(slot(FIELD_PLAYER_PACK_SLOT_1 + 2, ARROWS));
    let seen = rig.packets(vec![self_values(&words)], 2);
    let moved: Vec<&str> = events.iter().chain(lock_events).copied().collect();
    assert_eq!(
        pin(&seen, &moved, &["free0", "lock02"]),
        [
            "BAG_UPDATE 0 | free0=15 lock02=1",
            "BAG_UPDATE -2 | free0=15 lock02=1",
            "BAG_UPDATE -4 | free0=15 lock02=1",
            "ITEM_LOCK_CHANGED 0 2 | free0=15 lock02=nil",
            "ITEM_UNLOCKED 0 2 | free0=15 lock02=nil",
            "BAG_UPDATE 0 | free0=15 lock02=nil",
            "BAG_UPDATE -2 | free0=15 lock02=nil",
            "BAG_UPDATE -4 | free0=15 lock02=nil",
        ],
        "no event for the emptied slot; the arrows unlock where they landed"
    );

    // A bag in the first bag slot, then another over it.
    let bag_slot = FIELD_PLAYER_INV_SLOT_HEAD + 2 * 19;
    let seen = rig.packets(
        vec![
            item(POUCH, 828, Some(6)),
            self_values(&slot(bag_slot, POUCH)),
        ],
        2,
    );
    assert_eq!(
        pin(&seen, events, &["slots1"]),
        [
            "BAG_UPDATE 0 | slots1=0",
            "BAG_UPDATE -2 | slots1=0",
            "BAG_UPDATE -4 | slots1=0",
            "BAG_UPDATE 1 | slots1=6",
        ],
        "our contents update before the refresh watches the new bag (0x5d9bf9, 0x5d9bfe)"
    );
    let seen = rig.packets(
        vec![
            item(SACK, 4496, Some(8)),
            self_values(&slot(bag_slot, SACK)),
        ],
        2,
    );
    assert_eq!(
        pin(&seen, events, &["slots1"]),
        [
            "BAG_UPDATE 0 | slots1=6",
            "BAG_UPDATE -2 | slots1=6",
            "BAG_UPDATE -4 | slots1=6",
            "BAG_CLOSED 1 | slots1=6",
            "BAG_UPDATE 1 | slots1=8",
        ]
    );

    // The vault's first slot, then the first bank-bag slot.
    let seen = rig.packets(
        vec![
            item(STONE, 6948, None),
            self_values(&slot(FIELD_PLAYER_BANK_SLOT_1, STONE)),
        ],
        2,
    );
    assert_eq!(pin(&seen, events, &[]), ["PLAYERBANKSLOTS_CHANGED 1"]);
    let seen = rig.packets(
        vec![self_values(&slot(FIELD_PLAYER_BANK_BAG_SLOT_1, POUCH))],
        2,
    );
    assert_eq!(
        pin(&seen, events, &[]),
        [
            "PLAYERBANKSLOTS_CHANGED 29",
            "BAG_UPDATE 0",
            "BAG_UPDATE -2",
            "BAG_UPDATE -4",
            "BAG_UPDATE 5",
        ]
    );
}

/// A create for a held item skips its movement block (`0x4d6c4d`) and runs the field handlers on its fields (`0x4d64be` -> `0x4d5550`): a larger stack runs the count watch (`0x707720`), whose container leg fires the bag's `BAG_UPDATE` (`0x707805` -> `0x5d7070`), read at its event; an unchanged count runs no watch.
#[test]
fn a_held_items_re_create_runs_its_count_watch() {
    use benilla_protocol::field::{
        FIELD_CONTAINER_NUM_SLOTS, FIELD_CONTAINER_SLOT_1, FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER,
        FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY, FIELD_PLAYER_INV_SLOT_HEAD,
    };
    const ARROWS: u64 = 0x4000_0000_0000_0410;
    const POUCH: u64 = 0x4000_0000_0000_0411;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let arrows = |count: u32| SessionEvent::ItemCreate {
        guid: ARROWS,
        container: false,
        fields: ObjectFields::from_pairs(&[
            (FIELD_OBJECT_ENTRY, 2512),
            (FIELD_ITEM_OWNER, ME as u32),
            (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
            (FIELD_ITEM_CONTAINED, POUCH as u32),
            (FIELD_ITEM_CONTAINED + 1, (POUCH >> 32) as u32),
            (FIELD_ITEM_STACK_COUNT, count),
        ])
        .into_created(ObjectType::Item),
    };
    let bag_slot = FIELD_PLAYER_INV_SLOT_HEAD + 2 * 19;
    rig.packets(
        vec![
            arrows(1),
            SessionEvent::ItemCreate {
                guid: POUCH,
                container: true,
                fields: ObjectFields::from_pairs(&[
                    (FIELD_OBJECT_ENTRY, 828),
                    (FIELD_ITEM_OWNER, ME as u32),
                    (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
                    (FIELD_ITEM_CONTAINED, ME as u32),
                    (FIELD_ITEM_CONTAINED + 1, (ME >> 32) as u32),
                    (FIELD_ITEM_STACK_COUNT, 1),
                    (FIELD_CONTAINER_NUM_SLOTS, 6),
                    (FIELD_CONTAINER_SLOT_1, ARROWS as u32),
                    (FIELD_CONTAINER_SLOT_1 + 1, (ARROWS >> 32) as u32),
                ])
                .into_created(ObjectType::Container),
            },
            self_values(&[
                (bag_slot, POUCH as u32),
                (bag_slot + 1, (POUCH >> 32) as u32),
            ]),
        ],
        2,
    );
    let events = &["BAG_UPDATE"];
    let verbs = &["cnt11"];
    let seen = rig.packets(vec![arrows(2)], 2);
    assert_eq!(
        pin(&seen, events, verbs),
        ["BAG_UPDATE 1 | cnt11=2"],
        "the count watch's container leg, read at its event"
    );
    let seen = rig.packets(vec![arrows(2)], 2);
    assert_eq!(
        pin(&seen, events, verbs),
        Vec::<String>::new(),
        "an unchanged count runs no watch"
    );
}

/// An item set's tooltip block reads its row and the members' names at the call (`0x62ba3e`): an unanswered name is asked and the tooltip waits on it, and the name's answer renders the tooltip again from the handler (`0x62ba29`).
#[test]
fn an_item_sets_block_reads_its_row_and_names_at_the_call() {
    const SET: u32 = 161;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (set_name, members) = {
        let sets = rig
            .app
            .world()
            .resource::<crate::windows::items::ItemSets>();
        let row = sets.0.set(SET).expect("ItemSet.dbc's row 161");
        (row.name.clone(), row.items.clone())
    };
    let piece = members[0];
    let mut info = crate::items::test_template("Set Piece");
    info.item_set = SET;
    rig.packets(
        vec![SessionEvent::ItemTemplate {
            entry: piece,
            info: Some(Box::new(info)),
        }],
        2,
    );
    let read = |rig: &mut Rig| -> String {
        rig.app
            .world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .eval(
                "local t = {} for i = 1, GameTooltip:NumLines() do                  t[#t + 1] = _G['GameTooltipTextLeft' .. i]:GetText() or '' end                  return table.concat(t, '|')",
            )
            .expect("the tooltip's lines")
    };
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(&format!(
            "GameTooltip:SetOwner(UIParent, 'ANCHOR_NONE') GameTooltip:SetHyperlink('item:{piece}')"
        ))
    })
    .expect("a VM")
    .expect("the hover runs");
    let before = read(&mut rig);
    assert!(before.contains(&set_name), "the set's row read: {before}");
    assert!(!before.contains("Second Piece"), "{before}");
    let seen = rig.packets(
        vec![SessionEvent::ItemName {
            entry: members[1],
            name: Some(("Second Piece".into(), 5)),
        }],
        2,
    );
    let _ = seen;
    let after = read(&mut rig);
    assert!(
        after.contains("Second Piece"),
        "the name's answer renders the block again: {after}"
    );
}

/// The inventory watch runs on the worn slots too (`0x6e51c5`-`0x6e51fb`): an equipped item unlocks at its new slot (`0x6dee39`) before the slot's `PLAYER_EQUIPMENT_CHANGED` (`0x6deea2`), an emptied slot fires it with the slot alone (`0x6dee81`); an owned item's entry change drops the old record (`0x7079bb`) and fires its container's `BAG_UPDATE` from the record callback, at once when cached (`0x707a07` -> `0x707949`), else when the record lands.
#[test]
fn a_worn_slot_and_an_entry_change_run_their_watches() {
    use crate::items::pending_item_ops::PendingItemOps;
    use benilla_protocol::field::{
        FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_INV_SLOT_HEAD, FIELD_PLAYER_PACK_SLOT_1,
    };
    const SWORD: u64 = 0x4000_0000_0000_0600;
    const STONE: u64 = 0x4000_0000_0000_0601;
    const SWORD_ENTRY: u32 = 25;
    const OLD: u32 = 6948;
    const CACHED: u32 = 4496;
    const ASKED: u32 = 2589;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        [
            (SWORD_ENTRY, "Worn Shortsword"),
            (OLD, "Hearthstone"),
            (CACHED, "Small Brown Pouch"),
        ]
        .into_iter()
        .map(|(entry, name)| SessionEvent::ItemTemplate {
            entry,
            info: Some(Box::new(crate::items::test_template(name))),
        })
        .collect(),
        2,
    );
    let pair = |field: u16, guid: u64| [(field, guid as u32), (field + 1, (guid >> 32) as u32)];
    let item = |guid: u64, entry: u32| {
        let mut pairs = vec![(FIELD_OBJECT_ENTRY, entry), (FIELD_ITEM_STACK_COUNT, 1)];
        pairs.extend(pair(FIELD_ITEM_OWNER, ME));
        pairs.extend(pair(FIELD_ITEM_CONTAINED, ME));
        SessionEvent::ItemCreate {
            guid,
            container: false,
            fields: ObjectFields::from_pairs(&pairs).into_created(ObjectType::Item),
        }
    };
    let main_hand = FIELD_PLAYER_INV_SLOT_HEAD + 2 * 15;
    rig.packets(
        vec![
            item(SWORD, SWORD_ENTRY),
            item(STONE, OLD),
            self_values(&pair(FIELD_PLAYER_PACK_SLOT_1, SWORD)),
            self_values(&pair(FIELD_PLAYER_PACK_SLOT_1 + 2, STONE)),
        ],
        2,
    );
    rig.app
        .world_mut()
        .resource_mut::<PendingItemOps>()
        .lock(SWORD);
    let events = &[
        "ITEM_LOCK_CHANGED",
        "ITEM_UNLOCKED",
        "PLAYER_EQUIPMENT_CHANGED",
        "BAG_UPDATE",
    ];
    let mut words = pair(FIELD_PLAYER_INV_SLOT_HEAD + 2 * 15, SWORD).to_vec();
    words.extend(pair(FIELD_PLAYER_PACK_SLOT_1, 0));
    let seen = rig.packets(vec![self_values(&words)], 2);
    assert_eq!(
        pin(&seen, events, &[]),
        [
            "ITEM_LOCK_CHANGED 16",
            "ITEM_UNLOCKED 16",
            "PLAYER_EQUIPMENT_CHANGED 16 1",
            "BAG_UPDATE 0",
            "BAG_UPDATE -2",
            "BAG_UPDATE -4",
        ],
        "the worn slot's watch runs first, in field order, and unlocks the item it now holds"
    );
    assert!(
        !rig.app
            .world()
            .resource::<PendingItemOps>()
            .is_locked(SWORD),
        "the equipped item is unlocked"
    );
    let seen = rig.packets(vec![self_values(&pair(main_hand, 0))], 2);
    assert_eq!(pin(&seen, events, &[]), ["PLAYER_EQUIPMENT_CHANGED 16"]);

    // An entry change to a cached record: the callback at once, then the queued quest update.
    let entry_events = &["BAG_UPDATE", "PLAYERBANKSLOTS_CHANGED", "QUEST_LOG_UPDATE"];
    let seen = rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: STONE,
            fields: ObjectFields::from_pairs(&[(FIELD_OBJECT_ENTRY, CACHED)]),
        }],
        2,
    );
    assert_eq!(
        pin(&seen, entry_events, &[]),
        [
            "BAG_UPDATE 0",
            "BAG_UPDATE -2",
            "BAG_UPDATE -4",
            "QUEST_LOG_UPDATE"
        ]
    );
    let items = rig.app.world().resource::<crate::items::Items>();
    assert!(
        items.template_cached(OLD).is_none(),
        "the old record is dropped"
    );
    assert!(items.template_cached(CACHED).is_some());
    // An entry change to an uncached record: the quest update now, the callback when it lands.
    let seen = rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: STONE,
            fields: ObjectFields::from_pairs(&[(FIELD_OBJECT_ENTRY, ASKED)]),
        }],
        2,
    );
    assert_eq!(pin(&seen, entry_events, &[]), ["QUEST_LOG_UPDATE"]);
    let seen = rig.packets(
        vec![SessionEvent::ItemTemplate {
            entry: ASKED,
            info: Some(Box::new(crate::items::test_template("Red Woolen Bag"))),
        }],
        2,
    );
    assert_eq!(
        pin(&seen, &["BAG_UPDATE"], &[]),
        ["BAG_UPDATE 0", "BAG_UPDATE -2", "BAG_UPDATE -4"],
        "the record callback runs when the record lands"
    );
}

/// A watched bag's slot watch runs once per slot field (`0x5d9600`, registered per slot at `0x5d9af8`): a swap inside a bag unlocks each slot's new item before that slot's `BAG_UPDATE`; the count watch unlocks every stack of a stackable kind at its place (`0x7077c1` -> `0x754d90`); the enchant watch unlocks nothing and returns on a charter (`0x707f6b`); `BAG_OPEN` names the container (`0x5d7110`).
#[test]
fn a_bag_slot_count_and_enchant_watch_each_run_their_own_handler() {
    use benilla_protocol::field::{
        FIELD_CONTAINER_NUM_SLOTS, FIELD_CONTAINER_SLOT_1, FIELD_ITEM_CONTAINED,
        FIELD_ITEM_ENCHANTMENT_1_1, FIELD_ITEM_OWNER, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_INV_SLOT_HEAD, FIELD_PLAYER_PACK_SLOT_1,
    };
    const SACK: u64 = 0x4000_0000_0000_0500;
    const CLOTH: u64 = 0x4000_0000_0000_0501;
    const HIDE: u64 = 0x4000_0000_0000_0502;
    const ARROW_A: u64 = 0x4000_0000_0000_0503;
    const ARROW_B: u64 = 0x4000_0000_0000_0504;
    const CHARTER: u64 = 0x4000_0000_0000_0505;
    const ARROW_ENTRY: u32 = 2512;
    const CHARTER_ENTRY: u32 = 5863;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let mut arrows = crate::items::test_template("Rough Arrow");
    arrows.stackable = 200;
    let mut charter = crate::items::test_template("Guild Charter");
    charter.flags = 0x2000;
    rig.packets(
        vec![
            SessionEvent::ItemTemplate {
                entry: ARROW_ENTRY,
                info: Some(Box::new(arrows)),
            },
            SessionEvent::ItemTemplate {
                entry: CHARTER_ENTRY,
                info: Some(Box::new(charter)),
            },
        ],
        2,
    );
    let guid_pair =
        |field: u16, guid: u64| [(field, guid as u32), (field + 1, (guid >> 32) as u32)];
    let item = |guid: u64, entry: u32, inside: u64, extra: &[(u16, u32)]| {
        let mut pairs = vec![(FIELD_OBJECT_ENTRY, entry), (FIELD_ITEM_STACK_COUNT, 20)];
        pairs.extend(guid_pair(FIELD_ITEM_OWNER, ME));
        pairs.extend(guid_pair(FIELD_ITEM_CONTAINED, inside));
        pairs.extend_from_slice(extra);
        let bag = extra.iter().any(|&(f, _)| f == FIELD_CONTAINER_NUM_SLOTS);
        SessionEvent::ItemCreate {
            guid,
            container: bag,
            fields: ObjectFields::from_pairs(&pairs).into_created(if bag {
                ObjectType::Container
            } else {
                ObjectType::Item
            }),
        }
    };
    let lock_events = &[
        "BAG_UPDATE",
        "BAG_OPEN",
        "ITEM_LOCK_CHANGED",
        "ITEM_LOCKED",
        "ITEM_UNLOCKED",
        "PLAYERBANKSLOTS_CHANGED",
    ];
    let mut sack = vec![(FIELD_CONTAINER_NUM_SLOTS, 8)];
    sack.extend(guid_pair(FIELD_CONTAINER_SLOT_1, CLOTH));
    sack.extend(guid_pair(FIELD_CONTAINER_SLOT_1 + 2, HIDE));
    let mut pack = guid_pair(FIELD_PLAYER_INV_SLOT_HEAD + 2 * 19, SACK).to_vec();
    pack.extend(guid_pair(FIELD_PLAYER_PACK_SLOT_1 + 2, ARROW_A));
    pack.extend(guid_pair(FIELD_PLAYER_PACK_SLOT_1 + 4, CHARTER));
    pack.extend(guid_pair(FIELD_PLAYER_PACK_SLOT_1 + 8, ARROW_B));
    rig.packets(
        vec![
            item(SACK, 4496, ME, &sack),
            item(CLOTH, 2589, SACK, &[]),
            item(HIDE, 2318, SACK, &[]),
            item(ARROW_A, ARROW_ENTRY, ME, &[]),
            item(ARROW_B, ARROW_ENTRY, ME, &[]),
            item(CHARTER, CHARTER_ENTRY, ME, &[]),
            self_values(&pack),
        ],
        2,
    );

    // A swap inside the worn bag locks the held item at its pickup and the slot's at the put-down (`0x5d822f`, `0x5d82af`), with no unlock between (`0x6dfc0d`); the bag's two slot fields then run its slot watch twice, each unlocking its own new item.
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("PickupContainerItem(1, 1) PickupContainerItem(1, 2)")
    })
    .expect("a VM")
    .expect("the swap runs");
    let seen = rig.packets(Vec::new(), 2);
    let locks = pin(&seen, lock_events, &["lock11", "lock12"]);
    assert_eq!(
        locks,
        [
            "ITEM_LOCK_CHANGED 1 1 | lock11=1 lock12=nil",
            "ITEM_LOCKED 1 1 | lock11=1 lock12=nil",
            "ITEM_LOCK_CHANGED 1 2 | lock11=1 lock12=1",
            "ITEM_LOCKED 1 2 | lock11=1 lock12=1",
        ]
    );
    let mut swap = guid_pair(FIELD_CONTAINER_SLOT_1, HIDE).to_vec();
    swap.extend(guid_pair(FIELD_CONTAINER_SLOT_1 + 2, CLOTH));
    let seen = rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: SACK,
            fields: ObjectFields::from_pairs(&swap),
        }],
        2,
    );
    assert_eq!(
        pin(&seen, lock_events, &["lock11", "lock12"]),
        [
            "ITEM_LOCK_CHANGED 1 1 | lock11=nil lock12=1",
            "ITEM_UNLOCKED 1 1 | lock11=nil lock12=1",
            "BAG_UPDATE 1 | lock11=nil lock12=1",
            "ITEM_LOCK_CHANGED 1 2 | lock11=nil lock12=nil",
            "ITEM_UNLOCKED 1 2 | lock11=nil lock12=nil",
            "BAG_UPDATE 1 | lock11=nil lock12=nil",
        ],
        "one handler run per slot field, each unlock before its slot's update"
    );

    // A merge locks both arrow stacks; the count watch on one unlocks every stack of the kind in the search's order, each read at its own event.
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("PickupContainerItem(0, 2) PickupContainerItem(0, 5)")
    })
    .expect("a VM")
    .expect("the merge runs");
    rig.packets(Vec::new(), 2);
    let seen = rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: ARROW_B,
            fields: ObjectFields::from_pairs(&[(FIELD_ITEM_STACK_COUNT, 40)]),
        }],
        2,
    );
    assert_eq!(
        pin(&seen, lock_events, &["lock02", "lock05"]),
        [
            "ITEM_LOCK_CHANGED 0 2 | lock02=nil lock05=1",
            "ITEM_UNLOCKED 0 2 | lock02=nil lock05=1",
            "ITEM_LOCK_CHANGED 0 5 | lock02=nil lock05=nil",
            "ITEM_UNLOCKED 0 5 | lock02=nil lock05=nil",
            "BAG_UPDATE 0 | lock02=nil lock05=nil",
            "BAG_UPDATE -2 | lock02=nil lock05=nil",
            "BAG_UPDATE -4 | lock02=nil lock05=nil",
        ]
    );

    // A locked stack's enchant change unlocks nothing and updates its bag; a charter's fires nothing at all.
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("PickupContainerItem(0, 5) PickupContainerItem(0, 7)")
    })
    .expect("a VM")
    .expect("the move runs");
    rig.packets(Vec::new(), 2);
    let seen = rig.packets(
        vec![
            SessionEvent::ObjectValues {
                guid: ARROW_B,
                fields: ObjectFields::from_pairs(&[(FIELD_ITEM_ENCHANTMENT_1_1, 1)]),
            },
            SessionEvent::ObjectValues {
                guid: CHARTER,
                fields: ObjectFields::from_pairs(&[(FIELD_ITEM_ENCHANTMENT_1_1, 1)]),
            },
        ],
        2,
    );
    assert_eq!(
        pin(&seen, lock_events, &["lock05"]),
        [
            "BAG_UPDATE 0 | lock05=1",
            "BAG_UPDATE -2 | lock05=1",
            "BAG_UPDATE -4 | lock05=1",
        ],
        "the stack stays locked; the charter's watch returns before any update"
    );

    // `SMSG_OPEN_CONTAINER`: our own guid is the backpack, the worn bag its id, anything else nothing.
    let seen = rig.packets(
        vec![
            SessionEvent::OpenContainer { item: SACK },
            SessionEvent::OpenContainer { item: ME },
            SessionEvent::OpenContainer { item: CHARTER },
        ],
        2,
    );
    assert_eq!(
        pin(&seen, &["BAG_OPEN"], &["slots1"]),
        ["BAG_OPEN 1 | slots1=8", "BAG_OPEN 0 | slots1=8"]
    );
}

/// A Lua bag index reads the watched-bag array (`0x5d6f20`): a bank bag answers only with a banker set (`0x5d6f34`-`0x5d6f3f`), and during a bank-bag slot's update the inventory watch's `PLAYERBANKSLOTS_CHANGED` (`0x6deed6`) still reads the old bag, as does the refresh's `BAG_CLOSED` (`0x5d9a87`), until the array takes the new one (`0x5d9a96`).
#[test]
fn a_bag_index_reads_the_watched_bag_behind_the_banker_gate() {
    use benilla_protocol::field::{
        FIELD_CONTAINER_NUM_SLOTS, FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_BANK_BAG_SLOT_1,
    };
    const POUCH: u64 = 0x4000_0000_0000_0601;
    const SACK: u64 = 0x4000_0000_0000_0602;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let guid_pair =
        |field: u16, guid: u64| [(field, guid as u32), (field + 1, (guid >> 32) as u32)];
    let bag = |guid: u64, entry: u32, slots: u32| {
        let mut pairs = vec![
            (FIELD_OBJECT_ENTRY, entry),
            (FIELD_CONTAINER_NUM_SLOTS, slots),
        ];
        pairs.extend(guid_pair(FIELD_ITEM_OWNER, ME));
        pairs.extend(guid_pair(FIELD_ITEM_CONTAINED, ME));
        SessionEvent::ItemCreate {
            guid,
            container: true,
            fields: ObjectFields::from_pairs(&pairs).into_created(ObjectType::Container),
        }
    };
    let events = &[
        "PLAYERBANKSLOTS_CHANGED",
        "BAG_CLOSED",
        "BAG_UPDATE",
        "BANKFRAME_OPENED",
    ];
    let verbs = &["slots5"];
    let seen = rig.packets(
        vec![
            bag(POUCH, 828, 6),
            bag(SACK, 4496, 8),
            self_values(&guid_pair(FIELD_PLAYER_BANK_BAG_SLOT_1, POUCH)),
        ],
        2,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        [
            "PLAYERBANKSLOTS_CHANGED 29 | slots5=0",
            "BAG_UPDATE 0 | slots5=0",
            "BAG_UPDATE -2 | slots5=0",
            "BAG_UPDATE -4 | slots5=0",
            "BAG_UPDATE 5 | slots5=0",
        ],
        "no banker: the bank bag answers nothing"
    );
    let seen = rig.packets(
        vec![
            banker_create(0x20000),
            SessionEvent::ShowBank { banker: BANKER },
        ],
        2,
    );
    assert_eq!(
        pin(&seen, events, &["slots5", "name5"]),
        ["BANKFRAME_OPENED | slots5=6 name5=nil"],
        "a banker set: the watched pouch answers; its record is not cached"
    );
    let seen = rig.packets(
        vec![self_values(&guid_pair(FIELD_PLAYER_BANK_BAG_SLOT_1, SACK))],
        2,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        [
            "PLAYERBANKSLOTS_CHANGED 29 | slots5=6",
            "BAG_UPDATE 0 | slots5=6",
            "BAG_UPDATE -2 | slots5=6",
            "BAG_UPDATE -4 | slots5=6",
            "BAG_CLOSED 5 | slots5=6",
            "BAG_UPDATE 5 | slots5=8",
        ],
        "the old bag answers until the refresh takes the new one"
    );
}

/// A refundable purchase's record is asked by the item's post-init, by the merchant list for one held before the player, and answered into the verbs at the call; the result's lines print from its handler (`0x70ae34`, `0x6d1760`, `0x6d1650`, `0x6d9b40`).
#[test]
fn a_refund_record_is_asked_read_at_the_call_and_its_result_prints_in_the_handler() {
    use benilla_protocol::field::{
        FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_PACK_SLOT_1,
    };
    use benilla_protocol::messages::{PurchaseCost, RefundRecord};
    use benilla_session::net::ClientCommand;
    const BADGE_BOUGHT: u32 = 40_001;
    const EARLY: u64 = 0x4000_0000_0000_0500;
    const LATER: u64 = 0x4000_0000_0000_0501;
    let item = |guid: u64| SessionEvent::ItemCreate {
        guid,
        container: false,
        fields: ObjectFields::from_pairs(&[
            (FIELD_OBJECT_ENTRY, BADGE_BOUGHT),
            (FIELD_ITEM_OWNER, ME as u32),
            (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
            (FIELD_ITEM_CONTAINED, ME as u32),
            (FIELD_ITEM_CONTAINED + 1, (ME >> 32) as u32),
            (FIELD_ITEM_STACK_COUNT, 1),
        ])
        .into_created(ObjectType::Item),
    };
    let mut template = crate::items::test_template("Charz Purchase");
    template.flags = 0x1000;
    let template = SessionEvent::ItemTemplate {
        entry: BADGE_BOUGHT,
        info: Some(Box::new(template)),
    };
    let slot = |field: u16, guid: u64| [(field, guid as u32), (field + 1, (guid >> 32) as u32)];
    // An item created ahead of our own create: its post-init has no player to ask for.
    let Some(mut rig) = Rig::login_around(
        vec![template, item(EARLY)],
        &[
            OBJECT_TYPE_PLAYER,
            slot(FIELD_PLAYER_PACK_SLOT_1, EARLY)[0],
            slot(FIELD_PLAYER_PACK_SLOT_1, EARLY)[1],
        ],
        Vec::new(),
    ) else {
        return;
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let asks = |rx: &crossbeam_channel::Receiver<ClientCommand>| -> Vec<u64> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::ItemRefundInfo { item } => Some(item),
                _ => None,
            })
            .collect()
    };
    assert_eq!(rig.now().verbs["refund01"], "nil");

    // The merchant list asks the held purchase without a record, once.
    let list = || SessionEvent::VendorInventory {
        vendor: 0xF130_0000_0000_0042,
        items: Vec::new(),
        error: None,
    };
    rig.packets(vec![list()], 1);
    assert_eq!(
        asks(&rx),
        [EARLY],
        "the list asks the purchase held before the player"
    );
    rig.packets(vec![list()], 1);
    assert!(
        asks(&rx).is_empty(),
        "the pending bit holds the second list"
    );

    // The record reads at the call, the frame its answer lands.
    let record = RefundRecord {
        cost: PurchaseCost {
            honor: 2000,
            ..Default::default()
        },
        played_at_purchase: 100,
    };
    rig.send(SessionEvent::ItemRefundInfo {
        item: EARLY,
        record,
    });
    rig.app.update();
    assert_eq!(rig.live_now().verbs["refund01"], "2000");

    // An item made with the player held asks from its post-init.
    rig.packets(vec![item(LATER)], 1);
    assert_eq!(asks(&rx), [LATER], "the post-init asks the new purchase");

    // The result prints its lines in its handler, ahead of the next packet's events.
    let seen = rig.packets(
        vec![
            SessionEvent::ItemRefundResult {
                item: EARLY,
                result: 0,
                cost: Some(record.cost),
            },
            SessionEvent::ObjectDestroyed(EARLY),
        ],
        2,
    );
    let lines: Vec<&str> = seen
        .iter()
        .filter(|s| s.event == "CHAT_MSG_SYSTEM")
        .map(|s| s.args.as_str())
        .collect();
    assert_eq!(
        lines.len(),
        2,
        "the refund line and the honor line: {lines:?}"
    );
    assert!(lines[1].contains("2000"), "the honor refunded: {lines:?}");
    assert_eq!(
        rig.live_now().verbs["refund01"],
        "nil",
        "the record went with its item"
    );
}

/// The bank's open takes the interact target from the vendor holding it (`0x57b909` -> `0x51fce0`): the vendor closes.
#[test]
fn the_banks_open_closes_the_vendor_holding_the_target() {
    const VENDOR: u64 = 0xF130_0000_0200_0002;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![banker_create(0x20000), npc_create(VENDOR, 0x80)], 1);
    let row = benilla_protocol::messages::VendorItem {
        slot: 1,
        entry: 159,
        display_id: 18084,
        current_count: 0xFFFF_FFFF,
        price: 5,
        max_durability: 0,
        buy_count: 1,
        extended_cost: 0,
    };
    rig.packets(
        vec![SessionEvent::VendorInventory {
            vendor: VENDOR,
            items: vec![row],
            error: None,
        }],
        2,
    );
    let open = |rig: &App| {
        use crate::windows::session::NpcSession;
        rig.world()
            .resource::<crate::windows::merchant::MerchantOpen>()
            .npc()
    };
    assert_eq!(open(&rig.app), Some(VENDOR), "the vendor is open");
    let seen = rig.packets(vec![SessionEvent::ShowBank { banker: BANKER }], 3);
    assert_eq!(open(&rig.app), None, "the bank's open closed the vendor");
    let order = fired(&seen, &["MERCHANT_CLOSED", "BANKFRAME_OPENED"]);
    assert!(
        order.iter().any(|e| e == "MERCHANT_CLOSED"),
        "the vendor's close fired: {order:?}"
    );
}

/// The guild bank's handlers fire in 12340's turn with the verbs reading the bank at the call: the hello's list fires each tab row's `GUILDBANK_UPDATE_TABS` after that row and before the slots (`0x5a73f6`), then `GUILDBANKFRAME_OPENED` (`0x5a774c`); an open bank's list waits on an uncached record and fires `GUILDBANKBAGSLOTS_CHANGED` from its callback (`0x5a767c`, `0x5a47a0`), or at once with the record cached (`0x5a76c7`); the log waits on its names (`0x5a4a34`, `0x5a47d0`); the money, the withdrawal and the text fire from their handlers (`0x6d97ad`, `0x5a4ab0`, `0x5a4ae0`); the quit closes the bank (`0x6cc630`).
#[test]
fn the_guild_bank_fires_from_its_handlers_with_the_bank_read_at_the_call() {
    use benilla_protocol::messages::{
        guild_command, guild_command_error, guild_event, GuildBankList, GuildBankLog,
        GuildBankLogEntry, GuildBankSlot, GuildBankTab, GuildCommandResult, GuildEventNotice,
    };
    const BANK: &[&str] = &[
        "GUILDBANK_UPDATE_TABS",
        "GUILDBANKFRAME_OPENED",
        "GUILDBANKFRAME_CLOSED",
        "GUILDBANKBAGSLOTS_CHANGED",
        "GUILDBANKLOG_UPDATE",
        "GUILDBANK_UPDATE_MONEY",
        "GUILDBANK_UPDATE_WITHDRAWMONEY",
        "GUILDBANK_UPDATE_TEXT",
    ];
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    // A guild banker held beside us, so the walk-away watchdog keeps it open.
    const VAULT: u64 = BANKER + 9;
    rig.packets(vec![npc_create(VAULT, 0x80_0000)], 2);
    {
        let world = rig.app.world_mut();
        let net = benilla_session::net::NetCommands(
            world
                .resource::<benilla_session::net::NetCommands>()
                .0
                .clone(),
        );
        world
            .non_send_resource_mut::<crate::windows::guild_bank::GuildBankState>()
            .talk(VAULT, &net);
    }
    let slot = |slot: u8, item_id: u32, count: u32| GuildBankSlot {
        slot,
        item_id,
        count,
        ..Default::default()
    };
    let template = |entry: u32| SessionEvent::ItemTemplate {
        entry,
        info: Some(Box::new(crate::items::test_template("Linen Cloth"))),
    };
    let list = |slots: Vec<GuildBankSlot>, tabs: Option<Vec<GuildBankTab>>| {
        SessionEvent::GuildBankList(GuildBankList {
            money: 1234,
            tab: 0,
            withdrawals_remaining: 5,
            tabs,
            slots,
        })
    };
    let tab = |name: &str| GuildBankTab {
        name: name.into(),
        icon: "INV_Misc_Bag_10".into(),
    };
    // The hello's answer: each row's event after that row, the slots after both, then the open.
    let seen = rig.packets(
        vec![
            template(2589),
            list(vec![slot(3, 2589, 20)], Some(vec![tab("Mats"), tab("Ore")])),
        ],
        2,
    );
    assert_eq!(
        pin(
            &seen,
            BANK,
            &["gbtabs", "gbtab1", "gbtab2", "gbleft", "gbcount4", "gbmoney"]
        ),
        [
            "GUILDBANK_UPDATE_TABS | gbtabs=2 gbtab1=Mats gbtab2=Tab2 gbleft=5 gbcount4=0 gbmoney=1234",
            "GUILDBANK_UPDATE_TABS | gbtabs=2 gbtab1=Mats gbtab2=Ore gbleft=5 gbcount4=0 gbmoney=1234",
            "GUILDBANKFRAME_OPENED | gbtabs=2 gbtab1=Mats gbtab2=Ore gbleft=5 gbcount4=20 gbmoney=1234",
        ]
    );
    // An open bank's list with a record not cached waits for it; its landing fires the event.
    let seen = rig.packets(vec![list(vec![slot(3, 4306, 7)], None)], 2);
    assert!(fired(&seen, BANK).is_empty(), "{:?}", fired(&seen, BANK));
    let seen = rig.packets(vec![template(4306)], 2);
    assert_eq!(
        pin(&seen, BANK, &["gbcount4"]),
        ["GUILDBANKBAGSLOTS_CHANGED | gbcount4=7"]
    );
    // The record cached first, the list fires at once.
    let seen = rig.packets(vec![list(vec![slot(3, 4306, 9)], None)], 2);
    assert_eq!(
        pin(&seen, BANK, &["gbcount4"]),
        ["GUILDBANKBAGSLOTS_CHANGED | gbcount4=9"]
    );
    // The log waits on its row's name; the name's answer fires it.
    const WRITER: u64 = 0x42;
    let log = SessionEvent::GuildBankLog(GuildBankLog {
        tab: 0,
        entries: vec![GuildBankLogEntry {
            kind: 1,
            player: WRITER,
            item_id: 4306,
            count: 2,
            ..Default::default()
        }],
    });
    let seen = rig.packets(vec![log], 2);
    assert!(fired(&seen, BANK).is_empty(), "{:?}", fired(&seen, BANK));
    let name = SessionEvent::PlayerName {
        guid: WRITER,
        name: "Benilla".into(),
        realm: String::new(),
        race: 1,
        gender: 0,
        class: 1,
        declensions: None,
    };
    let seen = rig.packets(vec![name], 2);
    assert_eq!(
        pin(&seen, BANK, &["gblog", "gblogname"]),
        ["GUILDBANKLOG_UPDATE | gblog=1 gblogname=Benilla"]
    );
    // The withdrawal, the money and the text, each from its handler in wire order.
    let money = SessionEvent::GuildEvent(GuildEventNotice {
        event: guild_event::BANK_MONEY_SET,
        params: vec!["0000000000002710".into()],
        guid: None,
    });
    let seen = rig.packets(
        vec![
            SessionEvent::GuildBankWithdrawMoney { remaining: 500 },
            money,
            SessionEvent::GuildBankText {
                tab: 0,
                text: "hello".into(),
            },
        ],
        2,
    );
    assert_eq!(
        pin(&seen, BANK, &["gbmoney", "gbwithdraw", "gbtext"]),
        [
            "GUILDBANK_UPDATE_WITHDRAWMONEY | gbmoney=1234 gbwithdraw=500 gbtext=",
            "GUILDBANK_UPDATE_MONEY | gbmoney=10000 gbwithdraw=500 gbtext=",
            "GUILDBANK_UPDATE_TEXT 1 | gbmoney=10000 gbwithdraw=500 gbtext=hello",
        ]
    );
    // Leaving the guild closes the bank, and the stock window's hide calls `CloseGuildBankFrame`, which fires it again (`0x5a4500`); a list then has no banker and none asked: closed once more (`0x5a76ef`).
    let quit = SessionEvent::GuildCommandResult(GuildCommandResult {
        command: guild_command::QUIT,
        name: "Benilla".into(),
        result: guild_command_error::PLAYER_NO_MORE_IN_GUILD,
    });
    let seen = rig.packets(vec![quit, list(Vec::new(), None)], 2);
    assert_eq!(
        fired(&seen, BANK),
        [
            "GUILDBANKFRAME_CLOSED",
            "GUILDBANKFRAME_CLOSED",
            "GUILDBANKFRAME_CLOSED"
        ]
    );
}

/// 12340 runs every callback on a name record in one list, in registration order (`0x67d880` appends, `0x680d03`-`0x680d2c` runs): an unnamed speaker's chat line and a guild bank log row naming them fire in the order they asked, either way round.
#[test]
fn a_name_answer_runs_the_chat_line_and_the_bank_log_in_the_order_they_asked() {
    use benilla_protocol::messages::{GuildBankLog, GuildBankLogEntry};
    const EVENTS: &[&str] = &["CHAT_MSG_SAY", "GUILDBANKLOG_UPDATE"];
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let log = |player: u64| {
        SessionEvent::GuildBankLog(GuildBankLog {
            tab: 0,
            entries: vec![GuildBankLogEntry {
                kind: 1,
                player,
                ..Default::default()
            }],
        })
    };
    for (chat_first, guid, name) in [(true, 0x51, "Ann"), (false, 0x52, "Bob")] {
        let asks = if chat_first {
            vec![say_from(guid, "hi"), log(guid)]
        } else {
            vec![log(guid), say_from(guid, "hi")]
        };
        let seen = rig.packets(asks, 2);
        assert!(
            fired(&seen, EVENTS).is_empty(),
            "{:?}",
            fired(&seen, EVENTS)
        );
        let seen = rig.packets(vec![name_answer(guid, name)], 2);
        let want = if chat_first {
            ["CHAT_MSG_SAY", "GUILDBANKLOG_UPDATE"]
        } else {
            ["GUILDBANKLOG_UPDATE", "CHAT_MSG_SAY"]
        };
        assert_eq!(fired(&seen, EVENTS), want, "chat asked first: {chat_first}");
    }
}

/// The same one list across two other modules: the guild event log's count-down (`0x5ca460`) and the level grant offer's (`0x513f70`) fire in the order they asked, either way round; a denial runs the list not found (`0x67a2d0`, `0x67a322`), so the log's count-down fires and the offer's shows nothing.
#[test]
fn a_name_answer_runs_the_event_log_and_the_level_grant_in_the_order_they_asked() {
    use benilla_protocol::messages::{GuildEventLogEntry, NameQueryMiss};
    const EVENTS: &[&str] = &["GUILD_EVENT_LOG_UPDATE", "LEVEL_GRANT_PROPOSED"];
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let log = |player1: u64| {
        SessionEvent::GuildEventLog(vec![GuildEventLogEntry {
            kind: 2,
            player1,
            player2: 0,
            rank: 0,
            age: 0,
        }])
    };
    let offer = |granter: u64| SessionEvent::ProposeLevelGrant { granter };
    // An offer is held until answered, and a second one meanwhile is ignored (`0x513fde`).
    let forget_offer = |rig: &mut Rig| {
        crate::ui_host::script::live::with_live_world(rig.app.world_mut(), |s| {
            s.run("DeclineLevelGrant()").unwrap();
        });
    };
    for (log_first, guid, name) in [(true, 0x61, "Cid"), (false, 0x62, "Dot")] {
        forget_offer(&mut rig);
        let asks = if log_first {
            vec![log(guid), offer(guid)]
        } else {
            vec![offer(guid), log(guid)]
        };
        let seen = rig.packets(asks, 2);
        assert!(
            fired(&seen, EVENTS).is_empty(),
            "{:?}",
            fired(&seen, EVENTS)
        );
        let seen = rig.packets(vec![name_answer(guid, name)], 2);
        let want = if log_first {
            ["GUILD_EVENT_LOG_UPDATE", "LEVEL_GRANT_PROPOSED"]
        } else {
            ["LEVEL_GRANT_PROPOSED", "GUILD_EVENT_LOG_UPDATE"]
        };
        assert_eq!(fired(&seen, EVENTS), want, "log asked first: {log_first}");
    }
    forget_offer(&mut rig);
    let seen = rig.packets(vec![offer(0x63), log(0x63)], 2);
    assert!(fired(&seen, EVENTS).is_empty());
    let deny = SessionEvent::PlayerNameMiss {
        guid: 0x63,
        miss: NameQueryMiss::Deny,
    };
    let seen = rig.packets(vec![deny], 2);
    assert_eq!(fired(&seen, EVENTS), ["GUILD_EVENT_LOG_UPDATE"]);
}

/// One record's callbacks run in ask order across subsystems, as 12340 links every ask to the tail of the record's one list (`0x67ca82`, `0x67cab1`): our bag item's post-init (`0x70af17`) and an open guild bank's list (`0x5a7664`) wait on the same entry, and its answer runs them in the order they asked, the post-init's `BAG_UPDATE`s (`0x70ae0b`) and `GUILDBANKBAGSLOTS_CHANGED` (`0x5a47a0`) either way round; a verb's callback, the currency build's (`0x5b01d7`), joins the same list.
#[test]
fn one_records_callbacks_run_in_ask_order_across_subsystems() {
    use benilla_protocol::field::{
        FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_KNOWN_CURRENCIES, FIELD_PLAYER_PACK_SLOT_1,
    };
    use benilla_protocol::messages::{GuildBankList, GuildBankSlot, GuildBankTab};
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    const VAULT: u64 = BANKER + 9;
    rig.packets(vec![npc_create(VAULT, 0x80_0000)], 2);
    {
        let world = rig.app.world_mut();
        let net = benilla_session::net::NetCommands(
            world
                .resource::<benilla_session::net::NetCommands>()
                .0
                .clone(),
        );
        world
            .non_send_resource_mut::<crate::windows::guild_bank::GuildBankState>()
            .talk(VAULT, &net);
    }
    let list = |entry: u32, tabs: Option<Vec<GuildBankTab>>| {
        SessionEvent::GuildBankList(GuildBankList {
            money: 0,
            tab: 0,
            withdrawals_remaining: 5,
            tabs,
            slots: vec![GuildBankSlot {
                slot: 3,
                item_id: entry,
                count: 1,
                ..Default::default()
            }],
        })
    };
    let template = |entry: u32| SessionEvent::ItemTemplate {
        entry,
        info: Some(Box::new(crate::items::test_template("Linen Cloth"))),
    };
    // Our backpack's slot `n` takes an item of `entry` whose record is not cached.
    let bag_item = |guid: u64, entry: u32, n: u16| {
        let slot = FIELD_PLAYER_PACK_SLOT_1 + 2 * n;
        vec![
            SessionEvent::ItemCreate {
                guid,
                container: false,
                fields: ObjectFields::from_pairs(&[
                    (FIELD_OBJECT_ENTRY, entry),
                    (FIELD_ITEM_OWNER, ME as u32),
                    (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
                    (FIELD_ITEM_CONTAINED, ME as u32),
                    (FIELD_ITEM_CONTAINED + 1, (ME >> 32) as u32),
                    (FIELD_ITEM_STACK_COUNT, 1),
                ])
                .into_created(ObjectType::Item),
            },
            self_values(&[(slot, guid as u32), (slot + 1, (guid >> 32) as u32)]),
        ]
    };
    let tab = GuildBankTab {
        name: "Mats".into(),
        icon: "INV_Misc_Bag_10".into(),
    };
    rig.packets(vec![template(2589), list(2589, Some(vec![tab]))], 2);
    const EVENTS: &[&str] = &["BAG_UPDATE", "GUILDBANKBAGSLOTS_CHANGED"];
    // The bag item asks first, then the bank's list.
    rig.packets(bag_item(0x4000_0000_0000_0401, 4306, 3), 2);
    let seen = rig.packets(vec![list(4306, None)], 2);
    assert!(fired(&seen, EVENTS).iter().all(|e| e == "BAG_UPDATE"));
    let seen = rig.packets(vec![template(4306)], 2);
    assert_eq!(
        fired(&seen, EVENTS),
        [
            "BAG_UPDATE",
            "BAG_UPDATE",
            "BAG_UPDATE",
            "GUILDBANKBAGSLOTS_CHANGED"
        ],
        "the post-init asked first"
    );
    // The bank's list asks first, then the bag item.
    rig.packets(vec![list(2592, None)], 2);
    rig.packets(bag_item(0x4000_0000_0000_0402, 2592, 4), 2);
    let seen = rig.packets(vec![template(2592)], 2);
    assert_eq!(
        fired(&seen, EVENTS),
        [
            "GUILDBANKBAGSLOTS_CHANGED",
            "BAG_UPDATE",
            "BAG_UPDATE",
            "BAG_UPDATE"
        ],
        "the bank's list asked first"
    );
    // A verb's callback joins the same list: the bag item asks, then the currency build inside the known-currencies watch (`0x5b01d7`).
    const BADGE: u32 = 29434;
    let bit = rig
        .app
        .world()
        .resource::<crate::windows::currency::Currencies>()
        .0
        .types
        .iter()
        .find(|t| t.item_id == BADGE)
        .map(|t| t.bit_index)
        .expect("the badge's row");
    let known = 1u64 << (bit - 1);
    rig.packets(bag_item(0x4000_0000_0000_0403, BADGE, 5), 2);
    rig.packets(
        vec![self_values(&[
            (FIELD_PLAYER_KNOWN_CURRENCIES, known as u32),
            (FIELD_PLAYER_KNOWN_CURRENCIES + 1, (known >> 32) as u32),
        ])],
        2,
    );
    let seen = rig.packets(vec![template(BADGE)], 2);
    assert_eq!(
        fired(&seen, &["BAG_UPDATE", "CURRENCY_DISPLAY_UPDATE"]),
        [
            "BAG_UPDATE",
            "BAG_UPDATE",
            "BAG_UPDATE",
            "CURRENCY_DISPLAY_UPDATE"
        ],
        "the post-init asked before the build"
    );
}

/// The walk-away watchdog closes a bank whose banker is gone through the interaction close, its events fired as it runs, ahead of the frame's input: `BANKFRAME_CLOSED` with the banker still set (`0x512fa7` -> `0x57b8e6`), and the guild bank's leg through the banker setter (`0x512fd1` -> `0x5a4270`).
#[test]
fn the_walk_away_watchdog_closes_both_banks_with_their_events() {
    use benilla_protocol::messages::{GuildBankList, GuildBankTab};
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    rig.packets(
        vec![
            banker_create(0x20000),
            SessionEvent::ShowBank { banker: BANKER },
        ],
        2,
    );
    // A plain destroy runs no death: the watchdog finds the banker gone.
    let seen = rig.packets(vec![SessionEvent::ObjectDestroyed(BANKER)], 2);
    assert_eq!(
        pin(&seen, &["BANKFRAME_CLOSED"], &["bankopen"]),
        [
            "BANKFRAME_CLOSED | bankopen=true",
            "BANKFRAME_CLOSED | bankopen=false",
        ]
    );
    const VAULT: u64 = BANKER + 9;
    rig.packets(vec![npc_create(VAULT, 0x80_0000)], 2);
    {
        let world = rig.app.world_mut();
        let net = benilla_session::net::NetCommands(
            world
                .resource::<benilla_session::net::NetCommands>()
                .0
                .clone(),
        );
        world
            .non_send_resource_mut::<crate::windows::guild_bank::GuildBankState>()
            .talk(VAULT, &net);
    }
    let list = SessionEvent::GuildBankList(GuildBankList {
        tabs: Some(vec![GuildBankTab {
            name: "Mats".into(),
            icon: String::new(),
        }]),
        ..Default::default()
    });
    let seen = rig.packets(vec![list], 2);
    assert_eq!(fired(&seen, &["GUILDBANKFRAME_OPENED"]).len(), 1);
    let seen = rig.packets(vec![SessionEvent::ObjectDestroyed(VAULT)], 2);
    assert_eq!(
        pin(&seen, &["GUILDBANKFRAME_CLOSED"], &["gbtabs"]),
        [
            "GUILDBANKFRAME_CLOSED | gbtabs=1",
            "GUILDBANKFRAME_CLOSED | gbtabs=1",
        ]
    );
}

/// An item record is read from the item cache at each call (`0x67ca30`): `GetItemInfo`'s miss passes no callback and asks nothing (`0x67ca5d`), a tooltip's leaves its callback and asks once (`CMSG_ITEM_QUERY_SINGLE`); the answer's handler stores it and runs the UI's callbacks on it, so a tooltip waiting on it repaints in the packet's frame, and the next `GetItemInfo` and `GetItemStats` read it with no feed between.
#[test]
fn an_item_record_reads_at_the_call_and_its_answer_repaints_from_the_handler() {
    use benilla_session::net::ClientCommand;
    const CLOTH: u32 = 2589;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let eval = |rig: &mut Rig, chunk: &str| {
        super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<String>(chunk))
            .expect("a VM")
            .expect("the chunk runs")
    };
    let info = r#"return tostring((GetItemInfo(2589)))"#;
    assert_eq!(eval(&mut rig, info), "nil", "a miss answers nothing");
    assert!(
        !rx.try_iter()
            .any(|c| matches!(c, ClientCommand::ItemQuery { .. })),
        "and asks nothing"
    );
    eval(
        &mut rig,
        r#"GameTooltip:SetOwner(UIParent, "ANCHOR_NONE") GameTooltip:SetHyperlink("item:2589") return tostring(GameTooltipTextLeft1:GetText())"#,
    );
    let asks: Vec<u32> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::ItemQuery { entry, .. } => Some(entry),
            _ => None,
        })
        .collect();
    assert_eq!(asks, [CLOTH], "the misses ask once");
    let mut cloth = crate::items::test_template("Linen Cloth");
    cloth.stats = vec![(7, 10)];
    rig.packets(
        vec![SessionEvent::ItemTemplate {
            entry: CLOTH,
            info: Some(Box::new(cloth)),
        }],
        1,
    );
    assert_eq!(
        eval(&mut rig, "return tostring(GameTooltipTextLeft1:GetText())"),
        "Linen Cloth",
        "the handler's callback repainted the waiting tooltip"
    );
    assert_eq!(eval(&mut rig, info), "Linen Cloth");
    assert_eq!(
        eval(
            &mut rig,
            r#"return tostring(GetItemStats("item:2589")["ITEM_MOD_STAMINA_SHORT"])"#
        ),
        "10",
        "the stat lines read the record at the call"
    );
}

/// Each window whose open now takes the interact target closes the vendor holding it inside that open, `MERCHANT_CLOSED` ahead of its own show: the quest frame (`0x58c6cc`), the auctioneer (`0x59f008`), the stable (`0x5a11d9`), the mailbox (`0x56dbe2`), the battlemaster (`0x54970f`) and the trade window (`0x5874cb` -> `0x587124`); the vendor's next open then closes that window in turn through its leg of the interaction close (`0x512e60`).
#[test]
fn every_window_open_takes_the_interact_target_from_the_vendor_holding_it() {
    use benilla_protocol::messages::{BattlefieldList, QuestGiverList, TradeStatus};
    const VENDOR: u64 = BANKER + 0x10;
    const NEW: u64 = BANKER + 0x11;
    const PARTNER: u64 = 0x0000_0000_0000_0777;
    // Both Human (template 1), so the partner passes the watchdog's cooperation check (`0x51feba`).
    let human = (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1);
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER, human]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    rig.packets(
        vec![
            npc_create(VENDOR, GOSSIP_NPC),
            npc_create(NEW, GOSSIP_NPC),
            player_create_with(PARTNER, &[human]),
        ],
        2,
    );
    let vendor = || SessionEvent::VendorInventory {
        vendor: VENDOR,
        items: Vec::new(),
        error: Some(0),
    };
    let target = |rig: &Rig| {
        rig.app
            .world()
            .resource::<crate::windows::session::InteractTarget>()
            .0
    };
    type Open = fn(&World) -> bool;
    let opens: [(&str, SessionEvent, &str, u64, Open); 6] = [
        (
            "quest",
            SessionEvent::QuestGreeting(QuestGiverList {
                npc: NEW,
                ..Default::default()
            }),
            "QUEST_GREETING",
            NEW,
            |w| {
                w.non_send_resource::<crate::windows::quest::QuestGiver>()
                    .is_open()
            },
        ),
        (
            "auction",
            SessionEvent::AuctionHello {
                auctioneer: NEW,
                house_id: 1,
                enabled: true,
            },
            "AUCTION_HOUSE_SHOW",
            NEW,
            |w| {
                w.resource::<crate::windows::auction::AuctionOpen>()
                    .auctioneer
                    .is_some()
            },
        ),
        (
            "stable",
            SessionEvent::ListStabledPets {
                npc: NEW,
                num_stable_slots: 0,
                pets: Vec::new(),
            },
            "PET_STABLE_SHOW",
            NEW,
            |w| {
                use crate::windows::session::NpcSession;
                w.resource::<crate::windows::stable::StableOpen>()
                    .npc()
                    .is_some()
            },
        ),
        (
            "mailbox",
            SessionEvent::ShowMailbox { mailbox: NEW },
            "MAIL_SHOW",
            NEW,
            |w| {
                w.resource::<crate::windows::mail::MailOpen>()
                    .mailbox
                    .is_some()
            },
        ),
        (
            "battlemaster",
            SessionEvent::BattlefieldList(BattlefieldList {
                battlemaster: NEW,
                bg_type: 2,
                ..Default::default()
            }),
            "BATTLEFIELDS_SHOW",
            NEW,
            |w| {
                w.resource::<crate::windows::battlefield::Battlefield>()
                    .battlemaster()
                    .is_some()
            },
        ),
        (
            "trade",
            SessionEvent::TradeStatus {
                status: TradeStatus::OpenWindow { trade_id: 1 },
            },
            "TRADE_SHOW",
            PARTNER,
            |w| {
                w.resource::<crate::windows::trade::TradeSession>()
                    .is_open()
            },
        ),
    ];
    for (what, open, show, holder, is_open) in opens {
        rig.packets(vec![vendor()], 2);
        assert_eq!(target(&rig), Some(VENDOR), "{what}: the vendor holds it");
        if what == "trade" {
            rig.app
                .world_mut()
                .resource_mut::<crate::windows::trade::TradeSession>()
                .begin(PARTNER);
        }
        let seen = rig.packets(vec![open], 3);
        let order = fired(&seen, &["MERCHANT_CLOSED", show]);
        assert_eq!(
            order.first().map(String::as_str),
            Some("MERCHANT_CLOSED"),
            "{what}: the vendor closes inside the open, ahead of its show: {order:?}"
        );
        assert_eq!(
            fired(&seen, &["MERCHANT_CLOSED"]).len(),
            1,
            "{what}: one close, from its leg"
        );
        assert_eq!(target(&rig), Some(holder), "{what} holds the target");
        assert!(is_open(rig.app.world()), "{what} opened");
        // The vendor's next open takes it back through the window's own leg.
        rig.packets(vec![vendor()], 2);
        assert!(
            !is_open(rig.app.world()),
            "{what}: the vendor's open closed it"
        );
        assert_eq!(target(&rig), Some(VENDOR));
    }
}

/// The quest frame's set-current takes the interact target even from the giver holding it, so a creature's greeting then details at the same NPC fire `QUEST_FINISHED` between (`0x58c6cc` -> `0x51fd1c` -> `0x512f1a`); a GameObject giver already holding it skips the set, and fires none (`0x58c6a9`-`0x58c6c6`).
#[test]
fn a_creature_givers_next_panel_finishes_the_last_and_a_gameobjects_does_not() {
    use benilla_protocol::messages::{QuestDetails, QuestGiverList};
    const GIVER: u64 = BANKER + 0x20;
    const BOARD: u64 = 0xF110_0000_0300_0021;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let board = SessionEvent::ObjectCreate {
        guid: BOARD,
        kind: EntityKind::GameObject,
        display_id: None,
        position: [-8949.0, -130.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        // `OBJECT_FIELD_TYPE`: OBJECT | GAMEOBJECT.
        fields: ObjectFields::from_pairs(&[(2, 0x21)]).into_created(ObjectType::GameObject),
    };
    rig.packets(vec![npc_create(GIVER, GOSSIP_NPC), board], 2);
    for (giver, finishes) in [(GIVER, 1), (BOARD, 0)] {
        let greeting = SessionEvent::QuestGreeting(QuestGiverList {
            npc: giver,
            ..Default::default()
        });
        rig.packets(vec![greeting], 2);
        let detail = SessionEvent::QuestDetail(QuestDetails {
            npc: giver,
            quest_id: QUEST,
            title: "Charz".into(),
            ..Default::default()
        });
        let seen = rig.packets(vec![detail], 2);
        assert_eq!(
            fired(&seen, &["QUEST_FINISHED", "QUEST_DETAIL"]),
            [vec!["QUEST_FINISHED"; finishes], vec!["QUEST_DETAIL"]].concat(),
            "giver {giver:#x}"
        );
        assert_eq!(
            rig.app
                .world()
                .resource::<crate::windows::session::InteractTarget>()
                .0,
            Some(giver)
        );
    }
}

/// `"npc"` on a GameObject interact target is no unit to the getters: `UnitExists` asks the object's targetable slot (`0x60c2f8`), which a GameObject answers 0 (`0x8e5250`), and `UnitName` reads the template's name, `""` until it is cached (`0x60e838` -> `0x70cdf0`); `UnitGUID` names it.
#[test]
fn npc_on_a_gameobject_names_its_template_and_is_no_unit() {
    const BOX: u64 = 0xF110_0000_0300_0021;
    const BARE: u64 = 0xF110_0000_0301_0022;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let mailbox = |guid: u64, entry: u32| SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::GameObject,
        display_id: None,
        position: [-8949.0, -130.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        // `OBJECT_FIELD_TYPE`: OBJECT | GAMEOBJECT; `OBJECT_FIELD_ENTRY`.
        fields: ObjectFields::from_pairs(&[(2, 0x21), (3, entry)])
            .into_created(ObjectType::GameObject),
    };
    rig.packets(vec![mailbox(BOX, 0x300), mailbox(BARE, 0x301)], 2);
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::go_templates::GameObjectTemplates>()
        .insert(0x300, 19, 0, "Mailbox".into(), &[0; 24]);
    lua(
        &mut rig,
        "local f = CreateFrame('Frame') f:RegisterEvent('MAIL_SHOW') \
         f:SetScript('OnEvent', function() STABLE_LOG = STABLE_LOG or {} \
         table.insert(STABLE_LOG, strjoin('|', tostring(UnitName('npc')), \
         tostring(UnitGUID('npc')), tostring(UnitExists('npc')))) end)",
    );
    rig.packets(vec![SessionEvent::ShowMailbox { mailbox: BOX }], 2);
    rig.packets(vec![SessionEvent::ShowMailbox { mailbox: BARE }], 2);
    assert_eq!(
        lua(&mut rig, ""),
        ["Mailbox|0xF110000003000021|nil", "|0xF110000003010022|nil"]
    );
}

// ── The spellbook (#1281) ────────────────────────────────────────────────────────────────────────

const FIREBALL_1: u32 = 133;
const FIREBALL_2: u32 = 143;
const FROSTBOLT_1: u32 = 116;

/// The book update (`0x53ca70`) runs where 12340 runs it, each ending in `SPELLS_CHANGED` with the
/// book rebuilt: our create's init (`0x6e7fdb`); a live learn, its tab flash after it (`0x542cd4`,
/// `0x542d16`); a supersede, the swap's removal's update, the learn's, then our player's removal's
/// (`0x5401b8`, `0x542cd4`, `0x6e7361` -> `0x5401b8`); a
/// removal (`0x5401b8`); and our level watch, which re-sorts nothing (`0x6d66fd`). Fireball and
/// Frostbolt sit on two skill lines, so the learn flashes the second tab. A handler's events fire
/// once its changes apply, so all three of the supersede's read the new rank in the book. A hover of the
/// new slot inside the learn's own events shows its whole tooltip: the builder runs at the call.
#[test]
fn book_updates_fire_from_their_handlers_in_wire_order() {
    let Some(mut rig) = Rig::login_after(vec![book(&[FIREBALL_1])], &[(2, 0x19)]) else {
        return;
    };
    let events = &["SPELLS_CHANGED", "LEARNED_SPELL_IN_TAB"];
    let verbs = &["tabs", "book1", "book2", "tip2"];
    let seen = rig.packets(
        vec![
            SessionEvent::ObjectDestroyed(ME),
            self_create(&[(2, 0x19)]),
            SessionEvent::SpellLearned {
                spell_id: FROSTBOLT_1,
            },
            SessionEvent::SpellSuperceded {
                old_spell_id: FIREBALL_1,
                new_spell_id: FIREBALL_2,
            },
            SessionEvent::SpellRemoved {
                spell_id: FROSTBOLT_1,
            },
            self_values(&[(FIELD_UNIT_LEVEL, 2)]),
        ],
        3,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "SPELLS_CHANGED | tabs=1 book1=Fireball book2=nil tip2=nil",
            "SPELLS_CHANGED | tabs=2 book1=Fireball book2=Frostbolt tip2=4:Launches a bolt of frost at the enemy, causing 18 to 20 Frost damage and slowing movement speed by 40% for 5 sec.",
            "LEARNED_SPELL_IN_TAB 2 | tabs=2 book1=Fireball book2=Frostbolt tip2=4:Launches a bolt of frost at the enemy, causing 18 to 20 Frost damage and slowing movement speed by 40% for 5 sec.",
            "SPELLS_CHANGED | tabs=2 book1=Fireball book2=Frostbolt tip2=4:Launches a bolt of frost at the enemy, causing 18 to 20 Frost damage and slowing movement speed by 40% for 5 sec.",
            "SPELLS_CHANGED | tabs=2 book1=Fireball book2=Frostbolt tip2=4:Launches a bolt of frost at the enemy, causing 18 to 20 Frost damage and slowing movement speed by 40% for 5 sec.",
            "LEARNED_SPELL_IN_TAB 1 | tabs=2 book1=Fireball book2=Frostbolt tip2=4:Launches a bolt of frost at the enemy, causing 18 to 20 Frost damage and slowing movement speed by 40% for 5 sec.",
            "SPELLS_CHANGED | tabs=2 book1=Fireball book2=Frostbolt tip2=4:Launches a bolt of frost at the enemy, causing 18 to 20 Frost damage and slowing movement speed by 40% for 5 sec.",
            "SPELLS_CHANGED | tabs=1 book1=Fireball book2=nil tip2=nil",
            "SPELLS_CHANGED | tabs=1 book1=Fireball book2=nil tip2=nil",
        ]
    );
}

/// A live learn names a mount or a companion ahead of its companion exit (`0x542699`, `0x5426a5`), so `CastSpellByName` and `/cast` cast it in the same session, from its `COMPANION_LEARNED` on, with no book update, tab flash or placement; an unlearn's remover drops the name (`0x53fb7f` -> `0x53f550`).
#[test]
fn a_companion_learned_live_casts_by_name_until_unlearned() {
    for (spell_id, entry, name) in [(HORSE, 284, "Brown Horse"), (CAT, 7385, "Bombay Cat")] {
        let Some((mut rig, rx)) = Rig::login_tapped(
            vec![book(&[FIREBALL_1]), creature_answer(entry, name)],
            &[OBJECT_TYPE_PLAYER],
        ) else {
            return;
        };
        let casts = |rig: &mut Rig, chunk: &str| {
            rx.try_iter().for_each(drop);
            lua(rig, chunk);
            rig.run(1);
            rx.try_iter()
                .filter_map(|c| match c {
                    benilla_session::net::ClientCommand::CastSpell { spell_id, .. } => {
                        Some(spell_id)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let by_name = format!("CastSpellByName('{name}')");
        assert_eq!(casts(&mut rig, &by_name), Vec::<u32>::new(), "not known");
        lua(
            &mut rig,
            &format!(
                "local f = CreateFrame('Frame') f:RegisterEvent('COMPANION_LEARNED') \
                 f:SetScript('OnEvent', function() {by_name} end)"
            ),
        );
        rx.try_iter().for_each(drop);
        let learned = rig.packets(vec![SessionEvent::SpellLearned { spell_id }], 2);
        let in_event = rx
            .try_iter()
            .filter(|c| matches!(c, benilla_session::net::ClientCommand::CastSpell { .. }))
            .count();
        assert_eq!(in_event, 1, "{name} casts inside COMPANION_LEARNED");
        assert_eq!(
            fired(
                &learned,
                &[
                    "SPELLS_CHANGED",
                    "LEARNED_SPELL_IN_TAB",
                    "ACTIONBAR_SLOT_CHANGED",
                    "COMPANION_LEARNED",
                ]
            ),
            ["COMPANION_LEARNED"]
        );
        let refused = |rig: &mut Rig| {
            rig.packets(
                vec![SessionEvent::CastResult {
                    cast_count: 0,
                    spell_id,
                    success: false,
                    reason: Some(0x28),
                    arg: None,
                    arg2: None,
                    wire_reason: Some(0x28),
                }],
                1,
            );
        };
        refused(&mut rig);
        let slash = format!(
            "local box = ChatFrame1EditBox box:SetText('/cast {name}') ChatEdit_ParseText(box, 1)"
        );
        assert_eq!(casts(&mut rig, &slash), [spell_id], "/cast {name}");
        refused(&mut rig);
        rig.packets(vec![SessionEvent::SpellRemoved { spell_id }], 2);
        assert_eq!(casts(&mut rig, &by_name), Vec::<u32>::new(), "unlearned");
    }
}

/// A live learn's name add (`0x542699`) by exit: past the hidden and recipe exits (`0x54265c`, `0x542664`), ahead of the companion and `AttributesEx4 & 0x8000` ones (`0x5426a5`, `0x542856`); a learn before our object is named by its init, and a supersede renames.
#[test]
fn a_live_learn_names_what_the_registrar_names() {
    const HERB_GATHERING_1: u32 = 2366;
    const HERB_GATHERING_2: u32 = 2368;
    const LINEN_BANDAGE: u32 = 3275;
    const LANGUAGE_COMMON: u32 = 668;
    let Some(mut rig) = Rig::login_after(
        vec![
            book(&[FIREBALL_1]),
            SessionEvent::SpellLearned { spell_id: CAT },
        ],
        &[OBJECT_TYPE_PLAYER],
    ) else {
        return;
    };
    let unlisted = |rig: &Rig| {
        let book = rig
            .app
            .world()
            .resource::<crate::windows::spellbook::SpellBook>();
        let ids = book.live.book.unlisted.iter().map(|s| s.spell_id);
        ids.collect::<Vec<_>>()
    };
    assert_eq!(unlisted(&rig), [CAT], "learned before our object");
    let seen = rig.packets(
        [
            HERB_GATHERING_1,
            HORSE,
            HORSE,
            LINEN_BANDAGE,
            LANGUAGE_COMMON,
        ]
        .map(|spell_id| SessionEvent::SpellLearned { spell_id })
        .into(),
        2,
    );
    assert_eq!(
        fired(&seen, &["SPELLS_CHANGED", "LEARNED_SPELL_IN_TAB"]),
        Vec::<String>::new()
    );
    let live = [HORSE, HERB_GATHERING_1, CAT];
    assert_eq!(unlisted(&rig), live, "each once, by id");
    // The next book update lists the same.
    rig.packets(vec![self_values(&[(FIELD_UNIT_LEVEL, 2)])], 2);
    assert_eq!(unlisted(&rig), live);
    rig.packets(
        vec![SessionEvent::SpellSuperceded {
            old_spell_id: HERB_GATHERING_1,
            new_spell_id: HERB_GATHERING_2,
        }],
        2,
    );
    assert_eq!(unlisted(&rig), [HORSE, HERB_GATHERING_2, CAT]);
}

/// A live learn's order: book, tab flash, tutorial, then the placement through the spell cursor, its setter and its drop (`0x542cd4`, `0x542d16`, `0x542d1d`, `0x542ddd`, `0x542de3`).
#[test]
fn a_learns_bar_placement_signals_after_the_book_update() {
    let Some(mut rig) = Rig::login_after(
        vec![
            book(&[FIREBALL_1]),
            SessionEvent::TutorialFlags(vec![0; 32]),
        ],
        &[OBJECT_TYPE_PLAYER, (FIELD_UNIT_LEVEL, 1)],
    ) else {
        return;
    };
    let seen = rig.packets(
        vec![SessionEvent::SpellLearned {
            spell_id: FROSTBOLT_1,
        }],
        3,
    );
    let events = &[
        "SPELLS_CHANGED",
        "LEARNED_SPELL_IN_TAB",
        "TUTORIAL_TRIGGER",
        "CURSOR_UPDATE",
        "ACTIONBAR_SHOWGRID",
        "ACTIONBAR_HIDEGRID",
        "ACTIONBAR_SLOT_CHANGED",
    ];
    assert_eq!(
        pin(&seen, events, &["act1"]),
        vec![
            "SPELLS_CHANGED | act1=nil:nil",
            "LEARNED_SPELL_IN_TAB 2 | act1=nil:nil",
            "TUTORIAL_TRIGGER 40 | act1=nil:nil",
            "CURSOR_UPDATE | act1=nil:nil",
            "ACTIONBAR_SHOWGRID | act1=nil:nil",
            "ACTIONBAR_HIDEGRID | act1=nil:nil",
            "CURSOR_UPDATE | act1=nil:nil",
            "ACTIONBAR_SLOT_CHANGED 1 | act1=spell:2",
        ]
    );
}

/// The learn's spell setter clears a held item, unlocking it (`0x520a0a`), and the drop places the spell, not the item (`0x542de3`).
#[test]
fn a_learns_bar_placement_drops_a_held_item() {
    use benilla_protocol::field::{
        FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_PACK_SLOT_1,
    };
    const ARROWS: u64 = 0x4000_0000_0000_0400;
    let Some((mut rig, rx)) = Rig::login_tapped(
        vec![book(&[FIREBALL_1])],
        &[OBJECT_TYPE_PLAYER, (FIELD_UNIT_LEVEL, 1)],
    ) else {
        return;
    };
    let pairs = [
        (FIELD_OBJECT_ENTRY, 2512),
        (FIELD_ITEM_OWNER, ME as u32),
        (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
        (FIELD_ITEM_CONTAINED, ME as u32),
        (FIELD_ITEM_CONTAINED + 1, (ME >> 32) as u32),
        (FIELD_ITEM_STACK_COUNT, 20),
    ];
    rig.packets(
        vec![
            SessionEvent::ItemCreate {
                guid: ARROWS,
                container: false,
                fields: ObjectFields::from_pairs(&pairs).into_created(ObjectType::Item),
            },
            self_values(&[
                (FIELD_PLAYER_PACK_SLOT_1, ARROWS as u32),
                (FIELD_PLAYER_PACK_SLOT_1 + 1, (ARROWS >> 32) as u32),
            ]),
        ],
        2,
    );
    lua(&mut rig, "PickupContainerItem(0, 1)");
    rig.run(1);
    rx.try_iter().for_each(drop);
    let seen = rig.packets(
        vec![SessionEvent::SpellLearned {
            spell_id: FROSTBOLT_1,
        }],
        3,
    );
    assert_eq!(
        pin(
            &seen,
            &["ITEM_UNLOCKED", "ACTIONBAR_SLOT_CHANGED"],
            &["lock01", "act1"]
        ),
        [
            "ITEM_UNLOCKED 0 1 | lock01=nil act1=nil:nil",
            "ACTIONBAR_SLOT_CHANGED 1 | lock01=nil act1=spell:2",
        ]
    );
    let writes: Vec<(u8, u32)> = rx
        .try_iter()
        .filter_map(|c| match c {
            benilla_session::net::ClientCommand::SetActionButton { button, packed } => {
                Some((button, packed))
            }
            _ => None,
        })
        .collect();
    assert_eq!(writes, [(0, FROSTBOLT_1)]);
    let held: bool = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<bool>("return GetCursorInfo() ~= nil")
    })
    .expect("a VM")
    .expect("the cursor read");
    assert!(!held, "the item left the cursor");
}

/// The rank replace re-points a bar macro on the old rank, by supersede (`0x6e7e46`) and live learn (`0x6e7b46`), with no slot signal (`0x5ab0f3`).
#[test]
fn the_rank_replace_repoints_a_bar_macro() {
    use crate::windows::macros::MacroBoundSpells;
    use benilla_protocol::messages::{ActionButton, ACTION_KIND_MACRO};
    use benilla_ui::frames::macros::run::BoundSpell;
    const FIREBALL_3: u32 = 145;
    let Some(mut rig) = Rig::login_after(
        vec![book(&[FIREBALL_1])],
        &[OBJECT_TYPE_PLAYER, (FIELD_UNIT_LEVEL, 20)],
    ) else {
        return;
    };
    lua(
        &mut rig,
        "CreateMacro('a', 1, '/cast Fireball') CreateMacro('b', 1, '/cast Fireball')",
    );
    rig.run(1);
    rig.packets(
        vec![SessionEvent::ActionButtons {
            state: benilla_protocol::messages::ACTION_BUTTONS_SET,
            buttons: vec![ActionButton {
                slot: 0,
                action: 1,
                kind: ACTION_KIND_MACRO,
            }],
        }],
        2,
    );
    let bound = |rig: &Rig, index: u32| {
        rig.app
            .world()
            .resource::<MacroBoundSpells>()
            .0
            .get(&index)
            .copied()
    };
    assert_eq!(bound(&rig, 1), Some(BoundSpell::Spell(FIREBALL_1)));
    let seen = rig.packets(
        vec![SessionEvent::SpellSuperceded {
            old_spell_id: FIREBALL_1,
            new_spell_id: FIREBALL_2,
        }],
        3,
    );
    assert_eq!(bound(&rig, 1), Some(BoundSpell::Spell(FIREBALL_2)));
    assert_eq!(
        bound(&rig, 2),
        Some(BoundSpell::Spell(FIREBALL_1)),
        "a macro on no slot is not walked"
    );
    assert!(
        !seen.iter().any(|s| s.event == "ACTIONBAR_SLOT_CHANGED"),
        "the macro write signals no slot"
    );
    rig.packets(
        vec![SessionEvent::SpellLearned {
            spell_id: FIREBALL_3,
        }],
        3,
    );
    assert_eq!(bound(&rig, 1), Some(BoundSpell::Spell(FIREBALL_3)));
}

/// `chunk`'s string result, read with the live world lent.
fn answer(rig: &mut Rig, chunk: &str) -> String {
    super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<String>(chunk).unwrap())
        .expect("a VM")
}

/// `event` with string arguments, fired into the stock frames.
fn fire(rig: &mut Rig, event: &str, args: &[&str]) {
    let args = args
        .iter()
        .map(|a| benilla_ui::script::ScriptValue::Str((*a).into()))
        .collect();
    super::live::with_live_world(rig.app.world_mut(), |s| s.fire_event(event, args)).expect("a VM");
}

/// A `/use` macro binds its item by name, inventory slot and bag and slot (`0x5650c0`): the slot
/// shows the item's art for the question-mark icon (`0x566ac0`), its count and its cooldown, and
/// an item that arrives after the macro resolves it from the bar's item update (`0x5aa5c0`).
#[test]
fn a_use_macro_binds_its_item_by_name_slot_and_bag() {
    use crate::windows::macros::MacroBoundSpells;
    use benilla_protocol::field::{
        FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_INV_SLOT_HEAD, FIELD_PLAYER_PACK_SLOT_1,
    };
    use benilla_protocol::messages::{
        ActionButton, ItemSpellEntry, ItemUseSpell, SpellCooldown, ACTION_BUTTONS_SET,
        ACTION_KIND_MACRO,
    };
    use benilla_ui::frames::macros::run::BoundSpell;
    const STONE: u32 = 6948;
    const STONE_SPELL: u32 = 8690;
    const GUID: u64 = 0x4000_0000_0000_0730;
    const CHARM: u32 = 25;
    const CHARM_GUID: u64 = 0x4000_0000_0000_0731;
    let cooling = SessionEvent::SpellBook {
        spell_ids: Vec::new(),
        cooldowns: vec![SpellCooldown {
            spell_id: STONE_SPELL,
            item_id: STONE as u16,
            category: 0,
            spell_cd_ms: 600_000,
            category_cd_ms: 0,
        }],
    };
    let Some(mut rig) = Rig::login_after(vec![cooling], &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    lua(
        &mut rig,
        "CreateMacro('n', 'Interface\\\\Icons\\\\INV_Misc_QuestionMark', '/use Probe Stone') \
         CreateMacro('s', 'Interface\\\\Icons\\\\INV_Misc_QuestionMark', '/use 13') \
         CreateMacro('b', 'Interface\\\\Icons\\\\INV_Misc_QuestionMark', '/use 0 1')",
    );
    rig.packets(
        vec![SessionEvent::ActionButtons {
            state: ACTION_BUTTONS_SET,
            buttons: (0..3)
                .map(|slot| ActionButton {
                    slot,
                    action: u32::from(slot) + 1,
                    kind: ACTION_KIND_MACRO,
                })
                .collect(),
        }],
        2,
    );
    let bound = |rig: &Rig| {
        let map = &rig.app.world().resource::<MacroBoundSpells>().0;
        [
            map.get(&1).copied(),
            map.get(&2).copied(),
            map.get(&3).copied(),
        ]
    };
    assert_eq!(bound(&rig), [Some(BoundSpell::Unresolved); 3]);

    let mut charm = crate::items::test_template("Probe Charm");
    charm.display_info_id = 6418;
    charm.inventory_type = 12;
    let mut stone = crate::items::test_template("Probe Stone");
    stone.display_info_id = 6418;
    stone.stackable = 20;
    // The on-use block (trigger 0) that the wire's template takes its use spell from: the bar
    // reads an item's cooldown by it (`0x706b90`).
    stone.spells = vec![ItemSpellEntry {
        index: 0,
        spell_id: STONE_SPELL,
        trigger: 0,
        charges: 0,
        cooldown_ms: -1,
        category: 0,
        category_cooldown_ms: -1,
    }];
    stone.use_spell = Some(ItemUseSpell {
        spell_id: STONE_SPELL,
        cooldown_ms: -1,
        category: 0,
        category_cooldown_ms: -1,
    });
    rig.packets(
        vec![
            SessionEvent::ItemTemplate {
                entry: STONE,
                info: Some(Box::new(stone)),
            },
            SessionEvent::ItemTemplate {
                entry: CHARM,
                info: Some(Box::new(charm)),
            },
        ],
        2,
    );
    let owned = [
        (FIELD_OBJECT_ENTRY, CHARM),
        (FIELD_ITEM_OWNER, ME as u32),
        (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
        (FIELD_ITEM_CONTAINED, ME as u32),
        (FIELD_ITEM_CONTAINED + 1, (ME >> 32) as u32),
        (FIELD_ITEM_STACK_COUNT, 1),
    ];
    // The first trinket slot, `13`.
    rig.packets(
        vec![
            SessionEvent::ItemCreate {
                guid: CHARM_GUID,
                container: false,
                fields: ObjectFields::from_pairs(&owned).into_created(ObjectType::Item),
            },
            self_values(&[
                (FIELD_PLAYER_INV_SLOT_HEAD + 24, CHARM_GUID as u32),
                (FIELD_PLAYER_INV_SLOT_HEAD + 25, (CHARM_GUID >> 32) as u32),
            ]),
        ],
        3,
    );
    let pairs = [
        (FIELD_OBJECT_ENTRY, STONE),
        (FIELD_ITEM_OWNER, ME as u32),
        (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
        (FIELD_ITEM_CONTAINED, ME as u32),
        (FIELD_ITEM_CONTAINED + 1, (ME >> 32) as u32),
        (FIELD_ITEM_STACK_COUNT, 5),
    ];
    rig.packets(
        vec![
            SessionEvent::ItemCreate {
                guid: GUID,
                container: false,
                fields: ObjectFields::from_pairs(&pairs).into_created(ObjectType::Item),
            },
            self_values(&[
                (FIELD_PLAYER_PACK_SLOT_1, GUID as u32),
                (FIELD_PLAYER_PACK_SLOT_1 + 1, (GUID >> 32) as u32),
            ]),
        ],
        3,
    );
    assert_eq!(
        bound(&rig),
        [STONE, CHARM, STONE].map(|item| Some(BoundSpell::Item(item)))
    );
    assert_eq!(
        answer(&mut rig, "return GetActionTexture(2)"),
        "Interface\\Icons\\INV_Misc_Rune_01"
    );
    for slot in [1, 3] {
        let shown = answer(
            &mut rig,
            &format!(
                "local _, cd = GetActionCooldown({slot}) \
                 return GetActionTexture({slot}) .. ' ' .. GetActionCount({slot}) .. ' ' .. cd"
            ),
        );
        assert_eq!(
            shown, "Interface\\Icons\\INV_Misc_Rune_01 5 600",
            "slot {slot}"
        );
    }
    assert_eq!(
        answer(&mut rig, "return (select(2, GetMacroInfo(1)))"),
        "Interface\\Icons\\INV_Misc_Rune_01"
    );
}

/// A `/castsequence` macro binds the spell at the sequence's current step (`0x564900`), and the
/// frame's pass (`0x566660`) follows the step as the stock sequence advances and resets.
#[test]
fn a_castsequence_macro_follows_its_step() {
    use crate::windows::macros::MacroBoundSpells;
    use benilla_protocol::messages::{ActionButton, ACTION_BUTTONS_SET, ACTION_KIND_MACRO};
    use benilla_ui::frames::macros::run::BoundSpell;
    const FROST_ARMOR: u32 = 168;
    let Some(mut rig) = Rig::login_after(
        vec![book(&[FIREBALL_1, FROST_ARMOR])],
        &[OBJECT_TYPE_PLAYER, (FIELD_UNIT_LEVEL, 20)],
    ) else {
        return;
    };
    lua(
        &mut rig,
        "CreateMacro('q', 'Interface\\\\Icons\\\\INV_Misc_QuestionMark', \
         '/castsequence reset=target Fireball, Frost Armor')",
    );
    rig.packets(
        vec![SessionEvent::ActionButtons {
            state: ACTION_BUTTONS_SET,
            buttons: vec![ActionButton {
                slot: 0,
                action: 1,
                kind: ACTION_KIND_MACRO,
            }],
        }],
        2,
    );
    let bound = |rig: &Rig| {
        rig.app
            .world()
            .resource::<MacroBoundSpells>()
            .0
            .get(&1)
            .copied()
    };
    assert_eq!(bound(&rig), Some(BoundSpell::Spell(FIREBALL_1)));
    let first = answer(&mut rig, "return GetActionTexture(1)");
    assert!(!first.ends_with("INV_Misc_QuestionMark"), "{first}");

    // The press builds the stock sequence; the cast's success moves it on.
    lua(&mut rig, "UseAction(1)");
    rig.packets(Vec::new(), 2);
    fire(
        &mut rig,
        "UNIT_SPELLCAST_SUCCEEDED",
        &["player", "Fireball", "Rank 1"],
    );
    let seen = rig.packets(Vec::new(), 2);
    assert_eq!(bound(&rig), Some(BoundSpell::Spell(FROST_ARMOR)));
    assert_eq!(
        pin(&seen, &["ACTIONBAR_SLOT_CHANGED"], &[]),
        vec!["ACTIONBAR_SLOT_CHANGED 1"]
    );
    assert_ne!(answer(&mut rig, "return GetActionTexture(1)"), first);

    // A new target resets a `reset=target` sequence.
    fire(&mut rig, "PLAYER_TARGET_CHANGED", &[]);
    rig.packets(Vec::new(), 2);
    assert_eq!(bound(&rig), Some(BoundSpell::Spell(FIREBALL_1)));
}

// ── A macro's option groups (#1596) ─────────────────────────────────────────────────────────────

/// A streamed level-80 unit at `pos` for the macro option tests.
fn macro_unit(guid: u64, pos: [f32; 3]) -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Unit,
        display_id: None,
        position: pos,
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: false,
        fields: ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_GUID, guid as u32),
            (
                benilla_protocol::field::FIELD_OBJECT_GUID + 1,
                (guid >> 32) as u32,
            ),
            (2, 0x9),
            (FIELD_UNIT_HEALTH, 1000),
            (FIELD_UNIT_MAXHEALTH, 1000),
            (FIELD_UNIT_LEVEL, 80),
        ])
        .into_created(ObjectType::Unit),
    }
}

/// The player's create fields: level 80, full power, player-controlled, so an uncontrolled neutral unit is attackable.
fn macro_self_fields() -> Vec<(u16, u32)> {
    let mut fields = vec![
        (benilla_protocol::field::FIELD_OBJECT_GUID, ME as u32),
        (
            benilla_protocol::field::FIELD_OBJECT_GUID + 1,
            (ME >> 32) as u32,
        ),
        (FIELD_UNIT_FLAGS, 0x8),
    ];
    for p in 0..7u16 {
        fields.push((benilla_protocol::field::FIELD_UNIT_POWER1 + p, 5000));
    }
    fields
}

/// A client in the world with `before` ahead of our create, for the macro option tests.
fn macro_rig(before: Vec<SessionEvent>) -> Option<Rig> {
    let mut rig = Rig::login_after(before, &macro_self_fields())?;
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    rig.app.init_resource::<TestModifiers>();
    rig.app.add_systems(
        Update,
        apply_test_modifiers
            .after(crate::game_loop::GameLoop::Input)
            .before(crate::game_loop::GameLoop::Idle),
    );
    Some(rig)
}

/// The modifier keys a macro test holds, applied each frame after the input pass and before the idle.
#[derive(Resource, Default)]
struct TestModifiers(u8);

fn apply_test_modifiers(world: &mut World) {
    let keys = world.resource::<TestModifiers>().0;
    if let Some(mut script) = world.get_non_send_resource_mut::<benilla_ui::script::UiScript>() {
        script.set_modifier_keys(keys);
    }
}

/// The enemy locked as the selection near us, and a far unit.
const MACRO_ENEMY: u64 = 0xF130_0000_0000_7201;
const MACRO_OTHER: u64 = 0xF130_0000_0000_7202;
const MACRO_FAR: u64 = 0xF130_0000_0001_7203;
const MACRO_NEAR: [f32; 3] = [-8944.0, -132.493, 83.5312];
const MACRO_FAR_AWAY: [f32; 3] = [-8830.0, -132.493, 83.5312];
const MACRO_ICON: &str = "Interface\\Icons\\INV_Misc_QuestionMark";

/// Lock `guid` as the target, as the selection setter's tail does (`0x524bf0`).
fn lock_target(rig: &mut Rig, guid: u64) {
    let world = rig.app.world_mut();
    let entity = world
        .resource::<benilla_session::net::GuidIndex>()
        .0
        .get(&guid)
        .copied();
    {
        let mut selection = world.resource_mut::<crate::target::Selection>();
        selection.guid = Some(guid);
        selection.target = entity;
    }
    crate::windows::unit::target_set_tail(world);
}

/// Create a question-mark macro with `body`; its 1-based index.
fn create_macro(rig: &mut Rig, body: &str) -> u32 {
    lua(
        rig,
        &format!("MACRO_INDEX = CreateMacro('probe', {MACRO_ICON:?}, {body:?})"),
    );
    rig.app
        .world()
        .non_send_resource::<benilla_ui::script::UiScript>()
        .eval("return MACRO_INDEX")
        .expect("an index")
}

/// Put macros on 0-based bar `slots` as the server's table would.
fn set_macro_slots(rig: &mut Rig, slots: &[(u8, u32)]) {
    use benilla_protocol::messages::{ActionButton, ACTION_BUTTONS_SET, ACTION_KIND_MACRO};
    rig.packets(
        vec![SessionEvent::ActionButtons {
            state: ACTION_BUTTONS_SET,
            buttons: slots
                .iter()
                .map(|&(slot, action)| ActionButton {
                    slot,
                    action,
                    kind: ACTION_KIND_MACRO,
                })
                .collect(),
        }],
        2,
    );
}

/// `shift` held down or released for the frames that follow.
fn hold_shift(rig: &mut Rig, down: bool) {
    rig.app.world_mut().resource_mut::<TestModifiers>().0 = if down { 1 } else { 0 };
}

/// Whether `IsUsableAction(slot)` is lit.
fn macro_usable(rig: &mut Rig, slot: u32) -> bool {
    answer(
        rig,
        &format!("return IsUsableAction({slot}) and '1' or '0'"),
    ) == "1"
}

/// `tostring(IsActionInRange(slot[, unit]))`.
fn macro_range(rig: &mut Rig, slot: u32, unit: Option<&str>) -> String {
    let arg = unit.map_or(String::new(), |u| format!(", '{u}'"));
    answer(
        rig,
        &format!("return tostring(IsActionInRange({slot}{arg}))"),
    )
}

/// `GetMacroSpell(slot)`'s first answer, `nil` for none.
fn macro_spell(rig: &mut Rig, index: u32) -> String {
    answer(
        rig,
        &format!("local n = GetMacroSpell({index}) return tostring(n)"),
    )
}

/// `GetMacroItem(slot)`'s first answer, `nil` for none.
fn macro_item(rig: &mut Rig, index: u32) -> String {
    answer(
        rig,
        &format!("local n = GetMacroItem({index}) return tostring(n)"),
    )
}

/// The action's icon, `nil` for none.
fn macro_texture(rig: &mut Rig, slot: u32) -> String {
    answer(rig, &format!("return tostring(GetActionTexture({slot}))"))
}

/// The lines `GameTooltip:SetAction(slot)` fills, joined by `|`.
fn macro_tooltip(rig: &mut Rig, slot: u32) -> String {
    answer(
        rig,
        &format!(
            "GameTooltip:SetOwner(UIParent, 'ANCHOR_NONE') GameTooltip:SetAction({slot}) \
             local t = {{}} for i = 1, GameTooltip:NumLines() do \
             t[#t + 1] = _G['GameTooltipTextLeft' .. i]:GetText() or '' end \
             GameTooltip:Hide() return table.concat(t, '|')"
        ),
    )
}

/// The slot signals of `seen`, in order.
fn slot_signals(seen: &[Seen]) -> Vec<String> {
    pin(seen, &["ACTIONBAR_SLOT_CHANGED"], &[])
}

/// `[mod:shift] A; B` through the real verbs: the modifier picks spell, icon, tooltip and cooldown; only a moved binding signals (`0x566660`).
#[test]
fn a_macro_option_group_switches_on_the_modifier_and_signals_its_slots() {
    let cooling = SessionEvent::SpellBook {
        spell_ids: vec![FIREBALL_1, FROSTBOLT_1],
        cooldowns: vec![benilla_protocol::messages::SpellCooldown {
            spell_id: FIREBALL_1,
            item_id: 0,
            category: 0,
            spell_cd_ms: 30_000,
            category_cd_ms: 0,
        }],
    };
    let Some(mut rig) = macro_rig(vec![cooling]) else {
        return;
    };
    rig.packets(vec![macro_unit(MACRO_ENEMY, MACRO_NEAR)], 2);
    lock_target(&mut rig, MACRO_ENEMY);
    rig.run(1);
    let index = create_macro(
        &mut rig,
        "#showtooltip\n/cast [mod:shift] Fireball; Frostbolt",
    );
    set_macro_slots(&mut rig, &[(0, index)]);
    rig.take();
    assert_eq!(
        answer(
            &mut rig,
            "local t, i = GetActionInfo(1) return tostring(t) .. ':' .. tostring(i)"
        ),
        "macro:1"
    );
    assert!(macro_usable(&mut rig, 1));
    assert_eq!(macro_spell(&mut rig, 1), "Frostbolt");
    let frost_icon = macro_texture(&mut rig, 1);
    assert_ne!(frost_icon, MACRO_ICON);
    assert!(macro_tooltip(&mut rig, 1).contains("Frostbolt"));
    let cd_of = |rig: &mut Rig| {
        answer(
            rig,
            "local _, dur, en = GetActionCooldown(1) \
             return string.format('%.0f:%s', dur, tostring(en))",
        )
    };
    assert_eq!(cd_of(&mut rig), "0:1", "Frostbolt has no cooldown");
    // Shift: the first option binds and its spell's cooldown follows.
    hold_shift(&mut rig, true);
    rig.run(2);
    let seen = rig.take();
    assert_eq!(slot_signals(&seen), vec!["ACTIONBAR_SLOT_CHANGED 1"]);
    assert_eq!(macro_spell(&mut rig, 1), "Fireball");
    let fire_icon = macro_texture(&mut rig, 1);
    assert_ne!(fire_icon, frost_icon);
    assert!(
        macro_tooltip(&mut rig, 1).contains("Fireball"),
        "{}",
        macro_tooltip(&mut rig, 1)
    );
    assert_eq!(cd_of(&mut rig), "30:1", "the bound spell's cooldown");
    // A frame where nothing moved signals nothing.
    rig.take();
    rig.run(1);
    assert!(
        slot_signals(&rig.take()).is_empty(),
        "no signal on a settled frame"
    );
    // Release: back to the second option.
    hold_shift(&mut rig, false);
    rig.run(2);
    let seen = rig.take();
    assert_eq!(slot_signals(&seen), vec!["ACTIONBAR_SLOT_CHANGED 1"]);
    assert_eq!(macro_spell(&mut rig, 1), "Frostbolt");
    assert_eq!(macro_texture(&mut rig, 1), frost_icon);
    assert_eq!(cd_of(&mut rig), "0:1");
}

/// The option scan (`0x565100`-`0x56514d`): a failed group or an empty option text falls to the next line.
#[test]
fn a_macro_option_that_fails_or_is_empty_falls_to_the_next_line() {
    let Some(mut rig) = macro_rig(vec![book(&[FIREBALL_1, FROSTBOLT_1])]) else {
        return;
    };
    rig.packets(vec![macro_unit(MACRO_ENEMY, MACRO_NEAR)], 2);
    lock_target(&mut rig, MACRO_ENEMY);
    rig.run(1);
    let first = create_macro(
        &mut rig,
        "#showtooltip\n/cast [mod:shift] Fireball\n/cast Frostbolt",
    );
    let empty = create_macro(&mut rig, "#showtooltip\n/cast [mod:shift] \n/cast Fireball");
    set_macro_slots(&mut rig, &[(0, first), (1, empty)]);
    assert_eq!(
        macro_spell(&mut rig, first),
        "Frostbolt",
        "the first line's group fails"
    );
    assert_eq!(macro_spell(&mut rig, empty), "Fireball");
    hold_shift(&mut rig, true);
    rig.run(2);
    assert_eq!(
        macro_spell(&mut rig, first),
        "Fireball",
        "the first line's group passes"
    );
    assert_eq!(
        macro_spell(&mut rig, empty),
        "Fireball",
        "an empty option text falls through to the next line"
    );
    hold_shift(&mut rig, false);
    rig.run(2);
    assert_eq!(macro_spell(&mut rig, first), "Frostbolt");
}

/// A macro with no line that binds is usable with nothing bound: no spell icon, tooltip names the macro.
#[test]
fn a_macro_whose_options_all_fail_binds_nothing_and_is_not_grey() {
    let Some(mut rig) = macro_rig(vec![book(&[FIREBALL_1])]) else {
        return;
    };
    rig.packets(vec![macro_unit(MACRO_ENEMY, MACRO_NEAR)], 2);
    lock_target(&mut rig, MACRO_ENEMY);
    rig.run(1);
    let index = create_macro(&mut rig, "#showtooltip\n/cast [mod:shift] Fireball");
    set_macro_slots(&mut rig, &[(0, index)]);
    assert!(
        macro_usable(&mut rig, 1),
        "a macro that binds nothing is usable"
    );
    assert_eq!(macro_spell(&mut rig, 1), "nil");
    assert_eq!(macro_texture(&mut rig, 1), MACRO_ICON);
    assert_eq!(macro_tooltip(&mut rig, 1), "probe");
    hold_shift(&mut rig, true);
    rig.run(2);
    assert_eq!(macro_spell(&mut rig, 1), "Fireball");
    assert_ne!(macro_texture(&mut rig, 1), MACRO_ICON);
    assert!(macro_tooltip(&mut rig, 1).contains("Fireball"));
    hold_shift(&mut rig, false);
    rig.run(2);
    assert_eq!(macro_spell(&mut rig, 1), "nil");
}

/// `[target=player]` with an enemy locked far and `autoSelfCast` off: usable, and in range by the player.
#[test]
fn a_macro_target_names_the_player_over_the_locked_enemy() {
    const SHIELD: u32 = 17;
    let Some(mut rig) = macro_rig(vec![book(&[SHIELD])]) else {
        return;
    };
    lua(&mut rig, "SetCVar('autoSelfCast', '0')");
    rig.run(1);
    rig.packets(vec![macro_unit(MACRO_FAR, MACRO_FAR_AWAY)], 2);
    lock_target(&mut rig, MACRO_FAR);
    rig.run(1);
    let targeted = create_macro(
        &mut rig,
        "#showtooltip\n/cast [target=player] Power Word: Shield",
    );
    set_macro_slots(&mut rig, &[(0, targeted)]);
    assert!(
        macro_usable(&mut rig, 1),
        "a macro aimed at us is usable with an enemy locked"
    );
    assert_eq!(
        macro_range(&mut rig, 1, None),
        "1",
        "in range by the player, out of the locked enemy's"
    );
    assert!(macro_tooltip(&mut rig, 1).contains("Power Word: Shield"));
    lua(&mut rig, "SetCVar('autoSelfCast', '1')");
    rig.run(1);
}

/// The usable walk reads the macro's target for its target legs (`0x80b5d0`): a target-aura-state spell tests the macro's unit.
#[test]
fn a_macros_target_takes_the_usable_checks_target_legs() {
    use benilla_protocol::field::FIELD_UNIT_AURASTATE;
    let Some(mut rig) = macro_rig(vec![book(&[FIREBALL_1])]) else {
        return;
    };
    rig.packets(
        vec![
            macro_unit(MACRO_ENEMY, MACRO_NEAR),
            macro_unit(MACRO_OTHER, MACRO_NEAR),
        ],
        2,
    );
    lock_target(&mut rig, MACRO_ENEMY);
    rig.run(1);
    // Fireball's row stands for a spell whose usable check reads the target's aura state (bit 1).
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::action::Spells>()
        .catalog = benilla_formats::SpellCatalog::from_displays(
        [(
            FIREBALL_1,
            benilla_formats::SpellDisplay {
                name: "Fireball".into(),
                implicit_target_a1: 6,
                target_aura_state: 2,
                ..Default::default()
            },
        )]
        .into_iter()
        .collect(),
    );
    rig.app
        .world_mut()
        .non_send_resource_mut::<benilla_ui::script::UiScript>()
        .set_focus_guid(MACRO_OTHER);
    rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: MACRO_OTHER,
            fields: ObjectFields::from_pairs(&[(FIELD_UNIT_AURASTATE, 0x2)]),
        }],
        2,
    );
    let aimed = create_macro(&mut rig, "#showtooltip\n/cast [target=focus] Fireball");
    let plain = create_macro(&mut rig, "#showtooltip\n/cast Fireball");
    set_macro_slots(&mut rig, &[(0, aimed), (1, plain)]);
    assert!(
        macro_usable(&mut rig, 1),
        "the macro's own unit holds the aura state"
    );
    assert!(!macro_usable(&mut rig, 2), "the locked target does not");
    // Swap the states; the locked target's aura state moving runs the full usable update.
    rig.packets(
        vec![
            SessionEvent::ObjectValues {
                guid: MACRO_OTHER,
                fields: ObjectFields::from_pairs(&[(FIELD_UNIT_AURASTATE, 0)]),
            },
            SessionEvent::ObjectValues {
                guid: MACRO_ENEMY,
                fields: ObjectFields::from_pairs(&[(FIELD_UNIT_AURASTATE, 0x2)]),
            },
        ],
        2,
    );
    assert!(
        !macro_usable(&mut rig, 1),
        "the macro's unit lost the aura state"
    );
    assert!(macro_usable(&mut rig, 2), "the locked target has it now");
}

/// The unit alone changing under the same spell moves the binding: its slot signals and the range follows the macro's unit.
#[test]
fn a_macros_unit_alone_changing_binds_the_same_spell_again() {
    let Some(mut rig) = macro_rig(vec![book(&[FIREBALL_1])]) else {
        return;
    };
    rig.packets(
        vec![
            macro_unit(MACRO_ENEMY, MACRO_NEAR),
            macro_unit(MACRO_OTHER, MACRO_NEAR),
            macro_unit(MACRO_FAR, MACRO_FAR_AWAY),
        ],
        2,
    );
    lock_target(&mut rig, MACRO_ENEMY);
    rig.run(1);
    let index = create_macro(&mut rig, "#showtooltip\n/cast [target=focus] Fireball");
    set_macro_slots(&mut rig, &[(0, index)]);
    rig.take();
    // No focus: the stored guid is `0xffffffff_fffffffe` (`0x60b00c`), which no object answers, so the range is nil (`0x809648`).
    assert!(macro_usable(&mut rig, 1));
    assert_eq!(macro_range(&mut rig, 1, None), "nil");
    let set_focus = |rig: &mut Rig, guid: u64| {
        rig.app
            .world_mut()
            .non_send_resource_mut::<benilla_ui::script::UiScript>()
            .set_focus_guid(guid);
    };
    set_focus(&mut rig, MACRO_OTHER);
    rig.run(2);
    let seen = rig.take();
    assert_eq!(
        slot_signals(&seen),
        vec!["ACTIONBAR_SLOT_CHANGED 1"],
        "the target guid alone moved the binding"
    );
    assert_eq!(macro_spell(&mut rig, 1), "Fireball", "the spell stayed");
    assert_eq!(macro_range(&mut rig, 1, None), "1");
    set_focus(&mut rig, MACRO_FAR);
    rig.run(2);
    let seen = rig.take();
    assert_eq!(slot_signals(&seen), vec!["ACTIONBAR_SLOT_CHANGED 1"]);
    assert_eq!(macro_spell(&mut rig, 1), "Fireball");
    assert_eq!(
        macro_range(&mut rig, 1, None),
        "0",
        "out of range by the far focus though the locked target is near"
    );
    assert_eq!(
        macro_range(&mut rig, 1, Some("target")),
        "1",
        "an explicit unit stands over the macro's own"
    );
    assert_eq!(
        macro_range(&mut rig, 1, Some("player")),
        "nil",
        "Fireball cannot take the player"
    );
}

/// `@focus` with no focus names nobody: guid `0xffffffff_fffffffe` (`0x60b00c`), which no object answers, so the range is nil (`0x809648`) and the locked target is never read.
#[test]
fn an_absent_focus_reads_the_locked_target() {
    let Some(mut rig) = macro_rig(vec![book(&[FIREBALL_1])]) else {
        return;
    };
    rig.packets(vec![macro_unit(MACRO_ENEMY, MACRO_NEAR)], 2);
    lock_target(&mut rig, MACRO_ENEMY);
    rig.run(1);
    let index = create_macro(&mut rig, "#showtooltip\n/cast [@focus] Fireball");
    set_macro_slots(&mut rig, &[(0, index)]);
    assert!(macro_usable(&mut rig, 1));
    assert_eq!(macro_range(&mut rig, 1, None), "nil");
    assert_eq!(macro_spell(&mut rig, 1), "Fireball");
}

/// Option groups on `/castsequence`, `/castrandom`, `/use` and `/equipslot`.
#[test]
fn a_group_picks_the_castsequence_castrandom_use_and_equipslot_line() {
    use benilla_protocol::field::{
        FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_PACK_SLOT_1,
    };
    const STONE: u32 = 6948;
    const STONE_GUID: u64 = 0x4000_0000_0000_0730;
    let Some(mut rig) = macro_rig(vec![book(&[FIREBALL_1, FROSTBOLT_1])]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    rig.packets(vec![macro_unit(MACRO_ENEMY, MACRO_NEAR)], 2);
    lock_target(&mut rig, MACRO_ENEMY);
    rig.run(1);
    let mut stone = crate::items::test_template("Probe Stone");
    stone.stackable = 20;
    rig.packets(
        vec![SessionEvent::ItemTemplate {
            entry: STONE,
            info: Some(Box::new(stone)),
        }],
        2,
    );
    let owned = [
        (FIELD_OBJECT_ENTRY, STONE),
        (FIELD_ITEM_OWNER, ME as u32),
        (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
        (FIELD_ITEM_CONTAINED, ME as u32),
        (FIELD_ITEM_CONTAINED + 1, (ME >> 32) as u32),
        (FIELD_ITEM_STACK_COUNT, 3),
    ];
    rig.packets(
        vec![
            SessionEvent::ItemCreate {
                guid: STONE_GUID,
                container: false,
                fields: ObjectFields::from_pairs(&owned).into_created(ObjectType::Item),
            },
            self_values(&[
                (FIELD_PLAYER_PACK_SLOT_1, STONE_GUID as u32),
                (FIELD_PLAYER_PACK_SLOT_1 + 1, (STONE_GUID >> 32) as u32),
            ]),
        ],
        3,
    );
    let seq = create_macro(
        &mut rig,
        "#showtooltip\n/castsequence [mod:shift] Fireball, Frostbolt",
    );
    let rnd = create_macro(
        &mut rig,
        "#showtooltip\n/castrandom [mod:shift] Fireball, Frostbolt",
    );
    let used = create_macro(&mut rig, "#showtooltip\n/use [mod:shift] Probe Stone");
    let equip = create_macro(
        &mut rig,
        "#showtooltip\n/equipslot [mod:shift] 16 Probe Stone",
    );
    set_macro_slots(&mut rig, &[(0, seq), (1, rnd), (2, used), (3, equip)]);
    for index in [seq, rnd, used, equip] {
        assert_eq!(
            macro_spell(&mut rig, index),
            "nil",
            "group fails: macro {index}"
        );
        assert_eq!(
            macro_item(&mut rig, index),
            "nil",
            "group fails: macro {index}"
        );
    }
    hold_shift(&mut rig, true);
    rig.run(2);
    assert_eq!(macro_spell(&mut rig, seq), "Fireball");
    assert_eq!(macro_spell(&mut rig, rnd), "Fireball");
    assert_eq!(macro_item(&mut rig, used), "Probe Stone");
    assert_eq!(
        answer(&mut rig, "return tostring(GetActionCount(3))"),
        "3",
        "the item's stack count through the macro slot"
    );
    assert_eq!(macro_item(&mut rig, equip), "Probe Stone");
    hold_shift(&mut rig, false);
    rig.run(2);
    assert_eq!(macro_spell(&mut rig, seq), "nil");
    assert_eq!(macro_spell(&mut rig, rnd), "nil");
    assert_eq!(macro_item(&mut rig, used), "nil");
    assert_eq!(macro_item(&mut rig, equip), "nil");
}

/// The combo-point leg asks the macro's own unit (`0x80b7ff`), not the locked target.
#[test]
fn a_macros_unit_takes_the_combo_point_leg() {
    const EVISCERATE: u32 = 2098;
    let Some(mut rig) = macro_rig(vec![book(&[EVISCERATE])]) else {
        return;
    };
    rig.packets(
        vec![
            macro_unit(MACRO_ENEMY, MACRO_NEAR),
            macro_unit(MACRO_OTHER, MACRO_NEAR),
        ],
        2,
    );
    lock_target(&mut rig, MACRO_ENEMY);
    rig.run(1);
    // A main-hand weapon: Eviscerate's equipped-item gate needs a weapon in hand.
    const WEAPON_ENTRY: u32 = 25;
    const WEAPON_GUID: u64 = 0x4000_0000_0000_0aaa;
    rig.packets(
        vec![
            SessionEvent::ItemCreate {
                guid: WEAPON_GUID,
                container: false,
                fields: ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_OBJECT_ENTRY,
                    WEAPON_ENTRY,
                )])
                .into_created(ObjectType::Item),
            },
            self_values(&[
                (
                    benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD + 30,
                    WEAPON_GUID as u32,
                ),
                (
                    benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD + 31,
                    (WEAPON_GUID >> 32) as u32,
                ),
            ]),
        ],
        2,
    );
    let index = create_macro(&mut rig, "#showtooltip\n/cast [target=focus] Eviscerate");
    set_macro_slots(&mut rig, &[(0, index)]);
    rig.app
        .world_mut()
        .non_send_resource_mut::<benilla_ui::script::UiScript>()
        .set_focus_guid(MACRO_OTHER);
    rig.run(2);
    // Points banked on the locked target alone: none on the macro's unit.
    rig.packets(
        vec![SessionEvent::ComboPoints {
            target: MACRO_ENEMY,
            points: 3,
        }],
        2,
    );
    assert!(
        !macro_usable(&mut rig, 1),
        "no combo points on the macro's unit yet"
    );
    rig.packets(
        vec![SessionEvent::ComboPoints {
            target: MACRO_OTHER,
            points: 3,
        }],
        2,
    );
    assert!(
        macro_usable(&mut rig, 1),
        "the combo-point leg asks the macro's own unit"
    );
}

/// An unknown condition posts its message on the group's first parse only (`0x5f0ed2`, `0x5f0f91`).
#[test]
fn an_unknown_condition_posts_its_message_once_not_each_frame() {
    let Some(mut rig) = macro_rig(vec![book(&[FIREBALL_1])]) else {
        return;
    };
    rig.packets(vec![macro_unit(MACRO_ENEMY, MACRO_NEAR)], 2);
    lock_target(&mut rig, MACRO_ENEMY);
    rig.run(1);
    lua(
        &mut rig,
        r#"OPT_ERR = 0
           local f = CreateFrame('Frame')
           f:RegisterEvent('CHAT_MSG_SYSTEM')
           f:SetScript('OnEvent', function(_, _, msg)
               if msg == 'Unknown macro option: bogus' then OPT_ERR = OPT_ERR + 1 end
           end)"#,
    );
    let index = create_macro(&mut rig, "#showtooltip\n/cast [bogus] Fireball");
    set_macro_slots(&mut rig, &[(0, index)]);
    rig.run(3);
    assert_eq!(
        answer(&mut rig, "return tostring(OPT_ERR)"),
        "1",
        "the first parse posted it"
    );
    rig.run(5);
    assert_eq!(
        answer(&mut rig, "return tostring(OPT_ERR)"),
        "1",
        "no message on later frames"
    );
    assert_eq!(macro_spell(&mut rig, 1), "Fireball");
}

/// The shift key down or up in the next frame, as the window delivers it, the window in front so the key stays held.
fn shift_key(rig: &mut Rig, down: bool) {
    let world = rig.app.world_mut();
    let mut windows = world.query::<&mut Window>();
    for mut window in windows.iter_mut(world) {
        window.focused = true;
    }
    super::frame_order_characterization_tests::key_code(rig, KeyCode::ShiftLeft, down);
}

/// A client in the world that knows `spells`, its commands dropped, past the loading screen that swallows keys.
fn option_rig(spells: &[u32]) -> Option<Rig> {
    let mut rig = Rig::login_after(vec![book(spells)], &macro_self_fields())?;
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    super::input_characterization_tests::uncovered(&mut rig);
    Some(rig)
}

/// `guid` as the focus, 0 for none.
fn set_focus(rig: &mut Rig, guid: u64) {
    rig.app
        .world_mut()
        .non_send_resource_mut::<benilla_ui::script::UiScript>()
        .set_focus_guid(guid);
}

/// Fireball's record with `change` applied, the only row of the spell table.
fn only_fireball(rig: &mut Rig, change: impl FnOnce(&mut benilla_formats::SpellDisplay)) {
    let mut row = benilla_formats::SpellDisplay {
        name: "Fireball".into(),
        implicit_target_a1: 6,
        ..Default::default()
    };
    change(&mut row);
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::action::Spells>()
        .catalog = benilla_formats::SpellCatalog::from_displays([(FIREBALL_1, row)].into());
}

/// An owned item `guid` of `entry` named `name`, in the player's own slot `slot`.
fn give_item(rig: &mut Rig, guid: u64, entry: u32, name: &str, slot: u16) {
    use benilla_protocol::field::{
        FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_INV_SLOT_HEAD,
    };
    let (lo, hi) = (ME as u32, (ME >> 32) as u32);
    let fields = [
        (FIELD_OBJECT_ENTRY, entry),
        (FIELD_ITEM_OWNER, lo),
        (FIELD_ITEM_OWNER + 1, hi),
        (FIELD_ITEM_CONTAINED, lo),
        (FIELD_ITEM_CONTAINED + 1, hi),
        (FIELD_ITEM_STACK_COUNT, 1),
    ];
    let head = FIELD_PLAYER_INV_SLOT_HEAD + slot * 2;
    rig.packets(
        vec![
            SessionEvent::ItemTemplate {
                entry,
                info: Some(Box::new(crate::items::test_template(name))),
            },
            SessionEvent::ItemCreate {
                guid,
                container: false,
                fields: ObjectFields::from_pairs(&fields).into_created(ObjectType::Item),
            },
            self_values(&[(head, guid as u32), (head + 1, (guid >> 32) as u32)]),
        ],
        3,
    );
}

/// The shift key itself swaps the option (`0x5650c0` at the frame's pass `0x566660`): each slot of the macro signals once (`0x5aa920`) with the new binding already stored (`0x5653ef`), and a still frame signals none.
#[test]
fn a_shift_press_rebinds_a_macro_before_its_slots_signal() {
    let Some(mut rig) = option_rig(&[FIREBALL_1, FROSTBOLT_1]) else {
        return;
    };
    let index = create_macro(&mut rig, "/cast [mod:shift] Fireball; Frostbolt");
    set_macro_slots(&mut rig, &[(0, index), (6, index)]);
    lua(
        &mut rig,
        "AT_SIGNAL = {} local f = CreateFrame('Frame') f:RegisterEvent('ACTIONBAR_SLOT_CHANGED') \
         f:SetScript('OnEvent', function(_, _, slot) \
           AT_SIGNAL[#AT_SIGNAL + 1] = slot .. '=' .. tostring((GetMacroSpell(1))) .. '=' \
             .. tostring(GetActionTexture(slot) == select(3, GetSpellInfo('Fireball'))) end)",
    );
    let signals = |rig: &mut Rig| {
        answer(
            rig,
            "local t = table.concat(AT_SIGNAL, ' ') AT_SIGNAL = {} return t",
        )
    };
    assert_eq!(macro_spell(&mut rig, index), "Frostbolt");
    shift_key(&mut rig, true);
    rig.run(1);
    assert_eq!(signals(&mut rig), "1=Fireball=true 7=Fireball=true");
    rig.run(3);
    assert_eq!(signals(&mut rig), "", "held still, nothing moves");
    shift_key(&mut rig, false);
    rig.run(1);
    assert_eq!(signals(&mut rig), "1=Frostbolt=false 7=Frostbolt=false");
    rig.run(3);
    assert_eq!(signals(&mut rig), "");
}

/// Only a text that opens with `[` is scanned (`0x565114`): a plain line keeps its `;`, so it names nothing and greys (`0x565375`), where the same options behind a group bind.
#[test]
fn a_macro_line_with_no_leading_group_keeps_its_semicolon() {
    let Some(mut rig) = option_rig(&[FIREBALL_1, FROSTBOLT_1]) else {
        return;
    };
    let plain = create_macro(&mut rig, "/cast Fireball; Frostbolt");
    let grouped = create_macro(&mut rig, "/cast [nomod] Fireball; Frostbolt");
    let late = create_macro(&mut rig, "/cast Fireball [nomod]; Frostbolt");
    set_macro_slots(&mut rig, &[(0, plain), (1, grouped), (2, late)]);
    assert_eq!(macro_spell(&mut rig, plain), "nil");
    assert_eq!(macro_spell(&mut rig, grouped), "Fireball");
    assert_eq!(macro_spell(&mut rig, late), "nil");
    assert!(!macro_usable(&mut rig, 1));
    assert!(macro_usable(&mut rig, 2));
    assert!(!macro_usable(&mut rig, 3));
}

/// A failed or empty line passes the walk on (`0x56512d`, `0x565139`), and the line picked is read as its own command, a `/castrandom` cut at its comma (`0x565163`).
#[test]
fn the_picked_macro_line_is_read_as_its_own_command() {
    let Some(mut rig) = option_rig(&[FIREBALL_1, FROSTBOLT_1]) else {
        return;
    };
    let failed = create_macro(
        &mut rig,
        "/cast [mod:shift] Fireball; [mod:ctrl] Fireball\n/castrandom [nomod] Frostbolt, Fireball",
    );
    let empty = create_macro(
        &mut rig,
        "/cast [nomod] ; Fireball\n/castrandom Frostbolt, Fireball",
    );
    set_macro_slots(&mut rig, &[(0, failed), (1, empty)]);
    assert_eq!(macro_spell(&mut rig, failed), "Frostbolt");
    assert_eq!(macro_spell(&mut rig, empty), "Frostbolt");
    assert!(macro_usable(&mut rig, 1));
    assert!(macro_usable(&mut rig, 2));
}

/// No line left binds item 0 and spell 0 (`0x565148`-`0x56537f`), lit with nothing to show (`0x5aa0cf`); a passing line that names nothing binds spell -1 (`0x565375`), grey.
#[test]
fn a_macro_with_no_passing_line_is_lit_and_one_naming_nothing_is_grey() {
    let Some(mut rig) = option_rig(&[FIREBALL_1]) else {
        return;
    };
    let none = create_macro(
        &mut rig,
        "#showtooltip\n/cast [mod:shift] Fireball\n/cast [nomod]",
    );
    let bad = create_macro(&mut rig, "#showtooltip\n/cast [nomod] Nosuchspell");
    set_macro_slots(&mut rig, &[(0, none), (1, bad)]);
    let info = |rig: &mut Rig, slot: u32| {
        answer(
            rig,
            &format!(
                "local kind, id = GetActionInfo({slot}) local s, d = GetActionCooldown({slot}) \
                 return strjoin(' ', tostringall(kind, id, s, d, IsActionInRange({slot}) or 'nil', \
                 IsUsableAction({slot}) or 'nil'))"
            ),
        )
    };
    assert_eq!(info(&mut rig, 1), format!("macro {none} 0 0 nil 1"));
    assert_eq!(info(&mut rig, 2), format!("macro {bad} 0 0 nil nil"));
    assert_eq!(macro_texture(&mut rig, 1), MACRO_ICON);
    assert_eq!(macro_tooltip(&mut rig, 1), "probe");
}

/// The usable walk takes the macro's own unit in the target legs (`0x5aa1b4`, `0x80b9a2`): with `autoSelfCast` 0 a friendly target-aura spell greys on the locked enemy and lights at `[target=player]`, in range by the player (`0x5a9547`).
#[test]
fn a_shield_macro_aimed_at_us_lights_where_the_plain_one_greys() {
    const SHIELD: u32 = 17;
    let Some(mut rig) = option_rig(&[SHIELD]) else {
        return;
    };
    lua(&mut rig, "SetCVar('autoSelfCast', '0')");
    rig.packets(vec![macro_unit(MACRO_FAR, MACRO_FAR_AWAY)], 2);
    lock_target(&mut rig, MACRO_FAR);
    let aimed = create_macro(&mut rig, "/cast [target=player] Power Word: Shield");
    let plain = create_macro(&mut rig, "/cast [nomod] Power Word: Shield");
    set_macro_slots(&mut rig, &[(0, aimed), (1, plain)]);
    assert!(macro_usable(&mut rig, 1));
    assert!(!macro_usable(&mut rig, 2));
    assert_eq!(macro_range(&mut rig, 1, None), "1");
    assert_ne!(macro_range(&mut rig, 2, None), "1");
}

/// The stored guid is part of the moved test (`0x5653dc`-`0x5653ea`): `@focus` going from one unit to another under one spell signals the slot, and the range follows it (`0x5a9547`), a unit the caller names first (`0x5a9525`).
#[test]
fn a_focus_macro_moves_with_the_focus_under_one_spell() {
    let Some(mut rig) = option_rig(&[FIREBALL_1]) else {
        return;
    };
    rig.packets(
        vec![
            macro_unit(MACRO_ENEMY, MACRO_NEAR),
            macro_unit(MACRO_FAR, MACRO_FAR_AWAY),
        ],
        2,
    );
    lock_target(&mut rig, MACRO_FAR);
    set_focus(&mut rig, MACRO_ENEMY);
    let index = create_macro(&mut rig, "/cast [@focus,nomod] Fireball");
    set_macro_slots(&mut rig, &[(3, index)]);
    assert_eq!(macro_range(&mut rig, 4, None), "1");
    assert_eq!(macro_range(&mut rig, 4, Some("target")), "0");
    rig.take();
    rig.run(2);
    assert!(slot_signals(&rig.take()).is_empty());
    lock_target(&mut rig, MACRO_ENEMY);
    set_focus(&mut rig, MACRO_FAR);
    rig.take();
    rig.run(1);
    assert_eq!(slot_signals(&rig.take()), ["ACTIONBAR_SLOT_CHANGED 4"]);
    assert_eq!(macro_range(&mut rig, 4, None), "0");
    assert_eq!(macro_range(&mut rig, 4, Some("target")), "1");
}

/// `SetMacroSpell` writes the same record field the resolve does (`[rec+0x578]`): the range reads its unit, and a body edit's resolve replaces it.
#[test]
fn a_macro_spells_set_unit_and_a_resolved_one_are_the_same_field() {
    let Some(mut rig) = option_rig(&[FIREBALL_1]) else {
        return;
    };
    rig.packets(
        vec![
            macro_unit(MACRO_ENEMY, MACRO_NEAR),
            macro_unit(MACRO_FAR, MACRO_FAR_AWAY),
        ],
        2,
    );
    lock_target(&mut rig, MACRO_ENEMY);
    set_focus(&mut rig, MACRO_FAR);
    let index = create_macro(&mut rig, "/say hi");
    set_macro_slots(&mut rig, &[(0, index)]);
    lua(&mut rig, "SetMacroSpell(1, 'Fireball', 'focus')");
    rig.run(1);
    assert_eq!(macro_range(&mut rig, 1, None), "0");
    lua(&mut rig, "EditMacro(1, nil, nil, '/cast Fireball')");
    rig.run(1);
    assert_eq!(
        macro_range(&mut rig, 1, None),
        "1",
        "the plain line has no unit"
    );
}

/// A stored guid with no object in view finds no unit: the target legs fail a target aura state (`0x80ba13`-`0x80ba18`) and the range answers nil (`0x809648`), whatever the locked target is.
#[test]
fn a_macro_unit_out_of_view_never_reads_the_locked_target() {
    use benilla_protocol::field::FIELD_UNIT_AURASTATE;
    let Some(mut rig) = option_rig(&[FIREBALL_1]) else {
        return;
    };
    rig.packets(vec![macro_unit(MACRO_ENEMY, MACRO_NEAR)], 2);
    lock_target(&mut rig, MACRO_ENEMY);
    set_focus(&mut rig, MACRO_OTHER);
    let aimed = create_macro(&mut rig, "/cast [@focus] Fireball");
    let plain = create_macro(&mut rig, "/cast [nomod] Fireball");
    set_macro_slots(&mut rig, &[(0, aimed), (1, plain)]);
    assert_eq!(macro_range(&mut rig, 1, None), "nil");
    assert_eq!(macro_range(&mut rig, 2, None), "1");
    only_fireball(&mut rig, |row| row.target_aura_state = 2);
    rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: MACRO_ENEMY,
            fields: ObjectFields::from_pairs(&[(FIELD_UNIT_AURASTATE, 0x2)]),
        }],
        2,
    );
    assert!(!macro_usable(&mut rig, 1));
    assert!(macro_usable(&mut rig, 2));
}

/// The combo-point leg asks with the macro's unit (`0x80b7ff`-`0x80b809`): points on the focus light its finisher and grey the plain one, and points on the locked target the other way round.
#[test]
fn a_finisher_macro_lights_by_the_points_on_its_own_unit() {
    let Some(mut rig) = option_rig(&[FIREBALL_1]) else {
        return;
    };
    rig.packets(
        vec![
            macro_unit(MACRO_ENEMY, MACRO_NEAR),
            macro_unit(MACRO_OTHER, MACRO_NEAR),
        ],
        2,
    );
    lock_target(&mut rig, MACRO_ENEMY);
    set_focus(&mut rig, MACRO_OTHER);
    only_fireball(&mut rig, |row| row.attributes_ex = 0x10_0000);
    let aimed = create_macro(&mut rig, "/cast [@focus] Fireball");
    let plain = create_macro(&mut rig, "/cast [nomod] Fireball");
    set_macro_slots(&mut rig, &[(0, aimed), (1, plain)]);
    for (target, lit) in [(MACRO_OTHER, (true, false)), (MACRO_ENEMY, (false, true))] {
        rig.packets(vec![SessionEvent::ComboPoints { target, points: 2 }], 2);
        let now = (macro_usable(&mut rig, 1), macro_usable(&mut rig, 2));
        assert_eq!(now, lit, "points on {target:#x}");
    }
}

/// Each command kind reads the scan's text: a sequence its own step (`0x56522c`), `/castrandom` its first entry (`0x565243`), `/use` a name or a slot number (`0x5651a2`), `/equipslot` past its slot number (`0x565177`), and `#show` as a cast.
#[test]
fn every_macro_command_reads_the_option_its_group_picks() {
    let Some(mut rig) = option_rig(&[FIREBALL_1, FROSTBOLT_1]) else {
        return;
    };
    // The first trinket slot is player slot 12, `13` to a macro; the second is slot 13.
    give_item(&mut rig, 0x4000_0000_0000_0a01, 25, "Probe Charm", 12);
    give_item(&mut rig, 0x4000_0000_0000_0a02, 6948, "Probe Stone", 13);
    let bodies = [
        "/castsequence [mod:shift] Fireball, Frostbolt; Frostbolt, Fireball",
        "/castrandom [mod:shift] Fireball, Frostbolt; Frostbolt, Fireball",
        "/use [mod:shift] 13; Probe Stone",
        "/equipslot [mod:shift] 14 Probe Charm; 14 Probe Stone",
        "#showtooltip [mod:shift] Fireball; Frostbolt\n/say hi",
    ];
    let indices: Vec<u32> = bodies.iter().map(|b| create_macro(&mut rig, b)).collect();
    let slots: Vec<(u8, u32)> = (0u8..).zip(indices.iter().copied()).collect();
    set_macro_slots(&mut rig, &slots);
    let bound = |rig: &mut Rig| {
        indices
            .iter()
            .map(|&i| (macro_spell(rig, i), macro_item(rig, i)))
            .map(|(spell, item)| if spell == "nil" { item } else { spell })
            .collect::<Vec<_>>()
    };
    let up = [
        "Frostbolt",
        "Frostbolt",
        "Probe Stone",
        "Probe Stone",
        "Frostbolt",
    ];
    let down = [
        "Fireball",
        "Fireball",
        "Probe Charm",
        "Probe Charm",
        "Fireball",
    ];
    assert_eq!(bound(&mut rig), up);
    shift_key(&mut rig, true);
    rig.run(1);
    assert_eq!(bound(&mut rig), down);
    shift_key(&mut rig, false);
    rig.run(1);
    assert_eq!(bound(&mut rig), up);
}

/// An equip line its group picks names no spell (`0x565349`-`0x565351`): the slot greys where `/use` of the same text binds the spell.
#[test]
fn an_equip_macros_picked_option_never_names_a_spell() {
    let Some(mut rig) = option_rig(&[FIREBALL_1]) else {
        return;
    };
    let equip = create_macro(&mut rig, "/equip [nomod] Fireball");
    let slot = create_macro(&mut rig, "/equipslot [nomod] 16 Fireball");
    let used = create_macro(&mut rig, "/use [nomod] Fireball");
    set_macro_slots(&mut rig, &[(0, equip), (1, slot), (2, used)]);
    let lit = [1, 2, 3].map(|slot| macro_usable(&mut rig, slot));
    assert_eq!(lit, [false, false, true]);
}

/// A dynamic macro on no slot resolves as a verb reads it (`0x566ac0`), its groups scanned inside the call.
#[test]
fn a_macro_off_the_bar_scans_its_groups_when_read() {
    let Some(mut rig) = option_rig(&[FIREBALL_1, FROSTBOLT_1]) else {
        return;
    };
    let index = create_macro(&mut rig, "/cast [mod:shift] Fireball; Frostbolt");
    let icon_is = |rig: &mut Rig, spell: &str| {
        let read =
            format!("select(2, GetMacroInfo({index})) == select(3, GetSpellInfo('{spell}'))");
        answer(rig, &format!("return tostring({read})")) == "true"
    };
    assert!(icon_is(&mut rig, "Frostbolt"));
    shift_key(&mut rig, true);
    rig.run(1);
    assert!(icon_is(&mut rig, "Fireball"));
    assert_eq!(macro_spell(&mut rig, index), "Fireball");
}

/// The book update resolves an unresolved macro through the option scan (`0x566160` -> `0x5650c0`), on the bar or not.
#[test]
fn a_learned_spell_binds_the_macro_whose_group_names_it() {
    use crate::windows::macros::{BoundSpell, MacroBoundSpells};
    let Some(mut rig) = option_rig(&[FIREBALL_1]) else {
        return;
    };
    let index = create_macro(&mut rig, "/cast [nomod] Frostbolt; Fireball");
    let bound = |rig: &Rig| {
        let records = rig.app.world().resource::<MacroBoundSpells>();
        records.0.get(&index).copied()
    };
    assert_eq!(bound(&rig), Some(BoundSpell::Unresolved));
    rig.packets(
        vec![SessionEvent::SpellLearned {
            spell_id: FROSTBOLT_1,
        }],
        2,
    );
    assert_eq!(bound(&rig), Some(BoundSpell::Spell(FROSTBOLT_1)));
}

/// An enemy spell that binds no unit refuses by the locked target (`0x80d7ca`-`0x80d7e3`), not by the unit the cast was aimed at.
#[test]
fn a_fireball_at_ourselves_refuses_by_the_locked_target() {
    let Some(mut rig) = option_rig(&[FIREBALL_1]) else {
        return;
    };
    lua(
        &mut rig,
        "SetCVar('autoSelfCast', '0') CAST_ERR = {} local f = CreateFrame('Frame') \
         f:RegisterEvent('UI_ERROR_MESSAGE') \
         f:SetScript('OnEvent', function(_, _, m) CAST_ERR[#CAST_ERR + 1] = m end)",
    );
    rig.packets(vec![macro_unit(MACRO_ENEMY, MACRO_NEAR)], 2);
    let refusal = |rig: &mut Rig, unit: &str| {
        lua(rig, &format!("CastSpellByName('Fireball', '{unit}')"));
        rig.run(2);
        answer(
            rig,
            "local t = table.concat(CAST_ERR, '|') CAST_ERR = {} return t",
        )
    };
    let text = |rig: &mut Rig, name: &str| answer(rig, &format!("return {name}"));
    let no_target = text(&mut rig, "ERR_GENERIC_NO_TARGET");
    let bad_target = text(&mut rig, "SPELL_FAILED_BAD_TARGETS");
    assert_eq!(refusal(&mut rig, "player"), no_target);
    lock_target(&mut rig, MACRO_ENEMY);
    assert_eq!(refusal(&mut rig, "player"), bad_target);
}

/// A group's unknown condition posts once for the group's text (`0x5f0ed2`, `0x5f0f91`), however many frames and macros scan it, and a new text posts again.
#[test]
fn an_unknown_macro_condition_posts_once_for_each_group_text() {
    let Some(mut rig) = option_rig(&[FIREBALL_1]) else {
        return;
    };
    lua(
        &mut rig,
        "UNKNOWN = {} hooksecurefunc(DEFAULT_CHAT_FRAME, 'AddMessage', function(_, m) \
           if m and m:find('Unknown macro option', 1, true) then \
             UNKNOWN[#UNKNOWN + 1] = m:match('%a+$') end end)",
    );
    let first = create_macro(&mut rig, "/cast [probeword] Fireball");
    set_macro_slots(&mut rig, &[(0, first)]);
    rig.run(4);
    let posted = |rig: &mut Rig| answer(rig, "return table.concat(UNKNOWN, ' ')");
    assert_eq!(posted(&mut rig), "probeword");
    assert_eq!(
        macro_spell(&mut rig, first),
        "Fireball",
        "an unknown word holds"
    );
    let second = create_macro(&mut rig, "/cast [probeword] Fireball");
    let third = create_macro(&mut rig, "/cast [nomod,probeword] Fireball");
    set_macro_slots(&mut rig, &[(0, first), (1, second), (2, third)]);
    rig.run(4);
    assert_eq!(posted(&mut rig), "probeword probeword");
}

/// A passed group's unit stays in the target cell for a later plain line (`0x5ef676`, `0x565381`).
#[test]
fn bug_a_passed_groups_unit_stays_for_the_next_line() {
    let Some(mut rig) = option_rig(&[FIREBALL_1]) else {
        return;
    };
    rig.packets(
        vec![
            macro_unit(MACRO_ENEMY, MACRO_NEAR),
            macro_unit(MACRO_FAR, MACRO_FAR_AWAY),
        ],
        2,
    );
    lock_target(&mut rig, MACRO_ENEMY);
    set_focus(&mut rig, MACRO_FAR);
    let index = create_macro(&mut rig, "/cast [target=focus]\n/cast Fireball");
    let cleared = create_macro(&mut rig, "/cast [target=focus]\n/cast [nomod] Fireball");
    set_macro_slots(&mut rig, &[(0, index), (1, cleared)]);
    assert_eq!(macro_spell(&mut rig, index), "Fireball");
    assert_eq!(macro_range(&mut rig, 2, None), "1");
    assert_eq!(macro_range(&mut rig, 1, None), "0");
}

/// A cast at a known token naming nobody refuses with 0xb (`0x80d73a`-`0x80d74b`), whatever is locked.
#[test]
fn bug_a_cast_at_an_absent_focus_has_no_target() {
    let Some(mut rig) = option_rig(&[FIREBALL_1]) else {
        return;
    };
    lua(
        &mut rig,
        "SetCVar('autoSelfCast', '0') CAST_ERR = {} local f = CreateFrame('Frame') \
         f:RegisterEvent('UI_ERROR_MESSAGE') \
         f:SetScript('OnEvent', function(_, _, m) CAST_ERR[#CAST_ERR + 1] = m end)",
    );
    rig.packets(vec![macro_unit(MACRO_ENEMY, MACRO_NEAR)], 2);
    lock_target(&mut rig, MACRO_ENEMY);
    lua(&mut rig, "CastSpellByName('Fireball', 'focus')");
    rig.run(2);
    assert_eq!(
        answer(
            &mut rig,
            "return table.concat(CAST_ERR, '|') == ERR_GENERIC_NO_TARGET and 'ok' or table.concat(CAST_ERR, '|')"
        ),
        "ok"
    );
}

/// A handler in the dynamic pass reads and writes the records (`0x5f0df0`, `0x564900`).
#[test]
fn bug_a_handler_in_the_dynamic_pass_reads_and_writes_the_records() {
    let Some(mut rig) = option_rig(&[FIREBALL_1, FROSTBOLT_1]) else {
        return;
    };
    rig.packets(vec![macro_unit(MACRO_ENEMY, MACRO_NEAR)], 2);
    lock_target(&mut rig, MACRO_ENEMY);
    let seq = create_macro(&mut rig, "/castsequence Fireball, Frostbolt");
    set_macro_slots(&mut rig, &[(0, seq)]);
    lua(
        &mut rig,
        "STEP = {} hooksecurefunc('QueryCastSequence', function() if STEP then \
           STEP = nil IN_STEP = tostring(IsActionInRange(1)) \
           CreateMacro('inner', 1, '/cast Frostbolt') end end)",
    );
    rig.run(1);
    let got = (
        answer(&mut rig, "return tostring(IN_STEP)"),
        macro_spell(&mut rig, 2),
    );
    assert_eq!(got, ("1".to_string(), "Frostbolt".to_string()));
}

/// `@focus` with no focus stores `0xffffffff_fffffffe` (`0x60b00c`): no object answers it, so the range is nil (`0x809648`).
#[test]
fn bug_an_absent_focus_is_a_guid_of_its_own() {
    let Some(mut rig) = option_rig(&[FIREBALL_1]) else {
        return;
    };
    rig.packets(vec![macro_unit(MACRO_ENEMY, MACRO_NEAR)], 2);
    lock_target(&mut rig, MACRO_ENEMY);
    let index = create_macro(&mut rig, "/cast [@focus] Fireball");
    set_macro_slots(&mut rig, &[(0, index)]);
    assert_eq!(macro_spell(&mut rig, index), "Fireball");
    assert_eq!(macro_range(&mut rig, 1, None), "nil");
}

/// A finisher macro aimed at nobody has no combo points on it (`0x513920`, `0x513951`), though the locked target holds them.
#[test]
fn bug_an_absent_focus_has_no_combo_points() {
    let Some(mut rig) = option_rig(&[FIREBALL_1]) else {
        return;
    };
    rig.packets(vec![macro_unit(MACRO_ENEMY, MACRO_NEAR)], 2);
    lock_target(&mut rig, MACRO_ENEMY);
    only_fireball(&mut rig, |row| row.attributes_ex = 0x10_0000);
    let index = create_macro(&mut rig, "/cast [@focus] Fireball");
    set_macro_slots(&mut rig, &[(0, index)]);
    rig.packets(
        vec![SessionEvent::ComboPoints {
            target: MACRO_ENEMY,
            points: 2,
        }],
        2,
    );
    assert!(!macro_usable(&mut rig, 1));
}

/// `IsActionInRange`'s explicit unit naming nobody is nonzero (`0x60b00c`): no object answers it, so the answer is nil (`0x809646`).
#[test]
fn bug_a_named_unit_that_is_nobody_answers_nil() {
    let Some(mut rig) = option_rig(&[FIREBALL_1]) else {
        return;
    };
    rig.packets(vec![macro_unit(MACRO_ENEMY, MACRO_NEAR)], 2);
    lock_target(&mut rig, MACRO_ENEMY);
    let index = create_macro(&mut rig, "/cast [@target] Fireball");
    set_macro_slots(&mut rig, &[(0, index)]);
    assert_eq!(macro_range(&mut rig, 1, None), "1");
    assert_eq!(macro_range(&mut rig, 1, Some("focus")), "nil");
}

/// A `[@focus]` macro with no focus moves when the focus appears, its target cell alone counting as moved (`0x5653c6`-`0x5653ea`).
#[test]
fn a_macro_target_change_with_no_line_signal_its_slots() {
    let Some(mut rig) = option_rig(&[FIREBALL_1]) else {
        return;
    };
    rig.packets(
        vec![
            macro_unit(MACRO_ENEMY, MACRO_NEAR),
            macro_unit(MACRO_FAR, MACRO_FAR_AWAY),
        ],
        2,
    );
    lock_target(&mut rig, MACRO_ENEMY);
    let index = create_macro(&mut rig, "/cast [@focus]");
    set_macro_slots(&mut rig, &[(0, index)]);
    assert_eq!(macro_spell(&mut rig, index), "nil");
    rig.take();
    set_focus(&mut rig, MACRO_FAR);
    rig.run(2);
    let seen = rig.take();
    assert_eq!(slot_signals(&seen), vec!["ACTIONBAR_SLOT_CHANGED 1"]);
    assert_eq!(macro_spell(&mut rig, index), "nil");
    set_focus(&mut rig, 0);
    rig.run(2);
    assert_eq!(slot_signals(&rig.take()), vec!["ACTIONBAR_SLOT_CHANGED 1"]);
}

/// A token the resolver refuses (`0x60b021`) makes the cast verb return at once (`0x540383`-`0x540385`): no error line and no cast sent, not a cast at the locked target's place.
#[test]
fn bug_a_cast_at_a_refused_token_casts_nothing() {
    let Some((mut rig, rx)) = Rig::login_tapped(vec![book(&[FIREBALL_1])], &macro_self_fields())
    else {
        return;
    };
    lua(
        &mut rig,
        "CAST_ERR = {} local f = CreateFrame('Frame') \
         f:RegisterEvent('UI_ERROR_MESSAGE') \
         f:SetScript('OnEvent', function(_, _, m) CAST_ERR[#CAST_ERR + 1] = m end)",
    );
    let casts = |rig: &mut Rig, unit: &str| {
        rx.try_iter().for_each(drop);
        lua(rig, &format!("CastSpellByName('Fireball', '{unit}')"));
        rig.run(1);
        let sent = rx
            .try_iter()
            .filter(|c| matches!(c, crate::net::ClientCommand::CastSpell { .. }))
            .count();
        let errors = answer(rig, "return table.concat(CAST_ERR, '|')");
        (sent, errors)
    };
    assert_eq!(casts(&mut rig, "targettarget"), (0, String::new()));
    assert_eq!(casts(&mut rig, "focustarget"), (0, String::new()));
}

/// A token the resolver refuses (`0x60b021`) stops `UseAction` at once (`0x5ac04b`-`0x5ac04d`): the macro slot does not run and the item slot is not used.
#[test]
fn a_refused_token_runs_no_macro_and_uses_no_item_slot() {
    use benilla_protocol::field::{
        FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_PACK_SLOT_1,
    };
    use benilla_protocol::messages::{
        ActionButton, ACTION_BUTTONS_SET, ACTION_KIND_ITEM, ACTION_KIND_MACRO,
    };
    const STONE: u32 = 6948;
    const STONE_GUID: u64 = 0x4000_0000_0000_0731;
    let Some((mut rig, rx)) = Rig::login_tapped(vec![book(&[FIREBALL_1])], &macro_self_fields())
    else {
        return;
    };
    rig.packets(vec![macro_unit(MACRO_ENEMY, MACRO_NEAR)], 2);
    lock_target(&mut rig, MACRO_ENEMY);
    rig.run(1);
    let mut stone = crate::items::test_template("Probe Stone");
    stone.start_quest = 1;
    rig.packets(
        vec![SessionEvent::ItemTemplate {
            entry: STONE,
            info: Some(Box::new(stone)),
        }],
        2,
    );
    let owned = [
        (FIELD_OBJECT_ENTRY, STONE),
        (FIELD_ITEM_OWNER, ME as u32),
        (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
        (FIELD_ITEM_CONTAINED, ME as u32),
        (FIELD_ITEM_CONTAINED + 1, (ME >> 32) as u32),
        (FIELD_ITEM_STACK_COUNT, 1),
    ];
    rig.packets(
        vec![
            SessionEvent::ItemCreate {
                guid: STONE_GUID,
                container: false,
                fields: ObjectFields::from_pairs(&owned).into_created(ObjectType::Item),
            },
            self_values(&[
                (FIELD_PLAYER_PACK_SLOT_1, STONE_GUID as u32),
                (FIELD_PLAYER_PACK_SLOT_1 + 1, (STONE_GUID >> 32) as u32),
            ]),
        ],
        3,
    );
    let index = create_macro(&mut rig, "/cast Fireball");
    rig.packets(
        vec![SessionEvent::ActionButtons {
            state: ACTION_BUTTONS_SET,
            buttons: vec![
                ActionButton {
                    slot: 0,
                    action: index,
                    kind: ACTION_KIND_MACRO,
                },
                ActionButton {
                    slot: 1,
                    action: STONE,
                    kind: ACTION_KIND_ITEM,
                },
            ],
        }],
        2,
    );
    rx.try_iter().for_each(drop);
    lua(
        &mut rig,
        "UseAction(1, 'focustarget') UseAction(2, 'focustarget')",
    );
    rig.run(1);
    let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
    assert!(sent.is_empty(), "a refused token uses no slot: {sent:?}");
}

/// A token the resolver refuses (`0x60b021`) stops `CastSpellByName` before its cancel fork (`0x540383`-`0x540385`) and `UseAction` before its spell arm (`0x5ac04b`-`0x5ac04d`): the active spell is not cancelled.
#[test]
fn a_refused_token_cancels_no_active_spell() {
    use benilla_protocol::messages::{
        ActionButton, ACTION_BUTTONS_SET, ACTION_KIND_SPELL, AURA_UPDATE_FLAG_CANCELABLE,
    };
    let Some((mut rig, rx)) = Rig::login_tapped(vec![book(&[FIREBALL_1])], &macro_self_fields())
    else {
        return;
    };
    let me = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&ME];
    rig.app
        .world_mut()
        .entity_mut(me)
        .insert(crate::units::unit_auras::UnitAuras::of(
            ME,
            &[(0, FIREBALL_1, AURA_UPDATE_FLAG_CANCELABLE | 1)],
        ));
    {
        let mut spells = rig
            .app
            .world_mut()
            .resource_mut::<crate::windows::action::Spells>();
        let active = benilla_formats::SpellDisplay {
            name: "Fireball".into(),
            active_icon_id: 7,
            effects: [6, 0, 0],
            effect_apply_aura: [36, 0, 0],
            ..Default::default()
        };
        spells.catalog =
            benilla_formats::SpellCatalog::from_displays([(FIREBALL_1, active)].into());
    }
    rig.packets(
        vec![SessionEvent::ActionButtons {
            state: ACTION_BUTTONS_SET,
            buttons: vec![ActionButton {
                slot: 0,
                action: FIREBALL_1,
                kind: ACTION_KIND_SPELL,
            }],
        }],
        2,
    );
    rx.try_iter().for_each(drop);
    lua(
        &mut rig,
        "CastSpellByName('Fireball', 'targettarget') \
         CastSpellByName('Fireball', 'focustarget') UseAction(1, 'targettarget')",
    );
    rig.run(1);
    let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
    assert!(
        sent.is_empty(),
        "a refused token cancels no active spell: {sent:?}"
    );
}

/// The dynamic pass walks the live list (`0x566692`-`0x566698`): a macro a handler unlinks with `SetMacroSpell` (`0x5673fd`-`0x567407`) during an earlier macro's slot signal is not resolved, so the spell it set stays.
#[test]
fn a_macro_unlinked_by_an_earlier_signal_in_the_pass_keeps_its_set_spell() {
    let Some(mut rig) = option_rig(&[FIREBALL_1, FROSTBOLT_1]) else {
        return;
    };
    let first = create_macro(&mut rig, "/cast [mod:shift] Fireball; Frostbolt");
    let second = create_macro(&mut rig, "/cast [mod:shift] Fireball; Frostbolt");
    set_macro_slots(&mut rig, &[(0, first), (1, second)]);
    rig.run(2);
    assert_eq!(macro_spell(&mut rig, first), "Frostbolt");
    assert_eq!(macro_spell(&mut rig, second), "Frostbolt");
    lua(
        &mut rig,
        "local f = CreateFrame('Frame') f:RegisterEvent('ACTIONBAR_SLOT_CHANGED') \
         f:SetScript('OnEvent', function(_, _, slot) \
           if slot == 1 then SetMacroSpell(2, 'Frostbolt') end end)",
    );
    shift_key(&mut rig, true);
    rig.run(1);
    assert_eq!(macro_spell(&mut rig, first), "Fireball");
    assert_eq!(macro_spell(&mut rig, second), "Frostbolt");
}

// ── The cast bar (#1281) ─────────────────────────────────────────────────────────────────────────

/// `SMSG_SPELL_START` for our own cast of `spell_id` lasting `ms`.
fn own_start(spell_id: u32, cast_count: u8, ms: u32) -> SessionEvent {
    SessionEvent::SpellStart {
        caster: ME,
        cast_count,
        spell_id,
        cast_flags: 0,
        cast_time_ms: ms,
        target: None,
        target_mask: 0,
        power: None,
        ammo_display_id: None,
        immunities: None,
    }
}

/// `SMSG_SPELL_FAILURE` for our cast with the 3.3.5a wire reason named `key`.
fn own_failure(spell_id: u32, cast_count: u8, key: &str) -> SessionEvent {
    use benilla_protocol::messages::{wotlk_cast_fail_shared, WOTLK_CAST_FAIL_KEYS};
    let wire = WOTLK_CAST_FAIL_KEYS
        .iter()
        .position(|k| *k == key)
        .expect("a 3.3.5a reason") as u8;
    SessionEvent::SpellFailed {
        other: false,
        caster: ME,
        cast_count,
        spell_id,
        reason: wotlk_cast_fail_shared(wire),
        wire_reason: wire,
    }
}

/// A cast's end follows its reason (`0x7fedd0`): Esc's `0x1b` quiet (`0x809aa8`), interrupt interrupted, else failed; then `STOP` (`0x7fee38`).
#[test]
fn a_cast_ends_quiet_on_stopcasting_and_by_reason_on_a_failure() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    const FIREBALL: u32 = 133;
    let events = &[
        "UNIT_SPELLCAST_START",
        "UNIT_SPELLCAST_FAILED",
        "UNIT_SPELLCAST_FAILED_QUIET",
        "UNIT_SPELLCAST_INTERRUPTED",
        "UNIT_SPELLCAST_STOP",
    ];
    let verbs = &["casting", "castid"];
    let mut seen = rig.packets(vec![own_start(FIREBALL, 1, 3000)], 2);
    lua(&mut rig, "SpellStopCasting()");
    rig.run(1);
    seen.extend(rig.take());
    seen.extend(rig.packets(
        vec![
            own_start(FIREBALL, 2, 3000),
            own_failure(FIREBALL, 2, "SPELL_FAILED_INTERRUPTED"),
            own_start(FIREBALL, 3, 3000),
            own_failure(FIREBALL, 3, "SPELL_FAILED_NOT_READY"),
        ],
        2,
    ));
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "UNIT_SPELLCAST_START player Fireball Rank 1 1 | casting=Fireball castid=1",
            "UNIT_SPELLCAST_FAILED_QUIET player Fireball Rank 1 1 | casting=Fireball castid=1",
            "UNIT_SPELLCAST_STOP player Fireball Rank 1 1 | casting=nil castid=nil",
            "UNIT_SPELLCAST_START player Fireball Rank 1 2 | casting=Fireball castid=2",
            "UNIT_SPELLCAST_INTERRUPTED player Fireball Rank 1 2 | casting=Fireball castid=2",
            "UNIT_SPELLCAST_STOP player Fireball Rank 1 2 | casting=nil castid=nil",
            "UNIT_SPELLCAST_START player Fireball Rank 1 3 | casting=Fireball castid=3",
            "UNIT_SPELLCAST_FAILED player Fireball Rank 1 3 | casting=Fireball castid=3",
            "UNIT_SPELLCAST_STOP player Fireball Rank 1 3 | casting=nil castid=nil",
        ]
    );
}

/// Esc's cancel of our running cast asks the repeat stop (`0x809aac` -> `0x806375` -> `0x5d9ff0`): the end's `FAILED_QUIET` and `STOP` (`0x806358`), the finish's selection update (`0x806366`), then a waiting craft repeat cleared with `UPDATE_TRADESKILL_RECAST` (`0x5da012`).
#[test]
fn stopcasting_a_running_cast_stops_a_waiting_craft_repeat() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    const FIREBALL: u32 = 133;
    let events = &[
        "UNIT_SPELLCAST_FAILED_QUIET",
        "UNIT_SPELLCAST_STOP",
        "CURRENT_SPELL_CAST_CHANGED",
        "UPDATE_TRADESKILL_RECAST",
    ];
    rig.packets(vec![own_start(FIREBALL, 1, 3000)], 2);
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::tradeskill::TradeSkillOpen>()
        .list
        .set_recast(3275, 2);
    lua(&mut rig, "SpellStopCasting()");
    rig.run(1);
    let seen = rig.take();
    assert_eq!(
        pin(&seen, events, &[]),
        vec![
            "UNIT_SPELLCAST_FAILED_QUIET player Fireball Rank 1 1",
            "UNIT_SPELLCAST_STOP player Fireball Rank 1 1",
            "CURRENT_SPELL_CAST_CHANGED",
            "UPDATE_TRADESKILL_RECAST",
        ],
        "{seen:?}"
    );
}

/// A targeting cursor up at count 4 for Fireball, as a press arms it (`0x80d7f1`).
fn raise_cursor(rig: &mut Rig) {
    let world = rig.app.world_mut();
    let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
    targeting.enter(133, crate::spell::CastCommit::Spell, 0x40);
    targeting.count_at_commit(4);
}

/// The events a targeting stop fires, and the leave behind it.
const CURSOR_STOP: &[&str] = &[
    "UNIT_SPELLCAST_FAILED_QUIET",
    "ACTIONBAR_UPDATE_STATE",
    "CURRENT_SPELL_CAST_CHANGED",
    "PLAYER_LEAVING_WORLD",
];

/// A new world's load stops the targeting cursor first (`0x403b70`: `0x403b9d` -> `0x809a60`), ahead of the barber shop's close (`0x403ba2`) and the object manager's teardown (`0x403ba7`): the end's `FAILED_QUIET` with the word still up (`0x7fee2c`), then the selection update with it cleared (`0x7fee85`, `0x8055b5`), then `PLAYER_LEAVING_WORLD`.
#[test]
fn a_new_world_stops_the_targeting_cursor_ahead_of_its_teardown() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    raise_cursor(&mut rig);
    let port = SessionEvent::Worldport {
        map_id: 1,
        position: [0.0; 3],
        orientation: 0.0,
        needs_ack: true,
    };
    let seen = rig.packets(vec![port], 3);
    let lines = pin(&seen, CURSOR_STOP, &["targeting"]);
    assert_eq!(
        lines.first().map(String::as_str),
        Some("UNIT_SPELLCAST_FAILED_QUIET player Fireball Rank 1 4 | targeting=1"),
        "{lines:?}"
    );
    let leave = lines
        .iter()
        .position(|l| l.starts_with("PLAYER_LEAVING_WORLD"))
        .expect("the load leaves the world");
    assert!(
        lines[1..leave].contains(&"ACTIONBAR_UPDATE_STATE | targeting=nil".to_string())
            && lines[1..leave].contains(&"CURRENT_SPELL_CAST_CHANGED | targeting=nil".to_string()),
        "the stop's selection update runs ahead of the leave: {lines:?}"
    );
    assert!(!rig
        .app
        .world()
        .resource::<crate::spell::SpellTargeting>()
        .active());
}

/// Pushback keeps the cast's length (`0x726246`, `0x72624c`); a channel update keeps its length (`0x726287`), a zero one ends it (`0x801ead`).
#[test]
fn pushback_and_channel_updates_keep_their_lengths_inside_their_events() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    const FIREBALL: u32 = 133;
    const ARCANE_MISSILES: u32 = 5143;
    let events = &[
        "UNIT_SPELLCAST_START",
        "UNIT_SPELLCAST_DELAYED",
        "UNIT_SPELLCAST_CHANNEL_START",
        "UNIT_SPELLCAST_CHANNEL_UPDATE",
        "UNIT_SPELLCAST_CHANNEL_STOP",
    ];
    let verbs = &["castlen", "chan", "chanlen"];
    let mut seen = rig.packets(
        vec![
            own_start(FIREBALL, 1, 2000),
            SessionEvent::SpellDelayed {
                caster: ME,
                delay_ms: 500,
            },
        ],
        2,
    );
    seen.extend(rig.packets(
        vec![SessionEvent::ChannelStart {
            caster: ME,
            spell_id: ARCANE_MISSILES,
            duration_ms: 5000,
        }],
        2,
    ));
    seen.extend(rig.packets(
        vec![SessionEvent::ChannelUpdate {
            caster: ME,
            remaining_ms: 2000,
        }],
        2,
    ));
    seen.extend(rig.packets(
        vec![SessionEvent::ChannelUpdate {
            caster: ME,
            remaining_ms: 0,
        }],
        2,
    ));
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "UNIT_SPELLCAST_START player Fireball Rank 1 1 | castlen=2000 chan=nil chanlen=nil",
            "UNIT_SPELLCAST_DELAYED player Fireball Rank 1 1 | castlen=2000 chan=nil chanlen=nil",
            "UNIT_SPELLCAST_CHANNEL_START player Arcane Missiles Rank 1 0 | castlen=nil chan=Arcane Missiles chanlen=5000",
            "UNIT_SPELLCAST_CHANNEL_UPDATE player Arcane Missiles Rank 1 0 | castlen=nil chan=Arcane Missiles chanlen=5000",
            "UNIT_SPELLCAST_CHANNEL_STOP player Arcane Missiles Rank 1 0 | castlen=nil chan=nil chanlen=nil",
        ]
    );
}

/// The aura state's watch for us or the target: the full usable update, then `PET_BAR_UPDATE_USABLE` (`0x716836`, `0x716842`).
#[test]
fn the_aura_state_watch_signals_the_pet_bar_for_us_and_the_target() {
    use benilla_protocol::field::FIELD_UNIT_AURASTATE;
    const MOB: u64 = 0xF130_0000_0000_7001;
    const OTHER: u64 = 0xF130_0000_0000_7002;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let unit = |guid: u64| SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Unit,
        display_id: None,
        position: [-8949.0, -132.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        fields: ObjectFields::from_pairs(&[
            (2, 0x9),
            (FIELD_UNIT_HEALTH, 500),
            (FIELD_UNIT_MAXHEALTH, 500),
            (FIELD_UNIT_LEVEL, 80),
        ])
        .into_created(ObjectType::Unit),
    };
    rig.packets(vec![unit(MOB), unit(OTHER)], 2);
    rig.app
        .world_mut()
        .resource_mut::<crate::target::Selection>()
        .guid = Some(MOB);
    // The target change's own events, apart.
    rig.run(2);
    rig.take();
    let aura_state = |guid: u64| SessionEvent::ObjectValues {
        guid,
        fields: ObjectFields::from_pairs(&[(FIELD_UNIT_AURASTATE, 0x2)]),
    };
    let events = &["SPELL_UPDATE_USABLE", "PET_BAR_UPDATE_USABLE"];
    let ours = rig.packets(vec![self_values(&[(FIELD_UNIT_AURASTATE, 0x2)])], 2);
    let other = rig.packets(vec![aura_state(OTHER)], 2);
    let target = rig.packets(vec![aura_state(MOB)], 2);
    assert_eq!(
        [
            pin(&ours, events, &[]),
            pin(&other, events, &[]),
            pin(&target, events, &[])
        ],
        [
            vec!["SPELL_UPDATE_USABLE", "PET_BAR_UPDATE_USABLE"],
            vec![],
            vec!["SPELL_UPDATE_USABLE", "PET_BAR_UPDATE_USABLE"],
        ]
    );
}

// ── The action bar (#1281) ───────────────────────────────────────────────────────────────────────

/// The bar's events, each read at its call: buttons (`0x5aaa90`), a cast's `SENT` (`0x80b556`, `0x805d70`), a form (`0x6da38e`), a page turn.
#[test]
fn action_bar_events_read_the_bar_at_their_events() {
    use benilla_protocol::field::FIELD_UNIT_BYTES_2;
    use benilla_protocol::messages::ActionButton;
    const FROST_ARMOR: u32 = 168;
    let Some(mut rig) = Rig::login_after(
        vec![book(&[FIREBALL_1, FROST_ARMOR])],
        &[OBJECT_TYPE_PLAYER, (FIELD_UNIT_LEVEL, 1)],
    ) else {
        return;
    };
    let events = &[
        "ACTIONBAR_SLOT_CHANGED",
        "ACTIONBAR_UPDATE_USABLE",
        "ACTIONBAR_UPDATE_STATE",
        "ACTIONBAR_UPDATE_COOLDOWN",
        "UPDATE_BONUS_ACTIONBAR",
        "ACTIONBAR_PAGE_CHANGED",
        "CURRENT_SPELL_CAST_CHANGED",
        "SPELL_UPDATE_COOLDOWN",
        "UNIT_SPELLCAST_SENT",
        "UPDATE_MULTI_CAST_ACTIONBAR",
    ];
    let verbs = &["act1", "usable1", "current1", "cd1", "page", "bonus"];
    let mut seen = rig.packets(
        vec![SessionEvent::ActionButtons {
            state: benilla_protocol::messages::ACTION_BUTTONS_SET,
            buttons: vec![ActionButton {
                slot: 0,
                action: FROST_ARMOR,
                kind: 0,
            }],
        }],
        2,
    );
    lua(&mut rig, "UseAction(1)");
    rig.run(1);
    seen.extend(rig.take());
    seen.extend(rig.packets(vec![self_values(&[(FIELD_UNIT_BYTES_2, 17 << 24)])], 2));
    lua(&mut rig, "ChangeActionBarPage(2)");
    rig.run(1);
    seen.extend(rig.take());
    // The whole-bar load signals every slot it writes; slot 1 and the closing 0 are pinned.
    seen.retain(|s| s.event != "ACTIONBAR_SLOT_CHANGED" || s.args == "1" || s.args == "0");
    let at = |e: &str, cur: &str, cd: &str, rest: &str| {
        format!("{e} | act1=spell:2 usable1=1 current1={cur} cd1={cd} {rest}")
    };
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            at("ACTIONBAR_SLOT_CHANGED 0", "nil", "0", "page=1 bonus=0"),
            at(
                "UNIT_SPELLCAST_SENT player Frost Armor Rank 1 ",
                "1",
                "0",
                "page=1 bonus=0"
            ),
            at("ACTIONBAR_UPDATE_STATE", "1", "0", "page=1 bonus=0"),
            at("CURRENT_SPELL_CAST_CHANGED", "1", "0", "page=1 bonus=0"),
            at("ACTIONBAR_UPDATE_COOLDOWN", "1", "1", "page=1 bonus=0"),
            at("SPELL_UPDATE_COOLDOWN", "1", "1", "page=1 bonus=0"),
            at("ACTIONBAR_UPDATE_STATE", "1", "1", "page=1 bonus=0"),
            at("CURRENT_SPELL_CAST_CHANGED", "1", "1", "page=1 bonus=0"),
            at("UPDATE_BONUS_ACTIONBAR", "1", "1", "page=1 bonus=1"),
            at("ACTIONBAR_PAGE_CHANGED", "1", "1", "page=2 bonus=1"),
        ]
    );
}

/// The stock `EquipmentManager`'s in-flight slots clear on `ITEM_UNLOCKED` at the item's place (#682): a bag slot when the server's update moves the locked item there (`0x5d9863` -> `0x513770` -> `0x707041`), an inventory slot when the cursor's clear unlocks it (`0x5192c9` -> `0x707041`); the put-down's clear leaves the moved item locked, so its slot stays marked until the update (`0x6dfc0d`).
#[test]
fn the_equipment_managers_in_flight_slots_clear_at_their_unlock() {
    use benilla_protocol::field::{
        FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_INV_SLOT_HEAD, FIELD_PLAYER_PACK_SLOT_1,
    };
    const ARROWS: u64 = 0x4000_0000_0000_0400;
    const BLADE: u64 = 0x4000_0000_0000_0401;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let item = |guid: u64, entry: u32| {
        let pairs = [
            (FIELD_OBJECT_ENTRY, entry),
            (FIELD_ITEM_OWNER, ME as u32),
            (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
            (FIELD_ITEM_CONTAINED, ME as u32),
            (FIELD_ITEM_CONTAINED + 1, (ME >> 32) as u32),
            (FIELD_ITEM_STACK_COUNT, 1),
        ];
        SessionEvent::ItemCreate {
            guid,
            container: false,
            fields: ObjectFields::from_pairs(&pairs).into_created(ObjectType::Item),
        }
    };
    let slot = |field: u16, guid: u64| [(field, guid as u32), (field + 1, (guid >> 32) as u32)];
    // The main hand is inventory slot 16, 0-based 15.
    let main_hand = FIELD_PLAYER_INV_SLOT_HEAD + 2 * 15;
    let mut words = slot(FIELD_PLAYER_PACK_SLOT_1, ARROWS).to_vec();
    words.extend(slot(main_hand, BLADE));
    rig.packets(
        vec![item(ARROWS, 2512), item(BLADE, 25), self_values(&words)],
        2,
    );
    let marks = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<(bool, bool)>(
                "return EQUIPMENTMANAGER_BAGSLOTS[0][2] ~= nil, \
                 EQUIPMENTMANAGER_INVENTORYSLOTS[16] ~= nil",
            )
        })
        .expect("a VM")
        .expect("the stock tables")
    };
    // A swap in flight, as the stock manager marks its slots.
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "EQUIPMENTMANAGER_BAGSLOTS[0][2] = 1 EQUIPMENTMANAGER_INVENTORYSLOTS[16] = 1 \
             PickupContainerItem(0, 1) PickupContainerItem(0, 2)",
        )
    })
    .expect("a VM")
    .expect("the move runs");
    rig.packets(Vec::new(), 2);
    assert_eq!(marks(&mut rig), (true, true), "nothing unlocked yet");
    // The server moves the arrows: slot 2's watch unlocks them where they landed.
    let mut words = slot(FIELD_PLAYER_PACK_SLOT_1, 0).to_vec();
    words.extend(slot(FIELD_PLAYER_PACK_SLOT_1 + 2, ARROWS));
    rig.packets(vec![self_values(&words)], 2);
    assert_eq!(
        marks(&mut rig),
        (false, true),
        "the bag slot clears at the server's unlock"
    );
    // The worn blade's pickup locks it and the cursor's clear unlocks it, inside the call.
    let inside = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<bool>(
            "PickupInventoryItem(16) ClearCursor() return EQUIPMENTMANAGER_INVENTORYSLOTS[16] == nil",
        )
    })
    .expect("a VM")
    .expect("the clear runs");
    assert!(inside, "the inventory slot clears inside the clear's call");
}

/// A refusing verb's line fires inside its call with the `World` lent (`0x5216f0` -> `0x52188a`, `0x521863`), ahead of the chunk's marker, and the frame's feed shows it no second time (#1306).
#[test]
fn a_refusal_line_fires_in_its_call_and_never_from_the_feed() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let log = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "Log = {} local f = CreateFrame('Frame') \
             f:RegisterEvent('UI_ERROR_MESSAGE') f:RegisterEvent('UI_INFO_MESSAGE') \
             f:SetScript('OnEvent', function(_, e) Log[#Log + 1] = e end) \
             NotWhileDeadError() Log[#Log + 1] = 'after'",
        )
        .expect("the chunk runs");
        s.eval::<Vec<String>>("return Log").unwrap()
    })
    .expect("a VM");
    assert_eq!(log, ["UI_ERROR_MESSAGE", "after"]);
    // A frame's feed would fire a line again here, were one queued for it.
    rig.packets(Vec::new(), 2);
    let after = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<Vec<String>>("return Log").unwrap()
    })
    .expect("a VM");
    assert_eq!(
        after,
        ["UI_ERROR_MESSAGE", "after"],
        "the feed shows the line no second time"
    );
}

/// A chat-kind refusal adds its system line inside the verb's call with the `World` lent: the display adds it on the row's chat type (`0x5216f0` -> `0x52183c`), which records it and fires its event in the call (`0x509dd0`: `0x50a8a5`, `0x50a8d5` -> `0x4fdd5c`). `RemoveFriend` of an unlisted name (`0x6b7c69` -> `0x6b6f3c`) logs `CHAT_MSG_SYSTEM` with its text ahead of the chunk's marker, and no later frame adds it again (#1306).
#[test]
fn a_chat_refusal_adds_its_system_line_in_its_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let read = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<Vec<String>>("return Log").unwrap()
        })
        .expect("a VM")
    };
    let text = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "Log = {} local f = CreateFrame('Frame') f:RegisterEvent('CHAT_MSG_SYSTEM') \
             f:SetScript('OnEvent', function(_, e, t) Log[#Log + 1] = e .. ':' .. t end) \
             RemoveFriend('Nobodyhere') Log[#Log + 1] = 'after'",
        )
        .expect("the chunk runs");
        s.eval::<String>("return ERR_FRIEND_NOT_FOUND").unwrap()
    })
    .expect("a VM");
    assert!(
        !text.is_empty(),
        "the install's GlobalStrings name the line"
    );
    let expected = [format!("CHAT_MSG_SYSTEM:{text}"), "after".to_string()];
    assert_eq!(read(&mut rig), expected, "the line inside the verb's call");
    rig.packets(Vec::new(), 2);
    assert_eq!(read(&mut rig), expected, "no later frame adds it again");
}

/// A verb's refusal line fires inside its call with the `World` lent, ahead of the event a packet's handler fires in its turn on the next frame (#1306): the display fires the line in the verb's call (`0x5216f0` -> `0x52188a`), the learn's handler fires its own in the packet's turn. A line queued for the feed would show in the handler's frame, after its event.
#[test]
fn a_refusal_line_lands_before_the_next_handlers_event() {
    let Some(mut rig) = Rig::login_after(vec![book(&[FIREBALL_1])], &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "Log = {} local f = CreateFrame('Frame') \
             f:RegisterEvent('UI_ERROR_MESSAGE') f:RegisterEvent('SPELLS_CHANGED') \
             f:SetScript('OnEvent', function(_, e) Log[#Log + 1] = e end) \
             NotWhileDeadError() Log[#Log + 1] = 'after'",
        )
    })
    .expect("a VM")
    .expect("the chunk runs");
    rig.packets(
        vec![SessionEvent::SpellLearned {
            spell_id: FROSTBOLT_1,
        }],
        2,
    );
    let log =
        super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<Vec<String>>("return Log"))
            .expect("a VM")
            .expect("the log");
    assert_eq!(
        log,
        ["UI_ERROR_MESSAGE", "after", "SPELLS_CHANGED"],
        "the line inside the verb's call, the learn's event in the packet's turn, no line again"
    );
}

/// A party list in the same frame as a handler-fired event: `party1` resolves at the event against
/// the roster the packets before it wrote (`0x52bc50`), in wire order, and not before it lands.
#[test]
fn a_party_token_resolves_at_the_event_against_the_roster_so_far() {
    for party_first in [true, false] {
        let Some(mut rig) = Rig::login(&[]) else {
            return;
        };
        let frame = if party_first {
            vec![party_with(0x50), active_status(489)]
        } else {
            vec![active_status(489), party_with(0x50)]
        };
        let seen = rig.packets(frame, 1);
        let want = if party_first {
            "0x0000000000000050"
        } else {
            "nil"
        };
        assert_eq!(
            pin(&seen, &["UPDATE_BATTLEFIELD_STATUS"], &["p1"]),
            vec![format!("UPDATE_BATTLEFIELD_STATUS 1 | p1={want}")],
            "party first: {party_first}"
        );
        assert_eq!(rig.live_now().line(&["p1"]), "NOW | p1=0x0000000000000050");
    }
}

/// The selection setter's write is the target global a token reads in the same call
/// (`0x524f38`, `0x60acfe`), and a hop off it reads the new target's own target (`0x60aaa0`).
#[test]
fn a_target_token_reads_the_selection_inside_the_call_that_moved_it() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let answer = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<String>(
            "local before = tostring(UnitGUID('target')) TargetUnit('player') \
             return before .. ' ' .. tostring(UnitGUID('target')) .. ' ' \
             .. tostring(UnitGUID('targettarget')) .. ' ' .. tostring(UnitIsUnit('target', 'player'))",
        )
    })
    .expect("a VM")
    .expect("the chunk runs");
    assert_eq!(answer, "nil 0x0000000000000010 0x0000000000000010 1");
}

/// `vehicle` reads our seat at the call (`0x60ac87`): a seat taken between frames names the
/// vehicle before any feed runs, and leaving it names nobody at once.
#[test]
fn the_vehicle_token_reads_the_seat_at_the_call() {
    const CART: u64 = 0xF150_0000_0000_0001;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let me = rig
        .app
        .world_mut()
        .query_filtered::<Entity, With<benilla_session::net::SelfPlayer>>()
        .single(rig.app.world())
        .expect("our player");
    let seat = crate::units::vehicle::Passenger {
        vehicle: CART,
        seat: 0,
        state: crate::units::vehicle::SEATED,
    };
    rig.app.world_mut().entity_mut(me).insert(seat);
    assert_eq!(
        rig.live_now().line(&["veh"]),
        "NOW | veh=0xF150000000000001"
    );
    rig.app
        .world_mut()
        .entity_mut(me)
        .remove::<crate::units::vehicle::Passenger>();
    assert_eq!(rig.live_now().line(&["veh"]), "NOW | veh=nil");
}

/// A trade from open to cancel: the partner's offer, the partner's accept, a template that lands
/// late and the cancel, each event with the trade verbs' answers at it. The window's state is the
/// VM's (`0xbfa400`-`0xbfa684`), written in each handler's turn; the verbs read it and the wire's
/// cells at the call. Against the per-frame feed this replaced:
/// - an empty slot answers `nil, nil, 0, 0` (`0x587e6e`-`0x587e8d`), so its count reads 0, not nil;
/// - the offer fires no `TRADE_UPDATE`: the offer update signals each slot that moved and the coins
///   (`0x586f96`, `0x587092`), and `TRADE_UPDATE` is the record callback's (`0x586080`), once per
///   read that missed (four here, the observer reading slot 3 at each event);
/// - the late record fires no `TRADE_TARGET_ITEM_CHANGED`: the window's copy did not move;
/// - the cancel's `PLAYER_MONEY` reads the wire's coins already zeroed (`0x704594`, `0x7045ab`),
///   `TRADE_CLOSED` reads no `"npc"` (`0x5870f7` before `0x58710e`), its line follows the close
///   (`0x58751d`), and the partner's copy stays until the next open (`0x58716d`).
#[test]
fn a_trade_fires_from_its_handlers_with_the_offer_read_at_the_call() {
    use benilla_protocol::messages::{TradeItem, TradeStatus, TradeStatusExtended};
    const PARTNER: u64 = 0x0000_0000_0000_0777;
    const GEM: u32 = 0x7_1001;
    const LATE: u32 = 0x7_1002;
    let human = (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1);
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER, human]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    rig.packets(
        vec![
            player_create_with(PARTNER, &[human]),
            SessionEvent::ItemTemplate {
                entry: GEM,
                info: Some(Box::new(crate::items::test_template("Charz Gem"))),
            },
        ],
        2,
    );
    const EVENTS: &[&str] = &[
        "TRADE_SHOW",
        "TRADE_UPDATE",
        "TRADE_TARGET_ITEM_CHANGED",
        "TRADE_PLAYER_ITEM_CHANGED",
        "TRADE_ACCEPT_UPDATE",
        "TRADE_MONEY_CHANGED",
        "PLAYER_TRADE_MONEY",
        "PLAYER_MONEY",
        "TRADE_REQUEST_CANCEL",
        "TRADE_CLOSED",
        "UI_INFO_MESSAGE",
    ];
    const VERBS: &[&str] = &["npc", "tt1", "tt1n", "tt3", "tgold", "pgold"];
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::trade::TradeSession>()
        .begin(PARTNER);
    let open = rig.packets(
        vec![SessionEvent::TradeStatus {
            status: TradeStatus::OpenWindow { trade_id: 1 },
        }],
        3,
    );
    let item = |entry: u32, count: u32| TradeItem {
        entry,
        display_id: 1,
        count,
        wrapped: false,
        gift_creator: 0,
        perm_enchant: 0,
        socket_enchants: [0; 3],
        creator: 0,
        charges: 0,
        suffix_factor: 0,
        random_prop_id: 0,
        lock_id: 0,
        max_durability: 0,
        durability: 0,
    };
    let mut slots: [Option<TradeItem>; 7] = Default::default();
    slots[0] = Some(item(GEM, 3));
    slots[2] = Some(item(LATE, 1));
    let offer = rig.packets(
        vec![SessionEvent::TradeStatusExtended {
            state: Box::new(TradeStatusExtended {
                their_window: true,
                trade_id: 1,
                state_index: 1,
                side_state: 2,
                gold: 500,
                enchant_spell_id: 0,
                slots,
            }),
        }],
        3,
    );
    let accept = rig.packets(
        vec![SessionEvent::TradeStatus {
            status: TradeStatus::Accept,
        }],
        3,
    );
    let late = rig.packets(
        vec![SessionEvent::ItemTemplate {
            entry: LATE,
            info: Some(Box::new(crate::items::test_template("Charz Late"))),
        }],
        3,
    );
    let cancel = rig.packets(
        vec![SessionEvent::TradeStatus {
            status: TradeStatus::Canceled,
        }],
        3,
    );
    let got: Vec<Vec<String>> = [open, offer, accept, late, cancel]
        .iter()
        .map(|seen| pin(seen, EVENTS, VERBS))
        .collect();
    let at = |s: &str| format!("{s} | npc=0x0000000000000777 tt1=Charz Gem tt1n=3");
    assert_eq!(
        got,
        vec![
            vec!["TRADE_SHOW | npc=0x0000000000000777 tt1=nil tt1n=0 tt3=nil tgold=0 pgold=0".to_string()],
            vec![
                at("TRADE_TARGET_ITEM_CHANGED 1") + " tt3=nil tgold=500 pgold=0",
                at("TRADE_TARGET_ITEM_CHANGED 3") + " tt3=nil tgold=500 pgold=0",
                at("TRADE_MONEY_CHANGED") + " tt3=nil tgold=500 pgold=0",
            ],
            vec![at("TRADE_ACCEPT_UPDATE 0 1") + " tt3=nil tgold=500 pgold=0"],
            vec![at("TRADE_UPDATE") + " tt3=Charz Late tgold=500 pgold=0"; 4],
            vec![
                at("PLAYER_MONEY") + " tt3=Charz Late tgold=0 pgold=0",
                at("TRADE_REQUEST_CANCEL") + " tt3=Charz Late tgold=0 pgold=0",
                "PLAYER_TRADE_MONEY | npc=nil tt1=Charz Gem tt1n=3 tt3=Charz Late tgold=0 pgold=0"
                    .to_string(),
                "TRADE_CLOSED | npc=nil tt1=Charz Gem tt1n=3 tt3=Charz Late tgold=0 pgold=0"
                    .to_string(),
                "UI_INFO_MESSAGE Trade cancelled. | npc=nil tt1=Charz Gem tt1n=3 tt3=Charz Late tgold=0 pgold=0"
                    .to_string(),
            ],
        ]
    );
}

/// A corpse's loot from open to its last row: a record that lands late, a slot redrawn with a new
/// item, two rows and the coins taken, each event with the loot verbs' answers at it. The window is
/// the client's (`0xbfa690`), moved and signalled by each handler at its step and read at the call:
/// - the window opens at its last record's callback (`0x589511`), and the changed slot's callback
///   signals its row, then opens the window again once none is pending (`0x5894ac`, `0x589511`);
/// - `GetNumLootItems` counts through the last row with an item, plus the coin slot (`0x588190`),
///   and taken coins answer `""` (`0x588459`);
/// - the last row's `LOOT_SLOT_CLEARED` reads the window still open (`0x5899c4`), its looted row at
///   quality -1 (`0x588310` on item 0), and the close follows it (`0x589a19`).
#[test]
fn a_loot_window_fires_from_its_handlers_with_the_rows_read_at_the_call() {
    use benilla_protocol::messages::{LootItem, LootSlotChanged};
    const CORPSE: u64 = 0x0000_0000_0000_0888;
    const GEM: u32 = 0x8_1001;
    const LATE: u32 = 0x8_1002;
    const NEW: u32 = 0x8_1003;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let template = |entry: u32, name: &str| SessionEvent::ItemTemplate {
        entry,
        info: Some(Box::new(crate::items::test_template(name))),
    };
    rig.packets(
        vec![
            player_create_with(CORPSE, &[(FIELD_UNIT_HEALTH, 0)]),
            template(GEM, "Charz Gem"),
        ],
        2,
    );
    const EVENTS: &[&str] = &[
        "LOOT_OPENED",
        "LOOT_SLOT_CLEARED",
        "LOOT_SLOT_CHANGED",
        "LOOT_CLOSED",
        "LOOT_BIND_CONFIRM",
    ];
    const VERBS: &[&str] = &["lootn", "l1", "l2", "l3", "l3q", "coin1", "item2"];
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::loot::LootLatch>()
        .0 = Some(CORPSE);
    let row = |slot: u8, item_id: u32, count: u32| LootItem {
        slot,
        item_id,
        count,
        display_info_id: 1,
        random_property_id: 0,
        random_suffix: 0,
        slot_type: 0,
    };
    let open = rig.packets(
        vec![SessionEvent::LootResponse {
            guid: CORPSE,
            loot_type: 1,
            gold: 250,
            items: vec![row(0, GEM, 2), row(1, LATE, 1)],
        }],
        3,
    );
    let late = rig.packets(vec![template(LATE, "Charz Late")], 3);
    let changed = rig.packets(
        vec![SessionEvent::LootSlotChanged(LootSlotChanged {
            looted_target: CORPSE,
            slot: 1,
            item_id: NEW,
            display_info_id: 1,
            random_suffix: 0,
            random_property_id: 0,
            count: 4,
        })],
        3,
    );
    let landed = rig.packets(vec![template(NEW, "Charz New")], 3);
    let taken = rig.packets(vec![SessionEvent::LootRemoved { slot: 0 }], 3);
    let coins = rig.packets(vec![SessionEvent::LootClearMoney], 3);
    let last = rig.packets(vec![SessionEvent::LootRemoved { slot: 1 }], 3);
    let got: Vec<Vec<String>> = [open, late, changed, landed, taken, coins, last]
        .iter()
        .map(|seen| pin(seen, EVENTS, VERBS))
        .collect();
    let at = |e: &str, rest: &str| format!("{e} | {rest}");
    // The coin row's text joins its denominations by a newline (`0x588430` -> `0x7e7d80`).
    let full = "lootn=3 l1=2 Silver\n50 Copper l2=Charz Gem";
    assert_eq!(
        got,
        vec![
            vec![],
            vec![at(
                "LOOT_OPENED 0",
                &format!("{full} l3=Charz Late l3q=1 coin1=1 item2=1")
            )],
            vec![],
            vec![
                at(
                    "LOOT_SLOT_CHANGED 3",
                    &format!("{full} l3=Charz New l3q=1 coin1=1 item2=1")
                ),
                at(
                    "LOOT_OPENED 0",
                    &format!("{full} l3=Charz New l3q=1 coin1=1 item2=1")
                ),
            ],
            vec![at(
                "LOOT_SLOT_CLEARED 2",
                "lootn=3 l1=2 Silver\n50 Copper l2= l3=Charz New l3q=1 coin1=1 item2=nil"
            )],
            vec![at(
                "LOOT_SLOT_CLEARED 1",
                "lootn=3 l1= l2= l3=Charz New l3q=1 coin1=nil item2=nil"
            )],
            vec![
                at(
                    "LOOT_SLOT_CLEARED 3",
                    "lootn=1 l1= l2= l3= l3q=-1 coin1=nil item2=nil"
                ),
                at(
                    "LOOT_CLOSED",
                    "lootn=0 l1= l2= l3= l3q=0 coin1=nil item2=nil"
                ),
            ],
        ]
    );
}

/// The loot verbs act and raise inside their call (`0x589520` -> `0x589140`, `0x589590` ->
/// `0x589300`, `0x5888b0` -> `0x523640`), so the code after each in the same chunk reads what it
/// did, and its events have fired before it returned:
/// - the coin take clears the coins before its `LOOT_SLOT_CLEARED 1` (`0x589195`, `0x58919f`);
/// - a bind-on-pickup take signals `LOOT_BIND_CONFIRM` and sends nothing; the accept after it in the
///   same chunk sends the row;
/// - `CloseLoot()` has fired `LOOT_CLOSED` (`0x523784`), emptied the window and dropped the dead
///   corpse's selection (`0x5237ae`) by its return, so a new window on it stays open;
/// - a coin-only window's take closes it after the clear's signal (`0x58919f`, `0x5891b8`);
/// - the stash is written after `LOOT_BIND_CONFIRM` (`0x5892c4`, `0x5892d1`), so a listener's own
///   `ConfirmLootSlot` meets no pending row and sends nothing.
#[test]
fn the_loot_verbs_act_and_raise_inside_their_call() {
    use benilla_protocol::messages::LootItem;
    const CORPSE: u64 = 0x0000_0000_0000_0889;
    const GEM: u32 = 0x8_2001;
    const BOP: u32 = 0x8_2002;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let bop = benilla_protocol::ItemInfo {
        quality: 4,
        bonding: 1,
        ..crate::items::test_template("Charz Bound")
    };
    rig.packets(
        vec![
            player_create_with(CORPSE, &[(FIELD_UNIT_HEALTH, 0)]),
            SessionEvent::ItemTemplate {
                entry: GEM,
                info: Some(Box::new(crate::items::test_template("Charz Gem"))),
            },
            SessionEvent::ItemTemplate {
                entry: BOP,
                info: Some(Box::new(bop)),
            },
        ],
        2,
    );
    let row = |slot: u8, item_id: u32| LootItem {
        slot,
        item_id,
        count: 1,
        display_info_id: 1,
        random_property_id: 0,
        random_suffix: 0,
        slot_type: 0,
    };
    let open = |rig: &mut Rig, gold: u32, items: Vec<LootItem>| {
        rig.app
            .world_mut()
            .resource_mut::<crate::windows::loot::LootLatch>()
            .0 = Some(CORPSE);
        let seen = rig.packets(
            vec![SessionEvent::LootResponse {
                guid: CORPSE,
                loot_type: 1,
                gold,
                items,
            }],
            3,
        );
        rx.try_iter().for_each(drop);
        seen
    };
    // One chunk with the `World` lent, a mark between its calls; what the observer saw, in order.
    let run = |rig: &mut Rig, body: &str| -> Vec<Seen> {
        let chunk = format!(
            "local function mark(m) CHARZ_LOG[#CHARZ_LOG + 1] = 'MARK\\t' .. m .. '\\t' .. CHARZ_ANSWERS() end \
             CHARZ_LOG = {{}} {body} local t = CHARZ_LOG CHARZ_LOG = {{}} return t"
        );
        let lines =
            super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<Vec<String>>(&chunk))
                .expect("a VM")
                .expect("the chunk runs");
        lines.iter().map(|l| Seen::parse(l)).collect()
    };
    const EVENTS: &[&str] = &[
        "MARK",
        "LOOT_OPENED",
        "LOOT_SLOT_CLEARED",
        "LOOT_CLOSED",
        "LOOT_BIND_CONFIRM",
    ];
    const VERBS: &[&str] = &["lootn", "l1", "l2", "l3", "coin1"];

    let _ = open(&mut rig, 250, vec![row(0, GEM), row(1, BOP)]);
    let seen = run(
        &mut rig,
        "mark('a') LootSlot(1) mark('b') LootSlot(3) mark('c') ConfirmLootSlot(3) mark('d') \
         CloseLoot() mark('e')",
    );
    let full = "l2=Charz Gem l3=Charz Bound";
    assert_eq!(
        pin(&seen, EVENTS, VERBS),
        vec![
            // The coin text's newline joins (`0x588430` -> `0x7e7d80`).
            format!("MARK a | lootn=3 l1=2 Silver\n50 Copper {full} coin1=1"),
            format!("LOOT_SLOT_CLEARED 1 | lootn=3 l1= {full} coin1=nil"),
            format!("MARK b | lootn=3 l1= {full} coin1=nil"),
            format!("LOOT_BIND_CONFIRM 3 | lootn=3 l1= {full} coin1=nil"),
            format!("MARK c | lootn=3 l1= {full} coin1=nil"),
            format!("MARK d | lootn=3 l1= {full} coin1=nil"),
            "LOOT_CLOSED | lootn=0 l1= l2= l3= coin1=nil".to_string(),
            "MARK e | lootn=0 l1= l2= l3= coin1=nil".to_string(),
        ]
    );
    let sent: Vec<_> = rx.try_iter().collect();
    assert!(
        matches!(
            sent[..],
            [
                benilla_session::net::ClientCommand::LootMoney,
                benilla_session::net::ClientCommand::AutostoreLootItem { slot: 1 },
                benilla_session::net::ClientCommand::LootRelease { guid: CORPSE },
                // The dead corpse deselected inside the close (`0x5237ae`).
                benilla_session::net::ClientCommand::SetSelection { guid: 0 },
            ]
        ),
        "{sent:?}"
    );

    // A coin-only window: the take's signal, then the emptied window's close, both in the call.
    let opened = open(&mut rig, 120, vec![]);
    assert_eq!(
        fired(&opened, &["LOOT_OPENED", "LOOT_CLOSED"]),
        ["LOOT_OPENED"],
        "the corpse's earlier close left nothing to close the new window"
    );
    let seen = run(&mut rig, "LootSlot(1) mark('a')");
    assert_eq!(
        pin(&seen, EVENTS, &["lootn", "l1"]),
        vec![
            "LOOT_SLOT_CLEARED 1 | lootn=1 l1=",
            "LOOT_CLOSED | lootn=0 l1=",
            "MARK a | lootn=0 l1=",
        ]
    );

    // A listener's own accept meets the stash as it stood before the signal: nothing goes out.
    let _ = open(&mut rig, 0, vec![row(1, BOP)]);
    let seen = run(
        &mut rig,
        "local f = CreateFrame('Frame') f:RegisterEvent('LOOT_BIND_CONFIRM') \
         f:SetScript('OnEvent', function(_, _, slot) ConfirmLootSlot(slot) f:UnregisterAllEvents() end) \
         LootSlot(1) mark('a')",
    );
    assert_eq!(
        fired(&seen, &["LOOT_BIND_CONFIRM", "MARK"]),
        ["LOOT_BIND_CONFIRM", "MARK"]
    );
    let sent: Vec<_> = rx.try_iter().collect();
    assert!(sent.is_empty(), "{sent:?}");
    // The stash stands once the call returns: the popup's later accept sends the row.
    run(&mut rig, "ConfirmLootSlot(1)");
    let sent: Vec<_> = rx.try_iter().collect();
    assert!(
        matches!(
            sent[..],
            [benilla_session::net::ClientCommand::AutostoreLootItem { slot: 1 }]
        ),
        "{sent:?}"
    );
}

/// `SetAchievementComparisonUnit` resolves its token at the call (`0x5b1ae8`): a target set earlier
/// in the same chunk, before any feed runs, is the compared guid (`0x5b1b08`).
#[test]
fn the_comparison_unit_resolves_its_token_at_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let answer = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<String>(
            "local before = tostring((SetAchievementComparisonUnit('target'))) \
             TargetUnit('player') \
             return before .. ' ' .. tostring(SetAchievementComparisonUnit('target'))",
        )
    })
    .expect("a VM")
    .expect("the chunk runs");
    assert_eq!(answer, "nil 1");
    let book = &rig
        .app
        .world()
        .resource::<crate::windows::achievement::PlayerAchievements>()
        .0;
    assert_eq!(book.inspect_guid(), ME);
}

/// A reload keeps the active player (`0x52b03e` -> `0x528f00` leaves the object manager alone), so
/// the reloaded files' `VARIABLES_LOADED` reads the faction filter at the call (`0x5b3d0a`,
/// `0x5b3d1e`): a Human's completed Horde-only achievement is neither listed nor counted.
#[test]
fn a_reload_reads_the_faction_filter_with_the_player_held() {
    use benilla_protocol::field::FIELD_UNIT_BYTES_0;
    use benilla_protocol::messages::AllAchievementData;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER, (FIELD_UNIT_BYTES_0, 1)]) else {
        return;
    };
    let horde = {
        let data = benilla_formats::wow_data().expect("install");
        let mut chain = benilla_formats::open_chain(&data).unwrap();
        let cat = benilla_formats::load_achievement_catalog(&mut chain).unwrap();
        cat.achievements
            .iter()
            .find(|a| a.faction == 0 && a.flags & 0x8a3 == 0 && a.category > 0 && a.category != 81)
            .expect("a Horde-only achievement")
            .id
    };
    let date = benilla_ui::script::WowDate::from_date(0, 1, 9).0;
    let list = rig.packets(
        vec![SessionEvent::AllAchievementData(AllAchievementData {
            achievements: vec![(horde, date)],
            criteria: Vec::new(),
        })],
        2,
    );
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    let reload = rig.take();
    let events = &["RECEIVED_ACHIEVEMENT_LIST", "VARIABLES_LOADED"];
    let at_list = pin(&list, events, &["achdone", "achtotal"]);
    assert_eq!(at_list.len(), 1);
    assert!(
        at_list[0].starts_with("RECEIVED_ACHIEVEMENT_LIST | achdone=0 "),
        "{at_list:?}"
    );
    assert_eq!(
        pin(&reload, events, &["achdone", "achtotal"]),
        vec![at_list[0].replace("RECEIVED_ACHIEVEMENT_LIST", "VARIABLES_LOADED")]
    );
}

/// The achievement handlers fire at their steps with the lists read at the call (`0x5b3160`,
/// `0x5b3020`): a criteria update's `CRITERIA_UPDATE` (`0x5b3224`) reads the new counter and not the
/// unit flags a later packet of the same frame sets; the earn's tracked removal (`0x5b3136`) is
/// read at its own `TRACKED_ACHIEVEMENT_UPDATE`, ahead of `ACHIEVEMENT_EARNED` (`0x5b3148`); the
/// other order reads the flags. A reload keeps the lists, and the tracked list's load re-announces
/// each id before `VARIABLES_LOADED` (`0x5128d0` -> `0x5b3840`).
#[test]
fn achievement_packets_fire_from_their_handlers_with_the_lists_read_at_the_call() {
    use benilla_protocol::messages::{AchievementEarned, AllAchievementData, CriteriaProgress};
    // The char-enum row opens the character's scope, which keeps `trackedAchievements` across the
    // reload.
    let Some(mut rig) = Rig::login_entry(Vec::new(), &[OBJECT_TYPE_PLAYER], Vec::new(), None, true)
    else {
        return;
    };
    // A listed achievement with points whose own first visible criterion has no timer and needs
    // more than the counters sent, which the criteria text caps at its quantity (`0x5b0ea0`).
    let (ach, crit, points) = {
        let data = benilla_formats::wow_data().expect("install");
        let mut chain = benilla_formats::open_chain(&data).unwrap();
        let cat = benilla_formats::load_achievement_catalog(&mut chain).unwrap();
        let first = |id: u32| {
            cat.criteria
                .iter()
                .find(|c| c.achievement == id && c.flags & 2 == 0)
        };
        let a = cat
            .achievements
            .iter()
            .find(|a| {
                a.faction == -1
                    && a.flags & 0x8a3 == 0
                    && a.category > 0
                    && a.category != 81
                    && a.points > 0
                    && a.supercedes == 0
                    && a.shares_criteria == 0
                    && first(a.id).is_some_and(|c| c.timer_time == 0 && c.quantity > 3)
            })
            .expect("a listed achievement");
        (a.id, first(a.id).unwrap().id, a.points)
    };
    rig.app
        .world()
        .non_send_resource::<benilla_ui::script::UiScript>()
        .run(&format!("CHARZ_ACH = {ach} CHARZ_CRIT = {crit}"))
        .unwrap();
    let progress = |counter: u64| CriteriaProgress {
        id: crit,
        counter,
        date: benilla_ui::script::WowDate::from_date(0, 1, 9).0,
        ..Default::default()
    };
    const EVENTS: &[&str] = &[
        "RECEIVED_ACHIEVEMENT_LIST",
        "CRITERIA_UPDATE",
        "TRACKED_ACHIEVEMENT_UPDATE",
        "ACHIEVEMENT_EARNED",
        "VARIABLES_LOADED",
    ];
    const VERBS: &[&str] = &[
        "achcan",
        "achcrit",
        "achtracked",
        "achdone",
        "achpts",
        "combat",
    ];
    let list = rig.packets(
        vec![SessionEvent::AllAchievementData(AllAchievementData {
            achievements: Vec::new(),
            criteria: vec![progress(1)],
        })],
        2,
    );
    // The tracked add fires inside the call (`0x5b4870` -> `0x5b23e0`).
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("AddTrackedAchievement(CHARZ_ACH)")
    })
    .expect("a VM")
    .unwrap();
    rig.run(1);
    let tracked = rig.take();
    let step = rig.packets(
        vec![
            SessionEvent::CriteriaUpdate(progress(2)),
            flags(crate::player::UNIT_FLAG_IN_COMBAT),
            SessionEvent::AchievementEarned(AchievementEarned {
                player: ME,
                achievement: ach,
                date: benilla_ui::script::WowDate::from_date(0, 2, 9).0,
                silent: false,
            }),
        ],
        2,
    );
    let flags_first = rig.packets(vec![flags(0), SessionEvent::CriteriaUpdate(progress(3))], 2);
    assert_eq!(
        pin(&list, EVENTS, VERBS),
        vec![
            "CRITERIA_UPDATE | achcan=true achcrit=1 achtracked=0 achdone=0 achpts=0 combat=nil",
            "RECEIVED_ACHIEVEMENT_LIST | achcan=true achcrit=1 achtracked=0 achdone=0 achpts=0 combat=nil",
        ]
    );
    assert_eq!(
        pin(&tracked, EVENTS, VERBS),
        vec![format!(
            "TRACKED_ACHIEVEMENT_UPDATE {ach} | achcan=true achcrit=1 achtracked=1 achdone=0 achpts=0 combat=nil"
        )]
    );
    assert_eq!(
        pin(&step, EVENTS, VERBS),
        vec![
            "CRITERIA_UPDATE | achcan=true achcrit=2 achtracked=1 achdone=0 achpts=0 combat=nil".to_string(),
            format!("TRACKED_ACHIEVEMENT_UPDATE {ach} | achcan=true achcrit=2 achtracked=1 achdone=0 achpts=0 combat=nil"),
            format!("TRACKED_ACHIEVEMENT_UPDATE {ach} | achcan=true achcrit=2 achtracked=0 achdone=1 achpts={points} combat=1"),
            format!("ACHIEVEMENT_EARNED {ach} | achcan=true achcrit=2 achtracked=0 achdone=1 achpts={points} combat=1"),
        ]
    );
    assert_eq!(
        pin(&flags_first, EVENTS, VERBS),
        vec![format!(
            "CRITERIA_UPDATE | achcan=true achcrit=3 achtracked=0 achdone=1 achpts={points} combat=nil"
        )]
    );

    // A reload keeps the lists; the tracked list's load announces before `VARIABLES_LOADED`.
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("AddTrackedAchievement(CHARZ_ACH)")
    })
    .expect("a VM")
    .unwrap();
    rig.run(1);
    rig.take();
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    let reload = rig.take();
    assert_eq!(
        pin(&reload, EVENTS, &["achcan", "achtracked", "achpts"]),
        vec![
            format!("TRACKED_ACHIEVEMENT_UPDATE {ach} | achcan=true achtracked=1 achpts={points}"),
            format!("VARIABLES_LOADED | achcan=true achtracked=1 achpts={points}"),
        ]
    );
}

/// The reputation handlers raise at their steps with the list and the store read at the call
/// (`0x5d2e30`, `0x5d20a0`, `0x5d2050`, `0x5d0850`): the initialize builds the list with the player
/// held and raises the fold's and the sort's `UPDATE_FACTION` (`0x5d2e0f`, `0x5d2e17` ->
/// `0x5d1bfa`), then its own (`0x5d2e90`); a standing's change line (`0x5d21b2`), its `FACTION`
/// combat text (`0x50b9f4`), rank line (`0x5d2243`) and closing `UPDATE_FACTION` (`0x5d2342`)
/// read the new standing and not the combat flag a later packet of the frame sets, which the
/// other order reads; a reveal announces the rank (`0x5d09f2`) with the sort's count
/// (`0x5cff24`) and the uncounted row in reach (`0x5d11a5`), before the sort grows the count
/// (`0x5d208e`); the war flag reads set at its
/// `UPDATE_FACTION` (`0x5d0898`); the watched field's watch raises with `"player"` (`0x6cdde1`);
/// a fold verb raises inside its call (`0x5d1dd3` -> `0x5d1bfa`).
#[test]
fn reputation_handlers_fire_at_their_steps_with_the_list_read_at_the_call() {
    use benilla_protocol::field::{FIELD_PLAYER_WATCHED_FACTION_INDEX, FIELD_UNIT_BYTES_0};
    // A Human Warrior watching nothing: the server's -1.
    let Some(mut rig) = Rig::login(&[
        OBJECT_TYPE_PLAYER,
        (FIELD_UNIT_BYTES_0, 1 | 1 << 8),
        (FIELD_PLAYER_WATCHED_FACTION_INDEX, u32::MAX),
    ]) else {
        return;
    };
    let slot = {
        let data = benilla_formats::wow_data().expect("install");
        let mut chain = benilla_formats::open_chain(&data).unwrap();
        let cat = benilla_formats::load_faction_catalog(&mut chain).unwrap();
        move |id: u32| cat.reputation_faction(id).unwrap().rep_index as u32
    };
    let (stormwind, ironforge) = (slot(72), slot(47));
    const EVENTS: &[&str] = &[
        "UPDATE_FACTION",
        "CHAT_MSG_COMBAT_FACTION_CHANGE",
        "COMBAT_TEXT_UPDATE",
        "CHAT_MSG_SYSTEM",
        "QUEST_LOG_UPDATE",
    ];
    const VERBS: &[&str] = &["repn", "repsw", "repwar", "repwatch", "combat"];
    let rep5 = |seen: &[Seen]| -> Vec<String> {
        seen.iter()
            .filter(|s| ["CHAT_MSG_SYSTEM", "UPDATE_FACTION"].contains(&s.event.as_str()))
            .map(|s| {
                let mut s = s.clone();
                s.args.clear();
                s.line(&["repn", "rep5"])
            })
            .collect()
    };
    let lines = |seen: &[Seen]| -> Vec<String> {
        seen.iter()
            .filter(|s| EVENTS.contains(&s.event.as_str()))
            .map(|s| {
                let mut s = s.clone();
                if s.event.starts_with("CHAT_MSG") {
                    s.args.clear();
                }
                s.line(VERBS)
            })
            .collect()
    };
    let mut standings = vec![(0u8, 0i32); 128];
    standings[stormwind as usize] = (benilla_formats::faction_flags::VISIBLE, 0);
    let init = rig.packets(vec![SessionEvent::Reputations { standings }], 2);
    let delta = |rows: Vec<(u32, i32)>| SessionEvent::ReputationDelta {
        bonus: 0.0,
        show_effect: false,
        standings: rows,
    };
    let rise = rig.packets(
        vec![
            delta(vec![(stormwind, 5100)]),
            flags(crate::player::UNIT_FLAG_IN_COMBAT),
        ],
        2,
    );
    let flags_after = rig.packets(vec![delta(vec![(stormwind, 5200)]), flags(0)], 2);
    let reveal = rig.packets(
        vec![SessionEvent::ReputationVisible { list_id: ironforge }],
        2,
    );
    let war = rig.packets(
        vec![SessionEvent::ReputationAtWar {
            list_id: stormwind,
            at_war: true,
        }],
        2,
    );
    let watch = rig.packets(
        vec![self_values(&[(
            FIELD_PLAYER_WATCHED_FACTION_INDEX,
            stormwind,
        )])],
        2,
    );
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("CollapseFactionHeader(1)"))
        .expect("a VM")
        .unwrap();
    rig.run(1);
    let fold = rig.take();

    assert_eq!(
        lines(&init),
        vec![
            "UPDATE_FACTION | repn=3 repsw=4000 repwar=nil repwatch=nil combat=nil",
            "UPDATE_FACTION | repn=3 repsw=4000 repwar=nil repwatch=nil combat=nil",
            "UPDATE_FACTION | repn=3 repsw=4000 repwar=nil repwatch=nil combat=nil",
        ],
        "the fold's sort, the build's sort, the handler's own"
    );
    assert_eq!(
        lines(&rise),
        vec![
            "CHAT_MSG_COMBAT_FACTION_CHANGE | repn=3 repsw=9100 repwar=nil repwatch=nil combat=nil",
            "COMBAT_TEXT_UPDATE FACTION Stormwind 5100 | repn=3 repsw=9100 repwar=nil repwatch=nil combat=nil",
            "CHAT_MSG_SYSTEM | repn=3 repsw=9100 repwar=nil repwatch=nil combat=nil",
            "UPDATE_FACTION | repn=3 repsw=9100 repwar=nil repwatch=nil combat=nil",
            "QUEST_LOG_UPDATE | repn=3 repsw=9100 repwar=nil repwatch=nil combat=1",
        ]
    );
    assert!(
        rise.iter()
            .any(|s| s.event == "CHAT_MSG_COMBAT_FACTION_CHANGE" && s.args.contains("Stormwind")),
        "{rise:?}"
    );
    assert_eq!(
        lines(&flags_after),
        vec![
            "CHAT_MSG_COMBAT_FACTION_CHANGE | repn=3 repsw=9200 repwar=nil repwatch=nil combat=1",
            "COMBAT_TEXT_UPDATE FACTION Stormwind 100 | repn=3 repsw=9200 repwar=nil repwatch=nil combat=1",
            "UPDATE_FACTION | repn=3 repsw=9200 repwar=nil repwatch=nil combat=1",
        ],
        "the rank holds: no rank line, no quest update"
    );
    assert_eq!(
        lines(&reveal),
        vec![
            "CHAT_MSG_SYSTEM | repn=3 repsw=9200 repwar=nil repwatch=nil combat=nil",
            "UPDATE_FACTION | repn=4 repsw=9200 repwar=nil repwatch=nil combat=nil",
        ]
    );
    // Rows Classic, Alliance, Stormwind, Inactive, then Ironforge's: at the announce the fifth row
    // is the added one; the sort files it under Alliance and moves "Inactive" there.
    assert_eq!(
        rep5(&reveal),
        vec![
            "CHAT_MSG_SYSTEM | repn=3 rep5=Ironforge",
            "UPDATE_FACTION | repn=4 rep5=Inactive",
        ]
    );
    assert_eq!(
        lines(&war),
        vec!["UPDATE_FACTION | repn=4 repsw=9200 repwar=1 repwatch=nil combat=nil"]
    );
    assert_eq!(
        lines(&watch),
        vec!["UPDATE_FACTION player | repn=4 repsw=9200 repwar=1 repwatch=Stormwind combat=nil"]
    );
    assert_eq!(
        lines(&fold),
        vec!["UPDATE_FACTION | repn=1 repsw=9200 repwar=1 repwatch=Stormwind combat=nil"]
    );
}

/// A login's `SMSG_INITIALIZE_FACTIONS` lands before our create, so its world entry returns
/// without the player (`0x5d2be6`) and the store's faction and base columns stay zero until the
/// UI's world entry runs it after `PLAYER_ENTERING_WORLD` (`0x5281a6`, then `0x528208` ->
/// `0x5d2bc0`, which writes them at `0x5d2d1f` and `0x5d2d6e`). Up to then a faction read by id
/// answers the wire standing alone (`0x5d05ea`) and the watched slot names no faction
/// (`0x5d1285`); the entry's two `UPDATE_FACTION`s (`0x5d2e0f`, `0x5d2e17` -> `0x5d1bfa`) read
/// the base and the name. The packet's own `UPDATE_FACTION` (`0x5d2e90`) reaches the UI, loaded
/// before the login, with the columns still zero.
#[test]
fn a_pre_player_faction_store_reads_without_its_columns_until_the_world_entry() {
    use benilla_protocol::field::{FIELD_PLAYER_WATCHED_FACTION_INDEX, FIELD_UNIT_BYTES_0};
    let stormwind = {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).unwrap();
        let cat = benilla_formats::load_faction_catalog(&mut chain).unwrap();
        cat.reputation_faction(72).unwrap().rep_index as u32
    };
    let mut standings = vec![(0u8, 0i32); 128];
    standings[stormwind as usize] = (benilla_formats::faction_flags::VISIBLE, 5100);
    // A Human Warrior watching Stormwind.
    let Some(mut rig) = Rig::login_after(
        vec![SessionEvent::Reputations { standings }],
        &[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_BYTES_0, 1 | 1 << 8),
            (FIELD_PLAYER_WATCHED_FACTION_INDEX, stormwind),
        ],
    ) else {
        return;
    };
    let seen = rig.take();
    assert_eq!(
        pin(
            &seen,
            &["PLAYER_LOGIN", "PLAYER_ENTERING_WORLD", "UPDATE_FACTION"],
            &["repn", "repsw", "repwatch"],
        ),
        vec![
            "UPDATE_FACTION | repn=0 repsw=5100 repwatch=nil",
            "PLAYER_LOGIN | repn=0 repsw=5100 repwatch=nil",
            "PLAYER_ENTERING_WORLD | repn=0 repsw=5100 repwatch=nil",
            "UPDATE_FACTION | repn=3 repsw=9100 repwatch=Stormwind",
            "UPDATE_FACTION | repn=3 repsw=9100 repwatch=Stormwind",
        ]
    );
}

/// `GetFactionInfoByID` on a `Faction.dbc` record without a reputation slot answers through the
/// helper's record path (`0x5d0dd8`): its name and description, standingID 4 with the Neutral
/// bounds and value 0 (`0x5d062d`, `0x5d05dd`), no war (`0x5d04dd`), war toggleable
/// (`0x5d0e7d`, `0x5d052d`), no header, and watched exactly while the field holds -1, the
/// record's slot read as `0xFFFFFFFF` (`0x5d0c9d`, `0x5d0cc5`).
#[test]
fn a_faction_without_a_slot_answers_by_id_neutral_and_watched_with_the_field_at_none() {
    use benilla_protocol::field::{FIELD_PLAYER_WATCHED_FACTION_INDEX, FIELD_UNIT_BYTES_0};
    let Some(mut rig) = Rig::login(&[
        OBJECT_TYPE_PLAYER,
        (FIELD_UNIT_BYTES_0, 1 | 1 << 8),
        (FIELD_PLAYER_WATCHED_FACTION_INDEX, u32::MAX),
    ]) else {
        return;
    };
    let (id, name, stormwind) = {
        let data = benilla_formats::wow_data().expect("install");
        let mut chain = benilla_formats::open_chain(&data).unwrap();
        let cat = benilla_formats::load_faction_catalog(&mut chain).unwrap();
        let id = (1..4000u32)
            .find(|&id| {
                cat.faction_row(id).is_some_and(|f| f.rep_index < 0)
                    && cat.faction_name(id).is_some_and(|n| !n.is_empty())
            })
            .expect("a named record without a slot");
        (
            id,
            cat.faction_name(id).unwrap().to_string(),
            cat.reputation_faction(72).unwrap().rep_index as u32,
        )
    };
    let mut standings = vec![(0u8, 0i32); 128];
    standings[stormwind as usize] = (benilla_formats::faction_flags::VISIBLE, 5100);
    rig.packets(vec![SessionEvent::Reputations { standings }], 2);
    let chunk = format!(
        "local t = {{GetFactionInfoByID({id})}} for i = 1, 13 do t[i] = tostring(t[i]) end          return table.concat(t, '|')"
    );
    let read = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<String>(&chunk))
            .expect("a VM")
            .unwrap()
    };
    let desc = |line: &str| line.split('|').nth(1).unwrap_or_default().to_string();
    let none = read(&mut rig);
    let d = desc(&none);
    assert_eq!(
        none,
        format!("{name}|{d}|4|0|3000|0|nil|1|nil|nil|nil|1|nil"),
        "watching nothing"
    );
    rig.packets(
        vec![self_values(&[(
            FIELD_PLAYER_WATCHED_FACTION_INDEX,
            stormwind,
        )])],
        2,
    );
    assert_eq!(
        read(&mut rig),
        format!("{name}|{d}|4|0|3000|0|nil|1|nil|nil|nil|nil|nil"),
        "watching Stormwind"
    );
}

/// The standing handler shows tutorial 15, raised 1-based, to a player of level 10 or more
/// (`0x5d2328`, `0x5d2333`), after its lines and before its closing `UPDATE_FACTION` (`0x5d2342`); at level 9
/// it shows nothing.
#[test]
fn a_standing_shows_tutorial_15_from_level_10_before_its_update_faction() {
    use benilla_protocol::field::FIELD_UNIT_BYTES_0;
    let stormwind = {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).unwrap();
        let cat = benilla_formats::load_faction_catalog(&mut chain).unwrap();
        cat.reputation_faction(72).unwrap().rep_index as u32
    };
    let Some(mut rig) = Rig::login_after(
        vec![SessionEvent::TutorialFlags(vec![0; 32])],
        &[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_BYTES_0, 1 | 1 << 8),
            (FIELD_UNIT_LEVEL, 9),
        ],
    ) else {
        return;
    };
    let mut standings = vec![(0u8, 0i32); 128];
    standings[stormwind as usize] = (benilla_formats::faction_flags::VISIBLE, 0);
    rig.packets(vec![SessionEvent::Reputations { standings }], 2);
    let delta = |standing: i32| SessionEvent::ReputationDelta {
        bonus: 0.0,
        show_effect: false,
        standings: vec![(stormwind, standing)],
    };
    let events = &[
        "CHAT_MSG_COMBAT_FACTION_CHANGE",
        "TUTORIAL_TRIGGER",
        "UPDATE_FACTION",
    ];
    let shown = |seen: &[Seen]| -> Vec<String> {
        seen.iter()
            .filter(|s| events.contains(&s.event.as_str()))
            .map(|s| {
                let mut s = s.clone();
                if s.event.starts_with("CHAT_MSG") {
                    s.args.clear();
                }
                s.line(&[])
            })
            .collect()
    };
    let at_9 = rig.packets(vec![delta(100)], 2);
    assert_eq!(
        shown(&at_9),
        vec!["CHAT_MSG_COMBAT_FACTION_CHANGE", "UPDATE_FACTION"],
        "level 9"
    );
    rig.packets(vec![self_values(&[(FIELD_UNIT_LEVEL, 10)])], 2);
    let at_10 = rig.packets(vec![delta(200)], 2);
    assert_eq!(
        shown(&at_10),
        vec![
            "CHAT_MSG_COMBAT_FACTION_CHANGE",
            "TUTORIAL_TRIGGER 16",
            "UPDATE_FACTION"
        ],
        "level 10"
    );
}

/// The faction list outlives the UI shutdown's `PLAYER_LEAVING_WORLD` (`0x528edc`) and
/// `PLAYER_LOGOUT` (`0x52902a`): the game shutdown runs the UI's (`0x529163` -> `0x528f00`) before
/// the list's clear (`0x5291b3` -> `0x5d14f0`), so an addon saving reputation at logout reads it.
/// Each handler's read is kept through a `SetCVar`, which the dying VM's fold keeps.
#[test]
fn the_faction_list_answers_at_the_logout_events() {
    use benilla_protocol::field::{FIELD_PLAYER_WATCHED_FACTION_INDEX, FIELD_UNIT_BYTES_0};
    let Some(mut rig) = Rig::login(&[
        OBJECT_TYPE_PLAYER,
        (FIELD_UNIT_BYTES_0, 1 | 1 << 8),
        (FIELD_PLAYER_WATCHED_FACTION_INDEX, u32::MAX),
    ]) else {
        return;
    };
    let stormwind = {
        let data = benilla_formats::wow_data().expect("install");
        let mut chain = benilla_formats::open_chain(&data).unwrap();
        let cat = benilla_formats::load_faction_catalog(&mut chain).unwrap();
        cat.reputation_faction(72).unwrap().rep_index as usize
    };
    let mut standings = vec![(0u8, 0i32); 128];
    standings[stormwind] = (benilla_formats::faction_flags::VISIBLE, 5100);
    rig.packets(vec![SessionEvent::Reputations { standings }], 2);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "RegisterCVar('charzRepLeaving', '-') RegisterCVar('charzRepLogout', '-')              local f = CreateFrame('Frame')              f:RegisterEvent('PLAYER_LEAVING_WORLD') f:RegisterEvent('PLAYER_LOGOUT')              f:SetScript('OnEvent', function(_, e)                local t = {} for i = 1, GetNumFactions() do t[i] = (GetFactionInfo(i)) end                SetCVar(e == 'PLAYER_LOGOUT' and 'charzRepLogout' or 'charzRepLeaving',                  table.concat(t, ',')) end)",
        )
    })
    .expect("a VM")
    .unwrap();
    crate::game_destroy::destroy_game(rig.app.world_mut(), crate::game_destroy::GameEnd::Logout);
    let cvars = rig.app.world().resource::<crate::host::cvars::Cvars>();
    let rows = cvars.get("charzRepLeaving").unwrap_or_default();
    assert!(rows.contains("Stormwind"), "{rows}");
    assert_eq!(rows.split(',').count(), 3, "{rows}");
    assert_eq!(cvars.get("charzRepLogout"), Some(rows));
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::windows::reputation::ReputationList>()
            .0
            .len(),
        0,
        "cleared after the events"
    );
    // The store is zeroed with the list (`0x5d15ba`), so a re-login reads no previous standing.
    let store = rig
        .app
        .world()
        .resource::<benilla_session::net::Reputations>();
    assert!(
        store.0.iter().all(|&s| s == (0, 0)),
        "store zeroed: {:?}",
        store.0[stormwind]
    );
}

/// The loot's object set lets go of a looted chest inside the close's call: its display state
/// is ready (`0x5896b0` -> `0x70f7d0` at `0x58971c`) before `LOOT_CLOSED` (`0x5897bb`), so the
/// close's own listener and the code after `CloseLoot()` in the same chunk read the chest shut.
#[test]
fn a_loot_close_sets_its_chest_ready_inside_the_call() {
    const CHEST: u64 = 0xF110_0000_0300_0031;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let chest = SessionEvent::ObjectCreate {
        guid: CHEST,
        kind: EntityKind::GameObject,
        display_id: None,
        position: [-8949.0, -130.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        // `OBJECT_FIELD_TYPE`: OBJECT | GAMEOBJECT; `GAMEOBJECT_BYTES_1`: a chest (3), open.
        fields: ObjectFields::from_pairs(&[
            (2, 0x21),
            (3, 0x300),
            (
                benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1,
                3 << 8 | crate::game_world::go_anim::GO_STATE_ACTIVE,
            ),
        ])
        .into_created(ObjectType::GameObject),
    };
    rig.packets(vec![chest], 2);
    let e = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&CHEST];
    rig.app
        .world_mut()
        .entity_mut(e)
        .insert(crate::game_world::go_anim::GoAnim::seen_in(
            crate::game_world::go_anim::GO_STATE_ACTIVE,
        ));
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::loot::LootLatch>()
        .0 = Some(CHEST);
    rig.packets(
        vec![SessionEvent::LootResponse {
            guid: CHEST,
            loot_type: 1,
            gold: 120,
            items: vec![],
        }],
        3,
    );
    let state = super::live::with_live_world(rig.app.world_mut(), |s| {
        let read = s
            .lua()
            .create_function(move |_, ()| {
                Ok(crate::ui_host::script::safe_world::with_world(|w| {
                    let go = w.entity(e);
                    crate::game_world::go_anim::go_state(
                        go.get::<crate::game_world::go_anim::GoAnim>(),
                        go.get::<benilla_session::net::ObjectStore>().expect("a store"),
                    )
                }))
            })
            .expect("the reader");
        s.lua().globals().set("CHARZ_GOSTATE", read).expect("set");
        s.eval::<Vec<String>>(
            "local log = {} local f = CreateFrame('Frame') f:RegisterEvent('LOOT_CLOSED') \
             f:SetScript('OnEvent', function() log[#log + 1] = 'LOOT_CLOSED ' .. CHARZ_GOSTATE() end) \
             log[#log + 1] = 'before ' .. CHARZ_GOSTATE() CloseLoot() \
             log[#log + 1] = 'after ' .. CHARZ_GOSTATE() f:UnregisterAllEvents() return log",
        )
        .expect("the chunk runs")
    })
    .expect("a VM");
    assert_eq!(state, ["before 0", "LOOT_CLOSED 1", "after 1"]);
}

/// Two group loot rolls from start to their end: one whose record is cached, one whose record lands
/// late, our own Need announced, the first won by us and the second passed by all, each event with
/// the roll verbs' answers at it. The roll list is the client's (`0xada7b8`), moved by each handler
/// at its step and read at the call:
/// - a roll's id is the next of a serial from 0 (`[0xca0690]`);
/// - a cached record shows the roll in the start's handler (`0x6fb446`), a late one from the
///   record's callback (`0x6fb2a6`);
/// - a won or all-passed roll closes once its line is composed (`0x6fb953`, `0x6fb4f6`). The chat
///   line itself shows after, through the chat feed; 12340 adds it just before the close
///   (`0x6fb937`, `0x6fb4da`).
#[test]
fn group_loot_rolls_fire_from_their_handlers_with_the_rolls_read_at_the_call() {
    use benilla_protocol::messages::{LootAllPassed, LootRoll, LootRollWon, LootStartRoll};
    const CORPSE: u64 = 0x0000_0000_0000_0999;
    const GEM: u32 = 0x9_1001;
    const LATE: u32 = 0x9_1002;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let template = |entry: u32, name: &str| SessionEvent::ItemTemplate {
        entry,
        info: Some(Box::new(crate::items::test_template(name))),
    };
    rig.packets(vec![template(GEM, "Charz Gem")], 2);
    const EVENTS: &[&str] = &["START_LOOT_ROLL", "CANCEL_LOOT_ROLL", "CHAT_MSG_LOOT"];
    const VERBS: &[&str] = &["roll0", "roll1", "roll2", "rleft1"];
    let start = |item_slot: u32, item_id: u32| {
        SessionEvent::LootStartRoll(LootStartRoll {
            looted_target: CORPSE,
            map_id: 0,
            item_slot,
            item_id,
            random_suffix: 0,
            random_property_id: 0,
            count: 1,
            countdown_ms: 60_000,
            vote_mask: 0x0F,
        })
    };
    let cached = rig.packets(vec![start(0, GEM)], 3);
    let held = rig.packets(vec![start(1, LATE)], 3);
    let landed = rig.packets(vec![template(LATE, "Charz Late")], 3);
    let rolled = rig.packets(
        vec![SessionEvent::LootRoll(LootRoll {
            looted_target: CORPSE,
            item_slot: 0,
            roller: ME,
            item_id: GEM,
            random_suffix: 0,
            random_property_id: 0,
            roll_number: 0,
            roll_type: 1,
            auto_pass: false,
        })],
        3,
    );
    let won = rig.packets(
        vec![SessionEvent::LootRollWon(LootRollWon {
            looted_target: CORPSE,
            item_slot: 0,
            item_id: GEM,
            random_suffix: 0,
            random_property_id: 0,
            winner: ME,
            roll_number: 77,
            roll_type: 1,
        })],
        3,
    );
    let passed = rig.packets(
        vec![SessionEvent::LootAllPassed(LootAllPassed {
            looted_target: CORPSE,
            item_slot: 1,
            item_id: LATE,
            random_property_id: 0,
            random_suffix: 0,
        })],
        3,
    );
    let got: Vec<Vec<String>> = [cached, held, landed, rolled, won, passed]
        .iter()
        .map(|seen| pin(seen, EVENTS, VERBS))
        .collect();
    assert_eq!(
        got,
        vec![
            vec![
                "START_LOOT_ROLL 0 60000 | roll0=Charz Gem roll1=nil roll2=nil rleft1=false".to_string(),
            ],
            Vec::<String>::new(),
            vec![
                "START_LOOT_ROLL 1 60000 | roll0=Charz Gem roll1=Charz Late roll2=nil rleft1=true".to_string(),
            ],
            vec![
                "CHAT_MSG_LOOT Need Roll - 0 for |cffffffff|Hitem:593921:0:0:0:0:0:0:0:80|h[Charz Gem]|h|r by Probesix      0 0  0 1  0 | roll0=Charz Gem roll1=Charz Late roll2=nil rleft1=true".to_string(),
            ],
            vec![
                // The won line is added (`0x6fb937`) before the roll closes (`0x6fb953`).
                "CHAT_MSG_LOOT You won: |cffffffff|Hitem:593921:0:0:0:0:0:0:0:80|h[Charz Gem]|h|r      0 0  0 2  0 | roll0=Charz Gem roll1=Charz Late roll2=nil rleft1=true".to_string(),
                "CANCEL_LOOT_ROLL 0 | roll0=nil roll1=Charz Late roll2=nil rleft1=true".to_string(),
            ],
            vec![
                // The all-passed line is added (`0x6fb4da`) before the roll closes (`0x6fb4f6`).
                "CHAT_MSG_LOOT Everyone passed on: |cffffffff|Hitem:593922:0:0:0:0:0:0:0:80|h[Charz Late]|h|r      0 0  0 3  0 | roll0=nil roll1=Charz Late roll2=nil rleft1=true".to_string(),
                "CANCEL_LOOT_ROLL 1 | roll0=nil roll1=nil roll2=nil rleft1=false".to_string(),
            ],
        ]
    );
}

/// A new map's load closes the loot window inside its world leave and the rolls after it, and a
/// packet the load gates out closes neither:
/// - a login verify naming the object manager's map returns ahead of the load (`0x403e37`): the
///   window, the roll, the gossip, the quest panel and the quest latch stay, nothing fires;
/// - a port's load leaves the world from its teardown (`0x403ba7`), whose loot part closes the
///   window and releases it (`0x528cd8` -> `0x588180`), whose gossip part fires `GOSSIP_CLOSED`
///   (`0x528ce7` -> `0x58ab20`) and whose quest part `QUEST_FINISHED` (`0x528cec` -> `0x58dd30`),
///   all ahead of `PLAYER_LEAVING_WORLD` (`0x528edc`), then closes every roll after the rebuild
///   (`0x403c03` -> `0x6fafd0`);
/// - a panel published during the load, and the quest latch, zero with no event at the next world
///   entry (`0x5281d6` -> `0x58b940`), not at the load.
#[test]
fn a_new_map_closes_the_loot_in_its_leave_and_the_rolls_after_it() {
    use benilla_protocol::messages::{LootItem, LootStartRoll};
    const CORPSE: u64 = 0x0000_0000_0000_0B99;
    const GEM: u32 = 0x9_2001;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    // The object manager holds Eastern Kingdoms.
    rig.app
        .world_mut()
        .insert_resource(crate::net::LoadedMap(Some(0)));
    rig.packets(
        vec![
            player_create_with(CORPSE, &[(FIELD_UNIT_HEALTH, 0)]),
            SessionEvent::ItemTemplate {
                entry: GEM,
                info: Some(Box::new(crate::items::test_template("Charz Gem"))),
            },
        ],
        2,
    );
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::loot::LootLatch>()
        .0 = Some(CORPSE);
    let opened = rig.packets(
        vec![
            SessionEvent::LootResponse {
                guid: CORPSE,
                loot_type: 1,
                gold: 0,
                items: vec![LootItem {
                    slot: 0,
                    item_id: GEM,
                    count: 1,
                    display_info_id: 1,
                    random_property_id: 0,
                    random_suffix: 0,
                    slot_type: 0,
                }],
            },
            SessionEvent::LootStartRoll(LootStartRoll {
                looted_target: CORPSE,
                map_id: 0,
                item_slot: 0,
                item_id: GEM,
                random_suffix: 0,
                random_property_id: 0,
                count: 1,
                countdown_ms: 60_000,
                vote_mask: 0x0F,
            }),
        ],
        3,
    );
    const EVENTS: &[&str] = &[
        "LOOT_OPENED",
        "START_LOOT_ROLL",
        "LOOT_CLOSED",
        "GOSSIP_CLOSED",
        "QUEST_FINISHED",
        "PLAYER_LEAVING_WORLD",
        "CANCEL_LOOT_ROLL",
    ];
    const VERBS: &[&str] = &["lootn", "roll0", "gossipopts", "qgreet"];
    assert_eq!(
        pin(&opened, EVENTS, VERBS),
        [
            "LOOT_OPENED 0 | lootn=1 roll0=nil gossipopts=0 qgreet=",
            "START_LOOT_ROLL 0 60000 | lootn=1 roll0=Charz Gem gossipopts=0 qgreet=",
        ]
    );
    rx.try_iter().for_each(drop);
    // A gossip menu with one option and a quest greeting are open on two NPCs out of view.
    const GOSSIPER: u64 = 0xF130_0000_0000_0C01;
    const GIVER: u64 = 0xF130_0000_0000_0C02;
    let open_panels = |rig: &mut Rig, publish: bool| {
        let world = rig.app.world_mut();
        {
            let mut g = world.resource_mut::<crate::windows::gossip::GossipState>();
            g.npc = Some(GOSSIPER);
            g.read_menu(benilla_protocol::messages::GossipMenu {
                npc: GOSSIPER,
                menu_id: 1,
                text_id: 0,
                options: vec![benilla_protocol::messages::GossipOption {
                    index: 0,
                    icon: 0,
                    coded: false,
                    box_money: 0,
                    message: "Charz option".into(),
                    box_text: None,
                }],
                quests: Vec::new(),
            });
        }
        world
            .non_send_resource_mut::<crate::windows::quest::QuestGiver>()
            .open(
                GIVER,
                crate::windows::quest::QuestView::Greeting(
                    benilla_protocol::messages::QuestGiverList {
                        npc: GIVER,
                        greeting: "Charz greeting".into(),
                        ..Default::default()
                    },
                ),
            );
        if publish {
            crate::windows::quest::publish_panel(world, None);
        } else {
            // Published with no `QUEST_GREETING`, so the stock `PLAYER_ENTERING_WORLD` hide (`0x5281a6`, ahead of the quest part) finds no frame shown to close.
            crate::ui_host::script::live::with_live_world(world, |s| {
                s.set_quest(Some(benilla_ui::script::QuestState {
                    panel: benilla_ui::script::QuestPanel::Greeting,
                    greeting: "Charz greeting".into(),
                    ..Default::default()
                }))
            });
        }
    };
    open_panels(&mut rig, true);
    {
        let mut quest = rig
            .app
            .world_mut()
            .non_send_resource_mut::<crate::windows::quest::QuestGiver>();
        quest.close_on_cancel = 1;
        quest.chosen_reward = 7;
    }
    let latch = |rig: &Rig| {
        let q = rig
            .app
            .world()
            .non_send_resource::<crate::windows::quest::QuestGiver>();
        (q.close_on_cancel, q.chosen_reward)
    };
    let port = |map_id, needs_ack| SessionEvent::Worldport {
        map_id,
        position: [0.0; 3],
        orientation: 0.0,
        needs_ack,
    };
    let same = rig.packets(vec![port(0, false)], 3);
    assert!(
        pin(&same, EVENTS, VERBS).is_empty(),
        "a same-map verify closes nothing"
    );
    assert_eq!(rx.try_iter().count(), 0, "and sends nothing");
    assert_eq!(latch(&rig), (1, 7), "nor resets the quest latch");
    let left = rig.packets(vec![port(1, true)], 3);
    assert_eq!(
        pin(&left, EVENTS, VERBS),
        [
            "LOOT_CLOSED | lootn=0 roll0=Charz Gem gossipopts=1 qgreet=Charz greeting",
            "GOSSIP_CLOSED | lootn=0 roll0=Charz Gem gossipopts=1 qgreet=Charz greeting",
            "QUEST_FINISHED | lootn=0 roll0=Charz Gem gossipopts=0 qgreet=Charz greeting",
            "PLAYER_LEAVING_WORLD | lootn=0 roll0=Charz Gem gossipopts=0 qgreet=Charz greeting",
            "CANCEL_LOOT_ROLL 0 | lootn=0 roll0=nil gossipopts=0 qgreet=Charz greeting",
        ]
    );
    let sent: Vec<_> = rx.try_iter().collect();
    assert!(
        sent.iter().any(|c| matches!(
            c,
            benilla_session::net::ClientCommand::LootRelease { guid: CORPSE }
        )),
        "the leave releases the window: {sent:?}"
    );
    assert!(
        sent.iter().any(|c| matches!(
            c,
            benilla_session::net::ClientCommand::LootRoll {
                looted_target: CORPSE,
                roll_type: 0,
                ..
            }
        )),
        "the load passes the roll: {sent:?}"
    );
    assert_eq!(latch(&rig), (1, 7), "the load leaves the quest latch");
    // A greeting published while the load waits for our create.
    open_panels(&mut rig, false);
    rig.app
        .world_mut()
        .non_send_resource_mut::<crate::windows::quest::QuestGiver>()
        .chosen_reward = 7;
    let entered = rig.packets(vec![self_create(&[OBJECT_TYPE_PLAYER])], 4);
    assert_eq!(latch(&rig), (0, 0), "the world entry zeroes it");
    assert!(
        fired(&entered, &["QUEST_FINISHED"]).is_empty(),
        "the entry zeroes the panel with no event"
    );
    let quest = rig
        .app
        .world()
        .non_send_resource::<crate::windows::quest::QuestGiver>();
    assert!(
        quest.npc.is_none() && quest.view.is_none(),
        "the entry zeroes the giver and the panel"
    );
    assert_eq!(
        rig.live_now().line(&["qgreet"]),
        "NOW | qgreet=",
        "and its text (`0x58b979` -> `0x58b720`)"
    );
}

/// The roll votes act inside their call (`0x588d60`, `0x588dd0` -> `0x6fbc70`), and a roll's Need
/// reason reads the carried-count check (`0x6fa7db`):
/// - with Need off the vote mask, a held `MaxCount` 1 item's roll reads Need reason 2, a plain
///   one's 1;
/// - `RollOnLoot` on a plain roll sends `CMSG_LOOT_ROLL` and has fired `CANCEL_LOOT_ROLL`, then the
///   waiting fifth roll's `START_LOOT_ROLL` (`0x6fbdc2`, `0x6fbdd5`), by its return;
/// - Need on a bind-on-pickup roll fires `CONFIRM_LOOT_ROLL (id, 1)` inside the call and sends
///   nothing (`0x6fbd22`); `ConfirmLootRoll` then sends and cancels inside its own;
/// - a finished roll takes no second vote (`0x6fbcab`).
#[test]
fn the_roll_votes_act_inside_their_call_and_need_reads_the_carried_count() {
    use benilla_protocol::field::{
        FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY, FIELD_PLAYER_PACK_SLOT_1,
    };
    use benilla_protocol::messages::LootStartRoll;
    const CORPSE: u64 = 0x0000_0000_0000_0A99;
    const RING: u32 = 0x9_2001;
    const GEM: u32 = 0x9_2002;
    const BOP: u32 = 0x9_2003;
    const HELD: u64 = 0x4000_0000_0000_0A01;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let template = |entry: u32, info: benilla_protocol::ItemInfo| SessionEvent::ItemTemplate {
        entry,
        info: Some(Box::new(info)),
    };
    let pack = FIELD_PLAYER_PACK_SLOT_1;
    rig.packets(
        vec![
            template(
                RING,
                benilla_protocol::ItemInfo {
                    max_count: 1,
                    ..crate::items::test_template("Charz Ring")
                },
            ),
            template(GEM, crate::items::test_template("Charz Gem")),
            template(
                BOP,
                benilla_protocol::ItemInfo {
                    quality: 4,
                    bonding: 1,
                    ..crate::items::test_template("Charz Bound")
                },
            ),
            SessionEvent::ItemCreate {
                guid: HELD,
                container: false,
                fields: ObjectFields::from_pairs(&[
                    (FIELD_OBJECT_ENTRY, RING),
                    (FIELD_ITEM_STACK_COUNT, 1),
                ])
                .into_created(ObjectType::Item),
            },
            self_values(&[(pack, HELD as u32), (pack + 1, (HELD >> 32) as u32)]),
        ],
        2,
    );
    let start = |item_slot: u32, item_id: u32, vote_mask: u8| {
        SessionEvent::LootStartRoll(LootStartRoll {
            looted_target: CORPSE,
            map_id: 0,
            item_slot,
            item_id,
            random_suffix: 0,
            random_property_id: 0,
            count: 1,
            countdown_ms: 60_000,
            vote_mask,
        })
    };
    let opened = rig.packets(
        vec![
            // Need refused by the server: its reason explains the button (`0x6fa7e8`).
            start(0, RING, 0x0D),
            start(1, GEM, 0x0D),
            start(2, BOP, 0x0F),
            start(3, GEM, 0x0F),
            start(4, GEM, 0x0F),
        ],
        3,
    );
    assert_eq!(
        pin(&opened, &["START_LOOT_ROLL"], &["need0", "need1"]),
        vec![
            "START_LOOT_ROLL 0 60000 | need0=2 need1=nil",
            "START_LOOT_ROLL 1 60000 | need0=2 need1=1",
            "START_LOOT_ROLL 2 60000 | need0=2 need1=1",
            "START_LOOT_ROLL 3 60000 | need0=2 need1=1",
        ],
        "four frames up, the fifth waits"
    );
    rx.try_iter().for_each(drop);
    let run = |rig: &mut Rig, body: &str| -> Vec<Seen> {
        let chunk = format!(
            "local function mark(m) CHARZ_LOG[#CHARZ_LOG + 1] = 'MARK\\t' .. m .. '\\t' .. CHARZ_ANSWERS() end \
             CHARZ_LOG = {{}} {body} local t = CHARZ_LOG CHARZ_LOG = {{}} return t"
        );
        let lines =
            super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<Vec<String>>(&chunk))
                .expect("a VM")
                .expect("the chunk runs");
        lines.iter().map(|l| Seen::parse(l)).collect()
    };
    const EVENTS: &[&str] = &[
        "MARK",
        "START_LOOT_ROLL",
        "CANCEL_LOOT_ROLL",
        "CONFIRM_LOOT_ROLL",
    ];
    let seen = run(
        &mut rig,
        "mark('a') RollOnLoot(1, 2) mark('b') RollOnLoot(1, 1) mark('c') RollOnLoot(2, 1) \
         mark('d') ConfirmLootRoll(2, 1) mark('e')",
    );
    assert_eq!(
        pin(&seen, EVENTS, &[]),
        vec![
            "MARK a",
            "CANCEL_LOOT_ROLL 1",
            "START_LOOT_ROLL 4 60000",
            "MARK b",
            "MARK c",
            "CONFIRM_LOOT_ROLL 2 1",
            "MARK d",
            "CANCEL_LOOT_ROLL 2",
            "MARK e",
        ]
    );
    let sent: Vec<_> = rx.try_iter().collect();
    assert!(
        matches!(
            sent[..],
            [
                benilla_session::net::ClientCommand::LootRoll {
                    looted_target: CORPSE,
                    item_slot: 1,
                    roll_type: 2,
                },
                benilla_session::net::ClientCommand::LootRoll {
                    looted_target: CORPSE,
                    item_slot: 2,
                    roll_type: 1,
                },
            ]
        ),
        "{sent:?}"
    );
}

/// `SMSG_ITEM_PUSH_RESULT` at its handler's step (`0x523900`), in wire order: our push fires
/// `ITEM_PUSH` then its tutorials (`0x523a60`, `0x523b5c`), and its loot line shows; another
/// player's push shows their line alone (`0x523d5b`). A push whose record is not cached shows
/// nothing until the record lands, and then runs whole from its callback (`0x52398d` -> `0x512b60`).
#[test]
fn item_pushes_run_at_their_step_and_from_their_records_callback() {
    use benilla_protocol::messages::ItemPushResult;
    const OTHER: u64 = 0x0000_0000_0000_0A0A;
    const CLOTH: u32 = 0x8_3001;
    const LATE: u32 = 0x8_3002;
    let Some(mut rig) = Rig::login_after(
        vec![SessionEvent::TutorialFlags(vec![0; 32])],
        &[OBJECT_TYPE_PLAYER],
    ) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let template = |entry: u32, name: &str| SessionEvent::ItemTemplate {
        entry,
        info: Some(Box::new(crate::items::test_template(name))),
    };
    rig.packets(
        vec![
            player_create(OTHER),
            name_answer(OTHER, "Charzother"),
            template(CLOTH, "Charz Cloth"),
        ],
        2,
    );
    let push = |player_guid: u64, item_entry: u32, count: u32| {
        SessionEvent::ItemPushResult(ItemPushResult {
            player_guid,
            from_npc: false,
            created: false,
            show_in_chat: true,
            bag_slot: 0xFF,
            item_slot: 23,
            item_entry,
            suffix_factor: 0,
            random_property_id: 0,
            count,
            total_count: count,
        })
    };
    const EVENTS: &[&str] = &["ITEM_PUSH", "TUTORIAL_TRIGGER", "CHAT_MSG_LOOT"];
    let cached = rig.packets(vec![push(OTHER, CLOTH, 2), push(ME, CLOTH, 1)], 3);
    let waiting = rig.packets(vec![push(ME, LATE, 3), push(OTHER, LATE, 1)], 3);
    let landed = rig.packets(vec![template(LATE, "Charz Late")], 3);
    let got: Vec<Vec<String>> = [cached, waiting, landed]
        .iter()
        .map(|seen| pin(seen, EVENTS, &[]))
        .collect();
    // Each line's `CHAT_MSG_LOOT` fires inside its push, after `ITEM_PUSH` and before the
    // tutorials (`0x523b52`, `0x523b5c`); the landed push's Backpack tutorial has fired once
    // already (`0x530840`).
    let icon = "ITEM_PUSH 0 Interface\\Icons\\INV_Misc_QuestionMark";
    let link =
        |entry: u32, name: &str| format!("|cffffffff|Hitem:{entry}:0:0:0:0:0:0:0:80|h[{name}]|h|r");
    let cloth = link(CLOTH, "Charz Cloth");
    let late = link(LATE, "Charz Late");
    assert_eq!(
        got,
        vec![
            vec![
                format!("CHAT_MSG_LOOT Charzother receives loot: {cloth}x2.      0 0  0 1  0"),
                icon.to_string(),
                format!("CHAT_MSG_LOOT You receive loot: {cloth}.      0 0  0 2  0"),
                "TUTORIAL_TRIGGER 8".to_string(),
            ],
            Vec::new(),
            vec![
                icon.to_string(),
                format!("CHAT_MSG_LOOT You receive loot: {late}x3.      0 0  0 3  0"),
                format!("CHAT_MSG_LOOT Charzother receives loot: {late}.      0 0  0 4  0"),
            ],
        ]
    );
}

/// A mailbox from open to its close: a sender's name and an auction notice's item in flight at
/// the list, each landing; a money take, then one that purges the emptied notice; the next-mail
/// reply; a mark-as-read from the text read; a return, on the wire inside its call; and the close,
/// each event with the inbox verbs' answers at it.
#[test]
fn a_mailbox_fires_from_its_handlers_with_the_inbox_read_at_the_call() {
    use benilla_protocol::messages::{
        mail_action, MailAttachment, MailEnchant, MailList, MailListEntry, MailResult, MailSender,
    };
    const MAILBOX: u64 = 0xF110_0000_0000_0999;
    const SENDER: u64 = 0x0000_0000_0000_0777;
    const GEM: u32 = 0x8_2001;
    const LATE: u32 = 0x8_2002;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let template = |entry: u32, name: &str| SessionEvent::ItemTemplate {
        entry,
        info: Some(Box::new(crate::items::test_template(name))),
    };
    rig.packets(vec![template(GEM, "Charz Gem")], 2);
    const EVENTS: &[&str] = &[
        "MAIL_SHOW",
        "MAIL_INBOX_UPDATE",
        "CLOSE_INBOX_ITEM",
        "MAIL_SUCCESS",
        "MAIL_FAILED",
        "UPDATE_PENDING_MAIL",
        "MAIL_CLOSED",
    ];
    const VERBS: &[&str] = &["mailn", "m1from", "m1money", "m1read", "m2subj", "hasnew"];
    let mail =
        |message_id: u32, message_type: u8, money: u32, subject: &str, body: &str| MailListEntry {
            message_id,
            message_type,
            sender_guid: if message_type == 0 { SENDER } else { 0 },
            sender_entry: if message_type == 0 { 0 } else { 7 },
            cod: 0,
            package: 0,
            stationery: 41,
            money,
            flags: 0,
            expire_days: 29.0,
            mail_template_id: 0,
            subject: subject.into(),
            body: body.into(),
            attachments: Vec::new(),
        };
    let mut letter = mail(11, 0, 100, "Charz letter", "hi");
    letter.attachments.push(MailAttachment {
        slot: 0,
        item_guid_low: 0x31,
        entry: GEM,
        enchants: [MailEnchant::default(); 7],
        random_property_id: 0,
        suffix_factor: 0,
        count: 2,
        spell_charges: 0,
        max_durability: 0,
        durability: 0,
    });
    let notice = mail(12, 2, 500, &format!("{LATE}:0:0"), "");
    let taken = |mail_id: u32| {
        SessionEvent::SendMailResult(MailResult {
            mail_id,
            action: mail_action::MONEY_TAKEN,
            error: 0,
            equip_error: None,
            item: None,
        })
    };
    let open = rig.packets(vec![SessionEvent::ShowMailbox { mailbox: MAILBOX }], 3);
    let list = rig.packets(
        vec![SessionEvent::MailList(MailList {
            total: 2,
            mails: vec![letter, notice],
        })],
        3,
    );
    let name = rig.packets(
        vec![SessionEvent::PlayerName {
            guid: SENDER,
            name: "Charzsend".into(),
            realm: String::new(),
            race: 1,
            gender: 0,
            class: 1,
            declensions: None,
        }],
        3,
    );
    let late = rig.packets(vec![template(LATE, "Charz Late")], 3);
    let money = rig.packets(vec![taken(11)], 3);
    let purge = rig.packets(vec![taken(12)], 3);
    let next = rig.packets(
        vec![SessionEvent::NextMailTime {
            seconds: 0.0,
            senders: vec![MailSender {
                guid: SENDER,
                entry: 0,
                message_type: 0,
                stationery: 41,
                delay: 0.0,
            }],
        }],
        3,
    );
    rig.take();
    // The mark-as-read (`0x56fe30`) sends only for a row whose read bit is clear (`0x56fe54`),
    // inside the call: two reads of the unread letter send one packet, a read row none.
    let marks = |rig: &mut Rig, chunk: &str| -> Vec<benilla_session::net::ClientCommand> {
        while rx.try_recv().is_ok() {}
        super::live::with_live_world(rig.app.world_mut(), |s| s.run(chunk))
            .expect("a VM")
            .expect("the text read runs");
        rx.try_iter()
            .filter(|c| {
                matches!(
                    c,
                    benilla_session::net::ClientCommand::MailMarkAsRead { .. }
                )
            })
            .collect()
    };
    let first = marks(&mut rig, "GetInboxText(1) GetInboxText(1)");
    assert!(
        matches!(
            first.as_slice(),
            [benilla_session::net::ClientCommand::MailMarkAsRead {
                mailbox: MAILBOX,
                mail_id: 11,
            }]
        ),
        "one mark for two reads of the unread row, got {first:?}"
    );
    let again = marks(&mut rig, "GetInboxText(1)");
    assert!(again.is_empty(), "a read row sends none, got {again:?}");
    rig.run(3);
    let read = rig.take();
    // `ReturnInboxItem` sends inside its call (`0x56f115`): the packet is out before it returns.
    while rx.try_recv().is_ok() {}
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReturnInboxItem(1)"))
        .expect("a VM")
        .expect("the return runs");
    let sent: Vec<_> = rx.try_iter().collect();
    assert!(
        matches!(
            sent.as_slice(),
            [benilla_session::net::ClientCommand::MailReturnToSender {
                mailbox: MAILBOX,
                mail_id: 11,
                sender: SENDER,
            }]
        ),
        "the return on the wire inside the call, got {sent:?}"
    );
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("CloseMail()"))
        .expect("a VM")
        .expect("the close runs");
    rig.run(3);
    let closed = rig.take();
    let got: Vec<Vec<String>> = [open, list, name, late, money, purge, next, read, closed]
        .iter()
        .map(|seen| pin(seen, EVENTS, VERBS))
        .collect();
    let at = |event: &str, verbs: &str| format!("{event} | {verbs}");
    let before_name = "mailn=2/2 m1from=nil m1money=100 m1read=nil m2subj= hasnew=nil";
    let named = "mailn=2/2 m1from=Charzsend m1money=100 m1read=nil m2subj= hasnew=nil";
    let subject =
        "mailn=2/2 m1from=Charzsend m1money=100 m1read=nil m2subj=Outbid on Charz Late hasnew=nil";
    let taken =
        "mailn=2/2 m1from=Charzsend m1money=0 m1read=nil m2subj=Outbid on Charz Late hasnew=nil";
    let pending =
        "mailn=2/2 m1from=Charzsend m1money=0 m1read=nil m2subj=Outbid on Charz Late hasnew=1";
    let read = "mailn=2/2 m1from=Charzsend m1money=0 m1read=1 m2subj=Outbid on Charz Late hasnew=1";
    assert_eq!(
        got,
        vec![
            vec![at(
                "MAIL_SHOW",
                "mailn=0/0 m1from=nil m1money=0 m1read=nil m2subj=nil hasnew=nil"
            )],
            // The list's handler raises the update (`0x5721f3`) with the sender's name still in
            // flight: each header read of row 1 links a name callback (`0x56d9a0`, once flag 0).
            vec![at("MAIL_INBOX_UPDATE", before_name)],
            // Four reads missed the name (the observer's three and the inbox frame's): each
            // callback queues the unique update (`0x56d46e`) and raises the pending signal
            // (`0x56d47a`); the update fires once, at the frame's end.
            vec![
                at("UPDATE_PENDING_MAIL", named),
                at("UPDATE_PENDING_MAIL", named),
                at("UPDATE_PENDING_MAIL", named),
                at("UPDATE_PENDING_MAIL", named),
                at("MAIL_INBOX_UPDATE", named),
            ],
            // The notice's subject item lands: its callback (`0x56f4e0`) queues the unique update.
            vec![at("MAIL_INBOX_UPDATE", subject)],
            // The money taken (`0x56f770`): the update, then the result (`0x571997`).
            vec![at("MAIL_INBOX_UPDATE", taken), at("MAIL_SUCCESS", taken)],
            // The notice emptied: deleted and closed (`0x56f890`), the row listed until the next
            // list.
            vec![
                at("CLOSE_INBOX_ITEM 2", taken),
                at("MAIL_INBOX_UPDATE", taken),
                at("MAIL_SUCCESS", taken),
            ],
            vec![at("UPDATE_PENDING_MAIL", pending)],
            // `GetInboxText` marks the letter read inside the call (`0x56fe30`): the pending
            // signal (`0x56ff23`), then the update (`0x56ff31`).
            vec![
                at("UPDATE_PENDING_MAIL", read),
                at("MAIL_INBOX_UPDATE", read)
            ],
            // `CloseMail` on the mailbox the show made the interact target (`0x56dbe2`): the
            // target's clear (`0x571a5e`) runs the mail close (`0x51302d` -> `0x571730`), its
            // `MAIL_CLOSED` (`0x571795`) and the query the reply deferred (`0x5717a7`), which
            // stamps "no mail" (`0x56ffb5`, read by `HasNewMail` at `0x56f353`); then the verb's
            // own `MAIL_CLOSED` (`0x571a88`). The rows stay listed until a world change.
            vec![
                at("MAIL_CLOSED", read),
                at(
                    "MAIL_CLOSED",
                    "mailn=2/2 m1from=Charzsend m1money=0 m1read=1 m2subj=Outbid on Charz Late hasnew=nil"
                ),
            ],
        ]
    );
}

/// The character sheet's watches (`0x6e5180`): a skill value fires the three stat events, rebuilds the list and fires `SKILL_LINES_CHANGED` (`0x6da509`, `0x6da531`); a bonus word's two halves run permanent then temporary, in registration order (`0x6e546a`, `0x6e548c`); a rating fires `COMBAT_RATING_UPDATE` then the rebuild (`0x6cddf0`); the damage mods `PLAYER_DAMAGE_DONE_MODS` (`0x6cddd0`); the pet's spell power `PET_SPELL_POWER_UPDATE` (`0x6d1cb0`); each verb reads the fields at the call, so a packet behind in the same frame is not yet seen.
#[test]
fn sheet_watches_fire_in_the_values_handler_with_the_fields_read_at_the_call() {
    use benilla_protocol::field::{
        FIELD_PLAYER_COMBAT_RATING_1, FIELD_PLAYER_MOD_DAMAGE_DONE_POS,
        FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0,
    };
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    // A human warrior with Swords (43) at 100 of 400.
    let Some(mut rig) = Rig::login(&[
        OBJECT_TYPE_PLAYER,
        (FIELD_UNIT_BYTES_0, 1 | 1 << 8 | 1 << 24),
        (SKILL, 43),
        (SKILL + 1, pair(100, 400)),
    ]) else {
        return;
    };
    const EVENTS: &[&str] = &[
        "UNIT_ATTACK",
        "UNIT_DEFENSE",
        "UNIT_RANGED_ATTACK_POWER",
        "SKILL_LINES_CHANGED",
        "COMBAT_RATING_UPDATE",
        "PLAYER_DAMAGE_DONE_MODS",
    ];
    const VERBS: &[&str] = &["skills", "skill2", "rating6", "spdmg"];
    assert_eq!(
        rig.live_now().line(VERBS),
        "NOW | skills=2 skill2=100 rating6=0 spdmg=0",
        "the world entry's rebuild listed the line (`0x528226`)"
    );
    let value = rig.packets(vec![self_values(&[(SKILL + 1, pair(101, 400))])], 2);
    assert_eq!(
        pin(&value, EVENTS, VERBS),
        vec![
            "UNIT_ATTACK player | skills=2 skill2=101 rating6=0 spdmg=0",
            "UNIT_DEFENSE player | skills=2 skill2=101 rating6=0 spdmg=0",
            "UNIT_RANGED_ATTACK_POWER player | skills=2 skill2=101 rating6=0 spdmg=0",
            "SKILL_LINES_CHANGED | skills=2 skill2=101 rating6=0 spdmg=0",
        ]
    );
    // The max half alone: the rebuild, no stat event (`0x6cddb0`).
    let max = rig.packets(vec![self_values(&[(SKILL + 1, pair(101, 405))])], 2);
    assert_eq!(
        pin(&max, EVENTS, &["skill2"]),
        vec!["SKILL_LINES_CHANGED | skill2=101"]
    );
    // The temporary bonus: the three events, then the rebuild (`0x6d1bc0`).
    let temp = rig.packets(vec![self_values(&[(SKILL + 2, pair(5, 0))])], 2);
    assert_eq!(
        pin(&temp, EVENTS, &[]),
        vec![
            "UNIT_ATTACK player",
            "UNIT_DEFENSE player",
            "UNIT_RANGED_ATTACK_POWER player",
            "SKILL_LINES_CHANGED",
        ]
    );
    // Both halves of the third word in one packet: the watches run in registration order, the
    // permanent half's (`0x6e546a` -> `0x6cddb0`, the rebuild) before the temporary half's
    // (`0x6e548c` -> `0x6d1bc0`), each reading the written word.
    let both = rig.packets(vec![self_values(&[(SKILL + 2, pair(6, 3))])], 2);
    assert_eq!(
        pin(&both, EVENTS, &["skill2"]),
        vec![
            "SKILL_LINES_CHANGED | skill2=104",
            "UNIT_ATTACK player | skill2=104",
            "UNIT_DEFENSE player | skill2=104",
            "UNIT_RANGED_ATTACK_POWER player | skill2=104",
            "SKILL_LINES_CHANGED | skill2=104",
        ]
    );
    let cleared = rig.packets(vec![self_values(&[(SKILL + 2, 0)])], 2);
    assert_eq!(
        pin(&cleared, EVENTS, &["skill2"]),
        vec![
            "SKILL_LINES_CHANGED | skill2=101",
            "UNIT_ATTACK player | skill2=101",
            "UNIT_DEFENSE player | skill2=101",
            "UNIT_RANGED_ATTACK_POWER player | skill2=101",
            "SKILL_LINES_CHANGED | skill2=101",
        ]
    );
    // A rating ahead of a skill value in one frame reads the old value; behind it, the new.
    let rating_first = rig.packets(
        vec![
            self_values(&[(FIELD_PLAYER_COMBAT_RATING_1 + 5, 20)]),
            self_values(&[(SKILL + 1, pair(102, 405))]),
        ],
        2,
    );
    assert_eq!(
        pin(&rating_first, &["COMBAT_RATING_UPDATE"], VERBS),
        vec!["COMBAT_RATING_UPDATE | skills=2 skill2=101 rating6=20 spdmg=0"]
    );
    let value_first = rig.packets(
        vec![
            self_values(&[(SKILL + 1, pair(103, 405))]),
            self_values(&[(FIELD_PLAYER_COMBAT_RATING_1 + 5, 30)]),
        ],
        2,
    );
    assert_eq!(
        pin(&value_first, &["COMBAT_RATING_UPDATE"], VERBS),
        vec!["COMBAT_RATING_UPDATE | skills=2 skill2=103 rating6=30 spdmg=0"]
    );
    // Two moved words of one range fire once; two ranges once each.
    let mods = rig.packets(
        vec![self_values(&[
            (FIELD_PLAYER_MOD_DAMAGE_DONE_POS + 1, 50),
            (FIELD_PLAYER_MOD_DAMAGE_DONE_POS + 2, 50),
            (FIELD_PLAYER_MOD_DAMAGE_DONE_POS + 7, 0xffff_fff6),
        ])],
        2,
    );
    assert_eq!(
        pin(&mods, EVENTS, &["spdmg"]),
        vec![
            "PLAYER_DAMAGE_DONE_MODS player | spdmg=50",
            "PLAYER_DAMAGE_DONE_MODS player | spdmg=50",
        ]
    );
    let pet = benilla_protocol::field::FIELD_PLAYER_PET_SPELL_POWER;
    let pet = rig.packets(vec![self_values(&[(pet, 70)])], 2);
    assert_eq!(
        pin(&pet, &["PET_SPELL_POWER_UPDATE"], &[]),
        vec!["PET_SPELL_POWER_UPDATE"]
    );
}

/// The value watch compares and announces the skill value reader's figure (`0x6da4fa`, `0x6da5cd` -> `0x51a250`): the value half plus the permanent bonus when positive, against the old raw half. With a +15 bonus a move from 100 to 101 announces 116 after the rebuild; a move from 100 to 85 reads 100, the old raw value, and fires nothing.
#[test]
fn skill_value_watch_reads_the_permanent_bonus() {
    use benilla_protocol::field::{FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0};
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    // A human warrior with Swords (43) at 100 of 400 and a +15 permanent bonus.
    let Some(mut rig) = Rig::login(&[
        OBJECT_TYPE_PLAYER,
        (FIELD_UNIT_BYTES_0, 1 | 1 << 8 | 1 << 24),
        (SKILL, 43),
        (SKILL + 1, pair(100, 400)),
        (SKILL + 2, pair(0, 15)),
    ]) else {
        return;
    };
    const EVENTS: &[&str] = &["UNIT_ATTACK", "SKILL_LINES_CHANGED", "CHAT_MSG_SKILL"];
    let up = rig.packets(vec![self_values(&[(SKILL + 1, pair(101, 400))])], 2);
    assert_eq!(
        pin(&up, EVENTS, &["skill2"]),
        vec![
            "UNIT_ATTACK player | skill2=116",
            "SKILL_LINES_CHANGED | skill2=116",
            "CHAT_MSG_SKILL Your skill in Swords has increased to 116.      0 0  0 1  0 | skill2=116",
        ],
        "the rank reads the bonus too (`0x5cdff4`)"
    );
    // Back to 100, then down to 85: the read 85 + 15 equals the old raw 100, so the watch stops at `0x6da501`.
    let _ = rig.packets(vec![self_values(&[(SKILL + 1, pair(100, 400))])], 2);
    let down = rig.packets(vec![self_values(&[(SKILL + 1, pair(85, 400))])], 2);
    assert!(pin(&down, EVENTS, &[]).is_empty(), "{down:?}");
    assert_eq!(rig.live_now().line(&["skill2"]), "NOW | skill2=100");
}

/// Each visible weapon's entry watch (`0x6e1e10`) in field order, after the unit block's power regen watch (`0x6e57f0` -> `0x6cddd0`): the main hand fires `UNIT_ATTACK` then `SPELLS_CHANGED` (`0x6e1f2c`, `0x6e1f37`), the off hand `UNIT_ATTACK` alone (`0x6e1f21`), the ranged slot `UNIT_RANGED_ATTACK_POWER` then `SPELLS_CHANGED` (`0x6e1f08`, `0x6e1f13`); the regen range fires `PLAYER_DAMAGE_DONE_MODS` once however many words move. Each verb reads the fields at the call, so a sheet packet behind in the same frame is not yet seen and one ahead is.
#[test]
fn weapon_and_regen_watches_fire_in_the_values_handler_with_the_fields_read_at_the_call() {
    use benilla_protocol::field::{
        player_visible_item_entry_field as visible, FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER,
        FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY, FIELD_PLAYER_SKILL_INFO_1_1 as SKILL,
        FIELD_UNIT_BYTES_0, FIELD_UNIT_POWER_REGEN_FLAT_MODIFIER as REGEN,
    };
    const SWORD: u64 = 0x4000_0000_0000_0700;
    const DAGGER: u64 = 0x4000_0000_0000_0701;
    const WAND: u64 = 0x4000_0000_0000_0702;
    // Item class 2 (weapon), subclasses sword 7, dagger 15, wand 19.
    const WEAPONS: [(u64, u32, u32); 3] = [(SWORD, 25, 7), (DAGGER, 2092, 15), (WAND, 5240, 19)];
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    // A human warrior on mana with Swords (43) at 100 and Daggers (173) at 50, of 400.
    let Some(mut rig) = Rig::login(&[
        OBJECT_TYPE_PLAYER,
        (FIELD_UNIT_BYTES_0, 1 | 1 << 8),
        (SKILL, 43),
        (SKILL + 1, pair(100, 400)),
        (SKILL + 3, 173),
        (SKILL + 4, pair(50, 400)),
    ]) else {
        return;
    };
    rig.packets(
        WEAPONS
            .iter()
            .map(|&(_, entry, subclass)| {
                let mut info = crate::items::test_template("Weapon");
                info.class = 2;
                info.subclass = subclass;
                SessionEvent::ItemTemplate {
                    entry,
                    info: Some(Box::new(info)),
                }
            })
            .collect(),
        2,
    );
    let guid_pair =
        |field: u16, guid: u64| [(field, guid as u32), (field + 1, (guid >> 32) as u32)];
    rig.packets(
        WEAPONS
            .iter()
            .map(|&(guid, entry, _)| {
                let mut pairs = vec![(FIELD_OBJECT_ENTRY, entry), (FIELD_ITEM_STACK_COUNT, 1)];
                pairs.extend(guid_pair(FIELD_ITEM_OWNER, ME));
                pairs.extend(guid_pair(FIELD_ITEM_CONTAINED, ME));
                SessionEvent::ItemCreate {
                    guid,
                    container: false,
                    fields: ObjectFields::from_pairs(&pairs).into_created(ObjectType::Item),
                }
            })
            .collect(),
        2,
    );
    // A weapon into (or out of) its slot: the slot's guid and its visible entry, as the server sends them.
    let wear = |slot: u8, weapon: Option<(u64, u32)>| {
        let (guid, entry) = weapon.unwrap_or((0, 0));
        let mut words = guid_pair(FIELD_PLAYER_INV_SLOT_HEAD + 2 * u16::from(slot), guid).to_vec();
        words.push((visible(slot), entry));
        self_values(&words)
    };
    let skill = |value: u32| self_values(&[(SKILL + 1, pair(value, 400))]);
    let regen = |value: f32| self_values(&[(REGEN, value.to_bits())]);
    const EVENTS: &[&str] = &[
        "UNIT_ATTACK",
        "UNIT_RANGED_ATTACK_POWER",
        "SPELLS_CHANGED",
        "SKILL_LINES_CHANGED",
        "PLAYER_DAMAGE_DONE_MODS",
    ];
    const VERBS: &[&str] = &["mainatk", "offatk", "wand", "regen"];
    assert_eq!(
        rig.live_now().line(VERBS),
        "NOW | mainatk=0 offatk=0 wand=nil regen=0",
        "empty hands read Unarmed, which the line list does not hold"
    );
    // The main hand ahead of a Swords value in one frame: its watch reads the old value.
    let main_first = rig.packets(vec![wear(15, Some((SWORD, 25))), skill(101)], 2);
    assert_eq!(
        pin(&main_first, EVENTS, VERBS),
        vec![
            "UNIT_ATTACK player | mainatk=100 offatk=0 wand=nil regen=0",
            "SPELLS_CHANGED | mainatk=100 offatk=0 wand=nil regen=0",
            "UNIT_ATTACK player | mainatk=101 offatk=0 wand=nil regen=0",
            "UNIT_RANGED_ATTACK_POWER player | mainatk=101 offatk=0 wand=nil regen=0",
            "SKILL_LINES_CHANGED | mainatk=101 offatk=0 wand=nil regen=0",
        ]
    );
    // A Swords value ahead of the main hand's removal: the value's events read the sword, the watch the bare hand.
    let main_behind = rig.packets(vec![skill(102), wear(15, None)], 2);
    assert_eq!(
        pin(&main_behind, EVENTS, &["mainatk"]),
        vec![
            "UNIT_ATTACK player | mainatk=102",
            "UNIT_RANGED_ATTACK_POWER player | mainatk=102",
            "SKILL_LINES_CHANGED | mainatk=102",
            "UNIT_ATTACK player | mainatk=0",
            "SPELLS_CHANGED | mainatk=0",
        ]
    );
    // The off hand: `UNIT_ATTACK` alone, no book update, ahead of and behind a regen packet.
    let off_first = rig.packets(vec![wear(16, Some((DAGGER, 2092))), regen(4.0)], 2);
    assert_eq!(
        pin(&off_first, EVENTS, VERBS),
        vec![
            "UNIT_ATTACK player | mainatk=0 offatk=50 wand=nil regen=0",
            "PLAYER_DAMAGE_DONE_MODS player | mainatk=0 offatk=50 wand=nil regen=4",
        ]
    );
    let off_behind = rig.packets(vec![regen(6.0), wear(16, None)], 2);
    assert_eq!(
        pin(&off_behind, EVENTS, &["offatk", "regen"]),
        vec![
            "PLAYER_DAMAGE_DONE_MODS player | offatk=50 regen=6",
            "UNIT_ATTACK player | offatk=0 regen=6",
        ]
    );
    // The ranged slot ahead of and behind a regen packet.
    let ranged_first = rig.packets(vec![wear(17, Some((WAND, 5240))), regen(8.0)], 2);
    assert_eq!(
        pin(&ranged_first, EVENTS, &["wand", "regen"]),
        vec![
            "UNIT_RANGED_ATTACK_POWER player | wand=1 regen=6",
            "SPELLS_CHANGED | wand=1 regen=6",
            "PLAYER_DAMAGE_DONE_MODS player | wand=1 regen=8",
        ]
    );
    let ranged_behind = rig.packets(vec![regen(10.0), wear(17, None)], 2);
    assert_eq!(
        pin(&ranged_behind, EVENTS, &["wand", "regen"]),
        vec![
            "PLAYER_DAMAGE_DONE_MODS player | wand=1 regen=10",
            "UNIT_RANGED_ATTACK_POWER player | wand=nil regen=10",
            "SPELLS_CHANGED | wand=nil regen=10",
        ]
    );
    // One packet: the regen range first in field order, once for two words, then each weapon slot in slot order.
    let all = rig.packets(
        vec![self_values(&[
            (REGEN, 12.0f32.to_bits()),
            (REGEN + 7, 1.0f32.to_bits()),
            (visible(15), 25),
            (visible(16), 2092),
            (visible(17), 5240),
        ])],
        2,
    );
    assert_eq!(
        pin(&all, EVENTS, &["regen"]),
        vec![
            "PLAYER_DAMAGE_DONE_MODS player | regen=12",
            "UNIT_ATTACK player | regen=12",
            "SPELLS_CHANGED | regen=12",
            "UNIT_ATTACK player | regen=12",
            "UNIT_RANGED_ATTACK_POWER player | regen=12",
            "SPELLS_CHANGED | regen=12",
        ]
    );
}

/// Our unit watches (`0x614190` -> `0x60c240`) fire each moved stat field's event to every token naming us (`0x60bf10`) in field order, one per moved field, with the verbs reading the packet's figures at each: two stat words fire `UNIT_STATS` twice, then the attack power's `UNIT_ATTACK_POWER`.
#[test]
fn stat_watches_fire_per_moved_field_with_the_figures_read_at_the_call() {
    use benilla_protocol::field::{
        FIELD_UNIT_ATTACK_POWER as AP, FIELD_UNIT_BYTES_0, FIELD_UNIT_STAT0 as STAT0,
    };
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER, (FIELD_UNIT_BYTES_0, 1 | 1 << 8)]) else {
        return;
    };
    const EVENTS: &[&str] = &["UNIT_STATS", "UNIT_ATTACK_POWER", "UNIT_RESISTANCES"];
    let seen = rig.packets(
        vec![self_values(&[(STAT0, 40), (STAT0 + 1, 30), (AP, 120)])],
        2,
    );
    assert_eq!(
        pin(&seen, EVENTS, &["str", "ap"]),
        vec![
            "UNIT_STATS player | str=40 ap=120",
            "UNIT_STATS player | str=40 ap=120",
            "UNIT_ATTACK_POWER player | str=40 ap=120",
        ]
    );
    // A word re-sent unchanged runs no watch.
    let same = rig.packets(vec![self_values(&[(STAT0, 40), (AP, 121)])], 2);
    assert_eq!(
        pin(&same, EVENTS, &["ap"]),
        vec!["UNIT_ATTACK_POWER player | ap=121"]
    );
}

/// An equip in both packet orders. The slot and its visible entry in one update: the visible entry watch (`0x6e1e10`) runs the alert recompute (`0x6e1ea4`) and the main hand's `UNIT_ATTACK` and book update, then our unit's inventory watch on the range's first moved word (`0x60c260`) `UNIT_INVENTORY_CHANGED`, then the slot field's `PLAYER_EQUIPMENT_CHANGED` (`0x6dee81`). With the item created behind the slot, the slot verbs read nothing until it lands, and its post-init fires `UNIT_INVENTORY_CHANGED` again (`0x70ae6b`). A durability loss runs the durability watch's recompute (`0x707c08`): `UPDATE_INVENTORY_ALERTS` on the broken status, then `UPDATE_INVENTORY_DURABILITY`. The ammo field's watch fires `UNIT_INVENTORY_CHANGED` with `"player"` (`0x5e8427`).
#[test]
fn inventory_watches_fire_in_the_values_handler_with_the_slots_read_at_the_call() {
    use benilla_protocol::field::{
        player_visible_item_entry_field as visible, FIELD_ITEM_CONTAINED, FIELD_ITEM_DURABILITY,
        FIELD_ITEM_MAXDURABILITY, FIELD_ITEM_OWNER, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_AMMO_ID, FIELD_UNIT_BYTES_0,
    };
    const SWORD: u64 = 0x4000_0000_0000_0710;
    const AXE: u64 = 0x4000_0000_0000_0711;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER, (FIELD_UNIT_BYTES_0, 1 | 1 << 8)]) else {
        return;
    };
    let mut weapon = crate::items::test_template("Weapon");
    weapon.class = 2;
    weapon.subclass = 7;
    weapon.inventory_type = 13;
    let mut arrow = crate::items::test_template("Arrow");
    arrow.class = 6;
    arrow.inventory_type = 24;
    rig.packets(
        [(25, weapon.clone()), (26, weapon), (2512, arrow)]
            .into_iter()
            .map(|(entry, info)| SessionEvent::ItemTemplate {
                entry,
                info: Some(Box::new(info)),
            })
            .collect(),
        2,
    );
    let guid_pair =
        |field: u16, guid: u64| [(field, guid as u32), (field + 1, (guid >> 32) as u32)];
    let create = |guid: u64, entry: u32| {
        let mut pairs = vec![
            (FIELD_OBJECT_ENTRY, entry),
            (FIELD_ITEM_STACK_COUNT, 1),
            (FIELD_ITEM_DURABILITY, 50),
            (FIELD_ITEM_MAXDURABILITY, 50),
        ];
        pairs.extend(guid_pair(FIELD_ITEM_OWNER, ME));
        pairs.extend(guid_pair(FIELD_ITEM_CONTAINED, ME));
        SessionEvent::ItemCreate {
            guid,
            container: false,
            fields: ObjectFields::from_pairs(&pairs).into_created(ObjectType::Item),
        }
    };
    let wear = |guid: u64, entry: u32| {
        let mut words = guid_pair(FIELD_PLAYER_INV_SLOT_HEAD + 30, guid).to_vec();
        words.push((visible(15), entry));
        self_values(&words)
    };
    const EVENTS: &[&str] = &[
        "UNIT_INVENTORY_CHANGED",
        "PLAYER_EQUIPMENT_CHANGED",
        "UPDATE_INVENTORY_ALERTS",
        "UPDATE_INVENTORY_DURABILITY",
        "UNIT_ATTACK",
        "SPELLS_CHANGED",
    ];
    // The item first, then the slot.
    rig.packets(vec![create(SWORD, 25)], 2);
    let equip = rig.packets(vec![wear(SWORD, 25)], 2);
    assert_eq!(
        pin(&equip, EVENTS, &["link16"]),
        vec![
            "UPDATE_INVENTORY_DURABILITY | link16=true",
            "UNIT_ATTACK player | link16=true",
            "SPELLS_CHANGED | link16=true",
            "UNIT_INVENTORY_CHANGED player | link16=true",
            "PLAYER_EQUIPMENT_CHANGED 16 1 | link16=true",
        ]
    );
    // The durability loss on the worn item.
    let broke = rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: SWORD,
            fields: ObjectFields::from_pairs(&[(FIELD_ITEM_DURABILITY, 0)]),
        }],
        2,
    );
    assert_eq!(
        pin(&broke, EVENTS, &["dur16"]),
        vec![
            "UPDATE_INVENTORY_ALERTS | dur16=0/50",
            "UPDATE_INVENTORY_DURABILITY | dur16=0/50",
        ]
    );
    // The slot first, then the item: nothing to read until the create lands, the broken status gone with the sword; a fresh object runs no field watch, only its post-init's event.
    let swap = rig.packets(vec![wear(AXE, 26), create(AXE, 26)], 2);
    assert_eq!(
        pin(&swap, EVENTS, &["link16", "dur16"]),
        vec![
            "UPDATE_INVENTORY_ALERTS | link16=false dur16=nil",
            "UPDATE_INVENTORY_DURABILITY | link16=false dur16=nil",
            "UNIT_ATTACK player | link16=false dur16=nil",
            "SPELLS_CHANGED | link16=false dur16=nil",
            "UNIT_INVENTORY_CHANGED player | link16=false dur16=nil",
            "PLAYER_EQUIPMENT_CHANGED 16 1 | link16=false dur16=nil",
            "UNIT_INVENTORY_CHANGED player | link16=true dur16=50/50",
        ]
    );
    // The ammo field's watch.
    let ammo = rig.packets(vec![self_values(&[(FIELD_PLAYER_AMMO_ID, 2512)])], 2);
    assert_eq!(
        pin(&ammo, EVENTS, &["ammo"]),
        vec!["UNIT_INVENTORY_CHANGED player | ammo=true"]
    );
    let unammo = rig.packets(vec![self_values(&[(FIELD_PLAYER_AMMO_ID, 0)])], 2);
    assert_eq!(
        pin(&unammo, EVENTS, &["ammo"]),
        vec!["UNIT_INVENTORY_CHANGED player | ammo=false"]
    );
}

/// The visible entry watch updates the bar for the old entry then the new (`0x6e1ed2` on the watch's old value, `0x6e1ee2` on the live field), each signalling the slots holding it (`0x5aa5c0`); the enchant watch runs the bar's update (`0x707fc6`) and the character page's `UNIT_INVENTORY_CHANGED` (`0x707ff3`) ahead of the alert recompute (`0x707ff8`).
#[test]
fn the_entry_and_enchant_watches_update_the_bar_ahead_of_their_slot_events() {
    use benilla_protocol::field::{
        player_visible_item_entry_field as visible, FIELD_ITEM_CONTAINED, FIELD_ITEM_DURABILITY,
        FIELD_ITEM_ENCHANTMENT_1_1, FIELD_ITEM_MAXDURABILITY, FIELD_ITEM_OWNER,
        FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY, FIELD_UNIT_BYTES_0,
    };
    use benilla_protocol::messages::{ActionButton, ACTION_BUTTONS_SET, ACTION_KIND_ITEM};
    const SWORD: u64 = 0x4000_0000_0000_0720;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER, (FIELD_UNIT_BYTES_0, 1 | 1 << 8)]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let mut weapon = crate::items::test_template("Weapon");
    weapon.class = 2;
    weapon.subclass = 7;
    weapon.inventory_type = 13;
    rig.packets(
        [25, 26]
            .into_iter()
            .map(|entry| SessionEvent::ItemTemplate {
                entry,
                info: Some(Box::new(weapon.clone())),
            })
            .collect(),
        2,
    );
    // The new entry on slot 1, the old on slot 2, so the order is not the slot walk's.
    let item = |slot: u8, action: u32| ActionButton {
        slot,
        action,
        kind: ACTION_KIND_ITEM,
    };
    rig.packets(
        vec![SessionEvent::ActionButtons {
            state: ACTION_BUTTONS_SET,
            buttons: vec![item(0, 26), item(1, 25)],
        }],
        2,
    );
    let guid_pair =
        |field: u16, guid: u64| [(field, guid as u32), (field + 1, (guid >> 32) as u32)];
    let mut pairs = vec![
        (FIELD_OBJECT_ENTRY, 25),
        (FIELD_ITEM_STACK_COUNT, 1),
        (FIELD_ITEM_DURABILITY, 50),
        (FIELD_ITEM_MAXDURABILITY, 50),
    ];
    pairs.extend(guid_pair(FIELD_ITEM_OWNER, ME));
    pairs.extend(guid_pair(FIELD_ITEM_CONTAINED, ME));
    let mut words = guid_pair(FIELD_PLAYER_INV_SLOT_HEAD + 30, SWORD).to_vec();
    words.push((visible(15), 25));
    rig.packets(
        vec![
            SessionEvent::ItemCreate {
                guid: SWORD,
                container: false,
                fields: ObjectFields::from_pairs(&pairs).into_created(ObjectType::Item),
            },
            self_values(&words),
        ],
        2,
    );
    const EVENTS: &[&str] = &[
        "ACTIONBAR_SLOT_CHANGED",
        "UNIT_INVENTORY_CHANGED",
        "UPDATE_INVENTORY_ALERTS",
        "UPDATE_INVENTORY_DURABILITY",
    ];
    // The visible entry 25 -> 26: slot 2 (the old entry) signals, then slot 1 (the new).
    let swap = rig.packets(vec![self_values(&[(visible(15), 26)])], 2);
    assert_eq!(
        pin(&swap, EVENTS, &[]),
        vec![
            "UPDATE_INVENTORY_DURABILITY",
            "ACTIONBAR_SLOT_CHANGED 2",
            "ACTIONBAR_SLOT_CHANGED 1",
            "UNIT_INVENTORY_CHANGED player",
        ]
    );
    // An enchant on the worn sword: the bar's update and the page's slot event, then the recompute.
    let enchant = rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: SWORD,
            fields: ObjectFields::from_pairs(&[(FIELD_ITEM_ENCHANTMENT_1_1, 1)]),
        }],
        2,
    );
    assert_eq!(
        pin(&enchant, EVENTS, &[]),
        vec![
            "ACTIONBAR_SLOT_CHANGED 2",
            "UNIT_INVENTORY_CHANGED player",
            "UPDATE_INVENTORY_DURABILITY",
        ]
    );
}

/// The world entry runs the bar's part (`0x5281b8` -> `0x5ac0e0`) ahead of the character page's alert recompute (`0x5281bd` -> `0x5eaf30` -> `0x5e90d0`), then the skill rebuild (`0x528226`).
#[test]
fn the_world_entry_runs_the_bar_ahead_of_the_inventory_alerts() {
    use benilla_protocol::field::FIELD_UNIT_BYTES_2;
    // Created in Battle Stance: no field watch runs, so the entry's bonus update finds the bar's offset moved.
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER, (FIELD_UNIT_BYTES_2, 17 << 24)]) else {
        return;
    };
    let seen = rig.take();
    assert_eq!(
        pin(
            &seen,
            &[
                "UPDATE_BONUS_ACTIONBAR",
                "UPDATE_INVENTORY_ALERTS",
                "UPDATE_INVENTORY_DURABILITY",
                "SKILL_LINES_CHANGED",
            ],
            &[]
        ),
        vec![
            "UPDATE_BONUS_ACTIONBAR",
            "UPDATE_INVENTORY_DURABILITY",
            "SKILL_LINES_CHANGED",
        ]
    );
}

/// `AbandonSkill` sends `CMSG_UNLEARN_SKILL` inside the call (`0x5ce368`); the line stays until the skill fields move.
#[test]
fn abandon_skill_sends_inside_the_call() {
    use benilla_protocol::field::{FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0};
    let Some(mut rig) = Rig::login(&[
        OBJECT_TYPE_PLAYER,
        (FIELD_UNIT_BYTES_0, 1 | 1 << 8 | 1 << 24),
        (SKILL, 43),
        (SKILL + 1, 100 | 400 << 16),
    ]) else {
        return;
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let lines = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<i64>("AbandonSkill(2) AbandonSkill(1) return GetNumSkillLines()")
    })
    .expect("a VM")
    .unwrap();
    let sent: Vec<u32> = rx
        .try_iter()
        .filter_map(|c| match c {
            benilla_session::net::ClientCommand::UnlearnSkill { skill_id } => Some(skill_id),
            _ => None,
        })
        .collect();
    assert_eq!(sent, vec![43, 0], "both sent before the chunk returned");
    assert_eq!(lines, 2, "the line waits for the server");
}

/// An auction house from the hello to its close, each event with the list verbs' answers at it and
/// each send at the call or frame that made it:
/// - the hello sets the auctioneer and fires `AUCTION_HOUSE_SHOW` (`0x59f142`); the stock window's
///   open asks the bidder list, then the owner list and the pending sales, inside that event;
/// - a browse page with a row's item record in flight signals nothing (`0x59e432`); the record's
///   callback sorts and signals (`0x59cb70`), the cached row first;
/// - the owner list waits for its pending sales too (`0x59e83e`), which signal it (`0x59ecb6`);
/// - `PlaceAuctionBid` sends inside its call (`0x59dcca`); its result shows its line
///   (`0x5a009f`), asks the bidder list (`0x5a00b9`), patches and signals the browse row
///   (`0x5a0195`) and plays the emote (`0x5a01d5`). The line itself shows after the signal,
///   through the chat feed;
/// - a bid on our own auction patches and signals the owner list (`0x5a08d4`);
/// - `CloseAuctionHouse` fires `AUCTION_HOUSE_CLOSED` (`0x59f16a`); the stock listener's hide runs
///   `CloseAuctionHouse` inside it, whose second event and, from the auctioneer's interact-target
///   clear (`0x59f189` -> `0x51304a`), third come with the house still open; the observer sees the
///   first last, the house emptied (`0x59f198`), all inside the call.
#[test]
fn an_auction_house_fires_from_its_handlers_with_the_lists_read_at_the_call() {
    use benilla_protocol::field::FIELD_PLAYER_FIELD_COINAGE;
    use benilla_protocol::messages::{
        auction_action, auction_error, AuctionCommandTail, AuctionListEntry, AuctionListPage,
        AuctionOwnerNotification,
    };
    const AUCTIONEER: u64 = 0xF130_0000_0000_0888;
    const SELLER: u64 = 0x0000_0000_0000_0777;
    const GEM: u32 = 0xA_3001;
    const LATE: u32 = 0xA_3002;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let template = |entry: u32, name: &str| SessionEvent::ItemTemplate {
        entry,
        info: Some(Box::new(crate::items::test_template(name))),
    };
    let sends = |rx: &crossbeam_channel::Receiver<benilla_session::net::ClientCommand>| {
        rx.try_iter()
            .map(|c| format!("{c:?}"))
            .filter(|c| c.starts_with("Auction") || c.starts_with("Emote"))
            .collect::<Vec<_>>()
    };
    rig.packets(
        vec![
            template(GEM, "Charz Gem"),
            self_values(&[(FIELD_PLAYER_FIELD_COINAGE, 1_000_000)]),
        ],
        2,
    );
    const EVENTS: &[&str] = &[
        "AUCTION_HOUSE_SHOW",
        "AUCTION_HOUSE_CLOSED",
        "AUCTION_ITEM_LIST_UPDATE",
        "AUCTION_OWNED_LIST_UPDATE",
        "AUCTION_BIDDER_LIST_UPDATE",
        "NEW_AUCTION_UPDATE",
        "CHAT_MSG_SYSTEM",
        "UI_ERROR_MESSAGE",
        "UI_INFO_MESSAGE",
    ];
    const VERBS: &[&str] = &["aucn", "auc1", "auc1bid", "aucown", "canq"];
    let row = |auction_id: u32, item_entry: u32, owner_guid: u64| AuctionListEntry {
        auction_id,
        item_entry,
        count: 1,
        start_bid: 100,
        owner_guid,
        time_left_ms: 3_600_000,
        ..Default::default()
    };
    let page = |auctions: Vec<AuctionListEntry>| AuctionListPage {
        total_count: auctions.len() as u32,
        auctions,
        query_delay_ms: Some(0),
    };
    let call = |rig: &mut Rig, chunk: &str| {
        super::live::with_live_world(rig.app.world_mut(), |s| s.run(chunk))
            .expect("a VM")
            .expect("the chunk runs");
    };
    let open = rig.packets(
        vec![SessionEvent::AuctionHello {
            auctioneer: AUCTIONEER,
            house_id: 1,
            enabled: true,
        }],
        3,
    );
    let open_sends = sends(&rx);
    let list = rig.packets(
        vec![SessionEvent::AuctionListResult(page(vec![
            row(1, LATE, SELLER),
            row(2, GEM, SELLER),
        ]))],
        3,
    );
    let late = rig.packets(vec![template(LATE, "Charz Late")], 3);
    let owned = rig.packets(
        vec![SessionEvent::AuctionOwnerListResult(page(vec![row(
            5, GEM, ME,
        )]))],
        3,
    );
    let sales = rig.packets(
        vec![SessionEvent::AuctionPendingSales { sales: Vec::new() }],
        3,
    );
    let _ = sends(&rx);
    call(&mut rig, "PlaceAuctionBid('list', 1, 150)");
    let bid_in_call = sends(&rx);
    rig.run(3);
    let bid_later = sends(&rx);
    rig.take();
    let placed = rig.packets(
        vec![SessionEvent::AuctionCommandResult {
            auction_id: 2,
            action: auction_action::BID_PLACED,
            error: auction_error::OK,
            tail: AuctionCommandTail::BidPlaced { new_min_outbid: 10 },
        }],
        3,
    );
    let placed_sends = sends(&rx);
    let outbid = rig.packets(
        vec![SessionEvent::AuctionOwnerNotification(
            AuctionOwnerNotification {
                auction_id: 5,
                bid: 300,
                out_bid: 15,
                bidder_guid: 0x999,
                item_entry: GEM,
                random_property_id: 0,
                mail_delay: 0.0,
            },
        )],
        3,
    );
    rig.take();
    // The events the observer logged before the call returned.
    let closed_in_call: Vec<String> = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<Vec<String>>(
            "local before = #(CHARZ_LOG or {}) CloseAuctionHouse() local t = {} \
             for i = before + 1, #(CHARZ_LOG or {}) do \
               local e = CHARZ_LOG[i]:match('^([^\t]*)') \
               if e:find('AUCTION', 1, true) then t[#t + 1] = e end end \
             return t",
        )
    })
    .expect("a VM")
    .expect("the close runs");
    rig.run(3);
    let closed = rig.take();
    let got: Vec<Vec<String>> = [open, list, late, owned, sales, placed, outbid, closed]
        .iter()
        .map(|seen| pin(seen, EVENTS, VERBS))
        .collect();
    let at = |event: &str, verbs: &str| format!("{event} | {verbs}");
    let none = "aucn=0/0 auc1=nil auc1bid=0 aucown=0/0 canq=1";
    let browse = "aucn=2/2 auc1=Charz Gem auc1bid=0 aucown=0/0 canq=1";
    let owned = "aucn=2/2 auc1=Charz Gem auc1bid=0 aucown=1/1 canq=1";
    let bid = "aucn=2/2 auc1=Charz Gem auc1bid=150 aucown=1/1 canq=1";
    assert_eq!(
        got,
        vec![
            vec![at("AUCTION_HOUSE_SHOW", none)],
            Vec::new(),
            vec![at("AUCTION_ITEM_LIST_UPDATE", browse)],
            Vec::new(),
            vec![at("AUCTION_OWNED_LIST_UPDATE", owned)],
            // The bid's line is added inside the handler (`0x5a009f`), its listener reading the row
            // before the bid's write (`0x5a0112`, `0x5a0121`) and its update (`0x5a0195`).
            vec![
                at("CHAT_MSG_SYSTEM Bid accepted.      0 0  0 1  0", owned),
                at("AUCTION_ITEM_LIST_UPDATE", bid),
            ],
            vec![at("AUCTION_OWNED_LIST_UPDATE", bid)],
            vec![
                at("AUCTION_HOUSE_CLOSED", bid),
                at("AUCTION_HOUSE_CLOSED", bid),
                at("AUCTION_HOUSE_CLOSED", none),
            ],
        ]
    );
    assert_eq!(
        closed_in_call,
        vec!["AUCTION_HOUSE_CLOSED"; 3],
        "the close's events fire inside its call"
    );
    let to = AUCTIONEER;
    assert_eq!(
        vec![open_sends, bid_in_call, bid_later, placed_sends],
        vec![
            vec![
                format!(
                    "AuctionListBidderItems {{ auctioneer: {to}, list_from: 0, auction_ids: [] }}"
                ),
                format!("AuctionListOwnerItems {{ auctioneer: {to}, list_from: 0 }}"),
                format!("AuctionListPendingSales {{ auctioneer: {to} }}"),
            ],
            vec![format!(
                "AuctionPlaceBid {{ auctioneer: {to}, auction_id: 2, price: 150 }}"
            )],
            Vec::new(),
            vec![
                format!(
                    "AuctionListBidderItems {{ auctioneer: {to}, list_from: 0, auction_ids: [] }}"
                ),
                "Emote { emote_id: 3 }".to_string(),
            ],
        ]
    );
}

/// The known-titles watches fire `KNOWN_TITLES_UPDATE` with `"player"` from the values handler,
/// once per moved u64 field (registered once per u64 at `0x6e53cf`, the event at `0x6cdde1`), with
/// the whole update applied; a chosen-title update has no such watch. A handler of the event reads
/// the title fields at its packet's step: a later packet in the same frame is not yet applied.
#[test]
fn known_titles_watches_fire_per_field_with_the_fields_read_at_the_call() {
    use benilla_protocol::field::{FIELD_PLAYER_CHOSEN_TITLE, FIELD_PLAYER_KNOWN_TITLES};
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER, (FIELD_PLAYER_KNOWN_TITLES, 1 << 1)])
    else {
        return;
    };
    const VERBS: &[&str] = &["titlecur", "known1", "known70"];
    let lines = |seen: &[Seen]| pin(seen, &["KNOWN_TITLES_UPDATE"], VERBS);
    let rows: i64 = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<i64>("return GetNumTitles()")
    })
    .expect("a VM")
    .unwrap();
    assert!(rows > 100, "CharTitles.dbc's row count plus 1: {rows}");
    assert_eq!(
        rig.live_now()
            .line(&["titlecur", "known1", "known70", "titlename"]),
        "NOW | titlecur=0 known1=1 known70=0 titlename=Private "
    );
    // Both halves of the first u64 and the low half of the second: two watches, one each.
    let both = rig.packets(
        vec![self_values(&[
            (FIELD_PLAYER_KNOWN_TITLES, 1 << 1 | 1 << 5),
            (FIELD_PLAYER_KNOWN_TITLES + 1, 1),
            (FIELD_PLAYER_KNOWN_TITLES + 2, 1 << 6),
        ])],
        2,
    );
    let chosen = rig.packets(vec![self_values(&[(FIELD_PLAYER_CHOSEN_TITLE, 1)])], 2);
    // The known update ahead of a chosen-title update in one frame, then behind one.
    let known_first = rig.packets(
        vec![
            self_values(&[(FIELD_PLAYER_KNOWN_TITLES + 2, 0)]),
            self_values(&[(FIELD_PLAYER_CHOSEN_TITLE, 0)]),
        ],
        2,
    );
    let chosen_first = rig.packets(
        vec![
            self_values(&[(FIELD_PLAYER_CHOSEN_TITLE, 1)]),
            self_values(&[(FIELD_PLAYER_KNOWN_TITLES + 2, 1 << 6)]),
        ],
        2,
    );
    assert_eq!(
        lines(&both),
        vec![
            "KNOWN_TITLES_UPDATE player | titlecur=0 known1=1 known70=1",
            "KNOWN_TITLES_UPDATE player | titlecur=0 known1=1 known70=1",
        ]
    );
    assert!(lines(&chosen).is_empty(), "{chosen:?}");
    assert_eq!(
        lines(&known_first),
        vec!["KNOWN_TITLES_UPDATE player | titlecur=1 known1=1 known70=0"],
        "the chosen title's packet is not yet applied"
    );
    assert_eq!(
        lines(&chosen_first),
        vec!["KNOWN_TITLES_UPDATE player | titlecur=1 known1=1 known70=1"]
    );
    assert_eq!(
        rig.live_now().line(VERBS),
        "NOW | titlecur=1 known1=1 known70=1"
    );
    // The high half of the first u64 alone: its watch fires once, the new bit read at the call.
    let high = rig.packets(
        vec![self_values(&[(FIELD_PLAYER_KNOWN_TITLES + 1, 1 | 1 << 8)])],
        2,
    );
    assert_eq!(
        pin(&high, &["KNOWN_TITLES_UPDATE"], &["known40"]),
        vec!["KNOWN_TITLES_UPDATE player | known40=1"]
    );
}

/// `SetCurrentTitle` (`0x522e30`) sends `CMSG_SET_TITLE` with the mask inside the call (`0x522efb`),
/// "None" as -1, before the calling chunk goes on; the chosen title moves only when the server's
/// field update lands.
#[test]
fn set_current_title_sends_inside_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let sends = |rx: &crossbeam_channel::Receiver<benilla_session::net::ClientCommand>| {
        rx.try_iter()
            .filter_map(|c| match c {
                benilla_session::net::ClientCommand::SetTitle { mask_id } => Some(mask_id),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let cur = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<i64>("SetCurrentTitle(1) SetCurrentTitle(-1.7) return GetCurrentTitle()")
    })
    .expect("a VM")
    .unwrap();
    assert_eq!(
        sends(&rx),
        vec![1, -1],
        "both sent before the chunk returned"
    );
    assert_eq!(cur, 0, "the field waits for the server");
}

// ── Chat lines: the chat add in its caller's turn (#1283) ────────────────────────────────────────

/// A spoken `SAY` line from `guid`.
fn say_from(guid: u64, text: &str) -> SessionEvent {
    SessionEvent::Chat(benilla_protocol::messages::ChatMessage {
        chat_type: benilla_protocol::messages::CHAT_MSG_SAY,
        language: 0,
        sender_guid: guid,
        target_guid: 0,
        sender_name: None,
        receiver_name: None,
        channel: None,
        text: text.into(),
        chat_tag: 0,
        achievement: 0,
        wire_type: 0,
        sender_word: 0,
        gm: false,
    })
}

/// A closed house's answer (`MSG_AUCTION_HELLO`), whose handler raises `AUCTION_HOUSE_DISABLED`
/// itself: the marker the chat lines are ordered against.
fn closed_house() -> SessionEvent {
    SessionEvent::AuctionHello {
        auctioneer: 0x77,
        house_id: 1,
        enabled: false,
    }
}

/// The observer's `CHAT_MSG_SAY` (text and sender), `TIME_PLAYED_MSG` (its two numbers) and
/// `AUCTION_HOUSE_DISABLED` (as `|`), in the order they fired.
fn chat_order(seen: &[Seen]) -> Vec<String> {
    seen.iter()
        .filter_map(|s| match s.event.as_str() {
            "CHAT_MSG_SAY" | "TIME_PLAYED_MSG" => Some(format!(
                "{} {}",
                s.event,
                s.args.split(' ').take(2).collect::<Vec<_>>().join(" ")
            )),
            "AUCTION_HOUSE_DISABLED" => Some("|".to_string()),
            _ => None,
        })
        .collect()
}

/// `SMSG_MESSAGECHAT` adds its line in the handler (`0x509dd0`), between the events of the packets
/// around it: a sender not cached holds the line (`0x509f92` -> `0x50ad82`) and its name is asked
/// once (`0x509e51`); the answer's callback adds it in the answer's handler (`0x503c80`,
/// `0x503edb`), in whichever order the two packets come; a cached sender's line fires in its own.
#[test]
fn a_spoken_line_fires_in_its_handler_or_at_its_names_answer() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    const ANN: u64 = 0x31;
    const BOB: u64 = 0x32;
    // The line before its answer: held, then added at the answer, before the next handler.
    let seen = rig.packets(
        vec![
            closed_house(),
            say_from(ANN, "hello"),
            closed_house(),
            name_answer(ANN, "Ann"),
            closed_house(),
        ],
        1,
    );
    assert_eq!(
        chat_order(&seen),
        ["|", "|", "CHAT_MSG_SAY hello Ann", "|"],
        "the held line fires inside its name answer's handler"
    );
    let asks = rx
        .try_iter()
        .filter(|c| {
            matches!(
                c,
                benilla_session::net::ClientCommand::NameQuery { guid: ANN }
            )
        })
        .count();
    assert_eq!(asks, 1, "the add asks the name once, with its callback");
    // The answer before the line: the line finds the name and fires in its own handler.
    let seen = rig.packets(
        vec![
            name_answer(BOB, "Bob"),
            closed_house(),
            say_from(BOB, "hi"),
            closed_house(),
        ],
        1,
    );
    assert_eq!(chat_order(&seen), ["|", "CHAT_MSG_SAY hi Bob", "|"]);
    // A name cached frames before: the same.
    let seen = rig.packets(
        vec![closed_house(), say_from(ANN, "again"), closed_house()],
        1,
    );
    assert_eq!(chat_order(&seen), ["|", "CHAT_MSG_SAY again Ann", "|"]);
}

/// `SMSG_PLAYED_TIME`'s handler (`0x401390`) raises `TIME_PLAYED_MSG(total, level)` itself
/// (`0x401463`), for a shown answer alone (`0x4013f6`), between the events of the packets around it.
#[test]
fn played_time_fires_from_its_handler_for_a_shown_answer_only() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let answer = |show| SessionEvent::PlayedTime {
        total: 360_000,
        level: 7_200,
        show,
    };
    let seen = rig.packets(
        vec![answer(false), closed_house(), answer(true), closed_house()],
        1,
    );
    assert_eq!(chat_order(&seen), ["|", "TIME_PLAYED_MSG 360000 7200", "|"]);
}

/// `RequestTimePlayed` (`0x515880`) sends `CMSG_PLAYED_TIME` inside the call (`0x5158c1`), asking for
/// a shown answer, before the calling chunk goes on.
#[test]
fn request_time_played_sends_inside_the_call() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("RequestTimePlayed() RequestTimePlayed()").unwrap();
    })
    .expect("a VM");
    let sent = rx
        .try_iter()
        .filter(|c| {
            matches!(
                c,
                benilla_session::net::ClientCommand::PlayedTime { show: true }
            )
        })
        .count();
    assert_eq!(sent, 2, "each call sends before the chunk returns");
}

/// `SMSG_SERVER_MESSAGE` adds its `CHAT_MSG_SYSTEM` line in its handler (`0x50c980`), in wire order
/// with the packets around it.
#[test]
fn a_server_message_adds_its_line_in_its_handler() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let seen = rig.packets(
        vec![
            SessionEvent::PlayedTime {
                total: 1,
                level: 1,
                show: true,
            },
            SessionEvent::ServerMessage {
                message_type: 3,
                text: "charz".into(),
            },
            SessionEvent::PlayedTime {
                total: 2,
                level: 2,
                show: true,
            },
        ],
        1,
    );
    let order: Vec<&str> = seen
        .iter()
        .filter(|s| s.event == "TIME_PLAYED_MSG" || s.event == "CHAT_MSG_SYSTEM")
        .map(|s| s.event.as_str())
        .collect();
    assert_eq!(
        order,
        ["TIME_PLAYED_MSG", "CHAT_MSG_SYSTEM", "TIME_PLAYED_MSG"],
        "the broadcast's line between the two answers' events"
    );
    let line = seen
        .iter()
        .find(|s| s.event == "CHAT_MSG_SYSTEM")
        .map(|s| s.args.clone())
        .unwrap_or_default();
    assert!(line.contains("charz"), "{line}");
}

/// The two defense broadcasts (`0x50c3c0`, `0x50c850`) add their `CHAT_MSG_CHANNEL` lines in their
/// handlers, against the slots and zone as they stand at the packet: a joined LocalDefense hears
/// each between the answers around it, and a renamed or suspended one (`0x50c45e`, `0x50c8d6`)
/// hears nothing.
#[test]
fn a_defense_broadcast_adds_its_channel_line_in_its_handler() {
    use crate::windows::chat::edit::{ChannelSlot, ChannelState};
    use benilla_ui::frames::chat::edit::SlotState;
    const ELWYNN: u32 = 12;
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let played = |n| SessionEvent::PlayedTime {
        total: n,
        level: n,
        show: true,
    };
    let order = |seen: &[Seen]| -> Vec<String> {
        seen.iter()
            .filter(|s| s.event == "TIME_PLAYED_MSG" || s.event == "CHAT_MSG_CHANNEL")
            .map(|s| s.event.clone())
            .collect()
    };
    let slot = |rig: &mut Rig, state: SlotState| {
        let w = rig.app.world_mut();
        w.insert_resource(benilla_world::terrain_stream::CurrentArea(Some(ELWYNN)));
        let mut channels = w.resource_mut::<ChannelState>();
        let mut s = ChannelSlot::joined("LocalDefense - Elwynn Forest");
        s.state = state;
        channels.joined = vec![Some(s)];
    };
    let burst = || {
        vec![
            played(1),
            SessionEvent::DefenseMessage {
                zone_id: ELWYNN,
                text: "charz defense".into(),
            },
            played(2),
            SessionEvent::ZoneUnderAttack { area_id: ELWYNN },
            played(3),
        ]
    };

    slot(&mut rig, SlotState::Joined);
    let seen = rig.packets(burst(), 1);
    assert_eq!(
        order(&seen),
        [
            "TIME_PLAYED_MSG",
            "CHAT_MSG_CHANNEL",
            "TIME_PLAYED_MSG",
            "CHAT_MSG_CHANNEL",
            "TIME_PLAYED_MSG"
        ],
        "each broadcast's line between the answers around it"
    );
    let lines: Vec<String> = seen
        .iter()
        .filter(|s| s.event == "CHAT_MSG_CHANNEL")
        .map(|s| s.args.clone())
        .collect();
    assert!(lines[0].contains("charz defense"), "{lines:?}");
    assert!(lines[1].contains("Elwynn Forest"), "{lines:?}");
    assert!(
        lines.iter().all(|l| l.contains("LocalDefense")),
        "{lines:?}"
    );

    for state in [SlotState::Renamed, SlotState::Suspended] {
        slot(&mut rig, state);
        let seen = rig.packets(burst(), 1);
        assert_eq!(
            order(&seen),
            ["TIME_PLAYED_MSG", "TIME_PLAYED_MSG", "TIME_PLAYED_MSG"],
            "a {state:?} slot hears neither broadcast"
        );
    }
}

/// A reload keeps the skill list: the UI shutdown leaves it (`0x52b03e` -> `0x528f00`) and only the
/// game shutdown frees it (`0x5291c2` -> `0x5cd3a0`), so the reloaded files read the folded list at
/// `VARIABLES_LOADED`, `PLAYER_LOGIN` and `PLAYER_ENTERING_WORLD` (`0x5281a6`), and the world
/// entry's rebuild after it (`0x528226` -> `0x5cd9b0`) re-expands every group (`0x5cd9e1`).
#[test]
fn a_reload_reads_the_skill_list_until_the_world_entrys_rebuild() {
    use benilla_protocol::field::{FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0};
    // A human warrior with Swords (43) at 100 of 400.
    let Some(mut rig) = Rig::login(&[
        OBJECT_TYPE_PLAYER,
        (FIELD_UNIT_BYTES_0, 1 | 1 << 8 | 1 << 24),
        (SKILL, 43),
        (SKILL + 1, 100 | 400 << 16),
    ]) else {
        return;
    };
    const VERBS: &[&str] = &["skills", "skill2"];
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("CollapseSkillHeader(1)"))
        .expect("a VM")
        .unwrap();
    rig.run(1);
    rig.take();
    assert_eq!(
        rig.live_now().line(VERBS),
        "NOW | skills=1 skill2=100",
        "the fold hides Swords"
    );
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    let reload = rig.take();
    assert_eq!(
        pin(
            &reload,
            &[
                "VARIABLES_LOADED",
                "PLAYER_LOGIN",
                "PLAYER_ENTERING_WORLD",
                "SKILL_LINES_CHANGED"
            ],
            VERBS
        ),
        vec![
            "VARIABLES_LOADED | skills=1 skill2=100",
            "PLAYER_LOGIN | skills=1 skill2=100",
            "PLAYER_ENTERING_WORLD | skills=1 skill2=100",
            "SKILL_LINES_CHANGED | skills=2 skill2=100",
        ]
    );
}

/// `GetSpellLink`'s trade link reads the active player at the call (`0x5db120`-`0x5db134`): a stat listener ahead of the rebuild (`0x6da509` before `0x6da531`) reads the new rank, and a line the player lacks reads slot -1 (`0x6dc222`): `PLAYER_XP`'s halves, plus `PLAYER_NEXT_LEVEL_XP`'s high half when positive.
#[test]
fn the_trade_link_reads_the_rank_at_the_call() {
    use benilla_protocol::field::{
        FIELD_PLAYER_CHARACTER_POINTS2, FIELD_PLAYER_NEXT_LEVEL_XP,
        FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_PLAYER_XP, FIELD_UNIT_BYTES_0,
    };
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    // A human warrior with Tailoring (197) at 100 of 150, +5 permanent, two free professions (slot 128,
    // never read), and slot -1's words: 1234 | 3 << 16 experience, 4 << 16 to the next level.
    let Some(mut rig) = Rig::login(&[
        OBJECT_TYPE_PLAYER,
        (FIELD_UNIT_BYTES_0, 1 | 1 << 8 | 1 << 24),
        (SKILL, 197),
        (SKILL + 1, pair(100, 150)),
        (SKILL + 2, pair(0, 5)),
        (FIELD_PLAYER_CHARACTER_POINTS2, 2),
        (FIELD_PLAYER_XP, pair(1234, 3)),
        (FIELD_PLAYER_NEXT_LEVEL_XP, pair(0, 4)),
    ]) else {
        return;
    };
    const VERBS: &[&str] = &["tailor", "alch"];
    assert_eq!(
        rig.live_now().line(VERBS),
        "NOW | tailor=105:155 alch=1238:7"
    );
    let value = rig.packets(vec![self_values(&[(SKILL + 1, pair(101, 150))])], 2);
    assert_eq!(
        pin(&value, &["UNIT_ATTACK", "SKILL_LINES_CHANGED"], &["tailor"]),
        vec![
            "UNIT_ATTACK player | tailor=106:155",
            "SKILL_LINES_CHANGED | tailor=106:155",
        ]
    );
}

/// Our character's first talent tab's first talent, as the install's tabs order them for `race`
/// and `class` (`0x5c64d0`).
fn first_talent(race: u8, class: u8) -> u32 {
    let data = benilla_formats::wow_data().expect("install");
    let mut chain = benilla_formats::open_chain(&data).unwrap();
    let catalog = benilla_formats::load_talent_catalog(&mut chain).unwrap();
    catalog.talents_in_tab(catalog.tabs_for_class(race, class)[0].id)[0].id
}

/// A player talent body: `unspent`, the active group, and per group its `(talentId, rank)`s.
fn talents_info(unspent: u32, active: u8, groups: &[&[(u32, u8)]]) -> SessionEvent {
    use benilla_protocol::messages::{LearnedTalent, TalentGroupInfo, TalentsInfo};
    SessionEvent::TalentsInfo(TalentsInfo::Player {
        unspent,
        active_group: active,
        groups: groups
            .iter()
            .map(|g| TalentGroupInfo {
                talents: g
                    .iter()
                    .map(|&(talent_id, rank)| LearnedTalent { talent_id, rank })
                    .collect(),
                glyphs: Vec::new(),
            })
            .collect(),
    })
}

/// A human mage (`UNIT_FIELD_BYTES_0` race 1, class 8) with three talent points.
const MAGE: [(u16, u32); 3] = [
    OBJECT_TYPE_PLAYER,
    (benilla_protocol::field::FIELD_UNIT_BYTES_0, 1 | 8 << 8),
    (benilla_protocol::field::FIELD_PLAYER_CHARACTER_POINTS1, 3),
];

const TALENT_VERBS: &[&str] = &[
    "ttabs",
    "tgroups",
    "tactive",
    "tunspent",
    "tunspent2",
    "trank11",
    "tspent1",
    "cp",
];

/// `SMSG_TALENTS_INFO` (`0x6cd770` -> `0x5c9e50`) replaces the groups whole and raises
/// `PLAYER_TALENT_UPDATE` from the handler (`0x5c9eca`), then `ACTIVE_TALENT_GROUP_CHANGED(new, old)`
/// only when the active group moved (`0x5c9efb`), each reading the groups the packet named at its
/// step: the tabs the world entry built (`0x528235` -> `0x5c9d50`), the inactive group's unspent the
/// total less its own spent (`0x5c9ca0`).
#[test]
fn talent_packets_raise_their_events_with_the_groups_read_at_the_step() {
    let Some(mut rig) = Rig::login(&MAGE) else {
        return;
    };
    let first = first_talent(1, 8);
    let lines = |seen: &[Seen]| {
        pin(
            seen,
            &["PLAYER_TALENT_UPDATE", "ACTIVE_TALENT_GROUP_CHANGED"],
            TALENT_VERBS,
        )
    };
    assert_eq!(
        rig.live_now().line(TALENT_VERBS),
        "NOW | ttabs=3 tgroups=0 tactive=1 tunspent=0 tunspent2=0 trank11=0 tspent1=0 cp=3/0",
        "the world entry built the tabs; no group before the packet"
    );
    let two = rig.packets(vec![talents_info(3, 0, &[&[(first, 1)], &[]])], 2);
    assert_eq!(
        lines(&two),
        vec!["PLAYER_TALENT_UPDATE | ttabs=3 tgroups=2 tactive=1 tunspent=3 tunspent2=5 trank11=2 tspent1=2 cp=3/0"],
        "the active group stays 0: no group-change event"
    );
    // The switch to group 2, then two packets in one frame: each handler's events read its own
    // packet, not the frame's last.
    let switch = rig.packets(vec![talents_info(5, 1, &[&[(first, 1)], &[]])], 2);
    assert_eq!(
        lines(&switch),
        vec![
            "PLAYER_TALENT_UPDATE | ttabs=3 tgroups=2 tactive=2 tunspent=5 tunspent2=5 trank11=0 tspent1=0 cp=3/0",
            "ACTIVE_TALENT_GROUP_CHANGED 2 1 | ttabs=3 tgroups=2 tactive=2 tunspent=5 tunspent2=5 trank11=0 tspent1=0 cp=3/0",
        ]
    );
    let both = rig.packets(
        vec![
            talents_info(3, 0, &[&[(first, 1)], &[]]),
            talents_info(2, 0, &[&[(first, 1)], &[]]),
        ],
        2,
    );
    assert_eq!(
        lines(&both),
        vec![
            "PLAYER_TALENT_UPDATE | ttabs=3 tgroups=2 tactive=1 tunspent=3 tunspent2=5 trank11=2 tspent1=2 cp=3/0",
            "ACTIVE_TALENT_GROUP_CHANGED 1 2 | ttabs=3 tgroups=2 tactive=1 tunspent=3 tunspent2=5 trank11=2 tspent1=2 cp=3/0",
            "PLAYER_TALENT_UPDATE | ttabs=3 tgroups=2 tactive=1 tunspent=2 tunspent2=4 trank11=2 tspent1=2 cp=3/0",
        ]
    );
    // No group at all: the new side reads 0 (`0x5c9ecf`).
    let none = rig.packets(vec![talents_info(0, 1, &[])], 2);
    assert_eq!(
        pin(&none, &["ACTIVE_TALENT_GROUP_CHANGED"], &["tgroups"]),
        vec!["ACTIVE_TALENT_GROUP_CHANGED 0 1 | tgroups=0"]
    );
}

/// `CHARACTER_POINTS_CHANGED` is our character points' field watch (`0x5e8470` registers one
/// 8-byte handler, `0x5e8330` raises it): the points now less the old ones, signed, read at the
/// values handler's step; the talent packet's events read the field as its own step finds it. Both
/// orders in one frame.
#[test]
fn the_points_watch_and_the_talent_packet_read_each_others_state_at_their_step() {
    use benilla_protocol::field::{FIELD_PLAYER_CHARACTER_POINTS1, FIELD_PLAYER_CHARACTER_POINTS2};
    let Some(mut rig) = Rig::login(&MAGE) else {
        return;
    };
    let first = first_talent(1, 8);
    rig.packets(vec![talents_info(3, 0, &[&[]])], 2);
    let events = &["CHARACTER_POINTS_CHANGED", "PLAYER_TALENT_UPDATE"];
    let verbs = &["cp", "tunspent", "trank11"];
    let points_first = rig.packets(
        vec![
            self_values(&[(FIELD_PLAYER_CHARACTER_POINTS1, 2)]),
            talents_info(2, 0, &[&[(first, 0)]]),
        ],
        2,
    );
    assert_eq!(
        pin(&points_first, events, verbs),
        vec![
            "CHARACTER_POINTS_CHANGED -1 0 | cp=2/0 tunspent=3 trank11=0",
            "PLAYER_TALENT_UPDATE | cp=2/0 tunspent=2 trank11=1",
        ]
    );
    let packet_first = rig.packets(
        vec![
            talents_info(1, 0, &[&[(first, 1)]]),
            self_values(&[
                (FIELD_PLAYER_CHARACTER_POINTS1, 1),
                (FIELD_PLAYER_CHARACTER_POINTS2, 2),
            ]),
        ],
        2,
    );
    assert_eq!(
        pin(&packet_first, events, verbs),
        vec![
            "PLAYER_TALENT_UPDATE | cp=2/0 tunspent=1 trank11=2",
            "CHARACTER_POINTS_CHANGED -1 2 | cp=1/2 tunspent=1 trank11=2",
        ],
        "one watch over both fields: one event"
    );
    let same = rig.packets(vec![self_values(&[(FIELD_PLAYER_CHARACTER_POINTS1, 1)])], 2);
    assert!(
        pin(&same, events, verbs).is_empty(),
        "an unmoved field raises nothing"
    );
}

/// `LearnTalent` (`0x5c80e0`) sends `CMSG_LEARN_TALENT` with the next 0-based rank inside the call
/// (`0x5c8288`), and the preview verbs move the preview and raise `PREVIEW_TALENT_POINTS_CHANGED`
/// inside theirs (`0x5c9590`), which `LearnPreviewTalents` sends (`0x5c6a10`); the rank moves only
/// when the server's packet lands, which resets the preview (`0x5c9310`).
#[test]
fn the_learn_verbs_send_inside_the_call() {
    let Some(mut rig) = Rig::login(&MAGE) else {
        return;
    };
    let first = first_talent(1, 8);
    rig.packets(vec![talents_info(3, 0, &[&[(first, 0)]])], 2);
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let sends = |rx: &crossbeam_channel::Receiver<benilla_session::net::ClientCommand>| {
        rx.try_iter()
            .filter_map(|c| match c {
                benilla_session::net::ClientCommand::LearnTalent { talent_id, rank } => {
                    Some(format!("learn {talent_id}:{rank}"))
                }
                benilla_session::net::ClientCommand::LearnPreviewTalents { talents } => {
                    Some(format!("preview {talents:?}"))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let rank = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<i64>("LearnTalent(1, 1) return (select(5, GetTalentInfo(1, 1)))")
    })
    .expect("a VM")
    .unwrap();
    assert_eq!(sends(&rx), vec![format!("learn {first}:1")]);
    assert_eq!(rank, 1, "the rank waits for the server");
    rig.take();
    let preview = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<i64>(
            "AddPreviewTalentPoints(1, 1, 1) LearnPreviewTalents() \
             return GetGroupPreviewTalentPointsSpent()",
        )
    })
    .expect("a VM")
    .unwrap();
    assert_eq!(preview, 1);
    assert_eq!(sends(&rx), vec![format!("preview [({first}, 1)]")]);
    rig.run(1);
    let seen = rig.take();
    assert_eq!(
        pin(&seen, &["PREVIEW_TALENT_POINTS_CHANGED"], &["tpreview"]),
        vec!["PREVIEW_TALENT_POINTS_CHANGED 1 1 1 1 | tpreview=1"]
    );
    let landed = rig.packets(vec![talents_info(2, 0, &[&[(first, 1)]])], 2);
    assert_eq!(
        pin(&landed, &["PLAYER_TALENT_UPDATE"], &["trank11", "tpreview"]),
        vec!["PLAYER_TALENT_UPDATE | trank11=2 tpreview=0"]
    );
}

/// The pet setter lays the family's tree (`0x5d6aa0` -> `0x5c9df0`), and the pet body
/// (`0x6cd78e` -> `0x5c9f10`) raises `PET_TALENT_UPDATE` with its group read (`0x5c9f50`); the pet's
/// leave empties both (`0x5d6ab6`).
#[test]
fn the_pet_talent_packet_raises_pet_talent_update_over_the_familys_tree() {
    use benilla_protocol::field::FIELD_UNIT_BYTES_0;
    use benilla_protocol::messages::{LearnedTalent, TalentsInfo};
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER, (FIELD_UNIT_BYTES_0, 1 | 3 << 8)]) else {
        return;
    };
    let verbs = &["petgroups", "petunspent"];
    let pet_body = |unspent| {
        SessionEvent::TalentsInfo(TalentsInfo::Pet {
            unspent,
            talents: vec![LearnedTalent {
                talent_id: 0,
                rank: 0,
            }],
        })
    };
    let early = rig.packets(vec![pet_body(4)], 2);
    assert_eq!(
        pin(&early, &["PET_TALENT_UPDATE"], verbs),
        vec!["PET_TALENT_UPDATE | petgroups=0 petunspent=0"],
        "no family: no tree, no group"
    );
    rig.packets(
        vec![
            hunter_pet(1_000_000, 4200),
            self_values(&[
                (FIELD_UNIT_SUMMON, PET as u32),
                (FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            ]),
            SessionEvent::PetSpells(Box::new(benilla_protocol::messages::PetSpells {
                pet_guid: PET,
                family: 1,
                ..Default::default()
            })),
        ],
        3,
    );
    let seen = rig.packets(vec![pet_body(5)], 2);
    assert_eq!(
        pin(&seen, &["PET_TALENT_UPDATE"], verbs),
        vec!["PET_TALENT_UPDATE | petgroups=1 petunspent=5"]
    );
    let gone = rig.packets(vec![SessionEvent::PetSpells(Box::default())], 2);
    assert_eq!(
        pin(&gone, &["UNIT_PET"], verbs),
        vec!["UNIT_PET player | petgroups=0 petunspent=0"],
        "the setter empties the tree ahead of UNIT_PET"
    );
}

/// The inspect target set (`0x5e76f2` -> `0x5c9f70`) builds the inspected class's tabs for a held
/// player, and `SMSG_INSPECT_TALENT` for that target alone (`0x6ce0da`) reads its groups
/// (`0x6ce0ee`) and raises `INSPECT_TALENT_READY` (`0x6ce0fa`); a packet for another guid raises
/// nothing and keeps the groups.
#[test]
fn the_inspect_talent_packet_raises_inspect_talent_ready_for_the_target_alone() {
    use benilla_protocol::field::FIELD_UNIT_BYTES_0;
    use benilla_protocol::messages::{LearnedTalent, TalentGroupInfo, TalentsInfo};
    use benilla_ui::script::LiveState;
    const OTHER: u64 = 0x21;
    let Some(mut rig) = Rig::login(&MAGE) else {
        return;
    };
    // A human paladin in view.
    rig.packets(
        vec![SessionEvent::ObjectCreate {
            guid: OTHER,
            kind: EntityKind::Player,
            display_id: None,
            position: [-8950.0, -132.0, 83.5],
            orientation: 0.0,
            scale: 1.0,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            vehicle: None,
            attack_target: None,
            spawned: false,
            fields: ObjectFields::from_pairs(&[
                OBJECT_TYPE_PLAYER,
                (FIELD_UNIT_HEALTH, 100),
                (FIELD_UNIT_MAXHEALTH, 100),
                (FIELD_UNIT_LEVEL, 80),
                (FIELD_UNIT_BYTES_0, 1 | 2 << 8),
            ])
            .into_created(ObjectType::Player),
        }],
        2,
    );
    let paladin = first_talent(1, 2);
    let moved = super::live::with_world_view(rig.app.world_mut(), |l| l.notify_inspect(OTHER));
    assert!(moved);
    assert_eq!(
        rig.live_now().line(&["itabs", "iunspent"]),
        "NOW | itabs=3 iunspent=0"
    );
    let body = |guid, rank| SessionEvent::InspectTalents {
        guid,
        talents: TalentsInfo::Player {
            unspent: 7,
            active_group: 0,
            groups: vec![TalentGroupInfo {
                talents: vec![LearnedTalent {
                    talent_id: paladin,
                    rank,
                }],
                glyphs: Vec::new(),
            }],
        },
    };
    let verbs = &["itabs", "iunspent", "irank11", "ttabs"];
    let seen = rig.packets(vec![body(OTHER, 1), body(0x99, 4)], 2);
    assert_eq!(
        pin(&seen, &["INSPECT_TALENT_READY"], verbs),
        vec!["INSPECT_TALENT_READY | itabs=3 iunspent=7 irank11=2 ttabs=3"]
    );
    assert_eq!(
        rig.live_now().line(&["irank11"]),
        "NOW | irank11=2",
        "another guid's packet keeps the groups"
    );
}

/// The crafting list (`0xc235a0`-`0xc23604`): a profession opener's press opens it, the rebuild's `TRADE_SKILL_UPDATE` then `TRADE_SKILL_SHOW` (`0x5de2c3`, `0x5de2e5`); the skill value watch rebuilds it in place (`0x6da5fa`) and a learned recipe whole (`0x6e7c1a`), each `TRADE_SKILL_UPDATE` at its own step, so in one frame each listener reads the rank and the list as of its packet, in either order.
#[test]
fn the_trade_skill_list_rebuilds_at_each_handler_step() {
    use benilla_protocol::field::{FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0};
    const FIRST_AID: u32 = 3273;
    const LINEN_BANDAGE: u32 = 3275;
    const HEAVY_LINEN_BANDAGE: u32 = 3276;
    const ANTI_VENOM: u32 = 7934;
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    // A human paladin with First Aid (129) at 1 of 75.
    // The products' records, cached ahead (Linen, Heavy Linen Bandage, Anti-Venom: Consumable, Bandage).
    let bandage = |entry: u32, name: &str| {
        let mut t = crate::items::test_template(name);
        t.class = 0;
        t.subclass = 7;
        SessionEvent::ItemTemplate {
            entry,
            info: Some(Box::new(t)),
        }
    };
    let Some(mut rig) = Rig::login_after(
        vec![
            bandage(1251, "Linen Bandage"),
            bandage(2581, "Heavy Linen Bandage"),
            bandage(6452, "Anti-Venom"),
            book(&[FIRST_AID, LINEN_BANDAGE]),
        ],
        &[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_BYTES_0, 1 | 2 << 8 | 1 << 24),
            (SKILL, 129),
            (SKILL + 1, pair(1, 75)),
        ],
    ) else {
        return;
    };
    const EVENTS: &[&str] = &[
        "TRADE_SKILL_UPDATE",
        "TRADE_SKILL_SHOW",
        "TRADE_SKILL_CLOSE",
    ];
    const VERBS: &[&str] = &["tsline", "tsnum", "ts2"];
    rig.take();
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("CastSpellByName('First Aid')")
    })
    .expect("a VM")
    .expect("the cast runs");
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), EVENTS, VERBS),
        vec![
            "TRADE_SKILL_UPDATE | tsline=First Aid:1:75 tsnum=2 ts2=Linen Bandage:optimal:0",
            // The stock window's show sets its two filters, each verb's update inside its call.
            "TRADE_SKILL_UPDATE | tsline=First Aid:1:75 tsnum=2 ts2=Linen Bandage:optimal:0",
            "TRADE_SKILL_UPDATE | tsline=First Aid:1:75 tsnum=2 ts2=Linen Bandage:optimal:0",
            "TRADE_SKILL_SHOW | tsline=First Aid:1:75 tsnum=2 ts2=Linen Bandage:optimal:0",
        ]
    );
    let value = rig.packets(vec![self_values(&[(SKILL + 1, pair(2, 75))])], 2);
    assert_eq!(
        pin(&value, EVENTS, VERBS),
        vec!["TRADE_SKILL_UPDATE | tsline=First Aid:2:75 tsnum=2 ts2=Linen Bandage:optimal:0"]
    );
    // The value ahead of the learn: the watch's rebuild lists two, the learn's three.
    let value_first = rig.packets(
        vec![
            self_values(&[(SKILL + 1, pair(3, 75))]),
            SessionEvent::SpellLearned {
                spell_id: HEAVY_LINEN_BANDAGE,
            },
        ],
        2,
    );
    assert_eq!(
        pin(&value_first, EVENTS, &["tsline", "tsnum"]),
        vec![
            "TRADE_SKILL_UPDATE | tsline=First Aid:3:75 tsnum=2",
            "TRADE_SKILL_UPDATE | tsline=First Aid:3:75 tsnum=3",
        ]
    );
    // The learn ahead of the value: the learn's rebuild reads the old rank.
    let learn_first = rig.packets(
        vec![
            SessionEvent::SpellLearned {
                spell_id: ANTI_VENOM,
            },
            self_values(&[(SKILL + 1, pair(4, 75))]),
        ],
        2,
    );
    assert_eq!(
        pin(&learn_first, EVENTS, &["tsline", "tsnum"]),
        vec![
            "TRADE_SKILL_UPDATE | tsline=First Aid:3:75 tsnum=4",
            "TRADE_SKILL_UPDATE | tsline=First Aid:4:75 tsnum=4",
        ]
    );
    // The opener again closes it (`0x5de1eb`).
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("CastSpellByName('First Aid')")
    })
    .expect("a VM")
    .expect("the cast runs");
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), EVENTS, &["tsline"]),
        vec![
            "TRADE_SKILL_CLOSE | tsline=UNKNOWN:0:0",
            // The stock window's hide calls CloseTradeSkill, which signals again (`0x5da8ef`).
            "TRADE_SKILL_CLOSE | tsline=UNKNOWN:0:0",
        ]
    );
}

/// An abandoned line with the list open: the slot's id and ranks clear, and the value watch's
/// rebuild in place (`0x6da5fa`) finds no slot, reading slot -1's value half unchecked
/// (`0x5dd8cf`-`0x5dd8e5`), PLAYER_XP's low half, so each recipe's difficulty bands against it.
#[test]
fn the_rebuild_reads_a_missing_lines_rank_from_slot_minus_one() {
    use benilla_protocol::field::{
        FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_PLAYER_XP, FIELD_UNIT_BYTES_0,
    };
    const FIRST_AID: u32 = 3273;
    const LINEN_BANDAGE: u32 = 3275;
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    let mut t = crate::items::test_template("Linen Bandage");
    t.class = 0;
    t.subclass = 7;
    // A human paladin with First Aid (129) at 1 of 75, Linen Bandage known, 300 experience.
    let Some(mut rig) = Rig::login_after(
        vec![
            SessionEvent::ItemTemplate {
                entry: 1251,
                info: Some(Box::new(t)),
            },
            book(&[FIRST_AID, LINEN_BANDAGE]),
        ],
        &[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_BYTES_0, 1 | 2 << 8 | 1 << 24),
            (SKILL, 129),
            (SKILL + 1, pair(1, 75)),
            (FIELD_PLAYER_XP, pair(300, 7)),
        ],
    ) else {
        return;
    };
    rig.take();
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("CastSpellByName('First Aid')")
    })
    .expect("a VM")
    .expect("the cast runs");
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), &["TRADE_SKILL_SHOW"], &["ts2"]),
        vec!["TRADE_SKILL_SHOW | ts2=Linen Bandage:optimal:0"]
    );
    // The abandon clears the slot; the value and max watches' rebuilds (`0x6da5fa`, `0x6cddb7`)
    // band against 300, past Linen Bandage's grey.
    let abandoned = rig.packets(vec![self_values(&[(SKILL, 0), (SKILL + 1, 0)])], 2);
    assert_eq!(
        pin(&abandoned, &["TRADE_SKILL_UPDATE"], &["ts2"]),
        vec![
            "TRADE_SKILL_UPDATE | ts2=Linen Bandage:trivial:0",
            "TRADE_SKILL_UPDATE | ts2=Linen Bandage:trivial:0",
        ]
    );
}

/// A product record in flight at the open: the rebuild files and counts the recipe (`0x5dd889`)
/// and returns before its update (`0x5ddeb7`), so `TRADE_SKILL_SHOW` still fires (`0x5de2d1`,
/// `0x5de2e5`); the record's callback rebuilds whole with its
/// `TRADE_SKILL_UPDATE` (`0x5d9f94`); a learned recipe rebuilds whole (`0x6e7c1a`).
#[test]
fn the_trade_skill_window_shows_with_a_product_record_in_flight() {
    use benilla_protocol::field::{FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0};
    const FIRST_AID: u32 = 3273;
    const LINEN_BANDAGE: u32 = 3275;
    const HEAVY_LINEN_BANDAGE: u32 = 3276;
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    let bandage = |entry: u32, name: &str| {
        let mut t = crate::items::test_template(name);
        t.class = 0;
        t.subclass = 7;
        SessionEvent::ItemTemplate {
            entry,
            info: Some(Box::new(t)),
        }
    };
    // A human paladin with First Aid (129) at 1 of 75; only Heavy Linen Bandage's record cached.
    let Some(mut rig) = Rig::login_after(
        vec![
            bandage(2581, "Heavy Linen Bandage"),
            book(&[FIRST_AID, LINEN_BANDAGE]),
        ],
        &[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_BYTES_0, 1 | 2 << 8 | 1 << 24),
            (SKILL, 129),
            (SKILL + 1, pair(1, 75)),
        ],
    ) else {
        return;
    };
    const EVENTS: &[&str] = &[
        "TRADE_SKILL_UPDATE",
        "TRADE_SKILL_SHOW",
        "TRADE_SKILL_CLOSE",
    ];
    const VERBS: &[&str] = &["tsnum", "ts1"];
    rig.take();
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("CastSpellByName('First Aid')")
    })
    .expect("a VM")
    .expect("the cast runs");
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), EVENTS, VERBS),
        vec![
            // Nested in the show: the stock window's two filter verbs run the filter pass
            // (`0x5dcc40`) over the one filed recipe, each with its update.
            "TRADE_SKILL_UPDATE | tsnum=1 ts1=Linen Bandage:optimal:0",
            "TRADE_SKILL_UPDATE | tsnum=1 ts1=Linen Bandage:optimal:0",
            "TRADE_SKILL_SHOW | tsnum=1 ts1=Linen Bandage:optimal:0",
        ]
    );
    let landed = rig.packets(vec![bandage(1251, "Linen Bandage")], 2);
    assert_eq!(
        pin(&landed, EVENTS, VERBS),
        vec!["TRADE_SKILL_UPDATE | tsnum=2 ts1=Bandage:header:0"]
    );
    let learned = rig.packets(
        vec![SessionEvent::SpellLearned {
            spell_id: HEAVY_LINEN_BANDAGE,
        }],
        2,
    );
    // The learn's line reaches the chat through its feed until #1416; `learned_spell`'s test pins
    // the line ahead of the rebuild.
    assert_eq!(
        pin(&learned, EVENTS, &["tsnum"]),
        vec!["TRADE_SKILL_UPDATE | tsnum=3"]
    );
}

/// The rebuild reads the open line's array entry by entry in add order (`0x5dd910`), not spell-id
/// order: with products in flight it returns before the filter pass and its sort (`0x5ddeb7`), so
/// after a learn the list indexes Heavy Linen Bandage (added first) ahead of Linen Bandage; the
/// records landing file them under their header.
#[test]
fn the_trade_skill_list_reads_the_line_in_the_order_its_recipes_were_added() {
    use benilla_protocol::field::{FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0};
    const FIRST_AID: u32 = 3273;
    const LINEN_BANDAGE: u32 = 3275;
    const HEAVY_LINEN_BANDAGE: u32 = 3276;
    const SILK_BANDAGE: u32 = 7928;
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    let bandage = |entry: u32, name: &str| {
        let mut t = crate::items::test_template(name);
        t.class = 0;
        t.subclass = 7;
        SessionEvent::ItemTemplate {
            entry,
            info: Some(Box::new(t)),
        }
    };
    // A human paladin with First Aid (129) at 1 of 75 and Heavy Linen Bandage known; no record cached.
    let Some(mut rig) = Rig::login_after(
        vec![book(&[FIRST_AID, HEAVY_LINEN_BANDAGE])],
        &[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_BYTES_0, 1 | 2 << 8 | 1 << 24),
            (SKILL, 129),
            (SKILL + 1, pair(1, 75)),
        ],
    ) else {
        return;
    };
    rig.packets(
        vec![SessionEvent::SpellLearned {
            spell_id: LINEN_BANDAGE,
        }],
        2,
    );
    const EVENTS: &[&str] = &["TRADE_SKILL_UPDATE", "TRADE_SKILL_SHOW"];
    const VERBS: &[&str] = &["tsnum", "ts1", "ts2"];
    rig.take();
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("CastSpellByName('First Aid')")
    })
    .expect("a VM")
    .expect("the cast runs");
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), EVENTS, VERBS),
        vec![
            "TRADE_SKILL_UPDATE | tsnum=2 ts1=Heavy Linen Bandage:optimal:0 ts2=Linen Bandage:optimal:0",
            "TRADE_SKILL_UPDATE | tsnum=2 ts1=Heavy Linen Bandage:optimal:0 ts2=Linen Bandage:optimal:0",
            "TRADE_SKILL_SHOW | tsnum=2 ts1=Heavy Linen Bandage:optimal:0 ts2=Linen Bandage:optimal:0",
        ]
    );
    // Learned with the products still in flight: the whole rebuild files the array as it stands,
    // unsorted, with no update (`0x6e7c1a`, `0x5ddeb7`).
    let learned = rig.packets(
        vec![SessionEvent::SpellLearned {
            spell_id: SILK_BANDAGE,
        }],
        2,
    );
    assert_eq!(pin(&learned, EVENTS, VERBS), Vec::<String>::new());
    let read = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<String>(
            "local t = {} for i = 1, 3 do t[i] = (GetTradeSkillInfo(i)) end return table.concat(t, ',')",
        )
    })
    .expect("a VM")
    .expect("the read runs");
    assert_eq!(read, "Heavy Linen Bandage,Linen Bandage,Silk Bandage");
    let landed = rig.packets(
        vec![
            bandage(2581, "Heavy Linen Bandage"),
            bandage(1251, "Linen Bandage"),
            bandage(6450, "Silk Bandage"),
        ],
        2,
    );
    assert_eq!(
        pin(&landed, EVENTS, VERBS),
        vec!["TRADE_SKILL_UPDATE | tsnum=4 ts1=Bandage:header:0 ts2=Silk Bandage:optimal:0"]
    );
}

/// A superseded recipe pair with the list open: the swap's removal updates the book (`0x542eba` ->
/// `0x5401b8`) and its registrar returns at the recipe line before its own (`0x542692`); our
/// player's removal (`0x6e7e81`) rebuilds without the old recipe, before the new one is in the
/// line's array, then its book removal updates the book again (`0x6e7361` -> `0x5401b8`); only the
/// learn (`0x6e7e92`) appends the new one (`0x6e7c11`) and rebuilds (`0x6e7c1a`).
#[test]
fn a_superseded_recipe_leaves_the_list_before_its_successor_joins() {
    use benilla_protocol::field::{FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0};
    const FIRST_AID: u32 = 3273;
    const LINEN_BANDAGE: u32 = 3275;
    const HEAVY_LINEN_BANDAGE: u32 = 3276;
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    let bandage = |entry: u32, name: &str| {
        let mut t = crate::items::test_template(name);
        t.class = 0;
        t.subclass = 7;
        SessionEvent::ItemTemplate {
            entry,
            info: Some(Box::new(t)),
        }
    };
    // A human paladin with First Aid (129) at 1 of 75 and Linen Bandage known; both records cached.
    let Some(mut rig) = Rig::login_after(
        vec![
            bandage(1251, "Linen Bandage"),
            bandage(2581, "Heavy Linen Bandage"),
            book(&[FIRST_AID, LINEN_BANDAGE]),
        ],
        &[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_BYTES_0, 1 | 2 << 8 | 1 << 24),
            (SKILL, 129),
            (SKILL + 1, pair(1, 75)),
        ],
    ) else {
        return;
    };
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("CastSpellByName('First Aid')")
    })
    .expect("a VM")
    .expect("the cast runs");
    rig.run(1);
    rig.take();
    let seen = rig.packets(
        vec![SessionEvent::SpellSuperceded {
            old_spell_id: LINEN_BANDAGE,
            new_spell_id: HEAVY_LINEN_BANDAGE,
        }],
        2,
    );
    assert_eq!(
        pin(
            &seen,
            &[
                "TRADE_SKILL_UPDATE",
                "SPELLS_CHANGED",
                "LEARNED_SPELL_IN_TAB"
            ],
            &["tsnum", "ts2"]
        ),
        vec![
            "SPELLS_CHANGED | tsnum=2 ts2=Linen Bandage:optimal:0",
            "TRADE_SKILL_UPDATE | tsnum=0 ts2=nil",
            "SPELLS_CHANGED | tsnum=0 ts2=nil",
            "TRADE_SKILL_UPDATE | tsnum=2 ts2=Heavy Linen Bandage:optimal:0",
        ]
    );
}

/// The item-driven rebuilds in place, each a step of its handler: a reagent's record landing
/// (`0x5de100` -> `0x5de10b`); our item's post-init (`0x70ade4`); a pack slot's watch on a move
/// (`0x5d9859`), one per slot; a stack count's (`0x7077db`) after its unlock and before the bar
/// update and `BAG_UPDATE` (`0x7077e7`, `0x707805`); the skill max watch's (`0x6cddb7`); a
/// removed recipe's whole rebuild
/// (`0x6e72e6`). `GetTradeSkillInfo`'s count available and `GetTradeSkillReagentInfo`'s count
/// held read the bags at each event.
#[test]
fn the_trade_skill_list_rebuilds_on_the_reagents_items_and_a_removed_recipe() {
    use benilla_protocol::field::{
        FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_PACK_SLOT_1 as PACK, FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0,
    };
    const FIRST_AID: u32 = 3273;
    const LINEN_BANDAGE: u32 = 3275;
    const HEAVY_LINEN_BANDAGE: u32 = 3276;
    const LINEN_CLOTH: u32 = 2589;
    const CLOTH: u64 = 0x4000_0000_0000_0400;
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    let bandage = |entry: u32, name: &str| {
        let mut t = crate::items::test_template(name);
        t.class = 0;
        t.subclass = 7;
        SessionEvent::ItemTemplate {
            entry,
            info: Some(Box::new(t)),
        }
    };
    // A human paladin with First Aid (129) at 1 of 75; the products cached, the cloth's record not.
    let Some(mut rig) = Rig::login_after(
        vec![
            bandage(1251, "Linen Bandage"),
            bandage(2581, "Heavy Linen Bandage"),
            book(&[FIRST_AID, LINEN_BANDAGE, HEAVY_LINEN_BANDAGE]),
        ],
        &[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_BYTES_0, 1 | 2 << 8 | 1 << 24),
            (SKILL, 129),
            (SKILL + 1, pair(1, 75)),
        ],
    ) else {
        return;
    };
    const EVENTS: &[&str] = &["TRADE_SKILL_UPDATE", "BAG_UPDATE"];
    const VERBS: &[&str] = &["tsnum", "ts2", "tsr2"];
    rig.take();
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("CastSpellByName('First Aid')")
    })
    .expect("a VM")
    .expect("the cast runs");
    rig.run(1);
    let opened = rig.take();
    assert_eq!(
        pin(&opened, &["TRADE_SKILL_SHOW"], VERBS),
        vec!["TRADE_SKILL_SHOW | tsnum=3 ts2=Heavy Linen Bandage:optimal:0 tsr2=nil:0"],
        "the reagent's record is asked at the call"
    );
    // The opener's cast ends as succeeded and finishes (`0x80d0be` -> `0x8055c0`).
    let ended: Vec<_> = opened.iter().rev().take(3).rev().collect();
    assert_eq!(
        ended.iter().map(|s| s.event.as_str()).collect::<Vec<_>>(),
        [
            "UNIT_SPELLCAST_SUCCEEDED",
            "ACTIONBAR_UPDATE_STATE",
            "CURRENT_SPELL_CAST_CHANGED"
        ]
    );
    let mut cloth = crate::items::test_template("Linen Cloth");
    cloth.class = 7;
    cloth.stackable = 20;
    let landed = rig.packets(
        vec![SessionEvent::ItemTemplate {
            entry: LINEN_CLOTH,
            info: Some(Box::new(cloth)),
        }],
        2,
    );
    // One callback per call that asked, as the ask is not unique (`0x5de4ea`): the observer's
    // verb asked nine times over the open.
    assert_eq!(
        pin(&landed, EVENTS, VERBS),
        vec![
            "TRADE_SKILL_UPDATE | tsnum=3 ts2=Heavy Linen Bandage:optimal:0 tsr2=Linen Cloth:0";
            9
        ]
    );
    let slot = |i: u16, guid: u64| {
        [
            (PACK + 2 * i, guid as u32),
            (PACK + 2 * i + 1, (guid >> 32) as u32),
        ]
    };
    let made = rig.packets(
        vec![
            SessionEvent::ItemCreate {
                guid: CLOTH,
                container: false,
                fields: ObjectFields::from_pairs(&[
                    (FIELD_OBJECT_ENTRY, LINEN_CLOTH),
                    (FIELD_ITEM_OWNER, ME as u32),
                    (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
                    (FIELD_ITEM_CONTAINED, ME as u32),
                    (FIELD_ITEM_CONTAINED + 1, (ME >> 32) as u32),
                    (FIELD_ITEM_STACK_COUNT, 2),
                ])
                .into_created(ObjectType::Item),
            },
            self_values(&slot(0, CLOTH)),
        ],
        2,
    );
    assert_eq!(
        pin(&made, &["TRADE_SKILL_UPDATE"], VERBS),
        vec![
            "TRADE_SKILL_UPDATE | tsnum=3 ts2=Heavy Linen Bandage:optimal:0 tsr2=Linen Cloth:0",
            "TRADE_SKILL_UPDATE | tsnum=3 ts2=Heavy Linen Bandage:optimal:1 tsr2=Linen Cloth:2",
        ],
        "the post-init's rebuild before the slot holds it, the slot watch's after"
    );
    let stacked = rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: CLOTH,
            fields: ObjectFields::from_pairs(&[(FIELD_ITEM_STACK_COUNT, 5)]),
        }],
        2,
    );
    assert_eq!(
        pin(&stacked, EVENTS, VERBS),
        vec![
            "TRADE_SKILL_UPDATE | tsnum=3 ts2=Heavy Linen Bandage:optimal:2 tsr2=Linen Cloth:5",
            "BAG_UPDATE 0 | tsnum=3 ts2=Heavy Linen Bandage:optimal:2 tsr2=Linen Cloth:5",
            "BAG_UPDATE -2 | tsnum=3 ts2=Heavy Linen Bandage:optimal:2 tsr2=Linen Cloth:5",
            "BAG_UPDATE -4 | tsnum=3 ts2=Heavy Linen Bandage:optimal:2 tsr2=Linen Cloth:5",
        ]
    );
    // The cloth moves locked, as a pickup leaves it.
    rig.app
        .world_mut()
        .resource_mut::<crate::items::pending_item_ops::PendingItemOps>()
        .lock(CLOTH);
    let mut words = slot(0, 0).to_vec();
    words.extend(slot(1, CLOTH));
    let moved = rig.packets(vec![self_values(&words)], 2);
    assert_eq!(
        pin(&moved, &["TRADE_SKILL_UPDATE"], VERBS),
        vec![
            "TRADE_SKILL_UPDATE | tsnum=3 ts2=Heavy Linen Bandage:optimal:2 tsr2=Linen Cloth:5",
            "TRADE_SKILL_UPDATE | tsnum=3 ts2=Heavy Linen Bandage:optimal:2 tsr2=Linen Cloth:5",
        ],
        "one rebuild per moved slot"
    );
    // The new slot's rebuild (`0x5d9859`) fires before its unlock (`0x5d9863`) writes the lock.
    assert_eq!(
        pin(
            &moved,
            &["TRADE_SKILL_UPDATE", "ITEM_LOCK_CHANGED", "BAG_UPDATE"],
            &["lock02"]
        ),
        vec![
            "TRADE_SKILL_UPDATE | lock02=1",
            "BAG_UPDATE 0 | lock02=1",
            "BAG_UPDATE -2 | lock02=1",
            "BAG_UPDATE -4 | lock02=1",
            "TRADE_SKILL_UPDATE | lock02=1",
            "ITEM_LOCK_CHANGED 0 2 | lock02=nil",
            "BAG_UPDATE 0 | lock02=nil",
            "BAG_UPDATE -2 | lock02=nil",
            "BAG_UPDATE -4 | lock02=nil",
        ]
    );
    // The max half's watch rebuilds in place (`0x6cddb7`), reading the new max at the call.
    let maxed = rig.packets(vec![self_values(&[(SKILL + 1, pair(1, 150))])], 2);
    assert_eq!(
        pin(&maxed, &["TRADE_SKILL_UPDATE"], &["tsline"]),
        vec!["TRADE_SKILL_UPDATE | tsline=First Aid:1:150"]
    );
    let removed = rig.packets(
        vec![SessionEvent::SpellRemoved {
            spell_id: HEAVY_LINEN_BANDAGE,
        }],
        2,
    );
    // Our player's removal rebuilds (`0x6e72e6`) before the known list drops the recipe
    // (`0x6e7361`): the listener's list link (`0x5db060`) still carries the recipe's bit.
    let at_maxed = pin(&maxed, &["TRADE_SKILL_UPDATE"], &["tslink"]);
    let link = at_maxed[0].trim_start_matches("TRADE_SKILL_UPDATE | tslink=");
    assert_eq!(
        pin(&removed, &["TRADE_SKILL_UPDATE"], &["tsnum", "tslink"]),
        vec![format!("TRADE_SKILL_UPDATE | tsnum=2 tslink={link}")]
    );
    let after = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<String>("return (GetTradeSkillListLink():match('Htrade:[^|]*'))")
    })
    .expect("a VM")
    .expect("the read runs");
    assert_ne!(after, link, "the bit clears once the known list drops it");
}

/// The other item-driven rebuilds in place, each a step of its handler: the bag slots' watch
/// after its contents and watched bags (`0x5d9bfe` -> `0x5d9c05`); a watched bag's slot watch,
/// one per moved slot, before its unlock and `BAG_UPDATE` (`0x5d96bc`, `0x5d96c6`, `0x5d9746`);
/// an owned item's disable before the bar's item update (`0x70b0c4`, `0x70b0d0`); the visible
/// entry watch, ours and another player's, before the alert recompute (`0x6e1e9c`, `0x6e1ea4`).
/// `GetTradeSkillReagentInfo`'s count held reads the bags at each event.
#[test]
fn the_trade_skill_list_rebuilds_on_the_bags_a_bag_slot_a_disabled_item_and_a_visible_entry() {
    use benilla_protocol::field::{
        FIELD_CONTAINER_NUM_SLOTS, FIELD_CONTAINER_SLOT_1, FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER,
        FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY, FIELD_PLAYER_INV_SLOT_HEAD,
        FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_PLAYER_VISIBLE_ITEM_1_ENTRYID as VISIBLE,
        FIELD_UNIT_BYTES_0,
    };
    const FIRST_AID: u32 = 3273;
    const LINEN_BANDAGE: u32 = 3275;
    const HEAVY_LINEN_BANDAGE: u32 = 3276;
    const LINEN_CLOTH: u32 = 2589;
    const SACK: u64 = 0x4000_0000_0000_0600;
    const CLOTH: u64 = 0x4000_0000_0000_0601;
    const OTHER: u64 = 0x0000_0000_0000_0099;
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    let guid_pair =
        |field: u16, guid: u64| [(field, guid as u32), (field + 1, (guid >> 32) as u32)];
    let template = |entry: u32, name: &str, class: u32, subclass: u32| {
        let mut t = crate::items::test_template(name);
        t.class = class;
        t.subclass = subclass;
        t.stackable = 20;
        SessionEvent::ItemTemplate {
            entry,
            info: Some(Box::new(t)),
        }
    };
    // A human paladin with First Aid (129) at 1 of 75; the products and the cloth cached.
    let Some(mut rig) = Rig::login_after(
        vec![
            template(1251, "Linen Bandage", 0, 7),
            template(2581, "Heavy Linen Bandage", 0, 7),
            template(LINEN_CLOTH, "Linen Cloth", 7, 0),
            book(&[FIRST_AID, LINEN_BANDAGE, HEAVY_LINEN_BANDAGE]),
        ],
        &[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_BYTES_0, 1 | 2 << 8 | 1 << 24),
            (SKILL, 129),
            (SKILL + 1, pair(1, 75)),
        ],
    ) else {
        return;
    };
    const EVENTS: &[&str] = &["TRADE_SKILL_UPDATE", "BAG_UPDATE"];
    const VERBS: &[&str] = &["tsnum", "tsr2"];
    let item = |guid: u64, entry: u32, inside: u64, extra: &[(u16, u32)]| {
        let mut pairs = vec![(FIELD_OBJECT_ENTRY, entry), (FIELD_ITEM_STACK_COUNT, 4)];
        pairs.extend(guid_pair(FIELD_ITEM_OWNER, ME));
        pairs.extend(guid_pair(FIELD_ITEM_CONTAINED, inside));
        pairs.extend_from_slice(extra);
        let bag = extra.iter().any(|&(f, _)| f == FIELD_CONTAINER_NUM_SLOTS);
        SessionEvent::ItemCreate {
            guid,
            container: bag,
            fields: ObjectFields::from_pairs(&pairs).into_created(if bag {
                ObjectType::Container
            } else {
                ObjectType::Item
            }),
        }
    };
    let mut sack = vec![(FIELD_CONTAINER_NUM_SLOTS, 4)];
    sack.extend(guid_pair(FIELD_CONTAINER_SLOT_1, CLOTH));
    rig.packets(
        vec![
            item(SACK, 4500, ME, &sack),
            item(CLOTH, LINEN_CLOTH, SACK, &[]),
        ],
        2,
    );
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("CastSpellByName('First Aid')")
    })
    .expect("a VM")
    .expect("the cast runs");
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), &["TRADE_SKILL_SHOW"], VERBS),
        vec!["TRADE_SKILL_SHOW | tsnum=3 tsr2=Linen Cloth:0"],
        "the sack is not worn yet"
    );
    // The bag slots' watch: the worn sack's cloth counts at its rebuild.
    let worn = rig.packets(
        vec![self_values(&guid_pair(
            FIELD_PLAYER_INV_SLOT_HEAD + 2 * 19,
            SACK,
        ))],
        2,
    );
    assert_eq!(
        pin(&worn, &["TRADE_SKILL_UPDATE"], VERBS),
        vec!["TRADE_SKILL_UPDATE | tsnum=3 tsr2=Linen Cloth:4"]
    );
    // A watched bag's slot watch: one rebuild per moved slot, each before its slot's `BAG_UPDATE`;
    // the cloth moves locked, and the new slot's rebuild (`0x5d96bc`) fires before its unlock
    // (`0x5d96c6`) writes the lock.
    rig.app
        .world_mut()
        .resource_mut::<crate::items::pending_item_ops::PendingItemOps>()
        .lock(CLOTH);
    let mut swap = guid_pair(FIELD_CONTAINER_SLOT_1, 0).to_vec();
    swap.extend(guid_pair(FIELD_CONTAINER_SLOT_1 + 2, CLOTH));
    let moved = rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: SACK,
            fields: ObjectFields::from_pairs(&swap),
        }],
        2,
    );
    assert_eq!(
        pin(&moved, EVENTS, VERBS),
        vec![
            "TRADE_SKILL_UPDATE | tsnum=3 tsr2=Linen Cloth:4",
            "BAG_UPDATE 1 | tsnum=3 tsr2=Linen Cloth:4",
            "TRADE_SKILL_UPDATE | tsnum=3 tsr2=Linen Cloth:4",
            "BAG_UPDATE 1 | tsnum=3 tsr2=Linen Cloth:4",
        ]
    );
    assert_eq!(
        pin(
            &moved,
            &["TRADE_SKILL_UPDATE", "ITEM_LOCK_CHANGED", "BAG_UPDATE"],
            &["lock12"]
        ),
        vec![
            "TRADE_SKILL_UPDATE | lock12=1",
            "BAG_UPDATE 1 | lock12=1",
            "TRADE_SKILL_UPDATE | lock12=1",
            "ITEM_LOCK_CHANGED 1 2 | lock12=nil",
            "BAG_UPDATE 1 | lock12=nil",
        ]
    );
    // An owned item's disable on its destroy.
    let gone = rig.packets(vec![SessionEvent::ObjectDestroyed(CLOTH)], 2);
    assert_eq!(
        pin(&gone, &["TRADE_SKILL_UPDATE"], VERBS),
        vec!["TRADE_SKILL_UPDATE | tsnum=3 tsr2=Linen Cloth:0"]
    );
    // Our visible entry watch, then another player's.
    let shown = rig.packets(vec![self_values(&[(VISIBLE + 2 * 15, 1251)])], 2);
    assert_eq!(
        pin(&shown, &["TRADE_SKILL_UPDATE"], VERBS),
        vec!["TRADE_SKILL_UPDATE | tsnum=3 tsr2=Linen Cloth:0"]
    );
    rig.packets(vec![player_create(OTHER)], 2);
    let theirs = rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: OTHER,
            fields: ObjectFields::from_pairs(&[(VISIBLE + 2 * 4, 1251)]),
        }],
        2,
    );
    assert_eq!(
        pin(&theirs, &["TRADE_SKILL_UPDATE"], VERBS),
        vec!["TRADE_SKILL_UPDATE | tsnum=3 tsr2=Linen Cloth:0"]
    );
}

/// The UI shutdown closes the crafting list (`0x528f96` -> `0x5da5a0`) on a reload's root
/// (`0x52b03e`): a waiting repeat stops with `UPDATE_TRADESKILL_RECAST` (`0x5da5d1`), then
/// `TRADE_SKILL_CLOSE` (`0x5da5df`), both ahead of `PLAYER_LEAVING_WORLD` and `PLAYER_LOGOUT`;
/// the reloaded UI's opener press then opens the line again (`0x5de2e5`).
#[test]
fn a_reload_closes_the_trade_skill_list_and_the_opener_opens_it_again() {
    use benilla_protocol::field::{FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0};
    const FIRST_AID: u32 = 3273;
    const LINEN_BANDAGE: u32 = 3275;
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    let mut t = crate::items::test_template("Linen Bandage");
    t.subclass = 7;
    let Some(mut rig) = Rig::login_after(
        vec![
            SessionEvent::ItemTemplate {
                entry: 1251,
                info: Some(Box::new(t)),
            },
            book(&[FIRST_AID, LINEN_BANDAGE]),
        ],
        &[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_BYTES_0, 1 | 2 << 8 | 1 << 24),
            (SKILL, 129),
            (SKILL + 1, pair(1, 75)),
        ],
    ) else {
        return;
    };
    let open = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.run("CastSpellByName('First Aid')")
        })
        .expect("a VM")
        .expect("the cast runs");
        rig.run(1);
        fired(&rig.take(), &["TRADE_SKILL_SHOW", "TRADE_SKILL_CLOSE"])
    };
    rig.take();
    assert_eq!(open(&mut rig), ["TRADE_SKILL_SHOW"]);
    // A repeat of two waiting for its cast start (`0x5d9fa0`).
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::tradeskill::TradeSkillOpen>()
        .list
        .set_recast(LINEN_BANDAGE, 2);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "RegisterCVar('charzTsShutdown', '') \
             local f = CreateFrame('Frame') \
             for _, e in ipairs({ 'UPDATE_TRADESKILL_RECAST', 'TRADE_SKILL_CLOSE', \
               'MIRROR_TIMER_STOP', 'INSTANCE_LOCK_STOP', 'PLAYER_LEAVING_WORLD', \
               'PLAYER_LOGOUT' }) do f:RegisterEvent(e) end \
             f:SetScript('OnEvent', function(_, e) \
               SetCVar('charzTsShutdown', GetCVar('charzTsShutdown') .. e .. ',') end)",
        )
    })
    .expect("a VM")
    .unwrap();
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    let order = rig
        .app
        .world()
        .resource::<crate::host::cvars::Cvars>()
        .get("charzTsShutdown")
        .unwrap_or_default();
    assert_eq!(
        order,
        concat!(
            "UPDATE_TRADESKILL_RECAST,TRADE_SKILL_CLOSE,TRADE_SKILL_CLOSE,MIRROR_TIMER_STOP,",
            "MIRROR_TIMER_STOP,MIRROR_TIMER_STOP,INSTANCE_LOCK_STOP,PLAYER_LEAVING_WORLD,",
            "PLAYER_LOGOUT,",
        ),
        "the stock hide's CloseTradeSkill signals again (`0x5da8ef`); the shutdown's close (`0x528f96`) precedes its world leave (`0x52901a` -> `0x528c30`)"
    );
    let list = &rig
        .app
        .world()
        .resource::<crate::windows::tradeskill::TradeSkillOpen>()
        .list;
    assert_eq!((list.line, list.opener), (0, 0));
    rig.take();
    assert_eq!(
        open(&mut rig),
        ["TRADE_SKILL_SHOW"],
        "the opener opens, not closes"
    );
}

/// A logout's game destroy destroys our player ahead of the UI shutdown, its world leave and `PLAYER_LEAVING_WORLD` (`0x406601` -> `0x6e50da`), then runs the UI shutdown before the game shutdown (`0x529163` -> `0x528f00`, then `0x5291a4` -> `0x5dcaf0`): the close stops a waiting repeat with `UPDATE_TRADESKILL_RECAST` (`0x5da5d1`), then `TRADE_SKILL_CLOSE` (`0x5da5df`), then `PLAYER_LOGOUT` (`0x52902a`), no `AUTOFOLLOW_END`; each reads the list whole, the reset after.
#[test]
fn a_logout_closes_the_trade_skill_list_before_the_game_shutdown_resets_it() {
    use benilla_protocol::field::{FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0};
    const FIRST_AID: u32 = 3273;
    const LINEN_BANDAGE: u32 = 3275;
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    let mut t = crate::items::test_template("Linen Bandage");
    t.subclass = 7;
    let Some(mut rig) = Rig::login_after(
        vec![
            SessionEvent::ItemTemplate {
                entry: 1251,
                info: Some(Box::new(t)),
            },
            book(&[FIRST_AID, LINEN_BANDAGE]),
        ],
        &[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_BYTES_0, 1 | 2 << 8 | 1 << 24),
            (SKILL, 129),
            (SKILL + 1, pair(1, 75)),
        ],
    ) else {
        return;
    };
    rig.take();
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("CastSpellByName('First Aid')")
    })
    .expect("a VM")
    .expect("the cast runs");
    rig.run(1);
    assert_eq!(
        fired(&rig.take(), &["TRADE_SKILL_SHOW"]),
        ["TRADE_SKILL_SHOW"]
    );
    // A repeat of two waiting for its cast start (`0x5d9fa0`).
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::tradeskill::TradeSkillOpen>()
        .list
        .set_recast(LINEN_BANDAGE, 2);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(concat!(
            "RegisterCVar('charzTsLogout', '') local f = CreateFrame('Frame') ",
            "for _, e in ipairs({ 'UPDATE_TRADESKILL_RECAST', 'TRADE_SKILL_CLOSE', ",
            "'MIRROR_TIMER_STOP', 'INSTANCE_LOCK_STOP', 'PLAYER_LEAVING_WORLD', 'PLAYER_LOGOUT', ",
            "'AUTOFOLLOW_END' }) do f:RegisterEvent(e) end ",
            "f:SetScript('OnEvent', function(_, e) SetCVar('charzTsLogout', ",
            "GetCVar('charzTsLogout') .. e .. ':' .. GetNumTradeSkills() .. ',') end)",
        ))
    })
    .expect("a VM")
    .unwrap();
    // An armed follow, which the player's destroy idles silently (`0x734c06`).
    let now = crate::host::async_clock::now(rig.app.world());
    rig.app
        .world_mut()
        .resource_mut::<crate::player::FollowState>()
        .start(42, now);
    rig.packets(vec![SessionEvent::LoggedOut], 3);
    let order = rig
        .app
        .world()
        .resource::<crate::host::cvars::Cvars>()
        .get("charzTsLogout")
        .unwrap_or_default();
    assert_eq!(
        order,
        concat!(
            "MIRROR_TIMER_STOP:2,MIRROR_TIMER_STOP:2,MIRROR_TIMER_STOP:2,INSTANCE_LOCK_STOP:2,",
            "PLAYER_LEAVING_WORLD:2,UPDATE_TRADESKILL_RECAST:2,TRADE_SKILL_CLOSE:2,",
            "TRADE_SKILL_CLOSE:2,PLAYER_LOGOUT:2,",
        ),
        "the player's destroy leaves first (`0x6e50da`); the stock hide's CloseTradeSkill signals again (`0x5da8ef`)"
    );
    let list = &rig
        .app
        .world()
        .resource::<crate::windows::tradeskill::TradeSkillOpen>()
        .list;
    assert_eq!((list.line, list.opener, list.filtered()), (0, 0, 0));
}

/// The rebuild finds the open line's recipes in our player's per-line array (`0x5dd7ac` ->
/// `0x6e73b0`): a line no recipe was ever added to has none, so the rebuild exits with nothing
/// filed and no `TRADE_SKILL_UPDATE` (`0x5dd7b6`), and the open no `TRADE_SKILL_SHOW` (`0x5de2d1`);
/// the first recipe learned makes the array (`0x6e7c07`) and rebuilds (`0x6e7c1a`); its removal
/// leaves the emptied array (`0x6e72df`), whose rebuild still fires (`0x6e72e6`).
#[test]
fn the_trade_skill_list_rebuilds_a_line_only_once_it_has_held_a_recipe() {
    use benilla_protocol::field::{FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0};
    const FIRST_AID: u32 = 3273;
    const LINEN_BANDAGE: u32 = 3275;
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    let mut t = crate::items::test_template("Linen Bandage");
    t.subclass = 7;
    let Some(mut rig) = Rig::login_after(
        vec![
            SessionEvent::ItemTemplate {
                entry: 1251,
                info: Some(Box::new(t)),
            },
            book(&[FIRST_AID]),
        ],
        &[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_BYTES_0, 1 | 2 << 8 | 1 << 24),
            (SKILL, 129),
            (SKILL + 1, pair(1, 75)),
        ],
    ) else {
        return;
    };
    const EVENTS: &[&str] = &["TRADE_SKILL_UPDATE", "TRADE_SKILL_SHOW"];
    rig.take();
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("CastSpellByName('First Aid')")
    })
    .expect("a VM")
    .expect("the cast runs");
    rig.run(1);
    assert_eq!(fired(&rig.take(), EVENTS), Vec::<String>::new());
    let learned = rig.packets(
        vec![SessionEvent::SpellLearned {
            spell_id: LINEN_BANDAGE,
        }],
        2,
    );
    assert_eq!(
        pin(&learned, EVENTS, &["tsnum"]),
        vec!["TRADE_SKILL_UPDATE | tsnum=2"]
    );
    let removed = rig.packets(
        vec![SessionEvent::SpellRemoved {
            spell_id: LINEN_BANDAGE,
        }],
        2,
    );
    assert_eq!(
        pin(&removed, EVENTS, &["tsnum"]),
        vec!["TRADE_SKILL_UPDATE | tsnum=0"]
    );
}

/// The open keeps its line as the last only after the rebuild returns (`0x5de2c3`, then
/// `0x5de2c8`, `0x5de2d7`): a `TRADE_SKILL_UPDATE` listener that closes the list inside the open
/// leaves the last line 0, so the next open of the line resets its filters (`0x5de269`).
#[test]
fn a_close_inside_the_opens_update_leaves_no_last_line() {
    use benilla_protocol::field::{FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0};
    const FIRST_AID: u32 = 3273;
    const LINEN_BANDAGE: u32 = 3275;
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    let mut t = crate::items::test_template("Linen Bandage");
    t.subclass = 7;
    let Some(mut rig) = Rig::login_after(
        vec![
            SessionEvent::ItemTemplate {
                entry: 1251,
                info: Some(Box::new(t)),
            },
            book(&[FIRST_AID, LINEN_BANDAGE]),
        ],
        &[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_BYTES_0, 1 | 2 << 8 | 1 << 24),
            (SKILL, 129),
            (SKILL + 1, pair(1, 75)),
        ],
    ) else {
        return;
    };
    let run = |rig: &mut Rig, lua: &str| {
        super::live::with_live_world(rig.app.world_mut(), |s| s.run(lua))
            .expect("a VM")
            .expect("the chunk runs");
        rig.run(1);
    };
    let levels = |rig: &mut Rig| {
        run(
            rig,
            "local lo, hi = GetTradeSkillItemLevelFilter() \
             SetCVar('charzTsLevels', tostring(lo) .. '-' .. tostring(hi))",
        );
        rig.app
            .world()
            .resource::<crate::host::cvars::Cvars>()
            .get("charzTsLevels")
            .unwrap_or_default()
            .to_string()
    };
    run(
        &mut rig,
        "RegisterCVar('charzTsLevels', '') charzTsCloseOnce = false \
         local f = CreateFrame('Frame') f:RegisterEvent('TRADE_SKILL_UPDATE') \
         f:SetScript('OnEvent', function() \
           if charzTsCloseOnce then charzTsCloseOnce = false CloseTradeSkill() end end)",
    );
    rig.take();
    run(&mut rig, "CastSpellByName('First Aid')");
    run(&mut rig, "SetTradeSkillItemLevelFilter(5, 10)");
    assert_eq!(levels(&mut rig), "5-10");
    // The opener again closes it; the last line stays First Aid.
    run(&mut rig, "CastSpellByName('First Aid')");
    // The same line again keeps the filters; the listener closes inside its rebuild.
    run(
        &mut rig,
        "charzTsCloseOnce = true CastSpellByName('First Aid')",
    );
    assert_eq!(levels(&mut rig), "5-10");
    let list = &rig
        .app
        .world()
        .resource::<crate::windows::tradeskill::TradeSkillOpen>()
        .list;
    assert_eq!((list.line, list.opener), (0, 0));
    run(&mut rig, "CastSpellByName('First Aid')");
    assert_eq!(
        levels(&mut rig),
        "0-0",
        "the close inside the update left no last line, so the line switch resets"
    );
}

/// Our object's init adds each buffered spell in turn (`0x6e7fb0`-`0x6e7fd3` -> `0x6e7fc5`), each
/// recipe's whole rebuild signalling inside its add (`0x6e7c1a` -> `0x5de0d5`), before the next
/// recipe joins and before the book update (`0x6e7fdb`): with the line open across a re-create,
/// each `TRADE_SKILL_UPDATE` reads the list as of its add, ahead of `SPELLS_CHANGED`.
#[test]
fn our_objects_init_rebuilds_the_open_line_at_each_recipe_it_adds() {
    use benilla_protocol::field::{FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0};
    const FIRST_AID: u32 = 3273;
    const LINEN_BANDAGE: u32 = 3275;
    const HEAVY_LINEN_BANDAGE: u32 = 3276;
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    let bandage = |entry: u32, name: &str| {
        let mut t = crate::items::test_template(name);
        t.class = 0;
        t.subclass = 7;
        SessionEvent::ItemTemplate {
            entry,
            info: Some(Box::new(t)),
        }
    };
    let fields = [
        OBJECT_TYPE_PLAYER,
        (FIELD_UNIT_BYTES_0, 1 | 2 << 8 | 1 << 24),
        (SKILL, 129),
        (SKILL + 1, pair(1, 75)),
    ];
    let Some(mut rig) = Rig::login_after(
        vec![
            bandage(1251, "Linen Bandage"),
            bandage(2581, "Heavy Linen Bandage"),
            book(&[FIRST_AID, LINEN_BANDAGE, HEAVY_LINEN_BANDAGE]),
        ],
        &fields,
    ) else {
        return;
    };
    rig.take();
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("CastSpellByName('First Aid')")
    })
    .expect("a VM")
    .expect("the cast runs");
    rig.run(1);
    assert_eq!(
        fired(&rig.take(), &["TRADE_SKILL_SHOW"]),
        ["TRADE_SKILL_SHOW"]
    );
    let seen = rig.packets(
        vec![SessionEvent::ObjectDestroyed(ME), self_create(&fields)],
        3,
    );
    assert_eq!(
        pin(&seen, &["TRADE_SKILL_UPDATE", "SPELLS_CHANGED"], &["tsnum"]),
        vec![
            "TRADE_SKILL_UPDATE | tsnum=2",
            "TRADE_SKILL_UPDATE | tsnum=3",
            "SPELLS_CHANGED | tsnum=3",
        ]
    );
}

/// A worldport with the line open purges our player and creates it afresh; its init finds us by
/// the active player's guid (`0x5dd656` -> `0x4d3790`, `0x5dd669` -> `0x4d4db0`) and files each
/// recipe by our race and class (`0x6e7b90`), so each add rebuilds the open line, which the engine
/// leaves open: only the UI shutdown and the same opener close it (`0x528f96`, `0x5de1eb`).
#[test]
fn a_worldport_with_the_line_open_rebuilds_it_at_each_recipe_our_init_adds() {
    use benilla_protocol::field::{FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0};
    const FIRST_AID: u32 = 3273;
    const LINEN_BANDAGE: u32 = 3275;
    const HEAVY_LINEN_BANDAGE: u32 = 3276;
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    let bandage = |entry: u32, name: &str| {
        let mut t = crate::items::test_template(name);
        t.class = 0;
        t.subclass = 7;
        SessionEvent::ItemTemplate {
            entry,
            info: Some(Box::new(t)),
        }
    };
    let fields = [
        OBJECT_TYPE_PLAYER,
        (FIELD_UNIT_BYTES_0, 1 | 2 << 8 | 1 << 24),
        (SKILL, 129),
        (SKILL + 1, pair(1, 75)),
    ];
    let known = [FIRST_AID, LINEN_BANDAGE, HEAVY_LINEN_BANDAGE];
    let Some(mut rig) = Rig::login_after(
        vec![
            bandage(1251, "Linen Bandage"),
            bandage(2581, "Heavy Linen Bandage"),
            book(&known),
        ],
        &fields,
    ) else {
        return;
    };
    rig.take();
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("CastSpellByName('First Aid')")
    })
    .expect("a VM")
    .expect("the cast runs");
    rig.run(1);
    assert_eq!(
        fired(&rig.take(), &["TRADE_SKILL_SHOW"]),
        ["TRADE_SKILL_SHOW"]
    );
    rig.packets(
        vec![SessionEvent::Worldport {
            map_id: 0,
            position: [-8949.95, -132.493, 83.5312],
            orientation: 0.0,
            needs_ack: true,
        }],
        3,
    );
    // The server sends the book again ahead of our create, as after a port's ack.
    let seen = rig.packets(vec![book(&known), self_create(&fields)], 4);
    assert_eq!(
        pin(&seen, &["TRADE_SKILL_UPDATE", "SPELLS_CHANGED"], &["tsnum"]),
        vec![
            "TRADE_SKILL_UPDATE | tsnum=2",
            "TRADE_SKILL_UPDATE | tsnum=3",
            "SPELLS_CHANGED | tsnum=3",
        ]
    );
}

/// The opener's line and the rebuild read our name record without an ask (`0x5da61d`, `0x5dd696`):
/// with our own record invalidated, the open finds no line and exits before it writes anything
/// (`0x5de13f`), so the line stays unknown and nothing fires; once the record is back the same
/// opener opens the list, rebuilt and shown.
#[test]
fn the_open_rebuilds_nothing_while_our_name_record_is_missing() {
    use benilla_protocol::field::{FIELD_PLAYER_SKILL_INFO_1_1 as SKILL, FIELD_UNIT_BYTES_0};
    const FIRST_AID: u32 = 3273;
    const LINEN_BANDAGE: u32 = 3275;
    let pair = |lo: u32, hi: u32| lo | hi << 16;
    let mut t = crate::items::test_template("Linen Bandage");
    t.class = 0;
    t.subclass = 7;
    // A human paladin with First Aid (129) at 1 of 75 and Linen Bandage known; its record cached.
    let Some(mut rig) = Rig::login_after(
        vec![
            SessionEvent::ItemTemplate {
                entry: 1251,
                info: Some(Box::new(t)),
            },
            book(&[FIRST_AID, LINEN_BANDAGE]),
        ],
        &[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_BYTES_0, 1 | 2 << 8 | 1 << 24),
            (SKILL, 129),
            (SKILL + 1, pair(1, 75)),
        ],
    ) else {
        return;
    };
    rig.packets(vec![SessionEvent::InvalidatePlayer { guid: ME }], 1);
    rig.take();
    let open = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.run("CastSpellByName('First Aid')")
        })
        .expect("a VM")
        .expect("the cast runs");
        rig.run(1);
        pin(
            &rig.take(),
            &["TRADE_SKILL_UPDATE", "TRADE_SKILL_SHOW"],
            &["tsnum"],
        )
    };
    assert_eq!(open(&mut rig), Vec::<String>::new());
    // No line was switched to: `GetTradeSkillLine` answers the unknown line (`0x5db810`).
    assert_eq!(
        super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<String>(
            "local n, r, m = GetTradeSkillLine() return n .. ',' .. r .. ',' .. m .. ',' .. GetNumTradeSkills()"
        ))
        .expect("a VM")
        .expect("the line"),
        "UNKNOWN,0,0,0"
    );
    rig.app
        .world_mut()
        .resource_mut::<crate::units::names::NameCache>()
        .insert_player(ME, "Benilla".into(), None);
    rig.take();
    // The first show loads the stock frame, whose dropdowns' OnLoads set two filters, each rebuilding.
    assert_eq!(
        open(&mut rig),
        vec![
            "TRADE_SKILL_UPDATE | tsnum=2",
            "TRADE_SKILL_UPDATE | tsnum=2",
            "TRADE_SKILL_UPDATE | tsnum=2",
            "TRADE_SKILL_SHOW | tsnum=2",
        ]
    );
    // The links read the line through the same record at the call (`0x5db9c8`, `0x5db0df`): with
    // it gone the recipe link drops its line prefix (`0x5dba01`), and the list link and the
    // opener's trade link are nil (`0x5db0eb`).
    let links = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<String>(concat!(
                "local i = GetFirstTradeSkill() return GetTradeSkillRecipeLink(i) .. ',' ",
                ".. tostring(GetTradeSkillListLink() ~= nil) .. ',' ",
                ".. tostring(select(2, GetSpellLink(3273)) ~= nil)",
            ))
        })
        .expect("a VM")
        .expect("the links")
    };
    assert_eq!(
        links(&mut rig),
        "|cffffd000|Henchant:3275|h[First Aid: Linen Bandage]|h|r,true,true"
    );
    rig.packets(vec![SessionEvent::InvalidatePlayer { guid: ME }], 1);
    assert_eq!(
        links(&mut rig),
        "|cffffd000|Henchant:3275|h[Linen Bandage]|h|r,false,false"
    );
}

/// Two minor glyphs off the install, by `GlyphProperties.dbc` id, and the first one's spell.
fn two_minor_glyphs() -> (u32, u32, u32) {
    let data = benilla_formats::wow_data().expect("install");
    let mut chain = benilla_formats::open_chain(&data).unwrap();
    let glyphs = benilla_formats::load_glyph_catalog(&mut chain).unwrap();
    let spells = benilla_formats::load_spell_catalog(&mut chain).unwrap();
    let mut minors: Vec<u32> = glyphs
        .glyphs()
        .filter(|g| g.slot_type == 1 && spells.get(g.spell).is_some())
        .map(|g| g.id)
        .collect();
    minors.sort();
    (minors[0], minors[1], glyphs.glyph(minors[0]).unwrap().spell)
}

/// A one-group player talent body whose glyph slots are `glyphs`.
fn glyph_talents(glyphs: [u16; 6]) -> SessionEvent {
    use benilla_protocol::messages::{TalentGroupInfo, TalentsInfo};
    SessionEvent::TalentsInfo(TalentsInfo::Player {
        unspent: 0,
        active_group: 0,
        groups: vec![TalentGroupInfo {
            talents: Vec::new(),
            glyphs: glyphs.to_vec(),
        }],
    })
}

/// A level 80 character's glyph sockets as AzerothCore opens them: `GlyphSlot.dbc` 21-26 in
/// `PLAYER_FIELD_GLYPH_SLOTS_1..6`, the first five unlocked.
fn glyph_login_fields() -> Vec<(u16, u32)> {
    use benilla_protocol::field::{FIELD_PLAYER_GLYPHS_ENABLED, FIELD_PLAYER_GLYPH_SLOTS_1};
    let mut fields = vec![OBJECT_TYPE_PLAYER, (FIELD_PLAYER_GLYPHS_ENABLED, 0x1f)];
    fields.extend((0..6).map(|i| (FIELD_PLAYER_GLYPH_SLOTS_1 + i, 21 + u32::from(i))));
    fields
}

const GLYPH_EVENTS: &[&str] = &[
    "GLYPH_ADDED",
    "GLYPH_REMOVED",
    "GLYPH_UPDATED",
    "GLYPH_ENABLED",
    "GLYPH_DISABLED",
    "PLAYER_TALENT_UPDATE",
];

/// The glyph watch (`0x6daa80`) and the enabled-mask watch (`0x6dab80`) fire from the values
/// handler at its step, the glyph's rows tested on the old and the new value; `GetGlyphSocketInfo`
/// (`0x5b7260`) reads the mask from our fields and the glyph from the talent group, which only
/// `SMSG_TALENTS_INFO` writes, so a listener sees whichever of the two packets came first.
#[test]
fn glyph_watches_fire_at_the_values_step_with_the_fields_and_the_group_read_at_the_call() {
    use benilla_protocol::field::{FIELD_PLAYER_GLYPHS_1, FIELD_PLAYER_GLYPHS_ENABLED};
    let Some(mut rig) = Rig::login(&glyph_login_fields()) else {
        return;
    };
    let (minor, other, spell) = two_minor_glyphs();
    let verbs = &["glyen2", "glyspell2", "glyen6"];
    let lines = |seen: &[Seen]| pin(seen, GLYPH_EVENTS, verbs);
    assert_eq!(
        rig.live_now().line(verbs),
        "NOW | glyen2=nil glyspell2=nil glyen6=nil",
        "no talent group before the packet: the verbs answer nothing"
    );
    rig.packets(vec![glyph_talents([0; 6])], 2);
    assert_eq!(
        rig.live_now().line(verbs),
        "NOW | glyen2=1 glyspell2=nil glyen6=nil"
    );
    // The group's glyph lands ahead of the field: the watch reads it.
    let group_first = rig.packets(
        vec![
            glyph_talents([0, minor as u16, 0, 0, 0, 0]),
            self_values(&[(FIELD_PLAYER_GLYPHS_1 + 1, minor)]),
        ],
        2,
    );
    assert_eq!(
        lines(&group_first),
        vec![
            format!("PLAYER_TALENT_UPDATE | glyen2=1 glyspell2={spell} glyen6=nil"),
            format!("GLYPH_ADDED 2 | glyen2=1 glyspell2={spell} glyen6=nil"),
        ]
    );
    // The field empties ahead of the group: the watch still reads the group's glyph.
    let field_first = rig.packets(
        vec![
            self_values(&[(FIELD_PLAYER_GLYPHS_1 + 1, 0)]),
            glyph_talents([0; 6]),
        ],
        2,
    );
    assert_eq!(
        lines(&field_first),
        vec![
            format!("GLYPH_REMOVED 2 | glyen2=1 glyspell2={spell} glyen6=nil"),
            "PLAYER_TALENT_UPDATE | glyen2=1 glyspell2=nil glyen6=nil".to_string(),
        ]
    );
    // A glyph over a glyph is an update; an id with no row is no glyph.
    let replaced = rig.packets(
        vec![
            self_values(&[(FIELD_PLAYER_GLYPHS_1 + 1, minor)]),
            self_values(&[(FIELD_PLAYER_GLYPHS_1 + 1, other)]),
            self_values(&[(FIELD_PLAYER_GLYPHS_1 + 2, 0xffff)]),
        ],
        2,
    );
    assert_eq!(
        pin(&replaced, GLYPH_EVENTS, &[]),
        vec!["GLYPH_ADDED 2", "GLYPH_UPDATED 2"]
    );
    // The mask: each bit in socket order, the mask read at the event; then a glyph and the mask in
    // one update, the watches in field order.
    let mask = rig.packets(
        vec![
            self_values(&[(FIELD_PLAYER_GLYPHS_ENABLED, 0x3f)]),
            self_values(&[(FIELD_PLAYER_GLYPHS_ENABLED, 0x1e)]),
            self_values(&[
                (FIELD_PLAYER_GLYPHS_1 + 1, 0),
                (FIELD_PLAYER_GLYPHS_ENABLED, 0x3e),
            ]),
        ],
        2,
    );
    assert_eq!(
        pin(&mask, GLYPH_EVENTS, &["glyen6"]),
        vec![
            "GLYPH_ENABLED 6 | glyen6=1",
            "GLYPH_DISABLED 1 | glyen6=nil",
            "GLYPH_DISABLED 6 | glyen6=nil",
            "GLYPH_REMOVED 2 | glyen6=1",
            "GLYPH_ENABLED 6 | glyen6=1",
        ]
    );
}

/// `RemoveGlyphFromSocket` (`0x5b7660`) sends `CMSG_REMOVE_GLYPH` with the 0-based socket inside the
/// call (`0x5b76ea`), for a socket our fields name, before the calling chunk goes on; the glyph
/// stays until the server's field update lands.
#[test]
fn remove_glyph_from_socket_sends_inside_the_call() {
    let Some(mut rig) = Rig::login(&glyph_login_fields()) else {
        return;
    };
    let (minor, _, spell) = two_minor_glyphs();
    rig.packets(vec![glyph_talents([0, minor as u16, 0, 0, 0, 0])], 2);
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let left = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<i64>(
            "RemoveGlyphFromSocket(2) RemoveGlyphFromSocket(7) RemoveGlyphFromSocket(0) \
             return (select(3, GetGlyphSocketInfo(2)))",
        )
    })
    .expect("a VM")
    .unwrap();
    let sent: Vec<u32> = rx
        .try_iter()
        .filter_map(|c| match c {
            benilla_session::net::ClientCommand::RemoveGlyph { socket } => Some(socket),
            _ => None,
        })
        .collect();
    assert_eq!(
        sent,
        vec![1],
        "socket 2 alone, sent before the chunk returned"
    );
    assert_eq!(left, i64::from(spell), "the glyph waits for the server");
}

// ── Chat channels: the records read live, the list's update and the roster's names (#1283) ──────

/// `SMSG_CHANNEL_NOTIFY` for `channel`.
fn channel_notice(
    notice: u8,
    channel: &str,
    tail: benilla_protocol::messages::ChannelNoticeTail,
) -> SessionEvent {
    SessionEvent::ChannelNotify {
        notice,
        channel: channel.into(),
        tail,
    }
}

/// Our `YOU_JOINED` and `YOU_LEFT` for `channel`.
/// The join verb ahead of its confirm: 12340 claims the record at the join (`0x507c47`), and a
/// `YOU_JOINED` with no record writes nothing (`0x5078a4`).
fn join_charz(rig: &mut Rig) {
    if !rig
        .app
        .world()
        .contains_resource::<benilla_session::net::NetCommands>()
    {
        let (tx, _rx) = crossbeam_channel::unbounded();
        rig.app
            .insert_resource(benilla_session::net::NetCommands(tx));
    }
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("JoinChannelByName('Charz')"))
        .expect("a VM")
        .unwrap();
}

fn joined_notice(channel: &str) -> SessionEvent {
    use benilla_protocol::messages::{channel_notice, ChannelNoticeTail};
    channel_notice(
        channel_notice::YOU_JOINED,
        channel,
        ChannelNoticeTail::YouJoined {
            flags: 0,
            instance: 0,
            text: None,
        },
    )
}

fn left_notice(channel: &str) -> SessionEvent {
    use benilla_protocol::messages::{channel_notice, ChannelNoticeTail};
    channel_notice(
        channel_notice::YOU_LEFT,
        channel,
        ChannelNoticeTail::YouLeft { constant: false },
    )
}

/// The channel events and the auction marker (`|`), with the channel verbs' answers at each.
fn channel_order(seen: &[Seen]) -> Vec<String> {
    seen.iter()
        .filter_map(|s| match s.event.as_str() {
            "CHANNEL_UI_UPDATE" | "CHANNEL_COUNT_UPDATE" | "CHANNEL_ROSTER_UPDATE" => {
                Some(s.line(&["chan1", "chanl", "roster1"]))
            }
            "CHAT_MSG_CHANNEL_NOTICE" => Some(format!(
                "{} {} | {}",
                s.event,
                s.args.split(' ').next().unwrap_or_default(),
                s.line(&["chan1", "chanl"])
                    .split(" | ")
                    .nth(1)
                    .unwrap_or_default()
            )),
            "AUCTION_HOUSE_DISABLED" => Some("|".to_string()),
            _ => None,
        })
        .collect()
}

/// The join's confirm relists in its handler before the notice line (`0x507880` -> `0x505d40`);
/// the leave marks the record left and relists before its line (`0x507900`: `0x50792c`,
/// `0x507a18`), then drops it and relists again after (`0x50eaa5` -> `0x507a30`, `0x507a78`), and
/// `GetChannelName` and `GetChannelList` read the records at each event (`0xbcf094`): a left record
/// answers neither from the first relist on. Each fires between the packets around it.
#[test]
fn a_join_and_a_leave_relist_in_their_handlers_and_read_the_records_live() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    join_charz(&mut rig);
    let seen = rig.packets(
        vec![
            closed_house(),
            joined_notice("Charz"),
            closed_house(),
            left_notice("Charz"),
            closed_house(),
        ],
        1,
    );
    assert_eq!(
        channel_order(&seen),
        [
            "|",
            "CHANNEL_UI_UPDATE | chan1=Charz chanl=1,Charz roster1=nil",
            "CHAT_MSG_CHANNEL_NOTICE YOU_JOINED | chan1=Charz chanl=1,Charz",
            "|",
            "CHANNEL_UI_UPDATE | chan1=nil chanl= roster1=nil",
            "CHAT_MSG_CHANNEL_NOTICE YOU_LEFT | chan1=nil chanl=",
            "CHANNEL_UI_UPDATE | chan1=nil chanl= roster1=nil",
            "|",
        ]
    );
}

/// The channel records outlive the UI shutdown's `PLAYER_LEAVING_WORLD` (`0x528edc`) and
/// `PLAYER_LOGOUT`: the game shutdown runs the UI's (`0x529163` -> `0x528f00`) before the chat's
/// (`0x529172` -> `0x5072b0`), so a logout handler still reads the joined channel.
#[test]
fn the_channels_answer_at_the_logout_events() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    join_charz(&mut rig);
    rig.packets(vec![joined_notice("Charz")], 1);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "RegisterCVar('charzChanLeaving', '-') RegisterCVar('charzChanLogout', '-') \
             local f = CreateFrame('Frame') \
             f:RegisterEvent('PLAYER_LEAVING_WORLD') f:RegisterEvent('PLAYER_LOGOUT') \
             f:SetScript('OnEvent', function(_, e) \
               local n = GetChannelName('Charz') \
               SetCVar(e == 'PLAYER_LOGOUT' and 'charzChanLogout' or 'charzChanLeaving', \
                 n .. ':' .. table.concat({ GetChannelList() }, ',')) end)",
        )
    })
    .expect("a VM")
    .unwrap();
    crate::game_destroy::destroy_game(rig.app.world_mut(), crate::game_destroy::GameEnd::Logout);
    let cvars = rig.app.world().resource::<crate::host::cvars::Cvars>();
    assert_eq!(cvars.get("charzChanLeaving"), Some("1:1,Charz"));
    assert_eq!(cvars.get("charzChanLogout"), Some("1:1,Charz"));
}

/// A dropped socket leaves the records alone until the chat shutdown (`0x529172` -> `0x5072b0`), so
/// the UI shutdown ahead of it, the save's (`0x529053`), still reads them: on an unattended
/// reconnect, at the re-entry.
#[test]
fn a_dropped_session_keeps_the_channels_for_the_ui_shutdown() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    join_charz(&mut rig);
    rig.packets(vec![joined_notice("Charz")], 1);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "RegisterCVar('charzChanDropped', '-') local f = CreateFrame('Frame') \
             f:RegisterEvent('PLAYER_LOGOUT') f:SetScript('OnEvent', function() \
               SetCVar('charzChanDropped', table.concat({ GetChannelList() }, ',')) end)",
        )
    })
    .expect("a VM")
    .unwrap();
    rig.app
        .world_mut()
        .write_message(crate::net::DisconnectedMessage {
            reason: "socket".into(),
            end: benilla_protocol::SessionEnd::Lost,
            session_over: false,
            kick_reason: 0,
        });
    rig.run(1);
    rig.app
        .world_mut()
        .resource_mut::<NextState<benilla_session::char_select::ClientState>>()
        .set(benilla_session::char_select::ClientState::InWorld);
    rig.run(2);
    let cvars = rig.app.world().resource::<crate::host::cvars::Cvars>();
    assert_eq!(cvars.get("charzChanDropped"), Some("1,Charz"));
}

/// A reload reads the records where they live: the fresh files' `GetChannelName` answers the joined
/// channel from `PLAYER_LOGIN` on, and nothing relists, as 12340's UI load fires no
/// `CHANNEL_UI_UPDATE`.
#[test]
fn a_reload_reads_the_joined_channels_with_no_relist() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    join_charz(&mut rig);
    rig.packets(vec![joined_notice("Charz")], 1);
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .expect("a VM")
        .unwrap();
    rig.run(4);
    let seen = rig.take();
    assert_eq!(
        pin(
            &seen,
            &["PLAYER_LOGIN", "CHANNEL_UI_UPDATE"],
            &["chan1", "chann"]
        ),
        ["PLAYER_LOGIN | chan1=Charz chann=2"]
    );
}

/// The selected channel's display list (`0x503990`) waits on a member's name; the name answer's
/// callback (`0x4ffe30`) fires the count and the roster in the answer's handler, with the roster
/// reading the name, in whichever order the two packets come. A name cached before the list fires
/// them in the list's handler.
#[test]
fn the_roster_fires_at_its_last_name_in_either_packet_order() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    join_charz(&mut rig);
    rig.packets(vec![joined_notice("Charz")], 1);
    // The custom header's one entry: group header, world header, custom header, Charz.
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("GetNumDisplayChannels() SetSelectedDisplayChannel(4) CHARZ_CHAN = 4")
    })
    .expect("a VM")
    .unwrap();
    const ANN: u64 = 0x41;
    const BOB: u64 = 0x42;
    let list = |guid| SessionEvent::ChannelList {
        display: true,
        channel: "Charz".into(),
        flags: 0,
        members: vec![(guid, 0)],
    };
    let seen = rig.packets(
        vec![
            list(ANN),
            closed_house(),
            name_answer(ANN, "Ann"),
            closed_house(),
        ],
        1,
    );
    assert_eq!(
        channel_order(&seen),
        [
            "|",
            "CHANNEL_COUNT_UPDATE 4 1 | chan1=Charz chanl=1,Charz roster1=Ann",
            "CHANNEL_ROSTER_UPDATE 4 1 | chan1=Charz chanl=1,Charz roster1=Ann",
            "|",
        ],
        "the list waits; the answer's handler fires the roster"
    );
    assert!(
        rx.try_iter().any(|c| matches!(
            c,
            benilla_session::net::ClientCommand::NameQuery { guid: ANN }
        )),
        "the list asks the uncached name"
    );
    let seen = rig.packets(
        vec![
            name_answer(BOB, "Bob"),
            closed_house(),
            list(BOB),
            closed_house(),
        ],
        1,
    );
    assert_eq!(
        channel_order(&seen),
        [
            "|",
            "CHANNEL_COUNT_UPDATE 4 1 | chan1=Charz chanl=1,Charz roster1=Bob",
            "CHANNEL_ROSTER_UPDATE 4 1 | chan1=Charz chanl=1,Charz roster1=Bob",
            "|",
        ],
        "a cached name: the list's own handler fires the roster"
    );
}

/// The roster's name callback (`0x4ffe30`) joins the chat module's callbacks on the record in the
/// order they were registered (`0x67d880` appends, `0x680d03`-`0x680d2c` runs): an uncached
/// speaker's line asked first adds before the roster fires, and a display list asked first fires
/// the roster before the line, at the one name answer.
#[test]
fn the_roster_and_a_held_line_run_in_registration_order() {
    const EVENTS: &[&str] = &[
        "CHAT_MSG_SAY",
        "CHANNEL_COUNT_UPDATE",
        "CHANNEL_ROSTER_UPDATE",
    ];
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    join_charz(&mut rig);
    rig.packets(vec![joined_notice("Charz")], 1);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("GetNumDisplayChannels() SetSelectedDisplayChannel(4)")
    })
    .expect("a VM")
    .unwrap();
    let list = |guid| SessionEvent::ChannelList {
        display: true,
        channel: "Charz".into(),
        flags: 0,
        members: vec![(guid, 0)],
    };
    for (line_first, guid, name) in [(true, 0x61, "Ann"), (false, 0x62, "Bob")] {
        let asks = if line_first {
            vec![say_from(guid, "hi"), list(guid)]
        } else {
            vec![list(guid), say_from(guid, "hi")]
        };
        let seen = rig.packets(asks, 2);
        assert!(
            fired(&seen, EVENTS).is_empty(),
            "{:?}",
            fired(&seen, EVENTS)
        );
        let seen = rig.packets(vec![name_answer(guid, name)], 2);
        let expected: &[&str] = if line_first {
            &[
                "CHAT_MSG_SAY",
                "CHANNEL_COUNT_UPDATE",
                "CHANNEL_ROSTER_UPDATE",
            ]
        } else {
            &[
                "CHANNEL_COUNT_UPDATE",
                "CHANNEL_ROSTER_UPDATE",
                "CHAT_MSG_SAY",
            ]
        };
        assert_eq!(
            fired(&seen, EVENTS),
            expected,
            "line registered first: {line_first}"
        );
    }
}

/// The confirmed join writes the notice's flags byte into the record (`0x5078e1`, `0x5078eb`), so a
/// display list carrying the same flags finds them equal at `0x503a62` and fires nothing; one with
/// other flags fires `CHANNEL_FLAGS_UPDATED`.
#[test]
fn the_join_writes_its_flags_and_an_equal_display_list_fires_nothing() {
    use benilla_protocol::messages::{channel_notice, ChannelNoticeTail};
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    join_charz(&mut rig);
    rig.packets(
        vec![channel_notice(
            channel_notice::YOU_JOINED,
            "Charz",
            ChannelNoticeTail::YouJoined {
                flags: 0x18,
                instance: 0,
                text: None,
            },
        )],
        1,
    );
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("GetNumDisplayChannels() SetSelectedDisplayChannel(4)")
    })
    .expect("a VM")
    .unwrap();
    let list = |flags| SessionEvent::ChannelList {
        display: true,
        channel: "Charz".into(),
        flags,
        members: Vec::new(),
    };
    let seen = rig.packets(vec![list(0x18)], 1);
    assert!(
        fired(&seen, &["CHANNEL_FLAGS_UPDATED"]).is_empty(),
        "the join's flags are the record's"
    );
    let seen = rig.packets(vec![list(0x1a)], 1);
    assert_eq!(
        fired(&seen, &["CHANNEL_FLAGS_UPDATED"]),
        ["CHANNEL_FLAGS_UPDATED"]
    );
}

/// The voice notices write the record's flags byte ahead of their line and rebuild after it
/// (`0x50e9b0`, `0x50ea4d`, `0x50e9f2`; `0x50eaf3` -> `0x504840`): `VOICE_ON` fires its line then
/// `CHANNEL_UI_UPDATE`, `VOICE_ENABLED` only the rebuild, and a display list then compares against
/// the written byte (`0x503a62`). A notice for a channel with no record writes and rebuilds nothing.
#[test]
fn the_voice_notices_write_the_record_and_rebuild_after_the_line() {
    use benilla_protocol::messages::{channel_notice, ChannelNoticeTail};
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    join_charz(&mut rig);
    rig.packets(
        vec![channel_notice(
            channel_notice::YOU_JOINED,
            "Charz",
            ChannelNoticeTail::YouJoined {
                flags: 0x18,
                instance: 0,
                text: None,
            },
        )],
        1,
    );
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("GetNumDisplayChannels() SetSelectedDisplayChannel(4)")
    })
    .expect("a VM")
    .unwrap();
    let voice =
        |notice, channel: &str| channel_notice(notice, channel, ChannelNoticeTail::Actor(ME));
    let list = |flags| SessionEvent::ChannelList {
        display: true,
        channel: "Charz".into(),
        flags,
        members: Vec::new(),
    };
    const EVENTS: &[&str] = &[
        "CHAT_MSG_CHANNEL_NOTICE_USER",
        "CHANNEL_UI_UPDATE",
        "CHANNEL_FLAGS_UPDATED",
        "AUCTION_HOUSE_DISABLED",
    ];
    let seen = rig.packets(
        vec![
            voice(channel_notice::VOICE_ON, "Charz"),
            closed_house(),
            list(0x98),
        ],
        1,
    );
    assert_eq!(
        fired(&seen, EVENTS),
        [
            "CHAT_MSG_CHANNEL_NOTICE_USER",
            "CHANNEL_UI_UPDATE",
            "AUCTION_HOUSE_DISABLED"
        ],
        "the line, then the rebuild; the list's 0x98 is the record's"
    );
    let seen = rig.packets(
        vec![
            voice(channel_notice::VOICE_OFF, "Charz"),
            closed_house(),
            list(0x18),
        ],
        1,
    );
    assert_eq!(
        fired(&seen, EVENTS),
        [
            "CHAT_MSG_CHANNEL_NOTICE_USER",
            "CHANNEL_UI_UPDATE",
            "AUCTION_HOUSE_DISABLED"
        ],
        "the clear brings the record back to 0x18"
    );
    let seen = rig.packets(
        vec![
            voice(channel_notice::VOICE_ENABLED, "Charz"),
            closed_house(),
            list(0x98),
        ],
        1,
    );
    assert_eq!(
        fired(&seen, EVENTS),
        ["CHANNEL_UI_UPDATE", "AUCTION_HOUSE_DISABLED"],
        "the set adds no line"
    );
    let seen = rig.packets(vec![voice(channel_notice::VOICE_ON, "Elsewhere")], 1);
    assert_eq!(
        fired(&seen, EVENTS),
        ["CHAT_MSG_CHANNEL_NOTICE_USER"],
        "no record: the line alone"
    );
}

/// The roster's callback is registered only on a member the cache missed at list time (`0x503bdb`):
/// a re-answer for a member that was cached then (here after `SMSG_INVALIDATE_PLAYER`) leaves the
/// count, and the uncached member's answer fires the count and the roster.
#[test]
fn a_cached_members_answer_leaves_the_rosters_count() {
    const EVENTS: &[&str] = &["CHANNEL_COUNT_UPDATE", "CHANNEL_ROSTER_UPDATE"];
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    join_charz(&mut rig);
    rig.packets(vec![joined_notice("Charz")], 1);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("GetNumDisplayChannels() SetSelectedDisplayChannel(4)")
    })
    .expect("a VM")
    .unwrap();
    const ANN: u64 = 0x71;
    const CAL: u64 = 0x73;
    rig.packets(vec![name_answer(CAL, "Cal")], 1);
    let seen = rig.packets(
        vec![SessionEvent::ChannelList {
            display: true,
            channel: "Charz".into(),
            flags: 0,
            members: vec![(ANN, 0), (CAL, 0)],
        }],
        1,
    );
    assert!(fired(&seen, EVENTS).is_empty(), "Ann's name is out");
    let seen = rig.packets(
        vec![
            SessionEvent::InvalidatePlayer { guid: CAL },
            name_answer(CAL, "Cal"),
        ],
        1,
    );
    assert!(
        fired(&seen, EVENTS).is_empty(),
        "Cal's record carries no roster callback"
    );
    let seen = rig.packets(vec![name_answer(ANN, "Ann")], 1);
    assert_eq!(fired(&seen, EVENTS), EVENTS);
}

/// `JoinChannelByName("General")` sends the join and claims a zone channel's record inside the call
/// (`0x507a80`) with no `CHANNEL_UI_UPDATE`, and `GetChannelName` reads the claimed record in the
/// same chunk; the zone walk's rename relists nothing either (`0x508090` calls no `0x505d40`), and
/// the next `GetChannelName` reads the renamed record.
#[test]
fn a_join_verb_and_the_walks_rename_claim_records_with_no_relist() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    // The rig has no asset chain: `ChatChannels.dbc` is read here, as the startup load reads it.
    let data = benilla_formats::wow_data().expect("install");
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::chat::ChannelState>()
        .channels =
        benilla_formats::load_chat_channels_catalog(&mut chain).expect("ChatChannels.dbc");
    let areas = benilla_formats::load_area_table_catalog(&mut chain).expect("AreaTable.dbc");
    rig.app
        .insert_resource(crate::game_world::area::AreaTableRes(areas));
    rig.run(1);
    rig.take();
    // Elwynn Forest, the zone id the verbs compose the catalog for.
    rig.app.insert_resource(crate::game_world::area::ZoneIds {
        zone: 12,
        area: 12,
        ..Default::default()
    });
    let number = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("JoinChannelByName('General')")?;
        s.eval::<i64>("return (GetChannelName('General - Elwynn Forest'))")
    })
    .expect("a VM")
    .unwrap();
    assert_ne!(number, 0, "the record is claimed inside the call");
    assert!(
        rx.try_iter().any(|c| matches!(
            c,
            benilla_session::net::ClientCommand::JoinChannel { ref name, .. } if name == "General - Elwynn Forest"
        )),
        "the join went out inside the call"
    );
    rig.run(2);
    assert!(
        fired(&rig.take(), &["CHANNEL_UI_UPDATE"]).is_empty(),
        "the join verb relists nothing"
    );
    crate::windows::chat::apply_walk(
        &[crate::windows::chat::WalkStep::Rename {
            old: "General - Elwynn Forest".into(),
            new: "General - Westfall".into(),
        }],
        &mut rig
            .app
            .world_mut()
            .resource_mut::<crate::windows::chat::ChannelState>(),
        &benilla_session::net::NetCommands(crossbeam_channel::unbounded().0),
    );
    rig.run(2);
    assert!(
        fired(&rig.take(), &["CHANNEL_UI_UPDATE"]).is_empty(),
        "the walk's rename relists nothing"
    );
    // The name leg finds the record whatever its state (`0x4fe8e4`).
    let renamed = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<i64>("return (GetChannelName('General - Westfall'))")
    })
    .expect("a VM")
    .unwrap();
    assert_eq!(renamed, number, "the record read at the call");
}

/// The join's record is in state 1 until its `YOU_JOINED` (`0x5077a7`, `0x5078b3`): the number leg
/// misses (`0x4fe8a3`), the name leg finds it (`0x4fe8e4`), `GetChannelList` and `ListChannels`
/// skip it (`0x4fe681`, `0x50db1a`), a `CHANNEL` send to its number goes nowhere (`0x50d565`) and
/// `LeaveChannelByName` sends nothing (`0x5095b8`); the confirm makes each read it.
#[test]
fn a_join_awaiting_its_confirm_reads_as_joined_by_nothing() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    join_charz(&mut rig);
    rx.try_iter().for_each(drop);
    const READ: &str = "local n, name, i = GetChannelName(1)
        local byname = GetChannelName('Charz')
        return table.concat({ n, tostring(name), i, byname, select('#', GetChannelList()) }, ',')";
    let read = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<String>(READ))
            .expect("a VM")
            .unwrap()
    };
    let lines = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.run(
                "LINES = {} local f = CreateFrame('Frame') f:RegisterEvent('CHAT_MSG_CHANNEL_LIST')
                 f:SetScript('OnEvent', function(_, _, text) LINES[#LINES + 1] = text end)
                 ListChannels() f:UnregisterAllEvents()",
            )?;
            s.eval::<String>("return table.concat(LINES, '|')")
        })
        .expect("a VM")
        .unwrap()
    };
    let sends = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.run("SendChatMessage('hi', 'CHANNEL', nil, 1) LeaveChannelByName('Charz')")
        })
        .expect("a VM")
        .unwrap();
        rx.try_iter()
            .filter(|c| {
                matches!(
                    c,
                    benilla_session::net::ClientCommand::LeaveChannel { .. }
                        | benilla_session::net::ClientCommand::Chat { .. }
                )
            })
            .count()
    };
    // A member's join shows only on a record in state 0, and asks no name before (`0x4fdf19`).
    const ANN: u64 = 0x51;
    let member = || {
        channel_notice(
            benilla_protocol::messages::channel_notice::JOINED,
            "Charz",
            benilla_protocol::messages::ChannelNoticeTail::Guid(ANN),
        )
    };
    let seen = rig.packets(vec![member()], 1);
    assert!(fired(&seen, &["CHAT_MSG_CHANNEL_JOIN"]).is_empty());
    assert!(
        !rx.try_iter().any(|c| matches!(
            c,
            benilla_session::net::ClientCommand::NameQuery { guid: ANN }
        )),
        "the pending record's member notice ends before the name ask"
    );
    assert_eq!(read(&mut rig), "0,nil,0,1,0", "pending: only the name leg");
    assert_eq!(lines(&mut rig), "", "ListChannels skips the pending record");
    assert_eq!(
        sends(&mut rig),
        0,
        "neither the send nor the leave goes out"
    );
    rig.packets(vec![joined_notice("Charz"), name_answer(ANN, "Ann")], 1);
    let seen = rig.packets(vec![member()], 1);
    assert_eq!(
        fired(&seen, &["CHAT_MSG_CHANNEL_JOIN"]),
        ["CHAT_MSG_CHANNEL_JOIN"]
    );
    assert_eq!(read(&mut rig), "1,Charz,0,1,2", "confirmed: every leg");
    assert_eq!(lines(&mut rig), "[1. Charz] ");
    assert_eq!(sends(&mut rig), 2, "the send and the leave go out");
}

/// A combat line's uncached item: the tradeskill line asks its record with its callback and shows
/// nothing (`0x50bdb1`); the answer runs the record's callbacks in ask order (`0x67ca30`), the
/// line's composing it again (`0x4fb970`) before a later asker's runs, and a missing record shows
/// nothing (`0x4fb977`).
#[test]
fn a_combat_lines_item_callback_runs_in_ask_order() {
    use benilla_protocol::messages::{ExecuteLog, SpellLogExecute};
    const CRAFTED: u32 = 591_101;
    const MISSING: u32 = 591_102;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let create = |item_entry| {
        SessionEvent::SpellLogExecute(SpellLogExecute {
            caster: ME,
            spell_id: 2_329,
            effects: vec![(24, vec![ExecuteLog::CreateItem { item_entry }])],
        })
    };
    let events = &["CHAT_MSG_TRADESKILLS", "TRAINER_DESCRIPTION_UPDATE"];
    let seen = rig.packets(vec![create(CRAFTED)], 2);
    assert!(
        pin(&seen, events, &[]).is_empty(),
        "nothing before the record"
    );
    // A later asker on the same record.
    rig.app
        .world_mut()
        .non_send_resource_mut::<crate::items::RecordWaits>()
        .wait(CRAFTED, crate::items::RecordWait::Trainer, false);
    let seen = rig.packets(
        vec![SessionEvent::ItemTemplate {
            entry: CRAFTED,
            info: Some(Box::new(crate::items::test_template("Charz Elixir"))),
        }],
        2,
    );
    let pinned = pin(&seen, events, &[]);
    assert_eq!(pinned.len(), 2, "{pinned:?}");
    assert!(
        pinned[0].starts_with("CHAT_MSG_TRADESKILLS") && pinned[0].contains("Charz Elixir"),
        "{pinned:?}"
    );
    assert_eq!(pinned[1], "TRAINER_DESCRIPTION_UPDATE");
    rig.packets(vec![create(MISSING)], 2);
    let seen = rig.packets(
        vec![SessionEvent::ItemTemplate {
            entry: MISSING,
            info: None,
        }],
        2,
    );
    assert!(
        pin(&seen, events, &[]).is_empty(),
        "a missing record shows nothing"
    );
}

// ── The combat log (#1285) ───────────────────────────────────────────────────────────────────────

/// A creature no create named, whose record the log asks for.
const KOBOLD: u64 = 0xF130_0006_0100_0002;
/// `KOBOLD`'s template entry.
const KOBOLD_ENTRY: u32 = 0x601;

/// A landed melee swing of ours on `victim`.
pub(super) fn swing(victim: u64, damage: u32) -> SessionEvent {
    SessionEvent::AttackerState(benilla_protocol::messages::AttackerState {
        attacker: ME,
        victim,
        hit_info: benilla_protocol::messages::hit_info::AFFECTS_VICTIM,
        damage,
        overkill: 0,
        victim_state: 1,
        absorb: 0,
        resist: 0,
        blocked: 0,
        melee_spell_id: 0,
        school_mask: 1,
    })
}

/// The creature record's answer for `entry`, named `name`.
fn creature_name(entry: u32, name: &str) -> SessionEvent {
    SessionEvent::CreatureName {
        entry,
        name: Some(name.into()),
        subname: None,
        cursor_name: None,
        creature_type: Some(7),
        pet_family: 0,
        rank: 0,
        type_flags: 0,
        display_id: 0,
        civilian: false,
        racial_leader: false,
        modifiers: (1.0, 1.0),
        kill_credits: [0; 2],
        quest_items: [0; 6],
        movement_id: 0,
        other_display_ids: [0; 3],
    }
}

/// The combat log's events and `events`, a log event as its sub-event, dest name and amount (the
/// timestamp aside), each with `verbs`' answers.
fn log_pin(seen: &[Seen], events: &[&str], verbs: &[&str]) -> Vec<String> {
    seen.iter()
        .filter(|s| s.event.starts_with("COMBAT_LOG_EVENT") || events.contains(&s.event.as_str()))
        .map(|s| {
            if !s.event.starts_with("COMBAT_LOG_EVENT") {
                return s.line(verbs);
            }
            let args: Vec<&str> = s.args.split(' ').collect();
            let mut seen = s.clone();
            seen.args = [args.get(1), args.get(6), args.get(8)]
                .into_iter()
                .map(|a| a.copied().unwrap_or("?"))
                .collect::<Vec<_>>()
                .join(" ");
            seen.line(verbs)
        })
        .collect()
}

/// Each combat packet's entry fires its log events inside its handler, in wire order with the
/// other handlers' events: `0x7512b0` links the swing inline (`0x751402`) and sends it at once
/// (`0x751432` -> `0x74f910`), before the next packet's handler runs. The entry is in the store at
/// its event (`CombatLogGetNumEntries` `0x74fa70`).
#[test]
fn a_swing_logs_inside_its_handler_in_wire_order() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    let seen = rig.packets(vec![swing(ME, 7), control(false), swing(ME, 9)], 2);
    assert_eq!(
        log_pin(&seen, &["PLAYER_CONTROL_LOST"], &["clnum", "clpass"]),
        vec![
            "COMBAT_LOG_EVENT SWING_DAMAGE Probesix 7 | clnum=1 clpass=1",
            "COMBAT_LOG_EVENT_UNFILTERED SWING_DAMAGE Probesix 7 | clnum=1 clpass=1",
            "PLAYER_CONTROL_LOST | clnum=1 clpass=1",
            "COMBAT_LOG_EVENT SWING_DAMAGE Probesix 9 | clnum=2 clpass=2",
            "COMBAT_LOG_EVENT_UNFILTERED SWING_DAMAGE Probesix 9 | clnum=2 clpass=2",
        ]
    );
}

/// An entry naming a creature whose record is not cached waits for the answer (`0x74fd40` ->
/// `0x74f720` sets its mask), holding every later entry behind it (`0x74ff39`): nothing fires and
/// the count stops at it (`0x74faa9`). The record's answer runs the entry's callback
/// (`0x74fe90`), which sends it named and the ready one behind it, inside that handler; both are
/// in the store at the first one's event.
#[test]
fn an_unnamed_creature_holds_the_log_until_its_record_answers() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    let held = rig.packets(vec![swing(KOBOLD, 5), swing(ME, 6)], 2);
    assert_eq!(log_pin(&held, &[], &["clnum"]), Vec::<String>::new());
    assert_eq!(rig.live_now().line(&["clnum"]), "NOW | clnum=0");
    let seen = rig.packets(
        vec![creature_name(KOBOLD_ENTRY, "Kobold"), control(false)],
        2,
    );
    assert_eq!(
        log_pin(&seen, &["PLAYER_CONTROL_LOST"], &["clnum"]),
        vec![
            "COMBAT_LOG_EVENT SWING_DAMAGE Kobold 5 | clnum=2",
            "COMBAT_LOG_EVENT_UNFILTERED SWING_DAMAGE Kobold 5 | clnum=2",
            "COMBAT_LOG_EVENT SWING_DAMAGE Probesix 6 | clnum=2",
            "COMBAT_LOG_EVENT_UNFILTERED SWING_DAMAGE Probesix 6 | clnum=2",
            "PLAYER_CONTROL_LOST | clnum=2",
        ]
    );
}

/// A `COMBAT_LOG_EVENT` listener that calls `CombatLogClearEntries` recycles the sending entry
/// (`0x751120` -> `0x750390`, the send cursor nulled at `0x7503a8`); `COMBAT_LOG_EVENT_UNFILTERED`
/// still fires off the values pushed before it (`0x74f9ba`). 12340 then reads the null cursor at
/// `0x74fa09` and dereferences it at `0x74fa0f` (and at `0x74f9e3` while logging), an access
/// violation; benilla ends the send loop there and the next entry logs as the first.
#[test]
fn a_listener_clearing_the_log_ends_the_send_loop() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    lua(
        &mut rig,
        r#"
local f = CreateFrame("Frame")
f:RegisterEvent("COMBAT_LOG_EVENT")
f:SetScript("OnEvent", function(self)
    self:UnregisterAllEvents()
    CombatLogClearEntries()
end)
"#,
    );
    let seen = rig.packets(vec![swing(ME, 7), control(false), swing(ME, 9)], 2);
    assert_eq!(
        log_pin(&seen, &["PLAYER_CONTROL_LOST"], &["clnum"]),
        vec![
            "COMBAT_LOG_EVENT SWING_DAMAGE Probesix 7 | clnum=0",
            "COMBAT_LOG_EVENT_UNFILTERED SWING_DAMAGE Probesix 7 | clnum=0",
            "PLAYER_CONTROL_LOST | clnum=0",
            "COMBAT_LOG_EVENT SWING_DAMAGE Probesix 9 | clnum=1",
            "COMBAT_LOG_EVENT_UNFILTERED SWING_DAMAGE Probesix 9 | clnum=1",
        ]
    );
}

/// An allocation past the retention time recycles the oldest entry (`0x75043f` -> `0x750390`);
/// when that is the pending one, still waiting on a name that never answers, the cursor moves to
/// the next (`0x7503b0`). 12340 sends nothing there and the ready entries behind it never fire
/// again; benilla sends them in order from the new pending entry, then the new one.
#[test]
fn recycling_a_waiting_entry_sends_the_ready_ones_behind_it() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    let held = rig.packets(vec![swing(KOBOLD, 5), swing(ME, 6), swing(ME, 7)], 2);
    assert_eq!(log_pin(&held, &[], &["clnum"]), Vec::<String>::new());
    lua(&mut rig, "SetCVar('combatLogRetentionTime', '0')");
    let seen = rig.packets(vec![swing(ME, 8), control(false)], 2);
    assert_eq!(
        log_pin(&seen, &["PLAYER_CONTROL_LOST"], &["clnum"]),
        vec![
            "COMBAT_LOG_EVENT SWING_DAMAGE Probesix 6 | clnum=2",
            "COMBAT_LOG_EVENT_UNFILTERED SWING_DAMAGE Probesix 6 | clnum=2",
            "COMBAT_LOG_EVENT SWING_DAMAGE Probesix 7 | clnum=2",
            "COMBAT_LOG_EVENT_UNFILTERED SWING_DAMAGE Probesix 7 | clnum=2",
            "COMBAT_LOG_EVENT SWING_DAMAGE Probesix 8 | clnum=3",
            "COMBAT_LOG_EVENT_UNFILTERED SWING_DAMAGE Probesix 8 | clnum=3",
            "PLAYER_CONTROL_LOST | clnum=3",
        ]
    );
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::spell::combat_log::CombatLog>()
            .waits_held(),
        0,
        "the recycled entry's name callback is cancelled (`0x7503e9` -> `0x750270`)"
    );
}

/// `CombatLogClearEntries` recycles every entry (`0x751120` -> `0x750390`), and each recycle
/// cancels the entry's name callbacks (`0x7503d0`, `0x7503e9` -> `0x750270`): the name's later
/// answer finds nothing to send.
#[test]
fn clearing_the_log_cancels_its_name_waits() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    let held = rig.packets(vec![swing(KOBOLD, 5), swing(ME, 6)], 2);
    assert_eq!(log_pin(&held, &[], &["clnum"]), Vec::<String>::new());
    let waits = |rig: &Rig| {
        rig.app
            .world()
            .resource::<crate::spell::combat_log::CombatLog>()
            .waits_held()
    };
    assert_eq!(waits(&rig), 1, "the kobold's entry waits on its name");
    lua(&mut rig, "CombatLogClearEntries()");
    assert_eq!(waits(&rig), 0);
    let seen = rig.packets(
        vec![creature_name(KOBOLD_ENTRY, "Kobold"), control(false)],
        2,
    );
    assert_eq!(
        log_pin(&seen, &["PLAYER_CONTROL_LOST"], &["clnum"]),
        vec!["PLAYER_CONTROL_LOST | clnum=0"]
    );
}

// ── Combat feedback, combat text and threat (#1289) ──────────────────────────────────────────────

/// A swing from `attacker` on `victim` for `damage`, physical.
fn swing_by(attacker: u64, victim: u64, damage: u32) -> SessionEvent {
    let SessionEvent::AttackerState(mut s) = swing(victim, damage) else {
        unreachable!()
    };
    s.attacker = attacker;
    SessionEvent::AttackerState(s)
}

/// A critical Fireball of `caster` on `target` for `damage`, fire school.
fn fireball_crit(caster: u64, target: u64, damage: u32) -> SessionEvent {
    SessionEvent::SpellDamageLog(benilla_protocol::messages::SpellDamageLog {
        target,
        caster,
        spell_id: 133,
        damage,
        overkill: 0,
        school: 4,
        absorbed: 0,
        resisted: 0,
        periodic: false,
        blocked: 0,
        hit_info: benilla_protocol::messages::spell_hit_info::CRIT,
    })
}

/// `UNIT_COMBAT` and `COMBAT_TEXT_UPDATE` fire inside their packet's handler, in wire order with
/// the other handlers' events. A swing whose attacker is not held plays the victim's round in the
/// handler (`0x756a01` -> `0x755e40` -> `0x755a60` -> `0x5133b0`), its word the victim state's, its
/// school the first sub-damage's, then logs it (`0x7512b0`), whose centre text follows. The damage
/// log logs first (`0x6d3a56` -> `0x751c40`, the centre text inside it), then signals the feedback
/// (`0x6d3a90` -> `0x513380`).
#[test]
fn combat_feedback_and_its_text_fire_inside_their_handlers_in_wire_order() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    lua(&mut rig, "CombatTextSetActiveUnit('player')");
    let seen = rig.packets(
        vec![
            swing_by(KOBOLD, ME, 7),
            control(false),
            fireball_crit(KOBOLD, ME, 300),
            control(true),
        ],
        2,
    );
    let events = &[
        "UNIT_COMBAT",
        "COMBAT_TEXT_UPDATE",
        "PLAYER_CONTROL_LOST",
        "PLAYER_CONTROL_GAINED",
    ];
    assert_eq!(
        pin(&seen, events, &[]),
        vec![
            "UNIT_COMBAT player WOUND  7 1",
            "COMBAT_TEXT_UPDATE DAMAGE 7",
            "PLAYER_CONTROL_LOST",
            "COMBAT_TEXT_UPDATE SPELL_DAMAGE_CRIT 300",
            "UNIT_COMBAT player WOUND CRITICAL 300 4",
            "PLAYER_CONTROL_GAINED",
        ]
    );
}

/// A held creature for the combat pins.
const MOB: u64 = 0xF130_0000_0C35_0031;

/// The held attacker's clip crossing its `$CAH` impact key, as the anim scanner reports it.
fn impact_key(rig: &mut Rig, attacker: u64) -> Vec<Seen> {
    let entity = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&attacker];
    rig.take();
    rig.app
        .world_mut()
        .write_message(crate::units::creature_anim::AnimSoundEvent {
            entity,
            ident: *b"$CAH",
            data: 0,
            anim_id: 0,
            pos: None,
            effect: None,
        });
    rig.run(2);
    rig.take()
}

/// A held attacker's round waits for its clip's key (`0x756800` caches it at `attacker+0xb98`):
/// its centre text fires inside the handler with the log (`0x7569c2` -> `0x7512b0`), and its
/// `UNIT_COMBAT` at the key (`0x756240` -> `0x755e40` -> `0x755a60` -> `0x5133b0`), after the
/// packets around it. A second round before the key flushes the first in the handler
/// (`0x756904` -> `0x756180` -> `0x755a60`), its `UNIT_COMBAT` ahead of the new round's text.
/// Both packet orders: the control packet after the rounds, and between them.
#[test]
fn a_held_attackers_round_signals_at_its_key_and_a_superseded_one_in_the_handler() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.packets(vec![mob_create(MOB)], 2);
    lua(&mut rig, "CombatTextSetActiveUnit('player')");
    let events = &[
        "UNIT_COMBAT",
        "COMBAT_TEXT_UPDATE",
        "PLAYER_CONTROL_LOST",
        "PLAYER_CONTROL_GAINED",
    ];
    let seen = rig.packets(
        vec![swing_by(MOB, ME, 5), swing_by(MOB, ME, 6), control(false)],
        2,
    );
    assert_eq!(
        pin(&seen, events, &[]),
        vec![
            "COMBAT_TEXT_UPDATE DAMAGE 5",
            "UNIT_COMBAT player WOUND  5 1",
            "COMBAT_TEXT_UPDATE DAMAGE 6",
            "PLAYER_CONTROL_LOST",
        ]
    );
    assert_eq!(
        pin(&impact_key(&mut rig, MOB), events, &[]),
        vec!["UNIT_COMBAT player WOUND  6 1"]
    );
    let seen = rig.packets(
        vec![swing_by(MOB, ME, 7), control(true), swing_by(MOB, ME, 8)],
        2,
    );
    assert_eq!(
        pin(&seen, events, &[]),
        vec![
            "COMBAT_TEXT_UPDATE DAMAGE 7",
            "PLAYER_CONTROL_GAINED",
            "UNIT_COMBAT player WOUND  7 1",
            "COMBAT_TEXT_UPDATE DAMAGE 8",
        ]
    );
    assert_eq!(
        pin(&impact_key(&mut rig, MOB), events, &[]),
        vec!["UNIT_COMBAT player WOUND  8 1"]
    );
    // The key consumed the record: a second key signals nothing.
    assert_eq!(
        pin(&impact_key(&mut rig, MOB), events, &[]),
        Vec::<String>::new()
    );
}

/// A held attacker's round on us selects it inside the handler when no target guid is held
/// (`0x756970`-`0x756990` -> `0x755020` -> `0x524bf0`), its select on the wire before any later
/// packet runs; with a target guid held, even one the object manager does not hold, nothing changes.
#[test]
fn a_round_on_us_selects_its_attacker_inside_the_handler_only_with_no_target_held() {
    const OTHER: u64 = 0xF130_0000_0C35_0099;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.packets(vec![mob_create(MOB)], 2);
    let selects = |rx: &crossbeam_channel::Receiver<benilla_session::net::ClientCommand>| {
        rx.try_iter()
            .filter_map(|c| match c {
                benilla_session::net::ClientCommand::SetSelection { guid } => Some(guid),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    selects(&rx);
    let selected = |rig: &Rig| rig.app.world().resource::<crate::target::Selection>().guid;
    // A guid-only target (`0xbd07b0` set, no object): the round selects nothing.
    rig.app
        .world_mut()
        .resource_mut::<crate::target::Selection>()
        .guid = Some(OTHER);
    crate::net::handlers::dispatch(rig.app.world_mut(), vec![swing_by(MOB, ME, 5)]);
    assert_eq!(selected(&rig), Some(OTHER));
    assert_eq!(selects(&rx), Vec::<u64>::new());
    // No target: the handler alone selects the attacker, no frame run.
    {
        let mut selection = rig
            .app
            .world_mut()
            .resource_mut::<crate::target::Selection>();
        selection.guid = None;
        selection.target = None;
    }
    crate::net::handlers::dispatch(rig.app.world_mut(), vec![swing_by(MOB, ME, 6)]);
    assert_eq!(selected(&rig), Some(MOB));
    assert_eq!(selects(&rx), vec![MOB]);
    // A round on someone else selects nothing.
    {
        let mut selection = rig
            .app
            .world_mut()
            .resource_mut::<crate::target::Selection>();
        selection.guid = None;
        selection.target = None;
    }
    crate::net::handlers::dispatch(rig.app.world_mut(), vec![swing_by(MOB, OTHER, 7)]);
    assert_eq!(selected(&rig), None);
    assert_eq!(selects(&rx), Vec::<u64>::new());
}

/// Our own round's steps (`0x756800`): the superseded round's feedback (`0x756904`), then the
/// auto-move end (`0x75699a`, `AUTOFOLLOW_END`), then the round's log and its centre text on the
/// cleared-follow path (`0x7569b6`, then `0x7569c2` -> `0x7512b0`). The mob's round on us selected it
/// first (`0x755020`).
#[test]
fn our_own_round_ends_the_follow_between_its_feedback_and_its_log() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.packets(vec![mob_create(MOB)], 2);
    rig.packets(vec![swing_by(MOB, ME, 1)], 2);
    assert_eq!(
        rig.app.world().resource::<crate::target::Selection>().guid,
        Some(MOB)
    );
    lua(&mut rig, "CombatTextSetActiveUnit('target')");
    let events = &["UNIT_COMBAT", "COMBAT_TEXT_UPDATE", "AUTOFOLLOW_END"];
    rig.packets(vec![swing_by(ME, MOB, 5)], 2);
    let now = crate::host::async_clock::now(rig.app.world());
    rig.app
        .world_mut()
        .resource_mut::<crate::player::FollowState>()
        .start(MOB, now);
    let seen = rig.packets(vec![swing_by(ME, MOB, 6)], 2);
    assert_eq!(
        pin(&seen, events, &[]),
        vec![
            "UNIT_COMBAT target WOUND  5 1",
            "AUTOFOLLOW_END",
            "COMBAT_TEXT_UPDATE DAMAGE 6",
        ]
    );
}

/// The select a round on us makes runs the setter's tail at its step (`0x524f38`-`0x524f54`):
/// `PLAYER_TARGET_CHANGED` fires inside the handler, ahead of the round's log (`0x756a0d` ->
/// `0x7512b0`), whose `COMBAT_TEXT_UPDATE` reads the new target, and ahead of the next round's
/// auto-move end (`0x75699a`); the frame after fires no second change.
#[test]
fn a_round_on_us_signals_its_select_before_its_log_and_the_next_rounds_follow_end() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.packets(vec![mob_create(MOB)], 2);
    assert_eq!(
        rig.app.world().resource::<crate::target::Selection>().guid,
        None
    );
    lua(
        &mut rig,
        "CombatTextSetActiveUnit('player')          local f = CreateFrame('Frame')          for _, e in ipairs({ 'PLAYER_TARGET_CHANGED', 'COMBAT_TEXT_UPDATE', 'AUTOFOLLOW_END' }) do            f:RegisterEvent(e) end          f:SetScript('OnEvent', function(_, e)            STABLE_LOG = STABLE_LOG or {}            STABLE_LOG[#STABLE_LOG + 1] = e .. ' ' .. tostring(UnitExists('target')) end)",
    );
    let now = crate::host::async_clock::now(rig.app.world());
    rig.app
        .world_mut()
        .resource_mut::<crate::player::FollowState>()
        .start(MOB, now);
    // The handlers alone, no frame run.
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![swing_by(MOB, ME, 5), swing_by(ME, MOB, 6)],
    );
    assert_eq!(
        lua(&mut rig, ""),
        vec![
            "PLAYER_TARGET_CHANGED 1",
            "COMBAT_TEXT_UPDATE 1",
            "AUTOFOLLOW_END 1",
        ]
    );
    rig.run(2);
    assert_eq!(lua(&mut rig, ""), Vec::<String>::new());
}

/// With `stopAutoAttackOnTargetChange` on, the round's select cancels auto-repeat after the
/// setter's `PLAYER_TARGET_CHANGED` (`0x524f54`, then `0x524f76`): a listener reads the repeat still
/// on and its packet goes out ahead of the cancel's, all inside the handler.
#[test]
fn a_round_on_us_cancels_the_repeat_after_its_select_signals() {
    use benilla_formats::{SpellCatalog, SpellDisplay};
    use benilla_protocol::messages::{ActionButton, ACTION_KIND_SPELL};
    const SHOOT: u32 = 5019;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.packets(vec![mob_create(MOB)], 2);
    {
        let world = rig.app.world_mut();
        world
            .resource_mut::<crate::windows::action::Spells>()
            .catalog = SpellCatalog::from_displays(std::collections::HashMap::from([(
            SHOOT,
            SpellDisplay {
                name: "Shoot".into(),
                attributes_ex2: 0x20,
                attributes_ex3: 0x0040_0000,
                ..Default::default()
            },
        )]));
        world
            .resource_mut::<crate::windows::action::ActionSlots>()
            .buttons
            .insert(
                0,
                ActionButton {
                    slot: 0,
                    action: SHOOT,
                    kind: ACTION_KIND_SPELL,
                },
            );
        world
            .resource_mut::<crate::windows::action::PlayerActions>()
            .spells = [SHOOT].into();
        world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(SHOOT);
        world.insert_resource(crate::target::StopAttackOnTargetChange(true));
    }
    lua(
        &mut rig,
        "local f = CreateFrame('Frame')          f:RegisterEvent('PLAYER_TARGET_CHANGED') f:RegisterEvent('STOP_AUTOREPEAT_SPELL')          f:SetScript('OnEvent', function(_, e)            STABLE_LOG = STABLE_LOG or {}            STABLE_LOG[#STABLE_LOG + 1] = e .. ' ' .. tostring(IsAutoRepeatAction(1))            if e == 'PLAYER_TARGET_CHANGED' then SendAddonMessage('p', 'x', 'WHISPER', 'Bob') end end)",
    );
    rx.try_iter().count();
    // The handler alone, no frame run.
    crate::net::handlers::dispatch(rig.app.world_mut(), vec![swing_by(MOB, ME, 5)]);
    assert_eq!(
        lua(&mut rig, ""),
        vec!["PLAYER_TARGET_CHANGED 1", "STOP_AUTOREPEAT_SPELL nil"]
    );
    let wire: Vec<&str> = rx
        .try_iter()
        .filter_map(|c| match c {
            benilla_session::net::ClientCommand::SetSelection { guid: MOB } => Some("select"),
            benilla_session::net::ClientCommand::AddonMessage { .. } => Some("addon"),
            benilla_session::net::ClientCommand::CancelAutoRepeat => Some("cancel"),
            _ => None,
        })
        .collect();
    assert_eq!(wire, ["select", "addon", "cancel"]);
}

/// `SMSG_PVP_CREDIT` (`0x50b6d0`): a held victim's line, then its `HONOR_GAINED` text
/// (`0x50b824`, then `0x50b82c` -> `0x74d4f0`); a victim not held shows neither (`0x50b709`).
#[test]
fn a_pvp_credit_sends_its_combat_text_only_behind_its_line() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.packets(vec![mob_create(MOB)], 2);
    let credit = |victim_guid: u64, honor: i32| {
        SessionEvent::PvpCredit(benilla_protocol::messages::PvpCredit {
            honor,
            victim_guid,
            victim_rank: -1,
        })
    };
    let events = &[
        "CHAT_MSG_COMBAT_HONOR_GAIN",
        "COMBAT_TEXT_UPDATE",
        "PLAYER_CONTROL_LOST",
        "PLAYER_CONTROL_GAINED",
    ];
    let seen = rig.packets(
        vec![
            credit(MOB, 12),
            control(false),
            credit(0x0700_0000_0000_0099, 30),
            control(true),
        ],
        2,
    );
    // The chat event's text, its empty trailing arguments aside.
    let pinned: Vec<String> = pin(&seen, events, &[])
        .into_iter()
        .map(|l| l.split("  ").next().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        pinned,
        vec![
            "CHAT_MSG_COMBAT_HONOR_GAIN Unknown dies, honorable kill (12 Honor Points)",
            "COMBAT_TEXT_UPDATE HONOR_GAINED 12",
            "PLAYER_CONTROL_LOST",
            "PLAYER_CONTROL_GAINED",
        ]
    );
}

/// A creature on the line, held, level 80.
fn mob_create(guid: u64) -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Unit,
        display_id: None,
        position: [-8949.0, -132.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        fields: ObjectFields::from_pairs(&[
            (2, 0x9),
            (FIELD_UNIT_HEALTH, 500),
            (FIELD_UNIT_MAXHEALTH, 500),
            (FIELD_UNIT_LEVEL, 80),
        ])
        .into_created(ObjectType::Unit),
    }
}

/// `SMSG_HIGHEST_THREAT_UPDATE` naming us the highest on `mob` at `threat`.
fn threat_on_us(mob: u64, threat: u32) -> SessionEvent {
    SessionEvent::ThreatUpdate(benilla_protocol::messages::ThreatUpdate {
        unit: mob,
        highest: Some(ME),
        entries: vec![(ME, threat)],
    })
}

/// The threat verbs read the mob's list at the call (`0x613a60`, `0x613b40` -> `0x7374c0`), so a
/// later packet's handler event reads what the update wrote, in both packet orders; the two
/// threat signals queue as unique signals (`0x737702`, `0x7419a7` -> `0x6143f0`) and fire after
/// the frame's packets (`0x614760`), once per token naming each unit. The clear takes our entry
/// and the list's highest (`0x734b00` -> `0x7345c0`), read at once.
#[test]
fn the_threat_verbs_read_the_list_live_and_its_signals_fire_after_the_packets() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.packets(vec![mob_create(MOB)], 2);
    let entity = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&MOB];
    {
        let mut selection = rig
            .app
            .world_mut()
            .resource_mut::<crate::target::Selection>();
        selection.guid = Some(MOB);
        selection.target = Some(entity);
    }
    rig.run(2);
    rig.take();
    let events = &[
        "UNIT_THREAT_SITUATION_UPDATE",
        "UNIT_THREAT_LIST_UPDATE",
        "PLAYER_CONTROL_LOST",
        "PLAYER_CONTROL_GAINED",
    ];
    let verbs = &["thr", "thrt", "thrd"];
    let seen = rig.packets(vec![control(false), threat_on_us(MOB, 500)], 2);
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "PLAYER_CONTROL_LOST | thr=nil thrt=nil thrd=nil",
            "UNIT_THREAT_SITUATION_UPDATE player | thr=3 thrt=3 thrd=1/3/100.0/255/500",
            "UNIT_THREAT_LIST_UPDATE target | thr=3 thrt=3 thrd=1/3/100.0/255/500",
        ]
    );
    let seen = rig.packets(
        vec![
            SessionEvent::ThreatClear { unit: MOB },
            control(true),
            threat_on_us(MOB, 700),
            control(false),
        ],
        2,
    );
    assert_eq!(
        pin(&seen, events, verbs),
        vec![
            "PLAYER_CONTROL_GAINED | thr=nil thrt=nil thrd=nil",
            "PLAYER_CONTROL_LOST | thr=3 thrt=3 thrd=1/3/100.0/255/700",
            "UNIT_THREAT_SITUATION_UPDATE player | thr=3 thrt=3 thrd=1/3/100.0/255/700",
            "UNIT_THREAT_LIST_UPDATE target | thr=3 thrt=3 thrd=1/3/100.0/255/700",
        ]
    );
    // The mob leaving the object manager clears its list in its disable (`0x73509e`).
    let seen = rig.packets(vec![SessionEvent::ObjectsRemoved(vec![MOB])], 2);
    assert_eq!(
        pin(&seen, &["UNIT_THREAT_SITUATION_UPDATE"], &["thr"]),
        vec!["UNIT_THREAT_SITUATION_UPDATE player | thr=nil"]
    );
}

/// Our death logs `UNIT_DIED` in the death anim ahead of its dead-or-alive refresh (`0x7561ed`
/// before `0x756238`), so the entry fires before `PLAYER_DEAD`, inside the update's handler.
#[test]
fn our_death_logs_before_player_dead() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    let seen = rig.packets(vec![self_values(&[(FIELD_UNIT_HEALTH, 0)])], 2);
    assert_eq!(
        log_pin(&seen, &["PLAYER_DEAD"], &["clnum"]),
        vec![
            "COMBAT_LOG_EVENT UNIT_DIED Probesix ? | clnum=1",
            "COMBAT_LOG_EVENT_UNFILTERED UNIT_DIED Probesix ? | clnum=1",
            "PLAYER_DEAD | clnum=1",
        ]
    );
}

/// Our spell failure shows its line, then logs it (`0x808b00`, then `0x808b3c` -> `0x751ad0`):
/// `UI_ERROR_MESSAGE` reads the log without the entry, which fires behind it inside the
/// failure's handler, before the next packet's (the filtered event's filter passes it by).
#[test]
fn a_spell_failure_logs_behind_its_line_inside_its_handler() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    let failed = SessionEvent::CastResult {
        cast_count: 0,
        spell_id: 133,
        success: false,
        reason: Some(0x28),
        arg: None,
        arg2: None,
        wire_reason: Some(0x28),
    };
    let seen = rig.packets(vec![failed, control(false)], 2);
    let pinned = log_pin(
        &seen,
        &["UI_ERROR_MESSAGE", "PLAYER_CONTROL_LOST"],
        &["clnum"],
    );
    assert_eq!(
        pinned
            .iter()
            .map(|l| l.split(' ').next().unwrap_or("").to_string()
                + " "
                + l.rsplit(' ').next().unwrap_or(""))
            .collect::<Vec<_>>(),
        vec![
            "UI_ERROR_MESSAGE clnum=0",
            "COMBAT_LOG_EVENT_UNFILTERED clnum=1",
            "PLAYER_CONTROL_LOST clnum=1",
        ],
        "{pinned:?}"
    );
    assert!(
        pinned[1].contains("SPELL_CAST_FAILED nil 133"),
        "{pinned:?}"
    );
}

/// A failure that repeats our last one's spell and reason less than 3000 ms after the last shows no
/// line and logs nothing (`0x808413`-`0x808433`, `0x808af2`); the time is stamped on every call
/// (`0x808448`), a new pair is kept (`0x80843c`), and a go of ours zeroes the kept spell
/// (`0x80e759`). The cast's end still runs (`0x808b75`).
#[test]
fn a_repeated_spell_failure_within_3s_of_the_last_is_silent() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    // The async clock the test reads at the call (`0x80840b` -> `0x86ae20`), set per failure.
    let at = |rig: &mut Rig, ms: u32| {
        rig.app
            .world_mut()
            .resource_mut::<crate::windows::action::LastFailure>()
            .set_clock_ms(ms);
    };
    let fail = |reason: u8| SessionEvent::CastResult {
        cast_count: 0,
        spell_id: 133,
        success: false,
        reason: Some(reason),
        arg: None,
        arg2: None,
        wire_reason: Some(reason),
    };
    let shown = |seen: &[Seen]| {
        let line = seen
            .iter()
            .filter(|s| s.event == "UI_ERROR_MESSAGE")
            .count();
        let log = seen
            .iter()
            .filter(|s| {
                s.event == "COMBAT_LOG_EVENT_UNFILTERED" && s.args.contains("SPELL_CAST_FAILED")
            })
            .count();
        let end = seen
            .iter()
            .filter(|s| s.event == "UNIT_SPELLCAST_FAILED")
            .count();
        (line, log, end)
    };
    const OUT_OF_RANGE: u8 = 0x59;
    const LINE_OF_SIGHT: u8 = 0x2a;
    at(&mut rig, 10_000);
    let first = rig.packets(vec![fail(OUT_OF_RANGE)], 2);
    assert_eq!(shown(&first), (1, 1, 1), "the first shows");
    // One second later: the same pair is silent; the end still fires.
    at(&mut rig, 11_000);
    let second = rig.packets(vec![fail(OUT_OF_RANGE)], 2);
    assert_eq!(shown(&second), (0, 0, 1), "a repeat within 3 s is silent");
    // 3.5 s after the first, 2.5 s after the second, which stamped the time: still silent.
    at(&mut rig, 13_500);
    let third = rig.packets(vec![fail(OUT_OF_RANGE)], 2);
    assert_eq!(
        shown(&third),
        (0, 0, 1),
        "the silent repeat stamped the time"
    );
    // 2999 ms after the last: still silent (`0x808431`, `jns` on `now - last - 3000`).
    at(&mut rig, 16_499);
    let edge = rig.packets(vec![fail(OUT_OF_RANGE)], 2);
    assert_eq!(shown(&edge), (0, 0, 1), "2999 ms is a repeat");
    // Exactly 3000 ms after the last: shown again.
    at(&mut rig, 19_499);
    let fourth = rig.packets(vec![fail(OUT_OF_RANGE)], 2);
    assert_eq!(shown(&fourth), (1, 1, 1), "3000 ms shows again");
    // A different reason within the window shows, and becomes the kept pair.
    at(&mut rig, 19_600);
    let other = rig.packets(vec![fail(LINE_OF_SIGHT)], 2);
    assert_eq!(shown(&other), (1, 1, 1), "a new reason shows");
    at(&mut rig, 19_700);
    let back = rig.packets(vec![fail(OUT_OF_RANGE)], 2);
    assert_eq!(
        shown(&back),
        (1, 1, 1),
        "the pair moved on, so the old one shows"
    );
    // A go of ours between two same failures zeroes the kept spell, so the second shows.
    let go = SessionEvent::SpellGo {
        caster: ME,
        cast_count: 0,
        spell_id: 133,
        cast_flags: 0,
        server_time: 0,
        hits: vec![],
        misses: vec![],
        reflects: vec![],
        target: None,
        go_target: None,
        target_mask: 0,
        src: None,
        dest: None,
        power: None,
        ammo: None,
        item_caster: None,
        trajectory: None,
        dest_counter: 0,
        points: vec![],
    };
    rig.packets(vec![go], 2);
    at(&mut rig, 19_800);
    let after_go = rig.packets(vec![fail(OUT_OF_RANGE)], 2);
    assert_eq!(shown(&after_go), (1, 1, 1), "a go resets the kept spell");
}

/// Each missile arrival that missed logs its miss inside its own arrival (`0x702fc0` ->
/// `0x703080` -> `0x751b80` -> `0x750500`), whose entry sends at once (`0x750624`): the first
/// arrival's events fire with only its entry in the store, before the second arrival logs.
#[test]
fn each_missile_miss_fires_at_its_arrival() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.take();
    let me = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&ME];
    {
        let mut misses = rig
            .app
            .world_mut()
            .resource_mut::<bevy::ecs::message::Messages<crate::units::entities::MissileMiss>>();
        for code in [1, 2] {
            misses.write(crate::units::entities::MissileMiss {
                caster: me,
                anchor: me,
                spell_id: 133,
                code,
            });
        }
    }
    rig.run(1);
    let seen = rig.take();
    assert_eq!(
        log_pin(&seen, &[], &["clnum"]),
        vec![
            "COMBAT_LOG_EVENT SPELL_MISSED Probesix 133 | clnum=1",
            "COMBAT_LOG_EVENT_UNFILTERED SPELL_MISSED Probesix 133 | clnum=1",
            "COMBAT_LOG_EVENT SPELL_MISSED Probesix 133 | clnum=2",
            "COMBAT_LOG_EVENT_UNFILTERED SPELL_MISSED Probesix 133 | clnum=2",
        ]
    );
}

/// The world update's missile lists log a miss (`0x703b00` at `0x4faa88`) before the world render
/// (`0x4f8ea0` at `0x4fb03d`), whose time advance fires the units' keys (`0x81c9c0` at
/// `0x79ac08`): a miss and a held round's impact key in one frame raise the miss's `UNIT_COMBAT`,
/// then the round's.
#[test]
fn a_frames_missile_miss_logs_ahead_of_its_impact_keys_unit_combat() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rig.packets(vec![mob_create(MOB)], 2);
    rig.packets(vec![swing_by(MOB, ME, 5)], 2);
    rig.take();
    let world = rig.app.world_mut();
    let (me, mob) = {
        let index = &world.resource::<benilla_session::net::GuidIndex>().0;
        (index[&ME], index[&MOB])
    };
    world.write_message(crate::units::creature_anim::AnimSoundEvent {
        entity: mob,
        ident: *b"$CAH",
        data: 0,
        anim_id: 0,
        pos: None,
        effect: None,
    });
    world.write_message(crate::units::entities::MissileMiss {
        caster: me,
        anchor: me,
        spell_id: 133,
        code: 1,
    });
    rig.run(1);
    assert_eq!(
        pin(&rig.take(), &["UNIT_COMBAT"], &[]),
        vec![
            "UNIT_COMBAT player MISS  0 1",
            "UNIT_COMBAT player WOUND  5 1"
        ]
    );
}

/// Another unit's death logs `UNIT_DIED` in its death anim inside the update's handler, once per
/// watch that ran it (health `0x73f3fa`, the dead bit `0x740623`), before the next packet's.
#[test]
fn another_units_death_logs_once_per_watch_inside_its_update() {
    const OTHER: u64 = 0x0000_0000_0000_0042;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![player_create(OTHER), name_answer(OTHER, "Othar")], 3);
    let died = SessionEvent::ObjectValues {
        guid: OTHER,
        fields: ObjectFields::from_pairs(&[
            (FIELD_UNIT_HEALTH, 0),
            (benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS, 0x20),
        ]),
    };
    let seen = rig.packets(vec![died, control(false)], 2);
    assert_eq!(
        log_pin(&seen, &["PLAYER_CONTROL_LOST"], &["clnum"]),
        vec![
            "COMBAT_LOG_EVENT_UNFILTERED UNIT_DIED Othar ? | clnum=1",
            "COMBAT_LOG_EVENT_UNFILTERED UNIT_DIED Othar ? | clnum=2",
            "PLAYER_CONTROL_LOST | clnum=2",
        ]
    );
}

/// A party member's death line names it by the unit name (`0x6dc14c` -> `0x72a000`): with no
/// name cached and `UNKNOWNOBJECT` empty it reads "Unknown Being" (`0x72a267`).
#[test]
fn a_party_members_death_line_names_an_uncached_member_unknown_being() {
    const MATE: u64 = 0x42;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let list = group_list(1, &[("Othar", MATE)], MATE, 2);
    rig.packets(vec![player_create(MATE), list], 3);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("UNKNOWNOBJECT = ''").unwrap()
    })
    .expect("a VM");
    let seen = rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: MATE,
            fields: ObjectFields::from_pairs(&[(FIELD_UNIT_HEALTH, 0)]),
        }],
        2,
    );
    let text = |l: String| l.split("   ").next().unwrap_or_default().to_string();
    let seen: Vec<String> = log_pin(&seen, &["CHAT_MSG_SYSTEM"], &[])
        .into_iter()
        .map(text)
        .collect();
    assert_eq!(seen, ["CHAT_MSG_SYSTEM Unknown Being has died."]);
}

/// A party member's death line follows its image aura (`0x6dc14c` -> `0x72a000`): a caster out
/// of view is named by guid (`0x72a18a` -> `0x74d750`), a player's name joined with its realm
/// (`0x4fd220`). Its `UNIT_DIED` log after it names the member by guid, a player read off the
/// name cache with no follow (`0x7504c0` -> `0x74fd40` -> `0x74f720`, name cache `0x74f764`). Its
/// `?` is the log's missing amount field, not a name.
#[test]
fn a_party_members_death_line_names_an_out_of_view_image_caster_with_its_realm() {
    const MATE: u64 = 0x45;
    const MAGE: u64 = 0x46;
    const IMAGE_SPELL: u32 = 58836;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let list = group_list(1, &[("Othar", MATE)], MATE, 2);
    let mage = SessionEvent::PlayerName {
        guid: MAGE,
        name: "Jaina".into(),
        realm: "Dalaran".into(),
        race: 1,
        class: 8,
        gender: 1,
        declensions: None,
    };
    rig.packets(
        vec![player_create(MATE), name_answer(MATE, "Othar"), mage, list],
        3,
    );
    {
        let world = rig.app.world_mut();
        let mate = world.resource::<benilla_session::net::GuidIndex>().0[&MATE];
        world
            .entity_mut(mate)
            .insert(crate::units::unit_auras::UnitAuras::of(
                MAGE,
                &[(0, IMAGE_SPELL, 0x1)],
            ));
        let mut spells = world
            .get_resource::<crate::windows::action::Spells>()
            .cloned()
            .unwrap_or_else(crate::windows::action::Spells::empty_for_tests);
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [(
                IMAGE_SPELL,
                benilla_formats::SpellDisplay {
                    effect_apply_aura: [279, 0, 0],
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
    }
    let seen = rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: MATE,
            fields: ObjectFields::from_pairs(&[(FIELD_UNIT_HEALTH, 0)]),
        }],
        2,
    );
    let text = |l: String| l.split("   ").next().unwrap_or_default().to_string();
    let seen: Vec<String> = log_pin(&seen, &["CHAT_MSG_SYSTEM"], &[])
        .into_iter()
        .map(text)
        .collect();
    assert_eq!(
        seen,
        [
            "CHAT_MSG_SYSTEM Jaina-Dalaran has died.",
            "COMBAT_LOG_EVENT_UNFILTERED UNIT_DIED Othar ?",
        ]
    );
}

/// Another player's death shows `ERR_PLAYER_DIED_S` ahead of its `UNIT_DIED` (`0x72923a` ->
/// `0x6dc154`, then `0x72929d`) when it holds a party slot (`0x6dc13a`) and its dead bit is clear
/// (`0x6dc0f9`-`0x6dc10b`): by the health watch or the destroy's death byte (`0x4d7682`), never by
/// the dead bit's own watch, which runs with the bit set.
#[test]
fn a_party_members_death_shows_its_line_ahead_of_its_log() {
    use benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS;
    const MATE: u64 = 0x42;
    const RAIDER: u64 = 0x43;
    const STRANGER: u64 = 0x44;
    const LINE: &str = "CHAT_MSG_SYSTEM Othar has died.";
    const LOG: &str = "COMBAT_LOG_EVENT_UNFILTERED UNIT_DIED Othar ?";
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    // A raid whose `RAIDER` sits in another subgroup, so in no party slot (`0x52d410`).
    let mut list = group_list(1, &[("Othar", MATE), ("Rald", RAIDER)], MATE, 2);
    if let SessionEvent::GroupList { members, .. } = &mut list {
        members[1].flags = 1;
    }
    rig.packets(
        vec![
            player_create(MATE),
            name_answer(MATE, "Othar"),
            player_create(RAIDER),
            name_answer(RAIDER, "Rald"),
            player_create(STRANGER),
            name_answer(STRANGER, "Strang"),
            list,
        ],
        3,
    );
    let values = |guid, pairs: &[(u16, u32)]| SessionEvent::ObjectValues {
        guid,
        fields: ObjectFields::from_pairs(pairs),
    };
    let mut step = |events: Vec<SessionEvent>| {
        let seen = rig.packets(events, 2);
        // The chat line's trailing arguments carry its running line id.
        let text = |l: String| l.split("   ").next().unwrap_or_default().to_string();
        let seen = log_pin(&seen, &["CHAT_MSG_SYSTEM"], &[]);
        seen.into_iter().map(text).collect::<Vec<_>>()
    };
    let life = [(FIELD_UNIT_HEALTH, 500), (FIELD_UNIT_DYNAMIC_FLAGS, 0)];

    assert_eq!(
        step(vec![values(MATE, &[(FIELD_UNIT_HEALTH, 0)])]),
        [LINE, LOG],
        "health's watch"
    );
    assert_eq!(
        step(vec![SessionEvent::DestroyedOnDeath(MATE)]),
        Vec::<String>::new(),
        "a destroy at 0 health runs no death"
    );
    step(vec![values(MATE, &life)]);
    assert_eq!(
        step(vec![values(MATE, &[(FIELD_UNIT_DYNAMIC_FLAGS, 0x20)])]),
        [LOG],
        "the dead bit's watch, a feigned death"
    );
    assert_eq!(
        step(vec![values(MATE, &[(FIELD_UNIT_HEALTH, 0)])]),
        [LOG],
        "already flagged dead"
    );
    step(vec![values(MATE, &life)]);
    assert_eq!(
        step(vec![values(
            MATE,
            &[(FIELD_UNIT_HEALTH, 0), (FIELD_UNIT_DYNAMIC_FLAGS, 0x20)]
        )]),
        [LOG, LOG],
        "flagged in the same update: health's watch reads the new bit"
    );
    for (guid, name) in [(RAIDER, "Rald"), (STRANGER, "Strang")] {
        let log = format!("COMBAT_LOG_EVENT_UNFILTERED UNIT_DIED {name} ?");
        assert_eq!(
            step(vec![values(guid, &[(FIELD_UNIT_HEALTH, 0)])]),
            [log.as_str()],
            "{name} is in no party slot"
        );
        step(vec![values(guid, &life)]);
        assert_eq!(
            step(vec![SessionEvent::DestroyedOnDeath(guid)]),
            [log.as_str()],
            "{name} is in no party slot"
        );
    }
    step(vec![values(MATE, &life)]);
    assert_eq!(
        step(vec![
            SessionEvent::DestroyedOnDeath(MATE),
            SessionEvent::ObjectDestroyed(MATE),
        ]),
        [LINE, LOG],
        "the destroy's death byte"
    );
}

/// A unit's dynamic flags watch (`0x740570`) triggers Looting when bit 0 rises (`0x7405af`), in
/// the update's handler ahead of the next packet's events, on a living unit as on a dead one; in
/// field order it follows health's death (`0x73f330`) and leads the dead bit's (`0x740623`).
#[test]
fn a_units_lootable_bit_triggers_looting_inside_its_update() {
    const LIVING: u64 = 0x0000_0000_0000_0042;
    const DYING: u64 = 0x0000_0000_0000_0043;
    use benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS;
    let Some(mut rig) = Rig::login_after(
        vec![SessionEvent::TutorialFlags(vec![0; 32])],
        &[OBJECT_TYPE_PLAYER],
    ) else {
        return;
    };
    rig.packets(
        vec![
            player_create(LIVING),
            name_answer(LIVING, "Othar"),
            player_create(DYING),
            name_answer(DYING, "Dyer"),
        ],
        3,
    );
    let values = |guid, pairs: &[(u16, u32)]| SessionEvent::ObjectValues {
        guid,
        fields: ObjectFields::from_pairs(pairs),
    };
    let events = &["TUTORIAL_TRIGGER", "PLAYER_CONTROL_LOST"];
    let seen = rig.packets(
        vec![
            values(LIVING, &[(FIELD_UNIT_DYNAMIC_FLAGS, 0x1)]),
            control(false),
        ],
        2,
    );
    assert_eq!(
        log_pin(&seen, events, &[]),
        vec!["TUTORIAL_TRIGGER 7", "PLAYER_CONTROL_LOST"],
        "a living unit's rise"
    );
    // The bit held, then cleared: no rise, nothing.
    let seen = rig.packets(vec![values(LIVING, &[(FIELD_UNIT_DYNAMIC_FLAGS, 0)])], 2);
    assert_eq!(log_pin(&seen, events, &[]), Vec::<String>::new());
    // A fresh bank, and both watches' deaths around the rise.
    rig.packets(vec![SessionEvent::TutorialFlags(vec![0; 32])], 2);
    let seen = rig.packets(
        vec![
            values(
                DYING,
                &[(FIELD_UNIT_HEALTH, 0), (FIELD_UNIT_DYNAMIC_FLAGS, 0x21)],
            ),
            control(true),
        ],
        2,
    );
    assert_eq!(
        log_pin(&seen, &["TUTORIAL_TRIGGER", "PLAYER_CONTROL_GAINED"], &[]),
        vec![
            "COMBAT_LOG_EVENT_UNFILTERED UNIT_DIED Dyer ?",
            "TUTORIAL_TRIGGER 7",
            "COMBAT_LOG_EVENT_UNFILTERED UNIT_DIED Dyer ?",
            "PLAYER_CONTROL_GAINED",
        ],
        "health's death, the rise, then the dead bit's death"
    );
}

/// Our own descriptor's tutorial watches trigger inside the update, ahead of the next packet's
/// events: the resting bit set gives Resting then Hearthstones (`0x6e1115`, `0x6e111c`); the PvP
/// byte moved with its `0x1` bit set gives PvP (`0x724dcd`, `0x724dd6`); the rest state moved to 1
/// gives `UPDATE_EXHAUSTION`, its line, then Rested (`0x6da63a`, `0x6da67e`, `0x6da693`). The PvP
/// flag of `UNIT_FIELD_FLAGS` triggers nothing.
#[test]
fn our_descriptor_triggers_its_tutorials_inside_the_update() {
    use benilla_protocol::field::{
        FIELD_PLAYER_BYTES_2, FIELD_PLAYER_FLAGS, FIELD_UNIT_BYTES_2, FIELD_UNIT_FLAGS,
    };
    // No next-level XP: the stock XP bar's rested tick goes non-finite and the frame still ends (#1619).
    let Some(mut rig) = Rig::login_after(
        vec![SessionEvent::TutorialFlags(vec![0; 32])],
        &[OBJECT_TYPE_PLAYER, (FIELD_PLAYER_BYTES_2, 0x0200_0000)],
    ) else {
        return;
    };
    let events = &[
        "TUTORIAL_TRIGGER",
        "PLAYER_CONTROL_LOST",
        "PLAYER_CONTROL_GAINED",
    ];
    let step = |rig: &mut Rig, pairs: &[(u16, u32)], allow: bool| {
        let seen = rig.packets(vec![self_values(pairs), control(allow)], 2);
        log_pin(&seen, events, &[])
    };
    assert_eq!(
        step(&mut rig, &[(FIELD_PLAYER_FLAGS, 0x20)], false),
        vec![
            "TUTORIAL_TRIGGER 30",
            "TUTORIAL_TRIGGER 31",
            "PLAYER_CONTROL_LOST"
        ],
        "resting set"
    );
    assert_eq!(
        step(&mut rig, &[(FIELD_UNIT_FLAGS, 0x1000)], true),
        vec!["PLAYER_CONTROL_GAINED"],
        "the unit flag is not the watched byte"
    );
    assert_eq!(
        step(&mut rig, &[(FIELD_UNIT_BYTES_2, 0x0100)], false),
        vec!["TUTORIAL_TRIGGER 32", "PLAYER_CONTROL_LOST"],
        "the PvP byte"
    );
    let seen = rig.packets(
        vec![
            self_values(&[(FIELD_PLAYER_BYTES_2, 0x0100_0000)]),
            control(true),
        ],
        2,
    );
    assert_eq!(
        log_pin(
            &seen,
            &[
                "TUTORIAL_TRIGGER",
                "PLAYER_CONTROL_GAINED",
                "UPDATE_EXHAUSTION",
                "CHAT_MSG_SYSTEM"
            ],
            &[]
        ),
        vec![
            "UPDATE_EXHAUSTION",
            "CHAT_MSG_SYSTEM You feel rested.      0 0  0 1  0",
            "TUTORIAL_TRIGGER 26",
            "PLAYER_CONTROL_GAINED",
        ],
        "rest state 1: the watcher's event, line and tutorial in its order, at the values step"
    );
}

/// Each run of the unit death logs `UNIT_DIED` and then clears the interact target (`0x72929d`,
/// then `0x7293bf`), so a gossip window open on the creature closes between the two watches' logs.
#[test]
fn another_units_death_closes_its_window_between_the_two_logs() {
    use benilla_protocol::messages::{GossipMenu, NpcTextBlock};
    const OTHER: u64 = 0xF130_0000_0400_0001;
    const ENTRY: u32 = 0x400;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            npc_create_with(OTHER, GOSSIP_NPC, &[(3, ENTRY)]),
            creature_answer(ENTRY, "Othar"),
        ],
        3,
    );
    // The menu takes the interact target (`0x58a5b4`) and its text's draw fires `GOSSIP_SHOW` (`0x58aef6`).
    let menu = SessionEvent::GossipMenu(GossipMenu {
        npc: OTHER,
        menu_id: 1,
        text_id: 1,
        options: Vec::new(),
        quests: Vec::new(),
    });
    let greeting = SessionEvent::NpcGreeting {
        text_id: 1,
        blocks: vec![NpcTextBlock {
            probability: 1.0,
            male: "Well met.".into(),
            ..Default::default()
        }],
    };
    let opened = rig.packets(vec![menu, greeting], 3);
    assert_eq!(fired(&opened, &["GOSSIP_SHOW"]), ["GOSSIP_SHOW"]);
    let died = SessionEvent::ObjectValues {
        guid: OTHER,
        fields: ObjectFields::from_pairs(&[
            (FIELD_UNIT_HEALTH, 0),
            (benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS, 0x20),
        ]),
    };
    let seen = rig.packets(vec![died], 2);
    assert_eq!(
        log_pin(&seen, &["GOSSIP_CLOSED"], &["clnum"]),
        vec![
            "COMBAT_LOG_EVENT_UNFILTERED UNIT_DIED Othar ? | clnum=1",
            "GOSSIP_CLOSED | clnum=1",
            "COMBAT_LOG_EVENT_UNFILTERED UNIT_DIED Othar ? | clnum=2",
        ]
    );
}

/// An entry waiting on a record sends from that record's answer (`0x74fe90`), inside its
/// handler and before the next packet's: `answer` lands the name `log` asked for.
fn a_record_answer_sends_the_held_entry(
    log: SessionEvent,
    answer: SessionEvent,
    expected: &[&str],
    named: &str,
) {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    let held = rig.packets(vec![log], 2);
    assert_eq!(log_pin(&held, &[], &["clnum"]), Vec::<String>::new());
    assert_eq!(rig.live_now().line(&["clnum"]), "NOW | clnum=0");
    let seen = rig.packets(vec![answer, control(false)], 2);
    assert_eq!(
        log_pin(&seen, &["PLAYER_CONTROL_LOST"], &["clnum"]),
        expected
    );
    assert!(
        seen.iter()
            .any(|s| s.event.starts_with("COMBAT_LOG_EVENT") && s.args.contains(named)),
        "the entry carries the answer's name"
    );
}

/// The pet-name answer runs the log's callback on the pet's record (`0x74f720`, `0x74fe90`).
#[test]
fn a_pet_name_answer_sends_the_held_entry() {
    a_record_answer_sends_the_held_entry(
        swing(PET, 4),
        SessionEvent::PetName {
            pet_number: 1,
            name: "Rex".into(),
            name_timestamp: 0,
            declensions: None,
        },
        &[
            "COMBAT_LOG_EVENT SWING_DAMAGE Rex 4 | clnum=1",
            "COMBAT_LOG_EVENT_UNFILTERED SWING_DAMAGE Rex 4 | clnum=1",
            "PLAYER_CONTROL_LOST | clnum=1",
        ],
        "Rex",
    );
}

/// The game-object template answer runs the log's callback on it (`0x74fd40`, `0x74fe90`).
#[test]
fn a_game_object_answer_sends_the_held_entry() {
    const CRATE: u64 = 0xF110_0007_0200_0003;
    a_record_answer_sends_the_held_entry(
        swing(CRATE, 3),
        SessionEvent::GameObjectInfo {
            entry: 0x702,
            type_id: 5,
            display_id: 0,
            name: "Crate".into(),
            open_text: String::new(),
            close_text: String::new(),
            data: [0; 24],
            size: 1.0,
            quest_items: [0; 6],
        },
        &[
            "COMBAT_LOG_EVENT SWING_DAMAGE Crate 3 | clnum=1",
            "COMBAT_LOG_EVENT_UNFILTERED SWING_DAMAGE Crate 3 | clnum=1",
            "PLAYER_CONTROL_LOST | clnum=1",
        ],
        "Crate",
    );
}

/// The item record's answer runs the log's callback on its item (`0x750210`, mask 4, `0x74fe90`).
#[test]
fn an_item_record_answer_sends_the_held_entry() {
    const ITEM: u32 = 591_201;
    a_record_answer_sends_the_held_entry(
        SessionEvent::EnchantmentLog(benilla_protocol::messages::EnchantmentLog {
            target: ME,
            caster: ME,
            item_entry: ITEM,
            enchant_id: 1900,
        }),
        SessionEvent::ItemTemplate {
            entry: ITEM,
            info: Some(Box::new(crate::items::test_template("Charz Blade"))),
        },
        &[
            "COMBAT_LOG_EVENT ENCHANT_APPLIED Probesix Crusader | clnum=1",
            "COMBAT_LOG_EVENT_UNFILTERED ENCHANT_APPLIED Probesix Crusader | clnum=1",
            "PLAYER_CONTROL_LOST | clnum=1",
        ],
        "Charz Blade",
    );
}

/// A unit seated in a vehicle runs its death anim, and so logs `UNIT_DIED`, only under
/// `UNIT_FIELD_FLAGS_2 & 0x20000` (`0x729277`-`0x729299`, else `0x7292a2`); its cry goes with the log
/// (`0x756220`).
#[test]
fn a_seated_units_death_logs_only_under_the_death_anim_flag() {
    const OTHER: u64 = 0x0000_0000_0000_0043;
    const CART: u64 = 0xF150_0000_0000_0001;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![player_create(OTHER), name_answer(OTHER, "Othar")], 3);
    let other = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&OTHER];
    // The seat holds through the death: leaving it logs one of its own (`0x748cf2`).
    let world = rig.app.world_mut();
    let cart = world
        .spawn(crate::units::vehicle::Vehicle {
            id: 36,
            raw_facing: 0.0,
        })
        .id();
    let mut index = world.resource_mut::<benilla_session::net::GuidIndex>();
    index.0.insert(CART, cart);
    let world = rig.app.world_mut();
    world.init_resource::<Messages<crate::sound::DeathSound>>();
    let cries = |rig: &mut Rig| {
        let world = rig.app.world_mut();
        let mut sounds = world.resource_mut::<Messages<crate::sound::DeathSound>>();
        sounds.drain().filter(|d| d.entity == other).count()
    };
    let death = |rig: &mut Rig, flags2: u32, allow_move: bool| {
        rig.app.world_mut().entity_mut(other).insert((
            crate::units::vehicle::Passenger {
                vehicle: CART,
                seat: 0,
                state: crate::units::vehicle::SEATED,
            },
            crate::game_world::transport::TransportRider {
                transport_guid: CART,
                local_pos: [0.0; 3],
                local_orientation: 0.0,
                seat: 0,
            },
        ));
        let died = SessionEvent::ObjectValues {
            guid: OTHER,
            fields: ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_FLAGS_2, flags2),
                (FIELD_UNIT_HEALTH, 0),
            ]),
        };
        let alive = SessionEvent::ObjectValues {
            guid: OTHER,
            fields: ObjectFields::from_pairs(&[(FIELD_UNIT_HEALTH, 500)]),
        };
        let seen = rig.packets(vec![died, control(allow_move)], 1);
        rig.packets(vec![alive], 1);
        log_pin(
            &seen,
            &["PLAYER_CONTROL_LOST", "PLAYER_CONTROL_GAINED"],
            &[],
        )
    };
    assert_eq!(death(&mut rig, 0, false), vec!["PLAYER_CONTROL_LOST"]);
    assert_eq!(cries(&mut rig), 0, "seated");
    assert_eq!(
        death(&mut rig, 0x2_0000, true),
        vec![
            "COMBAT_LOG_EVENT_UNFILTERED UNIT_DIED Othar ?",
            "PLAYER_CONTROL_GAINED",
        ]
    );
    assert_eq!(cries(&mut rig), 1, "under the flag");
    // Dead in the seat, it logs and cries as it leaves it (`0x748cf2` -> `0x7561ed`, `0x756220`).
    let died = SessionEvent::ObjectValues {
        guid: OTHER,
        fields: ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_FLAGS_2, 0),
            (FIELD_UNIT_HEALTH, 0),
        ]),
    };
    let seen = rig.packets(vec![died], 1);
    assert!(log_pin(&seen, &[], &[]).is_empty(), "{seen:?}");
    assert_eq!(cries(&mut rig), 0, "held back by the seat");
    let mut body = rig.app.world_mut().entity_mut(other);
    body.remove::<crate::game_world::transport::TransportRider>();
    let seen = rig.packets(vec![control(false)], 2);
    assert_eq!(
        log_pin(&seen, &["PLAYER_CONTROL_LOST"], &[]),
        vec![
            "PLAYER_CONTROL_LOST",
            "COMBAT_LOG_EVENT_UNFILTERED UNIT_DIED Othar ?",
        ]
    );
    assert_eq!(cries(&mut rig), 1, "off the seat");
}

// ── The party and the raid (#1284) ────────────────────────────────────────────────────────────

/// The group events these pins watch.
const GROUP_EVENTS: &[&str] = &[
    "PARTY_MEMBERS_CHANGED",
    "PARTY_LEADER_CHANGED",
    "PARTY_LOOT_METHOD_CHANGED",
    "PARTY_CONVERTED_TO_RAID",
    "PARTY_MEMBER_ENABLE",
    "PARTY_MEMBER_DISABLE",
    "RAID_ROSTER_UPDATE",
    "PLAYER_ROLES_ASSIGNED",
    "READY_CHECK_FINISHED",
    "RAID_TARGET_UPDATE",
];

/// The roster verbs each group event is pinned with.
const GROUP_VERBS: &[&str] = &["npm", "nrm", "plead", "rlead", "loot", "party1"];

/// A group list of `members` (name, guid, subgroup) under `leader`, `group_type` 1 a raid.
pub(super) fn group_list(
    group_type: u8,
    members: &[(&str, u64)],
    leader: u64,
    threshold: u8,
) -> SessionEvent {
    SessionEvent::GroupList {
        group_type,
        own_flags: 0,
        own_assignments: 0,
        own_roles: 0,
        members: members
            .iter()
            .map(
                |&(name, guid)| benilla_protocol::messages::GroupMemberEntry {
                    name: name.into(),
                    guid,
                    status: 1,
                    flags: 0,
                    roles: 0,
                },
            )
            .collect(),
        leader,
        loot: (!members.is_empty()).then_some(benilla_protocol::messages::GroupLootInfo {
            method: 3,
            master: 0,
            threshold,
        }),
        difficulties: None,
        lfg_restricted: false,
        lfg_status: 0,
        lfg_slot: 0,
        battleground: false,
        group_guid: 0,
        counter: 0,
    }
}

/// The all-zero list of a leave.
fn leave_list() -> SessionEvent {
    group_list(0, &[], 0, 0)
}

/// `SMSG_GROUP_LIST` (`0x6d8870`): the ready check's party leg ends a party's check from the
/// handler (`0x6d920f` -> `0x5749bf`), then the frame's unique signals fire (`0x614760`): the
/// leader on every list naming one (`0x52bce4`), the members on every list (`0x6d8dbc`), the loot
/// method only from the setter (`0x52be73`); each with the roster read at the call. The name's
/// answer runs the slot's callback (`0x52c3c0`).
#[test]
fn a_party_list_signals_from_its_handler_with_the_roster_read_live() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let mate = 0x50;
    let join = rig.packets(vec![group_list(0, &[("Mate", mate)], ME, 2)], 3);
    // `IsRaidLeader` is the party leader test (`0x573a68`); `GetLootMethod` has no master looter
    // to index (`0x52cdf7`). The slot is seated (`0x6d8cc9`) before the ready-check leg
    // (`0x6d920f`) and `UnitName` resolves `party1` at the call (`0x60c1c0`), so it names the mate.
    assert_eq!(
        pin(&join, GROUP_EVENTS, GROUP_VERBS),
        vec![
            "READY_CHECK_FINISHED true | npm=1 nrm=0 plead=1 rlead=1 loot=group:nil party1=Mate",
            "PARTY_LEADER_CHANGED | npm=1 nrm=0 plead=1 rlead=1 loot=group:nil party1=Mate",
            "PARTY_MEMBERS_CHANGED | npm=1 nrm=0 plead=1 rlead=1 loot=group:nil party1=Mate",
            "PARTY_LOOT_METHOD_CHANGED | npm=1 nrm=0 plead=1 rlead=1 loot=group:nil party1=Mate",
        ]
    );
    let named = rig.packets(vec![name_answer(mate, "Mate")], 2);
    assert_eq!(
        pin(&named, GROUP_EVENTS, &["npm"]),
        vec!["PARTY_MEMBERS_CHANGED | npm=1"]
    );
    // The same list again: the leader and the members signal, the loot does not.
    let again = rig.packets(vec![group_list(0, &[("Mate", mate)], ME, 2)], 2);
    assert_eq!(
        pin(&again, GROUP_EVENTS, &[]),
        vec![
            "READY_CHECK_FINISHED true",
            "PARTY_LEADER_CHANGED",
            "PARTY_MEMBERS_CHANGED"
        ]
    );
    // The threshold alone moves the loot.
    let threshold = rig.packets(vec![group_list(0, &[("Mate", mate)], ME, 3)], 2);
    assert!(pin(&threshold, GROUP_EVENTS, &[]).contains(&"PARTY_LOOT_METHOD_CHANGED".to_string()));
    // The leave list: the roster clear's board signal and roles (`0x572f90`), the party leg, and
    // the members alone among the unique signals.
    let left = rig.packets(vec![leave_list()], 2);
    assert_eq!(
        pin(&left, GROUP_EVENTS, &["npm", "party1"]),
        vec![
            "RAID_TARGET_UPDATE | npm=0 party1=nil",
            "PLAYER_ROLES_ASSIGNED | npm=0 party1=nil",
            "READY_CHECK_FINISHED true | npm=0 party1=nil",
            "PARTY_MEMBERS_CHANGED | npm=0 party1=nil",
        ]
    );
}

/// A party list becoming a raid: the rebuild's `RAID_ROSTER_UPDATE` and `PLAYER_ROLES_ASSIGNED`
/// (`0x575608`, `0x575616`), its own ready-check leg ending the check for a roster that had no
/// leader (`0x57568f`), and `PARTY_CONVERTED_TO_RAID` among the unique signals (`0x6d8d5c`).
#[test]
fn a_party_becoming_a_raid_signals_the_roster_from_the_rebuild() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let mate = 0x50;
    rig.packets(
        vec![
            name_answer(mate, "Mate"),
            group_list(0, &[("Mate", mate)], ME, 2),
        ],
        2,
    );
    let raid = rig.packets(vec![group_list(1, &[("Mate", mate)], ME, 2)], 2);
    assert_eq!(
        pin(&raid, GROUP_EVENTS, &["nrm", "rlead", "npm"]),
        vec![
            "RAID_ROSTER_UPDATE | nrm=2 rlead=1 npm=1",
            "PLAYER_ROLES_ASSIGNED | nrm=2 rlead=1 npm=1",
            "READY_CHECK_FINISHED true | nrm=2 rlead=1 npm=1",
            "PARTY_CONVERTED_TO_RAID | nrm=2 rlead=1 npm=1",
            "PARTY_LEADER_CHANGED | nrm=2 rlead=1 npm=1",
            "PARTY_MEMBERS_CHANGED | nrm=2 rlead=1 npm=1",
        ]
    );
    // Back to a party: the clear's roster signal, then the board's and the roles' (`0x572f90`).
    let party = rig.packets(vec![group_list(0, &[("Mate", mate)], ME, 2)], 2);
    assert_eq!(
        pin(&party, GROUP_EVENTS, &["nrm"]),
        vec![
            "RAID_ROSTER_UPDATE | nrm=0",
            "RAID_TARGET_UPDATE | nrm=0",
            "PLAYER_ROLES_ASSIGNED | nrm=0",
            "READY_CHECK_FINISHED true | nrm=0",
            "PARTY_LEADER_CHANGED | nrm=0",
            "PARTY_MEMBERS_CHANGED | nrm=0",
        ]
    );
}

/// The raid roster's rebuild triggers Raid Groups at its head (`0x574f2c`), ahead of its own
/// `RAID_ROSTER_UPDATE` (`0x575608`); a later rebuild finds bank A's bit set and is silent.
#[test]
fn a_raid_list_triggers_raid_groups_from_the_rebuild() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let mate = 0x50;
    rig.packets(
        vec![
            SessionEvent::TutorialFlags(vec![0; 32]),
            name_answer(mate, "Mate"),
            group_list(0, &[("Mate", mate)], ME, 2),
        ],
        2,
    );
    let events = ["TUTORIAL_TRIGGER", "RAID_ROSTER_UPDATE"];
    let raid = rig.packets(vec![group_list(1, &[("Mate", mate)], ME, 2)], 2);
    assert_eq!(
        pin(&raid, &events, &[]),
        vec!["TUTORIAL_TRIGGER 46", "RAID_ROSTER_UPDATE"]
    );
    let again = rig.packets(vec![group_list(1, &[("Mate", mate)], ME, 2)], 2);
    assert_eq!(pin(&again, &events, &[]), vec!["RAID_ROSTER_UPDATE"]);
}

/// `MSG_RAID_TARGET_UPDATE` (`0x5743b0`) fires `RAID_TARGET_UPDATE` from its handler with the board
/// written (`0x57449b`), and the leave list's roster clear empties it at its step (`0x573007`): in
/// either packet order, each event reads the board its own step left.
#[test]
fn a_mark_and_a_leave_in_one_frame_read_the_board_in_wire_order() {
    for mark_first in [true, false] {
        let Some(mut rig) = Rig::login(&[]) else {
            return;
        };
        rig.packets(vec![group_list(0, &[("Mate", 0x50)], ME, 2)], 2);
        let mark = SessionEvent::RaidTargetSet {
            setter: 0,
            marks: vec![(7, ME)],
        };
        let frame = if mark_first {
            vec![mark, leave_list()]
        } else {
            vec![leave_list(), mark]
        };
        let seen = rig.packets(frame, 2);
        let want = if mark_first {
            [
                "RAID_TARGET_UPDATE | mark=8",
                "RAID_TARGET_UPDATE | mark=nil",
            ]
        } else {
            [
                "RAID_TARGET_UPDATE | mark=nil",
                "RAID_TARGET_UPDATE | mark=8",
            ]
        };
        assert_eq!(
            pin(&seen, &["RAID_TARGET_UPDATE"], &["mark"]),
            want,
            "mark first: {mark_first}"
        );
    }
}

/// `SMSG_GROUP_INVITE` (`0x6df267` -> `0x512540`) and `SMSG_GROUP_CANCEL` (`0x6cbd24` ->
/// `0x512560`) fire from their handlers; `SMSG_RAID_INSTANCE_INFO` fires `UPDATE_INSTANCE_INFO` with
/// the lockouts written (`0x501122`).
#[test]
fn the_invite_the_cancel_and_the_lockouts_fire_from_their_handlers() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let invite = SessionEvent::GroupInvite {
        can_accept: true,
        inviter: "Charzlead".into(),
    };
    let cancel = SessionEvent::GroupCancel {
        inviter: "Charzlead".into(),
    };
    let lockouts = SessionEvent::RaidInstanceInfo {
        entries: vec![benilla_protocol::messages::RaidInstanceEntry {
            map: 533,
            difficulty: 0,
            instance: 7,
            locked: true,
            extended: false,
            reset: 3600,
        }],
    };
    let seen = rig.packets(vec![invite, cancel, lockouts], 2);
    assert_eq!(
        pin(
            &seen,
            &[
                "PARTY_INVITE_REQUEST",
                "PARTY_INVITE_CANCEL",
                "UPDATE_INSTANCE_INFO"
            ],
            &["saved"]
        ),
        vec![
            "PARTY_INVITE_REQUEST Charzlead | saved=0",
            "PARTY_INVITE_CANCEL | saved=0",
            "UPDATE_INSTANCE_INFO | saved=1",
        ]
    );
}

/// A party slot's player object, created and destroyed, queues the argument-less unique signals
/// (`0x6e82f0` -> `0x52c845`, `0x52c82c`).
#[test]
fn a_party_members_object_enables_and_disables_its_slot() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let mate = 0x50;
    rig.packets(
        vec![
            name_answer(mate, "Mate"),
            group_list(0, &[("Mate", mate)], ME, 2),
        ],
        2,
    );
    let seen = rig.packets(vec![player_create(mate)], 2);
    assert_eq!(
        pin(&seen, &["PARTY_MEMBER_ENABLE", "PARTY_MEMBER_DISABLE"], &[]),
        vec!["PARTY_MEMBER_ENABLE"]
    );
    let seen = rig.packets(vec![SessionEvent::ObjectDestroyed(mate)], 2);
    assert_eq!(
        pin(&seen, &["PARTY_MEMBER_ENABLE", "PARTY_MEMBER_DISABLE"], &[]),
        vec!["PARTY_MEMBER_DISABLE"]
    );
}

/// A time packet in our clock's words.
fn clock_at(hours: u8, minutes: u8) -> SessionEvent {
    clock_on(28, hours, minutes)
}

/// `SMSG_LOGIN_SETTIMESPEED` at `hours:minutes` on the 0-based `day` of December 2026, a Tuesday
/// the 1st, its packed word carrying the same clock as the wire's.
fn clock_on(day: u8, hours: u8, minutes: u8) -> SessionEvent {
    let packed = benilla_ui::script::WowTime {
        minute: i32::from(minutes),
        hour: i32::from(hours),
        weekday: (2 + i32::from(day)) % 7,
        month_day: i32::from(day),
        month: 11,
        year: 26,
        flags: 0,
        tz_hours: 0,
    }
    .encode();
    SessionEvent::TimeSpeed {
        hours,
        minutes,
        day_serial: 26 * 372 + 11 * 31 + u32::from(day),
        timescale: 1.0 / 60.0,
        packed,
        zone: 0,
    }
}

/// A ping from `guid` a quarter of the view diameter east and an eighth north of our player.
fn ping_near_us(rig: &Rig, guid: u64) -> SessionEvent {
    let w = benilla_assets::coords::bevy_to_wow(
        rig.app.world().resource::<crate::player::Player>().pos,
    );
    let d = 2.0 * benilla_ui::widget::minimap_view_radius(3, 3, false);
    SessionEvent::MinimapPing {
        guid,
        x: w[0] + 0.125 * d,
        y: w[1] - 0.25 * d,
    }
}

/// The `MINIMAP_PING` lines: the token, then the verbs.
fn pings(seen: &[Seen], verbs: &[&str]) -> Vec<String> {
    seen.iter()
        .filter(|s| s.event == "MINIMAP_PING")
        .map(|s| {
            let token = s.args.split(' ').next().unwrap_or_default();
            let answers: Vec<String> = verbs
                .iter()
                .map(|v| format!("{v}={}", s.verbs.get(*v).map_or("?", String::as_str)))
                .collect();
            format!("MINIMAP_PING {token} | {}", answers.join(" "))
        })
        .collect()
}

/// A group member's `MSG_MINIMAP_PING` seats in its handler (`0x6e36d6` -> `0x57eb80`):
/// `MINIMAP_PING` fires there with the token the group holds at that packet, `party1` behind the
/// party list and `player` ahead of it, and `GetPingPosition` reads the new point at it.
#[test]
fn a_members_ping_fires_in_its_handler_with_the_group_at_that_packet() {
    for party_first in [false, true] {
        let Some(mut rig) = Rig::login(&[]) else {
            return;
        };
        rig.take();
        let ping = ping_near_us(&rig, 0x50);
        let order = if party_first {
            vec![party_with(0x50), ping]
        } else {
            vec![ping, party_with(0x50)]
        };
        let seen = rig.packets(order, 3);
        let token = if party_first { "party1" } else { "player" };
        assert_eq!(
            pings(&seen, &["pingpos"]),
            vec![format!("MINIMAP_PING {token} | pingpos=0.250,0.125")],
            "party first: {party_first}"
        );
    }
}

/// `GetGameTime` reads the clock at the call (`0x608230`): a listener of a ping behind a time set
/// in the same frame reads the new minute, one ahead of it the old.
#[test]
fn the_game_time_reads_the_clock_set_by_the_packet_before() {
    for clock_first in [false, true] {
        let Some(mut rig) = Rig::login(&[]) else {
            return;
        };
        rig.packets(vec![clock_at(6, 0)], 2);
        rig.take();
        let ping = ping_near_us(&rig, ME);
        let order = if clock_first {
            vec![clock_at(10, 30), ping]
        } else {
            vec![ping, clock_at(10, 30)]
        };
        let seen = rig.packets(order, 2);
        let at = if clock_first { "10:30" } else { "6:00" };
        assert_eq!(
            pings(&seen, &["gametime"]),
            vec![format!("MINIMAP_PING player | gametime={at}")],
            "clock first: {clock_first}"
        );
        assert_eq!(rig.live_now().line(&["gametime"]), "NOW | gametime=10:30");
    }
}

/// `CalendarGetDate` reads the game clock at the call (`0x5b8160` reads `0xd37fa0`, `0xd37fa8`,
/// `0xd37fa4`), the object `GetGameTime` reads: a listener of a ping behind a time set on the next
/// day in the same frame reads the new date, one ahead of it the old.
#[test]
fn the_calendar_date_reads_the_clock_set_by_the_packet_before() {
    for clock_first in [false, true] {
        let Some(mut rig) = Rig::login(&[]) else {
            return;
        };
        rig.packets(vec![clock_on(4, 23, 50)], 2);
        rig.take();
        let ping = ping_near_us(&rig, ME);
        let order = if clock_first {
            vec![clock_on(5, 0, 10), ping]
        } else {
            vec![ping, clock_on(5, 0, 10)]
        };
        let seen = rig.packets(order, 2);
        let at = if clock_first {
            "1/12/6/2026"
        } else {
            "7/12/5/2026"
        };
        assert_eq!(
            pings(&seen, &["caldate", "gametime"]),
            vec![format!(
                "MINIMAP_PING player | caldate={at} gametime={}",
                if clock_first { "0:10" } else { "23:50" }
            )],
            "clock first: {clock_first}"
        );
        assert_eq!(
            rig.live_now().line(&["caldate"]),
            "NOW | caldate=1/12/6/2026"
        );
    }
}

/// `SMSG_CALENDAR_SEND_CALENDAR` reads the game clock at the packet (`0x5c29c0`, `0xd37f98`), the
/// one set before it, even in a calendar no minute tick has reached: an invite to an event ahead
/// of the clock stays pending.
#[test]
fn the_calendar_packet_dates_its_invites_on_the_clock_at_the_packet() {
    use benilla_protocol::messages::{
        CalendarEventRow, CalendarInviteRef, CalendarPacket, CalendarSnapshot,
    };
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    rig.packets(vec![clock_on(4, 12, 0)], 2);
    // A calendar minted after the time set, as an entry VM is: its last tick is unset.
    rig.app
        .world_mut()
        .non_send_resource_mut::<benilla_ui::script::UiScript>()
        .restore_calendar(Box::default());
    let start = benilla_ui::script::WowTime {
        hour: 20,
        minute: 0,
        ..benilla_ui::script::WowTime::date(11, 20, 26)
    }
    .encode();
    let send = CalendarPacket::SendCalendar(Box::new(CalendarSnapshot {
        invites: vec![CalendarInviteRef {
            event_id: 7,
            invite_id: 70,
            status: 0,
            inviter: 0x20,
            ..Default::default()
        }],
        events: vec![CalendarEventRow {
            event_id: 7,
            title: "Naxx".into(),
            start,
            texture: -1,
            creator: 0x20,
            ..Default::default()
        }],
        ..Default::default()
    }));
    rig.packets(vec![SessionEvent::Calendar(send)], 2);
    let pending: i64 = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval("return CalendarGetNumPendingInvites()")
    })
    .expect("a VM")
    .unwrap();
    assert_eq!(pending, 1, "the 21st of December is ahead of the 5th");
}

/// The calendar packet reads the clock at its own step (`0x5c29c0` reads `0xd37f98`), not where
/// the feed applies it: a time set later in the same batch, and the frame tick after the net
/// stage, leave its dates alone. An invite to the 6th, sent on the 5th before a set to the 11th,
/// stays pending.
#[test]
fn a_calendar_packet_dates_on_the_clock_at_its_step_not_a_later_set() {
    use benilla_protocol::messages::{
        CalendarEventRow, CalendarInviteRef, CalendarPacket, CalendarSnapshot,
    };
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    rig.packets(vec![clock_on(4, 12, 0)], 2);
    let start = benilla_ui::script::WowTime {
        hour: 20,
        minute: 0,
        ..benilla_ui::script::WowTime::date(11, 5, 26)
    }
    .encode();
    let send = CalendarPacket::SendCalendar(Box::new(CalendarSnapshot {
        invites: vec![CalendarInviteRef {
            event_id: 8,
            invite_id: 80,
            status: 0,
            inviter: 0x20,
            ..Default::default()
        }],
        events: vec![CalendarEventRow {
            event_id: 8,
            title: "Ulduar".into(),
            start,
            texture: -1,
            creator: 0x20,
            ..Default::default()
        }],
        ..Default::default()
    }));
    // One batch: the calendar first, then a time set past its event.
    rig.packets(vec![SessionEvent::Calendar(send), clock_on(10, 12, 0)], 2);
    let (pending, day): (i64, i64) = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval("local _, _, d = CalendarGetDate() return CalendarGetNumPendingInvites(), d")
    })
    .expect("a VM")
    .unwrap();
    assert_eq!(
        day, 11,
        "the set after the packet moved the clock to the 11th"
    );
    assert_eq!(pending, 1, "the 6th was ahead of the clock at the packet");
}

/// The minimap's world entry after `PLAYER_ENTERING_WORLD` (`0x5281ae` -> `0x5831d5` ->
/// `0x7f6730`) copies both zoom CVars into the live indices and fires `MINIMAP_UPDATE_ZOOM`
/// (`0x7f6974`). The indices are statics (`0xaf4e4c`, `0xaf4e50`, 3 in `.data`) that only
/// `SetZoom` (`0x7f3b09`) and that entry (`0x7f695f`, `0x7f696f`) write: `PLAYER_ENTERING_WORLD`'s
/// `GetZoom` reads the index the last entry left, 3 at the first login and the old one after a
/// `ReloadUI`, and only the zoom event reads the CVar's.
#[test]
fn the_world_entry_reloads_the_zoom_and_fires_its_event() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let entry = |seen: &[Seen]| {
        pin(
            seen,
            &["PLAYER_ENTERING_WORLD", "MINIMAP_UPDATE_ZOOM"],
            &["mmzoom"],
        )
    };
    assert_eq!(
        entry(&rig.take()),
        vec![
            "PLAYER_ENTERING_WORLD | mmzoom=3",
            "MINIMAP_UPDATE_ZOOM | mmzoom=3",
        ]
    );
    assert_eq!(rig.live_now().line(&["mmzoomin"]), "NOW | mmzoomin=1");
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("Minimap:SetZoom(1)"))
        .expect("a VM")
        .unwrap();
    rig.run(2);
    rig.take();
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(r#"SetCVar("minimapZoom", "5") ReloadUI()"#)
    })
    .unwrap()
    .unwrap();
    rig.run(4);
    assert_eq!(
        entry(&rig.take()),
        vec![
            "PLAYER_ENTERING_WORLD | mmzoom=1",
            "MINIMAP_UPDATE_ZOOM | mmzoom=5",
        ],
        "the reload kept the static SetZoom wrote; the entry copied the CVar in"
    );
    assert_eq!(rig.live_now().line(&["mmzoomin"]), "NOW | mmzoomin=0");
}

/// A console change to `minimapZoom` moves no live index (the CVar registers with no callback,
/// `0x51dd07`): a far teleport's entry copies it in (`0x7f695f`) and fires `MINIMAP_UPDATE_ZOOM`
/// once (`0x7f6974`), `GetZoom` reading the old static at `PLAYER_ENTERING_WORLD` and the CVar's
/// index at the zoom event.
#[test]
fn a_worldport_copies_a_console_zoom_change_in_at_its_entry() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(r#"Minimap:SetZoom(1) ConsoleExec("minimapZoom 4")"#)
    })
    .expect("a VM")
    .unwrap();
    rig.run(2);
    rig.take();
    assert_eq!(
        rig.live_now().line(&["mmzoom"]),
        "NOW | mmzoom=1",
        "the console change moved no live index"
    );
    rig.packets(
        vec![SessionEvent::Worldport {
            map_id: 1,
            position: [1629.36, -4373.39, 31.2564],
            orientation: 0.0,
            needs_ack: true,
        }],
        3,
    );
    let seen = rig.packets(vec![self_create(&[OBJECT_TYPE_PLAYER])], 4);
    assert_eq!(
        pin(
            &seen,
            &["PLAYER_ENTERING_WORLD", "MINIMAP_UPDATE_ZOOM"],
            &["mmzoom"]
        ),
        vec![
            "PLAYER_ENTERING_WORLD | mmzoom=1",
            "MINIMAP_UPDATE_ZOOM | mmzoom=4",
        ],
        "the worldport kept the static SetZoom wrote; the entry copied the CVar in"
    );
}

/// One synthetic building whose single interior group (flags 0) floors the player's own column:
/// the indoor verdict the minimap draw reads, with a `World\` path for its interior tiles' stem.
fn spawn_building_under_us(rig: &mut Rig) -> Entity {
    use benilla_assets::{WmoGroupNav, WmoModel};
    let pos = rig.app.world().resource::<crate::player::Player>().pos;
    let mut model = WmoModel {
        wmo_id: 4242,
        group_collision_tris: vec![vec![
            [[-10.0, -10.0, 0.0], [10.0, -10.0, 0.0], [10.0, 10.0, 0.0]],
            [[-10.0, -10.0, 0.0], [10.0, 10.0, 0.0], [-10.0, 10.0, 0.0]],
        ]],
        group_nav: vec![WmoGroupNav {
            flags: 0,
            bbox_min: [-10.0, -10.0, 0.0],
            bbox_max: [10.0, 10.0, 10.0],
            ref_start: 0,
            ref_count: 0,
            area_table_id: 0,
            fog_indices: [0; 4],
            group_liquid: benilla_formats::NO_GROUP_LIQUID,
        }],
        ..Default::default()
    };
    let (bounds, all) = benilla_assets::collision_tri_bounds(&model.group_collision_tris);
    model.group_collision_bounds = bounds;
    model.collision_bounds = all;
    model.link_faces =
        benilla_assets::WmoLinkFaces::new(model.group_collision_tris.clone(), vec![Vec::new()]);
    let handle = rig
        .app
        .world()
        .resource::<AssetServer>()
        .load::<WmoModel>("World/wmo/Charz/CharzInn.wmo");
    rig.app
        .world_mut()
        .resource_mut::<Assets<WmoModel>>()
        .insert(handle.id(), model)
        .unwrap();
    rig.app
        .world_mut()
        .spawn(benilla_world::wmo_portal::WmoPortalInstance {
            handle,
            world_from_local: bevy::math::Affine3A::from_translation(pos),
            name_set: 0,
            visible: vec![true],
            interior_fog: vec![false],
            liquid_visited: vec![false],
            views: Vec::new(),
            flooded: vec![None],
        })
        .id()
}

/// Whether the world around our body is in, which ends the settle hold; no stall budget ends it.
fn set_world_in(rig: &mut Rig, loaded: bool) {
    let mut player = rig.app.world_mut().resource_mut::<crate::player::Player>();
    player.settling = !loaded;
    player.settle_deadline = f32::INFINITY;
}

/// The minimap draw's indoor edge (`0x5821c5` -> `0x7f5ba0`) writes the flag, then fires
/// `MINIMAP_UPDATE_ZOOM` inside the draw (`0x7f5d53`), with `GetZoom` reading the new index at it
/// (`0x7f3b40`). The verdict is re-taken only when x, y or the map moved since the last draw
/// (`0x7f5c0f`-`0x7f5c39`): a building that loads or unloads under a still player fires nothing
/// until the frame the player moves.
#[test]
fn the_minimap_draws_indoor_edge_fires_the_zoom_event_in_that_frame() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    set_world_in(&mut rig, true);
    // An outdoor index apart from the indoor one's stock 3.
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("Minimap:SetZoom(1)"))
        .expect("a VM")
        .unwrap();
    rig.run(2);
    rig.take();
    let zoom = |seen: &[Seen]| pin(seen, &["MINIMAP_UPDATE_ZOOM"], &["mmzoom"]);
    let step = |rig: &mut Rig, dx: f32| {
        rig.app
            .world_mut()
            .resource_mut::<crate::player::Player>()
            .pos
            .x += dx;
    };
    let building = spawn_building_under_us(&mut rig);
    assert!(
        zoom(&rig.packets(Vec::new(), 2)).is_empty(),
        "a building under a still player: the verdict holds"
    );
    step(&mut rig, 1.0);
    assert_eq!(
        zoom(&rig.packets(Vec::new(), 1)),
        vec!["MINIMAP_UPDATE_ZOOM | mmzoom=3"],
        "the frame we move inside"
    );
    assert!(
        zoom(&rig.packets(Vec::new(), 2)).is_empty(),
        "the flag holds"
    );
    rig.app.world_mut().despawn(building);
    assert!(
        zoom(&rig.packets(Vec::new(), 2)).is_empty(),
        "the building gone under a still player: the verdict holds"
    );
    step(&mut rig, -1.0);
    assert_eq!(
        zoom(&rig.packets(Vec::new(), 1)),
        vec!["MINIMAP_UPDATE_ZOOM | mmzoom=1"],
        "the frame we move outside"
    );
}

/// The first verdict after an entry sees the building we stand in: 12340's load blocks
/// (`0x403c3f` -> `0x781430`, `0x7bfde8` -> `0x7b6b00`) ahead of our create, whose entry starts the
/// draw (`0x5831c5`). The draws while the world still streams take no verdict, and the one after it
/// is in fires the one indoor edge, with no move.
#[test]
fn an_entry_takes_its_indoor_verdict_once_the_building_is_in() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(r#"SetCVar("minimapZoom", "1") SetCVar("minimapInsideZoom", "4")"#)
    })
    .expect("a VM")
    .unwrap();
    rig.packets(
        vec![SessionEvent::Worldport {
            map_id: 1,
            position: [1629.36, -4373.39, 31.2564],
            orientation: 0.0,
            needs_ack: true,
        }],
        3,
    );
    set_world_in(&mut rig, false);
    let zoom = |seen: &[Seen]| pin(seen, &["MINIMAP_UPDATE_ZOOM"], &["mmzoom"]);
    assert_eq!(
        zoom(&rig.packets(vec![self_create(&[OBJECT_TYPE_PLAYER])], 4)),
        vec!["MINIMAP_UPDATE_ZOOM | mmzoom=1"],
        "the entry's own event"
    );
    spawn_building_under_us(&mut rig);
    assert!(
        zoom(&rig.packets(Vec::new(), 2)).is_empty(),
        "the world still streams"
    );
    set_world_in(&mut rig, true);
    assert_eq!(
        zoom(&rig.packets(Vec::new(), 4)),
        vec!["MINIMAP_UPDATE_ZOOM | mmzoom=4"],
        "the world is in: one edge, without a move"
    );
}

/// Directions to `pos` (wow x, y) on our map, given `age` seconds ago by the gossip point's clock
/// (`0x7f48de` arms `time() + 480`).
fn give_directions(rig: &mut Rig, pos: [f32; 2], age: f64) {
    let now = rig
        .app
        .world()
        .resource::<Time<bevy::time::Real>>()
        .elapsed_secs_f64();
    let map = rig
        .app
        .world()
        .get_resource::<benilla_world::world_map::CurrentMap>()
        .map_or(0, |m| m.0);
    let wire = benilla_protocol::messages::GossipPoi {
        flags: 99,
        pos,
        icon: 6,
        data: 0,
        name: "Directions".into(),
    };
    rig.app
        .world_mut()
        .resource_mut::<crate::game_world::poi_marker::PoiMarker>()
        .set(&wire, map, now - age);
}

/// Whether the gossip point is still set.
fn has_directions(rig: &Rig) -> bool {
    rig.app
        .world()
        .resource::<crate::game_world::poi_marker::PoiMarker>()
        .poi
        .is_some()
}

/// Our body's step along x, a moved point for the minimap update's verdict (`0x7f5c0f`).
fn step_x(rig: &mut Rig, dx: f32) {
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .pos
        .x += dx;
}

/// The gossip point expires only in the minimap's update, which runs from the Minimap draw
/// (`0x5821c5` -> `0x7f5ba0`): hidden, the map keeps a point past its 480 s (`0x7f5bb7`). The next
/// shown draw clears it at the update's head (`0x7f5bdc`-`0x7f5bf0`) and refreshes the world map
/// (`0x7f5bf6` -> `0x50f490`) before the indoor edge's `MINIMAP_UPDATE_ZOOM` (`0x7f5d53`).
#[test]
fn a_hidden_minimap_keeps_the_gossip_point_until_its_next_draw() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    set_world_in(&mut rig, true);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("Minimap:SetZoom(1) MinimapCluster:Hide()")
    })
    .expect("a VM")
    .unwrap();
    rig.run(2);
    let here = benilla_assets::coords::bevy_to_wow(
        rig.app.world().resource::<crate::player::Player>().pos,
    );
    give_directions(&mut rig, [here[0] + 500.0, here[1]], 481.0);
    let building = spawn_building_under_us(&mut rig);
    step_x(&mut rig, 1.0);
    let hidden = rig.packets(Vec::new(), 4);
    assert!(
        pin(&hidden, &["MINIMAP_UPDATE_ZOOM"], &[]).is_empty(),
        "no draw, no update"
    );
    assert!(has_directions(&rig), "hidden past 480 s, the point stays");
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("MinimapCluster:Show()"))
        .expect("a VM")
        .unwrap();
    let shown = rig.packets(Vec::new(), 1);
    assert_eq!(
        pin(
            &shown,
            &["WORLD_MAP_UPDATE", "MINIMAP_UPDATE_ZOOM"],
            &["mmzoom"]
        ),
        vec![
            "WORLD_MAP_UPDATE | mmzoom=1",
            "MINIMAP_UPDATE_ZOOM | mmzoom=3",
        ],
        "the expiry's refresh, then the indoor edge"
    );
    assert!(!has_directions(&rig));
    rig.app.world_mut().despawn(building);
}

/// The update's arrival clear runs after its indoor edge: the zoom event fires in the verdict's
/// write (`0x7f5d53`), then the update's point strictly inside 10 yd of the gossip point clears it
/// (`0x7f643e`-`0x7f64f3`) and sets the world map's map again (`0x7f6508`, `0x7f651e` ->
/// `0x546310`).
#[test]
fn a_shown_minimap_clears_an_arrived_point_after_the_zoom_event() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    set_world_in(&mut rig, true);
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("Minimap:SetZoom(1)"))
        .expect("a VM")
        .unwrap();
    rig.run(2);
    let here = benilla_assets::coords::bevy_to_wow(
        rig.app.world().resource::<crate::player::Player>().pos,
    );
    give_directions(&mut rig, [here[0], here[1]], 0.0);
    rig.run(2);
    assert!(
        has_directions(&rig),
        "under a still player the update does not run"
    );
    let building = spawn_building_under_us(&mut rig);
    step_x(&mut rig, 1.0);
    let seen = rig.packets(Vec::new(), 1);
    assert_eq!(
        pin(
            &seen,
            &["WORLD_MAP_UPDATE", "MINIMAP_UPDATE_ZOOM"],
            &["mmzoom"]
        ),
        vec![
            "MINIMAP_UPDATE_ZOOM | mmzoom=3",
            "WORLD_MAP_UPDATE | mmzoom=3",
        ],
        "the indoor edge, then the arrival's refresh"
    );
    assert!(!has_directions(&rig));
    rig.app.world_mut().despawn(building);
}

/// The draw's point is the camera's followed object (`0x581eb8`-`0x581f2c`): its position is the
/// held verdict's point (`0x7f5c0f`) and its inside state the query's (`0x581f17` -> `0x7f5c4b`).
/// A far-sight subject standing in a building flips the minimap indoors while our body stays out,
/// and the release flips it back.
#[test]
fn a_far_sight_subject_indoors_takes_the_minimap_inside() {
    const FARSIGHT: u16 = benilla_protocol::field::FIELD_PLAYER_FARSIGHT;
    const EYE: u64 = 0xF130_0000_0000_4242;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    set_world_in(&mut rig, true);
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("Minimap:SetZoom(1)"))
        .expect("a VM")
        .unwrap();
    rig.run(2);
    let building = spawn_building_under_us(&mut rig);
    let inside_at = rig.app.world().resource::<crate::player::Player>().pos;
    // Our body walks out of it: the verdict, re-taken at the moved point, stays outdoors.
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .pos
        .x += 100.0;
    rig.run(2);
    rig.take();
    let zoom = |seen: &[Seen]| pin(seen, &["MINIMAP_UPDATE_ZOOM"], &["mmzoom"]);
    // The eye, streamed inside the building, and our `PLAYER_FARSIGHT` naming it.
    let eye = rig
        .app
        .world_mut()
        .spawn(Transform::from_translation(inside_at))
        .id();
    rig.app
        .world_mut()
        .resource_mut::<benilla_session::net::GuidIndex>()
        .0
        .insert(EYE, eye);
    #[allow(clippy::cast_possible_truncation)] // the guid's two halves
    let watch = |lo: u64| self_values(&[(FARSIGHT, lo as u32), (FARSIGHT + 1, (lo >> 32) as u32)]);
    assert_eq!(
        zoom(&rig.packets(vec![watch(EYE)], 2)),
        vec!["MINIMAP_UPDATE_ZOOM | mmzoom=3"],
        "the subject indoors, our body outdoors"
    );
    assert_eq!(
        zoom(&rig.packets(vec![watch(0)], 2)),
        vec!["MINIMAP_UPDATE_ZOOM | mmzoom=1"],
        "the release: the body's point, outdoors"
    );
    rig.app.world_mut().despawn(building);
}

/// The map's turn, the compass's and the ping's, as the rig reads them: the drawn tiles'
/// rotations, `MinimapCompassTexture`'s corners and `GetPingPosition` after a ping near us.
fn minimap_turns(rig: &mut Rig) -> (Vec<f32>, String, String) {
    let ping = ping_near_us(rig, ME);
    rig.packets(vec![ping], 2);
    let tiles: Vec<f32> = rig
        .app
        .world()
        .resource::<crate::ui_host::pass::UiQuads>()
        .overlays
        .iter()
        .filter(|q| q.gamma_texel)
        .map(|q| q.rotation)
        .collect();
    let (compass, ping) = super::live::with_live_world(rig.app.world_mut(), |s| {
        let c = s.eval::<String>(
            "local t = { MinimapCompassTexture:GetTexCoord() } \
             for i = 1, #t do t[i] = string.format('%.3f', t[i]) end \
             return table.concat(t, ',')",
        );
        let p = s.eval::<String>("return string.format('%.3f,%.3f', Minimap:GetPingPosition())");
        (c, p)
    })
    .expect("a VM");
    (tiles, compass.unwrap(), ping.unwrap())
}

/// Under `rotateMinimap` the draw turns the map by the facing the layer update stored, the
/// followed object's (`0x57c6e7` -> `0x57bcc0` -> `0x5820e5`), the value the compass turns by
/// (`0x5820af`) and the ping verbs read (`0xbeba70`, `0x57f0c9`): a far-sight subject facing away
/// from our body turns all three as our body facing that way does.
#[test]
fn a_far_sight_subject_turns_the_map_the_compass_and_the_ping_alike() {
    const FARSIGHT: u16 = benilla_protocol::field::FIELD_PLAYER_FARSIGHT;
    const EYE: u64 = 0xF130_0000_0000_4243;
    const UNTURNED: &str = "0.000,0.000,0.000,1.000,1.000,0.000,1.000,1.000";
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    // The compass shown too: the draw turns it only while it is visible.
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(r#"SetCVar("rotateMinimap", "1") MinimapCompassTexture:Show()"#)
    })
    .expect("a VM")
    .unwrap();
    rig.run(2);
    let turn = |rig: &mut Rig, by: f32| {
        rig.app
            .world_mut()
            .resource_mut::<crate::player::Player>()
            .turn_aim(by);
    };
    // Our body itself facing one radian further: what every turn should read.
    turn(&mut rig, 1.0);
    rig.run(2);
    let to = rig.app.world().resource::<crate::player::Player>().facing();
    let wrapped = to.rem_euclid(std::f32::consts::TAU);
    let alone = minimap_turns(&mut rig);
    assert!(!alone.0.is_empty(), "the rig draws outdoor tiles");
    assert_ne!(alone.1, UNTURNED, "the compass turns with the body");
    assert!(
        alone.0.iter().all(|r| (r - wrapped).abs() < 1e-3),
        "the body's own turn: {alone:?} vs {wrapped}"
    );
    // Our body turned back, an eye at its feet facing that way, and `PLAYER_FARSIGHT` naming it.
    turn(&mut rig, -1.0);
    let feet = rig.app.world().resource::<crate::player::Player>().pos;
    let eye = rig
        .app
        .world_mut()
        .spawn(Transform::from_translation(feet).with_rotation(Quat::from_rotation_y(to)))
        .id();
    rig.app
        .world_mut()
        .resource_mut::<benilla_session::net::GuidIndex>()
        .0
        .insert(EYE, eye);
    #[allow(clippy::cast_possible_truncation)] // the guid's two halves
    let watch = self_values(&[(FARSIGHT, EYE as u32), (FARSIGHT + 1, (EYE >> 32) as u32)]);
    rig.packets(vec![watch], 2);
    let watched = minimap_turns(&mut rig);
    assert!(!watched.0.is_empty(), "the rig draws outdoor tiles");
    assert!(
        watched.0.iter().all(|r| (r - wrapped).abs() < 1e-3),
        "the map turns with the subject: {watched:?} vs {wrapped}"
    );
    assert_eq!(watched.1, alone.1, "the compass turns with the subject");
    assert_eq!(watched.2, alone.2, "the ping turns with the subject");
}

/// A draw with no mask returns at its head before any blip list is touched (`0x581e89`,
/// `0x581e96`), so the track update keeps testing the last draw's lists (`0x57c720`); with a mask
/// back, the next draw rebuilds them.
#[test]
fn a_draw_with_no_mask_keeps_the_last_blip_lists() {
    use crate::windows::minimap::blips::MinimapBlipLists;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(r#"Minimap:SetMaskTexture("")"#)
    })
    .expect("a VM")
    .unwrap();
    let seeded = MinimapBlipLists::one_landmark("Kept");
    rig.app.world_mut().insert_resource(seeded.clone());
    rig.run(2);
    assert_eq!(
        *rig.app.world().resource::<MinimapBlipLists>(),
        seeded,
        "no mask: the draw returns before the lists"
    );
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(r#"Minimap:SetMaskTexture("Textures\\MinimapMask")"#)
    })
    .expect("a VM")
    .unwrap();
    rig.run(2);
    assert_ne!(
        *rig.app.world().resource::<MinimapBlipLists>(),
        seeded,
        "a mask back: the draw rebuilt the lists"
    );
}

/// `GetPlayerFacing` reads the facing of what the camera follows at the call (`0x60a490`): a turn
/// between frames reads back before any frame runs.
#[test]
fn the_player_facing_reads_the_turn_at_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let before = rig.live_now().line(&["facing"]);
    let mut player = rig.app.world_mut().resource_mut::<crate::player::Player>();
    let to = (player.facing() + 1.0).rem_euclid(std::f32::consts::TAU);
    player.turn_aim(1.0);
    assert_eq!(
        rig.live_now().line(&["facing"]),
        format!("NOW | facing={to:.3}"),
        "was {before}"
    );
}

// ── Notices, tutorials and GM tickets (#1286) ─────────────────────────────────────────────────────

/// `SMSG_MOTD` grows the message around each line's chat add (`0x551695`, `0x5516e1`, `0x5516f2`)
/// and fires its event last (`0x551706`): each line's listener reads the message so far, the first
/// nil from the freed buffer (`0x95d6d6`, `0x84e356`).
#[test]
fn the_motd_lines_read_the_message_built_so_far() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let seen = rig.packets(
        vec![SessionEvent::Motd(vec!["one".into(), "two".into()])],
        2,
    );
    let lines: Vec<String> = seen
        .iter()
        .filter(|s| {
            s.event == "KNOWLEDGE_BASE_SYSTEM_MOTD_UPDATED"
                || (s.event == "CHAT_MSG_SYSTEM"
                    && (s.args.starts_with("one") || s.args.starts_with("two")))
        })
        .map(|s| {
            let first = s.args.split(' ').next().unwrap_or_default();
            format!("{} {first} | kbmotd={}", s.event, s.verbs["kbmotd"])
        })
        .collect();
    assert_eq!(
        lines,
        [
            "CHAT_MSG_SYSTEM one | kbmotd=nil",
            "CHAT_MSG_SYSTEM two | kbmotd=one/",
            "KNOWLEDGE_BASE_SYSTEM_MOTD_UPDATED  | kbmotd=one/two",
        ]
    );
}

fn ticket_answer() -> SessionEvent {
    SessionEvent::GmTicket {
        status: benilla_protocol::messages::GMTICKET_STATUS_HASTEXT,
        ticket: Some(Box::new(benilla_protocol::messages::GmTicket {
            id: 5,
            text: "Stuck".into(),
            category: 2,
            ticket_age: 0.5,
            oldest_ticket_age: 1.0,
            update_time: 0.01,
            assigned_to_gm: 0,
            opened_by_gm: 0,
        })),
    }
}

/// The ticket answers fire from their handler (`0x5ad3e6`) in wire order with the packets around
/// them: a ticket ahead of a message of the day fires ahead of its line, one behind it behind.
#[test]
fn the_ticket_events_fire_in_wire_order() {
    for ticket_first in [false, true] {
        let Some(mut rig) = Rig::login(&[]) else {
            return;
        };
        let motd = SessionEvent::Motd(vec!["hello".into()]);
        let order = if ticket_first {
            vec![
                ticket_answer(),
                motd,
                SessionEvent::GmTicketSystemStatus { status: 1 },
            ]
        } else {
            vec![
                motd,
                ticket_answer(),
                SessionEvent::GmTicketSystemStatus { status: 1 },
            ]
        };
        let seen = rig.packets(order, 2);
        let got: Vec<String> = seen
            .iter()
            .filter(|s| {
                matches!(s.event.as_str(), "UPDATE_TICKET" | "UPDATE_GM_STATUS")
                    || (s.event == "CHAT_MSG_SYSTEM" && s.args.starts_with("hello"))
            })
            .map(|s| s.event.clone())
            .collect();
        let want = if ticket_first {
            ["UPDATE_TICKET", "CHAT_MSG_SYSTEM", "UPDATE_GM_STATUS"]
        } else {
            ["CHAT_MSG_SYSTEM", "UPDATE_TICKET", "UPDATE_GM_STATUS"]
        };
        assert_eq!(got, want, "ticket first: {ticket_first}");
    }
}

/// The world entry zeroes the ticket ids after `PLAYER_ENTERING_WORLD` (`0x5282a8` -> `0x5ac160`):
/// after a reload `DeleteGMTicket` refuses in its call (`0x5acc69`) until the next
/// `SMSG_GMTICKET_GETTICKET` (arm `0x5ad2f9`) with status 6 (`0x5ad30a`) re-arms the ticket id
/// (`0x5ad33b`-`0x5ad34c`).
#[test]
fn the_world_entry_zeroes_the_ticket_ids() {
    use benilla_session::net::ClientCommand;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[]) else {
        return;
    };
    let delete = |rig: &mut Rig, rx: &crossbeam_channel::Receiver<ClientCommand>| {
        rx.try_iter().for_each(drop);
        super::live::with_live_world(rig.app.world_mut(), |s| s.run("DeleteGMTicket()"))
            .expect("a VM")
            .unwrap();
        rx.try_iter()
            .filter(|c| matches!(c, ClientCommand::GmTicketDelete))
            .count()
    };
    rig.packets(vec![ticket_answer()], 2);
    assert_eq!(
        delete(&mut rig, &rx),
        1,
        "a held ticket deletes in the call"
    );
    rig.packets(vec![ticket_answer()], 2);
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    rig.take();
    assert_eq!(delete(&mut rig, &rx), 0, "the entry zeroed the ticket id");
    rig.packets(vec![ticket_answer()], 2);
    assert_eq!(delete(&mut rig, &rx), 1, "the next answer re-arms it");
}

/// The level-up's tutorials trigger in its handler ahead of `PLAYER_LEVEL_UP` (`0x6e35d2`); the
/// stock `TutorialFrame` listens ahead of the observer and flags each in its call (`0x530450`), so
/// the observer reads the banks as that flag left them.
#[test]
fn the_level_up_tutorials_fire_in_the_handler_ahead_of_its_event() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    rig.packets(vec![SessionEvent::TutorialFlags(vec![0; 32])], 2);
    let up = SessionEvent::LevelUp(benilla_protocol::messages::LevelUpInfo {
        level: 4,
        health: 10,
        powers: [0; 7],
        stats: [0; 5],
    });
    let seen = rig.packets(vec![up], 2);
    assert_eq!(
        pin(
            &seen,
            &["TUTORIAL_TRIGGER", "PLAYER_LEVEL_UP"],
            &["tutreset", "tutflag55"]
        )
        .iter()
        .map(|l| l.split(' ').take(2).collect::<Vec<_>>().join(" ")
            + " "
            + l.rsplit('|').next().unwrap_or_default())
        .collect::<Vec<_>>(),
        [
            "TUTORIAL_TRIGGER 55  tutreset=1 tutflag55=1",
            "TUTORIAL_TRIGGER 14  tutreset=1 tutflag55=1",
            "PLAYER_LEVEL_UP 4  tutreset=1 tutflag55=1",
        ]
    );
    // `FlagTutorial(55)` flags it inside its call (`0x530450`): read back at once.
    let flagged = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<String>("FlagTutorial(55) return tostring(IsTutorialFlagged(55))")
    })
    .expect("a VM")
    .unwrap();
    assert_eq!(flagged, "1");
}

/// `SMSG_PROPOSE_LEVEL_GRANT` with the granter's name cached fires in its handler (`0x51400c`);
/// with it missing, from the name's answer (`0x513f70`), in wire order with that answer.
#[test]
fn the_level_grant_offer_fires_from_the_handler_or_the_names_answer() {
    let granter = 0x42;
    let name = || SessionEvent::PlayerName {
        guid: granter,
        name: "Brisca".into(),
        realm: String::new(),
        race: 1,
        class: 1,
        gender: 0,
        declensions: None,
    };
    let offer = || SessionEvent::ProposeLevelGrant { granter };
    let between = || SessionEvent::Motd(vec!["between".into()]);
    for cached in [false, true] {
        let Some(mut rig) = Rig::login(&[]) else {
            return;
        };
        let order = if cached {
            vec![name(), offer(), between()]
        } else {
            vec![offer(), between(), name()]
        };
        let seen = rig.packets(order, 2);
        let got: Vec<String> = seen
            .iter()
            .filter(|s| {
                s.event == "LEVEL_GRANT_PROPOSED"
                    || (s.event == "CHAT_MSG_SYSTEM" && s.args.starts_with("between"))
            })
            .map(|s| {
                format!(
                    "{} {}",
                    s.event,
                    s.args.split(' ').next().unwrap_or_default()
                )
            })
            .collect();
        let want = if cached {
            ["LEVEL_GRANT_PROPOSED Brisca", "CHAT_MSG_SYSTEM between"]
        } else {
            ["CHAT_MSG_SYSTEM between", "LEVEL_GRANT_PROPOSED Brisca"]
        };
        assert_eq!(got, want, "name cached first: {cached}");
    }
}

/// A neighbouring packet's marker line: the MOTD's chat add at its step (`0x5516e1`).
fn motd_marker(text: &str) -> SessionEvent {
    SessionEvent::Motd(vec![text.into()])
}

/// `CHAT_MSG_SYSTEM` lines as `event text`, the text cut at the first of its trailing arguments.
fn system_lines(seen: &[Seen]) -> Vec<String> {
    seen.iter()
        .filter(|s| s.event == "CHAT_MSG_SYSTEM")
        .map(|s| {
            let text = s.args.split("  ").next().unwrap_or_default().trim_end();
            format!("{} {text}", s.event)
        })
        .collect()
}

/// A global string of the loaded stock UI.
fn global(rig: &mut Rig, key: &str) -> String {
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<String>(&format!("return {key}")).unwrap()
    })
    .expect("a VM")
}

/// `SMSG_CROSSED_INEBRIATION_THRESHOLD` (`0x6d01b0`) adds its line in its handler, between its
/// neighbours: with no item at once; with a cached item record at once (`0x6d01f8`); with a missing
/// one from the record's callback (`0x6cfff0`) at the answer's step. A player not held shows
/// nothing (`0x6d001f`), and an unnamed one reads `UNKNOWNOBJECT` (`0x72a24d`) while its name is
/// asked.
#[test]
fn the_inebriation_line_adds_in_its_handler_or_its_records_callback() {
    use benilla_protocol::messages::InebriationThreshold;
    const OTHER: u64 = 0x0000_0000_0000_0B0B;
    const UNNAMED: u64 = 0x0000_0000_0000_0B0C;
    const ALE: u32 = 0x8_4001;
    const LATE: u32 = 0x8_4002;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let template = |entry: u32, name: &str| SessionEvent::ItemTemplate {
        entry,
        info: Some(Box::new(crate::items::test_template(name))),
    };
    rig.packets(
        vec![
            player_create(OTHER),
            name_answer(OTHER, "Charzother"),
            player_create(UNNAMED),
            template(ALE, "Charz Ale"),
        ],
        2,
    );
    let drunk = |player: u64, threshold: u32, item: u32| {
        SessionEvent::InebriationThreshold(InebriationThreshold {
            player,
            threshold,
            item,
        })
    };
    let fill = |format: &str, args: &[&str]| {
        let args: Vec<_> = args
            .iter()
            .map(|a| benilla_ui::strings::Arg::S(a))
            .collect();
        format!(
            "CHAT_MSG_SYSTEM {}",
            benilla_ui::strings::fill(format, &args)
        )
    };
    let link =
        |entry: u32, name: &str| format!("|cffffffff|Hitem:{entry}:0:0:0:0:0:0:0:80|h[{name}]|h|r");
    let other_item2 = global(&mut rig, "DRUNK_MESSAGE_ITEM_OTHER2");
    let other1 = global(&mut rig, "DRUNK_MESSAGE_OTHER1");
    let other3 = global(&mut rig, "DRUNK_MESSAGE_ITEM_OTHER3");
    let unknown = global(&mut rig, "UNKNOWNOBJECT");

    let at_once = rig.packets(
        vec![
            motd_marker("before"),
            drunk(OTHER, 1, ALE),
            drunk(UNNAMED, 0, 0),
            drunk(0xDEAD, 0, 0),
            motd_marker("after"),
        ],
        2,
    );
    assert_eq!(
        system_lines(&at_once),
        vec![
            "CHAT_MSG_SYSTEM before".to_string(),
            fill(&other_item2, &["Charzother", &link(ALE, "Charz Ale")]),
            fill(&other1, &[&unknown]),
            "CHAT_MSG_SYSTEM after".to_string(),
        ],
        "the cached record's line and the unnamed player's at their step; the unheld player's none"
    );

    let waiting = rig.packets(vec![drunk(OTHER, 2, LATE), motd_marker("waiting")], 2);
    assert_eq!(
        system_lines(&waiting),
        vec!["CHAT_MSG_SYSTEM waiting".to_string()],
        "a missing record shows nothing yet"
    );
    let landed = rig.packets(vec![template(LATE, "Charz Late"), motd_marker("landed")], 2);
    assert_eq!(
        system_lines(&landed),
        vec![
            fill(&other3, &["Charzother", &link(LATE, "Charz Late")]),
            "CHAT_MSG_SYSTEM landed".to_string(),
        ],
        "the record's callback adds the line at the answer's step"
    );
}

/// The inebriation line names its player with `follow` on (`0x6d00d2` -> `0x72a000`): a player
/// holding an applied aura 279 (`SPELL_AURA_INITIALIZE_IMAGES`) is named by its caster.
#[test]
fn the_inebriation_line_names_an_image_holder_by_its_caster() {
    use benilla_protocol::messages::InebriationThreshold;
    const HOLDER: u64 = 0x0000_0000_0000_0B0D;
    const MAGE: u64 = 0x0000_0000_0000_0B0E;
    const IMAGE_SPELL: u32 = 58836;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    rig.packets(
        vec![
            player_create(HOLDER),
            name_answer(HOLDER, "Charzother"),
            name_answer(MAGE, "Jaina"),
        ],
        2,
    );
    {
        let world = rig.app.world_mut();
        let holder = world.resource::<benilla_session::net::GuidIndex>().0[&HOLDER];
        world
            .entity_mut(holder)
            .insert(crate::units::unit_auras::UnitAuras::of(
                MAGE,
                &[(0, IMAGE_SPELL, 0x1)],
            ));
        let mut spells = world
            .get_resource::<crate::windows::action::Spells>()
            .cloned()
            .unwrap_or_else(crate::windows::action::Spells::empty_for_tests);
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [(
                IMAGE_SPELL,
                benilla_formats::SpellDisplay {
                    effect_apply_aura: [279, 0, 0],
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
    }
    let other1 = global(&mut rig, "DRUNK_MESSAGE_OTHER1");
    let added = rig.packets(
        vec![
            SessionEvent::InebriationThreshold(InebriationThreshold {
                player: HOLDER,
                threshold: 0,
                item: 0,
            }),
            motd_marker("after"),
        ],
        2,
    );
    assert_eq!(
        system_lines(&added),
        vec![
            format!(
                "CHAT_MSG_SYSTEM {}",
                benilla_ui::strings::fill(&other1, &[benilla_ui::strings::Arg::S("Jaina")])
            ),
            "CHAT_MSG_SYSTEM after".to_string(),
        ],
        "the holder reads as its aura's caster"
    );
}

/// The inebriation line's unit name (`0x6d00d2` -> `0x72a000`) names an image holder whose caster
/// is out of view by guid (`0x72a18a` -> `0x74d750`): a player's name joined with its realm
/// (`0x4fd220`).
#[test]
fn the_inebriation_line_names_an_out_of_view_caster_with_its_realm() {
    use benilla_protocol::messages::InebriationThreshold;
    const HOLDER: u64 = 0x0000_0000_0000_0B1D;
    const MAGE: u64 = 0x0000_0000_0000_0B1E;
    const IMAGE_SPELL: u32 = 58836;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    rig.packets(
        vec![
            player_create(HOLDER),
            name_answer(HOLDER, "Charzother"),
            SessionEvent::PlayerName {
                guid: MAGE,
                name: "Jaina".into(),
                realm: "Dalaran".into(),
                race: 1,
                class: 8,
                gender: 1,
                declensions: None,
            },
        ],
        2,
    );
    {
        let world = rig.app.world_mut();
        let holder = world.resource::<benilla_session::net::GuidIndex>().0[&HOLDER];
        world
            .entity_mut(holder)
            .insert(crate::units::unit_auras::UnitAuras::of(
                MAGE,
                &[(0, IMAGE_SPELL, 0x1)],
            ));
        let mut spells = world
            .get_resource::<crate::windows::action::Spells>()
            .cloned()
            .unwrap_or_else(crate::windows::action::Spells::empty_for_tests);
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [(
                IMAGE_SPELL,
                benilla_formats::SpellDisplay {
                    effect_apply_aura: [279, 0, 0],
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
    }
    let other1 = global(&mut rig, "DRUNK_MESSAGE_OTHER1");
    let added = rig.packets(
        vec![
            SessionEvent::InebriationThreshold(InebriationThreshold {
                player: HOLDER,
                threshold: 0,
                item: 0,
            }),
            motd_marker("after"),
        ],
        2,
    );
    assert_eq!(
        system_lines(&added),
        vec![
            format!(
                "CHAT_MSG_SYSTEM {}",
                benilla_ui::strings::fill(&other1, &[benilla_ui::strings::Arg::S("Jaina-Dalaran")])
            ),
            "CHAT_MSG_SYSTEM after".to_string(),
        ]
    );
}

/// The inebriation line's unit name reads `UNKNOWNOBJECT` through the engine's string lookup
/// (`0x72a256` -> `0x819d40`): an unnamed player reads its plural twin first.
#[test]
fn the_inebriation_line_reads_unknownobjects_plural_twin_first() {
    use benilla_protocol::messages::InebriationThreshold;
    const UNNAMED: u64 = 0x0000_0000_0000_0B0F;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    rig.packets(vec![player_create(UNNAMED)], 2);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("UNKNOWNOBJECT_P1 = 'Someone'").unwrap()
    })
    .expect("a VM");
    let other1 = global(&mut rig, "DRUNK_MESSAGE_OTHER1");
    let added = rig.packets(
        vec![
            SessionEvent::InebriationThreshold(InebriationThreshold {
                player: UNNAMED,
                threshold: 0,
                item: 0,
            }),
            motd_marker("after"),
        ],
        2,
    );
    assert_eq!(
        system_lines(&added),
        vec![
            format!(
                "CHAT_MSG_SYSTEM {}",
                benilla_ui::strings::fill(&other1, &[benilla_ui::strings::Arg::S("Someone")])
            ),
            "CHAT_MSG_SYSTEM after".to_string(),
        ]
    );
}

/// `SMSG_SERVER_FIRST_ACHIEVEMENT` (`0x50b010`) adds its realm-first line in its handler, in wire
/// order between its neighbours.
#[test]
fn a_realm_first_line_adds_in_its_handler_between_its_neighbours() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let first =
        SessionEvent::ServerFirstAchievement(benilla_protocol::messages::ServerFirstAchievement {
            name: "Charzfirst".into(),
            guid: 0x0B0D,
            achievement: 457,
            linked: false,
        });
    // The add holds a line on an unnamed player (`0x509f48`), so the earner is named first.
    rig.packets(vec![name_answer(0x0B0D, "Charzfirst")], 2);
    let seen = rig.packets(vec![motd_marker("before"), first, motd_marker("after")], 2);
    let got: Vec<String> = seen
        .iter()
        .filter(|s| {
            s.event == "CHAT_MSG_ACHIEVEMENT"
                || (s.event == "CHAT_MSG_SYSTEM"
                    && (s.args.starts_with("before") || s.args.starts_with("after")))
        })
        .map(|s| {
            format!(
                "{} {}",
                s.event,
                s.args.split(' ').next().unwrap_or_default()
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            "CHAT_MSG_SYSTEM before",
            "CHAT_MSG_ACHIEVEMENT Charzfirst",
            "CHAT_MSG_SYSTEM after"
        ]
    );
}

/// The refer-a-friend verbs act inside their calls with the `World` lent. `GrantLevel`
/// (`0x523160`) sends `CMSG_GRANT_LEVEL` (`0x5231e1`), or shows its refusal with no name
/// (`0x5231fd`). `SummonFriend` (`0x523260`) refused 9 shows its line in the call when the name
/// is cached (`0x523341`), else from the name record's callback (`0x523210`, `0x523251`) at the
/// answer's step, ahead of the next packet's line. `ReportPlayerIsPVPAFK` (`0x6d74b0`) sends
/// (`0x6d74fc`), then adds its line (`0x6d7559`), before the call returns.
#[test]
fn the_refer_a_friend_verbs_send_or_refuse_inside_their_calls() {
    use benilla_protocol::field::{
        FIELD_PLAYER_FIELD_BYTES, FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_FACTIONTEMPLATE,
    };
    use benilla_session::net::ClientCommand;
    const FRIEND: u64 = 0x0000_0000_0000_0C01;
    const STRANGER: u64 = 0x0000_0000_0000_0C02;
    const MATE: u64 = 0x0000_0000_0000_0C03;
    let Some(mut rig) = Rig::login(&[
        OBJECT_TYPE_PLAYER,
        (FIELD_UNIT_LEVEL, 30),
        (FIELD_UNIT_FACTIONTEMPLATE, 1),
        (FIELD_PLAYER_FIELD_BYTES, 5 << 8),
    ]) else {
        return;
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    let raf = |guid| {
        player_create_with(
            guid,
            &[
                (FIELD_UNIT_DYNAMIC_FLAGS, 0x40),
                (FIELD_UNIT_LEVEL, 10),
                (FIELD_UNIT_FACTIONTEMPLATE, 1),
            ],
        )
    };
    rig.packets(
        vec![
            raf(FRIEND),
            raf(STRANGER),
            name_answer(STRANGER, "Charzstranger"),
            player_create(MATE),
            party_with(MATE),
            name_answer(MATE, "Mate"),
        ],
        2,
    );
    let target = |rig: &mut Rig, guid: u64| {
        let entity = rig
            .app
            .world()
            .resource::<benilla_session::net::GuidIndex>()
            .0[&guid];
        let mut selection = rig
            .app
            .world_mut()
            .resource_mut::<crate::target::Selection>();
        selection.guid = Some(guid);
        selection.target = Some(entity);
        rig.run(2);
        rig.take();
        rx.try_iter().for_each(drop);
    };
    let call = |rig: &mut Rig, chunk: &str| -> Vec<String> {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.run(&format!(
                "Log = {{}} local f = CreateFrame('Frame') \
                 f:RegisterEvent('UI_ERROR_MESSAGE') f:RegisterEvent('CHAT_MSG_SYSTEM') \
                 f:SetScript('OnEvent', function(_, e, t) Log[#Log + 1] = e .. ':' .. t end) \
                 {chunk} Log[#Log + 1] = 'after' f:UnregisterAllEvents()"
            ))
            .unwrap();
            s.eval::<Vec<String>>("return Log").unwrap()
        })
        .expect("a VM")
    };
    let not_in_group = global(&mut rig, "ERR_TARGET_NOT_IN_GROUP_S");
    let fill = |format: &str, name: &str| {
        benilla_ui::strings::fill(format, &[benilla_ui::strings::Arg::S(name)])
    };

    // GrantLevel: the friend passes, so the packet goes out inside the call and no line shows.
    target(&mut rig, FRIEND);
    assert_eq!(call(&mut rig, "GrantLevel('target')"), ["after"]);
    let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
    assert_eq!(
        sent,
        [format!(
            "{:?}",
            ClientCommand::GrantLevel { friend: FRIEND }
        )]
    );
    // A player who is no friend refuses inside the call with no name, sending nothing.
    target(&mut rig, MATE);
    let refused = global(&mut rig, "ERR_REFER_A_FRIEND_NOT_REFERRED_BY");
    assert_eq!(
        call(&mut rig, "GrantLevel('target')"),
        [format!("UI_ERROR_MESSAGE:{refused}"), "after".to_string()]
    );
    assert_eq!(rx.try_iter().count(), 0);

    // SummonFriend, refused 9 with the name cached: its system line inside the call.
    target(&mut rig, STRANGER);
    assert_eq!(
        call(&mut rig, "SummonFriend('target')"),
        [
            format!("CHAT_MSG_SYSTEM:{}", fill(&not_in_group, "Charzstranger")),
            "after".to_string()
        ]
    );
    // With it missing: nothing in the call, then the line at the name answer's step.
    target(&mut rig, FRIEND);
    assert_eq!(call(&mut rig, "SummonFriend('target')"), ["after"]);
    let seen = rig.packets(
        vec![name_answer(FRIEND, "Charzfriend"), motd_marker("next")],
        2,
    );
    let got: Vec<String> = seen
        .iter()
        .filter(|s| {
            s.event == "CHAT_MSG_SYSTEM"
                && (s.args.starts_with("Charzfriend") || s.args.starts_with("next"))
        })
        .map(|s| {
            let text = s.args.split("  ").next().unwrap_or_default().trim_end();
            format!("{}:{text}", s.event)
        })
        .collect();
    assert_eq!(
        got,
        [
            format!("CHAT_MSG_SYSTEM:{}", fill(&not_in_group, "Charzfriend")),
            "CHAT_MSG_SYSTEM:next".to_string()
        ],
        "the record's callback shows the line at the answer, ahead of the next packet's"
    );

    // ReportPlayerIsPVPAFK: the report, then its line, inside the call.
    rx.try_iter().for_each(drop);
    let reported = global(&mut rig, "REPORT_PVP_AFK_SENT");
    assert_eq!(
        call(&mut rig, "ReportPlayerIsPVPAFK('party1')"),
        [
            format!("CHAT_MSG_SYSTEM:{}", fill(&reported, "Mate")),
            "after".to_string()
        ]
    );
    let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
    assert_eq!(
        sent,
        [format!("{:?}", ClientCommand::ReportPvpAfk { guid: MATE })]
    );
}

// ── The world module (#1286): mirror timers, instance lockouts, transfer refusals ────────────────

/// The breath timer's start.
fn breath_start(remaining_ms: u32, scale: i32) -> SessionEvent {
    SessionEvent::MirrorTimerStart(benilla_protocol::messages::MirrorTimerStart {
        kind: 1,
        remaining_ms,
        duration_ms: 60_000,
        scale,
        paused: false,
        spell_id: 0,
    })
}

/// `MIRROR_TIMER_START` fires from its handler ahead of the record's write (`0x519c06` before `0x519c40`), so its listener reads the previous record; `MIRROR_TIMER_STOP` fires ahead of the clear (`0x519abc` before `0x519ad9`), so its listener reads the timer still running. A restate and a stop in one frame fire in wire order, each reading the record as of its step.
#[test]
fn mirror_timer_edges_fire_from_their_handler_around_the_record() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let seen = rig.packets(vec![breath_start(45_000, -1)], 2);
    assert_eq!(
        pin(&seen, &["MIRROR_TIMER_START"], &["mirror"]),
        vec!["MIRROR_TIMER_START BREATH 45000 60000 -1 0 Breath | mirror=UNKNOWN/0/0"]
    );
    let now = rig.live_now().line(&["mirror"]);
    assert!(
        now.starts_with("NOW | mirror=BREATH/45000/-1"),
        "the record is written behind the event: {now}"
    );
    let seen = rig.packets(
        vec![
            breath_start(30_000, 10),
            SessionEvent::MirrorTimerStop { kind: 1 },
        ],
        2,
    );
    assert_eq!(
        pin(
            &seen,
            &["MIRROR_TIMER_START", "MIRROR_TIMER_STOP"],
            &["mirror"]
        ),
        vec![
            "MIRROR_TIMER_START BREATH 30000 60000 10 0 Breath | mirror=BREATH/45000/-1",
            "MIRROR_TIMER_STOP BREATH | mirror=BREATH/30000/10",
        ]
    );
    assert_eq!(rig.live_now().line(&["mirror"]), "NOW | mirror=UNKNOWN/0/0");
}

/// The tutorial fires from the start's handler between the event and the record's write (`0x519c06`, `0x519c20`, `0x519c40`), so its listener reads the previous record: Fatigue (`0x1a`) for type 0, Breath (`0x1c`) for type 1.
#[test]
fn the_mirror_timer_tutorials_fire_ahead_of_the_records_write() {
    let Some(mut rig) = Rig::login_after(
        vec![SessionEvent::TutorialFlags(vec![0; 32])],
        &[OBJECT_TYPE_PLAYER],
    ) else {
        return;
    };
    let fatigue = SessionEvent::MirrorTimerStart(benilla_protocol::messages::MirrorTimerStart {
        kind: 0,
        remaining_ms: 50_000,
        duration_ms: 60_000,
        scale: -1,
        paused: false,
        spell_id: 0,
    });
    let seen = rig.packets(vec![fatigue, breath_start(45_000, -1)], 2);
    assert_eq!(
        pin(
            &seen,
            &["MIRROR_TIMER_START", "TUTORIAL_TRIGGER"],
            &["mirror0", "mirror"]
        ),
        vec![
            "MIRROR_TIMER_START EXHAUSTION 50000 60000 -1 0 Fatigue | mirror0=UNKNOWN/0/0 mirror=UNKNOWN/0/0",
            "TUTORIAL_TRIGGER 27 | mirror0=UNKNOWN/0/0 mirror=UNKNOWN/0/0",
            "MIRROR_TIMER_START BREATH 45000 60000 -1 0 Breath | mirror0=EXHAUSTION/50000/-1 mirror=UNKNOWN/0/0",
            "TUTORIAL_TRIGGER 29 | mirror0=EXHAUSTION/50000/-1 mirror=UNKNOWN/0/0",
        ]
    );
}

fn lock_warning(ms: u32) -> SessionEvent {
    SessionEvent::InstanceLockWarning {
        warning: benilla_protocol::messages::InstanceLockWarning {
            ms,
            completed_mask: 0,
            extending: false,
        },
    }
}

/// The game UI's world leave on a `/reload` stops every mirror timer first, in record order, each read before its clear (`0x528cba` -> `0x513ea0`), and the lock clock last, ahead of `PLAYER_LEAVING_WORLD` (`0x528ebb`, `0x528edc`); the rebuilt UI reads both empty.
#[test]
fn a_reload_stops_the_mirror_timers_and_the_lock_clock_ahead_of_leaving_the_world() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    rig.packets(vec![breath_start(45_000, -1), lock_warning(90_000)], 2);
    // The dying UI's events reach a sink outside it, as the rebuilt UI's own observer cannot.
    let sink = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    {
        let script = rig
            .app
            .world()
            .non_send_resource::<benilla_ui::script::UiScript>();
        let into = sink.clone();
        let f = script
            .lua()
            .create_function(move |_, line: String| {
                into.lock().unwrap().push(line);
                Ok(())
            })
            .unwrap();
        script.lua().globals().set("CHARZ_SINK", f).unwrap();
        script
            .run(
                r##"local f = CreateFrame("Frame") f:RegisterAllEvents()
                f:SetScript("OnEvent", function(_, e, ...)
                    local args = {}
                    for i = 1, select("#", ...) do args[#args + 1] = tostring((select(i, ...))) end
                    CHARZ_SINK(e .. "\t" .. table.concat(args, " ") .. "\t" .. CHARZ_ANSWERS())
                end)"##,
            )
            .unwrap();
    }
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    let mut seen: Vec<Seen> = sink
        .lock()
        .unwrap()
        .iter()
        .map(|l| Seen::parse(l))
        .collect();
    seen.extend(rig.take());
    let lines = pin(
        &seen,
        &[
            "MIRROR_TIMER_STOP",
            "INSTANCE_LOCK_STOP",
            "PLAYER_LEAVING_WORLD",
            "PLAYER_ENTERING_WORLD",
        ],
        &["mirror", "lock"],
    );
    assert_eq!(
        lines,
        vec![
            "MIRROR_TIMER_STOP EXHAUSTION | mirror=BREATH/45000/-1 lock=89",
            "MIRROR_TIMER_STOP BREATH | mirror=BREATH/45000/-1 lock=89",
            "MIRROR_TIMER_STOP FEIGNDEATH | mirror=UNKNOWN/0/0 lock=89",
            "INSTANCE_LOCK_STOP | mirror=UNKNOWN/0/0 lock=0",
            "PLAYER_LEAVING_WORLD | mirror=UNKNOWN/0/0 lock=0",
            "PLAYER_ENTERING_WORLD | mirror=UNKNOWN/0/0 lock=0",
        ]
    );
}

/// The load writes the game UI's map inside itself (`0x4d776a` -> `0x519627`), before the rolls close (`0x403c03`): a changed-map login verify loads in its handler (`0x403ea3`), so the welcome behind it in the batch reads the new map in `IsInInstance` (`0x5156a3`), and one behind a same-map verify reads the map loaded.
#[test]
fn a_handler_behind_a_login_verify_reads_the_map_it_loaded() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let verify = |map_id| SessionEvent::Worldport {
        map_id,
        position: [0.0; 3],
        orientation: 0.0,
        needs_ack: false,
    };
    let welcome = || SessionEvent::RaidInstanceMessage {
        message: benilla_protocol::messages::RaidInstanceMessage {
            message_type: 4,
            map: 36,
            difficulty: 0,
            seconds: 0,
            welcome: Some((false, false)),
        },
    };
    let inst = |seen: &[Seen]| {
        pin(seen, &["RAID_INSTANCE_WELCOME"], &["inst"])
            .into_iter()
            .map(|l| l.rsplit(" | ").next().unwrap_or_default().to_string())
            .collect::<Vec<_>>()
    };
    // When the load last wrote the object manager's map: a load writes it even with the same map.
    let written = |rig: &Rig| {
        rig.app
            .world()
            .get_resource_ref::<crate::net::LoadedMap>()
            .map(|m| m.last_changed())
    };
    assert_eq!(
        inst(&rig.packets(vec![verify(0), welcome()], 2)),
        ["inst=none"],
        "Eastern Kingdoms"
    );
    let before = written(&rig);
    let seen = rig.packets(vec![verify(36), welcome()], 2);
    assert_eq!(
        inst(&seen),
        ["inst=party"],
        "Deadmines, written inside the verify's load"
    );
    let loaded = written(&rig);
    assert_ne!(loaded, before, "a changed-map verify writes the loaded map");
    let seen = rig.packets(vec![verify(36), welcome()], 2);
    assert_eq!(inst(&seen), ["inst=party"], "the map stays");
    assert_eq!(
        written(&rig),
        loaded,
        "a same-map verify loads nothing: the loaded map not written"
    );
}

/// A quest a player shares, open across a port: the leave's quest part closes it (`0x528cec` -> `0x58dd30` -> `0x58ca70`) from our player's destroy, while the sharer is still an object (`0x58caa5`), so the decline goes to the sharer naming the quest (`0x58cadc`-`0x58cb1f`), and `QUEST_FINISHED` fires ahead of `PLAYER_LEAVING_WORLD`.
#[test]
fn a_shared_quest_open_across_a_port_declines_to_the_sharer() {
    use benilla_protocol::messages::{QuestDetails, QuestShareMsg};
    const SHARER: u64 = 0x0000_0000_0000_0B01;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![player_create_with(SHARER, &[])], 2);
    rig.app
        .world_mut()
        .non_send_resource_mut::<crate::windows::quest::QuestGiver>()
        .open(
            SHARER,
            crate::windows::quest::QuestView::Detail(QuestDetails {
                npc: SHARER,
                sharer: SHARER,
                quest_id: QUEST,
                title: "Charz".into(),
                ..Default::default()
            }),
        );
    rx.try_iter().for_each(drop);
    let seen = rig.packets(vec![new_world()], 3);
    assert_eq!(
        fired(&seen, &["QUEST_FINISHED", "PLAYER_LEAVING_WORLD"]),
        ["QUEST_FINISHED", "PLAYER_LEAVING_WORLD"]
    );
    let sent: Vec<_> = rx.try_iter().collect();
    assert!(
        sent.iter().any(|c| matches!(
            c,
            benilla_session::net::ClientCommand::QuestPushResult {
                sharer: SHARER,
                quest: QUEST,
                msg,
            } if *msg == QuestShareMsg::DECLINE_QUEST
        )),
        "the decline goes to the sharer: {sent:?}"
    );
}

/// A cross-map `SMSG_NEW_WORLD` to Stormwind.
fn new_world() -> SessionEvent {
    SessionEvent::Worldport {
        map_id: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.0,
        needs_ack: true,
    }
}

/// `SMSG_NEW_WORLD` only arms the load on a zero timer (`0x403dcb` -> `0x403b70`), which runs at the next pass's timers (`0x481100`): a line behind the port fires in its own handler, ahead of the whole leave, whose `PLAYER_LEAVING_WORLD` is the leave's last step (`0x528edc`), right behind its lock stop (`0x528ebb`).
#[test]
fn a_line_behind_a_port_fires_ahead_of_the_whole_leave() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    const ANN: u64 = 0x31;
    rig.packets(vec![name_answer(ANN, "Ann")], 1);
    let seen = rig.packets(vec![new_world(), say_from(ANN, "bye")], 2);
    assert_eq!(
        fired(
            &seen,
            &[
                "CHAT_MSG_SAY",
                "MIRROR_TIMER_STOP",
                "INSTANCE_LOCK_STOP",
                "PLAYER_LEAVING_WORLD",
            ]
        ),
        [
            "CHAT_MSG_SAY",
            "MIRROR_TIMER_STOP",
            "MIRROR_TIMER_STOP",
            "MIRROR_TIMER_STOP",
            "INSTANCE_LOCK_STOP",
            "PLAYER_LEAVING_WORLD",
        ]
    );
}

/// Our player's destructor on a port regains regen for an active player in combat before it leaves (`0x6e50c8` -> `0x6e50d2`, `0x52461f`), lockdown lifted at the event; the next body's create, out of combat, fires no second edge.
#[test]
fn a_port_in_combat_enables_regen_ahead_of_the_leave_once() {
    let Some((_rig, seen)) = (|| {
        let mut rig = Rig::login(&[OBJECT_TYPE_PLAYER])?;
        rig.packets(vec![flags(crate::player::UNIT_FLAG_IN_COMBAT)], 3);
        let mut seen = rig.packets(vec![new_world()], 3);
        seen.extend(rig.packets(vec![self_create(&[OBJECT_TYPE_PLAYER])], 4));
        Some((rig, seen))
    })() else {
        return;
    };
    assert_eq!(
        pin(
            &seen,
            &[
                "PLAYER_REGEN_ENABLED",
                "MIRROR_TIMER_STOP",
                "PLAYER_LEAVING_WORLD",
                "PLAYER_ENTERING_WORLD",
            ],
            &["lockdown"],
        ),
        vec![
            "PLAYER_REGEN_ENABLED | lockdown=nil",
            "MIRROR_TIMER_STOP EXHAUSTION | lockdown=nil",
            "MIRROR_TIMER_STOP BREATH | lockdown=nil",
            "MIRROR_TIMER_STOP FEIGNDEATH | lockdown=nil",
            "PLAYER_LEAVING_WORLD | lockdown=nil",
            "PLAYER_ENTERING_WORLD | lockdown=nil",
        ]
    );
}

/// The rest of a `CHAT_MSG_SYSTEM` line's arguments after its text, as the observer logged them.
fn chat_tail(seen: &[Seen], text: &str) -> String {
    seen.iter()
        .find(|s| s.event == "CHAT_MSG_SYSTEM" && s.args.starts_with(text))
        .map(|s| s.args[text.len()..].to_string())
        .unwrap_or_default()
}

/// The lock clock's handler writes, then raises (`0x513b35` before `0x513b4f`); the save's handler stops the clock, its event raised, before it adds its line (`0x52bb54` before `0x52bbae`). In both packet orders each listener reads the clock as of its step.
#[test]
fn the_lock_clock_and_the_save_fire_in_wire_order_with_the_clock_at_each() {
    let saved = "You are now saved to this instance";
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let events = [
        "INSTANCE_LOCK_START",
        "INSTANCE_LOCK_STOP",
        "CHAT_MSG_SYSTEM",
    ];
    let seen = rig.packets(
        vec![
            lock_warning(90_000),
            SessionEvent::InstanceSaveCreated { flag: 0 },
        ],
        2,
    );
    assert_eq!(
        pin(&seen, &events, &["lock"]),
        vec![
            "INSTANCE_LOCK_START | lock=89".to_string(),
            "INSTANCE_LOCK_STOP | lock=0".to_string(),
            format!(
                "CHAT_MSG_SYSTEM {saved}{} | lock=0",
                chat_tail(&seen, saved)
            ),
        ]
    );
    let seen = rig.packets(
        vec![
            SessionEvent::InstanceSaveCreated { flag: 0 },
            lock_warning(90_000),
        ],
        2,
    );
    assert_eq!(
        pin(&seen, &events, &["lock"]),
        vec![
            "INSTANCE_LOCK_STOP | lock=0".to_string(),
            format!(
                "CHAT_MSG_SYSTEM {saved}{} | lock=0",
                chat_tail(&seen, saved)
            ),
            "INSTANCE_LOCK_START | lock=89".to_string(),
        ]
    );
}

/// The raid welcome fires from its handler (`0x50cc44`) with the map's name and its difficulty's text, and a countdown line is added at its own packet's step, in wire order.
#[test]
fn the_raid_welcome_and_a_countdown_fire_in_wire_order() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let message = |message_type, welcome| SessionEvent::RaidInstanceMessage {
        message: benilla_protocol::messages::RaidInstanceMessage {
            message_type,
            map: 631,
            difficulty: 1,
            seconds: 2 * 3_600 + 30,
            welcome,
        },
    };
    let seen = rig.packets(vec![message(4, Some((true, false))), message(1, None)], 1);
    let events: Vec<String> = seen
        .iter()
        .filter(|s| s.event == "RAID_INSTANCE_WELCOME" || s.event == "CHAT_MSG_SYSTEM")
        .map(|s| {
            format!(
                "{} {}",
                s.event,
                s.args.split(' ').next().unwrap_or_default()
            )
        })
        .collect();
    assert_eq!(
        events,
        vec!["RAID_INSTANCE_WELCOME Icecrown", "CHAT_MSG_SYSTEM Your"],
        "{seen:?}"
    );
    let welcome = seen
        .iter()
        .find(|s| s.event == "RAID_INSTANCE_WELCOME")
        .expect("the welcome");
    assert!(
        welcome.args.ends_with("7230 1 0"),
        "seconds, locked, extended: {}",
        welcome.args
    );
}

/// A login inside a raid: the in-game UI is up before the login goes (`0x4db8f5`, then `0x4db95a`), so the burst's welcome (`0x50cc44`), lock warning (clock write `0x513b35`, then fire `0x513b4f`) raise at their handlers in arrival order, and `PLAYER_LOGIN` and `PLAYER_ENTERING_WORLD` fire from our create's world entry (`0x6e8186` -> `0x528010`, `0x528193`, `0x5281a6`), behind or ahead of them by where the create lands. The countdown line ahead of our create queues outside the world (`0x509f48`) until the chat's world entry behind `PLAYER_ENTERING_WORLD` (`0x5281b3`).
#[test]
fn a_login_burst_raises_the_welcome_and_the_lock_into_the_loaded_ui() {
    let message = |message_type, welcome| SessionEvent::RaidInstanceMessage {
        message: benilla_protocol::messages::RaidInstanceMessage {
            message_type,
            map: 631,
            difficulty: 1,
            seconds: 2 * 3_600 + 30,
            welcome,
        },
    };
    let burst = || {
        vec![
            message(4, Some((true, false))),
            lock_warning(90_000),
            message(1, None),
        ]
    };
    let order = |seen: &[Seen]| -> Vec<String> {
        seen.iter()
            .filter(|s| {
                [
                    "PLAYER_LOGIN",
                    "PLAYER_ENTERING_WORLD",
                    "RAID_INSTANCE_WELCOME",
                    "INSTANCE_LOCK_START",
                ]
                .contains(&s.event.as_str())
                    || (s.event == "CHAT_MSG_SYSTEM" && s.args.starts_with("Your instance lock"))
            })
            .map(|s| {
                format!(
                    "{} {} | lock={}",
                    s.event,
                    s.args.split(' ').next().unwrap_or_default(),
                    s.verbs.get("lock").map_or("?", String::as_str),
                )
            })
            .collect()
    };
    // The clock counts down from the packet's arrival, which is at or after `injected`: a nonzero read lies at most 89 and at least the 90 s span less the whole seconds since `injected`, then pins as `lock=89`.
    let ran = |lines: Vec<String>, injected: std::time::Instant| -> Vec<String> {
        let gone = injected.elapsed().as_secs() as u32;
        lines
            .into_iter()
            .map(|l| match l.rsplit_once("lock=") {
                Some((head, n)) if n != "0" => {
                    let left: u32 = n.parse().expect("the clock reads");
                    assert!(left <= 89 && left + gone + 1 >= 90, "{l}: {gone} s gone");
                    format!("{head}lock=89")
                }
                _ => l,
            })
            .collect()
    };

    // The burst ahead of our create.
    let Some(mut rig) = Rig::login_after(burst(), &[]) else {
        return;
    };
    let seen = rig.take();
    assert_eq!(
        ran(order(&seen), rig.injected),
        vec![
            "RAID_INSTANCE_WELCOME Icecrown | lock=0",
            "INSTANCE_LOCK_START  | lock=89",
            "PLAYER_LOGIN  | lock=89",
            "PLAYER_ENTERING_WORLD  | lock=89",
            "CHAT_MSG_SYSTEM Your | lock=89",
        ],
        "{seen:?}"
    );
    let welcome = seen
        .iter()
        .find(|s| s.event == "RAID_INSTANCE_WELCOME")
        .expect("the welcome");
    assert!(
        welcome.args.ends_with("7230 1 0"),
        "seconds, locked, extended: {}",
        welcome.args
    );
    // Two seconds on, the clock has counted down from the arrival: at most 88, at least the span less the time since `injected`.
    std::thread::sleep(std::time::Duration::from_secs(2));
    let gone = rig.injected.elapsed().as_secs() as u32;
    let left: u32 = rig.live_now().verbs["lock"]
        .parse()
        .expect("the clock reads");
    assert!(
        left <= 90 - 2 && left + gone + 1 >= 90,
        "the 90 s clock from its arrival, {gone} s gone: {left}"
    );
    drop(rig);

    // The same burst behind our create: our create's world entry first.
    let Some(mut rig) = Rig::login_around(Vec::new(), &[], burst()) else {
        return;
    };
    let seen = rig.take();
    assert_eq!(
        ran(order(&seen), rig.injected),
        vec![
            "PLAYER_LOGIN  | lock=0",
            "PLAYER_ENTERING_WORLD  | lock=0",
            "RAID_INSTANCE_WELCOME Icecrown | lock=0",
            "INSTANCE_LOCK_START  | lock=89",
            "CHAT_MSG_SYSTEM Your | lock=89",
        ],
        "{seen:?}"
    );
}

/// The difficulty change's last step raises `PLAYER_DIFFICULTY_CHANGED`, then its line (`0x52c5a5` before `0x52c5d7`); a transfer refusal behind it is a system line added at its own handler (`0x403910`, `0x403acc`), in wire order.
#[test]
fn a_difficulty_change_and_a_transfer_refusal_fire_from_their_handlers_in_wire_order() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let seen = rig.packets(
        vec![
            SessionEvent::DifficultyChangeResult(
                benilla_protocol::messages::DifficultyChangeResult::Done,
            ),
            SessionEvent::TransferAborted {
                map: 33,
                reason: 2,
                arg: None,
            },
        ],
        2,
    );
    let events: Vec<&str> = seen
        .iter()
        .map(|s| s.event.as_str())
        .filter(|e| {
            matches!(
                *e,
                "PLAYER_DIFFICULTY_CHANGED"
                    | "CHAT_MSG_SYSTEM"
                    | "UI_INFO_MESSAGE"
                    | "UI_ERROR_MESSAGE"
            )
        })
        .collect();
    assert_eq!(
        events.len(),
        3,
        "the event, its line, the refusal: {seen:?}"
    );
    assert_eq!(events[0], "PLAYER_DIFFICULTY_CHANGED", "{seen:?}");
    let refusal = seen
        .iter()
        .rfind(|s| s.event == "CHAT_MSG_SYSTEM")
        .expect("the refusal");
    assert!(
        refusal
            .args
            .starts_with("Transfer Aborted: instance is full"),
        "reason 2's text: {}",
        refusal.args
    );
    assert_eq!(
        events[2], "CHAT_MSG_SYSTEM",
        "the refusal comes last: {seen:?}"
    );
}

// ── The world module's teardown order (#1286) ────────────────────────────────────────────────────

/// Record, into the CVar `name` (which outlives the VM), each of `events` as `EVENT[:arg1]@probe,`, `probe` a Lua expression read at the event.
fn record_into_cvar(rig: &mut Rig, name: &str, events: &[&str], probe: &str) {
    let list = events
        .iter()
        .map(|e| format!("'{e}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let chunk = format!(
        "RegisterCVar('{name}', '') SetCVar('{name}', '') local f = CreateFrame('Frame') \
         for _, e in ipairs({{ {list} }}) do f:RegisterEvent(e) end \
         f:SetScript('OnEvent', function(_, e, a1) \
         if e == 'START_LOOT_ROLL' then CHARZ_ROLL = a1 end \
         SetCVar('{name}', GetCVar('{name}') .. e .. (a1 and (':' .. tostring(a1)) or '') .. '@' .. tostring({probe}) .. ',') end)"
    );
    super::live::with_live_world(rig.app.world_mut(), |s| s.run(&chunk))
        .expect("a VM")
        .expect("the recorder loads");
}

/// The CVar [`record_into_cvar`] wrote.
fn recorded(rig: &Rig, name: &str) -> String {
    rig.app
        .world()
        .resource::<crate::host::cvars::Cvars>()
        .get(name)
        .unwrap_or_default()
        .to_string()
}

/// Our pet, held, and named in our summon field.
fn summon_pet(rig: &mut Rig) {
    let pet = SessionEvent::ObjectCreate {
        guid: PET,
        kind: EntityKind::Unit,
        display_id: None,
        position: [-8949.0, -132.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        fields: ObjectFields::from_pairs(&[
            (FIELD_UNIT_HEALTH, 500),
            (FIELD_UNIT_MAXHEALTH, 500),
            (FIELD_UNIT_LEVEL, 80),
        ])
        .into_created(ObjectType::Unit),
    };
    rig.packets(
        vec![
            pet,
            self_values(&[
                (FIELD_UNIT_SUMMON, PET as u32),
                (FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            ]),
        ],
        3,
    );
}

/// Our pet's targeting cursor up at count 4 for Fireball.
fn raise_pet_cursor(rig: &mut Rig) {
    let world = rig.app.world_mut();
    let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
    targeting.enter(133, crate::spell::CastCommit::Pet { caster: PET }, 0x40);
    targeting.count_at_commit(4);
}

/// A lost link ends the character through the game's destroy, whose targeting stop and our player's destroy run with every object still held (`0x4daa8e` -> `0x406510`: `0x4065fc`, then `0x406601`): our pet's cursor ends with `UNIT_SPELLCAST_FAILED_QUIET` to `"pet"` (`0x80633b`, `0x806358`) and the selection update for our pet (`0x8055b5`), ahead of the leave's `PLAYER_LEAVING_WORLD` (`0x6e50da` -> `0x528edc`), which still finds our pet.
#[test]
fn a_lost_link_stops_a_pet_cursor_with_every_object_held() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    // Attended: nothing reconnects, so the link's loss ends the character.
    let _attended = EnvGuard::unset("WOW_UNATTENDED");
    summon_pet(&mut rig);
    raise_pet_cursor(&mut rig);
    record_into_cvar(
        &mut rig,
        "charzLost",
        &[
            "UNIT_SPELLCAST_FAILED_QUIET",
            "ACTIONBAR_UPDATE_STATE",
            "CURRENT_SPELL_CAST_CHANGED",
            "PLAYER_LEAVING_WORLD",
        ],
        "tostring(SpellIsTargeting()) .. '/' .. tostring(UnitExists('pet'))",
    );
    rig.packets(
        vec![SessionEvent::Disconnected {
            reason: "socket".into(),
            end: benilla_protocol::SessionEnd::Lost,
        }],
        3,
    );
    assert_eq!(
        recorded(&rig, "charzLost"),
        concat!(
            "UNIT_SPELLCAST_FAILED_QUIET:pet@1/1,",
            "ACTIONBAR_UPDATE_STATE@nil/1,",
            "CURRENT_SPELL_CAST_CHANGED@nil/1,",
            "PLAYER_LEAVING_WORLD@nil/1,",
        )
    );
}

/// A logout's game destroy drops every roll with no event first (`0x4065eb` -> `0x6fafb0`), then destroys our player with our pet still held (`0x406601`), so the leave's `PLAYER_LEAVING_WORLD` reads no roll and our pet (`0x528edc`).
#[test]
fn a_logout_drops_the_rolls_ahead_of_its_leave_with_our_pet_held() {
    use benilla_protocol::messages::LootStartRoll;
    const GEM: u32 = 0x9_3001;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let (tx, _rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    summon_pet(&mut rig);
    record_into_cvar(
        &mut rig,
        "charzOut",
        &["START_LOOT_ROLL", "CANCEL_LOOT_ROLL", "PLAYER_LEAVING_WORLD"],
        "tostring((select(3, pcall(GetLootRollItemInfo, CHARZ_ROLL or 0)))) .. '/' .. tostring(UnitExists('pet'))",
    );
    rig.packets(
        vec![
            SessionEvent::ItemTemplate {
                entry: GEM,
                info: Some(Box::new(crate::items::test_template("Charz Gem"))),
            },
            SessionEvent::LootStartRoll(LootStartRoll {
                looted_target: 0x999,
                map_id: 0,
                item_slot: 0,
                item_id: GEM,
                random_suffix: 0,
                random_property_id: 0,
                count: 1,
                countdown_ms: 60_000,
                vote_mask: 0x0F,
            }),
        ],
        3,
    );
    rig.packets(vec![SessionEvent::LoggedOut], 3);
    assert_eq!(
        recorded(&rig, "charzOut"),
        "START_LOOT_ROLL:0@Charz Gem/1,PLAYER_LEAVING_WORLD@nil/1,"
    );
}

/// A new world's load closes the barber shop (`0x403ba2`), its `BARBER_SHOP_CLOSE` fired at that step, ahead of our player's destroy, whose regen in combat (`0x403ba7` -> `0x6e50d2`) and leave (`0x6e50da`) follow.
#[test]
fn a_port_in_combat_closes_the_barber_ahead_of_the_regen() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            SessionEvent::EnableBarberShop,
            flags(crate::player::UNIT_FLAG_IN_COMBAT),
        ],
        3,
    );
    let seen = rig.packets(vec![new_world()], 3);
    assert_eq!(
        fired(
            &seen,
            &[
                "BARBER_SHOP_CLOSE",
                "PLAYER_REGEN_ENABLED",
                "MIRROR_TIMER_STOP",
                "PLAYER_LEAVING_WORLD",
            ]
        ),
        [
            "BARBER_SHOP_CLOSE",
            "PLAYER_REGEN_ENABLED",
            "MIRROR_TIMER_STOP",
            "MIRROR_TIMER_STOP",
            "MIRROR_TIMER_STOP",
            "PLAYER_LEAVING_WORLD",
        ]
    );
}

/// The game UI's world leave closes the barber shop (`0x528da5` -> `0x52ed90` -> `0x52e9f0`), ahead of its lock stop (`0x528ebb`) and `PLAYER_LEAVING_WORLD` (`0x528edc`): a `/reload` (`0x52901a`) and a logout (`0x406601` -> `0x6e50da`) close it.
#[test]
fn the_world_leave_closes_the_barber_on_a_reload_and_a_logout() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let events = &[
        "BARBER_SHOP_CLOSE",
        "INSTANCE_LOCK_STOP",
        "PLAYER_LEAVING_WORLD",
    ];
    rig.packets(vec![SessionEvent::EnableBarberShop], 3);
    record_into_cvar(&mut rig, "charzBarber", events, "''");
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    let order = "BARBER_SHOP_CLOSE@,INSTANCE_LOCK_STOP@,PLAYER_LEAVING_WORLD@,";
    assert_eq!(recorded(&rig, "charzBarber"), order, "the reload");
    rig.packets(vec![SessionEvent::EnableBarberShop], 3);
    record_into_cvar(&mut rig, "charzBarber", events, "''");
    rig.packets(vec![SessionEvent::LoggedOut], 3);
    assert_eq!(recorded(&rig, "charzBarber"), order, "the logout");
}

/// The game shutdown resets the three mirror records whatever the leave did (`0x406641` -> `0x529160`: `0x529363`-`0x5293e2`): a timer started after a port spent the leave's latch (`0x528c39`) does not outlive the logout.
#[test]
fn the_game_shutdown_resets_the_mirror_records_past_a_spent_leave() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![new_world()], 3);
    rig.packets(vec![breath_start(45_000, -1)], 2);
    assert!(
        !rig.app
            .world()
            .resource::<crate::windows::mirror::MirrorRecords>()
            .is_empty(),
        "the start wrote its record"
    );
    let seen = rig.packets(vec![SessionEvent::LoggedOut], 3);
    assert!(
        fired(&seen, &["MIRROR_TIMER_STOP"]).is_empty(),
        "the spent leave stops nothing"
    );
    assert!(rig
        .app
        .world()
        .resource::<crate::windows::mirror::MirrorRecords>()
        .is_empty());
}

/// `SMSG_TRANSFER_PENDING`'s controls clear cancels our casts by caster (`0x4014ce` -> `0x5194c0` -> `0x809ac0` -> `0x806390`), the record's caster the unit for a spell (`0x80cdc6`): our own spell's cursor ends as a stop does (`0x8063c8` -> `0x806200`), and our pet's cursor, cast by the pet, stays up.
#[test]
fn a_transfer_pending_ends_our_own_cursor_and_keeps_our_pets() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let pending = || SessionEvent::TransferPending {
        map_id: 1,
        transport_entry: None,
        transport_map: None,
    };
    raise_cursor(&mut rig);
    let seen = rig.packets(vec![pending()], 2);
    assert_eq!(
        pin(&seen, &CURSOR_STOP[..3], &["targeting"]),
        [
            "UNIT_SPELLCAST_FAILED_QUIET player Fireball Rank 1 4 | targeting=1",
            "ACTIONBAR_UPDATE_STATE | targeting=nil",
            "CURRENT_SPELL_CAST_CHANGED | targeting=nil",
        ]
    );
    summon_pet(&mut rig);
    raise_pet_cursor(&mut rig);
    let seen = rig.packets(vec![pending()], 2);
    assert!(pin(&seen, &CURSOR_STOP[..1], &[]).is_empty(), "{seen:?}");
    assert!(rig
        .app
        .world()
        .resource::<crate::spell::SpellTargeting>()
        .active());
}

/// The game UI's world leave drops the encounter's boss slots (`0x528db4` -> `0x5edb10`) ahead of `PLAYER_LEAVING_WORLD` (`0x528edc`), but not on a `/reload` (`[0xbd0790]`, set at `0x52b00c`; `0x5edb17`).
#[test]
fn the_world_leave_drops_the_boss_slots_outside_a_reload() {
    use benilla_protocol::messages::EncounterUnitUpdate;
    const BOSS: u64 = 0xF130_0000_0400_0001;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            player_create(BOSS),
            SessionEvent::EncounterUnit {
                update: EncounterUnitUpdate::Engage {
                    guid: BOSS,
                    priority: 0,
                },
            },
        ],
        3,
    );
    let probe = "UnitExists('boss1')";
    record_into_cvar(&mut rig, "charzBoss", &["PLAYER_LEAVING_WORLD"], probe);
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    assert_eq!(
        recorded(&rig, "charzBoss"),
        "PLAYER_LEAVING_WORLD@1,",
        "the reload"
    );
    record_into_cvar(&mut rig, "charzBoss", &["PLAYER_LEAVING_WORLD"], probe);
    rig.packets(vec![SessionEvent::LoggedOut], 3);
    assert_eq!(
        recorded(&rig, "charzBoss"),
        "PLAYER_LEAVING_WORLD@nil,",
        "the logout"
    );
}

/// The world entry fires `PLAYER_ENTERING_BATTLEGROUND` behind `PLAYER_ENTERING_WORLD` when the UI's map is a battleground or an arena (`0x5283cf`-`0x528408`, `InstanceType` 3 or 4): Warsong Gulch fires it, Eastern Kingdoms does not.
#[test]
fn a_battleground_entry_fires_its_event_behind_the_world_entry() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let port = |map_id| SessionEvent::Worldport {
        map_id,
        position: [1000.0, 1000.0, 300.0],
        orientation: 0.0,
        needs_ack: true,
    };
    let events = &["PLAYER_ENTERING_WORLD", "PLAYER_ENTERING_BATTLEGROUND"];
    rig.packets(vec![port(489)], 3);
    let seen = rig.packets(vec![self_create(&[OBJECT_TYPE_PLAYER])], 4);
    assert_eq!(fired(&seen, events), events, "Warsong Gulch");
    rig.packets(vec![port(0)], 3);
    let seen = rig.packets(vec![self_create(&[OBJECT_TYPE_PLAYER])], 4);
    assert_eq!(
        fired(&seen, events),
        ["PLAYER_ENTERING_WORLD"],
        "Eastern Kingdoms"
    );
}

/// The world leave's barber part closes the shop at its step (`0x528da5`), so the stable part's `PET_STABLE_CLOSED` ahead of it (`0x528d5a` -> `0x5a1160`) still reads the shop open, and `BARBER_SHOP_CLOSE` reads it closed.
#[test]
fn the_leave_parts_ahead_of_the_barber_read_the_shop_open() {
    let Some(mut rig) = Rig::login_around(
        Vec::new(),
        &[OBJECT_TYPE_PLAYER],
        vec![stable_master_create()],
    ) else {
        return;
    };
    rig.packets(vec![family_answer(300, 1), stable_list()], 3);
    rig.packets(vec![SessionEvent::EnableBarberShop], 3);
    record_into_cvar(
        &mut rig,
        "charzBarberOpen",
        &["PET_STABLE_CLOSED", "BARBER_SHOP_CLOSE"],
        "select('#', GetBarberShopStyleInfo(2))",
    );
    rig.packets(vec![SessionEvent::LoggedOut], 3);
    let order = recorded(&rig, "charzBarberOpen");
    assert!(
        order.starts_with("PET_STABLE_CLOSED@4,") && order.ends_with("BARBER_SHOP_CLOSE@0,"),
        "{order}"
    );
}

/// The world entry fires `PLAYER_ENTERING_BATTLEGROUND` (`0x528408`), then reads our health (`0x528410`) and, dead, sends the automatic release request (`0x52841f` -> `0x6d2950`): a packet the event's listener sends goes out first.
#[test]
fn a_dead_battleground_entry_sends_the_release_after_the_events_listeners() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "local f = CreateFrame('Frame') f:RegisterEvent('PLAYER_ENTERING_BATTLEGROUND') \
             f:SetScript('OnEvent', function() RequestTimePlayed() end)",
        )
    })
    .expect("a VM")
    .expect("the listener loads");
    rig.packets(
        vec![SessionEvent::Worldport {
            map_id: 489,
            position: [1000.0, 1000.0, 300.0],
            orientation: 0.0,
            needs_ack: true,
        }],
        3,
    );
    rx.try_iter().for_each(drop);
    rig.packets(
        vec![self_create(&[OBJECT_TYPE_PLAYER, (FIELD_UNIT_HEALTH, 0)])],
        4,
    );
    let sent: Vec<&str> = rx
        .try_iter()
        .filter_map(|c| match c {
            benilla_session::net::ClientCommand::PlayedTime { show: true } => Some("played"),
            benilla_session::net::ClientCommand::RepopRequest { automatic: true } => Some("repop"),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["played", "repop"]);
}

/// The world leave unregisters `SMSG_UPDATE_INSTANCE_ENCOUNTER_UNIT`'s handler (`0x5edb1e`) and only the next world entry registers it again (`0x5282b2` -> `0x5eded0`, `0x5edee5`): an engage between a port's leave and its entry is dropped, one after it lands.
#[test]
fn an_engage_between_a_ports_leave_and_its_entry_is_dropped() {
    use benilla_protocol::messages::EncounterUnitUpdate;
    const BOSS: u64 = 0xF130_0000_0400_0002;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let engage = || SessionEvent::EncounterUnit {
        update: EncounterUnitUpdate::Engage {
            guid: BOSS,
            priority: 0,
        },
    };
    let engaged = |rig: &Rig| {
        rig.app
            .world()
            .resource::<crate::windows::instance::EncounterUnits>()
            .boss(0)
    };
    rig.packets(vec![new_world()], 3);
    rig.packets(vec![engage()], 2);
    assert_eq!(engaged(&rig), 0, "the leave unregistered the handler");
    rig.packets(vec![self_create(&[OBJECT_TYPE_PLAYER])], 4);
    rig.packets(vec![engage()], 2);
    assert_eq!(engaged(&rig), BOSS, "the entry registered it again");
}

/// The corpse location update fires `CORPSE_OUT_OF_RANGE` on the range latch (`0x524a72`), then a ghost asks where its corpse is (`0x524ae1`): at a ghost's world entry (`0x528362` -> `0x524a30`) a packet the event's listener sends goes out ahead of the ask.
#[test]
fn a_ghosts_entry_asks_for_its_corpse_after_the_range_events_listeners() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "local f = CreateFrame('Frame') f:RegisterEvent('CORPSE_OUT_OF_RANGE') \
             f:SetScript('OnEvent', function() RequestTimePlayed() end)",
        )
    })
    .expect("a VM")
    .expect("the listener loads");
    rig.packets(vec![new_world()], 3);
    // Our corpse where the create lands us, in range (`0xbd0820`), so the range watcher keeps the latch.
    let mut death = rig
        .app
        .world_mut()
        .resource_mut::<crate::player::death::DeathNet>();
    death.corpse = Some(crate::player::death::CorpsePoint {
        display_map: 0,
        position: [-8949.95, -132.493, 83.5312],
        local: [-8949.95, -132.493, 83.5312],
        corpse_map: 0,
        transport: 0,
    });
    death.in_range = true;
    rx.try_iter().for_each(drop);
    rig.packets(
        vec![self_create(&[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_HEALTH, 1),
            (FIELD_PLAYER_FLAGS, GHOST),
        ])],
        4,
    );
    let sent: Vec<&str> = rx
        .try_iter()
        .filter_map(|c| match c {
            benilla_session::net::ClientCommand::PlayedTime { show: true } => Some("played"),
            benilla_session::net::ClientCommand::CorpseQuery => Some("corpse"),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["played", "corpse"]);
}

// ── A unit's death against our casts and target (`0x729220`) ─────────────────────────────────────

/// A creature that is not the dying one.
const BYSTANDER: u64 = 0xF130_0000_0300_0002;
const DYING: u64 = 0xF130_0000_0300_0001;
const FROSTBOLT: u32 = 116;
const HEROIC_STRIKE: u32 = 78;
const GROWL: u32 = 2649;

/// Select `guid` through the selection setter's tail.
fn select_held(rig: &mut Rig, guid: u64) {
    let world = rig.app.world_mut();
    let entity = world.resource::<benilla_session::net::GuidIndex>().0[&guid];
    let mut selection = world.resource_mut::<crate::target::Selection>();
    (selection.target, selection.guid) = (Some(entity), Some(guid));
    crate::windows::unit::target_set_tail(world);
    crate::ui_host::script::live::fire_handler_events(world);
}

/// Our cast of `spell_id` at `target` on the pending list.
fn file_cast(rig: &mut Rig, spell_id: u32, count: u8, target: u64) {
    rig.app
        .world_mut()
        .resource_mut::<crate::spell::PendingCast>()
        .file(crate::spell::PendingRecord {
            target,
            ..crate::spell::PendingRecord::player(spell_id, count, ME)
        });
}

/// The pending records' `(spell, count)`.
fn pending_casts(rig: &Rig) -> Vec<(u32, u8)> {
    rig.app
        .world()
        .resource::<crate::spell::PendingCast>()
        .records()
        .iter()
        .map(|r| (r.spell_id, r.count))
        .collect()
}

fn selected_guid(rig: &Rig) -> Option<u64> {
    rig.app.world().resource::<crate::target::Selection>().guid
}

/// An auto-attack and an auto-repeat running.
fn attacking_with_auto_repeat(rig: &mut Rig) {
    let world = rig.app.world_mut();
    let me = world.resource::<benilla_session::net::GuidIndex>().0[&ME];
    world
        .entity_mut(me)
        .insert(crate::units::creature_anim::Engaged(0));
    world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(75);
}

/// The wire's cast, attack and selection commands.
fn death_wire(
    rx: &crossbeam_channel::Receiver<benilla_session::net::ClientCommand>,
) -> Vec<String> {
    use benilla_session::net::ClientCommand as C;
    rx.try_iter()
        .filter_map(|c| match c {
            C::CancelCast { spell_id, count } => Some(format!("cancel {spell_id} {count}")),
            C::AttackStop => Some("stop".into()),
            C::CancelAutoRepeat => Some("norepeat".into()),
            C::SetSelection { guid } => Some(format!("select {guid:#x}")),
            _ => None,
        })
        .collect()
}

/// Our casts' ends, the target's and the auto-repeat's signals and the focus's `UNIT_HEALTH`, each
/// with whether we still have a target.
const DEATH_WATCH: &str = "local f = CreateFrame('Frame') \
    for _, e in ipairs({'UNIT_SPELLCAST_FAILED', 'UNIT_SPELLCAST_STOP', 'PLAYER_TARGET_CHANGED', \
    'STOP_AUTOREPEAT_SPELL', 'UNIT_HEALTH'}) do f:RegisterEvent(e) end \
    f:SetScript('OnEvent', function(_, e, unit, _, _, count) \
    if e == 'UNIT_HEALTH' and unit ~= 'focus' then return end \
    if e:find('SPELLCAST') then if unit ~= 'player' then return end e = e .. ' ' .. tostring(count) end \
    STABLE_LOG = STABLE_LOG or {} \
    STABLE_LOG[#STABLE_LOG + 1] = e .. ' target=' .. tostring(UnitExists('target')) end)";

/// A death (`0x729220`) cancels each of our casts at the unit with reason `0x6d` (`0x7292e7` ->
/// `0x8063e0` -> `0x806420`), ends our attack and repeat and clears the target (`0x7292f1` ->
/// `0x71ee70`), all ahead of its `UNIT_HEALTH` (`0x73f3fa`); a cast at another unit stays.
#[test]
fn a_death_cancels_our_casts_and_drops_the_target_ahead_of_unit_health() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![mob_create(DYING), mob_create(BYSTANDER)], 2);
    select_held(&mut rig, DYING);
    lua(&mut rig, "FocusUnit('target')");
    rig.packets(vec![own_start(FROSTBOLT, 4, 3000)], 2);
    attacking_with_auto_repeat(&mut rig);
    file_cast(&mut rig, FROSTBOLT, 4, DYING);
    file_cast(&mut rig, HEROIC_STRIKE, 5, DYING);
    rig.app
        .world_mut()
        .resource_mut::<crate::spell::QueuedMeleeSpell>()
        .arm(HEROIC_STRIKE, 5);
    file_cast(&mut rig, FROSTBOLT, 6, BYSTANDER);
    rig.app
        .world_mut()
        .resource_mut::<crate::spell::PendingCast>()
        .file(crate::spell::PendingRecord {
            pet: true,
            target: DYING,
            ..crate::spell::PendingRecord::player(GROWL, 7, PET)
        });
    lua(&mut rig, DEATH_WATCH);
    rx.try_iter().count();

    // The handler alone, no frame run.
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![SessionEvent::ObjectValues {
            guid: DYING,
            fields: ObjectFields::from_pairs(&[(FIELD_UNIT_HEALTH, 0)]),
        }],
    );
    assert_eq!(
        lua(&mut rig, ""),
        vec![
            "UNIT_SPELLCAST_FAILED 4 target=1",
            "UNIT_SPELLCAST_STOP 4 target=1",
            "UNIT_SPELLCAST_FAILED 5 target=1",
            "STOP_AUTOREPEAT_SPELL target=1",
            "PLAYER_TARGET_CHANGED target=nil",
            "UNIT_HEALTH target=nil",
        ]
    );
    assert_eq!(
        death_wire(&rx),
        vec![
            "cancel 116 4",
            "cancel 78 5",
            // `0x71eec4`, then the setter's teardown stops again (`0x5242b4`) ahead of its
            // selection (`0x524311`).
            "stop",
            "norepeat",
            "stop",
            "select 0x0",
        ]
    );
    assert_eq!(pending_casts(&rig), [(FROSTBOLT, 6)]);
    assert_eq!(selected_guid(&rig), None);
    assert_eq!(
        rig.app.world().resource::<crate::target::Selection>().last,
        Some(DYING),
        "the setter keeps it as the last target"
    );
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::spell::QueuedMeleeSpell>()
            .current(),
        None
    );
}

/// Another unit's death leaves our cast at the target, our attack and the target alone
/// (`0x806408`-`0x806418`, `0x71ee7e`-`0x71ee93`), and a corpse stays selectable: no pass drops it,
/// whether it was selected dead or its `UNIT_HEALTH` had already reached 0.
#[test]
fn another_units_death_leaves_our_cast_and_target_and_a_corpse_stays_selected() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![mob_create(DYING), mob_create(BYSTANDER)], 2);
    select_held(&mut rig, BYSTANDER);
    attacking_with_auto_repeat(&mut rig);
    file_cast(&mut rig, FROSTBOLT, 4, BYSTANDER);
    rx.try_iter().count();
    let dies = SessionEvent::ObjectValues {
        guid: DYING,
        fields: ObjectFields::from_pairs(&[(FIELD_UNIT_HEALTH, 0)]),
    };
    rig.packets(vec![dies], 3);
    assert_eq!(death_wire(&rx), Vec::<String>::new());
    assert_eq!(pending_casts(&rig), [(FROSTBOLT, 4)]);
    assert_eq!(selected_guid(&rig), Some(BYSTANDER));

    select_held(&mut rig, DYING);
    rx.try_iter().count();
    rig.run(3);
    assert_eq!(selected_guid(&rig), Some(DYING), "a corpse stays selected");
    assert_eq!(death_wire(&rx), Vec::<String>::new());
}

/// `UNIT_DYNFLAG_DEAD` on a group member keeps our casts and target (`0x7292a2`-`0x7292d1`,
/// `0x71eed0`-`0x71ef02`), though the attack and the repeat still stop (`0x71eeb4`-`0x71eecb`); on
/// a unit outside the group the feigned death drops both, after its `UNIT_HEALTH` (`0x7405e0`,
/// `0x740623`); a member's death by health with the flag clear spares neither.
#[test]
fn a_group_members_feigned_death_keeps_our_cast_and_target() {
    use benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS;
    const MATE: u64 = 0x42;
    const STRANGER: u64 = 0x44;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            player_create(MATE),
            name_answer(MATE, "Othar"),
            player_create(STRANGER),
            name_answer(STRANGER, "Strang"),
            group_list(0, &[("Othar", MATE)], MATE, 2),
        ],
        3,
    );
    let values = |guid, pairs: &[(u16, u32)]| SessionEvent::ObjectValues {
        guid,
        fields: ObjectFields::from_pairs(pairs),
    };

    select_held(&mut rig, MATE);
    lua(&mut rig, "FocusUnit('target')");
    attacking_with_auto_repeat(&mut rig);
    file_cast(&mut rig, FROSTBOLT, 4, MATE);
    rx.try_iter().count();
    rig.packets(vec![values(MATE, &[(FIELD_UNIT_DYNAMIC_FLAGS, 0x20)])], 2);
    assert_eq!(death_wire(&rx), ["stop", "norepeat"]);
    assert_eq!(pending_casts(&rig), [(FROSTBOLT, 4)]);
    assert_eq!(selected_guid(&rig), Some(MATE));

    rig.packets(vec![values(MATE, &[(FIELD_UNIT_HEALTH, 0)])], 2);
    assert_eq!(
        pending_casts(&rig),
        [(FROSTBOLT, 4)],
        "health reaching 0 with the flag still set is spared too"
    );
    assert_eq!(selected_guid(&rig), Some(MATE));
    rig.packets(
        vec![values(
            MATE,
            &[(FIELD_UNIT_HEALTH, 500), (FIELD_UNIT_DYNAMIC_FLAGS, 0)],
        )],
        2,
    );
    rx.try_iter().count();
    rig.packets(vec![values(MATE, &[(FIELD_UNIT_HEALTH, 0)])], 2);
    assert_eq!(pending_casts(&rig), [], "a member's death by health");
    assert_eq!(selected_guid(&rig), None, "no flag, no exception");

    select_held(&mut rig, STRANGER);
    lua(&mut rig, "FocusUnit('target')");
    file_cast(&mut rig, FROSTBOLT, 6, STRANGER);
    lua(&mut rig, DEATH_WATCH);
    rx.try_iter().count();
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![values(STRANGER, &[(FIELD_UNIT_DYNAMIC_FLAGS, 0x20)])],
    );
    assert_eq!(
        lua(&mut rig, ""),
        [
            "UNIT_HEALTH target=1",
            "UNIT_SPELLCAST_FAILED 6 target=1",
            "PLAYER_TARGET_CHANGED target=nil"
        ]
    );
    assert_eq!(pending_casts(&rig), []);
    assert_eq!(selected_guid(&rig), None);
}

/// The destroy's death byte on a unit above 0 health runs the death ahead of the destroy
/// (`0x4d7661`-`0x4d7682`); on a corpse it runs none.
#[test]
fn a_destroy_with_the_death_byte_cancels_our_casts_and_drops_the_target() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![mob_create(DYING), mob_create(BYSTANDER)], 2);
    select_held(&mut rig, DYING);
    file_cast(&mut rig, FROSTBOLT, 4, DYING);
    file_cast(&mut rig, FROSTBOLT, 5, BYSTANDER);
    lua(&mut rig, DEATH_WATCH);
    rx.try_iter().count();
    // The death byte's event alone: the destroy behind it would break the target on its own.
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![SessionEvent::DestroyedOnDeath(DYING)],
    );
    assert_eq!(
        lua(&mut rig, ""),
        [
            "UNIT_SPELLCAST_FAILED 4 target=1",
            "PLAYER_TARGET_CHANGED target=nil"
        ]
    );
    // The deselect goes out behind any `CMSG_CANCEL_CAST` of the cast (`0x8062fe`).
    assert_eq!(
        death_wire(&rx).last().map(String::as_str),
        Some("select 0x0")
    );
    assert_eq!(pending_casts(&rig), [(FROSTBOLT, 5)]);

    rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: BYSTANDER,
            fields: ObjectFields::from_pairs(&[(FIELD_UNIT_HEALTH, 0)]),
        }],
        2,
    );
    select_held(&mut rig, BYSTANDER);
    file_cast(&mut rig, FROSTBOLT, 6, BYSTANDER);
    rx.try_iter().count();
    rig.packets(vec![SessionEvent::DestroyedOnDeath(BYSTANDER)], 2);
    assert_eq!(death_wire(&rx), Vec::<String>::new());
    assert_eq!(pending_casts(&rig), [(FROSTBOLT, 6)]);
    assert_eq!(selected_guid(&rig), Some(BYSTANDER));
}

/// A values update to stand state 7, with the dynamic flags beside it.
fn stands_dead(guid: u64, dynamic_flags: u32) -> SessionEvent {
    use benilla_protocol::field::{FIELD_UNIT_BYTES_1, FIELD_UNIT_DYNAMIC_FLAGS};
    SessionEvent::ObjectValues {
        guid,
        fields: ObjectFields::from_pairs(&[
            (FIELD_UNIT_BYTES_1, 7),
            (FIELD_UNIT_DYNAMIC_FLAGS, dynamic_flags),
        ]),
    }
}

/// Our living target's change to stand state 7 ends our attack and repeat and clears it
/// (`0x73f127` -> `0x71ee70`), our cast at it kept; a write of the same state does nothing
/// (`0x73f0cb`), so the unit can be selected again.
#[test]
fn a_target_that_stands_dead_is_dropped_once_and_keeps_our_cast() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![mob_create(DYING)], 2);
    select_held(&mut rig, DYING);
    attacking_with_auto_repeat(&mut rig);
    file_cast(&mut rig, FROSTBOLT, 4, DYING);
    rx.try_iter().count();
    rig.packets(vec![stands_dead(DYING, 0)], 2);
    // `0x71eec4`, then the setter's teardown stops again (`0x5242b4`) ahead of its selection
    // (`0x524311`).
    assert_eq!(death_wire(&rx), ["stop", "norepeat", "stop", "select 0x0"]);
    assert_eq!(selected_guid(&rig), None);
    assert_eq!(pending_casts(&rig), [(FROSTBOLT, 4)]);

    select_held(&mut rig, DYING);
    rx.try_iter().count();
    // The same state, with another byte of the field moved.
    rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: DYING,
            fields: ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_BYTES_1,
                0x0002_0007,
            )]),
        }],
        2,
    );
    assert_eq!(death_wire(&rx), Vec::<String>::new());
    assert_eq!(selected_guid(&rig), Some(DYING));
}

/// Another unit's change to stand state 7 leaves our attack and target alone (`0x71ee7e`-`0x71ee93`).
#[test]
fn another_unit_that_stands_dead_leaves_our_target() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![mob_create(DYING), mob_create(BYSTANDER)], 2);
    select_held(&mut rig, BYSTANDER);
    attacking_with_auto_repeat(&mut rig);
    rx.try_iter().count();
    rig.packets(vec![stands_dead(DYING, 0)], 2);
    assert_eq!(death_wire(&rx), Vec::<String>::new());
    assert_eq!(selected_guid(&rig), Some(BYSTANDER));
}

/// A group member that stands dead under `UNIT_DYNFLAG_DEAD` stays the target, though the attack
/// and the repeat stop (`0x71eec4`-`0x71ef02`); without the flag it is cleared.
#[test]
fn a_group_member_that_stands_dead_is_kept_only_under_the_dead_flag() {
    const MATE: u64 = 0x42;
    for (flags, kept) in [(0x20, Some(MATE)), (0, None)] {
        let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
            return;
        };
        rig.packets(
            vec![
                player_create(MATE),
                name_answer(MATE, "Othar"),
                group_list(0, &[("Othar", MATE)], MATE, 2),
            ],
            3,
        );
        select_held(&mut rig, MATE);
        attacking_with_auto_repeat(&mut rig);
        rx.try_iter().count();
        rig.packets(vec![stands_dead(MATE, flags)], 2);
        assert_eq!(death_wire(&rx)[..2], ["stop", "norepeat"], "{flags:#x}");
        assert_eq!(selected_guid(&rig), kept, "{flags:#x}");
    }
}

/// Our own stand state's change to 7 from the server's packet drops us as our target (`0x73f57a` ->
/// `0x73f127`).
#[test]
fn our_own_dead_stand_state_from_the_packet_drops_us_as_our_target() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    select_held(&mut rig, ME);
    rx.try_iter().count();
    rig.packets(vec![SessionEvent::StandStateUpdate { state: 7 }], 2);
    assert_eq!(selected_guid(&rig), None);
    assert_eq!(death_wire(&rx), ["select 0x0"]);
}

/// Our own field's change to stand state 7 leaves us as our target: its handler returns on our own
/// unit (`0x73f46b`-`0x73f474`).
#[test]
fn our_own_dead_stand_state_from_the_field_keeps_our_target() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    select_held(&mut rig, ME);
    rx.try_iter().count();
    rig.packets(vec![stands_dead(ME, 0)], 2);
    assert_eq!(selected_guid(&rig), Some(ME));
    assert_eq!(death_wire(&rx), Vec::<String>::new());
}

/// The warning's two events, in `0x519df0`'s order.
const THREAT_EVENTS: [&str; 2] = benilla_ui::script::THREAT_WARNING_EVENTS;

/// The world entry signals the threat warning (`0x5283a2` -> `0x519df0`) behind `PLAYER_ENTERING_WORLD` and ahead of `PLAYER_ENTERING_BATTLEGROUND`.
#[test]
fn the_world_entry_signals_the_threat_warning_at_its_step() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let order = [
        "PLAYER_ENTERING_WORLD",
        THREAT_EVENTS[0],
        THREAT_EVENTS[1],
        "PLAYER_ENTERING_BATTLEGROUND",
    ];
    rig.packets(
        vec![SessionEvent::Worldport {
            map_id: 489,
            position: [1000.0, 1000.0, 300.0],
            orientation: 0.0,
            needs_ack: true,
        }],
        3,
    );
    let seen = rig.packets(vec![self_create(&[OBJECT_TYPE_PLAYER])], 4);
    assert_eq!(fired(&seen, &order), order);
}

/// A group list signals the threat warning ahead of `PARTY_MEMBERS_CHANGED` (`0x6d8db2`, `0x6d8dbc`), and a host-side move of the option signals it once (`0x51d990`).
#[test]
fn a_group_list_and_a_host_set_signal_the_threat_warning() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    record_into_cvar(
        &mut rig,
        "charzThreat",
        &[THREAT_EVENTS[0], THREAT_EVENTS[1], "PARTY_MEMBERS_CHANGED"],
        "IsThreatWarningEnabled()",
    );
    rig.packets(
        vec![SessionEvent::GroupList {
            group_type: 0,
            own_flags: 0,
            own_assignments: 0,
            own_roles: 0,
            members: vec![benilla_protocol::messages::GroupMemberEntry {
                name: "Aldwyn".into(),
                guid: 0x22,
                status: 1,
                flags: 0,
                roles: 0,
            }],
            leader: 0x22,
            loot: None,
            difficulties: None,
            lfg_restricted: false,
            lfg_status: 0,
            lfg_slot: 0,
            battleground: false,
            group_guid: 0,
            counter: 0,
        }],
        3,
    );
    assert_eq!(
        recorded(&rig, "charzThreat"),
        "UNIT_THREAT_SITUATION_UPDATE@1,UNIT_THREAT_LIST_UPDATE@1,PARTY_MEMBERS_CHANGED@1,"
    );

    super::live::with_live_world(rig.app.world_mut(), |s| s.run("SetCVar('charzThreat', '')"))
        .expect("a VM")
        .expect("the record clears");
    rig.app
        .world_mut()
        .resource_mut::<crate::host::cvars::Cvars>()
        .set("threatWarning", "0");
    rig.packets(Vec::new(), 3);
    assert_eq!(
        recorded(&rig, "charzThreat"),
        "UNIT_THREAT_SITUATION_UPDATE@nil,UNIT_THREAT_LIST_UPDATE@nil,"
    );
}

/// The stock player frame's aggro glow goes out as the warning is set to Never and comes back as it is turned on, with no threat change (`UnitFrame.lua`'s no-unit arm).
#[test]
fn the_player_frame_glow_follows_the_threat_warning_at_once() {
    const MOB: u64 = 0xF130_0000_0C35_0001;
    let mob = SessionEvent::ObjectCreate {
        guid: MOB,
        kind: EntityKind::Unit,
        display_id: None,
        position: [-8949.0, -132.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        fields: ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_MAXHEALTH, 100),
        ]),
    };
    let Some(mut rig) = Rig::login_around(Vec::new(), &[OBJECT_TYPE_PLAYER], vec![mob]) else {
        return;
    };
    rig.packets(
        vec![SessionEvent::ThreatUpdate(
            benilla_protocol::messages::ThreatUpdate {
                unit: MOB,
                highest: Some(ME),
                entries: vec![(ME, 100)],
            },
        )],
        3,
    );
    let glow = |rig: &mut Rig, chunk: &str| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.run(chunk).expect("the chunk runs");
            s.eval::<bool>("return PlayerFrameFlash:IsShown() ~= nil")
                .expect("the stock player frame")
        })
        .expect("a VM")
    };
    assert!(glow(&mut rig, ""), "aggro");
    assert!(!glow(&mut rig, "SetCVar('threatWarning', '0')"), "never");
    assert!(glow(&mut rig, "SetCVar('threatWarning', '3')"), "always");
}
