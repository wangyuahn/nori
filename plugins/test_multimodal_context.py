"""Offline E2E for model-modality-aware read / context_insert image loading and context hydration.

Build first (`cargo build -p nori-cli`), then run `python3 -B plugins/test_multimodal_context.py`.
Uses a temp copy of the providers plugin and temp NORI_HOME; touches no real user data or watched package.
"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import base64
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

# Minimal valid 1x1 PNG bytes
TINY_PNG = base64.b64decode(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/p9sAAAAASUVORK5CYII='
)


def tool_sse(cid, name, args):
    payload = {
        'choices': [{
            'delta': {
                'tool_calls': [{
                    'index': 0, 'id': cid, 'type': 'function',
                    'function': {'name': name, 'arguments': json.dumps(args)},
                }]
            }
        }]
    }
    end = {'choices': [{'delta': {}, 'finish_reason': 'tool_calls'}]}
    return [payload, end]


def text_sse(text):
    return [
        {'choices': [{'delta': {'content': text}}]},
        {'choices': [{'delta': {}, 'finish_reason': 'stop'}]},
    ]


def contains_image(req):
    found = []
    for m in req.get('messages', []):
        if m.get('role') == 'user' and isinstance(m.get('content'), list):
            for part in m['content']:
                if part.get('type') == 'image_url':
                    found.append(part['image_url']['url'])
    return found


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path == '/v1/models':
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.end_headers()
            self.wfile.write(json.dumps({'data': [
                {'id': 'vision-m', 'context_length': 65536, 'input_modalities': ['text', 'image']},
                {'id': 'text-m', 'context_length': 8192, 'input_modalities': ['text']},
            ]}).encode())
            return
        self.send_response(404)
        self.end_headers()

    def do_POST(self):
        assert self.path == '/v1/chat/completions', self.path
        req = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        def msg_text(m):
            c = m.get('content')
            if isinstance(c, str):
                return c
            if isinstance(c, list):
                return ''.join(p.get('text', '') for p in c if isinstance(p, dict) and p.get('type') == 'text')
            return ''

        messages = req.get('messages', [])
        phase_names = ('vision-read-turn', 'insert-paths-turn', 'text-read-turn')
        phase_idx = max(
            (i for i, m in enumerate(messages)
             if m.get('role') == 'user' and msg_text(m) in phase_names),
            default=None,
        )
        turn_msgs = messages[phase_idx:] if phase_idx is not None else messages
        phase = msg_text(messages[phase_idx]) if phase_idx is not None else ''
        images = []
        for m in turn_msgs:
            if m.get('role') == 'user' and isinstance(m.get('content'), list):
                images.extend(p['image_url']['url'] for p in m['content'] if p.get('type') == 'image_url')
        tool_msgs = [m for m in turn_msgs if m.get('role') == 'tool']

        if phase == 'vision-read-turn':
            if not tool_msgs:
                events = tool_sse('call-read-img', 'read', {
                    'path': 'shot.png', 'context_reason': '查看截图视觉风格',
                })
            else:
                assert images and images[0].startswith('data:image/png;base64,'), ('vision model did not get image_url', turn_msgs[-3:])
                events = text_sse('SAW_IMAGE_VIA_READ')
        elif phase == 'insert-paths-turn':
            if not tool_msgs:
                events = tool_sse('call-insert-paths', 'context_insert', {
                    'name': 'refs', 'context_reason': '加载参考图到上下文',
                    'items': [{'content': '两张参考图', 'paths': ['ref-a.png', 'ref-b.png']}],
                })
            else:
                assert len(images) == 2, ('expected 2 images via context_insert paths', len(images))
                events = text_sse('GOT_TWO_IMAGES')
        elif phase == 'text-read-turn':
            if not tool_msgs:
                events = tool_sse('call-text-read-img', 'read', {
                    'path': 'shot.png', 'context_reason': '试图读图',
                })
            else:
                assert not images, 'text-only model must never receive image_url'
                assert any('do not include' in msg_text(m) and 'image' in msg_text(m) for m in tool_msgs), ('expected modality refusal tool message', tool_msgs)
                events = text_sse('TEXT_ONLY_REFUSED_CLEANLY')
        else:
            events = text_sse('generic')

        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        for e in events:
            self.wfile.write(('data: ' + json.dumps(e) + '\n\n').encode())
        self.wfile.write(b'data: [DONE]\n\n')


def main():
    fixture = ThreadingHTTPServer(('127.0.0.1', 0), Fixture)
    threading.Thread(target=fixture.serve_forever, daemon=True).start()
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]

    with tempfile.TemporaryDirectory(prefix='nori-mm-test-') as home:
        ws = Path(home) / 'workspace'
        ws.mkdir()
        (ws / 'shot.png').write_bytes(TINY_PNG)
        (ws / 'ref-a.png').write_bytes(TINY_PNG)
        (ws / 'ref-b.png').write_bytes(TINY_PNG)
        pkg = Path(home) / 'providers-copy'
        shutil.copytree(ROOT / 'plugins/providers', pkg, ignore=shutil.ignore_patterns('__pycache__', 'test_*'))

        env = dict(os.environ, NORI_HOME=home)
        for key in ('NORI_API_BASE', 'NORI_API_KEY', 'NORI_MODEL'):
            env.pop(key, None)
        subprocess.run([str(CLI), 'pkg', 'link', str(pkg)], env=env, check=True, stdout=subprocess.DEVNULL)

        def api(path, data=None, method=None, timeout=20):
            req = Request(
                f'http://127.0.0.1:{port}/api/{path}',
                None if data is None and method is None else json.dumps(data).encode(),
                {'Content-Type': 'application/json'}, method=method,
            )
            with urlopen(req, timeout=timeout) as r:
                return json.load(r)

        def config(op, **args):
            return api('providers/providers', dict(op=op, **args))

        process = subprocess.Popen(
            [str(CLI), 'serve', '--port', str(port), '--workspace', str(ws)],
            env=env, stdout=subprocess.DEVNULL,
        )
        try:
            for _ in range(200):
                try:
                    if 'providers' in api('settings').get('providers', []):
                        break
                except Exception:
                    pass
                time.sleep(0.05)

            draft = dict(base=f'http://127.0.0.1:{fixture.server_port}/v1', name='fixture', protocol='chat', key='k')
            draft['models'] = config('discover', provider=draft)
            config('save', provider=draft)
            catalog = config('catalog')
            vision_id = next(m['id'] for m in catalog if m['id'].endswith('/vision-m'))
            text_id = next(m['id'] for m in catalog if m['id'].endswith('/text-m'))

            vision = api('sessions', {'title': 'vision', 'workspace': str(ws), 'model_override': {'model': vision_id}})['id']
            text_only = api('sessions', {'title': 'text', 'workspace': str(ws), 'model_override': {'model': text_id}})['id']

            r1 = api(f'sessions/{vision}/messages', {'text': 'vision-read-turn', 'wait': True}, timeout=30)
            assert r1 == {'outcome': 'completed', 'reply': 'SAW_IMAGE_VIA_READ'}, r1

            r2 = api(f'sessions/{vision}/messages', {'text': 'insert-paths-turn', 'wait': True}, timeout=30)
            assert r2 == {'outcome': 'completed', 'reply': 'GOT_TWO_IMAGES'}, r2

            r3 = api(f'sessions/{text_only}/messages', {'text': 'text-read-turn', 'wait': True}, timeout=30)
            assert r3 == {'outcome': 'completed', 'reply': 'TEXT_ONLY_REFUSED_CLEANLY'}, r3

            # Persisted context stores lightweight attachment refs only; thumbnail HTTP endpoint serves the image.
            items = api(f'sessions/{vision}/context')['items']
            attached = [a for i in items for a in i.get('attachments', [])]
            assert len(attached) == 3, len(attached)  # 1 via read + 2 via context_insert
            for a in attached:
                assert 'data_url' not in a and a['path'].startswith('attachments/')
            raw_img = urlopen(f'http://127.0.0.1:{port}/api/sessions/{vision}/attachments/{attached[0]["id"]}', timeout=10).read()
            assert raw_img == TINY_PNG

            print('OK: catalog modalities -> read/context_insert image insertion -> data_url wire format, text-model refusal, thumbnail endpoint')
        finally:
            process.terminate()
            process.wait(timeout=15)
            fixture.shutdown()


if __name__ == '__main__':
    main()
