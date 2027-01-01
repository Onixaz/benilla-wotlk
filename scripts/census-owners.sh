#!/usr/bin/env bash
# The owners of the game loop's censuses: every row of `FEEDS` (feed_census_tests.rs),
# `RAISES_BEFORE_A_WRITE` (raise_step_census_tests.rs), `MESSAGE_REQUESTS`
# (request_census_tests.rs) and `EDGES_LEFT` (game_loop/tests/edges.rs) names the issue that
# takes it off its list. A `cargo test` cannot see an issue's state, so this reads it
# through `gh`: it fails while an owner is closed, so a part cannot close with its rows still
# listed, and with `--pr`, when the pull request closes an issue that still owns rows in this tree.
#
#   scripts/census-owners.sh [--pr <number>]
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
cd "$root"
censuses=(
    crates/benilla-app/src/ui_host/script/feed_census_tests.rs
    crates/benilla-app/src/ui_host/script/raise_step_census_tests.rs
    crates/benilla-app/src/ui_host/script/request_census_tests.rs
    crates/benilla-app/src/game_loop/tests/edges.rs
)

pr=""
case "${1-}" in
"") ;;
--pr) pr="${2:?--pr takes a pull request number}" ;;
*) echo "usage: $0 [--pr <number>]" >&2; exit 2 ;;
esac

# A row is `("…", ["…", …]<owner>)`, on one line or wrapped by rustfmt; the rows of `KEPT` carry
# no number.
owners="$(cat "${censuses[@]}" | tr -d '\r' | tr -s ' \n' '  ' |
    grep -oE '\( ?"[^"]+", ("[^"]+", )*[0-9]+,? ?\)' |
    sed -E 's/.*, ([0-9]+),? ?\)$/\1/' | sort -n | uniq -c)"
if [ -z "$owners" ]; then
    echo "census-owners: no rows left"
    exit 0
fi

closing=""
if [ -n "$pr" ]; then
    closing=" $(gh pr view "$pr" --json closingIssuesReferences \
        -q '.closingIssuesReferences[].number' | tr '\n' ' ')"
fi

failed=0
while read -r rows owner; do
    state="$(gh issue view "$owner" --json state -q .state)"
    if [ "$state" != "OPEN" ]; then
        echo "census-owners: #$owner is $state but still owns $rows row(s): reopen it, or move the rows"
        failed=1
    elif [[ "$closing" == *" $owner "* ]]; then
        echo "census-owners: #$pr closes #$owner, which still owns $rows row(s): strike them, or keep #$owner open"
        failed=1
    else
        echo "census-owners: #$owner open, $rows row(s)"
    fi
done <<<"$owners"
exit "$failed"
