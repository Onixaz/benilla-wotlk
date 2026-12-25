//! `extended_launcher`: the client with a plugin of its own on top, started through
//! [`benilla_app::run_with`] as a crate built on benilla starts it. A feature 3.3.5a does not have
//! lives in a crate like this one, never in benilla.
//!
//! ```text
//! cargo run -p benilla-app --example extended_launcher
//! ```
//!
//! The banner reads `benilla build … · extended`, and the plugin logs one line at `Startup`: the
//! addon folder, [`benilla_app::addons_dir`], where an addon the crate ships is written.
//!
//! A crate of its own copies the `benilla` launcher (`crates/benilla`): a build script that stamps
//! its commit, a `main` like this one that reads the stamp back as `crates/benilla/src/main.rs`
//! does, and a manifest that takes benilla as the workspace does:
//!
//! ```toml
//! [features]
//! default = ["dev"]
//! # The instruments; the player build is `--no-default-features`.
//! dev = ["benilla-app/dev"]
//!
//! [dependencies]
//! # `default-features = false`, or `--no-default-features` still builds benilla-app with `dev`.
//! benilla-app = { git = "https://github.com/Onixaz/benilla-wotlk", default-features = false }
//! # benilla's version, adding no features: bevy's defaults bring its audio stack back.
//! bevy = { version = "0.18.1", default-features = false }
//!
//! [build-dependencies]
//! benilla-buildstamp = { git = "https://github.com/Onixaz/benilla-wotlk" }
//!
//! # Cargo reads `[patch]` and `[profile]` from the root manifest only, so benilla's are repeated:
//! # without the patches the addon Lua, the mixer, the swapchain latency, Metal's staging
//! # buffers, the query walk, the asset flush after the render and the cost of an API error are
//! # not benilla's.
//! [patch.crates-io]
//! lua-src = { git = "https://github.com/Onixaz/benilla-wotlk" }
//! kira = { git = "https://github.com/Onixaz/benilla-wotlk" }
//! bevy_render = { git = "https://github.com/Onixaz/benilla-wotlk" }
//! wgpu-hal = { git = "https://github.com/Onixaz/benilla-wotlk" }
//! bevy_ecs = { git = "https://github.com/Onixaz/benilla-wotlk" }
//! bevy_animation = { git = "https://github.com/Onixaz/benilla-wotlk" }
//! bevy_light = { git = "https://github.com/Onixaz/benilla-wotlk" }
//! bevy_asset = { git = "https://github.com/Onixaz/benilla-wotlk" }
//! mlua-sys = { git = "https://github.com/Onixaz/benilla-wotlk" }
//!
//! # The dev build; `assert_no_alloc` keeps its debug assertions, or `benilla-app` does
//! # not build.
//! [profile.dev]
//! opt-level = 3
//! lto = "off"
//! codegen-units = 16
//! debug = "line-tables-only"
//!
//! [profile.dev.package."*"]
//! opt-level = 3
//! codegen-units = 1
//! debug = false
//! debug-assertions = false
//! overflow-checks = false
//!
//! [profile.dev.package.assert_no_alloc]
//! debug-assertions = true
//!
//! # As the root has it, where the patched `bevy_ecs` is a path dependency and would otherwise
//! # build incrementally.
//! [profile.dev.package.bevy_ecs]
//! incremental = false
//!
//! [profile.release]
//! lto = "fat"
//! codegen-units = 1
//!
//! [profile.play]
//! inherits = "release"
//! lto = "thin"
//! codegen-units = 16
//! ```
//!
//! ```text
//! // build.rs
//! fn main() {
//!     benilla_buildstamp::emit();
//! }
//! ```
//!
//! Its `Cargo.lock` starts as a copy of benilla's: cargo reads only the root's lockfile too, and
//! without it resolves every crate to its newest compatible version, not the one benilla is built
//! with. A dev build keeps its `WoW` link, `benilla-config/` and `.probe-identity` in its own
//! folder, beside that `Cargo.lock`, as benilla's does.

use benilla_app::{AppExit, BuildId};
use bevy::prelude::*;

/// The crate's own plugin: one line at `Startup`, to show it runs inside the client and where its
/// addons go.
struct HelloPlugin;

impl Plugin for HelloPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, || {
            let addons = benilla_app::addons_dir();
            info!("a plugin on top of benilla is running; its addons go in {addons:?}");
        });
    }
}

fn main() -> AppExit {
    // A launcher of its own passes the stamp its build script made; an example has no build
    // script, so this names the version and profile alone.
    let build = BuildId {
        version: env!("CARGO_PKG_VERSION"),
        profile: if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        ..Default::default()
    };
    benilla_app::run_with(build, |app| {
        app.add_plugins(HelloPlugin);
    })
}
