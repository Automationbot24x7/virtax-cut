"""Negative tests use one recorded cut. A captured duplicate is not new evidence."""
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT/'tools'))
import check_race


class RaceTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name)/'race'
        shutil.copytree(ROOT/'evidence/lab/race', self.path)

    def test_inherited_duplicates(self):
        p = self.path/'channel/red.json'
        result = json.loads(p.read_text())
        closed = json.loads((p.parent/(result['name']+'-closed.json')).read_text())
        def cache(data):
            return next(m['relay'] for m in data['status'] if m['member']=='cache')
        self.assertGreater(cache(closed)['duplicates'], 0)
        cache(result)['duplicates'] = cache(closed)['duplicates']
        p.write_text(json.dumps(result))
        with self.assertRaisesRegex(ValueError,'new duplicate'):
            check_race.check(self.path)

    def test_lifecycle_required_for_new_trials(self):
        with self.assertRaisesRegex(ValueError,'lifecycle'):
            check_race.check(self.path, require_lifecycle=True)

    def test_cli(self):
        cli = [sys.executable,str(ROOT/'tools/check_race.py'),str(self.path)]
        run = subprocess.run(cli,capture_output=True,text=True)
        self.assertEqual(run.returncode,0,run.stderr)
        strict = subprocess.run(cli+['--require-lifecycle'],capture_output=True,text=True)
        self.assertNotEqual(strict.returncode,0)
        self.assertIn('missing lifecycle observations',strict.stderr)

    def test_remaining_sources_and_clients(self):
        for bad in [{'red': [[123,'python']], 'blue': []}, {'red':[], 'blue':[]}]:
            lifecycle = dict(clients=bad, machines=[] if bad['red'] else ['mch_abc'])
            with self.assertRaises(ValueError):
                check_race.lifecycle(lifecycle)

    def test_both_senders_must_reach_the_filter(self):
        with self.assertRaises(ValueError):
            check_race.ingress('ip saddr 10.64.0.3 counter packets 55 bytes 3939',
                               {'red':'10.64.0.3','blue':'10.64.0.4'})
