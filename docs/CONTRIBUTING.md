# Contributing

benilla is a faithful 3.3.5a client. It is the foundation people build on, not the place to get
creative: a change is accepted when it makes benilla more like 3.3.5a or fixes a bug, with
evidence from the reference, in one small piece, with the gates green. Everything else lives on
top of benilla, in a crate of its own or a fork, and both are welcome.

## Where to start

The [issues](https://github.com/Onixaz/benilla-wotlk/issues) the maintainers file are checked
against 3.3.5a first: each says what 3.3.5a does, what benilla does instead, and where in the
code, and any of them is a place to start. One labelled `in progress` is taken: someone is
working on it or a pull request is open for it, so pick another. To take one, comment `/claim` on
it: that assigns you and adds the label. `/unclaim` gives it back. Then open a draft pull request
that says `Fixes #N` as soon as you have a first commit.

## What gets in

- A fix for a bug, with how to see it before and after.
- A step closer to 3.3.5a: a missing packet, verb, window, effect or behaviour, done the way
  the real client does it.
- A correction where benilla and the reference disagree, with the reference fact stated.
- Whatever the stock 3.3.5a client loads from a patch, benilla loads: models, textures or data
  rows that 3.3.5a shows and benilla does not are a bug.

## What does not

- Features 3.3.5a does not have and behaviour changed because it seems better.
  They live on top of benilla ("Building on top"), so that what benilla does is what 3.3.5a does,
  for everyone who builds on it. A deviation from the reference is the maintainer's call and is
  recorded as "Deviations" below says; a pull request is not the place to propose one.
- Anything from a WoW install: art, models, sounds, maps, data, and interface code (FrameXML and
  GlueXML), which runs off the player's own install (`docs/METHOD.md`).
- Big or mixed changes. One change per pull request, small enough to read in one sitting.
- A DBC table read and never used. A table comes in with the feature that reads it, built from
  12340's readers of it (`crates/benilla-formats/tests/dbc_coverage.rs`).

## Deviations

Where benilla differs from 12340 on purpose, `docs/DEVIATIONS.md` says so. It holds the links
alone; each deviation stands on its topic's page under `docs/deviations/`. So that the pages stay
true and in order:

- **In the same pull request.** Once the maintainer has agreed to a deviation, the change that
  makes it adds its entry. A change that alters one updates the entry, one that brings 12340's
  behaviour back deletes it, and one that moves the file an entry names corrects the name.
- **In the code too.** The comment beside the code names the reference fact and why we differ. A
  comment alone is not enough, and neither is an entry alone.
- **In its place.** An entry goes on the page and under the heading of its topic, next to the
  entries on the same thing, or last in that table when there are none. Look for one that already
  covers it first. A new heading or page is for a topic that no page has, and a new page gets its
  row in `docs/DEVIATIONS.md`.
- **In the page's form.** A table row says what it is and in which file, what 12340 does, with the
  address checked in the client, and what benilla does, with the reason where it is not plain. One
  that needs more room gets a heading with a **12340** and a **benilla** point, as in
  `docs/deviations/bugs.md`.
- **Only deviations.** Work not done yet is an issue. A bug in 12340 that benilla copies is no
  deviation, and a difference nobody can see or hear stays in the code's comment.

## Building on top

A feature 3.3.5a does not have lives in a crate of its own that adds its Bevy plugins through
`benilla_app::run_with`, as `crates/benilla-app/examples/extended_launcher.rs` shows, or in a
fork. A client started through `run_with` says `extended` in its build line, so its reports read
apart from stock benilla's. The crate keeps its own settings, never rows in benilla's CVar table,
which every addon reads, and its files go under `benilla_app::config_dir()`, its own
`benilla-config/`: an addon it ships is written into `benilla_app::addons_dir()` and loads as any
addon does.

Past `run_with` and that folder, benilla opens a piece of itself to such a crate only when its own
3.3.5a work creates that piece, never for the crate alone, and promises no stable API: a crate
pins the benilla revision it builds on. What a crate cannot reach stays a fork's.

## How a change is judged

1. `scripts/gates.sh` is green: fmt, clippy with warnings denied, the workspace tests, the
   doc-link and render-pass lints, and the engine boot. It is the gate for a pull request from an
   external contributor, and CI runs the same script on every pull request, on Linux. It reads no client data, so
   a test that reads the install has to declare it. `scripts/check.sh` runs all of it plus the
   tests that read the client data, where the data is, and the player build without `dev` with
   its own tests; the maintainers' own pull requests run that instead.
2. The reference fact is stated: what 3.3.5a does, and where that is known from (the client's
   behaviour you observed, a DBC field, a FrameXML line, a packet capture). The names and shapes
   under `reference/` are the surface benilla tracks. A function in the client binary is cited
   by its address alone (`0x7b8c70`), never by a decompiled or community symbol name
   (`docs/METHOD.md`, "Hard rules").
3. A comment where it matters, one line, saying what the code does and the reference fact behind
   it.
   No history.
4. The commit message says what changed, for a player or a developer, in one line.

## After you open it

A maintainer reads it, checks it against the reference, runs it and finishes it here: a rebase
onto main, a fix, a test or a comment, added as commits on top of yours on your branch, so leave
"Allow edits by maintainers" ticked. It lands as one squash-merged commit with you as its author.
When what would land is mostly ours, we land our own version with you as a co-author and close
yours with a note, and when main already has the fix, we close yours and say where. One that is
out of scope is closed with the reason.

## Setting up

- **The toolchain.** Stable Rust (`rust-toolchain.toml` adds clippy and rustfmt) and a C
  compiler, because the client's Lua is vendored and built from source. On macOS the Xcode
  command line tools, which also supply libclang for the audio bindings; on Linux the ALSA and
  udev development packages and pkg-config. Python 3 (`python3`, `py -3` or `python`) runs two
  of the gates.
- **A 3.3.5a install of your own.** `WOW_INSTALL=<its folder>`, the one `Wow.exe` and `Data` sit
  in, or a `WoW` link at the repo
  root, which only a dev build sees: the player build looks for `Data/` or `WoW/Data/` beside
  the binary. benilla reads the install and never writes into it, but as the drop-in: the
  `standalone` build `cargo ship` makes goes beside `Wow.exe` in the install root and writes what
  3.3.5a writes there. `WOW_DATA=` (set, empty)
  means "no install", which is how the no-install boot is tested on a machine that has one.
- **Without the install, green is hollow.** Well over a thousand tests read the install and skip
  when it is absent, and a few dozen more read a corpus of addons
  (`BENILLA_ADDON_CORPUS=<a folder of 3.3.5a addons>`, or a `wow-addons-wotlk` link at the root),
  third-party content that is not in this repo. `scripts/check.sh` runs them and prints how many
  skipped and why. Where the data is, a skip is a failure: the check sets
  `BENILLA_REQUIRE_DATA=1` when the install resolves and `BENILLA_REQUIRE_CORPUS=1` when the
  corpus does, and hands what it found to every test (`WOW_DATA`); it then runs the tests
  and the boot again with neither, as `scripts/gates.sh` always runs (`WOW_DATA=`,
  `BENILLA_ADDON_CORPUS=`).
  Playing works on any 3.3.5a locale, while the install-gated data tests expect an **enUS** install
  (English DBC/FrameXML strings, the enUS `reference/3.3.5a-globals.tsv` surface table, and US
  realm-wizard categories) with `Wow.exe` beside `Data` and outside `benilla-config/`. Contributors
  without an enUS install should run `scripts/gates.sh` for the data-free CI gate.
- **A server to test against.** Any 3.3.5a server; `WOW_HOST` names it (default
  `localhost:3724`). A scripted run has no default account: `WOW_USER`, `WOW_PASS` and
  `WOW_CHAR` name a test account on your server whose login kicks nobody, all three, either in
  the environment or in a `.probe-identity` file at the repo root (one per line, never
  committed), and `scripts/smoke.sh` (the live login gate) refuses without them. `WOW_CHAR`
  must already be on the account, since the client creates a character only when asked:
  `WOW_PROBE_CHARCREATE=<name> WOW_PROBE_CHARCREATE_KEEP=1`, run without `WOW_CHAR`, makes it.
  The probes drive the body with GM commands, so give that account the top GM level.
  To run probes side by side, declare more accounts in the same file, each under a
  `[name]` header with its own three lines; `pool=1` puts one in the pool, which the lines
  before any header are in already:

  ```
  WOW_USER=probe1
  WOW_PASS=…
  WOW_CHAR=Probeone

  [two]
  WOW_USER=probe2
  WOW_PASS=…
  WOW_CHAR=Probetwo
  pool=1
  ```

  `WOW_PROBE_AS=two` logs the client in as that entry without the credentials in the
  environment (the scripts take it too), and `WOW_PROBE_AS=pool` as the first pool entry no
  other run on the machine holds: a run holds its account (a lock under the primary checkout's
  `benilla-config/probe-leases/`) until it exits, and a second login on it is refused, not
  kicked. Give each character a different word after a `probe` prefix: a rig names its bodies
  after it (its first six letters).
- **Running it unattended.** The rules are `docs/METHOD.md`, "The local server"; these are the
  switches.
  - The build a probe runs is the dev build: `cargo build -p benilla`, then
    `target/debug/benilla.exe` with the switches in its environment. It relinks in a minute where
    `release` (fat LTO, one codegen unit) takes many. `release` is for a frame-time
    measurement or a release, or when asked for.
  - `WOW_UNATTENDED=1` reconnects instead of waiting at a dialog, and exits non-zero on a login
    it cannot pass. `WOW_NOSOUND=1` runs silent. A capture (`WOW_CAPTURE`) is both, and a rig
    (`WOW_RIG`) is unattended. `WOW_ALLOW_ACCOUNT=1` overrides the account guard.
  - `WOW_RIG="tauren druid 60 at:ThunderBluff"` finds or creates that character on the account,
    levels it and places it; its spec is the header of `crates/benilla-app/src/dev/capture/probe_rig.rs`.
    `WOW_PROBE_CHAT="<command>"` sends one GM command and logs the reply as `net: server says`.
    An account named `probe` and digits is
    shielded: every world entry sends `.cheat god on`, `.die` clears it for a death test, and
    `WOW_GOD=off` leaves it off.
  - A trace is `WOW_MOVE_TRACE=<file>`, filtered with `WOW_MOVE_TRACE_TAGS` (`"move,snd,in"`) and
    ended by `WOW_PROBE_EXIT_AT=<seconds>`; grep it for the `rly` and `snd` lines.
  - A capture (`WOW_CAPTURE=<scenario>`, one world viewpoint to one PNG) has its recipe in the
    header of `crates/benilla-app/src/dev/capture/mod.rs`. Pixel questions go through
    `benilla-visual crop`, `series` and `hotspot`.
- **The loop.** There are two builds. `cargo dev` builds and runs `dev`, the dev build, and a
  probe, every test and both scripts below build the same, so nothing compiles twice. Its debug
  assertions make it no place to read frame time. `release` is the shipped and measured profile,
  fat LTO over one codegen unit, so `cargo ship` builds it for a frame-time number or for a
  release, not per round. It is the drop-in, so a frame-time run starts it from an install root.
  `cargo play` builds `play`, the same with thin LTO.
  `cargo play` adds profile-guided optimization when `scripts/pgo-train.sh` has recorded a profile,
  a few minutes of play on the instrumented player build (`rustup component add llvm-tools`
  first); the profile is not in the repository, and is recorded again after a toolchain bump.
  `scripts/pgo-train.sh auto` plays those minutes itself on a GM account, a lap of Dalaran and a
  battle (`scripts/pgo-train.lua`).
  `BENILLA_PGO_LTO=fat` on both builds `release` instead, with a profile of its own: about 3% less
  frame time than thin with its profile, at Dalaran, for a build two to three times as long.
  `scripts/check.sh` verifies a round on the whole workspace,
  with the data and without it; `scripts/gates.sh` is its chain without the data and the player
  build, the one your pull request needs green. Both open a window for the engine boot, so they need a display. `WOW_STOCK_UI=1` boots a dev build on the stock interface alone,
  without benilla's layer. Work on a branch.

## Reporting a bug

Open an issue: what you did, what you saw and what 3.3.5a does instead, with the `benilla build`
line from the start of the terminal output, your platform and the server you ran on. Questions
and ideas are welcome there or on the Discord linked from the README.

Working with an AI agent is expected. The agent reads `AGENTS.md`, and the same rules bind it.
