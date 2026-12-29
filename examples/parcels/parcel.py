#!/usr/bin/env python3
"""A pair of UDP applications. One sendto per number. No replies or retries."""
import hashlib
import json
import os
from pathlib import Path
import socket
import struct
import sys
import time

PORT = 32001
ROOT = Path('/tmp')
LOG = ROOT / 'parcels.jsonl'


def packet(seed, i, version):
    # Two maximum-size inner IP packets, then unique UDP lengths for
    # the single-omission experiment. Each packet carries its own number.
    size = {1: 1252, 2: 1232}.get(i, 64 + i)
    head = struct.pack('!4sIB', b'CUT1', i, version)
    return head + hashlib.shake_256(seed.encode() + head).digest(size - len(head))


def record(data, ip):
    magic, seq, version = struct.unpack('!4sIB', data[:9])
    row = dict(i=seq, version=version, magic=magic.hex(), size=len(data), ip=ip,
               sha256=hashlib.sha256(data).hexdigest())
    with LOG.open('a', encoding='ascii') as f:
        print(json.dumps(row), file=f)


def send(first, last, seed, mixed):
    sockets = {4: socket.socket(socket.AF_INET, socket.SOCK_DGRAM)}
    if mixed:
        sockets[6] = socket.socket(socket.AF_INET6, socket.SOCK_DGRAM)
    for i in range(first, last + 1):
        version = 6 if mixed and i % 2 == 0 else 4
        target = '10.200.0.2' if version == 4 else 'fdca:7554::ac8:2'
        data = packet(seed, i, version)
        n = sockets[version].sendto(data, (target, PORT))
        if n != len(data):
            raise OSError('short datagram')
        record(data, target)
    print(first, last, 'sent once')


def listen():
    # One socket and one receive queue, including IPv4-mapped addresses.
    s = socket.socket(socket.AF_INET6, socket.SOCK_DGRAM)
    s.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 0)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1 << 20)
    s.bind(('::', PORT))
    (ROOT / 'listening').touch()
    while True:
        body, who = s.recvfrom(2048)
        record(body, who[0])


def snapshot():
    v4 = [s.split()[1:] for s in Path('/proc/net/snmp').read_text().splitlines() if s.startswith('Udp:')]
    counters = {'Udp' + k: int(v) for k, v in zip(*v4)}
    for line in Path('/proc/net/snmp6').read_text().splitlines():
        if line.startswith('Udp6'):
            k, v = line.split()
            counters[k] = int(v)
    rows = [json.loads(line) for line in LOG.read_text().splitlines()] if LOG.exists() else []
    print(json.dumps(dict(rows=rows, udp=counters,
                          generation=Path('/sys/kernel/virtax/restored').read_text().strip())))


if __name__ == '__main__':
    if sys.argv[1] == 'listen':
        listen()
    elif sys.argv[1] == 'send':
        send(int(sys.argv[2]), int(sys.argv[3]), sys.argv[4], sys.argv[5] == 'mixed')
    elif sys.argv[1] == 'show':
        snapshot()
    elif sys.argv[1] == 'wait':
        n = int(sys.argv[2])
        for _ in range(200):
            if LOG.exists() and len(LOG.read_text().splitlines()) >= n:
                break
            time.sleep(0.025)
        else:
            sys.exit('receiver did not log expected datagrams')
        snapshot()
    else:
        sys.exit('unknown command')
