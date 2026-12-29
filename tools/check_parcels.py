#!/usr/bin/env python3
"""Check a recorded run with no virtax installation, cluster, or network."""
import argparse
import hashlib
import json
from pathlib import Path
import re

from check_seal import check as check_seal, require


def expected(i, seed, receiving):
    # Independent encoder of the application wire format.
    family = 4 if i % 2 else 6
    v4 = '::ffff:10.200.0.1' if receiving else '10.200.0.2'
    v6 = 'fdca:7554::ac8:1' if receiving else 'fdca:7554::ac8:2'
    n = 1252 if i == 1 else 1232 if i == 2 else 64+i
    first = b'CUT1' + i.to_bytes(4,'big') + bytes([family])
    body = first + hashlib.shake_256(seed.encode() + first).digest(n-9)
    return dict(i=i,ip=v4 if family==4 else v6,size=n,version=family,magic='43555431',
                sha256=hashlib.sha256(body).hexdigest())


def relays(data, held, epoch):
    require(re.fullmatch('[a-f0-9]{32}',epoch),'invalid epoch')
    status = {item['member']:item for item in data['status']}
    require(len(data['status'])==2 and set(status)=={'sender','receiver'}, 'wrong group')
    out = {}
    for role,s in status.items():
        r = out[role] = s['relay']
        require(not s['unwired'] and s['held'] is held and s['expired']==0, 'wrong hold')
        require(not r['failure'] and r['tun_drops']==0, 'TUN loss or fault')
        require(epoch==r['epoch'], 'wrong epoch')
        vip = '10.200.0.1' if role=='sender' else '10.200.0.2'
        require(s['vip']==vip, 'wrong VIP')
        require(s['ipv6']=='fdca:7554::ac8:'+vip[-1], 'wrong IPv6 address')
        peer = status['receiver' if role=='sender' else 'sender']
        require(s['peers']=={peer['vip']:peer['real']},'inconsistent peer addresses')
    return out['sender'], out['receiver']


def check(folder):
    def get(key):
        return json.loads((folder/(key+'.json')).read_text(encoding='utf-8'))
    spec = get('input')
    seed,source = spec['seed'],spec['source']
    require(re.fullmatch('[a-f0-9]{32}',seed), 'invalid input seed')
    sent = [expected(i,seed,False) for i in range(1,33)]
    got = [expected(i,seed,True) for i in range(1,33)]
    def logs(data, numbers, packets):
        for role,rows in [('sender',numbers),('receiver',packets)]:
            require(data[role]['rows']==rows, f'wrong {role} sequence, address or payload')
            snmp = data[role]['udp']
            for v in ('Udp','Udp6'):
                for k in ['InErrors','NoPorts','RcvbufErrors','SndbufErrors','InCsumErrors','MemErrors']:
                    require(snmp[v+k]==0, f'{role} {v+k}')
        require(data['sender']['udp']['Udp6OutDatagrams']==sum(p['version']==6 for p in numbers),
                'IPv6 sends disagree with application log')
        require(data['receiver']['udp']['Udp6InDatagrams']==sum(p['version']==6 for p in packets),
                'IPv6 deliveries disagree with application log')

    w = get('cut')
    require(check_seal(w,get('labels'))==(2,16), 'expected two directed links and sixteen outstanding packets')
    require(w['env']==source and w['how']=='cut' and w['via']=='channel', 'wrong cut')
    epoch = w['epoch']
    forward = next(x for x in w['links'] if x['from']=='10.200.0.1')
    require([forward[k] for k in ['trimmed','received','transmitted','issued']]==[4,8,16,24],
            'expected a lost ACK, in-flight packets and unsent packets')
    require(next(x for x in w['links'] if x['from']=='10.200.0.2')['issued']==0,'receiver sent data')
    drop = 9 + int(w['seal'][:8],16) % 16
    require(get('prediction')==dict(cut=w['id'],seal=w['seal'],omit=drop,complete=['original','A','B'],
                                    missing={'C':[drop]}), 'wrong prediction')
    for step,n,m in [('initial',0,0),('prefix',4,4),('partition',16,8)]:
        info = get(step)
        logs(info,sent[:n],got[:m])
        a,b = relays(info,False,epoch)
        require(a['pending']==max(0,n-4) and b['delivered']==m, 'unconfirmed precondition')
    for role in ('sender','receiver'):
        require(re.search(r'iifname "eth0" udp dport 42066 counter packets [1-9]\d* bytes [1-9]\d* drop',
                          get('partition')['filters'][role]),
                'no actual partition')
    for phase,pending,tail in [('held',20,0),('tail',28,8)]:
        record = get(source+'-'+phase)
        require(record['id']==w['id'],'different test cut')
        a,b = relays(record,True,epoch)
        require((a['pending'],a['queued'],b['delivered'])==(pending,tail,8),'wrong held frontier')
    digest = bytes(a['tail_digest'])
    require(len(digest)==32 and any(digest),'missing local tail digest')

    seen = set()
    live_addresses = set()
    machine_ids = set()
    for role in ['original','A','B','C']:
        info = get(role)
        missing = drop if role=='C' else 0
        logs(info,sent,[x for x in got if x['i']!=missing])
        branch = info['status'][0]['relay']['epoch']
        require(branch not in seen, 'reused epoch')
        seen.add(branch)
        require((branch==epoch)==(role=='original'), 'epoch on wrong branch')
        expected_name = source if role=='original' else source+'-'+role.lower()
        require(info['name']==expected_name, 'wrong environment')
        if role!='original':
            before = get(expected_name+'-restore')
            require(before['id']==w['id'], 'wrong point group')
            a,b = relays(before,True,branch)
            require((a['pending'],a['queued'],b['delivered'])==(28,8,8),'different restored channels')
            require(bytes(a['tail_digest'])==digest,'different tail at restore')
            live_addresses.update(s['real'] for s in info['status'])
        for name in ('sender','receiver'):
            require(info[name]['generation']==('0 booted' if role=='original' else '1 carried'),
                    'wrong restore generation')
            machine_ids.add(info['ids'][name])
            rules = ' '.join(info['isolation'][name].split())
            require('table inet cutpeer' in rules and 'hook output priority -350' in rules
                    and 'hook input priority -350' in rules
                    and 'meta mark 0x00435554 udp sport 42066 udp dport 42066 accept' in rules
                    and len(re.findall(r'counter packets \d+ bytes \d+ drop',rules))==2,
                    'missing permanent filter')
        a,b = relays(info,False,branch)
        require(24<=a['replayed']<=28 and a['pending']==0 and b['delivered']==32 and not b['pending'],
                'incomplete, extra or unexplained injection')
        require(a['retries']>=1, 'did not retry the lost transmission')
        if role=='C':
            rule = info['omission_filter']
            require(re.search(fr'iifname "cut0" udp dport 32001 udp length {72+drop} counter packets 1 bytes [1-9]\d* drop',rule),
                    'missing single post-TUN omission')
    require(len(machine_ids)==8 and len(live_addresses)==6,'branches share a live identity')
    return drop


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('record',nargs='+',type=Path)
    for folder in parser.parse_args().record:
        omit = check(folder)
        print(f'{folder.name}: label seal and both directed channels agree')
        print('  ACKed 1..4 | injected 5..8 | in flight 9..16 | queued 17..24 | local tail 25..32')
        print(f'  original, A, B received all 32 in order. C missed only predicted #{omit} after injection.')
