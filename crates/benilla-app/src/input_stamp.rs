//! The OS time of each input event. 12340's key, mouse and wheel handlers store the time of the
//! event they handle (`0xb499a4`; key down `0x4943c0` at `0x4943e2`, key up `0x494490` at
//! `0x4944ae`, mouse move `0x4945a0` at `0x49461e`, relative move `0x494730` at `0x494775`, button
//! up `0x4947a0` at `0x4947e0`, wheel `0x494890` at `0x4948d0`, button down `0x495470` at
//! `0x4954ad`), and a move verb's sync reads it as its call's time (`0x5fc216`).
//!
//! A platform backend hands each event's OS time to [`InputStamps`] as a [`RawStamp`]; the input
//! pass pairs it with Bevy's event of the same key and state, in order, and lends it to the event's
//! dispatch as [`InputEventTime`]. A platform with no backend, or an event the window layer made up
//! (a release on focus loss), carries no OS time, and its calls read the movement clock instead.

use std::time::Instant;

use bevy::prelude::*;

/// What an OS input event is about, as the pass pairs it with Bevy's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Key(KeyCode),
    Button(MouseButton),
    /// One wheel message, `up` for away from the user.
    Wheel {
        up: bool,
    },
    /// A pointer move, absolute or relative: it moves the stored time and dispatches nothing here.
    Pointer,
}

/// One OS input event with its time.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RawStamp {
    pub(crate) source: Source,
    pub(crate) down: bool,
    pub(crate) at: Instant,
}

/// The backend's feed and this input pass's events with their times on the movement clock.
#[derive(Resource, Default)]
pub(crate) struct InputStamps {
    feed: Option<crossbeam_channel::Receiver<RawStamp>>,
    /// The backend was tried on a window, whether or not it took.
    tried: bool,
    pass: Vec<(Source, bool, u32)>,
    /// The time the store holds once the pass's events are handled: the last message's.
    last: Option<u32>,
}

/// The time of the input event being handled, on the movement clock (`0xb499a4`): set by each
/// dispatch, and after the pass the last message's, which a verb called outside an input event
/// reads (`0x5fc216`); `None` where no event carried an OS time.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InputEventTime(pub(crate) Option<u32>);

impl InputStamps {
    /// The `nth` event of `source` in state `down` this pass, its time if the OS gave one.
    pub(crate) fn time_of(&self, source: Source, down: bool, nth: usize) -> Option<u32> {
        self.pass
            .iter()
            .filter(|(s, d, _)| *s == source && *d == down)
            .nth(nth)
            .map(|e| e.2)
    }

    /// The `nth` wheel notch's time this pass: its message's, a message of several notches giving
    /// its time to the rest.
    pub(crate) fn notch_time(&self, up: bool, nth: usize) -> Option<u32> {
        let wheel = Source::Wheel { up };
        let n = self.pass.iter().filter(|e| e.0 == wheel).count();
        self.time_of(wheel, true, nth.min(n.saturating_sub(1)))
    }

    /// The time after the pass ([`InputEventTime`]).
    pub(crate) fn last(&self) -> Option<u32> {
        self.last
    }

    /// A feed the tests write stamps into, as a backend does.
    #[cfg(test)]
    pub(crate) fn test_feed(&mut self) -> crossbeam_channel::Sender<RawStamp> {
        let (tx, rx) = crossbeam_channel::unbounded();
        self.feed = Some(rx);
        self.tried = true;
        tx
    }
}

/// A pass's count of the key events it has handled, which pairs each with its own stamp.
#[derive(Default)]
pub(crate) struct Seen(Vec<(KeyCode, bool)>);

impl Seen {
    /// The time of the next key event of `key` in state `down`, counting it.
    pub(crate) fn time(&mut self, stamps: &InputStamps, key: KeyCode, down: bool) -> Option<u32> {
        let nth = self.0.iter().filter(|e| **e == (key, down)).count();
        self.0.push((key, down));
        stamps.time_of(Source::Key(key), down, nth)
    }
}

/// The pass's start: the backend on the primary `window` once there is one, then the events the
/// OS sent since the last frame's clock read, each on the movement clock.
pub(crate) fn drain(world: &mut World, window: Option<&bevy::window::RawHandleWrapper>) {
    if let Some(handle) = window {
        if let Some(mut stamps) = world.get_resource_mut::<InputStamps>() {
            if !stamps.tried {
                stamps.tried = true;
                stamps.feed = backend::install(handle);
            }
        }
    }
    let (frame_ms, read, prev) = {
        let Some(time) = world.get_resource::<Time>() else {
            return;
        };
        let real = world.get_resource::<Time<Real>>();
        let read = real.and_then(Time::<Real>::last_update);
        let prev = read.and_then(|r| real.and_then(|t| r.checked_sub(t.delta())));
        (time.elapsed().as_millis() as u32, read, prev)
    };
    let Some(mut stamps) = world.get_resource_mut::<InputStamps>() else {
        return;
    };
    let Some(feed) = stamps.feed.clone() else {
        return;
    };
    stamps.pass.clear();
    let mut last = None;
    for s in feed.try_iter() {
        // Sent before the last frame's read: an event no pass took, which pairs with nothing now.
        if prev.is_some_and(|p| s.at < p) {
            continue;
        }
        let ms = read.map_or(frame_ms, |r| on_clock(frame_ms, r, s.at));
        last = Some(ms);
        if s.source != Source::Pointer {
            stamps.pass.push((s.source, s.down, ms));
        }
    }
    if last.is_some() {
        stamps.last = last;
    }
}

/// `at` on the movement clock, which read `frame_ms` at `read`.
fn on_clock(frame_ms: u32, read: Instant, at: Instant) -> u32 {
    match read.checked_duration_since(at) {
        Some(before) => frame_ms.wrapping_sub(before.as_millis() as u32),
        None => frame_ms.wrapping_add(at.duration_since(read).as_millis() as u32),
    }
}

#[cfg(windows)]
mod backend {
    //! The window's messages, each with its `GetMessageTime`, through a subclass on the window
    //! procedure ahead of the window layer's.

    use std::time::{Duration, Instant};

    use bevy::prelude::*;
    use crossbeam_channel::Sender;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetMessageTime, WM_INPUT, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
        WM_NCDESTROY, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
        WM_XBUTTONDBLCLK, WM_XBUTTONDOWN, WM_XBUTTONUP,
    };
    use winit::platform::scancode::PhysicalKeyExtScancode;

    use super::{RawStamp, Source};

    /// This subclass's id on the window.
    const ID: usize = 0x6265_6e69;

    /// The subclass on the window, its feed's receiver; `None` off a Win32 window or when the
    /// subclass does not take.
    pub(super) fn install(
        handle: &bevy::window::RawHandleWrapper,
    ) -> Option<crossbeam_channel::Receiver<RawStamp>> {
        let raw_window_handle::RawWindowHandle::Win32(h) = handle.get_window_handle() else {
            return None;
        };
        let (tx, rx) = crossbeam_channel::unbounded();
        let data = Box::into_raw(Box::new(tx));
        // SAFETY: the handle is the live primary window, and this runs on the thread that owns it
        // (the input pass is exclusive and on the main thread). The box is the subclass's until
        // `WM_NCDESTROY` frees it, or freed here when the subclass does not take.
        let took =
            unsafe { SetWindowSubclass(h.hwnd.get() as HWND, Some(proc), ID, data as usize) };
        if took == 0 {
            // SAFETY: `data` came from `Box::into_raw` above and nothing else holds it.
            drop(unsafe { Box::from_raw(data) });
            warn!("input stamps: the window subclass did not take; input events carry no OS time");
            return None;
        }
        Some(rx)
    }

    /// Records each input message's time, then hands the message on unchanged.
    unsafe extern "system" fn proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        data: usize,
    ) -> LRESULT {
        let tx = data as *mut Sender<RawStamp>;
        if msg == WM_NCDESTROY {
            // SAFETY: the subclass was set with this proc and id; `data` is the box `install` made,
            // freed once, here, as the window goes.
            unsafe {
                RemoveWindowSubclass(hwnd, Some(proc), ID);
                drop(Box::from_raw(tx));
            }
        } else if let Some((source, down)) = source_of(msg, wparam, lparam) {
            // SAFETY: plain reads of the thread's message clock.
            let age = unsafe { GetTickCount().wrapping_sub(GetMessageTime() as u32) };
            let now = Instant::now();
            let at = now
                .checked_sub(Duration::from_millis(u64::from(age)))
                .unwrap_or(now);
            // SAFETY: `data` is the box `install` made, live until `WM_NCDESTROY`.
            let _ = unsafe { &*tx }.send(RawStamp { source, down, at });
        }
        // SAFETY: the next procedure in the window's chain, with the message as it came.
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    /// The input event a message is, and whether it is a press.
    fn source_of(msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<(Source, bool)> {
        let x_button = || {
            if (wparam >> 16) & 0xffff == 1 {
                MouseButton::Back
            } else {
                MouseButton::Forward
            }
        };
        Some(match msg {
            WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
                let scancode = ((lparam >> 16) & 0xff) as u32
                    | if lparam & (1 << 24) != 0 { 0xe000 } else { 0 };
                let key = bevy::winit::converters::convert_physical_key_code(
                    winit::keyboard::PhysicalKey::from_scancode(scancode),
                );
                (Source::Key(key), matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN))
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => (Source::Button(MouseButton::Left), true),
            WM_LBUTTONUP => (Source::Button(MouseButton::Left), false),
            WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => (Source::Button(MouseButton::Right), true),
            WM_RBUTTONUP => (Source::Button(MouseButton::Right), false),
            WM_MBUTTONDOWN | WM_MBUTTONDBLCLK => (Source::Button(MouseButton::Middle), true),
            WM_MBUTTONUP => (Source::Button(MouseButton::Middle), false),
            WM_XBUTTONDOWN | WM_XBUTTONDBLCLK => (Source::Button(x_button()), true),
            WM_XBUTTONUP => (Source::Button(x_button()), false),
            WM_MOUSEWHEEL => {
                let delta = ((wparam >> 16) & 0xffff) as u16 as i16;
                (Source::Wheel { up: delta > 0 }, true)
            }
            WM_MOUSEMOVE | WM_INPUT => (Source::Pointer, false),
            _ => return None,
        })
    }
}

#[cfg(not(windows))]
mod backend {
    //! No backend here yet: input events carry no OS time.

    pub(super) fn install(
        _handle: &bevy::window::RawHandleWrapper,
    ) -> Option<crossbeam_channel::Receiver<super::RawStamp>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// An event before the clock's read lands that much earlier on the movement clock, one after it
    /// that much later.
    #[test]
    fn an_os_time_lands_on_the_movement_clock_by_its_distance_from_the_read() {
        let read = Instant::now();
        let early = read.checked_sub(Duration::from_millis(7)).unwrap();
        assert_eq!(on_clock(1000, read, early), 993);
        assert_eq!(on_clock(1000, read, read + Duration::from_millis(4)), 1004);
    }

    /// The `nth` press of a key pairs with the `nth` stamp of that key and state, whatever other
    /// keys came between; a wheel message of two notches times both.
    #[test]
    fn each_event_pairs_with_its_own_keys_stamp_in_order() {
        let s = InputStamps {
            pass: vec![
                (Source::Key(KeyCode::KeyW), true, 10),
                (Source::Key(KeyCode::KeyQ), true, 12),
                (Source::Key(KeyCode::KeyW), false, 14),
                (Source::Key(KeyCode::KeyW), true, 16),
                (Source::Wheel { up: true }, true, 20),
            ],
            ..Default::default()
        };
        assert_eq!(s.time_of(Source::Key(KeyCode::KeyW), true, 0), Some(10));
        assert_eq!(s.time_of(Source::Key(KeyCode::KeyW), true, 1), Some(16));
        assert_eq!(s.time_of(Source::Key(KeyCode::KeyW), false, 0), Some(14));
        assert_eq!(s.time_of(Source::Key(KeyCode::KeyQ), true, 1), None);
        assert_eq!(s.notch_time(true, 0), Some(20));
        assert_eq!(s.notch_time(true, 1), Some(20));
        assert_eq!(s.notch_time(false, 0), None);
    }
}
