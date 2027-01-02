import os
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
import urllib.parse
from unittest import mock

_TMP = tempfile.mkdtemp(prefix='nori-manager-skills-test-')
os.environ['NORI_PLUGIN_DATA'] = os.path.join(_TMP, 'data')
sys.path.insert(0, str(Path(__file__).resolve().parent))

import main  # noqa: E402
import rules_engine  # noqa: E402


class CreateAndActivitiesTest(unittest.TestCase):
    def setUp(self):
        rules_engine.sessions_cache['at'] = 123.0
        rules_engine.sessions_cache['items'] = []

    def tearDown(self):
        rules_engine.sessions_cache['at'] = 0.0
        rules_engine.sessions_cache['items'] = []

    def test_create_activity_with_group_and_skills(self):
        posts = []

        def fake_api(path, data=None, method=None, timeout=8):
            if path == 'sessions' and (method in (None, 'POST')) and data is not None:
                posts.append(data)
                return {'id': 'new-1', 'title': data['title'], 'workspace': data['workspace'], 'group': data.get('group')}
            if path == 'sessions':
                return [{'id': 'old-1', 'title': '已有', 'workspace': data.get('workspace') if data else None, 'summary': 's'}]
            raise AssertionError('unexpected api: %r' % (path,))

        # create_activity calls api('sessions', body) with data=body and existing lookup via activities()
        with mock.patch.object(main, 'api', side_effect=fake_api), \
                mock.patch.object(main, 'activities', return_value=[{'id': 'old-1', 'title': '同目录', 'workspace': tempfile.gettempdir(), 'summary': 'x', 'status': 'idle'}]):
            out = main.execute('create_activity', {
                'title': '并行任务A', 'workspace': tempfile.gettempdir(),
                'group': '批次1', 'skills': ['manager:team-topology', 'plugin-x:tool'],
            }, {})

        self.assertEqual(len(posts), 1)
        self.assertEqual(posts[0]['group'], '批次1')
        self.assertEqual(posts[0]['skills'], ['manager:team-topology', 'plugin-x:tool'])
        self.assertEqual(posts[0]['title'], '并行任务A')
        self.assertIn('id', out)
        self.assertIn('existing_workspace_activities', out)
        self.assertEqual(rules_engine.sessions_cache['at'], 0.0)

    def test_create_activity_without_group_or_skills_keeps_legacy_body(self):
        posts = []

        def fake_api(path, data=None, method=None, timeout=8):
            if path == 'sessions' and data is not None:
                posts.append(dict(data))
                return {'id': 'new-2', 'title': data['title']}
            raise AssertionError('unexpected api: %r %r' % (path, data))

        with mock.patch.object(main, 'api', side_effect=fake_api), \
                mock.patch.object(main, 'activities', return_value=[]):
            main.execute('create_activity', {'title': '普通', 'workspace': tempfile.gettempdir(), 'group': '', 'skills': []}, {})

        self.assertEqual(posts, [{'title': '普通', 'workspace': str(Path(tempfile.gettempdir()).resolve())}])
        self.assertEqual(rules_engine.sessions_cache['at'], 0.0)

    def test_activities_function_filters_archived(self):
        raw = [
            {'id': 'a1', 'title': '活跃'},
            {'id': 'a2', 'title': '归档', 'archived': True},
            {'id': 'm1', 'title': '管家', 'profile': 'manager'},
        ]
        with mock.patch.object(main, 'api', return_value=raw) as api_mock:
            result = main.activities()
        self.assertEqual(result, [{'id': 'a1', 'title': '活跃'}])
        api_mock.assert_called_once_with('sessions')

    def test_activities_tool_group_and_include_archived(self):
        raw = [
            {'id': 'a1', 'title': '后端开发', 'group': '后端', 'summary': 'api'},
            {'id': 'a2', 'title': '后端旧任务', 'group': '后端', 'archived': True, 'summary': 'old'},
            {'id': 'a3', 'title': '前端开发', 'group': '前端', 'summary': 'ui'},
            {'id': 'm1', 'title': 'Manager', 'profile': 'manager', 'group': '后端'},
        ]
        with mock.patch.object(main, 'api', return_value=raw):
            default_out = main.execute('activities', {'group': '后端'}, {})
            self.assertEqual([s['id'] for s in default_out], ['a1'])

            incl_out = main.execute('activities', {'group': '后端', 'include_archived': True}, {})
            self.assertEqual([s['id'] for s in incl_out], ['a1', 'a2'])

            query_out = main.execute('activities', {'include_archived': True, 'query': 'ui'}, {})
            self.assertEqual([s['id'] for s in query_out], ['a3'])

        # Default path still uses mockable activities()
        with mock.patch.object(main, 'activities', return_value=[{'id': 'x1', 'title': 'mock活动'}]) as act_mock, \
                mock.patch.object(main, 'api') as api_mock:
            out = main.execute('activities', {'query': 'mock'}, {})
            self.assertEqual([s['id'] for s in out], ['x1'])
            act_mock.assert_called_once_with()
            api_mock.assert_not_called()


class ListSkillsTest(unittest.TestCase):
    def test_filter_sort_and_fields(self):
        items = [
            {'id': 'b:two', 'name': 'Beta', 'description': '代码审查', 'plugin_id': 'b', 'origin': 'plugin',
             'tools': ['t1'], 'priority': 20, 'default_enabled': False, 'prompt_chars': 500, 'prompt': 'SECRET'},
            {'id': 'a:one', 'name': 'Alpha', 'description': '规则编写', 'plugin_id': 'a', 'origin': 'plugin',
             'tools': [], 'priority': 10, 'default_enabled': True, 'prompt_chars': 100, 'prompt': 'SECRET'},
            {'id': 'c:three', 'name': None, 'description': '规则辅助', 'plugin_id': None, 'origin': 'local',
             'tools': None, 'priority': None, 'default_enabled': False, 'prompt_chars': 50, 'prompt': 'SECRET'},
        ]
        with mock.patch.object(main, 'api', return_value=items) as api_mock:
            out = main.execute('list_skills', {'query': '规则'}, {})

        api_mock.assert_called_once_with('skills', timeout=10)
        self.assertEqual([s['id'] for s in out], ['c:three', 'a:one'])
        for s in out:
            self.assertNotIn('prompt', s)
            self.assertIn('prompt_chars', s)
            self.assertIn('default_enabled', s)
        self.assertEqual(out[1]['tools'], [])
        self.assertEqual(out[0]['tools'], [])

    def test_include_prompt_url_encodes_colon(self):
        items = [
            {'id': 'manager:team-topology', 'name': '拓扑', 'description': '角色', 'priority': 20, 'prompt_chars': 10},
            {'id': 'a/b:c', 'name': '特殊', 'description': '编码', 'priority': 10, 'prompt_chars': 10},
        ]
        seen = []

        def fake_api(path, data=None, method=None, timeout=8):
            seen.append((path, timeout))
            if path == 'skills':
                return items
            if path.startswith('skills/'):
                return {'id': path, 'prompt': '正文 of ' + path}
            raise AssertionError('unexpected path ' + path)

        with mock.patch.object(main, 'api', side_effect=fake_api):
            out = main.execute('list_skills', {'include_prompt': True}, {})

        detail_paths = [p for p, _ in seen if p != 'skills']
        self.assertEqual(detail_paths, [
            'skills/' + urllib.parse.quote('a/b:c', safe=''),
            'skills/' + urllib.parse.quote('manager:team-topology', safe=''),
        ])
        self.assertNotIn('skills/a%2Fb%3Ac', ['skills/a/b:c'])
        self.assertIn('%3A', detail_paths[1])
        self.assertNotIn('manager:team-topology', detail_paths[1].replace('%3A', ''))
        self.assertTrue(all(s.get('prompt', '').startswith('正文 of ') for s in out))

    def test_include_prompt_caps_at_8_and_error_wrapped(self):
        items = [{'id': 's:%d' % i, 'name': 'n%d' % i, 'description': 'd', 'priority': i} for i in range(12)]
        calls = []

        def fake_api(path, data=None, method=None, timeout=8):
            calls.append(path)
            if path == 'skills':
                return items
            return {'prompt': 'p'}

        with mock.patch.object(main, 'api', side_effect=fake_api):
            out = main.execute('list_skills', {'include_prompt': True}, {})
        self.assertEqual(len(out), 12)
        self.assertEqual(len([p for p in calls if p != 'skills']), 8)
        self.assertNotIn('prompt', out[8])

        def fail_detail(path, data=None, method=None, timeout=8):
            if path == 'skills':
                return items[:1]
            raise ValueError('HTTP 500 boom')

        with mock.patch.object(main, 'api', side_effect=fail_detail):
            with self.assertRaises(ValueError) as cm:
                main.execute('list_skills', {'include_prompt': True}, {})
        self.assertIn('500', str(cm.exception))

        with mock.patch.object(main, 'api', side_effect=ValueError('HTTP 503 down')):
            with self.assertRaises(ValueError):
                main.execute('list_skills', {}, {})


class ConfigureActivityTest(unittest.TestCase):
    def setUp(self):
        rules_engine.sessions_cache['at'] = 999.0
        self.sessions = [
            {'id': 'a1', 'title': '普通1', 'group': '旧组', 'archived': False, 'skills': ['s1', 's2']},
            {'id': 'a2', 'title': '归档1', 'group': '旧组', 'archived': True, 'skills': []},
            {'id': 'm1', 'title': 'Manager', 'profile': 'manager', 'skills': ['x']},
        ]
        self.patches = []

    def tearDown(self):
        rules_engine.sessions_cache['at'] = 0.0

    def _fake_api(self, path, data=None, method=None, timeout=8):
        if path == 'sessions' and method is None and data is None:
            return self.sessions
        if method == 'PATCH' and path.startswith('sessions/'):
            sid = path.split('/', 1)[1]
            self.patches.append((sid, dict(data), method, timeout))
            target = next(s for s in self.sessions if s['id'] == sid)
            merged = dict(target)
            if 'group' in data:
                merged['group'] = data['group'] or None
            merged.update({k: v for k, v in data.items() if k != 'group'})
            return merged
        raise AssertionError('unexpected api %r %r %r' % (path, data, method))

    def test_regular_activity_group_archive_skills_patch(self):
        with mock.patch.object(main, 'api', side_effect=self._fake_api):
            out = main.execute('configure_activity', {
                'id': 'a1', 'group': '', 'archived': True, 'skills': ['s2', 's3'],
            }, {'session_id': 'm1'})

        self.assertEqual(len(self.patches), 1)
        sid, body, method, timeout = self.patches[0]
        self.assertEqual(sid, 'a1')
        self.assertEqual(body, {'group': '', 'archived': True, 'skills': ['s2', 's3']})
        self.assertEqual(method, 'PATCH')
        self.assertEqual(timeout, 15)
        self.assertTrue(out['ok'])
        self.assertIsNone(out['group'])
        self.assertTrue(out['archived'])
        self.assertEqual(out['skills'], ['s2', 's3'])
        self.assertIn('下一次模型调用', out['note'])
        self.assertIn('立即生效', out['note'])
        self.assertEqual(rules_engine.sessions_cache['at'], 0.0)

    def test_unarchive_archived_activity_allowed(self):
        with mock.patch.object(main, 'api', side_effect=self._fake_api):
            out = main.execute('configure_activity', {'id': 'a2', 'archived': False}, {})
        self.assertTrue(out['ok'])
        self.assertFalse(out['archived'])
        self.assertEqual(self.patches[0][1], {'archived': False})

    def test_add_and_remove_skills_merge(self):
        with mock.patch.object(main, 'api', side_effect=self._fake_api):
            main.execute('configure_activity', {
                'id': 'a1', 'add_skills': ['s2', 's3'], 'remove_skills': ['s1'],
            }, {})
        self.assertEqual(self.patches[0][1], {'skills': ['s2', 's3']})

    def test_self_only_skills_and_add_remove(self):
        def fake_api(path, data=None, method=None, timeout=8):
            if path == 'sessions/m1' and method is None:
                return self.sessions[2]
            if path == 'sessions/m1' and method == 'PATCH':
                self.patches.append(('m1', dict(data), method, timeout))
                return {'id': 'm1', 'skills': data['skills']}
            raise AssertionError('unexpected api %r' % path)

        with mock.patch.object(main, 'api', side_effect=fake_api):
            out = main.execute('configure_activity', {'id': 'm1', 'add_skills': ['manager:rules-authoring']}, {'session_id': 'm1'})
            self.assertEqual(self.patches[-1][1], {'skills': ['x', 'manager:rules-authoring']})
            self.assertEqual(out['skills'], ['x', 'manager:rules-authoring'])

            out2 = main.execute('configure_activity', {'id': 'm1', 'skills': ['only']}, {'session_id': 'm1'})
            self.assertEqual(self.patches[-1][1], {'skills': ['only']})
            self.assertEqual(out2['skills'], ['only'])

            with self.assertRaises(ValueError):
                main.execute('configure_activity', {'id': 'm1', 'archived': True}, {'session_id': 'm1'})
            with self.assertRaises(ValueError):
                main.execute('configure_activity', {'id': 'm1', 'group': 'g', 'skills': ['a']}, {'session_id': 'm1'})
        self.assertEqual(len(self.patches), 2)

    def test_invalid_combinations_and_missing_target(self):
        with mock.patch.object(main, 'api', side_effect=self._fake_api):
            with self.assertRaises(ValueError):
                main.execute('configure_activity', {'id': 'a1'}, {})
            with self.assertRaises(ValueError):
                main.execute('configure_activity', {'id': 'a1', 'skills': ['s'], 'add_skills': ['s2']}, {})
            with self.assertRaises(ValueError):
                main.execute('configure_activity', {'id': 'a1', 'skills': ['s'], 'remove_skills': ['s2']}, {})
            # Manager profile session is not a normal activity
            with self.assertRaises(ValueError):
                main.execute('configure_activity', {'id': 'm1', 'group': 'g'}, {'session_id': 'other-mgr'})
            with self.assertRaises(ValueError):
                main.execute('configure_activity', {'id': 'missing', 'group': 'g'}, {})
        self.assertEqual(self.patches, [])


class GroupActivitiesTest(unittest.TestCase):
    def test_filter_intersection_and_partial_failure(self):
        sessions = [
            {'id': 'a1', 'group': 'g1'},
            {'id': 'a2', 'group': 'g1'},
            {'id': 'a3', 'group': 'g2'},
            {'id': 'm1', 'profile': 'manager', 'group': 'g1'},
        ]
        patched = []

        def fake_api(path, data=None, method=None, timeout=8):
            if path == 'sessions' and data is None:
                return sessions
            if method == 'PATCH':
                sid = path.split('/', 1)[1]
                if sid == 'a2':
                    raise ValueError('HTTP 409 busy: running')
                patched.append((sid, dict(data)))
                return {'id': sid, **data}
            raise AssertionError('unexpected api %r' % path)

        with mock.patch.object(main, 'api', side_effect=fake_api):
            out = main.execute('group_activities', {
                'ids': ['a1', 'a2', 'm1'], 'source_group': 'g1', 'target_group': '新组', 'archived': True,
            }, {})

        self.assertFalse(out['ok'])
        self.assertEqual(out['updated'], ['a1'])
        self.assertEqual(len(out['failed']), 1)
        self.assertEqual(out['failed'][0]['id'], 'a2')
        self.assertIn('409', out['failed'][0]['error'])
        self.assertEqual(patched, [('a1', {'group': '新组', 'archived': True})])
        self.assertEqual(out['note'], '分组/归档立即生效')

    def test_source_group_and_dissolve(self):
        sessions = [{'id': 'a1', 'group': '旧'}, {'id': 'a2', 'group': '旧'}, {'id': 'a3', 'group': '别'}]
        bodies = []

        def fake_api(path, data=None, method=None, timeout=8):
            if path == 'sessions' and data is None:
                return sessions
            bodies.append((path, dict(data)))
            return {}

        with mock.patch.object(main, 'api', side_effect=fake_api):
            out = main.execute('group_activities', {'source_group': '旧', 'target_group': ''}, {})
        self.assertTrue(out['ok'])
        self.assertEqual(out['updated'], ['a1', 'a2'])
        self.assertEqual(bodies, [('sessions/a1', {'group': ''}), ('sessions/a2', {'group': ''})])

    def test_missing_required_params(self):
        with mock.patch.object(main, 'api') as api_mock:
            with self.assertRaises(ValueError):
                main.execute('group_activities', {'ids': ['a1']}, {})
            with self.assertRaises(ValueError):
                main.execute('group_activities', {'target_group': 'g'}, {})
            with self.assertRaises(ValueError):
                main.execute('group_activities', {}, {})
            api_mock.assert_not_called()


class RulesEngineSessionTest(unittest.TestCase):
    def tearDown(self):
        rules_engine.sessions_cache['at'] = 0.0
        rules_engine.sessions_cache['items'] = []

    def test_defaults_and_independent_skills_copy(self):
        items = [
            {'id': 'plain', 'profile': None},
            {'id': 'rich', 'profile': 'manager', 'group': '治理', 'archived': True, 'skills': ['a', 'b']},
        ]
        with mock.patch.object(rules_engine, 'sessions', return_value=items):
            s1 = rules_engine.Session({'session_id': 'plain'})
            self.assertIsNone(s1.group)
            self.assertFalse(s1.archived)
            self.assertEqual(s1.skills, [])

            r1 = rules_engine.Session({'session_id': 'rich'})
            self.assertEqual(r1.group, '治理')
            self.assertTrue(r1.archived)
            self.assertEqual(r1.skills, ['a', 'b'])
            r1.skills.append('mutated')
            r2 = rules_engine.Session({'session_id': 'rich'})
            self.assertEqual(r2.skills, ['a', 'b'])
            self.assertEqual(items[1]['skills'], ['a', 'b'])

    def test_missing_session_defaults(self):
        with mock.patch.object(rules_engine, 'sessions', return_value=[]):
            s = rules_engine.Session({'session_id': 'ghost'})
        self.assertIsNone(s.group)
        self.assertFalse(s.archived)
        self.assertEqual(s.skills, [])
        self.assertIsNone(s.profile)

    def test_hook_refresh_updates_group_archived_skills_without_extra_http(self):
        rules_engine.sessions_cache['at'] = 0.0
        rules_engine.sessions_cache['items'] = []
        http_calls = []

        def fake_api(path, data=None, method=None, timeout=5):
            http_calls.append(path)
            return [{'id': 's1', 'profile': None, 'group': '新组', 'archived': True, 'skills': ['k1']}]

        with mock.patch.object(rules_engine, 'api', side_effect=fake_api), \
                mock.patch.object(rules_engine, 'load'), \
                mock.patch.object(rules_engine, '_form', []), \
                mock.patch.object(rules_engine, '_code', {}), \
                mock.patch.object(rules_engine, '_code_handlers', {}):
            rules_engine.Session({'session_id': 's1'})
            self.assertEqual(len(http_calls), 1)
            data = rules_engine.hook({'hook': 'turn_started', 'payload': {
                'session': {'session_id': 's1'},
                'event': {'type': 'turn_started'},
            }})
        self.assertEqual(data, {})
        self.assertEqual(http_calls, ['sessions', 'sessions'])


class DescribeContractTest(unittest.TestCase):
    def test_tools_and_skills_and_system(self):
        names = [t['name'] for t in main.DESCRIPTION['tools']]
        self.assertEqual(len(names), 14)
        self.assertEqual(len(set(names)), 14)
        for required in ('create_activity', 'activities', 'list_skills', 'configure_activity', 'group_activities'):
            self.assertIn(required, names)
        for t in main.DESCRIPTION['tools']:
            self.assertFalse(t['parameters'].get('additionalProperties', True))

        self.assertNotIn('prompts', main.DESCRIPTION)
        skills = main.DESCRIPTION.get('skills')
        self.assertIsInstance(skills, list)
        self.assertEqual([s['id'] for s in skills], ['rules-authoring', 'team-topology', 'context-consolidation'])
        for s, prio in zip(skills, (10, 20, 30)):
            self.assertIs(s['default_enabled'], False)
            self.assertEqual(s['priority'], prio)
            self.assertTrue(s['name'])
            self.assertTrue(s['description'])
            self.assertGreater(len(s['prompt']), 200)
        self.assertIn('@when_context', skills[0]['prompt'])
        self.assertIn('@on', skills[0]['prompt'])

        self.assertIn('你是 Manager', main.SYSTEM)
        self.assertLess(len(main.SYSTEM), 6000)
        self.assertIn('manager:rules-authoring', main.SYSTEM)
        self.assertIn('manager:team-topology', main.SYSTEM)
        self.assertIn('manager:context-consolidation', main.SYSTEM)

        activities_tool = next(t for t in main.DESCRIPTION['tools'] if t['name'] == 'activities')
        self.assertEqual(activities_tool['parameters']['properties']['include_archived']['type'], 'boolean')
        create_tool = next(t for t in main.DESCRIPTION['tools'] if t['name'] == 'create_activity')
        self.assertEqual(create_tool['parameters']['properties']['skills']['type'], 'array')
        self.assertEqual(create_tool['parameters']['required'], ['title', 'workspace'])


if __name__ == '__main__':
    try:
        unittest.main()
    finally:
        shutil.rmtree(_TMP, ignore_errors=True)
