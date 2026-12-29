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
from parcels import BLACKHOLE, CUT, NFT, ROOT, command, guest, nft, save
import shlex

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
                     r"printf 'version\r\nget seat visits\r\nstats\r\nquit\r\n' | nc -w 2 127.0.0.1 11211")
        fields = dict(re.findall(r'^STAT (\w+) (\d+)$', text, re.M))
        if int(fields['cmd_set']) >= 1+count:
            return text
        time.sleep(0.05)
    raise ValueError(f'cache expected {count} commands: {text}')


def cache_filter(ids, rule):
    return command('vx','machine','exec',ids['cache'],'--user','0','--no-terminal','--',
                   'sh','-ec',NFT+' '+shlex.quote(rule))


def inject(ids, channel, name):
    # The increment reaches the cache. Keep its receipt away from red.
    if channel:
        nft(ids['red'], BLACKHOLE)
    visit = guest(ids['red'],'python','/tmp/claim.py','visit')
    for _ in range(50):
        before = observe(ids['cache'],0)
        if 'STAT incr_hits 1\n' in before:
            break
        time.sleep(0.05)
    else:
        raise ValueError('cache never saw the increment')
    # Lose both adds at cache ingress, after sendto returned successfully.
    if channel:
        real = {m['member']:m['real'] for m in json.loads(command(CUT,'stats',name))}
        # Count traffic from each sender before the common drop rule.
        rule = ''.join(f'iifname "eth0" udp dport 42066 ip saddr {real[k]} counter; '
                       for k in CLIENTS)
        cache_filter(ids,BLACKHOLE.replace('policy accept; ', 'policy accept; '+rule))
    else:
        cache_filter(ids,BLACKHOLE.replace('42066','11211'))
    sent = {k:guest(ids[k], 'python', '/tmp/claim.py', k) for k in CLIENTS}
    time.sleep(0.35)
    rec = dict(sent=sent,visit=visit,before=before,
               partition=cache_filter(ids,'list table inet test_loss'))
    if channel:
        rec['acks'] = nft(ids['red'],'list table inet test_loss')
    return rec


def duplicates(status):
    return next(m['relay']['duplicates'] for m in status if m['member']=='cache')


def finish(ids, name, closed):
    # Keep ACKs blocked until the repeated increment has been observed in the
    # tunnel. Memcached itself must still have seen precisely one increment.
    for _ in range(80):
        now = json.loads(command(CUT,'stats',name))
        if duplicates(now) > duplicates(closed):
            break
        time.sleep(0.05)
    else:
        raise ValueError('lost receipt never provoked a duplicate')
    nft(ids['red'],'delete table inet test_loss')
    for _ in range(80):
        now = json.loads(command(CUT,'stats',name))
        if all(m['relay']['pending']==0 for m in now):
            return now
        time.sleep(0.05)
    raise ValueError('the channels did not drain')


def hook(name):
    ids = members(name)
    folder = Path(os.environ['RACE_DIR'])
    record = dict(id=os.environ['CUT_ID'], ids=ids)
    if os.environ['CUT_PHASE'] == 'held':
        record['empty'] = observe(ids['cache'], 0)
        if os.environ['TRANSPORT'] == 'channel':
            for _ in range(60):
                status = json.loads(command(CUT, 'stats', name))
                if all(m['held'] and m['relay']['pending']=={'red':2,'blue':1,'cache':0}[m['member']] for m in status):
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
        cache_filter(ids,'delete table inet test_loss')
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
        reply = guest(ids['cache'],'sh','-ec',
                      r"printf 'set visits 0 0 1\r\n0\r\nquit\r\n' | nc -w 2 127.0.0.1 11211")
        if reply != 'STORED':
            raise ValueError(reply)
        save(folder/'start.json',dict(ids=ids,empty=observe(ids['cache'],0)))
        save(folder/'sent.json',inject(ids,channel,name))
        # Inspect only the PID list for claim.py, not unrelated command lines.
        probe = """import glob,json
out=[]
for p in glob.glob('/proc/[0-9]*/cmdline'):
    try:
        if b'/tmp/claim.py' in open(p,'rb').read().split(b'\\0'):
            out.append(int(p.split('/')[2]))
    except FileNotFoundError:
        pass
print(json.dumps(out))"""
        clients = {k:json.loads(guest(ids[k],'python','-c',probe)) for k in CLIENTS}
        if any(clients.values()):
            raise ValueError('claim client still running')
        save(folder/'exits.json',clients)
        print('Clients exited. One increment applied. Both seat claims sent before capture.',flush=True)
        result = command(CUT,'capture',name,'--while-held',HERE,env=ctx)
        print(result,flush=True)
        cut = re.search(r'^cut ([a-f0-9]{32}) ',result,re.M).group(1)
        w = json.loads(command(CUT,'inspect',cut))
        save(folder/'cut.json',w)
        labels = {p['point']:json.loads(command('vx','point','get',p['point'],'--json'))['labels']
                  for p in w['points']}
        save(folder/'labels.json',labels)
        cache_filter(ids,'delete table inet test_loss')
        def closed(stem):
            return json.loads((folder/(stem+'.json')).read_text())['status']
        status = finish(ids,name,closed('held')) if channel else []
        time.sleep(0.6)
        save(folder/'original.json',dict(status=status,final=observe(ids['cache'],2 if channel else 0)))
        print(command(CUT,'destroy',name),flush=True)
        active.remove(name)
        machines = json.loads(command('vx','machine','list','--json'))['machines']
        if machines != []:
            raise ValueError('expected an empty disposable cluster before branching')
        save(folder/'lifecycle.json',dict(clients=clients,machines=machines))
        print('No claim processes before capture. No machines before the first fork.',flush=True)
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
                rec['status'] = finish(ids,fork,closed(fork+'-closed'))
            time.sleep(0.6)
            rec['final'] = observe(ids['cache'],2 if channel else 0)
            if not channel:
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
