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

use crate::frames::achievement::UiAchievementPlugin;
use crate::frames::action::UiActionPlugin;
use crate::frames::auction::UiAuctionPlugin;
use crate::frames::bank::UiBankPlugin;
use crate::frames::battlefield::BattlefieldPlugin;
use crate::frames::battlefield_positions::BattlefieldPositionsPlugin;
use crate::frames::battlefield_score::BattlefieldScorePlugin;
use crate::frames::binder::UiBinderPlugin;
use crate::frames::calendar::UiCalendarPlugin;
use crate::frames::cast::UiCastPlugin;
use crate::frames::char::UiCharPlugin;
use crate::frames::chat::UiChatPlugin;
use crate::frames::currency::UiCurrencyPlugin;
use crate::frames::dialog_verbs::UiDialogVerbsPlugin;
use crate::frames::duel::UiDuelPlugin;
use crate::frames::focus::UiFocusPlugin;
use crate::frames::glyph::UiGlyphPlugin;
use crate::frames::gm_ticket::UiGmTicketPlugin;
use crate::frames::gossip::UiGossipPlugin;
use crate::frames::guild::UiGuildPlugin;
use crate::frames::guild_bank::UiGuildBankPlugin;
use crate::frames::instance::UiInstancePlugin;
use crate::frames::item_text::UiItemTextPlugin;
use crate::frames::items::UiItemsPlugin;
use crate::frames::logout::UiLogoutPlugin;
use crate::frames::loot::UiLootPlugin;
use crate::frames::loot_roll::UiLootRollPlugin;
use crate::frames::mail::UiMailPlugin;
use crate::frames::merchant::UiMerchantPlugin;
use crate::frames::mirror::UiMirrorPlugin;
use crate::frames::party::UiPartyPlugin;
use crate::frames::pet::UiPetPlugin;
use crate::frames::pet_doll::UiPetDollPlugin;
use crate::frames::petition::UiPetitionPlugin;
use crate::frames::quest::UiQuestPlugin;
use crate::frames::quest_log::UiQuestLogPlugin;
use crate::frames::quest_share::QuestSharePlugin;
use crate::frames::quest_watch::UiQuestWatchPlugin;
use crate::frames::social::UiSocialPlugin;
use crate::frames::socket::UiSocketPlugin;
use crate::frames::spellbook::UiSpellbookPlugin;
use crate::frames::stable::UiStablePlugin;
use crate::frames::summon::UiSummonPlugin;
use crate::frames::tabard::TabardUiPlugin;
use crate::frames::talent::UiTalentPlugin;
use crate::frames::talent_wipe::UiTalentWipePlugin;
use crate::frames::taxi::UiTaxiPlugin;
use crate::frames::title::UiTitlePlugin;
use crate::frames::tooltip::UiTooltipPlugin;
use crate::frames::totem::UiTotemPlugin;
use crate::frames::trade::UiTradePlugin;
use crate::frames::tradeskill::UiTradeSkillPlugin;
use crate::frames::trainer::UiTrainerPlugin;
use crate::frames::tutorial::TutorialPlugin;
use crate::frames::unit::UiUnitPlugin;
use crate::game_world::cinematic::CinematicPlugin;
use crate::game_world::transport::TransportPlugin;
use crate::net::NetPlugin;
use crate::player::camera_shake::CameraShakePlugin;
use crate::player::PlayerPlugin;
use crate::runtime::chr_classes::ChrClassesPlugin;
use crate::sound::SoundPlugin;
use crate::target::TargetPlugin;
use crate::ui_host::cursor::CursorPlugin;
use crate::ui_host::layout::UiLayoutPlugin;
use crate::ui_host::loading_screen::LoadingScreenPlugin;
use crate::ui_host::pass::PlayerUiPlugin;
use crate::ui_host::portrait::PortraitPlugin;
use crate::ui_host::saved::UiSavedPlugin;
use crate::ui_host::script::UiScriptPlugin;
use crate::ui_host::text::UiTextPlugin;
use crate::ui_host::textinput::TextInputPlugin;
use crate::ui_host::world_backdrop::WorldBackdropPlugin;
use crate::units::blob_shadow::BlobShadowPlugin;
use crate::units::bowstring::BowstringPlugin;
use crate::units::creature_anim::CreatureAnimPlugin;
use crate::units::entities::EntitiesPlugin;
use crate::units::fishing_line::FishingLinePlugin;
use crate::units::footprints::FootprintsPlugin;
use crate::units::quest_markers::QuestMarkersPlugin;

/// The game, as one plugin group. The two fields are the two plugins `run()` parameterises.
pub(crate) struct GamePlugins {
    /// [`NetPlugin::connect`]: `false` in capture mode, where no IO thread runs, so captures are
    /// deterministic whether or not a server is up.
    pub(crate) connect: bool,
    /// [`crate::glue::char_select::CharSelectPlugin::start`]: the screen this session opens on.
    pub(crate) start: benilla_session::char_select::ClientState,
}

impl PluginGroup for GamePlugins {
    fn build(self) -> PluginGroupBuilder {
        PluginGroupBuilder::start::<Self>()
            // The frame's loop order, which every other plugin's systems take their slot in.
            .add(crate::game_loop::GameLoopPlugin)
            // The game's own WGSL, compiled in, before anything that could ask for one.
            .add(crate::ui_host::shaders::plugin)
            .add(BowstringPlugin)
            .add(crate::units::weapon_trail::WeaponTrailPlugin)
            .add(FishingLinePlugin)
            .add(QuestMarkersPlugin)
            .add(crate::runtime::pipe_warm::plugin)
            .add(EntitiesPlugin)
            // The combat log, ahead of the animation layer, whose two shared kinds run second.
            .add(crate::spell::combat_log::CombatLogPlugin)
            .add(CreatureAnimPlugin)
            // The blob shadow, sized from the Stand box (`playableAnimationLookup[0]`, fixed per
            // model), never the playing sequence.
            .add(BlobShadowPlugin)
            .add(CameraShakePlugin)
            .add(FootprintsPlugin)
            .add(crate::units::footstep_spray::plugin)
            .add(crate::units::unit_liquid::plugin)
            .add(crate::game_world::go_difficulty::plugin)
            .add(crate::units::scene_keys::plugin)
            .add(PlayerPlugin)
            .add(crate::ui_host::screen_fade::ScreenFadePlugin)
            // After PlayerPlugin, whose `control` it overrides in the same stage.
            .add(CinematicPlugin)
            .add(CursorPlugin)
            .add(NetPlugin {
                connect: self.connect,
            })
            .add(crate::player::death::DeathPlugin)
            .add(crate::frames::notices::NoticesPlugin)
            .add(crate::game_world::movie::MoviePlugin)
            .add(crate::frames::movie::MoviePlayerPlugin)
            .add(crate::glue::char_select::CharSelectPlugin { start: self.start })
            .add(crate::glue::login::LoginPlugin)
            .add(benilla_session::realm_select::RealmSelectPlugin)
            .add(SoundPlugin)
            .add(TargetPlugin)
            .add(TransportPlugin)
            .add(LoadingScreenPlugin)
            // The player-UI quad pass; `$WOW_UI_DEMO=1` seeds a proof scene.
            .add(PlayerUiPlugin)
            // After the UI pass: it points that plugin's camera at the world camera.
            .add(WorldBackdropPlugin)
            .add(crate::frames::minimap::MinimapPlugin)
            .add(crate::ui_host::models::UiModelsPlugin)
            .add(crate::game_world::area::AreaPlugin)
            .add(crate::game_world::area_poi::AreaPoiPlugin)
            .add(crate::frames::world_state::WorldStateUiPlugin)
            .add(crate::game_world::area_trigger::AreaTriggerPlugin)
            .add(crate::game_world::facet_objects::FacetObjectsPlugin)
            .add(crate::frames::world_map::WorldMapUiPlugin)
            .add(crate::game_world::poi_marker::PoiMarkerPlugin)
            .add(UiTextPlugin)
            // Ahead of the portrait booth and the interaction face-me, which both read it.
            .add(crate::frames::session::UiSessionPlugin)
            .add(PortraitPlugin)
            .add(crate::frames::portraits::plugin)
            .add(TextInputPlugin)
            .add(UiScriptPlugin)
            // The Lua functions the host hangs on its VM, and the loads that fill it.
            .add(crate::frames::lua_api::plugin)
            .add(crate::frames::lifecycle::plugin)
            .add(crate::glue::glue_mgr::plugin)
            .add(crate::game_start::plugin)
            // Before CvarPlugin, so the resource exists when `load_config` applies the saved value.
            .add(crate::runtime::video::VideoPlugin)
            // A CVar knob too, so before CvarPlugin for the same reason.
            .add(crate::glue::realmlist::RealmlistPlugin)
            .add(crate::runtime::client_logs::ClientLogsPlugin)
            .add(crate::runtime::fps_limit::FpsLimitPlugin)
            .add(crate::runtime::cvars::CvarPlugin)
            .add(crate::runtime::console::ConsolePlugin)
            .add(crate::runtime::bindings::BindingsPlugin)
            .add(UiUnitPlugin)
            .add(UiPartyPlugin)
            // After the party plugin, so its group-list handler reads the list the party applied.
            .add(crate::frames::lfg::UiLfgPlugin)
            .add(UiDuelPlugin)
            .add(UiFocusPlugin)
            .add(UiBinderPlugin)
            .add(UiDialogVerbsPlugin)
            .add(BattlefieldScorePlugin)
            .add(BattlefieldPlugin)
            .add(crate::frames::arena::UiArenaPlugin)
            .add(BattlefieldPositionsPlugin)
            .add(crate::ui_host::game_tip::GameTipPlugin)
            .add(crate::ui_host::text_filter::TextFilterPlugin)
            .add(TutorialPlugin)
            .add(crate::spell::swing_refusal::SwingRefusalPlugin)
            .add(crate::spell::auto_combat::AutoCombatPlugin)
            .add(UiSummonPlugin)
            .add(UiGmTicketPlugin)
            .add(UiInstancePlugin)
            .add(crate::frames::transfer::UiTransferPlugin)
            .add(UiLogoutPlugin)
            .add(UiSocialPlugin)
            // After the social session, whose FriendsFrame and ignore list it uses.
            .add(UiGuildPlugin)
            // After the guild session, whose error channel its refusals ride.
            .add(UiPetitionPlugin)
            .add(UiTooltipPlugin)
            .add(UiCharPlugin)
            .add(crate::frames::reputation::UiReputationPlugin)
            .add(crate::frames::inspect::InspectUiPlugin)
            // After the inspect feed, whose target it asks about.
            .add(crate::frames::honor::UiHonorPlugin)
            .add(crate::frames::arena_team::UiArenaTeamPlugin)
            .add(crate::frames::dressup::DressUpUiPlugin)
            .add(UiActionPlugin)
            // The cast lifecycle; after UiActionPlugin, whose feeds and cast ladder read it.
            .add(crate::spell::SpellPlugin)
            // After NetPlugin and SpellPlugin: the GameObject state legs run on a packet behind the
            // object layer's merge, whose edges they read, and the spell go's own handler.
            .add(crate::game_world::go_anim::plugin)
            // The aura feed every aura reader reads.
            .add(crate::units::unit_auras::UnitAurasPlugin)
            // After UiActionPlugin, whose `Spells` and `send_spell_cast` it shares.
            .add(UiSpellbookPlugin)
            // After UiSpellbookPlugin: a macro's spell resolves against the book it pushes.
            .add(crate::frames::macros::UiMacroPlugin)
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
            .add(crate::frames::companion::UiCompanionPlugin)
            // The totem slots; after UiActionPlugin, whose `Spells` names each totem's icon.
            .add(UiTotemPlugin)
            // The threat lists; after UiUnitPlugin, whose feed sets it runs in.
            .add(crate::frames::threat::UiThreatPlugin)
            // Vehicles; after the net plugin, whose object handlers spawn the unit it reads.
            .add(crate::units::vehicle::VehiclePlugin)
            // The rune table; after UiActionPlugin, whose `Spells` names each rune spell's power.
            .add(crate::frames::rune::UiRunePlugin)
            // After UiActionPlugin, whose `Spells` and cooldown clock it shares.
            .add(UiPetPlugin)
            .add(ChrClassesPlugin)
            .add(UiPetDollPlugin)
            .add(UiCastPlugin)
            .add(UiMirrorPlugin)
            .add(UiCalendarPlugin)
            .add(crate::units::combat_text::CombatTextPlugin)
            .add(crate::units::nameplates::NameplatesPlugin)
            .add(crate::units::raid_marks::RaidMarksPlugin)
            .add(crate::units::vplates::VPlatesPlugin)
            .add(crate::units::chat_bubble::ChatBubblePlugin)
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
            .add(crate::runtime::wdb::WdbPlugin)
            .add(crate::net::warden::WardenPlugin)
            .add(crate::ui_host::warden::UiWardenPlugin)
            .add(crate::runtime::account_data::AccountDataPlugin)
            .add(UiStablePlugin)
            .add(TabardUiPlugin)
            .add(crate::frames::barber::BarberUiPlugin)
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
            .add(crate::runtime::screenshot::ScreenshotPlugin)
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
        headless_client_with(|_| {})
    }

    /// [`headless_client`] with `extra` plugins added between the engine and the game, where
    /// `main` adds the instruments.
    pub(crate) fn headless_client_with(extra: impl FnOnce(&mut App)) -> App {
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
        app.add_plugins(benilla_scene::ScenePlugins);
        extra(&mut app);
        app.add_plugins(GamePlugins {
            connect: false,
            start: benilla_session::char_select::ClientState::Login,
        });
        // The two asset types the real app's loaders register that the movement update of other
        // units reads (the surface under a unit); nothing loads into them here.
        app.init_asset::<benilla_assets::WmoModel>()
            .init_asset::<benilla_assets::AdtTile>();
        app.finish();
        app.cleanup();
        // Both frame schedules' systems initialized, so a resource either touches is registered
        // for the class table whichever schedule a census reads.
        for label in [Update.intern(), PostUpdate.intern()] {
            app.world_mut().schedule_scope(label, |world, schedule| {
                schedule.graph_mut().systems.initialize(world);
            });
        }
        app
    }

    /// One system as the schedule graph knows it: its name, every set it is under
    /// (transitively), and every run condition on it or on one of those sets, by name.
    #[derive(Debug, Clone)]
    pub(crate) struct SystemInfo {
        pub name: String,
        pub sets: Vec<String>,
        pub conditions: Vec<String>,
        /// Its loop slot (`game_loop`'s census name), if it sits in one.
        pub slot: Option<&'static str>,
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
            let slot_of_set: HashMap<NodeId, &'static str> = crate::game_loop::tests::slots()
                .into_iter()
                .filter_map(|(name, set)| {
                    graph
                        .system_sets
                        .get_key(set)
                        .map(|k| (NodeId::Set(k), name))
                })
                .collect();
            let mut systems = HashMap::new();
            let mut holds_vm = HashSet::new();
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
                }
                let mut sets = Vec::new();
                let mut conditions: Vec<String> = conds
                    .iter()
                    .map(|c| c.condition.name().to_string())
                    .collect();
                let mut slot = None;
                let mut stack = vec![NodeId::System(key)];
                while let Some(node) = stack.pop() {
                    if let Some(s) = slot_of_set.get(&node) {
                        slot = Some(*s);
                    }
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
                        slot,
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
            // A set with no member stands for its neighbours, as the build collapses it
            // (`Dag::flatten`): an order through an empty slot still orders both sides.
            let dep = graph.dependency().graph();
            let through = |node: NodeId, dir: Direction| -> Vec<SystemKey> {
                let mut out = Vec::new();
                let mut stack = vec![node];
                let mut seen = HashSet::new();
                while let Some(n) = stack.pop() {
                    if !seen.insert(n) {
                        continue;
                    }
                    let m = members(n);
                    if m.is_empty() {
                        stack.extend(dep.neighbors_directed(n, dir));
                    } else {
                        out.extend(m);
                    }
                }
                out
            };
            let mut dependencies = Vec::new();
            for (a, b) in dep.all_edges() {
                for x in through(a, Direction::Incoming) {
                    for y in through(b, Direction::Outgoing) {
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
                    slot: None,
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

    /// The glue booth has one feeder, the stock screens' glue VM through its scene feed.
    #[test]
    fn the_glue_preview_has_one_feeder() {
        let mut app = headless_client();
        let writers = resource_writers::<crate::ui_host::portrait::GluePreview>(&mut app, Update);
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
            .collect();
        assert_eq!(
            names,
            ["benilla_app::glue::glue_scene::feed_stock_glue_preview"],
            "the stock screens' one feeder"
        );
    }

    /// Every kit play's node writer runs before the dress resolve, so a CharProc 17 item swap
    /// dresses the frame its kit plays, a missile's targeting kit too (`0x702906`).
    #[test]
    fn every_kit_node_writer_runs_before_the_dress_resolve() {
        let mut app = headless_client();
        let writers = resource_writers::<
            bevy::ecs::message::Messages<crate::spell::aura_visual::AuraProc>,
        >(&mut app, Update);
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
    /// - An append-only sink (`ChatLog`):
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
            (
                "StableOpen",
                TypeId::of::<crate::frames::stable::StableOpen>,
            ),
            ("Cooldowns", TypeId::of::<crate::spell::Cooldowns>),
            ("PetBar", TypeId::of::<crate::frames::pet::PetBar>),
            // What every loan owns besides the pet's words: the bar's slots and their usable
            // bytes, and the player's cast state, which the verbs write inside their call.
            (
                "ActionSlots",
                TypeId::of::<crate::frames::action::ActionSlots>,
            ),
            (
                "UsableCaches",
                TypeId::of::<crate::frames::action::usable_cache::UsableCaches>,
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
            ("UnitCasts", TypeId::of::<crate::frames::cast::UnitCasts>),
            // `DestroyTotem` clears a slot through the lent view.
            ("Totems", TypeId::of::<crate::frames::totem::Totems>),
            // The loan's slots a system owns by its `Owns`, as `Cooldowns`.
            ("Selection", TypeId::of::<crate::target::Selection>),
            (
                "PlayerPlace",
                TypeId::of::<crate::game_world::area::PlayerPlace>,
            ),
            (
                "TradeSkillOpen",
                TypeId::of::<crate::frames::tradeskill::TradeSkillOpen>,
            ),
            (
                "MacroBoundSpells",
                TypeId::of::<crate::frames::macros::MacroBoundSpells>,
            ),
            (
                "PlayerActions",
                TypeId::of::<crate::frames::action::PlayerActions>,
            ),
            // The item locks and charter records a bag slot reads at the call.
            (
                "PendingItemOps",
                TypeId::of::<crate::items::pending_item_ops::PendingItemOps>,
            ),
            // The charter windows, which their verbs read and write at the call.
            (
                "PetitionState",
                TypeId::of::<crate::frames::petition::PetitionState>,
            ),
            (
                "GuildRegistrarState",
                TypeId::of::<crate::frames::petition::GuildRegistrarState>,
            ),
            (
                "PetitionVendorState",
                TypeId::of::<crate::frames::petition::PetitionVendorState>,
            ),
            // The NPC service windows and the one interact target, which their verbs read and write at the call.
            (
                "GossipState",
                TypeId::of::<crate::frames::gossip::GossipState>,
            ),
            (
                "MerchantOpen",
                TypeId::of::<crate::frames::merchant::MerchantOpen>,
            ),
            (
                "TrainerOpen",
                TypeId::of::<crate::frames::trainer::TrainerOpen>,
            ),
            ("TaxiState", TypeId::of::<crate::frames::taxi::TaxiState>),
            (
                "TabardOpen",
                TypeId::of::<crate::frames::tabard::TabardOpen>,
            ),
            (
                "TabardDesign",
                TypeId::of::<crate::frames::tabard::TabardDesign>,
            ),
            (
                "BarberShop",
                TypeId::of::<crate::frames::barber::BarberShop>,
            ),
            (
                "BarberBody",
                TypeId::of::<crate::frames::barber::BarberBody>,
            ),
            ("ItemText", TypeId::of::<crate::frames::item_text::ItemText>),
            (
                "InteractTarget",
                TypeId::of::<crate::frames::session::InteractTarget>,
            ),
        ];
        const CACHES: &[ClassRow] = &[
            ("NameCache", TypeId::of::<crate::units::names::NameCache>),
            (
                "GameObjectTemplates",
                TypeId::of::<crate::game_world::go_templates::GameObjectTemplates>,
            ),
            (
                "PageTexts",
                TypeId::of::<crate::frames::item_text::PageTexts>,
            ),
            ("WorldAssets", TypeId::of::<benilla_assets::WorldAssets>),
            ("Creatures", TypeId::of::<crate::units::entities::Creatures>),
            (
                "ItemDisplays",
                TypeId::of::<crate::units::entities::ItemDisplays>,
            ),
            // Glyphs rasterize on first use and a reset waits for the frame boundary, so the
            // order only places cells.
            (
                "UiFontAtlas",
                TypeId::of::<crate::ui_host::text::UiFontAtlas>,
            ),
        ];

        const SINKS: &[ClassRow] = &[
            ("ChatLog", TypeId::of::<crate::frames::chat::ChatLog>),
            // The cast send appends; the vehicle's aim drains it once, after the frame's casts.
            (
                "TrajectoryCasts",
                TypeId::of::<crate::units::vehicle::TrajectoryCasts>,
            ),
            // The effect families append draws; the queue sorts each by its anchor's view depth and rung.
            (
                "EffectQuads",
                TypeId::of::<benilla_world::particles::buffer::EffectQuads>,
            ),
            // Each art cache's sweep writes only its own slot's counts, so any order leaves one
            // table.
            (
                "ArtCensus",
                TypeId::of::<benilla_world::art_scope::ArtCensus>,
            ),
            // The stream's steps only add to its counters; the spike log reads the sums after them.
            (
                "StreamActivity",
                TypeId::of::<benilla_world::terrain_stream::StreamActivity>,
            ),
            // Exit requests append; the runner takes the first error, else success, in any order.
            (
                "AppExit",
                TypeId::of::<bevy::ecs::message::Messages<bevy::app::AppExit>>,
            ),
        ];
        const STREAMS: &[ClassRow] = &[
            ("SoundKits", TypeId::of::<crate::sound::SoundKits>),
            // The client's one `rand()` stream: the doodad host, the creature driver, the
            // GameObject arm and the portrait booth draw from it in frame order, as the
            // reference's lanes draw from one TLS cell; declaring an order would invent a
            // determinism the reference lacks. It removes no pair today: those lanes already
            // conflict on `Query<&mut AnimPlayer>`.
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

    /// `PostUpdate`'s actionable pairs on the declared graph, classed as `Update`'s are: every pair
    /// is ordered, by the paint's steps or by the build pass that places Bevy's own systems around
    /// the render.
    const POST_UPDATE_CEILING: usize = 0;
    /// The `PostUpdate` ratchet fails the test, never only warns.
    const POST_UPDATE_RATCHET_ENFORCED: bool = true;
    /// The actionable pairs in `Update`: conflicting access, no declared order, and nothing
    /// [`Classes`] explains, so the executor would order them however the graph falls. Read on the
    /// declared graph ([`SyncPoints::Declared`]) after the build passes; `WOW_AMBIGUITY_DUMP=1`
    /// prints every pair. None is left: every pair is ordered by 12340's loop, by its slot's steps,
    /// or, for Bevy's and its plugins' own systems, by `EngineAfterLoop`.
    const UPDATE_ACTIONABLE_CEILING: usize = 0;

    /// The `Update` ratchet fails the test, never only warns.
    const UPDATE_RATCHET_ENFORCED: bool = true;

    /// Fails when `n` passes the ceiling; with `enforced` off, prints the same message as a
    /// warning instead.
    fn ratchet(what: &str, n: usize, ceiling: usize, enforced: bool) {
        eprintln!("{what}: {n} ambiguous pairs (ceiling {ceiling})");
        let problem = if n > ceiling {
            Some(format!(
                "{n} ambiguous pairs in {what}; the ceiling is {ceiling}. A system runs in an \
                 undeclared order against something it shares state with. Order the pair as \
                 12340 runs it (`.after`, a set, a `chain`, its loop slot's step; an engine or \
                 plugin system by name in `game_loop`'s build pass), or explain it: a resource \
                 that commutes by construction belongs in `Classes`. `WOW_AMBIGUITY_DUMP=1` on \
                 this test lists the pairs."
            ))
        } else {
            None
        };
        match problem {
            Some(message) if enforced => panic!("{message}"),
            Some(message) => eprintln!("warning (not enforced): {message}"),
            None => {}
        }
    }

    /// The world update's steps and the layer update leave no pair undeclared, in `Update` and
    /// in `PostUpdate`'s world update and the render's scene, the engine's systems beside them
    /// included: every one is ordered by 12340's calls, filtered apart, or classed.
    #[test]
    fn the_world_update_and_the_layer_update_have_no_undeclared_order() {
        let mut app = headless_client();
        let update = census(&mut app, Update, SyncPoints::Declared);
        let post = census(&mut app, PostUpdate, SyncPoints::Declared);
        let mut left: Vec<String> = Vec::new();
        for (label, c) in [("Update", &update), ("PostUpdate", &post)] {
            left.extend(
                actionable_pairs(label, c)
                    .into_iter()
                    .filter(|(a, b, _)| {
                        let slots = pair_slots(c, *a, *b);
                        slots.contains("World/")
                            || slots.contains("Paint/LayerUpdate")
                            || slots.contains("Post/WorldUpdate")
                            || slots.contains("Post/Scene")
                    })
                    .map(|(a, b, _)| format!("{label}: {} <-> {}", c.name(a), c.name(b))),
            );
        }
        assert!(left.is_empty(), "undeclared: {left:#?}");
    }

    /// A schedule's pairs no class explains; prints the class census and the per-slot counts,
    /// and with `WOW_AMBIGUITY_DUMP` every such pair.
    fn actionable_pairs<'c>(
        label: &str,
        c: &'c Census,
    ) -> Vec<(SystemKey, SystemKey, &'c [ComponentId])> {
        let mut explained: BTreeMap<&str, usize> = BTreeMap::new();
        let mut actionable = Vec::new();
        for (a, b, what) in &c.conflicts {
            let both_hold_vm = c.holds_vm.contains(a) && c.holds_vm.contains(b);
            match c.classes.class_of(what, both_hold_vm) {
                Some(class) => *explained.entry(class).or_default() += 1,
                None => actionable.push((*a, *b, &what[..])),
            }
        }
        eprintln!(
            "{label}: {} systems, {} ambiguous pairs; {} explained ({}); {} actionable",
            c.systems
                .values()
                .filter(|s| !is_sync_point(&s.name))
                .count(),
            c.conflicts.len(),
            c.conflicts.len() - actionable.len(),
            explained
                .iter()
                .map(|(class, n)| format!("{n} {class}"))
                .collect::<Vec<_>>()
                .join(", "),
            actionable.len(),
        );
        print_slots(label, c, actionable.iter().map(|(a, b, _)| (*a, *b)));
        if std::env::var_os("WOW_AMBIGUITY_DUMP").is_some() {
            dump_pairs(c, actionable.iter().copied());
        }
        actionable
    }

    /// The ratchet. Ids, not names, so it runs in the player build too; prints the class
    /// census beside the number it holds.
    #[test]
    fn the_schedules_have_no_more_undeclared_orders_than_the_ceilings_say() {
        let mut app = headless_client();
        // The declared graph: a barrier bevy placed is not a declared order (`SyncPoints`).
        let update = census(&mut app, Update, SyncPoints::Declared);
        let post = census(&mut app, PostUpdate, SyncPoints::Declared);
        let actionable = actionable_pairs("Update", &update);
        ratchet(
            "Update (actionable)",
            actionable.len(),
            UPDATE_ACTIONABLE_CEILING,
            UPDATE_RATCHET_ENFORCED,
        );
        // The movement idle's work runs multi-threaded off the idle list: its pairs, printed.
        let movement = census(
            &mut app,
            crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
            SyncPoints::Declared,
        );
        eprintln!(
            "IdleWork(Movement): {} ambiguous pairs",
            movement.conflicts.len()
        );
        let post_actionable = actionable_pairs("PostUpdate", &post);
        ratchet(
            "PostUpdate (actionable)",
            post_actionable.len(),
            POST_UPDATE_CEILING,
            POST_UPDATE_RATCHET_ENFORCED,
        );
    }

    /// The loop slots of a pair: their one slot when both sit in it, `Engine` for none.
    fn pair_slots(c: &Census, a: SystemKey, b: SystemKey) -> String {
        let slot = |k: SystemKey| c.systems.get(&k).and_then(|s| s.slot).unwrap_or("Engine");
        let (x, y) = (slot(a), slot(b));
        match x.cmp(y) {
            std::cmp::Ordering::Equal => x.to_string(),
            std::cmp::Ordering::Less => format!("{x} x {y}"),
            std::cmp::Ordering::Greater => format!("{y} x {x}"),
        }
    }

    /// A schedule's pairs counted by the loop slots they sit in.
    fn print_slots(what: &str, c: &Census, pairs: impl Iterator<Item = (SystemKey, SystemKey)>) {
        let mut by_slot: BTreeMap<String, usize> = BTreeMap::new();
        for (a, b) in pairs {
            *by_slot.entry(pair_slots(c, a, b)).or_default() += 1;
        }
        for (slot, n) in by_slot {
            eprintln!("{what} pairs in {slot}: {n}");
        }
    }

    /// Every pair with its slots and what it shares, sorted so two dumps diff by text.
    fn dump_pairs<'a>(
        c: &Census,
        pairs: impl Iterator<Item = (SystemKey, SystemKey, &'a [ComponentId])>,
    ) {
        let mut rows: Vec<String> = pairs
            .map(|(a, b, what)| {
                let (x, y) = if c.name(a) <= c.name(b) {
                    (a, b)
                } else {
                    (b, a)
                };
                format!(
                    "  [{}] {}  <->  {}\n      on {}",
                    pair_slots(c, a, b),
                    c.name(x),
                    c.name(y),
                    what.iter()
                        .map(|id| c.component(*id))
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

    /// The main-world schedules an in-world frame passes through, the loop's own behind Bevy's; each
    /// idle handler's comes under the one name.
    fn frame_censuses(app: &mut App) -> Vec<(&'static str, Census)> {
        let mut out = Vec::new();
        macro_rules! take {
            ($($label:ident),*) => {$(
                out.push((stringify!($label), census(app, $label, SyncPoints::Built)));
            )*};
        }
        // `Update` first: its systems register the resources every census's classes read.
        take!(Update, PostUpdate, PreUpdate, First, RunFixedMainLoop, Last);
        use crate::game_loop::{IdleHandler, IdleWork, WorldFrameWork};
        take!(WorldFrameWork);
        for handler in IdleHandler::ALL {
            out.push((
                "IdleWork",
                census(app, IdleWork(handler), SyncPoints::Built),
            ));
        }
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
    ///
    /// Counted on macOS, Linux and Windows; where they differ the ceiling is the highest. Each
    /// platform has its own system for the modifier keys (`PreUpdate`) and for the drawn cursor
    /// (`PostUpdate`).
    const FRAME_FLOOR: &[(&str, usize, usize)] = &[
        // `gate_doodad_anim` runs every frame: a doodad's animation follows the culls' list. The
        // four destructible-building systems are each gated on their component.
        ("Update", 259, 174),
        // `spin_wheels` is gated on any unit with wheels. `run_object_effects` runs every frame: a
        // live loop is re-armed per frame, as the reference updates each unit's playing effects
        // (`0x6f39b0`). `feed_portrait_subjects` runs every frame: a portrait slot's token resolves to
        // another unit without an event.
        ("PostUpdate", 302, 237),
        // The one over Linux and Windows is `poll_macos_mouse_delta`.
        ("PreUpdate", 41, 40),
        ("First", 9, 8),
        ("RunFixedMainLoop", 7, 7),
        // The stock CVar frame limiter's sleep to the frame's deadline runs every frame, as the
        // reference's cap does.
        ("Last", 26, 21),
        // The world frame's own work in the paint. The one over macOS is `cursor::other::drive`.
        ("WorldFrameWork", 20, 19),
        // Every idle handler's work, most of it the movement's.
        ("IdleWork", 48, 41),
    ];
    /// How far a count may sit under its ceiling before the ceiling must come down with it.
    const FRAME_FLOOR_SLACK: usize = 8;
    const FRAME_FLOOR_ENFORCED: bool = true;

    /// The gate on the frame floor: a new per-frame system fails here until it has a real trigger
    /// in its run condition (`on_message`, `resource_changed`, a set gated on one) or replaces one.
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
        // Each schedule's count, the idle handlers' one.
        let mut counts: Vec<(&str, usize, usize)> = Vec::new();
        for (name, census) in &censuses {
            let (systems, every_frame) = frame_floor(census);
            match counts.last_mut().filter(|(last, ..)| last == name) {
                Some((_, s, e)) => (*s, *e) = (*s + systems, *e + every_frame),
                None => counts.push((name, systems, every_frame)),
            }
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
        }
        assert_eq!(
            counts.iter().map(|(n, ..)| *n).collect::<Vec<_>>(),
            FRAME_FLOOR.iter().map(|(n, ..)| *n).collect::<Vec<_>>(),
            "FRAME_FLOOR lists the schedules in order"
        );
        for ((name, systems, every_frame), (_, systems_ceiling, every_ceiling)) in
            counts.into_iter().zip(FRAME_FLOOR)
        {
            eprintln!(
                "{name}: {systems} systems (ceiling {systems_ceiling}), {every_frame} every frame \
                 (ceiling {every_ceiling})"
            );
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
            eprintln!("warning (not enforced): {message}");
        }
    }

    /// The player's frame runs no instrument (#2002): each is registered by the dev build, most of
    /// them only when their variable is set, so none costs a player its dispatch.
    #[test]
    fn the_player_frame_runs_no_instrument() {
        if crate::runtime::run_mode::dev_affordances() {
            eprintln!("skipped: the dev build registers its instruments");
            return;
        }
        const INSTRUMENT: &[&str] = &[
            "probe",
            "census",
            "::trace_",
            "::dump_",
            "::log_",
            "::warn_",
            "::count_material",
            "debug",
            "smoke",
            "_test",
            "test_bake",
            "population_pulse",
            "toggle_mute",
        ];
        // The combat log's miss lines, which 12340 writes too, and the props' light probes.
        const GAME: &[&str] = &[
            "benilla_app::spell::combat_log::log_missile_misses",
            "benilla_world::lighting::prop_probes::publish_prop_probes",
        ];
        let mut app = headless_client();
        let censuses = frame_censuses(&mut app);
        if !type_names_available(&censuses[0].1) {
            eprintln!("skipped: this build carries no system names");
            return;
        }
        let found: Vec<String> = censuses
            .iter()
            .flat_map(|(schedule, c)| c.systems.values().map(move |s| (schedule, &s.name)))
            .filter(|(_, name)| {
                name.starts_with("benilla_")
                    && !GAME.contains(&name.as_str())
                    && INSTRUMENT.iter().any(|i| name.contains(i))
            })
            .map(|(schedule, name)| format!("{schedule} {name}"))
            .collect();
        assert!(
            found.is_empty(),
            "register these from the dev build: {found:#?}"
        );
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
    /// the audio layer too, made `Send`-owned, and `PostUpdate`'s as-is. Asserts nothing; run it
    /// by hand.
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
        // `PostUpdate`, the paint's tail: its serial depth, as `Update`'s as-is.
        let post = census(&mut app, PostUpdate, SyncPoints::Built);
        let systems = post
            .systems
            .values()
            .filter(|s| !is_sync_point(&s.name))
            .count();
        let (pw, pcp) = waves(&post, |_| true, &post.non_send);
        eprintln!(
            "PostUpdate: {systems} systems; {pw} waves (critical path {pcp}), {:.1} systems a wave",
            systems as f64 / pw as f64
        );
    }

    /// Why a VM holder in `Update` ordered before the tick may stay out of
    /// [`crate::ui_host::script::UiFeed`], keyed by a suffix of the system's full name, with the
    /// reason.
    const OUTSIDE_THE_FEED_PHASE: &[(&str, &str)] = &[];

    /// The VM ticks once a frame (`extract::tick_script`, in `UiInput`): a press rides `UiPress`,
    /// in the input pass ahead of the net drain (`0x47f12d` before `0x47f149`), and a push the tick
    /// must see rides `UiFeed`, after the net drain, as does a holder in the movement idle
    /// (`0x47f15b` after `0x47f149`); all before the tick. The world frame's own work runs inside
    /// the tick's walk ([`crate::game_loop::WorldFrameWork`]), not in `Update`. A drain of what it
    /// produced is in `UiDrain`, or `.after(UiInput)` when it follows the world update. Read off
    /// the built graph. Fails a holder with no path to or from the tick, one before the tick
    /// outside both phases and not argued in [`OUTSIDE_THE_FEED_PHASE`], a phase member the graph
    /// does not place on its side of the drain and before the tick, and a stale row.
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
        let before_drain = reach(drain, &pred);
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
            let phase = ["UiPress", "UiFeed", "Movement"]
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
                let drain_side = if phase == "UiPress" {
                    before_drain.contains(k)
                } else {
                    after_drain.contains(k)
                };
                if !(drain_side && before_tick.contains(k)) {
                    offenders.push(format!(
                        "{}: in `{phase}`, but the graph does not place it on its side of the net drain and before the tick",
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

    /// The UI chain's sets, in the frame order [`crate::ui_host::script`] declares.
    const UI_SETS: &[&str] = &["UiPress", "UiFeed", "UiInput", "UiDrain", "UiPaint"];

    /// 12340 stores the frame time in the world update its render reaches (`0x7831bc`), after the
    /// layer update's Lua (`0x495823`): the store follows the tick and every drain.
    #[test]
    fn the_frame_time_store_follows_the_tick() {
        let mut app = headless_client();
        let c = census(&mut app, Update, SyncPoints::Declared);
        if !type_names_available(&c) {
            eprintln!(
                "skipped: this build carries no type names (bevy/debug rides with the dev feature)"
            );
            return;
        }
        let key = |name: &str| {
            c.systems
                .iter()
                .find(|(_, s)| s.name.ends_with(name))
                .map(|(k, _)| *k)
                .unwrap_or_else(|| panic!("{name} is not scheduled"))
        };
        let store = key("::record_frame_time");
        let reaches_store = |from: SystemKey| {
            let mut seen = HashSet::new();
            let mut stack = vec![from];
            while let Some(n) = stack.pop() {
                for (a, b) in &c.dependencies {
                    if *a == n && seen.insert(*b) {
                        stack.push(*b);
                    }
                }
            }
            seen.contains(&store)
        };
        assert!(
            reaches_store(key("::tick_script")),
            "the store must run after the tick"
        );
        let drains: Vec<SystemKey> = c
            .systems
            .iter()
            .filter(|(_, s)| s.sets.iter().any(|set| set == "UiDrain"))
            .map(|(k, _)| *k)
            .collect();
        assert!(!drains.is_empty(), "no system in UiDrain");
        let unordered: Vec<&str> = drains
            .iter()
            .filter(|k| !reaches_store(**k))
            .map(|k| c.systems[k].name.as_str())
            .collect();
        assert!(
            unordered.is_empty(),
            "the store must follow every drain: {unordered:?}"
        );
    }

    /// Every exclusive system of ours (a Lua runner) sits in a UI phase or between two, ordered
    /// against every system of the other phases and every other runner: what one runs never
    /// interleaves with a UI system in an undeclared order. Each phase's own members stay
    /// unordered among themselves.
    #[test]
    fn every_lua_runner_is_ordered_against_the_ui_chain() {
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
        // An exclusive system of ours: it lends the `World` to Lua.
        let runners: Vec<SystemKey> = c
            .systems
            .iter()
            .filter(|(k, s)| c.exclusive.contains(*k) && s.name.starts_with("benilla_app::"))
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
            "{} Lua runners against {} UI-chain systems",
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
        /// Documented at the line as intentional.
        Deliberate,
    }

    /// Every one-shot VM consumer not gated on `ingame_ui_up` (read off the schedule) and not a
    /// memo-diffed `fire_event`, keyed `(path under src/, fn)`, with the reason it is safe.
    const EXEMPT: &[(&str, &str, Because, &str)] = &[
        ("frames/chat/input/mod.rs", "run_parsed", Because::FilledByVm,
         "it runs inside a chat verb's call or a submitted line's, which exist only once the interface runs"),
        ("runtime/bindings.rs", "run_input_pass", Because::Deliberate,
         "raises `MODIFIER_STATE_CHANGED` in the key's own turn, as 12340's world frame does (`0x4f6b15`); a key before the interface loads has no listener in 12340 either"),
        ("frames/duel.rs", "on_requested", Because::Deliberate,
         "runs in the challenge packet's handler turn, as 12340's handler fires `DUEL_REQUESTED` (`0x5cfd8b`); a packet before the interface loads has no listener in 12340 either"),
        ("frames/unit.rs", "target_set_tail", Because::Deliberate,
         "the selection setter's tail (`0x524f54`), run at the step of every writer that moved the selection"),
        ("frames/chat.rs", "end_session", Because::Deliberate,
         "the chat's step of the game's destroy: it empties the chat log and clears the game VM's windows, publishing nothing a VM waits for"),
        ("frames/chat/recruitment.rs", "signal_chat_windows", Because::Deliberate,
         "never scheduled: it ends the cascade or the mode setter inside its caller's step (a handler, the walk, a `SetCVar` call), as 12340 signals `UPDATE_CHAT_WINDOWS` there (`0x507db3`, `0x507df6`, `0x5082ab`)"),
        ("frames/items/watch.rs", "lock_now", Because::FilledByVm,
         "not a system: the lock steps of the item drains here hand it the locks their VM queues filled"),
        ("frames/quest/lines.rs", "turn_in_lines", Because::Deliberate,
         "never scheduled: the turn-in's step (`net::handlers::step`) inside the completion handler or its template's answer, whose combat text fires in turn with its lines as 12340's callback raises them (`0x6d0e10`)"),
        ("frames/quest_log/progress.rs", "announce_notices", Because::Deliberate,
         "runs in the progress packet's handler turn, as 12340's handler shows its line (`0x6d82e9`); a packet before the interface loads has no listener in 12340 either"),
        ("frames/unit.rs", "world_entry", Because::Deliberate,
         "never scheduled: our create's step and the UI init's end run it with the in-game UI up (`0x6e8186`, `0x52ae84`), as 12340's UI init always precedes the create"),
        ("dev/train.rs", "drive", Because::Deliberate,
         "gated on `ingame_ui_up` where `WOW_TRAIN` registers it, which this test's client does not: what it takes is the session file's own text, run once"),
        ("ui_host/script/extract/mod.rs", "paint_extract", Because::Deliberate,
         "per-frame paint and cost state, not a queue; run by `paint_script`"),
        ("glue/glue_mgr.rs", "fire", Because::Deliberate,
         "a step of the glue idle, a glue verb's call or a glue packet's handler (`0x4dab40`): one outbox entry raised into the seated glue VM"),
        ("glue/glue_mgr.rs", "head", Because::Deliberate,
         "the glue idle's head, run by `drive_glue_mgr`: it seats the glue VM and takes the manager's own flags"),
        ("glue/glue_mgr.rs", "scripted_pick", Because::Deliberate,
         "the glue idle's tail, run by `drive_glue_mgr` once the roster loaded into the seated glue VM"),
    ];

    /// `frames/chat/feed.rs` → `frames::chat::feed`; `target/mod.rs` → `target`; `lib.rs` → ``.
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
        use crate::game_test_support::{fn_items, rel_path, rust_files, src_dir};
        let mut consumers = Vec::new();
        for file in rust_files(&src_dir()) {
            let text = std::fs::read_to_string(&file).expect("readable source");
            if !text.contains("UiScript") {
                continue;
            }
            let rel = rel_path(&file);
            for f in fn_items(&text) {
                // A holder borrows the VM as a parameter, or is exclusive and lends the `World`.
                let lends = f.params.contains("&mut World")
                    && (f.body.contains("UiScript::share") || f.body.contains("safe_world::"));
                let holds_vm = f.params.contains("NonSendMut<UiScript>")
                    || f.params.contains("NonSend<UiScript>")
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
        // The idle handlers' work, which the idle step runs (`crate::game_loop::run_idle`).
        let idle: Vec<Census> = crate::game_loop::IdleHandler::ALL
            .into_iter()
            .map(|h| census(&mut app, crate::game_loop::IdleWork(h), SyncPoints::Built))
            .collect();
        let by_name: HashMap<&str, &SystemInfo> = update
            .systems
            .values()
            .chain(post.systems.values())
            .chain(idle.iter().flat_map(|c| c.systems.values()))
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
                    None => " (not found in Update, PostUpdate or the idle work)".to_string(),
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
