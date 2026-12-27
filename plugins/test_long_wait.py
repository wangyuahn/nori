"""Offline end-to-end checks for Manager's 15-minute wait_activities windows and hot-reload safety.

Requires `cargo build -p nori-cli`. Run with `python3 -B plugins/test_long_wait.py`.
The test copies Manager into a temp directory and uses a temp NORI_HOME so package watchers
neither observe the test's own writes nor touch any real user data.
"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import threading
import time
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parents[1]
CLI = ROOT / 'target/debug/nori'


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
    workspace = ''

    def log_message(self, *_args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        messages = body['messages']
        delta = self.plan_manager(messages) if '你是 Manager' in text_of(messages[0]) else self.plan_task(messages)
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        payload = json.dumps({'choices': [{'delta': delta}]}, ensure_ascii=False)
        self.wfile.write(('data: ' + payload + '\n\ndata: [DONE]\n\n').encode())

    @staticmethod
    def task_id(messages):
        for m in reversed(messages):
            if m.get('role') == 'tool':
                try:
                    value = json.loads(text_of(m))
                    if isinstance(value, dict) and value.get('title') == '主力项目':
                        return value['id']
                except Exception:
                    continue
        raise AssertionError('task id not found in context')

    def plan_manager(self, messages):
        _, phase = last_phase_user(messages)
        after = messages[last_phase_user(messages)[0] + 1:]
        step = sum(1 for m in after if m.get('role') == 'assistant')
        tool_results = []
        for m in after:
            if m.get('role') == 'tool':
                try:
                    value = json.loads(text_of(m))
                    if isinstance(value, dict):
                        tool_results.append(value)
                except Exception:
                    continue

        if phase == 'phase-setup':
            if step == 0:
                return tool_call('setup-create', 'create_activity', {'title': '主力项目', 'workspace': self.workspace})
            return {'content': 'setup-ok'}

        if phase in ('phase-long-ok', 'phase-long-cancel', 'phase-hot-reload'):
            tag = phase.replace('phase-', '')
            target = self.task_id(messages)
            if step == 0:
                return tool_call(tag + '-d', 'dispatch', {'id': target, 'text': f'task-{tag}-slow', 'wait': False})
            if step == 1:
                last_async = next(v for v in reversed(tool_results) if v.get('dispatched_async'))
                # Omit timeout_s: default window must be 900s, not 60s.
                return tool_call(tag + '-w', 'wait_activities', {
                    'ids': [target], 'since_ms': last_async['dispatched_at_ms'],
                })
            return {'content': f'{tag}-final-ok'}

        if phase == 'phase-after-cancel':
            return {'content': 'alive-after-cancel'}
        raise AssertionError('unexpected phase ' + phase)

    def plan_task(self, messages):
        # Ignore core [harness] round_summary user notes; track the latest Manager dispatch only.
        idx = max(
            i for i, m in enumerate(messages)
            if m.get('role') == 'user' and text_of(m).startswith('task-')
        )
        instruction = text_of(messages[idx])
        has_tool = any(m.get('role') == 'tool' for m in messages[idx + 1:])
        seconds = 6 if 'long-ok' in instruction else (30 if 'long-cancel' in instruction else 20)
        if not has_tool:
            return tool_call(f'task-sleep-{seconds}', 'bash', {'command': f'sleep {seconds} && echo DONE'})
        return {'content': f'TASK_DONE_{seconds}'}


def main():
    if not CLI.exists():
        raise SystemExit('Build target/debug/nori first: cargo build -p nori-cli')
    provider = ThreadingHTTPServer(('127.0.0.1', 0), FakeProvider)
    threading.Thread(target=provider.serve_forever, daemon=True).start()

    with tempfile.TemporaryDirectory(prefix='nori-long-wait-e2e-') as tmp:
        pkg = Path(tmp) / 'pkg-manager'
        shutil.copytree(ROOT / 'plugins/manager', pkg, ignore=shutil.ignore_patterns('__pycache__', 'test_*.py'))
        FakeProvider.workspace = tmp

        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        home = str(Path(tmp) / 'home')
        os.makedirs(home)
        env = dict(
            os.environ,
            NORI_HOME=home,
            NORI_API_BASE='http://127.0.0.1:%d' % provider.server_port,
            NORI_API_KEY='offline',
            NORI_MODEL='fake-model',
        )
        subprocess.run([str(CLI), 'pkg', 'link', str(pkg)], env=env, check=True, stdout=subprocess.DEVNULL)
        process = subprocess.Popen(
            [str(CLI), 'serve', '--port', str(port), '--workspace', tmp],
            env=env, stdout=subprocess.DEVNULL,
        )

        def api(path, data=None, method=None, timeout=30):
            req = Request(
                'http://127.0.0.1:%d/api/%s' % (port, path),
                None if data is None else json.dumps(data).encode(),
                {'Content-Type': 'application/json'}, method=method,
            )
            with urlopen(req, timeout=timeout) as response:
                return json.load(response)

        def wait_tool_call_in_journal(session_id, call_id, timeout_s=15):
            deadline = time.monotonic() + timeout_s
            while time.monotonic() < deadline:
                entries = api('sessions/' + session_id + '/journal')
                if any(e.get('kind') == 'tool_call' and e.get('id') == call_id for e in entries):
                    return True
                time.sleep(0.1)
            return False

        try:
            for _ in range(200):
                try:
                    if 'manager' in api('settings').get('profiles', {}):
                        break
                except Exception:
                    pass
                time.sleep(0.05)
            manager = api('sessions', {'profile': 'manager', 'title': 'Manager', 'workspace': home})
            route = 'sessions/' + manager['id']
            api('settings', {'profile_choices': {'manager': '高'}}, 'PATCH')

            api(route + '/messages', {'text': 'phase-setup', 'wait': True})
            t0 = time.monotonic()
            first = api(route + '/messages', {'text': 'phase-long-ok', 'wait': True}, timeout=60)
            elapsed = time.monotonic() - t0
            assert first == {'outcome': 'completed', 'reply': 'long-ok-final-ok'}, first
            assert 5.0 <= elapsed < 25.0, elapsed

            api(route + '/messages', {'text': 'phase-long-cancel', 'wait': False})
            assert wait_tool_call_in_journal(manager['id'], 'long-cancel-w'), 'cancel-phase wait never started'
            time.sleep(0.5)
            t1 = time.monotonic()
            api(route + '/cancel', {}, 'POST')
            status = ''
            for _ in range(80):
                status = api('sessions/' + manager['id'])['status']
                if status == 'idle':
                    break
                time.sleep(0.05)
            cancel_elapsed = time.monotonic() - t1
            assert status == 'idle' and cancel_elapsed < 5.0, (status, cancel_elapsed)

            task = next(s for s in api('sessions') if not s.get('profile'))
            assert api('sessions/' + task['id'])['status'] == 'running', 'Task was coupled-cancelled'
            t2 = time.monotonic()
            after = api(route + '/messages', {'text': 'phase-after-cancel', 'wait': True}, timeout=15)
            after_elapsed = time.monotonic() - t2
            assert after['reply'] == 'alive-after-cancel' and after_elapsed < 10.0, (after, after_elapsed)

            t3 = time.monotonic()
            api('plugins/manager/enable', {'enabled': False}, 'POST')
            api('plugins/manager/enable', {'enabled': True}, 'POST')
            restart_elapsed = time.monotonic() - t3
            assert restart_elapsed < 25.0, restart_elapsed

            api('sessions/' + task['id'] + '/cancel', {}, 'POST')
            for _ in range(100):
                if api('sessions/' + task['id'])['status'] != 'running':
                    break
                time.sleep(0.1)

            # Mid-turn hot reload of Manager itself while blocked inside wait_activities.
            api(route + '/messages', {'text': 'phase-hot-reload', 'wait': False})
            assert wait_tool_call_in_journal(manager['id'], 'hot-reload-w'), 'hot-reload wait never started'
            time.sleep(1.0)
            main_py = pkg / 'main.py'
            main_py.write_text(main_py.read_text(encoding='utf-8') + '\n# hot reload test marker\n', encoding='utf-8')

            t4 = time.monotonic()
            status = 'running'
            while time.monotonic() - t4 < 40:
                meta = api('sessions/' + manager['id'])
                status = meta['status']
                if status in ('idle', 'failed'):
                    break
                time.sleep(0.2)
            meta = api('sessions/' + manager['id'])
            items = api(route + '/context')['items']
            last_reply = [i['content'] for i in items if i.get('role') == 'assistant' and i.get('content')][-1]
            assert status == 'idle' and meta.get('last_error') is None, (status, meta)
            assert last_reply == 'hot-reload-final-ok', last_reply
            api('sessions/' + task['id'] + '/cancel', {}, 'POST')

            print('OK: 15-min default early return, prompt cancel without Task coupling, clean restart, mid-wait hot reload survival')
        finally:
            process.terminate()
            try:
                process.wait(timeout=15)
            except Exception:
                process.kill()
            provider.shutdown()


if __name__ == '__main__':
    main()
