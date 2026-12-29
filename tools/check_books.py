#!/usr/bin/env python3
"""Reconstruct each balance and settlement flag directly from the guest records."""
import argparse
from pathlib import Path
import re

from proof import read, audit_ok, require
from check_seal import check as seal


def verify(a, n):
    books = {x['node']:x for x in a['books']}
    members = set(range(1,n+1))
    require(n>=2 and set(books)==members and len(a['books'])==n,'wrong membership')
    receipts = set()
    total = 0
    broken = []
    settled = True
    reconnect = False
    errors = []
    for i,node in books.items():
        receipts.add(node['control'])
        peers = {str(p) for p in members-{i}}
        require(peers==node['out'].keys()==node['in'].keys(),'incomplete ledger')
        reconnect |= node['accepted']!=n-1 or node['connected']!=n-1
        errors.extend(node['errors'])
        expected = 1_000_000 + sum(r['total'] for r in node['in'].values())
        for dest,s in node['out'].items():
            r = books[int(dest)]['in'][str(i)]
            count, sent, ack = s['n'],s['total'],s['acked']
            require(count>=ack>0 and count<=sent<=1000*count,'silent or impossible sender')
            expected -= sent
            total += count
            rn,received = r['n'],r['total']
            require(rn<=received<=1000*rn,'impossible receiver')
            if (rn,received)!=(count,sent):
                broken.append(f'n{i}->n{dest}: sent {count} worth {sent}, received {rn} worth {received}')
            settled &= count==ack==rn
        require(node['balance']==expected,'local balance differs from books')
    require(len(receipts)==1 and re.fullmatch('stop-[0-9a-f]{32}',receipts.pop()),'stale audit')
    require(sum(x['balance'] for x in books.values())-1_000_000*n==a['off_by'],'wrong total')
    require(sorted(broken)==sorted(a['torn']) and total==a['transfers'],'wrong per-link totals')
    require(settled is a['settled'] and bool(a['reconnected'])==reconnect
            and bool(a['errors'])==bool(errors),'wrong settlement or connection result')
    return audit_ok(a)


def rounds(rows):
    ids = set()
    require(rows,'no rounds')
    for i,r in enumerate(rows,1):
        w = r['witness']
        n = len(w['points'])
        links,_ = seal(w)
        require(w['how']==r['mode'] and r['round']==i and w['id'] not in ids,'wrong round')
        ids.add(w['id'])
        ok = verify(r['audit'],n)
        gaps = r['original_ack_gaps']
        require(set(gaps)=={f'n{a}->n{b}' for a in range(1,n+1) for b in range(1,n+1) if a!=b}
                and all(x['samples']>0 for x in gaps.values()),'missing ACK observations')
        live = r['talk_ms'] is not None and r['fork_talk_ms'] is not None
        require(r['ok'] is (ok and live),'wrong outcome')
        require(w['via']!='channel' or links==n*(n-1),'missing channel')
    return len(ids)


if __name__=='__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('records',type=Path,nargs='+')
    for path in parser.parse_args().records:
        data = read(path)
        n = rounds(data)
        print(f'{path.name}: verified {n} seals and audits, {sum(x["ok"] for x in data)} sound forks')
