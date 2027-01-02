//! The `LoggingChat`/`LoggingCombat` files, `WoWChatLog.txt` and `WoWCombatLog.txt`: the stock
//! `/chatlog` and `/combatlog` flip the VM's flag and print the notice (`ChatFrame.lua:675-695`),
//! and the verb opens its file inside the call (`0x4fbcb1`); this appends to `Logs\` each chat line
//! the add composes for the log while the flag is on (`0x50a975`), and each combat-log entry as
//! `0x74e880` packs it (`0x4fb3c0`), as log lines: stamped `M/D HH:MM:SS.mmm` in local time, two
//! spaces, the text, CRLF. A file that fails to open clears its flag (`0x4fbcba`), after Lua
//! already printed "enabled". A flag turned off leaves its file open, as the verb never closes it;
//! the session end closes both (`0x5072b0`).

use std::io::Write as _;

use bevy::prelude::*;

/// One `Logs\` file, open while its flag is on.
pub(crate) struct LogFile {
    name: &'static str,
    file: Option<std::fs::File>,
}

impl LogFile {
    const fn new(name: &'static str) -> Self {
        Self { name, file: None }
    }

    /// Whether the file is open: the add composes its line only then (`0x50a975`).
    pub(crate) fn is_open(&self) -> bool {
        self.file.is_some()
    }

    /// Append a line's bytes as they are, when the file is open.
    pub(crate) fn record(&mut self, line: &[u8]) {
        if let Some(file) = self.file.as_mut() {
            let mut out = format!("{}  ", crate::runtime::local_time::stamp()).into_bytes();
            out.extend_from_slice(line);
            out.extend_from_slice(b"\r\n");
            if file.write_all(&out).is_err() {
                self.file = None;
            }
        }
    }

    /// Close the file: the session end (`0x5072b0`).
    pub(crate) fn close(&mut self) {
        self.file = None;
    }

    /// Open the file when it is not open yet (`0x4fbc95`, `0x4fbcb1`); false when it cannot be.
    /// Without a state folder (a hermetic capture) it stays closed and the flag stands.
    pub(crate) fn open(&mut self) -> bool {
        if self.file.is_some() {
            return true;
        }
        let Some(dir) = crate::runtime::local_state::logs_dir() else {
            return true;
        };
        let path = dir.join(self.name);
        let opened = std::fs::create_dir_all(&dir).and_then(|()| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
        });
        match opened {
            Ok(file) => {
                info!("chat: logging to {}", path.display());
                self.file = Some(file);
                true
            }
            Err(e) => {
                warn!("chat: cannot open {}: {e}", path.display());
                false
            }
        }
    }
}

#[cfg(test)]
impl LogFile {
    /// A log already open on `path`, for tests that read back what was written.
    pub(crate) fn at(path: &std::path::Path) -> Self {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        Self {
            name: "test.txt",
            file: Some(file),
        }
    }
}

/// `WoWChatLog.txt`, kept on the chat windows, which the chat add writes (`0x50a975`).
pub(crate) struct ChatLogFile(pub(crate) LogFile);

impl Default for ChatLogFile {
    fn default() -> Self {
        Self(LogFile::new("WoWChatLog.txt"))
    }
}

/// `WoWCombatLog.txt`, where each combat-log entry is written as it fires (`0x74f910`).
#[derive(Resource)]
pub(crate) struct CombatLogFile(pub(crate) LogFile);

impl CombatLogFile {
    /// Append an entry's line to the file `LoggingCombat` opened in its call (`0x4fbcb1`).
    pub(crate) fn record(&mut self, line: &[u8]) {
        self.0.record(line);
    }
}

impl Default for CombatLogFile {
    fn default() -> Self {
        Self(LogFile::new("WoWCombatLog.txt"))
    }
}

pub(super) fn plugin(app: &mut App) {
    app.init_resource::<CombatLogFile>();
}
