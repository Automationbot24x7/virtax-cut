#!/usr/bin/env python3
"""Change the outcome of a race using only two packets saved in a group point."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import sys
import time
from parcels import CUT, ROOT, command, guest, nft, save

HERE = Path(__file__).resolve()
CLIENTS = ('red', 'blue')
DELAY = ('table inet delay_one { chain out { type filter hook output priority -380; '
         'oifname "eth0" udp dport 42066 counter drop; }; }')


def members(name):
    lines = command(CUT, 'members', name).splitlines()
    ids = {s.split()[0]:s.split()[1] for s in lines}
    if set(ids) != {'cache', *CLIENTS}:
        raise ValueError(lines)
    return ids


def observe(machine, count):
    # Only loopback TCP reads. No second writer and no network probe across the cut.
    for _ in range(60):
        text = guest(machine, 'sh', '-ec',
                     r"printf 'version\r\nget seat\r\nstats\r\nquit\r\n' | nc -w 2 127.0.0.1 11211")
        fields = dict(re.findall(r'^STAT (\w+) (\d+)$', text, re.M))
        if int(fields['cmd_set']) >= count:
            return text
        time.sleep(0.05)
    raise ValueError(f'cache expected {count} commands: {text}')


def hook(name):
    ids = members(name)
    folder = Path(os.environ['RACE_DIR'])
    record = dict(id=os.environ['CUT_ID'], ids=ids)
    if os.environ['CUT_PHASE'] == 'held':
        # Each command returns only once the remote process has exited.
        record['sent'] = {k:guest(ids[k], 'python', '/tmp/claim.py', k) for k in CLIENTS}
        record['empty'] = observe(ids['cache'], 0)
        if os.environ['TRANSPORT'] == 'channel':
            for _ in range(60):
                status = json.loads(command(CUT, 'stats', name))
                if all(m['held'] and m['relay']['pending']==int(m['member'] in CLIENTS) for m in status):
                    break
                time.sleep(0.05)
            else:
                raise ValueError('did not retain both claims')
            record['status'] = status
        save(folder/'held.json',record)
    else:
        if os.environ['TRANSPORT'] == 'channel':
            record['status'] = json.loads(command(CUT,'stats',name))
            late = os.environ['DELAY_CLIENT']
            nft(ids[late], DELAY)
            record['delayed'] = late
        record['empty'] = observe(ids['cache'],0)
        save(folder/(name+'-closed.json'),record)


def run(folder, via):
    folder.mkdir(parents=True,exist_ok=False)
    for f in ['race.toml','claim.py']:
        shutil.copyfile(ROOT/'examples/race'/f,folder/f)
    ctx = dict(os.environ,RACE_DIR=str(folder),TRANSPORT=via)
    name = 'race-' + os.urandom(4).hex()
    spec = folder/'race.toml'
    spec.write_text(spec.read_text().replace('name = "race"', f'name = "{name}"'))
    print(command(CUT,'up',spec,'--via',via),flush=True)
    active = [name]
    cut = None
    channel = via=='channel'
    try:
        ids = members(name)
        guest(ids['cache'],'touch','/tmp/start')
        guest(ids['cache'],'sh','-ec',
              'for i in $(seq 1 80); do nc -z 127.0.0.1 11211 && exit 0; sleep 0.1; done; exit 1')
        save(folder/'start.json',dict(ids=ids,empty=observe(ids['cache'],0)))
        result = command(CUT,'capture',name,'--while-held',HERE,env=ctx)
        print(result,flush=True)
        cut = re.search(r'^cut ([a-f0-9]{32}) ',result,re.M).group(1)
        w = json.loads(command(CUT,'inspect',cut))
        save(folder/'cut.json',w)
        labels = {p['point']:json.loads(command('vx','point','get',p['point'],'--json'))['labels']
                  for p in w['points']}
        save(folder/'labels.json',labels)
        time.sleep(0.3)
        save(folder/'original.json',dict(final=observe(ids['cache'],2 if channel else 0)))
        print(command(CUT,'destroy',name),flush=True)
        active.remove(name)
        branches = {'red':'blue','blue':'red'} if channel else {'neither':None}
        save(folder/'prediction.json',dict(cut=cut,via=via,delays=branches))
        print('predicted winner -> delayed client',branches,flush=True)
        for winner, late in branches.items():
            fork = name+'-'+winner
            print(command(CUT,'fork',cut,'--name',fork,'--before-release',HERE,
                          env=dict(ctx,DELAY_CLIENT=late or '')),flush=True)
            active.append(fork)
            ids = members(fork)
            rec = dict(ids=ids,name=fork)
            if channel:
                rec['first'] = observe(ids['cache'],1)
                rec['gate'] = nft(ids[late],'list table inet delay_one')
                nft(ids[late],'delete table inet delay_one')
                observe(ids['cache'],2)
            time.sleep(0.6)
            rec['final'] = observe(ids['cache'],2 if channel else 0)
            if channel:
                rec['status'] = json.loads(command(CUT,'stats',fork))
            else:
                # Only after recording the empty control, run fresh clients on
                # its open network. A dead server would also report no winner.
                rec['positive'] = {k:guest(ids[k], 'python', '/tmp/claim.py', k) for k in CLIENTS}
                rec['open'] = observe(ids['cache'],2)
            save(folder/(winner+'.json'),rec)
            print('expected',winner,rec['final'].split('STAT pid')[0].strip(),
                  re.search(r'STAT cmd_set \d+',rec['final'])[0],flush=True)
    finally:
        for env in reversed(active):
            print(command(CUT,'destroy',env))
        if cut:
            print(command(CUT,'forget',cut))


if __name__=='__main__':
    if not CUT:
        sys.exit('set VX_CUT or put vx-cut on PATH')
    if os.environ.get('CUT_PHASE') and os.environ.get('RACE_DIR'):
        hook(sys.argv[1])
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument('out',type=Path)
        args = parser.parse_args()
        for mode in ('channel','service'):
            run(args.out.resolve()/mode,mode)
