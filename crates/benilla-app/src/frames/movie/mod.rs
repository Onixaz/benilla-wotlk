//! Server-started movies. `SMSG_TRIGGER_MOVIE` (`0x526c73`) runs the movie's start (`0x5235b0`): a
//! `Movie.dbc` row with a file for the screen's width becomes the playing movie, and with our
//! player held (`0x523624`) the movie's play (`0x51d710`) fires `PLAY_MOVIE` with the file's name and
//! the row's volume, in the handler's turn; without it nothing fires, then or later, as the play has
//! no other caller. `GameMovieFinished()` stops it inside the call (`0x518870`), which sends
//! `CMSG_COMPLETE_MOVIE`.
//!
//! The stock `MovieFrame` plays it ([`player`]) and calls `GameMovieFinished()` when it
//! ends or is skipped; one it cannot start ends at once, so the server still hears the end.
//!
//! The input control's cursor bit `0x40` that the start sets (`0x523604`) hides the cursor while the
//! movie plays ([`crate::game_world::cinematic`]); the play and the stop each run the input
//! control's world enter (`0x51d7a6`, `0x5188e5`).

pub(crate) mod player;

use benilla_formats::MovieCatalog;
use benilla_protocol::{SessionEvent, SessionEventKind};
use benilla_ui::script::ScriptValue;
use bevy::prelude::*;

use crate::net::NetHandlerApp;
use benilla_session::net::{ClientCommand, NetCommands, SelfPlayer};

/// The movie tables; empty without client data.
#[derive(Resource, Default)]
pub(crate) struct Movies(pub(crate) MovieCatalog);

/// The playing movie (`[0xbd0800]`-`[0xbd0808]`): the file `PLAY_MOVIE` names and the row's
/// volume.
#[derive(Resource, Default)]
pub(crate) struct MoviePlaying {
    movie: Option<(String, u32)>,
}

impl MoviePlaying {
    /// Whether a movie plays (`[0xbd0800]`), the flag the sound selectors and enables read.
    pub(crate) fn is_playing(&self) -> bool {
        self.movie.is_some()
    }

    /// A movie playing, for a harness with no catalog.
    #[cfg(test)]
    pub(crate) fn playing_for_test() -> Self {
        Self {
            movie: Some(("Interface\\Cinematics\\Test.avi".to_string(), 100)),
        }
    }

    /// The movie's stop, for a harness.
    #[cfg(test)]
    pub(crate) fn stop_for_test(&mut self) {
        self.movie = None;
    }

    /// The movie's start: nothing for an id with no row or no file (`0x5235be`-`0x5235e5`).
    fn start(&mut self, movie_id: u32, catalog: &MovieCatalog, width: u32) -> bool {
        let (Some(volume), Some(file)) =
            (catalog.volume(movie_id), catalog.file_for(movie_id, width))
        else {
            debug!("movie: {movie_id} has no Movie.dbc row or file — not started");
            return false;
        };
        debug!("movie: {movie_id} started ({}, volume {volume})", file.name);
        self.movie = Some((file.name, volume));
        true
    }

    /// The movie's stop clears it (`0x51888d`-`0x518899`): `true` when a movie was playing, so the
    /// server is owed its end.
    fn stop(&mut self) -> bool {
        self.movie.take().is_some()
    }
}

pub(crate) struct MoviePlugin;

impl Plugin for MoviePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Movies>()
            .init_resource::<MoviePlaying>()
            .net_handler(SessionEventKind::TriggerMovie, on_trigger_movie)
            .net_handler(SessionEventKind::Disconnected, on_session_end)
            .add_systems(Startup, load_movies.after(benilla_assets::AssetSet::Open));
    }
}

fn load_movies(mut commands: Commands, assets: Option<Res<benilla_assets::WorldAssets>>) {
    let Some(assets) = assets else {
        return;
    };
    let loaded = {
        use benilla_assets::LockRecover;
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_movies(&mut chain)
    };
    match loaded {
        Ok(catalog) => commands.insert_resource(Movies(catalog)),
        Err(e) => warn!("movie: the movie tables failed — no movie starts: {e:#}"),
    }
}

/// The screen width the movie's file lookup (`0x518700`) reads from `gxResolution`'s `"%dx%d"`
/// (`0x518765`), falling back to the primary window's physical width when benilla's `gxResolution`
/// is unpicked (`""`).
fn screen_width(resolution: Option<&str>, window_width: Option<u32>) -> u32 {
    resolution
        .and_then(|r| r.split(['x', 'X']).next())
        .and_then(|w| w.trim().parse::<u32>().ok())
        .filter(|&w| w > 0)
        .or(window_width.filter(|&w| w > 0))
        .unwrap_or(0)
}

/// `SMSG_TRIGGER_MOVIE` (`0x526c73` -> `0x5235b0`): the start, then the play with our player held
/// (`0x523611`-`0x523632` -> `0x51d710`), whose `PLAY_MOVIE` (`0x51d797`) the input control's world
/// enter follows (`0x51d7a6`).
fn on_trigger_movie(In(ev): In<SessionEvent>, world: &mut World) {
    let SessionEvent::TriggerMovie { movie_id } = ev else {
        return;
    };
    let played = crate::net::handlers::step(world, start_movie, movie_id);
    if played == Some(true) {
        crate::player::mover_sync::world_enter_clear(world);
    }
}

/// [`on_trigger_movie`]'s start and `PLAY_MOVIE`: whether the movie played.
fn start_movie(
    In(movie_id): In<u32>,
    mut playing: ResMut<MoviePlaying>,
    movies: Res<Movies>,
    cvars: Option<Res<crate::runtime::cvars::Cvars>>,
    window: Query<&Window, With<bevy::window::PrimaryWindow>>,
    player: Query<(), With<SelfPlayer>>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) -> bool {
    let resolution = cvars.as_deref().and_then(|c| c.get("gxResolution"));
    let window_width = window.single().ok().map(|w| w.resolution.physical_width());
    if !playing.start(movie_id, &movies.0, screen_width(resolution, window_width))
        || player.is_empty()
    {
        return false;
    }
    let Some((name, volume)) = playing.movie.clone() else {
        return false;
    };
    ui.fire(
        "PLAY_MOVIE",
        vec![ScriptValue::Str(name), ScriptValue::Int(i64::from(volume))],
    );
    true
}

/// The movie ends with the connection, as the reference's world teardown leaves none playing.
fn on_session_end(In(_): In<SessionEvent>, mut playing: ResMut<MoviePlaying>) {
    playing.stop();
}

/// The movie's stop (`0x518870`), inside `GameMovieFinished`'s call: a playing movie clears and the
/// server hears its end (`0x5188c5`); none playing, nothing.
pub(crate) fn stop_movie(world: &mut World) {
    let Some(mut playing) = world.get_resource_mut::<MoviePlaying>() else {
        return;
    };
    if playing.stop() {
        debug!("movie: finished — CMSG_COMPLETE_MOVIE");
        if let Some(net) = world.get_resource::<NetCommands>() {
            let _ = net.0.send(ClientCommand::CompleteMovie);
        }
        // The input control's cursor bit and world enter after the send (`0x5188d2`-`0x5188e5`).
        crate::player::camera::cursor_bit_returned_in_call(world);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> MovieCatalog {
        MovieCatalog::from_rows(
            &[(2, 120)],
            &[(2, 10)],
            &[(10, 1024)],
            &[(10, "WotLK.avi", "Interface\\Cinematics\\")],
        )
    }

    /// `0x5235be`: an unknown id starts nothing; a known one plays and its stop owes the server the
    /// end once.
    #[test]
    fn a_known_movie_starts_and_stops_once() {
        let mut playing = MoviePlaying::default();
        assert!(!playing.start(9, &catalog(), 1024));
        assert!(playing.movie.is_none());
        assert!(playing.start(2, &catalog(), 1024));
        assert_eq!(
            playing.movie,
            Some(("Interface\\Cinematics\\WotLK".into(), 120))
        );
        assert!(playing.stop());
        assert!(!playing.stop(), "a second stop sends nothing (`0x518870`)");
    }

    /// The stock in-game `MovieFrame` takes `PLAY_MOVIE` and, with no player seated to start the
    /// file, ends with one `GameMovieFinished()`.
    #[test]
    fn the_stock_movie_frame_finishes_a_movie_it_cannot_play() {
        let _data = benilla_formats::wow_data_or_skip!();
        let mut s = crate::ui_host::script::test_ui::stock_ui(1024.0, 768.0);
        s.fire_event(
            "PLAY_MOVIE",
            vec![
                ScriptValue::Str("Interface\\Cinematics\\WOW_Wrathgate".into()),
                ScriptValue::Int(150),
            ],
        );
        assert_eq!(s.take_game_movie_finished_calls(), 1, "{:?}", s.errors());
        assert!(s.eval::<bool>("return MovieFrame:IsShown() ~= 1").unwrap());
    }

    /// A world whose bindings hold `MoveForward` and whose hardware cursor is hidden.
    fn input_world() -> World {
        let mut world = World::new();
        world.init_resource::<MoviePlaying>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        let mut binds = crate::runtime::bindings::BindingsState::default();
        binds.apply_script_input(benilla_ui::script::BindingInput::Start(
            benilla_ui::script::HeldInput::MoveForward,
        ));
        world.insert_resource(binds);
        world.init_resource::<crate::player::Player>();
        world.resource_mut::<crate::player::Player>().autorun = true;
        let cursor = bevy::window::CursorOptions {
            visible: false,
            ..Default::default()
        };
        world.spawn((
            Window {
                resolution: bevy::window::WindowResolution::new(1024, 768),
                ..Default::default()
            },
            cursor,
            bevy::window::PrimaryWindow,
        ));
        world
    }

    fn word_and_cursor(world: &mut World) -> (u32, bool) {
        let word = world
            .resource::<crate::runtime::bindings::BindingsState>()
            .control_word();
        let visible = world
            .query::<&bevy::window::CursorOptions>()
            .single(world)
            .unwrap()
            .visible;
        (word, visible)
    }

    /// The stop gives the input control's cursor bit back and shows the cursor (`0x5188d2`,
    /// `0x5fa890` at `0x5188d9`), then the world enter clears the word (`0x5fac60` at `0x5188e5`).
    #[test]
    fn the_stop_shows_the_cursor_and_clears_the_word() {
        let mut world = input_world();
        *world.resource_mut::<MoviePlaying>() = MoviePlaying::playing_for_test();
        assert_ne!(word_and_cursor(&mut world), (0, true));
        stop_movie(&mut world);
        assert_eq!(word_and_cursor(&mut world), (0, true));
    }

    /// The play runs the world enter after `PLAY_MOVIE` (`0x51d7a6`); a movie that does not play
    /// runs none.
    #[test]
    fn the_play_clears_the_word() {
        let mut world = input_world();
        world.insert_resource(Movies(catalog()));
        world.spawn(SelfPlayer);
        on_trigger_movie_for_test(&mut world, 9);
        assert_ne!(word_and_cursor(&mut world).0, 0, "no movie, no world enter");
        on_trigger_movie_for_test(&mut world, 2);
        assert!(world.resource::<MoviePlaying>().is_playing());
        assert_eq!(word_and_cursor(&mut world).0, 0);
        assert!(
            !world.resource::<crate::player::Player>().autorun,
            "the mask `-1` takes autorun's bit (`0x5fa506`-`0x5fa524`)"
        );
    }

    fn on_trigger_movie_for_test(world: &mut World, movie_id: u32) {
        world
            .run_system_cached_with(on_trigger_movie, SessionEvent::TriggerMovie { movie_id })
            .unwrap();
    }

    #[test]
    fn the_width_is_gx_resolution_s_first_number() {
        assert_eq!(screen_width(Some("1920x1080"), Some(1600)), 1920);
        assert_eq!(screen_width(Some("800X600"), Some(1920)), 800);
        assert_eq!(screen_width(Some(""), Some(1600)), 1600);
        assert_eq!(screen_width(None, Some(1600)), 1600);
        assert_eq!(screen_width(None, None), 0);
    }
}
