#!/bin/sh
# What cut promises when things go wrong, tried on a real cluster.
#
#   tests/cluster.sh [service|exec]
#
# Brings up a small ledger, breaks things on purpose and checks what is left. Needs a cluster with
# room for six small machines, vx, jq, and vx-cut (or VX_CUT set to it).
set -u
via=${1:-service}
cut=${VX_CUT:-vx-cut}
env=trial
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
unfinished() { "$cut" ls | awk '/not finished/ { print substr($2, 1, length($2) - 1) }'; }
clean() {
  for e in "$env-a" "$env-b" "$env"; do "$cut" destroy "$e" >/dev/null 2>&1; done
  for c in $(cuts "$env") $(cuts "$env-a"); do "$cut" forget "$c" >/dev/null 2>&1; done
}

clean
"$cut" ledger up --name "$env" --nodes 2 --via "$via" || exit 1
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
# Meanwhile a member tries the other's real address, past the virtual one.
n1=$("$cut" members "$env" | awk '$1 == "n1" { print $2 }')
real=$("$cut" members "$env" | awk '$1 == "n2" { print $4 }')
refused "not permitted" "a held member cannot go round the hold by a real address" \
  vx machine exec "$n1" --no-terminal -- python3 -c \
  "import socket; socket.socket(socket.AF_INET, socket.SOCK_DGRAM).sendto(b'x', ('$real', 9))"
if wait "$first"; then ok "and the first is not disturbed"; else bad "the first cut failed" "$(cat /tmp/cut-trial-first)"; fi
both=$(awk '{ print $2; exit }' /tmp/cut-trial-first)
"$cut" fork "$both" --name "$env-a" >/dev/null && sleep 2
sound "$env-a" "its fork is sound"
"$cut" destroy "$env-a" >/dev/null; "$cut" forget "$both" >/dev/null

# Points taken without a hold, and then passed off as a cut's.
forged=$("$cut" capture "$env" --mode naive | awk '{ print $2 }')
refused "without holding" "points taken without a hold are not forked unasked" \
  "$cut" fork "$forged" --name "$env-a"
for point in $(vx point list --json | jq -r --arg id "$forged" '.. | objects | select(.labels? | type == "object") | select(.labels["cut-id"] == $id) | .id'); do
  labels=$(vx point get "$point" --json | jq -r '.labels | .["cut-how"] = "cut" | to_entries[] | "--label \(.key)=\(.value)"')
  # shellcheck disable=SC2086
  vx point update "$point" $labels >/dev/null
done
refused "woke without the hold" "nor with a false label: they are found out when they wake" \
  "$cut" fork "$forged" --name "$env-a"
"$cut" ls | grep -q "environment $env-a" && bad "the refused fork is still there" || ok "and that fork is gone"
"$cut" forget "$forged" >/dev/null

sound "$env" "after all this the original's books are sound"
clean
echo "$passed passed, $failed failed (reached by $via)"
[ "$failed" = 0 ]
