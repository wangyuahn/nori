"""Run against local protocol fixtures, with no model environment variables."""
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parents[1]
CLI = ROOT / 'target/debug/nori'


class Fixture(BaseHTTPRequestHandler):
    requests = []

    def log_message(self, *_):
        pass

    def do_GET(self):
        assert self.path == '/v1/models'
        self.send_response(200)
        self.end_headers()
        self.wfile.write(json.dumps({'data': [
            {'id': 'vendor/shared', 'context_length': 65536, 'reasoning_efforts': ['low', 'high'],
             'architecture': {'input_modalities': ['text','image','audio','video'], 'output_modalities':['text','image']}},
            {'id':'vendor/unknown','context_length':8192},
        ]}).encode())

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.requests.append((self.path, request))
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        is_image=any(isinstance(m.get('content'),list) and any(part.get('type')=='image_url' for part in m['content']) for m in request.get('messages',[]))
        events = {
            '/v1/chat/completions': [dict(choices=[dict(delta=dict(content='image ok' if is_image else 'chat'), finish_reason='stop')])],
            '/v1/responses': [dict(type='response.output_text.delta', delta='responses'),
                              dict(type='response.completed')],
            '/v1/messages': [dict(type='content_block_delta', delta=dict(type='text_delta', text='messages')),
                             dict(type='message_stop')],
        }
        for event in events[self.path]:
            self.wfile.write(('data: ' + json.dumps(event) + '\n\n').encode())


def run(home):
    fixture = ThreadingHTTPServer(('127.0.0.1', 0), Fixture)
    threading.Thread(target=fixture.serve_forever, daemon=True).start()
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    env = dict(os.environ, NORI_HOME=home)
    for name in ('NORI_API_BASE','NORI_API_KEY','NORI_MODEL'):
        env.pop(name, None)
    for plugin in ('manager','providers'):
        subprocess.run([CLI, 'pkg', 'link', ROOT/'plugins'/plugin], check=True, env=env)

    def api(path, data=None, method=None):
        req = Request(f'http://127.0.0.1:{port}/api/{path}', None if data is None and method is None else json.dumps(data).encode(),
                      {'Content-Type':'application/json'}, method=method)
        try:
            with urlopen(req, timeout=10) as response:
                return json.load(response)
        except HTTPError as error:
            raise RuntimeError(f'{path}: HTTP {error.code}: {error.read().decode()}') from error

    def config(op, **args):
        return api('providers/providers', dict(op=op, **args))

    def send(session, expected):
        result = api('sessions/'+session+'/messages', {'text':'test','wait':True})
        assert result == dict(outcome='completed',reply=expected), result

    process = subprocess.Popen([CLI, 'serve', '--port', str(port)],env=env)
    try:
        for _ in range(100):
            try:
                api('health')
                break
            except OSError:
                time.sleep(.05)
        assert 'providers' in api('settings')['providers'], api('plugins')
        for protocol in ['chat', 'responses', 'anthropic']:
            draft = dict(base=f'http://127.0.0.1:{fixture.server_port}/v1', name=protocol, protocol=protocol, key='fixture')
            draft['models'] = config('discover', provider=draft)
            row = draft['models'][0]
            for key, val in dict(id='vendor/shared', context=65536, efforts=['low', 'high'],
                    modalities={'input': ['text', 'image', 'audio', 'video'], 'output': ['text', 'image']},
                    modality_sources={'input': 'auto', 'output': 'auto'}).items():
                assert row.get(key) == val, (key, row)
            assert draft['models'][1]['modality_sources']=={'input':'unknown','output':'unknown'}
            draft['models'][1]['modalities']={'input':['text','audio'],'output':['text']}
            draft['models'][1]['modality_sources']={'input':'manual','output':'manual'}
            config('save', provider=draft)
        assert all(p['has_key'] and 'key' not in p for p in config('list'))
        catalog = config('catalog')
        multimodal=next(m for m in catalog if m['label']=='chat · vendor/shared')
        assert multimodal['modalities']=={'input':['text','image','audio','video'],'output':['text','image']}
        assert multimodal['modality_sources']=={'input':'auto','output':'auto'}
        unknown=next(m for m in catalog if m['label']=='chat · vendor/unknown')
        assert unknown['modality_sources']=={'input':'manual','output':'manual'}
        model_by_provider = {provider['protocol']: next(m for m in catalog if m['id'].startswith('plugin://providers/'+provider['id']+'/vendor/shared'))
                             for provider in config('list')}
        chat, responses, anthropic = [dict(model=model_by_provider[name]['id'], reasoning_effort='high')
                                       for name in ('chat','responses','anthropic')]
        api('settings',dict(**chat, profile_models={'manager':responses}),'PATCH')
        manager = api('sessions',dict(profile='manager'))['id']
        task = api('sessions',dict(title='inherited'))['id']
        other = api('sessions',dict(title='local', model_override=anthropic))['id']
        send(manager, 'responses')
        send(task, 'chat')
        send(other, 'messages')
        (_, first), (_, second), (_, third) = Fixture.requests
        assert first['reasoning']['effort']=='high' and '65536' in first['instructions']
        assert second['reasoning_effort']=='high' and third['thinking']['budget_tokens']==8192
        assert [r['model'] for _,r in Fixture.requests] == ['vendor/shared']*3
        upload=api('sessions/'+task+'/attachments',dict(name='tiny.png',mime_type='image/png',data='data:image/png;base64,aGVsbG8='),'POST')
        assert 'data_url' not in upload and upload['path'].startswith('attachments/')
        sent=api('sessions/'+task+'/messages',dict(text='describe this image',attachments=[upload],wait=True),'POST')
        assert sent['outcome']=='completed' and Fixture.requests[-1][1]['messages'][-1]['content'][1]['image_url']['url'].startswith('data:image/png;base64,'),Fixture.requests[-1]
        api('sessions/'+other+'/model', None, 'PUT')
        send(other, 'chat')
        api('settings',anthropic,'PATCH')
        send(task, 'messages')
        send(manager,'responses')
        print('OK: discovery, protocol routing, effort, profile and activity selections')
    finally:
        process.terminate()
        process.wait(timeout=5)
        fixture.shutdown()


def check_presets():
    sys.path.insert(0, str(ROOT / 'plugins' / 'providers'))
    import models_dev
    catalog = {
        f'aaa-vendor-{i:03d}': {'name': f'AAA Vendor {i:03d}', 'api': f'https://v{i}.example.com/v1', 'npm': '@ai-sdk/openai-compatible', 'models': {}}
        for i in range(150)
    }
    catalog['zzz-anthropic-only'] = {'name': 'ZZZ Anthropic', 'api': 'https://anth.example.com/anthropic/v1', 'npm': '@ai-sdk/anthropic', 'models': {}}
    catalog['zzz-no-api'] = {'name': 'ZZZ No API', 'api': None, 'npm': '@ai-sdk/azure', 'models': {}}
    catalog['kimi-code-plan-cn'] = {
        'name': 'Kimi For Coding (kimi.com)', 'api': 'https://api.kimi.com/coding/v1',
        'npm': '@ai-sdk/openai-compatible', 'env': ['KIMI_API_KEY'], 'models': {},
    }
    presets = models_dev.list_presets(catalog)
    by_id = {p['id']: p for p in presets}
    assert 'kimi-code-plan-cn' in by_id
    kimi = by_id['kimi-code-plan-cn']
    assert kimi['popular'] and kimi['base'] == 'https://api.kimi.com/coding/v1' and kimi['protocol'] == 'chat'
    assert kimi['name'] == 'Kimi For Coding (kimi.com)' and 'Kimi Coding Plan' in kimi['aliases']
    assert len(presets) == len(catalog), f'every catalog provider must be returned untruncated: {len(presets)} != {len(catalog)}'
    assert by_id['zzz-anthropic-only']['protocol'] == 'anthropic'
    assert by_id['zzz-no-api']['name'] == 'ZZZ No API'

    # GPT effort levels: keep catalog levels verbatim and append ultra / persistent for GPT reasoning models.
    assert models_dev.with_gpt_extra_efforts('gpt-5.4', ['none', 'low', 'medium', 'high', 'xhigh']) == \
        ['none', 'low', 'medium', 'high', 'xhigh', 'ultra', 'persistent']
    assert models_dev.with_gpt_extra_efforts('openai/gpt-6-sol', ['low', 'max']) == ['low', 'max', 'ultra', 'persistent']
    assert models_dev.with_gpt_extra_efforts('gpt-4o', []) == []
    assert models_dev.with_gpt_extra_efforts('deepseek-v4-pro', ['low', 'high', 'max']) == ['low', 'high', 'max']
    enr = models_dev.enrich_model({'id': 'gpt-5.4', 'efforts': ['low', 'high']}, 'gpt-5.4', 'https://api.openai.com/v1', {})
    assert enr['efforts'] == ['low', 'high', 'ultra', 'persistent']


if __name__ == '__main__':
    check_presets()
    with tempfile.TemporaryDirectory() as directory:
        run(directory)
