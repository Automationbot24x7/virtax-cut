#!/usr/bin/env bash
# A naive capture cannot become a verified pause by changing its labels.
set -euo pipefail
cut=$(command -v "$VX_CUT")
name="tamper-$RANDOM-$RANDOM"
id=
cleanup() {
  "$cut" destroy "$name-copy" 2>/dev/null || :
  if [[ -n "$id" ]]; then "$cut" forget "$id"; fi
  "$cut" destroy "$name"
}
"$cut" ledger up --name "$name" --nodes 2 --via service
trap cleanup EXIT
id=$("$cut" capture "$name" --mode naive | awk '$1=="cut"{print $2}')
[[ "$id" =~ ^[[:xdigit:]]+$ ]]
mapfile -t points < <(vx point list --json | jq -r --arg id "$id" '.points[]|select(.labels["cut-id"]==$id)|.id')
[[ ${#points[@]} == 2 ]]
for point in "${points[@]}"; do
  mapfile -t labels < <(vx point get "$point" --json | jq -r '.labels | .["cut-how"]="pause"|to_entries[]|"--label",(.key+"="+.value)')
  vx point update "$point" "${labels[@]}" >/dev/null
done
if out=$("$cut" fork "$id" --name "$name-copy" 2>&1); then
  echo "ERROR: forked a relabelled control: $out"; exit 1
fi
echo "$out"
[[ "$out" == *seal* ]]
echo 'Rejected relabelled control.'
