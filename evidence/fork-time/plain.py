"""How long a fork takes to answer when nothing of cut is in it: vx alone, one machine and three at once."""
import json, re, subprocess, sys, time
from concurrent.futures import ThreadPoolExecutor
def vx(*a, check=True):
    r = subprocess.run(['vx', *a], capture_output=True, text=True)
    if check and r.returncode: raise SystemExit(f'vx {" ".join(a)}: {r.stderr.strip()}')
    return r.stdout
def find(x, prefix):
    if isinstance(x, dict):
        for v in x.values(): yield from find(v, prefix)
    elif isinstance(x, list):
        for v in x: yield from find(v, prefix)
    elif isinstance(x, str) and re.fullmatch(prefix + r'[a-z]*_?[0-9a-f]{20}', x): yield x
def new(prefix, *a):
    text = vx(*a, '--json')
    ids = list(find(json.loads(text), prefix))
    if not ids: raise SystemExit(f'no {prefix} in {text[:400]}')
    if prefix == 'dsk_': vx('disk', 'wait', ids[0])
    if a[1] == 'capture': vx('point', 'wait', ids[0])
    return ids[0]
base = next(l.split()[0] for l in vx('disk', 'list').splitlines() if 'cut-ledger-base' in l)
machines, nets, points = [], [], []
def start(n):
    d = new('dsk_', 'disk', 'copy', base); net = new('net_', 'network', 'create', '--name', f'plain-{n}'); nets.append(net)
    m = new('mch_', 'machine', 'create', d, 'sleep', '100000', '--memory', '256M', '--net', f'eth0={net}', '--name', f'plain-{n}', '--wait'); machines.append(m)
    return m, net
def answers(m, since):
    while subprocess.run(['vx', 'machine', 'exec', m, '--no-terminal', '--', 'true'], capture_output=True).returncode: time.sleep(0.05)
    return time.time() - since
def fork(p):
    point, disk, net = p; t = time.time()
    m = new('mch_', 'machine', 'create', disk, '--point', point, '--net', f'eth0={net}', '--name', 'plain-fork', '--wait'); machines.append(m)
    arrived = time.time() - t
    return m, round(arrived, 2), round(answers(m, t), 2)
def gone(m):
    vx('machine', 'stop', m, '--force', '--wait', check=False); vx('machine', 'remove', m, '--disks', 'all', check=False)
out = {'one': [], 'three': []}
try:
    originals = [start(n) for n in range(3)]
    time.sleep(5)
    for round_ in range(5):
        for kind, some in (('one', originals[:1]), ('three', originals)):
            ps = []
            for m, net in some:
                p = new('p', 'machine', 'capture', m); points.append(p)
                if round_ == 0 and kind == 'one': print(vx('point', 'get', p, '--json')[:1500])
                ps.append((p, new('dsk_', 'disk', 'copy', next(find(json.loads(vx('point', 'get', p, '--json')), 'dsk_'))), net))
            with ThreadPoolExecutor(3) as pool: got = list(pool.map(fork, ps))
            out[kind].append([g[1:] for g in got]); print(kind, out[kind][-1], flush=True)
            for g in got: gone(g[0]); machines.remove(g[0])
            for p in ps: vx('point', 'remove', p[0], check=False)
finally:
    for m in list(machines): gone(m)
    for n in nets: vx('network', 'remove', n, check=False)
    json.dump(out, open(sys.argv[1], 'w'))
