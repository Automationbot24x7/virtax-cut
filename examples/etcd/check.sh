#!/bin/sh
# Says whether a fork of the etcd environment is a sound etcd cluster.
#
#   check.sh FORK        ends with 0 when it is, and prints what it found as one line of JSON
#
# Sound ("ok") means: every write etcd acknowledged before the capture is in the fork, the fork
# holds no write the writer never sent, all three members answer and agree on one leader and
# one raft term. That is what a set of points that are not one moment breaks.
#
# Seamless means, on top of that: the fork is in the raft term the original is in, so it never
# elected a leader again; the writer still has every connection it had; and no request failed
# or is still waiting. That holds as long as the fork was held for less time than the timeouts
# of the programs in it, which on a slow server it may not be.
#
# Needs vx, vx-cut (or VX_CUT set to it) and jq.
set -u
fork=$1
parent=${CUT_PARENT:-etcd}
cut=${VX_CUT:-vx-cut}
etcdctl=/usr/local/bin/etcdctl

machine() { "$cut" members "$1" | awk -v name="$2" '$1 == name { print $2 }'; }
term() {
  vx machine exec "$(machine "$1" n1)" --no-terminal -- "$etcdctl" --command-timeout=8s \
    endpoint status --cluster -w json 2>/dev/null
}

w=$(machine "$fork" w)
n1=$(machine "$fork" n1)

# Stop the writer, and give the writes in flight time to be answered.
vx machine exec "$w" --no-terminal -- sh -c 'echo stop > /run/w/ctl' >/dev/null
state='{}'
for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30; do
  state=$(vx machine exec "$w" --no-terminal -- cat /run/w/state.json 2>/dev/null)
  [ "$(printf '%s' "$state" | jq '[.writers[] | select(.writing != 0)] | length' 2>/dev/null)" = 0 ] && break
  sleep 0.5
done

lost=0 ahead=0 writes=0
for key in $(printf '%s' "$state" | jq -r '.writers[].key'); do
  acked=$(printf '%s' "$state" | jq --arg key "$key" '.writers[] | select(.key == $key) | .acked')
  # A read through the fork's own cluster: it needs a leader and a majority to answer.
  has=$(vx machine exec "$n1" --no-terminal -- "$etcdctl" --command-timeout=8s get "$key" --print-value-only 2>/dev/null | tr -d '\r\n ')
  case $has in '' | *[!0-9]*) has=-1 ;; esac
  # A write still on its way may have landed already: that one the cluster may hold.
  sent=$(printf '%s' "$state" | jq --arg key "$key" '.writers[] | select(.key == $key) | [.acked, .writing] | max')
  writes=$((writes + acked))
  [ "$has" -lt "$acked" ] && lost=$((lost + acked - has))
  [ "$has" -gt "$sent" ] && ahead=$((ahead + has - sent))
done

# What the original's writer has been through is in the fork's writer too, since the fork is a
# copy of it. Only what the fork added counts against the fork.
before=$(vx machine exec "$(machine "$parent" w)" --no-terminal -- cat /run/w/state.json 2>/dev/null \
  | jq -c '{reconnects: ([.writers[].reconnects] | add), errors: ([.writers[].errors[]] | length)}' 2>/dev/null)
[ -n "$before" ] || before='{"reconnects":0,"errors":0}'

status=$(term "$fork")
members=$(printf '%s' "$status" | jq 'length' 2>/dev/null || echo 0)
leaders=$(printf '%s' "$status" | jq '[.[] | select(.Status.leader == .Status.header.member_id)] | length' 2>/dev/null || echo 0)
terms=$(printf '%s' "$status" | jq -c '[.[].Status.raftTerm] | unique' 2>/dev/null || echo '[]')
parent_terms=$(term "$parent" | jq -c '[.[].Status.raftTerm] | unique' 2>/dev/null || echo '[]')

# A cluster that did not answer has no members, no leader and no term.
[ -n "$members" ] || members=0
[ -n "$leaders" ] || leaders=0
[ -n "$terms" ] || terms='[]'
[ -n "$parent_terms" ] || parent_terms='[]'

verdict=$(printf '%s' "$state" | jq -c \
  --argjson lost "$lost" --argjson ahead "$ahead" --argjson writes "$writes" \
  --argjson members "${members:-0}" --argjson leaders "${leaders:-0}" \
  --argjson terms "$terms" --argjson parent_terms "$parent_terms" --argjson before "$before" '{
    writes: $writes, lost: $lost, ahead: $ahead,
    stuck: ([.writers[] | select(.writing != 0)] | length),
    reconnects: ([([.writers[].reconnects] | add) - $before.reconnects, 0] | max),
    errors: ([([.writers[].errors[]] | length) - $before.errors, 0] | max),
    original: $before,
    said: ([.writers[].errors[]] | unique | .[:3]),
    members: $members, leaders: $leaders, terms: $terms, parent_terms: $parent_terms
  } | .ok = (.lost == 0 and .ahead == 0 and .members == 3 and .leaders == 1
             and (.terms | length) == 1)
    | .seamless = (.ok and .terms == .parent_terms and .stuck == 0 and .reconnects == 0
                   and .errors == 0)')
if [ -z "$verdict" ]; then
  # Say why on the way out: the writer's machine may have ended, or not be answering.
  vx machine exec "$w" --no-terminal -- cat /run/w/state.json 2>&1 | tail -n 2 >&2
  verdict='{"ok":false,"why":"the writer gave no state"}'
fi
printf '%s\n' "$verdict"
printf '%s' "$verdict" | jq -e '.ok' >/dev/null
