#!/usr/bin/env bash
# Longer tests on an empty disposable cluster. Run after scripts/prove.sh.
# Leave failed states and partial logs available for diagnosis.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
out=$(realpath -m "$1")
mkdir "$out"
exec > >(tee "$out/run.log") 2>&1
export VX_CUT=$(command -v "${VX_CUT:-vx-cut}")
V=$VX_CUT
empty() {
  vx machine list --json | jq -e '.machines==[]'
  vx point list --json | jq -e '.points==[]'
  vx cluster pool
  date -u
}
empty
{
  uname -mr; rustc --version; cargo --version; nproc; free -h
  vx version; vx cluster version; vx node list
  dpkg-query -W virtax-host-dkms
  grep -A1 '^name = "virtax' Cargo.lock
  vx guest-service list
  sha256sum "$V" | cut -d' ' -f1
} | tee "$out/versions.log"
cargo test --workspace --locked 2>&1 | sed -E 's@ \(/home/.*@@' | tee "$out/unit.log"
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
python3 -m unittest discover -s tests
bash tests/etcd.sh
bash tests/ready.sh | tee "$out/ready.log"
bash tests/seal.sh | tee "$out/seal.log"
bash tests/ownership.sh "$out/ownership.json" | tee "$out/ownership.log"
empty
"$V" ledger up --name book --via channel --nodes 3
for gap in 0 4000; do
  n=4
  if [[ $gap != 0 ]]; then n=1; fi
  CUT_TRACE=1 "$V" ledger prove book --rounds "$n" --gap-ms "$gap" --out "$out/ledger-3-cut-$gap.json" 2>"$out/trace-$gap.log"
done
python3 tools/timing.py "$out/trace-0.log" | tee "$out/timing.log"
"$V" ledger audit book > "$out/live-3.json"
"$V" destroy book
empty
"$V" ledger up --name fast --via service --nodes 3
for mode in burst pause naive; do
  "$V" ledger prove fast --mode "$mode" --rounds 2 --out "$out/ledger-3-$mode-0.json"
done
"$V" ledger audit fast > "$out/live-service.json"
"$V" destroy fast
empty
"$V" ledger up --name eight --via channel --nodes 8
"$V" ledger prove eight --rounds 2 --out "$out/ledger-8-cut-0.json"
"$V" ledger audit eight > "$out/live-8.json"
"$V" destroy eight
python3 tools/check_books.py "$out"/ledger-*.json "$out/ownership.json"
empty
{
  "$V" ledger up --name search --nodes 3 --via channel
  "$V" keep search --every-s 4 --take 4
  "$V" ledger fault search n2
  sleep 2
  "$V" keep search --every-s 4 --take 4
  "$V" ledger bisect search
  "$V" ls
} | tee "$out/bisect.log"
grep -Eq 'cut +4 of 8 .*GOOD' "$out/bisect.log"
grep -Eq 'cut +5 of 8 .*BAD' "$out/bisect.log"
"$V" destroy search
for id in $("$V" ls | awk '$1=="cut" && $6=="search," {print substr($2,1,length($2)-1)}'); do
  "$V" forget "$id"
done
empty
for via in channel service; do
  "$V" up examples/etcd/etcd.toml --via "$via"
  sleep 30
  if [[ $via == channel ]]; then mode=cut; else mode=naive; fi
  "$V" prove etcd --mode "$mode" --rounds 3 --run-ms 3000 --out "$out/etcd-$mode.json" -- examples/etcd/check.sh
  "$V" destroy etcd
  empty
done
failed=0
for via in channel service exec; do
  if ! timeout 650 tests/cluster.sh "$via" 2>&1 | tee "$out/cluster-$via.log"; then failed=1; fi
  empty
done
exit "$failed"
