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
        main.turn_states.clear()
        main.stop_event.clear()

    def tearDown(self):
        main.turn_states.clear()
        main.stop_event.clear()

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

    def test_wait_activities_window_clamped_to_900_and_default_900(self):
        tools = {t['name']: t for t in main.DESCRIPTION['tools']}
        desc = tools['wait_activities']
        self.assertIn('900', desc['description'])
        self.assertIn('15 分钟', desc['description'])
        self.assertIn('900', desc['parameters']['properties']['timeout_s']['description'])

        for args, expected in (({'timeout_s': 1700}, 900.0), ({}, 900.0), ({'timeout_s': 0.2}, 1.0), ({'timeout_s': 300}, 300.0)):
            fake_time = FakeTime()
            with mock.patch.object(main, 'time', fake_time), \
                    mock.patch.object(main, 'sleep_interruptible', side_effect=fake_time.sleep), \
                    mock.patch.object(main, 'sessions_snapshot', return_value=[{'id': 'a1', 'status': 'running'}]), \
                    mock.patch.object(main, 'activities', return_value=[{'id': 'a1', 'title': 't'}]), \
                    mock.patch.object(main, 'activity_result_for',
                                      return_value={'id': 'a1', 'finished': False, 'running': True, 'outcome': None}) as result_mock:
                out = main.execute('wait_activities', dict(ids=['a1'], **args), {})
            self.assertTrue(out['timed_out'])
            self.assertAlmostEqual(out['waited_ms'] / 1000.0, expected, places=1)
            self.assertIn('再次调用', out['hint'])
            # Journal/result is only fetched once for the final snapshot, not on every 3s tick.
            self.assertEqual(result_mock.call_count, 1)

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


class ManagerAutonomyAndPromptTest(unittest.TestCase):
    def setUp(self):
        main.turn_states.clear()
        main.stop_event.clear()

    def tearDown(self):
        main.turn_states.clear()
        main.stop_event.clear()

    def hook_msg(self, hook, sid, event):
        return {
            'type': 'call', 'id': 'h1', 'method': 'hook', 'hook': hook,
            'payload': {
                'session': {'session_id': sid, 'workspace': '/tmp'},
                'event': dict(type=hook, **event),
            },
        }

    def before_model(self, sid, level, round_no):
        system = main.SYSTEM + '\nWorkspace: /tmp\nGlobal choice: ' + level
        msg = self.hook_msg('before_model', sid, {
            'round': round_no,
            'request': {'system': system, 'model': None, 'items': []},
        })
        return main.respond(msg)['data']['system']

    def test_before_model_injects_live_autonomy_and_keeps_system_cache_stable(self):
        def fake_rule_hook(msg, data=None):
            d = dict(data or {})
            base = d.get('system') or msg['payload']['event']['request']['system']
            d['system'] = base + '\n\n## 用户规则\n\n用户自定义规则'
            return d

        expected = {
            '低': '用户选择低自主',
            '中': '用户选择中自主',
            '高': '用户选择高自主',
        }
        with mock.patch.object(rules_engine, 'profile_of', return_value='manager'), \
                mock.patch.object(rules_engine, 'hook', side_effect=fake_rule_hook), \
                mock.patch.object(main, 'context_window', return_value=None):
            for level, contract_phrase in expected.items():
                s1 = self.before_model('m1', level, 1)
                s2 = self.before_model('m1', level, 2)
                self.assertEqual(s1, s2, 'system prompt must not carry changing round counters')
                block = main.autonomy_system_block(level)
                self.assertIn('## 当前自主契约（当前设置：' + level + '）', s1)
                self.assertIn(contract_phrase, s1)
                self.assertIn(block, s1)
                self.assertLess(s1.index(block), s1.index('用户自定义规则'))
                self.assertEqual(main.turn_states['m1']['model_round'], 2)
                self.assertEqual(main.turn_states['m1']['level'], level)

        with mock.patch.object(rules_engine, 'profile_of', return_value=None), \
                mock.patch.object(rules_engine, 'hook', side_effect=fake_rule_hook):
            task_system = self.before_model('task-1', '高', 1)
            self.assertNotIn('## 当前自主契约（', task_system)
            self.assertIn('用户自定义规则', task_system)

    def test_turn_state_is_per_session_and_turn_reset_is_isolated(self):
        def fake_hook(msg, data=None):
            return dict(data or {})

        with mock.patch.object(rules_engine, 'is_profile_session', side_effect=lambda sid, _: sid.startswith('mgr-')), \
                mock.patch.object(rules_engine, 'hook', side_effect=fake_hook):
            main.respond(self.hook_msg('turn_started', 'mgr-1', {'text': 'a'}))
            main.respond(self.hook_msg('turn_started', 'mgr-1', {'text': 'b'}))
            main.turn_states['mgr-1']['waves'] = 3
            main.respond(self.hook_msg('turn_started', 'mgr-2', {'text': 'other manager'}))
            self.assertEqual(main.turn_states['mgr-1']['waves'], 3, 'another session must not reset this session')
            self.assertEqual(main.turn_states['mgr-2']['waves'], 0)
            main.respond(self.hook_msg('turn_finished', 'mgr-2', {}))
            self.assertNotIn('mgr-2', main.turn_states)
            self.assertIn('mgr-1', main.turn_states)

    def test_dispatch_counts_waves_not_parallel_calls_and_has_no_small_level_quota(self):
        tasks = [{'id': 'a1', 'title': 'A', 'summary': ''}, {'id': 'a2', 'title': 'B', 'summary': ''}]
        current = {'level': '中'}

        def fake_api(path, data=None, method=None, timeout=8):
            if path == 'settings':
                return {'settings': {'profile_choices': {'manager': current['level']}}, 'profiles': {'m': {}}}
            return {'outcome': 'completed', 'reply': '部分完成'}

        with mock.patch.object(main, 'activities', return_value=tasks), \
                mock.patch.object(main, 'api', side_effect=fake_api):
            state = main.turn_states.setdefault('mgr', main.new_turn_state('中'))
            state['model_round'] = 1
            # Three parallel/async decisions in one model response are ONE supervision wave.
            first = [main.execute('dispatch', {'id': 'a1' if i % 2 == 0 else 'a2', 'text': '并行任务%d' % i, 'wait': False},
                                  {'session_id': 'mgr'})
                     for i in range(3)]
            self.assertEqual([x['supervision']['delegation_wave'] for x in first], [1, 1, 1])
            self.assertEqual(first[-1]['supervision']['dispatch_calls'], 3)
            for x in first:
                self.assertIn('自动唤醒', x['note'] + x['supervision']['hint'])

            # Medium used to hard-fail at 4 individual dispatch calls; now it can really follow up.
            for r in range(2, 13):
                state['model_round'] = r
                out = main.execute('dispatch', {'id': 'a1', 'text': '第%d批纠偏' % r, 'wait': True},
                                   {'session_id': 'mgr'})
            self.assertEqual(out['supervision']['delegation_wave'], 12)
            self.assertIn('当前中档', out['supervision']['hint'])
            self.assertNotIn('必须向用户汇报并等待确认', json.dumps(out, ensure_ascii=False))

            # High used to hard-fail at 12 dispatch calls; now it reaches 20 waves easily.
            current['level'] = '高'
            state = main.new_turn_state('高')
            main.turn_states['mgr'] = state
            for r in range(1, 21):
                state['model_round'] = r
                out = main.execute('dispatch', {'id': 'a1', 'text': '高自主第%d批' % r, 'wait': True},
                                   {'session_id': 'mgr'})
            self.assertEqual(out['supervision']['delegation_wave'], 20)
            self.assertEqual(out['supervision']['autonomy'], '高')
            self.assertIn('当前高档', out['supervision']['hint'])

            # Low guides via prompt consequences rather than hard-blocking a justified continuation.
            current['level'] = '低'
            state['model_round'] = 33
            out = main.execute('dispatch', {'id': 'a1', 'text': '低档新一批', 'wait': True}, {'session_id': 'mgr'})
            self.assertIn('当前低档', out['supervision']['hint'])

    def test_inflight_tracking_and_async_wait_resolution(self):
        task = {'id': 'a1', 'title': 'A', 'summary': ''}

        def fake_api(path, data=None, method=None, timeout=8):
            if path == 'settings':
                return {'settings': {'profile_choices': {'manager': '高'}}, 'profiles': {'m': {}}}
            return {'ok': True}

        with mock.patch.object(main, 'activities', return_value=[task]), \
                mock.patch.object(main, 'api', side_effect=fake_api):
            out = main.execute('dispatch', {'id': 'a1', 'text': '异步干活', 'wait': False}, {'session_id': 'mgr'})
            since_ms = out['dispatched_at_ms']
            self.assertEqual(out['supervision']['inflight_activity_ids'], ['a1'])
            self.assertIn('wait_activities', out['note'])

            done = {'id': 'a1', 'finished': True, 'running': False, 'outcome': 'completed',
                    'turn_started_ms': since_ms + 5, 'reply': '完成了'}
            with mock.patch.object(main, 'activity_result_for', return_value=done), \
                    mock.patch.object(main, 'sessions_snapshot',
                                      return_value=[{'id': 'mgr', 'status': 'running'}, {'id': 'a1', 'status': 'idle'}]):
                waited = main.execute('wait_activities',
                                      {'ids': ['a1'], 'since_ms': since_ms, 'timeout_s': 10},
                                      {'session_id': 'mgr'})
            self.assertTrue(waited['all_completed'])
            self.assertNotIn('inflight_activity_ids', waited)
            self.assertNotIn('a1', main.inflight_ids(main.turn_states['mgr']))

    def test_safety_fuse_is_only_a_fuse_and_allows_same_batch_parallelism(self):
        state = main.new_turn_state('高')
        state['model_round'] = 7
        state['waves'] = main.SAFETY_MAX_WAVES
        state['wave_keys'] = {('old', r) for r in range(main.SAFETY_MAX_WAVES - 1)}
        state['wave_keys'].add(('round', 7))
        # Additional parallel dispatch inside the already-counted batch is still fine.
        main.check_dispatch_fuse(state)
        # A brand-new wave after the fuse ceiling is refused with a factual non-confirmation message.
        state['model_round'] = 8
        with self.assertRaises(ValueError) as cm:
            main.check_dispatch_fuse(state)
        self.assertIn('不代表目标已验收', str(cm.exception))
        self.assertNotIn('必须向用户汇报并等待确认', str(cm.exception))

    def test_activity_result_keeps_sender_and_failed_partial_reply(self):
        calls = []

        def fake_api(path, data=None, method=None, timeout=8):
            calls.append(path)
            if path.endswith('/journal'):
                return [
                    {'kind': 'user', 'text': 'go', 'sender': 'manager', 'started_at_ms': 100},
                    {'kind': 'assistant', 'text': '已定位到一半：疑似在缓存层'},
                    {'kind': 'turn_finished', 'result': {'error': 'HTTP 402'}},
                ]
            return {'title': 'A', 'status': 'failed', 'last_error': 'HTTP 402'}

        with mock.patch.object(main, 'api', side_effect=fake_api):
            out = main.activity_result_for({'id': 'a1', 'title': 'A'})
        self.assertEqual(out['outcome'], 'failed')
        self.assertTrue(out['finished'])
        self.assertEqual(out['reply'], '')
        self.assertIn('已定位到一半', out['partial_reply'])
        self.assertEqual(out['last_message_sender'], 'manager')
        self.assertEqual(out['error'], 'HTTP 402')

    def test_wait_schema_and_timeout_clamp_are_explicit(self):
        tools = {t['name']: t for t in main.DESCRIPTION['tools']}
        prop = tools['wait_activities']['parameters']['properties']['timeout_s']
        self.assertEqual(prop['minimum'], 1)
        self.assertEqual(prop['maximum'], 900)
        fake_time = FakeTime()
        with mock.patch.object(main, 'time', fake_time), \
                mock.patch.object(main, 'sleep_interruptible', side_effect=fake_time.sleep), \
                mock.patch.object(main, 'sessions_snapshot', return_value=[{'id': 'a1', 'status': 'running'}]), \
                mock.patch.object(main, 'activities', return_value=[{'id': 'a1', 'title': 'A'}]), \
                mock.patch.object(main, 'activity_result_for',
                                  return_value={'id': 'a1', 'finished': False, 'running': True, 'outcome': None}):
            out = main.execute('wait_activities', {'ids': ['a1'], 'timeout_s': 1700}, {'session_id': 'mgr'})
        self.assertTrue(out['timed_out'])
        self.assertEqual(out['applied_timeout_s'], 900.0)
        self.assertEqual(out['still_running_ids'], ['a1'])
        self.assertIn('不是任务失败', out['hint'])
        self.assertIn('再次调用', out['hint'])

    def test_wait_activities_early_return_and_manager_cancel_abort(self):
        task = [{'id': 'a1', 'title': 'A'}]
        # 1) Default window is long, but completing early returns right away (no full-window sleep).
        fake_time = FakeTime()
        ticks = []

        def snapshot_then_idle():
            ticks.append(1)
            status = 'running' if len(ticks) <= 3 else 'idle'
            return [{'id': 'mgr', 'status': 'running'}, {'id': 'a1', 'status': status}]

        done = {'id': 'a1', 'finished': True, 'running': False, 'outcome': 'completed',
                'turn_started_ms': 1, 'reply': '终于完成'}
        with mock.patch.object(main, 'time', fake_time), \
                mock.patch.object(main, 'sleep_interruptible', side_effect=fake_time.sleep), \
                mock.patch.object(main, 'sessions_snapshot', side_effect=snapshot_then_idle), \
                mock.patch.object(main, 'activities', return_value=task), \
                mock.patch.object(main, 'activity_result_for', return_value=done) as result_mock:
            out = main.execute('wait_activities', {'ids': ['a1']}, {'session_id': 'mgr'})
        self.assertTrue(out['all_completed'])
        self.assertAlmostEqual(out['waited_ms'] / 1000.0, 9.0, places=1)
        self.assertEqual(result_mock.call_count, 1)
        self.assertNotIn('applied_timeout_s', out)

        # 2) Manager's own turn cancelled -> Python wait thread notices and exits immediately.
        with mock.patch.object(main, 'sessions_snapshot',
                               return_value=[{'id': 'mgr', 'status': 'idle'}, {'id': 'a1', 'status': 'running'}]), \
                mock.patch.object(main, 'activities', return_value=task), \
                mock.patch.object(main, 'activity_result_for') as result_mock2:
            aborted = main.execute('wait_activities', {'ids': ['a1']}, {'session_id': 'mgr'})
        self.assertTrue(aborted.get('aborted'))
        self.assertFalse(aborted['timed_out'])
        self.assertIn('未受影响', aborted['hint'])
        result_mock2.assert_not_called()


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
