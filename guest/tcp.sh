# Makes TCP in a machine quick to speak again after a hold, and patient enough to outlast one.
#
# What a hold swallows, TCP sends again, waiting twice as long before every try, up to two minutes.
# Try once a second at least, so that a connection is back soon after it is let go. And since the
# kernel gives a connection up after so many tries, not after so long, every such number goes up:
# for an open connection, for one its program has closed with bytes still to send (its last words
# would be lost 2 s into a hold), and for one being opened. The answer to a new connection does not
# follow the cap in this kernel (6.18): it waits twice as long every time, so 7 tries of it are four
# minutes, as 255 of the others are.
#
# The numbers go first, so that there is no moment with short waits and few tries. A kernel older
# than 6.15 has no cap to set, and is left as it is: so many tries without it would be hours.
#
# A connection takes the cap from the socket it was accepted on, and that one had it when it was
# made: so this runs before a member's program does.
if [ -e /proc/sys/net/ipv4/tcp_rto_max_ms ]; then
  for set in tcp_retries2=255 tcp_orphan_retries=255 tcp_syn_retries=127 tcp_synack_retries=7 \
    tcp_rto_max_ms=1000; do
    echo "${set#*=}" 2>/dev/null > "/proc/sys/net/ipv4/${set%=*}" || true
  done
fi
