"""A ledger node: the workload that shows whether a cut is consistent.

Every node holds a balance and keeps one TCP connection open to every other
node. On each connection it sends transfers: it takes the amount off its own
balance, then tells the peer, which adds it to its own and acknowledges. Money
only ever moves, so once the transfers in flight have landed the balances of
all nodes add up to what they started with, and each sender's total equals its
receiver's. A capture that tears the environment breaks that sum.

A node never reconnects: a connection that breaks is itself a finding.
"""
import json
import os
import random
import socket
import threading
import time

ME = int(os.environ["NODE"])
NODES = int(os.environ["NODES"])
PREFIX = os.environ.get("VPREFIX", "10.200.0.")
PORT = 7000
START = 1_000_000
CTL = "/cut/ctl"
# A bug to go looking for: while this file is there, the node adds one more than it was sent.
FAULT = "/cut/fault"
faulty = False
# In memory, not on the disk: the state is written many times a second, and a disk that is
# written that often grows a layer of the pool with every write.
STATE = "/cut/run/state.json"
PROBE = "/cut/run/probe"

lock = threading.Lock()
last = {}
state = {
    "node": ME,
    "control": "",
    "balance": START,
    "out": {},  # peer -> {"n", "total", "acked"}: what this node sent
    "in": {},  # peer -> {"n", "total"}: what this node received
    "errors": [],
    "accepted": 0,
    "connected": 0,
    "probe": {"id": "", "links": {}},
}
rnd = random.SystemRandom()


def fail(what):
    with lock:
        if len(state["errors"]) < 8:
            state["errors"].append(what[:160])


def control():
    try:
        with open(CTL) as f:
            return f.read().strip()
    except OSError:
        return ""


def dump():
    global faulty
    while True:
        faulty = os.path.exists(FAULT)
        try:
            with open(PROBE) as f:
                mark = f.read().strip()
        except OSError:
            mark = ""
        command = control()
        with lock:
            # A published stop receipt and the last admitted debit share
            # this lock. Already admitted sends still have to settle.
            state["control"] = command
            if mark and mark != state["probe"]["id"]:
                state["probe"] = {"id": mark, "links": {}}
                last.clear()
            text = json.dumps(state)
        try:
            with open(STATE + ".tmp", "w") as f:
                f.write(text)
            os.replace(STATE + ".tmp", STATE)
        except OSError:
            pass
        time.sleep(0.05)


def lines(conn):
    buf = b""
    while True:
        data = conn.recv(65536)
        if not data:
            raise ConnectionError("closed by the peer")
        buf += data
        while b"\n" in buf:
            line, buf = buf.split(b"\n", 1)
            yield line


def receive(conn):
    """One incoming connection: add each transfer to the balance and acknowledge it."""
    peer = "?"
    try:
        feed = lines(conn)
        peer = next(feed).decode()
        with lock:
            state["accepted"] += 1
            mine = state["in"].setdefault(peer, {"n": 0, "total": 0})
        for line in feed:
            seq, amount = (int(x) for x in line.split())
            with lock:
                if seq != mine["n"] + 1:
                    state["errors"].append(f"from {peer}: had {mine['n']}, got {seq}")
                mine["n"] = seq
                mine["total"] += amount
                state["balance"] += amount + (1 if faulty else 0)
            conn.sendall(b"%d\n" % seq)
    except Exception as e:  # a torn stream, a reset, a parse error: all findings
        fail(f"in from {peer}: {e!r}")


def acks(conn, peer, mine):
    try:
        for line in lines(conn):
            with lock:
                mine["acked"] = int(line)
                if state["probe"]["id"]:
                    # A guest clock may be stepped when carried or resumed. Keep
                    # both readings and record any backwards real-time adjustment.
                    now = time.time_ns(), time.monotonic_ns()
                    prior = last.get(peer)
                    if prior is not None:
                        sample = state["probe"]["links"].setdefault(peer, {
                            "samples": 0, "wall_us": 0, "mono_us": 0, "backsteps": 0
                        })
                        wall, mono = now[0] - prior[0], now[1] - prior[1]
                        sample["samples"] += 1
                        sample["wall_us"] = max(sample["wall_us"], (wall + 999) // 1000)
                        sample["mono_us"] = max(sample["mono_us"], (mono + 999) // 1000)
                        sample["backsteps"] += int(wall < 0)
                    last[peer] = now
    except Exception as e:
        fail(f"acks from {peer}: {e!r}")


def send(peer):
    """One outgoing connection: take each transfer off the balance, then tell the peer."""
    while True:
        try:
            # With no limit of its own: a try given up during a hold can still arrive after it, and
            # the peer would take it for a connection that broke.
            conn = socket.create_connection((PREFIX + peer, PORT))
            conn.sendall(b"%d\n" % ME)
            break
        except OSError:
            time.sleep(0.2)
    with lock:
        state["connected"] += 1
        mine = state["out"].setdefault(peer, {"n": 0, "total": 0, "acked": 0})
    threading.Thread(target=acks, args=(conn, peer, mine), daemon=True).start()
    while True:
        amount = rnd.randint(1, 1000)
        with lock:
            sending = state["control"] == "run"
            if sending:
                mine["n"] += 1
                mine["total"] += amount
                state["balance"] -= amount
                seq = mine["n"]
        if not sending:
            time.sleep(0.02)
            continue
        try:
            conn.sendall(b"%d %d\n" % (seq, amount))
        except Exception as e:
            fail(f"out to {peer}: {e!r}")
            return
        time.sleep(0.004)


def main():
    threading.Thread(target=dump, daemon=True).start()
    server = socket.socket()
    server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    server.bind(("0.0.0.0", PORT))
    server.listen(16)
    for peer in range(1, NODES + 1):
        if peer != ME:
            threading.Thread(target=send, args=(str(peer),), daemon=True).start()
    while True:
        conn, _ = server.accept()
        threading.Thread(target=receive, args=(conn,), daemon=True).start()


main()
