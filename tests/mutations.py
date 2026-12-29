#!/usr/bin/env python3
"""Perturb one real record at a time. A checker that merely trusts verdicts fails."""
import json
from pathlib import Path
import shutil
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]/'tools'))
from check_parcels import check


def run(src):
    check(src)
    source = json.loads((src/'input.json').read_text())['source']
    cases = [
        (source+'-a-restore',lambda s:next(m for m in s['status'] if m['member']=='sender')['relay'].update(tail_digest=[0]*32)),
        ('A',lambda s:s['receiver']['rows'].pop()),
        ('B',lambda s:s['receiver']['rows'].reverse()),
        ('C',lambda s:s['receiver']['rows'].extend(s['receiver']['rows'][:1])),
        ('A',lambda s:s['sender']['rows'][4].update(sha256='0'*64)),
        ('A',lambda s:s['receiver'].update(generation='0 carried')),
        ('B',lambda s:s['status'][0]['relay'].update(tun_drops=1)),
        ('A',lambda s:s['status'][0].update(ipv6='::1')),
        ('B',lambda s:s['isolation'].update(receiver='table inet cutpeer {}')),
        ('cut',lambda s:s['links'][1].update(issued=25)),
        ('cut',lambda s:s.update(seal='f'*64)),
        ('labels',lambda s:next(iter(s.values())).pop('cut-journal-00')),
        ('partition',lambda s:s['filters'].update(sender='counter packets 1 bytes 1 drop')),
        ('prediction',lambda s:s.update(omit=1)),
        ('A',lambda s:s['status'][0]['relay'].update(delivered=900)),
        ('C',lambda s:s.update(omission_filter=s['omission_filter'].replace('drop','accept'))),
    ]
    missed = []
    with tempfile.TemporaryDirectory() as tmp:
        dst = Path(tmp)/'run'
        shutil.copytree(src,dst)
        for i,(file,change) in enumerate(cases,1):
            p = dst/(file+'.json')
            orig = p.read_bytes()
            data = json.loads(orig)
            change(data)
            p.write_text(json.dumps(data))
            try:
                check(dst)
            except ValueError:
                pass
            else:
                missed.append((i,file))
            p.write_bytes(orig)
    if missed:
        raise ValueError(f'accepted altered records: {missed}')
    print(f'{len(cases)} altered records refused')


if __name__=='__main__':
    run(Path(sys.argv[1]))
