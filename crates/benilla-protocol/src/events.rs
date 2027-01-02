//! Decoded session events; coordinates stay raw WoW, which the app maps to `bevy = (-y, z, -x)`.

use crate::messages::{
    ActionButton, AttackSwingError, AttackerState, AuctionBidderNotification, AuctionCommandTail,
    AuctionListPage, AuctionOwnerNotification, AuctionPendingSale, ChannelNoticeTail, Character,
    ContactList, CreateSpline, DamageShield, DifficultySet, DispelFailed, EnchantmentLog,
    EnvironmentalDamageLog, ExplorationXp, FriendStatusUpdate, GameClock, GmResponse, GmTicket,
    GossipMenu, GroupDifficulties, GroupLootInfo, GroupMemberEntry, GuildCommandResult,
    GuildEventNotice, GuildInfo, GuildQueryResponse, GuildRoster, InspectHonorStats, ItemInfo,
    ItemPushResult, JumpInfo, LevelUpInfo, LootAllPassed, LootItem, LootList, LootRoll,
    LootRollWon, LootSlotChanged, LootStartRoll, MailList, MailResult, MailSender,
    MirrorTimerStart, MonsterMoveFacing, MoverState, ObjectFields, PartyKillLog,
    PartyMemberStatsInfo, PeriodicAuraLog, PetMode, PetSpells, PetitionQueryResponse,
    PetitionRename, PetitionShowList, PetitionShowSignatures, PetitionSignResults, PvpCredit,
    QuestComplete, QuestConfirmAccept, QuestDetails, QuestGiverList, QuestOfferReward,
    QuestRequestItems, QuestShareMsg, QuestTemplate, SpellDamageLog, SpellEnergizeLog,
    SpellHealLog, SpellInstaKillLog, SpellLogExecute, SpellLogMiss, SpellOutcomeLog,
    SpellRemoveLog, SplineArc, StabledPet, TaxiMask, TradeStatus, TradeStatusExtended,
    TrainerSpell, TransportPose, VendorItem, WhoResults, XpGain,
};

/// Coarse entity classification, free of wire types, carried on [`SessionEvent::ObjectCreate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntityKind {
    Player,
    Unit,
    GameObject,
    /// `TYPEID_DYNAMICOBJECT` (6): an area effect's anchor, drawn via `DYNAMICOBJECT_SPELLID`.
    DynamicObject,
    /// `TYPEID_CORPSE` (7): a dead player's body or bone pile, drawn as the player from its
    /// `CORPSE_FIELD_BYTES_*` and `CORPSE_FIELD_ITEM`.
    Corpse,
    Other,
}

/// Which character verb a [`SessionEvent::CharActionResult`] answers, and so which code family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharAction {
    Create,
    Delete,
}

/// A unit's nine movement speeds from its `LIVING` block: yd/s, except `turn_rate` and
/// `pitch_rate` in rad/s.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MoveSpeeds {
    pub walk: f32,
    pub run: f32,
    pub run_back: f32,
    pub swim: f32,
    pub swim_back: f32,
    pub turn_rate: f32,
    pub flight: f32,
    pub flight_back: f32,
    pub pitch_rate: f32,
}

impl MoveSpeeds {
    /// The block's wire order: walk, run, run back, swim, swim back, flight, flight back, turn
    /// rate, pitch rate.
    fn from_wire(s: [f32; 9]) -> Self {
        Self {
            walk: s[0],
            run: s[1],
            run_back: s[2],
            swim: s[3],
            swim_back: s[4],
            flight: s[5],
            flight_back: s[6],
            turn_rate: s[7],
            pitch_rate: s[8],
        }
    }
}

/// A login attempt's pre-roster stage; the connecting dialog shows its `LOGIN_STATE_*` string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginStage {
    /// Dialing the auth server (`LOGIN_STATE_CONNECTING`).
    Connecting,
    /// SRP6 challenge/proof in flight (`LOGIN_STATE_AUTHENTICATING`).
    Authenticating,
    /// Realm picked; the world-socket handshake and char enum (`LOGIN_STATE_HANDSHAKING`).
    Handshaking,
    /// The world socket connected, before its authentication (`RESPONSE_CONNECTED`).
    WorldConnected,
}

/// What a roster was fetched for. The screen takes a reply as its own only when it asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RosterCause {
    /// The IO thread's own enumeration on reaching the character park, for a run with no stock
    /// glue VM up; the stock screens ask for theirs instead.
    Park,
    /// The reply to a roster request from the screen (`CMSG_CHAR_ENUM` for
    /// `GetCharacterListUpdate`).
    Asked,
    /// A create or delete changed the roster; re-sent before the action's result.
    Changed,
}

/// How a world session ended. On a loss the reference fires `DISCONNECTED_FROM_SERVER` and
/// `GlueParent.lua` returns to the login screen; a logout returns to character select.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    /// A logout the server confirmed (`SMSG_LOGOUT_COMPLETE`), or a refused character login: the
    /// world link is kept and the session is back at character select on it, as the reference's
    /// logout and login-failure handlers close nothing.
    LoggedOut,
    /// The stream died: a socket error, an EOF or a post-roster handshake failure. A displacement
    /// kick is this too: vmangos `WorldSession::KickPlayer` only closes the socket, no packet.
    Lost,
}

/// Which server refused the login, and its result byte. The two enums overlap: 0x0C is
/// `AUTH_LOGON_FAILED_SUSPENDED` to realmd but `AUTH_OK` to the world server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginRefusal {
    /// realmd's `AuthLogonResult` in its logon-challenge reply (`crate::AuthReject`).
    Logon(u8),
    /// realmd's `AuthLogonResult` in its logon-proof reply, where the reference swallows `0x0A`.
    LogonProof(u8),
    /// The world server's `SMSG_AUTH_RESPONSE` code (`crate::WorldAuthReject`).
    World(u8),
}

impl LoginRefusal {
    /// The raw byte, for logging only: without its server it is ambiguous.
    pub fn byte(self) -> u8 {
        match self {
            LoginRefusal::Logon(b) | LoginRefusal::LogonProof(b) | LoginRefusal::World(b) => b,
        }
    }
}

/// One decoded world-stream event; its fieldless twin [`SessionEventKind`] keys the handler table.
#[derive(Debug, Clone, strum::EnumDiscriminants)]
#[strum_discriminants(
    name(SessionEventKind),
    derive(Hash, PartialOrd, Ord, strum::EnumIter, strum::IntoStaticStr)
)]
pub enum SessionEvent {
    /// A login attempt reached `stage`; emitted by the IO thread, never wire-decoded.
    LoginStage { stage: LoginStage },
    /// The account's realms (`CMD_REALM_LIST`); emitted by the IO thread after the logon and for
    /// each query (the reference re-requests every 5 s). `failed` is a query that got no answer
    /// (`REALM_LIST_FAILED`); `realms` is then the list last held, empty with no logon.
    RealmList {
        realms: Vec<crate::RealmInfo>,
        failed: bool,
    },
    /// The world server accepted the authentication (`SMSG_AUTH_RESPONSE` `AUTH_OK`): the world
    /// connect is done and the IO thread is at the character park, with no roster fetched unless
    /// the native policy's enumeration follows. Emitted by the IO thread, never wire-decoded.
    /// `epoch` numbers the world session, per process; `generation` is the abandon generation of
    /// the attempt that dialed it, which a Cancel or a disconnect since has moved past (the
    /// reference drops the socket there).
    WorldAuthenticated {
        realm: crate::RealmInfo,
        epoch: u64,
        generation: u64,
        /// The account's expansion byte the authentication carried (`GetAccountExpansionLevel`).
        expansion: u8,
    },
    /// A roster ask on the parked session failed on the stream (glue status `(0, 0x2c)`,
    /// `CHAR_LIST_FAILED`); the session ends after it. Emitted by the IO thread, never
    /// wire-decoded.
    RosterFailed { epoch: u64 },
    /// The link's `SMSG_ADDON_INFO`, read at the character park. Emitted by the IO thread once per
    /// link, never wire-decoded.
    AddonReply(crate::messages::AddonReply),
    /// Queued for a full realm (`AUTH_WAIT_QUEUE`), per queue packet: a wait, not an outcome.
    LoginQueued {
        position: Option<u32>,
        realm: Option<String>,
    },
    /// A login failed before the roster; `refusal` is `None` for a transport failure. A `terminal`
    /// one ([`crate::WardenRefused`]) no retry can fix: show `reason` and stop.
    LoginFailed {
        refusal: Option<LoginRefusal>,
        reason: String,
        terminal: bool,
        /// `Some` only when the socket never opened: which dial failure, and the address.
        dial: Option<crate::DialFailure>,
    },
    /// The roster (`SMSG_CHAR_ENUM`); the IO thread then blocks for the app's pick before
    /// `CMSG_PLAYER_LOGIN`. `realm` is `None` on the raw [`crate::decode`] path, which has no auth.
    CharacterList {
        characters: Vec<Character>,
        realm: Option<crate::RealmInfo>,
        cause: RosterCause,
        /// The world session's number ([`Self::WorldAuthenticated`]'s), 0 on the raw decode path.
        epoch: u64,
        /// The abandon generation of the attempt that dialed that session.
        generation: u64,
    },
    /// `SMSG_CHAR_CREATE`/`_DELETE`'s raw `WorldResult`; on success a fresh roster comes first.
    CharActionResult { action: CharAction, code: u8 },
    /// We are in the world; the IO thread emits this before any object update.
    Connected {
        self_guid: u64,
        name: String,
        /// Rested billing minutes for `GetBillingTimeRested()`, sent once, at auth.
        billing_time_rested: u32,
        /// The account's expansion byte from `SMSG_AUTH_RESPONSE`, `GetAccountExpansionLevel()`.
        expansion: u8,
        /// `SMSG_TUTORIAL_FLAGS` if it came during the handshake; `None` if it comes in-world.
        tutorial_flags: Option<Vec<u8>>,
        /// What `SMSG_ADDON_INFO` said of the addons. `None` is no reply at all, where the
        /// reference's `GetNumAddOns()` answers 0.
        addon_info: Option<crate::messages::AddonReply>,
    },
    /// Our pick was refused (`SMSG_CHARACTER_LOGIN_FAILED`) after [`Self::Connected`] was sent;
    /// `result` is a 1-based index into the reference's six `CHAR_LOGIN_*` strings.
    CharacterLoginFailed { result: u8 },
    /// Logout confirmed (`SMSG_LOGOUT_COMPLETE`); the session returns to character select on the
    /// same link, where the roster is asked for again.
    LoggedOut,
    /// `SMSG_LOGOUT_RESPONSE`. A non-zero `reason` refuses: 1 in combat, 2 GM-frozen, 3 falling
    /// (vmangos). Zero starts the 20 s camp timer, or with `instant` (resting, taxi, GM) logs out.
    LogoutResponse { reason: u32, instant: bool },
    /// The server dropped a pending logout at our `CMSG_LOGOUT_CANCEL` (`SMSG_LOGOUT_CANCEL_ACK`).
    LogoutCancelled,
    /// The world session ended, and with [`SessionEnd::Lost`] the link with it; `reason` is
    /// human-readable.
    Disconnected { reason: String, end: SessionEnd },
    /// A placed object entered view, its spawn identity decoded per object type.
    ObjectCreate {
        guid: u64,
        kind: EntityKind,
        /// The type's own display-id field; `None` when absent or zero.
        display_id: Option<u32>,
        position: [f32; 3],
        orientation: f32,
        /// `OBJECT_FIELD_SCALE_X`, the complete render scale; `1.0` when absent.
        scale: f32,
        /// From the `LIVING` block, so not in `fields`; `None` for a GameObject.
        speeds: Option<MoveSpeeds>,
        /// Flags and swim pitch the unit streams in with, applied by the reference before its model
        /// exists: the flags via the relay's `0x75a07dff` merge, and the pitch directly.
        mover: Option<MoverState>,
        /// `UPDATE_FLAG_TRANSPORT`'s path progress in ms, only on a type-11/15 transport create;
        /// progress is this plus elapsed ms; position is `timetable(progress % period)`.
        transport_progress: Option<u32>,
        /// Its pose local to a transport: a unit's `MOVEFLAG_ON_TRANSPORT` rider tail, or a
        /// GameObject's, corpse's or dynamic object's `POSITION` passenger pose.
        transport: Option<TransportPose>,
        /// The path it was already walking (`MOVEFLAG_SPLINE_ENABLED`), with the ms already ridden.
        spline: Option<CreateSpline>,
        /// `UPDATEFLAG_VEHICLE`: the unit's `Vehicle.dbc` id and its facing at create.
        vehicle: Option<(u32, f32)>,
        /// `UPDATEFLAG_HAS_TARGET`: the attack target unit init seeds (`0x73c274`).
        attack_target: Option<u64>,
        /// `CREATE_OBJECT2`, the newly spawned object the type's init is told about.
        spawned: bool,
        /// The full descriptor from the create mask; later [`Self::ObjectValues`] merge into it.
        fields: ObjectFields,
    },
    /// An item or container: a pose-less descriptor (vmangos sends `UPDATEFLAG_ALL` and a
    /// constant); its slot is in the owner's `PLAYER_FIELD_*_SLOT` or `CONTAINER_FIELD_SLOT`.
    ItemCreate {
        guid: u64,
        container: bool,
        /// The full descriptor; `OBJECT_FIELD_ENTRY` is the template for `CMSG_ITEM_QUERY_SINGLE`.
        fields: ObjectFields,
    },
    /// An update-object `MOVEMENT` block: a mover's whole status, speeds and any spline, applied
    /// as a create's `LIVING` block is (`0x6f1520`); the reference ignores one for its own mover.
    ObjectMove {
        guid: u64,
        position: [f32; 3],
        orientation: f32,
        mover: MoverState,
        speeds: MoveSpeeds,
        transport: Option<TransportPose>,
        spline: Option<CreateSpline>,
    },
    /// A relayed player move (`MSG_MOVE_*`, about 2 Hz): `fall_time` is ms airborne, `jump` rides
    /// with `JUMPING`, `transport` is deck-local with `MOVEFLAG_ON_TRANSPORT`.
    UnitMove {
        guid: u64,
        position: [f32; 3],
        orientation: f32,
        flags: crate::messages::MoveFlags,
        /// Swim pitch in radians, up positive, `0.0` unless `MOVEFLAG_SWIMMING`; the reference's
        /// swim velocity basis includes it.
        pitch: f32,
        /// vmangos's ms clock stamped at receipt (`MovementInfo::Read`), one clock for all movers;
        /// the reference paces a remote's apply by the deltas between consecutive stamps.
        time: u32,
        /// What the opcode adds to the pose: a heartbeat, a teleport, a root, or nothing.
        verb: crate::messages::RelayVerb,
        fall_time: u32,
        jump: Option<JumpInfo>,
        transport: Option<TransportPose>,
        /// The second flags word, raw.
        flags2: u16,
        /// The spline elevation, `0.0` unless `SPLINE_ELEVATION` is set.
        spline_elevation: f32,
    },
    /// A descriptor `Values` delta, only the changed fields; never empty (the codec drops those).
    ObjectValues { guid: u64, fields: ObjectFields },
    /// Left view range (`OutOfRange`); the reference keeps them in a staging table for re-create.
    ObjectsRemoved(Vec<u64>),
    /// `NEAR_OBJECTS`: guids back in range, which revive from the staging table (`0x4d6f40`).
    ObjectsNear(Vec<u64>),
    /// The end of one `SMSG_UPDATE_OBJECT`, after all its blocks: the objects it revived run their
    /// re-enable handlers in revive order (`0x4d7202`).
    ObjectUpdateEnd,
    /// `SMSG_DESTROY_OBJECT`: the reference frees it at once, no fade; a respawn is a fresh create.
    ObjectDestroyed(u64),
    /// `SMSG_DESTROY_OBJECT` with its `onDeath` byte set, just ahead of that guid's
    /// [`Self::ObjectDestroyed`]: a unit still above 0 health dies first (`0x4d7661`-`0x4d7682`).
    DestroyedOnDeath(u64),
    /// `SMSG_TRIGGER_CINEMATIC`. Until `CMSG_COMPLETE_CINEMATIC` vmangos anchors visibility to the
    /// cinematic camera (`Player::UpdateCinematic`), despawning the world around the body.
    CinematicTriggered { cinematic_id: u32 },
    /// `MSG_MOVE_TIME_SKIPPED`: not a pose. The mover's relay stamp advances by `lag_ms`, as the
    /// reference's movement object's `[+0xac] += lag`, or its next packet is scheduled late.
    MoveTimeSkipped { guid: u64, lag_ms: u32 },
    /// A server path: `path` is the travel-order polyline from `start`, walked at constant speed
    /// over `duration_ms`; a stop, a zero duration or fewer than two points leaves it empty.
    MonsterMove {
        guid: u64,
        /// `SMSG_MONSTER_MOVE_TRANSPORT`: `start`/`path` are deck-local, and the unit now rides it.
        transport: Option<u64>,
        /// The vehicle seat it rides, else `-1`.
        seat: i8,
        /// Whether a vehicle exit is the unit's own (extra movement flag `0x40`), sent with every
        /// move (`0x73f590`).
        exit_voluntary: bool,
        start: [f32; 3],
        /// Echoed in `CMSG_MOVE_SPLINE_DONE` when the spline drives our own player.
        spline_id: u32,
        path: Vec<[f32; 3]>,
        /// The final facing (`moveType` 2/3/4), snapped; how a creature turns without walking.
        facing: MonsterMoveFacing,
        stop: bool,
        duration_ms: u32,
        /// Ground walks take Z from the terrain; flights and `transport` paths keep the wire Z.
        flying: bool,
        /// `SPLINEFLAG_RUNMODE`; its absence forces `MOVEFLAG_WALK_MODE` on the moved unit.
        run_mode: bool,
        /// `SPLINEFLAG_PARABOLIC`: a jump or a knockback's arc.
        arc: Option<SplineArc>,
        /// `SPLINEFLAG_ORIENTATION_FIXED`: the unit keeps its facing along the path.
        facing_fixed: bool,
        /// `SPLINEFLAG_FALLING` (`0x200`): Z drops by the fall curve from the start, down to the end.
        falling: bool,
        /// `SPLINEFLAG_ANIMATION`: the anim tier the unit takes along the path.
        animation: Option<crate::messages::SplineAnimation>,
        /// `SPLINEFLAG_CYCLIC`: the path loops.
        cycle: Option<crate::messages::SplineCycle>,
        /// The spline flags as sent; zero for a stop.
        spline_flags: u32,
        /// The points after `start` as the reference reads them, unaltered: a linear path's
        /// waypoints then its end, a smooth path's points as sent; empty for a stop.
        waypoints: Vec<[f32; 3]>,
    },
    /// Same-map teleport (`MSG_MOVE_TELEPORT_ACK`): the app snaps our player and echoes the ack.
    Teleport {
        guid: u64,
        counter: u32,
        position: [f32; 3],
        orientation: f32,
        /// Set when the teleport keeps us on a transport: the deck and our pose in its frame.
        transport: Option<TransportPose>,
    },
    /// `SMSG_NEW_WORLD` (acked) or the login `SMSG_LOGIN_VERIFY_WORLD`. After a transfer that
    /// named a transport the pose is boat-local (vmangos `SendNewWorld` sends `GetTransportPos()`).
    Worldport {
        map_id: u32,
        position: [f32; 3],
        orientation: f32,
        needs_ack: bool,
    },
    /// `SMSG_TRANSFER_PENDING`: a worldport follows, boat-local when `transport_entry` is set.
    TransferPending {
        map_id: u32,
        transport_entry: Option<u32>,
        /// The map the transport leaves, sent with the entry: the ship loading screen's leg.
        transport_map: Option<u32>,
    },
    /// `SMSG_TRANSFER_ABORTED`: the transfer to `map` is off (map full, no instance), with the
    /// third byte reasons 7 to 9 carry.
    TransferAborted {
        map: u32,
        reason: u8,
        arg: Option<u8>,
    },
    /// The server in-game clock (`SMSG_LOGIN_SETTIMESPEED`): drives time-of-day lighting.
    TimeSpeed {
        hours: u8,
        minutes: u8,
        /// `year·372 + month·31 + day` of the packed server date; the moon phase's input.
        day_serial: u32,
        timescale: f32,
        /// The packed `WowTime` word whole, the calendar's date.
        packed: u32,
        /// The server's zone offset in hours.
        zone: i32,
    },
    /// `SMSG_GAMETIME_SET`: the game clock set to the packet's time at its current speed
    /// (`0x7e2bb0`).
    GameTimeSet(GameClock),
    /// `SMSG_GAMETIME_UPDATE`: the game clock synced to the packet's time at its current speed, a
    /// clock ahead of it keeping its lead (`0x7e2a37`).
    GameTimeSync(GameClock),
    /// The game clock's speed (`SMSG_GAMESPEED_SET`), game minutes per real second; the time runs
    /// on from where it is.
    GameSpeed { timescale: f32 },
    /// The server's wall clock in unix seconds (`SMSG_QUERY_TIME_RESPONSE`), the base of absolute
    /// descriptor stamps: a timed quest's deadline is `time(nullptr) + limitTime`. `reset_in` is the
    /// seconds to the daily quest reset (the quest log's server-time set, `0x5dff40`).
    ServerUnixTime { unix_time: u32, reset_in: u32 },
    /// The hearthstone bind (`SMSG_BINDPOINTUPDATE`): the AreaTable id the `$z` token names.
    BindPoint { area: u32 },
    /// `SMSG_GMTICKET_GETTICKET`: the status, and the ticket for status 6. The Help window re-polls
    /// every 10 minutes and the client fires `UPDATE_TICKET` on each answer, changed or not.
    GmTicket {
        status: u32,
        ticket: Option<Box<GmTicket>>,
    },
    /// `SMSG_GMTICKET_CREATE`: 2 created, 3 refused, 1 already exists.
    GmTicketCreated { response: u32 },
    /// The answer to editing a ticket (`SMSG_GMTICKET_UPDATETEXT`): 4 = saved, 5 = refused.
    GmTicketUpdated { response: u32 },
    /// `SMSG_GMTICKET_DELETETICKET`: 9 = deleted; also unasked on a GM's `.ticket delete`.
    GmTicketDeleted { response: u32 },
    /// `SMSG_GMTICKETSYSTEMSTATUS`: 1 = the queue takes tickets; drives `UPDATE_GM_STATUS`.
    GmTicketSystemStatus { status: i32 },
    /// `SMSG_GM_TICKET_STATUS_UPDATE`: 1 or 4 updated, 2 closed, 3 closed with a survey.
    GmTicketStatusUpdate { status: u32 },
    /// `SMSG_GMRESPONSE_DB_ERROR`.
    GmResponseDbError,
    /// `SMSG_GMRESPONSE_RECEIVED`: a GM answered our ticket.
    GmResponseReceived { response: Box<GmResponse> },
    /// `SMSG_GMRESPONSE_STATUS_UPDATE`: the answer is closed, offering the survey or not.
    GmResponseStatusUpdate { show_survey: bool },
    /// `SMSG_BINDER_CONFIRM`, the `CONFIRM_BINDER` dialog; echo `binder` in `CMSG_BINDER_ACTIVATE`.
    BinderConfirm { binder: u64 },
    /// `SMSG_SUMMON_REQUEST`: `zone` is the summoner's AreaTable id, `delay_ms` the auto-decline
    /// hold. The answer is `CMSG_SUMMON_RESPONSE`, agreeing or not.
    SummonRequest {
        summoner: u64,
        zone: u32,
        delay_ms: u32,
    },
    /// The summon was withdrawn (`SMSG_SUMMON_CANCEL`, empty body).
    SummonCancel,
    /// `MSG_TALENT_WIPE_CONFIRM`, `cost` in copper; accepting echoes it, declining sends nothing.
    TalentWipeConfirm { trainer: u64, cost: u32 },
    /// The talent groups (`SMSG_TALENTS_INFO`): the player's, or the pet's.
    TalentsInfo(crate::messages::TalentsInfo),
    /// The player's completed achievements and criteria (`SMSG_ALL_ACHIEVEMENT_DATA`).
    AllAchievementData(crate::messages::AllAchievementData),
    /// A totem took one of our four slots (`SMSG_TOTEM_CREATED`).
    TotemCreated(crate::messages::TotemCreated),
    /// One of our runes changed kind (`SMSG_CONVERT_RUNE`).
    ConvertRune(crate::messages::ConvertRune),
    /// Every rune's kind and recharge progress (`SMSG_RESYNC_RUNES`).
    ResyncRunes(crate::messages::ResyncRunes),
    /// A mask of our runes made ready (`SMSG_ADD_RUNE_POWER`).
    AddRunePower { mask: u32 },
    /// The rune block of a `SMSG_SPELL_START` or `SMSG_SPELL_GO`, delivered after its cast event.
    CastRunes {
        caster: u64,
        spell_id: u32,
        cast_flags: u32,
        runes: crate::messages::CastRunes,
        /// Off `SMSG_SPELL_START`, whose prediction alone is gated on the caster's
        /// `UNIT_FIELD_FLAGS_2 & 0x100` (`0x8068a1`-`0x8068b3`); else off `SMSG_SPELL_GO`.
        start: bool,
    },
    /// The saved equipment sets, whole (`SMSG_EQUIPMENT_SET_LIST`).
    EquipmentSetList(Vec<crate::messages::EquipmentSet>),
    /// A saved set's server guid, 0 for a refused save (`SMSG_EQUIPMENT_SET_SAVED`).
    EquipmentSetSaved { id: u32, guid: u64 },
    /// A set swap's verdict, 0 done (`SMSG_EQUIPMENT_SET_USE_RESULT`).
    EquipmentSetUseResult { result: u8 },
    /// A title gained or lost (`SMSG_TITLE_EARNED`).
    TitleEarned { mask_id: u32, earned: bool },
    /// A unit earned an achievement (`SMSG_ACHIEVEMENT_EARNED`).
    AchievementEarned(crate::messages::AchievementEarned),
    /// One criterion's progress (`SMSG_CRITERIA_UPDATE`).
    CriteriaUpdate(crate::messages::CriteriaProgress),
    /// An inspected player's achievements (`SMSG_RESPOND_INSPECT_ACHIEVEMENTS`).
    InspectAchievements(crate::messages::InspectAchievements),
    /// One criterion's progress is gone (`SMSG_CRITERIA_DELETED`).
    CriteriaDeleted(u32),
    /// One completed achievement is gone (`SMSG_ACHIEVEMENT_DELETED`).
    AchievementDeleted(u32),
    /// The instance-boot clock (`SMSG_RAID_GROUP_ONLY`): a positive delay arms it
    /// (`INSTANCE_BOOT_START`), zero clears it (`INSTANCE_BOOT_STOP`) and shows `reason` 1 or 2.
    RaidGroupOnly { delay_ms: u32, reason: u32 },
    /// A spirit healer's next resurrection wave (`SMSG_AREA_SPIRIT_HEALER_TIME`): arms
    /// `GetAreaSpiritHealerTime` and fires `AREA_SPIRIT_HEALER_IN_RANGE`.
    AreaSpiritHealerTime { healer: u64, ms: u32 },
    /// One of the client's two queue slots (`SMSG_BATTLEFIELD_STATUS`).
    BattlefieldStatus(crate::messages::BattlefieldStatus),
    /// The battleground scoreboard (`MSG_PVP_LOG_DATA`), rows in wire order, unsorted.
    PvpLogData(crate::messages::PvpLogData),
    /// The battleground instance list (`SMSG_BATTLEFIELD_LIST`); fires `BATTLEFIELDS_SHOW`.
    BattlefieldList(crate::messages::BattlefieldList),
    /// Teammate and flag-carrier positions (`MSG_BATTLEGROUND_PLAYER_POSITIONS`), raw WoW.
    BattlefieldPositions(crate::messages::BattlefieldPositions),
    /// `MSG_TABARDVENDOR_ACTIVATE`: the vendor whose tabard designer opens.
    TabardVendorActivate(u64),
    /// `MSG_SAVE_GUILD_EMBLEM`: the save's result row.
    SaveGuildEmblemResult(u32),
    /// `SMSG_GROUP_JOINED_BATTLEGROUND`: a `BattlemasterList.dbc` id joined or a negative error;
    /// a message line each, no state.
    GroupJoinedBattleground(crate::messages::GroupJoinedBattleground),
    /// `SMSG_BATTLEFIELD_PORT_DENIED`: `ERR_PLAYER_DEAD` with a player (`0x54d4b0`).
    BattlefieldPortDenied,
    /// `SMSG_ENABLE_BARBER_SHOP`: the barber shop opens.
    EnableBarberShop,
    /// `SMSG_BARBER_SHOP_RESULT`: the paid change's result word.
    BarberShopResult(u32),
    /// `SMSG_ARENA_UNIT_DESTROYED`: an arena opponent's unit left the world.
    ArenaUnitDestroyed(u64),
    /// The Wintergrasp battle manager's notices, one script event each.
    BattlefieldMgr(crate::messages::BattlefieldMgrNotice),
    /// An arena team's cache record (`SMSG_ARENA_TEAM_QUERY_RESPONSE`).
    ArenaTeamQueryResponse(crate::messages::ArenaTeamRecord),
    /// One of our arena teams' members (`SMSG_ARENA_TEAM_ROSTER`).
    ArenaTeamRoster(crate::messages::ArenaTeamRoster),
    /// One of our arena teams' rating and games (`SMSG_ARENA_TEAM_STATS`).
    ArenaTeamStats(crate::messages::ArenaTeamStats),
    /// An arena-team command's verdict (`SMSG_ARENA_TEAM_COMMAND_RESULT`).
    ArenaTeamCommandResult(crate::messages::ArenaTeamCommandResult),
    /// A membership change on one of our teams (`SMSG_ARENA_TEAM_EVENT`).
    ArenaTeamEvent(crate::messages::ArenaTeamEvent),
    /// An invitation to an arena team (`SMSG_ARENA_TEAM_INVITE`).
    ArenaTeamInvite { inviter: String, team: String },
    /// `SMSG_BATTLEGROUND_PLAYER_JOINED`/`_LEFT`, printed once the name cache has the guid.
    BattlegroundPlayer { guid: u64, joined: bool },
    /// A party or raid line of `chat_type` was sent outside one (`SMSG_CHAT_NOT_IN_PARTY`).
    ChatNotInParty { chat_type: u32 },
    /// The tutorial bank bytes (`SMSG_TUTORIAL_FLAGS`); the client copies both its banks from them.
    TutorialFlags(Vec<u8>),
    /// The bind took (`SMSG_PLAYERBOUND`); `area` matches the [`Self::BindPoint`] sent beside it.
    PlayerBound { binder: u64, area: u32 },
    /// One item class's subclass mask (`SMSG_SET_PROFICIENCY`), the reference's per-class table
    /// entry.
    Proficiency { item_class: u32, subclass_mask: u32 },
    /// `SMSG_INITIALIZE_FACTIONS` at login: `(flags, standing)` per `Faction.dbc`
    /// `reputationIndex`. The standing excludes the DBC race/class base; add it before ranking.
    Reputations { standings: Vec<(u8, i32)> },
    /// `SMSG_SET_FACTION_STANDING`: the Refer-A-Friend bonus, the rank-up effect switch, and
    /// `(reputationListId, standing)` per slot, base excluded.
    ReputationDelta {
        bonus: f32,
        show_effect: bool,
        standings: Vec<(u32, i32)>,
    },
    /// `SMSG_SET_FACTION_ATWAR`: one slot's at-war flag, set or cleared.
    ReputationAtWar { list_id: u32, at_war: bool },
    /// `SMSG_EXPECTED_SPAM_RECORDS`: the server's chat spam patterns, replacing the last list.
    ExpectedSpamRecords(Vec<String>),
    /// `SMSG_SET_FACTION_VISIBLE`: sets the slot's visible flag, which decides if it is listed.
    ReputationVisible { list_id: u32 },
    /// `SMSG_NAME_QUERY_RESPONSE`: names are never descriptor fields, only query answers.
    PlayerName {
        guid: u64,
        name: String,
        /// Empty for a player on our realm.
        realm: String,
        race: u32,
        gender: u32,
        class: u32,
        /// The name's five declined forms, when the answer carries them.
        declensions: Option<[String; 5]>,
    },
    /// `SMSG_NAME_QUERY_RESPONSE` with no name: retry, cache a placeholder, or deny.
    PlayerNameMiss {
        guid: u64,
        miss: crate::messages::NameQueryMiss,
    },
    /// `SMSG_PET_NAME_QUERY_RESPONSE`, keyed by the pet number its guid carries in place of an
    /// entry ([`crate::guid::pet_number`]). An empty `name` is the negative answer.
    PetName {
        pet_number: u32,
        name: String,
        /// The pet's `UNIT_FIELD_PET_NAME_TIMESTAMP` when it was named.
        name_timestamp: u32,
        /// The name's five declined forms, when the answer carries them.
        declensions: Option<[String; 5]>,
    },
    /// `SMSG_CREATURE_QUERY_RESPONSE`, keyed by template `entry`. An unknown entry has a `None`
    /// `name`, and every other field then reads `None`, `0` or `false`.
    CreatureName {
        entry: u32,
        name: Option<String>,
        subname: Option<String>,
        /// The template's cursor name, `None` when empty.
        cursor_name: Option<String>,
        /// `CreatureType.dbc` id; the TAB-target critter/totem filter reads it.
        creature_type: Option<u32>,
        /// `CreatureFamily.dbc` id for `UnitCreatureFamily` and the diet tooltip; `0` is none.
        pet_family: u32,
        /// Elite rank 0..4, the unit tooltip's rank word.
        rank: u32,
        /// Bit `0x10` hides the tooltip's faction-name line.
        type_flags: u32,
        /// `CreatureDisplayInfo.dbc` id, to draw a creature with no world object (a stabled pet).
        display_id: u32,
        /// The second to fourth display ids, 0 where unset and on a miss.
        other_display_ids: [u32; 3],
        /// The dishonorable-kill mark; the 3.3.5a record carries none.
        civilian: bool,
        /// The tooltip's white LEADER line.
        racial_leader: bool,
        /// The health and power multipliers, 0.0 on a miss.
        modifiers: (f32, f32),
        /// The entries a kill also counts for, 0 for none.
        kill_credits: [u32; 2],
        /// The quest items it can drop, up to the first 0.
        quest_items: [u32; 6],
        /// `CreatureMovementInfo.dbc` id; 0 is none, and on a miss.
        movement_id: u32,
    },
    /// `SMSG_GAMEOBJECT_QUERY_RESPONSE`, keyed by template `entry`; `data` is the type-specific
    /// raw tail. An unknown entry still fires, every field zero or empty.
    GameObjectInfo {
        entry: u32,
        type_id: u32,
        display_id: u32,
        name: String,
        /// The object's cursor name (`IconName`, `0x70ce31`); empty for none.
        cursor_name: String,
        /// Open-lock cast bar text (`+0xc`, `0x70ba70`).
        open_text: String,
        /// Close-lock cast bar text (`+0x10`, `0x70ba90`).
        close_text: String,
        data: [i32; 24],
        /// The template's size, its model's scale.
        size: f32,
        /// The quest items the object can drop, up to the first 0.
        quest_items: [u32; 6],
    },
    /// `SMSG_GAMEOBJECT_CUSTOM_ANIM`: the reference arms substate `8 + anim_id`, AnimationData
    /// 153..156 (Custom0..3), and rejects `anim_id >= 4`. A fishing bobber's bite sends 0.
    GameObjectCustomAnim { guid: u64, anim_id: u32 },
    /// `SMSG_GAMEOBJECT_DESPAWN_ANIM`: the reference arms substate 12 (AnimationData 157 Despawn)
    /// and keeps the object alive through the same-tick `SMSG_DESTROY_OBJECT` while it plays.
    GameObjectDespawnAnim { guid: u64 },
    /// `SMSG_GAMEOBJECT_RESET_STATE`: the reference shows the descriptor's `GAMEOBJECT_STATE` again
    /// when its shown state differs, or always on a type-15 transport (`0x70f810`).
    GameObjectResetState { guid: u64 },
    /// `SMSG_OPEN_CONTAINER`: the reference fires `BAG_OPEN` with 0 for our own guid (the
    /// backpack), 1..10 for a bag-cache slot, and nothing for a miss.
    OpenContainer { item: u64 },
    /// The server asks for our movement clock under `counter` (`SMSG_TIME_SYNC_REQ`).
    TimeSyncReq { counter: u32 },
    /// Our own stand state (`SMSG_STANDSTATE_UPDATE`), applied ungated through the setter a
    /// volunteered change uses.
    StandStateUpdate { state: u8 },
    /// Nothing hooked (`SMSG_FISH_NOT_HOOKED`, empty body): the red `ERR_FISH_NOT_HOOKED` line.
    FishNotHooked,
    /// The fish got away on the bobber click (`SMSG_FISH_ESCAPED`, empty body): `ERR_FISH_ESCAPED`.
    FishEscaped,
    /// A server-pushed 2D sound kit (`SMSG_PLAY_SOUND`): BG events, quest/zone scripts.
    PlaySound { sound_id: u32 },
    /// A server-pushed music kit for the music channel (`SMSG_PLAY_MUSIC`).
    PlayMusic { music_id: u32 },
    /// A server-pushed 3D sound kit at object `guid` (`SMSG_PLAY_OBJECT_SOUND`).
    PlayObjectSound { sound_id: u32, guid: u64 },
    /// The zone's weather (`SMSG_WEATHER`); `weather_id` is a `Weather.dbc` row.
    Weather {
        weather_id: u32,
        grade: f32,
        instant: bool,
    },
    /// A chat emote (`SMSG_TEXT_EMOTE`, `EmotesText.dbc`); empty `target_name` means untargeted.
    /// `file_index` is the voice file the sender picked, `-1` the normal pick.
    TextEmote {
        guid: u64,
        text_emote: u32,
        file_index: i32,
        target_name: String,
    },
    /// A unit's anim emote (`SMSG_EMOTE`): an `Emotes.dbc` id, its anim and its `EventSoundID`.
    Emote { guid: u64, emote_id: u32 },
    /// The spell book at login (`SMSG_INITIAL_SPELLS`), ids widened from `u16`, and live cooldowns.
    SpellBook {
        spell_ids: Vec<u32>,
        cooldowns: Vec<crate::messages::SpellCooldown>,
    },
    /// The saved action bar (`SMSG_ACTION_BUTTONS`): its state byte and the occupied slots
    /// 0..143, 0..11 the main bar.
    ActionButtons {
        state: u8,
        buttons: Vec<ActionButton>,
    },
    /// A spell learned after login (`SMSG_LEARNED_SPELL`), widened from the wire `u16`.
    SpellLearned { spell_id: u32 },
    /// A spell unlearned (`SMSG_REMOVED_SPELL`), widened from `u16`; a respec sends one per rank.
    SpellRemoved { spell_id: u32 },
    /// A rank-up (`SMSG_SUPERCEDED_SPELL`) in book and bar; both ids widened from `u16`.
    SpellSuperceded {
        old_spell_id: u32,
        new_spell_id: u32,
    },
    /// Our cast's verdict (`SMSG_CAST_RESULT`); `arg` fills its `%s`: a `SpellFocusObject.dbc` id
    /// for `REQUIRES_SPELL_FOCUS`, an `AreaTable.dbc` id for `REQUIRES_AREA`.
    CastResult {
        /// The `castCount` of the send it answers.
        cast_count: u8,
        spell_id: u32,
        success: bool,
        reason: Option<u8>,
        arg: Option<u32>,
        arg2: Option<u32>,
        /// The reason byte as sent, which the end-cast tests raw (`0x7feeb0`).
        wire_reason: Option<u8>,
    },
    /// The whole pet bar (`SMSG_PET_SPELLS`), never a delta; a zero `pet_guid` tears it down.
    PetSpells(Box<PetSpells>),
    /// The pet's react/command state alone (`SMSG_PET_MODE`), with no bar edit.
    PetMode(PetMode),
    /// A refused pet order (`SMSG_PET_ACTION_FEEDBACK`): one reason code for the red error line,
    /// and the refused spell for reasons 2 and 3 (0 when absent).
    PetActionFeedback { reason: u8, spell: u32 },
    /// The pet's cast refusal (`SMSG_PET_CAST_FAILED`); it never touches our own cast state.
    /// `reason` is in the shared numbering, `arg` and `arg2` the argument words when sent.
    PetCastFailed {
        cast_count: u8,
        spell_id: u32,
        reason: u8,
        arg: Option<u32>,
        arg2: Option<u32>,
        /// The reason byte as sent, which the end-cast tests raw (`0x7feeb0`).
        wire_reason: u8,
    },
    /// A refused tame, Call Pet or Revive Pet (`SMSG_PET_TAME_FAILURE`): the reason's
    /// `PETTAME_*` string fills `ERR_TAME_FAILED`.
    PetTameFailure { reason: u8 },
    /// A refused pet rename (`SMSG_PET_NAME_INVALID`): `code` is the name code the reference's
    /// name-error display shows; the declined forms come with a declension request.
    PetNameInvalid {
        code: u32,
        name: String,
        declensions: Option<[String; 5]>,
    },
    /// The pet ran away at zero loyalty (`SMSG_PET_BROKEN`, empty body): `ERR_PET_BROKEN`.
    PetBroken,
    /// The pet's voice (`SMSG_PET_ACTION_SOUND`): a talk selector into its `CreatureSoundData` row.
    PetActionSound { pet_guid: u64, talk: u32 },
    /// A dismissed pet's sound (`SMSG_PET_DISMISS_SOUND`): the `CreatureModelData` column-29 kit.
    PetDismissSound { model_id: u32, position: [f32; 3] },
    /// The pet learned a spell (`SMSG_PET_LEARNED_SPELL`): only a chat line; the bar follows the
    /// `SMSG_PET_SPELLS` behind it.
    PetLearnedSpell { spell_id: u32 },
    /// The pet lost a spell (`SMSG_PET_UNLEARNED_SPELL`): `ERR_PET_SPELL_UNLEARNED_S`.
    PetUnlearnedSpell { spell_id: u32 },
    /// The pet may be renamed (`SMSG_PET_RENAMEABLE`): `PET_RENAMEABLE`.
    PetRenameable,
    /// The controlled-pet list (`SMSG_PET_GUIDS`), replacing the client's whole.
    PetGuids(Vec<u64>),
    /// `SMSG_ITEM_QUERY_SINGLE_RESPONSE`, by entry; `None` is unknown. Boxed, being wide. Each
    /// record of `SMSG_ITEM_QUERY_MULTIPLE_RESPONSE` arrives as one.
    ItemTemplate {
        entry: u32,
        info: Option<Box<ItemInfo>>,
    },
    /// A query answer as it came off the wire, ahead of its decoded events: the response of a
    /// cache the reference keeps on disk ([`PERSISTED_RESPONSES`]), for the `Cache\WDB\` files.
    QueryAnswer { opcode: u16, body: Vec<u8> },
    /// `SMSG_CLIENTCACHE_VERSION`: the server's cache version, against the `.wdb` files'.
    ClientCacheVersion { version: u32 },
    /// `SMSG_ACCOUNT_DATA_TIMES`: the server's time per account-data slot.
    AccountDataTimes(crate::messages::AccountDataTimes),
    /// `SMSG_UPDATE_ACCOUNT_DATA`: one account-data slot's bytes, still compressed.
    AccountDataUpdate(crate::messages::AccountDataUpdate),
    /// One chat line (`SMSG_MESSAGECHAT`); system lines (type `0x0A`) carry GM command feedback.
    Chat(crate::messages::ChatMessage),
    /// A channel notice (`SMSG_CHANNEL_NOTIFY`); `notice` selects the `tail` payload.
    ChannelNotify {
        notice: u8,
        channel: String,
        tail: ChannelNoticeTail,
    },
    /// A channel roster (`SMSG_CHANNEL_LIST`), `(guid, memberFlags)` per member; `display` is the
    /// channel pane's reply (`0x503990`), else the `/chatlist` one.
    ChannelList {
        display: bool,
        channel: String,
        flags: u8,
        members: Vec<(u64, u8)>,
    },
    /// One edit to the watched channel's roster (`SMSG_USERLIST_ADD`, `_REMOVE`, `_UPDATE`).
    ChannelUserList(crate::messages::ChannelUserList),
    /// A whisper target wasn't found online (`SMSG_CHAT_PLAYER_NOT_FOUND`).
    ChatPlayerNotFound { name: String },
    /// A cross-faction whisper was refused (`SMSG_CHAT_WRONG_FACTION`); empty body.
    ChatWrongFaction,
    /// A server notice (`SMSG_NOTIFICATION`) the reference flashes in UIErrorsFrame.
    Notification { text: String },
    /// Why an area trigger refused (`SMSG_AREA_TRIGGER_MESSAGE`), shown as a notification.
    AreaTriggerMessage { text: String },
    /// A shutdown countdown or a broadcast (`SMSG_SERVER_MESSAGE`): a `ServerMessages.dbc` row
    /// and its `%s`, shown as `CHAT_MSG_SYSTEM`.
    ServerMessage { message_type: u32, text: String },
    /// `SMSG_ZONE_UNDER_ATTACK`: an `AreaTable.dbc` id, shown on the joined defense channels.
    ZoneUnderAttack { area_id: u32 },
    /// A dest-location cast's visuals (`SMSG_NOTIFY_DEST_LOC_SPELL_CAST`).
    DestLocSpellCast(crate::messages::DestLocSpellCast),
    /// The server started a movie (`SMSG_TRIGGER_MOVIE`), a `Movie.dbc` id.
    TriggerMovie { movie_id: u32 },
    /// A defense broadcast (`SMSG_DEFENSE_MESSAGE`), shown where [`Self::ZoneUnderAttack`] is.
    DefenseMessage { zone_id: u32, text: String },
    /// A dungeon finder message, applied by the app's port of the reference's dungeon finder.
    Lfg(crate::messages::LfgPacket),
    /// A calendar message, applied by the VM's port of the reference's calendar.
    Calendar(crate::messages::CalendarPacket),
    /// `SMSG_INSTANCE_DIFFICULTY`: the entered map's difficulty, 0-based, and the dynamic one.
    InstanceDifficulty { difficulty: u32, dynamic: u32 },
    /// `SMSG_CHANGEPLAYER_DIFFICULTY_RESULT`: a dynamic-difficulty change's step.
    DifficultyChangeResult(crate::messages::DifficultyChangeResult),
    /// `SMSG_KICK_REASON`: the reason `DISCONNECTED_FROM_SERVER` reports.
    KickReason { reason: u8 },
    /// A chat restriction (`SMSG_CHAT_RESTRICTED`): 0 restricted, 1 throttled, 2 squelched, 3 yell
    /// restricted (`0x6e44d0`).
    ChatRestricted { kind: u8 },
    /// `/played` (`SMSG_PLAYED_TIME`): total and this-level played time, in seconds. The player's
    /// played clock always takes `total` (`0x6cf470`); only `show` prints it and fires
    /// `TIME_PLAYED_MSG` (`0x4013f6`).
    PlayedTime { total: u32, level: u32, show: bool },
    /// A `/random` broadcast (`MSG_RANDOM_ROLL`).
    RandomRoll {
        min: u32,
        max: u32,
        roll: u32,
        guid: u64,
    },
    /// A refused inventory operation (`SMSG_INVENTORY_CHANGE_FAILURE`), never `EQUIP_ERR_OK`.
    InventoryFailure(crate::messages::InventoryFailure),
    /// A unit began melee auto-attack (`SMSG_ATTACKSTART`), our own included.
    AttackStart { attacker: u64, victim: u64 },
    /// A unit stopped melee auto-attack (`SMSG_ATTACKSTOP`, `SMSG_COMBAT_EVENT_FAILED`);
    /// `face_victim` holds its facing toward the victim.
    AttackStop {
        attacker: u64,
        victim: u64,
        face_victim: bool,
    },
    /// One melee swing (`SMSG_ATTACKERSTATEUPDATE`): one packet is one swing, no client timer.
    AttackerState(AttackerState),
    /// Our melee swing was refused (`SMSG_ATTACKSWING_*`); sent to the swinger alone.
    AttackSwingError(AttackSwingError),
    /// The server stopped our attack (`SMSG_CANCEL_COMBAT`): the reference stops, no message.
    CancelCombat,
    /// Feign Death resisted (`SMSG_FEIGN_DEATH_RESISTED`): one red line, no state.
    FeignDeathResisted,
    /// `SMSG_AI_REACTION`: 2 hostile (each creature melee start), 0 alert (stealth detection),
    /// anything else a no-op; the reference only plays the vocal.
    AiReaction { unit: u64, reaction: u32 },
    /// A non-triggered cast began (`SMSG_SPELL_START`), instants included with `cast_time_ms` 0.
    SpellStart {
        caster: u64,
        /// The caster's `castCount` for this cast, the `UNIT_SPELLCAST_*` events' fourth argument.
        cast_count: u8,
        spell_id: u32,
        cast_flags: u32,
        cast_time_ms: u32,
        /// The cast's object target, a unit's or a GameObject's guid.
        target: Option<u64>,
        /// The wire `SpellCastTargets` mask (`0x806a6c` tests `TARGET_FLAG_UNIT`, `0x2`).
        target_mask: u32,
        /// The `CAST_FLAG_POWER_LEFT_SELF` (`0x800`) word (`0x806742`).
        power: Option<u32>,
        /// The `CAST_FLAG_AMMO` tail: nocked ammo for any caster.
        ammo_display_id: Option<u32>,
        /// The `CAST_FLAG_IMMUNITY` tail, `(school, mechanic)`.
        immunities: Option<(u32, u32)>,
    },
    /// The cast launched (`SMSG_SPELL_GO`); the server times impact off `Spell.dbc` Speed itself.
    SpellGo {
        caster: u64,
        cast_count: u8,
        spell_id: u32,
        cast_flags: u32,
        /// The server's clock at the launch (`0x804cc0`).
        server_time: u32,
        hits: Vec<u64>,
        misses: Vec<(u64, u8)>,
        /// `(guid, outcome)` of each reflect miss, logged back on the caster (`0x80e1b0`).
        reflects: Vec<(u64, u8)>,
        target: Option<u64>,
        /// The GameObject an open-lock cast targets (`TARGET_FLAG_GAMEOBJECT`), a chest or door.
        go_target: Option<u64>,
        /// The targets' flag mask, which picks a missile's kind (`0x7fffb0`).
        target_mask: u32,
        /// The source point (`TARGET_FLAG_SOURCE_LOCATION`, raw WoW) and its transport guid or 0;
        /// with a transport the point is in its frame.
        src: Option<([f32; 3], u64)>,
        /// The ground point (`TARGET_FLAG_DEST_LOCATION`, raw WoW) and its transport guid or 0;
        /// with a transport the point is in its frame. The lasting effect is a DynamicObject.
        dest: Option<([f32; 3], u64)>,
        /// The `CAST_FLAG_POWER_LEFT_SELF` (`0x800`) word (`0x80e30c`).
        power: Option<u32>,
        /// The ammo block, `(displayId, inventoryType)` (`CAST_FLAG_AMMO`).
        ammo: Option<(u32, u32)>,
        /// The cast item when the first guid is not the caster; the item cooldown keys on it.
        item_caster: Option<u64>,
        /// A trajectory missile's `(elevation, delay ms)` (`CAST_FLAG_ADJUST_MISSILE`).
        trajectory: Option<(f32, u32)>,
        /// A dest-targeted GO's cast counter, 0 for none (`0x80e42a`).
        dest_counter: u8,
        /// The extra target points (raw WoW), each with its transport guid or 0 (`0x80e44f`).
        points: Vec<([f32; 3], u64)>,
    },
    /// A channeled beam's hops (`SMSG_SPELL_UPDATE_CHAIN_TARGETS`), consumed once by the next chain
    /// `CharProc`; the reference fills that `unit+0xd44` array from spell-go hits too.
    SpellChainTargets {
        caster: u64,
        spell_id: u32,
        targets: Vec<u64>,
    },
    /// A unit's cast failed or was interrupted (`SMSG_SPELL_FAILURE`, or `SMSG_SPELL_FAILED_OTHER`
    /// with `other`); the reason in the shared numbering.
    SpellFailed {
        other: bool,
        caster: u64,
        cast_count: u8,
        spell_id: u32,
        reason: u8,
        /// The reason byte as sent, which the end-cast tests raw (`0x7feeb0`).
        wire_reason: u8,
    },
    /// A unit's cast was pushed back by damage (`SMSG_SPELL_DELAYED`); its end moves out by
    /// `delay_ms`.
    SpellDelayed { caster: u64, delay_ms: u32 },
    /// A unit's ranged auto-repeat ended (`SMSG_CANCEL_AUTO_REPEAT`); ours when `guid` is ours.
    CancelAutoRepeat { guid: u64 },
    /// `SMSG_SPELL_COOLDOWN` for the player or pet: `(spell_id, cooldown_ms)`, 0 ms meaning the
    /// spell's own `Spell.dbc` recovery; a normal cast's cooldown is client-tracked.
    SpellCooldowns {
        caster: u64,
        /// Bit `0x1` starts each spell's GCD, bit `0x2` skips the on-event hold (`0x806dfe`).
        flags: u8,
        cooldowns: Vec<(u32, u32)>,
    },
    /// Put an item instance on the client's fixed 30 s use cooldown (`SMSG_ITEM_COOLDOWN`).
    ItemCooldown { item_guid: u64, spell_id: u32 },
    /// `SMSG_ITEM_TIME_UPDATE`: seconds left on a timed item, 0 when expired. The client shows
    /// this, not `ITEM_FIELD_DURATION` (vmangos `Item::SendTimeUpdate`, `Objects/Item.cpp:1094`).
    ItemTime { item_guid: u64, seconds: u32 },
    /// The combat-log events that follow, up to the next of these, happened `ms` before now: a
    /// batched entry's offset, 0 after the batch (`SMSG_SEND_ALL_COMBAT_LOG`).
    CombatLogBackdate { ms: i32 },
    /// The inspected player's talent groups (`SMSG_INSPECT_TALENT`).
    InspectTalents {
        guid: u64,
        talents: crate::messages::TalentsInfo,
    },
    /// The inspected player's worn items (`SMSG_INSPECT_TALENT`, `SMSG_INSPECT_RESULTS_UPDATE`).
    InspectItems {
        guid: u64,
        items: Vec<crate::messages::InspectItem>,
    },
    /// `SMSG_SOCKET_GEMS_RESULT`: the item's new enchants in slots 2 to 5, a 0 leaving its slot.
    SocketGemsResult { item: u64, enchants: [u32; 4] },
    /// `SMSG_ITEM_REFUND_INFO_RESPONSE`: a purchase's refund record.
    ItemRefundInfo {
        item: u64,
        record: crate::messages::RefundRecord,
    },
    /// `SMSG_ITEM_REFUND_RESULT`: 0 with what came back, else the refusal code.
    ItemRefundResult {
        item: u64,
        result: u32,
        cost: Option<crate::messages::PurchaseCost>,
    },
    /// `SMSG_READ_ITEM_OK`: the book shows translated.
    ReadItemOk { item: u64 },
    /// `SMSG_READ_ITEM_FAILED`.
    ReadItemFailed {
        item: u64,
        failure: crate::messages::ReadItemFailure,
    },
    /// `SMSG_GAMEOBJECT_PAGETEXT`: read a used GameObject's page.
    GameObjectPageText { guid: u64 },
    /// `SMSG_ITEM_NAME_QUERY_RESPONSE`: an entry's name and `InventoryType`; `None` is unknown.
    ItemName {
        entry: u32,
        name: Option<(String, u32)>,
    },
    /// `SMSG_ITEM_ENCHANT_TIME_UPDATE`: seconds left on a temporary enchant, 0 when expired; the
    /// tooltip countdown's only feed, never the `ITEM_FIELD_ENCHANTMENT` duration.
    ItemEnchantTime {
        item_guid: u64,
        slot: u32,
        seconds: u32,
    },
    /// A talent spell-modifier cell (`SMSG_SET_FLAT_SPELL_MODIFIER`/`_PCT_`), absolute: row
    /// `mask_bit`, a `SpellFamilyFlags` bit, column `op`, neither bounded on the wire. Deviation:
    /// `benilla::spell_mods` refuses an out-of-range pair, because the reference would overrun it.
    SpellModifier {
        flat: bool,
        mask_bit: u8,
        op: u8,
        value: i32,
    },
    /// Start an on-hold (`SPELL_ATTR_COOLDOWN_ON_EVENT`) cooldown now (`SMSG_COOLDOWN_EVENT`).
    CooldownEvent { spell_id: u32, caster: u64 },
    /// Remove one spell's cooldown record (`SMSG_CLEAR_COOLDOWN`).
    ClearCooldown { spell_id: u32, caster: u64 },
    /// Wipe every cooldown for `caster` (`SMSG_COOLDOWN_CHEAT`, the GM reset).
    CooldownCheat { caster: u64 },
    /// Shift one spell's cooldown by a signed delay (`SMSG_MODIFY_COOLDOWN`).
    ModifyCooldown {
        spell_id: u32,
        caster: u64,
        delay_ms: i32,
    },
    /// A unit's predicted health (`SMSG_HEALTH_UPDATE`).
    HealthUpdate { guid: u64, value: u32 },
    /// Rebuild a unit's model from its current fields (`SMSG_FORCE_DISPLAY_UPDATE`).
    ForceDisplayUpdate { guid: u64 },
    /// A `SpellEffectCameraShakes` group and a sound kit at the player (`SMSG_CAMERA_SHAKE`).
    CameraShake { group: u32, sound_kit: u32 },
    /// Our corpse's insignia was taken (`SMSG_PLAYER_SKINNED`); `PLAYER_SKINNED`'s argument.
    PlayerSkinned { flag: bool },
    /// A resurrection failed (`SMSG_RESURRECT_FAILED`): the dead or alive event again.
    ResurrectFailed,
    /// The release timer is derived again (`SMSG_FORCED_DEATH_UPDATE`).
    ForcedDeathUpdate,
    /// Far sight ends at once (`SMSG_CLEAR_FAR_SIGHT_IMMEDIATE`).
    ClearFarSight,
    /// A unit's power of one type, set outright (`SMSG_POWER_UPDATE`).
    PowerUpdate {
        guid: u64,
        power_type: u8,
        value: u32,
    },
    /// Our combo points and the unit they sit on (`SMSG_UPDATE_COMBO_POINTS`).
    ComboPoints { target: u64, points: u8 },
    /// A pet's combo points and the unit they sit on (`SMSG_PET_UPDATE_COMBO_POINTS`).
    PetComboPoints { pet: u64, target: u64, points: u8 },
    /// Drop the target when it is `guid` (`SMSG_CLEAR_TARGET`).
    ClearTarget { guid: u64 },
    /// Entries of `unit`'s threat list, with its new highest for `SMSG_HIGHEST_THREAT_UPDATE`
    /// (`SMSG_THREAT_UPDATE`).
    ThreatUpdate(crate::messages::ThreatUpdate),
    /// `victim` leaves `unit`'s threat list (`SMSG_THREAT_REMOVE`).
    ThreatRemove { unit: u64, victim: u64 },
    /// `guid`'s vehicle id, 0 to take its vehicle away (`SMSG_PLAYER_VEHICLE_DATA`).
    PlayerVehicleData { guid: u64, vehicle_id: u32 },
    /// The seat change our passenger waits on is off (`SMSG_ON_CANCEL_EXPECTED_RIDE_VEHICLE_AURA`).
    CancelExpectedRideVehicleAura,
    /// Where `caster`'s trajectory missile `cast_id` hit (`SMSG_SET_PROJECTILE_POSITION`).
    SetProjectilePosition {
        caster: u64,
        cast_id: u8,
        position: [f32; 3],
    },
    /// `unit`'s threat list is dropped (`SMSG_THREAT_CLEAR`).
    ThreatClear { unit: u64 },
    /// The unit dismounts now, ahead of its descriptor (`SMSG_DISMOUNT`).
    Dismount { guid: u64 },
    /// A clone's caster look (`SMSG_MIRRORIMAGE_DATA`).
    MirrorImageData {
        guid: u64,
        image: crate::messages::MirrorImage,
    },
    /// The whole forced `(faction, reaction)` list (`SMSG_SET_FORCED_REACTIONS`).
    ForcedReactions { reactions: Vec<(u32, u32)> },
    /// A unit's channel opened (`MSG_CHANNEL_START`).
    ChannelStart {
        caster: u64,
        spell_id: u32,
        duration_ms: u32,
    },
    /// A cast or channel already running on a unit (`SMSG_RESUME_CAST_BAR`).
    ResumeCastBar(crate::messages::ResumeCastBar),
    /// Each ranged book spell starts `time_ms` of recovery (`SMSG_RESET_RANGED_COMBAT_TIMER`).
    ResetRangedCombatTimer { time_ms: u32 },
    /// A unit's channel time left (`MSG_CHANNEL_UPDATE`); 0 is over, natural or interrupted.
    ChannelUpdate { caster: u64, remaining_ms: u32 },
    /// A unit's aura slots (`SMSG_AURA_UPDATE_ALL` / `SMSG_AURA_UPDATE`).
    AuraUpdate(crate::messages::AuraUpdate),
    /// A spell-visual kit outside the cast sequence (`SMSG_PLAY_SPELL_VISUAL`), such as eat/drink.
    PlaySpellVisual { unit: u64, kit_id: u32 },
    /// A spell-visual kit at stage 1 (`SMSG_PLAY_SPELL_IMPACT`), such as a trainer's learn effect
    /// on the buyer.
    PlaySpellImpact { unit: u64, kit_id: u32 },
    /// Spell damage dealt (`SMSG_SPELLNONMELEEDAMAGELOG`).
    SpellDamageLog(SpellDamageLog),
    /// Periodic aura ticks: DoT, HoT, regen (`SMSG_PERIODICAURALOG`).
    PeriodicAuraLog(PeriodicAuraLog),
    /// A direct heal (`SMSG_SPELLHEALLOG`).
    SpellHealLog(SpellHealLog),
    /// An instant power gain (`SMSG_SPELLENERGIZELOG`).
    SpellEnergizeLog(SpellEnergizeLog),
    /// A damage-shield (Thorns-style) return hit (`SMSG_SPELLDAMAGESHIELD`).
    DamageShield(DamageShield),
    /// Environmental damage (`SMSG_ENVIRONMENTALDAMAGELOG`); kit from `EnvironmentalDamage.dbc`.
    EnvironmentalDamageLog(EnvironmentalDamageLog),
    /// A cast's per-target miss list (`SMSG_SPELLLOGMISS`).
    SpellLogMiss(SpellLogMiss),
    /// The killing blow (`SMSG_PARTYKILLLOG`), the only source of "You have slain %s!".
    PartyKillLog(PartyKillLog),
    /// An instant kill (`SMSG_SPELLINSTAKILLLOG`).
    SpellInstaKillLog(SpellInstaKillLog),
    /// A proc the target resisted (`SMSG_PROCRESIST`).
    ProcResist(SpellOutcomeLog),
    /// A target immune to the spell (`SMSG_SPELLORDAMAGE_IMMUNE`).
    SpellOrDamageImmune(SpellOutcomeLog),
    /// Auras a dispel, steal or break removed (`SMSG_SPELLDISPELLOG` and its two siblings).
    SpellRemoveLog(SpellRemoveLog),
    /// The auras a dispel failed to remove (`SMSG_DISPEL_FAILED`).
    DispelFailed(DispelFailed),
    /// An enchant landing on or fading from an item (`SMSG_ENCHANTMENTLOG`).
    EnchantmentLog(EnchantmentLog),
    /// What a cast's effects did (`SMSG_SPELLLOGEXECUTE`).
    SpellLogExecute(SpellLogExecute),
    /// A siege hit or repair on a building (`SMSG_DESTRUCTIBLE_BUILDING_DAMAGE`).
    BuildingDamage(crate::messages::BuildingDamage),
    /// An XP award, kill or non-kill (`SMSG_LOG_XPGAIN`).
    XpGain(XpGain),
    /// A first visit to an area and its XP (`SMSG_EXPLORATION_EXPERIENCE`), the "Discovered" line.
    ExplorationXp(ExplorationXp),
    /// Our own level-up (`SMSG_LEVELUP_INFO`, self-only).
    LevelUp(LevelUpInfo),
    /// A gossip menu (`SMSG_GOSSIP_MESSAGE`).
    GossipMenu(GossipMenu),
    /// An NPC's `!`/`?` marker (`SMSG_QUESTGIVER_STATUS`), a [`crate::messages::dialog_status`].
    QuestGiverStatus { npc: u64, status: u32 },
    /// The greeting panel: an NPC's offered/active quest rows (`SMSG_QUESTGIVER_QUEST_LIST`).
    QuestGreeting(QuestGiverList),
    /// The accept panel: quest text and rewards on offer (`SMSG_QUESTGIVER_QUEST_DETAILS`).
    QuestDetail(QuestDetails),
    /// The progress panel: what to bring (`SMSG_QUESTGIVER_REQUEST_ITEMS`).
    QuestProgress(QuestRequestItems),
    /// The reward panel: turn-in text and rewards to grant (`SMSG_QUESTGIVER_OFFER_REWARD`).
    QuestOffer(QuestOfferReward),
    /// The turn-in result: XP, money and fixed items granted (`SMSG_QUESTGIVER_QUEST_COMPLETE`).
    QuestComplete(QuestComplete),
    /// The full quest template (`SMSG_QUEST_QUERY_RESPONSE`), asked once and cached by id.
    QuestTemplate(Box<QuestTemplate>),
    /// The asked quests' POI regions (`SMSG_QUEST_POI_QUERY_RESPONSE`).
    QuestPoi(Vec<crate::messages::QuestPoi>),
    /// A kill objective ticked (`SMSG_QUESTUPDATE_ADD_KILL`), the announce line only; a GO
    /// `entry` is `(-id)|0x80000000`, and the durable count is in the `PLAYER_QUEST_LOG` slot.
    QuestObjectiveKill {
        quest_id: u32,
        entry: u32,
        count: u32,
        required: u32,
    },
    /// An item-collection objective toast (`SMSG_QUESTUPDATE_ADD_ITEM`).
    QuestObjectiveItem { item_id: u32, count: u32 },
    /// All objectives done (`SMSG_QUESTUPDATE_COMPLETE`), a line only; the slot state is durable.
    QuestObjectivesComplete { quest_id: u32 },
    /// The quest failed (`SMSG_QUESTUPDATE_FAILED`, or `_FAILEDTIMER` when `timed`).
    QuestFailed { quest_id: u32, timed: bool },
    /// A player-kill objective's new count (`SMSG_QUESTUPDATE_ADD_PVP_KILL`), a line only.
    QuestObjectivePvpKill { quest_id: u32, count: u32 },
    /// The server removed a quest from the log (`SMSG_QUEST_FORCE_REMOVE`), a line only.
    QuestForceRemoved { quest_id: u32 },
    /// Every quest the character has turned in (`SMSG_QUERY_QUESTS_COMPLETED_RESPONSE`).
    QuestsCompleted(Vec<u32>),
    /// The log refused a new quest: no free slot (`SMSG_QUESTLOG_FULL`).
    QuestLogFull,
    /// A member's verdict on a quest we shared (`MSG_QUEST_PUSH_RESULT`). `member` is that
    /// member, never the sharer ([`crate::messages::QuestPushResult`]); it fills the `%s`.
    QuestPushResult { member: u64, msg: QuestShareMsg },
    /// A member's escort quest offered to us too (`SMSG_QUEST_CONFIRM_ACCEPT`).
    QuestConfirmAccept(QuestConfirmAccept),
    /// The giver won't offer the quest (`SMSG_QUESTGIVER_QUEST_INVALID`): a reason, no quest id
    /// (vmangos `SendCanTakeQuestResponse` on a failed `CanTakeQuest`).
    QuestGiverInvalid { reason: u32 },
    /// An offered quest failed on accept (`SMSG_QUESTGIVER_QUEST_FAILED`); the reference reads it
    /// with a different handler and message table from [`Self::QuestGiverInvalid`].
    QuestGiverFailed { quest_id: u32, reason: u32 },
    /// The gossip window closes (`SMSG_GOSSIP_COMPLETE`); no menu is open server-side.
    GossipComplete,
    /// A guard's directions (`SMSG_GOSSIP_POI`): a map marker sent for an `action_poi_id` option.
    GossipPoi(crate::messages::GossipPoi),
    /// All 8 greeting blocks, undrawn (`SMSG_NPC_TEXT_UPDATE`): the pick depends on the NPC's
    /// gender and a roll as the frame opens; `$N` and its kin are still unsubstituted.
    NpcGreeting {
        text_id: u32,
        blocks: Vec<crate::messages::NpcTextBlock>,
    },
    /// The server has no such NPC text (`SMSG_NPC_TEXT_UPDATE`, a top-bit id).
    NpcTextMiss { text_id: u32 },
    /// A vendor's stock (`SMSG_LIST_INVENTORY`); `current_count == 0xFFFF_FFFF` is unlimited. An
    /// empty stock carries its `error` reason, and only reason 0 opens the window (`0x6d9ad0`).
    VendorInventory {
        vendor: u64,
        items: Vec<VendorItem>,
        error: Option<u8>,
    },
    /// Trainer list (`SMSG_TRAINER_LIST`); `trainer_type` 0 class, 1 mount, 2 tradeskill, 3 pet.
    TrainerList {
        trainer: u64,
        trainer_type: u32,
        services: Vec<TrainerSpell>,
        greeting: String,
    },
    /// Forget a player's cached name (`SMSG_INVALIDATE_PLAYER`), the cache's only eviction.
    InvalidatePlayer { guid: u64 },
    /// The stable list (`MSG_LIST_STABLED_PETS`), unasked on the gossip option and on refresh;
    /// rows in wire order, the current pet told by [`StabledPet::is_current`].
    ListStabledPets {
        npc: u64,
        num_stable_slots: u8,
        pets: Vec<StabledPet>,
    },
    /// Every stable verb's answer (`SMSG_STABLE_RESULT`), a [`crate::messages::stable_result`];
    /// no success carries a list, so repaint with a fresh `MSG_LIST_STABLED_PETS`.
    StableResult { result: u8 },
    /// A purchase took (`SMSG_TRAINER_BUY_SUCCEEDED`); the server never resends the list itself.
    TrainerBuySucceeded { trainer: u64, spell_id: u32 },
    /// A refused purchase (`SMSG_TRAINER_BUY_FAILED`), `error` a [`crate::messages::train_fail`].
    TrainerBuyFailed {
        trainer: u64,
        spell_id: u32,
        error: u32,
    },
    /// A vendor's stock after a purchase (`SMSG_BUY_ITEM`); the item comes by the normal create.
    VendorBuyResult {
        vendor: u64,
        slot: u32,
        new_count: u32,
        purchase_count: u32,
    },
    /// A refused sale (`SMSG_SELL_ITEM`, a [`crate::messages::sell_result`]); a success is silent.
    VendorSellFailed {
        vendor: u64,
        item_guid: u64,
        reason: u8,
    },
    /// A refused purchase (`SMSG_BUY_FAILED`), `reason` a [`crate::messages::buy_result`].
    VendorBuyFailed {
        vendor: u64,
        item_entry: u32,
        reason: u8,
    },
    /// The bank opens (`SMSG_SHOW_BANK`), also unasked via gossip; contents are in the descriptor.
    ShowBank { banker: u64 },
    /// A refused bank-slot purchase (`SMSG_BUY_BANK_SLOT_RESULT`); a success sends nothing, only
    /// the `PLAYER_BYTES_2` bag count and the coinage change.
    BuyBankSlotResult { result: u32 },
    /// A loot window opened (`SMSG_LOOT_RESPONSE`); quest rows follow the normal ones. A row under
    /// a group roll is `ROLL_ONGOING`; under master loot, vmangos marks a member's rows `MASTER`.
    LootResponse {
        guid: u64,
        loot_type: u8,
        gold: u32,
        items: Vec<LootItem>,
    },
    /// A refused loot window (`SMSG_LOOT_RESPONSE`'s error shape), a `loot::loot_error` code.
    LootError { guid: u64, error: u8 },
    /// A loot row was taken, by anyone (`SMSG_LOOT_REMOVED`).
    LootRemoved { slot: u8 },
    /// Our share of the coin (`SMSG_LOOT_MONEY_NOTIFY`), answering `CMSG_LOOT_MONEY`, and whether
    /// we looted it alone.
    LootMoneyNotify { amount: u32, solo: bool },
    /// The coin line disappears for every current looter (`SMSG_LOOT_CLEAR_MONEY`).
    LootClearMoney,
    /// The loot window closes (`SMSG_LOOT_RELEASE_RESPONSE`), answering our `CMSG_LOOT_RELEASE`;
    /// 12340 acts only on a nonzero `result` (`0x6d59e0`).
    LootReleaseResponse { guid: u64, result: u8 },
    /// A group roll opened on one drop (`SMSG_LOOT_START_ROLL`); its `rollID` is client-allocated.
    LootStartRoll(LootStartRoll),
    /// A vote or dice (`SMSG_LOOT_ROLL`); `LootRoll::is_dice`/`vote` split the overloaded pair.
    LootRoll(LootRoll),
    /// A group roll resolved (`SMSG_LOOT_ROLL_WON`), closing its frame.
    LootRollWon(LootRollWon),
    /// Everyone passed (`SMSG_LOOT_ALL_PASSED`); the item returns to ordinary looting.
    LootAllPassed(LootAllPassed),
    /// A corpse's master looter and round-robin looter (`SMSG_LOOT_LIST`).
    LootList(LootList),
    /// One open loot row redrawn (`SMSG_LOOT_SLOT_CHANGED`).
    LootSlotChanged(LootSlotChanged),
    /// A `Light.dbc` row blended as another (`SMSG_OVERRIDE_LIGHT`).
    OverrideLight(crate::messages::OverrideLight),
    /// The server's UI clock, Unix seconds (`SMSG_WORLD_STATE_UI_TIMER_UPDATE`).
    UiTime(u32),
    /// An arena error (`SMSG_ARENA_ERROR`): the code, and the team type for code 0.
    ArenaError { error: u32, team_type: Option<u8> },
    /// A refer-a-friend level grant offered (`SMSG_PROPOSE_LEVEL_GRANT`).
    ProposeLevelGrant { granter: u64 },
    /// A refer-a-friend error (`SMSG_REFER_A_FRIEND_FAILURE`): the code, and a name for code 9.
    ReferAFriendFailure { error: u32, name: String },
    /// A one-line world notice ([`crate::messages::WorldNotice`]).
    Notice(crate::messages::WorldNotice),
    /// The spells the trainer shows as used (`SMSG_SEND_UNLEARN_SPELLS`).
    UnlearnSpells(Vec<u32>),
    /// A player's drunk state crossed a threshold (`SMSG_CROSSED_INEBRIATION_THRESHOLD`).
    InebriationThreshold(crate::messages::InebriationThreshold),
    /// The learned dance moves' mask (`SMSG_LEARNED_DANCE_MOVES`).
    LearnedDanceMoves(u64),
    /// One dance-cache answer (`SMSG_DANCE_QUERY_RESPONSE`); `None` is a miss.
    DanceRecord {
        id: u32,
        record: Option<crate::messages::DanceRecord>,
    },
    /// Drop a dance-cache record (`SMSG_INVALIDATE_DANCE`).
    InvalidateDance { id: u32 },
    /// A GM's account lookup (`SMSG_RWHOIS`), for the console.
    RWhois(crate::messages::RWhois),
    /// A rename's result (`SMSG_CHAR_RENAME`).
    CharRename(crate::messages::CharRenameResult),
    /// A customize's result (`SMSG_CHAR_CUSTOMIZE`).
    CharCustomize(crate::messages::CharChangeResult),
    /// A race or faction change's result (`SMSG_CHAR_FACTION_CHANGE`).
    CharFactionChange(crate::messages::CharChangeResult),
    /// A declension's result (`SMSG_SET_PLAYER_DECLINED_NAMES_RESULT`).
    DeclinedNamesResult(crate::messages::DeclinedNamesResult),
    /// The message of the day, a line each (`SMSG_MOTD`).
    Motd(Vec<String>),
    /// A GM's whois answer (`SMSG_WHOIS`).
    Whois(String),
    /// The realm split state (`SMSG_REALM_SPLIT`), an answer to `CMSG_REALM_SPLIT`.
    RealmSplit(crate::messages::RealmSplit),
    /// A realm-first award (`SMSG_SERVER_FIRST_ACHIEVEMENT`).
    ServerFirstAchievement(crate::messages::ServerFirstAchievement),
    /// The guild's event log (`MSG_GUILD_EVENT_LOG_QUERY`), oldest first.
    GuildEventLog(Vec<crate::messages::GuildEventLogEntry>),
    /// Master-loot candidates (`SMSG_LOOT_MASTER_LIST`), sent by `SendLoot` before its response.
    LootMasterList { candidates: Vec<u64> },
    /// An item landed in our bags (`SMSG_ITEM_PUSH_RESULT`): the "You receive loot" line.
    ItemPushResult(ItemPushResult),
    /// The keepalive echo (`SMSG_PONG`) of a 30 s `CMSG_PING`, matched by `sequence`.
    Pong { sequence: u32 },
    /// A Warden check's Lua chunk, for the bound script executor (`0x819210`) to run in the UI's
    /// state as secure code. Emitted by the IO thread, never wire-decoded.
    WardenScript { chunk: String },
    /// Warden data off the world stream queued replies: the writer sends them, after any
    /// [`Self::WardenScript`] ahead of this. Emitted by the IO thread, never wire-decoded.
    WardenReplies,
    /// Our speed changed (`SMSG_FORCE_*_SPEED_CHANGE`): ack `counter`, the exact `speed` and a live
    /// `MovementInfo`, or vmangos flags anticheat in about 4 s (`CheckPendingMovementChanges`).
    ForceSpeedChange {
        guid: u64,
        kind: crate::messages::SpeedKind,
        counter: u32,
        speed: f32,
    },
    /// Another unit's speed (`SMSG_SPLINE_SET_*_SPEED`/`MSG_MOVE_SET_*_SPEED`), no ack.
    SpeedChanged {
        guid: u64,
        kind: crate::messages::SpeedKind,
        speed: f32,
        /// `SMSG_MOVE_SPLINE_SET_*` (`0x740a60`, unconditional) rather than
        /// `MSG_MOVE_SET_*` (`0x7406a0`, skipped for the active mover).
        from_spline: bool,
    },
    /// `SMSG_MOUNTRESULT` (or `_DISMOUNTRESULT` if not `mount`): OK is 10 mounting, 3 dismounting.
    MountResult { mount: bool, code: u32 },
    /// A rider's flourish (`SMSG_MOUNTSPECIAL_ANIM`): MountSpecial (94) on its mount. Whether our
    /// own echo arrives depends on vmangos's broadcaster, so the app plays ours at send instead.
    MountSpecial { guid: u64 },
    /// Control of a unit granted or taken (`SMSG_CLIENT_CONTROL_UPDATE`). Taking it names us with
    /// `allow_move = false`, so "about me" and "may move" are separate questions. A grant needs
    /// `CMSG_SET_ACTIVE_MOVER`: vmangos drops every `MSG_MOVE_*` for an unconfirmed mover.
    ClientControl { mover: u64, allow_move: bool },
    /// A dropped packet: `unparseable` is false when no parse arm exists
    /// (`ServerPacket::Other`), true when its parser errored and the body was skipped.
    PacketDropped { opcode: u16, unparseable: bool },
    /// Where our corpse is (`MSG_CORPSE_QUERY`); `found == false` also comes unasked when it turns
    /// to bones. `display_map`/`position` are entrance-adjusted, `corpse_map` the real map.
    CorpseQuery {
        found: bool,
        display_map: i32,
        position: [f32; 3],
        corpse_map: u32,
        /// The transport's low guid, 0 for none; `position` is then transport-local.
        transport: u32,
    },
    /// The release graveyard (`SMSG_DEATH_RELEASE_LOC`); map -1 clears it.
    DeathReleaseLoc { map: i32, position: [f32; 3] },
    /// Drop the missiles in flight at this unit (`SMSG_PRE_RESURRECT`), sent at our release.
    PreResurrect { guid: u64 },
    /// A transport corpse's transport in the world (`SMSG_CORPSE_MAP_POSITION_QUERY_RESPONSE`).
    CorpseMapPosition { position: [f32; 3], facing: f32 },
    /// `SMSG_CORPSE_NOT_IN_INSTANCE`: the `ERR_CORPSE_IS_NOT_IN_INSTANCE` line.
    CorpseNotInInstance,
    /// Corpse reclaim delay (`SMSG_CORPSE_RECLAIM_DELAY`): 30 s, 60 or 120 s on repeated deaths.
    CorpseReclaimDelay { delay_ms: u32 },
    /// The 10% death durability loss (`SMSG_DURABILITY_DAMAGE_DEATH`, empty body): the red line.
    DurabilityDamageDeath,
    /// A resurrect offer (`SMSG_RESURRECT_REQUEST`), answered by `CMSG_RESURRECT_RESPONSE`.
    /// `name` is empty for a player caster; `sickness`/`has_timer` pick the popup variant.
    ResurrectRequest {
        caster: u64,
        name: String,
        sickness: bool,
        has_timer: bool,
    },
    /// The spirit healer's `CONFIRM_XP_LOSS` popup (`SMSG_SPIRIT_HEALER_CONFIRM`); accepting sends
    /// `CMSG_SPIRIT_HEALER_ACTIVATE` with `npc`.
    SpiritHealerConfirm { npc: u64 },
    /// Our collision height (`SMSG_MOVE_SET_COLLISION_HGT`). Ack with `counter`, our
    /// `MovementInfo` and the height.
    MoveSetCollisionHeight {
        guid: u64,
        counter: u32,
        height: f32,
    },
    /// A unit's collision height relayed (`MSG_MOVE_SET_COLLISION_HGT`), no ack: the active mover
    /// takes the height alone (`0x740833`), another unit with its pose (`0x74099f`).
    CollisionHeightChanged { guid: u64, height: f32 },
    /// `SMSG_FLIGHT_SPLINE_SYNC`: where along its cyclic path the server has the unit, `0..1`.
    FlightSplineSync { guid: u64, progress: f32 },
    /// Our root, water-walk, feather-fall, hover, can-fly or gravity changed. Ack with `counter`
    /// and our `MovementInfo`, or the server never applies it and observers never see it.
    MoveMode {
        guid: u64,
        counter: u32,
        mode: crate::messages::MoveMode,
        apply: bool,
    },
    /// Any unit's movement mode (the sixteen `SMSG_SPLINE_MOVE_*`), no ack; on vmangos, a unit the
    /// server drives. `apply` sets the mode's `MOVEMENTFLAGS` bit, and the reference then re-runs
    /// the unit's gait selector.
    SplineMoveMode {
        guid: u64,
        mode: crate::messages::SplineMode,
        apply: bool,
    },
    /// A knockback on our mover (`SMSG_MOVE_KNOCK_BACK`): a launch we fly ourselves, `zspeed`
    /// down-positive. Ack with `counter` and exactly this jump tail, or vmangos logs a cheat and
    /// observers never see it.
    KnockBack {
        guid: u64,
        counter: u32,
        launch: crate::messages::JumpInfo,
    },
    /// Someone invited us (`SMSG_GROUP_INVITE`); `can_accept` false means already grouped, no popup.
    GroupInvite { can_accept: bool, inviter: String },
    /// An invite we sent was declined (`SMSG_GROUP_DECLINE`).
    GroupDecline { name: String },
    /// The inviter withdrew our invite (`SMSG_GROUP_CANCEL`).
    GroupCancel { inviter: String },
    /// Too many group commands (`SMSG_GROUPACTION_THROTTLED`, empty body).
    GroupActionThrottled,
    /// We were removed from our group (`SMSG_GROUP_UNINVITE`, empty body), kicked or left.
    GroupUninvited,
    /// The group's leader changed (`SMSG_GROUP_SET_LEADER`).
    GroupLeaderChanged { name: String },
    /// The group disbanded outright (`SMSG_GROUP_DESTROYED`, empty body).
    GroupDestroyed,
    /// The full roster (`SMSG_GROUP_LIST`), without our own row; `loot` is `None` when alone.
    GroupList {
        group_type: u8,
        own_flags: u8,
        /// The unmodified header byte stored for the party (`0x6d8f83`).
        own_assignments: u8,
        /// Our own LFG role bits, as [`GroupMemberEntry::roles`].
        own_roles: u8,
        members: Vec<GroupMemberEntry>,
        leader: u64,
        loot: Option<GroupLootInfo>,
        /// Present with `loot`; the group's difficulties.
        difficulties: Option<GroupDifficulties>,
        /// Group-type bit `0x04`, `HasLFGRestrictions`.
        lfg_restricted: bool,
        /// Group-type bit `0x08`'s status byte, the party's LFG flags; 0 otherwise.
        lfg_status: u8,
        /// Group-type bit `0x08`'s dungeon slot, the party's LFG slot; 0 otherwise.
        lfg_slot: u32,
        /// Group-type bit `0x01`: a battleground's group.
        battleground: bool,
        /// The group's guid and the list's update counter, which tell a stale list apart.
        group_guid: u64,
        counter: u32,
    },
    /// The group outside the battleground (`SMSG_REAL_GROUP_UPDATE`): `0x2` in `flags` a raid.
    RealGroupUpdate { flags: u8, count: u32, leader: u64 },
    /// A group command's verdict (`SMSG_PARTY_COMMAND_RESULT`): a
    /// [`crate::messages::party_operation`] and a [`crate::messages::party_result`] code.
    PartyCommandResult {
        operation: u32,
        member: String,
        result: u32,
        /// The seconds an LFG boot result names, signed.
        value: i32,
    },
    /// A member's stats (`SMSG_PARTY_MEMBER_STATS`, or the asked-for `_FULL` form when `full`).
    PartyMemberStats {
        guid: u64,
        full: bool,
        info: Box<PartyMemberStatsInfo>,
    },
    /// Someone pinged the minimap (`MSG_MINIMAP_PING`): the group ping marker.
    MinimapPing { guid: u64, x: f32, y: f32 },
    /// Raid-target icons changed (`MSG_RAID_TARGET_UPDATE`, delta shape): who set them, then each
    /// icon and its target, 0 clearing it.
    RaidTargetSet { setter: u64, marks: Vec<(u8, u64)> },
    /// The set raid-target icons (`MSG_RAID_TARGET_UPDATE`, full-list shape).
    RaidTargetList { entries: Vec<(u8, u64)> },
    /// A ready check started (`MSG_RAID_READY_CHECK`), by `initiator`.
    ReadyCheckStarted { initiator: u64 },
    /// A member's ready-check answer (`MSG_RAID_READY_CHECK_CONFIRM`).
    ReadyCheckConfirm { guid: u64, ready: bool },
    /// The ready check closed (`MSG_RAID_READY_CHECK_FINISHED`).
    ReadyCheckFinished,
    /// Our ready check came too soon (`SMSG_RAID_READY_CHECK_ERROR`, empty body).
    ReadyCheckError,
    /// A leader silenced or restored our voice (`MSG_NOTIFY_PARTY_SQUELCH`).
    PartySquelch { silenced: bool },
    /// We silenced or restored a member's voice (`SMSG_ECHO_PARTY_SQUELCH`).
    EchoPartySquelch { guid: u64, silenced: bool },
    /// Our saved raid lockouts (`SMSG_RAID_INSTANCE_INFO`), replacing the list; empty is normal.
    RaidInstanceInfo {
        entries: Vec<crate::messages::RaidInstanceEntry>,
    },
    // ── Instance lockouts ─────────────────────────────────────────────────────────────────
    // Most become client-composed `CHAT_MSG_SYSTEM` lines and two feed `CanShowResetInstances()`;
    // the map name is never on the wire, only a `Map.dbc` id.
    /// A raid lockout's countdown, welcome or expiry (`SMSG_RAID_INSTANCE_MESSAGE`).
    RaidInstanceMessage {
        message: crate::messages::RaidInstanceMessage,
    },
    /// A boss slot or encounter objective change (`SMSG_UPDATE_INSTANCE_ENCOUNTER_UNIT`).
    EncounterUnit {
        update: crate::messages::EncounterUnitUpdate,
    },
    /// The instance lock clock (`SMSG_INSTANCE_LOCK_WARNING_QUERY`).
    InstanceLockWarning {
        warning: crate::messages::InstanceLockWarning,
    },
    /// A group member's instance reset failed (`SMSG_RESET_FAILED_NOTIFY`).
    ResetFailedNotify,
    /// We are now saved to this instance (`SMSG_INSTANCE_SAVE_CREATED`); the server sends `flag`
    /// 0, and 1 is the reference's debug wrapper.
    InstanceSaveCreated { flag: u32 },
    /// An instance reset took (`SMSG_INSTANCE_RESET`); `map` is a `Map.dbc` id.
    InstanceReset { map: u32 },
    /// An instance reset was refused (`SMSG_INSTANCE_RESET_FAILED`).
    InstanceResetFailed {
        failure: crate::messages::InstanceResetFailed,
    },
    /// The `Map.dbc` id of the dungeon we were last inside (`SMSG_UPDATE_LAST_INSTANCE`).
    UpdateLastInstance { map: u32 },
    /// Whether we hold any permanent bind (`SMSG_UPDATE_INSTANCE_OWNERSHIP`).
    UpdateInstanceOwnership { owns: bool },
    /// A duel challenge (`SMSG_DUEL_REQUESTED`), sent to both sides; `arbiter` is the flag object
    /// echoed on accept or cancel, and `challenger` is us when we asked.
    DuelRequested { arbiter: u64, challenger: u64 },
    /// We left the duel-flag bubble (`SMSG_DUEL_OUTOFBOUNDS`): the 10 s forfeit timer runs.
    DuelOutOfBounds,
    /// We are back inside the bubble (`SMSG_DUEL_INBOUNDS`); the forfeit timer is cleared.
    DuelInBounds,
    /// The duel ended (`SMSG_DUEL_COMPLETE`). `started` is false only when it never began.
    DuelComplete { started: bool },
    /// The duel's outcome line (`SMSG_DUEL_WINNER`), to all nearby; `fled` picks the retreat one.
    DuelWinner {
        fled: bool,
        winner: String,
        loser: String,
    },
    /// Start the duel countdown (`SMSG_DUEL_COUNTDOWN`), already in whole seconds.
    DuelCountdown { seconds: u32 },
    /// A dungeon difficulty for the player, the group or both (`MSG_SET_DUNGEON_DIFFICULTY`).
    DungeonDifficulty(DifficultySet),
    /// A raid difficulty for the player, the group or both (`MSG_SET_RAID_DIFFICULTY`).
    RaidDifficulty(DifficultySet),
    /// Stop targeting and focusing `guid` (`SMSG_BREAK_TARGET`).
    BreakTarget { guid: u64 },
    /// Another player's honor stats (`MSG_INSPECT_HONOR_STATS`); a refused ask gets no reply.
    InspectHonorStats(InspectHonorStats),
    /// One of another player's arena teams (`MSG_INSPECT_ARENA_TEAMS`).
    InspectArenaTeam(crate::messages::InspectArenaTeam),
    /// A kill paid out honor (`SMSG_PVP_CREDIT`); a dishonorable kill's `honor` is negative.
    PvpCredit(PvpCredit),
    /// A breath or fatigue bar started or restated (`SMSG_START_MIRROR_TIMER`): with no update
    /// opcode the server resends it on any change, so treat it as idempotent.
    MirrorTimerStart(MirrorTimerStart),
    /// Freeze or unfreeze a mirror timer (`SMSG_PAUSE_MIRROR_TIMER`). vmangos never sends it: the
    /// stock `MirrorTimer.lua` errors on one.
    MirrorTimerPause { kind: u32, paused: bool },
    /// A mirror timer is over (`SMSG_STOP_MIRROR_TIMER`): refilled, or its condition ended.
    MirrorTimerStop { kind: u32 },
    /// The contact lists (`SMSG_CONTACT_LIST`): each list its mask names, replaced whole; no names
    /// on the wire.
    ContactList(ContactList),
    /// A friend/ignore result (`SMSG_FRIEND_STATUS`): an add/remove ack or a friend's login or
    /// logout broadcast; the [`friend_result`](crate::messages::friend_result) code says which.
    FriendStatus(FriendStatusUpdate),
    /// The answer to our complaint (`SMSG_COMPLAIN_RESULT`).
    ComplaintResult(crate::messages::ComplaintResult),
    /// The complaint system's status (`SMSG_FEATURE_SYSTEM_STATUS`): 0 off, 2 on with auto-ignore.
    ComplaintStatus { status: u8 },
    /// A `/who` answer (`SMSG_WHO`): at most 49 rows, plus the true match total.
    WhoResults(WhoResults),
    /// A guild's name, ten rank names and tabard (`SMSG_GUILD_QUERY_RESPONSE`), cached by id.
    GuildQueryResponse(GuildQueryResponse),
    /// The whole guild (`SMSG_GUILD_ROSTER`), a complete snapshot that replaces what is held.
    GuildRoster(GuildRoster),
    /// Our rank's rights and bank rights (`MSG_GUILD_PERMISSIONS`).
    GuildPermissions(crate::messages::GuildPermissions),
    /// A guild event (`SMSG_GUILD_EVENT`): a [`guild_event`](crate::messages::guild_event) id and
    /// its display-text arguments; a guid rides only on sign-on/off.
    GuildEvent(GuildEventNotice),
    /// A guild verb's verdict (`SMSG_GUILD_COMMAND_RESULT`); its command tag tells result `0x08`'s
    /// two meanings apart ([`guild_command_error`](crate::messages::guild_command_error)).
    GuildCommandResult(GuildCommandResult),
    /// A guild invite (`SMSG_GUILD_INVITE`); `CMSG_GUILD_ACCEPT`/`_DECLINE` do not name it.
    GuildInvite { inviter: String, guild: String },
    /// The player we invited declined (`SMSG_GUILD_DECLINE`), sent to the inviter only.
    GuildDecline { name: String },
    /// The guild's founding date, member and account counts (`SMSG_GUILD_INFO`).
    GuildInfo(GuildInfo),
    /// The copper we may still withdraw from the guild bank today, -1 unlimited
    /// (`MSG_GUILD_BANK_MONEY_WITHDRAWN`).
    GuildBankWithdrawMoney { remaining: i32 },
    /// One guild bank tab's slots (`SMSG_GUILD_BANK_LIST`).
    GuildBankList(crate::messages::GuildBankList),
    /// One guild bank tab's log (`MSG_GUILD_BANK_LOG_QUERY`).
    GuildBankLog(crate::messages::GuildBankLog),
    /// One guild bank tab's text (`MSG_QUERY_GUILD_BANK_TEXT`).
    GuildBankText { tab: u8, text: String },
    /// A registrar's charter list (`SMSG_PETITION_SHOWLIST`), opening its window; one row in 1.12.
    PetitionShowList(PetitionShowList),
    /// A charter's signers (`SMSG_PETITION_SHOW_SIGNATURES`): our own ask or an offer to sign, told
    /// apart only by whether `owner` is us; name and requirement are in the petition query.
    PetitionShowSignatures(PetitionShowSignatures),
    /// A signature's verdict (`SMSG_PETITION_SIGN_RESULTS`); on success signer and owner each get
    /// a copy naming the signer, the same bytes.
    PetitionSignResults(PetitionSignResults),
    /// A petition's guild name and signature requirement (`SMSG_PETITION_QUERY_RESPONSE`).
    PetitionQueryResponse(PetitionQueryResponse),
    /// A turn-in's bare code (`SMSG_TURN_IN_PETITION_RESULTS`); a name collision sends only a
    /// [`Self::GuildCommandResult`].
    TurnInPetitionResults { result: u32 },
    /// Somebody declined our charter (`MSG_PETITION_DECLINE`), sent to the owner only.
    PetitionDeclined { player: u64 },
    /// A charter rename took (`MSG_PETITION_RENAME`); a rejected one is a guild command result.
    PetitionRenamed(PetitionRename),
    /// The taxi map (`SMSG_SHOWTAXINODES`); `nearest_node` is the flight master's own node.
    TaxiNodesShown {
        flightmaster: u64,
        nearest_node: u32,
        known_mask: TaxiMask,
    },
    /// Whether the flight master's nearest node is known (`SMSG_TAXINODE_STATUS`); also sent with
    /// [`Self::NewTaxiPath`] on a first visit (vmangos `SendLearnNewTaxiNode`).
    TaxiNodeStatus { guid: u64, known: bool },
    /// A flight request's verdict (`SMSG_ACTIVATETAXIREPLY`), a [`crate::messages::taxi_reply`]:
    /// 0 is OK; a refusal starts no flight and sends no mount or spline.
    ActivateTaxiReply { code: u32 },
    /// `SMSG_NEW_TAXI_PATH`, empty, sent with [`Self::TaxiNodeStatus`] on a first visit.
    NewTaxiPath,
    /// The inbox (`SMSG_MAIL_LIST_RESULT`), answering `CMSG_GET_MAIL_LIST`.
    MailList(MailList),
    /// A mail action's verdict (`SMSG_SEND_MAIL_RESULT`).
    SendMailResult(MailResult),
    /// One book page (`SMSG_PAGE_TEXT_QUERY_RESPONSE`), for items and `GAMEOBJECT_TYPE_TEXT`;
    /// `next_page_id == 0` ends it, and vmangos pushes the whole chain on the first query.
    PageText {
        page_id: u32,
        text: String,
        next_page_id: u32,
    },
    /// The server has no such page (`SMSG_PAGE_TEXT_QUERY_RESPONSE`, a top-bit id).
    PageTextMiss { page_id: u32 },
    /// A copied letter's text (`SMSG_ITEM_TEXT_QUERY_RESPONSE`), keyed by the letter item's guid.
    ItemText { item_guid: u64, text: String },
    /// A mail arrived (`SMSG_RECEIVED_MAIL`); `seconds` until it is delivered.
    ReceivedMail { seconds: f32 },
    /// `MSG_QUERY_NEXT_MAIL_TIME`'s reply: `0.0` unread mail, `-86400.0` none, and up to three of
    /// the senders; for `HasNewMail()` and `GetLatestThreeSenders()`.
    NextMailTime {
        seconds: f32,
        senders: Vec<MailSender>,
    },
    /// The server opened the mail window (`SMSG_SHOW_MAILBOX`), as an NPC mailbox's gossip does.
    ShowMailbox { mailbox: u64 },
    /// `MSG_AUCTION_HELLO`'s reply: an open house opens the auction window, a closed one fires
    /// `AUCTION_HOUSE_DISABLED`; `house_id` is the `AuctionHouse.dbc` row.
    AuctionHello {
        auctioneer: u64,
        house_id: u32,
        enabled: bool,
    },
    /// A sell, cancel or bid verdict (`SMSG_AUCTION_COMMAND_RESULT`); `error` selects `tail`.
    AuctionCommandResult {
        auction_id: u32,
        action: u32,
        error: u32,
        tail: AuctionCommandTail,
    },
    /// A Browse page (`SMSG_AUCTION_LIST_RESULT`).
    AuctionListResult(AuctionListPage),
    /// The Auctions tab page, our own listings (`SMSG_AUCTION_OWNER_LIST_RESULT`).
    AuctionOwnerListResult(AuctionListPage),
    /// The Bids tab page (`SMSG_AUCTION_BIDDER_LIST_RESULT`).
    AuctionBidderListResult(AuctionListPage),
    /// Sold auctions whose money is still in the mail (`SMSG_AUCTION_LIST_PENDING_SALES`).
    AuctionPendingSales { sales: Vec<AuctionPendingSale> },
    /// We won or were outbid (`SMSG_AUCTION_BIDDER_NOTIFICATION`); `bid_or_zero == 0` means won.
    AuctionBidderNotification(AuctionBidderNotification),
    /// Our auction sold or took a bid (`SMSG_AUCTION_OWNER_NOTIFICATION`); `bidder_guid` 0 is sold.
    AuctionOwnerNotification(AuctionOwnerNotification),
    /// The seller cancelled an auction we bid on (`SMSG_AUCTION_REMOVED_NOTIFICATION`).
    AuctionRemovedNotification {
        auction_id: u32,
        item_entry: u32,
        random_property_id: i32,
    },
    /// One step of the trade state machine (`SMSG_TRADE_STATUS`), refusals included.
    TradeStatus { status: TradeStatus },
    /// One trade side's items and gold (`SMSG_TRADE_STATUS_EXTENDED`), boxed at about 460 bytes.
    TradeStatusExtended { state: Box<TradeStatusExtended> },
    /// World states: `SMSG_INIT_WORLD_STATES` with its `(map, zone, area)` scope and the wire run
    /// verbatim, or `SMSG_UPDATE_WORLD_STATE` as one entry with no scope. The reference funnels
    /// both into one setter too.
    WorldStates {
        scope: Option<(u32, u32, u32)>,
        states: Vec<(u32, u32)>,
    },
    /// The player's phase mask (`SMSG_SET_PHASE_SHIFT`), which gates phased world-state rows.
    PhaseShift { mask: u32 },
}

impl SessionEventKind {
    /// Every kind, in declaration order.
    pub fn all() -> impl Iterator<Item = Self> {
        <Self as strum::IntoEnumIterator>::iter()
    }
}

/// The responses whose answers the reference keeps across sessions, its nine record caches built
/// with persistence on (`+0x45`, `0x9cb680`..`0x9cb920`) less the Warden modules and the item
/// names, which have no query here: the reader hands each one's body on as a
/// [`SessionEvent::QueryAnswer`].
pub const PERSISTED_RESPONSES: [u16; 8] = [
    crate::messages::opcode::SMSG_CREATURE_QUERY_RESPONSE,
    crate::messages::opcode::SMSG_GAMEOBJECT_QUERY_RESPONSE,
    crate::messages::opcode::SMSG_ITEM_NAME_QUERY_RESPONSE,
    crate::messages::opcode::SMSG_ITEM_QUERY_SINGLE_RESPONSE,
    crate::messages::opcode::SMSG_NPC_TEXT_UPDATE,
    crate::messages::opcode::SMSG_QUEST_QUERY_RESPONSE,
    crate::messages::opcode::SMSG_PAGE_TEXT_QUERY_RESPONSE,
    crate::messages::opcode::SMSG_ITEM_TEXT_QUERY_RESPONSE,
];

/// The result of polling the reader for the next packet's events.
pub enum Poll {
    /// A decoded packet; `events` is empty for an opcode parsed but not modelled. `tail` counts
    /// body bytes left unread, which shows a decoder shorter than the server's layout.
    Events {
        opcode: u16,
        events: Vec<SessionEvent>,
        tail: usize,
    },
    /// An unparseable packet, skipped to keep the stream aligned; `reason` has a hex preview.
    Skipped { opcode: u16, reason: String },
}

mod decode;
pub use decode::decode;
