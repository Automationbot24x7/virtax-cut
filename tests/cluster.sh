#!/bin/sh
# What cut promises when things go wrong, tried on a real cluster.
#
#   tests/cluster.sh [channel|service|exec]
#
# Brings up a small ledger, breaks things on purpose and checks what is left. Needs a cluster with
# room for six small machines, vx, jq, and vx-cut (or VX_CUT set to it).
set -u
via=${1:-service}
cut=${VX_CUT:-vx-cut}
env=trial-$$
passed=0 failed=0

ok() { passed=$((passed + 1)); echo "ok    $1"; }
bad() { failed=$((failed + 1)); echo "BAD   $1"; [ -n "${2:-}" ] && printf '%s\n' "$2" | tail -n 4 | sed 's/^/        /'; }
# want TEXT NAME COMMAND...: the command must fail and say TEXT.
refused() {
  text=$1 name=$2; shift 2
  if said=$("$@" 2>&1); then bad "$name: it was not refused" "$said"; return; fi
  case $said in *"$text"*) ok "$name" ;; *) bad "$name: refused, but not for that" "$said" ;; esac
}
sound() {
  if said=$("$cut" ledger audit "$1" --resume 2>&1); then ok "$2"; else bad "$2" "$said"; fi
}
cuts() { "$cut" ls | awk -v of="$1," '$1 == "cut" && $6 == of { print substr($2, 1, length($2) - 1) }'; }
unfinished() { "$cut" ls | awk -v of="$env," '/not finished/ && $6 == of { print substr($2, 1, length($2) - 1) }'; }
machine() { "$cut" members "$1" | awk -v name="$2" '$1 == name { print $2 }'; }
inside() { vx machine exec "$1" --no-terminal -- sh -c "$2"; }
# nft in a machine: its own, or the guest service's.
nft_in() {
  inside "$1" "s=/virtax/services/cut; if command -v nft >/dev/null; then nft '$2'; else
    \$s/lib/ld-musl-*.so.1 --library-path \$s/lib:\$s/usr/lib \$s/usr/sbin/nft '$2'; fi"
}
# What became of the connections of knock.py in a machine: waits until it has written that down.
knocked() {
  for _ in $(seq 1 60); do
    said=$(inside "$1" "cat $2 2>/dev/null") && [ "$(printf '%s' "$said" | jq .ok 2>/dev/null)" = true ] && break
    sleep 1
  done
  [ "$(printf '%s' "$said" | jq .ok 2>/dev/null)" = true ] && ok "$3" || bad "$3" "${said:-nothing}"
}
clean() {
  for e in "$env-a" "$env-b" "$env"; do "$cut" destroy "$e" >/dev/null 2>&1; done
  for c in $(cuts "$env") $(cuts "$env-a"); do "$cut" forget "$c" >/dev/null 2>&1; done
}

# Hundreds of concurrent handshake threads need more memory than the ordinary ledger.
"$cut" ledger up --name "$env" --nodes 2 --via "$via" --memory-mib 256 || exit 1
sleep 3

# A cut, a fork, and a cut of the fork.
id=$("$cut" capture "$env" | awk '{ print $2 }')
"$cut" fork "$id" --name "$env-a" >/dev/null && sleep 2
sound "$env-a" "a fork's books are sound"
second=$("$cut" capture "$env-a" | awk '{ print $2 }')
"$cut" fork "$second" --name "$env-b" >/dev/null && sleep 2
sound "$env-b" "and a fork of the fork's"
"$cut" destroy "$env-b" >/dev/null; "$cut" destroy "$env-a" >/dev/null
"$cut" forget "$second" >/dev/null

# A name that is taken: nothing of it may be touched.
refused "already" "a fork with the original's own name is refused" "$cut" fork "$id" --name "$env"
sound "$env" "and the original is still there"

# The caller dies between two captures.
"$cut" capture "$env" --gap-ms 6000 --lease-ms 9000 >/dev/null 2>&1 &
caller=$!
sleep 4
kill -9 "$caller"; wait "$caller" 2>/dev/null
left=$(unfinished)
if [ -n "$left" ]; then
  ok "a cut whose caller died is marked as not finished"
  refused "never finished" "and cannot be forked" "$cut" fork "$left" --name "$env-a"
  "$cut" forget "$left" >/dev/null
else
  bad "a cut whose caller died left no unfinished cut to look at" "$("$cut" ls)"
fi
sleep 9
sound "$env" "its members talk again by themselves when the lease is over"

# The same with a long lease, and not waited for.
"$cut" capture "$env" --gap-ms 6000 --lease-ms 120000 >/dev/null 2>&1 &
caller=$!
sleep 4
kill -9 "$caller"; wait "$caller" 2>/dev/null
refused "let-go" "while it lasts the next cut is refused, and says what to do" "$cut" capture "$env"
"$cut" let-go "$env" >/dev/null
sound "$env" "and after let-go the members talk again"
for c in $(unfinished); do "$cut" forget "$c" >/dev/null; done

# Someone else lets go in the middle of a cut and takes one of their own: the first has members that
# were held at both ends, by two different cuts, and spoke in between.
"$cut" capture "$env" --gap-ms 12000 >/tmp/cut-trial-first 2>&1 &
first=$!
sleep 4
"$cut" let-go "$env" >/dev/null
second=$("$cut" capture "$env" --gap-ms 14000 2>&1 | awk '{ print $2 }')
wait "$first" && bad "a cut that was let go halfway passed for a good one" "$(cat /tmp/cut-trial-first)" \
  || ok "a cut that was let go halfway is refused, though another holds"
"$cut" fork "$second" --name "$env-a" >/dev/null && sleep 2
sound "$env-a" "and the other's fork is sound"
"$cut" destroy "$env-a" >/dev/null; "$cut" forget "$second" >/dev/null

# The captures outlast the lease, or nearly do.
refused "no longer held" "a cut that outlasts its lease is refused" \
  "$cut" capture "$env" --gap-ms 4000 --lease-ms 2500
[ "$(cuts "$env")" = "$id" ] && ok "and its points are gone" || bad "its points are still there" "$("$cut" ls)"
refused "of the hold, and a fork needs" "and one that leaves too little of it for a fork" \
  "$cut" capture "$env" --gap-ms 9000 --lease-ms 16000

# Two cuts of one environment at once.
"$cut" capture "$env" --gap-ms 5000 >/tmp/cut-trial-first 2>&1 &
first=$!
sleep 2
refused "holding the environment" "a second cut at the same time is refused" "$cut" capture "$env"
# Meanwhile a member tries the other's real address, past the virtual one. The other listens until
# after the hold, when the same must arrive, or this would prove nothing.
n1=$(machine "$env" n1) n2=$(machine "$env" n2)
real=$("$cut" members "$env" | awk '$1 == "n2" { print $4 }')
say() { inside "$n1" "python3 -c \"import socket; socket.socket(socket.AF_INET, socket.SOCK_DGRAM).sendto(b'$1', ('$real', 9998))\""; }
inside "$n2" "nohup python3 -c \"import socket
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.bind(('0.0.0.0', 9998)); s.settimeout(40)
open('/tmp/heard', 'wb').write(s.recv(9))\" >/dev/null 2>&1 &"
sleep 1
denied() { result=$(say "$1" 2>&1) && return 1; case "$result" in *PermissionError*) return 0 ;; *) return 1 ;; esac; }
if [ "$via" = channel ]; then
  denied held && blocked=yes || blocked=no
else
  say held || bad "could not probe the real address"
fi
if wait "$first"; then ok "and the first is not disturbed"; else bad "the first cut failed" "$(cat /tmp/cut-trial-first)"; fi
if [ "$via" = channel ]; then
  # The permanent filter forbids the real NIC even when the journal is live.
  denied free || blocked=no
  real=$("$cut" members "$env" | awk '$1 == "n2" { print $3 }')
else
  blocked=yes
fi
say free || bad "positive control was not sent"
sleep 1
heard=$(inside "$n2" "cat /tmp/heard")
[ "$heard" = free ] && [ "$blocked" = yes ] && ok "a held member cannot go round the hold by a real address" \
  || bad "a held member was heard at a real address, or nothing was" "$heard"
both=$(awk '{ print $2; exit }' /tmp/cut-trial-first)
"$cut" fork "$both" --name "$env-a" >/dev/null && sleep 2
sound "$env-a" "its fork is sound"
"$cut" destroy "$env-a" >/dev/null; "$cut" forget "$both" >/dev/null

# Connections that are just being opened when the hold begins, in every stage of it. For some the
# last step of the handshake is lost first, so that n1 has them half open; the others start while the
# hold does. And some that are open say their last words during the hold and are closed at once: from
# then on only the kernel can see to it that those arrive. None of this may be lost, not in the
# original and not in a fork.
for m in "$n1" "$n2"; do
  inside "$m" "echo $(base64 "$(dirname "$0")/knock.py" | tr -d '\n') | base64 -d > /tmp/knock.py"
done
vip=$("$cut" members "$env" | awk '$1 == "n1" { print $3 }')
inside "$n1" "nohup python3 /tmp/knock.py serve >/dev/null 2>&1 &"
sleep 1
inside "$n2" "nohup python3 /tmp/knock.py $vip leave 10 >/dev/null 2>&1 &"
sleep 1
nft_in "$n2" "table ip knock { chain out { type filter hook output priority -360; ip daddr $vip tcp dport 9999 tcp flags & syn == 0 drop; }; }"
inside "$n2" "nohup python3 /tmp/knock.py $vip 4 90 /tmp/half-open.json >/dev/null 2>&1 &"
sleep 4
inside "$n2" "nohup python3 /tmp/knock.py $vip 6 90 /tmp/opening.json >/dev/null 2>&1 &"
"$cut" capture "$env" --gap-ms 15000 >/tmp/cut-trial-first 2>&1 &
first=$!
sleep 4
nft_in "$n2" "delete table ip knock"
wait "$first" || bad "the cut failed" "$(cat /tmp/cut-trial-first)"
knocked "$n2" /tmp/half-open.json "connections half open when a hold begins are not lost"
knocked "$n2" /tmp/opening.json "nor are those opened while it does"
knocked "$n1" /tmp/left.json "nor the last words of those closed during it"
opening=$(awk '{ print $2; exit }' /tmp/cut-trial-first)
"$cut" fork "$opening" --name "$env-a" >/dev/null
knocked "$(machine "$env-a" n2)" /tmp/half-open.json "in a fork the half-open ones are not lost either"
knocked "$(machine "$env-a" n2)" /tmp/opening.json "nor are the others"
knocked "$(machine "$env-a" n1)" /tmp/left.json "nor the last words"
"$cut" destroy "$env-a" >/dev/null; "$cut" forget "$opening" >/dev/null

# Channel mode refuses to make unheld points. Corrupt a real journal label instead.
if [ "$via" = channel ]; then
  refused 'require a held capture' 'an unheld channel capture is refused' "$cut" capture "$env" --mode naive
  forged=$id
  point=$("$cut" inspect "$id" | jq -er '.points[0].point')
  vx point get "$point" --json | jq -r '.labels | .["cut-journal-00"]="broken" |
    to_entries[] | "--label", (.key+"="+.value)' | xargs vx point update "$point" >/dev/null
  refused "journal" "a corrupt point journal cannot be restored" "$cut" fork "$id" --name "$env-a"
else
# Points taken without a hold, and then passed off as a cut's.
forged=$("$cut" capture "$env" --mode naive | awk '{ print $2 }')
refused "without holding" "points taken without a hold are not forked unasked" \
  "$cut" fork "$forged" --name "$env-a"
for point in $(vx point list --json | jq -r --arg id "$forged" '.. | objects | select(.labels? | type == "object") | select(.labels["cut-id"] == $id) | .id'); do
  labels=$(vx point get "$point" --json | jq -r '.labels | .["cut-how"] = "cut" | to_entries[] | "--label \(.key)=\(.value)"')
  # shellcheck disable=SC2086
  vx point update "$point" $labels >/dev/null
done
refused "seal" "nor with a false label: the point seal has changed" \
  "$cut" fork "$forged" --name "$env-a"
fi
"$cut" ls | grep -q "environment $env-a" && bad "the refused fork is still there" || ok "and that fork is gone"
"$cut" forget "$forged" >/dev/null

sound "$env" "after all this the original's books are sound"
clean
echo "$passed passed, $failed failed (reached by $via)"
[ "$failed" = 0 ]
