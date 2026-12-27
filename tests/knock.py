"""Opens connections all the time while something happens to the network, and says how each ended.

    knock.py serve                       answers whoever connects, for good
    knock.py ADDRESS SECONDS WAIT FILE   opens one every 10 ms for SECONDS, gives them WAIT s to be
                                         answered, and writes what became of them to FILE
"""
import collections
import json
import os
import socket
import sys
import threading
import time

PORT = 9999


def answer(conn):
    try:
        while data := conn.recv(64):
            conn.sendall(data)
    except OSError:
        pass


def serve():
    server = socket.socket()
    server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    server.bind(("0.0.0.0", PORT))
    server.listen(4096)
    while True:
        threading.Thread(target=answer, args=(server.accept()[0],), daemon=True).start()


def knock(address, seconds, wait, file):
    ends, lock = [], threading.Lock()

    def one():
        stage = "opening"
        try:
            conn = socket.socket()
            conn.connect((address, PORT))
            stage = "open"
            conn.sendall(b"hello")
            end = "answered" if conn.recv(64) == b"hello" else "closed"
        except OSError as e:
            end = f"{stage}: {type(e).__name__}"
        with lock:
            ends.append(end)

    opened, until = 0, time.monotonic() + seconds
    while time.monotonic() < until:
        threading.Thread(target=one, daemon=True).start()
        opened += 1
        time.sleep(0.01)
    until = time.monotonic() + wait
    while len(ends) < opened and time.monotonic() < until:
        time.sleep(0.1)
    with lock:
        said = dict(collections.Counter(ends), opened=opened)
    said["ok"] = said.get("answered", 0) == opened
    with open(file + ".tmp", "w") as f:
        json.dump(said, f)
    os.replace(file + ".tmp", file)


if sys.argv[1] == "serve":
    serve()
else:
    knock(sys.argv[1], float(sys.argv[2]), float(sys.argv[3]), sys.argv[4])
