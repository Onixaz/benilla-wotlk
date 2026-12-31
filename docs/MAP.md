# benilla — generated map

> **GENERATED** by `scripts/genmap.sh` from the code — do not edit by hand; rerun the script
> when what's built changes. *What-is* only: the *what-changed* is in git. No timestamp —
> identical code yields an identical map.

## Crates

> Bevy: the crate builds Bevy, itself or through a workspace crate it depends on.

- **benilla-adt** (no Bevy) — ADT terrain-tile reader for WoW 3.3.5a (build 12340)
- **benilla-app** (Bevy) — The Bevy app as a library: everything but the build-id stamp, which lives in the `benilla` launcher so a new commit does not rebuild this crate
- **benilla-assets** (Bevy) — Bevy AssetSource + AssetLoaders over the WoW 3.3.5a (build 12340) MPQ patch chain
- **benilla-blp** (no Bevy) — BLP2 texture decoder for WoW 3.3.5a (build 12340)
- **benilla-buildstamp** (no Bevy) — The git build-id stamp shared by the launchers' build scripts
- **benilla-bytes** (no Bevy) — Bounds-checked byte readers and IFF chunk iteration shared by the format parsers
- **benilla-cinematics** (no Bevy) — The 3.3.5a pre-rendered movies: RIFF AVI demuxer and the MPEG-4 Part 2 subset they use
- **benilla-dbc** (no Bevy) — WDBC (client DBC) reader for WoW 3.3.5a (build 12340)
- **benilla-formats** (no Bevy) — WoW 3.3.5a (build 12340) asset-format adapters (MPQ/BLP/DBC/ADT/WDT) and the benilla-extract and mpqx CLIs
- **benilla-m2** (no Bevy) — M2 (MD20) model reader for WoW 3.3.5a (build 12340)
- **benilla-movement** (no Bevy) — 3.3.5a's movement and collision layer, transcribed function by function from the 12340 client
- **benilla-mpq** (no Bevy) — Read-only MPQ archive reader for WoW 3.3.5a (build 12340)
- **benilla-protocol** (no Bevy) — WoW 3.3.5a (build 12340) auth (SRP6) + world wire protocol and the benilla-auth and benilla-world CLIs
- **benilla-scene** (Bevy) — The scene's cull, occlusion queries, portal walk, visibility authority, retained static pass and view fills, in 12340's scene render order
- **benilla-srp** (no Bevy) — WoW SRP6 client and world-header crypto (3.3.5a)
- **benilla-ui** (no Bevy) — Engine-free WoW UI engine core: TOC and FrameXML parsing, templates, anchors, z-order
- **benilla-visual** (no Bevy) — Perceptual image diff for the visual A/B render harness
- **benilla-warden** (no Bevy) — WoW 3.3.5a Warden answered natively: its streams, module handshake, hash and checks
- **benilla-wdt** (no Bevy) — WDT map tile-table reader and tile/world coordinates for WoW 3.3.5a (build 12340)
- **benilla-wmo** (no Bevy) — WMO (root and group) reader for WoW 3.3.5a (build 12340)
- **benilla-world** (Bevy) — The world renderer: terrain, water, sky, weather, models, lighting, collision and the frame ladder; everything needed to put something in a world and ask the world about itself, with no game attached
- **benilla-worldview** (Bevy) — The world viewer: the engine with no game attached, which keeps the engine and game split honest
- **benilla-xtask** (no Bevy) — The repo's cargo-run tasks: `cargo play`
- **benilla** (Bevy) — The launcher: build.rs stamps the git build id and main() hands it to benilla-app, so a new commit rebuilds this package and not the app crate

## App subsystems — Bevy plugins in load order (`crates/benilla-app/src/lib.rs`)

- boot::tuned_default_plugins
- ThreadQosPlugin
- BgWinPlugin
- MacQuitPlugin
- WorldPlugins
- ScenePlugins
- DevToolsPlugin
- FpsJournalPlugin
- GamePlugins
- DevProbesPlugin

### `WorldPlugins`, the engine (`crates/benilla-world/src/world_plugins.rs`)

- shaders::plugin
- MaterialPlugin<TerrainMaterial>
- MaterialPlugin<WowModelMaterial>
- PhysicsPlugins
- WorldFoundation
- SchedulePlugin
- InteractPlugin
- BillboardPlugin
- card_store::plugin
- ground_fx::plugin
- frame_pace::plugin
- rig_palette::plugin
- rig_anim::plugin
- instance_tint::plugin
- mat_anim_table::plugin
- model_fade::plugin
- model_render::plugin
- zfill::plugin
- straddle::plugin
- far_wall::plugin
- ArtScopePlugin
- AssetPlugin
- WorldMapPlugin
- LightingPlugin
- ext_shadow::plugin
- SkyPlugin
- SkyboxPlugin
- CloudsPlugin
- WeatherPlugin
- SunPlugin
- InteriorPlugin
- EntityShadePlugin
- ViewPlugin
- camera_step::plugin
- WmoPortalPlugin
- DoodadAnimPlugin
- ClutterPlugin
- WdlPlugin
- LiquidPlugin
- ParticlePlugin
- WaterFxPlugin
- FfxGlowPlugin
- RibbonPlugin
- ModKeysPlugin
- LayoutKeysPlugin
- TerrainPlugin

### `ScenePlugins`, the scene (`crates/benilla-scene/src/lib.rs`)

- shaders::plugin
- portal_walk::plugin
- occlusion::plugin
- SceneCullPlugin
- liquid_cull::plugin
- wdl_cull::plugin
- model_visibility::plugin
- SceneDrawPlugin
- portal_paint::plugin
- StaticGxPlugin

### `GamePlugins`, the game (`crates/benilla-app/src/game_plugins.rs`)

- GameLoopPlugin
- shaders::plugin
- BowstringPlugin
- WeaponTrailPlugin
- FishingLinePlugin
- QuestMarkersPlugin
- pipe_warm::plugin
- EntitiesPlugin
- CombatLogPlugin
- CreatureAnimPlugin
- BlobShadowPlugin
- CameraShakePlugin
- FootprintsPlugin
- footstep_spray::plugin
- unit_liquid::plugin
- go_difficulty::plugin
- scene_keys::plugin
- PlayerPlugin
- ScreenFadePlugin
- CinematicPlugin
- CursorPlugin
- NetPlugin
- DeathPlugin
- NoticesPlugin
- MoviePlugin
- MoviePlayerPlugin
- CharSelectPlugin
- LoginPlugin
- RealmSelectPlugin
- SoundPlugin
- TargetPlugin
- TransportPlugin
- LoadingScreenPlugin
- PlayerUiPlugin
- WorldBackdropPlugin
- MinimapPlugin
- UiModelsPlugin
- AreaPlugin
- AreaPoiPlugin
- WorldStateUiPlugin
- AreaTriggerPlugin
- FacetObjectsPlugin
- WorldMapUiPlugin
- PoiMarkerPlugin
- UiTextPlugin
- UiSessionPlugin
- PortraitPlugin
- TextInputPlugin
- UiScriptPlugin
- VideoPlugin
- RealmlistPlugin
- ClientLogsPlugin
- FpsLimitPlugin
- CvarPlugin
- ConsolePlugin
- BindingsPlugin
- UiUnitPlugin
- UiPartyPlugin
- UiLfgPlugin
- UiDuelPlugin
- UiFocusPlugin
- UiBinderPlugin
- UiDialogVerbsPlugin
- BattlefieldScorePlugin
- BattlefieldPlugin
- UiArenaPlugin
- BattlefieldPositionsPlugin
- GameTipPlugin
- TextFilterPlugin
- TutorialPlugin
- SwingRefusalPlugin
- AutoCombatPlugin
- UiSummonPlugin
- UiGmTicketPlugin
- UiInstancePlugin
- UiTransferPlugin
- UiLogoutPlugin
- UiSocialPlugin
- UiGuildPlugin
- UiPetitionPlugin
- UiTooltipPlugin
- UiCharPlugin
- UiReputationPlugin
- InspectUiPlugin
- UiHonorPlugin
- UiArenaTeamPlugin
- DressUpUiPlugin
- UiActionPlugin
- SpellPlugin
- go_anim::plugin
- UiAuraPlugin
- UnitAurasPlugin
- UiSpellbookPlugin
- UiMacroPlugin
- UiTalentPlugin
- UiGlyphPlugin
- UiSocketPlugin
- UiTitlePlugin
- UiCurrencyPlugin
- UiAchievementPlugin
- UiTalentWipePlugin
- UiCompanionPlugin
- UiTotemPlugin
- UiThreatPlugin
- VehiclePlugin
- UiRunePlugin
- UiPetPlugin
- ChrClassesPlugin
- UiPetDollPlugin
- UiCastPlugin
- UiMirrorPlugin
- UiCalendarPlugin
- CombatTextPlugin
- NameplatesPlugin
- RaidMarksPlugin
- VPlatesPlugin
- ChatBubblePlugin
- UiItemsPlugin
- UiGossipPlugin
- UiMerchantPlugin
- UiAuctionPlugin
- UiBankPlugin
- UiGuildBankPlugin
- UiMailPlugin
- UiTradePlugin
- UiItemTextPlugin
- UiSavedPlugin
- WdbPlugin
- WardenPlugin
- UiWardenPlugin
- AccountDataPlugin
- UiStablePlugin
- TabardUiPlugin
- BarberUiPlugin
- UiTrainerPlugin
- UiTaxiPlugin
- UiTradeSkillPlugin
- UiLootPlugin
- UiLootRollPlugin
- UiQuestPlugin
- UiQuestLogPlugin
- UiQuestWatchPlugin
- QuestSharePlugin
- UiChatPlugin
- UiLayoutPlugin
- ScreenshotPlugin

### `DevToolsPlugin` and `DevProbesPlugin`, behind the `dev` feature (`crates/benilla-app/src/dev.rs` — compiled out by `--no-default-features`)

- DebugPanelPlugin
- PerfPlugin
- capture::fx_draw_census_plugin
- HoverLogPlugin
- AssetChurnPlugin
- PreflightPlugin
- ProbeShieldPlugin
- pipe_warm::census_systems
- entities::dev_systems
- sound::dev_systems
- TrainPlugin
- CapturePlugin
- LiveShotPlugin
- ProbeRigPlugin
- ProbeFocusPlugin
- ProbeChatPlugin
- ProbeLuaPlugin
- ProbeGlueLuaPlugin
- ProbeDragPlugin
- ProbeHoverPlugin
- ProbeKeyPlugin
- StretchPlugin
- ProbeExitPlugin
- PickProbePlugin
- PhaseProbePlugin
- DepthProbePlugin
- ProbeResizePlugin
- ParticleCensusPlugin
- LiftCensusPlugin
- StallPlugin
- TrailCensusPlugin
- UnitVisualsPlugin
- JitterMeterPlugin
- DressCensusPlugin
- RevealAuditPlugin
- EntityCensusPlugin
- SameFramePlugin
- SchedCensusPlugin
- ProbeMeleePlugin
- ProbePartnerPlugin
- ProbeCrossingPlugin
- ProbeInteractPlugin
- ProbeLootPlugin
- ProbeTaxiPlugin
- ProbeGuardPoiPlugin
- ProbeBgQueuePlugin
- ProbeBgPlugin
- ProbeMailPlugin
- ProbeAuctionPlugin
- ProbeBankPlugin
- ProbeBinderPlugin
- ProbeServicePlugin
- ProbeVendorSwapPlugin
- ProbeModelCameraPlugin
- ProbeGmTicketPlugin
- ProbeCharterPlugin
- ProbeBookPlugin
- ProbeChestPlugin
- ProbeGoQuestPlugin
- ProbeClamPlugin
- ProbeCastCancelPlugin
- ProbeCharCreatePlugin
- RealmWalkPlugin
- LiveFpsPlugin
- InstrumentsPlugin
- SceneInstrumentsPlugin
- probe::plugin
- minimap::probe_widget_systems
- ui_pass::cost_systems
- char_select::smoke_systems
- net::population_systems
- ProbeLookPlugin
- ProbePitchPlugin
- ProbeCamPlugin

## Frame — `Update` in 12340's loop order (`crates/benilla-app/src/game_loop.rs`)

> Every slot of one pass of 12340's main loop with its systems in run order, the idle
> handlers' work and their list's order. Printed from the built schedule by
> `game_loop::tests::frame_map`.

### Timers

- `game_loop::run_timers`

### Input

- `ui_chat::idle::stamp_input`
- `capture::realm_walk::walk_realm_list`
- `capture::probe_castcancel::bar_timeline`
- `capture::probe_castcancel::cast_cancel_probe`
- `capture::probes::read_loot_frame`
- `capture::probe_clam::clam_probe`
- `capture::probes::run_probe_chunks`
- `capture::probe_goquest::goquest_probe`
- `capture::probes::read_loot_frame`
- `capture::probe_chest::chest_probe`
- `capture::probes::run_probe_chunks`
- `capture::probe_book::book_probe`
- `capture::probe_book::book_reader`
- `capture::probe_charter::charter_probe`
- `capture::probe_gm_ticket::gm_ticket_probe`
- `capture::probe_model_camera::model_camera_probe`
- `capture::probes::run_probe_chunks`
- `capture::probe_vendor_swap::vendor_swap_probe`
- `capture::probe_service::service_probe`
- `capture::probe_binder::binder_probe`
- `capture::probe_bank::bank_probe`
- `capture::probe_auction::auction_probe`
- `capture::probe_mail::mail_probe`
- `capture::probe_bg::bg_probe`
- `capture::probe_bg::bg_probe_exit`
- `capture::probe_bg_queue::bg_queue_probe`
- `capture::probe_guard_poi::guard_poi_probe`
- `capture::probe_taxi::taxi_probe`
- `capture::probe_loot::loot_probe`
- `capture::probe_interact::interact_probe`
- `capture::probe_crossing::crossing_probe`
- `capture::probe_partner::partner_probe`
- `capture::probe_melee::melee_probe`
- `capture::probes::run::fire_probe_exit`
- `capture::probes::stretch::install_verbs`
- `capture::probes::stretch::publish`
- `capture::probes::stretch::drive_stretch`
- `capture::probes::act::fire_probe_hover`
- `capture::probes::act::fire_probe_drag`
- `capture::probes::act::fire_probe_interacts`
- `capture::probes::act::fire_probe_lua`
- `capture::probes::act::fire_probe_chat`
- `capture::probes::run::keep_probe_window_on_top`
- `capture::probes::run_probe_chunks`
- `train::keep_on_top`
- `train::drive`
- `sound::toggle_mute`
- `debug_panel::toggle_panel`
- `debug_panel::gate_egui_lane`
- `ui_tradeskill::drain_trade_skill`
- `bindings::run_input_pass`
- `ui_pet::drain::pet_stop_on_old_target_clear`

### Net

- `screenshot::report_captures`
- `char_select::publish_world_live`
- `sound::engine::restart_on_lost_device`
- `sound::glue::hand_off_glue_music`
- `sound::glue::watch_glue_music`
- `capture::realm_list::seed_realm_list`
- `capture::glue_create::seed_char_create`
- `capture::subject::seed_subject`
- `capture::waterfx::spawn`
- `capture::waterfx::drive`
- `net::apply::apply_net_updates`
- `query_cache::release_on_enter<benilla_app::items::Items>`
- `query_cache::release_on_enter<benilla_app::go_templates::GameObjectTemplates>`
- `net::apply::tag_self_player`
- `query_cache::release_on_enter<benilla_app::ui_guild::GuildCache>`
- `query_cache::release_on_enter<benilla_app::ui_petition::PetitionState>`
- `query_cache::release_on_enter<benilla_app::ui_arena_team::ArenaTeams>`
- `query_cache::release_on_enter<benilla_app::item_names::ItemNames>`
- `query_cache::release_on_enter<benilla_app::ui_item_text::LetterTexts>`
- `query_cache::release_on_enter<benilla_app::names::NameCache>`
- `net::motion::spline::sample_splines`
- `net::motion::spline::mark_swimming_creatures`
- `net::motion::body::mark_spline_drowns`
- `net::motion::facing::apply_walk_end_facing`
- `query_cache::release_on_enter<benilla_app::ui_quest_log::QuestLog>`
- `query_cache::release_on_enter<benilla_app::ui_item_text::PageTexts>`
- `vehicle::passenger::track_passengers`
- `world_map::announce_map_change`
- `view::revalidate_farclip`
- `wdl::release_wdl_ring`
- `terrain_stream::release_world`
- `net::population_pulse`
- `char_select::back_on_logout`
- `char_select::back_on_login_refused`
- `char_select::apply_roster_policy`
- `char_select::enter_on_commit`
- `char_select::back_on_disconnect`
- `char_select::persist_last_character`
- `quest_markers::query::query_statuses`
- `entities::publish_world_units`
- `entities::stamp_arrivals`
- `entities::model_scale::stamp_model_scales`
- `entities::collision_height::stamp_collision_heights`
- `player::wire_in::release_on_session_end`
- `char_select::debug_logout_smoke`
- `net::publish_world_time`
- `sound::money::play_coin_on_coinage_change`
- `poi_marker::clear_on_world_entry`
- `ui_script::lifecycle::arm_leaving_world_on_self_create`
- `tutorial::on_world_enter`
- `ui_instance::clear_witness_on_logout`
- `spell::mods::track_class_family`
- `spell::mods::track_cost_inputs`
- `spell::group_relation::publish_group_roster`
- `go_anim::drive_go_collision`
- `go_anim::release_despawn_pin`
- `nameplates::evict_name_meshes`
- `ui_items::track_link_level`
- `ui_loot::looters::tend_loot_lists`
- `ui_action::ranks::normalize_action_ranks`
- `swing_refusal::apply_swing_refusals`
- `swing_refusal::show_swing_refusal`
- `vehicle::refresh_vehicle_rig`
- `ui_party::difficulty::feed_instance_difficulty`
- `ui_action::track_learned_abilities`
- `probe_shield::drive_shield`
- `sound::kit::apply_kit_debug`
- `sound::apply_master_volume`
- `sound::apply_focus_gate`
- `sound::kit::evict_kit_cache`
- `sound::poll_mix_health`
- `sound::glue::report_stream_voices`
- `sound::zone::report_stream_voices`
- `sound::probe::tick`
- `sound::probe::marker`

### Posted

- (no system)

### Idle

- `ui_script::lifecycle::continue_reload_load`
- `game_loop::run_idle`
  - Console: `console::console_idle`
  - Movement: `transport::arm_transports`, `transport::stamp_transport_hulls`, `transport::follow_lift_states`, `transport::reseek_ridden_transport_at_worldport`, `entities::destructible::defs::tend_building_defs`, `transport::tick_transports`, `transport::drive_ship_props`, `transport::car_sequence::drive_car_sequences`, `transport::watch_ridden_transport_map`, `transport::move_world_object_defs`, `collision::refit_changed_collider_aabbs<bevy_ecs::query::filter::With<benilla_app::transport::Transport>>`, `transport::compose_riders`, `transport::compose_deck_passengers`, `transport::ground_deck_riders`, `net::motion::remote::move_remote_units`, `net::motion::body::move_spline_units`, `player::scoped_view::apply_scoped_view`, `player::land::land_here`, `player::embody::maintain_embodiment`, `player::mirror_mover_collision_height`, `player::view_subject::publish_view_subject`, `go_anim::publish_ghost_door_exclusions`, `player::controller::control`, `transport::stamp_ride_frames`
  - AutoCombat: `auto_combat::idle`
  - Client: `minimap::tick_game_clock`, `area::feed_zone_events`
  - Ui: `ui_script::lifecycle::run_pending_reload`, `ui_rune::tick_runes`, `ui_macro::bind::update_dynamic`, `outdoor_pvp::warn_unflagged`, `ui_script::live::flush_unique_signals`, `ui_chat::idle::idle_handler`
  - ZoneSounds: `sound::zone::lua_music`, `sound::zone::server_sounds`, `sound::zone::zone_audio`
  - WaterSounds: `sound::liquid_loop::drive_liquid_loop`
  - Glue: `ui_script::glue_mgr::drive_glue_mgr`, `login::to_select_on_auth`, `ui_script::lifecycle::send_owed_login`, `ui_script::lifecycle::run_pending_entry_load`
  - WorldFrame: `player::drunk::wobble_mover`, `player::follow::steer_follow`, `player::approach::steer_approach`, `player::mover_sync::sync_tracking_bits`
  - at process start: [Console, Glue]
  - after a fresh login: [Console, Movement, Client, Ui, WaterSounds, ZoneSounds, Glue, WorldFrame]
  - after a `/reload`: [Console, Movement, Ui, Client, WaterSounds, ZoneSounds, Glue, WorldFrame]
  - with auto-combat registered (the auto-ranged enter, #671): [Console, Movement, AutoCombat, Ui, Client, WaterSounds, ZoneSounds, Glue, WorldFrame]

### Paint/LayerUpdate

- `ui_script::extract::tick_script`
  - the world frame's work, in the walk's world frame slot after its `OnUpdate`: `chat_bubble::update_bubbles`, `spell::targeting::pick::publish_unit_pick`, `spell::targeting::publish_picks_self`, `world_backdrop::world_frame::size_world_view`, `spell::targeting::corpse::publish_corpse_pick`, `target::hover::pick_focus_frame_unit`, `target::hover::update_pick_occlusion`, `target::hover::update_hover`, `target::cursor_mode::classify_cursor`, `spell::targeting::cursor::drive_targeting_cursor`, `target::reticle::update_reticle`, `cursor::write_world_cursor`, `ui_tooltip::drive_mouseover_tooltip`, `vehicle::report_vehicle_aim_angle`, `ui_session::update_interact_target`, `death::resolve_corpse_position`, `death::update_corpse_distance`, `ui_dialog_verbs::poll_area_spirit_healer`, `ui_mail::update_pending_mail`
- `capture::probes::act::fire_probe_glue_lua`
- `ui_loot::drain_loot`
- `sound::ui::play_loot_pickup_sounds`
- `cursor::park_displayed_cursor`
- `cvars::fire_cvar_changes`
- `cvars::follow_filter_policy`
- `ui_world_map::dev_map_jump`
- `ui_barber::close_effects`
- `screenshot::ask_for_captures`
- `debug_panel::inspect::toggle_inspect`
- `debug_panel::inspect::update_mouseover`
- `target::click::act_on_arrival`
- `target::click::act_on_interact`
- `target::click::clear_target_requests`
- `target::script::target_by_name_requests`
- `target::script::assist_requests`
- `ui_action::drain::attack_nearest_probe`
- `target::flash::drive_flash`
- `target::ring::update_ring`
- `target::ring::stamp_target_moves`
- `target::ring::update_pet_ring`

### World/Passengers

- `far_sight::world_update_leg`
- `vehicle::passenger::walk_passengers`
- `vehicle::ride::follow_vehicles`

### World/Camera

- `world_backdrop::world_frame::size_world_view`
- `vehicle::camera::feed_vehicle_camera`
- `player::camera_view::drain_view_requests`
- `player::camera_view::motion::move_view`
- `player::controller::seat`
- `camera_shake::apply_camera_shake`
- `cinematic::drive`
- `cinematic::hide_cursor`
- `camera_step::set_world_camera`

### World/Listener

- `sound::feed_music_suppression`
- `sound::update_audio_listener`

### World/Objects

- `entities::evict_display_caches`
- `entities::skin_composite::follow_component_level`
- `entities::skin_composite::land_skin_composites`
- `ui_loot::resolve_loot_kneel`
- `creature_anim::spell_visual::route_cast_visuals`
- `creature_anim::spell_visual::arm_loot_fx`
- `creature_anim::spell_visual::arm_go_loot_fx`
- `creature_anim::spell_visual::play_dest_loc_casts`
- `creature_anim::spell_visual::play_delayed_area_kits`
- `creature_anim::spell_visual::arm_unit_edge_fx`
- `creature_anim::spell_visual::arm_mount_poof_fx`
- `creature_anim::spell_visual::arm_aura_state_fx`
- `creature_anim::spell_visual::play_state_done_kits`
- `creature_anim::spell_visual::apply_anim_kit_effects`
- `creature_anim::spell_visual::arm_morph_latch`
- `creature_anim::spell_visual::replay_morph_kit`
- `creature_anim::blood::blood_spurts`
- `creature_anim::env_damage::hard_landing_dust`
- `creature_anim::env_damage::bump_flight_ceiling`
- `creature_anim::emote_anim::emote_to_anim`
- `creature_anim::gesture::drive_gestures`
- `creature_anim::emote_queue::set_emote_queues`
- `creature_anim::emote_queue::drive_emote_queues`
- `creature_anim::spline_tier::apply_spline_tiers`
- `creature_anim::flourish_to_anim`
- `creature_anim::driver::drive_animations`
- `creature_anim::spell_visual::held_prop::gate_held_props`
- `weapon_trail::fire_weapon_trails`
- `creature_anim::driver::grip::drive_hand_grip`
- `entities::spell_fx::resolve_spell_fx`
- `entities::missile::motion::run_missile_motion`
- `entities::missile::move_missiles`
- `rig_anim::place::place_movers<bevy_ecs::query::filter::Or<(bevy_ecs::query::filter::With<benilla_app::entities::missile::Missile>, bevy_ecs::query::filter::With<benilla_app::entities::missile::StuckMissile>)>>`
- `entities::missile::spawn_missiles`
- `entities::missile::release_missiles`
- `entities::missile::mark_forced_missiles`
- `entities::equipment::resolve::resolve_equipment`
- `entities::equipment::resolve::resolve_corpse_equipment`
- `entities::equipment::resolve::dress_frame_looks`
- `entities::dest_fx::record_spells_in_transit`
- `entities::dest_fx::spawn_ground_bursts`
- `entities::dest_fx::arm_ground_effects`
- `entities::dest_fx::tick_shard_emitters`
- `entities::chain_beam::spawn_chain_beams`
- `capture::fxview::drive_fx_view`
- `entities::update_display_models`
- `entities::attach::preview::build_glue_preview`
- `entities::attach::preview::build_glue_pet`
- `entities::attach::attach_entity_visuals`
- `entities::frame_scene::arm_frame_units`
- `entities::frame_scene::hang_frame_kit_models`
- `entities::wmo_props::resolve_wmo_gameobject_props`
- `entities::wmo_props::resolve_building_impacts`
- `entities::wmo_props::spawn_wmo_gameobject_props`
- `entities::destructible::drive_building_doodads`
- `entities::destructible::tend_building_swaps`
- `entities::equipment::spawn::attach_held_items`
- `entities::item_glow::attach_item_glows`
- `entities::spell_fx::attach_spell_fx`
- `entities::art_kit::apply_art_kits`
- `entities::spell_fx::tend_world_plants`
- `entities::missile::attach_missile_models`
- `entities::dest_fx::attach_ground_fx_models`
- `entities::placement_preview::drive_placement_preview`
- `entities::placement_preview::attach_placement_preview`
- `entities::spell_fx::fire_fx_anim_events`
- `entities::spell_fx::lifecycle::advance_fx_anim`
- `entities::spell_fx::tick_fx_tint`
- `entities::corpse::pose_corpses`
- `entities::attach::redress::redress_player_looks`
- `entities::mount::reseat_mounts`
- `entities::mirror_image::request_mirror_images`
- `entities::destructible::track_building_states`
- `entities::live_display::refresh_live_display`
- `entities::live_display::tick_scale_ease`
- `entities::live_display::heal_rig_starved`
- `vehicle::transit::ride_transits`
- `vehicle::ride::ride_seats`
- `vehicle::ride::sweep_seat_anchors`
- `vehicle::transit::sweep_transit_anchors`
- `go_anim::seed_go_state`
- `go_anim::arm_spawn_anim`
- `go_anim::arm_loaded_collision`
- `go_anim::drive_go_anim`
- `blob_shadow::sync_shadows`
- `blob_shadow::update_shadows`
- `quest_markers::sync_markers`
- `quest_markers::build_markers`
- `quest_markers::show_markers`
- `quest_markers::pose_markers`
- `quest_markers::object::bake_upright_seats`
- `quest_markers::bake_seat_scale`
- `go_difficulty::step_difficulty_objects`
- `entities::equipment::wait::warn_unsettled_equipment`

### World/Lists

- `combat_log::log_missile_misses`

### World/Stream

- `ui_script::record_frame_time`
- `player::world_focus::publish_viewer`
- `player::world_focus::publish_view_focus`
- `facet_objects::publish_facet_objects`
- `facet_objects::attach_lift_faces`
- `art_scope::track_art_scope`
- `terrain_stream::collider::finish_colliders`
- `model_forms::furnish_model_forms`
- `terrain_stream::stream_terrain`
- `terrain_stream::facets::feed_facet_map`
- `terrain_stream::furnish::furnish_tile_cells`
- `terrain_stream::spawn::spawn_loaded_placements`
- `terrain_stream::weld::flush_hull_welds`
- `terrain_stream::merge::flush_static_merge`
- `wmo_portal::objects::place_wmo_objects`
- `wmo_portal::objects::pool_wmo_objects`
- `terrain_stream::sync_interior_volumes`
- `sound::vocal::build_vocal_table`
- `player::world_focus::release_post_snap_hold`
- `entities::scope_entity_art`
- `wmo_portal::interior::track_area_wmo`
- `wmo_portal::interior::track_unit_interiors`
- `wmo_portal::interior::track_current_interior`
- `benilla_scene::portal_walk::compute_wmo_pvs`
- `terrain_stream::queries::update_current_area`

### World/DayNight

- `lighting::resolve::update_time_lighting`
- `lighting::resolve::apply_sky_backdrop`
- `clouds::tick_clouds`
- `interior::classify_entity_interior`
- `ffx_glow::sync_gain`
- `skybox::resolve_camera_skybox`
- `skybox::build_skyboxes`
- `skybox::resolve_skybox_weight`
- `skybox::animate_skyboxes`
- `sun::apply_celestial_visibility`
- `clouds::layer::apply_cloud_visibility`
- `sky::apply_sky_visibility`
- `sky::update_sky_colors`

### World/Weather

- `weather::weather_tick`

### World/World

- `area::world_area_step`
- `model_render::evict_model_materials`
- `model_render::scope_model_materials`
- `assets::evict_world_art`
- `assets::scope_world_art`
- `weather::precip::setup_precip`
- `weather::precip::gate_weather_indoors`
- `weather::precip::simulate_precip`
- `doodad_anim::lazy::reap_parked_rigs`
- `model_fade::arm_appear_fade`
- `aura_visual::refresh_base_alpha`
- `aura_visual::drain_aura_procs`
- `aura_visual::play_body_procs`
- `aura_visual::tick_body_procs`
- `aura_visual::apply_aura_anim_rate`
- `model_fade::apply_despawn_fade`
- `entity_shade::detect_shade_reclaims`
- `entity_shade::update_ground_shade`
- `interior::fold_node_light`
- `model_fade::retire_unit_appear_fade`
- `doodad_anim::light_anim::sample_light_anims`
- `clutter::update_clutter_materials`
- `clutter::stream_chunk_clutter`
- `clutter::evict_clutter_geometry`
- `clutter::scope_clutter_geometry`
- `wdl::stream_wdl`
- `liquid::drift::setup_drift`
- `liquid::drift::simulate_drift`
- `ffx_glow::sync_haze`
- `ffx_glow::sync_wave`
- `liquid::query::detect_submersion`
- `straddle::band_instances`
- `liquid::drift::configure_drift`
- `ffx_glow::ensure_ffx_glow`
- `terrain_stream::scope_placement_art`
- `entity_shade::census::census_shade_marks`
- `card_store::admit_stored_cards`

### World/Tail

- `sound::creature::taxi_calls`
- `vehicle::shot::send_trajectory_casts`
- `vehicle::targeting::update_trajectory_targeting`

### World/Facing

- `net::motion::facing::drive_display_facing`

### World/StateTimers

- `ui_notices::world_state_ui_timers`

### Engine, in no slot (13)

`avian3d::collision::collider::backend::init_collider_constructor_hierarchies`, `avian3d::collision::collider::backend::init_collider_constructors`, `bevy_app::terminal_ctrl_c_handler::TerminalCtrlCHandlerPlugin::exit_on_flag`, `bevy_core_pipeline::oit::check_msaa`, `bevy_pbr::atmosphere::environment::prepare_atmosphere_probe_components`, `bevy_render::view::window::screenshot::trigger_screenshots`, `bevy_sprite_render::tilemap_chunk::update_tilemap_chunk_indices`, `bevy_window::system::close_when_requested`, `perf::phases::stamp::{{closure}}`, `perf::phases::stamp::{{closure}}`, `perf::phases::stamp::{{closure}}`, `perf::phases::stamp::{{closure}}`, `perf::phases::stamp::{{closure}}`

### PostUpdate, Post/WorldUpdate, after every `Update` step (7 systems)

`ext_shadow::sync_shadow_light`, `ext_shadow::mute_non_casters`, `ext_shadow::mute_world_casters`, `ext_shadow::aim_shadow_light`, `ext_shadow::place_entity_casts`, `perf::census::transform_census`, `perf::census::transform_census_by_archetype`

### PostUpdate, Post/Scene, after every `Update` step (70 systems)

`camera_step::set_window_views`, `world_backdrop::track_render_size`, `world_backdrop::retarget_world_camera`, `terrain_stream::rescatter_clutter`, `rig_anim::place::place_movers<bevy_ecs::query::filter::With<benilla_world::rig_anim::place::SceneMover>>`, `model_fade::publish_model_alpha`, `entities::conform::conform_units`, `camera_shake::fire_kit_shakes`, `benilla_scene::occlusion::build_occlusion_queries`, `scene_keys::sync_bare_stalkers`, `benilla_scene::scene_cull::cull_scene_anim_list`, `doodad_anim::arm_doodads`, `doodad_anim::gate_doodad_anim`, `creature_anim::lod::gate_rig_animation`, `entities::apply_unit_base_model_hide`, `aura_visual::apply_aura_tint`, `creature_anim::breath::classify_breath`, `benilla_scene::scene_cull::gate_attached_children`, `rig_anim::player::advance_anim_clock`, `scene_keys::fire_scene_anim_keys`, `creature_anim::driver::drive_ended_units`, `creature_anim::driver::wound::play_key_wounds`, `ranged_flex::flex_ranged_props`, `entities::missile::latch_release_keys`, `creature_anim::drive_nock_latch`, `ranged_flex::reset_ranged_props_on_unnock`, `creature_anim::breath::fire_breath`, `creature_anim::impact::route_swing_impacts`, `entities::equipment::idle_roll::roll_item_idle`, `go_anim::retire_transient_anim`, `go_anim::drive_go_anim`, `rig_anim::pose::step_anim_players`, `rig_anim::pose::evaluate_rig_poses`, `rig_anim::global_seq::apply_global_sequences`, `entity_shade::shade_kept_again`, `model_render::park::park_hidden_parts`, `doodad_anim::mat_anim::sample_mat_anim`, `model_fade::apply_render_fade`, `entities::apply_unit_mat_alpha`, `aura_visual::apply_aura_alpha`, `player::camera::apply_self_model_fade`, `creature_anim::twist::apply_body_twist`, `creature_anim::wheels::spin_wheels`, `rig_anim::animate::animate_models`, `benilla_scene::wdl_cull::cull_horizon_areas`, `benilla_scene::liquid_cull::cull_liquid_surfaces`, `quest_markers::re_seat_cards`, `model_render::classify_water_side`, `benilla_scene::model_visibility::apply_model_visibility`, `model_render::take_up_shown`, `billboard::face_billboards`, `particles::buffer::begin_effect_frame`, `ground_fx::update_ground_fx_decals`, `ribbons::simulate_ribbons`, `particles::wire_child_emitters`, `particles::sim::simulate_particles`, `particles::model::update_model_particles`, `benilla_scene::portal_paint::paint_portal_views`, `sun::follow::follow_stars`, `sun::follow::follow_sun`, `sun::follow::follow_moons`, `sky::follow_camera`, `clouds::layer::follow_cloud_dome`, `skybox::follow_camera`, `weapon_trail::draw_weapon_trails`, `fishing_line::draw_fishing_lines`, `entities::chain_beam::simulate_chain_beams`, `target::highlight::apply_highlight`, `bowstring::draw_bowstrings`, `model_render::lazy::realize_bound`

### PostUpdate, Render/Ahead, after every `Update` step (1 systems)

`ui_text::engine::gpu::init`

### PostUpdate, Render/World, after every `Update` step (76 systems)

`death::drive_death_look`, `world_backdrop::claim_backdrop`, `ui_session::deliver_interact_cues`, `ui_title::feed_overhead_rows`, `nameplates::place_nameplates`, `raid_marks::place_raid_marks`, `benilla_assets::tex_filter::refresh_policy_materials`, `pipe_warm::run_warm_pass`, `capture::pin_scene`, `camera_shake::fire_shakes`, `sound::cinematic::drive_narration`, `sound::emitter_pool::follow_and_release_emitters`, `sound::anim_events::route_anim_events`, `sound::spell::route_spell_kit_sounds`, `sound::missile::route_missile_sounds`, `sound::creature::death_vocals`, `sound::creature::creature_anim_vocals`, `sound::creature::ai_reaction_vocals`, `sound::creature::pet_talk_vocals`, `sound::creature::pet_dismiss_sounds`, `sound::creature::fall_landing_vocals`, `sound::creature::creature_body_loops`, `sound::object_effect::run_object_effects`, `sound::combat::combat_sounds`, `sound::mount::dismount_sounds`, `sound::emote::emote_sounds`, `sound::greeting::play_select_greetings`, `sound::greeting::play_window_greetings`, `sound::greeting::stop_on_despawn`, `sound::sheathe::sheathe_sounds`, `sound::reverb::zone_reverb`, `sound::death_thud::death_thud_sounds`, `sound::footsteps::footstep_sounds`, `footstep_spray::spray_footsteps`, `footprints::spawn_footprints`, `sound::water::water_splashes`, `unit_liquid::state_foam_waters`, `water_fx::emit_water_foam`, `sound::emitter_pool::pump_emitters`, `sound::kit::pump_channels`, `ext_shadow::place_cascades`, `rig_rider::write_rig_riders`, `rig_palette::publish_rig_palettes`, `zfill::sync_zfill_twins`, `lighting::global_light::mark_drawn_lights`, `lighting::global_light::build_light_data`, `lighting::prop_probes::publish_prop_probes`, `weather::precip::push_precip`, `doodad_anim::mat_anim::tick_anim_materials`, `straddle::sync_straddle_twins`, `liquid::drift::push_drift`, `water_fx::push_water_foam`, `benilla_scene::static_gx::render::mark_world_camera`, `doodad_anim::mat_anim::probe::matanim_probe`, `rig_palette::census::census_rig_palettes`, `terrain_stream::merge::blob_vis::log_blob_vis`, `benilla_scene::model_visibility::trace::trace_model_visibility`, `benilla_scene::scene_draw::world_view::fill_world_views`, `far_wall::mint_far_wall_twins<bevy_pbr::extended_material::ExtendedMaterial<bevy_pbr::pbr_material::StandardMaterial, benilla_assets::materials::TerrainExtension>>`, `far_wall::mint_far_wall_twins<benilla_assets::materials::WowModelMaterial>`, `ext_shadow::narrow_cascade_frusta`, `benilla_scene::scene_draw::casters::fill_cascade_casters`, `benilla_scene::static_gx::bake::flush_static_gx`, `benilla_scene::static_gx::cull::cull_cells`, `benilla_scene::scene_draw::drawn::lower_flags`, `ext_shadow::trim_casters`, `benilla_scene::static_gx::render::publish_gx_world`, `lighting::group_lamps::pick_group_lamps`, `benilla_scene::occlusion::trace_occlusion_stats`, `pipe_warm::warm_effect_lane`, `blob_shadow::push_shadows`, `footprints::push_footprints`, `target::ring::push_ring`, `target::reticle::push_reticle`, `vehicle::targeting::push_trajectory_targeting`, `assets::release_unshown_sprites`

### PostUpdate, Render/UiBatches, after every `Update` step (7 systems)

`vplates::read_plate_cvars`, `vplates::drive_vplates`, `ui_script::extract::paint_script`, `ui_models::sync_tiles`, `ui_pass::clear_ui_overlays`, `minimap::probe_minimap_widget`, `minimap::draw_minimap`

### PostUpdate, Render/UiRender, after every `Update` step (46 systems)

`ui_stable::sync_stable_booth`, `perf::hud::pill_quads`, `combat_text::melee_impact_text`, `combat_text::float_combat_text`, `portrait::glue_booth::drive_create_test`, `ui_script::glue_scene::feed_stock_glue_preview`, `login::answer_glue`, `login::drive_policy`, `ui_gamma::follow_display_mode`, `ui_gamma::stamp_lane_gamma`, `ui_models::reap_tile_variants`, `portrait::light::reap_dead_variants`, `portrait::feed_gx_aspect`, `ui_char::sync_char_booth`, `ui_dressup::sync_dressup_booth`, `ui_companion::sync_companion_booth`, `ui_pet_doll::sync_pet_booth`, `ui_tabard::sync_tabard_booth`, `chat_bubble::draw_bubbles`, `ui_models::compose_tiles`, `portrait::glue_booth::show_create_test`, `pipe_warm::warm_ui_quad_lane`, `nameplates::drive_nameplates`, `raid_marks::drive_raid_marks`, `minimap::composite::drive_composite`, `portrait::bump_model_revision`, `portrait::test_bake::sync_test_portraits`, `portrait::sync_portraits`, `portrait::sync_paperdoll`, `portrait::sync_tabard_pane`, `portrait::sync_inspect_booth`, `portrait::sync_petdoll_booth`, `portrait::sync_creature_panes`, `portrait::glue_booth::sync_glue_scene`, `portrait::glue_booth::sync_glue_booth`, `portrait::glue_booth::sync_glue_ffx`, `portrait::glue_booth::pillarbox_glue_scene`, `portrait::glue_booth::sync_glue_pet`, `portrait::dressup::sync_dressup_booth`, `portrait::frame_units::frame_lights`, `portrait::booth::drive_booth_turn`, `portrait::gate_booth_cameras`, `portrait::booth::face_booth_billboards`, `portrait::booth::push_booth_mat_alpha`, `portrait::booth::push_booth_pane_emitters`, `portrait::booth::push_booth_pane_ribbons`

### PostUpdate, Render/Layers, after every `Update` step (12 systems)

`ui_movie::player::drive_movie`, `loading_screen::pick_ship_route`, `loading_screen::follow_ship_leg`, `loading_screen::drive_loading_screen`, `game_tip::drive_game_tip`, `loading_screen::paint_loading_screen`, `screen_fade::drive_cover`, `cinematic::start_pending`, `cinematic::feed_ui`, `cursor::macos::drive`, `player::setup::gate_world_camera`, `ui_pass::rebuild_ui_mesh`

### PostUpdate, Render/LayerFill, after every `Update` step (1 systems)

`benilla_scene::scene_draw::layers::fill_layer_views`

### PostUpdate, Render/Read, after every `Update` step (35 systems)

`debug_panel::feed_gated_egui_output`, `perf::hud::toggle_hud`, `perf::hud::refresh_hud_snapshot`, `perf::stats::sample_frame_time`, `perf::blend_check::track_additive_materials`, `perf::blend_check::report_blend_mismatches`, `preflight::camera_2d_msaa_agrees`, `preflight::report_session`, `perf::journal::journal_fps`, `portrait::log_booth_pose`, `portrait::test_bake::dump_booth_target`, `perf::census::count_mesh_events`, `perf::census::count_part_churn`, `perf::census::count_camera_changes`, `perf::census::row_bloat`, `perf::census::mesh_touch`, `perf::census::cpu_census::cpu_census`, `perf::crash_inject::crash_inject`, `capture::live_shot::fire_live_shot`, `capture::pick_probe::fire_pick`, `capture::phase_probe::collect_batches`, `capture::phase_probe::collect_emitters`, `capture::depth_probe::arm`, `capture::depth_probe::collect_quads`, `capture::probes::particle_census::fire_particle_census`, `capture::probes::lift_census::fire_lift_census`, `capture::probes::trail_census::fire_trail_census`, `capture::probes::visual_census::fire_unit_visuals`, `capture::probes::dress_census::fire_dress_census`, `capture::probes::world_census::fire_entity_census`, `capture::probes::same_frame::read_frame`, `capture::probes::sched_census::census_vantage::{{closure}}`, `capture::probes::sched_census::census_vantage::{{closure}}`, `capture::probes::live_fps::drive_live_fps`, `debug_panel::journal::record_casts`

### PostUpdate, Post/Present, after every `Update` step (12 systems)

`ui_text::engine::gpu::publish_sheet`, `game_loop::flush_at_present<bevy_image::image::Image>`, `game_loop::flush_at_present<bevy_mesh::mesh::Mesh>`, `game_loop::flush_at_present<bevy_pbr::pbr_material::StandardMaterial>`, `game_loop::flush_at_present<bevy_pbr::extended_material::ExtendedMaterial<bevy_pbr::pbr_material::StandardMaterial, benilla_assets::materials::TerrainExtension>>`, `game_loop::flush_at_present<benilla_assets::materials::WowModelMaterial>`, `game_loop::flush_at_present<bevy_pbr::extended_material::ExtendedMaterial<bevy_pbr::pbr_material::StandardMaterial, benilla_world::sky::SkyExt>>`, `game_loop::flush_at_present<bevy_pbr::extended_material::ExtendedMaterial<bevy_pbr::pbr_material::StandardMaterial, benilla_world::clouds::layer::CloudExt>>`, `game_loop::flush_at_present<bevy_pbr::extended_material::ExtendedMaterial<bevy_pbr::pbr_material::StandardMaterial, benilla_world::sun::materials::CelestialExt>>`, `game_loop::flush_at_present<bevy_pbr::extended_material::ExtendedMaterial<bevy_pbr::pbr_material::StandardMaterial, benilla_world::sun::materials::StarExt>>`, `game_loop::flush_at_present<bevy_pbr::extended_material::ExtendedMaterial<bevy_pbr::pbr_material::StandardMaterial, benilla_assets::materials::LiquidExt>>`, `game_loop::flush_at_present<benilla_app::ui_pass::UiQuadMaterial>`

## Modules (top-level, per crate)

> `(dev)`: compiled only with the `dev` feature. Test-only modules are left out.

- **benilla-adt** (lib.rs): combined_alpha
- **benilla-app** (lib.rs): account_data, addon_harness, area, area_poi, area_trigger, asset_churn (dev), async_clock, aura_visual, auto_combat, banned_addons, bindings, blob_shadow, bowstring, camera_shake, capture (dev), char_select, chat_bubble, chr_classes, cinematic, client_logs, combat_log, combat_text, console, crash, creature_anim, creature_type, cursor, cvars, death, debug_panel (dev), dev, entities, facet_objects, far_sight, fishing_line, footfall, footprints, footstep_spray, fps_limit, game_loop, game_plugins, game_tip, go_anim, go_difficulty, go_templates, hover_log (dev), item_names, items, loading_screen, local_state, locale_names, login, loose_files, minimap, model_frame, nameplates, names, net, npc_text, opaque2d, outdoor_pvp, pending_item_ops, perf, pipe_warm, player, poi_marker, portrait, preflight (dev), probe_shield (dev), query_cache, quest_markers, raid_marks, ranged_flex, realm_select, realmlist, run_mode, scene_keys, screen_fade, screen_layer, screenshot, script_calls, shaders, shutdown, smart_rect, sound, spell, startup_box, swing_refusal, target, text_filter, textinput, train, transport, tutorial, ui_achievement, ui_action, ui_arena, ui_arena_team, ui_auction, ui_aura, ui_bank, ui_barber, ui_battlefield, ui_battlefield_positions, ui_battlefield_score, ui_bind_confirm, ui_binder, ui_calendar, ui_cast, ui_char, ui_chat, ui_companion, ui_currency, ui_dialog_verbs, ui_dressup, ui_duel, ui_focus, ui_follow, ui_gamma, ui_glyph, ui_gm_ticket, ui_gossip, ui_guild, ui_guild_bank, ui_honor, ui_inspect, ui_instance, ui_item_text, ui_items, ui_layout, ui_lfg, ui_logout, ui_loot, ui_loot_roll, ui_macro, ui_mail, ui_merchant, ui_mirror, ui_models, ui_movie, ui_notices, ui_party, ui_pass, ui_pass_render, ui_pet, ui_pet_book, ui_pet_doll, ui_pet_stats, ui_petition, ui_quest, ui_quest_log, ui_quest_share, ui_quest_watch, ui_reputation, ui_rune, ui_saved, ui_script, ui_session, ui_shapeshift, ui_social, ui_socket, ui_spell_info, ui_spellbook, ui_stable, ui_summon, ui_tabard, ui_talent, ui_talent_wipe, ui_taxi, ui_text, ui_threat, ui_title, ui_tooltip, ui_totem, ui_trade, ui_tradeskill, ui_trainer, ui_transfer, ui_unit, ui_warden, ui_world_map, unit_auras, unit_liquid, vehicle, video, vplates, warden, wdb, weapon_trail, world_backdrop, world_state, world_state_ui
- **benilla-assets** (lib.rs): adt, anim_rng, blp, column_grid, coords, failed_texture, gpu_blp, m2, materials, minimap_grid, model, movement, spatial_cache, terrain, tex_filter, trace, wdt, wmo, world_assets
- **benilla-blp** (lib.rs): bc1
- **benilla-cinematics** (lib.rs): avi, bits, captions, coef, decoder, idct, mc, picture, tables
- **benilla-formats** (lib.rs): achievements, anim_data, area_group, area_poi, area_sound, area_table, area_trigger, auction_house, bank_bag_slot_prices, banned_addons, barber_shop_style, battlemaster_list, camera_shakes, cfg_categories, cfg_configs, chain, characters, chat_channels, chr_classes, cinematics, creature_families, creature_movement_info, creature_sound, creature_types, creatures, currency, dbc, dbc_layout, dbc_tables, death_thud, declined_words, destructible_model_data, dungeon_encounter, dungeon_map, durability, elevators, emit_timing, emote_text, emotes, environmental_damage, exhaustion, factions, footsteps, game_tables, game_tips, gameobject_art_kit, gameobjects, garble, gem_properties, glyphs, gm_survey, gm_ticket_category, ground_effects, holidays, install, item_extended_cost, item_limit_category, item_random_properties, item_sounds, item_visuals, itembagfamily, itemclass, items, itemsets, itemsubclass, languages, lfg_dungeons, light, liquid, liquid_type, loading_screen, locale, lock, lock_type, macro_icons, mail_templates, map_difficulty, maps, material, minimap_translate, models, movie, npc_greeting, object_effects, packages, page_text_material, paperdoll_item_frame, particles, pe, pet_stats, power_display, quest_headers, quest_info, quest_rewards, race_creature_type, race_pvp_team, race_sound, ribbons, scaling_stats, screen_effect, server_messages, ship_route, skill_lines, sound_advanced, sound_entries, sound_filter, sound_provider, spell_difficulty, spell_focus, spell_mechanic, spell_rune_cost, spell_visual, spells, stable_slot_prices, startup_strings, stationery, string_lookups, summon_properties, talents, taxi, taxi_nodes, taxi_path, terrain, text_filter_lists, tga, totem_category, transport_period, transports, unit_blood, value_track, vehicle, vocal_ui_sounds, wdl, weapon_impact, weapon_swing, weather, wmo_area, world_map_area, world_map_continent, world_map_overlay, world_map_transforms, world_state_ui, world_state_zone_sounds, wow_ini, zone_map
- **benilla-m2** (lib.rs): error, fixture, model, skin, timeline, track
- **benilla-movement** (lib.rs): apply, blend, block, body, camera, contact, doodad, facet, fall, falling, flags, floor, frame, gather, ground, link, liquid, lists, map, math, matrix, monster, object, plot, portal, push, query, resolve, spline, sse, step, sweep, terrain, trace, verbs, visited, walkable, wmo, world, x87
- **benilla-mpq** (lib.rs): crypto
- **benilla-protocol** (lib.rs): auth, events, guid, messages, wire, world
- **benilla-scene** (lib.rs): exterior_cull, frame_marks, instruments (dev), liquid_cull, model_visibility, occlusion, portal_paint, portal_walk, scene_cull, scene_doodads, scene_draw, scene_list, shaders, static_gx, wdl_cull
- **benilla-srp** (lib.rs): session_proof, wotlk_header
- **benilla-ui** (lib.rs): bindings_xml, civil, declension, framexml, justify, language, layout, loader, locale, markup, messages, names, order, script, source, status, strings, toc, widget
- **benilla-visual** (lib.rs): relight
- **benilla-warden** (lib.rs): checks, known
- **benilla-world** (lib.rs): art_scope, assets, bgwin, billboard, boot, build_id, camera_step, card_store, clouds, clutter, collision, decal, dev_state, doodad_anim, entity_shade, ext_shadow, fanout, far_wall, ffx_glow, final_pass, frame_pace, ground_fx, held_state, inline_view, instance_tint, instruments (dev), interact, interior, layout_keys, lighting, liquid, log_ring, mac_quit, mat_anim_table, mesh_tag, model_fade, model_forms, model_render, modkeys, particles, ribbons, ride_frame, rig_anim, rig_palette, rig_rider, scene_draw, scene_list, schedule, shaders, sky, sky_order, skybox, static_gx, static_merge, straddle, sun, surface, terrain_stream, thread_qos, view, vis_chain, water_fx, wdl, weather, wmo_portal, world_census, world_map, world_plugins, world_point, world_unit, worldview, zfill

## Binaries

- `benilla` (in benilla)
- `benilla-auth` (in benilla-protocol)
- `benilla-extract` (in benilla-formats)
- `benilla-visual` (in benilla-visual)
- `benilla-world` (in benilla-protocol)
- `benilla-worldview` (in benilla-worldview)
- `benilla-xtask` (in benilla-xtask)
- `blpx` (in benilla-blp)
- `mpqx` (in benilla-formats)

## Examples (`cargo run -p <crate> --example <name>`)

- **benilla-app**: addon_harness, extended_launcher
- **benilla-assets**: face_facing_at
- **benilla-cinematics**: frame_hashes
- **benilla-formats**: area_trigger_at, batch_alpha, batch_lit, clutter_cut, clutter_size, clutter_state, dbc_head, dump_anim_names, dump_bone_keys, dump_emitters, dump_file, dump_model_anim, emdump, eye_burial_anim, eye_quad_pass, fade_bucket, gseqdump, impass_here, list_chain, m2_shared_section, mm_seam_probe, mm_water_pin, order_probe, png_disc, read_m2, scan_events, seamswing, spell_interrupt, spell_row, srci_dump, surface_here, water_here, what_is_here, where, which_archive, wmo_antiportal_census, wmo_bsp, wmo_chunk_census, wmo_collision_cost, wmo_coplanar, wmo_dark_floors, wmo_doubled, wmo_liquid_arms, wmo_liquid_scope, wmo_mocv, wmo_ownerless_pools
- **benilla-m2**: dump_attach, dump_skin, dump_verts
- **benilla-mpq**: mpqcat
- **benilla-protocol**: addon_chat_probe, cooldown_probe, faction_probe, horde_chat_probe, login_refusal_probe, make_account, park_probe, seed_classes, srp_encoding_probe, version_check_probe
- **benilla-srp**: provision_probe
- **benilla-ui**: dump_globals, dump_widget_methods

## WGSL shaders (`crates/*/src/shaders/`, embedded)

- `embedded://benilla_app/shaders/ui_gamma.wgsl`
- `embedded://benilla_app/shaders/ui_pass.wgsl`
- `embedded://benilla_app/shaders/ui_quad.wgsl`
- `embedded://benilla_assets/shaders/liquid.wgsl`
- `embedded://benilla_assets/shaders/terrain.wgsl`
- `embedded://benilla_assets/shaders/wdl.wgsl`
- `embedded://benilla_assets/shaders/wow_model.wgsl`
- `embedded://benilla_assets/shaders/wow_model_shadow.wgsl`
- `embedded://benilla_assets/shaders/wow_shadow.wgsl`
- `embedded://benilla_scene/shaders/static_gx.wgsl`
- `embedded://benilla_world/shaders/celestial.wgsl`
- `embedded://benilla_world/shaders/cloud.wgsl`
- `embedded://benilla_world/shaders/ffx_glow.wgsl`
- `embedded://benilla_world/shaders/ground_map.wgsl`
- `embedded://benilla_world/shaders/sky.wgsl`
- `embedded://benilla_world/shaders/sky_vertex.wgsl`
- `embedded://benilla_world/shaders/star.wgsl`
- `embedded://benilla_world/shaders/wow_effect.wgsl`

## Instruments — `$WOW_*` switches (env-var read sites)

> The headless/dev instrument fleet, discovered from the code: every `WOW_*` env var
> some `.rs` reads, and where it's read — the doc comment at the read site is the
> semantics. (The in-window surfaces — the Ctrl+Shift dev-chord overlays — are plugins
> above; this indexes the switches that don't announce themselves.)

- `WOW_ADDON_PROBE_AWAIT_INVITE` — benilla-protocol/examples/addon_chat_probe.rs
- `WOW_ADDON_PROBE_TRACE` — benilla-protocol/examples/addon_chat_probe.rs
- `WOW_ALLOW_ACCOUNT` — benilla-app/src/run_mode.rs
- `WOW_AMBIGUITY_DUMP` — benilla-app/src/game_plugins.rs
- `WOW_ANIM_COST` — benilla-app/src/creature_anim/driver.rs
- `WOW_ANIM_PARK_ALL` — benilla-app/src/creature_anim/lod.rs
- `WOW_ANIM_TRACE_ALL` — benilla-app/src/creature_anim/driver.rs
- `WOW_API_DUMP` — benilla-app/tests/world_api_wall.rs
- `WOW_ARCH_CENSUS` — benilla-app/src/perf/mod.rs
- `WOW_ART_RADIUS` — benilla-world/src/art_scope.rs
- `WOW_ASSET_CHURN` — benilla-app/src/asset_churn.rs
- `WOW_ASSET_DUMP` — benilla-app/src/capture/probes/live_fps.rs
- `WOW_AUDIO_LIVE` — benilla-app/src/sound/output/mod.rs
- `WOW_AUDIO_NO_RT` — benilla-app/src/sound/output/mod.rs
- `WOW_AUDIT_START` — benilla-scene/src/portal_walk/audit/mod.rs
- `WOW_AUDIT_WMO` — benilla-scene/src/portal_walk/audit/mod.rs
- `WOW_BARE_DOODAD_COLLIDERS` — benilla-world/src/terrain_stream/collider.rs
- `WOW_BG` — benilla-world/src/bgwin.rs
- `WOW_BILLBOARD_CARDS` — benilla-world/src/terrain_stream/spawn/assemble.rs
- `WOW_BLOB_VIS` — benilla-world/src/terrain_stream/merge/blob_vis.rs
- `WOW_BLOB_VIS_UID` — benilla-world/src/terrain_stream/merge/blob_vis.rs
- `WOW_BODY_COST` — benilla-app/src/net/motion/body.rs
- `WOW_BODY_TRACE` — benilla-app/src/net/motion/body.rs
- `WOW_BOOTH_DUMP` — benilla-app/src/portrait/mod.rs, benilla-app/src/portrait/test_bake.rs
- `WOW_BOOTH_LOG` — benilla-app/src/portrait/mod.rs
- `WOW_BUBBLE_TRACE` — benilla-app/src/chat_bubble.rs
- `WOW_CAM_CHANGED` — benilla-app/src/perf/mod.rs
- `WOW_CAM_DUMP` — benilla-app/src/player/camera.rs
- `WOW_CAPTURE` — benilla-app/src/capture/mod.rs, benilla-app/src/cvars/mod.rs, benilla-app/src/lib.rs, benilla-app/src/local_state.rs, benilla-app/src/login/mod.rs, benilla-app/src/loose_files.rs, benilla-app/src/net.rs, benilla-app/src/run_mode.rs, benilla-app/src/sound/mod.rs, benilla-app/src/ui_chat/settings.rs, benilla-app/src/ui_chat/tests.rs, benilla-app/src/ui_saved.rs, benilla-app/src/ui_script/addons.rs, benilla-app/src/ui_script/characterization_tests.rs, benilla-app/src/ui_script/layer_tests.rs, benilla-app/src/ui_script/lifecycle.rs, benilla-app/src/ui_script/mod.rs, benilla-app/src/ui_script/world_entry_tests.rs, benilla-app/src/video.rs, benilla-world/src/bgwin.rs, benilla-world/src/clouds/mod.rs, benilla-world/src/dev_state.rs
- `WOW_CAPTURE_AGE` — benilla-app/src/capture/mod.rs
- `WOW_CAPTURE_DEADLINE` — benilla-app/src/capture/mod.rs
- `WOW_CAPTURE_OUT` — benilla-app/src/capture/mod.rs
- `WOW_CAPTURE_STABLE` — benilla-app/src/capture/mod.rs
- `WOW_CAST_TRACE` — benilla-app/src/net.rs
- `WOW_CHAR` — benilla-app/src/capture/realm_walk.rs, benilla-app/src/cvars/mod.rs, benilla-app/src/login/mod.rs, benilla-app/src/net.rs, benilla-app/src/run_mode.rs
- `WOW_CHARCREATE_PICK` — benilla-app/src/capture/glue_create.rs
- `WOW_CLOCK` — benilla-world/src/dev_state.rs
- `WOW_CLOUD_DUMP` — benilla-world/src/clouds/mod.rs
- `WOW_CLUSTERS` — benilla-app/src/player/setup.rs
- `WOW_CLUTTER_ALPHA` — benilla-world/src/clutter.rs
- `WOW_CLUTTER_DENSITY` — benilla-app/src/cvars/mod.rs, benilla-app/src/lib.rs, benilla-world/src/clutter.rs
- `WOW_CLUTTER_FADE` — benilla-world/src/clutter.rs
- `WOW_COLUMN_COST` — benilla-assets/src/column_grid.rs
- `WOW_COMPUTE_THREADS` — benilla-world/src/boot.rs
- `WOW_CPU_CENSUS` — benilla-app/src/perf/census.rs
- `WOW_CRASH_INJECT` — benilla-app/src/perf/crash_inject.rs
- `WOW_CREATE_SPLINE` — benilla-app/src/net/motion/spline.rs
- `WOW_CREATE_TEST` — benilla-app/src/portrait/glue_booth.rs, benilla-app/src/portrait/mod.rs, benilla-world/src/bgwin.rs
- `WOW_CULLDUMP` — benilla-scene/src/portal_walk/mod.rs
- `WOW_CURSOR_TRACE` — benilla-app/src/cursor.rs
- `WOW_DATA` — benilla-formats/src/install.rs, benilla-formats/tests/project_folder.rs, benilla-formats/tests/wow_data_env.rs, benilla-formats/tests/wow_data_none.rs
- `WOW_DEPTH` — benilla-app/src/capture/depth_probe.rs, benilla-app/src/dev.rs, benilla-scene/src/static_gx/render.rs, benilla-world/src/bgwin.rs
- `WOW_DEPTH_AFTER` — benilla-app/src/capture/depth_probe.rs
- `WOW_DEPTH_AT` — benilla-app/src/capture/depth_probe.rs
- `WOW_DEPTH_COUNT` — benilla-app/src/capture/depth_probe.rs
- `WOW_DEPTH_QUADS` — benilla-app/src/capture/depth_probe.rs, benilla-app/src/dev.rs
- `WOW_DITHER` — benilla-world/src/ffx_glow.rs
- `WOW_DORMANT` — benilla-world/src/terrain_stream/spawn/dormancy.rs
- `WOW_DPI` — benilla-app/src/video.rs
- `WOW_DRESS_CENSUS` — benilla-app/src/capture/probes/dress_census.rs, benilla-app/src/dev.rs
- `WOW_DRESS_CENSUS_RADIUS` — benilla-app/src/capture/probes/dress_census.rs
- `WOW_DRIFT_DUMP` — benilla-world/src/liquid/drift.rs
- `WOW_DUMP_TILE` — benilla-scene/src/portal_walk/audit/light_probe.rs
- `WOW_EFFECT_TRACE` — benilla-world/src/particles/render.rs
- `WOW_EMIT_DUMP` — benilla-world/src/particles/emitdump.rs
- `WOW_ENTITY_CENSUS` — benilla-app/src/capture/probes/world_census.rs, benilla-app/src/dev.rs
- `WOW_EXT_SHADOW` — benilla-app/src/cvars/mod.rs, benilla-world/src/ext_shadow.rs
- `WOW_FACET_PROBE` — benilla-app/src/player/facet_probe.rs
- `WOW_FACET_REPLAY` — benilla-world/src/terrain_stream/facets/tests.rs
- `WOW_FADE_NEAR` — benilla-world/src/terrain_stream/spawn/mod.rs
- `WOW_FARCLIP` — benilla-app/src/cvars/mod.rs, benilla-world/src/view.rs
- `WOW_FAR_WALL` — benilla-assets/src/materials.rs
- `WOW_FIXED_DT` — benilla-world/src/frame_pace.rs
- `WOW_FOG_DUMP` — benilla-world/src/lighting/resolve.rs, benilla-world/src/liquid/query.rs
- `WOW_FOLLOW_TRACE` — benilla-app/src/player/follow.rs
- `WOW_FORCE_SUB` — benilla-world/src/liquid/mod.rs
- `WOW_FPS_JOURNAL` — benilla-app/src/perf/journal.rs
- `WOW_FPS_PROBE` — benilla-app/src/capture/mod.rs
- `WOW_FRAME_FLOOR_DUMP` — benilla-app/src/game_plugins.rs
- `WOW_FRAME_PHASES` — benilla-app/src/perf/phases.rs
- `WOW_FREEZE_UI_MESH` — benilla-app/src/ui_pass.rs
- `WOW_FX_AGE` — benilla-app/src/capture/mod.rs
- `WOW_FX_AT` — benilla-app/src/capture/mod.rs
- `WOW_FX_AZ` — benilla-app/src/capture/mod.rs
- `WOW_FX_CENSUS` — benilla-app/src/capture/probes/fx_draw_census.rs
- `WOW_FX_CPU` — benilla-world/src/particles/sim.rs
- `WOW_FX_DISPLAY` — benilla-app/src/capture/mod.rs
- `WOW_FX_DIST` — benilla-app/src/capture/mod.rs
- `WOW_FX_EL` — benilla-app/src/capture/mod.rs
- `WOW_FX_FLY` — benilla-app/src/capture/mod.rs
- `WOW_FX_GO` — benilla-app/src/capture/mod.rs
- `WOW_FX_GO_STATE` — benilla-app/src/capture/mod.rs
- `WOW_FX_GO_TYPE` — benilla-app/src/capture/mod.rs
- `WOW_FX_GROUND` — benilla-app/src/capture/mod.rs
- `WOW_FX_HOLD` — benilla-app/src/capture/mod.rs
- `WOW_FX_MINUTE` — benilla-app/src/capture/mod.rs
- `WOW_FX_MODEL` — benilla-app/src/capture/mod.rs
- `WOW_FX_SCALE` — benilla-app/src/capture/mod.rs
- `WOW_FX_TURN` — benilla-app/src/capture/mod.rs
- `WOW_FX_UP` — benilla-app/src/capture/mod.rs
- `WOW_FX_YAW` — benilla-app/src/capture/mod.rs
- `WOW_GHOST_PROBE` — benilla-app/src/death/mod.rs
- `WOW_GLYPH_CACHE` — benilla-app/src/ui_text/engine/gpu.rs
- `WOW_GM` — benilla-app/src/probe_shield.rs
- `WOW_GOD` — benilla-app/src/preflight.rs, benilla-app/src/probe_shield.rs
- `WOW_GPU_MS` — benilla-app/src/perf/gpu.rs
- `WOW_GPU_PASSES` — benilla-app/src/perf/journal.rs
- `WOW_GX_CENSUS` — benilla-scene/src/static_gx/cull.rs
- `WOW_GX_FADE_TRACE` — benilla-scene/src/static_gx/cull.rs
- `WOW_GX_PERF` — benilla-scene/src/static_gx/mod.rs
- `WOW_HIT_COST` — benilla-app/src/ui_script/input.rs
- `WOW_HOST` — benilla-app/src/cvars/mod.rs, benilla-app/src/realmlist.rs, benilla-protocol/src/bin/benilla-world/main.rs
- `WOW_HOVER_LOG` — benilla-app/src/hover_log.rs
- `WOW_HOVER_LOG_REPORT` — benilla-app/src/lib.rs
- `WOW_HOVER_PROBE` — benilla-app/src/target/hover_probe.rs
- `WOW_INDIRECT` — benilla-world/src/world_plugins.rs
- `WOW_INSTALL` — benilla-formats/src/install.rs
- `WOW_INTERIOR_COST` — benilla-world/src/interior.rs
- `WOW_INTERIOR_LOG` — benilla-world/src/entity_shade.rs, benilla-world/src/interior.rs, benilla-world/src/model_fade.rs
- `WOW_IO_BUFFER` — benilla-app/src/sound/mixer.rs
- `WOW_JITTER` — benilla-app/src/capture/probes/jitter.rs, benilla-app/src/dev.rs
- `WOW_JITTER_RAW` — benilla-app/src/capture/probes/jitter.rs
- `WOW_LAYER_BLEND` — benilla-assets/src/materials.rs
- `WOW_LAYOUT_DERIVE_TRACE` — benilla-ui/src/script/model.rs
- `WOW_LAYOUT_PROF` — benilla-ui/src/script/layout.rs
- `WOW_LAYOUT_TOUCH_TRACE` — benilla-ui/src/script/model.rs
- `WOW_LAYOUT_VERIFY` — benilla-ui/src/script/layout.rs
- `WOW_LIFT_CENSUS` — benilla-app/src/capture/probes/lift_census.rs, benilla-app/src/dev.rs
- `WOW_LIGHT_AT` — benilla-scene/src/portal_walk/audit/light_probe.rs
- `WOW_LIGHT_DUMP` — benilla-world/src/lighting/global_light.rs, benilla-world/src/lighting/resolve.rs
- `WOW_LIGHT_GRID` — benilla-scene/src/portal_walk/audit/light_probe.rs
- `WOW_LIQUID_DC` — benilla-assets/src/world_assets/images.rs
- `WOW_LIVE_FPS` — benilla-app/src/capture/probes/live_fps.rs, benilla-app/src/dev.rs, benilla-world/src/bgwin.rs
- `WOW_LIVE_FPS_AT` — benilla-app/src/capture/probes/live_fps.rs
- `WOW_LIVE_FPS_MOVE` — benilla-app/src/capture/probes/live_fps.rs
- `WOW_LIVE_SHOT` — benilla-app/src/capture/live_shot.rs, benilla-app/src/dev.rs
- `WOW_LIVE_SHOT_AT` — benilla-app/src/capture/live_shot.rs
- `WOW_LIVE_SHOT_COUNT` — benilla-app/src/capture/live_shot.rs
- `WOW_LIVE_SHOT_EVERY` — benilla-app/src/capture/live_shot.rs
- `WOW_LOGOUT_SMOKE` — benilla-app/src/dev.rs, benilla-world/src/bgwin.rs
- `WOW_MAP` — benilla-app/src/capture/mod.rs, benilla-world/src/world_map.rs
- `WOW_MATANIM_DUTY` — benilla-world/src/doodad_anim/mat_anim.rs
- `WOW_MATANIM_LIVE` — benilla-world/src/doodad_anim/mat_anim.rs
- `WOW_MATANIM_PROBE` — benilla-world/src/doodad_anim/mat_anim/probe.rs
- `WOW_MERGED_FADE` — benilla-assets/src/materials.rs
- `WOW_MERGED_SLOT` — benilla-assets/src/materials.rs
- `WOW_MERGE_CENSUS` — benilla-world/src/static_merge.rs
- `WOW_MERGE_FADERS` — benilla-world/src/terrain_stream/merge.rs
- `WOW_MESH_EVENTS` — benilla-app/src/perf/mod.rs
- `WOW_MESH_HOLDERS` — benilla-app/src/perf/mod.rs
- `WOW_MESH_TOUCH` — benilla-app/src/perf/mod.rs
- `WOW_MIX_TAP` — benilla-app/src/sound/mix_tap.rs
- `WOW_MM_BLIP_PROBE` — benilla-app/src/minimap/blips/mod.rs, benilla-app/src/minimap/mod.rs, benilla-world/src/bgwin.rs
- `WOW_MM_PROBE` — benilla-app/src/capture/mod.rs, benilla-app/src/dev.rs, benilla-world/src/bgwin.rs
- `WOW_MM_STATS` — benilla-app/src/minimap/mod.rs
- `WOW_MM_ZOOM` — benilla-app/src/minimap/mod.rs
- `WOW_MOUSE_NOT_FOUND` — benilla-app/src/ui_script/reference_ui.rs
- `WOW_MOVE_SPEED` — benilla-app/src/player/setup.rs
- `WOW_MOVE_TRACE` — benilla-assets/src/trace.rs
- `WOW_MOVE_TRACE_TAGS` — benilla-assets/src/trace.rs
- `WOW_MSAA` — benilla-app/src/cvars/mod.rs, benilla-world/src/view.rs
- `WOW_MT_EXTRACT` — benilla-app/src/lib.rs
- `WOW_MT_FIXED` — benilla-app/src/lib.rs
- `WOW_MT_FRAME_EDGES` — benilla-app/src/lib.rs
- `WOW_MT_PREUPDATE` — benilla-app/src/lib.rs
- `WOW_MT_UPDATE` — benilla-app/src/lib.rs
- `WOW_NODE_PROBE` — benilla-world/src/bgwin.rs
- `WOW_NOPORTALCULL` — benilla-world/src/dev_state.rs
- `WOW_NOSOUND` — benilla-app/src/sound/mod.rs
- `WOW_NOVSYNC` — benilla-app/src/video.rs, benilla-world/src/worldview.rs
- `WOW_NO_ALPHATEST` — benilla-world/src/model_render.rs
- `WOW_NO_ANIM_LOD` — benilla-app/src/creature_anim/lod.rs, benilla-app/src/lib.rs
- `WOW_NO_BC` — benilla-assets/src/gpu_blp.rs
- `WOW_NO_DOODAD_BODIES` — benilla-world/src/terrain_stream/collider.rs
- `WOW_NO_FFX` — benilla-world/src/ffx_glow.rs
- `WOW_NO_FRAME_PACE` — benilla-world/src/frame_pace.rs
- `WOW_NO_HULL_WELD` — benilla-world/src/terrain_stream/weld.rs
- `WOW_NO_INDIRECT` — benilla-app/src/player/setup.rs
- `WOW_NO_LIQUID` — benilla-world/src/liquid/mod.rs
- `WOW_NO_MESH_PARK` — benilla-world/src/model_render/park.rs
- `WOW_NO_MOUNT_TILT` — benilla-app/src/entities/conform.rs
- `WOW_NO_PARTICLES` — benilla-world/src/liquid/drift.rs, benilla-world/src/particles.rs, benilla-world/src/ribbons.rs
- `WOW_NO_RIDE_FRAME` — benilla-world/src/ride_frame.rs
- `WOW_NO_RIG_REBASE` — benilla-world/src/rig_palette.rs
- `WOW_NO_TILE_CELLS` — benilla-world/src/terrain_stream/furnish.rs
- `WOW_NO_TILE_DROP` — benilla-world/src/terrain_stream.rs
- `WOW_NO_TWIST` — benilla-app/src/creature_anim/twist.rs
- `WOW_OCCLUSION_STATS` — benilla-scene/src/instruments.rs
- `WOW_PANEL` — benilla-world/src/dev_state.rs
- `WOW_PARTICLE_CENSUS` — benilla-app/src/capture/probes/particle_census.rs, benilla-app/src/dev.rs, benilla-world/src/bgwin.rs
- `WOW_PARTICLE_DEPTHDUMP` — benilla-world/src/particles/depthdump.rs
- `WOW_PARTICLE_DEPTHDUMP_BONES` — benilla-world/src/particles/depthdump.rs
- `WOW_PARTICLE_FLAT` — benilla-world/src/particles/render.rs
- `WOW_PARTICLE_NODEPTH` — benilla-world/src/particles/render.rs
- `WOW_PART_CHURN` — benilla-app/src/perf/mod.rs
- `WOW_PASS` — benilla-app/src/login/mod.rs, benilla-app/src/net.rs, benilla-app/src/run_mode.rs, benilla-protocol/examples/login_refusal_probe.rs, benilla-protocol/examples/park_probe.rs
- `WOW_PERF_HUD` — benilla-app/src/perf/hud.rs
- `WOW_PHASE` — benilla-app/src/capture/phase_probe.rs, benilla-app/src/dev.rs, benilla-world/src/bgwin.rs
- `WOW_PHASE_AT` — benilla-app/src/capture/phase_probe.rs
- `WOW_PHASE_COUNT` — benilla-app/src/capture/phase_probe.rs
- `WOW_PHYS_HZ` — benilla-world/src/world_plugins.rs
- `WOW_PICK` — benilla-app/src/capture/pick_probe.rs, benilla-app/src/dev.rs, benilla-world/src/bgwin.rs
- `WOW_PICK_AT` — benilla-app/src/capture/pick_probe.rs
- `WOW_PICK_COUNT` — benilla-app/src/capture/pick_probe.rs
- `WOW_PICK_EVERY` — benilla-app/src/capture/pick_probe.rs
- `WOW_PIN_ASPECT` — benilla-scene/src/portal_walk/audit/pin.rs
- `WOW_PIN_COL` — benilla-scene/src/portal_walk/audit/pin.rs
- `WOW_PIN_EYE` — benilla-scene/src/portal_walk/audit/pin.rs
- `WOW_PIN_FLOOR` — benilla-scene/src/portal_walk/audit/pin.rs
- `WOW_PIN_FOVY` — benilla-scene/src/portal_walk/audit/pin.rs
- `WOW_PIN_LOOK` — benilla-scene/src/portal_walk/audit/pin.rs
- `WOW_PIN_MAP` — benilla-scene/src/portal_walk/audit/pin.rs
- `WOW_PIN_SITE` — benilla-scene/src/portal_walk/audit/pin.rs
- `WOW_PIN_TILE` — benilla-scene/src/portal_walk/audit/pin.rs
- `WOW_PIN_UID` — benilla-scene/src/portal_walk/audit/pin.rs
- `WOW_PIN_WMO` — benilla-scene/src/portal_walk/audit/pin.rs
- `WOW_PIPE_TRACE` — benilla-app/src/pipe_warm/mod.rs
- `WOW_POINTS_DUMP` — benilla-world/src/lighting/global_light.rs
- `WOW_PORTRAIT_TEST` — benilla-app/src/portrait/mod.rs, benilla-app/src/portrait/test_bake.rs, benilla-world/src/bgwin.rs
- `WOW_PORTRAIT_TEST_SKIN` — benilla-app/src/portrait/test_bake.rs
- `WOW_PROBE` — benilla-app/src/dev.rs, benilla-app/src/lib.rs, benilla-world/src/bgwin.rs
- `WOW_PROBE_AS` — benilla-app/src/run_mode.rs
- `WOW_PROBE_AUCTION` — benilla-app/src/dev.rs
- `WOW_PROBE_AUCTION_KEEP` — benilla-app/src/capture/probe_auction.rs
- `WOW_PROBE_BANK` — benilla-app/src/dev.rs
- `WOW_PROBE_BG` — benilla-app/src/capture/probe_bg.rs, benilla-app/src/dev.rs
- `WOW_PROBE_BGQUEUE` — benilla-app/src/dev.rs
- `WOW_PROBE_BG_SAMPLES` — benilla-app/src/capture/probe_bg.rs
- `WOW_PROBE_BINDER` — benilla-app/src/dev.rs
- `WOW_PROBE_BOOK` — benilla-app/src/dev.rs
- `WOW_PROBE_CAM` — benilla-app/src/capture/probe_cam.rs
- `WOW_PROBE_CHARCREATE` — benilla-app/src/capture/probe_charcreate.rs, benilla-app/src/dev.rs, benilla-app/src/run_mode.rs
- `WOW_PROBE_CHARCREATE_KEEP` — benilla-app/src/capture/probe_charcreate.rs
- `WOW_PROBE_CHARTER` — benilla-app/src/dev.rs
- `WOW_PROBE_CHAT` — benilla-app/src/capture/probes/act.rs, benilla-app/src/dev.rs
- `WOW_PROBE_CHAT_AT` — benilla-app/src/capture/probes/act.rs
- `WOW_PROBE_CHAT_EVERY` — benilla-app/src/capture/probes/act.rs
- `WOW_PROBE_CHEST` — benilla-app/src/capture/probe_chest.rs, benilla-app/src/dev.rs
- `WOW_PROBE_CLAM` — benilla-app/src/capture/probe_clam.rs, benilla-app/src/dev.rs
- `WOW_PROBE_CONTINUOUS` — benilla-app/src/dev.rs
- `WOW_PROBE_DOCK` — benilla-app/src/capture/probe_crossing.rs
- `WOW_PROBE_DRAG` — benilla-app/src/capture/probes/act.rs, benilla-app/src/dev.rs
- `WOW_PROBE_DRAG_AT` — benilla-app/src/capture/probes/act.rs
- `WOW_PROBE_DRAG_LUA` — benilla-app/src/capture/probes/act.rs
- `WOW_PROBE_DRAG_STEP` — benilla-app/src/capture/probes/act.rs
- `WOW_PROBE_EXIT_AT` — benilla-app/src/capture/probes/run.rs, benilla-app/src/dev.rs
- `WOW_PROBE_GLUE_LUA` — benilla-app/src/capture/probes/act.rs, benilla-app/src/dev.rs
- `WOW_PROBE_GLUE_LUA_AT` — benilla-app/src/capture/probes/act.rs
- `WOW_PROBE_GLUE_SHOT` — benilla-app/src/capture/probes/act.rs
- `WOW_PROBE_GLUE_SHOT_AFTER` — benilla-app/src/capture/probes/act.rs
- `WOW_PROBE_GMTICKET` — benilla-app/src/dev.rs
- `WOW_PROBE_GOQUEST` — benilla-app/src/capture/probe_goquest.rs, benilla-app/src/dev.rs
- `WOW_PROBE_HOVER` — benilla-app/src/capture/probes/act.rs, benilla-app/src/dev.rs
- `WOW_PROBE_HOVER_AT` — benilla-app/src/capture/probes/act.rs
- `WOW_PROBE_HOVER_DUTY` — benilla-app/src/capture/probes/act.rs
- `WOW_PROBE_HOVER_JITTER` — benilla-app/src/capture/probes/act.rs
- `WOW_PROBE_HOVER_STEP` — benilla-app/src/capture/probes/act.rs
- `WOW_PROBE_INTERACT` — benilla-app/src/capture/probe_interact.rs, benilla-app/src/dev.rs
- `WOW_PROBE_KEY` — benilla-app/src/capture/probes/act.rs, benilla-app/src/dev.rs
- `WOW_PROBE_KEY_GLUE` — benilla-app/src/capture/probes/act.rs
- `WOW_PROBE_LOOK` — benilla-app/src/capture/probe_look.rs
- `WOW_PROBE_LOOT` — benilla-app/src/dev.rs
- `WOW_PROBE_LUA` — benilla-app/src/capture/probes/act.rs, benilla-app/src/dev.rs
- `WOW_PROBE_LUA_AGAIN` — benilla-app/src/capture/probes/act.rs
- `WOW_PROBE_LUA_AT` — benilla-app/src/capture/probes/act.rs
- `WOW_PROBE_MAIL` — benilla-app/src/capture/probe_mail.rs, benilla-app/src/dev.rs
- `WOW_PROBE_MAIL_WAIT` — benilla-app/src/capture/probe_mail.rs
- `WOW_PROBE_MODEL_CAMERA` — benilla-app/src/dev.rs
- `WOW_PROBE_NAME_TRACE` — benilla-app/src/nameplates.rs
- `WOW_PROBE_PARK` — benilla-app/src/capture/probes/run.rs
- `WOW_PROBE_PITCH` — benilla-app/src/capture/probe_pitch.rs
- `WOW_PROBE_RESIZE` — benilla-app/src/capture/probes/run.rs, benilla-app/src/dev.rs
- `WOW_PROBE_SERVICE` — benilla-app/src/dev.rs
- `WOW_PROBE_SHARED_SKIN` — benilla-app/src/entities/attach/char_skin.rs
- `WOW_PROBE_UI_ONE_TEX` — benilla-app/src/ui_pass.rs
- `WOW_PROBE_UNCAP` — benilla-app/src/capture/mod.rs
- `WOW_PROBE_VENDOR_SWAP` — benilla-app/src/dev.rs
- `WOW_PROBE_VSYNC` — benilla-app/src/capture/mod.rs
- `WOW_REALM_SMOKE` — benilla-app/src/dev.rs
- `WOW_REFUSE_LOGIN` — benilla-app/src/net/io.rs
- `WOW_RENDER_SCALE` — benilla-app/src/cvars/mod.rs, benilla-app/src/world_backdrop.rs
- `WOW_RESIZE` — benilla-app/src/capture/mod.rs
- `WOW_RES_CENSUS` — benilla-app/src/perf/census.rs
- `WOW_REVEAL` — benilla-app/src/capture/probes/reveal.rs, benilla-app/src/dev.rs
- `WOW_RIG` — benilla-app/src/capture/probe_rig.rs, benilla-app/src/capture/realm_walk.rs, benilla-app/src/dev.rs, benilla-app/src/login/mod.rs, benilla-app/src/net.rs, benilla-app/src/probe_shield.rs, benilla-app/src/run_mode.rs, benilla-app/src/ui_script/glue_mgr.rs, benilla-world/src/bgwin.rs
- `WOW_RIG_CENSUS` — benilla-world/src/rig_palette/census.rs
- `WOW_RIG_COST` — benilla-world/src/rig_palette.rs
- `WOW_RIG_LANE` — benilla-assets/src/materials.rs
- `WOW_RIG_SKIN` — benilla-assets/src/materials.rs
- `WOW_ROW_BLOAT` — benilla-app/src/perf/census.rs, benilla-app/src/perf/mod.rs
- `WOW_SAME_FRAME` — benilla-app/src/dev.rs
- `WOW_SCHED_CENSUS` — benilla-app/src/dev.rs, benilla-world/src/bgwin.rs
- `WOW_SHADE_CENSUS` — benilla-world/src/entity_shade/census.rs
- `WOW_SHOT_REQUIRE` — benilla-app/src/capture/live_shot.rs
- `WOW_SHOT_REQUIRE_DIST` — benilla-app/src/capture/live_shot.rs
- `WOW_SKY_DEPTH` — benilla-assets/src/materials.rs
- `WOW_SOUND_PROBE` — benilla-app/src/dev.rs, benilla-app/src/sound/probe.rs
- `WOW_STALL` — benilla-app/src/capture/probes/stall.rs, benilla-app/src/dev.rs
- `WOW_STALL_INJECT` — benilla-app/src/perf/stall.rs
- `WOW_STALL_SAMPLE` — benilla-app/src/perf/stall.rs
- `WOW_STATIC_GX` — benilla-world/src/static_gx.rs
- `WOW_STATIC_GX_FADE` — benilla-world/src/static_gx.rs
- `WOW_STATIC_GX_PROP` — benilla-scene/src/static_gx/mod.rs
- `WOW_STATIC_GX_WMO` — benilla-scene/src/static_gx/mod.rs
- `WOW_STATIC_MERGE` — benilla-world/src/terrain_stream/merge.rs
- `WOW_STOCK_UI` — benilla-app/src/ui_script/manifest.rs
- `WOW_STORED_CARDS` — benilla-world/src/card_store.rs
- `WOW_STREAM_TRACE` — benilla-app/src/perf/mod.rs
- `WOW_STRETCH` — benilla-app/src/capture/probes/stretch.rs
- `WOW_STRETCH_DIR` — benilla-app/src/capture/probes/stretch.rs
- `WOW_STRETCH_EVERY` — benilla-app/src/capture/probes/stretch.rs
- `WOW_ST_EXTRACT` — benilla-app/src/lib.rs
- `WOW_ST_POSTUPDATE` — benilla-app/src/lib.rs
- `WOW_TABLE_CENSUS` — benilla-app/src/perf/census.rs, benilla-app/src/perf/mod.rs
- `WOW_TAB_TRACE` — benilla-app/src/target/scan.rs
- `WOW_TEARDOWN_INJECT` — benilla-app/src/perf/stall.rs
- `WOW_TEXTURE_FILTERING` — benilla-app/src/cvars/mod.rs, benilla-assets/src/tex_filter.rs
- `WOW_TEXT_PROBE` — benilla-app/src/ui_script/extract/text.rs
- `WOW_THREADS` — benilla-world/src/boot.rs
- `WOW_TILE_TRACE` — benilla-app/src/ui_models/mod.rs
- `WOW_TILE_UNLOAD` — benilla-world/src/assets/mod.rs
- `WOW_TINT_PROBE` — benilla-app/src/aura_visual.rs
- `WOW_TRAIL_CENSUS` — benilla-app/src/capture/probes/trail_census.rs, benilla-app/src/dev.rs
- `WOW_TRAIN` — benilla-app/src/dev.rs, benilla-app/src/train.rs
- `WOW_TWIN_CUTOUT` — benilla-assets/src/materials.rs
- `WOW_TWIST_GAP` — benilla-app/src/player/body_pose.rs
- `WOW_UISCRIPT_DUMP` — benilla-app/tests/ui_script_wall.rs
- `WOW_UI_CELL` — benilla-assets/src/materials.rs
- `WOW_UI_COST` — benilla-app/src/ui_script/extract/mod.rs
- `WOW_UI_DIFF` — benilla-app/src/ui_pass.rs, benilla-app/src/ui_script/extract/mod.rs
- `WOW_UI_EPOCH` — benilla-ui/src/script/mod.rs
- `WOW_UI_GATE` — benilla-app/src/ui_script/extract/mod.rs
- `WOW_UI_HANDLERS` — benilla-ui/src/script/handler_prof.rs
- `WOW_UI_PICK` — benilla-app/src/ui_script/extract/mod.rs
- `WOW_UI_PROBE` — benilla-app/src/ui_pass.rs
- `WOW_UI_SCALE` — benilla-app/src/cvars/mod.rs, benilla-app/src/ui_script/mod.rs
- `WOW_UI_SPLICE_VERIFY` — benilla-app/src/ui_script/extract/mod.rs
- `WOW_UI_VERIFY` — benilla-app/src/ui_script/extract/mod.rs
- `WOW_UNATTENDED` — benilla-app/src/login/mod.rs, benilla-app/src/net.rs, benilla-app/src/net/session.rs, benilla-app/src/run_mode.rs, benilla-app/src/ui_script/characterization_tests.rs, benilla-world/src/bgwin.rs
- `WOW_UNIT_VISUALS` — benilla-app/src/capture/probes/visual_census.rs, benilla-app/src/dev.rs
- `WOW_UNIT_VISUALS_RADIUS` — benilla-app/src/capture/probes/visual_census.rs
- `WOW_UNLIT_M2` — benilla-assets/src/materials.rs
- `WOW_UPLOAD_BUDGET` — benilla-world/src/world_plugins.rs
- `WOW_USER` — benilla-app/src/login/mod.rs, benilla-app/src/net.rs, benilla-app/src/run_mode.rs, benilla-protocol/examples/login_refusal_probe.rs, benilla-protocol/examples/park_probe.rs
- `WOW_VISTA_AT` — benilla-app/src/capture/mod.rs
- `WOW_VISTA_FACE` — benilla-app/src/capture/mod.rs
- `WOW_VISTA_MIN` — benilla-app/src/capture/mod.rs
- `WOW_VISTA_PITCH` — benilla-app/src/capture/mod.rs
- `WOW_VIS_DUMP` — benilla-app/src/capture/probes/live_fps.rs
- `WOW_VIS_TRACE` — benilla-scene/src/model_visibility/trace.rs
- `WOW_VPLATE_TRACE` — benilla-app/src/vplates.rs
- `WOW_WARM_SLICE` — benilla-app/src/pipe_warm/mod.rs
- `WOW_WATER_CLIP` — benilla-assets/src/materials.rs
- `WOW_WAVE_DUMP` — benilla-world/src/ffx_glow.rs
- `WOW_WEATHER` — benilla-world/src/weather/mod.rs
- `WOW_WEATHER_DUMP` — benilla-world/src/weather/mod.rs
- `WOW_WFX_AGE` — benilla-app/src/capture/mod.rs
- `WOW_WFX_AT` — benilla-app/src/capture/mod.rs
- `WOW_WFX_AZ` — benilla-app/src/capture/mod.rs
- `WOW_WFX_DEPTH` — benilla-app/src/capture/mod.rs
- `WOW_WFX_DIST` — benilla-app/src/capture/mod.rs
- `WOW_WFX_EL` — benilla-app/src/capture/mod.rs
- `WOW_WFX_HEAD` — benilla-app/src/capture/mod.rs
- `WOW_WFX_MODE` — benilla-app/src/capture/mod.rs
- `WOW_WFX_SPEED` — benilla-app/src/capture/mod.rs
- `WOW_WIN` — benilla-app/src/video.rs, benilla-world/src/worldview.rs
- `WOW_WMO_BIAS` — benilla-scene/src/static_gx/mod.rs, benilla-world/src/model_render.rs
- `WOW_WORLDVIEW_AT` — benilla-world/src/worldview.rs
- `WOW_WORLDVIEW_CHECK` — benilla-world/src/bgwin.rs, benilla-world/src/worldview.rs
- `WOW_WORLDVIEW_SHOT` — benilla-world/src/worldview.rs
- `WOW_WORLDVIEW_SHOT_AT` — benilla-world/src/worldview.rs
- `WOW_WORLDVIEW_SURVEY` — benilla-world/src/worldview.rs
- `WOW_XFORM_CENSUS` — benilla-app/src/perf/mod.rs
- `WOW_ZFILL` — benilla-assets/src/materials.rs

## Scripts (`scripts/`)

- `doc-links.py` — Fail on a doc link whose target is declared nowhere in the workspace.
- `gen-message-catalog.py` — Generate `crates/benilla-ui/src/messages/catalog.rs` from `reference/3.3.5a-message-catalog.tsv`.
- `gen-reference-wotlk-globals.py` — Generate `reference/3.3.5a-globals.tsv` from a build-12340 runtime capture and UI MPQs.
- `mixsum.py` — Read a `$WOW_MIX_TAP` capture and say, in numbers, what the mix was doing when.
- `pass-span-lint.py` — Refuse a second open `pass_span` on the same render pass (a wgpu validation error on Vulkan).
- `soundprobe.py` — Read back a `$WOW_SOUND_PROBE` capture and name the mechanism behind a speaker-breaking sound.
- `stretch_report.py` — Lays a stretch run's filmstrip along its steps: scripts/stretch_report.py <run dir>.
- `vplsum.py` — Read a `vpl`/`bub` overlay trace and say where the motion came from: projection, solve or snap.
- `api-coverage.sh` — Addon-API coverage: how much of the 3.3.5a client's global surface benilla's UI VM presents.
- `census-owners.sh` — The owners of #1245's censuses: every row of `FEEDS` (feed_census_tests.rs) and `RAISES_BEFORE_A_WRITE` (raise_step_census_tests.rs) names the issue t…
- `check.sh` — The in-loop verify, and the gate for our own pull requests: fmt, clippy, the doc-link and render-pass lints, then the workspace tests, the player test…
- `cine.sh` — Play one cinematic on the probe and print what happened, as a timeline.
- `gates.sh` — The gate for a pull request from an external contributor: every gate in order, stopping at the first failure.
- `genmap.sh` — Generate docs/MAP.md, the map of what is built, from what is on disk.
- `movie-oracle.sh` — Decode the install's movies with benilla-cinematics and with ffmpeg, and diff them frame by frame: every output frame's Adler-32 over the cropped Y, U…
- `pgo-train.sh` — Records the PGO profile `cargo play` builds with: the player build exactly as it builds it, instrumented, one play session, and the merged profile at …
- `probe-identity.sh` — Who a scripted run logs in as; sourced by smoke.sh, cine.sh and summon-live.sh, never run alone.
- `smoke.sh` — The clean-run gate: boot the real client, log out, re-enter, walk the realm list, check the log.
- `soundprobe.sh` — Start the client in sound measuring mode: record the mix before and after the output limiter.
- `stretch.sh` — A scripted quest stretch: the dev client logs in, runs scripts/stretches/<name>.lua through the stretch library, and exits with its verdict; the wire …
- `summon-live.sh` — Two-client live summon probe: a second account summons this checkout's character, which accepts.
- `release/bump.sh` — Bumps the workspace version for a release and commits it on the current branch.
- `release/package.sh` — Packages the drop-in the release workflow left in `target/<target>/release/` (`cargo ship`'s build, with fat LTO and PGO as `BENILLA_PGO_LTO=fat cargo…
- `release/upload-profile.sh` — Uploads this machine's fat-LTO PGO profile, the one `BENILLA_PGO_LTO=fat scripts/pgo-train.sh` records, as the release workflow's build input: asset `…
- `reference-global-capture/BenillaReferenceCapture.lua` — Developer instrument for reference/3.3.5a-globals.tsv. This is our code, not shipped UI. Run `/brcapture`, then log out or `/reload`; WoW serialises t…
- `stretches/descent.lua` — The descent from Acherus (12657 -> 12849, 12850 -> 12670): The Might Of The Scourge from the Lich King, the teleporter down to the Hall of Command, it…
- `stretches/eye.lua` — The Eye of Acherus (12636 -> 12641, Death Comes From On High): a quest turn-in and accept by gossip, the control mechanism's use, the possession and i…
- `stretches/havenshire.lua` — Havenshire (12678, 12679, 12711): If Chaos Drives, Let Suffering Hold The Reins from Prince Valanar and Tonight We Dine In Havenshire from Orithos, th…
- `stretches/lib.lua` — The stretch library, prepended to every stretch by scripts/stretch.sh: a step machine that waits on game state, the GM and quest helpers, and the verd…
- `stretches/palomino.lua` — Palomino (12680, 12687): Grand Theft Palomino and Into the Realm of Shadows from Salanar the Horseman.

