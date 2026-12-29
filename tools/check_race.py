#!/usr/bin/env python3
"""Recheck both Memcached outcomes from raw replies and the actual point labels."""
import argparse
import json
from pathlib import Path
import re

from check_seal import check as seal, require

VIPS = {'cache':'10.200.0.1', 'red':'10.200.0.2', 'blue':'10.200.0.3'}
ORDERS = {'red':'blue','blue':'red'}


def observe(text, count, allowed, visits=1):
    first, *stats = text.split('\nSTAT ')
    require(stats and stats[-1].endswith('\nEND'), 'truncated stats')
    props = dict(row.split('\n')[0].split(' ',1) for row in stats)
    require(first.startswith('VERSION 1.6.') and first.splitlines()[0]=='VERSION '+props['version'],
            'missing memcached version')
    seen = first.splitlines()[1:]
    require(seen[-3:]==['VALUE visits 0 1',str(visits),'END'] and int(props['incr_hits'])==visits,
            'the unacknowledged increment was lost or duplicated')
    seen = seen[:-3]+['END']
    value = None if seen==['END'] else seen[1]
    require(value in allowed and (not value or seen==[f'VALUE seat 0 {len(value)}',value,'END']),
            'wrong or malformed winner')
    require(int(props['cmd_set'])==1+count and int(props['curr_items'])==1+int(count>0)
            and int(props['total_items'])==1+int(count>0) and not int(props['evictions']),
            'unexpected write, loss or eviction')
    return value


def relay(snapshot, closed):
    group = snapshot['status']
    nodes = {m['member']:m for m in group}
    require(len(nodes)==len(group)==3 and nodes.keys()==VIPS.keys(),'wrong members')
    epoch = group[0]['relay']['epoch']
    require(re.fullmatch('[a-f0-9]{32}',epoch),'bad epoch')
    for role,m in nodes.items():
        s = m['relay']
        peers = {ip:nodes[p]['real'] for p,ip in VIPS.items() if p!=role}
        require(m['held'] is closed and not m['unwired'] and m['expired']==0 and not s['failure']
                and s['tun_drops']==0 and s['epoch']==epoch and peers==m['peers']
                and m['vip']==VIPS[role], 'unhealthy or mixed network')
        pending = {'cache':0,'red':2,'blue':1}[role]
        expected = (pending if closed else 0,
                    (1 if closed else 3) if role=='cache' else 0,
                    0 if closed else pending)
        if not closed and role=='cache':
            require(s['duplicates']>=1, 'missing duplicate attempt at cache')
        require((s['pending'],s['delivered'],s['replayed'])==expected and not s['queued'],
                'wrong retained, injected or replayed packet count')
    return epoch


def lifecycle(data):
    require(data=={'clients':{'red':[],'blue':[]},'machines':[]},
            'a client or source machine was still present')


def ingress(rule, addresses):
    require(set(addresses)==set(ORDERS) and len(set(addresses.values()))==2,'wrong senders')
    for address in addresses.values():
        require(re.search(r'ip saddr '+re.escape(address)+r' counter packets [1-9]\d* bytes [1-9]\d*',rule),
                'missing traffic from '+address)


def new_duplicate(before, after):
    def total(snapshot):
        return next(m['relay']['duplicates'] for m in snapshot['status'] if m['member']=='cache')
    require(total(after)>total(before)>=0,'no new duplicate after release')


def check(folder, require_lifecycle=False):
    epochs, machines = set(), set()
    requests = {k:(b'\0\1\0\0\0\1\0\0'+f'add seat 0 0 {len(k)} noreply\r\n{k}\r\n'.encode()).hex()
                for k in ORDERS}
    def identity(a,b):
        require(a==b and a.keys()==VIPS.keys() and len(set(a.values()))==3
                and not set(a.values()).intersection(machines), 'machine identity reused')
        machines.update(a.values())
    for mode in ('channel','service'):
        def get(name):
            return json.loads((folder/mode/(name+'.json')).read_text())
        w,held,start = get('cut'),get('held'),get('start')
        channel = mode=='channel'
        require(w['via']==mode and w['how']=='cut' and w['id']==held['id'], 'different cut')
        require(seal(w,get('labels'))==((6,2) if channel else (0,0)), 'wrong links')
        require({p['member']:p['vip'] for p in w['points']}==VIPS, 'wrong VIPs')
        identity(held['ids'],start['ids'])
        sent = get('sent')
        extra = (folder/mode/'lifecycle.json').exists()
        require(extra or not require_lifecycle,'missing lifecycle observations')
        if extra:
            observations = get('lifecycle')
            lifecycle(observations)
            require(observations['clients']==get('exits'),'different client observations')
            if channel:
                ingress(sent['partition'],{m['member']:m['real'] for m in held['status']
                                           if m['member'] in ORDERS})
        observe(start['empty'],0,[None],0)
        observe(held['empty'],0,[None])
        observe(sent['before'],0,[None])
        require(sent['sent']==requests and bytes.fromhex(sent['visit'])==
                b'\0\1\0\0\0\1\0\0incr visits 1 noreply\r\n','wrong UDP commands')
        port = 42066 if channel else 11211
        def dropped(text):
            match = re.search(fr'iifname "eth0" udp dport {port} counter packets (\d+) bytes \d+ drop',text)
            require(match,'absent partition rule')
            return int(match[1])
        require(dropped(sent['partition'])>=2,'neither a real partition nor both claims')
        if channel:
            require(dropped(sent['acks'])>=1,'never lost a receipt')
            require(relay(held,True)==w['epoch'],'wrong source epoch')
            epochs.add(w['epoch'])
            for link in w['links']:
                expected = (0,0,0,0)
                if link['to']==VIPS['cache']:
                    expected = (0,1,2,2) if link['from']==VIPS['red'] else (0,0,1,1)
                require(tuple(link[k] for k in ('trimmed','received','transmitted','issued'))==expected,
                        'need an applied increment with no receipt and two sent, undelivered claims')
            require(relay(get('original'),False)==w['epoch'],'original changed generation')
            new_duplicate(held,get('original'))
        observe(get('original')['final'], 2 if channel else 0, ORDERS if channel else [None])
        branches = ORDERS if channel else {'neither':None}
        require(get('prediction')==dict(cut=w['id'],via=mode,delays=branches),'wrong predictions')
        for winner,late in branches.items():
            obj = get(winner)
            require(obj['name']==w['env']+'-'+winner,'wrong fork name')
            before = get(obj['name']+'-closed')
            require(before['id']==w['id'],'wrong restore')
            identity(before['ids'],obj['ids'])
            observe(before['empty'],0,[None])
            if channel:
                require(before['delayed']==late and re.search(
                    r'oifname "eth0" udp dport 42066 counter packets [1-9]\d* bytes [1-9]\d* drop',
                    obj['gate']), 'delay had no effect')
                epoch = relay(before,True)
                require(epoch==relay(obj,False) and epoch not in epochs,'wrong generation')
                new_duplicate(before,obj)
                epochs.add(epoch)
                observe(obj['first'],1,[winner])
                observe(obj['final'],2,[winner])
            else:
                observe(obj['final'],0,[None])
                require(obj['positive']==requests,'different positive control')
                observe(obj['open'],2,ORDERS)
        print(f'{mode} {w["id"]}  ' + ('red first -> red, blue first -> blue. Both adds arrived, visits=1.'
                                      if channel else 'neither arrived. Both fresh requests reached the cache.'))


if __name__=='__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--require-lifecycle',action='store_true')
    parser.add_argument('record',type=Path,nargs='+')
    args = parser.parse_args()
    for folder in args.record:
        check(folder,args.require_lifecycle)
