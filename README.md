<p align="center">
  <img src="docs/assets/benilla-wotlk-banner.png" alt="Benilla WotLK" width="100%">
</p>

# Benilla-Wotlk

Benilla-WotLK is an effort to preserve and recreate the original Wrath of the Lich King client experience using [Bevy](https://bevy.org), a modern, independently developed game engine.

Originally based on the [Benilla](https://github.com/samwhosung/benilla) project, which targets World of Warcraft 1.12.1, Benilla-WotLK has since evolved into a standalone project focused exclusively on version 3.3.5a (build 12340).

The client connects to compatible 3.3.5a servers using the original network protocol, loads game assets from your own WotLK installation, and runs the original interface directly from those files. The rendering engine, file format support, networking, and UI runtime are independently implemented in Rust, with the original 3.3.5a client serving as the behavioral reference.

This project does not distribute Blizzard's original client code or game assets. Users must provide their own game data.

## Status

> [!IMPORTANT]
> Benilla-WotLK is fully playable on 3.3.5a servers. Bugs are still expected; known problems are
> tracked in [GitHub Issues](https://github.com/Onixaz/benilla-wotlk/issues).


## Highlights

- **Formats:** readers for the MPQ patch chain, BLP, DBC, ADT, WDT, WDL, M2, and WMO, exposed to
  Bevy as an asset source.
- **World:** streamed terrain, portal-culled buildings with interior lighting, doodads, ground
  clutter, swimmable water, sky, weather, and reference-style day/night lighting, fog, and gamma.
- **Models:** GPU-skinned M2 models with animation, particles, ribbons, spell visuals, character
  customization, armor compositing, weapons, enchant glows, forms, stealth, and mounts.
- **Movement:** bidirectional networked movement, server-granted movement modes, camera collision,
  transports, and taxi flights.
- **Networking:** SRP6 authentication, world-session crypto, and an ECS object mirror covering
  movement, chat, combat, spells, groups, raids, quests, trade, mail, auctions, and battlegrounds.
- **Interface:** a FrameXML and Lua engine that runs the stock 3.3.5a interface and third-party
  addons from the player's installation and local configuration.
- **Audio:** music, ambience, and effects with selection and crossfade rules, interior and
  underwater transitions, and zone reverb.

The format readers and UI engine core are plain Rust without Bevy. The world renderer can also run
without the game attached. See [`docs/MAP.md`](docs/MAP.md) for the generated map of crates,
subsystems, instruments, and scripts.

## Requirements

- A Windows World of Warcraft 3.3.5a client installation (build 12340), in any locale.
- A 3.3.5a server. Development uses
  [AzerothCore](https://github.com/azerothcore/azerothcore-wotlk).
- Stable Rust and a C compiler because the vendored Lua runtime is built from source.
  - Windows: the MSVC build tools selected by the Rust installer.
  - Linux: ALSA and udev development packages, plus `pkg-config`.
  - macOS: Xcode Command Line Tools.

## Quick start

Clone the repository, point `WOW_INSTALL` at your 3.3.5a installation and run `cargo play`. It builds the player binary and starts it; the first build
takes a while.

### Windows PowerShell

```powershell
git clone https://github.com/Onixaz/benilla-wotlk.git
Set-Location benilla-wotlk
$env:WOW_INSTALL = "C:\Games\World of Warcraft 3.3.5a"
cargo play
```

### Linux and macOS

```sh
git clone https://github.com/Onixaz/benilla-wotlk.git
cd benilla-wotlk
WOW_INSTALL=/path/to/WoW cargo play
```

### Faster with a profile

`cargo play` reads a profile of how the game runs on your machine when you have recorded one, and
builds with profile-guided optimization (PGO): about 5-10% more frames per second where the CPU
sets the frame rate. The repository does not ship a profile for `cargo play`; record one once:

```sh
rustup component add llvm-tools
scripts/pgo-train.sh
cargo play
```

`scripts/pgo-train.sh` builds an instrumented copy of `cargo play`'s client and starts it: log in,
play a few minutes through busy places such as a city or a fight, then quit the game normally. It
writes the profile to `benilla-config/pgo/`, replacing the last one, and the next `cargo play`
rebuilds with it, about 25 minutes of building for the two. `cargo play` says whether it built
with a profile. Record a new one after a Rust toolchain update. See
[`docs/CONTRIBUTING.md`](docs/CONTRIBUTING.md).

`scripts/pgo-train.sh auto` plays those minutes for you: the client logs in, runs a lap of Dalaran,
watches a battle at Havenshire and quits, about five minutes. It needs a GM account on a server
with the AzerothCore command set, named in `.probe-identity` (see "A server to test against" in
[`docs/CONTRIBUTING.md`](docs/CONTRIBUTING.md)). Its window stays on top until it ends; leave the
screen unlocked.

For the last few percent, set `BENILLA_PGO_LTO=fat` for both commands. They then use fat link-time
optimization (LTO), with a profile of its own, which measures about 3% more frames per second
than the default thin LTO with its profile, at Dalaran. Each build takes two to three times as
long, about an hour of building for the first run. In PowerShell, set
`$env:BENILLA_PGO_LTO = "fat"` first.

```sh
BENILLA_PGO_LTO=fat scripts/pgo-train.sh
BENILLA_PGO_LTO=fat cargo play
```

### Development build

`cargo dev` (or `cargo debug`) builds and runs the development build: incremental, with debug
assertions and the developer instruments compiled in, so it is the one to work on Benilla with and
not the one to play on. It also finds a `WoW` link at the repository root.

Playing supports any 3.3.5a locale, while the install-gated data tests (`scripts/check.sh`) expect
an **enUS** 3.3.5a install (with `Wow.exe` beside `Data`, outside `benilla-config/`). Contributors
on another locale can run `scripts/gates.sh` (the data-free CI gate). See
[`docs/CONTRIBUTING.md`](docs/CONTRIBUTING.md).

## Configuration

| Setting | Purpose |
| --- | --- |
| `WOW_INSTALL` | Path to the installation, the folder `Wow.exe` and `Data` sit in. The game data is read from its `Data`, and a server running Warden has its memory checks answered from its `Wow.exe`. |
| `WOW_HOST` | Authentication endpoint; defaults to `localhost:3724`. A hostname or `host:port` is accepted. |
| `WOW_USER` and `WOW_PASS` | Optional credentials for automatic login. Set both or use the login screen. |
| `WOW_CHAR` | Optional character name for automatic selection. |

Settings, caches, saved variables, logs and screenshots are written where `Wow.exe` writes them
(`WTF/`, `Cache/`, `Logs/`, `Screenshots/`), and addons are read from `Interface/AddOns/`: in the
installation directory for the `cargo ship` drop-in, and otherwise in `benilla-config/` beside
the binary (`target/play/benilla-config/` for `cargo play` and the training run), or at the
repository root for `cargo dev`.

## Documentation

- [`docs/METHOD.md`](docs/METHOD.md) defines the reference-first development method and safety
  rules.
- [`docs/MAP.md`](docs/MAP.md) is the generated map of what is currently implemented.
- [`docs/CONTRIBUTING.md`](docs/CONTRIBUTING.md) covers development setup, validation, and pull
  requests.
- [`docs/DEVIATIONS.md`](docs/DEVIATIONS.md) lists what benilla leaves out of 3.3.5a or does differently on purpose, by topic, and why.

Issues and pull requests are welcome. Bugs, questions, and ideas can also be discussed on
[Discord](https://discord.gg/wJSJx467G4).

## Acknowledgements and legal

Benilla-Wotlk is an independent fan project and is not affiliated with or endorsed by Blizzard
Entertainment. It ships no assets extracted from World of Warcraft: no models, sounds, maps, MPQ
contents, or FrameXML. You must provide your own legally obtained 3.3.5a installation. The files
under `crates/benilla-app/assets/ui/` are project-owned adapters and interface elements, not copies
from the game.

World of Warcraft is a trademark of Blizzard Entertainment, Inc. Benilla-Wotlk code is available under
your choice of the [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE) license. Vendored components
under `third_party/`, including parts of the Bevy engine and wgpu, the Kira audio engine and Lua 5.1,
retain their own licenses.
