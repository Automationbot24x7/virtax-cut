#!/usr/bin/env bash
# A prefix is not authority to delete a machine. Test only on a disposable cluster.
set -euo pipefail
cut=$(command -v "${VX_CUT:-vx-cut}")
name="scope-$RANDOM-$RANDOM"
other="$name-proof-mine"
cleanup() {
  "$cut" destroy "$other" >/dev/null || :
  "$cut" destroy "$name" >/dev/null || :
}
trap cleanup EXIT
"$cut" ledger up --name "$name" --nodes 2 --via channel
"$cut" ledger up --name "$other" --nodes 2 --via channel
before=$("$cut" members "$other")
"$cut" ledger prove "$name" --rounds 1 --out "$1"
[[ $("$cut" members "$other") == "$before" ]] || { echo 'unrelated environment deleted'; exit 1; }
"$cut" ledger audit "$other"
echo 'Preserved the similarly named environment.'
