#!/bin/sh
# Runs the README's first edit with a built binary, then an edit that must be refused.
# usage: scripts/smoke.sh <path to ringwright> <path to widen-plate.json>
set -eu
bin=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
example=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
scripts=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"

fail() { echo "smoke: $*" >&2; exit 1; }
digest() { sed -n 's/.*"candidate_digest": *"\([0-9a-f]*\)".*/\1/p' "$1" | head -n 1; }

bracket=$scripts/smoke-bracket.json

"$bin" backends | grep -q '"selected": *"occt"' || fail "not built with Open CASCADE"
# A wall bracket: screw holes run across the extrusion, which only Open CASCADE can cut.
"$bin" create bracket >/dev/null
"$bin" dry-run "$bracket" >bracket.out || fail "bracket with screw holes: $(cat bracket.out)"
"$bin" commit --document bracket --candidate "$(digest bracket.out)" --base r1 --key bracket >/dev/null

"$bin" init plate --revision 1 >/dev/null
"$bin" dry-run "$example" >wide.json
"$bin" commit --document plate --candidate "$(digest wide.json)" --base r1 --key widen >/dev/null
"$bin" export --document plate --revision r2 >/dev/null
[ -n "$(find .ringwright -name '*.step' -size +0)" ] || fail "no STEP file exported"

# 94 mm leaves 4 mm between a hole and the edge, under the 5 mm the check asks for.
cat >narrow.json <<'JSON'
{"schema_version":1,"document":"plate","base_revision":"r2",
 "operations":[{"op":"set_parameter","id":"plate.width","value":94,"unit":"mm"}],
 "checks":[{"kind":"min_hole_edge_clearance","pattern":"plate.holes",
            "boundary":"plate.outer_profile","at_least":5,"unit":"mm"}]}
JSON
status=0
"$bin" dry-run narrow.json >narrow.out || status=$?
[ "$status" -ne 0 ] || fail "failing check reported success"
grep -q '"checks_passed": *false' narrow.out || fail "dry-run did not report the failed check"
status=0
"$bin" commit --document plate --candidate "$(digest narrow.out)" --base r2 --key narrow >refused.out || status=$?
[ "$status" -ne 0 ] || fail "a candidate with a failing check was committed"
grep -q CHECK_FAILED refused.out || fail "commit was refused for another reason: $(cat refused.out)"
echo "smoke: ok"
