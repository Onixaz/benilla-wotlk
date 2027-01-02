//! The script calls whose effects touch the selection, the player's cast or the targeting cursor.
//! In the reference each such call is done when it returns: the macro runner fires every line in
//! one pass, `TargetUnit`, `TargetByName` and `ClearTarget` commit through the selection set before
//! returning, and `CastSpellByName` casts at the selection as it stands then. So a call goes
//! through [`make`], which applies it inside the Lua call through the host's applier
//! ([`set_apply`]) over the host's lent state ([`super::world_loan`]). Nothing holds a call past
//! the verb that made it: with no state lent no one takes it, and a fixture records it.

use super::{world_loan, ActionUse, SelectionRequest, UiScript};

/// The one thing a `SpellStopCasting()` stops (`0x809ea0`), in the order it is tried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopStep {
    /// The auto-ranged combat mode, its ranged bit set: the mode's teardown (`0x809ef5` -> `0x800ba0`).
    AutoRanged,
    /// The cast in flight (`0x809f19`).
    Cast,
    /// The auto-repeating spell (`0x809f42`).
    AutoRepeat,
}

/// The host's applier: one call applied with the lent state, inside the Lua call that made it;
/// `false` when the host has none of the state the call acts on.
pub type ApplyCall = fn(&mlua::Lua, ScriptCall) -> bool;

/// The host's applier, kept in the VM's app data.
struct HostApply(ApplyCall);

/// Name the host's applier of every script call `lua` makes.
pub fn set_apply(lua: &mlua::Lua, apply: ApplyCall) {
    lua.set_app_data(HostApply(apply));
}

/// Make `call`: the host applies it before this returns, over its lent state. The caller holds no
/// model borrow.
pub(crate) fn make(lua: &mlua::Lua, call: ScriptCall) {
    let apply = lua.app_data_ref::<HostApply>().map(|a| a.0);
    match apply {
        #[cfg(not(any(test, feature = "fixtures")))]
        Some(apply) if world_loan::lent() => {
            apply(lua, call);
        }
        // A fixture records a call no host took: one without the state it acts on.
        #[cfg(any(test, feature = "fixtures"))]
        Some(apply) if world_loan::lent() => {
            if !apply(lua, call.clone()) {
                unlent!(super::model_mut_of(lua), call);
            }
        }
        _ => unlent!(super::model_mut_of(lua), call),
    }
}

/// A call no host took. The client lends into every call into Lua, as 12340 runs each verb inside
/// its call on its one Lua state (loaded at `0x81acc9`), so there a call made with nothing lent is a lost
/// verb ([`lost`]). A fixture records it, so a test reads what its chunk asked of the host.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn unlent(model: &mut super::Model, call: ScriptCall) {
    if model.lost_verb.is_some() {
        if !world_loan::lent() {
            lost(model, &format!("{call:?}"));
        }
    } else {
        record_unlent(model, call);
    }
}

/// Report `what`, a verb or host step the client's VM ran with nothing lent, to the client
/// ([`super::UiScript::report_lost_verbs`]).
pub(crate) fn lost(model: &super::Model, what: &str) {
    if let (Some(report), false) = (model.lost_verb, world_loan::lent()) {
        report(what);
    }
}

/// The part of `CMSG_BUG`'s environment text (`0x6b22a0`) the UI holds, read at the call; the host
/// adds the account, the map and the position.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BugReportUi {
    /// `Realm:`, the realm the session connected to.
    pub realm: String,
    /// `Character:`'s `name (level N race sex class)`, `None` without an active
    /// player object.
    pub character: Option<String>,
    /// `Zone:` and its ` - subzone`, the `GetZoneText` and `GetSubZoneText` caches.
    pub zone: String,
    pub subzone: String,
    /// `Target:`, the target's name while its object is held.
    pub target: Option<String>,
    /// `Auras:`, each held aura's spell name, `None` off the catalog, and id.
    pub auras: Vec<(Option<String>, u32)>,
}

/// A verb's step the host decides over its lent state, inside the call that reached it.
#[derive(Clone, Debug, PartialEq)]
pub enum HostAsk {
    /// A guild bank swap: the bag-to-bank, bank-to-bank and bank-to-bag gates and their send (`0x5a50c0`, `0x5a5410`, `0x6db880`, `0x5a63f0`).
    GuildBank(super::GuildBankRequest),
    /// A swap that asks its bind question: the pending equip is filed (`0x6dface`).
    BindSwap(super::ContainerMove),
    /// `AutoEquipCursorItem`'s bind question for the item at `(bag, slot)`: the pending equip is filed (`0x6dfdc8`).
    BindAutoEquip { bag: i64, slot: u32 },
    /// The message display's chat arm: `text` through the chat add on `chat_type` (`0x521814` -> `0x509dd0`).
    ChatLine { chat_type: u8, text: String },
    /// Whether the active player's object is held (`0x4d3790` -> `0x4d4db0`): `Done` when it is, `Declined` when not.
    ActivePlayer,
    /// The input control word's autorun bit as `ToggleAutoRun` reads it (`0x5fc198`): `Done` when
    /// set, `Declined` when clear.
    Autorun,
    /// `SendChatMessage`'s body past its argument reads: the language skill, the group gates, the AFK clear and the send (`0x50d2a5`-`0x50d695`).
    ChatSend(super::ChatSend),
    /// `SendAddonMessage`'s send (`0x500560`).
    AddonSend(super::AddonSend),
    /// A channel verb's send and its record writes (`0x507a80`, `0x5096d0`, `0x50dae0`).
    Channel(super::ChannelCommand),
    /// The join's profanity test on its typed name (`0x50d9c7` -> `0x509a50`, forced on): `Declined`
    /// after `ERR_PROFANE_CHAT_NAME` shows (`0x50d9d8`), else `Done`.
    ProfaneChannelName(String),
    /// `guildRecruitmentChannel`'s change callback (`0x512750`): the mode setter on the value's
    /// integer (`0x51275f` -> `0x508260`), its cascade or leave run in the call.
    GuildRecruitmentMode(i32),
    /// The mouse walk's Minimap track update (`0x4946d5` -> `0x57c720`): the host compares the
    /// hovered set with the held one and shows, hides or keeps `GameTooltip` in the call.
    MinimapTrack(MinimapTrackAsk),
    /// The world frame lost the mouse focus (`0x4f5c10`): where it tracks an object (`0x4f5c38`)
    /// the host runs the track with nothing (`0x4f5c4d`) and clears the cell (`0x4f5c55`).
    WorldFrameExit,
    /// `InteractUnit(unitToken[, exactMatch])` (`0x527f00`): resolves `"mouseover"` (`[0xbd07a0]`)
    /// or the closest object match (`0x520190`, typemask 0x1, mode 0) and runs the world
    /// right-click (`0x5277b0`), answering `Done` on success else `Declined`.
    InteractUnit { unit: String, exact: bool },
    /// A verb's copy of a text through the profanity masker (`0x509a50`), which tests
    /// `profanityFilter` itself: `Masked`, the text as it leaves it.
    MaskProfanity(String),
}

/// Where the walk's cursor fell for the Minimap's track update.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MinimapTrackAsk {
    /// The walk passed the Minimap without stopping on it (`0x57c73f`).
    Miss,
    /// The walk stopped on the Minimap: its rect at the call (`0x57c7e9` -> `0x489230`) and the
    /// walk's cursor, both in root units, y-up.
    At {
        rect: crate::layout::Rect,
        cursor: (f32, f32),
    },
}

/// What the host answered a [`HostAsk`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostAnswer {
    GuildBank(GuildBankVerdict),
    /// The pending equip's index, the bind question's argument.
    BindIndex(u32),
    /// The step ran.
    Done,
    /// The verb returned before its work, answering nothing.
    Declined,
    /// The verb raises this Lua error (`luaL_error`).
    LuaError(&'static str),
    /// [`HostAsk::MaskProfanity`]'s text.
    Masked(String),
}

/// What a guild bank swap's gates left for the verb to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuildBankVerdict {
    /// A gate returned before anything: no banker, no item, no record.
    Nothing,
    /// The swap went out: the cursor clears and `GUILDBANKBAGSLOTS_CHANGED` fires (`0x5a53d3`, `0x5a53df`; `0x5a5688`, `0x5a5694`).
    Sent,
    /// The auto-store went out: `GUILDBANKBAGSLOTS_CHANGED` fires (`0x5a65c5`).
    Stored,
    /// A gate refused with its line, the cursor as it was.
    Refused(&'static str),
    /// An unresolved item back on its own slot: the cursor clears and nothing goes out (`0x5a55fe`).
    DropHeld,
}

/// The host's answerer of a [`HostAsk`]; `None` when it cannot answer now.
pub type AnswerHost = fn(&mlua::Lua, &HostAsk) -> Option<HostAnswer>;

/// The host's answerer, kept in the VM's app data.
struct HostAnswerer(AnswerHost);

/// Name the host's answerer of every [`HostAsk`] `lua` makes.
pub fn set_answer(lua: &mlua::Lua, answer: AnswerHost) {
    lua.set_app_data(HostAnswerer(answer));
}

/// Ask the host inside the call, where its state is lent; `None` with none lent. The caller holds no model borrow.
pub(crate) fn ask_host(lua: &mlua::Lua, ask: &HostAsk) -> Option<HostAnswer> {
    if !world_loan::lent() {
        // The client lends into every call on its one Lua state (`0x81acc9`): a step asked with nothing lent is lost.
        let lost = lua
            .app_data_ref::<super::ModelCell>()
            .and_then(|m| m.lost_verb);
        if let Some(report) = lost {
            report(&format!("{ask:?}"));
        }
        return None;
    }
    let answer = lua.app_data_ref::<HostAnswerer>().map(|a| a.0)?;
    answer(lua, ask)
}

/// `text` as the profanity masker leaves it ([`HostAsk::MaskProfanity`]); as given with no host to
/// ask. The caller holds no model borrow.
pub(crate) fn masked(lua: &mlua::Lua, text: &str) -> String {
    match ask_host(lua, &HostAsk::MaskProfanity(text.to_owned())) {
        Some(HostAnswer::Masked(masked)) => masked,
        _ => text.to_owned(),
    }
}

impl UiScript {
    /// Another handle on this VM (the same Lua state, counter and session), for a host that lends
    /// its state into a call while the VM itself stays where it lives.
    pub fn share(&self) -> UiScript {
        UiScript {
            lua: self.lua.clone(),
            instructions: self.instructions.clone(),
            session: self.session,
        }
    }

    /// The host over `lua` for an apply inside a Lua call: the same VM, sharing its counters.
    pub fn in_call(lua: &mlua::Lua) -> UiScript {
        let ids = lua
            .app_data_ref::<super::HostIds>()
            .expect("host ids app_data");
        UiScript {
            lua: lua.clone(),
            instructions: ids.instructions.clone(),
            session: ids.session,
        }
    }
}

/// One call a verb hands the host's applier, in the reference's terms.
#[derive(Clone, Debug, PartialEq)]
pub enum ScriptCall {
    /// `TargetUnit`, `AssistUnit`, `AssistByName` and `TargetLastEnemy`.
    Select(SelectionRequest),
    /// `TargetByName(name, exactMatch)`, the stock `/target`.
    TargetByName { name: String, exact: bool },
    /// `TargetNearest`, `TargetNearestEnemy`, `TargetNearestEnemyPlayer`, `TargetNearestFriend`,
    /// `TargetNearestFriendPlayer`, `TargetNearestPartyMember` and `TargetNearestRaidMember`: one
    /// TAB cycle, `(reverse, mode)`.
    TargetNearest { mode: NearestMode, reverse: bool },
    /// `TargetDirectionEnemy(facing [, cone])` (`0x525c30`) and `TargetDirectionFriend(facing [,
    /// cone])` (`0x525cd0`): directional cone search (`0x5252d0`), mode 1 (`enemy = true`) or 3.
    TargetDirection { facing: f32, cone: f32, enemy: bool },
    /// `TargetDirectionFinished()` (`0x515560`): zeroes the directional-target latch (`[0xbd07d8]`).
    TargetDirectionFinished,
    /// `TargetTotem(slot)` (`0x5262e0`): targets the 0-based totem slot's guid (`[0xbd0b00]`).
    TargetTotem(usize),
    /// `TargetLastTarget()`: re-select the last-target pair, or deselect when it is empty.
    TargetLastTarget,
    /// `ClearTarget()`, a no-op when nothing is selected by then.
    ClearTarget,
    /// `StartAttack([unit [, exact]])` (`0x523090`): `unit` names the target outright, skipping the
    /// nearest-enemy fallback; nothing at all while already attacking.
    StartAttack { unit: Option<String>, exact: bool },
    /// `StopAttack()` (`0x51d0b0`).
    StopAttack,
    /// `Dismount()` (`0x51d170`).
    Dismount,
    /// `CancelBarberShop()` (`0x52ed80`).
    CancelBarberShop,
    /// `CancelShapeshiftForm()` (`0x53de60`).
    CancelShapeshiftForm,
    /// `AttackTarget()`: the attack validator's pick from the selection as it stands then, which
    /// may move it to the nearest enemy, then the toggle.
    AttackTarget,
    /// `SpellTargetUnit(unit)`, made while the cursor was up.
    SpellTargetUnit(String),
    /// `PlaceGlyphInSocket(index)` (`0x5b75a0`) with a targeting cast: the 0-based socket and
    /// the glyph click's verdict on it.
    PlaceGlyph {
        socket: u32,
        verdict: super::GlyphPlacement,
    },
    /// `SpellStopTargeting()`, made while the cursor was up.
    SpellStopTargeting,
    /// `SpellStopCasting()`, made with something to stop: the step its answer was read from.
    SpellStopCasting(StopStep),
    /// A move verb's cast abort inside its call (`0x5faa40`): the active player steering itself
    /// ends a cast its movement interrupts. `unless_afloat`: `JumpOrAscendStart`'s, skipped while
    /// swimming or flying (`0x5fbfed`).
    CancelByMovement { unless_afloat: bool },
    /// A binding verb's mover sync inside its call, after its bit changed (`0x5fbbc0`): at
    /// `0x5fc234` after a move Start's abort, `0x5fc281` after a Stop, `0x5fbfe2` and `0x5fc122` ahead of
    /// the jump's and the descent's abort, `0x5fc1ea` after autorun's toggle.
    MoverResync,
    /// `CastSpell(index, "spell" [, onSelf])` (`0x541250`), `CastSpellByName(name [, unit])`
    /// (`0x540310`) and `CastSpellByID(id [, unit])` (`0x53e060`), aimed at `at`. `via_book`: the
    /// book's dispatcher `0x53bc40`, whose cancel forks a re-press runs into; a `!name` and
    /// `CastSpellByID` cast through `0x80da40` past them (`0x5403cc`, `0x53e177`).
    CastSpell {
        spell_id: u32,
        at: CastAt,
        via_book: bool,
    },
    /// `CastSpell(id, "pet", onSelf)`, `CastSpellByName` and the `SPELL ` command on a pet spell,
    /// aimed at `at`. `via_book`: the book's dispatcher `0x53bc40` and the pet-action send; a
    /// `!name` takes `CastSpellByName`'s own send (`0x5403bc`).
    CastPetSpell {
        spell_id: u32,
        at: CastAt,
        via_book: bool,
    },
    /// `CastShapeshiftForm(index)`, as the form's spell.
    CastShapeshiftForm(u32),
    /// `Stuck()` (`0x510410`): casts the spell book's stuck spell (`[0xbe7d8c]`) through `0x80da40`
    /// with no target guid.
    Stuck,
    /// `SummonFriend(unit)` (`0x523260`): sends selection to `guid` when `restore` is set
    /// (`0x5232cd`), casts `spell` (`[0xbe7d88]`) at `guid` through `0x80da40` (`0x5232e1`), then
    /// restores selection (`0x5232fb`).
    SummonFriend {
        guid: u64,
        spell: u32,
        restore: Option<u64>,
    },
    /// `UseAction(slot [, unit [, button]])` (`0x5ac000` → `0x5abbc0`); a macro slot runs its
    /// lines inside it.
    UseAction(ActionUse),
    /// A party or raid verb's request (`AcceptGroup`, `InviteUnit`, `SetLootMethod`, ...), sent inside its call.
    Party(super::PartyRequest),
    /// A dungeon finder verb's send (`JoinLFG`, `AcceptProposal`, `SearchLFGJoin`, ...), inside its call.
    Lfg(super::LfgRequest),
    /// A calendar verb's or packet arm's send, at its step (`0x5bbb40`, `0x5bbd60`, `0x5bc360`).
    Calendar(super::CalendarRequest),
    /// A social verb's send or app-side step (`AddFriend`, `SendWho`, `ComplainChat`, ...), inside its call.
    Social(super::SocialRequest),
    /// `FollowUnit(nameOrUnit, exactMatch)`: the follow arm inside its call (`0x5224c0`).
    Follow(super::FollowRequest),
    /// A vehicle verb's request (`VehicleExit`, `UnitSwitchToVehicleSeat`, `VehicleAimIncrement`,
    /// ...): its send, its pitch or its key, inside its call.
    Vehicle(super::VehicleRequest),
    /// A guild verb's send (`GuildRoster`, `GuildInvite`, `GuildControlSaveRank`, ...), inside its call.
    Guild(super::GuildRequest),
    /// A duel verb's send or cast inside its call (`AcceptDuel` `0x5cfdb0`, `CancelDuel` `0x5cfdc0`,
    /// `StartDuel` `0x5cf950`).
    Duel(super::DuelRequest),
    /// A battlefield verb's send or app-side step inside its call (`JoinBattlefield` `0x54d990`,
    /// `AcceptBattlefieldPort` `0x54da10`, `LeaveBattlefield` `0x54c250`, ...).
    Battlefield(super::BattlefieldRequest),
    /// An arena team verb's send inside its call (`ArenaTeamRoster` `0x5a3cf0`,
    /// `ArenaTeamInviteByName` `0x515cc0`, `AcceptArenaTeam` `0x51ac30`, ...).
    ArenaTeam(super::ArenaTeamRequest),
    /// A quest verb's send inside its call (`AbandonQuest` `0x5e4060`, `QuestLogPushQuest`
    /// `0x5e4ed0`, `ConfirmAcceptQuest` `0x58c910`, `QueryQuestsCompleted` `0x5b1bb0`), or the
    /// tracking load's marker refresh (`0x57e070`).
    Quest(super::QuestRequest),
    /// `UseContainerItem(bag, slot)` outside repair mode.
    UseContainerItem { bag: i64, slot: u32 },
    /// A questgiver GameObject's use from `DeclineQuest`, its right-click (`0x58ceb2` -> `0x711140`).
    InteractObject(u64),
    /// `UseQuestLogSpecialItem(index)`: the bag item's own use (`0x708c20`), past the right-click's
    /// merchant, bank and equip arms.
    UseItem { bag: i64, slot: u32 },
    /// `UseItemByName(item [, unit])` (`0x51cd00`): the found item's own use, at `at`; `bag` is
    /// [`super::cursor::EQUIPMENT_BAG`] for a worn item.
    UseItemAt { bag: i64, slot: u32, at: CastAt },
    /// `EquipItemByName(item [, slot])` (`0x51cdb0`): to wire slot `dst`, else where it fits.
    EquipItem {
        bag: i64,
        slot: u32,
        dst: Option<u8>,
    },
    /// `UseInventoryItem(id)` outside repair mode.
    UseInventoryItem(u32),
    /// `CastPetAction(slot [, unit])`, a 1-based pet bar slot and a unit token or a group member's name (`0x5d68c1`).
    PetAction { slot: u32, unit: Option<String> },
    /// `PetAttack` and the other one-shot orders, as their bar slot's packed word.
    PetOrder(u32),
    /// `PetAttack(unit [, exact])` with a unit or a name (`0x5d55b0`).
    PetAttack { unit: String, exact: bool },
    /// A verb whose press the host runs inside the call, off the intents it queued.
    Press(VerbPress),
    /// `RepopMe`, `RetrieveCorpse`, `AcceptResurrect`, `DeclineResurrect`, `AcceptXPLoss` and `UseSoulstone`, each sending or using its item inside the call (`0x51aab3`, `0x51b873`, `0x6d1d30`, `0x51ae6d`).
    Death(super::DeathAction),
    /// `DropItemOnUnit(unit)` (`0x51bdd0`) with its unit token: player trade/equip and pet feed inside the call (`0x51be9f`, `0x51beed`, `0x51beff`, `0x51bf26`).
    DropItemOnUnit(String),
    /// `SetHyperlink` on a `trade:` link (`0x62ddf3` -> `0x5de300`): the payload after `"trade:"` opens the linked tradeskill book inside the call.
    SetTradeSkillLink(String),
    /// A fixture's record of a cursor verb's write of the mode cell made where no view was lent (`0x616800`, `0x616920`).
    #[cfg(any(test, feature = "fixtures"))]
    Cursor(super::CursorWrite),
    /// A fixture's record of a model file a pane named where no view was lent (`0x95f9c2` -> `0x81f8f0`).
    #[cfg(any(test, feature = "fixtures"))]
    ModelFile(String),
    /// A step of the item seam, its pick or a confirm's answer, run by the host inside the call.
    ItemPick(ItemPick),
    /// A binding function's input, into the binding state by the host inside the call.
    Binding(super::BindingInput),
    /// `MouselookStart` (`true`) or `MouselookStop`: the host's look session and click disarm, inside the call.
    Mouselook(bool),
    /// A loot verb, run by the host inside the call.
    Loot(LootVerb),
    /// A bag verb's send, run by the host inside the call at the verb's step.
    Bag(BagRequest),
    /// A session verb (`Logout`, `Quit`, `CancelLogout`, `ForceLogout`, `ForceQuit`, `ReloadUI`, `StopCinematic`), run by the host inside the call.
    Session(super::SessionRequest),
    /// `GameMovieFinished()`: the movie's stop inside the call (`0x51d590` -> `0x518870`).
    GameMovieFinished,
    /// `Screenshot()`: the capture's request stored inside the call (`0x5150e0` -> `0x4a8550`).
    Screenshot,
    /// A UI sound played 2D inside the call: `PlaySound` (`0x9858da`), `PlaySoundFile`
    /// (`0x9859ef`) and the engine's own plays at their step (the cursor's, `0x520861`, `0x5192f9`).
    Sound(super::SoundRequest),
    /// `PlayMusic` (`0x98598f`) or `StopMusic` (`0x985a10`) on the Lua music slot, inside the call.
    Music(super::MusicRequest),
    /// `Sound_GameSystem_RestartSoundSystem`: the sound system's shutdown and init inside the call
    /// (`0x985d32`, `0x985d43`).
    RestartSound,
    /// A camera-view verb on the active camera inside the call (`SetView` `0x603a05` ->
    /// `0x603330`, `SaveView` `0x5ff260`, `ResetView` `0x604c80`, `FlipCameraYaw` `0x5ff2c0`).
    CameraView(super::CameraViewRequest),
    /// A CVar write the VM's row took (`SetCVar`, `ConsoleExec`, a verb over its CVar): the engine
    /// table's set and its callbacks inside the call (`0x514cd2` -> `0x7668c0`), under the
    /// registered spelling.
    CvarSet { name: String, value: String },
    /// `RegisterCVar`'s new row in the engine table, inside the call (`0x50ff39` -> `0x50fea0`).
    CvarRegister { name: String, default: String },
    /// `RestartGx()`: the `gxRestart` console command run inside the call (`0x4dd407` ->
    /// `0x7658a0`), which commits the latched `gx*` rows.
    RestartGx,
    /// `SendChatMessage`'s body past its argument reads, made where no host was lent (`0x50d2a5`-`0x50d695`).
    ChatSend(super::ChatSend),
    /// `SendAddonMessage`'s send, made where no host was lent (`0x500560`).
    AddonSend(super::AddonSend),
    /// A fixture's record of a player verb's packet no view sent in its call (`TogglePVP` sends at `0x516877`).
    #[cfg(any(test, feature = "fixtures"))]
    Send(super::VerbSend),
    /// A fixture's record of a merchant verb's act no view ran in its call (`BuyMerchantItem` `0x5854c0`).
    #[cfg(any(test, feature = "fixtures"))]
    Merchant(super::MerchantAct),
    /// A fixture's record of a mail verb's packet no mailbox sent in its call (`SendMail` sends at `0x570b85`).
    #[cfg(any(test, feature = "fixtures"))]
    Mail(super::MailPacket),
    /// A fixture's record of an auction verb's packet no house sent in its call (`StartAuction` sends at `0x59fc66`).
    #[cfg(any(test, feature = "fixtures"))]
    Auction(super::AuctionPacket),
    /// A fixture's record of a bar verb's slot write no bar stored in its call (`0x5aae80`): the
    /// 0-based slot and its packed word, 0 a clear.
    #[cfg(any(test, feature = "fixtures"))]
    ActionWord { slot: u32, word: u32 },
    /// Our own aura's cancel by spell, inside the call (`0x802f80`): `CancelUnitBuff`'s (`0x804306`), `SetTracking`'s (`0x57f444`, `0x57f4b8`) and `DismissCompanion`'s (`0x53e7a9`).
    CancelAura(u32),
    /// `CancelItemTempEnchantment`'s `CMSG_CANCEL_TEMP_ENCHANTMENT` for an inventory slot, inside the call (`0x80224a` -> `0x6d7120`).
    CancelTempEnchant(u32),
    /// An equipment manager send inside the call: the save's (`0x5adfe1`), the delete's (`0x5ae31e`) or the swap's (`0x5addd0`).
    EquipmentSet(super::EquipmentSetRequest),
    /// A pet menu verb, run by the host inside the call: `PetAbandon` (`0x5d4900`), `PetDismiss` (`0x5d46f0`) or `PetRename` (`0x5d5670`).
    PetMenu(super::PetMenuCall),
    /// `DoEmote`: the token's emote, its gates and `CMSG_TEXT_EMOTE` (`0x500980` -> `0x6dd9e0`).
    Emote(super::EmoteRequest),
    /// `ConsoleExec` on a line that writes no CVar: the console's command run (`0x6082a9`).
    Console(String),
    /// A submitted chat line a host command or a probe makes: parsed and run as the edit box's.
    ChatLine(String),
    /// A channel verb made where no host was lent (`0x507a80`, `0x5096d0`, `0x50dae0`).
    Channel(super::ChannelCommand),
    /// A glue verb's act on the glue manager, inside the call: the login (`0x4dc260` -> `0x4d8a30`), the status dialog's button (`0x4d98d0`), the world entry (`0x4d9bd0`) and their siblings.
    Glue(super::GlueRequest),
    /// A trade verb's send inside its call (`InitiateTrade` `0x522600`, `AcceptTrade` `0x5866e0`, `SetTradeMoney` `0x586870`, `ClickTradeButton` `0x5879d0`, `CloseTrade` `0x587940`, `BeginTrade` `0x5109d0`, `CancelTrade` `0x5109e0`).
    Trade(super::TradeRequest),
    /// A guild bank verb's send inside its call (`0x5a5886`, `0x5a5910`, `0x5a5082`, `0x5a5ac6`, `0x5a5b66`, `0x5a5c06`, `0x5a5ca5`), or a swap no host answered in its call (`0x5a53ca`, `0x5a567f`, `0x5a65b9`).
    GuildBank(super::GuildBankRequest),
    /// `AcceptSockets`' `CMSG_SOCKET_GEMS` inside the call (`0x5c50ab`): the item and a gem guid per socket.
    SocketGems { item: u64, gems: [u64; 3] },
    /// `ContainerRefundItemPurchase`'s `CMSG_ITEM_REFUND` inside the call (`0x5d92b3`), the item's guid.
    ItemRefund(u64),
    /// `ConfirmSummon` (`true`, `0x51b0f1`) or `CancelSummon` (`0x51b17a`): `CMSG_SUMMON_RESPONSE` inside the call.
    SummonAnswer(bool),
    /// `UploadSettings()` (`0x511f90` -> `0x6b9c60`): flush and upload changed/mismatched slots.
    UploadSettings,
    /// `DownloadSettings()` (`0x511fa0` -> `0x6b9ca0`): flush and download changed/mismatched slots.
    DownloadSettings,
    /// `ReportBug(desc)` (`0x510930`, `suggestion = 0`) and `ReportSuggestion(desc)` (`0x510980`,
    /// `suggestion = 1`): `CMSG_BUG` (`0x6b22a0`), its environment text's UI part read at the call.
    ReportBug {
        suggestion: u32,
        description: String,
        report: BugReportUi,
    },
    /// `ChangePlayerDifficulty(difficulty)` (`0x52e420` -> `0x52d8d0`): dynamic raid difficulty
    /// (`0` or `1`), checked against cooldown before sending `CMSG_CHANGEPLAYER_DIFFICULTY`.
    ChangePlayerDifficulty(u32),
}

/// A bag verb's step the host runs inside its call: each builds and sends its packet there, so the
/// line after the call, and every listener the call raises, sees it sent and the item locked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BagRequest {
    /// The item swap's send (`0x6df890`: `CMSG_SWAP_INV_ITEM` at `0x6dfb74`, `CMSG_SWAP_ITEM` at
    /// `0x6dfbbc`), or with a count the split's (`0x6db9d0`: `CMSG_SPLIT_ITEM` at `0x6dba3b`).
    Move(super::ContainerMove),
    /// A swap's bind question no host answered in its call: filed and signalled (`0x6dface`, `0x6dfb3d`).
    BindAsk(super::ContainerMove),
    /// `DeleteCursorItem`'s `CMSG_DESTROYITEM` (`0x5223cb`), a 0 count the whole stack.
    Destroy { bag: i64, slot: u32, count: u32 },
    /// The held item's auto-equip (`0x6dfc40`): the lock (`0x6dfe81`), then `CMSG_AUTOEQUIP_ITEM`
    /// (`0x6dfe89`); `ask` false for `EquipCursorItem`'s, which skips the bind question (`0x51a51a`).
    AutoEquip { bag: i64, slot: u32, ask: bool },
    /// The cursor verbs' `CMSG_SET_AMMO` (`0x268`), `entry` 0 to empty the slot (`0x5e87be`).
    SetAmmo { entry: u32 },
    /// `PutItemInBag`'s and `PutItemInBackpack`'s store (`0x5e8d30`): `CMSG_AUTOSTORE_BAG_ITEM`
    /// (`0x6dbae0`, at `0x6dbb59`), or a split's `CMSG_SPLIT_ITEM`.
    AutoStore(super::BagAutoStore),
    /// A repair-mode click on a bag slot: `ITEM_REPAIR`, then `CMSG_REPAIR_ITEM` (`0x5d8184`, `0x5d87c0`).
    Repair { bag: i64, slot: u32 },
    /// A repair-mode click on a worn item's 1-based slot (`0x5e85d0`, `0x5e8a60`: `0x5e88cc`, `0x5e8b4a`).
    RepairWorn(u32),
    /// The gift wrap's second click: `CMSG_WRAP_ITEM` (`0x6dcf20`, at `0x6dcfc7`), paper first.
    Wrap { gift: (i64, u32), item: (i64, u32) },
    /// `EquipPendingItem` (`0x51a530`) or `CancelPendingEquip` (`0x51a5c0`): the record's answer (`0x6e01a0`).
    EquipAnswer(super::PendingEquipAnswer),
    /// `ConfirmBindOnUse()` (`0x510db0`): the pending use re-issued with the question off (`0x7093f0` -> `0x708c20`).
    ConfirmBindOnUse,
}

/// A loot verb the host runs inside its call, its slots 1-based display rows as Lua passes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LootVerb {
    /// `LootSlot(slot)`: the take dispatcher (`0x589520` -> `0x589140`).
    Slot(u32),
    /// `ConfirmLootSlot(slot)`: the pending bind confirm's take (`0x589590` -> `0x589300`).
    Confirm(u32),
    /// `GiveMasterLoot(slot, index)`: `index` the 1-based candidate the binding resolves (`0x589676`), then the send (`0x5893a0`).
    MasterGive { slot: u32, candidate: u32 },
    /// `CloseLoot([noUI])`: the close chain with `(1, 0, noUI)` (`0x5888b0` -> `0x523640`).
    Close { no_ui: bool },
    /// A `RollOnLoot` or `ConfirmLootRoll` vote past its confirm and its vote mask: the send, then
    /// the frame's close and the roll's finish (`0x6fbd43`-`0x6fbdd5`); `roll_type` the byte sent.
    Roll { roll_id: u32, roll_type: u8 },
}

/// The verbs that press inside their call off a queued intent: each casts or sends before it returns, so the caller's next line reads what the press armed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerbPress {
    /// `DoTradeSkill(index [, repeat])` (`0x5dac00`): the cast (`0x5dacb1` -> `0x80da40`), then the repeat set on success alone (`0x5dacbb`, `0x5dacc1` -> `0x5d9fa0`).
    TradeSkill,
}

/// A step of the item seam the host runs inside the verb's call, each its own press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemPick {
    /// The targeting cursor's pick of the item at `(bag, slot)` (`SpellTargetItem` `0x8008a5` ->
    /// `0x5210d0`, the doll's click): a paper-doll pick is [`super::cursor::EQUIPMENT_BAG`] and
    /// its 1-based inventory slot.
    Slot { bag: i64, slot: u32 },
    /// A confirm popup's Yes on the parked item (`0x522f7f`, `0x5167c8`, `0x52345b`).
    Confirm(super::EnchantConfirm),
    /// The trade window's not-traded slot (`0x80c5f0`): its click, or the replace popup's Accept.
    TradeSlot { accepted: bool },
}

/// Press `verb` inside this call, over the host's lent state. The caller holds no model borrow.
pub(crate) fn press(lua: &mlua::Lua, verb: VerbPress) {
    make(lua, ScriptCall::Press(verb));
}

/// The unit a cast verb aims at, the guid its target argument leaves for the cast
/// (`0x80da40`'s guid pair).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CastAt {
    /// No target: the selection (`[0xbd07b0]`), what an absent or empty unit argument reads
    /// (`0x60b029`) and what `CastSpell` passes without `onSelf` (`0x541279`).
    #[default]
    Selection,
    /// The active player: `CastSpell`'s `onSelf` (`0x541296`).
    Player,
    /// A token the resolver answers, resolved where the call takes effect, after the calls before
    /// it: `/target Bob` then `/cast [target=target] Heal` heals Bob. One naming nobody leaves
    /// guid `0xffffffff_fffffffe` (`0x60b00c`), which no object answers, so the cast binds no unit.
    Unit(String),
    /// An object the verb found itself before its cast: `StartDuel`'s closest-object match, cast
    /// at through `0x80da40` (`0x5cf984`, `0x5cf9a1`).
    Guid(u64),
}

/// A cast verb's unit argument as `0x60abf0` reads it, `lua_tolstring` first (`0x84e0e0`): a
/// value with no string form, an absent one or `""` is the selection (`0x60b029`). `None` is a
/// token no base reads and no name lookup finds, where the verb casts nothing (`0x54037b`, `0x5ac043`,
/// `0x53e0cb`).
pub(crate) fn cast_at_arg(lua: &mlua::Lua, v: Option<&mlua::Value>) -> Option<CastAt> {
    let token = match v {
        Some(v @ (mlua::Value::String(_) | mlua::Value::Integer(_) | mlua::Value::Number(_))) => {
            lua.coerce_string(v.clone())
                .ok()
                .flatten()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default()
        }
        _ => String::new(),
    };
    if token.is_empty() {
        return Some(CastAt::Selection);
    }
    let unknown = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data")
        .token_unknown(&token);
    (!unknown).then_some(CastAt::Unit(token))
}

/// The mode the `TargetNearest*` shims hand the TAB cycler, the only byte that differs between
/// them; it reaches only the per-candidate filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NearestMode {
    /// Mode 0, `TargetNearest`: any unit (`0x525a90`).
    Any,
    /// Mode 1, `TargetNearestEnemy` (`0x525ae8`).
    Enemy,
    /// Mode 3, `TargetNearestFriend` (`0x525b68`).
    Friend,
    /// Mode 2, `TargetNearestEnemyPlayer` (`0x525b28`): [`Self::Enemy`] for players alone.
    EnemyPlayer,
    /// Mode 4, `TargetNearestFriendPlayer` (`0x525ba8`): [`Self::Friend`] for players alone.
    FriendPlayer,
    /// Mode 5, `TargetNearestPartyMember`: a party member other than us.
    PartyMember,
    /// Mode 6, `TargetNearestRaidMember`: a party or raid member other than us.
    RaidMember,
}

impl UiScript {
    /// Take the fixture's record: every call made where no host took it, in call order.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_script_calls(&mut self) -> Vec<ScriptCall> {
        drain_field!(self, unlent_calls)
    }

    /// Put calls back at the front of the fixture's record, ahead of any made since.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn requeue_script_calls(&mut self, calls: Vec<ScriptCall>) {
        let mut model = self.model_mut();
        let later = std::mem::replace(&mut model.unlent_calls, calls);
        model.unlent_calls.extend(later);
    }

    /// Take the loot verbs the fixture recorded where no host state was lent, in call order,
    /// leaving the rest.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_loot_verbs(&mut self) -> Vec<LootVerb> {
        self.take_calls_where(|c| match c {
            ScriptCall::Loot(verb) => Some(*verb),
            _ => None,
        })
    }

    /// Take the bag requests the fixture recorded where no host state was lent, in call order,
    /// leaving the rest.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_bag_requests(&mut self) -> Vec<BagRequest> {
        self.take_calls_where(|c| match c {
            ScriptCall::Bag(request) => Some(*request),
            _ => None,
        })
    }

    /// Take the recorded calls `pick` answers for, in call order, leaving the rest.
    #[cfg(any(test, feature = "fixtures"))]
    pub(crate) fn take_calls_where<T>(
        &mut self,
        mut pick: impl FnMut(&ScriptCall) -> Option<T>,
    ) -> Vec<T> {
        let mut model = self.model_mut();
        let mut taken = Vec::new();
        model.unlent_calls.retain(|call| match pick(call) {
            Some(t) => {
                taken.push(t);
                false
            }
            None => true,
        });
        taken
    }
}

/// A fixture's host for a VM outside the app: lent around a Lua call, it takes each script call
/// inside the call that made it, as the app's applier does, and keeps it in call order.
#[cfg(any(test, feature = "fixtures"))]
#[derive(Default)]
struct CallRecorder(Vec<ScriptCall>);

#[cfg(any(test, feature = "fixtures"))]
fn record(_lua: &mlua::Lua, call: ScriptCall) -> bool {
    world_loan::with_lent::<CallRecorder, _>(|r| r.0.push(call)).is_some()
}

/// A fixture's record of a call no host took: a lent [`CallRecorder`]'s, else the model's.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn record_unlent(model: &mut super::Model, call: ScriptCall) {
    let mut call = Some(call);
    world_loan::with_lent::<CallRecorder, _>(|r| r.0.extend(call.take()));
    model.unlent_calls.extend(call);
}

#[cfg(any(test, feature = "fixtures"))]
impl UiScript {
    /// Run `f` with a [`CallRecorder`] lent as the host: `f`'s result and the script calls its Lua
    /// made, each taken inside its call.
    pub fn record_calls<R>(&mut self, f: impl FnOnce(&mut UiScript) -> R) -> (R, Vec<ScriptCall>) {
        let lua = self.lua().clone();
        let host = lua.app_data_ref::<HostApply>().map(|a| a.0);
        set_apply(&lua, record);
        let mut recorder = CallRecorder::default();
        let out = world_loan::lend(&lua, &mut recorder, || f(self));
        match host {
            Some(apply) => set_apply(&lua, apply),
            None => {
                lua.remove_app_data::<HostApply>();
            }
        }
        (out, recorder.0)
    }

    /// [`Self::record_calls`] over `src`, run as a chunk.
    pub fn run_recording(&mut self, src: &str) -> Vec<ScriptCall> {
        self.record_calls(|s| s.run(src).expect("the chunk runs")).1
    }
}

/// A fixture's reads of the bag requests it recorded where no host is lent, one kind at a time, in
/// call order, leaving the rest.
#[cfg(any(test, feature = "fixtures"))]
impl UiScript {
    fn waiting_bag<T>(&mut self, mut pick: impl FnMut(&BagRequest) -> Option<T>) -> Vec<T> {
        self.take_calls_where(|c| match c {
            ScriptCall::Bag(request) => pick(request),
            _ => None,
        })
    }

    /// The swaps and splits recorded.
    pub fn waiting_moves(&mut self) -> Vec<super::ContainerMove> {
        self.waiting_bag(|r| match r {
            BagRequest::Move(mv) => Some(*mv),
            _ => None,
        })
    }

    /// The swaps whose bind question waits to be filed.
    pub fn waiting_bind_asks(&mut self) -> Vec<super::ContainerMove> {
        self.waiting_bag(|r| match r {
            BagRequest::BindAsk(mv) => Some(*mv),
            _ => None,
        })
    }

    /// The destroys recorded, as `(bag, slot, count)`.
    pub fn waiting_destroys(&mut self) -> Vec<(i64, u32, u32)> {
        self.waiting_bag(|r| match *r {
            BagRequest::Destroy { bag, slot, count } => Some((bag, slot, count)),
            _ => None,
        })
    }

    /// The auto-equips recorded that ask the bind question, as `(bag, slot)`.
    pub fn waiting_autoequips(&mut self) -> Vec<(i64, u32)> {
        self.waiting_bag(|r| match *r {
            BagRequest::AutoEquip {
                bag,
                slot,
                ask: true,
            } => Some((bag, slot)),
            _ => None,
        })
    }

    /// The auto-equips recorded with the bind question off, as `(bag, slot)`.
    pub fn waiting_autoequips_unasked(&mut self) -> Vec<(i64, u32)> {
        self.waiting_bag(|r| match *r {
            BagRequest::AutoEquip {
                bag,
                slot,
                ask: false,
            } => Some((bag, slot)),
            _ => None,
        })
    }

    /// The stores recorded.
    pub fn waiting_autostores(&mut self) -> Vec<super::BagAutoStore> {
        self.waiting_bag(|r| match r {
            BagRequest::AutoStore(store) => Some(*store),
            _ => None,
        })
    }

    /// The bag-slot repairs recorded, as `(bag, slot)`.
    pub fn waiting_repairs(&mut self) -> Vec<(i64, u32)> {
        self.waiting_bag(|r| match *r {
            BagRequest::Repair { bag, slot } => Some((bag, slot)),
            _ => None,
        })
    }

    /// The worn-item repairs recorded, as 1-based slot ids.
    pub fn waiting_worn_repairs(&mut self) -> Vec<u32> {
        self.waiting_bag(|r| match *r {
            BagRequest::RepairWorn(id) => Some(id),
            _ => None,
        })
    }

    /// The pending-equip answers recorded.
    pub fn waiting_equip_answers(&mut self) -> Vec<super::PendingEquipAnswer> {
        self.waiting_bag(|r| match r {
            BagRequest::EquipAnswer(answer) => Some(*answer),
            _ => None,
        })
    }

    /// The wraps recorded, as `(giftBag, giftSlot, itemBag, itemSlot)`.
    pub fn waiting_wraps(&mut self) -> Vec<(i64, u32, i64, u32)> {
        self.waiting_bag(|r| match *r {
            BagRequest::Wrap { gift, item } => Some((gift.0, gift.1, item.0, item.1)),
            _ => None,
        })
    }
}

/// A host standing in for the app in this crate's tests: its state lent, its applier and answerer named.
#[cfg(test)]
pub(crate) mod in_call {
    use std::cell::RefCell;

    use super::{set_answer, set_apply, HostAnswer, HostAsk, ScriptCall};
    use crate::script::UiScript;

    thread_local! {
        static ANSWER: RefCell<Option<HostAnswer>> = const { RefCell::new(None) };
        static ASKED: RefCell<Vec<HostAsk>> = const { RefCell::new(Vec::new()) };
    }

    /// Applies every call at once, leaving `APPLIED <call>` in the fired log at its step.
    fn apply(lua: &mlua::Lua, call: ScriptCall) -> bool {
        crate::script::tick::fire_event_into(lua, &format!("APPLIED {call:?}"), Vec::new());
        true
    }

    fn answer(_lua: &mlua::Lua, ask: &HostAsk) -> Option<HostAnswer> {
        ASKED.with_borrow_mut(|a| a.push(ask.clone()));
        ANSWER.with_borrow(Clone::clone)
    }

    /// A host whose masker lists the one made-up word `zork`, while its `profanityFilter` is on.
    pub(crate) fn run_masking(s: &mut UiScript, on: bool, src: &str) {
        fn on_answer(_: &mlua::Lua, ask: &HostAsk) -> Option<HostAnswer> {
            match ask {
                HostAsk::MaskProfanity(text) => {
                    Some(HostAnswer::Masked(text.replace("zork", "!@#$")))
                }
                _ => None,
            }
        }
        fn off_answer(_: &mlua::Lua, ask: &HostAsk) -> Option<HostAnswer> {
            match ask {
                HostAsk::MaskProfanity(text) => Some(HostAnswer::Masked(text.clone())),
                _ => None,
            }
        }
        let lua = s.lua().clone();
        set_answer(&lua, if on { on_answer } else { off_answer });
        let mut view = crate::script::live::TestView::default();
        crate::script::world_loan::lend_live(&lua, &mut view, || s.run(src).unwrap());
    }

    /// Run `src` with a host lent that answers every ask with `with`, inside the caller's loan or a bare view's; what the verbs asked, in order.
    pub(crate) fn run(s: &mut UiScript, with: Option<HostAnswer>, src: &str) -> Vec<HostAsk> {
        let lua = s.lua().clone();
        set_apply(&lua, apply);
        set_answer(&lua, answer);
        ANSWER.with_borrow_mut(|a| *a = with);
        // Inside a test's own loan its view stays the one read; else a bare view is lent.
        if crate::script::world_loan::lent() {
            s.run(src).unwrap();
        } else {
            let mut view = crate::script::live::TestView::default();
            crate::script::world_loan::lend_live(&lua, &mut view, || s.run(src).unwrap());
        }
        ASKED.with_borrow_mut(std::mem::take)
    }
}

#[cfg(test)]
mod lost_tests {
    use std::cell::RefCell;

    use crate::script::UiScript;

    thread_local! {
        static LOST: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    fn report(what: &str) {
        LOST.with_borrow_mut(|l| l.push(what.to_owned()));
    }

    /// The client's VM lends into every call on its one Lua state (`0x81acc9`): a verb run with nothing lent is reported
    /// as lost and kept in no record; run with its host lent it applies and reports nothing.
    #[test]
    fn a_clients_verb_run_with_nothing_lent_is_reported_and_not_recorded() {
        let mut s = UiScript::new().unwrap();
        s.report_lost_verbs(report);
        s.run("TargetUnit('player')").unwrap();
        let lost = LOST.with_borrow_mut(std::mem::take);
        assert_eq!(lost.len(), 1, "{lost:?}");
        assert!(lost[0].starts_with("Select("), "{lost:?}");
        assert!(s.model_ref().unlent_calls.is_empty());

        super::in_call::run(&mut s, None, "TargetUnit('player')");
        assert!(LOST.with_borrow(Vec::is_empty));
    }

    /// A fixture's VM keeps the record a test reads, and reports nothing.
    #[test]
    fn a_fixtures_verb_run_with_nothing_lent_is_recorded() {
        let s = UiScript::new().unwrap();
        s.run("TargetUnit('player')").unwrap();
        assert_eq!(s.model_ref().unlent_calls.len(), 1);
        assert!(LOST.with_borrow(Vec::is_empty));
    }
}
