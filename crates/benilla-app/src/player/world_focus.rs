//! What the game tells the world, and what it does with what the world publishes back:
//! [`publish_view_focus`] says where to stream from, ahead of the stream stage, and
//! [`release_post_snap_hold`] ends the mover's settle hold on the residency the world publishes.
//! The hold ends on residency, never on ground contact, the same way for every mover mode, and
//! this release in [`super::PostSnapRelease`] is its only end: the world entry's, a teleport's and
//! a cinematic's hold alike.

use bevy::prelude::*;

use super::{Player, SETTLE_TIMEOUT};
use benilla_world::terrain_stream::{ViewFocus, WorldLoadProgress};
use benilla_world::view::Viewer;
use benilla_world::world_map::CurrentMap;

/// Tells the world where the avatar's body is ([`Viewer`]), with the focus's position and gate.
pub(super) fn publish_viewer(
    mut viewer: ResMut<Viewer>,
    player: Option<Res<Player>>,
    rig: Option<Res<super::CameraControl>>,
    screen: Option<Res<crate::ui_host::loading_screen::LoadingScreen>>,
    store: Query<&benilla_session::net::ObjectStore, With<benilla_session::net::SelfPlayer>>,
    effect: Option<Res<crate::player::death::screen_effect::ActiveScreenEffect>>,
) {
    // Drunk and ghost are whole-screen effects of our own character, so they read `SelfPlayer`,
    // not the body we drive: possessing a boar does not sober you up.
    let (drunk, ghost) = match store.single() {
        Ok(s) => (
            s.0.player_drunk_byte()
                .map_or(0.0, |b| f32::from(b.min(100)) / 100.0),
            s.0.player_is_ghost(),
        ),
        Err(_) => (0.0, false),
    };
    let ghost = crate::player::death::screen_effect::ghost_probe().unwrap_or(ghost);
    let body = match player.as_deref() {
        Some(p) if p.active && !p.detached => Viewer {
            at: Some(p.pos),
            move_flags: p.move_flags().bits(),
            planar_speed: p.planar_speed(),
            height: p.collision_height.0,
            ..Viewer::default()
        },
        _ => Viewer::default(),
    };
    let next = Viewer {
        drunk,
        ghost,
        light_slot: effect.and_then(|e| e.light_slot),
        // The zoom feather alone: the mesh side folds in the aura factor, so it must not be here.
        self_fade: rig.as_deref().map_or(1.0, super::CameraControl::self_fade),
        world_covered: screen.as_deref().is_some_and(|s| s.covering()),
        ..body
    };
    viewer.set_if_neq(next);
}

/// Tells the world where to stream from each frame, before the stream stage; a cinematic, which
/// streams from the camera, also puts the body on the settle hold.
pub(super) fn publish_view_focus(
    mut focus: ResMut<ViewFocus>,
    mut player: Option<ResMut<Player>>,
    roster: Option<Res<benilla_session::char_select::Roster>>,
    cinematic: Option<Res<crate::game_world::cinematic::Cinematic>>,
    mut was_flying: Local<bool>,
) {
    let entry = roster
        .as_deref()
        .and_then(benilla_session::char_select::Roster::pending_entry);
    // A cinematic flies the eye away from the body (a Tauren intro opens 1741 yd out), so the
    // stream follows the camera, as in free-fly.
    let flying = cinematic.as_deref().is_some_and(|c| c.is_playing());
    // Unlike free-fly, where `control` skips the body, a cinematic simulates it while its tiles
    // unload, so it takes the settle hold, which only residency of its own tile ends. `world_stale`
    // keeps the stall backstop from turning gravity back on mid-shot. Armed on the rising edge
    // only, so a shot that stays on the body's tile lets the release end the hold.
    if flying && !*was_flying {
        if let Some(p) = player.as_deref_mut().filter(|p| p.active) {
            p.settling = true;
            p.world_stale = true;
            info!("cinematic: body held — the stream follows the camera off its ground");
        }
    }
    *was_flying = flying;
    // Spawn caps pace only a live avatar in a settled world; under the loading cover (entry, a
    // teleport, a world swap) a cap would only lengthen the reveal.
    let next = match player.as_deref() {
        Some(p) if p.active => {
            let wow = benilla_assets::coords::bevy_to_wow(p.pos);
            let paced = !p.settling && !p.world_stale;
            if p.detached || flying {
                ViewFocus::detached(wow, paced)
            } else {
                ViewFocus::body(wow, paced)
            }
        }
        // No avatar: the picked character's row for the entry window, else
        // whatever the camera can see.
        _ => match entry {
            Some((map, pos)) => ViewFocus::entry(map, pos),
            None => ViewFocus::camera(),
        },
    };
    focus.set_if_neq(next);
}

/// Ends the settle hold when the destination's world has arrived, and with it starts the
/// teleport's fall the hold deferred ([`Player::end_settle`]). Runs after the stream stage, so
/// `facets_pending` is this frame's count.
pub(super) fn release_post_snap_hold(
    mut player: ResMut<Player>,
    progress: Option<Res<WorldLoadProgress>>,
    time: Res<Time>,
    clock: crate::runtime::async_clock::AsyncClock,
    mut last_counters: Local<Option<[usize; 6]>>,
    net_cmds: Option<Res<benilla_session::net::NetCommands>>,
    current_map: Option<Res<CurrentMap>>,
) {
    let Some(p) = progress else { return };
    // Residency counts only for the tile under the body. On a mismatch (the teleport's snap frame,
    // a free-fly eye) the release and the stale-clear are refused and only the backstop runs.
    let focus_matches = p.focus_tile.is_some_and(|t| {
        let wow = benilla_assets::coords::bevy_to_wow(player.pos);
        let (tx, ty) = benilla_formats::world_to_tile(wow[0], wow[1]);
        t == (tx as i32, ty as i32)
    });
    // Residency means this map's own tile (a WMO-only map's one building) is spawned, which a
    // swap reaches only after draining every tile of the map we left. A spot that wants nothing
    // has no tile to wait for once the streamer is on our map: 12340 acks as its load returns
    // (`0x403c3f`, `0x403cd0`), whatever is under the player.
    let nothing_here =
        p.nothing_wanted_on.is_some() && p.nothing_wanted_on == current_map.map(|m| m.0);
    if p.focus_resident && (p.total > 0 || nothing_here) && focus_matches {
        player.world_stale = false;
    }
    // Any counter moving is the destination still arriving; tracked every frame, so the first
    // settling frame has a baseline.
    let counters = [
        p.ready,
        p.total,
        p.facets_pending,
        p.merge_pending,
        p.placements_pending,
        p.gx_pending,
    ];
    let progressed = last_counters.replace(counters) != Some(counters);
    if !player.settling {
        return;
    }
    // The release needs the scene and its ground in, never ground contact. The timeout is a stall budget:
    // the deadline is pushed while the resident world is still the map we left and while the
    // stream advances, so only a stream with no progress for the whole budget times out.
    let now = time.elapsed_secs();
    if p.presentable() && !player.world_stale && focus_matches {
        player.end_settle(true, now);
    } else if player.world_stale || progressed {
        player.settle_deadline = now + SETTLE_TIMEOUT;
    } else if now >= player.settle_deadline {
        player.end_settle(false, now);
    }
    // The first heartbeat goes 500 ms after the release, as it does after the hold's end and after a
    // teleport's fall (`0x6e9b70` at `0x6f0629`, `0x71f1d7`); a held frame leaves the deadline behind.
    // After a cinematic no rule of 12340 stands behind it: there its end leaves the deadline alone
    // (`0x51d7c0`).
    if !player.settling {
        player.driven.deadline = clock.now().wrapping_add(super::driven::HEARTBEAT_MS);
        // An ack sent under the hold said no fall; 12340's left the bit alone, or said the fall.
        if std::mem::take(&mut player.tells_fall)
            && player.driven.block.flags & benilla_movement::flags::FALLING != 0
        {
            player.told_falling = true;
        }
    }
    // The worldport ack, the reference's post-load `0xDC`, goes at either end of the hold: the
    // server keeps an unacked transfer out of world until logout.
    if !player.settling && player.owes_worldport_ack {
        if let Some(net) = net_cmds.as_deref() {
            player.owes_worldport_ack = false;
            let _ = net
                .0
                .send(benilla_session::net::ClientCommand::WorldportAck);
            info!("worldport: ack sent at settle release");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// The tile under `Player::default()`: the `focus_tile` when focus and avatar agree.
    fn own_tile() -> (i32, i32) {
        let wow = benilla_assets::coords::bevy_to_wow(Player::default().pos);
        let (tx, ty) = benilla_formats::world_to_tile(wow[0], wow[1]);
        (tx as i32, ty as i32)
    }

    /// The release system registered, so its `Local` baseline survives frames (`run_system_once`
    /// would reset it), a hand-driven clock, and progress about the avatar's own tile.
    fn app() -> App {
        let mut app = App::new();
        app.insert_resource(Time::<()>::default())
            .insert_resource(WorldLoadProgress {
                focus_tile: Some(own_tile()),
                ..WorldLoadProgress::default()
            })
            .insert_resource(Player {
                settling: true,
                settle_deadline: SETTLE_TIMEOUT,
                ..Player::default()
            })
            .add_systems(Update, release_post_snap_hold);
        app
    }

    /// One frame: advance the clock, mutate the streamer's published progress, run the release.
    fn step(app: &mut App, dt: f32, tweak: impl FnOnce(&mut WorldLoadProgress)) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(dt));
        tweak(&mut app.world_mut().resource_mut::<WorldLoadProgress>());
        app.update();
    }

    fn settling(app: &mut App) -> bool {
        app.world().resource::<Player>().settling
    }

    #[test]
    fn a_flying_cinematic_holds_the_body_and_marks_its_world_stale() {
        let mut app = App::new();
        app.insert_resource(ViewFocus::default())
            .insert_resource(Player {
                active: true,
                settling: false,
                world_stale: false,
                ..Player::default()
            })
            .insert_resource(crate::game_world::cinematic::Cinematic::playing_for_test())
            .add_systems(Update, publish_view_focus);
        app.update();

        let p = app.world().resource::<Player>();
        assert!(
            p.settling,
            "the body kept gravity while its ground unloaded"
        );
        assert!(
            p.world_stale,
            "the stall backstop was left free to expire mid-shot"
        );
    }

    /// A re-arm would flicker `settling` under the loading screen's clear gate and the zone-channel
    /// walk, which both read it.
    #[test]
    fn the_hold_is_armed_on_the_edge_and_never_re_armed() {
        let mut app = App::new();
        app.insert_resource(ViewFocus::default())
            .insert_resource(Player {
                active: true,
                ..Player::default()
            })
            .insert_resource(crate::game_world::cinematic::Cinematic::playing_for_test())
            .add_systems(Update, publish_view_focus);
        app.update();
        assert!(app.world().resource::<Player>().settling);

        // The world ends the hold mid-cinematic, the camera's tile being the body's.
        app.world_mut().resource_mut::<Player>().settling = false;
        app.world_mut().resource_mut::<Player>().world_stale = false;
        app.update();
        let p = app.world().resource::<Player>();
        assert!(
            !p.settling,
            "the publish re-armed a hold the world had ended"
        );
        assert!(
            !p.world_stale,
            "and re-staled a world the streamer had cleared"
        );
    }

    #[test]
    fn an_ordinary_frame_arms_nothing() {
        let mut app = App::new();
        app.insert_resource(ViewFocus::default())
            .insert_resource(Player {
                active: true,
                ..Player::default()
            })
            .insert_resource(crate::game_world::cinematic::Cinematic::default())
            .add_systems(Update, publish_view_focus);
        app.update();
        let p = app.world().resource::<Player>();
        assert!(!p.settling);
        assert!(!p.world_stale);
    }

    /// The release is the hold's one end: the block held still stays off FALLING, and the release
    /// that finds the world resident starts the teleport's fall from rest (`0x6ed06c`).
    #[test]
    fn the_release_ends_the_hold_with_the_deferred_fall() {
        use benilla_movement::flags as mf;
        let mut app = app();
        app.world_mut().resource_mut::<Player>().world_stale = false;
        step(&mut app, 1.0, |p| p.scene_ready = false);
        assert!(settling(&mut app));
        let held = app.world().resource::<Player>().driven.block.flags;
        assert_eq!(held & mf::FALLING, 0, "a held block carries no fall");
        step(&mut app, 1.0, |p| {
            p.total = 1;
            p.focus_resident = true;
            p.scene_ready = true;
        });
        assert!(!settling(&mut app), "the resident world ends the hold");
        let fell = app.world().resource::<Player>().driven.block.flags;
        assert_ne!(
            fell & mf::FALLING,
            0,
            "the release starts the deferred fall"
        );
    }

    /// Either end of the hold puts the first heartbeat 500 ms off (`0x6f0629`, `0x71f1d7`): the
    /// deadline a load left behind would send one with the fall's first piece.
    #[test]
    fn the_release_sets_the_heartbeat_s_deadline() {
        for resident in [true, false] {
            let mut app = app();
            {
                let mut p = app.world_mut().resource_mut::<Player>();
                p.world_stale = false;
                p.driven.deadline = 7;
            }
            step(&mut app, 1.0, |p| p.scene_ready = false);
            assert!(settling(&mut app));
            let held = app.world().resource::<Player>().driven.deadline;
            assert_eq!(held, 7, "a held frame leaves it");
            let dt = if resident { 1.0 } else { SETTLE_TIMEOUT + 1.0 };
            step(&mut app, dt, |p| {
                p.total = 1;
                p.focus_resident = resident;
                p.scene_ready = resident;
            });
            if !resident {
                // The changed counters pushed the backstop once.
                step(&mut app, dt, |_| {});
            }
            assert!(!settling(&mut app), "resident {resident}");
            let now = app.world().resource::<Time>().elapsed().as_millis() as u32;
            let deadline = app.world().resource::<Player>().driven.deadline;
            assert_eq!(deadline, now + 500, "resident {resident}");
        }
    }

    /// The release counts its fall as told where the hold asked for it (`0x71f01f`, `0x71f030`),
    /// once, and only a fall that started: a swimmer has none.
    #[test]
    fn the_release_tells_only_the_fall_its_hold_owes() {
        use benilla_movement::flags as mf;
        for (tells, flags, want) in [
            (true, 0, true),
            (false, 0, false),
            (true, mf::SWIMMING, false),
        ] {
            let mut app = app();
            {
                let mut p = app.world_mut().resource_mut::<Player>();
                p.world_stale = false;
                p.tells_fall = tells;
                p.driven.block.flags = flags;
            }
            step(&mut app, 1.0, |p| {
                p.total = 1;
                p.focus_resident = true;
                p.scene_ready = true;
            });
            assert!(!settling(&mut app));
            let p = app.world().resource::<Player>();
            assert_eq!(p.told_falling, want, "tells {tells}, flags {flags:#x}");
            assert!(!p.tells_fall, "once");
        }
    }

    /// The fall after a cinematic's hold is ours alone, so its landing takes a drop to be reported.
    #[test]
    fn the_fall_after_a_cinematic_is_not_told() {
        let mut app = app();
        app.insert_resource(ViewFocus::default())
            .insert_resource(Player {
                active: true,
                ..Player::default()
            })
            .insert_resource(crate::game_world::cinematic::Cinematic::playing_for_test())
            .add_systems(Update, publish_view_focus.before(release_post_snap_hold));
        step(&mut app, 1.0, |_| {});
        assert!(settling(&mut app), "the cinematic holds the body");
        step(&mut app, 1.0, |p| {
            p.total = 1;
            p.focus_resident = true;
            p.scene_ready = true;
        });
        assert!(!settling(&mut app));
        let p = app.world().resource::<Player>();
        assert_ne!(
            p.driven.block.flags & benilla_movement::flags::FALLING,
            0,
            "it falls"
        );
        assert!(!p.told_falling, "and tells none");
    }

    #[test]
    fn a_slow_but_advancing_stream_never_times_out() {
        let mut app = app();
        app.world_mut().resource_mut::<Player>().world_stale = false;
        // Five budgets of wall clock, with a counter moving every frame.
        for i in 0..(5.0 * SETTLE_TIMEOUT) as usize {
            step(&mut app, 1.0, |p| {
                p.total = 2000;
                p.ready = i; // tiles/placements landing one at a time
                p.facets_pending = 1 + i % 7;
                p.scene_ready = false;
            });
            assert!(
                settling(&mut app),
                "the hold gave up at ~{i}s with the stream still visibly advancing"
            );
        }
    }

    #[test]
    fn a_genuinely_stalled_stream_still_times_out() {
        let mut app = app();
        app.world_mut().resource_mut::<Player>().world_stale = false;
        // Frozen counters: the first frame baselines the `Local` (a change), then the budget runs.
        for _ in 0..=(SETTLE_TIMEOUT + 2.0) as usize {
            step(&mut app, 1.0, |p| {
                p.total = 2000;
                p.ready = 500;
                p.facets_pending = 9;
                p.scene_ready = false;
            });
        }
        assert!(
            !settling(&mut app),
            "a dead stream must not hold the body (and the screen) forever"
        );
    }

    #[test]
    fn a_stale_world_pushes_the_deadline_before_the_stall_budget_starts() {
        let mut app = app();
        app.world_mut().resource_mut::<Player>().world_stale = true;
        // Two budgets of stale, frozen frames; `focus_resident` stays false, so stale stays set.
        for _ in 0..(2.0 * SETTLE_TIMEOUT) as usize {
            step(&mut app, 1.0, |p| {
                p.total = 0;
                p.scene_ready = false;
                p.focus_resident = false;
            });
            assert!(settling(&mut app), "released over the departed map's floor");
        }
        // The destination becomes resident, then stalls: the budget starts here.
        app.world_mut().resource_mut::<Player>().world_stale = false;
        for _ in 0..=(SETTLE_TIMEOUT + 2.0) as usize {
            step(&mut app, 1.0, |p| {
                p.total = 2000;
                p.ready = 500;
                p.facets_pending = 9;
                p.scene_ready = false;
                p.focus_resident = true;
            });
        }
        assert!(
            !settling(&mut app),
            "the stall budget never started counting"
        );
    }

    /// The streamer's frame after a port: `wanted` tiles, none in yet, or none wanted at all.
    fn ported(wanted: usize, nothing_on: Option<u32>) -> impl Fn(&mut WorldLoadProgress) {
        move |p| {
            p.total = wanted;
            p.nothing_wanted_on = nothing_on;
            p.focus_resident = wanted == 0;
            p.scene_ready = wanted == 0;
        }
    }

    /// A port to a spot with no tile in the window: nothing will ever be resident there.
    #[test]
    fn a_destination_that_wants_nothing_releases_and_acks() {
        let mut app = app();
        let (tx, rx) = crossbeam_channel::unbounded();
        app.insert_resource(benilla_session::net::NetCommands(tx))
            .insert_resource(CurrentMap(632));
        {
            let mut player = app.world_mut().resource_mut::<Player>();
            player.world_stale = true;
            player.owes_worldport_ack = true;
        }
        step(&mut app, 0.1, ported(0, Some(632)));
        assert!(!settling(&mut app), "held on ground that never comes");
        assert!(!app.world().resource::<Player>().world_stale);
        assert!(matches!(
            rx.try_recv(),
            Ok(benilla_session::net::ClientCommand::WorldportAck)
        ));
        let p = app.world().resource::<WorldLoadProgress>();
        assert!(p.is_ready() && p.presentable(), "the loading screen stays");
    }

    /// Tiles on their way, and an empty window the streamer published about the map we left, hold.
    #[test]
    fn a_destination_still_to_come_holds() {
        for (wanted, nothing_on) in [(9, None), (0, None), (0, Some(0))] {
            let mut app = app();
            app.insert_resource(CurrentMap(632));
            app.world_mut().resource_mut::<Player>().world_stale = true;
            for _ in 0..(2.0 * SETTLE_TIMEOUT) as usize {
                step(&mut app, 1.0, ported(wanted, nothing_on));
                assert!(settling(&mut app), "{wanted} wanted, {nothing_on:?}");
            }
        }
    }

    #[test]
    fn residency_releases_on_the_frame_it_lands() {
        let mut app = app();
        app.world_mut().resource_mut::<Player>().world_stale = false;
        step(&mut app, 1.0, |p| {
            p.total = 2000;
            p.ready = 1999;
            p.facets_pending = 3;
            p.scene_ready = false;
        });
        assert!(settling(&mut app));
        step(&mut app, 0.1, |p| {
            p.ready = 2000;
            p.facets_pending = 0;
            p.scene_ready = true;
        });
        assert!(!settling(&mut app), "presentable world, hold still on");
    }

    /// Spawned but unbaked geometry is a hole like ground still loading, so it holds the settle.
    #[test]
    fn an_unbaked_region_holds_the_settle() {
        let mut app = app();
        app.world_mut().resource_mut::<Player>().world_stale = false;
        step(&mut app, 1.0, |p| {
            p.total = 2000;
            p.ready = 2000;
            p.facets_pending = 0;
            p.scene_ready = true;
            p.gx_pending = 4;
        });
        assert!(settling(&mut app), "spawned but undrawn is not presentable");
        step(&mut app, 0.1, |p| p.gx_pending = 0);
        assert!(!settling(&mut app), "baked — the world is really there");
    }

    /// On a teleport's snap frame the focus can still describe the departure tile as resident.
    #[test]
    fn residency_about_another_tile_neither_releases_nor_clears_stale() {
        let mut app = app();
        app.world_mut().resource_mut::<Player>().world_stale = true;
        // A resident, quiet world described for a tile the avatar is not on.
        let elsewhere = {
            let (tx, ty) = own_tile();
            Some((tx + 8, ty))
        };
        for _ in 0..3 {
            step(&mut app, 0.05, |p| {
                p.focus_tile = elsewhere;
                p.total = 2000;
                p.ready = 2000;
                p.facets_pending = 0;
                p.scene_ready = true;
                p.focus_resident = true;
            });
            assert!(settling(&mut app), "released on another tile's residency");
            assert!(
                app.world().resource::<Player>().world_stale,
                "the stale flag cleared on another tile's residency"
            );
        }
        // The same facts, now about the right tile: stale clears and the hold ends at once.
        step(&mut app, 0.05, |p| p.focus_tile = Some(own_tile()));
        assert!(!settling(&mut app), "matching residency must still release");
    }

    /// The ack is the reference's post-load `0xDC`, so it rides the release, never the snap.
    #[test]
    fn the_resident_release_pays_the_worldport_ack_once() {
        let mut app = app();
        let (tx, rx) = crossbeam_channel::unbounded();
        app.insert_resource(benilla_session::net::NetCommands(tx));
        {
            let mut player = app.world_mut().resource_mut::<Player>();
            player.world_stale = false;
            player.owes_worldport_ack = true;
        }
        // Still streaming: settling holds, nothing is sent.
        step(&mut app, 0.1, |p| {
            p.total = 2000;
            p.ready = 1500;
            p.facets_pending = 5;
            p.scene_ready = false;
        });
        assert!(settling(&mut app));
        assert!(
            rx.try_recv().is_err(),
            "the ack went out before the release"
        );
        // Residency lands: the hold ends and the ack goes out.
        step(&mut app, 0.1, |p| {
            p.ready = 2000;
            p.facets_pending = 0;
            p.scene_ready = true;
        });
        assert!(!settling(&mut app));
        let sent: Vec<benilla_session::net::ClientCommand> = rx.try_iter().collect();
        assert!(
            matches!(
                sent[..],
                [benilla_session::net::ClientCommand::WorldportAck]
            ),
            "exactly one worldport ack at the release, got {sent:?}"
        );
        // Paid once: further quiet frames send nothing more.
        step(&mut app, 0.1, |_| {});
        assert!(rx.try_recv().is_err(), "the ack was paid twice");
    }

    /// vmangos keeps an unacked far teleport out of world, dropping every packet, until logout.
    #[test]
    fn a_timeout_release_still_pays_the_ack() {
        let mut app = app();
        let (tx, rx) = crossbeam_channel::unbounded();
        app.insert_resource(benilla_session::net::NetCommands(tx));
        {
            let mut player = app.world_mut().resource_mut::<Player>();
            player.world_stale = false;
            player.owes_worldport_ack = true;
        }
        // Frozen counters, scene never presentable: first frame baselines, then the budget runs.
        for _ in 0..=(SETTLE_TIMEOUT + 2.0) as usize {
            step(&mut app, 1.0, |p| {
                p.total = 2000;
                p.ready = 500;
                p.facets_pending = 9;
                p.scene_ready = false;
            });
        }
        assert!(!settling(&mut app), "the stall backstop never fired");
        let sent: Vec<benilla_session::net::ClientCommand> = rx.try_iter().collect();
        assert!(
            matches!(
                sent[..],
                [benilla_session::net::ClientCommand::WorldportAck]
            ),
            "the timeout release must still ack the transfer, got {sent:?}"
        );
    }
}
