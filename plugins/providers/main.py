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
import re
import socket
import ssl
from pathlib import Path
import sys
import tempfile
import time
from urllib.error import HTTPError, URLError
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener
import uuid

from protocols import stream
import errors
import models_dev

STORE = Path(os.environ['NORI_PLUGIN_DATA']) / 'providers.json'
PREFIX = 'plugin://' + os.environ['NORI_PLUGIN_ID'] + '/'
PROTOCOLS = ('chat', 'responses', 'anthropic')
MODALITIES = ('text', 'image', 'audio', 'video')
REASONING_PASSTHROUGH_MODES = ('auto', 'on', 'off')
# Known OpenAI-compatible chat endpoints that use `reasoning_content` on assistant messages.
REASONING_AUTO_HOSTS = ('deepseek.com', 'moonshot.cn', 'moonshot.ai', 'dashscope.aliyuncs.com')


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
    url = provider['base'] + '/' + path
    req = Request(url, None if data is None else json.dumps(data).encode(), headers)
    timeout_s = 12 if data is None else 180
    stage = '拉取模型列表（GET /models）' if data is None and path == 'models' else f'模型推理请求（{provider["protocol"]} 协议 · /{path}）'
    base_fields = {
        '失败阶段': stage,
        '服务商名称': provider.get('name') or provider.get('protocol'),
        '协议': provider.get('protocol'),
        '请求地址': url,
        '超时阈值（秒）': timeout_s,
        '请求参数摘要': errors.request_summary(data),
    }
    secrets = [provider.get('key') or '']
    try:
        return build_opener(NoRedirect).open(req, timeout=timeout_s)
    except HTTPError as error:
        try:
            raw_bytes = error.read(2 * 1024 * 1024)
        except Exception:
            raw_bytes = b''
        raw_text = raw_bytes.decode('utf-8', 'replace')
        upstream_msg = ''
        try:
            parsed = json.loads(raw_text) if raw_text.strip() else {}
            if isinstance(parsed, dict):
                eobj = parsed.get('error')
                if isinstance(eobj, dict):
                    upstream_msg = str(eobj.get('message') or eobj.get('type') or eobj.get('code') or '')
                elif isinstance(eobj, str):
                    upstream_msg = eobj
                if not upstream_msg and isinstance(parsed.get('message'), str):
                    upstream_msg = parsed['message']
        except Exception:
            pass
        ctype = (error.headers.get('Content-Type') if error.headers else '') or ''
        headline_msg = errors.first_line(upstream_msg, 150) if upstream_msg else (
            f'返回非 JSON 内容（{ctype or "未知 Content-Type"}）' if raw_text.strip() else '响应体为空'
        )
        fields = dict(base_fields)
        fields.update({
            'HTTP 状态码': f'{error.code} {error.reason or ""}'.strip(),
            '上游错误消息': upstream_msg or '（未能从 JSON 提取 error.message，见下方完整原文）',
            '处理建议': errors.http_hint(error.code),
        })
        if error.headers:
            for hk in ('x-request-id', 'request-id', 'cf-ray', 'retry-after', 'content-type'):
                hv = error.headers.get(hk)
                if hv:
                    fields[f'响应头 {hk}'] = hv
        raise errors.build_error(f'服务商返回 HTTP {error.code}：{headline_msg}', fields,
                                 raw=raw_text if raw_text.strip() else '（空响应体）', exc=error, secrets=secrets) from None
    except URLError as error:
        reason = error.reason
        reason_type = type(reason).__name__ if reason is not None else 'URLError'
        reason_text = str(reason) if reason is not None else str(error)
        rlow = (reason_type + ' ' + reason_text).lower()
        if isinstance(reason, ssl.SSLCertVerificationError) or 'certificate' in rlow or 'ssl' in rlow:
            hint = 'SSL/TLS 证书校验失败：检查系统时间是否准确、是否有抓包代理/公司网关证书拦截、或自建网关证书链不完整。'
        elif isinstance(reason, socket.gaierror) or 'name or service not known' in rlow or 'getaddrinfo' in rlow or 'nodename' in rlow:
            hint = 'DNS 域名解析失败：检查 API 根地址域名拼写、本机网络/DNS、是否需要代理才能访问该域名。'
        elif isinstance(reason, ConnectionRefusedError) or 'connection refused' in rlow or 'errno 111' in rlow:
            hint = '目标地址拒绝连接（Connection refused）：检查 API 根地址端口是否正确、本地代理/服务是否已启动并监听该端口。'
        elif isinstance(reason, (TimeoutError, socket.timeout)) or 'timed out' in rlow or 'timeout' in rlow:
            hint = f'网络连接或响应超时（本次超时阈值 {timeout_s} 秒）：检查网络链路/代理（HTTPS_PROXY）或上游响应速度。'
        else:
            hint = '网络层请求未到达有效响应：检查本机网络、防火墙/代理设置（HTTPS_PROXY / HTTP_PROXY）以及 URL 协议（http/https）。'
        fields = dict(base_fields)
        fields.update({
            '底层网络错误类型': reason_type,
            '底层原因（reason）': reason_text,
            '异常完整 repr': repr(error),
            '处理建议': hint,
        })
        raise errors.build_error(f'连接服务商失败（{reason_type}）：{errors.first_line(reason_text, 120)}', fields,
                                 exc=error, secrets=secrets) from None
    except (TimeoutError, socket.timeout) as error:
        fields = dict(base_fields)
        fields.update({'底层超时异常': f'{type(error).__name__}: {error}',
                       '处理建议': f'请求超过 {timeout_s} 秒未返回完整响应而超时（超时只结束本次客户端等待，上游可能仍在生成）。'})
        raise errors.build_error(f'请求服务商超时（超过 {timeout_s} 秒）：{type(error).__name__}', fields,
                                 exc=error, secrets=secrets) from None


def model(value):
    name = value['id'].strip()
    if not name or len(name.encode()) > 400:
        raise ValueError('请检查模型 ID')
    context = value.get('context') or None
    if context is not None and (type(context) is not int or not 1 <= context <= 100_000_000):
        raise ValueError('上下文长度应为正整数')
    def ok_key(k):
        return isinstance(k, str) and bool(re.fullmatch(r'[a-z][a-z0-9_-]{0,31}', k))

    variants = value.get('variants')
    if variants is not None and not isinstance(variants, dict):
        raise ValueError('variants 应为对象（档位名 → 参数）')
    if variants is not None:
        variants = {k: dict(v) for k, v in variants.items() if ok_key(k) and isinstance(v, dict)}
        if not variants:
            variants = None
    efforts = value.get('efforts', [])
    if not isinstance(efforts, list) or any(not ok_key(e) for e in efforts):
        raise ValueError('思考档位无效（应为 low/high/max/xhigh 等小写档位标识）')
    if variants:
        # Like OpenCode/CC Switch: variants keys (excluding `disabled: true`) define available levels.
        # `efforts` (a JSON array, order-preserving across serde_json) supplies explicit order when given;
        # otherwise sort variant keys weakest-to-strongest (unknown names keep stable order after).
        enabled = [k for k, v in variants.items() if not v.get('disabled')]
        chosen = [e for e in dict.fromkeys(efforts) if e in enabled]
        order = chosen or enabled
        rank = {'none': 0, 'minimal': 1, 'low': 2, 'medium': 3, 'high': 4, 'xhigh': 5, 'max': 6, 'ultra': 7}
        efforts = [v for _, v in sorted(enumerate(order), key=lambda p: (rank.get(p[1], 99), p[0]))]
    else:
        efforts = list(dict.fromkeys(efforts))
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
    effort_source = value.get('effort_source', 'auto')
    if effort_source not in ('auto', 'manual'):
        raise ValueError('effort_source 应为 auto（自动获取目录档位）或 manual（手动指定）')
    out = dict(id=name, context=context, efforts=efforts,
               modalities=dict(input=inputs, output=outputs),
               modality_sources=dict(input=sources.get('input', source if inputs is not None else 'unknown'),
                                     output=sources.get('output', source if outputs is not None else 'unknown')),
               effort_source=effort_source)
    if variants:
        out['variants'] = variants
    return out


def with_auto_efforts(selected, provider_base):
    """Refresh auto-sourced efforts from cached models.dev catalog without any network I/O.
    Manual efforts and explicit variants always win. Safe on every model request."""
    if selected.get('effort_source', 'auto') == 'manual' or selected.get('variants'):
        return selected
    try:
        catalog = models_dev.cached_catalog()
        if not catalog:
            return selected
        eff = models_dev.enrich_model(dict(selected), str(selected['id']), provider_base, catalog).get('efforts')
        if eff and list(eff) != list(selected.get('efforts') or []):
            return dict(selected, efforts=list(eff))
    except Exception:
        pass
    return selected


def discover(provider):
    with connect(provider, 'models') as response:
        raw_bytes = response.read(8_000_000)
    try:
        raw = json.loads(raw_bytes)
    except ValueError as exc:
        raise errors.build_error('服务商 /models 返回了非 JSON 内容（模型列表解析失败）',
                                 {'请求地址': provider.get('base', '') + '/models', '协议': provider.get('protocol'),
                                  '服务商名称': provider.get('name'),
                                  '处理建议': '该地址可能不是兼容的 /models 接口，或返回了 HTML 登录页/网关错误页；可在服务商编辑里手动添加模型 ID，或检查 API 根地址。'},
                                 raw=raw_bytes.decode('utf-8', 'replace')[:16000], exc=exc) from None
    if not isinstance(raw, (list, dict)):
        raise errors.build_error('服务商 /models 返回了非预期 JSON 结构（既不是数组也不是对象）',
                                 {'请求地址': provider.get('base', '') + '/models', '实际类型': type(raw).__name__,
                                  '处理建议': '可在服务商编辑里手动添加模型 ID。'},
                                 raw=raw_bytes.decode('utf-8', 'replace')[:16000]) from None
    rows = raw if isinstance(raw, list) else raw.get('data', raw.get('models', []))
    # OpenAI's /models often returns only model IDs; enrich missing context/modalities/efforts
    # from cached models.dev metadata (explicit upstream metadata always wins).
    catalog, _ = models_dev.get_catalog()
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
        upstream_levels = [e for e in levels if isinstance(e, str)] or None
        candidate = model(dict(id=name, context=context if type(context) is int else None,
                                 efforts=[e for e in levels if isinstance(e, str)],
                                 modalities=explicit_modalities,
                                 modality_source='auto' if explicit_modalities is not None else 'unknown',
                                 effort_source='auto'))
        if explicit_modalities is None:
            candidate['modalities'] = dict(input=None,output=None)
            candidate['modality_sources'] = dict(input='unknown',output='unknown')
        candidate = model(models_dev.enrich_model(candidate, str(name), provider.get('base', ''), catalog,
                                                 upstream_levels=upstream_levels))
        found[name] = candidate
    if not found:
        keys_info = list(raw.keys()) if isinstance(raw, dict) else f'顶层为数组（长度 {len(raw)}）'
        raise errors.build_error('服务商 /models 返回中未解析到任何模型（模型数组为空或字段名非 data/models）',
                                 {'请求地址': provider.get('base', '') + '/models', '顶层 JSON 结构': str(keys_info),
                                  '处理建议': '若该服务商的模型列表不在 data/models 字段下，可在界面手动添加模型 ID；否则确认该账号是否已开通模型权限。'},
                                 raw=raw_bytes.decode('utf-8', 'replace')[:16000])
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
    passthrough = draft.get('reasoning_passthrough', saved.get('reasoning_passthrough', 'auto'))
    if isinstance(passthrough, bool):
        passthrough = 'on' if passthrough else 'off'
    if passthrough not in REASONING_PASSTHROUGH_MODES:
        raise ValueError('思考链回传设置无效（可选 auto / on / off）')
    return dict(name=draft['name'].strip(), base=base, protocol=draft['protocol'], key=key.strip(),
                reasoning_passthrough=passthrough)


def should_pass_reasoning(provider):
    """Whether to echo stored assistant `reasoning` back as `reasoning_content` on chat requests.

    DeepSeek thinking mode with tools expects prior reasoning_content back; strict OpenAI-style
    schemas do not accept it, so `auto` only enables it on known reasoning_content hosts. Only the
    `chat` protocol uses this field (Anthropic thinking signatures / Responses items differ).
    """
    mode = provider.get('reasoning_passthrough', 'auto')
    if provider.get('protocol') != 'chat':
        return False
    if mode in ('on', True):
        return True
    if mode in ('off', False):
        return False
    host = (urlsplit(provider.get('base', '')).hostname or '').lower()
    return any(host == h or host.endswith('.' + h) for h in REASONING_AUTO_HOSTS)


def configure(action):
    config = load()
    op = action['op']
    if op == 'catalog':
        return [dict(id=PREFIX + uid + '/' + m['id'], label=p['name'] + ' · ' + m['id'],
                     context=m['context'], efforts=with_auto_efforts(m, p['base'])['efforts'],
                     modalities=m['modalities'], modality_sources=m['modality_sources'],
                     effort_source=m.get('effort_source', 'auto'))
                for uid,p in config.items() for m in p['models']]
    if op == 'list':
        rows = []
        for uid, p in config.items():
            models = [with_auto_efforts(m, p['base']) for m in p['models']]
            row = dict(id=uid, has_key=bool(p['key']), **{k: v for k, v in p.items() if k not in ('key', 'models')})
            row['models'] = models
            row.setdefault('reasoning_passthrough', 'auto')
            rows.append(row)
        return rows
    if op == 'presets':
        # OpenCode / CC Switch style presets: base URL, protocol, env key names and pre-filled models
        # from cached models.dev catalog. Returns cached data immediately (stale cache refreshes on a
        # background thread) so it never blocks the single-threaded plugin loop on network.
        catalog = models_dev.catalog_for_ui()
        return models_dev.list_presets(catalog)
    if op == 'env_key':
        # Only ever read *_API_KEY environment variables; never expose arbitrary process env vars.
        name = str(action.get('name') or '')
        if not re.fullmatch(r'[A-Z][A-Z0-9_]{1,60}_API_KEY', name):
            raise ValueError('只能查询 *_API_KEY 形式的密钥环境变量名')
        return dict(name=name, value=os.environ.get(name))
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
    if draft.get('models'):
        catalog, _ = models_dev.get_catalog()
        entries = [model(models_dev.enrich_model(m, str(m['id']), provider['base'], catalog)) for m in draft['models']]
    else:
        entries = discover(provider)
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


def check_modality_allowed(allowed, modality):
    """Enforce explicit known modality lists; leave unconfirmed (`None`) metadata to upstream.

    Previously `allowed is None` raised locally and forced users to hand-tick checkboxes whenever
    a provider's /models did not report modalities. OpenCode/CC Switch style behavior: known limits
    are respected; unreported limits are tried and the API gives the authoritative verdict.
    """
    if isinstance(allowed, list) and modality not in allowed:
        raise errors.build_error(
            f'所选模型不支持此输入模态：{modality}（当前声明输入模态：{allowed}）',
            {'请求模态': modality, '模型声明输入模态': allowed,
             '处理建议': '改用纯文本输入（如先用脚本/OCR/关键帧提取转成文本）、换用支持该模态的模型，或确认该模型确实支持后在服务商「模型参数 → 输入模态」里手动勾选对应模态。'},
        )


def generate(request):
    uid, name = request['model'].removeprefix(PREFIX).split('/',1)
    provider = load().get(uid)
    selected = provider and next((m for m in provider['models'] if m['id']==name), None)
    if not selected:
        raise errors.build_error(f'模型不在当前服务商目录中：{name}',
                                 {'服务商名称': provider.get('name') if provider else uid, '服务商 ID': uid, '模型 ID': name,
                                  '处理建议': '该模型可能已被移除或模型 ID 变更。请到「设置 → 模型服务商」重新拉取/添加该模型，或在设置里重新选择模型。'})
    selected = with_auto_efforts(selected, provider.get('base', ''))
    effort = request.get('reasoning_effort')
    if effort and effort not in selected['efforts']:
        raise errors.build_error(f'此模型不支持当前思考档位：{effort}（支持列表：{selected["efforts"] or "无/未设置"}）',
                                 {'模型 ID': name, '服务商名称': provider.get('name'), '请求的 reasoning_effort': effort,
                                  '模型支持的思考档位': selected['efforts'],
                                  '处理建议': '把思考档位切换为支持列表中的值，或清空思考档位跟随模型默认；若确认该模型支持此档位，可在「设置 → 模型服务商 → 模型参数 → 支持的档位」里勾选。'})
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
            check_modality_allowed(allowed, modality)
            mime=attachment.get('mime_type') or mimetypes.guess_type(path.name)[0] or 'application/octet-stream'
            if not (modality=='image' and mime.startswith('image/') or modality=='audio' and mime.startswith('audio/') or modality=='video' and mime.startswith('video/')):
                raise ValueError('附件类型与模态不匹配')
            attachment['data_url']=f"data:{mime};base64,"+base64.b64encode(path.read_bytes()).decode()
            attachment['mime_type']=mime
    pass_reasoning = should_pass_reasoning(provider)
    try:
        stream(request, provider['protocol'], name, lambda path,data:connect(provider,path,data), output,
               pass_reasoning, variants=selected.get('variants'))
    except Exception as exc:
        raise errors.wrap_exception(exc, fields={
            '服务商名称': provider.get('name'),
            '服务商 ID': uid,
            '协议': provider.get('protocol'),
            '模型': name,
            'API 根地址': provider.get('base'),
            'reasoning_effort': request.get('reasoning_effort'),
            '是否回传思考链 reasoning_content': pass_reasoning,
            '失败阶段': '模型流式响应请求与接收（--model-stream 子进程）',
        }, secrets=[provider.get('key') or '']) from None


if __name__ == '__main__':
    if '--model-stream' in sys.argv:
        try:
            generate(json.load(sys.stdin))
            output('finished')
        except Exception as exc:
            output({'error': errors.format_error_value(exc)})
    else:
        models_dev.warm_async()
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
                print(f'providers: {errors.first_line(str(exc))}', file=sys.stderr, flush=True)
                if msg.get('id') is not None:
                    output(dict(type='error',id=msg.get('id'),message=errors.format_error_value(exc)))
