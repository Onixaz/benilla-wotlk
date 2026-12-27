//! The native message boxes shown with no interface to show them in, worded by
//! `Startup_Strings.dbc` (`0x4067f0`) with the reference's own English where the install has no
//! text. An unattended or instrumented run shows none, as nobody is there to close it.

use benilla_formats::startup_string;

/// Whether anyone is there to answer a box.
pub(crate) fn attended() -> bool {
    !cfg!(test) && !crate::run_mode::unattended() && !benilla_world::bgwin::background_run()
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

/// Row 5, asked with Yes and No (`0x76b620`): whether to put a changed card's settings back to its
/// defaults. No where nothing can ask.
pub(crate) fn ask_reload_defaults() -> bool {
    let (title, message) = texts(
        startup_string::HARDWARE_CHANGED,
        "Hardware changed.  Reload default settings?",
    );
    native::ask(&title, &message)
}

#[cfg(windows)]
mod native {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_ICONERROR, MB_ICONQUESTION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST,
        MB_YESNO,
    };

    pub(super) fn error(title: &str, message: &str) {
        show(title, message, MB_OK | MB_ICONERROR);
    }

    pub(super) fn ask(title: &str, message: &str) -> bool {
        show(title, message, MB_YESNO | MB_ICONQUESTION) == IDYES
    }

    /// On a thread of its own, so the box's message loop never re-enters the window's.
    fn show(title: &str, message: &str, style: u32) -> i32 {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (title, message) = (wide(title), wide(message));
        std::thread::spawn(move || {
            // SAFETY: both strings are NUL-terminated and outlive the call; no owner window.
            unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    message.as_ptr(),
                    title.as_ptr(),
                    style | MB_TOPMOST | MB_SETFOREGROUND,
                )
            }
        })
        .join()
        .unwrap_or(0)
    }
}

#[cfg(target_os = "macos")]
mod native {
    use std::process::Command;

    /// The strings go in as arguments, never into the script's text.
    fn run(script: &str, title: &str, message: &str) -> bool {
        Command::new("osascript")
            .args(["-e", script, title, message])
            .output()
            .is_ok_and(|o| o.status.success())
    }

    pub(super) fn error(title: &str, message: &str) {
        run(
            "on run argv\ndisplay dialog (item 2 of argv) with title (item 1 of argv) \
             buttons {\"OK\"} default button 1 with icon stop\nend run",
            title,
            message,
        );
    }

    /// The No button is the cancel button, which ends the script with an error status.
    pub(super) fn ask(title: &str, message: &str) -> bool {
        run(
            "on run argv\ndisplay dialog (item 2 of argv) with title (item 1 of argv) \
             buttons {\"No\", \"Yes\"} default button 2 cancel button 1 with icon caution\nend run",
            title,
            message,
        )
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod native {
    use std::process::Command;

    /// The first of the desktops' two box programs that is installed, by its exit status; `None`
    /// with neither.
    fn run(zenity: &str, kdialog: &str, title: &str, message: &str) -> Option<bool> {
        let title = format!("--title={title}");
        let shown = Command::new("zenity")
            .args([zenity, "--no-markup", &title, &format!("--text={message}")])
            .output()
            .or_else(|_| {
                Command::new("kdialog")
                    .args([&title, kdialog, message])
                    .output()
            });
        shown.ok().map(|o| o.status.success())
    }

    pub(super) fn error(title: &str, message: &str) {
        if run("--error", "--error", title, message).is_none() {
            eprintln!("{title}: {message}");
        }
    }

    pub(super) fn ask(title: &str, message: &str) -> bool {
        run("--question", "--yesno", title, message).unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The renderer's own words are what the match reads, so a new version of it that changes them
    /// fails here.
    #[test]
    fn the_renderers_startup_panics_are_the_ones_matched() {
        let renderer = include_str!("../../../third_party/bevy_render/src/renderer/mod.rs");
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
