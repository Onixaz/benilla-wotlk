# benilla's `bevy_asset` fork — what differs from upstream, and how to check

Upstream: [`bevyengine/bevy`](https://github.com/bevyengine/bevy), crate `bevy_asset`, MIT OR
Apache-2.0, version `0.18.1`. Wired in through `[patch.crates-io]` in the workspace root. The
crate is copied from the cargo registry as published (`src/`, `Cargo.toml`, `README.md` and the
two licence files); the registry's `Cargo.toml.orig`, `Cargo.lock` and cargo metadata files are
left out.

## Why a fork exists

12340's paint (`0x4a8720`) draws what each layer sets in that paint, so a texture, mesh or
material the render changes is drawn changed that frame. Bevy flushes each asset type's queued
changes into its `AssetEvent` messages once per frame (`Assets::<A>::asset_events`, in
`AssetEventSystems`), and that flush has to run before the bounds pass (`CalculateBounds`), which
benilla's render reads. A change the render makes afterwards would reach the render world a frame
late. benilla runs the flush a second time after the render, which needs the flush system and its
run condition to be callable from outside the crate.

## Patch — `src/assets.rs`

`Assets::asset_events` and `Assets::asset_events_condition` are `pub` where upstream has them
`pub(crate)`. Nothing else changes: the systems' bodies, and where Bevy registers them, are as
published.

## Patch — `src/asset_changed.rs`

`AssetChanges`, a parameter of `asset_events`, is `pub` where upstream has it `pub(crate)`: a
system whose parameter type is crate-private cannot be added from outside the crate. Its module
stays private, and its fields and methods `pub(crate)`, so outside code still cannot name or
touch it, which keeps the soundness note on its doc comment true.

## How to check

`diff -ru <registry>/bevy_asset-0.18.1/src third_party/bevy_asset/src` shows those three lines and
nothing else. `benilla-app`'s `game_loop` tests check that every render-step writer of an
`Assets<_>` is flushed after it, and `portrait::glue_booth`'s resize test that a resize in the
render is read in `Last` the same update, once.
