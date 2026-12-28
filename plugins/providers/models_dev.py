"""models.dev public model catalog integration: cached metadata enrichment and provider presets.

Design mirrors OpenCode's use of models.dev: upstream `/models` only supplies real model IDs, while
models.dev supplies context limits, input/output modalities, reasoning efforts and protocols. Manual
user overrides and explicit upstream metadata always win; models.dev only fills missing fields.
Network failures never break provider configuration (falls back to stale cache or empty catalog).
"""
import json
import os
from pathlib import Path
import re
import tempfile
import threading
import time
import urllib.request
from urllib.parse import urlsplit

MODALITIES = ('text', 'image', 'audio', 'video')

MODELS_DEV_URL = os.environ.get('NORI_MODELS_DEV_URL') or 'https://models.dev/api.json'
CACHE_MAX_AGE = 6 * 3600
MEMORY_MAX_AGE = 300
MAX_DOWNLOAD_BYTES = 24 * 1024 * 1024
USER_AGENT = 'Mozilla/5.0 (compatible; Nori/0.3; +https://github.com/wangyuahn/nori)'

# Providers whose AI SDK package in models.dev hides the base URL (`api: null`) or uses a native
# SDK wrapper, mapped to the OpenAI/Anthropic-compatible endpoint that Nori speaks.
PROVIDER_OVERRIDES = {
    'openai': {'base': 'https://api.openai.com/v1', 'protocol': 'responses', 'order': 1},
    'deepseek': {'base': None, 'protocol': 'chat', 'order': 2},
    'anthropic': {'base': 'https://api.anthropic.com/v1', 'protocol': 'anthropic', 'order': 3},
    'moonshotai-cn': {'base': None, 'protocol': 'chat', 'order': 4},
    'moonshotai': {'base': None, 'protocol': 'chat', 'order': 5},
    'kimi-code-plan-cn': {
        'base': None,
        'protocol': 'chat',
        'order': 6,
        # Display name stays verbatim from models.dev ('Kimi For Coding (kimi.com)'); aliases are
        # search-only keywords and never change what the UI displays.
        'aliases': ['Kimi Coding Plan'],
    },
    'kimi-code-plan-global': {
        'base': None,
        'protocol': 'chat',
        'order': 7,
        'aliases': ['Kimi Coding Plan'],
    },
    'zai-coding-plan': {'base': None, 'protocol': 'chat', 'order': 8},
    'zai': {'base': None, 'protocol': 'chat', 'order': 9},
    'zhipuai': {'base': None, 'protocol': 'chat', 'order': 10},
    'alibaba-cn': {'base': None, 'protocol': 'chat', 'order': 11},
    'alibaba': {'base': None, 'protocol': 'chat', 'order': 12},
    'xai': {'base': 'https://api.x.ai/v1', 'protocol': 'chat', 'order': 13},
    'groq': {'base': 'https://api.groq.com/openai/v1', 'protocol': 'chat', 'order': 14},
    'openrouter': {'base': None, 'protocol': 'chat', 'order': 15},
    'siliconflow': {'base': None, 'protocol': 'chat', 'order': 16},
    'mistral': {'base': 'https://api.mistral.ai/v1', 'protocol': 'chat', 'order': 17},
    'togetherai': {'base': 'https://api.together.xyz/v1', 'protocol': 'chat', 'order': 18},
    'vercel': {'base': 'https://ai-gateway.vercel.sh/v1', 'protocol': 'chat', 'order': 19},
    'ollama-cloud': {'base': None, 'protocol': 'chat', 'order': 20},
}

COMPATIBLE_NPMS = {
    '@ai-sdk/openai-compatible': 'chat',
    '@ai-sdk/openai': 'responses',
    '@openrouter/ai-sdk-provider': 'chat',
}

# Official providers preferred when a model ID must be resolved globally for an aggregator gateway.
GLOBAL_LOOKUP_PRIORITY = (
    'openai', 'anthropic', 'deepseek', 'moonshotai', 'moonshotai-cn',
    'zai', 'zhipuai', 'alibaba-cn', 'xai', 'groq', 'mistral',
)

_memory = {'at': 0.0, 'data': None, 'mtime': None, 'fetched_at': 0}
_lock = threading.Lock()


def cache_path():
    return Path(os.environ['NORI_PLUGIN_DATA']) / 'models-dev-cache.json'


def _atomic_write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(prefix='.models-dev-', suffix='.tmp', dir=str(path.parent))
    try:
        with os.fdopen(fd, 'w', encoding='utf-8') as f:
            f.write(text)
        for attempt in range(10):
            try:
                os.replace(tmp, path)
                break
            except PermissionError:
                if attempt == 9:
                    raise
                time.sleep(0.05)
    finally:
        if os.path.exists(tmp):
            try:
                os.remove(tmp)
            except OSError:
                pass


def _read_disk():
    try:
        raw = json.loads(cache_path().read_text(encoding='utf-8'))
        if isinstance(raw, dict) and isinstance(raw.get('providers'), dict):
            return raw.get('fetched_at') or 0, raw['providers']
    except Exception:
        pass
    return 0, None


def _touch_memory(data, fetched_at, at):
    try:
        mtime = cache_path().stat().st_mtime
    except Exception:
        mtime = None
    _memory.update(at=at, data=data, mtime=mtime, fetched_at=fetched_at)


def get_catalog(force=False):
    """Return (providers_dict, source). Never raises; stale cache or {} on offline failure."""
    now = time.time()
    with _lock:
        if not force and _memory['data'] is not None and now - _memory['at'] < MEMORY_MAX_AGE:
            return _memory['data'], 'memory'
        fetched_at, cached = _read_disk()
        if cached is not None and now - fetched_at < CACHE_MAX_AGE and not force:
            _touch_memory(cached, fetched_at, now)
            return cached, 'disk'
        url = os.environ.get('NORI_MODELS_DEV_URL') or MODELS_DEV_URL
        try:
            req = urllib.request.Request(url, headers={'User-Agent': USER_AGENT, 'Accept': 'application/json'})
            with urllib.request.urlopen(req, timeout=8) as response:
                payload = response.read(MAX_DOWNLOAD_BYTES + 1)
            if len(payload) > MAX_DOWNLOAD_BYTES:
                raise ValueError('catalog too large')
            data = json.loads(payload.decode('utf-8'))
            if not isinstance(data, dict) or not data or not isinstance(next(iter(data.values())), dict):
                raise ValueError('invalid catalog')
            try:
                _atomic_write(cache_path(), json.dumps({'fetched_at': now, 'providers': data}, ensure_ascii=False))
            except Exception:
                pass  # disk cache is best-effort
            _touch_memory(data, now, now)
            return data, 'network'
        except Exception:
            if cached is not None:
                _touch_memory(cached, fetched_at, now)
                return cached, 'stale-cache'
            return {}, 'none'


def cached_catalog():
    """Memory or disk cache only — NEVER performs network I/O. Safe in --model-stream and UI list paths.

    Uses an mtime stat check (microseconds) so background warm_async() refreshes are picked up promptly
    without re-parsing the 8 MB JSON on every call.
    """
    with _lock:
        try:
            mtime = cache_path().stat().st_mtime
        except Exception:
            mtime = None
        if _memory['data'] is not None and mtime is not None and _memory.get('mtime') == mtime:
            return _memory['data']
        fetched_at, cached = _read_disk()
        if cached is not None:
            _touch_memory(cached, fetched_at, time.time())
            return cached
        return _memory['data'] if _memory['data'] is not None else {}


def catalog_for_ui():
    """Catalog for interactive UI ops (`presets`): returns existing cache immediately without blocking
    the plugin's single-threaded RPC loop on network; refreshes stale cache on a background thread.
    Only a true cold start (no cache at all) performs one bounded synchronous fetch."""
    cached = cached_catalog()
    if cached:
        if time.time() - (_memory.get('fetched_at') or 0) >= CACHE_MAX_AGE:
            warm_async()
        return cached
    data, _ = get_catalog()
    return data


def warm_async():
    def run():
        try:
            get_catalog()
        except Exception:
            pass
    threading.Thread(target=run, daemon=True).start()


def normalize_base(api, protocol):
    """Normalize a models.dev or preset base URL so `base + '/' + path` hits the right endpoint."""
    if not api:
        return ''
    base = api.strip().rstrip('/')
    if not base:
        return ''
    path = urlsplit(base).path or ''
    # Keep already versioned endpoints such as /v1, /v4, /api/paas/v4, /compatible-mode/v1.
    if re.search(r'/v\d+[a-z0-9.-]*$', path, re.I):
        return base
    return base + '/v1'


def protocol_for_entry(entry, override=None):
    if override and override.get('protocol'):
        return override['protocol']
    npm = entry.get('npm') or ''
    if npm in COMPATIBLE_NPMS:
        return COMPATIBLE_NPMS[npm]
    if npm == '@ai-sdk/anthropic':
        return 'anthropic'
    return None


def provider_base_for_preset(entry, override=None):
    override_base = (override or {}).get('base')
    api = override_base or entry.get('api')
    protocol = protocol_for_entry(entry, override)
    if not protocol or not api:
        return None, None
    return normalize_base(api, protocol), protocol


def map_modalities(mods, side):
    if not isinstance(mods, dict):
        return None
    raw = mods.get(side)
    if not isinstance(raw, list):
        return None
    out = [m for m in MODALITIES if m in raw]
    if side == 'input' and 'text' not in out and not out:
        # e.g. a model whose input is only modalities Nori filters out: keep text fallback rather than [].
        return ['text'] if raw else None
    return out or None


def map_efforts(entry):
    reasoning = bool(entry.get('reasoning'))
    opts = entry.get('reasoning_options') or []
    values = []
    if isinstance(opts, list):
        for o in opts:
            if isinstance(o, dict) and o.get('type') == 'effort':
                for v in o.get('values') or []:
                    # Keep catalog effort values verbatim and in catalog order:
                    # DeepSeek uses low/high/max, OpenAI uses xhigh; they are not aliases.
                    if isinstance(v, str) and v and v not in values:
                        values.append(v)
    if values:
        return values
    if reasoning:
        return ['low', 'medium', 'high', 'xhigh']
    return []


def with_gpt_extra_efforts(model_id, efforts):
    """models.dev omits Codex's `ultra` and `persistent` (Persistent Mode) levels from many GPT
    reasoning_options lists. Keep every catalog-declared level verbatim and append those extras
    for reasoning-capable GPT models so users can select them just like CC Switch / Codex."""
    out = list(efforts or [])
    if not out:
        return out  # non-reasoning models (e.g. gpt-4o) stay without effort levels
    seg = str(model_id or '').rsplit('/', 1)[-1].lower()
    if seg.startswith('gpt-') or seg.startswith('gpt.'):
        for extra in ('ultra', 'persistent'):
            if extra not in out:
                out.append(extra)
    return out


def from_catalog_entry(model_key, entry):
    limit = entry.get('limit') or {}
    context = limit.get('context')
    if type(context) is not int or context <= 0:
        context = None
    mods = entry.get('modalities') if isinstance(entry.get('modalities'), dict) else {}
    inputs = map_modalities(mods, 'input')
    outputs = map_modalities(mods, 'output')
    mid = str(entry.get('id') or model_key)
    return {
        'id': mid,
        'context': context,
        'efforts': with_gpt_extra_efforts(mid, map_efforts(entry)),
        'modalities': {'input': inputs, 'output': outputs},
        'modality_sources': {
            'input': 'auto' if inputs is not None else 'unknown',
            'output': 'auto' if outputs is not None else 'unknown',
        },
    }


def is_chat_model(model_key, entry):
    if entry.get('status') == 'deprecated':
        return False
    if not isinstance(entry.get('id') or model_key, str):
        return False
    mid = str(entry.get('id') or model_key).lower()
    if any(mid.startswith(p) for p in ('text-embedding', 'embedding', 'tts-', 'whisper-', 'dall-e', 'gpt-image')):
        return False
    mods = entry.get('modalities') or {}
    outputs = mods.get('output') if isinstance(mods, dict) else None
    if isinstance(outputs, list) and 'text' not in outputs:
        return False
    return True


def list_presets(catalog):
    """Build OpenCode/CC Switch-style presets with pre-populated, pre-filled model rows."""
    presets = []
    used = set()
    ordered = sorted(PROVIDER_OVERRIDES.items(), key=lambda kv: kv[1].get('order', 999))
    for pid, ov in ordered:
        entry = catalog.get(pid)
        if not isinstance(entry, dict):
            continue
        base, protocol = provider_base_for_preset(entry, ov)
        if not base:
            continue
        used.add(pid)
        presets.append({
            'id': pid,
            'name': entry.get('name') or pid,
            'base': base,
            'protocol': protocol,
            'reasoning_passthrough': 'auto',
            'env': list(entry.get('env') or []),
            'popular': True,
            'aliases': list(ov.get('aliases') or []),
            'models': _preset_model_rows(entry),
        })
    # Every remaining provider in models.dev catalog — never cut by [:N] or filtered to a subset
    # of SDK packages. A cutoff of an alphabetical slice is not "popularity" and hid major vendors
    # (like Kimi). Popular presets above carry the curated recommendation order; below we simply
    # list the entire rest of the catalog with verbatim upstream names.
    extra = []
    for pid, entry in catalog.items():
        if pid in used or not isinstance(entry, dict):
            continue
        npm = entry.get('npm') or ''
        protocol = protocol_for_entry(entry, None)
        if not protocol:
            if 'anthropic' in npm:
                protocol = 'anthropic'
            else:
                protocol = 'chat'
        api = entry.get('api')
        base = normalize_base(api, protocol) if api else ''
        extra.append((str(entry.get('name') or pid).lower(), pid, entry, base, protocol))
    extra.sort(key=lambda x: x[0])
    for _, pid, entry, base, protocol in extra:
        presets.append({
            'id': pid,
            'name': entry.get('name') or pid,
            'base': base,
            'protocol': protocol,
            'reasoning_passthrough': 'auto',
            'env': list(entry.get('env') or []),
            'popular': False,
            'aliases': [],
            'models': _preset_model_rows(entry),
        })
    return presets


def _preset_model_rows(entry):
    models = entry.get('models') or {}
    rows = [(str(e.get('id') or k), e) for k, e in models.items() if isinstance(e, dict) and is_chat_model(k, e)]
    rows.sort(key=lambda kv: str(kv[1].get('last_updated') or kv[1].get('release_date') or ''), reverse=True)
    out = []
    for key, e in rows[:20]:
        row = from_catalog_entry(key, e)
        row['id'] = key  # API model id is the map key in models.dev (e.g. exact upstream model id)
        out.append(row)
    return out


def _norm_base_for_match(base):
    b = (base or '').strip().rstrip('/').lower()
    if b.endswith('/v1'):
        b = b[:-3]
    return b


def match_catalog_provider(catalog, provider_base):
    target = _norm_base_for_match(provider_base)
    if not target:
        return None
    for pid, entry in catalog.items():
        if not isinstance(entry, dict):
            continue
        apis = [entry.get('api')]
        if pid in PROVIDER_OVERRIDES:
            apis.append(PROVIDER_OVERRIDES[pid].get('base'))
        for api in apis:
            if api and _norm_base_for_match(api) == target:
                return pid, entry
    # Heuristic for `/anthropic` or coding variants of DeepSeek.
    if 'deepseek' in target:
        return 'deepseek', catalog.get('deepseek') if isinstance(catalog.get('deepseek'), dict) else None
    return None


def find_catalog_model(catalog, model_id, provider_base):
    """Find a models.dev (provider_id, model_key, entry) for a model id on the given provider base."""
    if not model_id:
        return None
    mid = model_id.lower()
    short = mid.rsplit('/', 1)[-1]
    matched_pid = None
    matched = match_catalog_provider(catalog, provider_base)
    if matched and isinstance(matched[1], dict):
        matched_pid, entry = matched
        found = _lookup_in_provider(entry, mid, short)
        if found:
            return matched_pid, found[0], found[1]

    # Fallback: exact model id lookup across priority official providers (for aggregators / custom gateways).
    pids = list(GLOBAL_LOOKUP_PRIORITY) + [p for p in catalog.keys() if p not in GLOBAL_LOOKUP_PRIORITY]
    for pid in pids:
        entry = catalog.get(pid)
        if not isinstance(entry, dict):
            continue
        found = _lookup_exact_only(entry, mid)
        if found:
            return pid, found[0], found[1]
    return None


def _lookup_in_provider(entry, mid, short):
    models = entry.get('models') or {}
    for key, e in models.items():
        if not isinstance(e, dict):
            continue
        eid = str(e.get('id') or key).lower()
        aliases = [str(a).lower() for a in (e.get('aliases') or []) if isinstance(a, str)]
        if key.lower() == mid or eid == mid or mid in aliases:
            return key, e
    # Namespace-stripped exact match (e.g. upstream returns `vendor/deepseek-flash` for key `deepseek-flash`).
    if '/' in mid:
        for key, e in models.items():
            if not isinstance(e, dict):
                continue
            eid = str(e.get('id') or key).lower()
            if key.lower().rsplit('/', 1)[-1] == short or eid.rsplit('/', 1)[-1] == short:
                return key, e
    return None


def _lookup_exact_only(entry, mid):
    models = entry.get('models') or {}
    for key, e in models.items():
        if isinstance(e, dict) and (str(key).lower() == mid or str(e.get('id') or key).lower() == mid):
            return key, e
    return None


def enrich_model(row, raw_id, provider_base, catalog, upstream_levels=None):
    """Fill/refresh fields from models.dev respecting source precedence.

    effort_source='manual' (or explicit variants) locks `efforts` as user-chosen; 'auto' tracks
    upstream `/models` explicit levels first and models.dev catalog effort values otherwise.
    """
    found = find_catalog_model(catalog, raw_id, provider_base)
    out = dict(row)
    esrc = out.get('effort_source') if out.get('effort_source') in ('auto', 'manual') else 'auto'
    out['effort_source'] = esrc
    if found:
        _, _, entry = found
        md = from_catalog_entry(str(entry.get('id') or raw_id), entry)
        if out.get('context') is None and md['context'] is not None:
            out['context'] = md['context']
        if not out.get('variants') and esrc != 'manual':
            if upstream_levels:
                out['efforts'] = list(dict.fromkeys(e for e in upstream_levels if isinstance(e, str)))
            elif md['efforts']:
                out['efforts'] = list(md['efforts'])
    if esrc != 'manual':
        out['efforts'] = with_gpt_extra_efforts(raw_id, out.get('efforts'))
    if not found:
        return out
    mods = dict(out.get('modalities') or {'input': None, 'output': None})
    sources = dict(out.get('modality_sources') or {'input': 'unknown', 'output': 'unknown'})
    for side in ('input', 'output'):
        if mods.get(side) is None and md['modalities'][side] is not None:
            mods[side] = list(md['modalities'][side])
            if sources.get(side) != 'manual':
                sources[side] = 'auto'
    out['modalities'] = mods
    out['modality_sources'] = sources
    return out
