#!/usr/bin/env bash
# Run on a disposable Virtax cluster with the Cut guest service installed.
# The check examines actual ledger damage. A timeout is always an error.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=$(realpath -m "$1")
mkdir "$out"  # Fresh results only.
cd "$out"
exec > >(tee session.log) 2>&1
vxcut=$(command -v "${VX_CUT:-vx-cut}")
name="audit-$RANDOM-$RANDOM"
clone="$name-copy"
origin_up=0
clone_up=0
point=
cleanup() {
  if ((clone_up)); then "$vxcut" destroy "$clone" || :; fi
  if [[ -n "$point" ]]; then "$vxcut" forget "$point" || :; fi
  if ((origin_up)); then "$vxcut" destroy "$name" || :; fi
}
trap cleanup EXIT
show() {
  printf '$ vx-cut' >&2
  printf ' %q' "$@" >&2
  printf '\n' >&2
  "$vxcut" "$@"
}
vx version
vx cluster version
vx guest-service list
vx cluster pool
date -u
echo 'One key, two contenders, two possible outcomes'
python3 "$here/scripts/race.py" race
python3 "$here/tools/check_race.py" --require-lifecycle race
echo 'Replay through a partition with the source gone'
python3 "$here/scripts/parcels.py" parcels
python3 "$here/tools/check_parcels.py" parcels
python3 "$here/tests/mutations.py" parcels
show ledger up --name "$name" --nodes 3 --via channel
origin_up=1
show ledger prove "$name" --mode cut --rounds 3 --out channel.json
python3 "$here/tools/check_books.py" channel.json
python3 "$here/tools/proof.py" --channel-only .
show ledger audit "$name" | tee channel-source.json
show destroy "$name"
origin_up=0
# Same service, workload, network translation and capture gap for both sides.
show ledger up --name "$name" --nodes 3 --via service
origin_up=1
show ledger prove "$name" --mode cut --rounds 2 --gap-ms 200 --out cut.json
show ledger prove "$name" --mode naive --rounds 2 --gap-ms 200 --out naive.json
# Show one branch side by side with the original, before the final live audit.
show capture "$name" | tee capture.log
point=$(awk '$1=="cut" {print $2}' capture.log)
[[ "$point" =~ ^[0-9a-f]+$ ]]
show fork "$point" --name "$clone"
clone_up=1
sockets() {
  local m
  show members "$1" | tee "$2.members"
  m=$(awk '$1=="n1"{print $2}' "$2.members")
  printf '$ vx machine exec %s --no-terminal -- netstat -tn\n' "$m"
  vx machine exec "$m" --no-terminal -- netstat -tn |
    awk '/ESTABLISHED/ && /10\.200\.0\./ {print $4, $5, $6}' | sort | tee "$2.sockets"
}
sockets "$name" source
sockets "$clone" fork
test "$(wc -l <source.sockets)" -eq 4
diff -u source.sockets fork.sockets
diff -u <(awk '{print $1,$3}' source.members | sort) <(awk '{print $1,$3}' fork.members | sort)
test "$(awk '{print $4}' source.members fork.members | sort -u | wc -l)" -eq 6
show ledger audit "$clone" | tee copy.json
show ledger audit "$name" | tee live.json
python3 "$here/tools/proof.py" .
python3 "$here/tools/check_books.py" cut.json naive.json
show destroy "$clone"
clone_up=0
show forget "$point"
point=
show destroy "$name"
origin_up=0
vx cluster pool
date -u
