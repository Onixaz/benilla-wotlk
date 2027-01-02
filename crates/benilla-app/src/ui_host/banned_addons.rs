//! The addon ban list: the rows `BannedAddOns.dbc` ships, then the ones a server sent in
//! `SMSG_ADDON_INFO`, kept in `Cache\WDB\<locale>\baddons.wcf`. The list is read ahead of each
//! `CMSG_AUTH_SESSION` (`0x5f48d0`), whose addon block ends with its newest time (`0x5f3960`); the
//! reply's entries go in, the file is written, and every addon the list names is refused
//! (`0x5f79a0`).

use std::path::Path;
use std::sync::OnceLock;

use benilla_protocol::messages::{
    banned_from_reply, hidden_from_reply, AddonReply, BannedAddon, STOCK_SECURE_ADDONS_WOTLK,
};
use benilla_protocol::world::WorldSession;
use bevy::log::{info, warn};
use md5::{Digest, Md5};

/// A file record: the id, the two digests, the time and the flags, little-endian (`0x5f36d0`).
const RECORD: usize = 44;

/// The list, by id in the order the ids came in.
#[derive(Default)]
pub(crate) struct BanList(Vec<Entry>);

struct Entry {
    ban: BannedAddon,
    /// Off `BannedAddOns.dbc`, and so not written to the file.
    shipped: bool,
}

impl BanList {
    /// The shipped rows, then the file's (`0x5f48d0`).
    pub(crate) fn load() -> Self {
        let mut list = Self::default();
        for &ban in shipped() {
            list.merge(ban, true);
        }
        let bytes =
            crate::runtime::local_state::ban_list_path().and_then(|p| std::fs::read(p).ok());
        for ban in bytes.iter().flat_map(|b| parse(b)) {
            list.merge(ban, false);
        }
        list
    }

    /// A row of either source: it replaces its id's unless that one is newer (`0x5f44e0`).
    fn merge(&mut self, ban: BannedAddon, shipped: bool) {
        let newer = |old: &Entry| (old.ban.timestamp as i32) > ban.timestamp as i32;
        if !self.0.iter().any(|e| e.ban.id == ban.id && newer(e)) {
            self.put(ban, shipped);
        }
    }

    /// Id 0 is no entry.
    fn put(&mut self, ban: BannedAddon, shipped: bool) {
        match self.0.iter_mut().find(|e| e.ban.id == ban.id) {
            Some(entry) => *entry = Entry { ban, shipped },
            None if ban.id != 0 => self.0.push(Entry { ban, shipped }),
            None => {}
        }
    }

    /// The newest time in the list, 0 for none; the times compare signed.
    pub(crate) fn newest(&self) -> u32 {
        let times = self.0.iter().map(|e| e.ban.timestamp as i32);
        times.fold(0, i32::max) as u32
    }

    /// What the link's reply made of the addons, its bans in the list whatever their time
    /// (`0x5f48e0`); `None` before a reply.
    pub(crate) fn reply(&mut self, session: &WorldSession) -> Option<AddonReply> {
        let statuses = session.addon_info()?;
        for &ban in session.banned_addons() {
            self.put(ban, false);
        }
        Some(AddonReply {
            hidden: hidden_from_reply(statuses, &STOCK_SECURE_ADDONS_WOTLK),
            banned: banned_from_reply(statuses, &STOCK_SECURE_ADDONS_WOTLK),
            ban_list: self.0.iter().map(|e| e.ban).collect(),
        })
    }

    /// Write the file afresh (`0x5f3820`).
    pub(crate) fn save(&self) {
        if let Some(path) = crate::runtime::local_state::ban_list_path() {
            if let Err(e) = self.save_to(&path) {
                warn!("addon bans: cannot write {}: {e}", path.display());
            }
        }
    }

    /// An empty list leaves the file alone; one of shipped rows alone deletes it.
    fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        let sent = self.0.iter().filter(|e| !e.shipped);
        let bytes: Vec<u8> = sent.flat_map(|e| record(&e.ban)).collect();
        if !bytes.is_empty() {
            return crate::runtime::local_state::write_atomic_bytes(path, &bytes);
        }
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// The install's rows, read once a process: the install is read-only.
fn shipped() -> &'static [BannedAddon] {
    static ROWS: OnceLock<Vec<BannedAddon>> = OnceLock::new();
    ROWS.get_or_init(|| {
        let Some(data) = benilla_formats::wow_data() else {
            return Vec::new();
        };
        let rows = benilla_formats::open_chain(&data)
            .and_then(|mut chain| benilla_formats::load_banned_addons(&mut chain))
            .inspect_err(|e| warn!("banned addons unavailable, only a server's bans hold: {e:#}"))
            .unwrap_or_default();
        info!("addon bans: {} shipped with the install", rows.len());
        rows.into_iter()
            .map(|r| BannedAddon {
                id: r.id,
                name_md5: r.name_md5,
                version_md5: r.version_md5,
                timestamp: r.last_modified,
                banned: r.flags,
            })
            .collect()
    })
}

/// The file's records; bytes short of a whole one at its end are dropped.
fn parse(bytes: &[u8]) -> impl Iterator<Item = BannedAddon> + '_ {
    bytes.as_chunks::<RECORD>().0.iter().map(|r| {
        let word = |at: usize| u32::from_le_bytes([r[at], r[at + 1], r[at + 2], r[at + 3]]);
        BannedAddon {
            id: word(0),
            name_md5: std::array::from_fn(|i| r[4 + i]),
            version_md5: std::array::from_fn(|i| r[20 + i]),
            timestamp: word(36),
            banned: word(40),
        }
    })
}

fn record(ban: &BannedAddon) -> Vec<u8> {
    let mut out = Vec::with_capacity(RECORD);
    out.extend(ban.id.to_le_bytes());
    out.extend(ban.name_md5);
    out.extend(ban.version_md5);
    out.extend(ban.timestamp.to_le_bytes());
    out.extend(ban.banned.to_le_bytes());
    out
}

/// Whether the reply bans an addon: by its own record, or by a standing entry holding the MD5 of
/// its folder name as spelled and that of its `## Version` or of the empty string (`0x5f3b10`).
pub(crate) fn refuses(reply: &AddonReply, name: &str, version: Option<&str>) -> bool {
    if reply.banned.iter().any(|n| n.eq_ignore_ascii_case(name)) {
        return true;
    }
    let md5 = |s: &str| -> [u8; 16] { Md5::digest(s.as_bytes()).into() };
    let (name, version) = (md5(name), md5(version.unwrap_or_default()));
    reply.ban_list.iter().any(|b| {
        b.banned & 1 != 0
            && b.name_md5 == name
            && (b.version_md5 == md5("") || b.version_md5 == version)
    })
}

#[cfg(test)]
pub(crate) fn ban_of(id: u32, name: &str, version: &str, timestamp: u32) -> BannedAddon {
    BannedAddon {
        id,
        name_md5: Md5::digest(name.as_bytes()).into(),
        version_md5: Md5::digest(version.as_bytes()).into(),
        timestamp,
        banned: 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(ban_list: Vec<BannedAddon>) -> AddonReply {
        AddonReply {
            ban_list,
            ..Default::default()
        }
    }

    #[test]
    fn a_ban_takes_the_name_as_spelled_and_one_version_or_all() {
        let one = reply(vec![ban_of(1, "Cheater", "1.0", 5)]);
        assert!(refuses(&one, "Cheater", Some("1.0")));
        assert!(!refuses(&one, "Cheater", Some("1.1")));
        assert!(!refuses(&one, "Cheater", None));
        assert!(!refuses(&one, "cheater", Some("1.0")));
        let every = reply(vec![ban_of(1, "Cheater", "", 5)]);
        assert!(refuses(&every, "Cheater", Some("1.1")));
        assert!(refuses(&every, "Cheater", None));
        let lifted = BannedAddon {
            banned: 2,
            ..ban_of(1, "Cheater", "", 5)
        };
        assert!(!refuses(&reply(vec![lifted]), "Cheater", None));
        let by_record = AddonReply {
            banned: vec!["Blizzard_AuctionUI".into()],
            ..Default::default()
        };
        assert!(refuses(&by_record, "Blizzard_AuctionUI", None));
    }

    /// A row takes its id over unless the one there is newer, and the newest time is the list's.
    #[test]
    fn the_newer_row_of_an_id_stands() {
        let mut list = BanList::default();
        assert_eq!(list.newest(), 0);
        list.merge(ban_of(0, "Zero", "", 99), true);
        list.merge(ban_of(1, "A", "", 10), true);
        list.merge(ban_of(1, "B", "", 9), false);
        list.merge(ban_of(2, "C", "", 4), true);
        list.merge(ban_of(2, "D", "", 4), false);
        let got: Vec<_> = list.0.iter().map(|e| (e.ban, e.shipped)).collect();
        assert_eq!(
            got,
            [
                (ban_of(1, "A", "", 10), true),
                (ban_of(2, "D", "", 4), false)
            ]
        );
        assert_eq!(list.newest(), 10);
    }

    /// The file holds the sent entries alone, round trips, and goes once none is left.
    #[test]
    fn the_file_keeps_only_what_a_server_sent() {
        let dir = std::env::temp_dir().join(format!("benilla-baddons-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("baddons.wcf");
        BanList::default().save_to(&path).unwrap();
        assert!(!path.exists());

        let sent = ban_of(7, "Cheater", "1.0", 1_234);
        let mut list = BanList::default();
        list.merge(ban_of(1, "Shipped", "", 10), true);
        list.merge(sent, false);
        list.save_to(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len(), RECORD);
        assert_eq!(bytes[..4], 7u32.to_le_bytes());
        assert_eq!(parse(&bytes).collect::<Vec<_>>(), [sent]);

        list.0.retain(|e| e.shipped);
        list.save_to(&path).unwrap();
        assert!(!path.exists());
        list.save_to(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
