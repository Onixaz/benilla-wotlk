//! A panic leaves a crash report. [`install`] chains a hook after Rust's default one, which still
//! prints to stderr, and writes `Errors\<YYYY-MM-DD HH.MM.SS> Crash.txt` (and `.dmp` on Windows
//! when `DbgHelp.dll` is present, `0x7711c0`, `0x772323`) through
//! [`crate::runtime::local_state::errors_dir`]: the build id, time and uptime, thread, location and
//! payload, a backtrace captured regardless of `RUST_BACKTRACE`, and the last
//! [`benilla_world::log_ring::CAPACITY`] log lines. The path is the last stderr line.
//!
//! A non-unwinding panic (an allocation-failure abort, a panic in `Drop` during unwinding) never
//! reaches a hook. Saved variables and the CVar diff are not flushed from inside a panic.
//! Without a local state home (a hermetic capture run) no file is written.

use std::fmt::Write as _;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::BuildId;

/// Chains the crash-report hook after the current one. Called once as the client launches
/// ([`crate::run`], [`crate::run_with`]), before the `App` exists, so a panic while plugins build
/// is covered.
pub(crate) fn install(build: BuildId) {
    let started = Instant::now();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        report(info, build, started.elapsed());
        crate::glue::startup_box::report_graphics_panic(&payload(info));
    }));
}

// The injected test panic (`WOW_CRASH_INJECT=<at_secs>`) lives in `perf::crash_inject`, behind
// the `dev` feature.

/// Re-entrancy latch, never cleared: a panic inside the hook must not recurse, and only the
/// first report is kept.
static REPORTING: AtomicBool = AtomicBool::new(false);

fn payload(info: &PanicHookInfo<'_>) -> String {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic payload>".to_owned()
    }
}

fn report(info: &PanicHookInfo<'_>, build: BuildId, uptime: Duration) {
    if REPORTING.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(dir) = crate::runtime::local_state::errors_dir() else {
        return;
    };
    let now = crate::frames::chat::logging::local_now();
    let location = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_else(|| "<unknown>".to_owned());
    let thread = std::thread::current();
    let text = render(&Report {
        build,
        unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        uptime,
        thread: thread.name().unwrap_or("<unnamed>"),
        location: &location,
        payload: &payload(info),
        backtrace: &std::backtrace::Backtrace::force_capture().to_string(),
        log: &benilla_world::log_ring::recent(),
    });
    if let Some(path) = write(&dir, now, &text) {
        #[cfg(windows)]
        write_minidump(&dir, now);
        eprintln!("crash report written to {}", path.display());
    }
}

/// Everything the report says, gathered so rendering is pure.
struct Report<'a> {
    build: BuildId,
    unix: u64,
    uptime: Duration,
    thread: &'a str,
    location: &'a str,
    payload: &'a str,
    backtrace: &'a str,
    log: &'a [String],
}

fn render(r: &Report<'_>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "benilla crash report");
    let _ = writeln!(
        out,
        "build:     {} (sha {})",
        r.build.summary(),
        r.build.sha
    );
    let _ = writeln!(
        out,
        "time:      {} unix, {:.1} s after launch",
        r.unix,
        r.uptime.as_secs_f64()
    );
    let _ = writeln!(
        out,
        "platform:  {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let _ = writeln!(out, "thread:    {}", r.thread);
    let _ = writeln!(out, "at:        {}", r.location);
    let _ = writeln!(out, "panic:     {}", r.payload);
    let _ = writeln!(out, "\nbacktrace:\n{}", r.backtrace);
    let _ = writeln!(out, "last {} log lines (oldest first):", r.log.len());
    for line in r.log {
        let _ = writeln!(out, "{line}");
    }
    out
}

/// 12340's error-log filename stem (`0x77128a`): `YYYY-MM-DD HH.MM.SS Crash.<ext>`.
fn file_name(now: crate::frames::chat::logging::LocalTime, ext: &str) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}.{:02}.{:02} Crash.{ext}",
        now.year, now.month, now.day, now.hour, now.min, now.sec
    )
}

/// Writes `<YYYY-MM-DD HH.MM.SS> Crash.txt` under `dir` (`0x7711c0`), creating the folder only
/// now. Plain `fs::write`, not `write_atomic`: the process is dying, and a partial report beats
/// none.
fn write(dir: &Path, now: crate::frames::chat::logging::LocalTime, text: &str) -> Option<PathBuf> {
    let path = dir.join(file_name(now, "txt"));
    std::fs::create_dir_all(dir).ok()?;
    let crlf = text.replace("\r\n", "\n").replace('\n', "\r\n");
    std::fs::write(&path, crlf).ok()?;
    Some(path)
}

/// Writes `<YYYY-MM-DD HH.MM.SS> Crash.dmp` via `DbgHelp.dll` `MiniDumpWriteDump` (`0x7723a1`),
/// best-effort: missing `DbgHelp.dll` or a failed write leaves the `.txt` standing.
#[cfg(windows)]
fn write_minidump(dir: &Path, now: crate::frames::chat::logging::LocalTime) {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Foundation::{FreeLibrary, HANDLE};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};

    type MiniDumpWriteDumpFn = unsafe extern "system" fn(
        HANDLE,
        u32,
        HANDLE,
        u32,
        *const core::ffi::c_void,
        *const core::ffi::c_void,
        *const core::ffi::c_void,
    ) -> i32;

    let path = dir.join(file_name(now, "dmp"));
    let Ok(file) = std::fs::File::create(&path) else {
        return;
    };
    // SAFETY: NUL-terminated ASCII library and symbol names; handle is valid for the call and
    // freed before returning.
    unsafe {
        let dll = LoadLibraryA(c"DbgHelp.dll".as_ptr().cast());
        if dll.is_null() {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return;
        }
        let proc = GetProcAddress(dll, c"MiniDumpWriteDump".as_ptr().cast());
        let ok = if let Some(proc) = proc {
            let dump_fn: MiniDumpWriteDumpFn = std::mem::transmute(proc);
            dump_fn(
                GetCurrentProcess(),
                GetCurrentProcessId(),
                file.as_raw_handle() as HANDLE,
                0, // MiniDumpNormal
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
            ) != 0
        } else {
            false
        };
        FreeLibrary(dll);
        drop(file);
        if !ok {
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUILD: BuildId = BuildId {
        version: "0.2.0",
        describe: "v0.2.0-3-g0123456",
        sha: "0123456789abcdef0123456789abcdef01234567",
        short: "0123456",
        date: "2026-09-16",
        profile: "debug",
        project_dir: "",
        standalone: false,
        extended: false,
    };

    #[test]
    fn a_report_carries_the_build_the_place_the_payload_and_the_log() {
        let log = vec!["+  1.000s  INFO benilla_app::net: entered world".to_owned()];
        let mut report = Report {
            build: BUILD,
            unix: 1_800_000_000,
            uptime: Duration::from_millis(12_345),
            thread: "main",
            location: "crates/benilla-app/src/net/apply.rs:100:5",
            payload: "index out of bounds: the len is 3 but the index is 7",
            backtrace: "   0: benilla_app::net::apply::apply_net_updates",
            log: &log,
        };
        let text = render(&report);
        for needle in [
            "build:     0.2.0+3 · 0123456 · 2026-09-16 · debug (sha 0123456789abcdef0123456789abcdef01234567)",
            "12.3 s after launch",
            "thread:    main",
            "at:        crates/benilla-app/src/net/apply.rs:100:5",
            "panic:     index out of bounds: the len is 3 but the index is 7",
            "apply_net_updates",
            "last 1 log lines",
            "entered world",
        ] {
            assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
        }
        // A client a crate on top of benilla extended says so in the build line.
        report.build.extended = true;
        let extended = render(&report);
        assert!(
            extended.contains("build:     0.2.0+3 · 0123456 · 2026-09-16 · debug · extended (sha "),
            "{extended}"
        );

        let dir = std::env::temp_dir().join(format!("benilla-crash-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let now = crate::frames::chat::logging::LocalTime {
            year: 2026,
            month: 11,
            day: 27,
            hour: 10,
            min: 5,
            sec: 9,
            milli: 0,
        };
        let path = write(&dir, now, &text).expect("report written");
        assert!(path.starts_with(&dir), "{}", path.display());
        assert_eq!(
            path.file_name().unwrap().to_string_lossy(),
            "2026-11-27 10.05.09 Crash.txt"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            text.replace('\n', "\r\n")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
