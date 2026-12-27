"""Unit + offline E2E tests for provider-scoped reasoning_content passback.

Run with `python3 -B plugins/test_reasoning_passthrough.py` (build target/debug/nori for E2E).
Uses temp copies / temp envs so nothing touches real user data or watched package files.
"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import importlib.util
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

ROOT = Path(__file__).resolve().parents[1]
CLI = ROOT / 'target/debug/nori'
sys.dont_write_bytecode = True


def load_providers_main(tmp_dir):
    os.environ['NORI_PLUGIN_DATA'] = str(Path(tmp_dir) / 'unit-plugin-data')
    os.environ['NORI_PLUGIN_ID'] = 'providers'
    pkg = ROOT / 'plugins/providers'
    sys.path.insert(0, str(pkg))
    spec = importlib.util.spec_from_file_location('providers_main_unit', str(pkg / 'main.py'))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def unit_tests(tmp_dir):
    mod = load_providers_main(tmp_dir)
    protocols = sys.modules['protocols']

    # 1. Auto policy host matching, anti-spoof suffix, protocol gating, explicit overrides.
    cases = [
        ({'protocol': 'chat', 'base': 'https://api.deepseek.com/v1'}, True),
        ({'protocol': 'chat', 'base': 'https://sub.deepseek.com/v1'}, True),
        ({'protocol': 'chat', 'base': 'https://api.deepseek.com.evil.test/v1'}, False),
        ({'protocol': 'chat', 'base': 'https://api.openai.com/v1'}, False),
        ({'protocol': 'chat', 'base': 'http://127.0.0.1:11434/v1'}, False),
        ({'protocol': 'chat', 'base': 'https://api.moonshot.cn/v1'}, True),
        ({'protocol': 'chat', 'base': 'https://dashscope.aliyuncs.com/compatible-mode/v1'}, True),
        ({'protocol': 'chat', 'base': 'https://api.deepseek.com/v1', 'reasoning_passthrough': 'off'}, False),
        ({'protocol': 'chat', 'base': 'http://my-vllm.lan/v1', 'reasoning_passthrough': 'on'}, True),
        ({'protocol': 'anthropic', 'base': 'https://api.deepseek.com/anthropic', 'reasoning_passthrough': 'on'}, False),
        ({'protocol': 'responses', 'base': 'https://api.deepseek.com/v1', 'reasoning_passthrough': 'on'}, False),
    ]
    for cfg, expected in cases:
        assert mod.should_pass_reasoning(cfg) is expected, (cfg, expected)

    # 2. messages()/build() attach reasoning_content only to assistant rows when enabled.
    request = {
        'system': 'sys',
        'tools': [{'name': 'glob', 'description': 'g', 'parameters': {'type': 'object'}}],
        'items': [
            {'role': 'user', 'content': 'go', 'reasoning': 'user-field-must-not-leak'},
            {'role': 'assistant', 'content': '', 'reasoning': 'STEP1_THOUGHT',
             'tool_calls': [{'id': 'c1', 'name': 'glob', 'arguments': {'pattern': '*.py'}}]},
            {'role': 'tool', 'content': 'a.py', 'tool_call_id': 'c1'},
            {'role': 'assistant', 'content': 'done', 'reasoning': '  '},  # whitespace only -> omitted
        ],
    }
    off_msgs = protocols.messages(request, 'chat', False)
    assert all('reasoning_content' not in m for m in off_msgs)
    on_msgs = protocols.messages(request, 'chat', True)
    asst_with_calls = next(m for m in on_msgs if m.get('tool_calls'))
    assert asst_with_calls['reasoning_content'] == 'STEP1_THOUGHT'
    assert all('reasoning_content' not in m for m in on_msgs if m['role'] != 'assistant')
    assert all('reasoning_content' not in m for m in on_msgs if m['role'] == 'assistant' and m.get('content') == 'done')

    # 3. provider_from defaults and validation.
    pf = mod.provider_from({'name': 'x', 'protocol': 'chat', 'base': 'https://api.deepseek.com/v1'}, {})
    assert pf['reasoning_passthrough'] == 'auto'
    pf2 = mod.provider_from({'name': 'x', 'protocol': 'chat', 'base': 'https://api.deepseek.com/v1', 'reasoning_passthrough': True}, {})
    assert pf2['reasoning_passthrough'] == 'on'
    print('unit OK: auto host matching, message schema gating, provider defaults')


class UpstreamFixture(BaseHTTPRequestHandler):
    mode = 'strict_off'

    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path == '/v1/models':
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.end_headers()
            self.wfile.write(json.dumps({'data': [{'id': 'think-m', 'context_length': 32768, 'input_modalities': ['text']}]}).encode())
            return
        self.send_response(404)
        self.end_headers()

    def send_sse(self, events):
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        for e in events:
            self.wfile.write(('data: ' + json.dumps(e) + '\n\n').encode())
        self.wfile.write(b'data: [DONE]\n\n')

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        messages = req.get('messages', [])
        has_tool_result = any(m.get('role') == 'tool' for m in messages)

        if self.mode == 'strict_off':
            # Simulate strict OpenAI chat schema: unknown reasoning_content -> HTTP 400.
            if any('reasoning_content' in m for m in messages):
                self.send_response(400)
                self.send_header('Content-Type', 'application/json')
                self.end_headers()
                self.wfile.write(b'{"error":{"message":"unrecognized field reasoning_content"}}')
                return
            if not has_tool_result:
                self.send_sse([
                    {'choices': [{'delta': {'reasoning_content': 'SECRET_CHAIN_STEP', 'tool_calls': [
                        {'index': 0, 'id': 'call_g1', 'type': 'function',
                         'function': {'name': 'glob', 'arguments': '{"pattern":"*.py"}'}}]}}]},
                    {'choices': [{'delta': {}, 'finish_reason': 'tool_calls'}]},
                ])
            else:
                self.send_sse([{'choices': [{'delta': {'content': 'OFF_OK'}}]}, {'choices': [{'delta': {}, 'finish_reason': 'stop'}]}])
            return

        # mode == 'expect_on'
        if not has_tool_result:
            self.send_sse([
                {'choices': [{'delta': {'reasoning_content': 'SECRET_CHAIN_STEP', 'tool_calls': [
                    {'index': 0, 'id': 'call_g2', 'type': 'function',
                     'function': {'name': 'glob', 'arguments': '{"pattern":"*.py"}'}}]}}]},
                {'choices': [{'delta': {}, 'finish_reason': 'tool_calls'}]},
            ])
        else:
            found = [m for m in messages if m.get('role') == 'assistant' and m.get('reasoning_content') == 'SECRET_CHAIN_STEP' and m.get('tool_calls')]
            if not found:
                self.send_response(400)
                self.send_header('Content-Type', 'application/json')
                self.end_headers()
                self.wfile.write(json.dumps({'error': {'message': 'missing expected reasoning_content on assistant tool_call message'}}).encode())
                return
            self.send_sse([{'choices': [{'delta': {'content': 'ON_OK'}}]}, {'choices': [{'delta': {}, 'finish_reason': 'stop'}]}])


def e2e_test():
    if not CLI.exists():
        raise SystemExit('Build target/debug/nori first: cargo build -p nori-cli')
    fixture = ThreadingHTTPServer(('127.0.0.1', 0), UpstreamFixture)
    threading.Thread(target=fixture.serve_forever, daemon=True).start()

    with tempfile.TemporaryDirectory(prefix='nori-reasoning-e2e-') as home:
        pkg = Path(home) / 'providers-copy'
        shutil.copytree(ROOT / 'plugins/providers', pkg, ignore=shutil.ignore_patterns('__pycache__', 'test_*'))
        with socket.socket() as s:
            s.bind(('127.0.0.1', 0))
            port = s.getsockname()[1]
        env = dict(os.environ, NORI_HOME=home)
        for k in ('NORI_API_BASE', 'NORI_API_KEY', 'NORI_MODEL'):
            env.pop(k, None)
        subprocess.run([str(CLI), 'pkg', 'link', str(pkg)], env=env, check=True, stdout=subprocess.DEVNULL)

        def api(path, data=None, method=None):
            req = Request(
                f'http://127.0.0.1:{port}/api/{path}',
                None if data is None and method is None else json.dumps(data).encode(),
                {'Content-Type': 'application/json'}, method=method,
            )
            with urlopen(req, timeout=30) as r:
                return json.load(r)

        def config(op, **args):
            return api('providers/providers', dict(op=op, **args))

        process = subprocess.Popen([str(CLI), 'serve', '--port', str(port), '--workspace', home], env=env, stdout=subprocess.DEVNULL)
        try:
            for _ in range(200):
                try:
                    if 'providers' in api('settings').get('providers', []):
                        break
                except Exception:
                    pass
                time.sleep(0.05)

            draft = dict(base=f'http://127.0.0.1:{fixture.server_port}/v1', name='fixture', protocol='chat', key='k', reasoning_passthrough='auto')
            draft['models'] = config('discover', provider=draft)
            uid = config('save', provider=draft)
            model_id = next(m['id'] for m in config('catalog') if m['id'].endswith('/think-m'))
            api('settings', {'model': model_id}, 'PATCH')

            # auto on localhost => OFF; strict upstream returns 400 if reasoning_content leaks.
            UpstreamFixture.mode = 'strict_off'
            s_off = api('sessions', {'title': 'off', 'workspace': home})['id']
            r_off = api(f'sessions/{s_off}/messages', {'text': 'turn off', 'wait': True})
            assert r_off == {'outcome': 'completed', 'reply': 'OFF_OK'}, r_off

            # Switch provider to explicit ON; new model-stream subprocess loads updated providers.json & code.
            listed = config('list')[0]
            assert listed['reasoning_passthrough'] == 'auto', listed
            draft_on = dict(base=draft['base'], name=draft['name'], protocol='chat', key='k',
                            reasoning_passthrough='on', models=draft['models'])
            config('save', id=uid, provider=draft_on)
            assert config('list')[0]['reasoning_passthrough'] == 'on'

            UpstreamFixture.mode = 'expect_on'
            s_on = api('sessions', {'title': 'on', 'workspace': home})['id']
            r_on = api(f'sessions/{s_on}/messages', {'text': 'turn on', 'wait': True})
            assert r_on == {'outcome': 'completed', 'reply': 'ON_OK'}, r_on

            print('E2E OK: strict-off mode never leaks reasoning_content (400-guarded); ON mode echoes real streamed CoT back across tool rounds')
        finally:
            process.terminate()
            process.wait(timeout=15)
            fixture.shutdown()


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as d:
        unit_tests(d)
    e2e_test()
