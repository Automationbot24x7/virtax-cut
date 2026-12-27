"""Opens connections all the time while something happens to the network, and says how each ended.

    knock.py serve                       answers whoever connects, for good, and writes to
                                         /tmp/left.json how those that said they would leave did
    knock.py ADDRESS SECONDS WAIT FILE   opens one every 10 ms for SECONDS, gives them WAIT s to be
                                         answered, and writes what became of them to FILE
    knock.py ADDRESS leave SECONDS       opens 50, and after SECONDS says its last words on each
                                         and closes it at once
"""
import collections
import json
import os
import socket
import sys
import threading
import time

PORT = 9999
LEAVING, LAST = b"leaving", b"last words"
left, left_lock = collections.Counter(), threading.Lock()


def write(file, what):
    with open(file + ".tmp", "w") as f:
        json.dump(what, f)
    os.replace(file + ".tmp", file)


def answer(conn):
    heard = b""
    try:
        while data := conn.recv(64):
            heard = (heard + data)[:64]
            conn.sendall(data)
        end = "heard to the end" if heard.endswith(LAST) else "cut short"
    except OSError as e:
        end = type(e).__name__
    # The answer to the last words may find nobody there: what counts is that they were heard.
    if heard.startswith(LEAVING):
        with left_lock:
            left["heard to the end" if heard.endswith(LAST) else end] += 1
            write("/tmp/left.json", dict(left, ok=left == {"heard to the end": 50}))


def serve():
    server = socket.socket()
    server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    server.bind(("0.0.0.0", PORT))
    server.listen(4096)
    while True:
        threading.Thread(target=answer, args=(server.accept()[0],), daemon=True).start()


def leave(address, seconds):
    conns = [socket.create_connection((address, PORT)) for _ in range(50)]
    for conn in conns:
        conn.sendall(LEAVING)
        conn.recv(64)
    time.sleep(seconds)
    for conn in conns:
        conn.sendall(LAST)
        conn.close()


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
    write(file, said)


if sys.argv[1] == "serve":
    serve()
elif sys.argv[2] == "leave":
    leave(sys.argv[1], float(sys.argv[3]))
else:
    knock(sys.argv[1], float(sys.argv[2]), float(sys.argv[3]), sys.argv[4])
