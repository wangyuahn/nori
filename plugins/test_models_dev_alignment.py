"""Offline unit + E2E tests for models.dev alignment (presets, auto-enrichment, env keys, modality policy).

Run with `python3 -B plugins/test_models_dev_alignment.py` after `cargo build -p nori-cli`.
Uses a fixture catalog served locally and temp plugin copies; touches no real data or network.
"""
import base64
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from urllib.error import HTTPError

ROOT = Path(__file__).resolve().parents[1]
CLI = ROOT / 'target/debug/nori'
sys.dont_write_bytecode = True

TINY_PNG = base64.b64decode(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/p9sAAAAASUVORK5CYII='
)


def load_module(name, path):
    spec = importlib.util.spec_from_file_location(name, str(path))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def unit_tests():
    md = load_module('models_dev_unit', ROOT / 'plugins/providers/models_dev.py')
    # 1. URL normalization keeps versioned paths like /v4 and /v1, appends /v1 only when unversioned.
    assert md.normalize_base('https://api.deepseek.com', 'chat') == 'https://api.deepseek.com/v1'
    assert md.normalize_base('https://api.deepseek.com/v1/', 'chat') == 'https://api.deepseek.com/v1'
    assert md.normalize_base('https://api.z.ai/api/paas/v4', 'chat') == 'https://api.z.ai/api/paas/v4'
    assert md.normalize_base('https://api.openai.com/v1', 'responses') == 'https://api.openai.com/v1'

    # 2. Modality filtering removes pdf; effort max stays max (never aliased to OpenAI's xhigh); toggle does not inject effort.
    entry = {
        'id': 'm-vision', 'reasoning': True, 'status': None,
        'limit': {'context': 321000, 'output': 8192},
        'modalities': {'input': ['text', 'image', 'pdf'], 'output': ['text', 'image']},
        'reasoning_options': [{'type': 'toggle'}, {'type': 'effort', 'values': ['low', 'high', 'max']}],
        'last_updated': '2026-12-01',
    }
    row = md.from_catalog_entry('m-vision', entry)
    assert row['context'] == 321000
    assert row['modalities'] == {'input': ['text', 'image'], 'output': ['text', 'image']}
    assert row['efforts'] == ['low', 'high', 'max'], row['efforts']
    oa_eff = md.map_efforts({'reasoning': True, 'reasoning_options': [{'type': 'effort', 'values': ['low', 'medium', 'high', 'xhigh']}]})
    assert oa_eff == ['low', 'medium', 'high', 'xhigh'], oa_eff

    # 2b. OpenCode/CC Switch style `variants` map: per-level native params, `disabled` hides levels, no renaming.
    proto = load_module('proto_unit', ROOT / 'plugins/providers/protocols.py')
    base_req = {'system': 's', 'items': [], 'tools': [], 'reasoning_effort': 'max'}
    _, chat_body = proto.build(base_req, 'chat', 'deepseek-flash')
    assert chat_body['reasoning_effort'] == 'max'
    mm_variants = {'none': {'disabled': True}, 'low': {'reasoningEffort': 'low'}, 'high': {'reasoningEffort': 'high'}, 'max': {'reasoningEffort': 'max'}}
    _, mm_body = proto.build(base_req, 'chat', 'MiniMax-M3.1', variants=mm_variants)
    assert mm_body['reasoning_effort'] == 'max' and 'thinking' not in mm_body, mm_body
    try:
        proto.build({'system': 's', 'items': [], 'tools': [], 'reasoning_effort': 'none'}, 'chat', 'MiniMax-M3.1', variants=mm_variants)
        raise AssertionError('disabled variant must be refused if called directly')
    except ValueError as exc:
        assert 'disabled' in str(exc)
    ds_none_variants = {'none': {'thinking': {'type': 'disabled'}}, 'max': {'reasoning_effort': 'max'}}
    _, ds_none_body = proto.build({'system': 's', 'items': [], 'tools': [], 'reasoning_effort': 'none'}, 'chat', 'deepseek-flash', variants=ds_none_variants)
    assert ds_none_body['thinking'] == {'type': 'disabled'} and 'reasoning_effort' not in ds_none_body, ds_none_body
    _, anth_eff = proto.build(base_req, 'anthropic', 'claude-opus-5-5', variants={'max': {'effort': 'max'}})
    assert anth_eff['output_config'] == {'effort': 'max'} and 'thinking' not in anth_eff, anth_eff
    _, anth_budget = proto.build({'system': 's', 'items': [], 'tools': [], 'reasoning_effort': 'low'}, 'anthropic', 'claude-opus-4-5',
                                 variants={'low': {'thinking': {'type': 'enabled', 'budgetTokens': 5000}}})
    assert anth_budget['thinking'] == {'type': 'enabled', 'budget_tokens': 5000} and anth_budget['max_tokens'] >= 13192, anth_budget

    # 3. Presets: exclude deprecated & embedding models, pre-fill base/protocol/models.
    catalog = {
        'deepseek': {
            'id': 'deepseek', 'name': 'DeepSeek', 'npm': '@ai-sdk/openai-compatible',
            'api': 'https://api.deepseek.com', 'env': ['DEEPSEEK_API_KEY'],
            'models': {'deepseek-flash': entry | {'id': 'deepseek-flash'}},
        },
        'openai': {
            'id': 'openai', 'name': 'OpenAI', 'npm': '@ai-sdk/openai',
            'api': None, 'env': ['OPENAI_API_KEY'],
            'models': {
                'gpt-5': entry | {'id': 'gpt-5'},
                'text-embedding-3-large': {'id': 'text-embedding-3-large', 'modalities': {'input': ['text']}},
                'old-model': entry | {'id': 'old-model', 'status': 'deprecated'},
            },
        },
    }
    presets = md.list_presets(catalog)
    ds = next(p for p in presets if p['id'] == 'deepseek')
    assert ds['base'] == 'https://api.deepseek.com/v1' and ds['protocol'] == 'chat'
    assert ds['env'] == ['DEEPSEEK_API_KEY'] and len(ds['models']) == 1
    oa = next(p for p in presets if p['id'] == 'openai')
    assert oa['base'] == 'https://api.openai.com/v1' and oa['protocol'] == 'responses'
    assert [m['id'] for m in oa['models']] == ['gpt-5']

    # 4. Enrichment: upstream fields win, missing fields filled by matched provider or global exact ID.
    up_row = {'id': 'deepseek-flash', 'context': 999, 'efforts': [], 'modalities': {'input': None, 'output': None},
              'modality_sources': {'input': 'unknown', 'output': 'unknown'}}
    enriched = md.enrich_model(up_row, 'deepseek-flash', 'https://api.deepseek.com/v1', catalog)
    assert enriched['context'] == 999, 'upstream context must win'
    assert enriched['modalities']['input'] == ['text', 'image'] and enriched['modality_sources']['input'] == 'auto'
    assert enriched['efforts'] == ['low', 'high', 'max']
    assert enriched['effort_source'] == 'auto'

    # 4c. effort_source: 'auto' tracks catalog/upstream; 'manual' locks explicit user levels.
    stale_auto = md.enrich_model({'id': 'deepseek-flash', 'effort_source': 'auto', 'efforts': ['low', 'medium', 'high', 'xhigh']},
                                 'deepseek-flash', 'https://api.deepseek.com/v1', catalog)
    assert stale_auto['efforts'] == ['low', 'high', 'max'] and stale_auto['effort_source'] == 'auto', stale_auto
    locked_manual = md.enrich_model({'id': 'deepseek-flash', 'effort_source': 'manual', 'efforts': ['high']},
                                    'deepseek-flash', 'https://api.deepseek.com/v1', catalog)
    assert locked_manual['efforts'] == ['high'] and locked_manual['effort_source'] == 'manual', locked_manual
    upstream_auto = md.enrich_model({'id': 'deepseek-flash', 'effort_source': 'auto', 'efforts': ['low', 'high', 'max']},
                                    'deepseek-flash', 'https://api.deepseek.com/v1', catalog, upstream_levels=['low', 'high'])
    assert upstream_auto['efforts'] == ['low', 'high'], upstream_auto
    assert isinstance(md.cached_catalog(), dict)

    # Global exact ID lookup for an aggregator gateway base.
    gw = md.enrich_model({'id': 'deepseek-flash', 'context': None, 'efforts': [], 'modalities': {'input': None, 'output': None},
                          'modality_sources': {'input': 'unknown', 'output': 'unknown'}},
                         'deepseek-flash', 'https://gateway.example.com/v1', catalog)
    assert gw['context'] == 321000 and gw['modalities']['input'] == ['text', 'image']

    # 5. Offline / failure cache fallback never raises.
    with tempfile.TemporaryDirectory() as d:
        old_data = os.environ.get('NORI_PLUGIN_DATA')
        old_url = os.environ.get('NORI_MODELS_DEV_URL')
        try:
            os.environ['NORI_PLUGIN_DATA'] = d
            os.environ['NORI_MODELS_DEV_URL'] = 'http://127.0.0.1:1/unreachable'
            md._memory.update(at=0.0, data=None)
            # Empty cache -> graceful empty dict
            data, source = md.get_catalog(force=True)
            assert data == {} and source == 'none'
            # Write stale cache -> returns stale cache on network failure
            md._atomic_write(md.cache_path(), json.dumps({'fetched_at': 1, 'providers': {'cached': {'models': {}}}}))
            md._memory.update(at=0.0, data=None)
            data, source = md.get_catalog(force=True)
            assert 'cached' in data and source == 'stale-cache', (data, source)
        finally:
            if old_data is None:
                os.environ.pop('NORI_PLUGIN_DATA', None)
            else:
                os.environ['NORI_PLUGIN_DATA'] = old_data
            if old_url is None:
                os.environ.pop('NORI_MODELS_DEV_URL', None)
            else:
                os.environ['NORI_MODELS_DEV_URL'] = old_url

    # 6. Modality policy helper in main.py: known list enforced, None unconfirmed allowed.
    os.environ['NORI_PLUGIN_DATA'] = tempfile.mkdtemp(prefix='md-unit-env-')
    os.environ['NORI_PLUGIN_ID'] = 'providers'
    sys.path.insert(0, str(ROOT / 'plugins/providers'))
    main_mod = load_module('providers_main_mod_unit', ROOT / 'plugins/providers/main.py')
    main_mod.check_modality_allowed(None, 'image')  # must not raise
    main_mod.check_modality_allowed(['text', 'image'], 'image')  # must not raise
    try:
        main_mod.check_modality_allowed(['text'], 'image')
        raise AssertionError('explicit text-only list must refuse image')
    except ValueError as e:
        assert '不支持此输入模态' in str(e)
    print('unit OK: base/protocol mapping, presets filtering, catalog enrichment precedence, offline fallback, modality policy')


class FixtureServer(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def catalog(self):
        port = self.server.server_port
        return {
            'testprov': {
                'id': 'testprov', 'name': 'Test Provider', 'npm': '@ai-sdk/openai-compatible',
                'api': f'http://127.0.0.1:{port}/v1', 'env': ['TESTPROV_API_KEY'],
                'models': {
                    'm-vision': {
                        'id': 'm-vision', 'limit': {'context': 321000, 'output': 8192},
                        'modalities': {'input': ['text', 'image', 'pdf'], 'output': ['text']},
                        'reasoning': True,
                        'reasoning_options': [{'type': 'toggle'}, {'type': 'effort', 'values': ['low', 'high', 'max']}],
                        'last_updated': '2026-12-05',
                    },
                    'm-deprecated': {'id': 'm-deprecated', 'status': 'deprecated', 'modalities': {'output': ['text']}},
                    'text-embedding-3-test': {'id': 'text-embedding-3-test', 'modalities': {'input': ['text'], 'output': ['text']}},
                },
            },
            'official-md': {
                'id': 'official-md', 'name': 'Official MD', 'npm': '@ai-sdk/openai-compatible',
                'api': 'https://official-md.example.com', 'env': ['OFFICIAL_MD_API_KEY'],
                'models': {
                    'shared-official': {
                        'id': 'shared-official', 'limit': {'context': 555000},
                        'modalities': {'input': ['text', 'image'], 'output': ['text']}, 'reasoning': False,
                        'last_updated': '2026-11-01',
                    },
                },
            },
        }

    def do_GET(self):
        if self.path == '/modelsdev/api.json':
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.end_headers()
            self.wfile.write(json.dumps(self.catalog()).encode())
            return
        if self.path == '/v1/models':
            # Standard贫瘠 OpenAI /models: IDs only, no context or modalities!
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.end_headers()
            self.wfile.write(json.dumps({'data': [
                {'id': 'm-vision', 'object': 'model'},
                {'id': 'agg-only-missing', 'object': 'model'},
            ]}).encode())
            return
        self.send_response(404)
        self.end_headers()

    def do_POST(self):
        if self.path != '/v1/chat/completions':
            self.send_response(404)
            self.end_headers()
            return
        req = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        has_image = any(
            isinstance(m.get('content'), list) and any(p.get('type') == 'image_url' for p in m['content'])
            for m in req.get('messages', [])
        )
        text = 'IMAGE_ACCEPTED' if has_image else 'TEXT_OK'
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        for e in ({'choices': [{'delta': {'content': text}}]}, {'choices': [{'delta': {}, 'finish_reason': 'stop'}]}):
            self.wfile.write(('data: ' + json.dumps(e) + '\n\n').encode())
        self.wfile.write(b'data: [DONE]\n\n')


def e2e_test():
    if not CLI.exists():
        raise SystemExit('Build target/debug/nori first: cargo build -p nori-cli')
    server = ThreadingHTTPServer(('127.0.0.1', 0), FixtureServer)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        port = s.getsockname()[1]

    with tempfile.TemporaryDirectory(prefix='nori-md-e2e-') as home:
        pkg = Path(home) / 'providers-copy'
        shutil.copytree(ROOT / 'plugins/providers', pkg, ignore=shutil.ignore_patterns('__pycache__', 'test_*'))
        env = dict(
            os.environ, NORI_HOME=home,
            NORI_MODELS_DEV_URL=f'http://127.0.0.1:{server.server_port}/modelsdev/api.json',
            TESTPROV_API_KEY='env-secret-key-123',
            SECRET_OTHER_VALUE='do-not-leak-this',
        )
        for k in ('NORI_API_BASE', 'NORI_API_KEY', 'NORI_MODEL'):
            env.pop(k, None)
        subprocess.run([str(CLI), 'pkg', 'link', str(pkg)], env=env, check=True, stdout=subprocess.DEVNULL)

        def api(path, data=None, method=None, timeout=20):
            req = urllib.request.Request(
                f'http://127.0.0.1:{port}/api/{path}',
                None if data is None and method is None else json.dumps(data).encode(),
                {'Content-Type': 'application/json'}, method=method,
            )
            with urllib.request.urlopen(req, timeout=timeout) as r:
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

            # 1. Presets pre-populated with context / modalities (pdf filtered) / efforts / no deprecated / env names.
            presets = config('presets')
            p = next(x for x in presets if x['id'] == 'testprov')
            assert p['base'] == f'http://127.0.0.1:{server.server_port}/v1' and p['protocol'] == 'chat', p
            assert p['env'] == ['TESTPROV_API_KEY']
            ids = [m['id'] for m in p['models']]
            assert ids == ['m-vision'], ids
            assert p['models'][0]['context'] == 321000
            assert p['models'][0]['modalities'] == {'input': ['text', 'image'], 'output': ['text']}
            assert p['models'][0]['efforts'] == ['low', 'high', 'max']

            # 2. Env key auto-fill endpoint & safety guard on non *_API_KEY names.
            ek = config('env_key', name='TESTPROV_API_KEY')
            assert ek == {'name': 'TESTPROV_API_KEY', 'value': 'env-secret-key-123'}, ek
            try:
                config('env_key', name='SECRET_OTHER_VALUE')
                raise AssertionError('non _API_KEY env read must be rejected')
            except HTTPError as e:
                assert e.code in (400, 500)

            # 3. discover() from ID-only /models auto-enriches m-vision and leaves unknown model unconfirmed.
            draft = dict(name=p['name'], base=p['base'], protocol=p['protocol'], models=[], reasoning_passthrough='auto')
            found = config('discover', provider=draft)
            mv = next(m for m in found if m['id'] == 'm-vision')
            assert mv['context'] == 321000 and mv['modalities']['input'] == ['text', 'image'] and mv['efforts'] == ['low', 'high', 'max'], mv
            unknown = next(m for m in found if m['id'] == 'agg-only-missing')
            assert unknown['context'] is None and unknown['modalities']['input'] is None, unknown

            # 4. Manual save() enriches sparse IDs via global lookup and preserves manual overrides.
            sparse_manual = dict(name='Test Manual', base=p['base'], protocol='chat', reasoning_passthrough='auto', models=[
                {'id': 'shared-official'},  # not even on this provider; global exact ID lookup fills context
                {'id': 'm-vision', 'context': 12345, 'modalities': {'input': ['text'], 'output': ['text']}, 'modality_sources': {'input': 'manual', 'output': 'manual'}},
            ])
            config('save', provider=sparse_manual)
            saved = next(r for r in config('list') if r['name'] == 'Test Manual')
            so = next(m for m in saved['models'] if m['id'] == 'shared-official')
            assert so['context'] == 555000 and so['modalities']['input'] == ['text', 'image'], so
            overridden = next(m for m in saved['models'] if m['id'] == 'm-vision')
            assert overridden['context'] == 12345 and overridden['modalities']['input'] == ['text'], overridden

            # 4a2. effort_source='auto' refreshes stale saved efforts from cache dynamically (even if JSON on disk was
            # edited/stale, without re-save); switching effort_source to 'manual' locks them.
            auto_stale = dict(name='Test Auto Efforts', base=p['base'], protocol='chat', models=[
                {'id': 'm-vision', 'efforts': ['low', 'medium', 'high', 'xhigh'], 'effort_source': 'auto'},
            ])
            config('save', provider=auto_stale)
            auto_uid = next(r['id'] for r in config('list') if r['name'] == 'Test Auto Efforts')
            listed_auto = next(r['models'] for r in config('list') if r['name'] == 'Test Auto Efforts')[0]
            assert listed_auto['efforts'] == ['low', 'high', 'max'] and listed_auto['effort_source'] == 'auto', listed_auto

            # Tamper directly with saved JSON to simulate legacy stale effort arrays on disk.
            pfile = next(Path(home).rglob('providers.json'))
            raw_cfg = json.loads(pfile.read_text(encoding='utf-8'))
            raw_cfg[auto_uid]['models'][0]['efforts'] = ['high', 'xhigh']
            pfile.write_text(json.dumps(raw_cfg), encoding='utf-8')
            cat_auto = next(c for c in config('catalog') if c['id'].endswith('/m-vision') and c['efforts'] != [])
            assert cat_auto['efforts'] == ['low', 'high', 'max'], cat_auto
            list_auto = next(r['models'][0] for r in config('list') if r['id'] == auto_uid)
            assert list_auto['efforts'] == ['low', 'high', 'max'], list_auto

            raw_cfg[auto_uid]['models'][0]['effort_source'] = 'manual'
            pfile.write_text(json.dumps(raw_cfg), encoding='utf-8')
            list_manual = next(r['models'][0] for r in config('list') if r['id'] == auto_uid)
            assert list_manual['efforts'] == ['high', 'xhigh'] and list_manual['effort_source'] == 'manual', list_manual

            # 4b. Per-model `variants` (CC Switch schema): disabled levels excluded from efforts, native params persisted.
            var_models = [
                {'id': 'm-variants', 'context': 128000,
                 'variants': {'none': {'disabled': True}, 'low': {'reasoningEffort': 'low'}, 'high': {'reasoningEffort': 'high'}, 'max': {'reasoningEffort': 'max'}},
                 'modalities': {'input': ['text'], 'output': ['text']}},
            ]
            config('save', provider=dict(name='Test Variants', base=p['base'], protocol='chat', models=var_models))
            vm = next(r['models'][0] for r in config('list') if r['name'] == 'Test Variants')
            assert vm['efforts'] == ['low', 'high', 'max'] and vm['variants']['max'] == {'reasoningEffort': 'max'}, vm
            vc = next(c for c in config('catalog') if c['id'].endswith('/m-variants'))
            assert vc['efforts'] == ['low', 'high', 'max'], vc

            # 5. Unconfirmed modality (`allowed is None`) sends image instead of hard-failing locally.
            # Save Test Manual to also contain agg-only-missing unconfirmed model first.
            manual_models = saved['models'] + [{'id': 'agg-only-missing', 'context': None, 'efforts': [], 'modalities': {'input': None, 'output': None}, 'modality_sources': {'input': 'unknown', 'output': 'unknown'}}]
            config('save', id=saved['id'], provider=dict(name=saved['name'], base=saved['base'], protocol='chat', reasoning_passthrough='auto', models=manual_models))
            up_model_id = next(m['id'] for m in config('catalog') if m['id'].endswith('/agg-only-missing'))
            sess = api('sessions', {'title': 'unknown-mod', 'workspace': home, 'model_override': {'model': up_model_id}})['id']
            up = api(f'sessions/{sess}/attachments', {'name': 'tiny.png', 'mime_type': 'image/png',
                                                     'data': 'data:image/png;base64,' + base64.b64encode(TINY_PNG).decode()}, 'POST')
            r_img = api(f'sessions/{sess}/messages', {'text': 'see this', 'attachments': [up], 'wait': True}, timeout=30)
            assert r_img == {'outcome': 'completed', 'reply': 'IMAGE_ACCEPTED'}, r_img

            # 6. Explicit text-only list still refuses image clearly (modalities remain modality-aware).
            text_only_model = dict(saved['models'][0], id='agg-only-missing', modalities={'input': ['text'], 'output': ['text']},
                                   modality_sources={'input': 'manual', 'output': 'auto'})
            config('save', id=saved['id'], provider=dict(name=saved['name'], base=saved['base'], protocol='chat', reasoning_passthrough='auto', models=[text_only_model]))
            text_only_id = next(m['id'] for m in config('catalog') if m['id'].endswith('/agg-only-missing'))
            sess2 = api('sessions', {'title': 'explicit-text', 'workspace': home, 'model_override': {'model': text_only_id}})['id']
            up2 = api(f'sessions/{sess2}/attachments', {'name': 'tiny.png', 'mime_type': 'image/png',
                                                       'data': 'data:image/png;base64,' + base64.b64encode(TINY_PNG).decode()}, 'POST')
            r_refused = api(f'sessions/{sess2}/messages', {'text': 'see this', 'attachments': [up2], 'wait': True}, timeout=30)
            assert r_refused.get('outcome') == 'failed' and '不支持此输入模态' in str(r_refused.get('error') or ''), r_refused

            print('E2E OK: presets pre-fill, env key detection & guard, ID-only /models enriched from catalog, manual/global precedence, unknown modality passes & known text-only refuses')
        finally:
            process.terminate()
            process.wait(timeout=15)
            server.shutdown()


if __name__ == '__main__':
    unit_tests()
    e2e_test()
