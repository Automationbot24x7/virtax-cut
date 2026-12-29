"""Writes counters to an etcd cluster and remembers what was acknowledged.

One thread for each etcd member, each with one HTTP connection it keeps open. Thread i writes
1, 2, 3, ... to the key cut/w<i> and counts a write when etcd has answered it. So at any time,
for every key, the cluster must hold exactly the last acknowledged number, or the one being
written. A fork where etcd holds less has lost an acknowledged write; a fork where a connection
had to be opened again did not keep its connections. Connections opened and errors seen are
counted from a writer's first acknowledged write on, so that starting up beside a cluster that
is still electing its first leader counts as nothing.

The word "stop" in /run/w/ctl stops the writing after the write in flight; the state is in
/run/w/state.json, which is memory.
"""

import base64
import http.client
import json
import os
import threading
import time

ENDPOINTS = os.environ["ENDPOINTS"].split(",")
# To a program, the hold of a cut is a network that says nothing for a while, and a fork is held
# from its first member's start to its last member's addresses. A timeout shorter than that
# fires, as it would on any network that went quiet for as long. This is longer.
PATIENCE = 30
# Between writes, so that the writer leaves the processors to the machines being captured.
REST = 0.01
CTL = "/run/w/ctl"
STATE = "/run/w/state.json"

lock = threading.Lock()
writers = [
    {"key": f"cut/w{i}", "to": host, "acked": 0, "writing": 0, "reconnects": 0, "errors": []}
    for i, host in enumerate(ENDPOINTS, 1)
]
running = True


def b64(text):
    return base64.b64encode(text.encode()).decode()


def write(me):
    conn = None
    while True:
        with lock:
            active = running
            if active:
                me["writing"] = me["acked"] + 1
                number = me["writing"]
        if not active:
            time.sleep(0.02)
            continue
        body = json.dumps({"key": b64(me["key"]), "value": b64(str(number))})
        try:
            if conn is None:
                conn = http.client.HTTPConnection(me["to"], 2379, timeout=PATIENCE)
                conn.connect()
                with lock:
                    if me["acked"] > 0:
                        me["reconnects"] += 1
            conn.request("POST", "/v3/kv/put", body, {"Content-Type": "application/json"})
            answer = conn.getresponse()
            said = answer.read()
            if answer.status != 200:
                raise RuntimeError(f"{answer.status} {said[:120]!r}")
            with lock:
                me["acked"] = number
                me["writing"] = 0
            time.sleep(REST)
        except Exception as error:  # the cluster may not be up yet, or the connection broke
            with lock:
                if me["acked"] > 0:
                    me["errors"].append(f"{type(error).__name__}: {error}"[:160])
                    del me["errors"][:-5]
            try:
                conn.close()
            except Exception:
                pass
            conn = None
            time.sleep(0.2)


def main():
    global running
    for me in writers:
        threading.Thread(target=write, args=(me,), daemon=True).start()
    while True:
        try:
            with open(CTL) as f:
                active = f.read().strip() != "stop"
        except OSError:
            active = True
        with lock:
            running = active
            text = json.dumps({"running": running, "writers": writers})
        with open(STATE + ".tmp", "w") as f:
            f.write(text)
        os.replace(STATE + ".tmp", STATE)
        time.sleep(0.05)


main()
