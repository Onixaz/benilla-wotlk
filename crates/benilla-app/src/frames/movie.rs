//! Pre-rendered movies: the player behind the MovieFrame verbs
//! ([`benilla_ui::script::MovieHost`]).
//!
//! `StartMovie` opens `<file>.avi` from the install's loose files, then the archives
//! ([`crate::runtime::loose_files`]; no stock archive holds one), and `<file>.sbt` through the
//! archives. The video decodes on a worker thread ([`benilla_cinematics::Decoder`]) a few frames
//! ahead; the MP3 stream plays through the mixer. Each frame, [`drive_movie`] runs the reference's
//! timing (`0x95ebf0`): the frame due is the sound's position times the frame rate, never earlier
//! than the frame shown, and the movie finishes past its last frame, when its sound ends, or when a
//! frame fails to decode. The VM then runs its caption pass or its stop
//! ([`benilla_ui::script::MovieTick`]).
//!
//! The picture draws where the MovieFrame's ARTWORK callback sits: a black clear over the whole
//! screen (`0x95eed0`), then the movie across the full width at the height its tile layout gives
//! (`0x95e350`, [`crate::ui_host::movie_pane`]).
//!
//! Deviation: the reference plays the sound in a `MOVIE` channel group outside the master group
//! (`0x95e62c`), so the master slider does not reach it; here it plays on the main track, behind
//! the master gain, which every sound in the mixer passes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bevy::asset::RenderAssetUsages;
use bevy::image::Image;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    Extent3d, Origin3d, TexelCopyBufferLayout, TexelCopyTextureInfo, TextureAspect,
    TextureDimension, TextureFormat,
};
use bevy::render::renderer::RenderQueue;
use bevy::render::texture::GpuImage;
use bevy::render::{ExtractSchedule, Render, RenderApp, RenderSystems};
use kira::sound::{FromFileError, PlaybackState};

use benilla_assets::{LockRecover, WorldAssets};
use benilla_cinematics::avi::Avi;
use benilla_cinematics::{captions, Decoder};
use benilla_formats::Chain;
use benilla_ui::script::{MovieHost, MovieTick, UiScript};
use benilla_ui::widget::{FrameHandle, MovieCaption};

use crate::sound::mixer::{self, StreamingSoundHandle};
use crate::sound::SoundOutput;
use crate::ui_host::movie_pane::{layout, MovieDraw, MoviePicture};

/// `wFormatTag` of MPEG layer 3, the only audio the movies carry.
const WAVE_FORMAT_MP3: u16 = 0x55;

/// Decoded frames the worker may hold ahead of the one shown.
const DECODE_AHEAD: usize = 4;

/// What `StartMovie` opened, waiting for [`drive_movie`] to start it.
struct Opened {
    frame: FrameHandle,
    file: String,
    bytes: Arc<Vec<u8>>,
    avi: Avi,
    volume: f32,
}

#[derive(Default)]
struct Mailbox {
    opened: Option<Opened>,
    closed: Vec<FrameHandle>,
}

/// The state the VM's [`Host`] and the app's systems share, and the picture the host draws.
#[derive(Resource, Clone)]
struct MovieShared {
    mailbox: Arc<Mutex<Mailbox>>,
    picture: MoviePicture,
}

/// `<file>.avi`'s bytes, opened as `0x95dcc4` opens it (flag 1): the install's loose files
/// ([`crate::runtime::loose_files`]), then the archives, unless the loose files fail the open.
fn movie_bytes(chain: Option<&Mutex<Chain>>, name: &str) -> Option<Vec<u8>> {
    crate::runtime::loose_files::read_or_archives(name, || chain?.lock_recover().read(name).ok())
}

/// The VM's [`MovieHost`]: opens a movie on the calling thread, as `0x95eb30` does, and leaves
/// the rest to [`drive_movie`].
struct Host {
    shared: MovieShared,
    chain: Option<Arc<Mutex<Chain>>>,
}

impl MovieHost for Host {
    fn open(&self, frame: FrameHandle, file: &str, volume: f32) -> Option<Vec<MovieCaption>> {
        let name = format!("{file}.avi");
        let Some(bytes) = movie_bytes(self.chain.as_deref(), &name) else {
            info!("movie: {name} not found");
            return None;
        };
        let avi = match Avi::parse(&bytes) {
            Ok(a) => a,
            Err(e) => {
                warn!("movie: {name} — {e}");
                return None;
            }
        };
        let Some(layout) = layout(avi.video.width, avi.video.height) else {
            warn!(
                "movie: {name} is {}×{}, a size with no layout",
                avi.video.width, avi.video.height
            );
            return None;
        };
        let captions: Vec<MovieCaption> = self
            .chain
            .as_ref()
            .and_then(|c| c.lock_recover().read(&format!("{file}.sbt")).ok())
            .map(|b| captions::parse(&b))
            .unwrap_or_default()
            .into_iter()
            .map(|c| MovieCaption {
                start_ms: c.start_ms,
                end_ms: c.end_ms,
                text: c.text,
            })
            .collect();
        self.shared.picture.show(Some(MovieDraw {
            frame,
            width: avi.video.width,
            height: avi.video.height,
            layout,
        }));
        self.shared.mailbox.lock_recover().opened = Some(Opened {
            frame,
            file: file.to_owned(),
            bytes: Arc::new(bytes),
            avi,
            volume,
        });
        Some(captions)
    }

    fn close(&self, frame: FrameHandle) {
        let mut mb = self.shared.mailbox.lock_recover();
        mb.closed.push(frame);
        if mb.opened.as_ref().is_some_and(|o| o.frame == frame) {
            mb.opened = None;
        }
        if self.shared.picture.draw_for(frame).is_some() {
            self.shared.picture.show(None);
        }
    }
}

/// Seat the movie player on a new VM.
pub(crate) fn seat_movie_host(world: &World, script: &mut UiScript) {
    let Some(shared) = world.get_resource::<MovieShared>() else {
        return;
    };
    script.set_movie_host(Box::new(Host {
        shared: shared.clone(),
        chain: world.get_resource::<WorldAssets>().map(|a| a.chain.clone()),
    }));
}

/// The playing movie.
struct Playing {
    frame: FrameHandle,
    file: String,
    /// The VM that opened it: a new VM drops it.
    session: u64,
    width: u32,
    height: u32,
    frames: Receiver<(i64, Vec<u8>)>,
    /// A frame received ahead of the one due.
    held: Option<(i64, Vec<u8>)>,
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    sound: Option<StreamingSoundHandle<FromFileError>>,
    fps: f32,
    frame_count: i64,
    /// `m_currentFrame`, `m_frameOffset`, `m_startTime`.
    current: i64,
    offset: i64,
    start: Instant,
    dropped: u32,
}

impl Playing {
    fn close(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(s) = &mut self.sound {
            s.stop(mixer::declick());
        }
        info!(
            "movie: {} closed at frame {}/{}, {} frame(s) dropped",
            self.file, self.current, self.frame_count, self.dropped
        );
    }
}

/// Main-thread state: the sound handle and the frame channel stay with the systems that hold them.
#[derive(Default)]
struct Player(Option<Playing>);

/// The newest decoded frame for the render world, which writes it into [`MoviePicture::image`].
#[derive(Resource, Default)]
struct MovieUpload(Option<(AssetId<Image>, u32, u32, Vec<u8>)>);

/// The render world's copy, kept until the texture is prepared.
#[derive(Resource, Default)]
struct MovieUploadRender(Option<(AssetId<Image>, u32, u32, Vec<u8>)>);

/// Decodes `avi`'s video in order, sending each frame shown with the index of the chunk it shows
/// at; stops when told, when the player hangs up, or on a decode error (flagging `failed`).
fn decode_worker(
    bytes: Arc<Vec<u8>>,
    avi: Avi,
    tx: SyncSender<(i64, Vec<u8>)>,
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
) {
    let mut dec = Decoder::new();
    let rgba = |f: &benilla_cinematics::Frame| {
        let mut px = vec![0u8; f.width() * f.height() * 4];
        f.to_rgba(&mut px);
        px
    };
    let mut count = 0i64;
    for (i, packet) in avi.video_packets(&bytes).enumerate() {
        count = i as i64 + 1;
        if stop.load(Ordering::Relaxed) {
            return;
        }
        match dec.decode(packet) {
            Ok(Some(f)) => {
                let at = i as i64 - dec.delay() as i64;
                if tx.send((at, rgba(&f))).is_err() {
                    return;
                }
            }
            Ok(None) => {}
            Err(e) => {
                warn!("movie: chunk {i}: {e}");
                failed.store(true, Ordering::Relaxed);
                return;
            }
        }
    }
    if let Some(f) = dec.flush() {
        let _ = tx.send((count - 1, rgba(&f)));
    }
}

fn start(
    o: Opened,
    session: u64,
    out: Option<&mut SoundOutput>,
    images: &mut Assets<Image>,
    image: &Handle<Image>,
) -> Playing {
    let (width, height) = (o.avi.video.width, o.avi.video.height);
    let _ = images.insert(
        image.id(),
        Image::new_fill(
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[0, 0, 0, 255],
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::RENDER_WORLD,
        ),
    );
    let sound = (o.avi.audio.as_ref().map(|a| a.format) == Some(WAVE_FORMAT_MP3))
        .then(|| o.avi.audio_bytes(&o.bytes))
        .zip(out.and_then(|o| o.mixer.as_mut()))
        .and_then(|(audio, m)| {
            let data = mixer::stream_from_bytes(audio)
                .map_err(|e| warn!("movie: {} audio — {e:#}", o.file))
                .ok()?;
            m.play_stream(data.volume(mixer::amp_to_db(o.volume)))
                .map_err(|e| warn!("movie: {} audio — {e:#}", o.file))
                .ok()
        });
    let fps = o.avi.video.rate as f32 / o.avi.video.scale as f32;
    let frame_count = o
        .avi
        .chunks
        .iter()
        .filter(|c| c.stream == o.avi.video_stream)
        .count() as i64;
    let (tx, rx) = std::sync::mpsc::sync_channel(DECODE_AHEAD);
    let stop = Arc::new(AtomicBool::new(false));
    let failed = Arc::new(AtomicBool::new(false));
    {
        let (bytes, avi, stop, failed) =
            (o.bytes.clone(), o.avi.clone(), stop.clone(), failed.clone());
        if let Err(e) = std::thread::Builder::new()
            .name("movie decode".into())
            .spawn(move || decode_worker(bytes, avi, tx, stop, failed))
        {
            warn!("movie: decode thread — {e}");
        }
    }
    info!(
        "movie: {} {width}×{height} @ {fps:.3} fps, {frame_count} frames, sound {}",
        o.file,
        if sound.is_some() { "on" } else { "off" }
    );
    Playing {
        frame: o.frame,
        file: o.file,
        session,
        width,
        height,
        frames: rx,
        held: None,
        stop,
        failed,
        sound,
        fps,
        frame_count,
        current: -1,
        offset: 0,
        start: Instant::now(),
        dropped: 0,
    }
}

/// One frame of `0x95ebf0` for `p`: its tick for the VM, and the newest frame due, to show.
fn update_timing(p: &mut Playing) -> (MovieTick, Option<Vec<u8>>) {
    let position = p
        .sound
        .as_ref()
        .filter(|s| s.state() == PlaybackState::Playing)
        .map(|s| s.position());
    let elapsed_ms = match position {
        Some(pos) => {
            let ms = (pos * 1000.0) as u64;
            p.start = Instant::now() - std::time::Duration::from_millis(ms);
            ms
        }
        None => p.start.elapsed().as_millis() as u64,
    };
    let frame = (elapsed_ms as f32 * p.fps * 0.001 + 0.5) as i64;
    if let Some(pos) = position {
        let audio_frame = ((pos * 1000.0) as f32 * p.fps * 0.001 + 0.5) as i64;
        let drift = audio_frame - p.offset - frame;
        if drift.abs() > 2 || (drift.abs() > 1 && p.offset + frame == p.current) {
            p.offset += drift.signum();
        }
    }
    let target = (frame + p.offset).max(p.current);
    // The sound ending finishes the movie too (`0x95db20`).
    let sound_ended = p
        .sound
        .as_ref()
        .is_some_and(|s| s.state() == PlaybackState::Stopped);
    let mut tick = MovieTick {
        elapsed_ms: elapsed_ms as u32,
        sound_playing: position.is_some(),
        finished: target >= p.frame_count || sound_ended || p.failed.load(Ordering::Relaxed),
        advanced: false,
    };
    if tick.finished || target == p.current {
        return (tick, None);
    }
    if target != p.current + 1 {
        p.dropped += 1;
    }
    let mut newest = None;
    loop {
        let next = match p.held.take() {
            Some(f) => Some(f),
            None => p.frames.try_recv().ok(),
        };
        match next {
            Some((at, px)) if at <= target => newest = Some(px),
            Some(ahead) => {
                p.held = Some(ahead);
                break;
            }
            None => break,
        }
    }
    p.current = target;
    tick.advanced = true;
    (tick, newest)
}

/// Starts what `StartMovie` opened, stops what `StopMovie` closed, and runs the playing movie's
/// frame, handing its tick to the VM with the `World` lent.
fn drive_movie(world: &mut World) {
    let session = world
        .get_non_send_resource::<UiScript>()
        .map(UiScript::session);
    let Ok(Some((frame, tick))) = world.run_system_cached_with(movie_frame, session) else {
        return;
    };
    let finished = tick.finished;
    if tick.finished || tick.advanced {
        crate::ui_host::script::safe_world::lend(world, |script| script.movie_tick(frame, tick));
    }
    // The VM's stop closes through the host; a movie it no longer holds open closes regardless.
    if finished {
        world
            .resource::<MovieShared>()
            .mailbox
            .lock_recover()
            .closed
            .push(frame);
    }
    if let Some(session) = session {
        let _ = world.run_system_cached_with(movie_apply, session);
    }
}

/// The movie's frame before the VM hears it: a movie whose VM went is closed, the mailbox applied,
/// the timing run and the newest picture queued for upload; the playing frame and its tick.
fn movie_frame(
    In(session): In<Option<u64>>,
    shared: Res<MovieShared>,
    mut player: NonSendMut<Player>,
    mut out: Option<NonSendMut<SoundOutput>>,
    mut images: ResMut<Assets<Image>>,
    mut upload: ResMut<MovieUpload>,
) -> Option<(benilla_ui::widget::FrameHandle, MovieTick)> {
    // A movie outlives neither its VM nor a swap to another one.
    if player
        .0
        .as_ref()
        .is_some_and(|p| Some(p.session) != session)
    {
        if let Some(mut p) = player.0.take() {
            p.close();
        }
        shared.picture.show(None);
    }
    let session = session?;
    apply_mailbox(
        &shared,
        session,
        &mut player,
        out.as_deref_mut(),
        &mut images,
    );
    if let Some(out) = out.as_deref_mut() {
        out.movie_streams = player
            .0
            .as_ref()
            .map_or(0, |p| usize::from(p.sound.is_some()));
    }
    let p = player.0.as_mut()?;
    let (tick, newest) = update_timing(p);
    if let Some(px) = newest {
        upload.0 = Some((shared.picture.image.id(), p.width, p.height, px));
    }
    Some((p.frame, tick))
}

/// What the VM's tick opened or closed, applied after it.
fn movie_apply(
    In(session): In<u64>,
    shared: Res<MovieShared>,
    mut player: NonSendMut<Player>,
    mut out: Option<NonSendMut<SoundOutput>>,
    mut images: ResMut<Assets<Image>>,
) {
    apply_mailbox(
        &shared,
        session,
        &mut player,
        out.as_deref_mut(),
        &mut images,
    );
}

/// Close what `StopMovie` closed and start what `StartMovie` opened.
fn apply_mailbox(
    shared: &MovieShared,
    session: u64,
    player: &mut Player,
    out: Option<&mut SoundOutput>,
    images: &mut Assets<Image>,
) {
    let (opened, closed) = {
        let mut mb = shared.mailbox.lock_recover();
        (mb.opened.take(), std::mem::take(&mut mb.closed))
    };
    for frame in closed {
        if player.0.as_ref().is_some_and(|p| p.frame == frame) {
            if let Some(mut p) = player.0.take() {
                p.close();
            }
        }
    }
    if let Some(o) = opened {
        if let Some(mut p) = player.0.take() {
            p.close();
        }
        player.0 = Some(start(o, session, out, images, &shared.picture.image));
    }
}

fn extract_movie_upload(
    mut main_world: ResMut<bevy::render::MainWorld>,
    mut render: ResMut<MovieUploadRender>,
) {
    if let Some(mut q) = main_world.get_resource_mut::<MovieUpload>() {
        if let Some(u) = q.0.take() {
            render.0 = Some(u);
        }
    }
}

/// Writes the newest frame into the movie texture in place, never through `Assets<Image>`, whose
/// change would recreate the texture.
fn upload_movie_frame(
    mut render: ResMut<MovieUploadRender>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    queue: Res<RenderQueue>,
) {
    let Some((id, w, h, px)) = render.0.take() else {
        return;
    };
    let Some(gpu) = gpu_images.get(id) else {
        render.0 = Some((id, w, h, px));
        return;
    };
    if gpu.size.width != w || gpu.size.height != h {
        return; // a frame of the previous movie, whose texture is gone
    }
    queue.write_texture(
        TexelCopyTextureInfo {
            texture: &gpu.texture,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        &px,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
            rows_per_image: Some(h),
        },
        Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
}

pub(crate) struct MoviePlayerPlugin;

impl Plugin for MoviePlayerPlugin {
    fn build(&self, app: &mut App) {
        let image = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .reserve_handle();
        let picture = MoviePicture::new(image);
        app.insert_resource(picture.clone())
            .insert_resource(MovieShared {
                mailbox: Arc::default(),
                picture,
            })
            .init_non_send_resource::<Player>()
            .init_resource::<MovieUpload>()
            .add_systems(
                PostUpdate,
                // The movie frame's render queues its callback into the UI's batches (`0x95f340`
                // queues `0x95f2e0` at `0x95f362`), which runs the timing (`0x95ebf0` at
                // `0x95f2f2`), its finish's stop (`0x95eba0` at `0x95ed1a`) and its captions
                // (`0x95dae0` at `0x95ee2a`) as the batches render: its strata's last, behind every
                // other batch and ahead of the loading screen's layer.
                drive_movie
                    .in_set(crate::ui_host::script::UiPaint)
                    .in_set(crate::game_loop::RenderStep::Layers)
                    .before(crate::ui_host::loading_screen::LoadingCoverLayer),
            );
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app
                .init_resource::<MovieUploadRender>()
                .add_systems(ExtractSchedule, extract_movie_upload)
                .add_systems(Render, upload_movie_frame.in_set(RenderSystems::Prepare));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A movie is the install's loose file when there is one, in the index's order: the install
    /// folder, `Data\`, then `Data\<locale>\` (`0x95dcc4` -> `0x424780`), whatever the case.
    #[test]
    fn a_movie_is_read_from_the_loose_index() {
        use std::path::Path;
        let dir = std::env::temp_dir().join(format!("benilla-movie-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = dir.join("Data");
        let cinematics = |root: &Path| {
            let sub = root.join("Interface").join("Cinematics");
            std::fs::create_dir_all(&sub).unwrap();
            sub
        };
        std::fs::write(
            cinematics(&data.join("enUS")).join("WOW_Intro_800.avi"),
            b"locale",
        )
        .unwrap();
        std::fs::write(cinematics(&data.join("enUS")).join("Both.avi"), b"locale").unwrap();
        std::fs::write(cinematics(&data).join("Both.avi"), b"data").unwrap();
        let _g = crate::runtime::loose_files::lay(crate::runtime::loose_files::install_roots(
            &dir,
            &data,
            Some("enUS"),
            false,
        ));
        assert_eq!(
            movie_bytes(None, r"INTERFACE\CINEMATICS\WOW_INTRO_800.avi").as_deref(),
            Some(&b"locale"[..])
        );
        assert_eq!(
            movie_bytes(None, r"Interface\Cinematics\Both.avi").as_deref(),
            Some(&b"data"[..])
        );
        assert_eq!(movie_bytes(None, r"Interface\Cinematics\Nope.avi"), None);
        assert_eq!(movie_bytes(None, r"enUS\..\enUS\x.avi"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
