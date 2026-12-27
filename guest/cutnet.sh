#!/bin/sh
# The address layer of one member of a cut environment.
#
# Every member has a virtual address that never changes, on the loopback device.
# Programs talk to each other's virtual addresses. On the way out, a packet's
# addresses are rewritten to the real ones virtax gave the machines; on the way
# in they are rewritten back. The rewrite keeps no state, so a connection that
# was open when the machine was captured carries on in a fork whose real
# addresses are all different: only the two maps below change.
#
# usage: cutnet.sh VIRTUAL_NET VIRTUAL_SELF REAL_SELF "V1=R1 V2=R2 ..." HOLDER
set -e
VNET=$1; VSELF=$2; RSELF=$3; PEERS=$4; HOLDER=$5

command -v nft >/dev/null 2>&1 || apk add --no-cache nftables >/dev/null 2>&1 \
  || { echo "cutnet: this image has no nft, and it could not be installed" >&2; exit 3; }

# Nothing leaves for another member until the caller lets go, which it does once
# every member has its new maps. A member let go earlier would send to a peer that
# does not yet know its new address, and that peer would answer with a reset.
# The empty chain says whose hold it is; it is the caller's from now on.
#
# A held packet is not dropped on its way out. The kernel tells the sender of a packet that is, and
# takes a connection it could not answer for as lost: one that was just being opened would be gone a
# second into a hold. The packet is sent to an address of this machine where nothing takes it.
SINK=127.99.117.116
HELD="ip daddr $VNET ip daddr set $SINK notrack"
for p in $PEERS; do HELD="$HELD
    ip daddr ${p##*=} ip daddr set $SINK notrack"; done
nft -f - <<EOF
table ip cutsink {}
delete table ip cutsink
table ip cutsink {
  chain in {
    type filter hook prerouting priority -400; policy accept;
    ip daddr $SINK drop
  }
}
table ip cuthold {}
delete table ip cuthold
table ip cuthold {
  chain by_$HOLDER {
  }
  chain out {
    type route hook output priority -350; policy accept;
    oifname "lo" accept
    $HELD
  }
}
EOF

# What a hold swallows, TCP sends again, waiting twice as long before every try, up to two minutes.
# Try once a second at least, so that a connection is back soon after it is let go; and since a
# connection is given up after so many tries, allow the most tries there are: 255 for an open one,
# 127 for one being opened. The answer to a new one is not sent once a second but still waits twice
# as long every time, and 7 tries of it are four minutes too. A kernel older than 6.15 cannot be told
# the first, and is then not told the others: it would be hours.
if [ -e /proc/sys/net/ipv4/tcp_rto_max_ms ]; then
  echo 255 > /proc/sys/net/ipv4/tcp_retries2 2>/dev/null || true
  echo 127 > /proc/sys/net/ipv4/tcp_syn_retries 2>/dev/null || true
  echo 7 > /proc/sys/net/ipv4/tcp_synack_retries 2>/dev/null || true
  echo 1000 > /proc/sys/net/ipv4/tcp_rto_max_ms 2>/dev/null || true
fi

# A machine started from a point is given its new address a moment after it
# starts. Wait for it, or the route below would be set against the old one.
n=0
until ip -4 -o addr show | grep -q " $RSELF/" && [ -n "$(ip -4 route show default)" ]; do
  n=$((n + 1)); [ "$n" -gt 100 ] && { echo "cutnet: $RSELF never arrived on this machine" >&2; exit 4; }
  sleep 0.05
done
GW=$(ip -4 route show default | awk '{print $3; exit}')
DEV=$(ip -4 route show default | awk '{for (i = 1; i < NF; i++) if ($i == "dev") {print $(i + 1); exit}}')
ip addr add "$VSELF/32" dev lo 2>/dev/null || true
ip route replace "$VNET" via "$GW" dev "$DEV" onlink src "$VSELF"

V2R=""; R2V=""
for p in $PEERS; do
  v=${p%%=*}; r=${p##*=}
  V2R="$V2R${V2R:+, }$v : $r"; R2V="$R2V${R2V:+, }$r : $v"
done
OUT=""; IN=""
if [ -n "$V2R" ]; then OUT="elements = { $V2R }"; IN="elements = { $R2V }"; fi

# One transaction: the old maps go and the new ones arrive together, so no
# packet is ever rewritten with half of each.
nft -f - <<EOF
table ip cut {}
delete table ip cut
table ip cut {
  map v2r { type ipv4_addr : ipv4_addr; $OUT }
  map r2v { type ipv4_addr : ipv4_addr; $IN }
  chain out { type filter hook output priority raw; policy accept;
    ip daddr set ip daddr map @v2r ip saddr set $RSELF notrack
  }
  chain in { type filter hook prerouting priority raw; policy accept;
    ip saddr set ip saddr map @r2v ip daddr set $VSELF notrack
  }
}
EOF
