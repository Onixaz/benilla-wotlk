#!/usr/bin/env bash
# Records the PGO profile `cargo play` builds with: the player build exactly as it builds it,
# instrumented, one play session, and the merged profile at
# <primary checkout>/benilla-config/pgo/benilla-<thin|fat>.profdata, which replaces the last one of
# that mode. The profile is never committed.
#
# The client opens with `cargo play`'s settings: log in, play a few minutes through busy places (a
# city, a crowd, a fight), then quit the game normally, which writes the counters; a killed client
# writes none. Needs WOW_DATA, a server (WOW_HOST) and the `llvm-tools` rustup component. Record
# again after a toolchain bump, whose LLVM reads only its own profile format, and as the code
# drifts from the one the profile measured.
#
# `auto` plays the session itself, scripts/pgo-train.lua: a lap of Dalaran on foot, then a battle
# around Lord Kazzak at Havenshire, about five minutes, and the client quits. It logs in
# as the checkout's `.probe-identity` (or WOW_USER, WOW_PASS and WOW_CHAR), which must be a GM
# account on a server with the AzerothCore command set, and plays on a copy of `cargo play`'s
# settings, so that state is left as it was. Its window is `cargo play`'s own and stays on top
# of every other until it ends; leave the screen unlocked, since a session that draws under five
# frames a second gives up. PGO_TRAIN_TIMEOUT (default 1200 s) ends one that hangs. Neither
# records a profile.
#
#   scripts/pgo-train.sh                      # thin LTO, as `cargo play`; you play
#   scripts/pgo-train.sh auto                 # the same, played by scripts/pgo-train.lua
#   BENILLA_PGO_LTO=fat scripts/pgo-train.sh  # fat LTO, as `BENILLA_PGO_LTO=fat cargo play`
set -euo pipefail

auto=""
case "${1:-}" in
    "") ;;
    auto) auto=1 ;;
    *) echo "usage: scripts/pgo-train.sh [auto]"; exit 1 ;;
esac

case "${BENILLA_PGO_LTO:-thin}" in
    thin) mode=thin cargo_profile=play ;;
    fat) mode=fat cargo_profile=release ;;
    *) echo "pgo-train: BENILLA_PGO_LTO=$BENILLA_PGO_LTO: \`thin\` or \`fat\`"; exit 1 ;;
esac

root="$(git -C "$PWD" rev-parse --show-toplevel 2>/dev/null || true)"
if [ -z "$root" ] || [ ! -f "$root/scripts/pgo-train.sh" ]; then
    root="$(cd "$(dirname "$0")/.." && pwd)"
fi
cd "$root"

host="$(rustc -vV | sed -n 's/^host: //p')"
profdata="$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-profdata"
[ -x "$profdata" ] || [ -x "$profdata.exe" ] || {
    echo "pgo-train: llvm-profdata not found — rustup component add llvm-tools"
    exit 1
}

# Before the build, which is long: who the scripted session logs in as, and a server to log in to.
if [ -n "$auto" ]; then
    . "$root/scripts/probe-identity.sh"
    probe_identity pgo-train "$root" || exit 1
    probe_server_or_skip pgo-train || exit 1
fi

# The profile lives with the primary checkout's state, shared by every worktree.
primary="$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")"
out="$primary/benilla-config/pgo"
file="$out/benilla-$mode.profdata"
mkdir -p "$out"

# The profile's function names hash each crate's cargo profile, features and target, so the
# training build is the optimized build's own (that cargo profile, no `dev`, the host target) in a
# folder of its own, which never invalidates it. The explicit target keeps the flag off build
# scripts and proc macros; the encoded form carries a path with spaces. `--cfg pgo_train` compiles
# in the `auto` session's driver (crates/benilla-app/src/dev/train.rs), inert without WOW_TRAIN:
# rustflags are no part of that hash, so the names stay the player build's.
train="$root/target/pgo-train"
raw="$train/raw"
rm -rf "$raw"
mkdir -p "$raw"
CARGO_TARGET_DIR="$train" \
    CARGO_ENCODED_RUSTFLAGS="-Cprofile-generate=$raw"$'\x1f'"--cfg"$'\x1f'"pgo_train" \
    cargo build --profile "$cargo_profile" -p benilla --no-default-features --target "$host"

client="$train/$host/$cargo_profile/benilla"
play="${BENILLA_HOME:-$root/target/play/benilla-config}"
if [ -z "$auto" ]; then
    echo "pgo-train: play a few minutes through busy places, then quit the game normally"
    BENILLA_HOME="$play" "$client" || true
else
    # The session plays on a copy of the settings `cargo play` runs with, taken fresh each time;
    # its caches stay from one recording to the next.
    home="$train/home"
    log="$train/session.log"
    mkdir -p "$home"
    rm -rf "$home/WTF"
    [ -d "$play/WTF" ] && cp -R "$play/WTF" "$home/WTF"
    echo "pgo-train: playing scripts/pgo-train.lua as $PROBE_CHAR, about five minutes; the log is $log"
    # WOW_BG=0: an unattended run opens small and behind the desk's work, and this one is play.
    env BENILLA_HOME="$home" WOW_USER="$PROBE_USER" WOW_PASS="$PROBE_PASS" WOW_CHAR="$PROBE_CHAR" \
        WOW_UNATTENDED=1 WOW_BG=0 WOW_TRAIN="$root/scripts/pgo-train.lua" "$client" >"$log" 2>&1 &
    pid=$!
    # The session's own lines as they come, and the timeout: a killed client writes no counters,
    # so that ends the recording with no profile.
    shown=0 waited=0 limit="${PGO_TRAIN_TIMEOUT:-1200}"
    progress() {
        local lines
        lines="$(sed -n 's/^.* train: /pgo-train: /p' "$log" | tail -n +$((shown + 1)))"
        [ -z "$lines" ] && return 0
        echo "$lines"
        shown=$((shown + $(echo "$lines" | wc -l)))
    }
    while kill -0 "$pid" 2>/dev/null; do
        sleep 2
        waited=$((waited + 2))
        progress
        if [ "$waited" -ge "$limit" ]; then
            echo "pgo-train: no end after $limit s — killing the client"
            kill "$pid" 2>/dev/null || true
            break
        fi
    done
    rc=0
    { wait "$pid" || rc=$?; } 2>/dev/null
    progress
    if [ "$rc" -ne 0 ]; then
        echo "pgo-train: the session failed (client exit $rc), no profile recorded; see $log"
        exit 1
    fi
fi

shopt -s nullglob
profiles=("$raw"/*.profraw)
[ "${#profiles[@]}" -gt 0 ] || {
    echo "pgo-train: the client wrote no profile; quit it from the game, not by killing it"
    exit 1
}
"$profdata" merge --sparse -o "$file.tmp" "${profiles[@]}"
mv "$file.tmp" "$file"
# The commit the profile measured, which `scripts/release/upload-profile.sh` labels it with.
git rev-parse --short HEAD >"$file.commit"
echo "pgo-train: $file — cargo play builds with it"
