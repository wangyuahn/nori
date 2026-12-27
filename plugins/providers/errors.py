"""Rich, redacted multi-line error formatting for providers plugin.

Format: first line = concise summary (clean collapsed banner headline), then a detail marker and
full diagnostic details (upstream body, request-id headers, request summary, network cause, full
traceback). API keys, Bearer tokens and base64 media payloads are always redacted.
"""
import json
import re
import traceback

DETAIL_MARKER = '── 详细信息（可展开查看 / 一键复制）──'
MAX_RAW_CHARS = 64 * 1024
MAX_HEADLINE_CHARS = 220

_B64_RE = re.compile(r'data:([^;,\s]+);base64,([A-Za-z0-9+/=\r\n]+)')
_BEARER_RE = re.compile(r'Bearer\s+[A-Za-z0-9._\-]{8,}', re.I)
_SK_RE = re.compile(r'\bsk-[A-Za-z0-9_\-]{10,}\b')


def redact(text, secrets=()):
    s = str(text or '')
    s = _B64_RE.sub(lambda m: f'data:{m.group(1)};base64,<base64 已省略，原长度 {len(m.group(2))} 字符>', s)
    s = _BEARER_RE.sub('Bearer <已脱敏>', s)
    s = _SK_RE.sub('sk-<已脱敏>', s)
    for secret in secrets:
        if secret and isinstance(secret, str) and len(secret) >= 4:
            s = s.replace(secret, '<API Key 已脱敏>')
    return s


def first_line(text, limit=MAX_HEADLINE_CHARS):
    s = str(text or '').strip()
    line = s.splitlines()[0].strip() if s else '未知错误'
    return line if len(line) <= limit else line[:limit - 1] + '…'


def request_summary(body):
    """Compact, non-secret summary of a POST request body for debugging."""
    if body is None:
        return '（无请求体 / GET 请求）'
    if not isinstance(body, dict):
        return redact(json.dumps(body, ensure_ascii=False, default=str)[:4000])
    info = {}
    for k, v in body.items():
        if k in ('messages', 'input', 'instructions', 'tools'):
            continue
        info[k] = v
    msgs = body.get('messages') if isinstance(body.get('messages'), list) else body.get('input')
    if isinstance(msgs, list):
        roles = {}
        media_count = 0
        for m in msgs:
            if isinstance(m, dict):
                role = str(m.get('role', m.get('type', '?')))
                roles[role] = roles.get(role, 0) + 1
                c = m.get('content')
                if isinstance(c, list):
                    media_count += sum(1 for p in c if isinstance(p, dict) and p.get('type') in ('image_url', 'input_image', 'image', 'input_audio'))
        info['消息数'] = len(msgs)
        info['角色统计'] = roles
        if media_count:
            info['媒体块数'] = media_count
    if isinstance(body.get('tools'), list):
        names = []
        for t in body['tools'][:30]:
            if isinstance(t, dict):
                fn = t.get('function') if isinstance(t.get('function'), dict) else t
                if isinstance(fn, dict) and fn.get('name'):
                    names.append(str(fn['name']))
        info['工具数'] = len(body['tools'])
        info['工具名'] = names
    return redact(json.dumps(info, ensure_ascii=False, indent=2, default=str))


def build_error(summary, fields=None, raw=None, exc=None, secrets=()):
    safe_summary = redact(str(summary or ''), secrets)
    headline = first_line(safe_summary)
    lines = [headline, '', DETAIL_MARKER]
    if safe_summary.strip() != headline:
        lines.append('完整说明: ' + safe_summary.strip())
    for key, value in (fields or {}).items():
        if value is None or value == '' or value == [] or value == {}:
            continue
        rendered = json.dumps(value, ensure_ascii=False, default=str) if isinstance(value, (dict, list)) else str(value)
        lines.append(f'{key}: {redact(rendered, secrets)}')
    if raw is not None:
        raw_s = redact(raw if isinstance(raw, str) else str(raw), secrets)
        if len(raw_s) > MAX_RAW_CHARS:
            lines.append(f'原始响应内容（共 {len(raw_s)} 字符，以下为前 {MAX_RAW_CHARS} 字符）:\n{raw_s[:MAX_RAW_CHARS]}')
        else:
            lines.append(f'原始内容:\n{raw_s}')
    if exc is not None:
        tb = ''.join(traceback.format_exception(type(exc), exc, exc.__traceback__))
        lines.append('异常类型: ' + type(exc).__name__)
        lines.append('调用栈（traceback）:\n' + redact(tb.rstrip(), secrets))
    return ValueError('\n'.join(lines))


def wrap_exception(exc, fields=None, secrets=()):
    """Ensure an exception carries full details while preserving any existing detail verbatim."""
    text = redact(str(exc) or f'{type(exc).__name__}: {exc!r}', secrets)
    extra_fields = dict(fields or {})
    if DETAIL_MARKER in text:
        lines = [text.rstrip()]
        probe = '\n' + text
        for k, v in extra_fields.items():
            if v is not None and v != '' and f'\n{k}:' not in probe:
                lines.append(f'{k}: {redact(str(v), secrets)}')
        return ValueError(redact('\n'.join(lines), secrets))

    tb = ''.join(traceback.format_exception(type(exc), exc, exc.__traceback__)) if exc.__traceback__ is not None else ''
    headline = first_line(text)
    lines = [headline, '', DETAIL_MARKER, f'异常类型: {type(exc).__name__}']
    for k, v in extra_fields.items():
        if v is not None and v != '':
            lines.append(f'{k}: {redact(str(v), secrets)}')
    if text != headline or '\n' in text:
        lines.append(f'原始错误信息全文:\n{redact(text, secrets)}')
    if tb:
        lines.append('调用栈（traceback）:\n' + redact(tb.rstrip(), secrets))
    return ValueError('\n'.join(lines))


def format_error_value(exc):
    if DETAIL_MARKER in str(exc or ''):
        return redact(str(exc))
    return str(wrap_exception(exc))


def http_hint(status):
    hints = {
        400: '上游拒绝了请求参数：常见原因有模型不支持当前参数（如图片输入/思考档位/response_format）、消息格式不兼容（协议选错 chat vs responses vs anthropic）、或上下文超长。看下方上游返回原文里的 error.message。',
        401: 'API 密钥无效、过期或与服务商不匹配（HTTP 401 Unauthorized）。检查密钥是否正确粘贴、是否属于该服务商（例如把其他平台的 Key 配到了 DeepSeek），或环境变量里的旧 Key 是否已过期。',
        402: '账户余额不足或欠费（HTTP 402 Payment Required）。到服务商控制台检查余额/充值。',
        403: '没有访问权限（HTTP 403 Forbidden）：密钥无该模型权限、模型未开通、IP 被限制或需要实名认证。',
        404: '接口或模型不存在（HTTP 404 Not Found）：常见是 API 根地址少了 /v1 或多写了路径、协议选错（chat 走 /chat/completions，responses 走 /responses，anthropic 走 /messages）、或模型 ID 写错。',
        408: '上游请求超时（HTTP 408）。稍后重试或检查网络链路。',
        409: '请求冲突（HTTP 409）。',
        413: '请求体过大（HTTP 413 Payload Too Large）：附件/图片过大或上下文太长。',
        422: '参数校验未通过（HTTP 422）：看上游返回的具体字段错误信息（如模态不支持、参数类型不符）。',
        429: '触发限流或额度上限（HTTP 429 Too Many Requests）：RPM/并发/额度限制，稍后重试或降低并发；若是余额配额耗尽请查看上游 message。',
        500: '上游服务内部错误（HTTP 500）：通常是服务商侧临时故障，可稍后重试；保留 request-id 便于向服务商反馈。',
        502: '上游网关错误（HTTP 502 Bad Gateway）：服务商后端或代理节点异常，稍后重试。',
        503: '上游服务繁忙/不可用（HTTP 503 Service Unavailable）：稍后重试。',
        504: '上游网关超时（HTTP 504 Gateway Timeout）：模型生成耗时过长或网关超时，稍后重试。',
    }
    return hints.get(status, f'HTTP {status} 异常响应：结合上方原始响应正文判断具体原因。')
