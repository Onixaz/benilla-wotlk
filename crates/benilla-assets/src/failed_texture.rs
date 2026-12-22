//! The texture a failed load gives. 12340's texture create (`0x4b9760`) tries the file as BLP, then
//! as TGA; when no try loads, it records the error (`0x4b98d2`) and returns a solid texture of
//! colour `0xac3354`, ARGB ff00ff00, opaque green (`0x4b98de`). The world's callers keep what comes
//! back (an M2's textures at `0x83ce94`, a creature's skins at `0x4f218f`, a WMO's materials
//! through `0x7d9990`), so whatever samples it draws green. The UI's loader (`0x4859e0`) frees it
//! and keeps its old texture (`0x485a80`); the UI's sprites do not load through the asset server.

use bevy::asset::{AssetLoadFailedEvent, RenderAssetUsages};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

/// The failed create's solid colour (`0xac3354`, ARGB ff00ff00), as RGBA bytes.
pub const FAILED_TEXTURE_RGBA: [u8; 4] = [0x00, 0xff, 0x00, 0xff];

/// A 1×1 texture of [`FAILED_TEXTURE_RGBA`]. Its bytes read the same as gamma or sRGB.
pub fn failed_texture_image() -> Image {
    Image::new(
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        FAILED_TEXTURE_RGBA.to_vec(),
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::default(),
    )
}

/// An `mpq://` texture whose load failed holds the solid green from then on, so every material,
/// pass and pool that samples its handle draws the client's green instead of waiting for it.
pub(crate) fn failed_textures_draw_green(
    mut failed: MessageReader<AssetLoadFailedEvent<Image>>,
    mut images: ResMut<Assets<Image>>,
) {
    for event in failed.read() {
        // A handle every holder dropped has no slot left to fill.
        let _ = images.insert(event.id, failed_texture_image());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_failed_texture_is_one_opaque_green_texel() {
        let image = failed_texture_image();
        assert_eq!((image.width(), image.height()), (1, 1));
        assert_eq!(
            FAILED_TEXTURE_RGBA,
            [0x00, 0xff, 0x00, 0xff],
            "ARGB ff00ff00"
        );
        assert_eq!(image.data.as_deref(), Some(&FAILED_TEXTURE_RGBA[..]));
    }

    /// A texture no source holds: its handle fills with the green, and its load stays failed.
    #[test]
    fn a_texture_that_fails_to_load_holds_the_green() {
        let root =
            std::env::temp_dir().join(format!("benilla-failed-texture-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(bevy::asset::AssetPlugin {
            file_path: root.to_string_lossy().into_owned(),
            ..default()
        });
        app.init_asset::<Image>();
        app.register_asset_loader(crate::BlpImageLoader);
        app.add_systems(Update, failed_textures_draw_green);
        let server = app.world().resource::<AssetServer>().clone();
        let missing: Handle<Image> = server.load("textures/nosuchtexture.blp");

        let mut green = None;
        // A generous ceiling: a parallel gate run starves the IO pool.
        for _ in 0..15_000 {
            app.update();
            if let Some(image) = app.world().resource::<Assets<Image>>().get(&missing) {
                green = Some(image.data.clone());
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            green.expect("the failed load's handle holds a texture"),
            Some(FAILED_TEXTURE_RGBA.to_vec())
        );
        assert!(server.load_state(&missing).is_failed());
    }
}
