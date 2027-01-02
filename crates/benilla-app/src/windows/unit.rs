//! The unit snapshot and event feed: each frame, ahead of the VM's tick, live ECS state becomes a
//! [`UnitState`] per token for the engine-free `Unit*` bindings, plus the unit events; the Lua API
//! never reaches into the ECS.

use crate::units::creature_anim::move_flags::MoveFlags;
use bevy::prelude::*;

use benilla_formats::ChrClasses;
use benilla_protocol::messages::ObjectType;
use benilla_ui::script::{ScriptValue, UiScript, UnitState};

use crate::net::NetHandlerApp;
use crate::player::UNIT_FLAG_IN_COMBAT;
use crate::target::{ring_reaction, Factions, Selection};
use crate::units::creature_type::CreatureTypeSources;
use crate::units::names::NameCache;
use benilla_session::net::{Guid, NetCommands, ObjectStore, Reputations, SelfPlayer};

pub(crate) mod held;
pub(crate) mod player;
pub(crate) mod tokens;

pub(crate) use tokens::{TokenView, UnitTokens, UnitVm, VmUnits};

/// The unit-feed pass, gated so none of its login one-shots or per-VM memos runs before the in-game
/// interface exists; the demo override orders itself after it.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct UnitFeed;

/// One `COMBAT_TEXT_UPDATE`'s type word and the send's own `%s`/`%d` arguments (`0x74d460`-`0x74d550`).
#[derive(Clone)]
pub(crate) struct CombatText {
    pub(crate) message_type: &'static str,
    pub(crate) args: Vec<ScriptValue>,
}

impl CombatText {
    /// `COMBAT_TEXT_UPDATE(messageType, ...)`, fired at the caller's step.
    pub(crate) fn fire(self, ui: &mut crate::ui_host::script::live::UiEvents) {
        ui.fire("COMBAT_TEXT_UPDATE", self.into_args());
    }

    /// The event's arguments: the type word, then the send's.
    pub(crate) fn into_args(self) -> Vec<ScriptValue> {
        let mut args = Vec::with_capacity(self.args.len() + 1);
        args.push(ScriptValue::Str(self.message_type.to_string()));
        args.extend(self.args);
        args
    }
}

/// Our player's object's unit flags (`[esi+0xd0]+0xd4`), `None` with no object.
fn self_unit_flags(world: &mut World) -> Option<u32> {
    world
        .query_filtered::<&ObjectStore, With<SelfPlayer>>()
        .iter(world)
        .next()
        .map(|store| store.0.unit_flags())
}

/// The regen leg of the player's destroy and the UI shutdown (`0x6e50c8`/`0x528ff0`): in combat, regen enabled again (`0x524600`, `0x529015`); `None` with no object.
pub(crate) fn regain_regen_in_combat(world: &mut World) -> Option<()> {
    let flags = self_unit_flags(world)?;
    regain_regen(world, flags);
    Some(())
}

/// The regen leg on the unit flags `flags`.
fn regain_regen(world: &mut World, flags: u32) {
    if flags & UNIT_FLAG_IN_COMBAT == 0 {
        return;
    }
    crate::ui_host::script::safe_world::lend(world, |script| script.set_regen_enabled(true));
    crate::host::bindings::refresh_combat_binding_layer(world);
}

/// Our object leaves every read, the active guid standing: its [`SelfPlayer`] mark and descriptor go, and the entity stays indexed for the object manager's purge.
fn unlist_active_player(world: &mut World) {
    let held: Vec<Entity> = world
        .query_filtered::<Entity, With<SelfPlayer>>()
        .iter(world)
        .collect();
    for entity in held {
        world
            .entity_mut(entity)
            .remove::<(SelfPlayer, ObjectStore)>();
    }
}

/// Our player's destroy (`0x6e70a8` -> `0x6e5090`), only with its object (`0x6e709e`): the object is out of the lookup ahead of its destructor (`0x4d5985` -> `0x4d4790`, then `0x4d59d4`), which runs the regen in combat (`0x6e50d2`), the world leave (`0x6e50da`), the auto-ranged mode cleared (`0x6e5133`-`0x6e5147`) and the silent follow idle (`0x734c06`), so from the regen on `"player"`, `"pet"` and `"vehicle"` name nobody.
pub(crate) fn destroy_active_player(world: &mut World) {
    let Some(flags) = self_unit_flags(world) else {
        return;
    };
    // What the steps before queued reads our object still held.
    crate::ui_host::script::live::fire_handler_events(world);
    unlist_active_player(world);
    regain_regen(world, flags);
    crate::ui_host::script::run_leave_world_sweep(world);
    // Then the auto-ranged mode's state (`0x6e5133`-`0x6e5147`).
    crate::spell::auto_combat::at_destroy(world);
    // Our next unit's constructor zeroes the swing-sent and stop flags (`0x73f876`, `0x73f87c`).
    if let Some(mut swing) = world.get_resource_mut::<crate::units::creature_anim::SwingFlags>() {
        *swing = crate::units::creature_anim::SwingFlags::default();
    }
    // The unit's destructor idles an armed follow silently (`0x734c06`): no `AUTOFOLLOW_END`.
    crate::windows::follow::clear_at_destroy(world);
}

/// Adds the per-frame unit feed; the `Unit*` bindings live in `benilla-ui`.
pub(crate) struct UiUnitPlugin;

impl Plugin for UiUnitPlugin {
    fn build(&self, app: &mut App) {
        app.configure_sets(
            Update,
            UnitFeed
                .in_set(crate::ui_host::script::UiFeed)
                // The whole set: a login one-shot or a per-VM memo spent on the boot VM is lost.
                .run_if(crate::ui_host::script::ingame_ui_up),
        )
        .init_resource::<RestStates>()
        // A UI-only harness has no sound or net stack, and a missing resource or message is a
        // system-validation panic; declaring twice is idempotent.
        .add_message::<benilla_session::net::WorldportMessage>()
        .add_message::<benilla_session::net::FieldChanged>()
        .init_resource::<crate::ui_host::script::LeavingWorldArmed>()
        .net_handler(
            benilla_protocol::SessionEventKind::PowerUpdate,
            on_power_update,
        )
        .net_handler(
            benilla_protocol::SessionEventKind::HealthUpdate,
            on_health_update,
        )
        // Ahead of the first VM, which [`seed_exhaustion_for_vm`] hands the rows at its birth.
        .add_systems(
            Startup,
            load_exhaustion_rows
                .after(benilla_assets::AssetSet::Open)
                .before(crate::ui_host::script::setup_script),
        )
        .add_systems(PostStartup, (load_default_languages, load_languages));
    }
}

/// The race to default-chat-language join; absent when the tables do not load, and
/// `GetDefaultLanguage()` then answers the reference's zero-value shape.
#[derive(Resource)]
pub(crate) struct DefaultLanguagesRes(pub(crate) benilla_formats::DefaultLanguages);

/// `Languages.dbc` in row order, the walk behind `GetNumLanguages`/`GetLanguageByIndex`.
#[derive(Resource)]
pub(crate) struct LanguagesRes(pub(crate) benilla_formats::Languages);

fn load_languages(mut commands: Commands, assets: Option<Res<benilla_assets::WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        use benilla_assets::LockRecover;
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_languages(&mut chain)
    };
    match loaded {
        Ok(langs) => {
            info!("ui_unit: {} Languages.dbc rows", langs.len());
            commands.insert_resource(LanguagesRes(langs));
        }
        Err(e) => warn!("ui_unit: Languages.dbc unavailable — {e:#}"),
    }
}

/// The `Languages.dbc` rows our player knows, in row order, as the known test reads each
/// (`0x6e0640`): a known spell declaring the language (`Effect_1 == 39`) whose skill line, for our
/// race and class, is present in `PLAYER_SKILL_INFO` whatever its value (`0x6e0775`-`0x6e07c3`);
/// with no such spell, `comprehends` (`0x6e0690`). Two spells on one language both count here; the
/// reference keeps the later learn, invisible on shipped data.
pub(crate) fn known_languages(
    known: impl IntoIterator<Item = u32>,
    spells: &benilla_formats::SpellCatalog,
    skill_lines: Option<&benilla_formats::SkillLineCatalog>,
    (race, class): (u8, u8),
    has_skill_line: impl Fn(u32) -> bool,
    comprehends: impl Fn(u32) -> bool,
    languages: &benilla_formats::Languages,
) -> Vec<String> {
    let mut declared: std::collections::HashMap<u32, Vec<u32>> = Default::default();
    for spell in known {
        if let Some(lang) = spells.declared_language(spell) {
            declared.entry(lang).or_default().push(spell);
        }
    }
    languages
        .names(0)
        .filter(|&(id, _)| match declared.get(&id) {
            Some(spells) => spells.iter().any(|&spell| {
                skill_lines
                    .and_then(|sl| sl.spell_to_line(spell, race, class))
                    .is_some_and(&has_skill_line)
            }),
            None => comprehends(id),
        })
        .map(|(_, name)| name.to_string())
        .collect()
}

fn load_default_languages(
    mut commands: Commands,
    assets: Option<Res<benilla_assets::WorldAssets>>,
) {
    let Some(assets) = assets else { return };
    let loaded = {
        use benilla_assets::LockRecover;
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_default_languages(&mut chain)
    };
    match loaded {
        Ok(langs) => {
            info!("ui_unit: {} race → default-language rows", langs.len());
            commands.insert_resource(DefaultLanguagesRes(langs));
        }
        // Not fatal: the binding answers the no-table case.
        Err(e) => warn!("ui_unit: default languages unavailable — {e:#}"),
    }
}

/// Seed a new VM with `Languages.dbc`, the static table `SendChatMessage` resolves its language
/// name against; locale column 0, as `GetDefaultLanguage` reads (`0x50095a`).
pub(crate) fn seed_language_table(world: &World, script: &mut UiScript) {
    let Some(langs) = world.get_resource::<LanguagesRes>() else {
        return;
    };
    script.set_language_table(
        langs
            .0
            .names(0)
            .map(|(id, name)| (id, name.to_string()))
            .collect(),
    );
}

/// `Exhaustion.dbc`'s rows as `(id, name, factor)`, which the XP line reads (`[0xad3838]`); empty
/// until the first VM loads them.
#[derive(Resource, Default)]
pub(crate) struct RestStates(pub(crate) Vec<(u8, String, f32)>);

impl RestStates {
    pub(crate) fn get(&self, id: u8) -> Option<(&str, f32)> {
        self.0
            .iter()
            .find(|r| r.0 == id)
            .map(|r| (r.1.as_str(), r.2))
    }
}

/// `Exhaustion.dbc`, read once for the process as the client's tables are; a failed load leaves
/// [`RestStates`] empty and every VM on its shipped-table fallback.
fn load_exhaustion_rows(
    assets: Option<Res<benilla_assets::WorldAssets>>,
    mut rest_states: ResMut<RestStates>,
) {
    let Some(assets) = assets else {
        return;
    };
    let loaded = {
        use benilla_assets::LockRecover;
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_exhaustion(&mut chain)
    };
    match loaded {
        Ok(rows) => {
            info!("ui_unit: {} Exhaustion.dbc rest states", rows.len());
            rest_states.0 = rows
                .into_iter()
                .map(|r| (r.id as u8, r.name, r.factor))
                .collect();
        }
        Err(e) => error!("ui_unit: Exhaustion.dbc failed — shipped-table fallback holds: {e:#}"),
    }
}

/// Hand a new VM the `Exhaustion.dbc` rows `GetRestState` and `GetXPExhaustion` read (`0x51b8b0`,
/// `0x51b960`), static for the process.
pub(crate) fn seed_exhaustion_for_vm(world: &World, script: &mut UiScript) {
    let Some(rest_states) = world.get_resource::<RestStates>() else {
        return;
    };
    script.set_exhaustion_rows(
        rest_states
            .0
            .iter()
            .map(|(id, name, factor)| (*id, name.clone(), f64::from(*factor)))
            .collect(),
    );
}

/// The unit-combat signal (`0x5132c0`): with no amount the descriptor is `ABSORB` (`0x20`), `BLOCK`
/// (`0x2000`) or `RESIST` (`0x80`), else `CRITICAL` (`0x200`), `GLANCING` (`0x10000`) or `CRUSHING`
/// (`0x20000`); `UNIT_COMBAT` fires once for each token naming the unit (`0x60bb70`), with no CVar
/// gate, at the caller's step.
pub(crate) fn signal_unit_combat(
    ui: &mut crate::ui_host::script::live::UiEvents,
    guid: u64,
    action: &'static str,
    amount: i32,
    school: u32,
    flags: u32,
) {
    let descriptor = if amount <= 0 {
        if flags & 0x20 != 0 {
            "ABSORB"
        } else if flags & 0x2000 != 0 {
            "BLOCK"
        } else if flags & 0x80 != 0 {
            "RESIST"
        } else {
            ""
        }
    } else if flags & 0x200 != 0 {
        "CRITICAL"
    } else if flags & 0x10000 != 0 {
        "GLANCING"
    } else if flags & 0x20000 != 0 {
        "CRUSHING"
    } else {
        ""
    };
    ui.unit_signal(
        guid,
        "UNIT_COMBAT",
        vec![
            ScriptValue::Str(action.to_string()),
            ScriptValue::Str(descriptor.to_string()),
            ScriptValue::Int(i64::from(amount)),
            ScriptValue::Int(i64::from(school)),
        ],
    );
}

/// The victim states' words (`0x5133b0` indexes them by the round's state).
const VICTIM_STATE_WORDS: [&str; 9] = [
    "MISS",
    "WOUND",
    "DODGE",
    "PARRY",
    "INTERRUPT",
    "BLOCK",
    "EVADE",
    "IMMUNE",
    "DEFLECT",
];

/// A melee round's victim feedback (`0x755a60`), from the impact key (`0x755e40`) or a flush of the
/// attacker's record (`0x756180`): nothing for an on-next-swing round that did not wound
/// (`0x755a60`'s first test), else `UNIT_COMBAT` with the victim state's word, the swing's damage,
/// its first school and its hit info as the flags (`0x5133b0`).
pub(crate) fn melee_unit_combat(
    ui: &mut crate::ui_host::script::live::UiEvents,
    victim: u64,
    swing: &crate::units::creature_anim::SwingMessage,
) {
    if !swing.displayed {
        return;
    }
    // 12340 stops with a fatal error past the table (`0x5133c0`); a bad state signals nothing.
    let Some(&word) = VICTIM_STATE_WORDS.get(swing.victim_state as usize) else {
        return;
    };
    signal_unit_combat(
        ui,
        victim,
        word,
        swing.damage as i32,
        swing.school,
        swing.hit_info,
    );
}

/// The race id to `UnitRace`'s display name (`0x71a4b0`) and `raceFile` token (`"Scourge"`,
/// `"NightElf"`); the display name is also what `$R`/`$r` expand to.
pub(crate) fn race_names(race: u8) -> Option<(&'static str, &'static str)> {
    race_names_of(race, None)
}

/// [`race_names`] for a known sex, whose own name the reference picks (`0x715970`).
pub(crate) fn race_names_of(race: u8, sex: Option<u8>) -> Option<(&'static str, &'static str)> {
    let (english, file) = match race {
        1 => ("Human", "Human"),
        2 => ("Orc", "Orc"),
        3 => ("Dwarf", "Dwarf"),
        4 => ("Night Elf", "NightElf"),
        5 => ("Undead", "Scourge"),
        6 => ("Tauren", "Tauren"),
        7 => ("Gnome", "Gnome"),
        8 => ("Troll", "Troll"),
        10 => ("Blood Elf", "BloodElf"),
        11 => ("Draenei", "Draenei"),
        _ => return None,
    };
    Some((
        crate::host::locale_names::race(race, sex).unwrap_or(english),
        file,
    ))
}

/// The class id to `UnitClass`'s display name (`0x71a590`) and uppercase `classFileName`.
pub(crate) fn class_names(class: u8) -> Option<(&'static str, &'static str)> {
    class_names_of(class, None)
}

/// [`class_names`] for a known sex, whose own name the reference picks (`0x7159e0`).
pub(crate) fn class_names_of(class: u8, sex: Option<u8>) -> Option<(&'static str, &'static str)> {
    let (english, file) = match class {
        1 => ("Warrior", "WARRIOR"),
        2 => ("Paladin", "PALADIN"),
        3 => ("Hunter", "HUNTER"),
        4 => ("Rogue", "ROGUE"),
        5 => ("Priest", "PRIEST"),
        6 => ("Death Knight", "DEATHKNIGHT"),
        7 => ("Shaman", "SHAMAN"),
        8 => ("Mage", "MAGE"),
        9 => ("Warlock", "WARLOCK"),
        11 => ("Druid", "DRUID"),
        _ => return None,
    };
    Some((
        crate::host::locale_names::class(class, sex).unwrap_or(english),
        file,
    ))
}

/// A playable race's fixed side, for where no faction template is at hand, as at world entry,
/// where addons concatenate `UnitFactionGroup("player")` at file scope; [`faction_group`] reads
/// the live template.
pub(crate) fn race_faction_group(race: u8) -> Option<&'static str> {
    // The ten playable 3.3.5a races' sides, as `ChrRaces.dbc` seats them.
    match race {
        1 | 3 | 4 | 7 | 11 => Some("Alliance"),
        2 | 5 | 6 | 8 | 10 => Some("Horde"),
        _ => None,
    }
}

/// `UnitFactionGroup("player")`'s `(InternalName, Name0)` pair for `race` (`0x60d0a0`): reads
/// `ChrRaces.dbc` → `FactionTemplate.dbc` → `FactionGroup.dbc` when the catalog is loaded, so
/// non-English locales get their localized `Name0`, and falls back to [`race_faction_group`] in a
/// bare test world with no DBC.
pub(crate) fn race_faction_group_pair(
    race: u8,
    factions: Option<&Factions>,
) -> Option<(String, String)> {
    if let Some(catalog) = factions.map(Factions::catalog) {
        let template = catalog.race_template(race)?;
        let mask = template.group_mask & 6;
        let english = catalog.faction_group_internal_name(mask)?.to_string();
        let localized = catalog
            .faction_group_name(mask)
            .filter(|n| !n.is_empty())
            .map_or_else(|| english.clone(), str::to_string);
        return Some((english, localized));
    }
    race_faction_group(race).map(|s| (s.to_string(), s.to_string()))
}

/// A unit's PvP team digit, the reference's `0` Horde, `1` Alliance, `-1` no side, from the race
/// and never the live template: `ChrRaces.dbc` field 2 to `FactionTemplate.dbc` field 3's group
/// mask, `& 4` Horde, else `& 2` Alliance, so a template-35 GM keeps his rank title. Read by
/// `GetPVPRankInfo`, `UnitPVPName` and the scoreboard. A frozen copy of 12340's twenty-one rows;
/// race 9 (Goblin) and the NPC races 12 to 21, all on template 1, answer Alliance.
pub(crate) fn race_pvp_team(race: u8) -> i8 {
    match race {
        // Group mask 3, Player|Alliance: `& 4` clear, `& 2` set.
        1 | 3 | 4 | 7 | 9 | 11..=21 => 1,
        // Group mask 5, Player|Horde: `& 4` set, tested first.
        2 | 5 | 6 | 8 | 10 => 0,
        // No `ChrRaces` row: the engine's bounds-failure `-1`, which names no GlobalString.
        _ => -1,
    }
}

/// Squared distance as the reference sums it: `f32` widened to `f64`, `(dz² + dx²) + dy²` (shared
/// by `CanInspect` and `CheckInteractDistance`). Bevy's axes change it by at most a last ulp, which
/// matters only on a threshold.
fn dist_sq(q: Vec3, p: Vec3) -> f64 {
    let dx = f64::from(q.x) - f64::from(p.x);
    let dy = f64::from(q.y) - f64::from(p.y);
    let dz = f64::from(q.z) - f64::from(p.z);
    (dz * dz + dx * dx) + dy * dy
}

/// The client tables [`snapshot`] reads beside a descriptor, as one parameter for the feeders that
/// sit at Bevy's 16-parameter limit: `ChrClasses.dbc` for the relic slot, and the form table
/// the creature-type resolver's first stage reads. Each is absent without game data.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct SnapshotTables<'w> {
    classes: Option<Res<'w, crate::host::chr_classes::ChrClassTable>>,
    spells: Option<Res<'w, crate::windows::action::Spells>>,
    loot_lists: Option<Res<'w, crate::windows::loot::LootLists>>,
    areas: Option<Res<'w, crate::game_world::area::AreaTableRes>>,
}

impl SnapshotTables<'_> {
    /// The corpses' looters (`SMSG_LOOT_LIST`), for [`crate::windows::loot::apply_looters`].
    pub(crate) fn loot_lists(&self) -> Option<&crate::windows::loot::LootLists> {
        self.loot_lists.as_deref()
    }

    /// `ChrClasses.dbc`; without it no class has a relic slot, the reference's bounds leg.
    pub(crate) fn classes(&self) -> Option<&ChrClasses> {
        self.classes.as_deref().map(|t| &t.0)
    }

    /// `AreaTable.dbc`, an unheld member's zone name.
    pub(crate) fn areas(&self) -> Option<&benilla_formats::AreaTableCatalog> {
        self.areas.as_deref().map(|t| &t.0)
    }

    /// The creature-type resolver's sources: the name cache and the form table.
    pub(crate) fn types<'a>(&'a self, names: &'a NameCache) -> CreatureTypeSources<'a> {
        CreatureTypeSources::of_resources(names, self.spells.as_deref())
    }
}

/// `UnitReaction(unit, "player")`: [`ring_reaction`] plus one (`0x60d2dc`), with no clamp, so
/// `1..=8`, Hated to Exalted; stock `FACTION_BAR_COLORS` has an entry for each. Only a forced
/// reaction reads past 8.
pub(crate) fn unit_reaction(
    factions: Option<&Factions>,
    reputations: &Reputations,
    party: &dyn crate::target::GroupMembers,
    store: &ObjectStore,
    self_store: Option<&ObjectStore>,
) -> u8 {
    ring_reaction(factions, reputations, party, Some(store), self_store).saturating_add(1)
}

/// Build a unit snapshot from a streamed descriptor, its guid, its cached name, its
/// `UnitReaction` (`1..=8`, or `0` where none is resolved, as for `"player"`), and whether it
/// passes the party-or-raid member/pet test (`0x512a30`, exempting `UnitHealth`/`UnitPower` from
/// `UNIT_DYNFLAG_DEAD`); `classes` feeds the relic column and `types` the creature type, which
/// every unit carries, players included.
pub(crate) fn snapshot(
    store: &ObjectStore,
    guid: u64,
    name: Option<String>,
    reaction: u8,
    in_group: bool,
    classes: Option<&ChrClasses>,
    types: CreatureTypeSources<'_>,
) -> UnitState {
    let power_type = store.0.unit_power_type();
    let sex = store.0.unit_gender();
    let race = store.0.unit_race().and_then(|r| race_names_of(r, sex));
    let class_id = store.0.unit_class();
    let class = class_id.and_then(|c| class_names_of(c, sex));
    UnitState {
        exists: true,
        // A live descriptor is having succeeded, all of `UnitIsVisible`.
        has_object: true,
        // `UnitIsConnected` answers 1 for any unit the object manager holds; only an unheld member
        // reads the roster record's online bit.
        is_connected: true,
        // What the token resolver yields, and `UnitIsUnit` compares.
        guid,
        faction_template: store.0.unit_faction_template().unwrap_or(0),
        name,
        // The UI getters (`0x60eb60`, `0x60ed40`): `UNIT_DYNFLAG_DEAD` (feign death) zeroes
        // `UnitHealth` and `UnitPower` only for a unit outside our party/raid and its pets
        // (`0x512a30`), and never zeroes the maxima.
        health: store.0.unit_shown_health_for(in_group, true).unwrap_or(0),
        // Both readers' values go to the VM, which reads the CVar at the call.
        field_health: Some(store.0.unit_shown_health_for(in_group, false).unwrap_or(0)),
        max_health: store.0.unit_max_health().unwrap_or(0),
        level: store.0.unit_level().unwrap_or(0),
        power_type,
        power: store
            .0
            .unit_shown_power_for(power_type, in_group, true)
            .unwrap_or(0),
        max_power: store.0.unit_shown_max_power(power_type).unwrap_or(0),
        shown_powers: std::array::from_fn(|ty| {
            store
                .0
                .unit_shown_power_for(ty as u8, in_group, true)
                .unwrap_or(0)
        }),
        field_powers: Some(std::array::from_fn(|ty| {
            store
                .0
                .unit_shown_power_for(ty as u8, in_group, false)
                .unwrap_or(0)
        })),
        shown_max_powers: std::array::from_fn(|ty| {
            store.0.unit_shown_max_power(ty as u8).unwrap_or(0)
        }),
        // `UnitIsDead`: health ≤ 0 or the dead-looking flag.
        dead: store.0.unit_reads_dead(),
        // `PLAYER_FLAGS` bit `0x10`; a ghost's health is 1, so `dead` is false for it.
        ghost: store.0.player_is_ghost(),
        // `UnitIsCharmed`: `UNIT_FIELD_CHARMEDBY != 0`.
        charmed: store.0.unit_charmed_by().is_some(),
        controlling: store.0.unit_charm().is_some() || store.0.unit_summon().is_some(),
        // `UNIT_DYNAMIC_FLAGS` bits `0x4`/`0x8`; a unit with no descriptor reads `false`.
        tapped: store.0.unit_tapped(),
        tapped_by_player: store.0.unit_tapped_by_player(),
        // `UnitIsPartyLeader`'s descriptor leg; a creature has no PLAYER block and reads absent.
        group_leader: store.0.player_is_group_leader(),
        // The raw dword `PLAYER_FLAGS_CHANGED` fires on; 0 on a creature, as in the reference.
        player_flags: store.0.player_flags(),
        guild_id: if matches!(store.0.object_type(), Some(ObjectType::Player)) {
            store.0.player_guild_id()
        } else {
            0
        },
        // `IsUnitOnQuest`'s scan and the `UNIT_QUEST_LOG_CHANGED` watch's window, players only.
        quest_ids: store.0.player_quest_ids(),
        quest_log_stamp: if matches!(store.0.object_type(), Some(ObjectType::Player)) {
            store.0.player_quest_log_stamp()
        } else {
            0
        },
        // `PLAYER_FLAGS` AFK `0x2` and DND `0x4` (`0x60ccf3`, `0x60cdd1`); 0 on a creature.
        afk: store.0.player_flags() & 0x2 != 0,
        dnd: store.0.player_flags() & 0x4 != 0,
        reaction,
        // The one resolver behind `UnitCreatureType` and the tooltip's type slot: the form's type,
        // else the template's, else the race's.
        creature_type_name: creature_type_word(types.of(store)).map(str::to_string),
        race: race.map(|(n, _)| n.to_string()),
        race_file: race.map(|(_, f)| f.to_string()),
        class: class.map(|(n, _)| n.to_string()),
        class_file: class.map(|(_, f)| f.to_string()),
        // `UnitHasRelicSlot`: TYPEMASK_PLAYER first, then the class byte against `ChrClasses.dbc`
        // field 16; without the player test a class-2 NPC answers 1.
        has_relic_slot: matches!(store.0.object_type(), Some(ObjectType::Player))
            && class_id.is_some_and(|c| classes.is_some_and(|t| t.has_relic_slot(u32::from(c)))),
        // `GetDamageBonusStat`: the class byte against `ChrClasses.dbc` field 2, read for the
        // active player only (TYPEMASK_PLAYER).
        damage_bonus_stat: matches!(store.0.object_type(), Some(ObjectType::Player))
            .then(|| class_id.and_then(|c| classes.and_then(|t| t.damage_bonus_stat(u32::from(c)))))
            .flatten(),
        // Gender byte 0 male, 1 female, on `UnitSex`'s scale: 2 male, 3 female, 0 unknown (nil).
        sex: match store.0.unit_gender() {
            Some(0) => 2,
            Some(1) => 3,
            _ => 0,
        },
        // `UnitIsPVP`: `UNIT_FIELD_BYTES_2` byte 1 bit `0x1` (`0x60ceae`).
        pvp: store.0.unit_byte2_flags() & 0x1 != 0,
        // The tooltip's unit setter adds the line for a non-player only (`0x621dd8`); the creature
        // record's kind is [`enrich_unit`]'s.
        skinnable: (store.0.unit_flags() & 0x0400_0000 != 0
            && !matches!(store.0.object_type(), Some(ObjectType::Player)))
        .then_some(crate::windows::action::skinnable_text_key(0)),
        // `UnitPlayerControlled`: bit `0x8`, set by pets and charmed creatures as well as players.
        player_controlled: store.0.unit_flags() & 0x8 != 0,
        flags: store.0.unit_flags(),
        // The whole dword: the reference's watch is a memcmp over it, not a bit test.
        dynamic_flags: store.0.unit_dynamic_flags(),
        owner: store
            .0
            .unit_summoned_by()
            .or_else(|| store.0.unit_charmed_by())
            .or_else(|| store.0.unit_created_by())
            .unwrap_or(0),
        // Bit 19, the one combat bit for every token; `UnitAffectingCombat` reads it live.
        in_combat: store.0.unit_flags() & crate::player::UNIT_FLAG_IN_COMBAT != 0,
        // `UnitIsPVPFreeForAll`: `UNIT_FIELD_BYTES_2` byte 1 bit `0x4` (`0x60d03c`).
        is_pvp_ffa: store.0.unit_byte2_flags() & 0x4 != 0,
        pvp_sanctuary: store.0.unit_byte2_flags() & 0x8 != 0,
        // `0x611c40`: 3.3.5a has no current PvP rank (`PLAYER_BYTES_3` byte 3 is arena faction).
        // The team digit of `PVP_RANK_<rank>_<team>`, from the race ([`race_pvp_team`]).
        pvp_team: store.0.unit_race().map_or(-1, race_pvp_team),
        // `PLAYER_BYTES_3` byte 2, the medal under a chosen title (`0x72a3ea`).
        pvp_medal: store.0.player_pvp_medal().unwrap_or(0),
        // `PLAYER_CHOSEN_TITLE`, public, the title `UnitPVPName` shows (`0x72a290`).
        chosen_title: store.0.player_chosen_title(),
        // `is_player` and the creature-record fields come from [`enrich_unit`].
        ..Default::default()
    }
}

/// The entry a unit's creature record is keyed by: the descriptor's `OBJECT_FIELD_ENTRY`
/// (`unit+0x964` is stored by it, `0x72cf0a`), else the guid's entry slot before the fields stream.
pub(crate) fn record_entry(guid: u64, store: Option<&ObjectStore>) -> Option<u32> {
    store
        .and_then(|s| s.0.object_entry())
        .filter(|&e| e != 0)
        .or_else(|| benilla_protocol::guid::entry(guid))
}

/// Fill the guid-keyed tooltip fields: `is_player`, or a creature's record fields and its
/// faction-name line.
pub(crate) fn enrich_unit(
    state: &mut UnitState,
    guid: u64,
    names: &NameCache,
    store: &ObjectStore,
    factions: Option<&Factions>,
    self_store: Option<&ObjectStore>,
) {
    if benilla_protocol::guid::is_player(guid) {
        state.is_player = true;
        // No faction line for players: their factions have no reputation slot.
        return;
    }
    state.counter_hidden = crate::spell::combat_log::entries::shown_guid(guid, names) != guid;
    // The creature record (`unit+0x964`) under the descriptor's `OBJECT_FIELD_ENTRY`, which a
    // script's entry swap moves (`0x72ceb0`); the guid's entry slot keeps the spawn's.
    let Some(entry) = record_entry(guid, Some(store)) else {
        return;
    };
    // `None` until the query answers, a real state the plate draws under the name `UNKNOWNOBJECT`.
    let rec = names.creature_record(entry);
    if let Some(rec) = rec {
        // No subtitle while the pet number is set (`0x719968`).
        state.subtitle = rec
            .subname
            .clone()
            .filter(|_| store.0.unit_pet_number() == 0);
        // The client's one rank getter (`0x718a00`), never `rec.rank`: an enslaved elite reads 0.
        state.rank = crate::units::names::gated_rank(Some(rec), Some(store));
        // The boss type flag (`0x715d70`): creature record `+0xc` bit `0x4`, with no pet-number gate.
        state.is_boss = rec.type_flags & crate::units::names::type_flags::BOSS != 0;
        state.civilian = rec.civilian;
        state.racial_leader = rec.racial_leader;
        if state.skinnable.is_some() {
            state.skinnable = Some(crate::windows::action::skinnable_text_key(rec.type_flags));
        }
    }
    // The faction-name line, every gate of the tooltip builder: the record's `HIDE_FACTION_TOOLTIP`
    // (`0x10`), a reputation slot, and the race/class slot walk with its hidden flag (`0x4`). Its
    // entry gate passes with no record, so the line shows before the query answers.
    if rec.is_none_or(|r| r.type_flags & crate::units::names::type_flags::NO_FACTION_TOOLTIP == 0) {
        state.faction_name = (|| {
            let catalog = factions?.catalog();
            let faction_id = catalog.template(store.0.unit_faction_template()?)?.faction;
            let info = catalog.reputation_faction(faction_id)?;
            let self_store = self_store?;
            let race = self_store.0.unit_race().unwrap_or(0);
            let class = self_store.0.unit_class().unwrap_or(0);
            info.tooltip_shows_for(race, class)
                .then(|| catalog.faction_name(faction_id).map(str::to_string))
                .flatten()
        })();
    }
}

/// `UnitFactionGroup`'s first return: the faction template's group mask `& 6`, named by
/// `FactionGroup.dbc`. Only the side bits: player and city-guard templates carry `Player|<side>`,
/// and the Player and Monster rows have no name and no icon art.
pub(crate) fn faction_group(store: &ObjectStore, factions: Option<&Factions>) -> Option<String> {
    let catalog = factions?.catalog();
    let template = catalog.template(store.0.unit_faction_template()?)?;
    // The English `InternalName`: every stock consumer concatenates it into a texture path.
    catalog
        .faction_group_internal_name(template.group_mask & 6)
        .map(str::to_string)
}

/// The character's race's `ChrRaces.dbc` template group mask `& 6`, `UnitFactionGroup("player")`'s
/// side (`0x60d0f4`), with the catalog that names it.
fn race_group_mask<'a>(
    store: &ObjectStore,
    factions: Option<&'a Factions>,
) -> Option<(&'a benilla_formats::FactionCatalog, u32)> {
    let catalog = factions?.catalog();
    let template = catalog.race_template(store.0.unit_race()?)?;
    Some((catalog, template.group_mask & 6))
}

/// `UnitFactionGroup`'s second return, the localized name stock shows as text.
pub(crate) fn faction_group_localized(
    store: &ObjectStore,
    factions: Option<&Factions>,
) -> Option<String> {
    let catalog = factions?.catalog();
    let template = catalog.template(store.0.unit_faction_template()?)?;
    catalog
        .faction_group_name(template.group_mask & 6)
        .map(str::to_string)
}

/// `CreatureType.dbc` id to its word in the running locale, a creature's level-line class slot.
fn creature_type_word(t: u32) -> Option<&'static str> {
    let english = match t {
        1 => "Beast",
        2 => "Dragonkin",
        3 => "Demon",
        4 => "Elemental",
        5 => "Giant",
        6 => "Undead",
        7 => "Humanoid",
        8 => "Critter",
        9 => "Mechanical",
        // The shipped table runs 1..11; the nameplate filter tests 11.
        11 => "Totem",
        // Deviation: 10, "Not specified", answers None because the word would print in the
        // tooltip's level line; `UnitCreatureType` then answers nil where the reference names it.
        _ => return None,
    };
    Some(crate::host::locale_names::creature_type(t).unwrap_or(english))
}

/// The event slot `19 + power type` names (`0x722ca9`, `0x740605`); runes' slot 24 has none.
pub(crate) fn power_event(power_type: u8) -> Option<&'static str> {
    Some(match power_type {
        0 => "UNIT_MANA",
        1 => "UNIT_RAGE",
        2 => "UNIT_FOCUS",
        3 => "UNIT_ENERGY",
        4 => "UNIT_HAPPINESS",
        6 => "UNIT_RUNIC_POWER",
        _ => return None,
    })
}

/// The event slot `27 + power type` names (`UNIT_MAXMANA` .. `UNIT_MAXRUNIC_POWER`); slot 32 has none.
pub(crate) fn max_power_event(power_type: u8) -> Option<&'static str> {
    Some(match power_type {
        0 => "UNIT_MAXMANA",
        1 => "UNIT_MAXRAGE",
        2 => "UNIT_MAXFOCUS",
        3 => "UNIT_MAXENERGY",
        4 => "UNIT_MAXHAPPINESS",
        6 => "UNIT_MAXRUNIC_POWER",
        _ => return None,
    })
}

/// The `"npc"` and `"questnpc"` snapshot: a unit's as any held unit's; a GameObject or item is no unit to the getters (`UnitExists` asks its targetable slot `0x60c2f8`, which answers 0 for a non-unit, `0x8e5250`) and `UnitName` reads its template's name, `""` until cached (`0x60e838` -> `0x70cdf0`).
fn npc_state(
    held: &held::HeldUnits,
    store: &ObjectStore,
    guid: u64,
    in_group: bool,
    go_templates: Option<&crate::game_world::go_templates::GameObjectTemplates>,
    items: Option<&crate::items::Items>,
) -> UnitState {
    use benilla_protocol::guid::{is_gameobject, is_item};
    if store.0.is_unit() || !(is_gameobject(guid) || is_item(guid)) {
        return held.state(store, guid, in_group);
    }
    // `UnitName` (`0x60e740`) reads a GameObject's template name and an item's cached template
    // name; neither is a unit to `UnitExists`.
    let name = if is_gameobject(guid) {
        go_templates
            .and_then(|t| t.get(guid))
            .map_or_else(String::new, |t| t.name.clone())
    } else {
        store
            .0
            .object_entry()
            .filter(|e| *e != 0)
            .zip(items)
            .and_then(|(e, i)| {
                if held.ask {
                    i.template(e, 0, held.commands)
                } else {
                    i.template_cached(e)
                }
            })
            .map_or_else(String::new, |t| t.name.clone())
    };
    UnitState {
        guid,
        name: Some(name),
        ..UnitState::default()
    }
}

/// The selection setter's tail after its write (`0x524bf0`): the getters then read the new
/// target's object (`0x524f38`), its cast's bit is re-read (`0x524dbc`), the usable update runs
/// (`0x524f48`) and `PLAYER_TARGET_CHANGED` fires (`0x524f54`), all before the setter returns.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct TargetSetTail<'w, 's> {
    script: NonSendMut<'w, UiScript>,
    selection: Res<'w, Selection>,
    tables: SnapshotTables<'w>,
    self_q: Query<'w, 's, (&'static ObjectStore, &'static Guid), With<SelfPlayer>>,
    stores: Query<'w, 's, &'static ObjectStore>,
    index: Option<Res<'w, benilla_session::net::GuidIndex>>,
    names: Res<'w, NameCache>,
    commands: Res<'w, NetCommands>,
    factions: Option<Res<'w, Factions>>,
    reputations: Res<'w, Reputations>,
    group: Res<'w, crate::windows::party::GroupState>,
    guild: Res<'w, crate::windows::guild::GuildCache>,
    instance: crate::windows::arena::ArenaInstance<'w>,
    reread: Option<crate::windows::cast::TargetReread<'w, 's>>,
    usable: Option<crate::windows::action::usable_cache::UsableRun<'w, 's>>,
    /// The selection colour's viewer.
    viewer: crate::player::far_sight::Viewer<'w, 's>,
}

/// The tail's writes for the selection as it stands, with no borrow left for its raises; `None`
/// when the VM already heard this selection, else what the usable update signals.
fn target_tail_writes(
    mut tail: TargetSetTail,
) -> Option<Vec<crate::windows::action::usable_cache::UsableEvent>> {
    let guid = tail.selection.guid;
    let script = &mut *tail.script;
    if script.target_signalled() == guid {
        return None;
    }
    script.set_target_signalled(guid);
    let self_row = tail.self_q.iter().next();
    let self_store = self_row.map(|(s, _)| s);
    let self_guid = self_row.map(|(_, g)| g.0);
    let held = held::HeldUnits {
        names: &tail.names,
        commands: &tail.commands,
        factions: tail.factions.as_deref(),
        reputations: &tail.reputations,
        group: &tail.group,
        self_guid,
        self_store,
        viewer: tail.viewer.colour_store(),
        classes: tail.tables.classes(),
        types: tail.tables.types(&tail.names),
        areas: tail.tables.areas(),
        loot_lists: tail.tables.loot_lists(),
        arena: tail.instance.active(),
        ask: true,
    };
    let entity = tail
        .selection
        .target
        .or_else(|| guid.and_then(|g| tail.index.as_ref()?.0.get(&g).copied()));
    let target = held.target(
        tail.index.as_deref(),
        &tail.stores,
        &tail.guild,
        entity,
        guid,
    );
    script.set_unit("target", target);
    if let (Some(target), Some(reread)) = (guid, tail.reread.as_mut()) {
        reread.reread(target);
    }
    let sets_usable = script.can_use_equipment_sets();
    Some(
        tail.usable
            .as_mut()
            .map(|u| {
                u.run(
                    sets_usable,
                    crate::windows::action::usable_cache::Pass::Full,
                )
            })
            .unwrap_or_default(),
    )
}

/// The UI's world entry (`0x528010`), run inside our create (`0x6e8186`) or at the UI init's end
/// (`0x52ae84`): `PLAYER_LOGIN` if the UI load armed it (`0x528193`), `PLAYER_ENTERING_WORLD`
/// (`0x5281a6`), then each part in the entry's order, ahead of every later packet.
pub(crate) fn world_entry(world: &mut World) {
    crate::ui_host::script::live::fire_handler_events(world);
    crate::ui_host::script::safe_world::lend(world, |script| {
        crate::ui_host::script::fire_armed_player_login(script);
        script.fire_event("PLAYER_ENTERING_WORLD", vec![]);
    });
    crate::ui_host::script::live::fire_handler_events(world);
    // The parts in the entry's call order (`0x5281ae`-`0x5282b2`).
    crate::windows::minimap::enter_world(world);
    crate::game_world::poi_marker::enter_world(world);
    crate::windows::chat::enter_world(world);
    crate::windows::action::bonus::enter_world(world);
    crate::windows::char::enter_world(world);
    crate::windows::items::watch::enter_world(world);
    crate::windows::quest::enter_world(world);
    benilla_session::net::send_query_time(world);
    crate::windows::quest_log::rows::world_entry_part(world);
    crate::windows::merchant::enter_world(world);
    crate::windows::trade::enter_world(world);
    // The pet step (`0x5281fe`), then the faction list's (`0x528208` -> `0x5d2bc0`): its fold's and its sort's `UPDATE_FACTION` (`0x5d1bfa`) with the player seated.
    crate::windows::pet::possess::world_entry_step(world);
    crate::ui_host::script::live::fire_handler_events(world);
    crate::windows::reputation::enter_world(world);
    crate::windows::tabard::enter_world(world);
    // The registrar's, the petition window's and the vendor's (`0x528217`, `0x528221`, `0x528258`).
    crate::windows::petition::enter_world(world);
    // The skill list's rebuild and `SKILL_LINES_CHANGED` (`0x528226`).
    crate::ui_host::script::live::in_turn(world, crate::windows::char::rebuild_skills);
    if world.contains_resource::<benilla_session::net::NetCommands>()
        && world.contains_resource::<crate::windows::mail::MailPending>()
    {
        if let Err(e) =
            world.run_system_cached(crate::windows::mail::send_query_next_mail_time_on_enter)
        {
            warn!("ui_mail: the world entry's mail part did not run: {e}");
        }
        crate::ui_host::script::live::fire_handler_events(world);
    }
    crate::windows::battlefield::world_entry_part(world);
    crate::windows::talent::enter_world(world);
    crate::windows::auction::enter_world(world);
    crate::windows::stable::enter_world(world);
    crate::windows::lfg::enter_world(world);
    crate::windows::arena_team::enter_world(world);
    crate::windows::guild_bank::enter_world(world);
    crate::windows::guild::enter_world(world);
    crate::windows::calendar::enter_world(world);
    crate::windows::rune::enter_world(world);
    crate::windows::currency::enter_world(world);
    crate::units::vehicle::enter_world(world);
    crate::windows::gm_ticket::enter_world(world);
    crate::windows::instance::encounter_enter_world(world);
    crate::ui_host::script::live::fire_handler_events(world);
    // In combat at the entry, `PLAYER_REGEN_DISABLED` and protected actions barred (`0x52834a`),
    // then combat binding mode 1 (`0x52835d`), ahead of the corpse step (`0x528362`).
    if self_unit_flags(world).is_some_and(|f| f & UNIT_FLAG_IN_COMBAT != 0) {
        crate::ui_host::script::safe_world::lend(world, |s| s.set_regen_enabled(false));
        crate::host::bindings::refresh_combat_binding_layer(world);
    }
    crate::player::death::world_entry_part(world);
    // The UI init clears the reload byte once its world entry returns (`0x52ae91`).
    if let Some(mut reload) = world.get_resource_mut::<crate::ui_host::script::ReloadEntry>() {
        reload.0 = false;
    }
}

/// Run the selection setter's tail inside the call that moved the selection: the writes, then the
/// usable update's signals and `PLAYER_TARGET_CHANGED` with the `World` lent and no borrow held, so
/// a listener's own select runs the whole setter nested and this tail's caller reads what it left.
pub(crate) fn target_set_tail(world: &mut World) {
    // The target the VM last heard, the clear's old guid (`0x524f2b` -> `0x5241b0`).
    let old = world
        .get_non_send_resource::<UiScript>()
        .and_then(UiScript::target_signalled);
    let Ok(Some(usable)) = world.run_system_cached(target_tail_writes) else {
        return;
    };
    // `target_tail_writes` answered, so the selection moved off `old`.
    let new = world.resource::<Selection>().guid;
    let cast = new.and_then(|g| {
        world
            .run_system_cached_with(crate::units::vplates::target_plate_cast, g)
            .ok()
            .flatten()
    });
    crate::ui_host::script::safe_world::lend(world, |script| {
        // The clear stops the old target's plate (`0x524278`) before `PLAYER_TARGET_CHANGED`.
        if let Some(old) = old {
            script.feed_nameplate_cast(old, None);
        }
        // Deviation: the new target's plate is fed here. 12340's feed (`0x524dc9`) runs while
        // `[0xbd07b0]` still holds the old target (written at `0x524f38`), so its target test
        // (`0x720e6d`) refuses it and the bar waits for the unit's next cast write; we show the
        // cast the unit is running at once.
        if let Some(new) = new {
            script.feed_nameplate_cast(new, cast.as_ref());
        }
        crate::windows::action::usable_cache::fire_into(script, usable);
        script.fire_event("PLAYER_TARGET_CHANGED", vec![]);
    });
}

/// `SMSG_POWER_UPDATE` (`0x7236c0`): the unit's predicted power, which `UnitPower` reads under
/// `predictedPower` until the field moves
/// ([`benilla_protocol::ObjectFields::set_predicted_power`]); ours or our pet's moving runs the
/// power-only usable update. A copy moved onto the maximum signals the type's event slot to every
/// token naming the unit (`0x722ca9` -> `0x60bf10`).
fn on_power_update(
    In(ev): In<benilla_protocol::SessionEvent>,
    index: Res<benilla_session::net::GuidIndex>,
    mut stores: Query<&mut ObjectStore>,
    self_guid: Option<Res<benilla_session::net::SelfGuid>>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    let benilla_protocol::SessionEvent::PowerUpdate {
        guid,
        power_type,
        value,
    } = ev
    else {
        return;
    };
    apply_predicted_power(
        guid,
        power_type,
        value,
        &index,
        &mut stores,
        self_guid.and_then(|g| g.0),
        &mut ui,
    );
}

/// The predicted-power set (`0x722c50`): clamps to the maximum, signals `UNIT_<POWER>` at the
/// maximum (`0x722ca9` -> `0x60bf10`), and refreshes the book's usable power for our player or pet
/// (`0x722cd2` -> `0x53d1b0`).
pub(crate) fn apply_predicted_power(
    guid: u64,
    power_type: u8,
    value: u32,
    index: &benilla_session::net::GuidIndex,
    stores: &mut Query<&mut ObjectStore>,
    me: Option<u64>,
    ui: &mut crate::ui_host::script::live::UiEvents,
) {
    let Some(mut store) = index.0.get(&guid).and_then(|&e| stores.get_mut(e).ok()) else {
        return;
    };
    if !store
        .bypass_change_detection()
        .0
        .set_predicted_power(power_type, value)
    {
        return;
    }
    store.set_changed();
    let max = store.0.unit_max_power(power_type).unwrap_or(0);
    if value.min(max) == max {
        if let Some(event) = power_event(power_type) {
            ui.unit_signal(guid, event, Vec::new());
        }
    }
    // Ours or our pet's moved: the power-only usable update (`0x722cd2` -> `0x53d1b0`).
    let pet = me
        .and_then(|g| index.0.get(&g))
        .and_then(|&e| stores.get(e).ok())
        .and_then(|s| s.0.unit_pet_guid());
    if me == Some(guid) || pet == Some(guid) {
        ui.world(crate::windows::action::usable_cache::step(
            crate::windows::action::usable_cache::Pass::Power,
        ));
    }
}

/// `SMSG_HEALTH_UPDATE` (`0x716d20`): the unit's predicted health, which `UnitHealth` reads under
/// `predictedHealth` until the health field moves
/// ([`benilla_protocol::ObjectFields::set_predicted_health`]). The reference fires no event here,
/// and sets the copy whatever the CVar says.
fn on_health_update(
    In(ev): In<benilla_protocol::SessionEvent>,
    index: Res<benilla_session::net::GuidIndex>,
    mut stores: Query<&mut ObjectStore>,
) {
    let benilla_protocol::SessionEvent::HealthUpdate { guid, value } = ev else {
        return;
    };
    apply_predicted_health(guid, value, &index, &mut stores);
}

/// The predicted-health set (`0x716050`).
pub(crate) fn apply_predicted_health(
    guid: u64,
    value: u32,
    index: &benilla_session::net::GuidIndex,
    stores: &mut Query<&mut ObjectStore>,
) {
    let Some(mut store) = index.0.get(&guid).and_then(|&e| stores.get_mut(e).ok()) else {
        return;
    };
    if store
        .bypass_change_detection()
        .0
        .set_predicted_health(value)
    {
        store.set_changed();
    }
}

/// `SMSG_SPELL_START` (`0x806897`) and `SMSG_SPELL_GO` (`0x80e690`) power word (`castFlags & 0x800`):
/// updates predicted health (`-2`, `0x716050`) or predicted power (`0x722c50`) unless
/// `UNIT_FIELD_FLAGS_2 & 0x100` is set, and on a mana `SMSG_SPELL_GO` arms the five-second mana
/// rule (`0x71c390`, `frame_ms + 5000`) regardless of `UNIT_FIELD_FLAGS_2 & 0x100`. A rune spell
/// (`5`) leaves its rune block to `on_rune_packet`; the start alone then sets predicted power 5 as
/// well, in its second set after the switch (`0x80690b`-`0x80692a`), which the go has not.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_cast_power(
    caster: u64,
    spell: &benilla_formats::SpellDisplay,
    power: u32,
    is_go: bool,
    frame_ms: u32,
    index: &benilla_session::net::GuidIndex,
    stores: &mut Query<&mut ObjectStore>,
    me: Option<u64>,
    ui: &mut crate::ui_host::script::live::UiEvents,
) {
    const POWER_HEALTH: u32 = 0xFFFF_FFFE;
    const POWER_RUNES: u32 = 5;
    const POWER_MANA: u32 = 0;
    const UNIT_FLAG2_SKIP_PREDICT: u32 = 0x100;
    const FIVE_SECOND_RULE_MS: u32 = 5_000;

    let Some(entity) = index.0.get(&caster).copied() else {
        return;
    };
    let Ok(store) = stores.get(entity) else {
        return;
    };
    // Only a unit is looked up (`0x806885`, `0x80e638`: type mask `0x8`).
    if !matches!(
        store.0.object_type(),
        Some(
            benilla_protocol::messages::ObjectType::Unit
                | benilla_protocol::messages::ObjectType::Player
        )
    ) {
        return;
    }
    let skip_predict = store.0.unit_flags2() & UNIT_FLAG2_SKIP_PREDICT != 0;
    match spell.power_type {
        POWER_HEALTH => {
            if !skip_predict {
                apply_predicted_health(caster, power, index, stores);
            }
        }
        POWER_RUNES => {
            if !is_go && !skip_predict {
                apply_predicted_power(caster, POWER_RUNES as u8, power, index, stores, me, ui);
            }
        }
        ty => {
            if !skip_predict {
                if let Ok(ty_u8) = u8::try_from(ty) {
                    apply_predicted_power(caster, ty_u8, power, index, stores, me, ui);
                }
            }
            if is_go && ty == POWER_MANA {
                if let Ok(mut store) = stores.get_mut(entity) {
                    store
                        .bypass_change_detection()
                        .0
                        .set_mana_regen_interrupt(frame_ms.wrapping_add(FIVE_SECOND_RULE_MS));
                }
            }
        }
    }
}

/// The vehicle the player sits in, whose flying bit `IsFlying` reads in place of the player's.
#[derive(bevy::ecs::system::SystemParam)]
struct SeatedVehicle<'w, 's> {
    me: Query<'w, 's, &'static crate::units::vehicle::Passenger, With<SelfPlayer>>,
    index: Option<Res<'w, benilla_session::net::GuidIndex>>,
    units: Query<
        'w,
        's,
        (
            Has<benilla_session::net::ActiveMover>,
            Option<&'static crate::net::RemoteMotion>,
            Option<&'static crate::net::UnitMoveModes>,
        ),
    >,
}

impl SeatedVehicle<'_, '_> {
    /// `Some` while the player is seated (passenger state 3): whether the vehicle's movement word
    /// holds `FLYING` (`0x612500`), false for a vehicle not held. The vehicle we drive is our
    /// mover, whose word is [`crate::player::Player`]'s; another's is its relayed pose's word with
    /// its granted modes.
    fn flying(&self, player: Option<&crate::player::Player>) -> Option<bool> {
        let seat = self
            .me
            .iter()
            .next()
            .filter(|p| p.state == crate::units::vehicle::SEATED)?;
        let unit = self
            .index
            .as_ref()
            .and_then(|i| i.0.get(&seat.vehicle))
            .and_then(|&e| self.units.get(e).ok());
        Some(unit.is_some_and(|(driven, remote, modes)| {
            if driven {
                player.is_some_and(|p| p.flying)
            } else {
                let word = remote.map_or(MoveFlags::empty(), |r| r.flags)
                    | modes.map_or(MoveFlags::empty(), |m| m.0);
                word.intersects(crate::units::creature_anim::move_flags::FLYING)
            }
        }))
    }
}

#[cfg(test)]
mod host_steps_tests;
#[cfg(test)]
mod token_cost_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// The round's `UNIT_COMBAT` (`0x5133b0`): the victim state's word, whatever the damage, the
    /// hit info as the descriptor's flags and the swing's school; an on-next-swing round that did
    /// not wound signals nothing (`0x755a60`).
    #[test]
    fn a_rounds_unit_combat_takes_the_victim_states_word() {
        use benilla_protocol::messages::hit_info as h;
        let round = |victim_state: u32, hit_info: u32, damage: u32, displayed: bool| {
            let swing = crate::units::creature_anim::SwingMessage {
                attacker: Entity::PLACEHOLDER,
                victim: None,
                hit_info,
                victim_state,
                damage,
                blocked: 0,
                displayed,
                school: 0x20,
                seq: 0,
            };
            let mut ui = crate::ui_host::script::live::UiEvents::default();
            melee_unit_combat(&mut ui, 0x42, &swing);
            ui.lines()
        };
        assert_eq!(
            round(1, h::CRIT, 9, true),
            ["UNIT_COMBAT@0x42 WOUND CRITICAL 9 32"]
        );
        assert_eq!(
            round(1, h::FULL_ABSORB, 0, true),
            ["UNIT_COMBAT@0x42 WOUND ABSORB 0 32"]
        );
        assert_eq!(round(0, h::MISS, 0, true), ["UNIT_COMBAT@0x42 MISS  0 32"]);
        assert_eq!(round(4, 0, 5, true), ["UNIT_COMBAT@0x42 INTERRUPT  5 32"]);
        assert_eq!(round(8, 0, 0, true), ["UNIT_COMBAT@0x42 DEFLECT  0 32"]);
        assert!(round(2, 0, 0, false).is_empty(), "a hidden dodge");
        assert!(round(9, 0, 0, true).is_empty(), "past the table");
    }

    /// Seated (state 3), `IsFlying` reads the vehicle: a creature's granted word, the player's
    /// own mover when we drive it, false for a vehicle not held; standing, or still boarding, no
    /// vehicle answer at all.
    #[test]
    fn the_seated_vehicle_answers_for_flying() {
        use crate::units::creature_anim::move_flags::{MoveFlags, FLYING};
        use crate::units::vehicle::{Passenger, SEATED};
        use bevy::ecs::system::SystemState;

        let ask = |state: u8, vehicle: Option<(bool, MoveFlags)>, player_flying: bool| {
            let mut world = World::new();
            let mut index = benilla_session::net::GuidIndex(Default::default());
            if let Some((driven, word)) = vehicle {
                let mut e = world.spawn(crate::net::UnitMoveModes(word));
                if driven {
                    e.insert(benilla_session::net::ActiveMover);
                }
                index.0.insert(77, e.id());
            }
            world.insert_resource(index);
            world.spawn((
                SelfPlayer,
                Passenger {
                    vehicle: 77,
                    seat: 0,
                    state,
                },
            ));
            let mut player = crate::player::Player::default();
            player.flying = player_flying;
            let mut sys: SystemState<SeatedVehicle> = SystemState::new(&mut world);
            sys.get(&world).flying(Some(&player))
        };
        assert_eq!(ask(SEATED, Some((false, FLYING)), false), Some(true));
        assert_eq!(
            ask(SEATED, Some((false, MoveFlags::empty())), true),
            Some(false)
        );
        assert_eq!(
            ask(SEATED, Some((true, MoveFlags::empty())), true),
            Some(true)
        );
        assert_eq!(ask(SEATED, None, true), Some(false));
        assert_eq!(ask(1, Some((false, FLYING)), false), None);
    }

    /// `UnitIsPVP` and `UnitIsPVPFreeForAll` read `UNIT_FIELD_BYTES_2` byte 1 (`0x60ceae`,
    /// `0x60d03c`): `0x1` and `0x4`, not the `UNIT_FIELD_FLAGS` or `PLAYER_FLAGS` bits.
    #[test]
    fn the_pvp_predicates_read_the_bytes_2_flags() {
        let snap = |pairs: &[(u16, u32)]| {
            snapshot(
                &ObjectStore(benilla_protocol::ObjectFields::from_pairs(pairs)),
                0,
                None,
                0,
                false,
                None,
                Default::default(),
            )
        };
        // `UNIT_FIELD_BYTES_2` 164, `UNIT_FIELD_FLAGS` 46.
        let s = snap(&[(benilla_protocol::field::FIELD_UNIT_BYTES_2, 0x05 << 8)]);
        assert!(s.pvp && s.is_pvp_ffa);
        let s = snap(&[(benilla_protocol::field::FIELD_UNIT_BYTES_2, 0x01 << 8)]);
        assert!(s.pvp && !s.is_pvp_ffa);
        let s = snap(&[(benilla_protocol::field::FIELD_UNIT_FLAGS, 0x1000)]);
        assert!(!s.pvp && !s.is_pvp_ffa, "the 1.12 bits are not read");
    }

    /// `"mouseover"` resolves through the guid the track publishes: a held unit (`0x60aefa`); a
    /// published GameObject the resolver rejects, so it names nobody.
    #[test]
    fn the_mouseover_token_resolves_the_published_unit_only() {
        use crate::target::MouseoverGuid;
        use bevy::ecs::system::RunSystemOnce;
        const WOLF: u64 = 0xF130_0000_4500_0001;
        const CHEST: u64 = 0xF110_0000_0000_0004;

        let mut app = App::new();
        app.init_resource::<crate::windows::party::GroupState>()
            .init_resource::<benilla_session::net::GuidIndex>();
        let wolf = app
            .world_mut()
            .spawn(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (2, 0x9),
            ])))
            .id();
        let chest = app
            .world_mut()
            .spawn(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (2, 0x21),
            ])))
            .id();
        let mut index = app
            .world_mut()
            .resource_mut::<benilla_session::net::GuidIndex>();
        index.0.insert(WOLF, wolf);
        index.0.insert(CHEST, chest);
        let resolve = |app: &mut App| {
            app.world_mut()
                .run_system_once(|tokens: UnitTokens| {
                    tokens.resolve("mouseover", &Selection::default(), VmUnits::default())
                })
                .unwrap()
        };
        assert_eq!(resolve(&mut app), None, "nothing published");
        app.insert_resource(MouseoverGuid(Some(WOLF)));
        assert_eq!(resolve(&mut app), Some((wolf, WOLF)), "the published unit");
        app.insert_resource(MouseoverGuid(Some(CHEST)));
        assert_eq!(resolve(&mut app), None, "a GameObject names nobody");
    }

    /// `partypetN` and `raidpetN` through the one resolver: the pet the member's descriptor names
    /// while it is held, else the roster record's, and a pet the object manager does not hold names
    /// no unit.
    mod group_pet_tokens {
        use super::*;
        use crate::windows::party::{GroupState, GROUPTYPE_RAID};
        use benilla_protocol::messages::{member_status, GroupMemberEntry, PartyMemberStatsInfo};
        use benilla_protocol::ObjectFields;
        use benilla_session::net::GuidIndex;
        use bevy::ecs::system::RunSystemOnce;

        const ME: u64 = 0x10;
        const MY_PET: u64 = 0xF140_0000_0000_0010;
        /// `UNIT_FIELD_CHARM` and `UNIT_FIELD_SUMMON`, each a two-field guid.
        const CHARM: u16 = benilla_protocol::field::FIELD_UNIT_CHARM;
        const SUMMON: u16 = benilla_protocol::field::FIELD_UNIT_SUMMON;

        /// The `i`-th party member (1-based), `0x1000 + i`, and its pet.
        fn member(i: u64) -> u64 {
            0x1000 + i
        }
        fn pet(i: u64) -> u64 {
            0xF140_0000_0000_0000 + i
        }

        fn guid_field(field: u16, guid: u64) -> [(u16, u32); 2] {
            [(field, guid as u32), (field + 1, (guid >> 32) as u32)]
        }

        fn store(pairs: &[(u16, u32)]) -> ObjectStore {
            ObjectStore(ObjectFields::from_pairs(pairs))
        }

        /// Hold `guid` in the object manager with these fields.
        fn stream(app: &mut App, guid: u64, pairs: &[(u16, u32)]) -> Entity {
            let e = app.world_mut().spawn((Guid(guid), store(pairs))).id();
            app.world_mut()
                .resource_mut::<GuidIndex>()
                .0
                .insert(guid, e);
            e
        }

        fn entry(guid: u64, flags: u8) -> GroupMemberEntry {
            GroupMemberEntry {
                name: format!("M{guid:x}"),
                guid,
                status: member_status::ONLINE,
                flags,
                roles: 0,
            }
        }

        /// Us, held, and an empty group.
        fn app() -> (App, Entity) {
            let mut app = App::new();
            app.init_resource::<GuidIndex>()
                .init_resource::<GroupState>();
            let me = app
                .world_mut()
                .spawn((SelfPlayer, Guid(ME), store(&[])))
                .id();
            app.world_mut().resource_mut::<GuidIndex>().0.insert(ME, me);
            (app, me)
        }

        /// A party of `n` with each member's record naming its pet as `online`; `pets` holds the
        /// pets, `members` the members, a member's descriptor naming its pet by `SUMMON`.
        fn party(n: u64, members: bool, pets: bool) -> App {
            let (mut app, _) = app();
            let list = (1..=n).map(|i| entry(member(i), 0)).collect();
            app.world_mut()
                .resource_mut::<GroupState>()
                .apply_list(0, 0, list, ME, None, Some(ME));
            for i in 1..=n {
                let record = PartyMemberStatsInfo {
                    status: Some(member_status::ONLINE.into()),
                    pet_guid: Some(pet(i)),
                    ..Default::default()
                };
                app.world_mut()
                    .resource_mut::<GroupState>()
                    .apply_stats(member(i), true, record);
                if pets {
                    stream(&mut app, pet(i), &[]);
                }
                if members {
                    stream(&mut app, member(i), &guid_field(SUMMON, pet(i)));
                }
            }
            app
        }

        fn resolve(app: &mut App, token: &str) -> Option<(Entity, u64)> {
            let token = token.to_string();
            app.world_mut()
                .run_system_once(move |tokens: UnitTokens| {
                    tokens.resolve(&token, &Selection::default(), VmUnits::default())
                })
                .unwrap()
        }

        fn guid_of(app: &mut App, token: &str) -> Option<u64> {
            resolve(app, token).map(|(_, guid)| guid)
        }

        /// `partypetN` is the Nth party slot's pet, and `partyN` is still the slot's member: the
        /// pet arms sit ahead of `party`, whose prefix they share.
        #[test]
        fn partypet_names_the_pet_of_the_slot_and_party_the_member() {
            let mut app = party(4, true, true);
            for i in 1..=4 {
                assert_eq!(guid_of(&mut app, &format!("partypet{i}")), Some(pet(i)));
                assert_eq!(guid_of(&mut app, &format!("party{i}")), Some(member(i)));
            }
            let entity = resolve(&mut app, "partypet2").unwrap().0;
            assert_eq!(
                app.world().get::<Guid>(entity).map(|g| g.0),
                Some(pet(2)),
                "the entity is the pet's"
            );
        }

        /// The compares fold ASCII case (`_strnicmp`).
        #[test]
        fn the_pet_tokens_fold_case() {
            let mut app = party(1, true, true);
            for token in ["PartyPet1", "PARTYPET1", "partyPET1"] {
                assert_eq!(guid_of(&mut app, token), Some(pet(1)), "{token}");
            }
        }

        /// The number is 1-based and read as digits: `0`, a missing number, a letter, a sign and
        /// a number past the four slots each name no slot. The reference's `partypetN` has no bound
        /// and reads past its table; here it is nobody, as `partyN`.
        #[test]
        fn a_partypet_number_outside_one_to_four_names_nobody() {
            let mut app = party(4, true, true);
            for token in [
                "partypet0",
                "partypet5",
                "partypet",
                "partypetX",
                "partypet+1",
                "partypet1x",
                "partypet99999999999999999999",
            ] {
                assert_eq!(resolve(&mut app, token), None, "{token}");
            }
        }

        /// A held member names `CHARM` before `SUMMON`, and a held member with neither is petless
        /// whatever its record says.
        #[test]
        fn a_held_member_names_its_charm_else_summon_and_never_its_record() {
            let mut app = party(1, false, true);
            let charmed = stream(&mut app, 0xF130_0000_0000_0042, &[]);
            let held = stream(&mut app, member(1), &guid_field(SUMMON, pet(1)));
            assert_eq!(guid_of(&mut app, "partypet1"), Some(pet(1)), "SUMMON");

            let both: Vec<_> = guid_field(CHARM, 0xF130_0000_0000_0042)
                .into_iter()
                .chain(guid_field(SUMMON, pet(1)))
                .collect();
            app.world_mut().entity_mut(held).insert(store(&both));
            assert_eq!(
                resolve(&mut app, "partypet1"),
                Some((charmed, 0xF130_0000_0000_0042)),
                "CHARM first"
            );

            app.world_mut().entity_mut(held).insert(store(&[]));
            assert_eq!(
                resolve(&mut app, "partypet1"),
                None,
                "the record names a held pet, but the member's own descriptor is asked first"
            );
        }

        /// A member the object manager does not hold answers from its record's pet guid, which
        /// `partypetN` reads only while the record reads online.
        #[test]
        fn an_unheld_member_names_its_records_pet_while_online() {
            let mut app = party(1, false, false);
            assert_eq!(resolve(&mut app, "partypet1"), None, "the pet is not held");

            let held = stream(&mut app, pet(1), &[]);
            assert_eq!(resolve(&mut app, "partypet1"), Some((held, pet(1))));

            let offline = PartyMemberStatsInfo {
                status: Some(member_status::OFFLINE.into()),
                ..Default::default()
            };
            app.world_mut()
                .resource_mut::<GroupState>()
                .apply_stats(member(1), false, offline);
            assert_eq!(resolve(&mut app, "partypet1"), None, "an offline record");
        }

        /// A raid of five: the wire's members, the last in another subgroup, then us (row 5,
        /// `0x6d900a`).
        fn raid() -> App {
            let (mut app, _) = app();
            let list = vec![
                entry(member(1), 0),
                entry(member(2), 1),
                entry(member(3), 1),
                entry(member(4), 2),
            ];
            app.world_mut().resource_mut::<GroupState>().apply_list(
                GROUPTYPE_RAID,
                0,
                list,
                ME,
                None,
                Some(ME),
            );
            app
        }

        /// `raidpetN` is the pet of `GetRaidRosterInfo` row N, the row `raidN` names.
        #[test]
        fn raidpet_names_the_pet_of_the_row_raid_names() {
            let mut app = raid();
            // Row 2 is `member(2)`, held with a pet; row 5 is us.
            let held_pet = stream(&mut app, pet(2), &[]);
            stream(&mut app, member(2), &guid_field(SUMMON, pet(2)));
            let mine = stream(&mut app, MY_PET, &[]);
            let me = app.world().resource::<GuidIndex>().0[&ME];
            app.world_mut()
                .entity_mut(me)
                .insert(store(&guid_field(SUMMON, MY_PET)));

            assert_eq!(resolve(&mut app, "raidpet2"), Some((held_pet, pet(2))));
            assert_eq!(
                resolve(&mut app, "raidpet5"),
                Some((mine, MY_PET)),
                "our own row"
            );
            assert_eq!(
                guid_of(&mut app, "raid2"),
                Some(member(2)),
                "raidN is unchanged"
            );
            assert_eq!(guid_of(&mut app, "raid5"), Some(ME));
            assert_eq!(resolve(&mut app, "raidpet1"), None, "row 1 has no pet");
            for token in ["raidpet0", "raidpet6", "raidpet", "raidpetX", "raidpet+3"] {
                assert_eq!(resolve(&mut app, token), None, "{token}");
            }
            assert_eq!(guid_of(&mut app, "RaidPet2"), Some(pet(2)), "case folds");
        }

        /// `raidpetN`'s record leg has no online test, where `partypetN`'s has one.
        #[test]
        fn a_raid_pet_reads_the_record_of_an_offline_member_a_party_pet_does_not() {
            let mut app = raid();
            let record = PartyMemberStatsInfo {
                status: Some(member_status::OFFLINE.into()),
                pet_guid: Some(pet(1)),
                ..Default::default()
            };
            app.world_mut()
                .resource_mut::<GroupState>()
                .apply_stats(member(1), true, record);
            let held = stream(&mut app, pet(1), &[]);
            // Row 1 and party slot 1 are the same member.
            assert_eq!(resolve(&mut app, "raidpet1"), Some((held, pet(1))));
            assert_eq!(resolve(&mut app, "partypet1"), None);
        }

        /// A party pet in view answers the range verbs: the token resolves to it at the call and the
        /// verb measures its object then (`0x51b240`).
        #[test]
        fn the_range_verbs_measure_a_party_pet() {
            let mut app = party(1, true, false);
            let me = app.world().resource::<GuidIndex>().0[&ME];
            app.world_mut()
                .entity_mut(me)
                .insert(Transform::from_xyz(0.0, 0.0, 0.0));
            // A unit (type mask 9), as the walk reaches only held units (`0x4d4db0`, mask 8).
            let held = stream(&mut app, pet(1), &[(2, 0x9)]);
            // Along one axis, so d² is exactly yards².
            app.world_mut()
                .entity_mut(held)
                .insert(Transform::from_xyz(15.0, 0.0, 0.0));
            app.init_resource::<Reputations>();
            app.insert_resource(Selection::default());
            app.insert_non_send_resource(UiScript::new().unwrap());
            app.world_mut()
                .non_send_resource_mut::<UiScript>()
                .set_unit_guids(&benilla_ui::script::UnitGuids {
                    player: ME,
                    party: [member(1), 0, 0, 0],
                    party_pets: [pet(1), 0, 0, 0],
                    held: std::collections::HashMap::from([(ME, 0), (pet(1), 0)]),
                    ..Default::default()
                });
            app.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
            let answer = |app: &mut App, expr: &str| {
                crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
                    s.eval::<bool>(expr).unwrap()
                })
                .expect("a VM")
            };
            assert!(answer(
                &mut app,
                r#"return CheckInteractDistance("partypet1", 4) ~= nil"#
            ));
            assert!(
                answer(
                    &mut app,
                    r#"return CheckInteractDistance("partypet1", 3) == nil"#
                ),
                "15 yards is outside the 10-yard row"
            );
            assert!(
                answer(
                    &mut app,
                    r#"return CheckInteractDistance("partypet2", 4) == nil"#
                ),
                "no second member"
            );
        }
    }

    /// The `target` chain through the one resolver: a base, then a hop off each held unit's
    /// `UNIT_FIELD_TARGET`, so `party1target`, `pettarget` and `raid3target` name the unit at the
    /// end of the chain and any break in it names nobody.
    mod target_chain_tokens {
        use super::*;
        use crate::target::MouseoverGuid;
        use crate::windows::party::{GroupState, GROUPTYPE_RAID};
        use benilla_protocol::messages::{member_status, GroupMemberEntry};
        use benilla_protocol::ObjectFields;
        use benilla_session::net::GuidIndex;
        use bevy::ecs::system::RunSystemOnce;

        const ME: u64 = 0x10;
        /// party1 and raid2, party2 and raid3, party3 and raid4.
        const A: u64 = 0x1001;
        const B: u64 = 0x1002;
        const C: u64 = 0x1003;
        const MOB: u64 = 0xF130_0000_0000_0001;
        /// A unit with no target, the mouseover.
        const LONELY: u64 = 0xF130_0000_0000_0002;
        const MY_PET: u64 = 0xF140_0000_0000_0010;
        const A_PET: u64 = 0xF140_0000_0000_1001;
        /// A game object that still carries a value where a unit keeps its target.
        const CHEST: u64 = 0xF110_0000_0000_0003;
        /// Named by `C`'s target and held by no one.
        const GONE: u64 = 0xF130_0000_0000_0099;

        /// `OBJECT_FIELD_TYPE`, and the masks the object manager's typemask test reads.
        const OBJECT_TYPE: u16 = benilla_protocol::field::FIELD_OBJECT_TYPE;
        const PLAYER: u32 = 0x19;
        const UNIT: u32 = 0x09;
        const GAME_OBJECT: u32 = 0x21;
        /// `UNIT_FIELD_SUMMON` and `UNIT_FIELD_TARGET`, each a two-field guid.
        const SUMMON: u16 = benilla_protocol::field::FIELD_UNIT_SUMMON;
        const TARGET: u16 = benilla_protocol::field::FIELD_UNIT_TARGET;

        fn fields(kind: u32, summon: u64, target: u64) -> ObjectStore {
            let mut pairs = vec![(OBJECT_TYPE, kind)];
            for (field, guid) in [(SUMMON, summon), (TARGET, target)] {
                pairs.push((field, guid as u32));
                pairs.push((field + 1, (guid >> 32) as u32));
            }
            ObjectStore(ObjectFields::from_pairs(&pairs))
        }

        fn entry(guid: u64) -> GroupMemberEntry {
            GroupMemberEntry {
                name: format!("M{guid:x}"),
                guid,
                status: member_status::ONLINE,
                flags: 0,
                roles: 0,
            }
        }

        /// The world's targets: we target the mob and so does `A`, the mob targets `B`, `B` targets
        /// `A`, our pet targets the mob and `A`'s targets `B`, `C` targets a unit nobody holds, and
        /// `LONELY` targets nobody. We select the mob and hover `LONELY`. The group is a raid of
        /// us, `A`, `B` and `C`, all in our subgroup, so the three are also party slots 1 to 3.
        fn app() -> App {
            let mut app = App::new();
            app.init_resource::<GuidIndex>()
                .init_resource::<GroupState>();
            let spawn = |app: &mut App, guid: u64, store: ObjectStore| {
                let e = app.world_mut().spawn((Guid(guid), store)).id();
                app.world_mut()
                    .resource_mut::<GuidIndex>()
                    .0
                    .insert(guid, e);
                e
            };
            let me = spawn(&mut app, ME, fields(PLAYER, MY_PET, MOB));
            app.world_mut().entity_mut(me).insert(SelfPlayer);
            // Our player is the active guid's object (`0x4d3790`, `0x4d4db0`).
            app.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
            spawn(&mut app, A, fields(PLAYER, A_PET, MOB));
            spawn(&mut app, B, fields(PLAYER, 0, A));
            spawn(&mut app, C, fields(PLAYER, 0, GONE));
            let mob = spawn(&mut app, MOB, fields(UNIT, 0, B));
            spawn(&mut app, LONELY, fields(UNIT, 0, 0));
            spawn(&mut app, MY_PET, fields(UNIT, 0, MOB));
            spawn(&mut app, A_PET, fields(UNIT, 0, B));
            app.world_mut().resource_mut::<GroupState>().apply_list(
                GROUPTYPE_RAID,
                0,
                vec![entry(A), entry(B), entry(C)],
                ME,
                None,
                Some(ME),
            );
            app.insert_resource(Selection {
                target: Some(mob),
                guid: Some(MOB),
                ..Default::default()
            });
            app.insert_resource(MouseoverGuid(Some(LONELY)));
            let mut bar = crate::windows::pet::PetBar::default();
            bar.spells.pet_guid = MY_PET;
            app.insert_resource(bar);
            app
        }

        fn resolve(app: &mut App, token: &str) -> Option<(Entity, u64)> {
            let token = token.to_string();
            app.world_mut()
                .run_system_once(move |tokens: UnitTokens, selection: Res<Selection>| {
                    tokens.resolve(&token, &selection, VmUnits::default())
                })
                .unwrap()
        }

        fn guid_of(app: &mut App, token: &str) -> Option<u64> {
            resolve(app, token).map(|(_, guid)| guid)
        }

        /// Every base takes hops, and each hop reads the current unit's own target, so the answer
        /// is the unit the chain ends on, its entity the one the object manager holds.
        #[test]
        fn a_target_suffix_names_the_unit_at_the_end_of_the_chain() {
            let mut app = app();
            for (token, want) in [
                ("party1target", MOB),
                ("party2target", A),
                ("party1targettarget", B),
                ("party1targettargettarget", A),
                ("playertarget", MOB),
                ("playertargettarget", B),
                ("partypet1target", B),
                ("pettarget", MOB),
                ("pettargettarget", B),
                ("target", MOB),
                ("targettarget", B),
                ("targettargettarget", A),
                ("raid4target", MOB),
                ("raid1target", MOB),
                ("raid2target", A),
                ("raid1targettarget", B),
                ("raidpet4target", MOB),
                ("raidpet1target", B),
                ("mouseover", LONELY),
            ] {
                assert_eq!(guid_of(&mut app, token), Some(want), "{token}");
            }
            let (entity, guid) = resolve(&mut app, "party2targettarget").unwrap();
            assert_eq!(guid, MOB);
            assert_eq!(
                app.world().get::<Guid>(entity).map(|g| g.0),
                Some(MOB),
                "the entity is the mob's"
            );
        }

        /// A unit with no target ends the chain, as does a target the object manager does not hold,
        /// a hop off anything but a unit (typemask 8) and a base that names no one.
        #[test]
        fn a_chain_that_breaks_names_nobody() {
            let mut app = app();
            for token in [
                // The mouseover targets nobody, and so nothing follows it.
                "mouseovertarget",
                "mouseovertargettarget",
                // `C` targets a guid nobody holds.
                "party3target",
                "raid3target",
                // Nor does a further hop go past the break.
                "party3targettarget",
                // A base no one holds: party4 is nobody, raid5 is past the roster, a missing or
                // zero number names no row, and `B` has no pet.
                "party4target",
                "raid5target",
                "raid0target",
                "partytarget",
                "partypet2target",
                "raidpet2target",
            ] {
                assert_eq!(resolve(&mut app, token), None, "{token}");
            }

            // A hop off a game object is nobody, whatever its descriptor holds where a unit
            // keeps its target.
            let chest = app
                .world_mut()
                .spawn((Guid(CHEST), fields(GAME_OBJECT, 0, A)))
                .id();
            app.world_mut()
                .resource_mut::<GuidIndex>()
                .0
                .insert(CHEST, chest);
            app.insert_resource(Selection {
                target: Some(chest),
                guid: Some(CHEST),
                ..Default::default()
            });
            assert_eq!(guid_of(&mut app, "target"), Some(CHEST), "the base is held");
            assert_eq!(resolve(&mut app, "targettarget"), None);
        }

        /// Text after the base, or after a hop, that is not `target` names nobody, and `npc` is
        /// an exact compare with no chain.
        #[test]
        fn text_that_is_not_a_target_hop_names_nobody() {
            let mut app = app();
            for token in [
                "party1foo",
                "party1targetfoo",
                "party1targettarge",
                "party1 target",
                "playerfoo",
                "playertargets",
                "pettarge",
                "targetfoo",
                "mouseoverx",
                "raid2targettargetfoo",
                "npctarget",
                "bogus",
                "",
            ] {
                assert_eq!(resolve(&mut app, token), None, "{token}");
            }
            // The control: the same tokens without the tail resolve.
            assert_eq!(guid_of(&mut app, "party1"), Some(A));
            assert_eq!(guid_of(&mut app, "player"), Some(ME));
        }

        /// The compares fold ASCII case, the hops' included (`_strnicmp`), and the chain has no
        /// depth limit: three hops round `A`, the mob and `B` come back to `A`.
        #[test]
        fn a_chain_folds_case_and_has_no_depth_limit() {
            let mut app = app();
            for token in [
                "PARTY1TARGET",
                "Party1Target",
                "party1TARGET",
                "PartY1tArGeT",
            ] {
                assert_eq!(guid_of(&mut app, token), Some(MOB), "{token}");
            }
            assert_eq!(guid_of(&mut app, "PlayerTarget"), Some(MOB));
            assert_eq!(guid_of(&mut app, "TargetTargetTarget"), Some(A));
            assert_eq!(guid_of(&mut app, "RaidPet4Target"), Some(MOB));
            for hops in [3, 30, 3000] {
                let token = format!("party1{}", "target".repeat(hops));
                assert_eq!(guid_of(&mut app, &token), Some(A), "{hops} hops round A");
            }
            let token = format!("party1{}", "target".repeat(3001));
            assert_eq!(guid_of(&mut app, &token), Some(MOB));
        }

        /// A number wraps in 32 bits as the reference's inline parse does: 2^32 + 1 is row 1, and
        /// digits stop at the first letter.
        #[test]
        fn a_row_number_wraps_as_the_reference_parse_does() {
            let mut app = app();
            assert_eq!(guid_of(&mut app, "party4294967297target"), Some(MOB));
            assert_eq!(guid_of(&mut app, "party01target"), Some(MOB));
            assert_eq!(guid_of(&mut app, "party1x"), None);
        }

        /// 12340's other bases and hops on the host (`0x60abf0`): `focus` reads the VM's focus,
        /// a `pet` hop off us or a group member reads its pet and off another unit is refused,
        /// and a name the VM's lookup finds (`0x60a630`) reads as its unit, hops and all. With no
        /// VM, `focus` and a name name nobody.
        #[test]
        fn the_focus_the_pet_hop_and_a_name_resolve_on_the_host() {
            let mut app = app();
            let mut vm = UiScript::new().expect("a VM");
            vm.set_unit_guids(&benilla_ui::script::UnitGuids {
                player: ME,
                raid: vec![A, B, C, ME],
                ..Default::default()
            });
            vm.set_unit(
                "raid1",
                Some(UnitState {
                    exists: true,
                    guid: A,
                    name: Some("Alys".into()),
                    ..Default::default()
                }),
            );
            vm.set_focus_guid(B);
            assert_eq!(guid_of(&mut app, "focus"), None, "no VM, no focus");
            assert_eq!(guid_of(&mut app, "Alys"), None, "no VM, no names");
            app.world_mut().insert_non_send_resource(vm);
            let with_vm = |app: &mut App, token: &str| {
                let token = token.to_string();
                app.world_mut()
                    .run_system_once(
                        move |tokens: UnitTokens,
                              selection: Res<Selection>,
                              vm: NonSend<UiScript>| {
                            tokens
                                .resolve(&token, &selection, VmUnits::of(&vm))
                                .map(|u| u.1)
                        },
                    )
                    .unwrap()
            };
            for (token, want) in [
                ("focus", Some(B)),
                ("focustarget", Some(A)),
                ("playerpet", Some(MY_PET)),
                ("party1pet", Some(A_PET)),
                ("party1-pet-target", Some(B)),
                ("raid1pettarget", Some(B)),
                ("targetpet", None),
                ("alys", Some(A)),
                ("Alys-target", Some(MOB)),
                ("Alys-pet", Some(A_PET)),
                ("Nobody", None),
                ("vehicle", None),
            ] {
                assert_eq!(with_vm(&mut app, token), want, "{token}");
            }
        }
    }

    /// The range verbs end to end: `CheckInteractDistance` and `CanInspect` resolve their token at
    /// the call and measure the unit it names then (`0x51b240`, `0x60c1f0`), so they answer for a
    /// `target` chain, on the unit the chain names and not on the base.
    #[test]
    fn the_range_verbs_answer_for_a_target_chain() {
        use benilla_protocol::messages::{member_status, GroupMemberEntry, ObjectFields};

        const ME: u64 = 0x10;
        const A: u64 = 0x1001;
        const B: u64 = 0x1002;
        const MOB: u64 = 0xF130_0000_0000_0001;
        const A_PET: u64 = 0xF140_0000_0000_1001;
        /// `OBJECT_FIELD_TYPE`, `UNIT_FIELD_SUMMON`, `UNIT_FIELD_TARGET` and `UNIT_FIELD_FLAGS`.
        const OBJECT_TYPE: u16 = benilla_protocol::field::FIELD_OBJECT_TYPE;
        const SUMMON: u16 = benilla_protocol::field::FIELD_UNIT_SUMMON;
        const TARGET: u16 = benilla_protocol::field::FIELD_UNIT_TARGET;
        const FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
        /// `UNIT_FIELD_FLAGS` bit 1 (NON_ATTACKABLE), which `can_attack` refuses.
        const NON_ATTACKABLE: u32 = 1 << 1;

        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin))
            .insert_state(benilla_session::char_select::ClientState::InWorld)
            .init_resource::<Selection>()
            .init_resource::<crate::windows::pet::PetBar>()
            .init_resource::<benilla_session::net::GuidIndex>()
            .init_resource::<Reputations>()
            .init_resource::<crate::windows::party::GroupState>()
            .insert_resource(NetCommands(tx))
            .insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        app.insert_non_send_resource(UiScript::new().unwrap());

        // We at the origin, party1 (`A`) 5 yards off with a pet 15 yards off, the mob 20 yards
        // off, and `B` 3 yards off. We and `A` target the mob, the mob targets `B`, the pet
        // targets `B`, and `B` targets nobody. The players are not attackable, so inspectable.
        let mut spawn = |guid: u64, kind: u32, summon: u64, target: u64, yards: f32| {
            let mut pairs = vec![(OBJECT_TYPE, kind), (FLAGS, NON_ATTACKABLE)];
            for (field, guid) in [(SUMMON, summon), (TARGET, target)] {
                pairs.push((field, guid as u32));
                pairs.push((field + 1, (guid >> 32) as u32));
            }
            let e = app
                .world_mut()
                .spawn((
                    Guid(guid),
                    ObjectStore(ObjectFields::from_pairs(&pairs)),
                    // Along one axis, so d² is exactly yards².
                    Transform::from_xyz(yards, 0.0, 0.0),
                ))
                .id();
            app.world_mut()
                .resource_mut::<benilla_session::net::GuidIndex>()
                .0
                .insert(guid, e);
            e
        };
        let me = spawn(ME, 0x19, 0, MOB, 0.0);
        spawn(A, 0x19, A_PET, MOB, 5.0);
        spawn(A_PET, 0x09, 0, B, 15.0);
        let mob = spawn(MOB, 0x09, 0, B, 20.0);
        spawn(B, 0x19, 0, 0, 3.0);
        app.world_mut().entity_mut(me).insert(SelfPlayer);
        app.world_mut()
            .resource_mut::<crate::windows::party::GroupState>()
            .apply_list(
                0,
                0,
                vec![GroupMemberEntry {
                    name: "Brisca".into(),
                    guid: A,
                    status: member_status::ONLINE,
                    flags: 0,
                    roles: 0,
                }],
                ME,
                None,
                Some(ME),
            );
        app.insert_resource(Selection {
            target: Some(mob),
            guid: Some(MOB),
            ..Default::default()
        });
        app.update();

        // The tokens resolve against the world at the call, which the verbs read lent.
        let answers = |app: &mut App, expr: &str| {
            crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
                s.eval::<bool>(&format!("return {expr} ~= nil")).unwrap()
            })
            .expect("a VM")
        };
        // The base and each hop, at their own distances: the 10-yard row is `3`, the 30-yard `4`.
        for (token, kind, want) in [
            ("player", 3, true),
            ("target", 3, false),
            ("target", 4, true),
            ("playertarget", 3, false),
            ("playertarget", 4, true),
            ("party1target", 3, false),
            ("party1target", 4, true),
            ("PARTY1TARGET", 4, true),
            ("party1targettarget", 3, true),
            ("targettarget", 3, true),
            ("partypet1", 3, false),
            ("partypet1", 4, true),
            ("partypet1target", 3, true),
            // `B` targets nobody, so the chain ends there.
            ("party1targettargettarget", 4, false),
            ("party2target", 4, false),
            ("party1foo", 4, false),
            ("npctarget", 4, false),
        ] {
            assert_eq!(
                answers(
                    &mut app,
                    &format!(r#"CheckInteractDistance("{token}", {kind})"#)
                ),
                want,
                "CheckInteractDistance({token}, {kind})"
            );
        }
        // `CanInspect`: a player within 10 yards, so `B` and not the mob 20 yards off.
        for (token, want) in [
            ("party1targettarget", true),
            ("targettarget", true),
            ("party1", true),
            ("party1target", false),
            ("target", false),
            ("party1targettargettarget", false),
        ] {
            assert_eq!(
                answers(&mut app, &format!(r#"CanInspect("{token}")"#)),
                want,
                "CanInspect({token})"
            );
        }
    }

    /// The team digit comes off the race byte, whatever template sits beside it (a GM's 35).
    #[test]
    fn the_team_digit_comes_off_the_race_byte_not_the_faction_template() {
        use benilla_protocol::ObjectFields;
        /// `UNIT_FIELD_FACTIONTEMPLATE` and `UNIT_FIELD_BYTES_0` (`[obj+0x110]+0x74`, `+0x78`).
        const FACTIONTEMPLATE: u16 = benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE;
        const BYTES_0: u16 = benilla_protocol::field::FIELD_UNIT_BYTES_0;
        /// vmangos's GM template: `FactionTemplate.dbc` group mask 0.
        const GM_TEMPLATE: u32 = 35;

        let team = |fields: &[(u16, u32)]| {
            snapshot(
                &ObjectStore(ObjectFields::from_pairs(fields)),
                0,
                None,
                0,
                false,
                None,
                Default::default(),
            )
            .pvp_team
        };
        // Byte 0 of BYTES_0 is the race; the class in byte 1 must not disturb it.
        let human_warrior = 1 | (1 << 8);
        let scourge_mage = 5 | (8 << 8);
        assert_eq!(team(&[(BYTES_0, human_warrior)]), 1, "Human → Alliance");
        assert_eq!(team(&[(BYTES_0, scourge_mage)]), 0, "Scourge → Horde");
        assert_eq!(
            team(&[(BYTES_0, human_warrior), (FACTIONTEMPLATE, GM_TEMPLATE)]),
            1,
            "a GM keeps his race's side"
        );
        assert_eq!(
            team(&[(BYTES_0, scourge_mage), (FACTIONTEMPLATE, GM_TEMPLATE)]),
            0,
            "…on both sides"
        );
        // No race byte is the engine's bounds-failure −1, and a template cannot stand in for it.
        assert_eq!(team(&[]), -1, "no race byte, no team digit");
        assert_eq!(
            team(&[(FACTIONTEMPLATE, 1)]),
            -1,
            "and a template is not one"
        );
    }

    /// A new VM is seeded with the shipped `Languages.dbc`, so each race's own tongue resolves by
    /// name to the id vmangos keys `KnowsLanguage` on (`SharedDefines.h:253-269`).
    #[test]
    fn a_new_vm_resolves_every_racial_language_by_name() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let mut world = World::new();
        world.insert_resource(LanguagesRes(
            benilla_formats::load_languages(&mut chain).expect("Languages.dbc"),
        ));
        let mut script = UiScript::new().expect("VM");
        seed_language_table(&world, &mut script);
        let want = [
            ("Orcish", 1),
            ("Darnassian", 2),
            ("Taurahe", 3),
            ("Dwarvish", 6),
            ("Common", 7),
            ("Gnomish", 13),
            ("Troll", 14),
            ("Gutterspeak", 33),
        ];
        for (name, _) in want {
            script
                .run(&format!(r#"SendChatMessage("hi", "SAY", "{name}")"#))
                .unwrap_or_else(|e| panic!("{name}: {e}"));
        }
        let got: Vec<Option<u32>> = script
            .take_chat_sends()
            .iter()
            .map(|c| c.language)
            .collect();
        let ids: Vec<Option<u32>> = want.iter().map(|&(_, id)| Some(id)).collect();
        assert_eq!(got, ids);
    }

    /// [`race_pvp_team`] against the shipped DBCs, walked as the reference walks them.
    #[test]
    fn race_pvp_team_matches_the_shipped_tables() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let want = benilla_formats::load_race_pvp_teams(&mut chain).expect("ChrRaces walk");
        // 12340 ships rows 1 to 21; a truncated map would pass by asserting nothing.
        assert_eq!(want.len(), 21, "ChrRaces.dbc row count");
        for (&race, &team) in &want {
            assert_eq!(race_pvp_team(race), team, "race {race}");
        }
        assert!(want.values().any(|&t| t == 0), "some race is Horde");
        assert!(want.values().any(|&t| t == 1), "some race is Alliance");
        for race in [0u8, 22, 255] {
            assert!(!want.contains_key(&race));
            assert_eq!(race_pvp_team(race), -1, "race {race} has no ChrRaces row");
        }
    }

    /// A creature target is measured at its real distance, and the player-only refusal holds, so a
    /// boar in interact range is not inspectable (`0x520410`).
    #[test]
    fn a_creature_target_is_measured_at_its_real_distance() {
        use benilla_protocol::messages::ObjectFields;

        /// `UNIT_FIELD_FLAGS` bit 1 (NON_ATTACKABLE), which `can_attack` refuses.
        const NON_ATTACKABLE: u32 = 1 << 1;
        const FIELD_UNIT_FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
        const ME: u64 = 0x0000_0000_0000_0001;
        const BOAR: u64 = 0xF130_0000_0000_0002;
        const FRIEND: u64 = 0x0000_0000_0000_0003;

        /// Seat one target `yards` away and answer `expr` against it.
        fn ask(guid: u64, flags: u32, yards: f32, expr: &str) -> bool {
            let mut app = App::new();
            app.init_resource::<crate::windows::party::GroupState>()
                .init_resource::<Reputations>();
            app.insert_non_send_resource(UiScript::new().unwrap());

            let me = app
                .world_mut()
                .spawn((
                    SelfPlayer,
                    Guid(ME),
                    ObjectStore(ObjectFields::default()),
                    Transform::from_xyz(0.0, 0.0, 0.0),
                ))
                .id();
            let target = app
                .world_mut()
                .spawn((
                    Guid(guid),
                    // A unit (type mask 9): the walk measures held units alone.
                    ObjectStore(ObjectFields::from_pairs(&[
                        (2, 0x9),
                        (FIELD_UNIT_FLAGS, flags),
                    ])),
                    // Along one axis, so d² is exactly yards².
                    Transform::from_xyz(yards, 0.0, 0.0),
                ))
                .id();
            app.insert_resource(benilla_session::net::GuidIndex(
                [(ME, me), (guid, target)].into_iter().collect(),
            ));
            app.insert_resource(Selection {
                target: Some(target),
                guid: Some(guid),
                ..Default::default()
            });
            // The resolver's inputs the aura feed would push: us and the target, both held.
            app.world_mut()
                .non_send_resource_mut::<UiScript>()
                .set_unit_guids(&benilla_ui::script::UnitGuids {
                    player: ME,
                    target: guid,
                    held: std::collections::HashMap::from([(ME, 0), (guid, 0)]),
                    ..Default::default()
                });

            app.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
            crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
                s.eval::<bool>(expr).unwrap()
            })
            .expect("a VM")
        }

        assert!(
            ask(
                BOAR,
                0,
                40.0,
                r#"return CheckInteractDistance("target", 4) == nil"#
            ),
            "a creature 40 yards away is out of the 30-yard row"
        );
        assert!(
            ask(
                BOAR,
                0,
                15.0,
                r#"return CheckInteractDistance("target", 4) ~= nil"#
            ),
            "a creature 15 yards away is inside the 30-yard row"
        );
        assert!(
            ask(
                BOAR,
                0,
                15.0,
                r#"return CheckInteractDistance("target", 3) == nil"#
            ),
            "…and outside the 10-yard one: the table is indexed, not a constant"
        );

        assert!(
            ask(
                BOAR,
                0,
                3.0,
                r#"return CheckInteractDistance("target", 1) ~= nil"#
            ),
            "a creature 3 yards away is in interact range"
        );
        assert!(
            ask(BOAR, 0, 3.0, r#"return CanInspect("target") == nil"#),
            "…and is still not inspectable — the players-only leg rides in the entry"
        );
        // The control: a non-attackable player there is inspectable, so the refusal is the type.
        assert!(
            ask(
                FRIEND,
                NON_ATTACKABLE,
                3.0,
                r#"return CanInspect("target") ~= nil"#
            ),
            "a non-attackable player 3 yards away is inspectable"
        );
    }

    /// `UNIT_DYNFLAG_DEAD` alone makes empty bars over real maxima, through `snapshot`'s wiring.
    #[test]
    fn a_feigning_unit_snapshots_empty_bars_over_a_real_maximum() {
        use benilla_protocol::messages::ObjectFields;

        /// `UNIT_FIELD_HEALTH` / `MAXHEALTH` / `POWER1` / `MAXPOWER1` / `DYNAMIC_FLAGS`.
        const HEALTH: u16 = benilla_protocol::field::FIELD_UNIT_HEALTH;
        const POWER1: u16 = benilla_protocol::field::FIELD_UNIT_POWER1;
        const MAXHEALTH: u16 = benilla_protocol::field::FIELD_UNIT_MAXHEALTH;
        const MAXPOWER1: u16 = benilla_protocol::field::FIELD_UNIT_MAXPOWER1;
        const DYNFLAGS: u16 = benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS;

        let vitals = [
            (HEALTH, 1200),
            (MAXHEALTH, 1500),
            (POWER1, 300),
            (MAXPOWER1, 900),
        ];
        let alive = snapshot(
            &ObjectStore(ObjectFields::from_pairs(&vitals)),
            0,
            Some("Hunter".into()),
            0,
            false,
            None,
            Default::default(),
        );
        assert_eq!((alive.health, alive.max_health), (1200, 1500));
        assert_eq!((alive.power, alive.max_power), (300, 900));
        assert!(!alive.dead);

        let feigning_fields = ObjectStore(ObjectFields::from_pairs(
            &[vitals.as_slice(), &[(DYNFLAGS, 0x20)]].concat(),
        ));
        let feigning = snapshot(
            &feigning_fields,
            0,
            Some("Hunter".into()),
            0,
            false,
            None,
            Default::default(),
        );
        assert_eq!(
            (feigning.health, feigning.max_health),
            (0, 1500),
            "stranger: UnitHealth zeroes, UnitHealthMax does not"
        );
        assert_eq!(
            (feigning.power, feigning.max_power),
            (0, 900),
            "stranger: UnitPower zeroes, UnitPowerMax does not"
        );
        assert!(feigning.dead, "UnitIsDead's dynflag leg");
        assert!(
            !feigning.ghost,
            "feign is not a ghost — PLAYER_FLAGS is clear"
        );

        let feigning_member = snapshot(
            &feigning_fields,
            0,
            Some("Hunter".into()),
            0,
            true,
            None,
            Default::default(),
        );
        assert_eq!(
            (feigning_member.health, feigning_member.max_health),
            (1200, 1500),
            "party/raid member or self keeps health under UNIT_DYNFLAG_DEAD (0x512a30)"
        );
        assert_eq!(
            (feigning_member.power, feigning_member.max_power),
            (300, 900),
            "party/raid member or self keeps power under UNIT_DYNFLAG_DEAD (0x512a30)"
        );

        // The flag moves only health and power, the pair the reference's watcher fires.
        assert_ne!(alive.health, feigning.health);
        assert_ne!(alive.power, feigning.power);
        assert_eq!(
            (alive.max_health, alive.max_power, alive.level),
            (feigning.max_health, feigning.max_power, feigning.level),
        );
    }

    /// Both CVar readers' values reach the VM: the predicted copy and the field.
    #[test]
    fn a_snapshot_carries_the_predicted_copy_and_the_field() {
        use benilla_protocol::field::{
            FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH, FIELD_UNIT_MAXPOWER1, FIELD_UNIT_POWER1,
        };
        use benilla_protocol::messages::ObjectFields;
        let mut store = ObjectStore(ObjectFields::from_pairs(&[
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_MAXHEALTH, 500),
            (FIELD_UNIT_POWER1, 40),
            (FIELD_UNIT_MAXPOWER1, 200),
        ]));
        assert!(store.0.set_predicted_health(80));
        assert!(store.0.set_predicted_power(0, 25));
        let s = snapshot(&store, 1, None, 0, true, None, Default::default());
        assert_eq!((s.health, s.field_health), (80, Some(100)));
        assert_eq!((s.power, s.shown_powers[0]), (25, 25));
        assert_eq!(s.field_powers.map(|p| p[0]), Some(40));
    }

    /// The rank getter's two gates, through `enrich_unit`'s wiring.
    #[test]
    fn the_rank_gate_zeroes_a_pet_or_charm() {
        use benilla_protocol::messages::ObjectFields;

        const ENTRY: u32 = 12397; // Ol' Sooty, a rank-1 elite
        const GUID: u64 = (0xF130u64 << 48) | ((ENTRY as u64) << 24) | 0x42;
        /// `UNIT_FIELD_PETNUMBER`, absolute descriptor index (`OBJECT_END(6) + 0x85`).
        const PETNUMBER: u16 = benilla_protocol::field::FIELD_UNIT_PETNUMBER;

        let mut names = NameCache::default();
        names.insert_creature(
            ENTRY,
            Some(crate::units::names::CreatureRecord {
                cursor_name: None,
                name: "Ol' Sooty".into(),
                subname: None,
                creature_type: 1,
                pet_family: 4, // Bear, a real tameable family
                rank: 1,
                type_flags: 0,
                civilian: false,
                racial_leader: false,
                display_id: 0,
                ..Default::default()
            }),
        );

        let rank_of = |fields: &[(u16, u32)]| {
            let store = ObjectStore(ObjectFields::from_pairs(fields));
            let mut s = UnitState::default();
            enrich_unit(&mut s, GUID, &names, &store, None, None);
            s.rank
        };

        assert_eq!(rank_of(&[]), 1, "a free elite keeps its template rank");
        assert_eq!(
            rank_of(&[(PETNUMBER, 0)]),
            1,
            "an explicit zero pet number is not a pet"
        );
        assert_eq!(
            rank_of(&[(PETNUMBER, 7)]),
            0,
            "a non-zero pet number forces rank 0 — no dragon on an enslaved elite"
        );

        // The record gate: rank 0 until the creature query answers.
        let store = ObjectStore(ObjectFields::from_pairs(&[]));
        let mut s = UnitState::default();
        enrich_unit(&mut s, GUID ^ (1 << 24), &names, &store, None, None);
        assert_eq!(s.rank, 0, "an un-queried creature has no classification");
    }

    /// The tooltip's subtitle getter (`0x719950`) answers nothing for a unit with a pet number.
    #[test]
    fn the_subtitle_is_empty_while_the_pet_number_is_set() {
        use benilla_protocol::field::{FIELD_OBJECT_ENTRY, FIELD_UNIT_PETNUMBER};
        use benilla_protocol::messages::ObjectFields;

        const ENTRY: u32 = 0x4500;
        const GUID: u64 = (0xF130u64 << 48) | ((ENTRY as u64) << 24) | 0x1;
        let mut names = NameCache::default();
        names.insert_creature(
            ENTRY,
            Some(crate::units::names::CreatureRecord {
                name: "Mob".into(),
                subname: Some("Alpha".into()),
                ..Default::default()
            }),
        );
        let subtitle_of = |pet_number: u32| {
            let store = ObjectStore(ObjectFields::from_pairs(&[
                (FIELD_OBJECT_ENTRY, ENTRY),
                (FIELD_UNIT_PETNUMBER, pet_number),
            ]));
            let mut s = UnitState::default();
            enrich_unit(&mut s, GUID, &names, &store, None, None);
            s.subtitle
        };
        assert_eq!(subtitle_of(0).as_deref(), Some("Alpha"));
        assert_eq!(subtitle_of(7), None);
    }

    /// The record is fetched by `OBJECT_FIELD_ENTRY`, not the guid's entry slot (`0x72ceb0`):
    /// Svala Sorrowgrave (29281, normal) becomes the elite Val'kyr (26668) through a script's entry
    /// swap, and her guid keeps 29281.
    #[test]
    fn an_entry_swap_reads_the_new_records_rank() {
        use benilla_protocol::messages::ObjectFields;

        const SPAWN: u32 = 29_281;
        const VALKYR: u32 = 26_668;
        const GUID: u64 = (0xF130u64 << 48) | ((SPAWN as u64) << 24) | 0x42;
        let record = |name: &str, rank| crate::units::names::CreatureRecord {
            name: name.into(),
            rank,
            ..Default::default()
        };
        let mut names = NameCache::default();
        names.insert_creature(SPAWN, Some(record("Svala", 0)));
        names.insert_creature(VALKYR, Some(record("Svala Sorrowgrave", 1)));

        let rank_of = |entry: u32| {
            let store = ObjectStore(ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_OBJECT_ENTRY,
                entry,
            )]));
            let mut s = UnitState::default();
            enrich_unit(&mut s, GUID, &names, &store, None, None);
            s.rank
        };
        assert_eq!(rank_of(SPAWN), 0, "the human Svala is a normal unit");
        assert_eq!(rank_of(VALKYR), 1, "the swapped entry's record: elite");
    }

    /// `UnitFactionGroup("player")` takes the side from the race (`0x60d0f4`), so GM mode's
    /// template 35, which names none, keeps it; any other token reads the live template.
    #[test]
    fn the_player_faction_group_follows_the_race_under_a_gm_template() {
        use benilla_protocol::messages::ObjectFields;

        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let catalog = benilla_formats::load_faction_catalog(&mut chain).expect("Faction.dbc");
        let factions = crate::target::Factions::from_catalog(catalog);
        let side = |race: u32| {
            let gm = ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_BYTES_0, race),
                (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 35),
            ]));
            assert_eq!(
                faction_group(&gm, Some(&factions)),
                None,
                "template 35 has no side"
            );
            race_group_mask(&gm, Some(&factions))
                .and_then(|(c, m)| c.faction_group_internal_name(m).map(str::to_string))
        };
        assert_eq!(side(3).as_deref(), Some("Alliance"), "a dwarf");
        assert_eq!(side(2).as_deref(), Some("Horde"), "an orc");
    }

    /// The entry gate passes with no record; the record's `HIDE_FACTION_TOOLTIP` (`0x10`) can then
    /// take the line away, as in the reference.
    #[test]
    fn the_faction_line_does_not_wait_for_the_creature_query() {
        use benilla_protocol::messages::ObjectFields;

        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let catalog = benilla_formats::load_faction_catalog(&mut chain).expect("Faction.dbc");
        let factions = crate::target::Factions::from_catalog(catalog);

        /// `UNIT_FIELD_FACTIONTEMPLATE` and `UNIT_FIELD_BYTES_0`, absolute descriptor indices.
        const FACTIONTEMPLATE: u16 = benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE;
        const BYTES_0: u16 = benilla_protocol::field::FIELD_UNIT_BYTES_0;
        /// Race 1 and class 1 in `UNIT_FIELD_BYTES_0` bytes 0 and 1, for the slot walk.
        const HUMAN_WARRIOR: u32 = 1 | (1 << 8);
        /// A creature entry the cache is never told about.
        const ENTRY: u32 = 299;
        const GUID: u64 = (0xF130u64 << 48) | ((ENTRY as u64) << 24) | 0x7;

        let me = ObjectStore(ObjectFields::from_pairs(&[(BYTES_0, HUMAN_WARRIOR)]));
        // The first template whose faction shows this character a line, from the real DBC.
        let (template_id, expected) = (1u32..3000)
            .find_map(|id| {
                let f = factions.catalog().template(id)?.faction;
                let info = factions.catalog().reputation_faction(f)?;
                info.tooltip_shows_for(1, 1)
                    .then(|| factions.catalog().faction_name(f))
                    .flatten()
                    .map(|n| (id, n.to_string()))
            })
            .expect("some faction template shows a tooltip line to a human warrior");
        let store = ObjectStore(ObjectFields::from_pairs(&[(FACTIONTEMPLATE, template_id)]));

        let line_for = |names: &NameCache| {
            let mut state = UnitState::default();
            enrich_unit(&mut state, GUID, names, &store, Some(&factions), Some(&me));
            state
        };

        // The query in flight: no record, and the faction line all the same.
        let pending = line_for(&NameCache::default());
        assert_eq!(pending.name, None, "the name is the thing still in flight");
        assert_eq!(pending.subtitle, None);
        assert_eq!(
            pending.faction_name.as_deref(),
            Some(expected.as_str()),
            "the faction line resolves off the descriptor alone"
        );

        let record = |type_flags: u32| crate::units::names::CreatureRecord {
            cursor_name: None,
            name: "Stormwind Guard".into(),
            subname: None,
            creature_type: 7,
            pet_family: 0,
            rank: 0,
            type_flags,
            civilian: false,
            racial_leader: false,
            display_id: 0,
            ..Default::default()
        };
        let mut answered = NameCache::default();
        answered.insert_creature(ENTRY, Some(record(0)));
        assert_eq!(
            line_for(&answered).faction_name.as_deref(),
            Some(expected.as_str()),
            "the answer landing keeps the line it was already showing"
        );

        // The one creature-side gate the record does own.
        let mut hidden = NameCache::default();
        hidden.insert_creature(ENTRY, Some(record(0x10)));
        assert_eq!(
            line_for(&hidden).faction_name,
            None,
            "HIDE_FACTION_TOOLTIP takes the line away once the record says so"
        );
    }

    /// A mistyped key silences a line; the OFF verbose sentence explains the five-minute wait.
    #[test]
    fn the_pvp_and_rest_keys_resolve_in_the_real_global_strings() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let src = chain
            .read_file("Interface\\FrameXML\\GlobalStrings.lua")
            .expect("GlobalStrings.lua in the chain");
        let s = UiScript::new().expect("VM");
        s.run(&String::from_utf8_lossy(&src)).expect("runs clean");
        let g = |key: &str| s.lua().globals().get::<String>(key).unwrap_or_default();

        for key in [
            "ERR_PVP_TOGGLE_ON",
            "PVP_TOGGLE_ON_VERBOSE",
            "ERR_PVP_TOGGLE_OFF",
            "PVP_TOGGLE_OFF_VERBOSE",
            "ERR_EXHAUSTION_RESTED",
            "ERR_EXHAUSTION_NORMAL",
        ] {
            assert!(!g(key).is_empty(), "{key} missing");
        }
        assert!(
            g("PVP_TOGGLE_OFF_VERBOSE").contains("five minutes"),
            "the OFF sentence is what tells the player the flag lingers"
        );
    }

    /// A real `Update` schedule: a fresh `run_system_once` sees every resource as changed and
    /// would hold the gate open.
    #[test]
    fn the_npc_token_follows_the_interaction_npc_and_clears_with_it() {
        use crate::windows::session::InteractTarget;
        use benilla_protocol::messages::ObjectFields;

        const FIELD_UNIT_LEVEL: u16 = benilla_protocol::field::FIELD_UNIT_LEVEL;
        // Two `HIGHGUID_UNIT` guids: the high word decides the family.
        const BROG: u64 = 0xF130_0000_9700_0001;
        const DOBBINS: u64 = 0xF130_0001_D100_0002;

        let mut app = App::new();
        app.init_resource::<Selection>()
            .init_resource::<NameCache>()
            .init_resource::<Reputations>()
            .init_resource::<crate::windows::party::GroupState>()
            .init_resource::<crate::windows::chat::ChatLog>()
            // The error line's sink is the chat log and the message-sound queue.
            .init_resource::<crate::windows::guild::GuildCache>()
            .init_resource::<InteractTarget>()
            .init_resource::<benilla_session::net::GuidIndex>();
        app.add_message::<benilla_session::net::FieldChanged>();
        let (tx, _rx) = crossbeam_channel::unbounded();
        app.insert_resource(NetCommands(tx));
        app.insert_non_send_resource(UiScript::new().unwrap());
        // Two vendors, told apart by level alone.
        let mut vendor = |level: u32| {
            app.world_mut()
                .spawn(ObjectStore(ObjectFields::from_pairs(&[
                    (2, 0x9),
                    (FIELD_UNIT_LEVEL, level),
                ])))
                .id()
        };
        let brog = vendor(7);
        let dobbins = vendor(9);
        let mut index = app
            .world_mut()
            .resource_mut::<benilla_session::net::GuidIndex>();
        index.0.insert(BROG, brog);
        index.0.insert(DOBBINS, dobbins);
        // Read at the call, through the lent view (`0x60c1c0`).
        let eval = |app: &mut App, expr: &str| -> i64 {
            crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
                s.eval::<i64>(expr).unwrap()
            })
            .expect("a VM")
        };
        let exists = |app: &mut App| eval(app, r#"return UnitExists("npc") and 1 or 0"#) == 1;
        let level = |app: &mut App| eval(app, r#"return UnitLevel("npc")"#);

        app.update();
        assert!(!exists(&mut app), "no window open, yet UnitExists(\"npc\")");

        app.world_mut().resource_mut::<InteractTarget>().0 = Some(BROG);
        app.update();
        assert_eq!(
            level(&mut app),
            7,
            "the token names the vendor whose window opened"
        );

        // Dobbins' window opens over it: the interaction NPC is the only thing that moved.
        app.world_mut().resource_mut::<InteractTarget>().0 = Some(DOBBINS);
        app.update();
        assert_eq!(
            level(&mut app),
            9,
            "a second vendor over an open window swaps the token"
        );

        app.world_mut().resource_mut::<InteractTarget>().0 = None;
        app.update();
        assert!(
            !exists(&mut app),
            "the window closed, yet UnitExists(\"npc\")"
        );
    }

    /// `UnitCreatureType` read at the call: a shapeshifted player answers the form's type
    /// before the race's, an unshifted one the race's, a form of type -1 falls through to the race,
    /// and a creature keeps its template's unless a form outranks it.
    #[test]
    fn unit_creature_type_names_the_form_before_the_race_and_a_creature_its_template() {
        use crate::units::names::CreatureRecord;
        use benilla_formats::ShapeshiftForm;
        use benilla_protocol::messages::ObjectType;
        use benilla_protocol::ObjectFields;

        /// `UNIT_FIELD_BYTES_0` and `UNIT_FIELD_BYTES_1`, absolute descriptor indices, and
        /// `OBJECT_FIELD_ENTRY`.
        const BYTES_0: u16 = benilla_protocol::field::FIELD_UNIT_BYTES_0;
        const BYTES_2: u16 = benilla_protocol::field::FIELD_UNIT_BYTES_2;
        const OBJECT_FIELD_ENTRY: u16 = benilla_protocol::field::FIELD_OBJECT_ENTRY;
        const NIGHT_ELF: u32 = 4;
        const CAT_FORM: u32 = 1;
        /// A row whose type is -1 in the shipped table.
        const NO_TYPE_FORM: u32 = 2;
        /// `HIGHGUID_UNIT` guids of entries 69 (a wolf, a Beast) and 70 (a druid, a Humanoid).
        const WOLF: u64 = 0xF130_0000_4500_0001;
        const DRUID: u64 = 0xF130_0000_4600_0001;

        let record = |name: &str, creature_type| CreatureRecord {
            cursor_name: None,
            name: name.into(),
            subname: None,
            creature_type,
            pet_family: 0,
            rank: 0,
            type_flags: 0,
            civilian: false,
            racial_leader: false,
            display_id: 0,
            ..Default::default()
        };
        let mut app = App::new();
        app.init_resource::<Selection>()
            .init_resource::<Reputations>()
            .init_resource::<crate::windows::party::GroupState>()
            .init_resource::<crate::windows::chat::ChatLog>()
            .init_resource::<crate::windows::guild::GuildCache>();
        app.add_message::<benilla_session::net::FieldChanged>();
        let (tx, _rx) = crossbeam_channel::unbounded();
        app.insert_resource(NetCommands(tx));
        app.insert_non_send_resource(UiScript::new().unwrap());
        let mut names = NameCache::default();
        names.insert_creature(69, Some(record("Wolf", 1)));
        names.insert_creature(70, Some(record("Druid", 7)));
        app.insert_resource(names);
        let mut spells = crate::windows::action::Spells::empty_for_tests();
        let form = |creature_type| ShapeshiftForm {
            creature_type,
            ..Default::default()
        };
        spells.forms.insert(CAT_FORM, form(1));
        spells.forms.insert(NO_TYPE_FORM, form(-1));
        app.insert_resource(spells);
        app.init_resource::<benilla_session::net::GuidIndex>()
            .insert_resource(benilla_session::net::SelfGuid(Some(0x77)));

        let me = app
            .world_mut()
            .spawn((
                SelfPlayer,
                Guid(0x77),
                ObjectStore(
                    ObjectFields::from_pairs(&[(BYTES_0, NIGHT_ELF)])
                        .into_created(ObjectType::Player),
                ),
            ))
            .id();
        let mut creature = |entry: u32| {
            app.world_mut()
                .spawn(ObjectStore(ObjectFields::from_pairs(&[
                    (2, 0x9),
                    (OBJECT_FIELD_ENTRY, entry),
                ])))
                .id()
        };
        let wolf = creature(69);
        let druid = creature(70);
        let mut index = app
            .world_mut()
            .resource_mut::<benilla_session::net::GuidIndex>();
        index.0.insert(0x77, me);
        index.0.insert(WOLF, wolf);
        index.0.insert(DRUID, druid);
        // Read at the call, through the lent view (`0x60c1c0`).
        let creature_type = |app: &mut App, token: &str| -> Option<String> {
            crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
                s.eval::<Option<String>>(&format!(r#"return UnitCreatureType("{token}")"#))
                    .unwrap()
            })
            .expect("a VM")
        };
        let shift = |app: &mut App, unit: Entity, form: u32| {
            app.world_mut()
                .entity_mut(unit)
                .get_mut::<ObjectStore>()
                .unwrap()
                .0
                .merge(ObjectFields::from_pairs(&[(BYTES_2, form << 24)]));
            app.update();
        };
        let select = |app: &mut App, unit: Entity, guid: u64| {
            let mut selection = app.world_mut().resource_mut::<Selection>();
            selection.target = Some(unit);
            selection.guid = Some(guid);
            app.update();
        };

        app.update();
        assert_eq!(
            creature_type(&mut app, "player").as_deref(),
            Some("Humanoid"),
            "no form: the race's type"
        );
        shift(&mut app, me, CAT_FORM);
        assert_eq!(
            creature_type(&mut app, "player").as_deref(),
            Some("Beast"),
            "Cat Form: the form's type, before the race's"
        );
        shift(&mut app, me, NO_TYPE_FORM);
        assert_eq!(
            creature_type(&mut app, "player").as_deref(),
            Some("Humanoid"),
            "a form of type -1 falls through to the race"
        );
        shift(&mut app, me, 0);
        assert_eq!(
            creature_type(&mut app, "player").as_deref(),
            Some("Humanoid"),
            "out of form again"
        );

        select(&mut app, wolf, WOLF);
        assert_eq!(
            creature_type(&mut app, "target").as_deref(),
            Some("Beast"),
            "a creature's template type"
        );
        select(&mut app, druid, DRUID);
        assert_eq!(
            creature_type(&mut app, "target").as_deref(),
            Some("Humanoid"),
            "a Humanoid template"
        );
        shift(&mut app, druid, CAT_FORM);
        assert_eq!(
            creature_type(&mut app, "target").as_deref(),
            Some("Beast"),
            "a form outranks the template, on a creature as on a player"
        );
    }

    /// A world with the latch armed, our player's store carrying `flags`, a follow state and a spy on the destructor's events; what [`destroy_active_player`] fired, each call.
    fn destroyer(flags: u32) -> (World, impl Fn(&mut World) -> String) {
        let mut world = World::new();
        world.init_resource::<crate::ui_host::script::LeavingWorldArmed>();
        world.init_resource::<crate::player::FollowState>();
        world
            .resource_mut::<crate::ui_host::script::LeavingWorldArmed>()
            .arm();
        world.spawn((
            SelfPlayer,
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                flags,
            )])),
        ));
        let script = UiScript::new().expect("VM");
        script
            .run(concat!(
                "SEEN = {} local f = CreateFrame('Frame') for _, e in ipairs({ ",
                "'PLAYER_REGEN_ENABLED', 'MIRROR_TIMER_STOP', 'PLAYER_LEAVING_WORLD', ",
                "'AUTOFOLLOW_END' }) do f:RegisterEvent(e) end ",
                "f:SetScript('OnEvent', function(_, e) SEEN[#SEEN + 1] = e end)",
            ))
            .expect("probe frame");
        world.insert_non_send_resource(script);
        let destroy = |world: &mut World| {
            destroy_active_player(world);
            world
                .non_send_resource::<UiScript>()
                .eval::<String>("local s = table.concat(SEEN, ','); SEEN = {}; return s")
                .unwrap()
        };
        (world, destroy)
    }

    /// The destructor leaves the world past the latch, `PLAYER_LEAVING_WORLD` the leave's own last step (`0x6e50da` -> `0x528c30`, `0x528edc`), once per world; the unit's destructor after it idles an armed follow with no `AUTOFOLLOW_END` (`0x6e71bf` -> `0x734b50`, `0x734c06`).
    #[test]
    fn the_active_players_destroy_leaves_once_per_world_and_ends_the_follow_silently() {
        let stops = "MIRROR_TIMER_STOP,MIRROR_TIMER_STOP,MIRROR_TIMER_STOP";
        let (mut world, destroy) = destroyer(0);
        let follow = |world: &mut World| {
            world
                .resource_mut::<crate::player::FollowState>()
                .start(42, 0);
        };
        let following = |world: &World| {
            world
                .resource::<crate::player::FollowState>()
                .guid
                .is_some()
        };
        // Our next object, as a create makes it.
        let reborn = |world: &mut World| {
            world.spawn((SelfPlayer, ObjectStore(Default::default())));
        };
        follow(&mut world);
        assert_eq!(destroy(&mut world), format!("{stops},PLAYER_LEAVING_WORLD"));
        assert!(!following(&world), "the follow is idle after the destroy");
        // The latch is spent: a second departure leaves nothing, and the follow still idles.
        reborn(&mut world);
        follow(&mut world);
        assert_eq!(destroy(&mut world), "");
        assert!(!following(&world));
        // Re-armed, as the next world's create does: its departure is its own.
        reborn(&mut world);
        world
            .resource_mut::<crate::ui_host::script::LeavingWorldArmed>()
            .arm();
        assert_eq!(destroy(&mut world), format!("{stops},PLAYER_LEAVING_WORLD"));
    }

    /// A logout in the auto-ranged mode clears it after the world leave (`0x6e5133`-`0x6e5147`): the
    /// auto-ranged spell's clear signals `STOP_AUTOREPEAT_SPELL` (`0x6e5136` -> `0x7fe140`), the
    /// handler leaves the idle list (`0x6e5142`) and the mode's bits go (`0x6e5147`), so the next
    /// character starts outside the mode.
    #[test]
    fn a_destroy_in_the_auto_ranged_mode_clears_it_after_the_leave() {
        use crate::game_loop::{IdleHandler, IdleList};
        use crate::spell::auto_combat::{CombatModeFlags, MODE_AUTO, MODE_RANGED};
        let stops = "MIRROR_TIMER_STOP,MIRROR_TIMER_STOP,MIRROR_TIMER_STOP";
        let (mut world, destroy) = destroyer(0);
        world
            .non_send_resource::<UiScript>()
            .run("local g = CreateFrame('Frame') g:RegisterEvent('STOP_AUTOREPEAT_SPELL') g:SetScript('OnEvent', function(_, e) SEEN[#SEEN + 1] = e end)")
            .unwrap();
        world.insert_resource(crate::spell::AutoRepeatActive(None, Some(75), None));
        world.insert_resource(CombatModeFlags(MODE_AUTO | MODE_RANGED | 0x1));
        let mut list = IdleList::default();
        list.register(IdleHandler::Client);
        list.register(IdleHandler::AutoCombat);
        world.insert_resource(list);
        assert_eq!(
            destroy(&mut world),
            format!("{stops},PLAYER_LEAVING_WORLD,STOP_AUTOREPEAT_SPELL")
        );
        assert_eq!(
            world.resource::<crate::spell::AutoRepeatActive>().ranged(),
            None
        );
        assert_eq!(
            world.resource::<CombatModeFlags>().0,
            0x1,
            "only the mode's bits go (`0x6e5147`, `& 0xfffffff1`)"
        );
        assert_eq!(
            world.resource::<IdleList>().order(),
            vec![IdleHandler::Client]
        );
    }

    /// The destroy runs only on our player's object (`0x6e709e`): with none, as at a login verify ahead of our create, it leaves nothing and keeps the latch for the object's own departure.
    #[test]
    fn a_destroy_with_no_player_object_leaves_nothing() {
        let (mut world, destroy) = destroyer(0);
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world.despawn(me);
        assert_eq!(destroy(&mut world), "");
        world.spawn((SelfPlayer, ObjectStore(Default::default())));
        assert_eq!(
            destroy(&mut world),
            "MIRROR_TIMER_STOP,MIRROR_TIMER_STOP,MIRROR_TIMER_STOP,PLAYER_LEAVING_WORLD"
        );
    }

    /// An active player in combat regains regen ahead of the leave (`0x6e50c8` -> `0x6e50d2`, `0x52461f`): `PLAYER_REGEN_ENABLED` first, protected actions allowed, and the feed's edge spent so the next body fires no second one; out of combat, none.
    #[test]
    fn a_destroy_in_combat_enables_regen_ahead_of_the_leave() {
        let stops = "MIRROR_TIMER_STOP,MIRROR_TIMER_STOP,MIRROR_TIMER_STOP";
        let (mut world, destroy) = destroyer(UNIT_FLAG_IN_COMBAT);
        world
            .non_send_resource_mut::<UiScript>()
            .set_regen_enabled(false);
        world
            .non_send_resource::<UiScript>()
            .run("SEEN = {}")
            .unwrap();
        assert_eq!(
            destroy(&mut world),
            format!("PLAYER_REGEN_ENABLED,{stops},PLAYER_LEAVING_WORLD")
        );
        assert!(
            world
                .non_send_resource::<UiScript>()
                .eval::<bool>("return InCombatLockdown() == nil")
                .unwrap(),
            "protected actions allowed again"
        );
        let (mut world, destroy) = destroyer(0);
        assert_eq!(destroy(&mut world), format!("{stops},PLAYER_LEAVING_WORLD"));
    }

    /// `SMSG_SPELL_START` (`0x806897`) and `SMSG_SPELL_GO` (`0x80e690`) power word (`castFlags & 0x800`):
    /// mana go sets predicted power and arms the five-second cell (`0x71c390`), start never arms
    /// the cell, `UNIT_FIELD_FLAGS_2 & 0x100` skips the predicted copy but not the go's cell,
    /// health-cost (`-2`) sets predicted health, a rune (`5`) go touches neither while a rune start
    /// sets predicted power 5 (`0x80690b`), and a caster that is not a unit is left alone.
    #[test]
    fn cast_power_word_updates_predicted_power_health_and_five_second_rule() {
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_UNIT_FLAGS_2, FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH,
            FIELD_UNIT_MAXPOWER1, FIELD_UNIT_POWER1,
        };
        let power6 = FIELD_UNIT_POWER1 + 5;
        let maxpower6 = FIELD_UNIT_MAXPOWER1 + 5;
        use bevy::ecs::system::RunSystemOnce;
        const ME: u64 = 1;
        let mk_typed = |object_type: u32, flags2: u32| {
            let mut world = World::new();
            let e = world
                .spawn(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (FIELD_OBJECT_TYPE, object_type),
                    (power6, 8),
                    (maxpower6, 8),
                    (FIELD_UNIT_HEALTH, 500),
                    (FIELD_UNIT_MAXHEALTH, 500),
                    (FIELD_UNIT_POWER1, 200),
                    (FIELD_UNIT_MAXPOWER1, 200),
                    (FIELD_UNIT_FLAGS_2, flags2),
                ])))
                .id();
            let mut idx = benilla_session::net::GuidIndex::default();
            idx.0.insert(ME, e);
            world.insert_resource(idx);
            world.insert_resource(crate::ui_host::script::live::UiEvents::default());
            (world, e)
        };
        let mk_world = |flags2: u32| mk_typed(0x19, flags2);
        let run = |world: &mut World, power_type: u32, word: u32, is_go: bool, frame_ms: u32| {
            let spell = benilla_formats::SpellDisplay {
                power_type,
                ..Default::default()
            };
            world
                .run_system_once(
                    move |index: Res<benilla_session::net::GuidIndex>,
                          mut stores: Query<&mut ObjectStore>,
                          mut ui: ResMut<crate::ui_host::script::live::UiEvents>| {
                        apply_cast_power(
                            ME,
                            &spell,
                            word,
                            is_go,
                            frame_ms,
                            &index,
                            &mut stores,
                            Some(ME),
                            &mut ui,
                        );
                    },
                )
                .unwrap();
        };

        // Mana GO sets predicted mana and arms the five-second rule to frame_ms + 5000.
        let (mut w, e) = mk_world(0);
        run(&mut w, 0, 120, true, 10_000);
        let f = &w.get::<ObjectStore>(e).unwrap().0;
        assert_eq!(f.unit_power(0), Some(120));
        assert_eq!(f.mana_regen_interrupt(), 15_000);

        // Mana START sets predicted mana but does NOT arm the five-second cell.
        let (mut w, e) = mk_world(0);
        run(&mut w, 0, 140, false, 10_000);
        let f = &w.get::<ObjectStore>(e).unwrap().0;
        assert_eq!(f.unit_power(0), Some(140));
        assert_eq!(f.mana_regen_interrupt(), 0);

        // UNIT_FIELD_FLAGS_2 & 0x100 skips predicted power, but a mana GO still arms the cell.
        let (mut w, e) = mk_world(0x100);
        run(&mut w, 0, 110, true, 20_000);
        let f = &w.get::<ObjectStore>(e).unwrap().0;
        assert_eq!(f.unit_power(0), Some(200), "predicted power skipped");
        assert_eq!(
            f.mana_regen_interrupt(),
            25_000,
            "five-second cell still armed"
        );

        // Health-cost spell (-2) sets predicted health and does not arm the five-second cell.
        let (mut w, e) = mk_world(0);
        run(&mut w, 0xFFFF_FFFE, 420, true, 10_000);
        let f = &w.get::<ObjectStore>(e).unwrap().0;
        assert_eq!(f.unit_predicted_health(), Some(420));
        assert_eq!(f.mana_regen_interrupt(), 0);

        // Rune spell (5) go leaves predicted power/health untouched and does not arm the cell.
        let (mut w, e) = mk_world(0);
        run(&mut w, 5, 6, true, 10_000);
        let f = &w.get::<ObjectStore>(e).unwrap().0;
        assert_eq!(f.unit_power(0), Some(200));
        assert_eq!(f.unit_power(5), Some(8));
        assert_eq!(f.unit_predicted_health(), Some(500));
        assert_eq!(f.mana_regen_interrupt(), 0);

        // Rune spell start: the second set after the switch writes predicted power 5.
        let (mut w, e) = mk_world(0);
        run(&mut w, 5, 6, false, 10_000);
        let f = &w.get::<ObjectStore>(e).unwrap().0;
        assert_eq!(f.unit_power(5), Some(6));
        assert_eq!(f.unit_power(0), Some(200));
        // ... unless `UNIT_FIELD_FLAGS_2 & 0x100`, which gates both sets.
        let (mut w, e) = mk_world(0x100);
        run(&mut w, 5, 6, false, 10_000);
        assert_eq!(w.get::<ObjectStore>(e).unwrap().0.unit_power(5), Some(8));

        // A caster that is not a unit (a GameObject's type mask) is not looked up.
        let (mut w, e) = mk_typed(0x21, 0);
        run(&mut w, 0, 120, true, 10_000);
        let f = &w.get::<ObjectStore>(e).unwrap().0;
        assert_eq!(f.mana_regen_interrupt(), 0);
    }
}
