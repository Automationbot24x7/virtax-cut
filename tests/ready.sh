#!/usr/bin/env bash
# A burst deliberately asks for all points before waiting. Its done label must
# still mean every point can be used. Run against a disposable test cluster.
set -euo pipefail
cut=$(command -v "${VX_CUT:-vx-cut}")
env="points-$RANDOM-$RANDOM"
id=
clean() {
  if [[ -n $id ]]; then "$cut" forget "$id" >/dev/null || :; fi
  "$cut" destroy "$env" >/dev/null
}
"$cut" ledger up --name "$env" --nodes 2 --via service
trap clean EXIT
line=$("$cut" capture "$env" --mode burst)
echo "$line"
id=$(awk '$1=="cut" {print $2}' <<<"$line")
[[ "$id" =~ ^[[:xdigit:]]+$ ]]
vx point list --json | jq -e --arg cut "$id" '
  [.points[] | select(.labels["cut-id"] == $cut) | {id,ready,done:.labels["cut-done"]}]
  | ., (length == 2 and all(.[]; .done == "yes" and .ready == true))'
echo 'Every sealed point is ready.'
