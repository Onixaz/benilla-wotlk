//! The UI's three WGSL shaders, embedded in the binary. Registered from their own folder: the macro
//! names a shader by the folder of the file that calls it and does not normalize a `..`.

use bevy::prelude::*;

/// Register the three shaders under `embedded://benilla_app/ui_host/shaders/…`; added after `DefaultPlugins`
/// creates the registry it fills.
pub(crate) fn plugin(app: &mut App) {
    bevy::asset::embedded_asset!(app, "ui_quad.wgsl");
    bevy::asset::embedded_asset!(app, "ui_pass.wgsl");
    bevy::asset::embedded_asset!(app, "ui_gamma.wgsl");
}

#[cfg(test)]
mod tests {
    use bevy::asset::io::AssetSourceId;
    use bevy::prelude::*;

    /// Reads every file in the directory back from its embedded path.
    #[test]
    fn every_game_shader_answers_at_its_embedded_path() {
        let mut app = App::new();
        app.add_plugins(bevy::asset::AssetPlugin::default());
        app.add_plugins(super::plugin);
        let server = app.world().resource::<AssetServer>();
        let source = server.get_source(AssetSourceId::from("embedded")).unwrap();

        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/ui_host/shaders");
        let mut found = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            if !name.ends_with(".wgsl") {
                continue;
            }
            found += 1;
            let path = format!("benilla_app/ui_host/shaders/{name}");
            let read = bevy::tasks::block_on(async {
                source.reader().read(std::path::Path::new(&path)).await
            });
            assert!(
                read.is_ok(),
                "embedded://{path} does not resolve — {name} is on disk but not registered in \
                 `shaders::plugin`, or was registered from a file outside their folder"
            );
        }
        assert_eq!(found, 3, "the game's shader set changed size");
    }
}
