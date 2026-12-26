import json
import os
from pathlib import Path
import socket
import sys
import tempfile
import unittest
import urllib.error
from unittest import mock

_TMP = tempfile.mkdtemp(prefix='nori-manager-test-')
os.environ['NORI_PLUGIN_DATA'] = os.path.join(_TMP, 'data')
sys.path.insert(0, str(Path(__file__).resolve().parent))

import main  # noqa: E402
import rules_engine  # noqa: E402


class FakeTime:
    def __init__(self):
        self.now = 1000.0
        self.mono = 5000.0

    def time(self):
        return self.now

    def monotonic(self):
        return self.mono

    def sleep(self, seconds):
        self.now += max(0.0, seconds)
        self.mono += max(0.0, seconds)


class ManagerFixesTest(unittest.TestCase):
    def setUp(self):
        main.delegations = 0

    def tearDown(self):
        main.delegations = 0

    def test_settings_timeout_20_and_retry_on_empty_profiles(self):
        calls = []
        responses = [
            {'settings': {'profile_choices': {'manager': '低'}}, 'profiles': {}},
            {'settings': {'profile_choices': {'manager': '中'}}, 'profiles': {'manager': {}}},
        ]

        def fake_api(path, data=None, method=None, timeout=8):
            calls.append((path, timeout))
            if path == 'settings':
                return responses.pop(0)
            return {'reply': 'ok'}

        sleeps = []
        with mock.patch.object(main, 'api', side_effect=fake_api), \
                mock.patch.object(main, 'activities', return_value=[{'id': 'a1', 'title': 't'}]), \
                mock.patch.object(main.time, 'sleep', side_effect=sleeps.append):
            out = main.execute('dispatch', {'id': 'a1', 'text': 'go', 'wait': False}, {})

        self.assertTrue(out['ok'])
        self.assertEqual(calls[0], ('settings', 20))
        self.assertEqual(calls[1], ('settings', 20))
        self.assertEqual(sleeps, [0.5])
        self.assertEqual(calls[2][1], 8)

    def test_settings_no_retry_when_profiles_present(self):
        calls = []

        def fake_api(path, data=None, method=None, timeout=8):
            calls.append((path, timeout))
            if path == 'settings':
                return {'settings': {'profile_choices': {}}, 'profiles': {'p': {}}}
            return {'ok': True}

        with mock.patch.object(main, 'api', side_effect=fake_api), \
                mock.patch.object(main, 'activities', return_value=[{'id': 'a1', 'title': 't'}]), \
                mock.patch.object(main.time, 'sleep') as sleep_mock:
            main.execute('dispatch', {'id': 'a1', 'text': 'go', 'wait': False}, {})

        self.assertEqual(calls[0], ('settings', 20))
        self.assertEqual(sum(1 for c in calls if c[0] == 'settings'), 1)
        sleep_mock.assert_not_called()

    def test_context_window_timeout_still_3(self):
        main.catalog['at'] = 0.0
        with mock.patch.object(main, 'api', return_value={'models': []}) as api_mock:
            main.context_window('some-model')
        self.assertEqual(api_mock.call_args.kwargs['timeout'], 3)

    def test_wait_activities_window_clamped_to_60_and_default_60(self):
        tools = {t['name']: t for t in main.DESCRIPTION['tools']}
        desc = tools['wait_activities']
        self.assertIn('60', desc['description'])
        self.assertIn('60', desc['parameters']['properties']['timeout_s']['description'])
        self.assertNotIn('900', desc['parameters']['properties']['timeout_s']['description'])

        for args, expected in (({'timeout_s': 1700}, 60.0), ({}, 60.0), ({'timeout_s': 0.2}, 1.0)):
            fake_time = FakeTime()
            with mock.patch.object(main, 'time', fake_time), \
                    mock.patch.object(main, 'activities', return_value=[{'id': 'a1', 'title': 't'}]), \
                    mock.patch.object(main, 'activity_result_for',
                                      return_value={'id': 'a1', 'finished': False, 'running': True, 'outcome': None}):
                out = main.execute('wait_activities', dict(ids=['a1'], **args), {})
            self.assertTrue(out['timed_out'])
            self.assertAlmostEqual(out['waited_ms'] / 1000.0, expected, places=1)
            self.assertIn('再次调用', out['hint'])

    def test_dispatch_wait_timeout_120_and_clear_message(self):
        seen = []

        def fake_api(path, data=None, method=None, timeout=8):
            seen.append((path, timeout))
            if path == 'settings':
                return {'settings': {'profile_choices': {'manager': '高'}}, 'profiles': {'m': {}}}
            raise urllib.error.URLError(socket.timeout('timed out'))

        with mock.patch.object(main, 'api', side_effect=fake_api), \
                mock.patch.object(main, 'activities', return_value=[{'id': 'a1', 'title': '任务A'}]):
            out = main.execute('dispatch', {'id': 'a1', 'text': 'go', 'wait': True}, {})

        self.assertEqual(seen[1][1], 120)
        self.assertTrue(out['wait_timed_out'])
        self.assertFalse(out['ok'])
        self.assertIn('没有被取消', out['note'])
        self.assertIn('wait_activities', out['note'])

        def raise_timeout(path, data=None, method=None, timeout=8):
            if path == 'settings':
                return {'settings': {'profile_choices': {'manager': '高'}}, 'profiles': {'m': {}}}
            raise TimeoutError('timed out')

        with mock.patch.object(main, 'api', side_effect=raise_timeout), \
                mock.patch.object(main, 'activities', return_value=[{'id': 'a1', 'title': '任务A'}]):
            out2 = main.execute('dispatch', {'id': 'a1', 'text': 'go', 'wait': True}, {})
        self.assertTrue(out2['wait_timed_out'])

        def raise_409(path, data=None, method=None, timeout=8):
            if path == 'settings':
                return {'settings': {'profile_choices': {'manager': '高'}}, 'profiles': {'m': {}}}
            raise ValueError('conflict 409')

        with mock.patch.object(main, 'api', side_effect=raise_409), \
                mock.patch.object(main, 'activities', return_value=[{'id': 'a1', 'title': '任务A'}]):
            with self.assertRaises(ValueError):
                main.execute('dispatch', {'id': 'a1', 'text': 'go', 'wait': True}, {})


class LegacyRulesTest(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(dir=_TMP, prefix='legacy-'))

    def tearDown(self):
        import shutil
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_version_subdir_glob_and_flat_priority(self):
        prompts = self.tmp / 'packages' / 'prompts'
        legacy_const = prompts / 'rules.py'
        for name in ('1.0.0', '0.9.0'):
            d = prompts / name
            d.mkdir(parents=True)
            (d / 'rules.py').write_text('# version ' + name, encoding='utf-8')
        (prompts / '2.10.0').mkdir()

        with mock.patch.object(rules_engine, 'LEGACY_RULES', legacy_const):
            found = rules_engine.find_legacy_rules()
            self.assertEqual(found, prompts / '1.0.0' / 'rules.py')

            (prompts / '2.10.0' / 'rules.py').write_text('# version 2.10.0', encoding='utf-8')
            self.assertEqual(rules_engine.find_legacy_rules(), prompts / '2.10.0' / 'rules.py')

            legacy_const.write_text('# flat legacy', encoding='utf-8')
            self.assertEqual(rules_engine.find_legacy_rules(), legacy_const)

    def test_ensure_files_seeds_versioned_and_skips_missing(self):
        prompts = self.tmp / 'store' / 'prompts'
        (prompts / '0.3.0').mkdir(parents=True)
        (prompts / '0.3.0' / 'rules.py').write_text('# from pkg 0.3.0', encoding='utf-8')
        data_dir = self.tmp / 'data'
        with mock.patch.object(rules_engine, 'LEGACY_RULES', prompts / 'rules.py'), \
                mock.patch.object(rules_engine, 'DATA_DIR', data_dir), \
                mock.patch.object(rules_engine, 'PROMPTS_FILE', data_dir / 'prompts.json'), \
                mock.patch.object(rules_engine, 'RULES_FILE', data_dir / 'rules.py'):
            rules_engine.ensure_files()
            self.assertEqual((data_dir / 'rules.py').read_text(encoding='utf-8'), '# from pkg 0.3.0')

        empty_prompts = self.tmp / 'empty' / 'prompts'
        data_dir2 = self.tmp / 'data2'
        with mock.patch.object(rules_engine, 'LEGACY_RULES', empty_prompts / 'rules.py'), \
                mock.patch.object(rules_engine, 'DATA_DIR', data_dir2), \
                mock.patch.object(rules_engine, 'PROMPTS_FILE', data_dir2 / 'prompts.json'), \
                mock.patch.object(rules_engine, 'RULES_FILE', data_dir2 / 'rules.py'):
            rules_engine.ensure_files()
            self.assertEqual((data_dir2 / 'rules.py').read_text(encoding='utf-8'), rules_engine.DEFAULT_RULES)


if __name__ == '__main__':
    import shutil
    try:
        unittest.main()
    finally:
        shutil.rmtree(_TMP, ignore_errors=True)
