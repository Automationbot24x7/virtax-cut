#!/usr/bin/env python3
"""Run a real UDP cut, two simultaneous twins and one predicted omission.

Every branch starts from the same pair of point IDs. There is no controller
payload replay. Traffic shaping uses only nftables in these disposable guests.
The single omission happens *after* TUN injection, outside the packet journal.
"""
import argparse
import json
import os
from pathlib import Path
import re
import secrets
import shlex
import shutil
import subprocess
import sys
import time

HERE = Path(__file__).resolve()
ROOT = HERE.parents[1]
CUT = shutil.which(os.environ.get('VX_CUT', 'vx-cut'))
NFT = 's=/virtax/services/cut; $s/lib/ld-musl-*.so.1 --library-path $s/lib:$s/usr/lib $s/usr/sbin/nft'
# Let the real UDP send succeed but drop on receiving eth0, before the
# peer can inject the inner packet. The other direction loses ACKs.
BLACKHOLE = ('table inet test_loss { chain input { type filter hook input priority -380; '
             'policy accept; iifname "eth0" udp dport 42066 counter drop; }; }')


def command(*argv, env=None, timeout=150):
    out = subprocess.run(argv, text=True, stdout=subprocess.PIPE, check=True, timeout=timeout, env=env)
    return out.stdout.strip()


def machines(env):
    rows = command(CUT, 'members', env).splitlines()
    ids = {row.split()[0]: row.split()[1] for row in rows}
    if set(ids) != {'sender', 'receiver'}:
        raise ValueError(f'unexpected members: {rows}')
    return ids


def guest(machine, *args):
    return command('vx', 'machine', 'exec', machine, '--no-terminal', '--', *map(str,args))


def nft(machine, statement):
    return guest(machine, 'sh', '-ec', NFT + ' ' + shlex.quote(statement))


def app(machine, *args):
    return guest(machine, 'python', '/tmp/parcel.py', *args)


def send(ids, start, end, seed, mode):
    print(app(ids['sender'], 'send', start, end, seed, mode), file=sys.stderr, flush=True)


def read(ids, expected=0):
    rows = {}
    for label in ('receiver','sender'):
        args = ('wait',expected) if label == 'receiver' and expected else ('show',)
        rows[label] = json.loads(app(ids[label], *args))
    return rows


def relay_stats(env, *, tail=None, pending=None):
    for _ in range(50):
        status = json.loads(command(CUT,'stats',env))
        item = next(s for s in status if s['member']=='sender')['relay']
        if (tail is None or item['queued']==tail) and (pending is None or item['pending']==pending):
            return status
        time.sleep(0.05)
    raise RuntimeError(f'unexpected relay state: {status}')


def resume(ids, drop):
    if drop:
        nft(ids['receiver'], 'table inet test_omit { chain input { type filter hook input priority -380; '
            'policy accept; iifname "cut0" udp dport 32001 udp length ' +
            str(72 + drop) + ' counter drop; }; }')
    for m in ids.values():
        nft(m, 'delete table inet test_loss')


def save(path, value):
    path.write_text(json.dumps(value,indent=2,sort_keys=True)+'\n', encoding='utf-8')


def hook(env):
    ids = machines(env)
    folder = Path(os.environ['PARCEL_RECORD'])
    seed = os.environ['PARCEL_SEED']
    phase = os.environ['CUT_PHASE']
    if phase == 'held':
        send(ids,17,24,seed,'mixed')
        data = relay_stats(env,tail=0,pending=20)
    elif phase == 'tail':
        send(ids,25,32,seed,'mixed')
        data = relay_stats(env,tail=8,pending=28)
    elif phase == 'restore':
        data = relay_stats(env,tail=8,pending=28)
        resume(ids,int(os.environ['PARCEL_DROP']))
    else:
        raise ValueError(phase)
    if not all(p['held'] for p in data):
        raise RuntimeError('link was not held')
    save(folder / f'{env}-{phase}.json',dict(id=os.environ['CUT_ID'],status=data))


def up(name, folder):
    spec = folder/'demo.toml'
    text = [f'name = "{name}"']
    # Config is generated in an otherwise empty output directory, with the
    # identical guest code alongside it. No host paths stored in evidence.
    shutil.copyfile(ROOT/'examples/parcels/parcel.py',folder/'parcel.py')
    for role in ('sender','receiver'):
        cmd = 'exec sleep 3600' if role=='sender' else (
            'while [ ! -f /tmp/parcel.py ]; do sleep 0.05; done; exec python -u /tmp/parcel.py listen')
        text.extend(['[[member]]', f'name = "{role}"', 'image = "docker.io/library/python:3.12-alpine"',
                     'memory_mib = 128', f'command = {json.dumps(["sh","-c",cmd])}',
                     'files = { "/tmp/parcel.py" = "parcel.py" }'])
    spec.write_text('\n'.join(text)+'\n')
    print(command(CUT, 'up', spec, '--via', 'channel'),flush=True)


def record(env, branch, folder, expected, drop=0):
    ids = machines(env)
    # After the queue drains, wait a little more, so delayed duplicates
    # count against this run as well.
    status = relay_stats(env,pending=0)
    time.sleep(0.25)
    data = read(ids,expected)
    data.update(status=status, name=env, ids=ids)
    if drop:
        data['omission_filter'] = nft(ids['receiver'],'list table inet test_omit')
    data['isolation'] = {k:nft(m,'list table inet cutpeer') for k,m in ids.items()}
    save(folder/f'{branch}.json',data)
    print(branch,' '.join(str(row['i']) for row in data['receiver']['rows']),flush=True)


def run(folder):
    folder.mkdir(parents=True,exist_ok=False)
    name = 'udp-' + secrets.token_hex(5)
    seed = secrets.token_hex(16)
    ctx = dict(os.environ,PARCEL_RECORD=str(folder),PARCEL_SEED=seed)
    save(folder / 'input.json',dict(source=name,seed=seed))
    print('seed', seed, flush=True)
    active = []
    cut = None
    try:
        up(name,folder)
        active.append(name)
        ids = machines(name)
        guest(ids['receiver'],'sh','-ec','for n in $(seq 1 100); do [ ! -e /tmp/listening ] || exit 0; sleep 0.05; done; exit 1')
        save(folder/'initial.json',dict(**read(ids),status=relay_stats(name,pending=0)))
        send(ids,1,4,seed,'mixed')
        prefix = read(ids,4)
        prefix['status'] = relay_stats(name,pending=0)
        save(folder/'prefix.json',prefix)

        nft(ids['sender'], BLACKHOLE)
        send(ids,5,8,seed,'mixed')
        read(ids,8)
        nft(ids['receiver'], BLACKHOLE)
        send(ids,9,16,seed,'mixed')
        time.sleep(0.3)
        blocked = dict(**read(ids),status=relay_stats(name,pending=12))
        blocked['filters'] = {k:nft(m,'list table inet test_loss') for k,m in ids.items()}
        save(folder/'partition.json',blocked)

        result = command(CUT,'capture',name,'--while-held',HERE,'--after-fence',HERE,env=ctx)
        print(result, flush=True)
        cut = re.search(r'^cut ([a-f0-9]{32}) ',result,re.MULTILINE).group(1)
        witness = json.loads(command(CUT,'inspect',cut))
        save(folder/'cut.json',witness)
        labels = {p['point']:json.loads(command('vx','point','get',p['point'],'--json'))['labels']
                  for p in witness['points']}
        save(folder/'labels.json',labels)
        link = next(x for x in witness['links'] if x['from']=='10.200.0.1')
        if [link[k] for k in ('trimmed','received','transmitted','issued')] != [4,8,16,24]:
            raise RuntimeError(f'unexpected channel boundaries: {link}')
        drop = 9 + int(witness['seal'][:8],16) % 16
        predictions = dict(cut=cut,seal=witness['seal'],omit=drop,
                           complete=['original','A','B'],missing={'C':[drop]})
        save(folder/'prediction.json',predictions)
        print('PREDICTIONS BEFORE RESTORE',json.dumps(predictions),flush=True)
        resume(ids,0)
        record(name,'original',folder,32)
        print(command(CUT,'destroy',name),flush=True)
        active.remove(name)

        # All three forks live together. No original, witness writer,
        # external packet store, or retransmitting application is needed.
        for role in ('A','B','C'):
            env = name+'-'+role.lower()
            omit = drop if role=='C' else 0
            print(command(CUT,'fork',cut,'--name',env,'--before-release',HERE,
                          env=dict(ctx,PARCEL_DROP=str(omit))),flush=True)
            active.append(env)
        for role,env in zip(('A','B','C'),active):
            omit = drop if role=='C' else 0
            record(env,role,folder,31 if omit else 32,omit)
    finally:
        errors = []
        for env in reversed(active):
            try:
                print(command(CUT,'destroy',env))
            except subprocess.CalledProcessError:
                errors.append(env)
        if cut:
            print(command(CUT,'forget',cut))
        if errors:
            raise RuntimeError('cleanup incomplete: '+', '.join(errors))


if __name__ == '__main__':
    if not CUT:
        sys.exit('put vx-cut on PATH or set VX_CUT')
    if os.environ.get('CUT_PHASE') and os.environ.get('PARCEL_RECORD'):
        hook(sys.argv[1])
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument('out',type=Path)
        args = parser.parse_args()
        run(args.out.resolve())
