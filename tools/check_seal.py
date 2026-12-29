#!/usr/bin/env python3
"""Verify vx-cut inspect output offline. Standard library only.

The input has the original protobuf bytes of each guest's witness. Decode
those independently of the Rust implementation. Optionally check against
the raw virtax point labels. This checks consistency, not who made a cut.
"""
import argparse
import base64
import hashlib
import ipaddress
import json
import re
from pathlib import Path


def require(ok, message):
    if not ok:
        raise ValueError(message)


def varint(data, offset):
    value = 0
    for shift in range(0, 70, 7):
        require(offset < len(data), 'truncated integer')
        value |= (data[offset] & 127) << shift
        offset += 1
        if data[offset-1] < 128:
            require((not shift or data[offset-1]) and value < 2**64, 'noncanonical integer')
            return value, offset
    raise ValueError('integer too large')


def fields(data, types, repeated=None):
    """Only the protobuf wire types used by Book and Edge are accepted."""
    out = {i: (0 if t == 0 else b'') for i, t in enumerate(types,1)}
    if repeated is not None:
        out[repeated] = []
    pos, last = 0, 0
    while pos < len(data):
        tag, pos = varint(data,pos)
        key, kind = divmod(tag,8)
        require(1 <= key <= len(types) and kind == types[key-1], 'unknown field')
        require(key > last or key == last == repeated, 'unordered or duplicate field')
        last = key
        val,pos = varint(data,pos)
        require(val != 0,'noncanonical default field')
        if kind == 2:
            end = pos + val
            require(end <= len(data), 'truncated field')
            val = data[pos:end]
            pos = end
        if key == repeated:
            out[key].append(val)
        else:
            out[key] = val
    return out


def framed_hash(parts):
    h = hashlib.sha256()
    for part in parts:
        if isinstance(part,str):
            part = part.encode()
        h.update(len(part).to_bytes(8,'big'))
        h.update(part)
    return h.hexdigest()


def address(value):
    return str(ipaddress.IPv4Address(value))


def check(w, labels=None):
    channel = w['via'] == 'channel'
    require(w['via'] in ('channel','service','exec'), 'unrecognized transport')
    require(w['how'] in ('cut','pause','burst','naive') and (not channel or w['how']=='cut'), 'wrong method')
    require(re.fullmatch('[0-9a-f]{32}',w['id']), 'bad owner')
    if channel:
        require(re.fullmatch('[0-9a-f]{32}',w['epoch']) and w['id'] != w['epoch'], 'bad epoch')
    else:
        require(w['epoch'] is None, 'unexpected epoch')
    pts = w['points']
    require(pts and (not channel or len(pts)<=32), 'bad group size')
    require(len(set(p['point'] for p in pts))==len(pts),'repeated point')
    require([p['member'] for p in pts]==sorted(set(p['member'] for p in pts)),'unordered members')
    members = {address(p['vip']) for p in pts}
    require(len(members)==len(pts),'repeated VIP')
    if labels is not None:
        require(set(labels)=={p['point'] for p in pts}, 'wrong raw point set')
    parts = [b'cut-v1-group',w['id'],w['env'],w['vnet'],w['at'].to_bytes(8,'big'),w['via'],w['how']]
    edges, view = {}, []
    for p in pts:
        src = p['vip']
        require(address(src)==src and ipaddress.ip_address(src) in ipaddress.ip_network(w['vnet']), 'VIP outside network')
        s = p['journal']
        require(bool(s)==channel, 'missing or unexpected journal')
        data = base64.urlsafe_b64decode(s+'===') if s else b''
        require((s or '') == base64.urlsafe_b64encode(data).rstrip(b'=').decode(), 'bad encoding')
        if labels is not None:
            lab = labels[p['point']]
            exp = {'cut-id':w['id'], 'cut-at':str(w['at']), 'cut-env':w['env'], 'cut-member':p['member'],
                   'cut-via':w['via'], 'cut-vnet':w['vnet'], 'cut-of':str(len(pts)), 'cut-vip':src,
                   'cut-how':w['how'], 'cut-done':'yes','cut-seal':w['seal']}
            chunks = {f'cut-journal-{i//240:02}':s[i:i+240] for i in range(0,len(s or ''),240)}
            require(all(lab.get(k)==v for k,v in exp.items()), 'point labels disagree')
            require({k:v for k,v in lab.items() if k.startswith('cut-journal-')}==chunks,'wrong journal labels')
        parts.extend((p['member'],src,p['point'],data))
        if not channel:
            continue
        book = fields(data,[2,2,2,2],4)
        require([book[i].decode() for i in (1,2,3)]==[w['id'],w['epoch'],src], 'wrong journal owner')
        peers = []
        for raw in book[4]:
            e = fields(raw,[2,0,0,0,0,2,2,2,0,2])
            dst = e[1].decode()
            peers.append(dst)
            require(e[2]<=e[3]<=e[4]<=e[5], 'impossible packet interval')
            for count,digest in [(2,6),(3,7),(5,8),(9,10)]:
                require(len(e[digest])==32 and (e[count]==0)==(e[digest]==bytes(32)),'bad digest')
            require(e[2]!=e[3] or e[6]==e[7], 'bad lower digest')
            require(e[3]!=e[5] or e[7]==e[8], 'bad upper digest')
            edges[src,dst] = e
            view.append({'from':src,'to':dst,'trimmed':e[2],'received':e[3],'transmitted':e[4],
                         'issued':e[5],'missing_at_receiver':e[5]-e[3],'trimmed_digest':e[6].hex(),
                         'receiver_digest':e[7].hex(),'issued_digest':e[8].hex()})
        require(peers==sorted(members-{src}),'wrong peer set')
    for (src,dst),e in edges.items():
        r = edges[dst,src]
        require((e[3],e[7])==(r[9],r[10]),'sender and receiver disagree')
    require(view==w['links'],'printed frontiers disagree with guest records')
    require(framed_hash(parts)==w['seal'],'seal mismatch')
    return len(edges), sum(e[5]-e[3] for e in edges.values())


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('record',type=Path,help='inspect JSON, or ledger prove rounds')
    parser.add_argument('--labels',type=Path,help='optional point ID to labels map')
    args = parser.parse_args()
    data = json.loads(args.record.read_text())
    raw = json.loads(args.labels.read_text()) if args.labels else None
    for witness in ([r['witness'] for r in data] if isinstance(data,list) else [data]):
        links, suffix = check(witness,raw)
        print(witness['id'], 'seal verified,',links,'directed channels,',suffix,'not yet injected')
