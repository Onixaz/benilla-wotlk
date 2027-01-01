//! Cinematic playback: the race-intro fly-by and every other `SMSG_TRIGGER_CINEMATIC`.
//!
//! A cinematic is an in-engine camera flight: the trigger's `CinematicSequences.dbc` row names its
//! `CinematicCamera.dbc` shots, each an eye/target/roll path in a `Cameras\*.m2`, evaluated by
//! [`benilla_formats::CinematicPath`]. This module is the playback.
//!
//! - A trigger before our player's init waits in a single-slot latch, last write wins, and the
//!   init starts it under the loading screen, which the start's fade then takes down at black.
//! - The path plays as an M2 animation (sequence 0, rate 1.0), and a shot ends at its sequence
//!   band's end ([`CinematicPath::duration_ms`]); shipped fly-bys clamp and play once.
//! - Every shot, the first included, is announced with `CMSG_NEXT_CINEMATIC_CAMERA` from the shot
//!   arm. A camera id of 0 ends the cinematic.
//! - Every trigger starts, whatever its id: one with no shot to begin raises both edges at its
//!   fade's end and ends there (`0x528b48`, `0x527ff4`).
//! - ESC is no engine binding: `StopCinematic` has no native caller, and the only skip is
//!   `CinematicFrame.xml`'s `OnKeyDown`, whose Lua calls the verb, run inside its call
//!   ([`stop_in`]).
//! - `CMSG_COMPLETE_CINEMATIC` goes out once, on a natural end and on a skip alike. Unacked,
//!   vmangos keeps object visibility on its own copy of the flying camera (`Player.cpp:1448`), and
//!   everything around the body stays despawned until relog.
//! - Every boundary (start, shot advance, end) cuts through black: a 0.25 s fade-out whose
//!   completion runs the step, then a fade-in. There is no audio fade on this path.
//!
//! Playback takes over, and releases, the camera pose, the streaming focus (which follows the
//! camera, so the flight is over streamed terrain) and the UI's cinematic flag, which drives
//! `CinematicFrame` and makes `InCinematic()` true so `StaticPopup` suppresses dialogs.

#[cfg(test)]
use benilla_ui::script::UiScript;
use std::time::Duration;

use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_formats::{CinematicCatalog, CinematicPath};
use benilla_world::view::WorldCamera;
use bevy::prelude::*;

use crate::glue::loading_screen::LoadingScreen;
use benilla_session::char_select::ClientState;
use benilla_session::net::{ClientCommand, NetCommands};

/// Both cinematic DBCs, read once at startup.
#[derive(Resource, Default)]
pub(crate) struct Cinematics(pub(crate) CinematicCatalog);

/// The shot being played, plus the deferred-start latch.
#[derive(Resource, Default)]
pub(crate) struct Cinematic {
    /// The reference's single-slot latch: a sequence the world was not ready to show.
    pending: Option<u32>,
    playing: Option<Playing>,
    /// Seconds of black left while the world comes back after the end. The reference's cinematic
    /// end blocks on a terrain load at full black and raises no loading cover; streaming cannot
    /// block, so the black holds instead, for at most [`SETTLE_BUDGET`].
    settling: Option<f32>,
    /// A skip not yet paid: `StopCinematic` runs the cinematic end as its fade-out's completion, so
    /// [`stop`] sets this and [`drive`] pays it at full black.
    skip: bool,
    /// The latched trigger's start ran (`0x528af0`): the flag stands from here (`0x528bd6`), in the
    /// trigger's own turn in the game (`0x6e2f5a`) or at our player's init (`0x6e81aa`).
    started: bool,
    /// An end that ran with no shot begun still owes its `CINEMATIC_STOP` (`0x51d7d8`).
    stop_owed: bool,
    /// The begin found no shot to start (`0x527ff4`): [`feed_ui`] owes both edges and the end.
    unshot: bool,
}

/// One cinematic in flight.
struct Playing {
    /// The run's number since process start: a re-trigger of the playing sequence is a new run,
    /// which the narration follower must see as a new shot.
    run: u64,
    /// The `CinematicSequences.dbc` id, for logging.
    sequence_id: u32,
    /// The row's shots in order, never empty.
    shots: Vec<CinematicPath>,
    /// Which shot is on screen.
    index: usize,
    /// Time inside the current shot.
    elapsed: Duration,
}

impl Playing {
    fn shot(&self) -> &CinematicPath {
        &self.shots[self.index]
    }
}

impl Cinematic {
    /// Is a cinematic on screen right now? The engine half of `InCinematic()`.
    pub(crate) fn is_playing(&self) -> bool {
        self.playing.is_some()
    }

    /// The start's input-control bit `0x40` stands (`0x528be5`), which hides the hardware cursor
    /// (`0x5fa89d`) from the start, ahead of the fade and the first shot; a look goes on.
    pub(crate) fn hides_cursor(&self) -> bool {
        (self.started && self.pending.is_some()) || self.playing.is_some() || self.unshot
    }

    /// The cinematic-in-progress flag `0xbd07fc`: set in the trigger's start (`0x528bd6`), which
    /// the trigger's handler calls in the packet's turn in the game (`0x6e2f5a`) and our player's
    /// init calls for a trigger that waited (`0x6e81aa`), ahead of the fade whose end raises
    /// `CINEMATIC_START` (`0x527fec`); cleared at the end after its world wait (`0x51d876`,
    /// `0x51d8d7`), behind `CINEMATIC_STOP` (`0x51d7d8`).
    pub(crate) fn in_progress(&self) -> bool {
        (self.started && self.pending.is_some())
            || self.playing.is_some()
            || self.settling.is_some()
            || self.unshot
    }

    /// A started cinematic whose fade has not ended keeps the loading screen up: the init skips
    /// its disable (`0x6e81b8`) and the fade's end is what drops it (`0x527fe0`).
    pub(crate) fn holds_loading_screen(&self) -> bool {
        self.started && self.pending.is_some()
    }

    /// The run whose begin has armed its first shot: each new one drops the loading screen once
    /// (`0x527fe0`).
    pub(crate) fn begun_run(&self) -> Option<u64> {
        self.playing.as_ref().map(|p| p.run)
    }

    /// A trigger waits on the world (`[0xc9eaac]`, `0x6e2f73`), read by the zone text's update
    /// (`0x520677`).
    pub(crate) fn is_waiting(&self) -> bool {
        self.pending.is_some()
    }

    /// The shot on screen: `(run, shot index, narration sound id)`, keyed on [`Playing::run`] so a
    /// re-trigger counts as a new shot.
    pub(crate) fn playing_shot(&self) -> Option<(u64, usize, u32)> {
        let play = self.playing.as_ref()?;
        Some((play.run, play.index, play.shot().sound_id))
    }
}

#[cfg(test)]
impl Cinematic {
    /// A cinematic started, its fade still running.
    pub(crate) fn started_for_test() -> Self {
        Self {
            pending: Some(41),
            started: true,
            ..Self::default()
        }
    }

    /// A shot-less cinematic for tests that only ask [`Cinematic::is_playing`]; a [`CinematicPath`]
    /// needs a real `Cameras\*.m2`, so anything that reads a shot panics here.
    pub(crate) fn playing_for_test() -> Self {
        Self {
            pending: None,
            playing: Some(Playing {
                run: 0,
                sequence_id: 0,
                shots: Vec::new(),
                index: 0,
                elapsed: Duration::ZERO,
            }),
            settling: None,
            skip: false,
            started: false,
            stop_owed: false,
            unshot: false,
        }
    }
}

/// What [`hide_cursor`] switched off at the start, so it puts back only what it took.
#[derive(Default)]
struct Takeover {
    cursor: bool,
}

pub(crate) struct CinematicPlugin;

/// The fading screen's paint (`0x5ed120`), its layer over the loading screen's (z 10.0,
/// `0x5ed53e`): the cinematic's start at its fade's end and its edges.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FadeLayer;

impl Plugin for CinematicPlugin {
    fn build(&self, app: &mut App) {
        use crate::net::NetHandlerApp;
        app.init_resource::<Cinematic>()
            .net_handler(
                benilla_protocol::SessionEventKind::CinematicTriggered,
                on_trigger,
            )
            .add_systems(Startup, load_catalog.after(AssetSet::Open))
            .add_systems(
                PostUpdate,
                // The start at its fade's end (`0x5283be` hands `0x527fe0` to the fading screen
                // `0x5ed480`), whose layer (z 10.0, `0x5ed53e`) paints after the UI's (z 1.0,
                // `0x495f97`), so after the frame's `OnUpdate`, world update and UI render
                // (`0x5ed120` calls it at `0x5ed429`); its edges fire there, behind it.
                (
                    start_pending,
                    feed_ui
                        .run_if(crate::ui_host::script::ingame_ui_up)
                        .in_set(crate::ui_host::script::UiPaint),
                )
                    .chain()
                    .in_set(FadeLayer),
            )
            // The pose in the camera update after the seat and the shake (`0x607b00`), so no
            // follow-camera frame shows and this pose is the last word on it.
            .add_systems(
                Update,
                drive
                    .in_set(crate::player::CameraSeatSet)
                    .after(crate::player::camera_shake::apply_camera_shake),
            )
            // The cursor, after the driver settled this frame's state.
            .add_systems(
                Update,
                hide_cursor
                    .in_set(crate::player::CameraSeatSet)
                    .after(drive),
            )
            // Leaving the world drops a cinematic with no ack, as the reference's teardown does
            // (it clears the flag and sends no `CMSG_COMPLETE_CINEMATIC`).
            .add_systems(OnExit(ClientState::InWorld), abandon_on_leaving_world);
    }
}

/// Hide the hardware cursor from a cinematic's start or a movie's and put it back after: both
/// clear the input control's cursor bit at their start (`0x528be5`, `0x523604`) and give it back at
/// their end (`0x51d91f`, `0x5188d2`). The letterbox is `CinematicFrame.xml`'s own `UpperBlackBar`
/// and `LowerBlackBar`, in the UI's layer (z 1.0, `0x495f97`), sized by `CinematicFrame.lua`
/// ([`crate::ui_host::script`] re-seats them on a resize).
fn hide_cursor(
    cine: Res<Cinematic>,
    movie: Option<Res<crate::windows::movie::MoviePlaying>>,
    mut cursor: Query<&mut bevy::window::CursorOptions, With<bevy::window::PrimaryWindow>>,
    mut ours: Local<Takeover>,
) {
    let hide = cine.hides_cursor() || movie.is_some_and(|m| m.is_playing());
    // The hardware cursor hides at the cinematic start and returns at its end and the leave-world
    // teardown; nothing else hides it while the view is detached. Written only on a real change:
    // `bevy_winit` re-applies `CursorOptions` to AppKit on every change, which can stall the main
    // thread.
    if let Ok(mut opts) = cursor.single_mut() {
        if hide && opts.visible {
            opts.visible = false;
            ours.cursor = true;
        } else if !hide && ours.cursor {
            ours.cursor = false;
            if !opts.visible {
                opts.visible = true;
            }
        }
    }
}

fn load_catalog(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let mut chain = assets.chain.lock_recover();
    match benilla_formats::load_cinematics(&mut chain) {
        Ok(cat) => {
            info!(
                "cinematic: {} sequences, {} cameras",
                cat.sequence_count(),
                cat.camera_count()
            );
            commands.insert_resource(Cinematics(cat));
        }
        // With no catalog every cinematic starts and ends with no shot.
        Err(e) => warn!("cinematic: tables failed to load: {e:#}"),
    }
}

/// `SMSG_TRIGGER_CINEMATIC` in the packet's turn (`0x6e2f3e`): in the game the start runs in the
/// handler (`0x6e2f5a`), so the flag stands when it returns; before our player's init the id waits
/// (`0x6e2f73`) for [`start_waiting`]. Every id starts, one with no row too (`0x528b48`).
fn on_trigger(
    In(ev): In<benilla_protocol::SessionEvent>,
    mut cine: ResMut<Cinematic>,
    session: Option<Res<crate::windows::logout::LogoutState>>,
    screen: Option<Res<LoadingScreen>>,
    mut fade: Option<ResMut<crate::ui_host::screen_fade::ScreenFade>>,
) {
    let benilla_protocol::SessionEvent::CinematicTriggered { cinematic_id: id } = ev else {
        return;
    };
    info!("net: cinematic {id} triggered");
    // Last write wins, with no completion for the id it drops: the new fade drops the old one's
    // begin (`0x5ed4ab`), and only the end sends one (`0x51d89d`).
    if let Some(dropped) = cine.pending.replace(id) {
        info!("cinematic: {dropped} displaced by {id} before it started");
    }
    // The connection's in-game flag picks the start or the wait (`0x6e2f4e`).
    cine.started = session.is_some_and(|s| s.is_in_game());
    if cine.started {
        // The start's arm tears down a stop's fade and its completion, a shot up or not, so that
        // end never runs (`0x5ed489`-`0x5ed4b6`, `0x5ed577`).
        cine.skip = false;
        if let Some(fade) = fade.as_deref_mut() {
            fade_to_begin(fade, screen.as_deref(), true);
        }
    }
}

/// The start's tail: with our player held it arms the 0.25 s fade (`0x528bf2`, `0x528c22`) whose
/// end is the cinematic's begin (`0x527fe0`); true once the screen is black. Under the loading
/// screen the ramp waits for the streamed load, which 12340's blocking one has finished by the init.
/// `arm` is the start's own call, which replaces a running ramp (`0x5ed489`); the begin's poll
/// arms only a ramp that waited on the load.
fn fade_to_begin(
    fade: &mut crate::ui_host::screen_fade::ScreenFade,
    screen: Option<&LoadingScreen>,
    arm: bool,
) -> bool {
    if screen.is_some_and(|s| s.covering() && !s.loaded()) {
        return false;
    }
    if arm {
        fade.fade_out(crate::ui_host::screen_fade::CINEMATIC);
    } else {
        fade.fade_out_once(crate::ui_host::screen_fade::CINEMATIC);
    }
    fade.is_black()
}

/// Our player's init starts the trigger that waited on it (`0x6e819e`, `0x6e81aa`), behind the
/// session's in-game set (`0x6e8199`): the flag stands from here, and the loading screen with it
/// ([`Cinematic::holds_loading_screen`]) until the start's fade ends.
pub(crate) fn start_waiting(world: &mut World) {
    let Some(mut cine) = world.get_resource_mut::<Cinematic>() else {
        return;
    };
    if cine.pending.is_none() || cine.started {
        return;
    }
    cine.started = true;
    cine.skip = false;
    if world.contains_resource::<crate::ui_host::screen_fade::ScreenFade>() {
        world.resource_scope(
            |world, mut fade: Mut<crate::ui_host::screen_fade::ScreenFade>| {
                fade_to_begin(&mut fade, world.get_resource::<LoadingScreen>(), true);
            },
        );
    }
}

/// The cinematic end (`0x51d7c0`) run by a stop's fade at black: drops any playing shot or started
/// trigger, leaves a trigger still waiting on our player's init in its latch (`[0xc9eaac]`), and
/// sends one `CMSG_COMPLETE_CINEMATIC` unconditionally (`0x51d8c3`).
fn end_stopped(cine: &mut Cinematic, net: Option<&NetCommands>) {
    if let Some(play) = cine.playing.take() {
        info!("cinematic: {} stopped", play.sequence_id);
    }
    if cine.started {
        if let Some(id) = cine.pending.take() {
            info!("cinematic: {id} stopped before it started");
        }
        cine.started = false;
    }
    cine.unshot = false;
    ack(net);
}

/// The started cinematic's begin with the install's camera files, in the world, where
/// `CinematicFrame` (the only ESC route) exists.
fn start_pending(
    mut cine: ResMut<Cinematic>,
    catalog: Option<Res<Cinematics>>,
    assets: Option<Res<WorldAssets>>,
    screen: Option<Res<LoadingScreen>>,
    net: Option<Res<NetCommands>>,
    state: Res<State<ClientState>>,
    mut fade: ResMut<crate::ui_host::screen_fade::ScreenFade>,
) {
    if *state.get() != ClientState::InWorld {
        return;
    }
    // A missing table or install still begins and ends: a started cinematic must not hold black.
    let none = Cinematics::default();
    begin(
        &mut cine,
        catalog.as_deref().unwrap_or(&none),
        &mut |row| match &assets {
            Some(assets) => CinematicPath::load(&mut assets.chain.lock_recover(), row),
            None => anyhow::bail!("no install"),
        },
        screen.as_deref(),
        net.as_deref(),
        &mut fade,
    );
}

/// The started cinematic's begin, the end of its start's fade (`0x527fe0`): the first shot, whose
/// arm drops the loading screen and lets `CINEMATIC_START` fire this frame (`0x527fec`).
fn begin(
    cine: &mut Cinematic,
    catalog: &Cinematics,
    load: &mut dyn FnMut(&benilla_formats::CinematicCameraRow) -> anyhow::Result<CinematicPath>,
    screen: Option<&LoadingScreen>,
    net: Option<&NetCommands>,
    fade: &mut crate::ui_host::screen_fade::ScreenFade,
) {
    let Some(id) = cine.pending else { return };
    // A trigger still waiting on our player's init has not started (`0x6e2f73`).
    if !cine.started {
        return;
    }
    // A stop's fade replaced the start's, so the begin never runs (`0x5ed489`-`0x5ed4b6`).
    if cine.skip {
        return;
    }
    // The shot is armed as the fade-out's completion, so all below runs at full black.
    if !fade_to_begin(fade, screen, false) {
        return;
    }
    // The begin's first act drops the loading screen a waiting trigger's init left up
    // (`0x527fe0`): the screen's own driver does it this frame, on the run armed below.
    cine.pending = None;
    cine.started = false;

    let rows: Vec<_> = catalog.0.shots(id).into_iter().cloned().collect();
    let mut shots = Vec::with_capacity(rows.len());
    for row in &rows {
        match load(row) {
            Ok(p) => shots.push(p),
            // One unreadable shot does not sink the cinematic: play what parses.
            Err(e) => warn!("cinematic: camera {} failed to load: {e:#}", row.id),
        }
    }
    if shots.is_empty() {
        warn!("cinematic: {id} has no shot to play — ending it");
        // A shot it replaces took the camera off the body: the end waits on the world (`0x51d831`).
        if cine.playing.take().is_some() {
            cine.settling = Some(SETTLE_BUDGET);
        }
        cine.unshot = true;
        return;
    }
    info!(
        "cinematic: playing {id} — {} shot(s), {} ms",
        shots.len(),
        shots.iter().map(|s| s.duration_ms).sum::<u32>()
    );
    // A trigger on top of a running cinematic replaces it, with no end and so no completion for the
    // old one (`0x527ff4`); a GM `.debug play cinematic` during an intro does this.
    if let Some(old) = cine.playing.take() {
        info!(
            "cinematic: {} replaced by {id} while playing",
            old.sequence_id
        );
    }
    cine.unshot = false;
    static RUN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    cine.playing = Some(Playing {
        run: RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        sequence_id: id,
        shots,
        index: 0,
        elapsed: Duration::ZERO,
    });
    announce_shot(net);
    // The tail of the shot arm: the shot fades in from the black it was armed under.
    fade.fade_in(crate::ui_host::screen_fade::CINEMATIC);
}

/// `CMSG_NEXT_CINEMATIC_CAMERA`, sent as each shot is armed, the first included. vmangos ignores it
/// (`MiscHandler.cpp:919`) and flies its camera copy on its own clock.
fn announce_shot(net: Option<&NetCommands>) {
    if let Some(net) = net {
        let _ = net.0.send(ClientCommand::NextCinematicCamera);
    }
}

/// The most seconds the end boundary holds black for the world, which usually takes under one;
/// running out logs and reveals anyway.
const SETTLE_BUDGET: f32 = 8.0;

/// Advance the shot and seat the camera on it; hand over to the next shot, or end the cinematic.
///
/// Runs after the camera update seats the follow camera, re-seated every frame, so the pose needs
/// no restore. The FOV is left alone: the M2 camera's `fov` is read by nothing on this path, its
/// one reader serving only portraits and `<Model>` frames.
fn drive(
    mut cine: ResMut<Cinematic>,
    time: Res<Time>,
    net: Option<Res<NetCommands>>,
    mut fade: ResMut<crate::ui_host::screen_fade::ScreenFade>,
    progress: Option<Res<benilla_world::terrain_stream::WorldLoadProgress>>,
    screen: Option<Res<LoadingScreen>>,
    mut camera: Query<&mut Transform, With<WorldCamera>>,
) {
    // --- The end boundary's tail: hold the black while the world comes back around the body.
    // Both terms, as each covers the other's one-frame race; either false keeps the black.
    if let Some(left) = cine.settling {
        let home = progress
            .as_deref()
            .is_some_and(|p| p.is_ready() && p.presentable())
            && !screen.as_deref().is_some_and(LoadingScreen::covering);
        let left = left - time.delta_secs();
        if home || left <= 0.0 {
            if !home {
                warn!(
                    "cinematic: the world did not come back inside the settle budget — \
                     revealing anyway"
                );
            }
            cine.settling = None;
            // The tail of the cinematic end fades back in to the live world.
            fade.fade_in(crate::ui_host::screen_fade::CINEMATIC);
        } else {
            cine.settling = Some(left);
        }
        return;
    }

    let skip = cine.skip;
    // A stop with no shot up (started trigger, waiting trigger, or nothing up): its fade's end is
    // the cinematic end (`0x5249a3` -> `0x51d7c0`), which raises `CINEMATIC_STOP` (`0x51d7d8`),
    // sends one `CMSG_COMPLETE_CINEMATIC` (`0x51d8c3`), leaves any waiting trigger in its latch,
    // and fades back in (`0x51d8dd`).
    if skip && cine.playing.is_none() {
        if !fade.is_black() {
            fade.fade_out_once(crate::ui_host::screen_fade::CINEMATIC);
            return;
        }
        let was_in_progress = cine.in_progress();
        cine.skip = false;
        end_stopped(&mut cine, net.as_deref());
        cine.stop_owed = true;
        if was_in_progress {
            cine.settling = Some(SETTLE_BUDGET);
        } else {
            // Nothing was up, so the camera never left the body: the end's world reload is skipped
            // (camera within 30 yd, `0x51d831`) and it fades straight back in (`0x51d8dd`).
            fade.fade_in(crate::ui_host::screen_fade::CINEMATIC);
        }
        return;
    }
    let Some(play) = cine.playing.as_mut() else {
        return;
    };
    play.elapsed += time.delta();

    // --- Every boundary cuts through black: a run-out shot or a skip fades out and steps at full
    // black, as the fade's completion, which keeps the cut invisible under a hitch.
    if skip || play.elapsed.as_millis() as u32 >= play.shot().duration_ms {
        if !fade.is_black() {
            fade.fade_out_once(crate::ui_host::screen_fade::CINEMATIC);
            // Fall through to seat the camera: what darkens is the shot's own last pose.
        } else {
            // Walk past every shot this frame's delta ran through, each owed its
            // `CMSG_NEXT_CINEMATIC_CAMERA`, inside one black.
            let mut ended = skip;
            while !ended {
                let play = cine.playing.as_mut().expect("checked above");
                if (play.elapsed.as_millis() as u32) < play.shot().duration_ms {
                    break;
                }
                let over = play.elapsed - Duration::from_millis(u64::from(play.shot().duration_ms));
                if play.index + 1 >= play.shots.len() {
                    ended = true;
                    break;
                }
                play.index += 1;
                play.elapsed = over;
                announce_shot(net.as_deref());
            }
            if ended {
                cine.skip = false;
                if skip {
                    // The end (`0x51d7c0`) sends one completion and leaves a waiting trigger alone.
                    end_stopped(&mut cine, net.as_deref());
                } else if let Some(play) = cine.playing.take() {
                    // A natural end leaves any latched trigger to be played next.
                    info!("cinematic: {} finished", play.sequence_id);
                    ack(net.as_deref());
                }
            }
            if ended {
                // Not faded in yet: the world around the body streamed away during the flight, so
                // hold the black the reference shows while its own load blocks.
                cine.settling = Some(SETTLE_BUDGET);
                return;
            }
            // The next shot comes in from the black it was armed under.
            fade.fade_in(crate::ui_host::screen_fade::CINEMATIC);
        }
    }

    let Ok(mut cam) = camera.single_mut() else {
        return;
    };
    let play = cine.playing.as_ref().expect("checked above");
    let shot = play.shot();
    // Clamped: under a boundary's fade the pose holds at the shot's last authored one.
    let view = shot.sample((play.elapsed.as_millis() as u32).min(shot.duration_ms));
    let eye = benilla_assets::coords::wow_to_bevy(view.eye);
    let target = benilla_assets::coords::wow_to_bevy(view.target);

    // The roll is about the view axis and authored around whole turns (`FlyByDwarf` holds 2π), so
    // it is applied as an angle, never tested for zero. The WoW-to-Bevy basis is a proper rotation,
    // so its sign carries.
    let forward = (target - eye).normalize_or_zero();
    let up = if forward == Vec3::ZERO {
        Vec3::Y
    } else if forward.cross(Vec3::Y).length_squared() < 1e-6 {
        // Looking straight up or down, rolling `Y` about `Y` is the identity: roll `Z` instead.
        Quat::from_axis_angle(forward, view.roll) * Vec3::Z
    } else {
        Quat::from_axis_angle(forward, view.roll) * Vec3::Y
    };
    cam.translation = eye;
    if forward != Vec3::ZERO {
        cam.look_at(target, up);
    }
}

/// `StopCinematic` (`0x524980`): tests nothing; arms its 0.25 s fade to black on every call,
/// replacing any running ramp (`0x5249ac` -> `0x5ed480`), and [`drive`] runs the cinematic end
/// (`0x51d7c0`) at full black without touching a waiting trigger (`[0xc9eaac]`).
pub(crate) fn stop(
    cine: &mut Cinematic,
    fade: Option<&mut crate::ui_host::screen_fade::ScreenFade>,
) {
    cine.skip = true;
    if let Some(fade) = fade {
        fade.fade_out(crate::ui_host::screen_fade::CINEMATIC);
    }
}

/// `StopCinematic` with the `World` in hand (`0x524980`).
pub(crate) fn stop_in(world: &mut World) {
    if !world.contains_resource::<Cinematic>() {
        return;
    }
    world.resource_scope(|world, mut cine: Mut<Cinematic>| {
        let mut fade = world.get_resource_mut::<crate::ui_host::screen_fade::ScreenFade>();
        stop(&mut cine, fade.as_deref_mut());
    });
}

/// Leaving the world drops a cinematic without acking; the socket goes with it.
fn abandon_on_leaving_world(
    mut cine: ResMut<Cinematic>,
    mut fade: ResMut<crate::ui_host::screen_fade::ScreenFade>,
) {
    if let Some(play) = cine.playing.take() {
        info!("cinematic: {} abandoned (left the world)", play.sequence_id);
    }
    cine.pending = None;
    cine.started = false;
    cine.skip = false;
    cine.settling = None;
    cine.stop_owed = false;
    cine.unshot = false;
    // Clear any fade: the glue comes up next and must not sit behind our black.
    fade.clear();
}

/// Fire the `CINEMATIC_START`/`CINEMATIC_STOP` edges with the `World` lent (`0x527fec`,
/// `0x51d7d8`), from the fade layer's paint as 12340 does (`0x523530` -> `0x51d7c0` the stop), once
/// the in-game UI is up: into a VM with no `CinematicFrame` nothing would listen for ESC.
/// `InCinematic()` reads the flag at its call. The memo is per VM, so a `/reload` mid-cinematic re-fires
/// `CINEMATIC_START` into the rebuilt tree.
fn feed_ui(
    world: &mut World,
    mut published: Local<crate::ui_host::script::VmMemo<Option<Option<u64>>>>,
) {
    let Some(cine) = world.get_resource::<Cinematic>() else {
        return;
    };
    // Keyed on the run: a begin over a shot still up raises its own `CINEMATIC_START` (`0x527fec`).
    let run = cine.begun_run();
    let playing = run.is_some();
    let unshot = cine.unshot;
    // An end with no shot begun raises its stop all the same (`0x51d7d8`).
    let owed = !playing && cine.stop_owed;
    if owed {
        world.resource_mut::<Cinematic>().stop_owed = false;
    }
    let edge = crate::ui_host::script::safe_world::lend(world, |script| {
        // VM-scoped: a plain `Local` would leave ESC dead after a mid-cinematic `/reload`.
        let published = published.get(script);
        // Both edges in one call, the camera's start failing between them (`0x527fec`, `0x527ffe`).
        if unshot {
            *published = Some(None);
            script.fire_event("CINEMATIC_START", vec![]);
            script.fire_event("CINEMATIC_STOP", vec![]);
            return true;
        }
        if owed {
            *published = Some(None);
            script.fire_event("CINEMATIC_STOP", vec![]);
            return true;
        }
        if *published == Some(run) {
            return false;
        }
        // A fresh VM is already out of a cinematic: seed the memo rather than fire a
        // `CINEMATIC_STOP` the reference never sends unedged.
        if published.is_none() && !playing {
            *published = Some(None);
            return false;
        }
        *published = Some(run);
        script.fire_event(
            if playing {
                "CINEMATIC_START"
            } else {
                "CINEMATIC_STOP"
            },
            vec![],
        );
        true
    });
    if unshot {
        end_unshot(world);
    }
    // The end's chat zone update follows its event (`0x51d7d8`, `0x51d915`), then the input
    // control's cursor bit and world enter (`0x51d91f`-`0x51d932`).
    if edge == Some(true) && !playing {
        crate::windows::chat::zone_update_after_cinematic(world);
        crate::ui_host::script::live::fire_handler_events(world);
        crate::player::camera::cursor_bit_returned_in_call(world);
    }
}

/// The rest of the end of a cinematic with no shot, behind its `CINEMATIC_STOP`: one completion
/// (`0x51d8c3`), the flag down (`0x51d8d7`) and the fade back in (`0x51d8dd`). The camera never left
/// the body, so there is no world wait (`0x51d831`) unless a shot it replaced left one.
fn end_unshot(world: &mut World) {
    let mut cine = world.resource_mut::<Cinematic>();
    cine.unshot = false;
    // A stop from an edge's handler armed a fade this end's fade-in replaces (`0x5ed080`).
    cine.skip = false;
    let settling = cine.settling.is_some();
    ack(world.get_resource::<NetCommands>());
    if !settling {
        if let Some(mut fade) = world.get_resource_mut::<crate::ui_host::screen_fade::ScreenFade>()
        {
            fade.fade_in(crate::ui_host::screen_fade::CINEMATIC);
        }
    }
}

fn ack(net: Option<&NetCommands>) {
    if let Some(net) = net {
        let _ = net.0.send(ClientCommand::CompleteCinematic);
    }
}

/// The ack ledger: one `CMSG_COMPLETE_CINEMATIC` per accepted trigger, which no screen shows.
#[cfg(test)]
mod ack_ledger {
    use super::*;
    use benilla_session::net::ClientCommand;

    fn wire() -> (NetCommands, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        (NetCommands(tx), rx)
    }

    fn acks(rx: &crossbeam_channel::Receiver<ClientCommand>) -> usize {
        rx.try_iter()
            .filter(|c| matches!(c, ClientCommand::CompleteCinematic))
            .count()
    }

    /// Run `drive` once with the screen already at full black, the frame a boundary settles on.
    fn settle_at_black(cine: Cinematic, net: NetCommands) -> App {
        let mut fade = crate::ui_host::screen_fade::ScreenFade::default();
        fade.fade_out(0.0);
        assert!(fade.is_black());
        let mut app = App::new();
        app.insert_resource(cine);
        app.insert_resource(net);
        app.insert_resource(fade);
        app.init_resource::<Time>();
        app.add_systems(Update, drive);
        app.update();
        app
    }

    /// The ESC skip's one ack is paid at full black, not at the key press.
    #[test]
    fn stopping_a_playing_cinematic_acks_it_once() {
        let (net, rx) = wire();
        let mut cine = Cinematic::playing_for_test();
        stop(&mut cine, None);
        assert_eq!(acks(&rx), 0, "nothing is paid before the screen is black");
        assert!(cine.is_playing(), "and the shot is still up, fading out");

        let app = settle_at_black(cine, net);
        assert_eq!(acks(&rx), 1, "paid once, at black");
        assert!(!app.world().resource::<Cinematic>().is_playing());
    }

    /// The end (`0x51d7c0`) sends one `CMSG_COMPLETE_CINEMATIC` (`0x51d8c3`) and leaves a trigger
    /// still waiting on our player's init (`[0xc9eaac]`) in its latch.
    #[test]
    fn a_stop_over_a_playing_shot_and_waiting_latch_acks_once_and_keeps_the_latch() {
        let (net, rx) = wire();
        let mut cine = Cinematic::playing_for_test();
        cine.pending = Some(41);
        stop(&mut cine, None);
        let app = settle_at_black(cine, net);
        assert_eq!(acks(&rx), 1, "one completion from the end");
        assert_eq!(
            app.world().resource::<Cinematic>().pending,
            Some(41),
            "the waiting trigger survives in its latch"
        );
    }

    /// A natural end leaves a latched trigger to be played, not acked.
    #[test]
    fn a_natural_end_does_not_pay_off_a_latched_trigger() {
        let (net, rx) = wire();
        // A shot-less `playing_for_test` cannot run out through `drive`, so this runs the
        // natural-end branch itself.
        let mut cine = Cinematic::playing_for_test();
        cine.pending = Some(41);
        let net_ref = &net;
        if let Some(play) = cine.playing.take() {
            info!("cinematic: {} finished", play.sequence_id);
            ack(Some(net_ref));
        }
        assert_eq!(acks(&rx), 1, "only the one that was on screen");
        assert_eq!(cine.pending, Some(41), "the latch survives to be played");
    }

    /// `StopCinematic()` with nothing up (`0x524980` -> `0x51d7c0`) still arms the fade to black,
    /// sends one `CMSG_COMPLETE_CINEMATIC` at black and owes `CINEMATIC_STOP`, then fades straight
    /// back in without waiting on the world, never setting `in_progress()`.
    #[test]
    fn stopping_with_nothing_up_runs_the_end_through_black_and_back() {
        let (net, rx) = wire();
        let mut app = App::new();
        app.init_resource::<Cinematic>();
        app.insert_resource(net);
        app.init_resource::<crate::ui_host::screen_fade::ScreenFade>();
        app.init_resource::<Time>();
        // The world still streaming: an end with nothing up does not wait on it.
        app.insert_resource(benilla_world::terrain_stream::WorldLoadProgress {
            ready: 0,
            total: 1,
            ..Default::default()
        });
        app.add_systems(Update, drive);
        stop_in(app.world_mut());
        assert!(
            app.world()
                .resource::<crate::ui_host::screen_fade::ScreenFade>()
                .is_fading_out(),
            "arms the fade to black even with no cinematic up"
        );
        assert_eq!(acks(&rx), 0, "nothing paid before black");
        assert!(!app.world().resource::<Cinematic>().in_progress());

        app.world_mut()
            .resource_mut::<crate::ui_host::screen_fade::ScreenFade>()
            .fade_out(0.0);
        app.update();
        assert_eq!(acks(&rx), 1, "one completion at black");
        let cine = app.world().resource::<Cinematic>();
        assert!(cine.stop_owed, "CINEMATIC_STOP is owed");
        assert!(!cine.in_progress(), "no cinematic was ever in progress");
        assert!(
            cine.settling.is_none(),
            "the camera never left the body: no world wait (`0x51d831`)"
        );
        assert!(
            !app.world()
                .resource::<crate::ui_host::screen_fade::ScreenFade>()
                .is_black(),
            "fades straight back in (`0x51d8dd`)"
        );
    }

    /// Leaving the world pays nothing, as the reference's teardown.
    #[test]
    fn abandoning_the_world_acks_nothing() {
        let (net, rx) = wire();
        let mut app = App::new();
        app.insert_resource(Cinematic::playing_for_test());
        app.insert_resource(net);
        app.init_resource::<crate::ui_host::screen_fade::ScreenFade>();
        app.add_systems(Update, abandon_on_leaving_world);
        app.update();
        assert_eq!(acks(&rx), 0);
        assert!(!app.world().resource::<Cinematic>().is_playing());
    }
}

/// The end boundary holds the black until the world is back around the body, where the reference
/// blocks on its terrain load.
#[cfg(test)]
mod settling_under_black {
    use super::*;
    use benilla_session::net::ClientCommand;
    use benilla_world::terrain_stream::WorldLoadProgress;

    fn wire() -> (NetCommands, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        (NetCommands(tx), rx)
    }

    /// A world that is, or is not, presentable at the focus.
    fn world(home: bool) -> WorldLoadProgress {
        WorldLoadProgress {
            ready: 1,
            total: 1,
            focus_resident: home,
            scene_ready: home,
            ..Default::default()
        }
    }

    /// An app sitting on the end boundary at full black, with the world still away.
    fn ended_at_black() -> App {
        let (net, _rx) = wire();
        let mut fade = crate::ui_host::screen_fade::ScreenFade::default();
        fade.fade_out(0.0);
        let mut cine = Cinematic::playing_for_test();
        cine.skip = true; // the shot is over; `playing_for_test` has no shot to run out
        let mut app = App::new();
        app.insert_resource(cine);
        app.insert_resource(net);
        app.insert_resource(fade);
        app.insert_resource(world(false));
        app.init_resource::<Time>();
        app.add_systems(Update, drive);
        app.update();
        app
    }

    #[test]
    fn the_shot_ends_into_black_and_stays_there_while_the_world_is_away() {
        let app = ended_at_black();
        assert!(
            !app.world().resource::<Cinematic>().is_playing(),
            "the shot is over and acked"
        );
        assert!(
            app.world().resource::<Cinematic>().settling.is_some(),
            "…and the end boundary latched a settle rather than finishing"
        );
        assert!(
            app.world()
                .resource::<crate::ui_host::screen_fade::ScreenFade>()
                .is_black(),
            "**the screen is still black** — this is the loading cover that never gets shown"
        );
    }

    #[test]
    fn the_world_coming_home_is_what_reveals_it() {
        let mut app = ended_at_black();
        app.insert_resource(world(true));
        app.update();
        assert!(
            app.world().resource::<Cinematic>().settling.is_none(),
            "the settle is done"
        );
        assert!(
            !app.world()
                .resource::<crate::ui_host::screen_fade::ScreenFade>()
                .is_black(),
            "and the world fades back in"
        );
    }

    /// The cinematic flag (`0xbd07fc`) clears at the end only after its world wait (`0x51d876`,
    /// `0x51d8d7`), so it holds through the settle black and drops with the reveal.
    #[test]
    fn the_cinematic_flag_spans_the_settle_and_drops_with_the_reveal() {
        let mut app = ended_at_black();
        assert!(app.world().resource::<Cinematic>().in_progress());
        app.insert_resource(world(true));
        app.update();
        assert!(!app.world().resource::<Cinematic>().in_progress());
    }

    #[test]
    fn a_world_that_never_returns_still_gets_the_screen_back() {
        let mut app = ended_at_black();
        // Spend the whole budget with the world still away.
        app.world_mut().resource_mut::<Cinematic>().settling = Some(0.0);
        app.update();
        assert!(app.world().resource::<Cinematic>().settling.is_none());
        assert!(
            !app.world()
                .resource::<crate::ui_host::screen_fade::ScreenFade>()
                .is_black(),
            "the screen comes back even though the world did not"
        );
    }
}

/// The trigger's turn: where the cinematic flag first stands.
#[cfg(test)]
mod trigger_turn {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    /// A world whose catalog can play sequence 41, in the game or ahead of our player's init.
    fn world(in_game: bool) -> World {
        let mut world = World::new();
        world.init_resource::<Cinematic>();
        world.insert_resource(Cinematics(CinematicCatalog::from_rows(
            [benilla_formats::CinematicSequence {
                id: 41,
                sound_id: 0,
                cameras: vec![7],
            }],
            [benilla_formats::CinematicCameraRow {
                id: 7,
                model: r"Cameras\FlyBy.mdx".into(),
                sound_id: 0,
                origin: [0.0; 3],
                origin_facing: 0.0,
            }],
        )));
        world.insert_resource(if in_game {
            crate::windows::logout::LogoutState::in_game()
        } else {
            crate::windows::logout::LogoutState::default()
        });
        world
    }

    fn trigger(world: &mut World, id: u32) {
        world
            .run_system_once_with(
                on_trigger,
                benilla_protocol::SessionEvent::CinematicTriggered { cinematic_id: id },
            )
            .unwrap();
    }

    /// In the game the handler calls the start (`0x6e2f5a`), which sets the flag (`0x528bd6`): it
    /// stands when the handler returns, with no frame run.
    #[test]
    fn a_trigger_in_the_game_sets_the_flag_in_the_packets_turn() {
        let mut world = world(true);
        trigger(&mut world, 41);
        let cine = world.resource::<Cinematic>();
        assert!(cine.in_progress());
        assert!(!cine.is_playing());
    }

    /// A trigger over one that waits, fades or plays takes its place with no completion for it
    /// (`0x5ed4ab`, `0x527ff4`): only an end sends one (`0x51d89d`).
    #[test]
    fn a_replaced_cinematic_sends_no_completion() {
        for in_game in [false, true] {
            let mut world = world(in_game);
            let (tx, rx) = crossbeam_channel::unbounded();
            world.insert_resource(NetCommands(tx));
            trigger(&mut world, 41);
            trigger(&mut world, 81);
            assert_eq!(world.resource::<Cinematic>().pending, Some(81));
            assert_eq!(rx.try_iter().count(), 0, "in the game {in_game}");
        }
    }

    /// Ahead of our player's init the id waits (`0x6e2f73`) with the flag down; the init starts it
    /// (`0x6e81aa`) and the flag stands from there, whatever covers the screen.
    #[test]
    fn a_trigger_before_our_init_waits_and_the_init_starts_it() {
        let mut world = world(false);
        trigger(&mut world, 41);
        assert!(world.resource::<Cinematic>().is_waiting());
        assert!(!world.resource::<Cinematic>().in_progress());
        start_waiting(&mut world);
        assert!(world.resource::<Cinematic>().in_progress());
        assert!(world.resource::<Cinematic>().is_waiting());
    }

    /// The start clears the cursor bit (`0x528be5`, `0x5fa890` at `0x528bed`): the cursor hides
    /// with the fade still to run and no shot up, and a trigger waiting on the init hides nothing.
    #[test]
    fn a_cinematics_start_hides_the_cursor_ahead_of_its_first_shot() {
        for in_game in [true, false] {
            let mut world = world(in_game);
            world.spawn((
                bevy::window::CursorOptions::default(),
                bevy::window::PrimaryWindow,
            ));
            let visible = |world: &mut World| {
                world
                    .query::<&bevy::window::CursorOptions>()
                    .single(world)
                    .unwrap()
                    .visible
            };
            trigger(&mut world, 41);
            world.run_system_cached(hide_cursor).unwrap();
            assert_eq!(visible(&mut world), !in_game);
            start_waiting(&mut world);
            world.run_system_cached(hide_cursor).unwrap();
            assert!(!visible(&mut world));
            assert!(!world.resource::<Cinematic>().is_playing());
        }
    }

    /// The start arms its fade before it returns (`0x528bf2`, `0x528c22`): in the game the ramp is
    /// running at the handler's return, and its end is the begin (`0x527fe0`).
    #[test]
    fn a_trigger_in_the_game_arms_the_fade_in_the_packets_turn() {
        let mut world = world(true);
        world.init_resource::<crate::ui_host::screen_fade::ScreenFade>();
        world.init_resource::<LoadingScreen>();
        trigger(&mut world, 41);
        let mut fade = world.resource_mut::<crate::ui_host::screen_fade::ScreenFade>();
        assert!(fade.is_fading_out(), "armed by the handler, no frame run");
        assert!(
            !fade_to_begin(&mut fade, None, false),
            "the ramp has not ended"
        );
        fade.fade_out(0.0);
        assert!(fade_to_begin(&mut fade, None, false), "black is the begin");
    }

    /// A trigger that waited is started by our init under the loading screen, which the init then
    /// leaves up (`0x6e81b8`): the screen is held, the fade runs once its load is in, and the
    /// fade's end is what may drop it (`0x527fe0`), never the screen itself.
    #[test]
    fn a_waiting_trigger_holds_the_loading_screen_for_its_fade() {
        let mut world = world(false);
        world.init_resource::<crate::ui_host::screen_fade::ScreenFade>();
        world.insert_resource(LoadingScreen::test_covering());
        trigger(&mut world, 41);
        assert!(
            !world.resource::<Cinematic>().holds_loading_screen(),
            "a trigger still waiting on the init holds nothing"
        );
        start_waiting(&mut world);
        assert!(world.resource::<Cinematic>().holds_loading_screen());
        assert!(
            !world
                .resource::<crate::ui_host::screen_fade::ScreenFade>()
                .is_fading_out(),
            "the streamed load is not in: the ramp waits where 12340's load has returned"
        );

        world.insert_resource(LoadingScreen::test_loaded());
        world.resource_scope(
            |world, mut fade: Mut<crate::ui_host::screen_fade::ScreenFade>| {
                let screen = world.resource::<LoadingScreen>();
                assert!(!fade_to_begin(&mut fade, Some(screen), false));
                assert!(
                    fade.is_fading_out(),
                    "the load is in: the fade runs over the screen"
                );
                fade.fade_out(0.0);
                assert!(fade_to_begin(&mut fade, Some(screen), false));
            },
        );
        assert!(
            world.resource::<LoadingScreen>().covering(),
            "the screen stood through the whole ramp"
        );
    }

    /// `StopCinematic` over a started cinematic with no shot yet arms its own fade in the call
    /// (`0x5249ac`), replacing the start's from clear (`0x5ed489`, `0x5ed23c`): the begin never
    /// runs, and the fade's end is
    /// the cinematic end (`0x5249a3`), which acks, owes `CINEMATIC_STOP` (`0x51d7d8`), and fades
    /// the screen back in once the world is there (`0x51d8dd`).
    #[test]
    fn a_stop_before_the_begin_ends_at_its_own_black_and_fades_back_in() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        let mut seed = world(true);
        app.init_resource::<Cinematic>();
        app.insert_resource(seed.remove_resource::<Cinematics>().unwrap());
        app.insert_resource(
            seed.remove_resource::<crate::windows::logout::LogoutState>()
                .unwrap(),
        );
        app.insert_resource(NetCommands(tx));
        app.init_resource::<crate::ui_host::screen_fade::ScreenFade>();
        app.init_resource::<Time>();
        app.insert_resource(benilla_world::terrain_stream::WorldLoadProgress {
            ready: 1,
            total: 1,
            focus_resident: true,
            scene_ready: true,
            ..Default::default()
        });
        app.add_systems(Update, drive);
        trigger(app.world_mut(), 41);
        app.world_mut()
            .resource_mut::<crate::ui_host::screen_fade::ScreenFade>()
            .test_advance(crate::ui_host::screen_fade::CINEMATIC / 2.0);
        stop_in(app.world_mut());
        fn fade(app: &App) -> &crate::ui_host::screen_fade::ScreenFade {
            app.world()
                .resource::<crate::ui_host::screen_fade::ScreenFade>()
        }
        assert!(fade(&app).is_fading_out(), "the stop's fade runs");
        assert_eq!(
            fade(&app).alpha(),
            0.0,
            "from clear over its own full 0.25 s, whatever the start's ramp had reached"
        );
        assert!(
            app.world().resource::<Cinematic>().holds_loading_screen(),
            "the start stands until the stop's fade ends"
        );

        app.update();
        assert_eq!(rx.try_iter().count(), 0, "nothing is paid before black");
        assert!(app.world().resource::<Cinematic>().in_progress());

        // The ramp's end, where the start's begin would have run.
        app.world_mut()
            .resource_mut::<crate::ui_host::screen_fade::ScreenFade>()
            .fade_out(0.0);
        app.update();
        let acks = rx
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::CompleteCinematic))
            .count();
        assert_eq!(acks, 1, "the end acks once, at black");
        let cine = app.world().resource::<Cinematic>();
        assert!(!cine.holds_loading_screen() && !cine.is_waiting());
        assert!(cine.stop_owed, "CINEMATIC_STOP is owed");
        assert!(cine.in_progress(), "the flag holds through the world wait");
        assert!(fade(&app).is_black());

        app.update();
        assert!(!app.world().resource::<Cinematic>().in_progress());
        assert!(!fade(&app).is_black(), "the end's tail fades back in");
        assert!(!fade(&app).is_fading_out());
    }

    /// A start arms its fade over a stop's still running (`0x5ed489`), so the new trigger begins
    /// and the replaced end never runs; its ramp is its own, from clear (`0x5ed23c`).
    #[test]
    fn a_trigger_over_a_stops_fade_takes_the_fade_back() {
        let mut world = world(true);
        world.init_resource::<crate::ui_host::screen_fade::ScreenFade>();
        trigger(&mut world, 41);
        stop_in(&mut world);
        assert!(world.resource::<Cinematic>().skip);
        world
            .resource_mut::<crate::ui_host::screen_fade::ScreenFade>()
            .test_advance(crate::ui_host::screen_fade::CINEMATIC / 2.0);
        trigger(&mut world, 41);
        let cine = world.resource::<Cinematic>();
        assert!(!cine.skip && cine.holds_loading_screen());
        let fade = world.resource::<crate::ui_host::screen_fade::ScreenFade>();
        assert!(fade.is_fading_out());
        assert_eq!(fade.alpha(), 0.0);
    }

    /// The same over a shot on screen: the arm has no shot test (`0x528c05`-`0x528c22`), so a stop
    /// of a playing cinematic is replaced by a trigger inside its fade and its end never runs
    /// (`0x5ed489`-`0x5ed4b6`, `0x5ed577`).
    #[test]
    fn a_trigger_over_a_stop_of_a_playing_shot_takes_the_fade_back() {
        let mut world = world(true);
        world.insert_resource(Cinematic::playing_for_test());
        world.init_resource::<crate::ui_host::screen_fade::ScreenFade>();
        stop_in(&mut world);
        assert!(world.resource::<Cinematic>().skip);
        trigger(&mut world, 41);
        let cine = world.resource::<Cinematic>();
        assert!(!cine.skip, "the stop's end is gone with its fade");
        assert!(cine.is_playing() && cine.holds_loading_screen());
    }

    /// A trigger still waiting on our player's init (`[0xc9eaac]`) survives `StopCinematic`
    /// (`0x524980` -> `0x51d7c0`): the stop arms its fade and runs its end at black, leaving the
    /// waiting trigger in its latch so our player's init (`0x6e81aa`) still starts it.
    #[test]
    fn a_stop_over_a_waiting_trigger_runs_its_end_and_keeps_the_latch_for_init() {
        let (mut app, rx) = frame(false);
        trigger(app.world_mut(), 41);
        stop_in(app.world_mut());
        assert!(app
            .world()
            .resource::<crate::ui_host::screen_fade::ScreenFade>()
            .is_fading_out());
        assert!(app.world().resource::<Cinematic>().is_waiting());

        app.world_mut()
            .resource_mut::<crate::ui_host::screen_fade::ScreenFade>()
            .fade_out(0.0);
        app.update();
        assert_eq!(
            rx.try_iter()
                .filter(|c| matches!(c, ClientCommand::CompleteCinematic))
                .count(),
            1,
            "the stop's end sends one completion"
        );
        let cine = app.world().resource::<Cinematic>();
        assert!(cine.stop_owed, "CINEMATIC_STOP is owed");
        assert!(cine.is_waiting(), "the waiting trigger stayed in its latch");
        assert!(!cine.in_progress());

        // Our player's init still starts the waiting trigger (`0x6e81aa`).
        start_waiting(app.world_mut());
        assert!(app.world().resource::<Cinematic>().in_progress());
        assert!(app.world().resource::<Cinematic>().holds_loading_screen());
    }

    /// A rig running the begin ahead of `drive`, as the frame does, with a loader that finds no
    /// camera file: `(app, wire)`.
    fn frame(in_game: bool) -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        let mut seed = world(in_game);
        app.init_resource::<Cinematic>();
        app.insert_resource(seed.remove_resource::<Cinematics>().unwrap());
        app.insert_resource(
            seed.remove_resource::<crate::windows::logout::LogoutState>()
                .unwrap(),
        );
        app.insert_resource(NetCommands(tx));
        app.init_resource::<crate::ui_host::screen_fade::ScreenFade>();
        app.init_resource::<Time>();
        fn begin_with_no_file(
            mut cine: ResMut<Cinematic>,
            catalog: Res<Cinematics>,
            net: Res<NetCommands>,
            mut fade: ResMut<crate::ui_host::screen_fade::ScreenFade>,
        ) {
            begin(
                &mut cine,
                &catalog,
                &mut |_| anyhow::bail!("no install"),
                None,
                Some(&net),
                &mut fade,
            );
        }
        app.add_systems(Update, (begin_with_no_file, drive).chain());
        (app, rx)
    }

    /// The rig's begin does run at the start's black: with no stop it consumes the latch.
    #[test]
    fn the_begin_runs_at_the_starts_black() {
        let (mut app, rx) = frame(true);
        trigger(app.world_mut(), 41);
        app.world_mut()
            .resource_mut::<crate::ui_host::screen_fade::ScreenFade>()
            .fade_out(0.0);
        app.update();
        let cine = app.world().resource::<Cinematic>();
        assert!(!cine.is_waiting(), "the begin took the latch");
        assert!(!cine.stop_owed, "and no stop's end ran");
        assert!(
            cine.unshot && cine.in_progress(),
            "its fileless shot list owes the end"
        );
        assert_eq!(rx.try_iter().count(), 0, "paid behind the edges");
    }

    /// A trigger with no shot over one that is up ends the flight: the camera is off the body, so
    /// the flag and the black hold for the world (`0x51d831`), and the shot it takes over sends no
    /// completion (`0x527ff4`).
    #[test]
    fn a_shotless_begin_over_a_shot_ends_it_into_the_world_wait() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let mut cine = Cinematic::playing_for_test();
        cine.pending = Some(99);
        cine.started = true;
        let mut fade = crate::ui_host::screen_fade::ScreenFade::default();
        fade.fade_out(0.0);
        begin(
            &mut cine,
            &Cinematics::default(),
            &mut |_| anyhow::bail!("no install"),
            None,
            Some(&net),
            &mut fade,
        );
        assert_eq!(rx.try_iter().count(), 0);
        assert!(!cine.is_playing() && cine.unshot);
        assert!(cine.settling.is_some(), "into the world wait");
        assert!(fade.is_black(), "under black");
    }

    /// A stop's fade replaced the start's, so at black the begin does not run (`0x5ed489`-
    /// `0x5ed4b6`): the frame's begin, ahead of `drive`, leaves the latch for the end to pay
    /// (`0x5249a3`, `0x51d7d8`).
    #[test]
    fn the_begin_does_not_run_under_a_stop() {
        let (mut app, rx) = frame(true);
        trigger(app.world_mut(), 41);
        stop_in(app.world_mut());
        app.world_mut()
            .resource_mut::<crate::ui_host::screen_fade::ScreenFade>()
            .fade_out(0.0);
        app.update();
        let cine = app.world().resource::<Cinematic>();
        assert!(!cine.is_playing(), "no shot began");
        assert!(cine.stop_owed, "the end ran: CINEMATIC_STOP is owed");
        assert!(cine.settling.is_some(), "into the end's world wait");
        assert!(app
            .world()
            .resource::<crate::ui_host::screen_fade::ScreenFade>()
            .is_black());
        let sent: Vec<_> = rx.try_iter().collect();
        assert_eq!(sent.len(), 1, "one completion, the end's");
        assert!(matches!(sent[0], ClientCommand::CompleteCinematic));
    }

    #[test]
    fn nothing_waiting_starts_nothing() {
        let mut world = world(true);
        start_waiting(&mut world);
        assert!(!world.resource::<Cinematic>().in_progress());
    }

    /// Id 99 names no row, and row 41's camera cannot load with no install: each starts as any
    /// trigger (`0x528b48`), raises both edges at its fade's end with the flag standing, and ends
    /// there with one completion (`0x527ff4` -> `0x51d7c0`).
    #[test]
    fn a_cinematic_with_no_shot_starts_and_ends_with_both_edges() {
        for id in [99, 41] {
            let mut world = world(true);
            let (tx, rx) = crossbeam_channel::unbounded();
            let script = UiScript::new().unwrap();
            script
                .run(
                    r#"SEEN = {}
                       local f = CreateFrame("Frame")
                       f:RegisterEvent("CINEMATIC_START")
                       f:RegisterEvent("CINEMATIC_STOP")
                       f:SetScript("OnEvent", function(_, e)
                           SEEN[#SEEN + 1] = e .. " " .. tostring(InCinematic())
                       end)"#,
                )
                .unwrap();
            world.insert_non_send_resource(script);
            world.insert_resource(NetCommands(tx));
            world.init_resource::<crate::ui_host::screen_fade::ScreenFade>();
            world.insert_resource(State::new(ClientState::InWorld));
            let mut frame = Schedule::default();
            frame.add_systems((start_pending, feed_ui).chain());

            trigger(&mut world, id);
            assert!(world.resource::<Cinematic>().in_progress(), "{id}");
            frame.run(&mut world);
            assert!(
                rx.try_iter().next().is_none(),
                "{id}: no ack before the fade"
            );

            // The fade's end.
            world
                .resource_mut::<crate::ui_host::screen_fade::ScreenFade>()
                .fade_out(0.0);
            frame.run(&mut world);
            frame.run(&mut world);
            let seen = world
                .non_send_resource::<UiScript>()
                .eval::<Vec<String>>("return SEEN")
                .unwrap();
            assert_eq!(seen, ["CINEMATIC_START 1", "CINEMATIC_STOP 1"], "{id}");
            let sent: Vec<_> = rx.try_iter().collect();
            assert!(
                matches!(
                    sent[..],
                    [benilla_session::net::ClientCommand::CompleteCinematic]
                ),
                "{id}: one completion"
            );
            let cine = world.resource::<Cinematic>();
            assert!(!cine.in_progress() && !cine.is_waiting(), "{id}");
            let fade = world.resource::<crate::ui_host::screen_fade::ScreenFade>();
            assert!(!fade.is_black(), "{id}: the world comes back");
        }
    }
}

/// The cinematic's edges into the VM: `CINEMATIC_START` and `CINEMATIC_STOP`, with what
/// `InCinematic()` answers inside each.
#[cfg(test)]
mod ui_edges {
    use super::*;

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<Cinematic>();
        let script = UiScript::new().unwrap();
        script
            .run(
                r#"SEEN = {}
                   local f = CreateFrame("Frame")
                   f:RegisterEvent("CINEMATIC_START")
                   f:RegisterEvent("CINEMATIC_STOP")
                   f:SetScript("OnEvent", function(_, e)
                       SEEN[#SEEN + 1] = e .. " " .. tostring(InCinematic())
                   end)"#,
            )
            .unwrap();
        app.insert_non_send_resource(script);
        app.add_systems(Update, feed_ui);
        app
    }

    fn seen(app: &mut App) -> Vec<String> {
        app.world()
            .non_send_resource::<UiScript>()
            .eval::<Vec<String>>("local t = SEEN; SEEN = {}; return t")
            .unwrap()
    }

    /// A start and an end each fire once, on the frame the state moved, and a VM that never saw a
    /// cinematic fires no stop. `InCinematic()` reads the flag at the call (`0x516763`): it stands
    /// through `CINEMATIC_STOP` (`0x51d7d8`) until the world wait's end clears it (`0x51d8d7`),
    /// and from the trigger's start (`0x528bd6`), ahead of `CINEMATIC_START` (`0x527fec`).
    #[test]
    fn the_edges_fire_once_each() {
        let mut app = app();
        app.update();
        assert_eq!(seen(&mut app), Vec::<String>::new(), "no unedged stop");
        *app.world_mut().resource_mut::<Cinematic>() = Cinematic::playing_for_test();
        app.update();
        app.update();
        assert_eq!(seen(&mut app), ["CINEMATIC_START 1"]);
        // A begin over the shot still up raises its own start, with no stop between (`0x527fec`).
        app.world_mut()
            .resource_mut::<Cinematic>()
            .playing
            .as_mut()
            .unwrap()
            .run = 7;
        app.update();
        app.update();
        assert_eq!(seen(&mut app), ["CINEMATIC_START 1"]);
        {
            let mut cine = app.world_mut().resource_mut::<Cinematic>();
            cine.playing = None;
            cine.settling = Some(SETTLE_BUDGET);
        }
        app.update();
        app.update();
        assert_eq!(seen(&mut app), ["CINEMATIC_STOP 1"]);
        let answer = |app: &mut App| {
            crate::ui_host::script::safe_world::lend(app.world_mut(), |s| {
                s.eval::<Option<f64>>("return InCinematic()").unwrap()
            })
            .unwrap()
        };
        assert_eq!(answer(&mut app), Some(1.0), "the world wait holds the flag");
        app.world_mut().resource_mut::<Cinematic>().settling = None;
        assert_eq!(answer(&mut app), None, "cleared at the wait's end");
        // The trigger's start, its fade still running and no `CINEMATIC_START` yet.
        {
            let mut cine = app.world_mut().resource_mut::<Cinematic>();
            cine.pending = Some(41);
            cine.started = true;
        }
        assert_eq!(answer(&mut app), Some(1.0));
        assert_eq!(seen(&mut app), Vec::<String>::new());
    }

    /// An end that ran with no shot begun still raises `CINEMATIC_STOP` (`0x51d7d8`), once, with
    /// the flag standing (`0x51d8d7` is behind it), and no `CINEMATIC_START` came before it.
    #[test]
    fn an_end_with_no_shot_begun_raises_its_stop() {
        let mut app = app();
        app.update();
        {
            let mut cine = app.world_mut().resource_mut::<Cinematic>();
            cine.stop_owed = true;
            cine.settling = Some(SETTLE_BUDGET);
        }
        app.update();
        app.update();
        assert_eq!(seen(&mut app), ["CINEMATIC_STOP 1"]);
        assert!(!app.world().resource::<Cinematic>().stop_owed);
    }

    /// A movie clears the input control's cursor bit at its start (`0x523604`) and gives it back
    /// at its stop (`0x5188d2`): the hardware cursor hides while it plays, as for a cinematic.
    #[test]
    fn a_movie_hides_the_cursor_while_it_plays() {
        let mut world = World::new();
        world.init_resource::<Cinematic>();
        world.insert_resource(crate::windows::movie::MoviePlaying::playing_for_test());
        world.spawn((
            bevy::window::CursorOptions::default(),
            bevy::window::PrimaryWindow,
        ));
        let visible = |world: &mut World| {
            world
                .query::<&bevy::window::CursorOptions>()
                .single(world)
                .unwrap()
                .visible
        };
        world.run_system_cached(hide_cursor).unwrap();
        assert!(!visible(&mut world), "hidden while the movie plays");
        world
            .resource_mut::<crate::windows::movie::MoviePlaying>()
            .stop_for_test();
        world.run_system_cached(hide_cursor).unwrap();
        assert!(visible(&mut world), "back at its stop");
    }
}
