//! The native message boxes shown with no interface to show them in, worded by
//! `Startup_Strings.dbc` (`0x4067f0`) with the reference's own English where the install has no
//! text. An unattended or instrumented run shows none, as nobody is there to close it.

use benilla_formats::startup_string;

/// Whether anyone is there to answer a box.
fn attended() -> bool {
    !cfg!(test)
        && !crate::runtime::run_mode::unattended()
        && !benilla_world::bgwin::background_run()
}

/// Row `id`'s message and the boxes' title (row 1), read off the install as a box is needed.
fn texts(id: u32, fallback: &str) -> (String, String) {
    let mut strings = benilla_formats::wow_data()
        .and_then(|data| benilla_formats::open_chain(&data).ok())
        .and_then(|mut chain| benilla_formats::load_startup_strings(&mut chain).ok())
        .unwrap_or_default();
    let mut take = |id, fallback: &str| strings.remove(&id).unwrap_or_else(|| fallback.to_owned());
    (
        take(startup_string::TITLE, "World of Warcraft"),
        take(id, fallback),
    )
}

/// The error box a panic while the graphics start leaves, by its message: no adapter is row 11
/// (`0x76ba30`), a device or surface that will not start is row 3. Any other panic shows none.
pub(crate) fn report_graphics_panic(payload: &str) {
    let Some((id, fallback)) = graphics_failure(payload) else {
        return;
    };
    if attended() {
        let (title, message) = texts(id, fallback);
        native::error(&title, &message);
    }
}

fn graphics_failure(payload: &str) -> Option<(u32, &'static str)> {
    if payload.contains(NO_ADAPTER) {
        return Some((
            startup_string::NO_DISPLAY_DEVICE,
            "Failed to find a suitable display device.  Exiting program.",
        ));
    }
    (payload.contains(NO_DEVICE) || payload.contains(NO_SURFACE)).then_some((
        startup_string::NO_ACCELERATION,
        "World of Warcraft was unable to start up 3D acceleration.",
    ))
}

/// The renderer's panics while it starts, as `third_party/bevy_render` words them; a device's is
/// the unwrapped error's type name.
const NO_ADAPTER: &str = "Unable to find a GPU";
const NO_SURFACE: &str = "Failed to create wgpu surface";
const NO_DEVICE: &str = "RequestDeviceError";

#[cfg(windows)]
mod native {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST,
    };

    /// On a thread of its own, so the box's message loop never re-enters the window's.
    pub(super) fn error(title: &str, message: &str) {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (title, message) = (wide(title), wide(message));
        let shown = std::thread::spawn(move || {
            // SAFETY: both strings are NUL-terminated and outlive the call; no owner window.
            unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    message.as_ptr(),
                    title.as_ptr(),
                    MB_OK | MB_ICONERROR | MB_TOPMOST | MB_SETFOREGROUND,
                );
            }
        });
        let _ = shown.join();
    }
}

#[cfg(target_os = "macos")]
mod native {
    use std::process::Command;

    /// The strings go in as arguments, never into the script's text.
    pub(super) fn error(title: &str, message: &str) {
        let script = "on run argv\ndisplay dialog (item 2 of argv) with title (item 1 of argv) \
                      buttons {\"OK\"} default button 1 with icon stop\nend run";
        let _ = Command::new("osascript")
            .args(["-e", script, title, message])
            .output();
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod native {
    use std::process::Command;

    /// The first of the desktops' two box programs that is installed, else the terminal.
    pub(super) fn error(title: &str, message: &str) {
        let titled = format!("--title={title}");
        let shown = Command::new("zenity")
            .args(["--error", "--no-markup", &titled])
            .arg(format!("--text={message}"))
            .output()
            .or_else(|_| {
                Command::new("kdialog")
                    .args([&titled, "--error", message])
                    .output()
            });
        if shown.is_err() {
            eprintln!("{title}: {message}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The renderer's own words are what the match reads, so a new version of it that changes them
    /// fails here.
    #[test]
    fn the_renderers_startup_panics_are_the_ones_matched() {
        let renderer = include_str!("../../../../third_party/bevy_render/src/renderer/mod.rs");
        assert!(renderer.contains(NO_ADAPTER));
        assert!(renderer.contains(NO_SURFACE));
        assert!(renderer.contains("request_device(&device_descriptor).await.unwrap()"));
        assert!(std::any::type_name::<wgpu::RequestDeviceError>().ends_with(NO_DEVICE));
    }

    #[test]
    fn a_graphics_panic_names_its_row_and_any_other_none() {
        let id = |payload| graphics_failure(payload).map(|(id, _)| id);
        assert_eq!(
            id("Unable to find a GPU! Make sure you have installed required drivers!"),
            Some(startup_string::NO_DISPLAY_DEVICE)
        );
        assert_eq!(
            id("called `Result::unwrap()` on an `Err` value: RequestDeviceError { inner: Core }"),
            Some(startup_string::NO_ACCELERATION)
        );
        assert_eq!(
            id("index out of bounds: the len is 3 but the index is 7"),
            None
        );
    }
}
