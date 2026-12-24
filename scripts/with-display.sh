#!/usr/bin/env bash
# Run a command on a virtual X display of its own: a rootful Xwayland on a headless Weston.
#
# For a Linux machine with no screen, or to keep the windows off yours. Xvfb serves too, but it has
# no DRI3, without which Mesa's Vulkan drivers for a GPU present nothing: there the client stops at
# its first surface. gates.sh, check.sh, smoke.sh, stretch.sh, cine.sh and summon-live.sh run
# through this script when WOW_DISPLAY=xwayland is set, and on the caller's display otherwise.
# Needs `weston` and `Xwayland` (Fedora: weston, xorg-x11-server-Xwayland; Debian and Ubuntu:
# weston, xwayland). Exits with the command's status.
#
#   scripts/with-display.sh <command> [args...]
#   WOW_DISPLAY=xwayland scripts/gates.sh
set -uo pipefail

die() { echo "with-display: $*" >&2; exit 2; }
[ $# -gt 0 ] || die "usage: scripts/with-display.sh <command> [args...]"
case "${WOW_DISPLAY:-xwayland}" in
    xwayland) ;;
    *) die "WOW_DISPLAY=$WOW_DISPLAY: the one value is xwayland; unset it to use your own display" ;;
esac
[ "$(uname -s)" = Linux ] || die "Linux only"
for tool in weston Xwayland; do
    command -v "$tool" >/dev/null || die "no $tool (its package is named at the top of this script)"
done

# The servers' sockets and logs. The runtime directory is theirs alone: the command keeps the
# caller's, where its sound server is.
dir="$(mktemp -d "${TMPDIR:-/tmp}/benilla-display.XXXXXX")" || exit 2
weston_pid="" xwayland_pid=""
cleanup() {
    [ -z "$xwayland_pid" ] || { kill "$xwayland_pid"; wait "$xwayland_pid"; } 2>/dev/null
    [ -z "$weston_pid" ] || { kill "$weston_pid"; wait "$weston_pid"; } 2>/dev/null
    rm -rf "$dir"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Wait up to 10 s for a server to be ready, while it lives.
ready() { # $1 = its name, $2 = its pid, then the test
    local name="$1" pid="$2" i
    shift 2
    for ((i = 0; i < 100; i++)); do
        "$@" && return 0
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.1
    done
    tail -n 20 "$dir/$name.log" >&2
    die "$name did not start"
}

env -u DISPLAY -u WAYLAND_DISPLAY XDG_RUNTIME_DIR="$dir" weston --backend=headless --renderer=gl \
    --shell=kiosk --no-config --idle-time=0 --width=1920 --height=1080 --socket=benilla \
    >"$dir/weston.log" 2>&1 </dev/null &
weston_pid=$!
ready weston "$weston_pid" test -S "$dir/benilla"

# Xwayland picks a free display number and writes it once it takes clients.
env -u DISPLAY XDG_RUNTIME_DIR="$dir" WAYLAND_DISPLAY=benilla Xwayland -displayfd 3 \
    -geometry 1920x1080 -noreset 3>"$dir/number" >"$dir/xwayland.log" 2>&1 </dev/null &
xwayland_pid=$!
ready xwayland "$xwayland_pid" test -s "$dir/number"

# With WAYLAND_DISPLAY set, winit would open its window on the caller's Wayland session instead.
# Without WOW_DISPLAY, a script run here does not start a second display.
env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET -u WOW_DISPLAY DISPLAY=":$(cat "$dir/number")" "$@"
