"""Offline plugin smoke test: cargo build -p nori-cli && python3 plugins/test_integration.py."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
from urllib.request import Request, urlopen
from urllib.error import HTTPError

ROOT = Path(__file__).resolve().parents[1]
CLI = ROOT / 'target/debug/nori'


def fake_mcp():
    for line in sys.stdin:
        msg = json.loads(line)
        if 'id' not in msg:
            continue
        result = {'initialize': {'protocolVersion': '2025-06-18'},
                  'tools/list': {'tools': [{'name': 'echo', 'inputSchema': {'type': 'object'}}]},
                  'tools/call': {'content': [{'type': 'text', 'text': 'from mcp'}]}}[msg['method']]
        print(json.dumps(dict(jsonrpc='2.0', id=msg['id'], result=result)), flush=True)


def call(name, **args):
    return {'tool_calls': [dict(index=0, id=name + str(len(Provider.requests)),
                                function=dict(name=name, arguments=json.dumps(args)))]}


def text_of(message):
    content = message.get('content')
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        return ''.join(part.get('text', '') for part in content if isinstance(part, dict))
    return ''


class Provider(BaseHTTPRequestHandler):
    requests = []
    steps = []
    target = None

    def log_message(self, *_args):
        pass

    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(json.dumps(dict(data=[dict(id='second')], results=[dict(
            title='local result', url='https://example.org/', content='reference')])).encode())

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.requests.append(body)
        messages = body['messages']
        if '你是 Manager' in text_of(messages[0]):
            step = len(self.steps)
            self.steps.append(messages[-1])
            results = [text_of(m) for m in messages if m['role'] == 'tool']
            if step == 2:
                Provider.target = json.loads(results[-1])['id']
            delta = [call('activities'), call('create_activity', title='Project', workspace=self.server.workspace),
                     call('dispatch', id=self.target, text='task 1'),
                     call('dispatch', id=self.target, text='task 2'),
                     call('brief', id=self.target, summary='verified'),
                     call('consolidate', memory='project completed', context_reason='保留项目验收结论。'),
                     {'content': 'finished'}, call('write', path='small.txt', content='direct'),
                     call('activities'), {'content': 'done'}][step]
        else:
            if self.server.reload_manager:
                self.server.reload_manager = False
                # Hold the first Task response until the watcher has replaced Manager.
                source = Path(self.server.workspace) / 'manager' / 'main.py'
                source.write_text(source.read_text().replace("label='Manager'", "label='Reloaded'"))
                for _ in range(100):
                    profile = self.server.api('settings')['profiles'].get('manager', {})
                    if profile.get('label') == 'Reloaded':
                        break
                    time.sleep(.05)
                else:
                    raise AssertionError('Manager did not reload during dispatch')
            start = max(i for i, m in enumerate(messages) if text_of(m) in ('task 1', 'task 2'))
            n = sum(m['role'] == 'tool' for m in messages[start:])
            delta = [call('mcp_test_echo'), call('web_search',query='nori'),
                     call('write',path='blocked.txt',content='blocked'), {'content': 'final capsule'}][n]
        self.send_response(200)
        self.send_header('Content-Type','text/event-stream')
        self.end_headers()
        self.wfile.write(('data: ' + json.dumps(dict(choices=[dict(delta=delta)])) + '\n\ndata: [DONE]\n\n').encode())


def run(home):
    server = ThreadingHTTPServer(('127.0.0.1', 0), Provider)
    server.workspace = str(home)
    server.reload_manager = '--reload' in sys.argv
    threading.Thread(target=server.serve_forever, daemon=True).start()
    provider = f'http://127.0.0.1:{server.server_port}'
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    mcp = home / 'servers.json'
    mcp.write_text(json.dumps({'mcpServers': {'test': {'command': sys.executable,
        'args': [str(Path(__file__).resolve()), '--mcp']}}}))
    env = dict(os.environ, NORI_HOME=str(home), NORI_API_BASE=provider, NORI_API_KEY='offline',
               NORI_MODEL='default', NORI_MCP_CONFIG=str(mcp), NORI_SEARXNG_URL=provider)
    for plugin in ('manager', 'search', 'mcp'):
        directory = ROOT / 'plugins' / plugin
        if plugin == 'manager' and server.reload_manager:
            directory = shutil.copytree(directory, home / 'manager')
        subprocess.run([CLI, 'pkg', 'link', directory], env=env, check=True)

    def api(path, data=None, method=None):
        req = Request(f'http://127.0.0.1:{port}/api/{path}', None if data is None else json.dumps(data).encode(),
                      {'Content-Type':'application/json'}, method=method)
        with urlopen(req, timeout=20) as response:
            return json.load(response)

    server.api = api
    process = subprocess.Popen([CLI, 'serve', '--port', str(port), '--workspace', str(home)], env=env)
    try:
        for _ in range(100):
            try:
                api('health')
                break
            except OSError:
                time.sleep(.05)
        assert 'second' in api('models')
        assert 'manager' in api('settings')['profiles'], api('plugins')
        api('settings', dict(model='second', reasoning_effort='high', disabled_tools=['write'],
                             profile_choices={'manager': '高'}), 'PATCH')
        manager = api('sessions', dict(profile='manager', title='Manager'))
        assert manager['id'] == api('sessions', dict(profile='manager'))['id']
        route = 'sessions/' + manager['id']
        api(route+'/context', dict(items=[dict(role='user',content='old history')]), 'PUT')
        result = api(route+'/messages', dict(text='please supervise',wait=True))
        assert result == dict(outcome='completed',reply='finished'), result
        assert len(api('sessions')) == 2
        task = 'sessions/' + Provider.target
        task_items = api(task+'/context')['items']
        manager_message = next(item for item in task_items if item.get('content') == 'task 1')
        assert manager_message.get('sender') == 'manager', manager_message
        assert api(task)['summary'] == 'verified'
        api(task, dict(summary='user update', previous_summary='verified'), 'PATCH')
        try:
            api(task, dict(summary='stale update', previous_summary='verified'), 'PATCH')
            raise AssertionError('stale summary was accepted')
        except HTTPError as conflict:
            assert conflict.code == 409
        items = api(route+'/context')['items']
        assert items[0].get('name') == 'manager_memory', items[0]
        assert [i['context_reason'] for i in items if i.get('tool_name')=='consolidate'] == ['保留项目验收结论。']
        replies = [i['content'] for i in items if i.get('tool_name')=='dispatch']
        assert [json.loads(v)['reply'] for v in replies] == ['final capsule']*2, replies
        outputs = [i['content'] for i in api(task+'/context')['items'] if i['role']=='tool']
        assert len(outputs) == 6 and 'from mcp' in outputs[0] and 'local result' in outputs[1] and 'disabled' in outputs[2], outputs
        for body in Provider.requests:
            assert body['model']=='second' and body['reasoning_effort']=='high'
            tools = {t['function']['name'] for t in body['tools']}
            assert 'write' not in tools
            if '你是 Manager' in text_of(body['messages'][0]):
                assert {'dispatch', 'bash', 'mcp_test_echo', 'web_search'} <= tools
                assert 'You are a coding agent' not in body['messages'][0]['content']
            else:
                assert 'dispatch' not in tools and 'bash' in tools
        api('settings', dict(disabled_tools=[], profile_choices={'manager': '低'}), 'PATCH')
        assert api(route+'/messages', dict(text='small change',wait=True))['reply'] == 'done'
        assert (home / 'small.txt').read_text() == 'direct'
        assert not (home / 'blocked.txt').exists()
        assert len(api('sessions')) == 2
        latest = next(item for item in reversed(Provider.requests[-1]['messages'])
                      if item['role'] == 'tool' and item['tool_call_id'].startswith('activities'))
        assert json.loads(latest['content'])[0]['summary'] == 'user update'
        print('OK: profile, delegation, global settings, MCP, search and memory')
    finally:
        process.terminate()
        process.wait(timeout=5)
        server.shutdown()


if __name__ == '__main__':
    if '--mcp' in sys.argv:
        fake_mcp()
    else:
        with tempfile.TemporaryDirectory() as directory:
            run(Path(directory))
