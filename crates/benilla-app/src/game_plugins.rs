//! [`GamePlugins`]: the game as one plugin group, on top of the engine's
//! `benilla_world::world_plugins::WorldPlugins`. `schedule_tests` builds it headless and checks
//! the schedule for undeclared orders.
//!
//! The order is load-bearing. Some plugins read a resource an earlier one inserts at build time
//! (`VideoPlugin` and `RealmlistPlugin` before `CvarPlugin`, `WorldBackdropPlugin` after
//! `PlayerUiPlugin`, the `UiActionPlugin` family), and registration order is the executor's
//! tie-break between systems with no declared order, so reordering members changes behaviour.
//!
//! Not here, and added by `run()` around this group: the engine, the three process plugins
//! (`ThreadQos`, `BgWin`, `MacQuit`) and the dev instruments above the stack.

use bevy::app::PluginGroupBuilder;
use bevy::prelude::*;

use crate::blob_shadow::BlobShadowPlugin;
use crate::bowstring::BowstringPlugin;
use crate::camera_shake::CameraShakePlugin;
use crate::chr_classes::ChrClassesPlugin;
use crate::cinematic::CinematicPlugin;
use crate::creature_anim::CreatureAnimPlugin;
use crate::cursor::CursorPlugin;
use crate::entities::EntitiesPlugin;
use crate::fishing_line::FishingLinePlugin;
use crate::footprints::FootprintsPlugin;
use crate::loading_screen::LoadingScreenPlugin;
use crate::net::NetPlugin;
use crate::player::PlayerPlugin;
use crate::portrait::PortraitPlugin;
use crate::quest_markers::QuestMarkersPlugin;
use crate::sound::SoundPlugin;
use crate::target::TargetPlugin;
use crate::textinput::TextInputPlugin;
use crate::transport::TransportPlugin;
use crate::tutorial::TutorialPlugin;
use crate::ui_achievement::UiAchievementPlugin;
use crate::ui_action::UiActionPlugin;
use crate::ui_auction::UiAuctionPlugin;
use crate::ui_aura::UiAuraPlugin;
use crate::ui_bank::UiBankPlugin;
use crate::ui_battlefield::BattlefieldPlugin;
use crate::ui_battlefield_positions::BattlefieldPositionsPlugin;
use crate::ui_battlefield_score::BattlefieldScorePlugin;
use crate::ui_binder::UiBinderPlugin;
use crate::ui_calendar::UiCalendarPlugin;
use crate::ui_cast::UiCastPlugin;
use crate::ui_char::UiCharPlugin;
use crate::ui_chat::UiChatPlugin;
use crate::ui_currency::UiCurrencyPlugin;
use crate::ui_dialog_verbs::UiDialogVerbsPlugin;
use crate::ui_duel::UiDuelPlugin;
use crate::ui_focus::UiFocusPlugin;
use crate::ui_follow::UiFollowPlugin;
use crate::ui_glyph::UiGlyphPlugin;
use crate::ui_gm_ticket::UiGmTicketPlugin;
use crate::ui_gossip::UiGossipPlugin;
use crate::ui_guild::UiGuildPlugin;
use crate::ui_guild_bank::UiGuildBankPlugin;
use crate::ui_instance::UiInstancePlugin;
use crate::ui_item_text::UiItemTextPlugin;
use crate::ui_items::UiItemsPlugin;
use crate::ui_layout::UiLayoutPlugin;
use crate::ui_logout::UiLogoutPlugin;
use crate::ui_loot::UiLootPlugin;
use crate::ui_loot_roll::UiLootRollPlugin;
use crate::ui_mail::UiMailPlugin;
use crate::ui_merchant::UiMerchantPlugin;
use crate::ui_mirror::UiMirrorPlugin;
use crate::ui_net::UiNetPlugin;
use crate::ui_party::UiPartyPlugin;
use crate::ui_pass::PlayerUiPlugin;
use crate::ui_pet::UiPetPlugin;
use crate::ui_pet_doll::UiPetDollPlugin;
use crate::ui_petition::UiPetitionPlugin;
use crate::ui_quest::UiQuestPlugin;
use crate::ui_quest_log::UiQuestLogPlugin;
use crate::ui_quest_share::QuestSharePlugin;
use crate::ui_quest_watch::UiQuestWatchPlugin;
use crate::ui_saved::UiSavedPlugin;
use crate::ui_script::UiScriptPlugin;
use crate::ui_social::UiSocialPlugin;
use crate::ui_socket::UiSocketPlugin;
use crate::ui_spellbook::UiSpellbookPlugin;
use crate::ui_stable::UiStablePlugin;
use crate::ui_summon::UiSummonPlugin;
use crate::ui_tabard::TabardUiPlugin;
use crate::ui_talent::UiTalentPlugin;
use crate::ui_talent_wipe::UiTalentWipePlugin;
use crate::ui_taxi::UiTaxiPlugin;
use crate::ui_text::UiTextPlugin;
use crate::ui_title::UiTitlePlugin;
use crate::ui_tooltip::UiTooltipPlugin;
use crate::ui_totem::UiTotemPlugin;
use crate::ui_trade::UiTradePlugin;
use crate::ui_tradeskill::UiTradeSkillPlugin;
use crate::ui_trainer::UiTrainerPlugin;
use crate::ui_unit::UiUnitPlugin;
use crate::world_backdrop::WorldBackdropPlugin;

/// The game, as one plugin group. The two fields are the two plugins `run()` parameterises.
pub(crate) struct GamePlugins {
    /// [`NetPlugin::connect`]: `false` in capture mode, where no IO thread runs, so captures are
    /// deterministic whether or not a server is up.
    pub(crate) connect: bool,
    /// [`crate::char_select::CharSelectPlugin::start`]: the screen this session opens on.
    pub(crate) start: crate::char_select::ClientState,
}

impl PluginGroup for GamePlugins {
    fn build(self) -> PluginGroupBuilder {
        PluginGroupBuilder::start::<Self>()
            // The game's own WGSL, compiled in, before anything that could ask for one.
            .add(crate::shaders::plugin)
            .add(BowstringPlugin)
            .add(crate::weapon_trail::WeaponTrailPlugin)
            .add(FishingLinePlugin)
            .add(QuestMarkersPlugin)
            .add(crate::pipe_warm::plugin)
            .add(EntitiesPlugin)
            // The combat log, ahead of the animation layer, whose two shared kinds run second.
            .add(crate::combat_log::CombatLogPlugin)
            .add(CreatureAnimPlugin)
            // The blob shadow, sized from the Stand box (`playableAnimationLookup[0]`, fixed per
            // model), never the playing sequence.
            .add(BlobShadowPlugin)
            .add(CameraShakePlugin)
            .add(FootprintsPlugin)
            .add(crate::go_anim::plugin)
            .add(crate::go_difficulty::plugin)
            .add(crate::doodad_events::plugin)
            .add(PlayerPlugin)
            .add(crate::screen_fade::ScreenFadePlugin)
            // After PlayerPlugin, whose `control` it overrides in the same stage.
            .add(CinematicPlugin)
            .add(CursorPlugin)
            .add(NetPlugin {
                connect: self.connect,
            })
            .add(crate::death::DeathPlugin)
            .add(crate::ui_notices::NoticesPlugin)
            .add(crate::ui_movie::MoviePlugin)
            .add(crate::ui_movie::player::MoviePlayerPlugin)
            .add(crate::char_select::CharSelectPlugin { start: self.start })
            .add(crate::login::LoginPlugin)
            .add(crate::realm_select::RealmSelectPlugin)
            .add(SoundPlugin)
            .add(TargetPlugin)
            .add(TransportPlugin)
            .add(LoadingScreenPlugin)
            // The player-UI quad pass; `$WOW_UI_DEMO=1` seeds a proof scene.
            .add(PlayerUiPlugin)
            // After the UI pass: it points that plugin's camera at the world camera.
            .add(WorldBackdropPlugin)
            .add(crate::minimap::MinimapPlugin)
            .add(crate::ui_models::UiModelsPlugin)
            .add(crate::area::AreaPlugin)
            .add(crate::area_poi::AreaPoiPlugin)
            .add(crate::world_state_ui::WorldStateUiPlugin)
            .add(crate::area_trigger::AreaTriggerPlugin)
            .add(crate::ui_world_map::WorldMapUiPlugin)
            .add(crate::poi_marker::PoiMarkerPlugin)
            .add(UiTextPlugin)
            // Ahead of the portrait booth and the interaction face-me, which both read it.
            .add(crate::ui_session::UiSessionPlugin)
            .add(PortraitPlugin)
            .add(TextInputPlugin)
            .add(UiScriptPlugin)
            // Before CvarPlugin, so the resource exists when `load_config` applies the saved value.
            .add(crate::video::VideoPlugin)
            // A CVar knob too, so before CvarPlugin for the same reason.
            .add(crate::realmlist::RealmlistPlugin)
            .add(crate::client_logs::ClientLogsPlugin)
            .add(crate::fps_limit::FpsLimitPlugin)
            .add(crate::cvars::CvarPlugin)
            .add(crate::console::ConsolePlugin)
            .add(crate::bindings::BindingsPlugin)
            .add(UiUnitPlugin)
            .add(UiPartyPlugin)
            // After the party plugin, so its group-list handler reads the list the party applied.
            .add(crate::ui_lfg::UiLfgPlugin)
            .add(UiDuelPlugin)
            .add(UiFocusPlugin)
            .add(UiBinderPlugin)
            .add(UiDialogVerbsPlugin)
            .add(BattlefieldScorePlugin)
            .add(BattlefieldPlugin)
            .add(crate::ui_arena::UiArenaPlugin)
            .add(BattlefieldPositionsPlugin)
            .add(crate::game_tip::GameTipPlugin)
            .add(crate::text_filter::TextFilterPlugin)
            // Re-shapes a `bevy_ui` text root whose last span was despawned, an upstream hole
            // that otherwise panics in `bevy_text` on the next resize.
            .add(crate::text_reshape::TextReshapePlugin)
            .add(TutorialPlugin)
            .add(crate::swing_refusal::SwingRefusalPlugin)
            .add(UiSummonPlugin)
            .add(UiGmTicketPlugin)
            .add(UiFollowPlugin)
            .add(UiInstancePlugin)
            .add(crate::ui_transfer::UiTransferPlugin)
            .add(UiLogoutPlugin)
            .add(UiSocialPlugin)
            // After the social session, whose FriendsFrame and ignore list it uses.
            .add(UiGuildPlugin)
            // After the guild session, whose error channel its refusals ride.
            .add(UiPetitionPlugin)
            .add(UiTooltipPlugin)
            .add(UiCharPlugin)
            .add(crate::ui_reputation::UiReputationPlugin)
            .add(crate::ui_inspect::InspectUiPlugin)
            // After the inspect feed, whose target it asks about.
            .add(crate::ui_honor::UiHonorPlugin)
            .add(crate::ui_arena_team::UiArenaTeamPlugin)
            .add(crate::ui_dressup::DressUpUiPlugin)
            .add(UiActionPlugin)
            // The cast lifecycle; after UiActionPlugin, whose feeds and cast ladder read it.
            .add(crate::spell::SpellPlugin)
            // After UiActionPlugin, whose `Spells` catalog it shares.
            .add(UiAuraPlugin)
            // The aura feed every aura reader reads.
            .add(crate::unit_auras::UnitAurasPlugin)
            // After UiActionPlugin, whose `Spells` and `send_spell_cast` it shares.
            .add(UiSpellbookPlugin)
            // After UiSpellbookPlugin: a macro's spell resolves against the book it pushes.
            .add(crate::ui_macro::UiMacroPlugin)
            // After UiActionPlugin, whose `Spells` catalog it shares.
            .add(UiTalentPlugin)
            .add(UiGlyphPlugin)
            .add(UiSocketPlugin)
            .add(UiTitlePlugin)
            .add(UiCurrencyPlugin)
            .add(UiAchievementPlugin)
            .add(UiTalentWipePlugin)
            // The form list by the reference's admission and order; after UiActionPlugin (`Spells`)
            // and SpellPlugin (the cast tail).
            // The companion lists; after UiSpellbookPlugin, whose feed it follows.
            .add(crate::ui_companion::UiCompanionPlugin)
            // The totem slots; after UiActionPlugin, whose `Spells` names each totem's icon.
            .add(UiTotemPlugin)
            // The threat lists; after UiUnitPlugin, whose feed sets it runs in.
            .add(crate::ui_threat::UiThreatPlugin)
            // Vehicles; after the net plugin, whose object handlers spawn the unit it reads.
            .add(crate::vehicle::VehiclePlugin)
            // The rune table; after UiActionPlugin, whose `Spells` names each rune spell's power.
            .add(crate::ui_rune::UiRunePlugin)
            // After UiActionPlugin, whose `Spells` and cooldown clock it shares.
            .add(UiPetPlugin)
            .add(ChrClassesPlugin)
            .add(UiPetDollPlugin)
            .add(UiNetPlugin)
            .add(UiCastPlugin)
            .add(UiMirrorPlugin)
            .add(UiCalendarPlugin)
            .add(crate::combat_text::CombatTextPlugin)
            .add(crate::nameplates::NameplatesPlugin)
            .add(crate::raid_marks::RaidMarksPlugin)
            .add(crate::vplates::VPlatesPlugin)
            .add(crate::chat_bubble::ChatBubblePlugin)
            .add(UiItemsPlugin)
            .add(UiGossipPlugin)
            .add(UiMerchantPlugin)
            .add(UiAuctionPlugin)
            .add(UiBankPlugin)
            .add(UiGuildBankPlugin)
            .add(UiMailPlugin)
            .add(UiTradePlugin)
            .add(UiItemTextPlugin)
            .add(UiSavedPlugin)
            .add(crate::wdb::WdbPlugin)
            .add(crate::warden::WardenPlugin)
            .add(crate::ui_warden::UiWardenPlugin)
            .add(crate::account_data::AccountDataPlugin)
            .add(UiStablePlugin)
            .add(TabardUiPlugin)
            .add(crate::ui_barber::BarberUiPlugin)
            .add(UiTrainerPlugin)
            .add(UiTaxiPlugin)
            .add(UiTradeSkillPlugin)
            .add(UiLootPlugin)
            .add(UiLootRollPlugin)
            .add(UiQuestPlugin)
            .add(UiQuestLogPlugin)
            .add(UiQuestWatchPlugin)
            .add(QuestSharePlugin)
            .add(UiChatPlugin)
            .add(UiLayoutPlugin)
            .add(crate::screenshot::ScreenshotPlugin)
    }
}

#[cfg(test)]
pub(crate) mod schedule_tests {
    use std::any::TypeId;
    use std::collections::{BTreeMap, HashMap, HashSet};

    use super::*;
    use bevy::ecs::component::ComponentId;
    use bevy::ecs::schedule::graph::Direction;
    use bevy::ecs::schedule::{LogLevel, NodeId, ScheduleBuildSettings, ScheduleLabel, SystemKey};

    /// The whole client, built headless: the tuned `DefaultPlugins` with no window, winit, logger
    /// or GPU (`backends: None`, so no render app), then the engine, then the game. Every
    /// plugin's `build` and `finish` runs and no schedule does, which fixes the schedule graph.
    pub(crate) fn headless_client() -> App {
        let mut app = App::new();
        app.add_plugins(
            benilla_world::boot::tuned_default_plugins(Window::default())
                .disable::<bevy::winit::WinitPlugin>()
                .disable::<bevy::log::LogPlugin>()
                .set(bevy::window::WindowPlugin {
                    primary_window: None,
                    exit_condition: bevy::window::ExitCondition::DontExit,
                    ..default()
                })
                .set(bevy::render::RenderPlugin {
                    render_creation: bevy::render::settings::WgpuSettings {
                        backends: None,
                        ..default()
                    }
                    .into(),
                    ..default()
                }),
        );
        app.add_plugins(benilla_world::world_plugins::WorldPlugins);
        app.add_plugins(GamePlugins {
            connect: false,
            start: crate::char_select::ClientState::Login,
        });
        app.finish();
        app.cleanup();
        app
    }

    /// One system as the schedule graph knows it: its name, every set it is under
    /// (transitively), and every run condition on it or on one of those sets, by name.
    #[derive(Debug, Clone)]
    pub(crate) struct SystemInfo {
        pub name: String,
        pub sets: Vec<String>,
        pub conditions: Vec<String>,
    }

    /// One schedule, read two ways: the graph before it builds (names, sets, conditions move
    /// into the executable when it does), and the conflict list after.
    pub(crate) struct Census {
        pub systems: HashMap<SystemKey, SystemInfo>,
        /// Pairs of systems with conflicting access and no path between them, each with what
        /// they fight over.
        pub conflicts: Vec<(SystemKey, SystemKey, Vec<ComponentId>)>,
        /// Everything any pair fights over, by name (a placeholder in a build without type
        /// names, [`type_names_available`]).
        pub components: HashMap<ComponentId, String>,
        /// The explained classes, resolved against this world.
        pub classes: Classes,
        /// Every declared `a` runs before `b`, at the system level.
        pub dependencies: Vec<(SystemKey, SystemKey)>,
        /// The systems that must run on the main thread (the VM's, the audio layer's).
        pub non_send: Vec<SystemKey>,
        /// The systems whose declared access includes the Lua VM, read off each system's own
        /// access set: a holder whose every VM pair is declared shows in no conflict.
        pub holds_vm: HashSet<SystemKey>,
        /// The systems that raise in turn ([`crate::ui_script::InTurn`]), read off the same access.
        pub raises_in_turn: HashSet<SystemKey>,
        /// The exclusive systems (`&mut World`), which run Lua with the `World` lent.
        pub exclusive: HashSet<SystemKey>,
    }

    impl Census {
        pub fn name(&self, key: SystemKey) -> &str {
            self.systems
                .get(&key)
                .map(|s| s.name.as_str())
                .unwrap_or("?")
        }

        pub fn component(&self, id: ComponentId) -> &str {
            self.components.get(&id).map(String::as_str).unwrap_or("?")
        }
    }

    /// Which graph a census reads. Bevy's build shares one `ApplyDeferred` barrier per distance
    /// from the schedule's start (`auto_insert_apply_deferred.rs`, `get_sync_point`), so two
    /// systems sharing a barrier read as ordered through it, and one upstream edge can re-home
    /// whole groups and move unrelated pairs.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) enum SyncPoints {
        /// The schedule as it runs, barriers included: a barrier is a real wave boundary.
        Built,
        /// The declared graph only, no barriers: "no path" means "nobody declared an order".
        /// What a ratchet on undeclared orders must read.
        Declared,
    }

    /// Take the census of one schedule. Initializing it can insert `Schedules` itself, so this
    /// goes through bevy's `schedule_scope`, not a `resource_scope` on that resource.
    pub(crate) fn census(app: &mut App, label: impl ScheduleLabel, sync: SyncPoints) -> Census {
        let label = label.intern();
        app.world_mut().schedule_scope(label, |world, schedule| {
            schedule.set_build_settings(ScheduleBuildSettings {
                ambiguity_detection: LogLevel::Warn,
                auto_insert_apply_deferred: sync == SyncPoints::Built,
                ..default()
            });
            // `initialize` fills the systems' access (the build would run it anyway); done
            // first so pass 1 can read it while the graph still holds the systems.
            schedule.graph_mut().systems.initialize(world);
            let vm = world
                .components()
                .get_resource_id(TypeId::of::<benilla_ui::script::UiScript>());
            // Pass 1, before the build: the graph still holds the systems.
            let graph = schedule.graph();
            let set_conditions: HashMap<_, Vec<String>> = graph
                .system_sets
                .iter()
                .map(|(key, _, conds)| {
                    (
                        key,
                        conds
                            .iter()
                            .map(|c| c.condition.name().to_string())
                            .collect(),
                    )
                })
                .collect();
            let in_turn = world
                .components()
                .get_resource_id(TypeId::of::<crate::ui_script::raises::RaisesInTurn>());
            let mut systems = HashMap::new();
            let mut holds_vm = HashSet::new();
            let mut raises_in_turn = HashSet::new();
            let mut exclusive = HashSet::new();
            for (key, system, conds) in graph.systems.iter() {
                if system.is_exclusive() {
                    exclusive.insert(key);
                }
                if let (Some(vm), Some(with_access)) = (vm, graph.systems.get(key)) {
                    let access = with_access.access.combined_access();
                    if access.has_resource_read(vm) || access.has_resource_write(vm) {
                        holds_vm.insert(key);
                    }
                    if in_turn
                        .is_some_and(|t| access.has_resource_read(t) && !system.is_exclusive())
                    {
                        raises_in_turn.insert(key);
                    }
                }
                let mut sets = Vec::new();
                let mut conditions: Vec<String> = conds
                    .iter()
                    .map(|c| c.condition.name().to_string())
                    .collect();
                let mut stack = vec![NodeId::System(key)];
                while let Some(node) = stack.pop() {
                    for parent in graph
                        .hierarchy()
                        .graph()
                        .neighbors_directed(node, Direction::Incoming)
                    {
                        if let NodeId::Set(set) = parent {
                            if let Some(s) = graph.system_sets.get(set) {
                                sets.push(format!("{s:?}"));
                            }
                            if let Some(c) = set_conditions.get(&set) {
                                conditions.extend(c.iter().cloned());
                            }
                            stack.push(parent);
                        }
                    }
                }
                systems.insert(
                    key,
                    SystemInfo {
                        name: system.name().to_string(),
                        sets,
                        conditions,
                    },
                );
            }
            // Every declared order at the system level: an edge between sets is an edge between
            // every member of one and every member of the other.
            let members = |node: NodeId| -> Vec<SystemKey> {
                let mut out = Vec::new();
                let mut stack = vec![node];
                while let Some(n) = stack.pop() {
                    match n {
                        NodeId::System(k) => out.push(k),
                        NodeId::Set(_) => stack.extend(
                            graph
                                .hierarchy()
                                .graph()
                                .neighbors_directed(n, Direction::Outgoing),
                        ),
                    }
                }
                out
            };
            let mut dependencies = Vec::new();
            for (a, b) in graph.dependency().graph().all_edges() {
                for x in members(a) {
                    for y in members(b) {
                        if x != y {
                            dependencies.push((x, y));
                        }
                    }
                }
            }
            // Pass 2: build, and read what the build found. `is_send` is only known once a
            // system's params have registered their access, i.e. after this.
            if let Err(e) = schedule.initialize(world) {
                panic!(
                    "the schedule builds: {} ({e:?})",
                    e.to_string(schedule.graph(), world)
                );
            }
            let mut non_send = Vec::new();
            for (key, system) in schedule.systems().expect("initialized") {
                if !system.is_send() {
                    non_send.push(key);
                }
                // The build inserts the `ApplyDeferred` sync points; name them so a census can
                // count them.
                systems.entry(key).or_insert_with(|| SystemInfo {
                    name: system.name().to_string(),
                    sets: Vec::new(),
                    conditions: Vec::new(),
                });
            }
            let mut components = HashMap::new();
            let conflicts = schedule
                .graph()
                .conflicting_systems()
                .0
                .iter()
                .map(|(a, b, ids)| {
                    for id in ids.iter() {
                        components.entry(*id).or_insert_with(|| {
                            world
                                .components()
                                .get_name(*id)
                                .map(|n| n.to_string())
                                .unwrap_or_else(|| format!("{id:?}"))
                        });
                    }
                    (*a, *b, ids.to_vec())
                })
                .collect();
            let classes = Classes::read(world);
            Census {
                systems,
                conflicts,
                components,
                classes,
                dependencies,
                non_send,
                holds_vm,
                raises_in_turn,
                exclusive,
            }
        })
    }

    /// Does this build carry type names? Bevy has them only under its `debug` feature, which
    /// rides with `benilla-world`'s `dev`. Probed off the census, not a `cfg`, which belongs in
    /// `run_mode` alone; name-dependent tests skip without them.
    fn type_names_available(c: &Census) -> bool {
        c.systems.values().any(|s| s.name.contains("benilla_app::"))
    }

    /// The systems of one schedule whose declared access writes the resource `T`, each with every
    /// run condition on it or on a set it is under, by name.
    fn resource_writers<T: Resource>(
        app: &mut App,
        label: impl ScheduleLabel,
    ) -> Vec<(String, Vec<String>)> {
        app.world_mut()
            .schedule_scope(label.intern(), |world, schedule| {
                schedule.graph_mut().systems.initialize(world);
                let Some(id) = world.components().get_resource_id(TypeId::of::<T>()) else {
                    return Vec::new();
                };
                let graph = schedule.graph();
                let mut out = Vec::new();
                for (key, system, conds) in graph.systems.iter() {
                    let writes = graph
                        .systems
                        .get(key)
                        .is_some_and(|s| s.access.combined_access().has_resource_write(id));
                    if !writes {
                        continue;
                    }
                    let mut conditions: Vec<String> = conds
                        .iter()
                        .map(|c| c.condition.name().to_string())
                        .collect();
                    let mut stack = vec![NodeId::System(key)];
                    while let Some(node) = stack.pop() {
                        for parent in graph
                            .hierarchy()
                            .graph()
                            .neighbors_directed(node, Direction::Incoming)
                        {
                            if let NodeId::Set(set) = parent {
                                if let Some((_, set_conds)) = graph
                                    .system_sets
                                    .iter()
                                    .find(|(k, _, _)| *k == set)
                                    .map(|(_, s, c)| (s, c))
                                {
                                    conditions.extend(
                                        set_conds.iter().map(|c| c.condition.name().to_string()),
                                    );
                                }
                                stack.push(parent);
                            }
                        }
                    }
                    out.push((system.name().to_string(), conditions));
                }
                out
            })
    }

    /// The glue booth has one feeder, the stock screens' glue VM through its scene feed, and its
    /// own instrument.
    #[test]
    fn the_glue_preview_has_one_feeder() {
        let mut app = headless_client();
        let writers = resource_writers::<crate::portrait::GluePreview>(&mut app, Update);
        if !writers.iter().any(|(n, _)| n.contains("benilla_app::")) {
            eprintln!(
                "skipped: this build carries no type names (bevy/debug rides with the dev feature)"
            );
            return;
        }
        let names: Vec<&str> = writers
            .iter()
            .map(|(n, _)| n.as_str())
            .filter(|n| n.contains("benilla_app::"))
            // The booth's own `WOW_CREATE_TEST` instrument, which drives it with no screen up.
            .filter(|n| !n.ends_with("::drive_create_test"))
            .collect();
        assert_eq!(
            names,
            ["benilla_app::ui_script::glue_scene::feed_stock_glue_preview"],
            "the stock screens' one feeder"
        );
    }

    /// Every kit play's node writer runs before the dress resolve, so a CharProc 17 item swap
    /// dresses the frame its kit plays, a missile's targeting kit too (`0x702906`).
    #[test]
    fn every_kit_node_writer_runs_before_the_dress_resolve() {
        let mut app = headless_client();
        let writers = resource_writers::<bevy::ecs::message::Messages<crate::aura_visual::AuraProc>>(
            &mut app, Update,
        );
        let c = census(&mut app, Update, SyncPoints::Declared);
        if !type_names_available(&c) {
            eprintln!("skipped: this build carries no system names");
            return;
        }
        let keys = |name: &str| -> Vec<SystemKey> {
            c.systems
                .iter()
                .filter(|(_, s)| s.name.ends_with(name))
                .map(|(k, _)| *k)
                .collect()
        };
        let resolve = keys("::resolve_equipment");
        assert_eq!(resolve.len(), 1, "one dress resolve");
        let mut after: HashMap<SystemKey, Vec<SystemKey>> = HashMap::new();
        for (a, b) in &c.dependencies {
            after.entry(*a).or_default().push(*b);
        }
        let reaches = |from: SystemKey| {
            let (mut seen, mut stack) = (HashSet::new(), vec![from]);
            while let Some(k) = stack.pop() {
                if k == resolve[0] {
                    return true;
                }
                if seen.insert(k) {
                    stack.extend(after.get(&k).into_iter().flatten().copied());
                }
            }
            false
        };
        let names: Vec<&str> = writers
            .iter()
            .map(|(n, _)| n.as_str())
            .filter(|n| n.contains("benilla_app::"))
            .collect();
        assert!(
            names.iter().any(|n| n.ends_with("::move_missiles")),
            "the missile flight plays a targeting kit: {names:?}"
        );
        for name in names {
            for key in keys(name) {
                assert!(
                    reaches(key),
                    "{name} writes kit nodes after the dress resolve"
                );
            }
        }
    }

    /// One row of the class table: the type's name for the message, and its `TypeId`.
    type ClassRow = (&'static str, fn() -> TypeId);

    /// The explained classes: what an undeclared order may be about with nothing to declare.
    ///
    /// - A non-`Send` owner (the Lua VM, the audio handles): its systems run on the main thread
    ///   one at a time, so no order among them is a race; which feed fires first is the `UiFeed`
    ///   phase's job. Derived: every registration that is not `Send + Sync`.
    /// - The VM's lent state (`StableOpen`, `Cooldowns`, `PetBar`, `PlayerActions`, the bar's slots and usable bytes, the cast state, `Totems`, the selection, the place, the open trade skill, the macros' bound spells, `PendingItemOps`, the charter windows, the NPC service windows and the interact target): every VM holder reaches it
    ///   through its lent view and runs on the main thread, so two VM holders fighting over it
    ///   and the VM alone are the VM's pair; against any other system it is actionable.
    /// - A pure cache, where a miss records itself (`NameCache`, the GameObject templates, the
    ///   page texts, `WorldAssets`, `Creatures`' and `ItemDisplays`' display models): two misses for one key commute.
    ///   A cache that is also a window's state is not pure, and not here.
    /// - An append-only sink (`ChatLog`, `MessageSounds`):
    ///   writers commute, and a drain's order against a writer is one frame of latency.
    /// - A random stream (`SoundKits`, `AnimRng`): any interleaving of draws is a valid draw,
    ///   the reference's contract for its single stream.
    ///
    /// Not a class: a pair bevy reports with no component list has an exclusive system on one
    /// side (`bevy_ecs` `node.rs:625` never reads its access), and is actionable. A pair is
    /// explained when everything it fights over is in a class; only actionable pairs are
    /// ratcheted. A row is a claim about every writer of that type, made in review with its
    /// reason. Resolved by `TypeId`, so it works in the player build, which carries no names.
    pub(crate) struct Classes {
        /// The VM's own id, for the executor census.
        pub vm: Option<ComponentId>,
        /// What every VM holder's lent view reaches.
        pub lent: HashSet<ComponentId>,
        pub non_send: HashSet<ComponentId>,
        pub caches: HashSet<ComponentId>,
        pub sinks: HashSet<ComponentId>,
        pub streams: HashSet<ComponentId>,
    }

    impl Classes {
        const LENT: &[ClassRow] = &[
            ("StableOpen", TypeId::of::<crate::ui_stable::StableOpen>),
            ("Cooldowns", TypeId::of::<crate::spell::Cooldowns>),
            ("PetBar", TypeId::of::<crate::ui_pet::PetBar>),
            // What every loan owns besides the pet's words: the bar's slots and their usable
            // bytes, and the player's cast state, which the verbs write inside their call.
            ("ActionSlots", TypeId::of::<crate::ui_action::ActionSlots>),
            (
                "UsableCaches",
                TypeId::of::<crate::ui_action::usable_cache::UsableCaches>,
            ),
            ("PendingCast", TypeId::of::<crate::spell::PendingCast>),
            (
                "QueuedMeleeSpell",
                TypeId::of::<crate::spell::QueuedMeleeSpell>,
            ),
            (
                "AutoRepeatActive",
                TypeId::of::<crate::spell::AutoRepeatActive>,
            ),
            ("SpellTargeting", TypeId::of::<crate::spell::SpellTargeting>),
            ("UnitCasts", TypeId::of::<crate::ui_cast::UnitCasts>),
            // `DestroyTotem` clears a slot through the lent view.
            ("Totems", TypeId::of::<crate::ui_totem::Totems>),
            // The loan's slots a system owns by its `Owns`, as `Cooldowns`.
            ("Selection", TypeId::of::<crate::target::Selection>),
            ("PlayerPlace", TypeId::of::<crate::area::PlayerPlace>),
            (
                "TradeSkillOpen",
                TypeId::of::<crate::ui_tradeskill::TradeSkillOpen>,
            ),
            (
                "MacroBoundSpells",
                TypeId::of::<crate::ui_macro::MacroBoundSpells>,
            ),
            (
                "PlayerActions",
                TypeId::of::<crate::ui_action::PlayerActions>,
            ),
            // The item locks and charter records a bag slot reads at the call.
            (
                "PendingItemOps",
                TypeId::of::<crate::pending_item_ops::PendingItemOps>,
            ),
            // The charter windows, which their verbs read and write at the call.
            (
                "PetitionState",
                TypeId::of::<crate::ui_petition::PetitionState>,
            ),
            (
                "GuildRegistrarState",
                TypeId::of::<crate::ui_petition::GuildRegistrarState>,
            ),
            (
                "PetitionVendorState",
                TypeId::of::<crate::ui_petition::PetitionVendorState>,
            ),
            // The NPC service windows and the one interact target, which their verbs read and write at the call.
            ("GossipState", TypeId::of::<crate::ui_gossip::GossipState>),
            (
                "MerchantOpen",
                TypeId::of::<crate::ui_merchant::MerchantOpen>,
            ),
            ("TrainerOpen", TypeId::of::<crate::ui_trainer::TrainerOpen>),
            ("TaxiState", TypeId::of::<crate::ui_taxi::TaxiState>),
            ("TabardOpen", TypeId::of::<crate::ui_tabard::TabardOpen>),
            ("TabardDesign", TypeId::of::<crate::ui_tabard::TabardDesign>),
            ("BarberShop", TypeId::of::<crate::ui_barber::BarberShop>),
            ("BarberBody", TypeId::of::<crate::ui_barber::BarberBody>),
            ("ItemText", TypeId::of::<crate::ui_item_text::ItemText>),
            (
                "InteractTarget",
                TypeId::of::<crate::ui_session::InteractTarget>,
            ),
        ];
        const CACHES: &[ClassRow] = &[
            ("NameCache", TypeId::of::<crate::names::NameCache>),
            (
                "GameObjectTemplates",
                TypeId::of::<crate::go_templates::GameObjectTemplates>,
            ),
            ("PageTexts", TypeId::of::<crate::ui_item_text::PageTexts>),
            ("WorldAssets", TypeId::of::<benilla_assets::WorldAssets>),
            ("Creatures", TypeId::of::<crate::entities::Creatures>),
            ("ItemDisplays", TypeId::of::<crate::entities::ItemDisplays>),
        ];

        const SINKS: &[ClassRow] = &[
            ("ChatLog", TypeId::of::<crate::ui_chat::ChatLog>),
            ("MessageSounds", TypeId::of::<crate::sound::MessageSounds>),
            // The cast send appends; the vehicle's aim drains it once, after the frame's casts.
            (
                "TrajectoryCasts",
                TypeId::of::<crate::vehicle::TrajectoryCasts>,
            ),
        ];
        const STREAMS: &[ClassRow] = &[
            ("SoundKits", TypeId::of::<crate::sound::SoundKits>),
            // The client's one `rand()` stream: the doodad host, the creature driver, the
            // GameObject arm and the portrait booth draw from it in frame order, as the
            // reference's lanes draw from one TLS cell; declaring an order would invent a
            // determinism the reference lacks. It removes no pair today: those lanes already
            // conflict on `Query<&mut AnimationPlayer>`.
            ("AnimRng", TypeId::of::<benilla_assets::AnimRng>),
        ];

        /// Resolve the table against a world whose schedules have initialized; a row that
        /// resolves to nothing is stale, and the panic names it.
        fn read(world: &World) -> Self {
            let comps = world.components();
            let resolve = |rows: &[ClassRow]| -> HashSet<ComponentId> {
                rows.iter()
                    .map(|(name, type_id)| {
                        comps.get_resource_id(type_id()).unwrap_or_else(|| {
                            panic!("`{name}` is in the class table but is not a resource of this world")
                        })
                    })
                    .collect()
            };
            Self {
                vm: comps.get_resource_id(TypeId::of::<benilla_ui::script::UiScript>()),
                lent: resolve(Self::LENT),
                non_send: comps
                    .iter_registered()
                    .filter(|info| !info.is_send_and_sync())
                    .map(|info| info.id())
                    .collect(),
                caches: resolve(Self::CACHES),
                sinks: resolve(Self::SINKS),
                streams: resolve(Self::STREAMS),
            }
        }

        fn explains(&self, id: ComponentId) -> bool {
            self.non_send.contains(&id)
                || self.caches.contains(&id)
                || self.sinks.contains(&id)
                || self.streams.contains(&id)
        }

        /// Which class explains this pair, `both_hold_vm` when each side's access names the VM; `None` if it is actionable.
        pub fn class_of(&self, what: &[ComponentId], both_hold_vm: bool) -> Option<&'static str> {
            // An exclusive system on one side: bevy cannot see its access, so no class applies.
            if what.is_empty() {
                return None;
            }
            // The lent state is explained only between two VM holders.
            let lent = |id: &ComponentId| both_hold_vm && self.lent.contains(id);
            if !what.iter().all(|id| self.explains(*id) || lent(id)) {
                return None;
            }
            Some(if what.iter().all(|id| Some(*id) == self.vm || lent(id)) {
                "VM only"
            } else if self.non_send_only(what) {
                "non-Send owners"
            } else if what.iter().all(|id| self.caches.contains(id)) {
                "pure caches"
            } else if what.iter().all(|id| self.sinks.contains(id)) {
                "append-only sinks"
            } else if what.iter().all(|id| self.streams.contains(id)) {
                "random streams"
            } else {
                "mixed"
            })
        }

        pub fn vm_only(&self, what: &[ComponentId]) -> bool {
            what.iter().all(|id| Some(*id) == self.vm)
        }

        pub fn non_send_only(&self, what: &[ComponentId]) -> bool {
            what.iter().all(|id| self.non_send.contains(id))
        }
    }

    #[test]
    fn the_client_builds_headless() {
        let app = headless_client();
        assert!(app.world().contains_resource::<Schedules>());
    }

    /// `PostUpdate`'s undeclared-order pairs on the declared graph; `GlobalTransform` and the
    /// particle `EffectQuads` are most of it. The exterior shadow maps (#563) add 7:
    /// `place_cascades` reads the world camera's `GlobalTransform` after propagation against the
    /// nameplate, raid-mark and model-particle writers of other entities', and
    /// `mute_world_casters` reads new `Mesh3d`s against their writers, muting one a frame late.
    /// The wheel spin adds 1: `spin_wheels` writes `RigPose` beside `apply_global_sequences`, which
    /// keys no wheel bone on the vehicles that have them.
    const POST_UPDATE_CEILING: usize = 385;
    const POST_UPDATE_SLACK: usize = 20;
    /// Whether the `PostUpdate` ratchet fails or only warns: off with every ceiling while #1245
    /// lands, which #1333 turns back on.
    const POST_UPDATE_RATCHET_ENFORCED: bool = false;
    /// The actionable pairs in `Update`: conflicting access, no declared order, and nothing
    /// [`Classes`] explains, so the executor orders them however the graph falls. The count may
    /// not rise past the ceiling, and the ceiling follows the count down; read on the declared
    /// graph ([`SyncPoints::Declared`]). `WOW_AMBIGUITY_DUMP=1` prints every pair.
    ///
    /// The largest part is `Transform` on disjoint lanes, populations that never intersect,
    /// which no class can express. Known pairs accepted with a reason:
    /// - the ranged prop's two `AnimationPlayer` writers against the booth's and the quest
    ///   markers';
    /// - the fx attaches and `entities::update_display_models`/`attach_entity_visuals` against
    ///   the mat-anim tick over `MatAnimTable`/`UvAnimMaterials`: attach writes the rows a tick
    ///   would, off the same clock;
    /// - the area-spirit-healer poll over `Transform` and `NetEntity`: it is level-triggered, so a
    ///   unit seen a frame early or late is decided again next frame;
    /// - the cursor classifier against `world_focus`'s focus publish and settle release over
    ///   `Player`: it reads `control_lost`, and they write only `settling` and `world_stale`;
    /// - `script_calls::apply_script_calls`, in the press pass ahead of the feeds, against the
    ///   transport chain's `Transform` and `RemoteMotion` writers (`tick_transports`,
    ///   `reseek_ridden_transport_at_worldport`, `compose_riders`, `compose_deck_passengers`,
    ///   `ground_deck_riders`), the booth billboards and the world camera's gate: a press's range,
    ///   facing and nearest-unit reads see a rider's pose or the camera a frame late at worst, as
    ///   the range compare's readers do;
    /// - the range compare's readers (the targeting cursor and the object-click commit) against the writers of `Player` and
    ///   `RemoteMotion` (`world_focus`'s focus publish and settle release,
    ///   `transport::compose_riders` and `ground_deck_riders`): the readers take the
    ///   movement flags of the caster (`Player::move_flags`) and its target
    ///   (`RemoteMotion::flags`), and those writers touch `login_pitch`, the settle fields and a
    ///   rider's pose, never the flags;
    /// - Click to Move's steer and arrival (`player::approach::steer_approach`,
    ///   `target::click::act_on_arrival`) against what `steer_follow` and `act_on_right_click`
    ///   already pair with: the steer is chained after follow's and writes the same `Player`
    ///   fields, the arrival runs the click's dispatchers, and their `Transform` reads are the
    ///   disjoint-lane kind. The dispatchers also carry the walk's start (`Player`,
    ///   `FollowState`, `Approach`, the stand request), which only a click, an arrival or a
    ///   crate's interaction writes;
    /// - a crate's interaction (`target::click::act_on_interact`) against what
    ///   `act_on_right_click` and the cursor classifier already pair with: it runs the click's
    ///   dispatchers over the classifier's reading of its object, and its attack leg
    ///   selects as the click does, so it writes `Selection` where the click's drain does;
    /// - `spell::multicast::run_refill` against the character and realm screens' `Cvars` writers
    ///   (`apply_roster_policy`, `persist_last_character`, `apply_realm_policy`): the refill acts
    ///   only on an in-world learn, they only before world entry;
    /// - `area_trigger::check_area_triggers` against the readers of `Player`: its heartbeat
    ///   writes only the stream's send bookkeeping (`last_pos`, `last_heartbeat`), which only the
    ///   controller, ordered before it, reads.
    /// - `ui_petition::close_out_of_range` against the motion and booth writers of `Transform`:
    ///   it reads the registrar's and vendor's positions once per frame to close on a walk-away.
    ///
    /// Raising the ceiling is a claim that a new undeclared order is acceptable: make it with the
    /// reason read off the dump, or declare the order (`.after`, a set, a `chain`). A resource
    /// that commutes by construction belongs in [`Classes`].
    ///
    /// The guild bank (#203): `ui_guild_bank::close_guild_bank_out_of_range` against the motion
    /// and booth writers of `Transform`, as the bank's watchdog; `ui_guild_bank::drain_guild_bank`,
    /// an `.after(UiInput)` drain of the VM's own sends, against the sound and nameplate readers
    /// and `finish_colliders`, as the other such drains pair.
    /// - `vplates::read_plate_cvars` against the `Cvars` writers `persist_last_character`,
    ///   `drive_game_tip` and `drain_view_requests`: it reads only the two plate rows, which none of
    ///   them writes, and only when the registry moved.
    /// - the sound-system restart (`sound::engine::restart_sound_system`) against the `Cvars`
    ///   writers and readers `persist_last_character`, `blood_spurts`, `drain_view_requests`,
    ///   `apply_script_calls`, `drive_glue_mgr` and
    ///   `read_plate_cvars`: it writes only the two `Sound_OutputDriver*` rows, which none of them
    ///   touches; and the restart's `.after(UiInput)` drains and the stream owners' stops against
    ///   `finish_colliders`, as the other such drains pair.
    /// - The relation colours (#83) add 14: the nameplate, ring, flash, cursor and last-enemy
    ///   readers, and the systems sharing the relation param, read `GroupState` and `SocialState`
    ///   for the party rung and the friend colour, against their writers the group handlers,
    ///   `feed_calendar`'s complaint add and `drain_chat_input`. They only read membership, so a frame on either
    ///   side of a roster change gives the same colour a frame late, and nothing else they touch is
    ///   written by those drains.
    /// - The zone PvP answer (#689) adds 6: `area::feed_zone_events` reads the character
    ///   `Roster` for the realm's PvP type against its six writers in `char_select` and
    ///   `drive_glue_mgr`, which change it only at character select, where no zone feeds.
    /// - `ui_threat::feed_threat` (#629) adds 10: against the `Transform` writers
    ///   `transport::tick_transports`, `reseek_ridden_transport_at_worldport`, `compose_riders`,
    ///   `ground_deck_riders` and `portrait::booth::face_booth_billboards`, whose poses its melee
    ///   test reads one frame late at worst, as `ui_unit::feed_unit_reach`'s range test does
    ///   (`UiFeed` runs before `WorldStage::Input`, so it cannot follow the transport chain); and
    ///   against the `TutorialEvent` writers `tutorial::watch_self`, `watch_windows`,
    ///   the status handler's one-shot system and the drain `tutorial::feed_tutorials`: it only appends one fire-once ask.
    /// - The vehicle seats (#632) add 15: `vehicle::ride::ride_seats` re-roots a passenger's rig in
    ///   the entity-visuals chain right after `reseat_mounts`, as a mount re-seat does, and shares
    ///   its unordered `RigPose` readers (the nameplate, overhead mark, combat-text and anim-event
    ///   sound readers), which see the seat a frame late at worst; it reads `NetEntity` for the
    ///   ground frame against `refresh_live_display`, later in the same chain, which only swaps a
    ///   display; and it and `sweep_seat_anchors` spawn and despawn their anchors through
    ///   `Commands` against `finish_colliders` and read `GlobalTransform` scales against
    ///   `publish_camera_pose`, as the other such spawners pair.
    /// - The pet's temporary bar (#632) adds 7 net: `ui_pet::temp_bar::update_pet_temp_bar` writes
    ///   the local slots 121-132 in `PlayerActions` before the identity feed, against the
    ///   `UnitFeed` readers of the bar (the cast bar, shapeshift, spellbook, talent, trade-skill,
    ///   language, requirement, menu-gate and tooltip feeds), which see a new pet slot a frame late
    ///   at worst; ordering `pet_stop_on_old_target_clear` before the identity feed takes back the
    ///   rest.
    /// - The override bar (#632) adds 10: `vehicle::override_bar::update_override_bar` writes the
    ///   same slots after the pet's, against the same ten readers, on the same frame-late terms.
    /// - The vehicle aim (#632) adds 2: `vehicle::feed_vehicle_view` reads a control-seat
    ///   vehicle's reported pitch from `RemoteMotion` against `transport::compose_riders` and
    ///   `ground_deck_riders`, which move only its pose; in `UnitFeed` it cannot follow them, and
    ///   the pitch it reads is the packet's.
    /// - The vehicle transitions (#632) add 15: `vehicle::transit::ride_transits` carries an
    ///   entering or exiting passenger's rig on a free anchor just before `ride_seats`, and shares
    ///   the same unordered `RigPose`, `NetEntity`, `GlobalTransform` and `Commands` pairs on the
    ///   same frame-late terms.
    /// - The vehicle camera (#632) adds 14: `vehicle::camera::feed_vehicle_camera` reads the
    ///   focus's `Transform` just before `publish_view_subject`, against the same portrait-booth,
    ///   tile, marker and self-ride writers that publish already pairs with, a frame late at worst;
    ///   and `ZoomLimit`'s max against `ui_barber::drain_barber`, which writes only the barber
    ///   floor.
    /// - Trajectory missiles (#632) add 1: `entities::missile::move_missiles` now reads the group,
    ///   factions and unit stores its hit test asks hostility of, against a writer that runs
    ///   unordered; a missile picks its units on its first flight step, a frame late at worst.
    /// - The trajectory cast (#632) adds 2: `vehicle::shot::send_trajectory_casts` runs after the
    ///   world stages and the entity visuals, but reads `Player` against
    ///   `release_post_snap_hold`, which writes only the snap hold, and `RigPose` against
    ///   `quest_markers::build_markers`; the pose it aims from is a frame late at worst.
    /// - The GameObject sparkle (#330), the delayed area kit (#110) and the unit model scale (#326)
    ///   add 3 net: `arm_go_loot_fx`, `play_delayed_area_kits` and `stamp_model_scales` write
    ///   messages or `Commands` against `finish_colliders`, and the area kit reads the caster's
    ///   `GlobalTransform` against `publish_camera_pose`, as the other such spawners pair.
    /// - Socketing and refunds (#202, #206) add 1: `ui_socket::drain_item_sends`, an
    ///   `.after(UiInput)` drain of the VM's own sends, against `finish_colliders`, as the other
    ///   such drains pair; the refund feed's pairs left when its verbs began reading the records at the call (#1278).
    /// - The small notices (#641) add 1: `ui_notices::drain_level_grant`, an `.after(UiInput)`
    ///   drain, against `finish_colliders`, as the other such drains pair; `ui_notices::feed_notices`'
    ///   pairs left when the item verbs (#1278) and the spell tooltip (#1281) began reading the
    ///   cache at the call.
    /// - The quest progress lines (#638) added 1, which left when the lines moved into their packets' handlers (#1276).
    /// - The quest panels and the world map's quest lines add 11: the NPC emote queue's
    ///   `set_emote_queues` and `drive_emote_queues` against `finish_colliders`, as the other
    ///   animation drivers pair; the turn-in lines' pairs left when the complete handler and the template's answer began showing them (#1276); the POI lines' pair against the item-tooltip feed left when the POI verbs began building them at the call (#1276).
    /// - The update-object deck passengers (#902) add 25: `transport::compose_deck_passengers`
    ///   against the same 24 `Transform` readers `compose_riders` pairs with (the range, reach,
    ///   threat and NPC-session feeds, the art scope, the WDL stream and the booth billboards),
    ///   one frame late at worst, as the rider poses; and `net::motion::facing::
    ///   apply_walk_end_facing` against `face_booth_billboards`, which turns only booth quads.
    /// - The seated frame (#352) adds 55: `vehicle::ride::follow_vehicles` writes a seated unit's
    ///   `Transform`, `RemoteMotion` and our `Player` at the head of the entity-visuals chain, as
    ///   `transport::compose_riders` does a rider's, against the same unordered readers (the range,
    ///   reach, threat, spell-info and session feeds, the camera and the art scope), one frame late at
    ///   worst.
    /// - The missile targeting kit and ground following (#110) add 4: `spawn_missiles` and
    ///   `move_missiles` arm and reap a targeting kit, writing `SpellKitSound` against
    ///   `sound::spell::route_spell_kit_sounds` and `SpellKitFx` against the chain-beam spawner
    ///   (each read a frame late at worst), and `move_missiles` reads the terrain heightfield
    ///   against `rescatter_clutter`, which touches only the clutter.
    /// - The kit's weapon effects and body procs (#110) add 17: `arm_aura_state_fx`,
    ///   `play_state_done_kits` and `replay_morph_kit` stow the weapons through `SheathRequest`
    ///   against `drain_death`, `commit_item_cast_on_pick`, `drain_go_openers`,
    ///   `drain_bind_on_use_confirms` and `drain_trade_skill`: the driver keeps one request per
    ///   unit, so two in one frame on one unit settle a frame late at worst;
    ///   `play_body_procs` reads `NetEntity` against `refresh_live_display`, which only swaps a
    ///   display; and `tick_shard_emitters` reads the terrain heightfield against
    ///   `rescatter_clutter`, as `move_missiles` does.
    /// - The missile targeting kit's whole play (#1045) adds 5 and orders 15 away: `spawn_missiles`
    ///   and `move_missiles` stow through `SheathRequest` against `drain_death`,
    ///   `commit_item_cast_on_pick`, `drain_go_openers` and `drain_bind_on_use_confirms`, as
    ///   `arm_aura_state_fx` does; the aura node layer and the kit shakes now run after the visuals
    ///   set.
    /// - `record_spells_in_transit` reads a caster's place against `publish_camera_pose` (+1): a
    ///   frame's lag does not move a landing time that matters.
    /// - `target::scan::remember_last_enemy` reads `Player` for the auto-dismount check (`0x71b0c0`)
    ///   against six writers (+6): a mover's flags a frame late only delay a sampled stamp.
    /// - The cast attempt's area leg reads `CurrentArea` against `update_current_area` from each
    ///   `CastLadder` drain (+9): a press reads the area under the player a frame late at worst.
    /// - The cast attempt's place legs (`0x739650`) read `PlayerPlace` against `feed_zone_events`
    ///   from the two click commits (+2), and the player's book for Cold Weather Flying against
    ///   `drain_action_sets` and `drain_equipment_sets` from the other `CastLadder` drains (+10):
    ///   a press reads the place or a slot write a frame late at worst, and neither drain changes
    ///   which spells the book holds.
    /// - The display swap's carry (#1043) adds 3 net: `refresh_live_display` reads the swapped
    ///   unit's `AnimationPlayer` for its dying anim's progress against `apply_aura_anim_rate`,
    ///   `drive_go_anim`, `drive_booth_turn`, `pose_markers` and `sync_tiles`, which pause or pose
    ///   clocks; it reads one torn-down unit's clip time, a frame's step either way.
    // The realm entry latch precedes UiFeed and the logout probe, ordering 54 roster/UI pairs.
    // The corpse resolver (#636) follows the transport chain inside UiFeed, ordering 63 more.
    // The press pass (#1215) runs the script calls ahead of the feeds and their drains, and the
    // packet-derived state a press reads ahead of it, taking the count from at most 3891 to 3808.
    // The live view (#1274) reads `Player` and the held objects' `Transform` at call time, so the
    // frame declares 12340's order (`0x47eff0`: input, the net poll, the movement idle, the
    // paint): the transport chain before the press, the tick's drains (`UiDrain`) before the
    // world update, and the booths, quest markers and entity visuals after the drains, taking it
    // to 3152.
    // The quest rows read at the call (#1276) put `ItemDisplays`, a pure display cache, in every VM system's view; classed with `Creatures`, 3108 with the place legs (#1313).
    // That count is Windows'. On macOS the cursor's `macos::drive` runs after the present stage
    // instead of in `UiDrain`, unordered against the booths, the tip and the area update, and the
    // Mac counts 3129; the ceiling is the higher platform's until the order is declared (#1333).
    const UPDATE_ACTIONABLE_CEILING: usize = 3_129;

    const UPDATE_ACTIONABLE_SLACK: usize = 40;

    /// Whether the `Update` ratchet fails or only warns. Off while #1245 moves the verbs onto the
    /// live view: each piece moves the count by tens of pairs, parallel pieces conflict on the
    /// ceiling, and the count differs by platform (#1333). The pairs that epic is about are
    /// VM-only, which the census does not count. #1333 turns this back on once the epic lands.
    const UPDATE_RATCHET_ENFORCED: bool = false;

    /// Fails when `n` passes the ceiling or falls more than `slack` below it; with `enforced`
    /// off, prints the same message as a warning instead.
    fn ratchet(what: &str, n: usize, ceiling: usize, slack: usize, enforced: bool) {
        eprintln!("{what}: {n} ambiguous pairs (ceiling {ceiling}, slack {slack})");
        let problem = if n > ceiling {
            Some(format!(
                "{n} ambiguous pairs in {what}; the ceiling is {ceiling}. A new system runs in an \
                 undeclared order against something it shares state with — declare the order \
                 (`.after`, a set, a `chain`), or raise the ceiling here with the reason. \
                 `WOW_AMBIGUITY_DUMP=1` on this test lists the pairs; a resource that commutes \
                 by construction belongs in `Classes` instead."
            ))
        } else if n + slack < ceiling {
            Some(format!(
                "only {n} ambiguous pairs in {what} and the ceiling still says {ceiling}. Lower \
                 the ceiling to {n} so it keeps ratcheting."
            ))
        } else {
            None
        };
        match problem {
            Some(message) if enforced => panic!("{message}"),
            Some(message) => eprintln!("warning (not enforced, #1333): {message}"),
            None => {}
        }
    }

    /// The ratchet. Ids, not names, so it runs in the player build too; prints the class
    /// census beside the number it holds.
    #[test]
    fn the_schedules_have_no_more_undeclared_orders_than_the_ceilings_say() {
        let mut app = headless_client();
        // The declared graph: a barrier bevy placed is not a declared order (`SyncPoints`).
        let update = census(&mut app, Update, SyncPoints::Declared);
        let post = census(&mut app, PostUpdate, SyncPoints::Declared);
        let mut explained: BTreeMap<&str, usize> = BTreeMap::new();
        let mut actionable = Vec::new();
        for (a, b, what) in &update.conflicts {
            let both_hold_vm = update.holds_vm.contains(a) && update.holds_vm.contains(b);
            match update.classes.class_of(what, both_hold_vm) {
                Some(class) => *explained.entry(class).or_default() += 1,
                None => actionable.push((*a, *b, what)),
            }
        }
        eprintln!(
            "Update: {} systems, {} ambiguous pairs; {} explained ({}); {} actionable",
            update
                .systems
                .values()
                .filter(|s| !is_sync_point(&s.name))
                .count(),
            update.conflicts.len(),
            update.conflicts.len() - actionable.len(),
            explained
                .iter()
                .map(|(class, n)| format!("{n} {class}"))
                .collect::<Vec<_>>()
                .join(", "),
            actionable.len(),
        );
        // The raise steps' share: a step against a system outside the UI chain's sets (#1368).
        let outside_ui = |k: &SystemKey| {
            !update.systems[k]
                .sets
                .iter()
                .any(|set| UI_SETS.contains(&set.as_str()))
        };
        let in_no_set = |k: &SystemKey| {
            update.systems[k]
                .sets
                .iter()
                .all(|set| set.starts_with("SystemTypeSet"))
        };
        let step = |k: &SystemKey| update.name(*k).contains("raises::fire_raises");
        let (mut steps_outside, mut steps_unset) = (0, 0);
        for (a, b, _) in &actionable {
            for (x, y) in [(a, b), (b, a)] {
                if step(x) && !step(y) {
                    steps_outside += usize::from(outside_ui(y));
                    steps_unset += usize::from(in_no_set(y));
                }
            }
        }
        eprintln!(
            "Update: {steps_outside} actionable pairs are a raise step against a system outside the \
             UI chain's sets, {steps_unset} of them against a system in no set"
        );
        if std::env::var_os("WOW_AMBIGUITY_DUMP").is_some() {
            let mut rows: Vec<String> = actionable
                .iter()
                .map(|(a, b, what)| {
                    // Canonical order within the pair, so two dumps diff by text.
                    let (x, y) = if update.name(*a) <= update.name(*b) {
                        (*a, *b)
                    } else {
                        (*b, *a)
                    };
                    format!(
                        "  {}  <->  {}\n      on {}",
                        update.name(x),
                        update.name(y),
                        what.iter()
                            .map(|id| update.component(*id))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                })
                .collect();
            rows.sort();
            for r in rows {
                eprintln!("{r}");
            }
        }
        ratchet(
            "Update (actionable)",
            actionable.len(),
            UPDATE_ACTIONABLE_CEILING,
            UPDATE_ACTIONABLE_SLACK,
            UPDATE_RATCHET_ENFORCED,
        );
        ratchet(
            "PostUpdate",
            post.conflicts.len(),
            POST_UPDATE_CEILING,
            POST_UPDATE_SLACK,
            POST_UPDATE_RATCHET_ENFORCED,
        );
    }

    /// The main-world schedules an in-world frame passes through.
    fn frame_censuses(app: &mut App) -> Vec<(&'static str, Census)> {
        let mut out = Vec::new();
        macro_rules! take {
            ($($label:ident),*) => {$(
                out.push((stringify!($label), census(app, $label, SyncPoints::Built)));
            )*};
        }
        // `Update` first: its systems register the resources every census's classes read.
        take!(Update, PostUpdate, PreUpdate, First, RunFixedMainLoop, Last);
        out
    }

    /// Is this run condition only a coarse phase check, true on every frame of the phase it names?
    /// A system behind nothing else still runs on every in-world frame.
    fn is_phase_condition(name: &str) -> bool {
        [
            "in_state<",
            "resource_exists<",
            "ingame_ui_up",
            "world_is_live",
            "world_audio_live",
        ]
        .iter()
        .any(|phase| name.contains(phase))
    }

    /// One schedule's systems as the frame floor counts them: every system, then those that run on
    /// every in-world frame, meaning no run condition beyond a coarse phase check on it or its sets.
    fn frame_floor(census: &Census) -> (usize, usize) {
        let mut systems = 0;
        let mut every_frame = 0;
        for info in census.systems.values() {
            if is_sync_point(&info.name) {
                continue;
            }
            systems += 1;
            if info.conditions.iter().all(|c| is_phase_condition(c)) {
                every_frame += 1;
            }
        }
        (systems, every_frame)
    }

    /// The frame floor (#543): what the main world schedules every in-world frame, per schedule.
    /// Each system costs its dispatch and parameter fetch even with nothing to do, about a
    /// microsecond apiece, so the count is a frame-time cost in its own right. `every_frame` is the
    /// number that matters: a system with a real trigger in its run condition skips on quiet frames.
    // The stock CVar frame limiter adds its change observer to `Update` (four dispatch entries
    // in Bevy's observer graph) and its mandatory once-per-frame deadline sleeper to `Last`.
    // Both are intentional: the observer reacts only to CVar changes, while the limiter must run
    // every frame to enforce the reference client's sleep-based cap.
    const FRAME_FLOOR: &[(&str, usize, usize)] = &[
        // Counts `gate_doodad_anim`, every frame: a doodad's animation stops while it is not drawn.
        // Counts the five raise steps between the UI phases and the nine chained after holders in
        // turn outside them (the zone feed's and the by-name asks' among them), each run only while
        // raises wait.
        // Counts the four destructible-building systems, each gated on its component.
        // Counts `run_object_effects`, every frame: a live loop is re-armed per frame, as the
        // reference updates each unit's playing effects (`0x6f39b0`).
        ("Update", 663, 637),
        // Counts `apply_host_sequence` (ship state -> props), gated on `Changed<HostSequence>`.
        // Counts `spin_wheels` (the wheel spin), gated on any unit with wheels.
        ("PostUpdate", 184, 142),
        ("PreUpdate", 60, 60),
        ("First", 11, 8),
        ("RunFixedMainLoop", 7, 7),
        // Counts the raise step after the `RestartGx` drain, run only while raises wait.
        ("Last", 33, 27),
    ];
    /// How far a count may sit under its ceiling before the ceiling must come down with it.
    const FRAME_FLOOR_SLACK: usize = 8;

    /// Whether the frame floor fails or only warns. Off while #1245 moves the verbs onto the live
    /// view: its pieces add and fold systems in parallel, each edits these ceilings, and the count
    /// differs by platform (`CursorPlugin` registers one more `Update` system off macOS). #1333
    /// turns it back on with the `Update` ambiguity ratchet once the epic lands.
    const FRAME_FLOOR_ENFORCED: bool = false;

    /// The gate on the frame floor: a new per-frame system fails here until it has a real trigger
    /// in its run condition (`on_message`, `resource_changed`, a set gated on one) or replaces one.
    /// It only warns while [`FRAME_FLOOR_ENFORCED`] is off.
    #[test]
    fn the_frame_runs_no_more_systems_than_the_ceilings_say() {
        let mut app = headless_client();
        let censuses = frame_censuses(&mut app);
        if !type_names_available(&censuses[0].1) {
            eprintln!("skipped: this build carries no system names");
            return;
        }
        let dump = std::env::var_os("WOW_FRAME_FLOOR_DUMP").is_some();
        let mut failures = Vec::new();
        for ((name, census), (ceiling_name, systems_ceiling, every_ceiling)) in
            censuses.iter().zip(FRAME_FLOOR)
        {
            assert_eq!(
                name, ceiling_name,
                "FRAME_FLOOR lists the schedules in order"
            );
            let (systems, every_frame) = frame_floor(census);
            eprintln!(
                "{name}: {systems} systems (ceiling {systems_ceiling}), {every_frame} every frame \
                 (ceiling {every_ceiling})"
            );
            if dump {
                let mut rows: Vec<_> = census
                    .systems
                    .values()
                    .filter(|s| !is_sync_point(&s.name))
                    .map(|s| format!("  {name} {} [{}]", s.name, s.conditions.join(", ")))
                    .collect();
                rows.sort();
                rows.iter().for_each(|r| eprintln!("{r}"));
            }
            for (what, n, ceiling) in [
                ("systems", systems, *systems_ceiling),
                ("every-frame systems", every_frame, *every_ceiling),
            ] {
                if n > ceiling {
                    failures.push(format!(
                        "{name} has {n} {what}; the ceiling is {ceiling}. A system that runs every \
                         frame costs every frame whether or not it has work: give it a run \
                         condition on what it reacts to (`on_message`, `resource_changed`, a gated \
                         set), fold it into a system that already runs, or raise the ceiling here \
                         with the measured reason. `WOW_FRAME_FLOOR_DUMP=1` lists them."
                    ));
                } else if n + FRAME_FLOOR_SLACK < ceiling {
                    failures.push(format!(
                        "{name} has {n} {what} and the ceiling still says {ceiling}. Lower the \
                         ceiling to {n} so it keeps ratcheting."
                    ));
                }
            }
        }
        if FRAME_FLOOR_ENFORCED {
            assert!(failures.is_empty(), "{}", failures.join("\n"));
        }
        for message in failures {
            eprintln!("warning (not enforced, #1333): {message}");
        }
    }

    /// The `ApplyDeferred` the build inserts between a system with commands and its dependents.
    fn is_sync_point(name: &str) -> bool {
        name == "bevy_ecs::apply_deferred"
    }

    /// How parallel could `Update` be? A greedy list schedule with unlimited threads: each wave
    /// takes every ready system that shares no undeclared conflict with one already in it, and
    /// non-`Send` systems are pairwise exclusive. Returns `(waves, critical_path)`: the frame's
    /// serial depth, and its floor, the longest declared chain.
    fn waves(
        c: &Census,
        keep_conflict: impl Fn(&[ComponentId]) -> bool,
        non_send: &[SystemKey],
    ) -> (usize, usize) {
        use std::collections::{HashMap, HashSet};
        // The build-inserted sync points are left out; their count is reported beside the waves.
        let mut order: Vec<SystemKey> = c
            .systems
            .iter()
            .filter(|(_, s)| !is_sync_point(&s.name))
            .map(|(k, _)| *k)
            .collect();
        order.sort_by(|a, b| c.name(*a).cmp(c.name(*b)));
        let mut preds: HashMap<SystemKey, Vec<SystemKey>> = HashMap::new();
        for (a, b) in &c.dependencies {
            preds.entry(*b).or_default().push(*a);
        }
        let mut exclusive: HashMap<SystemKey, HashSet<SystemKey>> = HashMap::new();
        for (a, b, what) in &c.conflicts {
            if keep_conflict(what) {
                exclusive.entry(*a).or_default().insert(*b);
                exclusive.entry(*b).or_default().insert(*a);
            }
        }
        for (i, a) in non_send.iter().enumerate() {
            for b in &non_send[i + 1..] {
                exclusive.entry(*a).or_default().insert(*b);
                exclusive.entry(*b).or_default().insert(*a);
            }
        }
        let mut done: HashSet<SystemKey> = HashSet::new();
        let mut waves = 0;
        while done.len() < order.len() {
            let mut wave: Vec<SystemKey> = Vec::new();
            for k in &order {
                if done.contains(k) {
                    continue;
                }
                let ready = preds
                    .get(k)
                    .is_none_or(|p| p.iter().all(|x| done.contains(x)));
                if !ready {
                    continue;
                }
                let clash = exclusive
                    .get(k)
                    .is_some_and(|ex| wave.iter().any(|w| ex.contains(w)));
                if !clash {
                    wave.push(*k);
                }
            }
            assert!(
                !wave.is_empty(),
                "no system is ready — the dependency graph has a cycle"
            );
            done.extend(wave.iter().copied());
            waves += 1;
        }
        // The longest declared chain, by depth over the dependency DAG.
        let mut depth: HashMap<SystemKey, usize> = HashMap::new();
        fn depth_of(
            k: SystemKey,
            preds: &HashMap<SystemKey, Vec<SystemKey>>,
            depth: &mut HashMap<SystemKey, usize>,
        ) -> usize {
            if let Some(d) = depth.get(&k) {
                return *d;
            }
            let d = 1 + preds
                .get(&k)
                .map(|p| {
                    p.iter()
                        .map(|x| depth_of(*x, preds, depth))
                        .max()
                        .unwrap_or(0)
                })
                .unwrap_or(0);
            depth.insert(k, d);
            d
        }
        let critical = order
            .iter()
            .map(|k| depth_of(*k, &preds, &mut depth))
            .max()
            .unwrap_or(0);
        (waves, critical)
    }

    /// An instrument, not a gate: prints `Update`'s serial depth as-is and with the VM, then
    /// the audio layer too, made `Send`-owned. Asserts nothing; run it by hand.
    #[test]
    #[ignore = "instrument: run by hand (the executor census) — cargo test -p benilla-app --lib concurrency_census -- --ignored --nocapture"]
    fn concurrency_census() {
        let mut app = headless_client();
        let c = census(&mut app, Update, SyncPoints::Built);
        let holds = |k: SystemKey, pick: &dyn Fn(ComponentId) -> bool| {
            c.conflicts
                .iter()
                .any(|(a, b, w)| (*a == k || *b == k) && w.iter().any(|id| pick(*id)))
        };
        let vm: Vec<SystemKey> = c
            .non_send
            .iter()
            .copied()
            .filter(|k| c.holds_vm.contains(k))
            .collect();
        let audio: Vec<SystemKey> = c
            .non_send
            .iter()
            .copied()
            .filter(|k| {
                holds(*k, &|id| {
                    c.classes.non_send.contains(&id) && Some(id) != c.classes.vm
                })
            })
            .collect();
        let other_non_send: Vec<SystemKey> = c
            .non_send
            .iter()
            .copied()
            .filter(|k| !vm.contains(k) && !audio.contains(k))
            .collect();
        let real = c
            .systems
            .values()
            .filter(|s| !is_sync_point(&s.name))
            .count();
        eprintln!(
            "Update: {real} systems; {} non-Send ({} touch the VM, {} the audio layer, {} neither); {} declared edges; {} ambiguous pairs",
            c.non_send.len() - c.non_send.iter().filter(|k| is_sync_point(c.name(**k))).count(), vm.len(), audio.len(), other_non_send.len() - c.non_send.iter().filter(|k| is_sync_point(c.name(**k))).count(), c.dependencies.len(), c.conflicts.len()
        );
        let sync_points = c
            .systems
            .values()
            .filter(|s| is_sync_point(&s.name))
            .count();
        let mut neither: Vec<&str> = other_non_send
            .iter()
            .map(|k| c.name(*k))
            .filter(|n| !is_sync_point(n))
            .collect();
        neither.sort_unstable();
        eprintln!(
            "  {sync_points} auto-inserted ApplyDeferred sync points (exclusive barriers); other non-Send: {}",
            neither.join(", ")
        );
        let (w0, cp) = waves(&c, |_| true, &c.non_send);
        eprintln!("  as-is:                 {w0} waves (critical path {cp})");
        let not_vm: Vec<SystemKey> = c
            .non_send
            .iter()
            .copied()
            .filter(|k| !vm.contains(k) || audio.contains(k))
            .collect();
        let (w1, _) = waves(&c, |w| !c.classes.vm_only(w), &not_vm);
        eprintln!("  VM Send-owned:         {w1} waves");
        let (w2, _) = waves(&c, |w| !c.classes.non_send_only(w), &other_non_send);
        eprintln!("  VM + audio Send-owned: {w2} waves");
        let (w3, _) = waves(&c, |_| false, &[]);
        eprintln!("  declared edges only:   {w3} waves (every conflict ordered, everything Send)");
    }

    /// Why a VM holder in `Update` ordered before the tick may stay out of
    /// [`crate::ui_script::UiFeed`], keyed by a suffix of the system's full name, with the
    /// reason.
    const OUTSIDE_THE_FEED_PHASE: &[(&str, &str)] = &[];

    /// The VM ticks once a frame (`extract::tick_script`, in `UiInput`): a press rides `UiPress`
    /// and a push the tick must see rides `UiFeed`, both chained after the net drain and before
    /// the tick; a drain of what it produced is in `UiDrain`, or `.after(UiInput)` when it follows
    /// the world update. Read off the built graph. Fails a holder with no path to or from the
    /// tick, one before the tick outside both phases and not argued in
    /// [`OUTSIDE_THE_FEED_PHASE`], a phase member the graph does not place between the drain and
    /// the tick, and a stale row.
    #[test]
    fn every_vm_holder_in_update_declares_its_side_of_the_tick() {
        let mut app = headless_client();
        let c = census(&mut app, Update, SyncPoints::Built);
        if !type_names_available(&c) {
            eprintln!(
                "skipped: this build carries no type names (bevy/debug rides with the dev feature)"
            );
            return;
        }
        let one = |suffix: &str| -> SystemKey {
            let mut hits = c.systems.iter().filter(|(_, s)| s.name.ends_with(suffix));
            match (hits.next(), hits.next()) {
                (Some((k, _)), None) => *k,
                _ => panic!("exactly one system named `…{suffix}` in Update"),
            }
        };
        let tick = one("::extract::tick_script");
        let drain = one("::net::apply::apply_net_updates");
        let mut succ: HashMap<SystemKey, Vec<SystemKey>> = HashMap::new();
        let mut pred: HashMap<SystemKey, Vec<SystemKey>> = HashMap::new();
        for (a, b) in &c.dependencies {
            succ.entry(*a).or_default().push(*b);
            pred.entry(*b).or_default().push(*a);
        }
        let reach = |start: SystemKey, edges: &HashMap<SystemKey, Vec<SystemKey>>| {
            let mut seen = HashSet::new();
            let mut stack = vec![start];
            while let Some(n) = stack.pop() {
                for m in edges.get(&n).into_iter().flatten() {
                    if seen.insert(*m) {
                        stack.push(*m);
                    }
                }
            }
            seen
        };
        let before_tick = reach(tick, &pred);
        let after_tick = reach(tick, &succ);
        let after_drain = reach(drain, &succ);
        let mut holders: Vec<SystemKey> = c.holds_vm.iter().copied().collect();
        holders.sort_by(|a, b| c.name(*a).cmp(c.name(*b)));
        let (mut press, mut feed, mut post, mut argued) = (0, 0, 0, 0);
        let mut offenders = Vec::new();
        let mut stale = Vec::new();
        for k in &holders {
            if *k == tick {
                continue;
            }
            let s = &c.systems[k];
            let phase = ["UiPress", "UiFeed", "UiSignals"]
                .into_iter()
                .find(|phase| s.sets.iter().any(|set| set == phase));
            let in_feed = phase.is_some();
            let row = OUTSIDE_THE_FEED_PHASE
                .iter()
                .find(|(suffix, _)| s.name.ends_with(suffix));
            if let Some(phase) = phase {
                if phase == "UiPress" {
                    press += 1;
                } else {
                    feed += 1;
                }
                if !(after_drain.contains(k) && before_tick.contains(k)) {
                    offenders.push(format!(
                        "{}: in `{phase}`, but the graph does not place it after the net drain and before the tick",
                        s.name
                    ));
                }
            } else if after_tick.contains(k) {
                post += 1;
            } else if before_tick.contains(k) {
                if row.is_some() {
                    argued += 1;
                    continue;
                }
                offenders.push(format!(
                    "{}: ordered before the tick but not in `UiFeed` — it may run before this frame's packets land; `.in_set(UiFeed)`",
                    s.name
                ));
            } else {
                offenders.push(format!(
                    "{}: no declared side of the tick — `.in_set(UiFeed)` for a push the tick must see this frame, `.in_set(UiDrain)` for a drain of what the tick produced",
                    s.name
                ));
            }
            if row.is_some() {
                stale.push(format!(
                    "{}: argued in OUTSIDE_THE_FEED_PHASE but the graph places it {} — drop the row",
                    s.name,
                    if in_feed {
                        "in the feed phase"
                    } else {
                        "after the tick"
                    }
                ));
            }
        }
        for (suffix, _) in OUTSIDE_THE_FEED_PHASE {
            if !holders.iter().any(|k| c.name(*k).ends_with(suffix)) {
                stale.push(format!(
                    "`…{suffix}` is not a VM holder in Update — drop its row"
                ));
            }
        }
        eprintln!(
            "VM holders in Update: {} — the tick, {press} in the press phase, {feed} in the feed phase, {post} after the tick, {argued} argued outside the phases",
            holders.len()
        );
        assert!(
            offenders.is_empty(),
            "these systems hold the VM in `Update` without declaring their side of the tick \
             (`UiPress` or `UiFeed` before it, or `.in_set(UiDrain)`):\n  {}",
            offenders.join("\n  ")
        );
        assert!(stale.is_empty(), "stale rows:\n  {}", stale.join("\n  "));
    }

    /// The UI chain's sets, in the frame order [`crate::ui_script`] declares.
    const UI_SETS: &[&str] = &[
        "UiPress",
        "UiFeed",
        "UiSignals",
        "UiInput",
        "UiDrain",
        "UiPaint",
    ];

    /// Holders in turn outside the feed phases whose raises wait for their phase's raise step
    /// rather than a step of their own (the one after `UiDrain`, before the world update), keyed
    /// by a suffix of the system's name, with the reason.
    #[rustfmt::skip]
    const PHASE_BATCHED: &[(&str, &str)] = &[
        ("::sound::ui::feed_drivers", "a feed in the drain phase: the device list, after the restart chain that writes it"),
        ("::ui_companion::feed_companion_booth", "a feed in the drain phase: the booth's model, which no later drain writes"),
        ("::ui_honor::feed_pvp_name_strings", "a feed in the drain phase: the rank names, which no later drain writes"),
        ("::ui_models::sync_tiles", "a feed in the drain phase: the model tiles' state, which no later drain writes"),
        ("::ui_quest::read_trivial_tracking", "a feed in the drain phase: the trivial-quest CVar, which no later drain writes"),
        ("::ui_world_map::feed_world_map", "a feed in the drain phase: the map's zone, which no later drain writes"),
        ("::ui_macro::note_dirty_macros", "a feed in the drain phase: the macro file's dirty mark, which no later drain writes"),
        ("::ui_script::glue_mgr::drive_glue_mgr", "the glue screen's driver: no in-world drain runs beside it"),
    ];

    /// The calendar's world entry reads the game clock (`0xd37f98`) where `feed_calendar` runs, not
    /// where the entry was queued; 12340's handler reads it at its step (`0x5c29c0`). Only the
    /// frame tick and the net drain's clock handlers write it (`0x76d740`), and both run before the
    /// entry is queued, so the two reads see one clock. Each packet carries its own read.
    #[test]
    fn no_clock_write_runs_between_the_calendar_entry_and_its_feed() {
        let mut app = headless_client();
        let c = census(&mut app, Update, SyncPoints::Declared);
        if !type_names_available(&c) {
            eprintln!(
                "skipped: this build carries no type names (bevy/debug rides with the dev feature)"
            );
            return;
        }
        let one = |suffix: &str| -> SystemKey {
            let mut hits = c.systems.iter().filter(|(_, s)| s.name.ends_with(suffix));
            match (hits.next(), hits.next()) {
                (Some((k, _)), None) => *k,
                _ => panic!("exactly one system named `…{suffix}` in Update"),
            }
        };
        let mut succ: HashMap<SystemKey, Vec<SystemKey>> = HashMap::new();
        for (a, b) in &c.dependencies {
            succ.entry(*a).or_default().push(*b);
        }
        let before = |a: SystemKey, b: SystemKey| {
            let mut seen = HashSet::new();
            let mut stack = vec![a];
            while let Some(n) = stack.pop() {
                for m in succ.get(&n).into_iter().flatten() {
                    if seen.insert(*m) {
                        stack.push(*m);
                    }
                }
            }
            seen.contains(&b)
        };
        let tick = one("::minimap::tick_game_clock");
        let drain = one("::net::apply::apply_net_updates");
        let entry = one("::ui_calendar::calendar_enter_world");
        let feed = one("::ui_calendar::feed_calendar");
        assert!(
            before(tick, entry),
            "the clock tick runs before the entry is queued"
        );
        assert!(
            before(drain, entry),
            "the clock handlers run before the entry is queued"
        );
        assert!(before(entry, feed), "the feed runs the entry it queued");
    }

    /// A press or a drain raises at its step in 12340 (`0x81b530` runs the listeners in the
    /// caller), so a holder in turn outside the feed phases has a raise step of its own chained
    /// right after it, and every system declared after the holder runs after that step: no
    /// listener reads a later system's write. Feeds (`UiFeed`, `UiSignals`) and the rows of
    /// [`PHASE_BATCHED`] fire at their phase's step.
    #[test]
    fn every_press_and_drain_holder_in_turn_fires_at_its_own_step() {
        let mut app = headless_client();
        let c = census(&mut app, Update, SyncPoints::Declared);
        if !type_names_available(&c) {
            eprintln!(
                "skipped: this build carries no type names (bevy/debug rides with the dev feature)"
            );
            return;
        }
        let mut succ: HashMap<SystemKey, Vec<SystemKey>> = HashMap::new();
        for (a, b) in &c.dependencies {
            succ.entry(*a).or_default().push(*b);
        }
        let reach = |start: SystemKey| {
            let mut seen = HashSet::new();
            let mut stack = vec![start];
            while let Some(n) = stack.pop() {
                for m in succ.get(&n).into_iter().flatten() {
                    if seen.insert(*m) {
                        stack.push(*m);
                    }
                }
            }
            seen
        };
        let steps: HashSet<SystemKey> = c
            .systems
            .iter()
            .filter(|(_, s)| s.name.contains("raises::fire_raises"))
            .map(|(k, _)| *k)
            .collect();
        let mut holders: Vec<SystemKey> = c.raises_in_turn.iter().copied().collect();
        holders.sort_by(|a, b| c.name(*a).cmp(c.name(*b)));
        let (mut own, mut feeds, mut batched) = (0, 0, 0);
        let mut offenders = Vec::new();
        for h in holders {
            let s = &c.systems[&h];
            if s.sets
                .iter()
                .any(|set| set == "UiFeed" || set == "UiSignals")
            {
                feeds += 1;
                continue;
            }
            if PHASE_BATCHED
                .iter()
                .any(|(suffix, _)| s.name.ends_with(suffix))
            {
                batched += 1;
                continue;
            }
            let after = reach(h);
            let direct: Vec<SystemKey> = succ
                .get(&h)
                .into_iter()
                .flatten()
                .copied()
                .filter(|k| steps.contains(k))
                .collect();
            let fires_first = |step: SystemKey| {
                let from_step = reach(step);
                after
                    .iter()
                    .filter(|x| **x != step && !from_step.contains(*x))
                    .map(|x| c.name(*x).to_string())
                    .collect::<Vec<_>>()
            };
            if direct.iter().any(|step| fires_first(*step).is_empty()) {
                own += 1;
                continue;
            }
            offenders.push(match direct.first() {
                None => format!(
                    "{}: no raise step of its own; chain `raises::then_fire` after it",
                    s.name
                ),
                Some(step) => format!(
                    "{}: its step does not precede {:?}",
                    s.name,
                    fires_first(*step)
                ),
            });
        }
        for (suffix, _) in PHASE_BATCHED {
            if !c
                .raises_in_turn
                .iter()
                .any(|k| c.name(*k).ends_with(suffix))
            {
                offenders.push(format!(
                    "`…{suffix}` no longer raises in turn: drop its row"
                ));
            }
        }
        eprintln!(
            "holders in turn: {own} with their own step, {feeds} feeds, {batched} phase-batched"
        );
        assert!(
            offenders.is_empty(),
            "{} holders in turn fire after a later system ran:\n{}",
            offenders.len(),
            offenders.join("\n")
        );
        assert!(
            own > 40,
            "the census found only {own} holders with their own step"
        );
    }

    /// Every raise step and every exclusive system of ours (a Lua runner) sits in a UI phase or
    /// between two, ordered against every system of the other phases and every other runner:
    /// what one fires or runs never interleaves with a UI system in an undeclared order. Each
    /// phase's own members stay unordered among themselves.
    #[test]
    fn every_raise_step_and_lua_runner_is_ordered_against_the_ui_chain() {
        let mut app = headless_client();
        let c = census(&mut app, Update, SyncPoints::Declared);
        if !type_names_available(&c) {
            eprintln!(
                "skipped: this build carries no type names (bevy/debug rides with the dev feature)"
            );
            return;
        }
        let mut succ: HashMap<SystemKey, Vec<SystemKey>> = HashMap::new();
        for (a, b) in &c.dependencies {
            succ.entry(*a).or_default().push(*b);
        }
        let reach = |start: SystemKey| {
            let mut seen = HashSet::new();
            let mut stack = vec![start];
            while let Some(n) = stack.pop() {
                for m in succ.get(&n).into_iter().flatten() {
                    if seen.insert(*m) {
                        stack.push(*m);
                    }
                }
            }
            seen
        };
        // A raise step, or an exclusive system of ours: it lends the `World` to Lua.
        let runners: Vec<SystemKey> = c
            .systems
            .iter()
            .filter(|(k, s)| {
                s.name.contains("raises::fire_raises")
                    || (c.exclusive.contains(*k) && s.name.starts_with("benilla_app::"))
            })
            .map(|(k, _)| *k)
            .collect();
        let ui: Vec<SystemKey> = c
            .systems
            .iter()
            .filter(|(_, s)| s.sets.iter().any(|set| UI_SETS.contains(&set.as_str())))
            .map(|(k, _)| *k)
            .collect();
        let after: HashMap<SystemKey, HashSet<SystemKey>> =
            runners.iter().chain(&ui).map(|k| (*k, reach(*k))).collect();
        let ordered = |a: SystemKey, b: SystemKey| after[&a].contains(&b) || after[&b].contains(&a);
        // Where a system sits: its UI set, else its other sets.
        let place = |k: SystemKey| {
            let sets = &c.systems[&k].sets;
            sets.iter()
                .find(|s| UI_SETS.contains(&s.as_str()))
                .or_else(|| sets.iter().find(|s| !s.starts_with("SystemTypeSet")))
                .cloned()
                .unwrap_or_default()
        };
        let phase = |k: SystemKey| {
            c.systems[&k]
                .sets
                .iter()
                .find(|s| UI_SETS.contains(&s.as_str()))
                .cloned()
        };
        // Two members of one phase run in its order-free middle, as the phase's other members do.
        let same_phase = |a: SystemKey, b: SystemKey| phase(a).is_some() && phase(a) == phase(b);
        let mut pairs = HashSet::new();
        let mut offenders = Vec::new();
        for &r in &runners {
            let loose: Vec<String> = runners
                .iter()
                .chain(&ui)
                .filter(|&&o| o != r && !same_phase(r, o) && !ordered(r, o))
                .map(|&o| {
                    pairs.insert(if r < o { (r, o) } else { (o, r) });
                    format!("{} [{}]", c.name(o), place(o))
                })
                .collect();
            if !loose.is_empty() {
                offenders.push(format!(
                    "{} [{}] against {}: {}",
                    c.name(r),
                    place(r),
                    loose.len(),
                    loose.join(", ")
                ));
            }
        }
        offenders.sort();
        eprintln!(
            "{} raise steps and Lua runners against {} UI-chain systems",
            runners.len(),
            ui.len()
        );
        assert!(
            offenders.is_empty(),
            "{} pairs run with the `World` lent in no declared order against a UI system; put \
             them in the UI chain's sets:\n{}",
            pairs.len(),
            offenders.join("\n")
        );
    }

    /// The consumer markers: a VM holder that does one of these to host state has spent
    /// something this frame that nothing can re-spend.
    #[rustfmt::skip]
    const CONSUMES: &[&str] = &[
        // Split so the fired-event walker reads no event name off this list.
        concat!("fire_event", "("),
        "edge_now(",
        "with_edge(",
        "lock_moved_now(",
        "mem::take(",
        ".drain(",
    ];

    /// Why an ungated one-shot consumer holding the VM loses nothing in the one-frame window
    /// where the wire is in world and the boot VM is still live and frameless.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Because {
        /// The consumed queue is filled only by Lua asking; a frameless VM asks for nothing.
        FilledByVm,
        /// Filled only by a server reply to a click in the interface, or (noted in the reason)
        /// another player's act on us, which meets the login burst only by coincidence.
        PlayerRoundTrip,
        /// The publication is driven by a `VmMemo` diff, so a new VM re-derives and re-fires it.
        MemoLatched,
        /// Documented at the line as intentional.
        Deliberate,
    }

    /// Every one-shot VM consumer not gated on `ingame_ui_up` (read off the schedule) and not a
    /// memo-diffed `fire_event`, keyed `(path under src/, fn)`, with the reason it is safe.
    const EXEMPT: &[(&str, &str, Because, &str)] = &[
        ("ui_chat/input/mod.rs", "drain_chat_input", Because::FilledByVm,
         "it takes only the VM's own queued verb asks and the lines typed or probed into it, which exist only once the interface runs"),
        ("bindings.rs", "sync_dispatch", Because::MemoLatched,
         "`seen_generation` is a `VmMemo`: a new VM reads `None`, rebuilds and re-fires UPDATE_BINDINGS"),
        ("screenshot.rs", "ask_for_captures", Because::FilledByVm,
         "`pending` holds only the VM's own `Screenshot()` asks, and the take spawns a capture, publishing nothing"),
        ("screenshot.rs", "report_captures", Because::FilledByVm,
         "the outcome chain starts with the VM's own `Screenshot()` call"),
        ("ui_duel.rs", "on_requested", Because::Deliberate,
         "runs in the challenge packet's handler turn, as 12340's handler fires `DUEL_REQUESTED` (`0x5cfd8b`); a packet before the interface loads has no listener in 12340 either"),
        ("ui_unit.rs", "target_set_tail", Because::Deliberate,
         "the selection setter's tail (`0x524f54`), run inside the script call that moved the selection"),
        ("net/handler_step_tests.rs", "both", Because::Deliberate,
         "a test's step that raises on both lists, run by `net::handlers::step` alone and never scheduled"),
        ("sound/ui.rs", "feed_drivers", Because::MemoLatched,
         "the device list rides a `VmMemo` seed, glue VM included, which a gate would starve; a `SOUND_DEVICE_UPDATE` taken before the interface is up is the reference's own drop, as the sound device-change handler signals only once the game UI is initialised"),
        ("tutorial.rs", "drain_tutorials", Because::FilledByVm,
         "`sends` exist only after Lua acknowledged, cleared or reset a flag, and go to the wire"),
        ("ui_chat.rs", "end_session_chat", Because::Deliberate,
         "the session end in `OnExit(InWorld)`: it empties the chat log and clears the game VM's windows, publishing nothing a VM waits for"),
        ("ui_chat/recruitment.rs", "signal_chat_windows", Because::Deliberate,
         "never scheduled: it ends the cascade or the mode setter inside its caller's step (a handler, the walk, a `SetCVar` call), as 12340 signals `UPDATE_CHAT_WINDOWS` there (`0x507db3`, `0x507df6`, `0x5082ab`)"),
        ("ui_gm_ticket.rs", "feed_gm_ticket", Because::MemoLatched,
         "`feed.vm: VmMemo<FedTicket>` counters restart per VM while `state.answers` keeps counting, so the latest answer is re-fired"),
        ("ui_inspect.rs", "feed_inspect", Because::MemoLatched,
         "the token is latched only by Lua's `NotifyInspect`, and the diffs ride a `VmMemo`"),
        ("ui_items/watch.rs", "lock_now", Because::FilledByVm,
         "not a system: the lock steps of the item drains here hand it the locks their VM queues filled"),
        ("ui_logout.rs", "feed_logout", Because::PlayerRoundTrip,
         "both packets answer the `CMSG_LOGOUT_REQUEST`/cancel the game menu sent"),
        ("ui_macro/mod.rs", "load_macros", Because::MemoLatched,
         "`MacroFiles.loaded` is a `VmMemo`, so a new session re-reads the files and re-fires UPDATE_MACROS; also `InWorldGated`"),
        ("ui_macro/mod.rs", "note_dirty_macros", Because::FilledByVm,
         "`take_macros_dirty` is raised only by the macro window's Lua"),
        ("ui_quest_log/progress.rs", "announce_notices", Because::Deliberate,
         "runs in the progress packet's handler turn, as 12340's handler shows its line (`0x6d82e9`); a packet before the interface loads has no listener in 12340 either"),
        ("ui_script/extract/mod.rs", "paint_extract", Because::Deliberate,
         "per-frame paint and cost state, not a queue; run by `paint_script`"),
        ("ui_script/glue_mgr.rs", "drive_glue_mgr", Because::Deliberate,
         "acts on the glue VM alone, which the lifecycle installs with its GlueXML loaded and seated, so there is no frameless window; its takes are the manager's own flags and outbox"),
    ];

    /// `ui_chat/feed.rs` → `ui_chat::feed`; `target/mod.rs` → `target`; `lib.rs` → ``.
    fn module_of(rel: &str) -> String {
        let no_ext = rel.trim_end_matches(".rs");
        let no_mod = no_ext.trim_end_matches("/mod");
        if no_mod == "lib" {
            String::new()
        } else {
            no_mod.replace('/', "::")
        }
    }

    /// A consumer (a system taking `NonSend[Mut]<UiScript>` whose body has a [`CONSUMES`]
    /// marker) passes if the schedule shows `ingame_ui_up` on it or a set above it, if it is a
    /// `fire_event` driven by a `VmMemo` parameter, or if [`EXEMPT`] argues it. Read off the
    /// schedule, where a gate on a set, a tuple or the member all look alike. A stale `EXEMPT`
    /// row fails too.
    #[test]
    fn every_one_shot_consumer_that_holds_the_vm_is_gated_or_argued() {
        use crate::test_support::{fn_items, rel_path, rust_files, src_dir};
        let mut consumers = Vec::new();
        for file in rust_files(&src_dir()) {
            let text = std::fs::read_to_string(&file).expect("readable source");
            if !text.contains("UiScript") && !text.contains("InTurn") {
                continue;
            }
            let rel = rel_path(&file);
            for f in fn_items(&text) {
                // A holder borrows the VM as a parameter, or is exclusive and lends the `World`.
                let lends = f.params.contains("&mut World")
                    && (f.body.contains("UiScript::share") || f.body.contains("safe_world::"));
                let holds_vm = f.params.contains("NonSendMut<UiScript>")
                    || f.params.contains("NonSend<UiScript>")
                    || f.params.contains("ui_script::InTurn")
                    || lends;
                if !holds_vm || !CONSUMES.iter().any(|m| f.body.contains(m)) {
                    continue;
                }
                let takes = f.body.contains("mem::take(") || f.body.contains(".drain(");
                // An exclusive holder's memo sits in its `SystemState`'s parameter struct.
                let state_memo = f
                    .params
                    .split("SystemState<")
                    .nth(1)
                    .and_then(|rest| rest.split(['>', '<', ',']).next())
                    .and_then(|ty| text.split(&format!("struct {}<", ty.trim())).nth(1))
                    .and_then(|body| {
                        body.split(
                            "
}",
                        )
                        .next()
                    })
                    .is_some_and(|body| body.contains("VmMemo<"));
                let memo = f.params.contains("VmMemo<") || state_memo;
                consumers.push((rel.clone(), f.name.to_string(), takes, memo));
            }
        }
        let mut app = headless_client();
        let update = census(&mut app, Update, SyncPoints::Built);
        if !type_names_available(&update) {
            eprintln!(
                "skipped: this build carries no type names (bevy/debug rides with the dev feature)"
            );
            return;
        }
        let post = census(&mut app, PostUpdate, SyncPoints::Built);
        let by_name: HashMap<&str, &SystemInfo> = update
            .systems
            .values()
            .chain(post.systems.values())
            .map(|s| (s.name.as_str(), s))
            .collect();
        let mut gated = 0;
        let mut latched = 0;
        let mut argued = 0;
        let mut offenders = Vec::new();
        let mut stale: Vec<String> = Vec::new();
        consumers.sort();
        for (rel, name, takes, memo) in &consumers {
            let module = module_of(rel);
            let full = if module.is_empty() {
                format!("benilla_app::{name}")
            } else {
                format!("benilla_app::{module}::{name}")
            };
            let info = by_name.get(full.as_str()).copied().or_else(|| {
                let suffix = format!("::{name}");
                let mut hits = by_name.iter().filter(|(k, _)| k.ends_with(&suffix));
                match (hits.next(), hits.next()) {
                    (Some((_, v)), None) => Some(*v),
                    _ => None,
                }
            });
            let exempt = EXEMPT.iter().find(|(p, f, _, _)| p == rel && f == name);
            let is_gated =
                info.is_some_and(|i| i.conditions.iter().any(|c| c.ends_with("::ingame_ui_up")));
            if is_gated {
                gated += 1;
                if exempt.is_some() {
                    stale.push(format!(
                        "{rel}: `{name}` is gated on `ingame_ui_up` now — drop its EXEMPT row"
                    ));
                }
            } else if !*takes && *memo {
                latched += 1;
                if exempt.is_some() {
                    stale.push(format!(
                        "{rel}: `{name}` is a memo-diffed fire_event — drop its EXEMPT row"
                    ));
                }
            } else if exempt.is_some() {
                argued += 1;
            } else {
                // Name its sets: the fix is usually a gate on one of them.
                let where_ = match info {
                    None => " (not found in Update/PostUpdate)".to_string(),
                    Some(i) => {
                        let named: Vec<&str> = i
                            .sets
                            .iter()
                            .filter(|s| !s.starts_with("SystemTypeSet"))
                            .map(String::as_str)
                            .collect();
                        format!(" (sets: {})", named.join(", "))
                    }
                };
                offenders.push(format!("{rel}: `{name}`{where_}"));
            }
        }
        for (p, f, _, _) in EXEMPT {
            if !consumers
                .iter()
                .any(|(rel, name, _, _)| rel == p && name == f)
            {
                stale.push(format!(
                    "{p}: `{f}` is not a one-shot consumer holding the VM — drop its EXEMPT row"
                ));
            }
        }
        eprintln!(
            "one-shot consumers holding the VM: {} — {gated} gated on ingame_ui_up, {latched} memo-latched, {argued} argued in EXEMPT",
            consumers.len()
        );
        assert!(
            offenders.is_empty(),
            "these systems hold the VM and consume a one-shot with nothing gating them on the \
             interface being up — in the one frame before it is, they publish to a VM with no \
             frames and the edge is lost. Gate them (`.run_if(ingame_ui_up)`, on the system \
             or its set), or add them to `EXEMPT` with the reason they cannot be filled before \
             the interface exists:\n  {}",
            offenders.join("\n  ")
        );
        assert!(
            stale.is_empty(),
            "stale EXEMPT rows:\n  {}",
            stale.join("\n  ")
        );
    }
}
