//! The screen's layers: 12340 creates each with a z and a paint (`0x4a8bb0`), and its paint walk
//! (`0x4a8720`) calls them lowest z first, so each draws over the ones under it, in the frame's
//! paint. benilla draws every layer through its one quad pass ([`crate::ui_pass`]): a quad carries
//! its [`ScreenLayer`], which sorts ahead of its `z_key`.
//!
//! The layers 12340 creates, by caller: the UI's (z 1.0, paint `0x495810`, `0x495f97`), which
//! draws the world frame and every other frame; the console's background and text (z 6.0 and 7.0,
//! paints `0x7643f0` and `0x7645e0`, `0x76620c` and `0x766231`); the loading screen's (z 9.0, paint
//! `0x40a270`, `0x40aa83`) and the small loading bar's (z 9.0, paint `0x409b10`, `0x40a743`); the
//! system message box's (z 10.0, paint `0x40b540`, `0x40b79e`) and the fading screen's (z 10.0,
//! paint `0x5ed120`, `0x5ed53e`). The cursor is no layer: the device draws it over each frame it
//! presents (`0x687a90`).

use bevy::prelude::*;

/// A screen layer benilla draws, in 12340's paint order: the derived order is the z order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub(crate) enum ScreenLayer {
    /// The UI's layer (z 1.0, `0x495f97`): the world frame, the FrameXML and GlueXML frames, and
    /// the world-anchored overlays drawn in the world frame's stratum.
    #[default]
    Ui,
    /// The loading screen's (z 9.0, `0x40aa83`, paint `0x40a270`).
    LoadingScreen,
    /// The fading screen's (z 10.0, `0x5ed53e`, paint `0x5ed120`).
    Fade,
    /// Not one of 12340's layers: the device draws the software cursor (`0x687a90`) over every
    /// presented frame, so its quad sorts above every layer's.
    Cursor,
}

#[cfg(test)]
impl ScreenLayer {
    /// Every layer, in paint order.
    const ALL: [Self; 3] = [Self::Ui, Self::LoadingScreen, Self::Fade];

    /// The z its create call passes (`0x4a8bb0`); the cursor is no layer.
    const fn z(self) -> Option<f32> {
        match self {
            Self::Ui => Some(1.0),
            Self::LoadingScreen => Some(9.0),
            Self::Fade => Some(10.0),
            Self::Cursor => None,
        }
    }
}

/// Every layer's paint, which leaves its quads in [`crate::ui_pass::UiQuads`] before the frame's
/// quads are packed: the loading screen's and the fading screen's.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct LayerPaints;

/// The logical window size the layers lay out in; `None` with no window.
pub(crate) fn window_size(
    windows: &Query<&Window, With<bevy::window::PrimaryWindow>>,
) -> Option<Vec2> {
    windows
        .single()
        .ok()
        .map(|w| Vec2::new(w.width(), w.height()))
        .filter(|s| s.x > 0.0 && s.y > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The paint walk draws by ascending z (`0x4a8720`).
    #[test]
    fn the_layers_paint_in_twelve_three_forty_z_order() {
        let mut sorted = ScreenLayer::ALL;
        sorted.sort();
        assert_eq!(sorted, ScreenLayer::ALL, "ALL is the derived order");
        let zs: Vec<Option<f32>> = ScreenLayer::ALL.iter().map(|l| l.z()).collect();
        assert_eq!(
            zs,
            [Some(1.0), Some(9.0), Some(10.0)],
            "the create calls' z values, ascending"
        );
        assert_eq!(ScreenLayer::Cursor.z(), None, "the cursor is no layer");
    }

    /// A quad of a higher layer sorts over a UI quad of any key, the scripted UI's highest included.
    #[test]
    fn a_layer_sorts_ahead_of_any_ui_key() {
        let key = |layer: ScreenLayer, z: u64| (layer, z);
        assert!(key(ScreenLayer::Ui, u64::MAX) < key(ScreenLayer::LoadingScreen, 0));
        assert!(key(ScreenLayer::LoadingScreen, u64::MAX) < key(ScreenLayer::Fade, 0));
        assert!(
            key(ScreenLayer::Fade, u64::MAX) < key(ScreenLayer::Cursor, 0),
            "the device cursor draws over every layer (0x687a90)"
        );
    }
}
