import sys

# Keep line-protocol stdio on UTF-8 regardless of OS locale (Chinese Windows defaults to GBK).
for _s in (sys.stdin, sys.stdout, sys.stderr):
    try:
        if hasattr(_s, 'reconfigure'):
            _s.reconfigure(encoding='utf-8', errors='replace')
    except Exception:
        pass

"""Provider configuration stays outside the plugin package and browser storage."""
import json
import os
import base64
import mimetypes
from pathlib import Path
import sys
import tempfile
import time
from urllib.error import HTTPError, URLError
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener
import uuid

from protocols import stream

STORE = Path(os.environ['NORI_PLUGIN_DATA']) / 'providers.json'
PREFIX = 'plugin://' + os.environ['NORI_PLUGIN_ID'] + '/'
EFFORTS = ['none', 'minimal', 'low', 'medium', 'high', 'xhigh']
PROTOCOLS = ('chat', 'responses', 'anthropic')
MODALITIES = ('text', 'image', 'audio', 'video')


def load():
    if not STORE.exists():
        return {}
    try:
        data = json.loads(STORE.read_text(encoding='utf-8'))
    except ValueError:
        raise ValueError('providers.json 格式无效') from None
    if not isinstance(data, dict):
        raise ValueError('providers.json 格式无效')
    return data


def commit(config):
    STORE.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    fd, tmp_name = tempfile.mkstemp(prefix='.providers-', suffix='.tmp', dir=str(STORE.parent))
    try:
        with os.fdopen(fd, 'w', encoding='utf-8') as tmp:
            json.dump(config, tmp, ensure_ascii=False, indent=2)
        for attempt in range(10):
            try:
                os.replace(tmp_name, STORE)
                break
            except PermissionError:
                if attempt == 9:
                    raise
                time.sleep(0.05)
    finally:
        try:
            os.unlink(tmp_name)
        except OSError:
            pass


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def connect(provider, path, data=None):
    headers = {'Content-Type': 'application/json'}
    if provider['protocol'] == 'anthropic':
        headers['anthropic-version'] = '2023-06-01'
        if provider['key']:
            headers['x-api-key'] = provider['key']
    elif provider['key']:
        headers['Authorization'] = 'Bearer ' + provider['key']
    req = Request(provider['base'] + '/' + path, None if data is None else json.dumps(data).encode(), headers)
    try:
        return build_opener(NoRedirect).open(req, timeout=12 if data is None else 180)
    except HTTPError as error:
        raise ValueError(f'服务商返回 HTTP {error.code}，请检查地址、协议、密钥及模型参数') from None
    except (URLError, TimeoutError):
        raise ValueError('连接服务商失败或超时') from None


def model(value):
    name = value['id'].strip()
    if not name or len(name.encode()) > 400:
        raise ValueError('请检查模型 ID')
    context = value.get('context') or None
    if context is not None and (type(context) is not int or not 1 <= context <= 100_000_000):
        raise ValueError('上下文长度应为正整数')
    efforts = value.get('efforts', [])
    if not isinstance(efforts, list) or any(e not in EFFORTS for e in efforts):
        raise ValueError('思考档位无效')
    modalities = value.get('modalities') or {}
    if isinstance(modalities, list):
        modalities = {'input':modalities,'output':None}
    inputs = modalities.get('input', value.get('input_modalities'))
    outputs = modalities.get('output', value.get('output_modalities'))
    for values in (inputs, outputs):
        if values is not None and (not isinstance(values, list) or any(m not in MODALITIES for m in values)):
            raise ValueError('输入或输出模态无效')
    sources = value.get('modality_sources') or {}
    source = value.get('modality_source', 'manual')
    if source not in ('manual', 'auto', 'unknown'):
        raise ValueError('模态来源无效')
    return dict(id=name, context=context, efforts=[e for e in EFFORTS if e in efforts],
                modalities=dict(input=inputs, output=outputs),
                modality_sources=dict(input=sources.get('input', source if inputs is not None else 'unknown'),
                                      output=sources.get('output', source if outputs is not None else 'unknown')))


def discover(provider):
    with connect(provider, 'models') as response:
        try:
            raw = json.loads(response.read(8_000_000))
        except ValueError:
            raise ValueError('服务商返回了无效的模型列表') from None
    if not isinstance(raw, (list, dict)):
        raise ValueError('服务商返回了无效的模型列表')
    rows = raw if isinstance(raw, list) else raw.get('data', raw.get('models', []))
    found = {}
    for row in rows:
        if isinstance(row, str):
            row = {'id': row}
        name = row.get('id') or row.get('name')
        if not name:
            continue
        context = row.get('context_length') or row.get('context_window') or row.get('max_input_tokens')
        levels = row.get('reasoning_efforts') or row.get('supported_reasoning_efforts') or []
        architecture = row.get('architecture') or {}
        input_modalities = row.get('input_modalities') or architecture.get('input_modalities')
        output_modalities = row.get('output_modalities') or architecture.get('output_modalities')
        explicit_modalities = row.get('modalities')
        if isinstance(explicit_modalities, list):
            explicit_modalities = {'input':explicit_modalities,'output':None}
        if explicit_modalities is None and (input_modalities is not None or output_modalities is not None):
            explicit_modalities = dict(input=input_modalities, output=output_modalities)
        if explicit_modalities is None and isinstance(row.get('capabilities'), dict):
            capabilities = row['capabilities']
            if any(key in capabilities for key in ('input_modalities', 'output_modalities')):
                explicit_modalities = dict(input=capabilities.get('input_modalities'),
                                           output=capabilities.get('output_modalities'))
        candidate = model(dict(id=name, context=context if type(context) is int else None,
                                 efforts=[e for e in EFFORTS if e in levels],
                                 modalities=explicit_modalities,
                                 modality_source='auto' if explicit_modalities is not None else 'unknown'))
        if explicit_modalities is None:
            candidate['modalities'] = dict(input=None,output=None)
            candidate['modality_sources'] = dict(input='unknown',output='unknown')
        found[name] = candidate
    if not found:
        raise ValueError('未发现模型，请检查协议或手动添加模型 ID')
    return list(found.values())


def provider_from(draft, saved):
    base = draft['base'].strip().rstrip('/')
    parsed = urlsplit(base)
    if parsed.scheme not in ('http','https') or not parsed.hostname or parsed.username or parsed.query or parsed.fragment:
        raise ValueError('需要完整的 API 根地址，不能携带凭据或查询参数')
    if draft['protocol'] not in PROTOCOLS or not draft['name'].strip():
        raise ValueError('请检查服务商名称和协议')
    key = draft.get('key')
    if key is None:
        if saved.get('key') and base != saved['base']:
            raise ValueError('地址变更后需重新填写密钥或清除旧密钥')
        key = saved.get('key', '')
    if not isinstance(key, str) or not key.isascii() or '\n' in key or '\r' in key:
        raise ValueError('密钥格式无效')
    return dict(name=draft['name'].strip(), base=base, protocol=draft['protocol'], key=key.strip())


def configure(action):
    config = load()
    op = action['op']
    if op == 'catalog':
        return [dict(id=PREFIX + uid + '/' + m['id'], label=p['name'] + ' · ' + m['id'],
                     context=m['context'], efforts=m['efforts'], modalities=m['modalities'],
                     modality_sources=m['modality_sources']) for uid,p in config.items() for m in p['models']]
    if op == 'list':
        return [dict(id=uid, has_key=bool(p['key']), **{k:v for k,v in p.items() if k!='key'}) for uid,p in config.items()]
    uid = action.get('id')
    if uid and uid not in config:
        raise ValueError('服务商已不存在，请刷新')
    if op == 'delete' and uid:
        del config[uid]
        commit(config)
        return True
    draft = action['provider']
    provider = provider_from(draft, config.get(uid, {}))
    if op == 'discover':
        return discover(provider)
    if op != 'save':
        raise ValueError('未知操作')
    entries = [model(m) for m in draft['models']] if draft.get('models') else discover(provider)
    if not entries or len({m['id'] for m in entries}) != len(entries):
        raise ValueError('至少需要一个模型，模型 ID 不能重复')
    if any(p['name'] == provider['name'] for k,p in config.items() if k!=uid):
        raise ValueError('服务商名称已存在')
    uid = uid or uuid.uuid4().hex
    config[uid] = dict(provider, models=entries)
    commit(config)
    return uid


def output(message):
    print(json.dumps(message, ensure_ascii=False), flush=True)


def generate(request):
    uid, name = request['model'].removeprefix(PREFIX).split('/',1)
    provider = load().get(uid)
    selected = provider and next((m for m in provider['models'] if m['id']==name), None)
    if not selected:
        raise ValueError('模型不在当前目录中，请重新选择')
    effort = request.get('reasoning_effort')
    if effort and effort not in selected['efforts']:
        raise ValueError('此模型不支持当前思考档位，请切回默认思考')
    if selected['context']:
        request['system'] += f"\nContext window: {selected['context']} tokens. Consolidate long history before reaching the limit."
    has_attachments=any(item.get('attachments') for item in request['items'])
    session_dir=None
    if has_attachments:
        root=Path(os.environ['NORI_HOME'],'sessions').resolve()
        session_dir=Path(request.get('session_dir') or '').resolve()
        if not session_dir.is_relative_to(root):
            raise ValueError('附件活动目录无效')
    for item in request['items']:
        for attachment in item.get('attachments',[]):
            relative=Path(attachment.get('path',''))
            if relative.is_absolute() or any(part in ('.','..') for part in relative.parts):
                raise ValueError('附件相对路径无效')
            path=(session_dir/relative).resolve()
            if not path.is_relative_to(session_dir) or not path.is_file():
                raise ValueError('附件文件不存在或路径无效')
            if path.stat().st_size>48*1024*1024:
                raise ValueError('附件大小超限')
            modality=attachment.get('modality')
            allowed=selected['modalities']['input']
            if allowed is None or modality not in allowed:
                raise ValueError(f'所选模型的输入模态未确认或不支持：{modality}')
            mime=attachment.get('mime_type') or mimetypes.guess_type(path.name)[0] or 'application/octet-stream'
            if not (modality=='image' and mime.startswith('image/') or modality=='audio' and mime.startswith('audio/') or modality=='video' and mime.startswith('video/')):
                raise ValueError('附件类型与模态不匹配')
            attachment['data_url']=f"data:{mime};base64,"+base64.b64encode(path.read_bytes()).decode()
            attachment['mime_type']=mime
    stream(request, provider['protocol'], name, lambda path,data:connect(provider,path,data), output)


if __name__ == '__main__':
    if '--model-stream' in sys.argv:
        try:
            generate(json.load(sys.stdin))
            output('finished')
        except Exception as exc:
            output({'error':str(exc) if isinstance(exc, ValueError) else '服务商响应异常：' + type(exc).__name__})
    else:
        for line in sys.stdin:
            if not line.strip():
                continue
            msg = None
            try:
                msg = json.loads(line)
            except Exception as exc:
                print(f'providers: invalid JSON line: {exc}', file=sys.stderr, flush=True)
                continue
            if not isinstance(msg, dict):
                continue
            try:
                if msg.get('type')=='describe':
                    output(dict(type='describe',id=msg.get('id'),model_provider=True))
                elif msg.get('method')=='provider_config':
                    output(dict(type='result',id=msg['id'],data=configure(msg['action'])))
            except Exception as exc:
                if msg.get('id') is None:
                    print(f'providers: {exc}', file=sys.stderr, flush=True)
                else:
                    output(dict(type='error',id=msg.get('id'),message=str(exc) if isinstance(exc,ValueError) else '配置失败：'+type(exc).__name__))
