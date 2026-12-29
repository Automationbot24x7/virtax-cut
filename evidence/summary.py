"""Recheck the raw records and print all release rounds, including cold starts."""
from collections import defaultdict
from pathlib import Path
import re
from statistics import median
import sys

here = Path(__file__).resolve().parent
sys.path.insert(0, str(here.parent / 'tools'))
from check_books import rounds, verify
from check_parcels import check as parcels
from check_race import check as race
from check_seal import check as seal
from proof import check_ledger, count, read, require

lab = here/'lab'
suite = lab/'suite'
series = defaultdict(list)
ids = set()


def include(host, file, mode, via, n, gap, expected):
    data = read(file)
    check_ledger(data, mode, gap, expected, control=mode=='naive')
    rounds(data)
    for r in data:
        w = r['witness']
        require(w['id'] not in ids and w['via']==via and len(w['points'])==n, 'wrong group')
        ids.add(w['id'])
        require(all(count(g['wall_us']) and not g['backsteps'] for g in
                    r['original_ack_gaps'].values()), 'check clock data')
        if r['ok']:
            require(count(r['fork_to_progress_ms']) and
                    r['fork_to_progress_ms'] >= r['fork_start_ms']+r['fork_wire_ms'],
                    'missing time to fork progress')
    series[(host,via,n,mode,gap)].extend(data)


def short(d):
    print('Hosted', d.name)
    race(d/'race', require_lifecycle=d.name not in {'52595287282','52596418649'})
    print('Predicted and observed missing datagram in C:', parcels(d/'parcels'))
    include('GitHub',d/'channel.json','cut','channel',3,0,3)
    for mode in ('cut','naive'):
        include('GitHub',d/(mode+'.json'),mode,'service',3,200,2)
    for name in ('live','copy','channel-source'):
        require(verify(read(d/(name+'.json')),3), f'bad live audit {name}')
    def lines(name):
        return (d/name).read_text(encoding='utf8').splitlines()
    endpoints = lines('source.sockets')
    require(len(set(endpoints))==len(endpoints)==4 and endpoints==lines('fork.sockets')
            and all(s.endswith(' ESTABLISHED') for s in endpoints),'different TCP endpoints')
    machines, addresses = set(), set()
    for name in ['source','fork']:
        vips = {}
        for row in lines(name+'.members'):
            role, machine, vip, ip = row.split()
            machines.add(machine)
            addresses.add(ip)
            vips[role] = vip
        require(vips=={f'n{i}': f'10.200.0.{i}' for i in range(1,4)},'VIP mismatch')
    require(len(machines)==len(addresses)==6,'shared host or address')


def etcd(mode):
    data = read(suite/f'etcd-{mode}.json')
    require(len(data)==3,'missing etcd trial')
    for i,r in enumerate(data,1):
        w = r['witness']
        seal(w)
        require(w['id'] not in ids and r['round']==i and w['how']==mode==r['mode']
                and len(w['points'])==4,'incorrect etcd group')
        ids.add(w['id'])
        a = r['audit']
        c = a['counters']
        require(len(c)==3 and {x['key'] for x in c}=={'cut/w1','cut/w2','cut/w3'},
                'missing writer')
        require(all(0<x['acked']<=x['sent'] and x['read']>=0 for x in c),'check writer values')
        require(a['writes']==sum(x['acked'] for x in c) and
                a['lost']==sum(max(0,x['acked']-x['read']) for x in c) and
                a['ahead']==sum(max(0,x['read']-x['sent']) for x in c),'wrong counter ranges')
        ok = a['members']==3 and a['leaders']==1 and len(a['terms'])==1 and a['lost']==a['ahead']==0
        require(a['ok']==ok==r['ok'],'wrong etcd verdict')
        require(a['seamless']==(ok and a['terms']==a['parent_terms']
                and a['stuck']==a['reconnects']==a['errors']==0),'wrong secondary verdict')
    print('etcd', mode, sum(r['ok'] for r in data),'/',len(data),'pass. Secondary check:',
          sum(r['audit']['seamless'] for r in data),'/',len(data),
          'Pending writers:',[r['audit']['stuck'] for r in data])


def long():
    for n,mode,gap,total in [(3,'cut',0,4),(3,'cut',4000,1),(8,'cut',0,2),
                             (3,'burst',0,2),(3,'pause',0,2),(3,'naive',0,2)]:
        via = 'channel' if mode=='cut' else 'service'
        include('Lab',suite/f'ledger-{n}-{mode}-{gap}.json',mode,via,n,gap,total)
    include('Lab',suite/'ownership.json','cut','channel',2,0,1)
    for name,n in [('3',3),('8',8),('service',3)]:
        require(verify(read(suite/f'live-{name}.json'),n),'bad lab original')
    for mode in ['cut','naive']:
        etcd(mode)
    for via in ['channel','service','exec']:
        log=(suite/f'cluster-{via}.log').read_text(encoding='utf8')
        require(log.count('28 passed, 0 failed')==1 and len(re.findall('^ok +',log,re.M))==28,
                'incomplete cluster tests: '+via)
        print(via, '28/28 cluster checks')
    log=(suite/'bisect.log').read_text(encoding='utf8')
    for k,status in [(4,'GOOD'),(5,'BAD')]:
        require(re.search(fr'cut +{k} of 8 .*{status}',log),'wrong bisection boundary')


def report():
    def stats(xs):
        return f'{median(xs):.1f} [{min(xs):.1f}..{max(xs):.1f}]'
    print('Host, transport, members, mode, capture gap (ms), sound/total,')
    print('    largest source ACK gap and time to fork progress in ms, median [range]')
    totals = defaultdict(list)
    for k,rows in sorted(series.items()):
        totals[k[3]].extend(rows)
        print(*k, f'{sum(r["ok"] for r in rows)}/{len(rows)}')
        gaps=[max(g['wall_us'] for g in r['original_ack_gaps'].values())/1000 for r in rows]
        times=[r['fork_to_progress_ms'] for r in rows]
        print('    ',stats(gaps),stats(times) if None not in times else 'incomplete progress')
    for mode,rows in sorted(totals.items()):
        print('Ledger',mode,sum(r['ok'] for r in rows),'/',len(rows))


if __name__ == '__main__':
    race(lab/'race')
    race(lab/'observed'/'race', require_lifecycle=True)
    runs=sorted((here/'hosted').iterdir())
    require(runs,'no hosted runs')
    for d in runs:
        short(d)
    long()
    report()
