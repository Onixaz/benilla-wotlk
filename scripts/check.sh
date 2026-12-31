#!/usr/bin/env bash
# The in-loop verify, and the gate for our own pull requests: fmt, clippy, the doc-link and
# render-pass lints, then the workspace tests, the player tests and the engine boot, each against
# the install and again without it. Every gate of scripts/gates.sh runs here; gates.sh is the lean
# chain without the data, for a pull request from an external contributor.
#
# The change set is the fork point against main (the local one, or `origin`'s or `upstream`'s as last
# fetched, whichever is latest) plus staged, unstaged and untracked files: none
# verifies nothing, and docs/ and *.md alone run fmt only. CHECK_SCOPED=1 narrows a round to the
# changed crates and their dependents (a path under crates/<dir>/ scopes that package, any other
# path the whole workspace), the player tests to when `benilla-app` or `benilla-formats` is in
# scope, and the engine boot to when `benilla-worldview` is. CHECK_FULL=1 checks the whole
# workspace even with no changes.
# The client tests that log in run up to six at once, fewer where free memory or cores are short;
# CHECK_UI_JOBS=<n> sets the number, 1 for the least memory. A plain `cargo test` reads it too.
# Where the install resolves (WOW_DATA, or the resolver's own ladder), BENILLA_REQUIRE_DATA=1 turns
# an install-gated skip into a failure; where the addon corpus does (BENILLA_ADDON_CORPUS, or the
# `wow-addons-wotlk` link), BENILLA_REQUIRE_CORPUS=1 does the same for a corpus-gated one. The
# no-install rungs run only where some data was found: elsewhere the first run already had none.
#
#   scripts/check.sh
set -uo pipefail

# Check the checkout you stand in when it is one of this repo, else this file's (as gates.sh does).
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(git rev-parse --show-toplevel 2>/dev/null || true)"
[ -n "$root" ] && [ -f "$root/scripts/check.sh" ] || root="$here"
cd "$root" || exit 1

# The first Python 3 that runs: `python3` is a Microsoft Store stub on some Windows machines.
python=""
for p in python3 "py -3" python; do
    if $p -c 'import sys; sys.exit(sys.version_info < (3, 8))' >/dev/null 2>&1; then
        python="$p"
        break
    fi
done

# ── The round's change set ───────────────────────────────────────────────────────────────────────
# The latest fork point against main, local or fetched: a local main left behind would count what
# others merged since as this round's changes.
base=""
for ref in main origin/main upstream/main; do
    fork="$(git merge-base HEAD "$ref" 2>/dev/null)" || continue
    if [ -z "$base" ] || git merge-base --is-ancestor "$base" "$fork"; then base="$fork"; fi
done
[ -n "$base" ] || base="$(git rev-parse HEAD)"
changed="$( { git diff --name-only "$base" HEAD 2>/dev/null
              git diff --name-only HEAD 2>/dev/null
              git ls-files --others --exclude-standard 2>/dev/null; } | sort -u )"

if [ -z "$changed" ] && [ "${CHECK_FULL:-}" != "1" ]; then
    echo "check: no changes against main and a clean tree — nothing to verify"
    exit 0
fi

# ── Map files → crate dirs; anything unmappable scopes the whole workspace ───────────────────────
dirs=""
full_reason=""
[ "${CHECK_FULL:-}" = "1" ] && full_reason="CHECK_FULL=1"
while IFS= read -r f; do
    case "$f" in
    "") ;;
    docs/* | *.md) ;;                                 # provably gate-inert (gates.sh's docs-only rule)
    crates/*/*) d="${f#crates/}"; dirs="$dirs DIR:crates/${d%%/*}" ;;
    *) [ -n "$full_reason" ] || full_reason="'$f' is outside the crate map" ;;
    esac
done <<EOF
$changed
EOF

dirlist="$(printf '%s\n' $dirs | sed 's/.*DIR://' | sort -u)"
if [ -z "$full_reason" ] && [ -n "$dirlist" ] && [ "${CHECK_SCOPED:-}" != "1" ]; then
    full_reason="the default; CHECK_SCOPED=1 narrows to the changed crates"
fi
if [ -z "$full_reason" ] && [ -z "$dirlist" ]; then
    echo "check: docs-only round ($(printf '%s\n' "$changed" | wc -l | tr -d ' ') file(s)) — no gate can change; fmt only"
    cargo fmt --all -- --check || exit 1
    echo "check: green (docs only)"
    exit 0
fi

# ── Changed crates → reverse-dependency closure, off cargo metadata ──────────────────────────────
if [ -n "$full_reason" ]; then
    echo "check: the whole workspace ($full_reason)"
    pkgs="WORKSPACE"
elif [ -z "$python" ]; then
    echo "check: no Python 3 (tried python3, py -3, python) to scope the change — the whole workspace"
    pkgs="WORKSPACE"
else
    pkgs="$($python - "$root" $dirlist <<'PY'
import json, subprocess, sys, os
root, dirs = sys.argv[1], set(sys.argv[2:])
meta = json.loads(subprocess.run(
    ["cargo", "metadata", "--format-version", "1", "--no-deps"],
    capture_output=True, text=True, cwd=root, check=True).stdout)
by_dir, deps = {}, {}
names = {p["name"] for p in meta["packages"]}
for p in meta["packages"]:
    by_dir[os.path.relpath(os.path.dirname(p["manifest_path"]), root).replace(os.sep, "/")] = p["name"]
    deps[p["name"]] = {d["name"] for d in p["dependencies"] if d["name"] in names}
changed = {by_dir[d] for d in dirs if d in by_dir}
if any(d not in by_dir for d in dirs):  # a changed dir cargo doesn't know: not our map's to scope
    print("WORKSPACE"); sys.exit(0)
scope = set(changed)
grew = True
while grew:
    grew = False
    for name, ds in deps.items():
        if name not in scope and ds & scope:
            scope.add(name); grew = True
print(" ".join(sorted(scope)))
PY
)" || { echo "check: cargo metadata failed — scoping the whole workspace"; pkgs="WORKSPACE"; }
fi

in_scope() { [ "$pkgs" = "WORKSPACE" ] || [[ " $pkgs " == *" $1 "* ]]; }
if [ "$pkgs" = "WORKSPACE" ]; then
    pflags="--workspace"
else
    pflags=""
    for p in $pkgs; do pflags="$pflags -p $p"; done
fi
echo "check: scope = $pkgs"

log="$(mktemp "${TMPDIR:-/tmp}/benilla-check.XXXXXX")"
skips="$(mktemp "${TMPDIR:-/tmp}/benilla-check-skips.XXXXXX")"
trap 'rm -f "$log" "$skips"' EXIT
chain_t0=$SECONDS
# Each gate logs to a file tailed afterwards: piping through `tail` would mask its exit code.
run() {
    local name="$1" t0=$SECONDS; shift
    if ! "$@" >"$log" 2>&1; then
        echo "CHECK FAILED: $name ($((SECONDS - t0)) s)"
        tail -30 "$log"
        exit 1
    fi
    echo "check ok: $name ($((SECONDS - t0)) s)"
}
# libtest hides a passing test's output, so `install.rs`'s `skipped` also appends each data-gated
# skip to `$BENILLA_SKIP_LOG`; this prints them, grouped, after a test rung and empties the file.
report_skips() { # $1 = rung name
    [ -s "$skips" ] || return 0
    echo "  $1: $(wc -l <"$skips" | tr -d ' ') data-gated tests SKIPPED on this machine —"
    sort "$skips" | uniq -c | sort -rn | sed 's/^ *\([0-9]*\) \(.*\)/    \1 × \2/'
    echo "    (they run where the data is: docs/CONTRIBUTING.md, \"Setting up\")"
    : >"$skips"
}

run fmt cargo fmt --all -- --check
run clippy cargo clippy $pflags --all-targets -- -D warnings

# The lints scan the whole workspace whatever the scope: a dead doc link can sit in any crate.
if [ -z "$python" ]; then
    echo "CHECK FAILED: doc-links (no Python 3: tried python3, py -3, python)"
    exit 1
fi
# doc-links: a doc link to a `crate::`, `super::`, `self::` or `Self::` path declared nowhere.
run doc-links $python scripts/doc-links.py
# pass-span-lint: a second `pass_span` on a render pass whose span is still open.
run pass-span-lint $python scripts/pass-span-lint.py
# census-owners: every census row's owner issue is open; it reads GitHub, so it needs a `gh` login.
if command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
    run census-owners scripts/census-owners.sh
else
    echo "check: NOTE — no gh login: the census owners are not checked (CI checks them)"
fi

# ── The data ─────────────────────────────────────────────────────────────────────────────────────
# The client's own resolver names the install, built beside `benilla` to reuse its dependencies;
# the corpus is the override, else the checkout's link.
wow_data=""
if cargo build -q -p benilla -p benilla-formats --example where >/dev/null 2>&1; then
    wow_data="$("${CARGO_TARGET_DIR:-target}/debug/examples/where" 2>/dev/null || true)"
fi
corpus="${BENILLA_ADDON_CORPUS-}"
[ -z "${BENILLA_ADDON_CORPUS+set}" ] && [ -d "$root/wow-addons-wotlk" ] && corpus="$root/wow-addons-wotlk"
[ -n "$corpus" ] && [ ! -d "$corpus" ] && corpus=""
# Each switch follows its own data: a machine with the install and no corpus still requires every
# install-gated test, which is most of them.
require_data=""
require_corpus=""
if [ -n "$wow_data" ]; then
    require_data=1
    if [ ! -d "$wow_data/enUS" ]; then
        echo "check: NOTE — $wow_data has no enUS/ folder: install-gated data tests expect an enUS install (run scripts/gates.sh for the data-free gate)"
    fi
else
    echo "check: NOTE — no WoW install found (set WOW_DATA): install-gated tests skip on this machine"
fi
if [ -n "$corpus" ]; then
    require_corpus=1
else
    echo "check: NOTE — no addon corpus found (set BENILLA_ADDON_CORPUS): corpus-gated tests skip"
fi
# The data the check found, handed to every test so each reads the same install and corpus.
with_data() {
    env ${wow_data:+WOW_DATA="$wow_data"} ${corpus:+BENILLA_ADDON_CORPUS="$corpus"} \
        ${require_data:+BENILLA_REQUIRE_DATA=1} ${require_corpus:+BENILLA_REQUIRE_CORPUS=1} \
        BENILLA_SKIP_LOG="$skips" "$@"
}

run test with_data cargo test $pflags
report_skips test

# The no-install rungs, as gates.sh runs them: `WOW_DATA=` is the resolver's "no install" even where
# a `WoW` link is, so a test that reads the install without `wow_data_or_skip!` fails here.
had_data=""
if [ -n "$wow_data" ] || [ -n "$corpus" ]; then had_data=1; fi
no_data() {
    env -u BENILLA_REQUIRE_DATA -u BENILLA_REQUIRE_CORPUS -u BENILLA_SKIP_LOG WOW_DATA= \
        BENILLA_ADDON_CORPUS= "$@"
}
if [ -n "$had_data" ]; then
    run test-no-install no_data cargo test $pflags
fi

# player-tests: the player build, `benilla-app` without `dev`, which compiles out the debug panel,
# perf HUD, inspector, capture harness and probes, so it fails when any other code names one of
# them. Its test build compiles every line of the player graph but the `benilla` launcher, a shim
# with no `dev` seam, yet not the player build itself: the dev-dependencies turn `benilla-ui`'s
# fixtures on in every test build, so a call to a fixture-only setter compiles there and not in the
# shipped binary. player-build checks that graph, with no dev-dependencies. player-tests runs the
# unit tests of the `cfg(not(feature = "dev"))` code (the resolver skips the source tree; the state
# folder sits beside the binary), which no other gate runs, with the data for the shipped-UI tests
# that read FrameXML off the install. Without `dev` only $BENILLA_ADDON_CORPUS finds the corpus.
if in_scope benilla-app || in_scope benilla-formats; then
    run player-tests with_data \
        cargo test -p benilla-formats -p benilla-app --no-default-features --lib
    report_skips player-tests
    run player-build cargo check -p benilla --no-default-features
    if [ -n "$had_data" ]; then
        run player-tests-no-install no_data \
            cargo test -p benilla-formats -p benilla-app --no-default-features --lib
    fi
fi

# enforcer: `benilla-worldview` boots the engine plugins with no server, login, UI or player, in a
# small window, and refuses any system whose parameters need a gameplay resource: against the
# install, then with no client data at all, as gates.sh boots it.
if in_scope benilla-worldview; then
    # Beside `benilla`, so it reuses the dev build's dependencies (gates.sh says why).
    run enforcer-build cargo build -p benilla -p benilla-worldview
    if [ -n "$wow_data" ]; then
        run enforcer env WOW_DATA="$wow_data" WOW_WORLDVIEW_CHECK=10 \
            "${CARGO_TARGET_DIR:-target}/debug/benilla-worldview"
    else
        echo "check SKIPPED: enforcer (no WoW install found;" \
             "\`cargo run -p benilla-formats --example where\` says where it looked)"
    fi
    run enforcer-no-install no_data WOW_WORLDVIEW_CHECK=5 \
        "${CARGO_TARGET_DIR:-target}/debug/benilla-worldview"
fi

echo "CHECK GREEN (scope: $pkgs; $((SECONDS - chain_t0)) s)"
echo "  (it covers every gate of scripts/gates.sh, the chain an external contributor's pull request runs)"
