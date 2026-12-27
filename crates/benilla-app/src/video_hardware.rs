//! The graphics card's `VideoHardware.dbc` row, detected once at startup (`0x76ba30`), and whether
//! it is the card of the last run (`0x76b620`). [`crate::cvars`] takes the row's defaults.

use std::path::Path;

use benilla_formats::{match_video_hardware, VideoHardware};
use bevy::prelude::*;
use bevy::render::renderer::RenderAdapterInfo;

/// Saved rows the reference never calls changed (`0x76b620`).
const NEVER_CHANGED: [u32; 4] = [1, 168, 169, 170];

/// What the detection found.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Detected {
    pub(crate) card: VideoHardware,
    /// Another card than the last run's, and the player asked for its defaults.
    pub(crate) reload_defaults: bool,
}

/// The adapter's row off the install; `None` headless or with no install, where the registered
/// defaults stand.
pub(crate) fn detect(world: &World) -> Option<Detected> {
    let adapter = world.get_resource::<RenderAdapterInfo>()?;
    let mut chain = world
        .get_resource::<benilla_assets::SharedChain>()?
        .0
        .as_ref()
        .clone();
    let rows = benilla_formats::load_video_hardware(&mut chain)
        .inspect_err(|e| warn!("video hardware unavailable, the registered defaults stand: {e:#}"))
        .ok()?;
    let (vendor, device) = pci_ids(adapter.vendor, adapter.device);
    let Some(&card) = match_video_hardware(&rows, vendor, device) else {
        warn!("no video hardware row for {vendor:04x}:{device:04x} nor its shader tier");
        return None;
    };
    info!(
        "video hardware: {} ({vendor:04x}:{device:04x}) is row {}",
        adapter.name, card.id
    );
    crate::client_logs::log_video_hardware(card.id);
    let reload_defaults = crate::startup_box::attended()
        && crate::local_state::video_hardware_path().is_some_and(|path| {
            changed_since(&path, card.id, crate::startup_box::ask_reload_defaults)
        });
    Some(Detected {
        card,
        reload_defaults,
    })
}

/// The PCI ids as the table's 16 bits; an adapter with none (Metal's, or a software one's id past
/// 16 bits) has no row of its own.
fn pci_ids(vendor: u32, device: u32) -> (u16, u16) {
    match (u16::try_from(vendor), u16::try_from(device)) {
        (Ok(vendor), Ok(device)) => (vendor, device),
        _ => (0, 0),
    }
}

/// Ask when the row saved at `path` is another one, then save this run's: no saved row is the first
/// run, which is no change.
fn changed_since(path: &Path, card: u32, ask: impl FnOnce() -> bool) -> bool {
    let saved = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok());
    if saved == Some(card) {
        return false;
    }
    let reload = saved.is_some_and(|saved| !NEVER_CHANGED.contains(&saved)) && ask();
    if let Err(e) = crate::local_state::write_atomic(path, &format!("{card}\n")) {
        warn!("video hardware: cannot write {}: {e}", path.display());
    }
    reload
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_past_sixteen_bits_names_no_card() {
        assert_eq!(pci_ids(0x10DE, 0x2684), (0x10DE, 0x2684));
        assert_eq!(pci_ids(0x10005, 0), (0, 0));
    }

    /// The first run saves its card and asks nothing; another card asks once and is saved whatever
    /// the answer; the four generic rows never ask.
    #[test]
    fn only_a_changed_card_asks_and_only_once() {
        let dir = std::env::temp_dir().join(format!("benilla-video-hw-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("video-hardware.txt");
        let never = || panic!("asked");
        assert!(!changed_since(&path, 693, never));
        assert!(!changed_since(&path, 693, never));
        assert!(changed_since(&path, 500, || true));
        assert!(!changed_since(&path, 500, never));
        assert!(!changed_since(&path, 693, || false));
        assert!(!changed_since(&path, 693, never));
        for generic in NEVER_CHANGED {
            std::fs::write(&path, generic.to_string()).unwrap();
            assert!(!changed_since(&path, 693, never), "{generic}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
