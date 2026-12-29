#!/usr/bin/env bash
# Only substitute the transport. A live cluster returning no writer data cannot pass.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
d=$(mktemp -d)
trap 'rm -f "$d/vx" "$d/vx-cut" "$d/sleep"; rmdir "$d"' EXIT
export PATH="$d:$PATH" VX_CUT="$d/vx-cut"
printf '#!/bin/sh\nexit 0\n' > "$d/sleep"
chmod +x "$d/sleep"
cat > "$d/vx-cut" <<'SH'
#!/bin/sh
echo 'n1 mch_n1'
echo 'w mch_w'
SH
cat > "$d/vx" <<'SH'
#!/bin/sh
case "$*" in
  *'endpoint status'*) echo '[{"Status":{"leader":1,"header":{"member_id":1},"raftTerm":7}},{"Status":{"leader":1,"header":{"member_id":2},"raftTerm":7}},{"Status":{"leader":1,"header":{"member_id":3},"raftTerm":7}}]' ;;
  *'cat /run/w/state.json'*) echo "$WRITER" ;;
  *'get cut/'*) echo 1 ;;
esac
SH
chmod +x "$d/vx" "$d/vx-cut"
export WRITER='{"running":false,"writers":[]}'
if "$root/examples/etcd/check.sh" bogus; then echo 'accepted empty writer set'; exit 1; fi
export WRITER=$(jq -cn '{running:false,writers:[range(1;4)|{key:("cut/w"+tostring),acked:1,writing:0,errors:[],reconnects:0}]}')
if WRITER=$(echo "$WRITER" | jq '.writers |= .[:1]') "$root/examples/etcd/check.sh" partial; then
  echo 'accepted one of three writers'; exit 1
fi
if WRITER=$(echo "$WRITER" | jq '.running=true') "$root/examples/etcd/check.sh" moving; then
  echo 'accepted still-running sample'; exit 1
fi
"$root/examples/etcd/check.sh" complete
echo 'Empty state refused. Complete live counters accepted.'
