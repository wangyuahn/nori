"""Offline end-to-end check of autonomy contracts and multi-wave supervision.

Build once first: `cargo build -p nori-cli`, then run
`python3 plugins/manager/test_autonomy_loop.py`.
"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time
from urllib.error import URLError
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parents[2]
CLI = ROOT / 'target/debug/nori'
HIGH_WAVES = 14


def text_of(message):
    content = message.get('content')
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        return ''.join(part.get('text', '') for part in content if isinstance(part, dict))
    return ''


def tool_call(call_id, name, args):
    return {
        'tool_calls': [{
            'index': 0, 'id': call_id, 'type': 'function',
            'function': {'name': name, 'arguments': json.dumps(args, ensure_ascii=False)},
        }],
    }


def last_phase_user(messages):
    indices = [
        i for i, m in enumerate(messages)
        if m.get('role') == 'user' and not m.get('name') and text_of(m).startswith('phase-')
    ]
    idx = indices[-1]
    return idx, text_of(messages[idx])


class FakeProvider(BaseHTTPRequestHandler):
    state = {'requests': [], 'task_id': None}
    workspace = ''
    lock = threading.Lock()

    def log_message(self, *_args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        messages = body['messages']
        is_manager = '你是 Manager' in text_of(messages[0])
        delta = self.plan_manager(messages) if is_manager else self.plan_task(messages)
        with self.lock:
            self.state['requests'].append((is_manager, body))
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        payload = json.dumps({'choices': [{'delta': delta}]}, ensure_ascii=False)
        self.wfile.write(('data: ' + payload + '\n\ndata: [DONE]\n\n').encode())

    def plan_manager(self, messages):
        idx, phase = last_phase_user(messages)
        after = messages[idx + 1:]
        step = sum(1 for m in after if m.get('role') == 'assistant')
        tool_results = []
        for m in after:
            if m.get('role') == 'tool':
                try:
                    value = json.loads(text_of(m))
                except Exception:
                    continue
                if isinstance(value, dict):
                    tool_results.append(value)
                    if value.get('title') == '项目主力' and value.get('id'):
                        self.state['task_id'] = value['id']
        target = self.state['task_id']
        tag = phase + '-' + str(step)

        if phase == 'phase-medium':
            if step == 0:
                return tool_call(tag, 'create_activity', {'title': '项目主力', 'workspace': self.workspace})
            if step == 1:
                return tool_call(tag, 'dispatch', {'id': target, 'text': '第一批：先做核心部分', 'wait': False})
            if step == 2:
                last_async = next(v for v in reversed(tool_results) if v.get('dispatched_async'))
                return tool_call(tag, 'wait_activities', {
                    'ids': [target], 'since_ms': last_async['dispatched_at_ms'], 'timeout_s': 60,
                })
            if step == 3:
                return tool_call(tag, 'dispatch', {
                    'id': target, 'text': '第二批：根据上一批结果补齐并自测，不必等用户确认', 'wait': True,
                })
            return {'content': 'medium-final：两轮调控后交付成品'}

        if phase == 'phase-high':
            if step < HIGH_WAVES:
                return tool_call(tag, 'dispatch', {
                    'id': target, 'text': '高自主第%d批调控与纠偏' % (step + 1), 'wait': True,
                })
            return {'content': 'high-final：完成全部多轮调控'}

        if phase == 'phase-low':
            if step == 0:
                return tool_call(tag, 'dispatch', {'id': target, 'text': '低自主第一批', 'wait': True})
            return {'content': 'low-final：完成第一批，等待用户选择'}

        raise AssertionError('unexpected phase ' + phase)

    def plan_task(self, messages):
        user_msgs = [m for m in messages if m.get('role') == 'user']
        if len(user_msgs) == 1:
            return {'content': '第一批代码已写好；有一个执行细节：测试跑通了，是否继续自测？'}
        return {'content': '本轮已完成并自测通过（第 %d 次派发）' % len(user_msgs)}


def main():
    if not CLI.exists():
        raise SystemExit('Build target/debug/nori first: cargo build -p nori-cli')

    with tempfile.TemporaryDirectory(prefix='nori-autonomy-e2e-') as home:
        FakeProvider.workspace = home
        FakeProvider.state = {'requests': [], 'task_id': None}
        provider = ThreadingHTTPServer(('127.0.0.1', 0), FakeProvider)
        threading.Thread(target=provider.serve_forever, daemon=True).start()

        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]

        env = dict(
            os.environ,
            NORI_HOME=home,
            NORI_API_BASE='http://127.0.0.1:%d' % provider.server_port,
            NORI_API_KEY='offline',
            NORI_MODEL='fake-model',
        )
        subprocess.run([str(CLI), 'pkg', 'link', str(ROOT / 'plugins/manager')], env=env, check=True,
                       stdout=subprocess.DEVNULL)
        process = subprocess.Popen(
            [str(CLI), 'serve', '--port', str(port), '--workspace', home],
            env=env, stdout=subprocess.DEVNULL,
        )

        def api(path, data=None, method=None):
            req = Request(
                'http://127.0.0.1:%d/api/%s' % (port, path),
                None if data is None else json.dumps(data).encode(),
                {'Content-Type': 'application/json'}, method=method,
            )
            with urlopen(req, timeout=60) as response:
                return json.load(response)

        try:
            for _ in range(200):
                try:
                    if 'manager' in api('settings').get('profiles', {}):
                        break
                except URLError:
                    pass
                time.sleep(0.05)
            else:
                raise AssertionError('server / manager profile did not become ready')

            manager = api('sessions', {'profile': 'manager', 'title': 'Manager', 'workspace': home})
            route = 'sessions/' + manager['id']
            for level, phase in (('中', 'phase-medium'), ('高', 'phase-high'), ('低', 'phase-low')):
                api('settings', {'profile_choices': {'manager': level}}, 'PATCH')
                result = api(route + '/messages', {'text': phase, 'wait': True})
                assert result.get('outcome') == 'completed', (level, result)
                assert phase.split('-')[1] in result['reply'], (level, result)

            manager_reqs = [body for is_m, body in FakeProvider.state['requests'] if is_m]
            assert len(manager_reqs) == 5 + (HIGH_WAVES + 1) + 2, len(manager_reqs)

            def bodies_for(marker):
                return [body for body in manager_reqs if last_phase_user(body['messages'])[1] == marker]

            med_bodies = bodies_for('phase-medium')
            high_bodies = bodies_for('phase-high')
            low_bodies = bodies_for('phase-low')
            med_sys = [text_of(b['messages'][0]) for b in med_bodies]
            high_sys = [text_of(b['messages'][0]) for b in high_bodies]
            low_sys = [text_of(b['messages'][0]) for b in low_bodies]
            assert len(med_sys) == 5 and all('当前自主契约（当前设置：中）' in s for s in med_sys)
            assert len(high_sys) == HIGH_WAVES + 1 and all('当前自主契约（当前设置：高）' in s for s in high_sys)
            assert len(set(high_sys)) == 1, 'high autonomy system prompt changed across rounds (breaks cache)'
            assert len(low_sys) == 2 and all('当前自主契约（当前设置：低）' in s for s in low_sys)

            def dispatch_waves(body):
                idx, _ = last_phase_user(body['messages'])
                waves = []
                for m in body['messages'][idx + 1:]:
                    if m.get('role') != 'tool':
                        continue
                    try:
                        parsed = json.loads(text_of(m))
                    except Exception:
                        continue
                    if isinstance(parsed, dict) and isinstance(parsed.get('supervision'), dict) \
                            and 'delegation_wave' in parsed['supervision']:
                        waves.append(parsed['supervision']['delegation_wave'])
                return waves

            # Medium wave 1 (async) + wave 2 (sync follow-up) stayed separate across async waits.
            assert dispatch_waves(med_bodies[-1]) == [1, 2], dispatch_waves(med_bodies[-1])
            assert dispatch_waves(high_bodies[-1]) == list(range(1, HIGH_WAVES + 1))

            task_sessions = [s for s in api('sessions') if not s.get('profile')]
            assert len(task_sessions) == 1, task_sessions
            task_items = api('sessions/' + task_sessions[0]['id'] + '/context')['items']
            from_manager = [i for i in task_items if i.get('sender') == 'manager']
            assert len(from_manager) == 2 + HIGH_WAVES + 1, len(from_manager)

            print('OK: live autonomy switching, medium/high multi-wave loops, prompt cache stability')
        finally:
            process.terminate()
            process.wait(timeout=10)
            provider.shutdown()


if __name__ == '__main__':
    main()
