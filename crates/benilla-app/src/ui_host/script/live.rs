//! The VM's live view of the client and the events a packet handler fires. 12340's verbs read the live object when called (`0x60f396`) and a handler fires its events once its changes apply (`0x520fe0`). [`LiveView`] is the [`LiveState`] over the `World` every call into Lua is lent: every system that calls into Lua is exclusive and lends the `World` ([`with_live_world`], [`lend_world`]), and a verb builds the view over it at the call ([`with_world_view`]). [`UiEvents`] is the queue a handler fires into, emptied into the VM once that handler's commands apply.

use benilla_assets::coords::bevy_to_wow;
use benilla_ui::script::{LiveState, ScriptValue, UiScript};
use bevy::ecs::system::{SystemParam, SystemState};
use bevy::prelude::*;

use crate::windows::bank::BankOpen;
use crate::windows::quest::QuestGiver;
use crate::windows::quest_log::rows::{QuestAsks, RebuildMarks};
use crate::windows::quest_log::QuestExpiries;

/// What the verbs read live, a system parameter so a VM system lends it with its own access. The
/// index is optional, so an app without the net plugin still lends a view that holds nobody.
#[derive(SystemParam)]
pub(crate) struct LiveView<'w, 's> {
    index: Option<Res<'w, benilla_session::net::GuidIndex>>,
    stores: Query<'w, 's, &'static benilla_session::net::ObjectStore>,
    control: Option<Res<'w, benilla_session::net::ControlFlag>>,
    self_guid: Option<Res<'w, benilla_session::net::SelfGuid>>,
    /// The far-sight bit's word (`[player+0x1858]`).
    combat_mode: Option<Res<'w, crate::spell::auto_combat::CombatModeFlags>>,
    sound_out: Option<NonSend<'w, crate::sound::SoundOutput>>,
    sound_drivers: Option<Res<'w, crate::sound::engine::OutputDrivers>>,
    death: crate::player::death::DeathView<'w, 's>,
    summon: crate::windows::summon::SummonView<'w>,
    battlefield: crate::windows::battlefield::BattlefieldView<'w, 's>,
    score: crate::windows::battlefield_score::ScoreView<'w>,
    arena: Option<Res<'w, crate::windows::arena::ArenaOpponents>>,
    cinematic: Option<Res<'w, crate::game_world::cinematic::Cinematic>>,
    honor: crate::windows::honor::HonorView<'w>,
    arena_teams: crate::windows::arena_team::ArenaTeamView<'w>,
    positions: crate::windows::battlefield_positions::PositionsView<'w, 's>,
    inspect: crate::windows::inspect::InspectLive<'w, 's>,
    quest: crate::windows::quest_watch::QuestView<'w, 's>,
    clock: Option<Res<'w, benilla_session::net::ServerWallClock>>,
    billing_time_rested: Option<Res<'w, benilla_session::net::BillingTimeRested>>,
    world_state_ui: crate::windows::world_state::WorldStateUiLive<'w>,
    item_range: crate::windows::quest_watch::ItemRangeLive<'w, 's>,
    quest_tooltip: crate::windows::quest_log::tooltip::QuestTooltipLive<'w, 's>,
    quest_rows: crate::windows::quest_log::rows::QuestRowLive<'w, 's>,
    net: Option<Res<'w, benilla_session::net::NetCommands>>,
    /// The played clock's seed (`0x6cf470`), the refund and trade windows' base.
    played: Option<Res<'w, benilla_session::net::PlayedClock>>,
    bank_prices: Option<Res<'w, crate::windows::bank::BankPrices>>,
    /// The achievement tables and lists, and the name cache the criteria and links read.
    achievements: crate::windows::achievement::AchievementLive<'w>,
    /// `CharTitles.dbc`, the title verbs' rows (`0x719900`).
    char_titles: Option<Res<'w, crate::windows::quest::rewards::QuestRewardTablesRes>>,
    /// The held objects and gt tables the sheet verbs read (`0x610300`).
    char_sheet: Option<crate::windows::char::CharLive<'w, 's>>,
    /// The trade's network cells (`0xca0b68`-`0xca0ff8`), the trade verbs' wire reads.
    trade_cells: Option<Res<'w, crate::windows::trade::TradeSession>>,
    item_tables: Option<Res<'w, crate::windows::items::feed::ItemTablesLive>>,
    /// The enchant catalog a bound item's trade stamp tests for a binding enchant (`0x708b40`).
    enchants: Option<Res<'w, crate::items::Enchants>>,
    /// The item cache, a refund ask's template test (`0x62d580`).
    items: Option<Res<'w, crate::items::Items>>,
    /// `ItemLimitCategory.dbc`, the carried-count check's category rows (`0x754e49`).
    limits: Option<Res<'w, crate::windows::trade::ItemLimitCategories>>,
    /// `TotemCategory.dbc`, the usable walk's tool leg (`0x80923a`).
    totem_categories: Option<Res<'w, crate::windows::totem::TotemCategories>>,
    /// `ItemSubClass.dbc`, the usable walk's ammo leg (`0x809540`).
    sub_classes: Option<Res<'w, crate::windows::items::ItemSubClasses>>,
    /// The item records' callbacks, which a verb's ask joins in turn with every subsystem's.
    record_waits: Option<NonSendMut<'w, crate::items::RecordWaits>>,
    /// The name records' callbacks, which a verb's ask joins in turn with every subsystem's.
    name_waits: Option<ResMut<'w, crate::units::names::NameWaits>>,
    /// The main-thread state a verb writes inside its call.
    pub(crate) lent: MainState<'w>,
    /// The cursor's mode cell (`[0xc26de8]`), which the cursor verbs write in their call.
    cursor: crate::ui_host::cursor::CursorLive<'w, 's>,
    /// The model files the panes name, whose load a `SetModel` starts in its call.
    pub(crate) model_files: crate::ui_host::models::ModelFilesLive<'w>,
    companions: crate::windows::companion::CompanionLive<'w, 's>,
    pets: crate::windows::pet_stats::PetView<'w>,
    possess: crate::windows::pet::possess::PossessLive<'w>,
    pub(crate) stable: crate::windows::stable::StableView<'w, 's>,
    pub(crate) cooldowns: Option<ResMut<'w, crate::spell::Cooldowns>>,
    pub(crate) pet_bar: Option<ResMut<'w, crate::windows::pet::PetBar>>,
    pub(crate) selection: Option<ResMut<'w, crate::target::Selection>>,
    /// The unit-token resolver's tables (`0x60abf0`), the target global apart: the selection's.
    units: crate::windows::unit::TokenView<'w, 's>,
    /// What the `Unit*` getters read of a resolved guid's object at the call (`0x60c1f0`).
    unit_live: crate::windows::unit::held::UnitLive<'w, 's>,
    /// The minimap's and the game clock's state, and the mask a verb loads in its call.
    minimap: crate::windows::minimap::MinimapLive<'w>,
    /// The primary window and monitor and the picked size, the video verbs' reads.
    display: crate::host::video::DisplayLive<'w, 's>,
    pub(crate) place: Option<ResMut<'w, crate::game_world::area::PlayerPlace>>,
    /// The player's cast state, which every loan owns: the pending cast (`0x805f30`), the queued
    /// on-swing strike, the auto-repeating spell (`0x7fe130`) and the ground-targeting cursor.
    pub(crate) cast: CastSlots<'w>,
    /// The spell book and the equipment sets.
    pub(crate) actions: Option<ResMut<'w, crate::windows::action::PlayerActions>>,
    /// The bar's slots, which every loan owns: the bar verbs write them in the call.
    pub(crate) slots: Option<ResMut<'w, crate::windows::action::ActionSlots>>,
    /// The item locks (`item+0x394` bit 0): a verb locks and unlocks in the call (`0x513740`, `0x513770`).
    pub(crate) pending: Option<ResMut<'w, crate::items::pending_item_ops::PendingItemOps>>,
    /// The tradeskill statics (`0xc235a0`-`0xc23604`): the list the verbs read and write, and the
    /// open line, the current and selected tests' trade arm (`[0xc235a4]`).
    pub(crate) trade: Option<ResMut<'w, crate::windows::tradeskill::TradeSkillOpen>>,
    /// What the tradeskill verbs read of the game at the call.
    trade_live: crate::windows::tradeskill::TradeSkillLive<'w, 's>,
    /// The usable caches (`0x53cf10`), which every loan owns: a verb's site refreshes them.
    pub(crate) usable: Option<ResMut<'w, crate::windows::action::usable_cache::UsableCaches>>,
    /// The macros' bound spells, a macro slot's spell (`0x5a89f0`), which an edit's parse writes.
    pub(crate) bound: Option<ResMut<'w, crate::windows::macros::MacroBoundSpells>>,
    /// The slash table a macro's `/cast` line is read against.
    macro_table: Option<Res<'w, crate::windows::chat::commands::SlashCommands>>,
    /// The usable walk's reads beside the player's own state (`0x80b5d0`).
    usable_world: crate::windows::action::usable_cache::UsableWorld<'w>,
    /// The bar's pages: the temporary bar's owners and the bonus offset.
    pages: Option<Res<'w, crate::windows::action::TempActionBar>>,
    /// The talent tables a talent link's rank reads.
    talents: Option<Res<'w, crate::windows::talent::Talents>>,
    /// The talent state the talent verbs read and write, and the pet reads they make.
    talent: crate::windows::talent::TalentLive<'w>,
    /// `GlyphProperties.dbc` and `GlyphSlot.dbc`, the glyph verbs' rows.
    glyphs: Option<Res<'w, crate::windows::glyph::Glyphs>>,
    /// The bind point and subclass names a spell tooltip reads.
    tooltip: crate::windows::tooltip::spell_view::TooltipTables<'w>,
    /// Our auto-attack lock (`[player+0xa20]`) and auras, the current-spell test's reads.
    engaged: Query<
        'w,
        's,
        (),
        (
            With<benilla_session::net::SelfPlayer>,
            With<crate::units::creature_anim::Engaged>,
        ),
    >,
    auras: Query<'w, 's, &'static crate::units::unit_auras::UnitAuras>,
    /// The units' aura tables and the roster records the aura verbs walk (`0x6147c0`).
    aura: crate::windows::aura::AuraLive<'w, 's>,
    /// The minimap's tracking spell (`0xbeba68`).
    tracking: Option<ResMut<'w, crate::units::unit_auras::TrackingSpell>>,
    /// The wire, for the sends a verb makes inside its call.
    commands: Option<Res<'w, benilla_session::net::NetCommands>>,
    /// The usability walk's other inputs, for `GetPetActionSlotUsable` (`0x5d5400`).
    walk: Option<crate::windows::pet::PetSlotWalk<'w, 's>>,
    /// The bar's pet, our seat and the pet's auras, for the bar's usability and active reads.
    pet_unit: Option<crate::windows::pet::PetUnit<'w, 's>>,
    /// The spell records, the cooldown query's category and global-cooldown legs.
    spells: Option<Res<'w, crate::windows::action::Spells>>,
    /// `SummonProperties.dbc`, the dismiss's no-dismiss row (`0x5d484c`).
    summons: Option<Res<'w, crate::spell::SummonSlots>>,
    /// Gameobject cache, for a summon created by a gameobject (`0x74d750`, `0xF110`) and
    /// `UnitCastingInfo`'s lock-cast open/close text (`0x611df0`).
    go_templates: Option<Res<'w, crate::game_world::go_templates::GameObjectTemplates>>,
    /// `Lock.dbc`, for `UnitCastingInfo`'s lock-cast text (`0x611df0`).
    locks: Option<Res<'w, crate::game_world::go_templates::Locks>>,
    /// The active mover (`[0xca1238]`), the dismiss's controlled-vehicle test (`0x5d4744`).
    mover:
        Query<'w, 's, &'static benilla_session::net::Guid, With<benilla_session::net::ActiveMover>>,
    /// `ChrClasses.dbc`, the pet book's token and the requirement state's class flags.
    classes: Option<Res<'w, crate::host::chr_classes::ChrClassTable>>,
    /// `ChrRaces.dbc`, the equip usability mask walk's race rows (`0x5e9250`).
    races: Option<Res<'w, crate::units::entities::CharCreate>>,
    /// The rune table, which only the handlers and the regen tick write.
    runes: Option<Res<'w, crate::windows::rune::Runes>>,
    /// The rune costs and cost modifiers the cooldown read's rune leg takes (`0x807c37`).
    rune_costs: Option<Res<'w, crate::windows::rune::RuneCosts>>,
    spell_mods: Option<Res<'w, crate::spell::SpellModifiers>>,
    /// `predictedHealth` and `predictedPower`, the usable walk's power leg's.
    cvars: Option<Res<'w, crate::host::cvars::Cvars>>,
    /// The player's book, which the book update builds (`0x53ca70`), and the rank chains.
    book: Option<Res<'w, crate::windows::spellbook::SpellBook>>,
    skill_lines: Option<Res<'w, crate::windows::spellbook::SkillLines>>,
    /// The client's skill list (`0xc22ae8`-`0xc22b18`), which the skill verbs read and write in their call.
    skills: Option<ResMut<'w, crate::windows::char::SkillInfo>>,
    /// The client's combat log (`0xadb974`), which the combat log verbs read and write in their call.
    combat_log: Option<ResMut<'w, crate::spell::combat_log::CombatLog>>,
    /// The totem table and the tool search's inputs.
    totems: crate::windows::totem::TotemLive<'w, 's>,
    /// The targeting cursor's unit and range checks, `SpellCanTargetUnit`'s (`0x804190`).
    bind: Option<crate::spell::targeting::BindChecks<'w, 's>>,
    /// The book update's school masks (`0x53cd48`), which the not-interruptible test reads.
    schools: Option<Res<'w, crate::windows::cast::InterruptSchools>>,
    /// Each unit's cast state on the unit, the in-flight test's started spell.
    casting: Query<'w, 's, &'static crate::units::creature_anim::Casting>,
    /// The requirement state's proficiency masks, standings and faction table.
    proficiencies: Option<Res<'w, benilla_session::net::Proficiencies>>,
    reputations: Option<Res<'w, benilla_session::net::Reputations>>,
    factions: Option<Res<'w, crate::target::Factions>>,
    /// The currency tables, the item cache and the bag icons.
    currency: crate::windows::currency::CurrencyLive<'w>,
    /// The bags' objects, item cache and catalogs, read at the call.
    containers: Option<crate::windows::items::ContainerLive<'w, 's>>,
    /// The innkeeper and talent master latches and their reach.
    talk: crate::windows::binder::TalkView<'w, 's>,
    /// The instance boot deadline and the healer poll's inputs.
    dialogs: crate::windows::dialog_verbs::DialogView<'w, 's>,
    /// `ItemSet.dbc`, the name cache and the bonuses' token inputs, read at the call.
    item_sets: Option<crate::windows::items::ItemSetLive<'w, 's>>,
    /// The item cache and the catalogs a record's names resolve through, read at the call.
    item_records: Option<crate::windows::items::ItemRecordLive<'w, 's>>,
    /// The caches a guild bank slot and log row resolve through at the call.
    guild_bank: Option<crate::windows::guild_bank::BankCatalogs<'w>>,
    /// The tabard designer's vendor, save latch and our guild's record.
    pub(crate) tabard: crate::windows::tabard::TabardView<'w, 's>,
    /// The barber shop, our body's dials and the catalogs its verbs read.
    barber: crate::windows::barber::BarberLive<'w, 's>,
    /// The gossip globals, the NPC's record and our coinage.
    gossip: crate::windows::gossip::GossipView<'w, 's>,
    /// The item-text reader's globals and what its draw reads.
    item_text: crate::windows::item_text::ItemTextLive<'w, 's>,
    /// The merchant globals and what its rows, costs and sends read.
    merchant: Option<crate::windows::merchant::MerchantLive<'w, 's>>,
    /// The loot window and what its rows, names and source read.
    loot: Option<crate::windows::loot::LootLive<'w, 's>>,
    /// The group loot rolls and what their verbs read.
    loot_rolls: Option<crate::windows::loot_roll::LootRollsLive<'w>>,
    /// The inbox, the arrival state and what a row resolves against.
    mail: Option<crate::windows::mail::MailLive<'w, 's>>,
    /// The auction house and what its rows resolve against and its sends go out on.
    auction: Option<crate::windows::auction::AuctionLive<'w, 's>>,
    /// The taxi map's globals and what its fares and activates read.
    taxi: Option<crate::windows::taxi::TaxiLive<'w, 's>>,
    /// The trainer window and what its gates, descriptions and buys read.
    trainer: Option<crate::windows::trainer::TrainerLive<'w, 's>>,
    /// The charter windows and what their walks and sends read.
    petition: Option<crate::windows::petition::PetitionLive<'w, 's>>,
    /// Every dressing-room pane's model and what a try-on reads.
    pub(crate) dressup: crate::windows::dressup::DressUpLive<'w, 's>,
    /// The channel records, the zone mask and the zone's channel catalog.
    chat_channels: Option<crate::windows::chat::ChannelLive<'w>>,
    /// The group state the party and raid verbs read (`0x52bd10`, `0x573690`).
    party: crate::windows::party::live::PartyLive<'w, 's>,
    /// The friend list, the `/who` answer and the name records their verbs read (`0x6b4130`).
    social: crate::windows::social::live::SocialLive<'w>,
    /// The lockout globals, the lock clock and the current map the instance verbs read.
    instance: crate::windows::instance::InstanceLive<'w>,
    /// The mirror-timer records (`0xbd0b80`).
    mirror: crate::windows::mirror::MirrorLive<'w>,
    /// The name cache the calendar's name reads look up at the call (`0x5b78d0`).
    names: Option<Res<'w, crate::units::names::NameCache>>,
    /// The dungeon finder's engine and the facts it reads (`0x552850`-`0x55d440`).
    lfg: crate::windows::lfg::LfgLive<'w, 's>,
    /// The guild state, our guild's record and the event log (`0x5ca380`'s table).
    guild: crate::windows::guild::live::GuildLive<'w, 's>,
    /// The GM ticket's ids, tables and survey answers.
    gm: crate::windows::gm_ticket::GmTicketLive<'w>,
    /// The UI clock, the message of the day, the level grant and the console.
    notices: crate::windows::notices::NoticesLive<'w>,
    /// The tutorial banks and the completed list.
    pub(crate) tutorials: crate::windows::tutorial::TutorialLive<'w>,
    /// The units' seats and vehicles, the active mover, the aim and the launch power.
    vehicles: crate::units::vehicle::VehicleLive<'w, 's>,
    /// The battlefield vehicle list.
    tracked: crate::units::vehicle::TrackedLive<'w, 's>,
    /// The world connection's counters and round trips, `GetNetStats`' (`0x6320d0`).
    ping: Option<Res<'w, benilla_session::net::PingShared>>,
    /// The world update's frame-time ring, `GetFramerate`'s (`0x77f440`).
    frame_times: Option<Res<'w, super::FrameTimeRing>>,
    /// The held units' threat lists and the bodies their range reads (`0x7374c0`).
    threat: crate::windows::threat::ThreatLive<'w, 's>,
    /// The player-side reads: the combo banks, the languages, the player tests and the asks.
    player_state: crate::windows::unit::player::PlayerStateLive<'w, 's>,
    /// Live directional speeds (`GetUnitSpeed`, `0x613290`) and remote movement pitch (`GetUnitPitch`, `0x613330`).
    movement_states: Query<'w, 's, &'static crate::units::creature_anim::MovementState>,
    remote_motion: Query<'w, 's, &'static crate::net::RemoteMotion>,
    /// The world map's reads at the call: our mover's position and map, the zone, area and WMO
    /// group the zone update's feedback wrote (`0xbd080c`, `0xbd0810`, `0x5204ef`), the held
    /// units' positions, the corpse and release points and the gossip directions point.
    player: Option<Res<'w, crate::player::Player>>,
    current_map: Option<Res<'w, benilla_world::world_map::CurrentMap>>,
    spell_difficulty: crate::windows::party::SpellDifficulty<'w>,
    zone_ids: Option<Res<'w, crate::game_world::area::ZoneIds>>,
    areas: Option<Res<'w, crate::game_world::area::AreaTableRes>>,
    unit_pose: Query<'w, 's, &'static Transform, With<benilla_session::net::NetEntity>>,
    death_net: Option<Res<'w, crate::player::death::DeathNet>>,
    poi_marker: Option<Res<'w, crate::game_world::poi_marker::PoiMarker>>,
}

impl benilla_ui::frames::items::ObjectLookup for LiveView<'_, '_> {
    fn object(&self, guid: u64) -> Option<&benilla_protocol::ObjectFields> {
        let &entity = self.index.as_ref()?.0.get(&guid)?;
        self.stores.get(entity).ok().map(|s| &s.0)
    }
}

/// The player's cast state: the pending cast (`0x805f30`), the queued on-swing strike, the
/// auto-repeating spell (`0x7fe130`) and the ground-targeting cursor.
#[derive(SystemParam)]
pub(crate) struct CastSlots<'w> {
    pub(crate) pending: Option<ResMut<'w, crate::spell::PendingCast>>,
    pub(crate) queued_melee: Option<ResMut<'w, crate::spell::QueuedMeleeSpell>>,
    pub(crate) auto_repeat: Option<ResMut<'w, crate::spell::AutoRepeatActive>>,
    pub(crate) targeting: Option<ResMut<'w, crate::spell::SpellTargeting>>,
    /// Each unit's running cast and channel and its not-interruptible bit (`+0xa34 & 8`).
    pub(crate) unit_casts: Option<ResMut<'w, crate::windows::cast::UnitCasts>>,
}

/// The main-thread state a verb writes inside its call, as 12340's verbs write the game's globals.
#[derive(SystemParam)]
pub(crate) struct MainState<'w> {
    pub(crate) signals: Option<NonSendMut<'w, UniqueSignals>>,
    pub(crate) asks: Option<NonSendMut<'w, QuestAsks>>,
    pub(crate) marks: Option<NonSendMut<'w, RebuildMarks>>,
    pub(crate) expiries: Option<NonSendMut<'w, QuestExpiries>>,
    pub(crate) giver: Option<NonSendMut<'w, QuestGiver>>,
    pub(crate) bank: Option<NonSendMut<'w, BankOpen>>,
    pub(crate) refunds: Option<NonSendMut<'w, crate::windows::socket::RefundRecords>>,
    pub(crate) guild_bank: Option<NonSendMut<'w, crate::windows::guild_bank::GuildBankState>>,
    pub(crate) spirit: Option<NonSendMut<'w, crate::windows::dialog_verbs::AreaSpiritHealer>>,
    /// The chat windows, whose chat log `LoggingChat` opens inside its call (`0x4fbcb1`).
    pub(crate) chat: Option<ResMut<'w, crate::windows::chat::ChatWindows>>,
    /// The combat log file `LoggingCombat` opens inside its call (`0x4fbcb1`).
    pub(crate) combat_log_file: Option<ResMut<'w, crate::windows::chat::logging::CombatLogFile>>,
    pub(crate) world_ui: Option<ResMut<'w, super::WorldUiShown>>,
    /// Our body's helm and cloak as `ShowHelm` and `ShowCloak` dress it in their call.
    pub(crate) worn: Option<ResMut<'w, crate::units::entities::LocalWornDisplay>>,
}

mod actions;

impl LiveView<'_, '_> {
    /// A held unit's fields: the verbs' unit lookup (`0x60c1f0`) asks for type mask 8 (`0x60c21e`).
    fn unit(&self, guid: u64) -> Option<&benilla_protocol::ObjectFields> {
        let &entity = self.index.as_ref()?.0.get(&guid)?;
        let fields = &self.stores.get(entity).ok()?.0;
        fields.is_unit().then_some(fields)
    }

    /// A streamed object's fields by guid, the object-manager lookup (`0x4d4db0`).
    fn object_fields(&self, guid: u64) -> Option<&benilla_protocol::ObjectFields> {
        let &entity = self.index.as_ref()?.0.get(&guid)?;
        Some(&self.stores.get(entity).ok()?.0)
    }

    /// Our player object's fields (`0x4d3790` then the type-mask lookup): `Some(None)` with none,
    /// `None` with no object index to read.
    fn active_fields(&self) -> Option<Option<&benilla_protocol::ObjectFields>> {
        self.index.as_ref()?;
        let me = self.self_guid.as_ref().and_then(|g| g.0);
        Some(
            me.and_then(|g| self.unit(g)).filter(|f| {
                f.object_type() == Some(benilla_protocol::messages::ObjectType::Player)
            }),
        )
    }

    /// A held player's entity, the object lookup with the player type mask (`0x54c3e7`).
    fn player_entity(&self, guid: u64) -> Option<Entity> {
        let &entity = self.index.as_ref()?.0.get(&guid)?;
        let fields = &self.stores.get(entity).ok()?.0;
        (fields.object_type() == Some(benilla_protocol::messages::ObjectType::Player))
            .then_some(entity)
    }

    /// [`LiveState::pet_spell_known_or_higher`]'s read, `None` where a part is missing.
    fn pet_spell_known(&self, spell_id: u32) -> Option<bool> {
        self.talent_unit(false)?;
        let pet = self.unit(self.talent_unit(true)?)?;
        let words = &self.pet_bar.as_deref()?.spells.spells;
        let catalog = &self.spells.as_deref()?.catalog;
        let known = |s: u32| {
            words.iter().any(|w| w.action() == s) && catalog.get(s).is_some_and(|d| d.in_pet_book())
        };
        if known(spell_id) {
            return Some(true);
        }
        let lines = &self.skill_lines.as_deref()?.catalog;
        let record = pet
            .object_entry()
            .filter(|&e| e != 0)
            .and_then(|e| self.talent.names.as_ref()?.creature_record(e));
        Some(match record {
            Some(r) => self
                .talent
                .families
                .as_ref()?
                .families
                .get(r.pet_family)
                .is_some_and(|f| lines.pet_higher_rank_known(spell_id, f.skill_lines, known)),
            None => {
                lines.higher_rank_known_by(spell_id, pet.unit_race()?, pet.unit_class()?, known)
            }
        })
    }

    /// The talent target set (`0x5c9f70`) to `guid`, its class's tabs when it is a held player.
    fn set_talent_target(&mut self, guid: u64) {
        let class = (guid != 0).then(|| self.player_class(guid)).flatten();
        let catalog = self.talents.as_deref().map(|t| t.catalog.clone());
        let Some(state) = self.talent.state.as_deref_mut() else {
            return;
        };
        crate::windows::talent::set_inspect_target(
            &mut state.0,
            guid,
            class,
            catalog.as_deref(),
            self.spells.as_deref(),
        );
    }

    /// A held player's `(race, class)`, the talent target's lookup with the player type mask (`0x5c9f8f`).
    fn player_class(&self, guid: u64) -> Option<(u8, u8)> {
        let fields = &self.stores.get(self.player_entity(guid)?).ok()?.0;
        Some((fields.unit_race()?, fields.unit_class()?))
    }

    /// Our player object and its auras, `None` without it: the active player's guid looked up with
    /// the player mask (`0x4d3790`, `0x4d4db0`), so our create's own init finds it (`0x6e8378`).
    fn player_me(&self) -> Option<crate::windows::unit::player::Me<'_>> {
        let (entity, store) = self.me()?;
        Some(crate::windows::unit::player::Me {
            store,
            auras: self.auras.get(entity).ok(),
        })
    }

    /// Our player's entity and store.
    fn me(&self) -> Option<(Entity, &benilla_session::net::ObjectStore)> {
        let entity = self.player_entity(self.self_guid.as_ref()?.0?)?;
        Some((entity, self.stores.get(entity).ok()?))
    }

    /// The lent state a bag read takes.
    fn container_lent(&self) -> crate::windows::items::ContainerLent<'_> {
        crate::windows::items::ContainerLent {
            cooldowns: self.cooldowns.as_deref(),
            pending: self.pending.as_deref(),
            petitions: self.petition.as_ref().map(|p| p.records()),
            banker: self
                .lent
                .bank
                .as_deref()
                .is_some_and(|b| b.banker.is_some()),
        }
    }

    /// The power cost's live inputs at the call (`0x8012f0`).
    pub(crate) fn cost_ctx(&self) -> crate::spell::usable::PowerCostCtx<'_> {
        crate::spell::usable::PowerCostCtx {
            player: self.me().map(|(_, s)| s),
            slots: self.slots.as_deref(),
            bound: self.bound.as_deref(),
            pet_bar: self.pet_bar.as_deref(),
            catalog: self.spells.as_deref().map(|s| &s.catalog),
            skill_lines: self.skill_lines.as_deref().map(|l| &*l.catalog),
            items: self.items.as_deref(),
        }
    }

    /// A held player's PvP side (`0x54d074`).
    fn player_side(&self, guid: u64) -> Option<i8> {
        let entity = self.player_entity(guid)?;
        let race = self.stores.get(entity).ok()?.0.unit_race()?;
        Some(crate::windows::unit::race_pvp_team(race))
    }
}

/// The spell answers' reads at the call: our player and pet off the object stores, the cast state
/// off the lent slots.
impl crate::windows::spell_info::CallReads for LiveView<'_, '_> {
    fn spell_usable(&self, spell_id: u32, pet: bool) -> Option<(bool, bool)> {
        self.usable_reads(|r| r.spell_usable(spell_id, pet).pair())
    }

    fn caster(&self, pet: bool) -> Option<crate::windows::spell_info::Caster<'_>> {
        let entity = if pet {
            let guid = self.pet_bar.as_deref()?.spells.pet_guid;
            *self.index.as_ref()?.0.get(&guid).filter(|_| guid != 0)?
        } else {
            self.me()?.0
        };
        let store = self.stores.get(entity).ok()?;
        let (unit, pos) = self.item_range.facts().at(entity)?;
        Some(crate::windows::spell_info::Caster {
            guid: store.0.object_guid()?,
            pos,
            store,
            unit,
        })
    }

    fn mods(&self) -> Option<&crate::spell::SpellModifiers> {
        self.spell_mods.as_deref()
    }

    fn weapon_icon(&self, ranged: bool) -> Option<String> {
        let (containers, (_, me)) = (self.containers.as_ref()?, self.me()?);
        if ranged {
            containers.ranged_texture(me)
        } else {
            Some(containers.attack_texture(me, &self.spells.as_deref()?.forms))
        }
    }

    fn cast_now(&self) -> crate::windows::spell_info::CastNow<'_> {
        let mut now = crate::windows::spell_info::CastNow::none();
        let me = self.me();
        let store = me.map(|(_, s)| s);
        if let (Some(pending), Some(melee)) = (
            self.cast.pending.as_deref(),
            self.cast.queued_melee.as_deref(),
        ) {
            let casting = me.and_then(|(e, _)| self.casting.get(e).ok());
            now.pending = crate::windows::spell_info::pending_spells(pending, melee, casting);
            now.items = pending.records().iter().filter_map(|r| r.item).collect();
        }
        now.auto_repeat = self.cast.auto_repeat.as_deref().and_then(|a| a.0);
        now.auto_ranged = self.cast.auto_repeat.as_deref().and_then(|a| a.1);
        now.attacking = !self.engaged.is_empty();
        now.trade_line = self.trade.as_deref().and_then(|t| t.line());
        now.race_class = crate::spell::race_class(store);
        now.unit = self.companions.active_unit();
        now.guid = store.and_then(|s| s.0.object_guid()).unwrap_or(0);
        if let Some(actions) = self.actions.as_deref() {
            now.known = &actions.spells;
        }
        if let Some(summons) = self.summons.as_deref() {
            now.summons = &summons.0;
        }
        now
    }

    fn unit_facts(&self, guid: u64) -> Option<crate::spell::RangeFacts> {
        self.item_range.facts().facts(guid)
    }

    fn link_line(&self, spell_id: u32) -> Option<u32> {
        self.trade_live.link_line(spell_id)
    }

    fn cast_time_state(&self, is_pet: bool) -> (f32, u32, u32) {
        let Some((_, player)) = self.me() else {
            return (1.0, 0, 0);
        };
        let lookup = |guid: u64| self.object_fields(guid);
        let (attack, delay) =
            crate::spell::ranged_cast_facts(Some(&player.0), &lookup, self.items.as_deref());
        let speed = crate::spell::haste_cast_speed(Some(&player.0), &lookup, is_pet);
        (speed, attack, delay)
    }

    fn items(&self) -> Option<&crate::items::Items> {
        self.items.as_deref()
    }

    fn cost_ctx(&self) -> crate::spell::usable::PowerCostCtx<'_> {
        LiveView::cost_ctx(self)
    }
}

impl LiveState for LiveView<'_, '_> {
    fn unit_flags(&self, guid: u64) -> Option<u32> {
        self.unit(guid).map(|f| f.unit_flags())
    }

    fn unit_health(&self, guid: u64) -> Option<u32> {
        self.unit(guid).map(|f| f.unit_health().unwrap_or(0))
    }

    fn unit_dynamic_flags(&self, guid: u64) -> Option<u32> {
        self.unit(guid).map(|f| f.unit_dynamic_flags())
    }

    /// The type mask's player bit first, as `UnitIsGhost` tests it (`0x60f5fe`).
    fn player_flags(&self, guid: u64) -> Option<u32> {
        self.unit(guid)
            .filter(|f| f.object_type() == Some(benilla_protocol::messages::ObjectType::Player))
            .map(|f| f.player_flags())
    }

    fn unit_speed(&self, guid: u64) -> Option<f32> {
        let &entity = self.index.as_ref()?.0.get(&guid)?;
        let store = self.stores.get(entity).ok()?;
        if store.0.type_mask() & 0x8 == 0 {
            return None;
        }
        if let Ok(m) = self.movement_states.get(entity) {
            return Some(m.speed);
        }
        if let Ok(r) = self.remote_motion.get(entity) {
            return Some(r.speed);
        }
        Some(0.0)
    }

    fn unit_model(&self, guid: u64) -> Option<benilla_ui::script::UnitModel> {
        self.unit_live.pane_model(guid)
    }

    fn unit_pitch(&self, guid: u64) -> Option<f32> {
        let &entity = self.index.as_ref()?.0.get(&guid)?;
        let store = self.stores.get(entity).ok()?;
        if store.0.type_mask() & 0x8 == 0 {
            return None;
        }
        if self.self_guid.as_deref().and_then(|g| g.0) == Some(guid) {
            return Some(self.player_state.mover_pitch());
        }
        if let Ok(r) = self.remote_motion.get(entity) {
            return Some(r.pitch);
        }
        Some(0.0)
    }

    fn active_player(&self) -> Option<u64> {
        self.self_guid.as_ref()?.0
    }

    /// Read off our object at the call (`0x60ea60`, `0x60eae0`).
    fn player_xp(&self) -> Option<Option<(u32, u32)>> {
        Some(self.active_fields()?.map(|f| {
            (
                f.player_xp().unwrap_or(0),
                f.player_next_level_xp().unwrap_or(0),
            )
        }))
    }

    /// Read off our object at the call (`0x51b8b0`, `0x51b960`).
    fn player_rest(&self) -> Option<Option<(u8, u32)>> {
        Some(self.active_fields()?.map(|f| {
            (
                f.player_rest_state().unwrap_or(0),
                f.player_rest_state_experience().unwrap_or(0),
            )
        }))
    }

    fn active_player_flags(&self) -> Option<Option<u32>> {
        Some(self.active_fields()?.map(|f| f.player_flags()))
    }

    fn billing_time_rested(&self) -> Option<u32> {
        self.billing_time_rested.as_ref().map(|b| b.0)
    }

    /// Read off our object at the call (`0x5a8790`).
    fn action_bar_toggles(&self) -> Option<Option<u8>> {
        Some(
            self.active_fields()?
                .map(|f| f.player_action_bar_toggles().unwrap_or(0)),
        )
    }

    fn unit_pair_can(&self, actor: u64, target: u64, assist: bool) -> Option<bool> {
        self.unit_live.pair_can(actor, target, assist)
    }

    fn unit_state(&self, guid: u64) -> Option<Option<benilla_ui::script::UnitState>> {
        self.unit_live.state(guid)
    }

    fn unit_in_my_guild(
        &self,
        arg: &str,
        resolved_token: Result<Option<u64>, ()>,
    ) -> Option<benilla_ui::script::GuildCheckLive> {
        self.unit_live.unit_in_my_guild(arg, resolved_token)
    }

    fn unit_name(&self, guid: u64) -> Option<Option<String>> {
        self.unit_live.name(guid)
    }

    fn player_realm(&self, guid: u64) -> Option<String> {
        self.names
            .as_deref()?
            .player_realm(guid)
            .map(str::to_string)
    }

    fn unit_guild(&self, guid: u64) -> Option<Option<benilla_ui::script::UnitGuild>> {
        self.unit_live.guild(guid)
    }

    /// The player bit of the type mask (`0x621424`), then the guild id (`0x62142d`).
    fn tooltip_unit_guild(&mut self, guid: u64, tooltip: u32) -> Option<Option<String>> {
        self.index.as_ref()?;
        let guild_id = match self.unit(guid) {
            Some(f) if f.object_type() == Some(benilla_protocol::messages::ObjectType::Player) => {
                f.player_guild_id()
            }
            _ => return Some(None),
        };
        self.guild.tooltip_guild(guild_id, tooltip)
    }

    fn tooltip_owner_line(&self, guid: u64) -> Option<(i32, Option<String>)> {
        let names = self.names.as_deref()?;
        let store = |g: u64| {
            let &entity = self.index.as_ref()?.0.get(&g)?;
            self.stores.get(entity).ok().filter(|s| s.0.is_unit())
        };
        let held_auras = |g: u64| {
            let &entity = self.index.as_ref()?.0.get(&g)?;
            self.auras.get(entity).ok()
        };
        let (line, who) = crate::units::nameplates::unit_owner_line(
            store(guid)?,
            store,
            held_auras,
            self.spells.as_deref(),
            self.summons.as_deref(),
            names,
            self.go_templates.as_deref(),
            self.commands.as_deref(),
        )?;
        Some((line.title, who.text_or_none()))
    }

    fn tooltip_beast_lore(&self, guid: u64) -> Option<benilla_ui::script::BeastLore> {
        let fields = self.unit(guid)?;
        let record = fields
            .object_entry()
            .and_then(|e| self.names.as_deref()?.creature_record(e));
        Some(self.pets.beast_lore(
            fields,
            record,
            self.skill_lines.as_deref().map(|l| &*l.catalog),
            self.spells.as_deref().map(|s| &s.catalog),
        ))
    }

    fn unit_reach(&self, guid: u64) -> Option<Option<benilla_ui::script::UnitReach>> {
        self.unit_live.reach(guid)
    }

    fn carry_refusal(&self, item_id: u32, count: u32) -> Option<benilla_ui::script::CarryRefusal> {
        use benilla_ui::frames::items::ObjectLookup;
        let items = self.items.as_deref()?;
        let record = items.template_cached(item_id)?;
        let store = self.object(self.active_player()?)?;
        let limits = self.limits.as_deref().map(|l| &l.0);
        crate::windows::items::carry_refusal(store, self, items, limits, item_id, record, count)
    }

    /// An app without the net plugin boots in control.
    fn has_control(&self) -> bool {
        self.control.as_ref().is_none_or(|c| c.0)
    }

    fn game_time(&self) -> Option<(i32, i32)> {
        self.minimap.game_time()
    }

    fn game_clock(&self) -> Option<benilla_ui::script::WowTime> {
        self.minimap.game_clock()
    }

    fn camera_target_facing(&self) -> Option<f32> {
        self.minimap.camera_target_facing(self.barber.camera_yaw())
    }

    fn minimap_inside(&self) -> bool {
        self.minimap.inside()
    }

    fn minimap_has_mask(&self) -> bool {
        self.minimap.has_mask()
    }

    fn minimap_zoom(&self) -> Option<[u8; 2]> {
        self.minimap.zoom()
    }

    fn set_minimap_zoom(&mut self, inside: bool, index: u8) {
        self.minimap.set_zoom(inside, index);
    }

    fn player_world_xy(&self) -> Option<(f32, f32)> {
        self.minimap.player_world_xy()
    }

    /// `0x5444f0`: a held player object's position on the current map (`0x6ceaf0`), else the
    /// group record's zone's map (`AreaTable`'s map id) and `i16` position at height 0, skipped
    /// with status bit `0x20` (`0x544575`).
    fn world_map_unit_position(&self, guid: u64) -> Option<benilla_ui::script::WorldMapPoint> {
        use benilla_ui::script::WorldMapPoint;
        if let Some(entity) = self.player_entity(guid) {
            let map = self.current_map.as_deref()?.0;
            // The held object's own position at the call (`0x544525` -> `0x54453c`): our mover's
            // live pose, else the body's mirrored pose, else the object's local transform.
            let wow = if self.active_player() == Some(guid) {
                bevy_to_wow(self.player.as_deref()?.pos)
            } else if let Ok(rm) = self.remote_motion.get(entity) {
                rm.wow_pos
            } else {
                bevy_to_wow(self.unit_pose.get(entity).ok()?.translation)
            };
            return Some(WorldMapPoint {
                map,
                x: wow[0],
                y: wow[1],
                z: wow[2],
            });
        }
        let state = self.party.stats(guid)?;
        if state.status.unwrap_or(0) & 0x20 != 0 {
            return None;
        }
        let area = self
            .areas
            .as_deref()?
            .0
            .get(u32::from(state.zone.unwrap_or(0)))?;
        let (x, y) = state.position.unwrap_or((0, 0));
        Some(WorldMapPoint {
            map: area.map_id,
            x: f32::from(x),
            y: f32::from(y),
            z: 0.0,
        })
    }

    fn world_map_player(&self) -> Option<benilla_ui::script::WorldMapPlayer> {
        use benilla_ui::script::{WorldMapPlayer, WorldMapPoint};
        if !self.active_player_held() {
            return None;
        }
        let player = self.player.as_deref()?;
        let map = self.current_map.as_deref()?.0;
        let wow = bevy_to_wow(player.pos);
        Some(WorldMapPlayer {
            pos: WorldMapPoint {
                map,
                x: wow[0],
                y: wow[1],
                z: wow[2],
            },
            zone: self.zone_ids.as_deref().map_or(0, |z| z.zone),
            wmo_group: self.world_map_wmo_group(),
        })
    }

    fn world_map_wmo_group(&self) -> u32 {
        self.zone_ids.as_deref().map_or(0, |z| z.wmo_group)
    }

    fn world_map_explored_words(&self) -> Option<Vec<u32>> {
        let entity = self.player_entity(self.active_player()?)?;
        let store = self.stores.get(entity).ok()?;
        Some(crate::windows::world_map::explored_words(store))
    }

    fn world_map_corpse(&self) -> Option<benilla_ui::script::WorldMapPoint> {
        let cp = self.death_net.as_deref()?.corpse?;
        Some(benilla_ui::script::WorldMapPoint {
            map: u32::try_from(cp.display_map).unwrap_or(u32::MAX),
            x: cp.position[0],
            y: cp.position[1],
            z: cp.position[2],
        })
    }

    fn world_map_release(&self) -> Option<benilla_ui::script::WorldMapPoint> {
        let r = self.death_net.as_deref()?.release?;
        Some(benilla_ui::script::WorldMapPoint {
            map: r.map,
            x: r.position[0],
            y: r.position[1],
            z: r.position[2],
        })
    }

    fn world_map_gossip_poi(&self) -> Option<benilla_ui::script::WorldMapPoiView> {
        self.poi_marker
            .as_deref()?
            .poi
            .as_ref()
            .map(crate::windows::world_map::marker_view)
    }

    fn world_map_arrow_facing(&self) -> Option<f32> {
        self.minimap
            .camera_target_object_facing(self.active_player_held())
    }

    fn minimap_ping_point(&self) -> (f32, f32) {
        self.minimap.ping_point()
    }

    fn set_minimap_ping_point(&mut self, point: (f32, f32)) {
        self.minimap.set_ping_point(point);
    }

    fn minimap_ping_send(&mut self, x: f32, y: f32) {
        if let Some(net) = self.net.as_ref() {
            let _ = net
                .0
                .send(benilla_session::net::ClientCommand::MinimapPing { x, y });
        }
    }

    fn set_minimap_mask(&mut self, path: &str) -> bool {
        self.minimap.set_mask(path)
    }

    fn set_minimap_blips(&mut self, path: &str) {
        self.minimap.set_blips(path);
    }

    fn gm_ticket_categories(&self) -> Vec<(u32, String)> {
        self.gm.categories()
    }

    fn gm_survey_tables(&self) -> Option<&benilla_ui::script::SurveyTables> {
        self.gm.survey()
    }

    fn gm_survey_answers(&mut self) -> Option<&mut benilla_ui::script::SurveyAnswers> {
        self.gm.answers()
    }

    fn gm_survey_submit(&mut self) -> Option<benilla_ui::script::SurveySubmission> {
        self.gm.submit()
    }

    fn gm_ticket_send(
        &mut self,
        intent: benilla_ui::script::GmTicketIntent,
    ) -> Option<&'static str> {
        self.gm.send(intent, self.net.as_deref()?)
    }

    fn ui_time_now(&self) -> Option<i32> {
        self.notices.ui_time_now()
    }

    fn kb_motd(&self) -> Option<String> {
        self.notices.motd()
    }

    fn answer_level_grant(&mut self, accept: bool) {
        self.notices.answer_level_grant(accept, self.net.as_deref());
    }

    fn grant_level_send(&mut self, guid: u64) {
        if let Some(net) = self.net.as_deref() {
            let _ = net
                .0
                .send(benilla_session::net::ClientCommand::GrantLevel { friend: guid });
        }
    }

    fn refer_a_friend_name(&mut self, code: u8, guid: u64) -> Option<String> {
        self.notices.refusal_name(
            code,
            guid,
            self.names.as_deref(),
            self.name_waits.as_deref_mut(),
            self.net.as_deref(),
        )
    }

    fn report_pvp_afk_send(&mut self, guid: u64) {
        if let Some(net) = self.net.as_deref() {
            let _ = net
                .0
                .send(benilla_session::net::ClientCommand::ReportPvpAfk { guid });
        }
    }

    fn console_print(&mut self, text: String) {
        self.notices.console_print(text);
    }

    fn cursor_write(&mut self, write: benilla_ui::script::CursorWrite) -> Option<bool> {
        let targeting = self.cast.targeting.as_deref().is_some_and(|t| t.active());
        self.cursor.write(write, targeting)
    }

    fn cursor_payload_changed(&mut self, icon: Option<String>) {
        self.cursor.payload_changed(icon);
    }

    fn model_file(&mut self, key: &str) -> Option<Option<benilla_ui::widget::ModelFileFacts>> {
        self.model_files.ask(key)
    }

    fn tutorial_trigger(&mut self, id: u32) -> bool {
        self.tutorials.trigger_head(id, self.net.as_deref())
    }

    fn tutorial_shown(&mut self, id: u32) {
        self.tutorials.set_shown(id);
    }

    fn tutorial_flag(&mut self, id: u32) {
        self.tutorials.flag(id, self.net.as_deref());
    }

    fn tutorials_clear(&mut self, reset: bool) {
        self.tutorials.clear(reset, self.net.as_deref());
    }

    fn tutorial_flagged(&self, id: u32) -> bool {
        self.tutorials.flagged(id)
    }

    fn tutorials_any_shown(&self) -> bool {
        self.tutorials.any_shown()
    }

    fn tutorials_completed(&self) -> Vec<u32> {
        self.tutorials.completed()
    }

    fn current_map_record(&self) -> Option<benilla_ui::script::MapRecordView> {
        self.instance.current_map_record()
    }

    fn map_record(&self, map: i32) -> Option<benilla_ui::script::MapRecordView> {
        self.instance.map_record(map)
    }

    fn can_show_reset_instances(&self) -> bool {
        self.instance.can_show_reset_instances()
    }

    fn instance_lock(&self) -> benilla_ui::script::InstanceLock {
        self.instance.lock()
    }

    fn reset_instances_send(&mut self) {
        if let Some(net) = self.net.as_ref() {
            let _ = net
                .0
                .send(benilla_session::net::ClientCommand::ResetInstances);
        }
    }

    fn instance_lock_response_send(&mut self, accept: bool) {
        if let Some(net) = self.net.as_ref() {
            let _ = net
                .0
                .send(benilla_session::net::ClientCommand::InstanceLockResponse { accept });
        }
    }

    fn screen_modes(
        &self,
    ) -> Option<(
        Vec<benilla_ui::script::ScreenMode>,
        Option<benilla_ui::script::ScreenResolution>,
    )> {
        self.display.screen_modes()
    }

    fn taxi_benchmark_send(&mut self, on: bool) {
        if let Some(net) = self.net.as_ref() {
            let _ = net
                .0
                .send(benilla_session::net::ClientCommand::SetTaxiBenchmarkMode { on });
        }
    }

    fn verb_send(&mut self, send: benilla_ui::script::VerbSend) -> bool {
        use benilla_session::net::ClientCommand as C;
        use benilla_ui::script::VerbSend as V;
        if let Some(net) = self.net.as_ref() {
            let _ = net.0.send(match send {
                V::TogglePvp => C::TogglePvp,
                V::SetPvp(state) => C::SetPvp { state },
                V::ShowingHelm(show) => C::ShowingHelm { show },
                V::ShowingCloak(show) => C::ShowingCloak { show },
                V::ActionBarToggles(toggles) => C::SetActionBarToggles { toggles },
                // `MSG_RANDOM_ROLL` (`0x5166bb`) and the empty `CMSG_OPENING_CINEMATIC` (`0x516727`).
                V::RandomRoll { min, max } => C::RandomRoll { min, max },
                V::OpeningCinematic => C::OpeningCinematic,
                V::AllowLowLevelRaid(allow) => C::SetAllowLowLevelRaid { allow },
            });
        }
        true
    }

    fn set_world_ui(&mut self, shown: bool) {
        if let Some(flag) = self.lent.world_ui.as_mut() {
            flag.0 = shown;
        }
    }

    /// Kept against our `PLAYER_FLAGS` bit at the call, which the server's answer moves; a show
    /// asks for the item's record.
    fn dress_worn(&mut self, cloak: bool, show: bool) {
        let Some((guid, flags)) = self
            .self_guid
            .as_ref()
            .and_then(|g| g.0)
            .and_then(|g| Some((g, LiveState::player_flags(self, g)?)))
        else {
            return;
        };
        // Showing looks the helm or cloak up first, asking on a miss, whatever the bit and the
        // form gate (`0x6e0e1a`, `0x6e0f10`): a repeat call while shown asks too.
        if show {
            let slot = if cloak { 14 } else { 0 };
            let entry = self
                .unit(guid)
                .and_then(|f| f.player_visible_item_entry(slot))
                .unwrap_or(0);
            let cache = self.items.as_deref().zip(self.net.as_deref());
            if let Some((items, net)) = cache.filter(|_| entry != 0) {
                let _ = items.held(entry, net);
            }
        }
        let Some(worn) = self.lent.worn.as_mut() else {
            return;
        };
        if worn.guid != guid {
            **worn = crate::units::entities::LocalWornDisplay {
                guid,
                ..Default::default()
            };
        }
        let (bit, slot) = if cloak {
            (0x800, &mut worn.cloak)
        } else {
            (0x400, &mut worn.helm)
        };
        *slot = Some((show, flags & bit != 0));
    }

    fn mirror_timer(&self, index: usize) -> Option<benilla_ui::script::MirrorTimer> {
        self.mirror.timer(index)
    }

    /// The engine's device cache, `None` with no engine (`0x879290`, `0x8792b0`).
    fn sound_output_drivers(&self) -> Option<Vec<String>> {
        // No engine at all (no device, `$WOW_NOSOUND`): the reference's count with no driver, 0.
        self.sound_out.as_ref()?.mixer.as_ref()?;
        Some(self.sound_drivers.as_ref()?.0.clone())
    }

    /// The far-sight bit (`0x611622`), with our player held (`0x611616`).
    fn far_sight(&self) -> bool {
        let held = self
            .active_player()
            .zip(self.index.as_ref())
            .is_some_and(|(me, index)| index.0.contains_key(&me));
        held && self
            .combat_mode
            .as_deref()
            .is_some_and(|f| f.0 & crate::spell::auto_combat::MODE_FAR_SIGHT != 0)
    }

    fn release_time_left_ms(&self) -> Option<u32> {
        self.death.release_time_left_ms()
    }

    fn corpse_recovery_delay_ms(&self) -> u32 {
        self.death.corpse_recovery_delay_ms()
    }

    fn resurrect_sickness(&self) -> bool {
        self.death.resurrect_sickness()
    }

    fn resurrect_has_timer(&self) -> bool {
        self.death.resurrect_has_timer()
    }

    fn spirit_healer_in_range(&self) -> bool {
        self.death.spirit_healer_in_range()
    }

    fn res_sickness_duration_ms(&self) -> Option<u32> {
        self.death.res_sickness_duration_ms()
    }

    fn resurrect_offerer(&self) -> Option<String> {
        self.death.resurrect_offerer()
    }

    fn self_res_label(&self) -> Option<String> {
        self.death.self_res_label()
    }

    fn falling(&self) -> bool {
        self.death.falling()
    }

    fn out_of_bounds(&self) -> bool {
        self.death.out_of_bounds()
    }

    fn cannot_be_resurrected(&self) -> bool {
        self.death.cannot_be_resurrected()
    }

    fn summon_summoner(&self) -> String {
        self.summon.summoner()
    }

    fn summon_area(&self) -> String {
        self.summon.area()
    }

    fn summon_time_left_ms(&self) -> u32 {
        self.summon.time_left_ms()
    }

    fn item_spell_in_range(&self, spell_id: u32, target: u64) -> Option<Option<bool>> {
        Some(self.item_range.in_range(spell_id, target))
    }

    fn find_unit_aura(
        &self,
        guid: u64,
        ui_now: f64,
        raid: bool,
        player: bool,
        pick: &mut dyn FnMut(&benilla_ui::script::AuraFacts<'_>) -> bool,
    ) -> Option<Option<benilla_ui::script::AuraState>> {
        let pet = self.pet_bar.as_deref().map(|b| &b.spells);
        let book = benilla_ui::frames::aura::AuraBook {
            known: self.actions.as_deref().map(|a| &a.spells),
            dispel_types: self
                .book
                .as_deref()
                .map_or(&[][..], |b| &b.dispel_types[..]),
            summon_entries: self
                .book
                .as_deref()
                .map_or(&[][..], |b| &b.summon_entries[..]),
            steal_mask: self.book.as_deref().map_or(0, |b| b.steal_mask),
            pet: pet.map_or(0, |p| p.pet_guid),
            pet_spells: pet.map_or(&[][..], |p| &p.spells[..]),
        };
        Some(self.aura.find(guid, ui_now, raid, player, book, pick))
    }

    fn unit_aura_slots(
        &self,
        guid: u64,
        ui_now: f64,
    ) -> Option<Option<benilla_ui::script::UnitAuraSlots>> {
        Some(self.aura.slots(guid, ui_now))
    }

    fn tracking_spell(&self) -> Option<u32> {
        self.tracking.as_ref().map(|t| t.0)
    }

    fn set_tracking_spell(&mut self, spell_id: u32) -> bool {
        self.tracking.as_mut().map(|t| t.0 = spell_id).is_some()
    }

    fn unique_signal(&mut self, event: &'static str) -> bool {
        self.lent
            .signals
            .as_deref_mut()
            .map(|s| s.unique_signal(event))
            .is_some()
    }

    fn open_log(&mut self, chat: bool) -> Option<bool> {
        if chat {
            Some(self.lent.chat.as_deref_mut()?.logs.0.open())
        } else {
            Some(self.lent.combat_log_file.as_deref_mut()?.0.open())
        }
    }

    fn channel_slots(&self) -> Vec<Option<benilla_ui::script::ChannelSlotInfo>> {
        self.chat_channels
            .as_ref()
            .map(|c| c.slots())
            .unwrap_or_default()
    }

    fn set_channel_flags(&mut self, slot: usize, flags: u8) {
        if let Some(c) = self.chat_channels.as_mut() {
            c.set_flags(slot, flags);
        }
    }

    fn channel_pane(&mut self) -> Option<&mut benilla_ui::script::ChannelPane> {
        Some(self.chat_channels.as_mut()?.pane())
    }

    fn zone_channel_catalog(&self) -> Vec<benilla_ui::script::ZoneChannelRow> {
        self.chat_channels
            .as_ref()
            .map(|c| c.catalog())
            .unwrap_or_default()
    }

    fn add_zone_channel_bit(&mut self, id: u32) {
        if let Some(c) = self.chat_channels.as_mut() {
            c.add_zone_bit(id);
        }
    }

    fn world_state_ui_count(&self) -> Option<usize> {
        self.world_state_ui.count()
    }

    fn world_state_ui_info(
        &self,
        index: usize,
    ) -> Option<Option<benilla_ui::script::WorldStateUiView>> {
        self.world_state_ui.info(index)
    }

    fn world_state(&self, key: u32) -> Option<i32> {
        self.world_state_ui.value(key)
    }

    fn quest_tooltip(
        &mut self,
        quest_id: u32,
        get: &dyn Fn(&str) -> Option<String>,
    ) -> Option<benilla_ui::script::QuestTooltipRead> {
        self.quest_tooltip.read(quest_id, get)
    }

    fn tracked_quests(
        &mut self,
        guid: u64,
        rows: &[(u32, u8)],
        get: &dyn Fn(&str) -> Option<String>,
    ) -> Option<benilla_ui::script::TrackedQuests> {
        let subject = crate::windows::quest_log::tracked::Subject::of(
            guid,
            benilla_ui::frames::items::ObjectLookup::object(self, guid)?,
            self.names.as_deref()?,
            self.go_templates.as_deref(),
        )?;
        let expiries = self.lent.expiries.as_deref();
        self.quest_rows.tracked(&subject, rows, get, expiries)
    }

    fn quest_poi_lines(
        &self,
        quest_id: u32,
        get: &dyn Fn(&str) -> Option<String>,
    ) -> Option<Option<benilla_ui::script::QuestPoiLines>> {
        Some(self.quest.quest_poi_lines(quest_id, get))
    }

    fn quest_special_item(
        &self,
        quest_id: u32,
    ) -> Option<benilla_ui::script::QuestSpecialItemView> {
        self.quest.quest_special_item(quest_id)
    }

    fn quest_log_row(
        &mut self,
        quest_id: u32,
        slot: u8,
        get: &dyn Fn(&str) -> Option<String>,
    ) -> Option<Option<benilla_ui::script::QuestLogEntryView>> {
        let Self {
            quest_rows,
            lent,
            record_waits,
            name_waits,
            ..
        } = self;
        let MainState { asks, expiries, .. } = lent;
        let lists = (
            asks.as_deref_mut(),
            record_waits.as_deref_mut(),
            name_waits.as_deref_mut(),
        );
        quest_rows.row(quest_id, slot, get, expiries.as_deref(), lists)
    }

    fn quest_log_detail(
        &mut self,
        quest_id: u32,
        slot: u8,
    ) -> Option<Option<benilla_ui::script::QuestLogDetail>> {
        let Self {
            quest_rows,
            lent,
            record_waits,
            name_waits,
            ..
        } = self;
        let lists = (
            lent.asks.as_deref_mut(),
            record_waits.as_deref_mut(),
            name_waits.as_deref_mut(),
        );
        quest_rows.detail(quest_id, slot, lists)
    }

    fn daily_quests_completed(&self) -> Option<u32> {
        self.quest_rows.daily_completed()
    }

    fn expire_quest(&mut self, quest_id: u32) -> Option<Option<String>> {
        let Self { quest, lent, .. } = self;
        quest.expire_quest(quest_id, lent.expiries.as_deref_mut()?)
    }

    /// The last time response advanced on our monotonic clock, where the reference adds the local clock to its offset (`0x5dff40`). Deviation: a local clock step mid-session (an NTP correction) moves the reference's countdowns and not ours, as the step changes no time the server counts.
    fn server_unix_time(&self) -> Option<f64> {
        self.clock.as_ref()?.now_unix()
    }

    fn quest_reset_unix(&self) -> Option<f64> {
        self.clock.as_ref()?.quest_reset_unix()
    }

    fn send_quest_log_tail(&mut self, pois: &[u32], query_time: bool) {
        let Some(net) = self.net.as_deref() else {
            return;
        };
        if !pois.is_empty() {
            debug!("ui_quest_log: asking POI for {pois:?}");
            let _ = net
                .0
                .send(benilla_session::net::ClientCommand::QuestPoiQuery {
                    quests: pois.to_vec(),
                });
        }
        if query_time {
            let _ = net.0.send(benilla_session::net::ClientCommand::QueryTime);
        }
    }

    fn rebuild_quest_log_if_reask_due(&mut self) -> Option<benilla_ui::script::QuestLogPlan> {
        let Self {
            quest_rows, lent, ..
        } = self;
        quest_rows.rebuild_if_reask_due(lent.row_writes()?)
    }

    fn quest_item_record(
        &self,
        item_id: u32,
    ) -> Option<Option<benilla_ui::script::QuestItemRecord>> {
        self.quest.quest_item_record(item_id)
    }

    fn quest_action(
        &mut self,
        action: benilla_ui::script::QuestAction,
    ) -> Option<benilla_ui::script::QuestActOutcome> {
        let own_player = self.me().is_some();
        let Self {
            index,
            stores,
            net,
            lent,
            ..
        } = self;
        let giver = lent.giver.as_deref_mut()?;
        let held = giver.npc;
        let giver_obj = held
            .and_then(|npc| index.as_ref()?.0.get(&npc).copied())
            .and_then(|e| stores.get(e).ok())
            .map(|s| crate::windows::quest::GiverObject {
                type_mask: s.0.type_mask(),
                npc_flags: s.0.unit_npc_flags(),
            });
        let out = crate::windows::quest::act(giver, action, net.as_deref()?, giver_obj, own_player);
        // A finish with no gossip menu held clears the interact target on the old giver (`0x58cb83`-`0x58cb8a`, `0x58cdb7`-`0x58cde4`).
        if let (true, Some(npc), None) = (out.finished, held, self.gossip.npc()) {
            if let Some(t) = self.tabard.target_mut() {
                t.clear_in_call(npc);
            }
        }
        Some(out)
    }

    fn quest_npc(&self) -> Option<u64> {
        self.lent.giver.as_deref()?.quest_npc()
    }

    fn interact_target(&self) -> Option<u64> {
        self.tabard.target()
    }

    fn quest_select(
        &mut self,
        select: benilla_ui::script::QuestSelect,
    ) -> Option<benilla_ui::script::QuestActOutcome> {
        let own_player = self.me().is_some();
        let Self { net, lent, .. } = self;
        Some(crate::windows::quest::select(
            lent.giver.as_deref_mut()?,
            select,
            net.as_deref()?,
            own_player,
        ))
    }

    fn quest_send(&mut self, send: benilla_ui::script::QuestSend) {
        let Self { net, lent, .. } = self;
        if let (Some(giver), Some(net)) = (lent.giver.as_deref_mut(), net.as_deref()) {
            crate::windows::quest::send(giver, send, net);
        }
    }

    fn carried_quest_item(&self, item_id: u32) -> Option<u32> {
        self.quest_rows.carried(item_id)
    }

    fn battlefield_slot(&self, index: usize) -> Option<benilla_ui::script::BattlefieldQueueSlot> {
        self.battlefield.slot(index)
    }

    fn battlefield_instance(&self) -> benilla_ui::script::BattlefieldInstance {
        self.battlefield.instance()
    }

    fn world_pvp_queue(&self) -> benilla_ui::script::WorldPvpQueueView {
        self.battlefield.world_pvp()
    }

    fn can_hearth_and_resurrect(&self) -> bool {
        self.battlefield.can_hearth_and_resurrect()
    }

    fn battlefield_port_refusal(&self) -> Option<&'static str> {
        self.battlefield.port_refusal()
    }

    fn battlemaster_row(&self, id: u32) -> Option<benilla_ui::script::BattlemasterRow> {
        self.battlefield.row(id)
    }

    fn battleground_types(&self) -> Vec<benilla_ui::script::BattlegroundType> {
        self.battlefield.types()
    }

    /// A held unit's own race and class stand in where the name answer carried none.
    fn score_name(&self, guid: u64) -> Option<benilla_ui::script::ScoreName> {
        self.score.name(guid, |g| {
            let f = self.unit(g)?;
            Some((f.unit_race()?, f.unit_class()?))
        })
    }

    fn battlefield_score_names_pending(&self) -> bool {
        self.score.names_pending()
    }

    fn battlefield_board(&self) -> Option<&benilla_ui::script::ScoreBoard> {
        self.score.board()
    }

    fn set_battlefield_score_faction(&mut self, filter: i32) -> Option<bool> {
        let arena =
            self.battlefield.instance().instance_type == benilla_ui::script::INSTANCE_TYPE_ARENA;
        let index = self.index.as_deref();
        let stores = &self.stores;
        self.score.set_filter_and_rebuild(filter, arena, |g| {
            let &e = index?.0.get(&g)?;
            let store = stores.get(e).ok()?;
            Some((store.0.unit_race()?, store.0.unit_class()?))
        })
    }

    fn sort_battlefield_score_data(&mut self, column: u32) -> Option<bool> {
        let arena =
            self.battlefield.instance().instance_type == benilla_ui::script::INSTANCE_TYPE_ARENA;
        let index = self.index.as_deref();
        let stores = &self.stores;
        self.score.sort_by_column(column, arena, |g| {
            let &e = index?.0.get(&g)?;
            let store = stores.get(e).ok()?;
            Some((store.0.unit_race()?, store.0.unit_class()?))
        })
    }

    fn arena_opponent_count(&self) -> usize {
        self.arena.as_ref().map_or(0, |a| a.count())
    }

    fn honor(&self) -> Option<benilla_ui::script::HonorState> {
        crate::windows::honor::honor_of(self.unit(self.active_player()?)?)
    }

    fn pvp_toggle_timer(&self) -> Option<i32> {
        let me = self.unit(self.active_player()?)?;
        Some(self.honor.toggle_timer(me))
    }

    fn in_cinematic(&self) -> Option<bool> {
        self.cinematic.as_deref().map(|c| c.in_progress())
    }

    fn arena_team_info(&self, slot: usize) -> [u32; 7] {
        let me = self.active_player().and_then(|g| self.unit(g));
        crate::windows::arena_team::ArenaTeamView::info(me, slot)
    }

    fn arena_team_stats(&self, slot: usize) -> [u32; 6] {
        let me = self.active_player().and_then(|g| self.unit(g));
        self.arena_teams.stats(me, slot)
    }

    fn arena_team_roster_type(&self, slot: usize) -> u32 {
        let me = self.active_player().and_then(|g| self.unit(g));
        self.arena_teams.roster_type(me, slot)
    }

    fn arena_team_member_count(&self, slot: usize) -> usize {
        let me = self.active_player().and_then(|g| self.unit(g));
        self.arena_teams.member_count(me, slot)
    }

    fn arena_team_member(
        &self,
        slot: usize,
        index: usize,
    ) -> Option<benilla_ui::script::ArenaTeamMemberRef<'_>> {
        let me = self.active_player().and_then(|g| self.unit(g));
        self.arena_teams.member(me, slot, index)
    }

    fn arena_team_record(&self, team_id: u32) -> Option<benilla_ui::script::ArenaTeamRecordView> {
        self.arena_teams.record(team_id)
    }

    fn battlefield_position_count(&self) -> usize {
        self.positions.count(self.active_player())
    }

    fn battlefield_position(
        &mut self,
        index: usize,
    ) -> Option<benilla_ui::script::BattlefieldPositionLive> {
        let me = self.active_player();
        let name_waits = self.name_waits.as_deref_mut();
        self.positions.position(
            me,
            index,
            |g| self.index.as_deref().and_then(|i| i.0.get(&g).copied()),
            name_waits,
        )
    }

    fn battlefield_flag_count(&self) -> usize {
        self.positions.flag_count()
    }

    fn battlefield_flag(&self, index: usize) -> Option<benilla_ui::script::BattlefieldFlagLive> {
        self.positions.flag(
            self.active_player(),
            index,
            |g| self.player_entity(g),
            |g| self.player_side(g),
        )
    }

    fn battlefield_icon_scale(&self) -> f32 {
        self.positions.icon_scale()
    }

    fn request_battlefield_positions(&self) {
        self.positions.request();
    }

    fn battlefield_vehicle_count(&self) -> usize {
        self.tracked.count()
    }

    fn battlefield_vehicle(
        &self,
        index: usize,
    ) -> Option<benilla_ui::script::BattlefieldVehicleLive> {
        self.tracked.vehicle(index)
    }

    fn notify_inspect(&mut self, guid: u64) -> bool {
        let moved = self.inspect.notify(guid);
        if moved {
            self.set_talent_target(guid);
        }
        moved
    }

    fn clear_inspect_target(&mut self) {
        if self.inspect.clear() {
            self.set_talent_target(0);
        }
    }

    fn inspect_target(&self) -> Option<u64> {
        self.inspect.inspect_target()
    }

    fn inspect_slot(
        &self,
        guid: u64,
        slot: usize,
    ) -> Option<Option<benilla_ui::script::InvSlotView>> {
        self.inspect.slot(guid, slot)
    }

    fn inspect_gem_counts(&self, guid: u64) -> Option<[i32; 4]> {
        Some(self.inspect.gem_counts(guid))
    }

    fn inspect_honor(&self) -> Option<(bool, benilla_ui::script::InspectHonorData)> {
        self.inspect.honor()
    }

    fn request_inspect_honor(&mut self) {
        self.inspect.request_honor();
    }

    fn inspect_arena_team(
        &mut self,
        slot: usize,
    ) -> Option<
        Option<(
            benilla_ui::script::InspectArenaTeamWords,
            benilla_ui::script::ArenaTeamRecordView,
        )>,
    > {
        let Some(team) = self.inspect.team(slot) else {
            return Some(None);
        };
        // The team cache's record, asked with the inspect callback on a miss (`0x5e7640`).
        match self.arena_teams.record(team.team_id) {
            Some(record) => Some(Some((team, record))),
            None => {
                self.inspect.wait_for_team(team.team_id);
                Some(None)
            }
        }
    }

    fn vehicles(&self) -> Option<&dyn benilla_ui::script::VehicleRead> {
        Some(&self.vehicles)
    }

    fn set_vehicle_aim_power(&mut self, power: f32) -> bool {
        self.vehicles.set_power(power)
    }

    fn companion_spells(&self, ty: benilla_ui::script::CompanionType) -> Vec<u32> {
        self.companions.spells(ty)
    }

    fn companion(
        &self,
        ty: benilla_ui::script::CompanionType,
        index: usize,
    ) -> Option<benilla_ui::script::CompanionView> {
        self.companions.info(ty, index)
    }

    fn companion_random_pool(&self) -> Vec<u32> {
        self.companions.random_pool()
    }

    /// The pet list's head held as a unit (`0x5d3a4d`, type mask 8).
    fn pet_stats(&self) -> (bool, benilla_ui::script::PetStats) {
        let pet = self.pets.head().and_then(|g| self.unit(g));
        self.pets.stats(pet, |g| self.unit(g))
    }

    fn pet_menu(&self) -> (bool, bool, bool) {
        let pet = self.pets.head().and_then(|g| self.unit(g));
        self.pets.menu(pet, self.active_player())
    }

    fn creature_family(&self, guid: u64) -> Option<String> {
        self.pets.creature_family(self.unit(guid)?)
    }

    fn creature_record_cached(&self, entry: u32) -> bool {
        self.names
            .as_deref()
            .is_some_and(|n| n.creature_record(entry).is_some())
    }

    fn possess(&self) -> Option<benilla_ui::script::PossessView> {
        self.possess.view()
    }

    fn stable(&self) -> benilla_ui::script::StableList {
        self.stable.list()
    }

    fn stable_family(
        &mut self,
        entry: u32,
        callback: Option<benilla_ui::script::StableCallback>,
    ) -> Option<benilla_ui::script::StableFamily> {
        let me = self.active_player().unwrap_or(0);
        let waits = self.name_waits.as_deref_mut();
        self.stable.family(entry, callback, me, waits)
    }

    /// The pet list's head held as a unit with a pet number and a hunter creator held as a player (`0x71b630`), and its creature record cached (`0x5a1602`): its entry.
    fn stable_live_pet(&self) -> Option<u32> {
        let pet = self.pets.head().and_then(|g| self.unit(g))?;
        let hunter = pet
            .unit_created_by()
            .and_then(|g| self.player_class(g))
            .is_some_and(|(_, class)| class == 3);
        let entry = pet.object_entry()?;
        (pet.unit_pet_number() != 0 && hunter && self.stable.has_record(entry)).then_some(entry)
    }

    fn stable_slot_price(&self, slot: u32) -> Option<u32> {
        self.stable.slot_price(slot)
    }

    fn stable_send(&self, verb: benilla_ui::script::StableIntent) {
        self.stable.send(verb);
    }

    fn close_stables(&mut self) -> bool {
        // The close clears the interact target on the master (`0x5a0f2c`).
        let master = self
            .stable
            .open()
            .and_then(crate::windows::session::NpcSession::npc);
        if let (Some(master), Some(t)) = (master, self.tabard.target_mut()) {
            t.clear_in_call(master);
        }
        self.stable.close()
    }

    /// The pet list's head (`0x5d3a24`).
    fn pet_out(&self) -> bool {
        self.pets.head().is_some()
    }

    /// Our `UNIT_FIELD_CHARM` or `UNIT_FIELD_SUMMON` (`0x5a1b11`); no player object refuses too (`0x5a1b0b`).
    fn unit_pet(&self, guid: u64) -> Option<u64> {
        self.unit(guid)?.unit_pet_guid()
    }

    fn unit_base(&self, base: benilla_ui::script::UnitBase) -> Option<u64> {
        let units = self
            .units
            .at(self.selection.as_deref().and_then(|s| s.guid));
        Some(crate::windows::unit::tokens::base(&units, base).unwrap_or(0))
    }

    fn unit_token(
        &self,
        base: benilla_ui::script::UnitBase,
        hops: benilla_ui::script::Hops<'_>,
        focus: u64,
    ) -> Option<Option<u64>> {
        use benilla_ui::script::UnitBase;
        let units = self
            .units
            .at(self.selection.as_deref().and_then(|s| s.guid));
        let guid = match base {
            UnitBase::Focus => focus,
            // The interact target (`0x60af67`) and the quest window's source (`0x6081b0`).
            UnitBase::Npc => self.interact_target().unwrap_or(0),
            UnitBase::QuestNpc => self.quest_npc().unwrap_or(0),
            base => crate::windows::unit::tokens::base(&units, base).unwrap_or(0),
        };
        // A base naming nobody with text after it goes to the name lookup.
        Some(
            (guid != 0 || hops.is_empty())
                .then(|| crate::windows::unit::tokens::follow(&units, guid, hops))
                .flatten(),
        )
    }

    fn unit_hops(&self, guid: u64, hops: benilla_ui::script::Hops<'_>) -> Option<Option<u64>> {
        let units = self
            .units
            .at(self.selection.as_deref().and_then(|s| s.guid));
        Some(crate::windows::unit::tokens::follow(&units, guid, hops))
    }

    fn group_cells(&self) -> Option<benilla_ui::script::GroupCells> {
        self.party.cells()
    }

    fn party_loot(&self) -> Option<benilla_ui::script::PartyLoot> {
        self.party.loot()
    }

    fn party_slot(&self, index: usize) -> Option<Option<benilla_ui::script::PartyMemberInfo>> {
        self.party.slot(index)
    }

    fn group_membership(&self, guid: u64) -> Option<benilla_ui::script::GroupMembership> {
        self.party.membership(guid)
    }

    fn raid_row(&self, index: usize) -> Option<Option<benilla_ui::script::RaidMemberInfo>> {
        self.party.raid_row(index)
    }

    fn difficulty(&self) -> Option<benilla_ui::script::DifficultyState> {
        Some(self.party.difficulty())
    }

    fn lfg_restricted(&self) -> Option<bool> {
        Some(self.party.lfg_restricted())
    }

    fn refer_a_friend(&self) -> Option<benilla_ui::script::ReferAFriendState> {
        Some(
            self.party
                .refer_a_friend(self.spells.as_deref(), self.actions.as_deref()),
        )
    }

    fn saved_instances(
        &self,
        text: &dyn Fn(&str) -> String,
    ) -> Option<Vec<benilla_ui::script::SavedInstanceInfo>> {
        Some(self.party.saved_instances(text))
    }

    fn group_record_status(&self, guid: u64) -> Option<u16> {
        self.party.record_status(guid)
    }

    fn group_record_level(&self, guid: u64) -> Option<u16> {
        self.party.record_level(guid)
    }

    fn raid_targets(&self) -> Option<[u64; 8]> {
        Some(self.party.raid_targets())
    }

    fn guild_player(&self) -> Option<Option<benilla_ui::script::GuildPlayer>> {
        Some(self.guild.player())
    }

    fn guild_rank_count(&self) -> Option<u32> {
        self.guild.rank_count()
    }

    fn guild_rank(&self, rank: u32) -> Option<benilla_ui::script::GuildRank> {
        self.guild.rank(rank)
    }

    fn set_guild_rank(&mut self, rank: u32, record: benilla_ui::script::GuildRank) -> bool {
        self.guild.set_rank(rank, record)
    }

    fn guild_counts(&self) -> Option<benilla_ui::script::GuildCounts> {
        self.guild.counts()
    }

    fn guild_member(&self, index: u32) -> Option<Option<benilla_ui::script::GuildMember>> {
        self.guild.member(index)
    }

    fn guild_motd(&self) -> Option<String> {
        self.guild.motd()
    }

    fn guild_info_text(&self) -> Option<String> {
        self.guild.info_text()
    }

    fn guild_selection(&self) -> Option<u32> {
        self.guild.selection()
    }

    fn select_guild_member(&mut self, index: u32) -> bool {
        self.guild.select(index)
    }

    fn sort_guild_roster(&mut self, column: u8) -> bool {
        self.guild.sort(column)
    }

    fn set_guild_show_offline(&mut self, on: bool) -> Option<bool> {
        self.guild.set_show_offline(on)
    }

    fn guild_record_wait(&mut self) -> Option<bool> {
        self.guild.record_wait()
    }

    fn guild_rank_name(&self, rank: u32) -> Option<String> {
        self.guild.rank_name(rank)
    }

    fn guild_event_count(&self) -> Option<u32> {
        self.guild.event_count()
    }

    fn guild_event(&self, index: u32) -> Option<Option<benilla_ui::script::GuildEventRow>> {
        self.guild.event(index)
    }

    fn lfg_engine(&mut self) -> Option<&mut benilla_ui::script::LfgModel> {
        self.lfg.engine()
    }

    fn lfg_engine_slot(&mut self) -> Option<&mut benilla_ui::script::LfgModel> {
        self.lfg.slot()
    }

    fn friend_counts(&self) -> Option<(u32, u32)> {
        self.social.friend_counts()
    }

    fn friend_slot(&self, slot: usize) -> Option<Option<benilla_ui::script::FriendInfo>> {
        self.social.friend_slot(slot)
    }

    fn friend_named(&self, name: &str) -> Option<Option<benilla_ui::script::FriendInfo>> {
        self.social.friend_named(name)
    }

    fn friend_record_named(&self, name: &str) -> Option<Option<u64>> {
        self.social.friend_record_named(name)
    }

    fn friend_of(&self, guid: u64) -> Option<Option<benilla_ui::script::FriendInfo>> {
        self.social.friend_of(guid)
    }

    fn selected_slot(&self, list: Option<benilla_ui::script::SocialList>) -> Option<i32> {
        self.social.selected_slot(list)
    }

    fn select_slot(&mut self, list: Option<benilla_ui::script::SocialList>, slot: u32) -> bool {
        self.social.select_slot(list, slot)
    }

    fn store_friend_note(&mut self, guid: u64, note: &str) -> bool {
        self.social.store_friend_note(guid, note)
    }

    fn listed_count(&self, list: benilla_ui::script::SocialList) -> Option<u32> {
        self.social.listed_count(list)
    }

    fn listed_name(
        &self,
        list: benilla_ui::script::SocialList,
        slot: usize,
    ) -> Option<Option<String>> {
        self.social.listed_name(list, slot)
    }

    fn listed_record_named(
        &self,
        list: benilla_ui::script::SocialList,
        name: &str,
    ) -> Option<Option<(u64, String)>> {
        self.social.listed_record_named(list, name)
    }

    fn listed_guid(&self, list: benilla_ui::script::SocialList, guid: u64) -> Option<bool> {
        self.social.listed_guid(list, guid)
    }

    fn name_record_guid(&self, name: &str) -> Option<Option<u64>> {
        self.social.name_record_guid(name)
    }

    fn complaint_status(&self) -> Option<u8> {
        self.social.complaint_status()
    }

    fn calendar_name(&self, guid: u64) -> Option<benilla_ui::script::CalendarName> {
        let own = self.self_guid.as_deref().and_then(|g| g.0).and_then(|me| {
            let store = self.stores.get(*self.index.as_ref()?.0.get(&me)?).ok()?;
            Some((me, store.0.unit_class()?))
        });
        crate::windows::calendar::cached_name(
            self.names.as_deref()?,
            self.classes.as_deref(),
            own,
            guid,
        )
    }

    fn calendar_facts(&self) -> Option<benilla_ui::script::CalendarFacts> {
        let player = self
            .self_guid
            .as_deref()
            .and_then(|g| g.0)
            .and_then(|guid| {
                let store = self.stores.get(*self.index.as_ref()?.0.get(&guid)?).ok()?;
                Some(crate::windows::calendar::player_view(
                    store,
                    guid,
                    self.factions.as_deref(),
                ))
            });
        let social = self.social.state();
        Some(benilla_ui::script::CalendarFacts {
            player,
            ignored: social.map(|s| s.ignored_set()).unwrap_or_default(),
            friends: social.map(|s| s.friend_set()).unwrap_or_default(),
            complaints_enabled: social.is_some_and(|s| s.complaint_status() != 0),
            complained: social.map(|s| s.complained_set()).unwrap_or_default(),
            raid_members: self.party.raid_guids(),
        })
    }

    fn who_counts(&self) -> Option<(u32, u32)> {
        self.social.who_counts()
    }

    fn who_row(&self, slot: usize, unknown: &str) -> Option<Option<benilla_ui::script::WhoInfo>> {
        self.social.who_row(slot, unknown)
    }

    fn sort_who(&mut self, sort_type: &str) -> bool {
        self.social.sort_who(sort_type)
    }

    fn set_who_to_ui(&mut self, on: bool) -> bool {
        self.social.set_who_to_ui(on)
    }

    fn unit_tables(&self) -> Option<benilla_ui::script::UnitGuids> {
        let units = self
            .units
            .at(self.selection.as_deref().and_then(|s| s.guid));
        let mut tables = crate::windows::unit::tokens::tables(&units);
        tables.npc = self.interact_target().unwrap_or(0);
        Some(tables)
    }

    fn charm_or_summon(&self) -> bool {
        let Some(me) = self.active_player().and_then(|g| self.unit(g)) else {
            return true;
        };
        me.unit_charm().is_some() || me.unit_summon().is_some()
    }

    fn threat_list(&self, mob: u64) -> Option<benilla_ui::script::ThreatList> {
        self.threat.list(mob)
    }

    fn threat_situation(&self, guid: u64) -> u8 {
        self.threat.situation(guid)
    }

    fn open_stable_aura(&self) -> bool {
        self.stable.open_stable_aura()
    }

    /// The pet setter's words and globals (`0x5d6900`) with the usability predicate (`0x5d3e80`).
    fn pet_bar(&self) -> Option<benilla_ui::script::PetBarLive> {
        let bar = self.pet_bar.as_deref()?;
        Some(crate::windows::pet::bar_live(bar, self.pet_unit.as_ref()))
    }

    /// The slot word at the call (`0x5d4ec0`), its cooldown asked of the pet's history (`0x5d5345`) and its usability walked at the call (`0x5d5400`).
    fn pet_action(
        &self,
        index: usize,
        anchor: std::time::Instant,
        ui_now: f64,
    ) -> Option<benilla_ui::script::PetActionView> {
        let lent = crate::windows::pet::WalkLent {
            selection: self.selection.as_deref(),
            place: self.place.as_deref(),
            cost: self.cost_ctx(),
        };
        crate::windows::pet::action_live(
            self.pet_bar.as_deref()?,
            index,
            self.spells.as_deref(),
            self.pet_unit.as_ref(),
            self.walk.as_ref().map(|w| (w, lent)),
            (anchor, ui_now),
        )
    }

    /// The drag's write into the pet's words (`0x5d5c3e`), then its one packet (`0x5d5cda`).
    fn pet_place_action(&mut self, entries: &[(u32, u32)]) -> bool {
        let Some(bar) = self.pet_bar.as_deref_mut() else {
            return false;
        };
        for &(position, packed) in entries {
            if let Some(e) = bar.spells.bar.get_mut(position as usize) {
                *e = benilla_protocol::messages::PetActionEntry::from(packed);
            }
        }
        if let Some(c) = &self.commands {
            let _ = c.0.send(benilla_session::net::ClientCommand::PetSetAction {
                pet_guid: bar.spells.pet_guid,
                entries: entries.to_vec(),
            });
        }
        true
    }

    /// A pet menu verb on the lent bar inside its call ([`crate::windows::pet::run_menu_verb`]).
    fn pet_menu_verb(
        &mut self,
        verb: benilla_ui::script::PetMenuVerb<'_>,
    ) -> Option<benilla_ui::script::PetMenuOutcome> {
        let stable_master = self
            .stable
            .open()
            .and_then(crate::windows::session::NpcSession::npc);
        let cx = crate::windows::pet::MenuCx {
            bar: self.pet_bar.as_deref()?,
            pet: self.pet_unit.as_ref()?,
            spells: self.spells.as_deref(),
            summons: self.summons.as_deref(),
            commands: self.commands.as_deref()?,
            stable_master,
            mover: self.mover.iter().next().map(|g| g.0),
        };
        Some(crate::windows::pet::run_menu_verb(&cx, verb))
    }

    /// `PetStopAttack`'s clear on the lent bar (`0x5d4650`).
    fn pet_stop_attack(&mut self) {
        if let (Some(bar), Some(c)) = (self.pet_bar.as_deref_mut(), &self.commands) {
            crate::windows::pet::stop_pet_attack(bar, c);
        }
    }

    /// A reaction or non-Attack command press on the lent words inside the call (`0x5d4210`): gate and latch; the VM signals, then sends.
    fn pet_press(&mut self, slot: u32, order: Option<u32>) -> Option<benilla_ui::script::PetLatch> {
        let entry = crate::windows::pet::plain_press_word(self.pet_bar.as_deref()?, slot, order)?;
        let selected = self.selection.as_deref().and_then(|s| s.guid);
        let pet = self.pet_unit.as_ref()?;
        let bar = self.pet_bar.as_deref_mut()?;
        Some(crate::windows::pet::press_plain(bar, pet, entry, selected))
    }

    /// The latched press's send, under the pet the bar holds now (`0x5d4585`).
    fn pet_press_send(&mut self, word: u32, target: u64) {
        if let (Some(bar), Some(c)) = (self.pet_bar.as_deref(), self.commands.as_deref()) {
            crate::windows::pet::send_pet_action(bar, c, word, target);
        }
    }

    /// The bar toggle (`0x5d5d20`) on the lent words: gate, flip, send, in 12340's order.
    fn pet_toggle_autocast(&mut self, index: u32) -> bool {
        let usable = self.pet_bar.as_deref().is_some_and(|bar| {
            self.pet_unit
                .as_ref()
                .is_some_and(|p| p.actions_usable(bar))
        });
        let Some(bar) = self.pet_bar.as_deref_mut().filter(|_| usable) else {
            return false;
        };
        let pet_guid = bar.spells.pet_guid;
        if let Some(flipped) = crate::windows::pet::toggle_slot_autocast(bar, index + 1) {
            if let Some(c) = &self.commands {
                let _ = c.0.send(benilla_session::net::ClientCommand::PetSetAction {
                    pet_guid,
                    entries: vec![(index, flipped.packed)],
                });
            }
        }
        true
    }

    /// The book's set (`0x5d5e10`) on the lent words: gate, flip, send, in 12340's order.
    fn pet_set_spell_autocast(&mut self, spell_id: u32, state: Option<bool>) -> bool {
        let usable = self.pet_bar.as_deref().is_some_and(|bar| {
            self.pet_unit
                .as_ref()
                .is_some_and(|p| p.actions_usable(bar))
        });
        let Some(bar) = self.pet_bar.as_deref_mut().filter(|_| usable) else {
            return false;
        };
        let Some(enabled) =
            crate::windows::pet_book::set_autocast(&mut bar.spells, spell_id, state)
        else {
            return false;
        };
        if let Some(c) = &self.commands {
            let _ =
                c.0.send(benilla_session::net::ClientCommand::PetSpellAutocast {
                    pet_guid: bar.spells.pet_guid,
                    spell_id,
                    enabled,
                });
        }
        true
    }

    /// The pet's book at the call, the array the last `SMSG_PET_SPELLS` filled (`0x5d6cc0`).
    fn pet_book(
        &self,
        anchor: std::time::Instant,
        ui_now: f64,
    ) -> Option<benilla_ui::script::PetBookState> {
        Some(crate::windows::pet_book::book_live(
            self.pet_bar.as_deref()?,
            self.spells.as_deref()?,
            self.classes.as_deref(),
            self.pet_unit.as_ref()?,
            (anchor, ui_now),
        ))
    }

    /// The history's answer for the spell at the call (`0x53e54c` into `0x809000`), with the category and global-cooldown legs its record names.
    fn spell_cooldown(
        &self,
        spell_id: u32,
        anchor: std::time::Instant,
        ui_now: f64,
    ) -> Option<(i64, u32, bool)> {
        let spells = self.spells.as_deref();
        let d = spells.and_then(|s| s.catalog.get(spell_id));
        let cooldowns = self.cooldowns.as_deref()?;
        let triple = cooldowns
            .info(spell_id, 0, d, std::time::Instant::now())
            .ui_triple(anchor, ui_now);
        // The history read's rune leg (`0x807c37`), which needs our player.
        let me = self
            .self_guid
            .as_ref()
            .and_then(|g| g.0)
            .and_then(|g| self.player_entity(g));
        let player = me.and_then(|e| self.stores.get(e).ok()).map(|s| &s.0);
        let (Some(d), Some(spells), Some(runes), Some(costs), Some(mods), Some(player)) = (
            d,
            spells,
            self.runes.as_deref(),
            self.rune_costs.as_deref(),
            self.spell_mods.as_deref(),
            player,
        ) else {
            return triple;
        };
        let leg = crate::spell::cooldowns::RuneLeg {
            runes: crate::spell::usable::RuneCheck {
                state: &runes.state,
                costs: &costs.0,
                player,
            },
            catalog: &spells.catalog,
            mods,
        };
        let now_ms = (ui_now * 1000.0).floor() as i64;
        cooldowns.with_rune_leg(spell_id, d, triple, &leg, now_ms)
    }

    fn player_book(&self) -> Option<std::sync::Arc<benilla_ui::script::PlayerBook>> {
        Some(self.book.as_ref()?.live.clone())
    }

    /// The known-spell bits (`0xbe6d88`), which the learn and removal handlers keep.
    fn spell_known(&self, spell_id: u32) -> bool {
        self.actions
            .as_deref()
            .is_some_and(|a| a.spells.contains(&spell_id))
    }

    /// The known bits, else the higher-rank walk over our race and class's chains (`0x726160`).
    fn spell_known_or_higher(&self, spell_id: u32) -> bool {
        let Some(actions) = self.actions.as_deref() else {
            return false;
        };
        if actions.spells.contains(&spell_id) {
            return true;
        }
        let (Some(lines), Some(me)) = (self.skill_lines.as_deref(), self.player_fields()) else {
            return false;
        };
        lines.catalog.higher_rank_known(
            spell_id,
            me.race_id as u8,
            me.class_id as u8,
            &actions.spells,
        )
    }

    fn book_spell_texture(&self, spell_id: u32) -> Option<String> {
        let spells = self.spells.as_deref()?;
        let d = spells.catalog.get(spell_id)?;
        let me = self
            .player_entity(self.self_guid.as_ref()?.0?)
            .and_then(|e| self.stores.get(e).ok());
        let containers = self.containers.as_ref();
        crate::windows::spellbook::book_texture(
            d,
            || Some(containers?.attack_texture(me?, &spells.forms)),
            || containers?.ranged_texture(me?),
        )
    }

    /// The selected test (`0x53d350`): a trade-skill opener whose line's book is open and not a
    /// linked one (`0x53d3e5`-`0x53d412`), or a shapeshift aura into our current form (`0x53d431`).
    fn spell_selected(&self, spell_id: u32) -> bool {
        let Some(d) = self.spells.as_deref().and_then(|s| s.catalog.get(spell_id)) else {
            return false;
        };
        let Some(me) = self.unit(self.active_player().unwrap_or(0)) else {
            return false;
        };
        if d.effects[0] == benilla_formats::SPELL_EFFECT_TRADE_SKILL {
            let (race, class) = (me.unit_race().unwrap_or(0), me.unit_class().unwrap_or(0));
            let line = self
                .skill_lines
                .as_deref()
                .and_then(|l| l.catalog.spell_to_line(spell_id, race, class));
            if line.is_some() && line == self.trade.as_deref().and_then(|t| t.line()) {
                return true;
            }
        }
        let form = me.unit_shapeshift_form();
        form != 0 && d.shapeshift_form == Some(u32::from(form))
    }

    /// The spell tooltip builder at the hover: the player's, its pet's or the inspect target's
    /// view of the spell, from the state as it is now; the reference builds it whole at the call
    /// and keeps nothing.
    fn spell_tooltip(
        &self,
        spell_id: u32,
        alt_caster: bool,
        inspect: bool,
        get: &dyn Fn(&str) -> Option<String>,
    ) -> Option<benilla_ui::script::SpellTooltipView> {
        use crate::windows::tooltip::spell_view::{build_view, ViewCaster, ViewCtx};
        let spells = self.spells.as_deref()?;
        let (objects, items, commands) = self.containers.as_ref()?.item_reads();
        let me = self.me();
        let store = me.map(|(_, s)| s);
        let units = self.item_range.facts().range_units();
        let no_mods = crate::spell::SpellModifiers::default();
        let operands = crate::spell::text_caster::Operands::of(store, items);
        let mut vctx = ViewCtx {
            home_area: self.tooltip.home_area(),
            form: store.map_or(0, |s| s.0.unit_shapeshift_form()),
            store,
            caster: ViewCaster::Player,
            range_caster: units.caster(),
            attack_target: units.caster_attack_target(),
            objects,
            items,
            commands,
            sub_classes: self.tooltip.sub_classes(),
            item_dbc: self.tooltip.item_dbc(),
            skill_lines: self.skill_lines.as_deref().map(|l| &*l.catalog),
            spell_mods: self.spell_mods.as_deref().unwrap_or(&no_mods),
            slots: self.slots.as_deref(),
            bound: self.bound.as_deref(),
            pet_bar: self.pet_bar.as_deref(),
            get,
            known: self
                .actions
                .as_deref()
                .map_or(&crate::windows::spell_info::NO_SPELLS, |a| &a.spells),
            auras: me.and_then(|(e, _)| self.auras.get(e).ok()),
            caster_auras: me.and_then(|(e, _)| self.auras.get(e).ok()),
            operands: &operands,
            difficulty: self.spell_difficulty.index(),
        };
        if inspect {
            // The inspect target's streamed unit, ahead of the pet (`0x623951`-`0x623979`); the haste and the
            // ranged weapon scale stay ours (`0x7ff257`, `0x7ff2ab`).
            let guid = self.inspect.inspect_target().unwrap_or(0);
            let entity = (guid != 0)
                .then(|| self.index.as_ref()?.0.get(&guid).copied())
                .flatten();
            let fields = entity
                .and_then(|e| self.stores.get(e).ok())
                .map(|s| &s.0)
                .filter(|f| f.is_unit());
            let entity = entity.filter(|_| fields.is_some());
            vctx.caster = ViewCaster::Inspect(fields);
            vctx.caster_auras = entity.and_then(|e| self.auras.get(e).ok());
            vctx.form = fields.map_or(0, |f| f.unit_shapeshift_form());
            vctx.range_caster =
                entity
                    .and_then(|e| units.unit(e))
                    .unwrap_or(benilla_formats::RangeUnit::still(
                        crate::spell::DEFAULT_REACH,
                    ));
            vctx.attack_target = entity.and_then(|e| units.attack_target(e));
        } else if alt_caster {
            // The builder's pet selector: the pet info's pet, the pet bar's (`0x5d3390(0)`,
            // `0x623984`-`0x6239a1`); the haste multiply still reads the player's charm
            // else summon unit (`0x7ff22c`-`0x7ff24f`).
            let pet_guid = self.pet_bar.as_deref().map_or(0, |b| b.spells.pet_guid);
            let pet = (pet_guid != 0)
                .then(|| self.index.as_ref()?.0.get(&pet_guid).copied())
                .flatten();
            let pet_fields = pet.and_then(|e| self.stores.get(e).ok()).map(|s| &s.0);
            vctx.caster = ViewCaster::Pet(pet_fields);
            vctx.caster_auras = pet.and_then(|e| self.auras.get(e).ok());
            vctx.form = pet_fields.map_or(0, |p| p.unit_shapeshift_form());
            vctx.range_caster =
                pet.and_then(|e| units.unit(e))
                    .unwrap_or(benilla_formats::RangeUnit::still(
                        crate::spell::DEFAULT_REACH,
                    ));
            vctx.attack_target = pet.and_then(|e| units.attack_target(e));
        }
        build_view(spell_id, spells, &mut vctx)
    }

    /// The bar's usable cache (`0x5a7e60`): slot `action - 1` below 144, else nil, nil.
    fn action_current(&self, slot: u32) -> Option<bool> {
        let r = self.resolve_slot(slot)?;
        Some(self.slot_current(r))
    }

    fn action_auto_repeat(&self, slot: u32) -> Option<bool> {
        let r = self.resolve_slot(slot)?;
        Some(self.slot_auto_repeat(r))
    }

    fn action_in_range(&self, slot: u32, target: u64) -> Option<Option<bool>> {
        let r = self.resolve_slot(slot)?;
        Some(self.slot_in_range(r, target))
    }

    fn action_has_range(&self, slot: u32) -> Option<bool> {
        let r = self.resolve_slot(slot)?;
        Some(self.slot_has_range(r))
    }

    fn action_attack(&self, slot: u32) -> Option<bool> {
        let r = self.resolve_slot(slot)?;
        Some(self.slot_attack(r))
    }

    fn action_equipped(&self, slot: u32) -> Option<bool> {
        let r = self.resolve_slot(slot)?;
        Some(self.slot_equipped(r))
    }

    fn action_cooldown(
        &self,
        slot: u32,
        anchor: std::time::Instant,
        ui_now: f64,
    ) -> Option<(i64, u32, bool)> {
        let r = self.resolve_slot(slot)?;
        Some(self.slot_cooldown(r, anchor, ui_now))
    }

    fn item_usable(&self, item_id: u32) -> Option<(bool, bool)> {
        Some(self.item_usable_now(item_id))
    }

    fn item_id_by_name(&self, name: &str) -> Option<u32> {
        let bound = self.bound.as_deref()?;
        let containers = self.containers.as_ref()?;
        let (objects, items, commands) = containers.item_reads();
        let held = self.me().map(|(_, me)| crate::windows::macros::Held {
            me: &me.0,
            objects,
            items,
            commands,
            props: containers.props(),
        });
        Some(bound.1.item_names().find(name, held.as_ref()))
    }

    fn item_count(&self, item_id: u32, bank: bool, charges: bool) -> Option<u32> {
        let (_, me) = self.me()?;
        let (objects, items, _) = self.containers.as_ref()?.item_reads();
        let catalog = self.spells.as_deref().map(|s| &s.catalog);
        Some(benilla_ui::frames::items::item_count(
            &me.0,
            objects,
            items.template_cached(item_id),
            |spell| catalog?.get(spell).map(|d| d.reagents),
            item_id,
            bank,
            charges,
        ))
    }

    fn item_spell_cooldown(
        &self,
        spell_id: u32,
        item_id: u32,
        anchor: std::time::Instant,
        ui_now: f64,
    ) -> Option<Option<(i64, u32, bool)>> {
        Some(crate::windows::items::item_use::history_read(
            self.cooldowns.as_deref()?,
            self.spells.as_deref().map(|s| &s.catalog),
            spell_id,
            item_id,
            std::time::Instant::now(),
            anchor,
            ui_now,
        ))
    }

    fn inventory_item_cooldown(
        &self,
        guid: u64,
        slot0: u8,
        anchor: std::time::Instant,
        ui_now: f64,
    ) -> Option<benilla_ui::script::InventoryItemCooldown> {
        use benilla_ui::script::InventoryItemCooldown as Answer;
        let unit = self.unit(guid)?;
        // Our own inventory's bank bands resolve only while a banker is set (`0x75439c`-`0x7543ba`).
        let bank = (0x27..=0x49).contains(&slot0);
        if bank && self.active_player() == Some(guid) && self.banker().is_none() {
            return Some(Answer::Off);
        }
        let (objects, items, _) = self.containers.as_ref()?.item_reads();
        let Some(item) = unit
            .player_slot(slot0)
            .filter(|&g| g != 0)
            .and_then(|g| objects.object(g))
        else {
            return Some(Answer::Off);
        };
        let entry = item.object_entry().unwrap_or(0);
        // Read with no callback (`0x707c91`): an uncached template asks nothing.
        let template = items.template_cached(entry);
        let enchants = self.enchants.as_deref();
        let spell = crate::items::object_use_spell(item, template, enchants);
        if spell == 0 {
            return Some(Answer::Off);
        }
        // A charged item with no charge left (`0x5e7edc`-`0x5e7ef0`).
        if crate::items::charges_spent(item, template, enchants, crate::items::ChargeGate::AnyBase)
        {
            return Some(Answer::Off);
        }
        Some(Answer::History(
            crate::windows::items::item_use::history_read(
                self.cooldowns.as_deref()?,
                self.spells.as_deref().map(|s| &s.catalog),
                spell,
                entry,
                std::time::Instant::now(),
                anchor,
                ui_now,
            ),
        ))
    }

    fn item_dbc_icon(&self, item_id: u32) -> Option<Option<String>> {
        Some(self.containers.as_ref()?.icons()?.dbc_icon(item_id))
    }

    fn item_dbc_art(&self, item_id: u32) -> Option<String> {
        Some(self.containers.as_ref()?.icons()?.carried_icon(item_id))
    }

    fn temp_action_bar(&self) -> Option<u32> {
        Some(self.pages.as_deref().map_or(0, |p| p.flags))
    }

    fn bonus_bar_offset(&self) -> Option<u8> {
        Some(self.pages.as_deref().map_or(0, |p| p.bonus_offset))
    }

    fn frame_times(&self) -> Option<benilla_ui::script::FrameTimes> {
        self.frame_times.as_deref().map(|r| r.0)
    }

    fn net_stats(&self) -> Option<benilla_ui::script::NetStats> {
        use benilla_assets::LockRecover;
        // Under the ping lock, as `0x6320e1` enters it; recovered, so a net thread's panic ends
        // the connection, not the app.
        self.ping.as_ref()?.0.lock_recover().stats()
    }

    fn combo_banks(&self) -> Option<benilla_ui::script::ComboBanks> {
        let [player, pet] = self.player_state.combo_banks()?;
        // The pet info's pet (`0x5d3390`): the bar's guid while a bar stands.
        let pet_guid = self
            .pet_bar
            .as_deref()
            .filter(|b| b.has_bar())
            .map_or(0, |b| b.spells.pet_guid);
        Some(benilla_ui::script::ComboBanks {
            player,
            pet,
            pet_guid,
        })
    }

    fn known_languages(&self) -> Option<Vec<String>> {
        let me = self.player_me()?;
        // No spell table (a harness without the install) knows nothing; our object alone gates.
        let Some(spells) = self.spells.as_deref() else {
            return Some(Vec::new());
        };
        let known = self
            .actions
            .as_deref()
            .map(|a| a.spells.iter().copied().collect::<Vec<_>>())
            .unwrap_or_default();
        Some(self.player_state.known_languages(
            me,
            known,
            &spells.catalog,
            self.skill_lines.as_deref().map(|s| &*s.catalog),
        ))
    }

    fn default_language(&self) -> Option<String> {
        self.player_state.default_language(self.player_me()?)
    }

    fn player_test(&self, test: benilla_ui::script::PlayerTest) -> Option<bool> {
        let cold_weather = self.actions.as_deref().is_some_and(|a| {
            a.spells
                .contains(&crate::spell::usable::COLD_WEATHER_FLYING)
        });
        self.player_state
            .player_test(test, self.player_me(), self.place.as_deref(), cold_weather)
    }

    fn equipped_for_macros(&self) -> Option<Vec<benilla_ui::script::EquippedRow>> {
        use benilla_ui::frames::items::ObjectLookup;
        let me = self.player_me()?;
        Some(self.player_state.equipped_for_macros(
            me,
            |guid| self.object(guid)?.object_entry(),
            self.items.as_deref(),
        ))
    }

    fn name_record(&self, guid: u64) -> Option<benilla_ui::script::NameRecord> {
        self.names.as_deref()?.player_record(guid)
    }

    fn ask_player_info(&mut self, guid: u64) {
        let (names, waits, commands) = (
            self.names.as_deref(),
            self.name_waits.as_deref_mut(),
            self.commands.as_deref(),
        );
        self.player_state
            .ask_player_info(guid, names, waits, commands);
    }
    fn action_word(&self, slot: u32) -> Option<u32> {
        self.slot_word(slot)
    }

    fn action_texture(&self, slot: u32) -> Option<Option<benilla_ui::script::ActionIcon>> {
        self.slot_icon(slot)
    }

    fn action_count(&self, slot: u32) -> Option<u32> {
        let r = self.resolve_slot(slot)?;
        Some(self.slot_count(r))
    }

    fn action_consumable(&self, slot: u32) -> Option<bool> {
        let r = self.resolve_slot(slot)?;
        Some(self.slot_consumable(r))
    }

    fn action_stackable(&self, slot: u32) -> Option<bool> {
        let r = self.resolve_slot(slot)?;
        Some(self.slot_stackable(r))
    }

    fn action_pet_spell(&self, slot: u32) -> Option<Option<u32>> {
        let r = self.resolve_slot(slot)?;
        Some(self.slot_pet_spell(r))
    }

    fn set_action_word(&mut self, slot: u32, word: u32) -> Option<bool> {
        self.write_slot_word(slot, word)
    }

    fn macros_changed(
        &mut self,
        macros: &benilla_ui::script::MacroState,
        change: benilla_ui::script::MacroChange,
    ) -> Option<std::collections::HashMap<u32, benilla_ui::script::MacroBinding>> {
        self.change_macros(macros, change)
    }

    fn macro_sequence(&self, index: u32) -> Option<Option<String>> {
        Some(self.bound.as_deref()?.sequence(index).map(str::to_string))
    }

    fn macro_find(
        &mut self,
        index: u32,
        answer: Option<&str>,
    ) -> Option<std::collections::HashMap<u32, benilla_ui::script::MacroBinding>> {
        self.find_macro(index, answer)
    }

    fn macro_stale(&self, index: u32) -> Option<bool> {
        self.macro_off_bar_dynamic(index)
    }

    fn macro_icon(&self, index: u32) -> Option<Option<String>> {
        self.bound_icon(index)
    }

    fn macro_tooltip(&self, index: u32) -> Option<benilla_ui::script::MacroTooltip> {
        Some(self.bound.as_deref()?.tooltip(index))
    }

    fn macro_spell(&self, index: u32) -> Option<Option<(String, String)>> {
        self.bound_spell_info(index)
    }

    fn macro_item(&self, index: u32) -> Option<Option<(String, String)>> {
        self.bound_item_info(index)
    }

    fn set_macro_item(
        &mut self,
        index: u32,
        item: &str,
        target: u64,
    ) -> Option<(
        bool,
        bool,
        std::collections::HashMap<u32, benilla_ui::script::MacroBinding>,
    )> {
        self.set_macro_item_live(index, item, target)
    }

    fn set_macro_spell(
        &mut self,
        index: u32,
        spell: &str,
        target: u64,
    ) -> Option<(
        bool,
        bool,
        std::collections::HashMap<u32, benilla_ui::script::MacroBinding>,
    )> {
        self.set_macro_spell_live(index, spell, target)
    }

    fn bar_usable_update(&mut self, sets_usable: bool) -> Option<bool> {
        self.bar_update(sets_usable)
    }

    fn action_usable(&self, action: u32) -> Option<(bool, bool)> {
        let caches = self.usable.as_deref()?;
        let cell = action
            .checked_sub(1)
            .and_then(|slot| caches.slots.get(slot as usize));
        Some(cell.map_or((false, false), |c| c.pair()))
    }

    /// The stance list (`[0xbe8e2c]`) as `GetShapeshiftFormInfo` reads it (`0x53de90`): the active
    /// test now (`0x802cb0`), castable when active or the cached bytes say so, the active icon
    /// while active.
    fn shapeshift_forms(&self) -> Option<Vec<benilla_ui::script::ShapeshiftFormView>> {
        use crate::windows::spell_info::CallReads;
        let caches = self.usable.as_deref()?;
        let spells = self.spells.as_deref()?;
        let now = self.cast_now();
        Some(
            caches
                .stances
                .iter()
                .filter_map(|entry| {
                    let d = spells.catalog.get(entry.spell)?;
                    let active = crate::windows::spell_info::active_spell(
                        entry.spell,
                        d,
                        &now,
                        &spells.catalog,
                    );
                    let texture = crate::windows::action::toggle::shown_icon(d, active);
                    Some(benilla_ui::script::ShapeshiftFormView {
                        spell_id: entry.spell,
                        texture,
                        name: d.name.clone(),
                        active,
                        castable: active || entry.usable.ready(),
                        cooldown: None,
                    })
                })
                .collect(),
        )
    }

    fn shapeshift_form_byte(&self) -> Option<u8> {
        Some(self.me().map_or(0, |(_, s)| s.0.unit_shapeshift_form()))
    }

    fn with_spell_source(&self, f: &mut dyn FnMut(&dyn benilla_ui::script::SpellInfoSource)) {
        let Some(spells) = self.spells.as_deref() else {
            return;
        };
        f(&crate::windows::spell_info::Answers {
            tables: crate::windows::spell_info::Tables {
                spells,
                skill_lines: self.skill_lines.as_deref().map(|l| &*l.catalog),
                talents: self.talents.as_deref().map(|t| &*t.catalog),
            },
            reads: self,
        });
    }

    fn spell_targeting(&self) -> benilla_ui::script::SpellTargetingLive {
        let Some(t) = self.cast.targeting.as_deref() else {
            return Default::default();
        };
        benilla_ui::script::SpellTargetingLive {
            active: t.script_active(),
            wants_item: t.script_wants(crate::spell::targeting::TargetingWants::Item),
            arms: t.arms(),
        }
    }

    /// The target check's unit leg toward the held unit `guid` at the call (`0x804190`): the
    /// standing word binds it and no range refusal stands.
    fn spell_can_target_unit(&self, guid: u64) -> bool {
        let (Some(t), Some(bind)) = (self.cast.targeting.as_deref(), self.bind.as_ref()) else {
            return false;
        };
        let Some(&entity) = self.index.as_ref().and_then(|i| i.0.get(&guid)) else {
            return false;
        };
        t.script_can_target_unit(entity, bind)
    }

    fn totem(&self, slot: usize) -> Option<benilla_ui::script::TotemView> {
        self.totems.slot(slot)
    }

    fn totem_tool(&self, slot: usize) -> bool {
        self.totems.tool(slot)
    }

    fn destroy_totem(&mut self, slot: usize) -> bool {
        self.totems.destroy(slot)
    }

    fn multicast_list(&self, element: usize) -> Vec<u32> {
        self.totems.list(element)
    }

    fn spell_totem_categories(&self, spell: u32) -> Option<[u32; 2]> {
        self.totems.spell_categories(spell)
    }

    fn totem_category_name(&self, row: u32) -> Option<String> {
        self.totems.category_name(row)
    }

    fn unit_cast(&self, guid: u64, channel: bool) -> Option<benilla_ui::script::UnitCast> {
        let casts = self.cast.unit_casts.as_deref()?;
        let schools = self.schools.as_deref().copied().unwrap_or_default();
        casts.live_cast(
            guid,
            channel,
            self.spells.as_deref(),
            schools,
            crate::windows::cast::LockTextSources {
                index: self.index.as_deref(),
                stores: &self.stores,
                go_templates: self.go_templates.as_deref(),
                locks: self.locks.as_deref(),
            },
        )
    }

    /// The auto-repeating spell, else the in-flight slot the cancel resolves (`0x7fe130`,
    /// `0x805f30`), as `SpellStopCasting` tests them.
    fn has_stoppable_cast(&self) -> bool {
        if self
            .cast
            .auto_repeat
            .as_deref()
            .is_some_and(|a| a.0.is_some())
        {
            return true;
        }
        let (Some(pending), Some(melee)) = (
            self.cast.pending.as_deref(),
            self.cast.queued_melee.as_deref(),
        ) else {
            return false;
        };
        let started = self
            .self_guid
            .as_ref()
            .and_then(|g| g.0)
            .and_then(|g| self.index.as_ref()?.0.get(&g).copied())
            .and_then(|e| self.casting.get(e).ok())
            .map(|c| c.spell_id);
        crate::spell::inflight(pending, melee, started).is_some()
    }

    /// The rune table and our `PLAYER_RUNE_REGEN` rates now, behind the player-mask lookup of the
    /// active player every rune verb opens with (`0x61306f`).
    fn runes(&self) -> Option<(benilla_ui::script::RuneState, benilla_ui::script::RuneRegen)> {
        let me = self.player_entity(self.self_guid.as_ref()?.0?)?;
        let fields = &self.stores.get(me).ok()?.0;
        let table = self
            .runes
            .as_ref()
            .map(|r| r.state.clone())
            .unwrap_or_default();
        Some((table, crate::windows::rune::regen_of(fields)))
    }

    fn banker(&self) -> Option<u64> {
        self.lent.bank.as_deref()?.banker
    }

    fn bank_bag_slots(&self) -> Option<u8> {
        Some(
            self.unit(self.active_player()?)?
                .player_bank_bag_slots_purchased()
                .unwrap_or(0),
        )
    }

    fn bank_slot_cost(&self, slot: u32) -> u32 {
        let row = u8::try_from(slot.saturating_sub(1)).unwrap_or(u8::MAX);
        self.bank_prices
            .as_ref()
            .and_then(|p| p.0.next_slot_price(row))
            .unwrap_or(0)
    }

    /// The active player, control, a banker and fewer than seven slots gate silently (`0x57bbe5`-`0x57bc10`); short of the price shows `ERR_BANKSLOT_INSUFFICIENT_FUNDS` (`0x57bc2a`); else `CMSG_BUY_BANK_SLOT` names the interact target (`0x57bc54`).
    fn purchase_bank_slot(&self) -> Option<&'static str> {
        let me = self.unit(self.active_player()?)?;
        let bank = self.lent.bank.as_deref()?;
        bank.banker.filter(|_| self.has_control())?;
        let slots = me.player_bank_bag_slots_purchased().unwrap_or(0);
        if slots >= 7 {
            return None;
        }
        if me.player_money().unwrap_or(0) < self.bank_slot_cost(u32::from(slots) + 1) {
            return Some("ERR_BANKSLOT_INSUFFICIENT_FUNDS");
        }
        let guid = self.tabard.target().unwrap_or(0);
        debug!("bank: purchase next bag slot at {guid:#x}");
        let _ = self
            .net
            .as_deref()?
            .0
            .send(benilla_session::net::ClientCommand::BuyBankSlot { guid });
        None
    }

    fn close_bank_interaction(&mut self) -> bool {
        let banker = self.lent.bank.as_deref().and_then(|b| b.banker);
        match (banker, self.tabard.target_mut()) {
            (Some(banker), Some(t)) => t.clear_in_call(banker),
            _ => false,
        }
    }

    fn clear_interact_target(&mut self, guid: u64) -> bool {
        self.tabard
            .target_mut()
            .is_some_and(|t| t.clear_in_call(guid))
    }

    fn item_tables(&self) -> Option<&benilla_ui::script::ItemTables> {
        self.item_tables.as_deref().map(|t| &t.tables)
    }

    fn item_set(
        &self,
        set_id: u32,
        global: &dyn Fn(&str) -> Option<String>,
    ) -> Option<benilla_ui::script::ItemSetView> {
        let me = self.self_guid.as_ref().and_then(|s| s.0).and_then(|g| {
            let &entity = self.index.as_ref()?.0.get(&g)?;
            self.stores.get(entity).ok()
        });
        let known = self.actions.as_deref().map(|a| &a.spells);
        static NONE: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
        let cost = self.cost_ctx();
        self.item_sets.as_ref()?.view(
            set_id,
            me,
            self.spells.as_deref(),
            known.unwrap_or(&NONE),
            global,
            &cost,
        )
    }

    fn item_object_charges(&self, guid: u64) -> Option<benilla_ui::script::ItemObjectCharges> {
        let fields = benilla_ui::frames::items::ObjectLookup::object(self, guid)?;
        let template = fields
            .object_entry()
            .zip(self.items.as_deref())
            .and_then(|(entry, items)| items.template_cached(entry));
        Some(crate::items::tooltip_charges(
            fields,
            template,
            self.enchants.as_deref(),
        ))
    }

    fn item_type_charges(&self, item_id: u32) -> Option<u32> {
        let (_, me) = self.me()?;
        let (objects, items, _) = self.containers.as_ref()?.item_reads();
        Some(benilla_ui::frames::items::item_type_charges(
            &me.0,
            objects,
            items.template_cached(item_id),
            item_id,
        ))
    }

    fn item_use_line(
        &self,
        spell_id: u32,
        strings: benilla_ui::script::GlobalStrings<'_>,
    ) -> Option<benilla_ui::script::ItemUseLine> {
        let records = self.item_records.as_ref()?;
        let me = self.self_guid.as_ref().and_then(|s| s.0).and_then(|g| {
            let &entity = self.index.as_ref()?.0.get(&g)?;
            self.stores.get(entity).ok()
        });
        let known = self.actions.as_deref().map(|a| &a.spells);
        static NONE: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
        records.use_line(
            spell_id,
            me,
            self.spells.as_deref(),
            known.unwrap_or(&NONE),
            strings,
            &self.cost_ctx(),
        )
    }

    fn item_record(
        &self,
        id: u32,
        tooltip: Option<benilla_ui::script::GlobalStrings<'_>>,
    ) -> Option<Option<benilla_ui::script::ItemTemplateView>> {
        let records = self.item_records.as_ref()?;
        let me = self.self_guid.as_ref().and_then(|s| s.0).and_then(|g| {
            let &entity = self.index.as_ref()?.0.get(&g)?;
            self.stores.get(entity).ok()
        });
        let known = self.actions.as_deref().map(|a| &a.spells);
        static NONE: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
        let cost = self.cost_ctx();
        Some(records.view(
            id,
            me,
            self.spells.as_deref(),
            known.unwrap_or(&NONE),
            tooltip,
            &cost,
        ))
    }

    fn item_equip_facts(&self, entry: u32) -> Option<Option<benilla_ui::script::EquipFacts>> {
        let items = self.items.as_deref()?;
        let icons = self.containers.as_ref()?.icons()?;
        Some(Some(benilla_ui::frames::items::equip_facts(
            items.template_cached(entry).map(|t| t.flags),
            icons.item_dbc.get(&entry),
        )))
    }

    fn item_object_container_items(&self, guid: u64) -> Option<Option<bool>> {
        Some(self.containers.as_ref()?.item_container_has_items(guid))
    }

    fn bind_location(&self) -> Option<String> {
        self.item_records
            .as_ref()?
            .bind_location()
            .map(str::to_string)
    }

    fn guild_bank_open(&self) -> bool {
        self.lent.guild_bank.as_deref().is_some_and(|b| b.is_open())
    }

    fn guild_bank_current_tab(&self) -> u8 {
        self.lent
            .guild_bank
            .as_deref()
            .map_or(0, |b| b.current_tab())
    }

    fn set_guild_bank_current_tab(&mut self, tab: u8) {
        if let Some(bank) = self.lent.guild_bank.as_deref_mut() {
            bank.set_current_tab(tab);
        }
    }

    fn guild_bank_num_tabs(&self) -> u8 {
        self.lent.guild_bank.as_deref().map_or(0, |b| b.num_tabs())
    }

    fn guild_bank_tab(&self, tab: u8) -> Option<benilla_ui::script::GuildBankTabView> {
        self.lent.guild_bank.as_deref()?.tab_view(tab)
    }

    fn guild_bank_item(&self, tab: u8, slot: u8) -> Option<(u32, u32)> {
        let s = self.lent.guild_bank.as_deref()?.slot(tab, slot)?;
        Some((s.item_id, s.count))
    }

    fn guild_bank_slot(&self, tab: u8, slot: u8) -> Option<benilla_ui::script::GuildBankSlotView> {
        let s = self.lent.guild_bank.as_deref()?.slot(tab, slot)?;
        self.guild_bank
            .as_ref()?
            .slot_view(s, self.commands.as_deref()?)
    }

    fn guild_bank_texture(&self, tab: u8, slot: u8) -> Option<String> {
        let s = self.lent.guild_bank.as_deref()?.slot(tab, slot)?;
        self.guild_bank.as_ref()?.texture(s.item_id)
    }

    fn item_locked(&self, guid: u64) -> Option<bool> {
        Some(self.pending.as_deref()?.is_locked(guid))
    }

    fn set_item_lock(&mut self, guid: u64, locked: bool) -> Option<bool> {
        let pending = self.pending.as_deref_mut()?;
        Some(if locked {
            pending.lock(guid)
        } else {
            pending.unlock(guid)
        })
    }

    fn guild_bank_locked(&self, tab: u8, slot: u8, item_id: u32) -> bool {
        self.lent
            .guild_bank
            .as_deref()
            .is_some_and(|b| b.is_locked(tab, slot, item_id))
    }

    fn set_guild_bank_lock(&mut self, tab: u8, slot: u8, item_id: u32, locked: bool) {
        if let Some(bank) = self.lent.guild_bank.as_deref_mut() {
            bank.set_lock(tab, slot, item_id, locked);
        }
    }

    fn guild_bank_withdrawals(&self) -> i32 {
        self.lent
            .guild_bank
            .as_deref()
            .map_or(0, |b| b.withdrawals_remaining())
    }

    fn guild_bank_money(&self) -> u64 {
        self.lent.guild_bank.as_deref().map_or(0, |b| b.money())
    }

    fn guild_bank_withdraw_money(&self) -> i32 {
        self.lent
            .guild_bank
            .as_deref()
            .map_or(0, |b| b.withdraw_money())
    }

    fn guild_bank_log_len(&self, tab: u8) -> usize {
        self.lent
            .guild_bank
            .as_deref()
            .map_or(0, |b| b.log_len(tab))
    }

    fn guild_bank_log(&self, tab: u8, index: u8) -> Option<benilla_ui::script::GuildBankLogView> {
        let row = self.lent.guild_bank.as_deref()?.log_row(tab, index)?;
        Some(
            self.guild_bank
                .as_ref()?
                .log_view(row, self.commands.as_deref()?),
        )
    }

    fn clear_guild_banker(&mut self) {
        if let Some(bank) = self.lent.guild_bank.as_deref_mut() {
            bank.clear_banker();
        }
    }

    fn guild_bank_query_text(&mut self, tab: u8) -> bool {
        let commands = self.commands.as_deref();
        match (self.lent.guild_bank.as_deref_mut(), commands) {
            (Some(bank), Some(net)) => bank.query_text(tab, net),
            _ => true,
        }
    }

    fn player_fields(&self) -> Option<benilla_ui::script::PlayerFields> {
        let me = self.unit(self.active_player()?)?;
        Some(crate::windows::items::player_fields(
            me,
            self.classes.as_deref(),
        ))
    }

    fn player_skill(&self, skill: u32) -> Option<Option<u32>> {
        let me = self.unit(self.active_player()?)?;
        Some(crate::windows::items::player_skill(me, skill))
    }

    fn player_proficiency(&self, class: u32) -> Option<Option<u32>> {
        self.unit(self.active_player()?)?;
        Some(
            self.proficiencies
                .as_deref()
                .and_then(|p| p.0.get(&class).copied()),
        )
    }

    fn player_rep_rank(&self, faction: u32) -> Option<u8> {
        self.unit(self.active_player()?)?;
        Some(crate::windows::items::player_rep_rank(
            self.reputations.as_deref(),
            self.factions.as_deref(),
            faction,
        ))
    }

    fn player_can_dual_wield(&self) -> Option<bool> {
        self.unit(self.active_player()?)?;
        Some(crate::windows::items::can_dual_wield(
            self.actions.as_deref(),
            self.spells.as_deref(),
        ))
    }

    fn player_equip_bypass(&self, class: u32, subclass: u32, slot: u32) -> Option<bool> {
        self.unit(self.active_player()?)?;
        Some(crate::windows::items::equip_bypass_allows(
            self.actions.as_deref(),
            self.spells.as_deref(),
            class,
            subclass,
            slot,
        ))
    }

    fn equip_race_admits(&self, mask: u32, race: u32, single: bool) -> Option<bool> {
        let races = self.races.as_deref()?;
        Some(benilla_ui::script::race_mask_admits(
            mask,
            race,
            single,
            races
                .0
                .race_rows()
                .iter()
                .map(|r| (u32::from(r.id), r.flags)),
        ))
    }

    fn equip_class_admits(&self, mask: u32, class: u32, single: bool) -> Option<bool> {
        let classes = self.classes.as_deref()?;
        Some(benilla_ui::script::class_mask_admits(
            mask,
            class,
            single,
            classes.0.names().iter().map(|n| n.id),
        ))
    }

    fn player_level(&self) -> Option<u32> {
        let me = self.unit(self.active_player()?)?;
        Some(me.unit_level().unwrap_or(0))
    }

    fn container(
        &self,
        bag: i64,
        anchor: std::time::Instant,
        ui_now: f64,
    ) -> Option<Option<benilla_ui::script::ContainerState>> {
        self.containers.as_ref()?.bag(
            &self.container_lent(),
            bag,
            crate::windows::items::BagRead::Held,
            (anchor, ui_now),
        )
    }

    fn container_slot(
        &self,
        bag: i64,
        slot: u32,
        anchor: std::time::Instant,
        ui_now: f64,
    ) -> Option<Option<benilla_ui::script::ContainerSlot>> {
        self.containers.as_ref()?.slot(
            &self.container_lent(),
            bag,
            slot,
            crate::windows::items::BagRead::Held,
            (anchor, ui_now),
        )
    }

    fn indexed_container(
        &self,
        bag: i64,
        anchor: std::time::Instant,
        ui_now: f64,
    ) -> Option<Option<benilla_ui::script::ContainerState>> {
        self.containers.as_ref()?.bag(
            &self.container_lent(),
            bag,
            crate::windows::items::BagRead::Index,
            (anchor, ui_now),
        )
    }

    fn indexed_container_slot(
        &self,
        bag: i64,
        slot: u32,
        anchor: std::time::Instant,
        ui_now: f64,
    ) -> Option<Option<benilla_ui::script::ContainerSlot>> {
        self.containers.as_ref()?.slot(
            &self.container_lent(),
            bag,
            slot,
            crate::windows::items::BagRead::Index,
            (anchor, ui_now),
        )
    }

    fn container_item_cooldown(
        &self,
        bag: i64,
        slot: u32,
        anchor: std::time::Instant,
        ui_now: f64,
    ) -> Option<benilla_ui::script::InventoryItemCooldown> {
        self.containers
            .as_ref()?
            .slot_cooldown(&self.container_lent(), bag, slot, (anchor, ui_now))
    }

    fn has_key(&self) -> Option<bool> {
        self.containers.as_ref()?.has_key()
    }

    fn currency_catalog(&self) -> Option<&benilla_ui::script::CurrencyCatalogView> {
        self.currency.catalog()
    }

    fn currency_holdings(&self) -> Option<benilla_ui::script::CurrencyHoldings> {
        let me = self.unit(self.active_player()?)?;
        let index = self.index.as_ref()?;
        Some(self.currency.holdings(me, |guid| {
            let &entity = index.0.get(&guid)?;
            Some(&self.stores.get(entity).ok()?.0)
        }))
    }

    fn ask_item_record(&self, id: u32) {
        self.currency.ask(id);
    }

    fn wait_item_record(&mut self, id: u32, wait: benilla_ui::script::ItemRecordWait) -> bool {
        let Some(waits) = self.record_waits.as_mut() else {
            return false;
        };
        waits.wait(id, crate::items::RecordWait::Ui(wait), wait.once());
        true
    }

    fn clear_banker(&mut self) {
        if let Some(b) = self.lent.bank.as_deref_mut() {
            b.clear();
        }
    }

    fn played_now(&self) -> Option<i64> {
        Some(self.played.as_deref()?.now())
    }

    fn send_played_time(&mut self) {
        if let Some(net) = self.net.as_deref() {
            let _ = net
                .0
                .send(benilla_session::net::ClientCommand::PlayedTime { show: true });
        }
    }

    fn refund_record(&self, item: u64) -> Option<Option<benilla_ui::script::RefundView>> {
        let records = self.lent.refunds.as_deref()?;
        let held = self.index.as_ref()?.0.contains_key(&item);
        Some(held.then(|| records.view(item)).flatten())
    }

    fn swap_gate(&self, src: (i64, u32), dst: (i64, u32)) -> Option<benilla_ui::script::SwapGate> {
        let (objects, items, _) = self.containers.as_ref()?.item_reads();
        let me = objects.player_object()?;
        Some(crate::windows::items::swap_gate(
            me,
            objects,
            items,
            self.enchants.as_deref(),
            src,
            dst,
        ))
    }

    fn auto_equip_gate(&self, bag: i64, slot: u32) -> Option<(benilla_ui::script::SwapGate, bool)> {
        let (objects, items, _) = self.containers.as_ref()?.item_reads();
        let me = objects.player_object()?;
        Some(crate::windows::items::auto_equip_gate(
            me,
            objects,
            items,
            self.enchants.as_deref(),
            bag,
            slot,
        ))
    }

    fn loot_window(&self) -> Option<Option<benilla_ui::script::LootState>> {
        Some(self.loot.as_ref()?.window())
    }

    fn loot_roll(&self, roll_id: i64) -> Option<Option<benilla_ui::script::LootRollEntry>> {
        Some(self.loot_rolls.as_ref()?.entry(roll_id))
    }

    fn loot_source(&self) -> Option<u64> {
        Some(self.loot.as_ref()?.source())
    }

    fn loot_fishing(&self) -> Option<bool> {
        Some(self.loot.as_ref()?.fishing())
    }

    fn master_loot_candidate(&mut self, index: u32) -> Option<Option<String>> {
        let waits = self.name_waits.as_deref_mut();
        Some(self.loot.as_mut()?.master_candidate(index, waits))
    }

    fn achievement_db(&self) -> Option<std::sync::Arc<benilla_ui::script::AchievementDb>> {
        self.achievements.db()
    }

    fn achievement_book(&self) -> Option<&benilla_ui::script::AchievementBook> {
        self.achievements.book()
    }

    fn achievement_book_mut(&mut self) -> Option<&mut benilla_ui::script::AchievementBook> {
        self.achievements.book_mut()
    }

    fn player_pvp_faction(&self, guid: u64) -> Option<i32> {
        self.player_side(guid).map(i32::from)
    }

    fn cached_player_name(&self, guid: u64) -> Option<String> {
        self.achievements.cached_name(guid)
    }

    fn player_name_or_ask(&mut self, guid: u64) -> Option<String> {
        self.achievements.name_or_ask(guid)
    }

    fn wait_achievement_name(
        &mut self,
        guid: u64,
        tooltip: benilla_ui::widget::FrameHandle,
    ) -> bool {
        self.achievements
            .wait_name(guid, tooltip, self.name_waits.as_deref_mut())
    }

    fn wait_quest_creature(
        &mut self,
        entry: u32,
        tooltip: benilla_ui::widget::FrameHandle,
    ) -> bool {
        let Some(waits) = self.name_waits.as_deref_mut() else {
            return false;
        };
        waits.wait(
            crate::units::names::NameKey::Creature(entry),
            crate::units::names::NameWait::QuestTooltip(tooltip),
        );
        true
    }

    fn query_inspect_achievements(&mut self, guid: u64) {
        self.achievements.query_inspect(guid);
    }

    fn char_title_count(&self) -> usize {
        self.char_titles
            .as_ref()
            .map_or(0, |t| t.0.char_titles().len())
    }

    fn char_title(&self, mask: i64) -> Option<benilla_ui::script::TitleRow> {
        let tables = self.char_titles.as_ref()?;
        crate::windows::title::title_row(&tables.0, mask)
    }

    fn player_titles(&self) -> Option<benilla_ui::script::PlayerTitles> {
        let entity = self.player_entity(self.active_player()?)?;
        Some(crate::windows::title::player_titles(
            &self.stores.get(entity).ok()?.0,
        ))
    }

    fn talent_info(&self) -> Option<&benilla_ui::script::TalentInfo> {
        self.talent.state.as_deref().map(|s| &s.0)
    }

    fn talent_info_mut(&mut self) -> Option<&mut benilla_ui::script::TalentInfo> {
        self.talent.state.as_deref_mut().map(|s| &mut s.0)
    }

    fn talent_unit(&self, pet: bool) -> Option<u64> {
        if pet {
            // The pet list's first guid held as a unit.
            let head = self.talent.pets.as_deref()?.head()?;
            let &entity = self.index.as_ref()?.0.get(&head)?;
            self.stores.get(entity).ok()?.0.is_unit().then_some(head)
        } else {
            let me = self.active_player()?;
            self.player_entity(me).map(|_| me)
        }
    }

    /// The talent tooltip's pet side (`0x5c60c0`): our player and the pet held, then the pet's
    /// list, the words past the add gate (`0x53b900`, `0x542ee0`), or a later rank on its
    /// family's skill lines (`0x726160`, `0x71a6b0`); a pet with no creature record walks its
    /// race and class (`0x71a6d2`).
    fn pet_spell_known_or_higher(&self, spell_id: u32) -> bool {
        self.pet_spell_known(spell_id).unwrap_or(false)
    }

    fn pet_family_category(&self) -> Option<i32> {
        let head = self.talent_unit(true)?;
        let &entity = self.index.as_ref()?.0.get(&head)?;
        let entry = self
            .stores
            .get(entity)
            .ok()?
            .0
            .object_entry()
            .filter(|&e| e != 0)?;
        let family = self
            .talent
            .names
            .as_ref()?
            .creature_record(entry)?
            .pet_family;
        Some(
            self.talent
                .families
                .as_ref()?
                .families
                .get(family)?
                .category,
        )
    }

    fn send_learn_talent(&mut self, pet: Option<u64>, talent_id: u32, rank: u32) {
        debug!("ui_talent: learn talent {talent_id} rank {rank} (pet {pet:?})");
        let Some(commands) = self.commands.as_deref() else {
            return;
        };
        let _ = commands.0.send(match pet {
            Some(pet_guid) => benilla_session::net::ClientCommand::PetLearnTalent {
                pet_guid,
                talent_id,
                rank,
            },
            None => benilla_session::net::ClientCommand::LearnTalent { talent_id, rank },
        });
    }

    fn send_learn_preview_talents(&mut self, pet: Option<u64>, talents: Vec<(u32, u32)>) {
        debug!("ui_talent: learn preview talents {talents:?} (pet {pet:?})");
        let Some(commands) = self.commands.as_deref() else {
            return;
        };
        let _ = commands.0.send(match pet {
            Some(pet_guid) => {
                benilla_session::net::ClientCommand::LearnPreviewTalentsPet { pet_guid, talents }
            }
            None => benilla_session::net::ClientCommand::LearnPreviewTalents { talents },
        });
    }

    fn character_points(&self) -> Option<(u32, u32)> {
        let entity = self.player_entity(self.active_player()?)?;
        let fields = &self.stores.get(entity).ok()?.0;
        Some((
            fields.player_talent_points().unwrap_or(0),
            fields.player_free_professions().unwrap_or(0),
        ))
    }

    fn glyph(&self, id: u32) -> Option<benilla_ui::script::GlyphView> {
        let spells = self.spells.as_deref().map(|s| &s.catalog);
        benilla_ui::frames::glyph::glyph_view(&self.glyphs.as_deref()?.catalog, spells, id)
    }

    fn glyph_slot(&self, id: u32) -> Option<benilla_ui::script::GlyphSlotView> {
        benilla_ui::frames::glyph::slot_view(&self.glyphs.as_deref()?.catalog, id)
    }

    fn glyph_sockets(&self) -> Option<benilla_ui::script::GlyphSockets> {
        let entity = self.player_entity(self.active_player()?)?;
        Some(benilla_ui::frames::glyph::sockets_of(
            &self.stores.get(entity).ok()?.0,
        ))
    }

    fn glyph_targeting(&self) -> Option<benilla_ui::script::GlyphTargeting> {
        crate::windows::glyph::targeting_of(
            self.cast.targeting.as_deref()?,
            &self.spells.as_deref()?.catalog,
        )
    }

    fn send_remove_glyph(&mut self, socket: u32) {
        debug!("ui_glyph: remove glyph from socket {socket}");
        if let Some(commands) = self.commands.as_deref() {
            let _ = commands
                .0
                .send(benilla_session::net::ClientCommand::RemoveGlyph { socket });
        }
    }

    fn send_set_title(&mut self, mask: i32) {
        debug!("ui_title: set title {mask}");
        if let Some(commands) = self.commands.as_deref() {
            let _ = commands
                .0
                .send(benilla_session::net::ClientCommand::SetTitle { mask_id: mask });
        }
    }

    fn player_combat_stats(&self) -> Option<benilla_ui::script::UnitCombatStats> {
        let entity = self.player_entity(self.active_player()?)?;
        let store = self.stores.get(entity).ok()?;
        let (sheet, items, commands) = (
            self.char_sheet.as_ref()?,
            self.items.as_deref()?,
            self.commands.as_deref()?,
        );
        let dual_wields =
            crate::windows::items::can_dual_wield(self.actions.as_deref(), self.spells.as_deref());
        Some(sheet.combat_stats(
            store,
            items,
            commands,
            self.classes.as_deref().map(|t| &t.0),
            dual_wields,
        ))
    }

    /// The `"pet"` token's unit, our charm else our summon (`0x60acc3`-`0x60acd3`), read at the call.
    fn pet_combat_stats(&self) -> Option<Option<benilla_ui::script::UnitCombatStats>> {
        let sheet = self.char_sheet.as_ref()?;
        let Some(me) = self.active_fields()? else {
            return Some(None);
        };
        let owner_class = me.unit_bytes_0().map(|b| ((b >> 8) & 0xff) as u8);
        let pet = me.unit_pet_guid().filter(|&g| g != 0);
        let store = pet
            .and_then(|g| self.index.as_ref()?.0.get(&g).copied())
            .and_then(|e| self.stores.get(e).ok())
            .filter(|s| s.0.is_unit());
        Some(store.map(|s| sheet.pet_combat_stats(s, owner_class)))
    }

    /// Any held unit's combat stats (`0x610300` et al.): our full sheet stats for our active
    /// player, pet stats for our pet, and the descriptor-only stats for any other held unit.
    fn unit_combat_stats(&self, guid: u64) -> Option<Option<benilla_ui::script::UnitCombatStats>> {
        let sheet = self.char_sheet.as_ref()?;
        let index = self.index.as_ref()?;
        if guid == 0 {
            return Some(None);
        }
        if self.active_player() == Some(guid) {
            return Some(self.player_combat_stats());
        }
        if let Some(Some(me)) = self.active_fields() {
            if me.unit_pet_guid() == Some(guid) {
                return self.pet_combat_stats();
            }
        }
        let store = index
            .0
            .get(&guid)
            .copied()
            .and_then(|e| self.stores.get(e).ok())
            .filter(|s| s.0.is_unit());
        Some(store.map(|s| sheet.unit_combat_stats(s)))
    }

    fn unit_summoned_by_active(&self, guid: u64) -> Option<bool> {
        let index = self.index.as_ref()?;
        let Some(active) = self.active_player() else {
            return Some(false);
        };
        let summoned = index
            .0
            .get(&guid)
            .copied()
            .and_then(|e| self.stores.get(e).ok())
            .filter(|s| s.0.is_unit())
            .is_some_and(|s| s.0.unit_summoned_by() == Some(active));
        Some(summoned)
    }

    fn inventory_slot(&self, slot: usize) -> Option<Option<benilla_ui::script::InvSlotView>> {
        let entity = self.player_entity(self.active_player()?)?;
        let store = self.stores.get(entity).ok()?;
        Some(self.char_sheet.as_ref()?.inventory_slot(
            store,
            self.items.as_deref()?,
            self.enchants.as_deref(),
            self.commands.as_deref()?,
            self.pending.as_deref()?,
            slot,
        ))
    }

    fn bank_bag_slot(&self, i: usize) -> Option<Option<benilla_ui::script::InvSlotView>> {
        let entity = self.player_entity(self.active_player()?)?;
        let store = self.stores.get(entity).ok()?;
        Some(self.char_sheet.as_ref()?.bank_bag_slot(
            store,
            self.items.as_deref()?,
            self.enchants.as_deref(),
            self.commands.as_deref()?,
            self.pending.as_deref()?,
            i,
        ))
    }

    fn weapon_enchants(&self) -> Option<[Option<benilla_ui::script::WeaponEnchant>; 2]> {
        let entity = self.player_entity(self.active_player()?)?;
        let store = self.stores.get(entity).ok()?;
        Some(self.char_sheet.as_ref()?.weapon_enchants(store))
    }

    fn skill_slot(&self, skill_id: u32) -> Option<benilla_ui::script::SkillLive> {
        let entity = self.player_entity(self.active_player()?)?;
        let fields = &self.stores.get(entity).ok()?.0;
        let catalog = self.skill_lines.as_deref().map(|l| &*l.catalog);
        Some(crate::windows::char::skill_slot(fields, catalog, skill_id))
    }

    fn skill_link_ranks(&self, skill_id: u32) -> Option<(u32, u32)> {
        let entity = self.player_entity(self.active_player()?)?;
        Some(crate::windows::char::link_ranks(
            &self.stores.get(entity).ok()?.0,
            skill_id,
        ))
    }

    fn skill_list(&self) -> Option<&benilla_ui::script::SkillList> {
        self.skills.as_deref().map(|l| &l.0)
    }

    fn combat_log(&self) -> Option<&benilla_ui::script::CombatLogStore> {
        self.combat_log.as_deref().map(|l| &l.store)
    }

    fn combat_log_mut(&mut self) -> Option<&mut benilla_ui::script::CombatLogStore> {
        self.combat_log.as_deref_mut().map(|l| &mut l.store)
    }

    fn cancel_combat_log_waits(&mut self, gone: &[u64]) {
        if let Some(log) = self.combat_log.as_deref_mut() {
            let waits = (
                self.record_waits.as_deref_mut(),
                self.name_waits.as_deref_mut(),
            );
            let _ = crate::spell::combat_log::cancel_waits(log, waits, gone);
        }
    }

    fn skill_list_mut(&mut self) -> Option<&mut benilla_ui::script::SkillList> {
        self.skills.as_deref_mut().map(|l| &mut l.0)
    }

    fn skill_points(&self) -> Option<u32> {
        let entity = self.player_entity(self.active_player()?)?;
        Some(
            self.stores
                .get(entity)
                .ok()?
                .0
                .player_free_professions()
                .unwrap_or(0),
        )
    }

    fn send_unlearn_skill(&mut self, skill_id: u32) {
        debug!("ui_char: abandon skill line {skill_id}");
        if let Some(commands) = self.commands.as_deref() {
            let _ = commands
                .0
                .send(benilla_session::net::ClientCommand::UnlearnSkill { skill_id });
        }
    }

    fn send_skill_request(&mut self, request: benilla_ui::script::SkillRequest) {
        let Some(commands) = self.commands.as_deref() else {
            return;
        };
        let _ = commands.0.send(match request {
            benilla_ui::script::SkillRequest::BuyRanks(lines) => {
                benilla_session::net::ClientCommand::SkillBuyRank { lines }
            }
            benilla_ui::script::SkillRequest::BuyTier(line) => {
                benilla_session::net::ClientCommand::SkillBuyStep { line }
            }
        });
    }

    fn mail_inbox_counts(&self) -> Option<(usize, u32)> {
        Some(self.mail.as_ref()?.counts())
    }

    fn mail_row(
        &mut self,
        index: usize,
        read: benilla_ui::script::MailRead,
        text: &dyn Fn(&str) -> Option<String>,
        military: bool,
    ) -> Option<Option<benilla_ui::script::MailInboxRow>> {
        let waits = self.record_waits.as_deref_mut();
        let name_waits = self.name_waits.as_deref_mut();
        let social = self.social.state();
        Some(
            self.mail
                .as_mut()?
                .row(index, read, text, military, waits, name_waits, social),
        )
    }

    fn mail_mark_read(&mut self, index: usize) -> Option<Vec<&'static str>> {
        Some(self.mail.as_mut()?.mark_read(index))
    }

    fn mail_mark_delete_pending(&mut self, index: usize) -> Option<()> {
        self.mail.as_mut()?.mark_delete_pending(index);
        Some(())
    }

    fn mail_send(&mut self, packet: benilla_ui::script::MailPacket) -> Option<()> {
        self.mail.as_mut()?.send(packet);
        Some(())
    }

    fn mail_complain(&mut self, message_id: u32) -> Option<benilla_ui::script::MailComplaint> {
        let social = self.social.state_mut();
        Some(self.mail.as_mut()?.complain(message_id, social))
    }

    fn mail_close(&mut self) -> Option<Option<bool>> {
        let mail = self.mail.as_mut()?;
        let Some(mailbox) = mail.mailbox() else {
            return Some(None);
        };
        // The clear on the mailbox (`0x571a5e`); its window leg runs in the verb.
        let held = self
            .tabard
            .target_mut()
            .is_some_and(|t| t.clear_in_call(mailbox));
        mail.end_session();
        Some(Some(held))
    }

    fn mail_close_query(&mut self) {
        if let Some(mail) = self.mail.as_mut() {
            mail.close_query();
        }
    }

    fn auction_auctioneer(&self) -> Option<Option<u64>> {
        Some(self.auction.as_ref()?.auctioneer())
    }

    fn auction_counts(&self, list: usize) -> Option<(usize, u32)> {
        Some(self.auction.as_ref()?.counts(list))
    }

    fn auction_row(
        &mut self,
        list: usize,
        index: usize,
        info: bool,
    ) -> Option<Option<benilla_ui::script::AuctionItemRow>> {
        let waits = self.name_waits.as_deref_mut();
        Some(self.auction.as_mut()?.row(list, index, info, waits))
    }

    fn auction_find(&self, list: usize, auction_id: u32) -> Option<Option<usize>> {
        Some(self.auction.as_ref()?.find(list, auction_id))
    }

    fn auction_deposit_rate(&self) -> Option<Option<u32>> {
        Some(self.auction.as_ref()?.deposit_rate())
    }

    fn auction_can_send(&self, list: usize) -> Option<(bool, bool)> {
        Some(self.auction.as_ref()?.can_send(list))
    }

    fn auction_criteria(&self, list: usize) -> Option<Vec<(u8, bool)>> {
        Some(self.auction.as_ref()?.criteria(list))
    }

    fn set_auction_criteria(&mut self, list: usize, criteria: Vec<(u8, bool)>) -> Option<()> {
        self.auction.as_mut()?.set_criteria(list, criteria);
        Some(())
    }

    fn auction_sort(&mut self, list: usize) -> Option<()> {
        self.auction.as_mut()?.sort(list);
        Some(())
    }

    fn auction_send(&mut self, packet: benilla_ui::script::AuctionPacket) -> Option<()> {
        self.auction.as_mut()?.send(packet);
        Some(())
    }

    fn auction_multisell_start(
        &mut self,
        sell: benilla_ui::script::AuctionMultiSell,
    ) -> Option<()> {
        self.auction.as_mut()?.multisell_start(sell);
        Some(())
    }

    fn auction_sell_next(&mut self) -> Option<benilla_ui::script::AuctionSellStep> {
        Some(self.auction.as_mut()?.sell_next())
    }

    fn auction_pending_sell(&mut self, end: bool) -> Option<bool> {
        Some(self.auction.as_mut()?.pending_sell(end))
    }

    fn auction_clear_target(&mut self) -> Option<bool> {
        let auctioneer = self.auction.as_ref()?.auctioneer();
        // The clear on the auctioneer (`0x59f189`); its window leg runs in the verb.
        Some(auctioneer.is_some_and(|guid| {
            self.tabard
                .target_mut()
                .is_some_and(|t| t.clear_in_call(guid))
        }))
    }

    fn auction_end_session(&mut self) -> Option<()> {
        self.auction.as_mut()?.end_session();
        Some(())
    }

    fn auction_expired(&mut self, auction_id: u32) -> Option<Vec<&'static str>> {
        Some(self.auction.as_mut()?.expired(auction_id))
    }

    fn mail_has_new(&self) -> Option<bool> {
        Some(self.mail.as_ref()?.has_new())
    }

    fn mail_latest_senders(
        &mut self,
        text: &dyn Fn(&str) -> Option<String>,
    ) -> Option<Vec<Option<String>>> {
        let waits = self.name_waits.as_deref_mut();
        Some(self.mail.as_mut()?.latest_senders(text, waits))
    }

    fn mail_stationeries(
        &mut self,
        rebuild: bool,
    ) -> Option<Vec<benilla_ui::script::StationeryView>> {
        Some(self.mail.as_mut()?.stationeries(rebuild))
    }

    fn mail_packages(&self) -> Option<Vec<benilla_ui::script::PackageView>> {
        Some(self.mail.as_ref()?.packages())
    }

    fn trade_cells(&self) -> Option<benilla_ui::script::TradeCells> {
        Some(self.trade_cells.as_deref()?.cells())
    }

    fn trade_item_facts(&self, item: u64) -> Option<benilla_ui::script::TradeItemFacts> {
        let index = self.index.as_ref()?;
        let fields = index
            .0
            .get(&item)
            .and_then(|&e| self.stores.get(e).ok())
            .map(|s| &s.0);
        let held = |guid: u64| {
            index
                .0
                .get(&guid)
                .and_then(|&e| self.stores.get(e).ok())
                .is_some()
        };
        let template = fields
            .and_then(|f| f.object_entry())
            .zip(self.items.as_deref())
            .and_then(|(entry, items)| items.template_cached(entry));
        Some(fields.map_or_else(Default::default, |f| {
            crate::windows::trade::item_facts(
                f,
                template,
                self.active_player(),
                self.enchants.as_deref(),
                self.spells.as_deref(),
                &held,
            )
        }))
    }

    fn bound_trade_stamp(&self, item: u64) -> Option<Option<u32>> {
        let index = self.index.as_ref()?;
        let fields = index
            .0
            .get(&item)
            .and_then(|&e| self.stores.get(e).ok())
            .map(|s| &s.0);
        let me = self.active_player();
        Some(fields.and_then(|f| {
            let template = f
                .object_entry()
                .zip(self.items.as_deref())
                .and_then(|(entry, items)| items.template_cached(entry));
            crate::windows::socket::trade_stamp(f, me, template, self.enchants.as_deref())
        }))
    }

    fn ask_refund_record(&mut self, item: u64) {
        let entry = self
            .index
            .as_ref()
            .and_then(|i| i.0.get(&item))
            .and_then(|&e| self.stores.get(e).ok())
            .and_then(|s| s.0.object_entry());
        let refundable = entry
            .zip(self.items.as_deref())
            .is_some_and(|(entry, items)| crate::windows::socket::refundable(items, entry));
        let Some(commands) = self.commands.as_deref() else {
            return;
        };
        if let (true, Some(records)) = (refundable, self.lent.refunds.as_deref_mut()) {
            records.ask(item, commands);
        }
    }

    fn binder_in_reach(&self) -> bool {
        self.talk.binder_in_reach()
    }

    fn confirm_binder(&self) {
        self.talk.confirm_binder();
    }

    fn talent_master_in_reach(&self) -> bool {
        self.talk.talent_master_in_reach()
    }

    fn confirm_talent_wipe(&self) -> Option<&'static str> {
        self.talk.confirm_talent_wipe()
    }

    fn instance_boot_secs(&self) -> u32 {
        self.dialogs.instance_boot_secs()
    }

    fn area_spirit_healer_secs(&self) -> u32 {
        self.lent.spirit.as_deref().map_or(0, |s| s.secs(s.now()))
    }

    fn area_spirit_poll_drop(&mut self) -> Option<bool> {
        let spirit = self.lent.spirit.as_deref_mut()?;
        Some(crate::windows::dialog_verbs::poll_drop(
            spirit,
            &self.dialogs.spirit,
        ))
    }

    fn accept_area_spirit_heal(&mut self, cancelled: bool) {
        if let Some(spirit) = self.lent.spirit.as_deref_mut() {
            self.dialogs.accept(spirit, cancelled);
        }
    }

    fn spirit_cancel_has_body(&self) -> bool {
        self.dialogs.has_body()
    }

    fn cancel_area_spirit_heal(&self) {
        self.dialogs.cancel_area_spirit_heal();
    }

    fn active_player_held(&self) -> bool {
        self.self_guid
            .as_ref()
            .and_then(|g| g.0)
            .is_some_and(|g| self.player_entity(g).is_some())
    }

    fn tabard_guild_record(&self) -> Option<[i32; 5]> {
        self.tabard.guild_record()
    }

    fn tabard_save_pending(&self) -> bool {
        self.tabard.save_pending()
    }

    fn save_tabard(&mut self, design: [i32; 5]) -> Option<Result<(), &'static str>> {
        self.tabard.save(design)
    }

    fn close_tabard(&mut self) -> u32 {
        self.tabard.close()
    }

    fn dress_up(
        &mut self,
        pane: benilla_ui::widget::FrameHandle,
        intent: benilla_ui::script::DressUpIntent,
        unit: Option<u64>,
    ) {
        // The dual-wield read needs the pane's unit to be the active player (`0x5984ee`, `0x5984f8`).
        let pane_is_player = unit.is_some() && unit == self.self_guid.as_deref().and_then(|g| g.0);
        let waits = self.record_waits.as_deref_mut();
        let actions = self.actions.as_deref();
        self.dressup
            .dress_up(pane.bits(), intent, waits, actions, pane_is_player);
    }

    fn barber(&self) -> Option<benilla_ui::script::BarberRead<'_>> {
        self.barber.read()
    }

    fn gossip(&self) -> Option<benilla_ui::script::GossipRead<'_>> {
        self.gossip.read()
    }

    fn select_gossip_option(&mut self, slot: usize, code: Option<String>) {
        self.gossip.select_option(slot, code);
    }

    fn select_gossip_quest(&mut self, row: usize) {
        let own_player = self.me().is_some();
        self.gossip.select_quest(row, own_player);
    }

    fn item_text(&self) -> Option<benilla_ui::script::ItemTextRead> {
        self.item_text.read()
    }

    fn item_text_creator(&mut self) -> Option<String> {
        self.item_text.creator(self.name_waits.as_deref_mut())
    }

    fn item_text_turn(&mut self, next: bool) -> bool {
        self.item_text.turn(next, self.actions.as_deref())
    }

    fn close_item_text(&mut self) -> u32 {
        self.item_text.close(self.tabard.target_mut())
    }

    fn player_money(&self) -> Option<u64> {
        // No player held answers nothing: the caller's zero purse in the client, a fixture's pushed one in a test.
        let me = self.active_player().and_then(|g| self.unit(g))?;
        Some(u64::from(me.player_money().unwrap_or(0)))
    }

    fn merchant_open(&self) -> Option<bool> {
        Some(self.merchant.as_ref()?.open())
    }

    fn merchant_len(&self, list: benilla_ui::script::MerchantList) -> Option<usize> {
        Some(self.merchant.as_ref()?.len(list))
    }

    fn merchant_row(
        &mut self,
        list: benilla_ui::script::MerchantList,
        index: usize,
        ask: bool,
    ) -> Option<Option<benilla_ui::script::MerchantItem>> {
        let waits = self.record_waits.as_deref_mut();
        Some(self.merchant.as_mut()?.row(list, index, ask, waits))
    }

    fn can_merchant_repair(&self) -> Option<bool> {
        Some(self.merchant.as_ref()?.can_repair())
    }

    fn repair_all_cost(&self) -> Option<Option<(u32, bool)>> {
        Some(self.merchant.as_ref()?.repair_all_cost())
    }

    fn repair_cost(&self, at: benilla_ui::script::RepairAt) -> Option<u32> {
        Some(self.merchant.as_ref()?.repair_cost(at))
    }

    fn merchant_act(
        &mut self,
        act: benilla_ui::script::MerchantAct,
    ) -> Option<benilla_ui::script::MerchantOutcome> {
        let target = self.tabard.target_mut();
        Some(self.merchant.as_mut()?.act(act, target))
    }

    fn taxi_map(&self) -> Option<Option<&benilla_ui::script::TaxiUiState>> {
        Some(self.taxi.as_ref()?.map())
    }

    fn taxi_node_cost(&self, slot: u32) -> Option<i64> {
        Some(self.taxi.as_ref()?.cost(slot))
    }

    fn taxi_act(
        &mut self,
        act: benilla_ui::script::TaxiAct,
    ) -> Option<benilla_ui::script::TaxiOutcome> {
        let target = self.tabard.target_mut();
        Some(self.taxi.as_mut()?.act(act, target))
    }

    fn petition_view(&self) -> Option<benilla_ui::script::PetitionState> {
        Some(self.petition.as_ref()?.view())
    }

    fn petition_vendor_open(&self) -> Option<bool> {
        Some(self.petition.as_ref()?.vendor_open())
    }

    fn petition_vendor_count(&self) -> Option<usize> {
        Some(self.petition.as_ref()?.vendor_count())
    }

    fn petition_item(
        &mut self,
        index: u32,
    ) -> Option<Option<benilla_ui::script::PetitionVendorItem>> {
        let waits = self.record_waits.as_deref_mut();
        Some(self.petition.as_ref()?.item(index, waits))
    }

    fn petition_act(
        &mut self,
        act: benilla_ui::script::PetitionRequest,
    ) -> Option<benilla_ui::script::PetitionOutcome> {
        let target = self.selection.as_deref().and_then(|s| s.guid);
        let designer = self.tabard.vendor();
        let interact = self.tabard.target_mut();
        let cx = crate::windows::petition::ActContext {
            target,
            designer,
            interact,
        };
        Some(self.petition.as_mut()?.act(act, cx))
    }

    fn trainer(&self) -> Option<Option<&benilla_ui::script::TrainerWindow>> {
        Some(Some(self.trainer.as_ref()?.window()))
    }

    fn trainer_mut(&mut self) -> Option<Option<&mut benilla_ui::script::TrainerWindow>> {
        Some(Some(self.trainer.as_mut()?.window_mut()))
    }

    fn trainer_service_live(
        &self,
        position: usize,
    ) -> Option<Option<benilla_ui::script::TrainerServiceLive>> {
        let empty = std::collections::BTreeSet::new();
        let known = self.actions.as_deref().map_or(&empty, |a| &a.spells);
        Some(self.trainer.as_ref()?.service_live(position, known))
    }

    fn trainer_description(
        &mut self,
        position: usize,
        global: benilla_ui::script::GlobalStrings<'_>,
    ) -> Option<Option<String>> {
        let empty = std::collections::BTreeSet::new();
        let known = self.actions.as_deref().map_or(&empty, |a| &a.spells);
        let cost = crate::spell::usable::PowerCostCtx {
            player: None,
            slots: self.slots.as_deref(),
            bound: self.bound.as_deref(),
            pet_bar: self.pet_bar.as_deref(),
            catalog: self.spells.as_deref().map(|s| &s.catalog),
            skill_lines: self.skill_lines.as_deref().map(|l| &*l.catalog),
            items: self.items.as_deref(),
        };
        let waits = self.record_waits.as_deref_mut();
        Some(
            self.trainer
                .as_ref()?
                .description(position, known, waits, global, &cost),
        )
    }

    fn trainer_buy(&mut self, spell_id: u32) -> bool {
        let Some(t) = self.trainer.as_ref() else {
            return false;
        };
        t.buy(spell_id);
        true
    }

    fn trainer_open(&self) -> Option<bool> {
        Some(self.trainer.as_ref()?.is_open())
    }

    fn trainer_release_target(&mut self) -> bool {
        let target = self.tabard.target_mut();
        self.trainer
            .as_mut()
            .is_some_and(|t| t.release_target(target))
    }

    fn trainer_zero(&mut self) {
        if let Some(t) = self.trainer.as_mut() {
            t.zero();
        }
    }

    fn trainer_open_self(&mut self) {
        if let Some(t) = self.trainer.as_mut() {
            t.open_self();
        }
    }

    fn difficulty_change_cooldown_secs(&self) -> Option<u32> {
        self.party.difficulty_cooldown_remaining()
    }

    fn trade_skill(&self) -> Option<&benilla_ui::script::TradeSkillList> {
        self.trade.as_deref().map(|t| &t.list)
    }

    fn trade_skill_mut(&mut self) -> Option<&mut benilla_ui::script::TradeSkillList> {
        self.trade.as_deref_mut().map(|t| &mut t.list)
    }

    fn trade_skill_line(&self) -> benilla_ui::script::TradeSkillLineView {
        match self.trade.as_deref() {
            Some(t) => self.trade_live.line_view(&t.list),
            None => benilla_ui::script::TradeSkillLineView::default(),
        }
    }

    fn trade_skill_recipe(
        &self,
        spell_id: u32,
    ) -> Option<benilla_ui::script::TradeSkillRecipeView> {
        self.trade_live.recipe(spell_id)
    }

    fn trade_skill_reagent(
        &mut self,
        _spell_id: u32,
        item: u32,
    ) -> benilla_ui::script::TradeSkillReagentView {
        self.trade_live
            .reagent(item, self.record_waits.as_deref_mut())
    }

    fn trade_skill_tools(&mut self, spell_id: u32) -> Vec<(String, bool)> {
        self.trade_live
            .tools(spell_id, self.record_waits.as_deref_mut())
    }

    fn trade_skill_description(
        &self,
        spell_id: u32,
        global: benilla_ui::script::GlobalStrings<'_>,
    ) -> Option<String> {
        let empty = std::collections::BTreeSet::new();
        let known = self.actions.as_deref().map_or(&empty, |a| &a.spells);
        let cost = self.cost_ctx();
        self.trade_live.description(spell_id, known, global, &cost)
    }

    fn trade_skill_list_link(&self) -> Option<String> {
        let list = &self.trade.as_deref()?.list;
        let empty = std::collections::BTreeSet::new();
        let known = self.actions.as_deref().map_or(&empty, |a| &a.spells);
        self.trade_live.list_link(list.opener, known)
    }

    fn trade_skill_linked(&self) -> Option<Option<String>> {
        let list = &self.trade.as_deref()?.list;
        if !list.is_linked() {
            return None;
        }
        Some(
            self.names
                .as_deref()
                .and_then(|n| n.peek(list.owner).map(str::to_string)),
        )
    }

    fn trade_skill_filter_spell(
        &self,
        spell_id: u32,
        min: i32,
        max: i32,
        name: Option<&str>,
        global: benilla_ui::script::GlobalStrings<'_>,
    ) -> bool {
        let empty = std::collections::BTreeSet::new();
        let known = self.actions.as_deref().map_or(&empty, |a| &a.spells);
        let cost = self.cost_ctx();
        self.trade_live
            .filter_spell(spell_id, min, max, name, known, global, &cost)
    }

    fn close_gossip(&mut self) -> u32 {
        use crate::windows::session::NpcSession;
        let giver_held = self.lent.giver.as_deref().and_then(|q| q.npc()).is_some();
        self.gossip.close(self.tabard.target_mut(), giver_held)
    }

    fn set_barber_dials(&mut self, dials: [u8; 5]) {
        self.barber.set_dials(dials);
    }

    fn set_barber_skin_style(&mut self, data: u8) {
        self.barber.set_skin_style(data);
    }

    fn send_alter_appearance(&mut self, styles: [u32; 4]) {
        self.barber.send(styles);
    }

    fn close_barber_shop(&mut self) -> bool {
        self.barber.close()
    }

    fn hair_customization(&self) -> Option<&str> {
        self.barber.hair_customization()
    }

    fn facial_hair_customization(&self) -> Option<&str> {
        self.barber.facial_hair_customization()
    }

    fn apply_guild_color(&mut self, design: [i32; 5]) {
        self.tabard.apply_guild_color(design);
    }
}

impl MainState<'_> {
    /// The rebuild's writes, `None` while any is missing.
    fn row_writes(&mut self) -> Option<crate::windows::quest_log::rows::RowWrites<'_>> {
        let Self {
            signals,
            marks,
            expiries,
            ..
        } = self;
        Some(crate::windows::quest_log::rows::RowWrites {
            marks: marks.as_deref_mut()?,
            expiries: expiries.as_deref_mut()?,
            signals: signals.as_deref_mut()?,
        })
    }
}

/// The interact target (`0xbd07a8`) through the `World` lent to the running call, `None` outside one.
#[cfg(test)]
pub(crate) fn interact_target() -> Option<Option<u64>> {
    benilla_ui::script::read_live(|l| l.interact_target())
}

/// A handler's write to state the VM owns, run in turn with the events around it.
type VmWrite = Box<dyn FnOnce(&mut UiScript) + Send + Sync>;

/// A step that needs the whole `World`, run in turn with the events around it.
type WorldStep = Box<dyn FnOnce(&mut World) + Send + Sync>;

/// One queued call into the VM.
enum UiEvent {
    Fire(&'static str, Vec<ScriptValue>),
    /// An event fired once for each token naming the unit, the token first (`0x60bb70`), the tokens read as it fires.
    Unit(u64, &'static str, Vec<ScriptValue>),
    /// A unit field's script watch (`0x60c240`, `0x60c280`): [`UiEvent::Unit`] for a unit the
    /// script events registered (`0x614190`), nothing for any other.
    Watch(u64, &'static str),
    /// The cursor clear a handler runs beside its event (`0x520fab`).
    ClearCursor,
    /// A write to what the VM owns, such as the battlefield list a list packet fills (`0x54e390`).
    Write(VmWrite),
    /// A system chat line, its template read off the VM and filled (`0x5498f6`, `0x5cfb20`).
    SystemLine(&'static str, Vec<LineArg>),
    /// A step over the `World`, such as the unit pushes an event's tokens read.
    World(WorldStep),
    /// One cast or channel edge applied to the caster's cast state, its events fired in turn.
    CastEdge(crate::windows::cast::CastBarEdge),
    /// A chat line through the chat add at its step (`0x509dd0` runs inside its caller).
    Chat(crate::windows::chat::ChatLine),
}

/// An argument a system line's template takes.
pub(crate) enum LineArg {
    S(String),
    D(i64),
}

/// The events this frame's handlers fired, in order; the drain empties it after each handler.
#[derive(Resource, Default)]
pub(crate) struct UiEvents(Vec<UiEvent>);

impl UiEvents {
    /// What waits now, taken: an applier's own raises then queue and fire apart from it.
    pub(crate) fn set_aside(&mut self) -> Self {
        Self(std::mem::take(&mut self.0))
    }

    /// Put what [`Self::set_aside`] took back ahead of anything queued since.
    pub(crate) fn put_back(&mut self, earlier: Self) {
        let later = std::mem::replace(&mut self.0, earlier.0);
        self.0.extend(later);
    }

    /// Nothing waits.
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Fire `event` once the calling handler's changes have applied, before the next handler runs.
    pub(crate) fn fire(&mut self, event: &'static str, args: Vec<ScriptValue>) {
        self.0.push(UiEvent::Fire(event, args));
    }

    /// The unit-signal send (`0x60bf10`): `event` once to each token naming `guid` as it fires, the
    /// token ahead of `args` (`0x60bb70`), in turn with the events around it; a guid no token names
    /// fires nothing.
    pub(crate) fn unit_signal(&mut self, guid: u64, event: &'static str, args: Vec<ScriptValue>) {
        self.0.push(UiEvent::Unit(guid, event, args));
    }

    /// A unit field's script watch firing `event` ([`UiEvent::Watch`]).
    pub(crate) fn watch_signal(&mut self, guid: u64, event: &'static str) {
        self.0.push(UiEvent::Watch(guid, event));
    }

    /// Clear the cursor in turn with the events around it.
    pub(crate) fn clear_cursor(&mut self) {
        self.0.push(UiEvent::ClearCursor);
    }

    /// Add the system chat line `key`'s template names, filled with `args` as the handler runs.
    pub(crate) fn system_line(&mut self, key: &'static str, args: Vec<LineArg>) {
        self.0.push(UiEvent::SystemLine(key, args));
    }

    /// Write state the VM owns in turn with the events around it; `write` may fire its own.
    pub(crate) fn write(&mut self, write: impl FnOnce(&mut UiScript) + Send + Sync + 'static) {
        self.0.push(UiEvent::Write(Box::new(write)));
    }

    /// Add `line` through the chat add in turn with the events around it (`0x509dd0`).
    pub(crate) fn chat(&mut self, line: crate::windows::chat::ChatLine) {
        self.0.push(UiEvent::Chat(line));
    }

    /// The kind and text of every chat event line queued, in order.
    #[cfg(test)]
    pub(crate) fn chat_events(
        &self,
    ) -> Vec<(
        Option<benilla_ui::frames::chat::event::ChatEventKind>,
        String,
    )> {
        self.0
            .iter()
            .filter_map(|e| match e {
                UiEvent::Chat(crate::windows::chat::ChatLine::Event(e)) => {
                    Some((e.kind, e.text.clone()))
                }
                _ => None,
            })
            .collect()
    }

    /// The text of every chat event line queued, in order.
    #[cfg(test)]
    pub(crate) fn chat_texts(&self) -> Vec<String> {
        self.chat_events().into_iter().map(|(_, t)| t).collect()
    }

    /// Every chat line queued, taken in order; the rest stays.
    #[cfg(test)]
    pub(crate) fn take_chat(&mut self) -> Vec<crate::windows::chat::ChatLine> {
        let mut out = Vec::new();
        let mut kept = Vec::new();
        for e in std::mem::take(&mut self.0) {
            match e {
                UiEvent::Chat(line) => out.push(line),
                other => kept.push(other),
            }
        }
        self.0 = kept;
        out
    }

    /// Run `step` over the `World` in turn with the events around it; what it queues fires next.
    pub(crate) fn world(&mut self, step: impl FnOnce(&mut World) + Send + Sync + 'static) {
        self.0.push(UiEvent::World(Box::new(step)));
    }

    /// Apply a cast or channel edge to its caster in turn with the events around it, as the
    /// handler or press that made it does; its `UNIT_SPELLCAST_*` events fire next.
    pub(crate) fn cast_edge(&mut self, edge: crate::windows::cast::CastBarEdge) {
        self.0.push(UiEvent::CastEdge(edge));
    }

    /// The cast refusals queued, taken.
    #[cfg(test)]
    pub(crate) fn take_refusals(&mut self) -> Vec<crate::windows::action::CastFail> {
        let mut out = Vec::new();
        self.0.retain(|e| match e {
            UiEvent::CastEdge(crate::windows::cast::CastBarEdge::Refused { fail, .. }) => {
                out.push(*fail);
                false
            }
            _ => true,
        });
        out
    }

    /// The press steps queued (a send's rest, an attempt's rest), taken in order.
    #[cfg(test)]
    pub(crate) fn take_press_steps(&mut self) -> Vec<crate::windows::cast::CastBarEdge> {
        let mut out = Vec::new();
        self.0.retain(|e| match e {
            UiEvent::CastEdge(edge) if edge.is_step() => {
                out.push(edge.clone());
                false
            }
            _ => true,
        });
        out
    }

    /// The cast edges queued, in order.
    #[cfg(test)]
    pub(crate) fn cast_edges(&self) -> Vec<crate::windows::cast::CastBarEdge> {
        self.0
            .iter()
            .filter_map(|e| match e {
                UiEvent::CastEdge(edge) => Some(edge.clone()),
                _ => None,
            })
            .collect()
    }

    /// Run the queued `World` steps in order, each replaced in place by what it queued; the rest
    /// stays queued.
    #[cfg(test)]
    pub(crate) fn run_steps(world: &mut World) {
        let queued = world.resource_mut::<UiEvents>().set_aside();
        let mut kept = Vec::new();
        for event in queued.0 {
            match event {
                UiEvent::World(step) => {
                    step(world);
                    kept.extend(world.resource_mut::<UiEvents>().set_aside().0);
                }
                other => kept.push(other),
            }
        }
        world.resource_mut::<UiEvents>().put_back(UiEvents(kept));
    }

    /// The queue entry by entry, for a test that reads the state between two.
    #[cfg(test)]
    pub(crate) fn one_by_one(self) -> impl Iterator<Item = Self> {
        self.0.into_iter().map(|e| Self(vec![e]))
    }

    /// The queued events as `NAME arg ...`, any other entry as `<world>`, in order.
    #[cfg(test)]
    pub(crate) fn lines(&self) -> Vec<String> {
        self.0
            .iter()
            .map(|e| {
                let (head, args) = match e {
                    UiEvent::Fire(name, args) => (name.to_string(), args),
                    UiEvent::Unit(guid, name, args) => (format!("{name}@{guid:#x}"), args),
                    UiEvent::Watch(guid, name) => return format!("{name}@{guid:#x}"),
                    _ => return "<world>".to_string(),
                };
                std::iter::once(head)
                    .chain(args.iter().map(|a| match a {
                        ScriptValue::Int(i) => i.to_string(),
                        ScriptValue::Str(s) => s.clone(),
                        other => format!("{other:?}"),
                    }))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    /// Every queued `event`, taken in order with the unit a per-token one names; the rest stays.
    #[cfg(test)]
    pub(crate) fn take_fired(&mut self, event: &str) -> Vec<(Option<u64>, Vec<ScriptValue>)> {
        let mut out = Vec::new();
        self.0.retain_mut(|e| match e {
            UiEvent::Fire(name, args) if *name == event => {
                out.push((None, std::mem::take(args)));
                false
            }
            UiEvent::Unit(guid, name, args) if *name == event => {
                out.push((Some(*guid), std::mem::take(args)));
                false
            }
            UiEvent::Watch(guid, name) if *name == event => {
                out.push((Some(*guid), Vec::new()));
                false
            }
            _ => true,
        });
        out
    }

    /// Every queued VM write applied to `script` in order, taken; the rest stays.
    #[cfg(test)]
    pub(crate) fn apply_writes(&mut self, script: &mut UiScript) {
        for event in std::mem::take(&mut self.0) {
            match event {
                UiEvent::Write(write) => write(script),
                other => self.0.push(other),
            }
        }
    }

    /// The fired event names, in order.
    #[cfg(test)]
    pub(crate) fn names(&self) -> Vec<&'static str> {
        self.0.iter().map(name_of).collect()
    }

    /// [`Self::walk_for_test`] up to the first `event`: every step ahead of it runs, and it and the
    /// rest stay queued, so a test reads the state its listener would. False when none comes.
    #[cfg(test)]
    pub(crate) fn walk_to_for_test(world: &mut World, event: &str) -> bool {
        let mut events = std::collections::VecDeque::from(std::mem::take(
            &mut world.resource_mut::<UiEvents>().0,
        ));
        while let Some(e) = events.pop_front() {
            match e {
                UiEvent::Fire(name, _) if name == event => {
                    events.push_front(e);
                    world.resource_mut::<UiEvents>().0 = events.into();
                    return true;
                }
                UiEvent::World(step) => {
                    step(world);
                    let queued = std::mem::take(&mut world.resource_mut::<UiEvents>().0);
                    for e in queued.into_iter().rev() {
                        events.push_front(e);
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// Run the queued `World` steps in order, each one's queue put where it stood, until `stop`
    /// holds after a step; the rest stays queued. False when the queue empties first.
    #[cfg(test)]
    pub(crate) fn walk_until_for_test(
        world: &mut World,
        mut stop: impl FnMut(&mut World) -> bool,
    ) -> bool {
        let mut events = std::collections::VecDeque::from(std::mem::take(
            &mut world.resource_mut::<UiEvents>().0,
        ));
        while let Some(e) = events.pop_front() {
            if let UiEvent::World(step) = e {
                step(world);
                let queued = std::mem::take(&mut world.resource_mut::<UiEvents>().0);
                for e in queued.into_iter().rev() {
                    events.push_front(e);
                }
                if stop(world) {
                    world.resource_mut::<UiEvents>().0 = events.into();
                    return true;
                }
            }
        }
        false
    }

    /// Take the queue's names in order, each step over the `World` run where it stands and what it
    /// queued named after it, nothing fired: a handler's tail seen without a VM.
    #[cfg(test)]
    pub(crate) fn walk_for_test(world: &mut World) -> Vec<&'static str> {
        let mut out = Vec::new();
        let mut events = std::collections::VecDeque::from(std::mem::take(
            &mut world.resource_mut::<UiEvents>().0,
        ));
        while let Some(event) = events.pop_front() {
            out.push(name_of(&event));
            if let UiEvent::World(step) = event {
                step(world);
                let queued = std::mem::take(&mut world.resource_mut::<UiEvents>().0);
                for e in queued.into_iter().rev() {
                    events.push_front(e);
                }
            }
        }
        out
    }
}

/// A queued event's name, for tests.
#[cfg(test)]
fn name_of(event: &UiEvent) -> &'static str {
    match event {
        UiEvent::Fire(name, _) | UiEvent::Unit(_, name, _) | UiEvent::Watch(_, name) => name,
        UiEvent::ClearCursor => "<clear cursor>",
        UiEvent::Write(_) => "<write>",
        UiEvent::SystemLine(key, _) => key,
        UiEvent::World(_) => "<world>",
        UiEvent::CastEdge(_) => "<cast edge>",
        UiEvent::Chat(_) => "<chat>",
    }
}

/// What [`with_world_view`] lends: the view as a system lends it, owning what it may write.
/// The cached parameter state [`with_world_view`] builds the view from. Boxed: it is about 39 KB,
/// and every view takes it out of the `World` and puts it back, so each move is a pointer's.
#[derive(Resource)]
pub(super) struct LiveViewState(Box<SystemState<LiveView<'static, 'static>>>);

/// The view's state taken out of the world for a read, put back on return and on unwind.
struct HeldState<'w> {
    world: &'w mut World,
    state: Option<LiveViewState>,
}

impl Drop for HeldState<'_> {
    fn drop(&mut self) {
        if let Some(state) = self.state.take() {
            self.world.insert_resource(state);
        }
    }
}

/// Run `f` on the VM with the `World` lent to every verb it reaches; `None` with no VM.
pub(crate) fn with_live_world<R>(
    world: &mut World,
    f: impl FnOnce(&mut UiScript) -> R,
) -> Option<R> {
    super::safe_world::lend(world, f)
}

/// Run `f` on `script`, a VM held outside the world, with the `World` lent.
pub(crate) fn lend_world<R>(
    world: &mut World,
    script: &mut UiScript,
    f: impl FnOnce(&mut UiScript) -> R,
) -> R {
    super::safe_world::lend_to(world, script, f)
}

/// `f` over the `World`'s live view, built over the `World` it borrows for `f` alone: one read or
/// write a verb makes through the `World` loan ([`super::safe_world`]).
pub(crate) fn with_world_view<R>(world: &mut World, f: impl FnOnce(&mut LiveView) -> R) -> R {
    #[cfg(test)]
    VIEW_BUILDS.with(|n| n.set(n.get() + 1));
    let state = match world.remove_resource::<LiveViewState>() {
        Some(state) => state,
        None => LiveViewState(Box::new(SystemState::new(world))),
    };
    let mut held = HeldState {
        world,
        state: Some(state),
    };
    let HeldState { world, state } = &mut held;
    let state = state.as_mut().expect("held until the drop");
    let out = {
        let mut view = state.0.get_mut(world);
        f(&mut view)
    };
    // Read-only `read_live` calls take `&dyn LiveState` and queue no commands; skip `apply`.
    if !benilla_ui::script::world_loan::is_reading() {
        // The queued commands a write made inside its call (the cursor's window icon, `0x6162c0`)
        // apply before the call returns, as does a clear of the interact target (`0x518d50`).
        state.0.apply(world);
        crate::windows::session::finish_clear_in_call(world);
    }
    out
}

#[cfg(test)]
thread_local! {
    /// How many views [`with_world_view`] built on this thread, for the cost tests.
    pub(crate) static VIEW_BUILDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// `step` in turn after the events queued so far, or now with no event queue.
pub(crate) fn in_turn(world: &mut World, step: impl FnOnce(&mut World) + Send + Sync + 'static) {
    match world.get_resource_mut::<UiEvents>() {
        Some(mut ui) => ui.world(step),
        None => step(world),
    }
}

/// Fires what the handler that just ran queued, in its order, with the `World` lent; it runs after
/// each handler, not after each packet. With no VM they are dropped, as the reference has no
/// listener before its UI loads.
pub(crate) fn fire_handler_events(world: &mut World) {
    let Some(mut queued) = world.get_resource_mut::<UiEvents>() else {
        return;
    };
    if queued.0.is_empty() {
        return;
    }
    let mut events = std::collections::VecDeque::from(std::mem::take(&mut queued.0));
    let mut batch = Vec::new();
    while let Some(event) = events.pop_front() {
        match event {
            step @ (UiEvent::World(_)
            | UiEvent::CastEdge(_)
            | UiEvent::SystemLine(..)
            | UiEvent::Chat(_)) => {
                fire_batch(world, &mut batch);
                match step {
                    UiEvent::World(step) => step(world),
                    UiEvent::CastEdge(edge) => crate::windows::cast::apply_edge(world, edge),
                    UiEvent::SystemLine(key, args) => system_line(world, key, &args),
                    UiEvent::Chat(line) => crate::windows::chat::add_now(world, line),
                    _ => unreachable!(),
                }
                // What the step queued fires in its turn, ahead of the rest.
                if let Some(mut queued) = world.get_resource_mut::<UiEvents>() {
                    for e in std::mem::take(&mut queued.0).into_iter().rev() {
                        events.push_front(e);
                    }
                }
            }
            other => batch.push(other),
        }
    }
    fire_batch(world, &mut batch);
}

/// A handler's system line added at its step (`0x5498f6`, `0x5cfb20` -> `0x509dd0`): its template
/// read off the VM and filled, then recorded and its `CHAT_MSG_SYSTEM` raised before the handler's
/// next step; a missing or empty template adds nothing.
fn system_line(world: &mut World, key: &'static str, args: &[LineArg]) {
    use benilla_ui::strings::Arg;
    let args: Vec<Arg> = args
        .iter()
        .map(|a| match a {
            LineArg::S(s) => Arg::S(s),
            LineArg::D(d) => Arg::D(*d),
        })
        .collect();
    let text = world
        .get_non_send_resource::<UiScript>()
        .and_then(|script| crate::windows::chat::combat::global_string(script, key))
        .map(|t| benilla_ui::strings::fill(&t, &args))
        .filter(|t| !t.is_empty());
    if let Some(text) = text {
        crate::windows::chat::add_chat_line_now(world, 0, text);
    }
}

/// Fire `batch` into the VM, in order, with the `World` lent.
fn fire_batch(world: &mut World, batch: &mut Vec<UiEvent>) {
    if batch.is_empty() {
        return;
    }
    let events = std::mem::take(batch);
    with_live_world(world, |script| {
        for event in events {
            match event {
                UiEvent::Fire(event, args) => script.fire_event(event, args),
                UiEvent::Unit(guid, event, args) => script.fire_unit_event(guid, event, args),
                UiEvent::Watch(guid, event) => script.fire_watch_event(guid, event),
                UiEvent::ClearCursor => script.clear_cursor_payload(),
                UiEvent::Write(write) => write(script),
                // Split out by the caller.
                UiEvent::World(_)
                | UiEvent::CastEdge(_)
                | UiEvent::SystemLine(..)
                | UiEvent::Chat(_) => {}
            }
        }
    });
}

/// The unique signals queued this frame: each `(guid, event)` once, however often it is queued (`0x6143f0`), fired in queue order once per frame after the packets (`0x52b247` -> `0x614760`), a unit's to every token naming it then (`0x60bf10`). Main-thread state the handlers fill and a verb's call queues into ([`Lent`]).
#[derive(Default)]
pub(crate) struct UniqueSignals {
    queue: Vec<(u64, &'static str)>,
    /// The queued pairs, for the once-only test.
    waiting: std::collections::HashSet<(u64, &'static str)>,
}

impl UniqueSignals {
    /// Queue `event` for the frame's flush unless it already waits (`0x615020`, the null guid).
    pub(crate) fn unique_signal(&mut self, event: &'static str) {
        self.unique_unit_signal(0, event);
    }

    /// Queue `event` for `unit` unless the pair already waits (`0x6143f0`); the flush fires it for
    /// each token naming the unit.
    pub(crate) fn unique_unit_signal(&mut self, unit: u64, event: &'static str) {
        if self.waiting.insert((unit, event)) {
            self.queue.push((unit, event));
        }
    }

    /// The game UI's shutdown empties the queue (`0x52902f`), so nothing waits for the next login.
    pub(crate) fn clear(&mut self) {
        self.queue.clear();
        self.waiting.clear();
    }

    /// The queued event names, in order.
    #[cfg(test)]
    pub(crate) fn names(&self) -> Vec<&'static str> {
        self.queue.iter().map(|&(_, event)| event).collect()
    }

    /// The queued `(guid, event)` pairs, in order.
    #[cfg(test)]
    pub(crate) fn queued(&self) -> Vec<(u64, &'static str)> {
        self.queue.clone()
    }
}

/// The game UI's idle tail (`0x52af40`): the watch timers run (`0x52b229`), then the frame's unique signals fire in queue order (`0x52b247` -> `0x614760`), a unit's with each token naming it as the argument, after the feeds that queue them; with no VM they are dropped.
pub(crate) fn flush_unique_signals(world: &mut World) {
    if world.get_non_send_resource::<UiScript>().is_none() {
        if let Some(mut signals) = world.get_non_send_resource_mut::<UniqueSignals>() {
            signals.clear();
        }
        return;
    }
    super::safe_world::lend(world, |script| script.update_quest_watch_timers());
    // The count taken at entry, its entries still queued while they fire, so a re-queue matches one in flight (`0x6143f0`); the count is zeroed after the loop, dropping what the handlers queued (`0x6147a3`).
    let Some(events) = world
        .get_non_send_resource::<UniqueSignals>()
        .map(|s| s.queue.clone())
    else {
        return;
    };
    super::safe_world::lend(world, |script| {
        for (unit, event) in events {
            if unit == 0 {
                script.fire_event(event, Vec::new());
            } else {
                // The tokens naming the unit as it fires (`0x614784` -> `0x60bf10`).
                script.fire_unit_event(unit, event, Vec::new());
            }
        }
    });
    world.non_send_resource_mut::<UniqueSignals>().clear();
}

/// Queue `event` for `unit` with the frame's unique signals (`0x6143f0`), from a step that runs
/// in a handler's turn; with no queue, as a bare app has, nothing.
pub(crate) fn queue_unit_signal(world: &mut World, unit: u64, event: &'static str) {
    if let Some(mut signals) = world.get_non_send_resource_mut::<UniqueSignals>() {
        signals.unique_unit_signal(unit, event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A verb's in-call write of the pet's words (the drag, `0x5d5c3e`) and the owner's own write
    /// each mark the bar changed for a later reader in the frame, and no write marks nothing.
    #[test]
    fn a_verbs_write_of_the_pet_bar_is_seen_changed_by_a_later_reader() {
        use crate::windows::pet::PetBar;
        #[derive(Resource, Default)]
        struct Step(u8, Option<bool>);
        let mut world = World::new();
        world.init_resource::<PetBar>();
        world.init_resource::<Step>();
        let mut schedule = Schedule::default();
        schedule.add_systems(
            (
                |world: &mut World| {
                    if world.resource::<Step>().0 == 1 {
                        let wrote = with_world_view(world, |l| l.pet_place_action(&[(0, 0)]));
                        assert!(wrote);
                    }
                },
                |mut bar: ResMut<PetBar>, step: Res<Step>| {
                    if step.0 == 2 {
                        let _ = &mut bar.spells;
                    }
                },
                |bar: Res<PetBar>, mut step: ResMut<Step>| step.1 = Some(bar.is_changed()),
            )
                .chain(),
        );
        let mut seen = Vec::new();
        for n in 0..4 {
            world.resource_mut::<Step>().0 = n;
            schedule.run(&mut world);
            seen.push(world.resource::<Step>().1);
        }
        assert_eq!(seen, [Some(true), Some(true), Some(true), Some(false)]);
    }

    /// `UnstablePet`'s gate with no player object refuses, as its lookup's miss returns (`0x5a1b0b`).
    #[test]
    fn unstable_pet_refuses_with_no_player_object() {
        let mut world = World::new();
        assert!(with_world_view(&mut world, |l| l.charm_or_summon()));
    }
}
