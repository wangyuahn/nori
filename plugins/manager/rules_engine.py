"""Manager's built-in prompt and rules engine, merged from the standalone prompts plugin.

User data lives in NORI_PLUGIN_DATA (~/.nori/plugin-data/manager/):
  - prompts.json: structured prompts edited from the UI form or the `prompt_rules` tool
  - rules.py: Python trigger rules using `sdk.py`, edited from the UI editor or `rules_code` tool
Both hot-reload on mtime change; a broken rules.py keeps the last good code rules running.
"""
import json
import os
from pathlib import Path
import sys
import tempfile
import time
import urllib.request
import uuid

import sdk

DATA_DIR = Path(os.environ.get('NORI_PLUGIN_DATA') or (Path.home() / '.nori' / 'plugin-data' / 'manager'))
PROMPTS_FILE = DATA_DIR / 'prompts.json'
RULES_FILE = DATA_DIR / 'rules.py'
LEGACY_RULES = Path(__file__).resolve().parent.parent / 'prompts' / 'rules.py'

DEFAULT_RULES = '''"""Manager 的提示词触发规则：用 Python 代码控制什么时候往上下文注入什么提示词。

可用函数（from sdk import *）：
  prompt(名字, 文本, to='task'|'manager'|'all'|'none'或profile id, priority=0)  定义代码提示词
  inject(提示词或名字, to='self'|'task'|'manager'|'all'|会话id)               注入一次到上下文
  @on('事件名')                                                              监听事件（11 种）
  @when_context(80)                                                          上下文达到百分比时触发
表单里添加的提示词也可以在这里按 id 或名字 inject。
注入文本支持 {used} {window} {percent} {output} 占位符。
"""
from sdk import *

# 默认规则：上下文占用达到 80% 时，要求模型整理上下文文件。
compact = prompt('compact', """
上下文已占用约 {percent}%（{used} / {window} tokens）。请现在整理上下文：用 write 或 edit 工具改写系统提示里给出的上下文文件，把过时的历史、重复的输出和不再需要的工具结果压缩成一段简短的事实摘要，保留最新的请求、已确认的决定、路径、进展和下一步；保持工具调用与结果成对。整理后继续当前任务。
""", to='none')


@when_context(80)
def ask_to_compact(event, session):
    inject(compact, to='self')
'''

_form = []
_form_error = None
_code = {}
_code_handlers = {}
_load_error = None
_code_mtime = None
_form_mtime = None

sessions_cache = {'at': 0.0, 'items': []}


def api(path, data=None, method=None, timeout=8):
    req = urllib.request.Request(
        os.environ['NORI_BRIDGE_URL'] + '/api/' + path,
        None if data is None else json.dumps(data).encode(),
        {'Content-Type': 'application/json'},
        method=method,
    )
    with urllib.request.urlopen(req, timeout=timeout) as response:
        return json.load(response)


def sessions():
    if time.time() - sessions_cache['at'] > 5:
        try:
            sessions_cache['items'] = api('sessions', timeout=5)
        except Exception as exc:
            print(f'rules: listing sessions failed: {exc}', file=sys.stderr, flush=True)
        sessions_cache['at'] = time.time()
    return sessions_cache['items']


def profile_of(session_id):
    return next((s.get('profile') for s in sessions() if s.get('id') == session_id), None)


def is_profile_session(session_id, profile_id):
    """Exact profile check bypassing the short cache so brand-new sessions are classified right."""
    if not session_id:
        return False
    try:
        return next((s.get('profile') == profile_id for s in api('sessions', timeout=5) if s.get('id') == session_id), False)
    except Exception:
        return profile_of(session_id) == profile_id


class Event(dict):
    def __getattr__(self, key):
        return self.get(key)


class Session:
    def __init__(self, raw):
        self.id = raw.get('session_id')
        self.workspace = raw.get('workspace')
        self.dir = raw.get('session_dir')
        self.profile = profile_of(self.id)
        self._refresh_meta()

    def _refresh_meta(self):
        meta = next((s for s in sessions() if s.get('id') == self.id), None) or {}
        self.group = meta.get('group') or None
        self.archived = bool(meta.get('archived') or False)
        self.skills = list(meta.get('skills') or [])


def _mtime(path):
    try:
        return path.stat().st_mtime_ns
    except OSError:
        return None


def atomic_write_text(path, text):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix='.' + path.name + '-', suffix='.tmp', dir=str(path.parent))
    try:
        with os.fdopen(fd, 'w', encoding='utf-8') as tmp:
            tmp.write(text)
        for attempt in range(10):
            try:
                os.replace(tmp_name, path)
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


def find_legacy_rules():
    bases = [LEGACY_RULES.parent]
    store_prompts = LEGACY_RULES.parent.parent.parent / 'prompts'
    if store_prompts not in bases:
        bases.append(store_prompts)
    for base in bases:
        candidates = [base / 'rules.py']
        try:
            versioned = sorted(base.glob('*/rules.py'),
                               key=lambda p: p.parent.name, reverse=True)
        except OSError:
            versioned = []
        for path in candidates + versioned:
            if path.is_file():
                return path
    return None


def ensure_files():
    DATA_DIR.mkdir(parents=True, exist_ok=True)
    if not PROMPTS_FILE.exists():
        atomic_write_text(PROMPTS_FILE, '[]\n')
    if not RULES_FILE.exists():
        seed = DEFAULT_RULES
        try:
            legacy = find_legacy_rules()
            if legacy is not None:
                seed = legacy.read_text(encoding='utf-8')
        except OSError:
            pass
        atomic_write_text(RULES_FILE, seed)


def _norm_to(value, default='task'):
    if isinstance(value, (list, tuple)):
        items = [str(v).strip() for v in value if str(v).strip()]
        return items or default
    text = str(value or default).strip()
    return text or default


def carries(to, profile):
    if isinstance(to, str) and to == 'none':
        return False
    if isinstance(to, str) and to == 'all':
        return True
    named = to if isinstance(to, (list, tuple)) else [to]
    return (profile or 'task') in named


def _targets(to, self_id):
    if to == 'self':
        return [self_id]
    if isinstance(to, list):
        ids = []
        for part in to:
            for sid in _targets(part, self_id):
                if sid not in ids:
                    ids.append(sid)
        return ids
    if to == 'task':
        return [s['id'] for s in sessions() if not s.get('profile')]
    if to == 'manager':
        return [s['id'] for s in sessions() if s.get('profile') == 'manager']
    if to == 'all':
        return [s['id'] for s in sessions()]
    return [to]


def _from_form(raw):
    if not isinstance(raw, dict):
        raise ValueError('提示词条目必须是对象')
    pid = str(raw.get('id') or '').strip()
    name = str(raw.get('name') or '').strip()
    text = str(raw.get('text') or '').strip()
    if not pid or not name or not text:
        raise ValueError('提示词的 id、名称和内容都不能为空')
    enabled = raw.get('enabled', True)
    if isinstance(enabled, str):
        enabled = enabled.strip().lower() not in ('false', '0', 'no', 'off', '否')
    priority = int(raw.get('priority') or 0)
    return dict(id=pid, name=name, text=text, to=_norm_to(raw.get('to')), priority=priority, enabled=bool(enabled))


def _from_code(item):
    return dict(id=item.id, name=item.name, text=item.text, to=_norm_to(item.to), priority=int(item.priority or 0), enabled=True)


def _exec_rules(code_text):
    """Execute rules source against temporary sdk containers and return (prompts_dict, handlers_dict, error).

    `sdk.prompts`, `sdk.handlers` and `sdk.pending` keep their object identity because handlers call
    `inject` through `sdk`'s module globals.
    """
    saved_prompts = dict(sdk.prompts)
    saved_handlers = {k: list(v) for k, v in sdk.handlers.items()}
    sdk.prompts.clear()
    sdk.handlers.clear()
    sdk.pending.clear()
    error = None
    prompts = {}
    handlers = {}
    try:
        namespace = {'__name__': 'manager_rules', '__file__': str(RULES_FILE)}
        exec(compile(code_text, str(RULES_FILE), 'exec'), namespace)
        prompts = {key: value for key, value in sdk.prompts.items()}
        handlers = {key: list(value) for key, value in sdk.handlers.items() if value}
    except Exception as exc:
        tb = exc.__traceback__
        line = None
        while tb is not None:
            line = tb.tb_lineno
            tb = tb.tb_next
        error = f'{type(exc).__name__}: {exc}' + (f'（第 {line} 行附近）' if line else '')
    finally:
        sdk.prompts.clear()
        sdk.prompts.update(saved_prompts)
        sdk.handlers.clear()
        sdk.handlers.update(saved_handlers)
        sdk.pending.clear()
    return prompts, handlers, error


def validate_code(code_text):
    _, _, error = _exec_rules(code_text)
    return (error is None), error


def load(force=False):
    global _form, _form_error, _code, _code_handlers, _load_error, _code_mtime, _form_mtime
    ensure_files()
    fmtime = _mtime(PROMPTS_FILE)
    cmtime = _mtime(RULES_FILE)
    if force or fmtime != _form_mtime:
        try:
            raw = json.loads(PROMPTS_FILE.read_text(encoding='utf-8'))
            if not isinstance(raw, list):
                raise ValueError('prompts.json 需要是数组')
            items = {}
            for entry in raw:
                item = _from_form(entry)
                items[item['id']] = item
            _form = list(items.values())
            _form_error = None
            _form_mtime = fmtime
        except Exception as exc:
            _form_error = f'prompts.json 读取失败：{exc}（保留上一份有效提示词）'
            _form_mtime = fmtime
    if force or cmtime != _code_mtime:
        try:
            code_text = RULES_FILE.read_text(encoding='utf-8')
        except Exception as exc:
            code_text = None
            _load_error = f'rules.py 读取失败：{exc}'
        if code_text is not None:
            prompts, handlers, error = _exec_rules(code_text)
            if error is None:
                _code = {key: _from_code(value) for key, value in prompts.items()}
                _code_handlers = handlers
                _load_error = None
            else:
                _load_error = f'{error}（已保留上一份有效规则继续运行）'
                print(f'rules: {_load_error}', file=sys.stderr, flush=True)
        _code_mtime = cmtime


def _save_form(items):
    atomic_write_text(PROMPTS_FILE, json.dumps(items, ensure_ascii=False, indent=2) + '\n')


def save_prompt(params):
    load()
    pid = str(params.get('id') or '').strip()
    existing_idx = next((i for i, item in enumerate(_form) if item['id'] == pid), None)
    if existing_idx is not None and pid:
        merged = dict(_form[existing_idx])
        for key in ('name', 'text', 'to', 'priority', 'enabled'):
            if key in params and params[key] is not None:
                merged[key] = params[key]
        merged['id'] = pid
        item = _from_form(merged)
        next_form = list(_form)
        next_form[existing_idx] = item
    else:
        name = str(params.get('name') or '').strip()
        text = str(params.get('text') or '').strip()
        if not name or not text:
            raise ValueError('新建提示词需要填写名称和内容')
        candidate = pid or ('p-' + uuid.uuid4().hex[:6])
        if any(entry['id'] == candidate for entry in _form):
            raise ValueError(f'提示词 id 已存在：{candidate}')
        item = _from_form(dict(id=candidate, name=name, text=text, to=params.get('to', 'task'),
                              priority=params.get('priority', 0), enabled=params.get('enabled', True)))
        next_form = list(_form) + [item]
    _save_form(next_form)
    load(force=True)
    return next_form


def remove_prompt(pid):
    load()
    if not pid:
        raise ValueError('缺少提示词 id')
    next_form = [entry for entry in _form if entry['id'] != pid]
    if len(next_form) == len(_form):
        raise ValueError(f'找不到提示词：{pid}')
    _save_form(next_form)
    load(force=True)
    return next_form


def write_rules(code_text):
    if not isinstance(code_text, str) or not code_text.strip():
        raise ValueError('规则代码不能为空')
    ok, error = validate_code(code_text)
    if not ok:
        raise ValueError(f'规则代码校验失败，未保存：{error}')
    ensure_files()
    atomic_write_text(RULES_FILE, code_text)
    load(force=True)
    return overview()


def reset_rules():
    return write_rules(DEFAULT_RULES)


def fields(event):
    ratio = event.get('ratio')
    return dict(event, percent=round(ratio * 100) if ratio is not None else '?',
                used=event.get('used'), window=event.get('window'), output=event.get('output'))


class _PromptFields(dict):
    def __missing__(self, key):
        return '{' + key + '}'


def format_text(template, event):
    return template.format_map(_PromptFields(fields(event)))


def hook(message, data=None):
    global _form_error
    load()
    data = dict(data or {})
    payload = message.get('payload') or {}
    event = Event(payload.get('event') or {})
    session = Session(payload.get('session') or {})
    etype = event.get('type') or message.get('hook')
    if etype in ('session_created', 'session_deleted', 'turn_started'):
        sessions_cache['at'] = 0.0
        session.profile = profile_of(session.id)
        session._refresh_meta()

    if etype == 'before_model' and isinstance(event.get('request'), dict):
        request = event['request']
        active = [p for p in _form if p.get('enabled', True) and carries(p['to'], session.profile)]
        active += [p for p in _code.values() if carries(p['to'], session.profile)]
        active.sort(key=lambda p: (p['priority'], p['id']))
        if active:
            base = data.get('system') if isinstance(data.get('system'), str) else request.get('system', '')
            data['system'] = base + ''.join(f'\n\n## {item["name"]}\n\n{item["text"]}' for item in active)

    for fn in list(_code_handlers.get(etype, [])):
        try:
            result = fn(event, session)
            if isinstance(result, dict):
                data.update(result)
        except Exception as exc:
            print(f'rules: handler {getattr(fn, "__name__", fn)} failed: {exc}', file=sys.stderr, flush=True)

    pending = list(sdk.pending)
    sdk.pending.clear()
    if pending:
        lookup = {}
        for item in list(_form) + list(_code.values()):
            lookup.setdefault(item['id'], item)
            lookup.setdefault(item['name'], item)
            if item['id'].startswith('rules.'):
                lookup.setdefault(item['id'][6:], item)
        own_items = []
        insert_data = dict(data.get('insert') or {}) if isinstance(data.get('insert'), dict) else {}
        existing = list(insert_data.get('items') or []) if insert_data else []
        fanout_deadline = time.monotonic() + 10
        for ref, to in pending:
            if time.monotonic() >= fanout_deadline - 0.5:
                print('rules: inject fan-out deadline reached, skipping remaining targets', file=sys.stderr, flush=True)
                break
            item = ref if isinstance(ref, dict) else lookup.get(ref.id if hasattr(ref, 'id') else ref)
            if item is None and hasattr(ref, 'id'):
                item = next((p for p in _code.values() if p['id'] == ref.id), None)
            if item is None:
                print(f'rules: inject 找不到提示词 {ref!r}', file=sys.stderr, flush=True)
                continue
            rendered = dict(id=item['id'], text=format_text(item['text'], event))
            if to == 'self':
                own_items.append(dict(role='user', name=rendered['id'], content=rendered['text']))
                continue
            for sid in _targets(to, session.id):
                remaining = fanout_deadline - time.monotonic()
                if remaining <= 0.5:
                    print('rules: inject fan-out deadline reached, skipping remaining targets', file=sys.stderr, flush=True)
                    break
                try:
                    api(f'sessions/{sid}/context/insert', dict(source=rendered['id'], items=[
                        dict(role='user', name=rendered['id'], content=rendered['text'])]), 'POST',
                        timeout=min(5.0, remaining))
                except Exception as exc:
                    print(f'rules: injecting {item["id"]} into {sid} failed: {exc}', file=sys.stderr, flush=True)
        all_items = existing + own_items
        if all_items:
            data['insert'] = dict(source=insert_data.get('source') or 'rules', items=all_items)
    return data


def overview():
    load()
    code_text = ''
    try:
        code_text = RULES_FILE.read_text(encoding='utf-8')
    except OSError:
        pass
    return dict(
        prompts=[dict(p) for p in _form],
        rules_path=str(RULES_FILE),
        rules_code=code_text,
        error=_load_error or _form_error,
        code_prompts=sorted(p['id'] for p in _code.values()),
        handlers=sorted(k for k, fns in _code_handlers.items() if fns),
    )


def tool_prompt_rules(args):
    action = str(args.get('action') or 'list')
    if action == 'list':
        load()
        return dict(prompts=[dict(p) for p in _form], count=len(_form))
    if action == 'save':
        items = save_prompt(args)
        return dict(ok=True, prompts=items, count=len(items))
    if action == 'remove':
        items = remove_prompt(str(args.get('id') or ''))
        return dict(ok=True, prompts=items, count=len(items))
    raise ValueError(f'未知 action：{action}，可用 list / save / remove')


def tool_rules_code(args):
    action = str(args.get('action') or 'read')
    if action == 'read':
        info = overview()
        return dict(path=info['rules_path'], code=info['rules_code'], error=info['error'],
                    code_prompts=info['code_prompts'], handlers=info['handlers'])
    if action == 'write':
        info = write_rules(args.get('code') or '')
        return dict(ok=True, path=info['rules_path'], error=info['error'],
                    code_prompts=info['code_prompts'], handlers=info['handlers'])
    if action == 'reset':
        info = reset_rules()
        return dict(ok=True, path=info['rules_path'], error=info['error'])
    raise ValueError(f'未知 action：{action}，可用 read / write / reset')


def rpc(op, params):
    if op == 'overview':
        return overview()
    if op == 'prompts_save':
        save_prompt(params)
        return overview()
    if op == 'prompts_remove':
        remove_prompt(str(params.get('id') or ''))
        return overview()
    if op == 'rules_write':
        return write_rules(params.get('code') or '')
    if op == 'rules_reset':
        return reset_rules()
    raise ValueError(f'未知插件调用：{op}')
