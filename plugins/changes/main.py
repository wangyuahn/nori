import sys

# Keep line-protocol stdio on UTF-8 regardless of OS locale (Chinese Windows defaults to GBK).
for _s in (sys.stdin, sys.stdout, sys.stderr):
    try:
        if hasattr(_s, 'reconfigure'):
            _s.reconfigure(encoding='utf-8', errors='replace')
    except Exception:
        pass

"""Per-turn change preview: snapshot file baselines during a turn and freeze its diff when it ends.

Cards live after each agent turn in the conversation, showing only the changes made in that turn;
later turns editing the same file never rewrite an earlier turn's card.
"""
import difflib
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time
import urllib.request

DATA_DIR = Path(os.environ.get('NORI_PLUGIN_DATA') or (Path.home() / '.nori' / 'plugin-data' / 'changes'))
SESSIONS_DIR = DATA_DIR / 'sessions'
MAX_FILE_BYTES = 2 * 1024 * 1024
MAX_START_SNAPSHOTS = 300

state_cache = {}
turns_cache = {}
git_repo_cache = {}
sessions_cache = {'at': 0.0, 'map': {}}


def api(path, data=None, method=None):
    req = urllib.request.Request(
        os.environ['NORI_BRIDGE_URL'] + '/api/' + path,
        None if data is None else json.dumps(data).encode(),
        {'Content-Type': 'application/json'},
        method=method,
    )
    with urllib.request.urlopen(req, timeout=15) as response:
        return json.load(response)


def session_map():
    if time.time() - sessions_cache['at'] > 5 or not sessions_cache['map']:
        try:
            sessions_cache['map'] = {s['id']: s for s in api('sessions') if s.get('id')}
            sessions_cache['at'] = time.time()
        except Exception:
            pass
    return sessions_cache['map']


def session_dir(sid):
    return SESSIONS_DIR / sid


def state_file(sid):
    return session_dir(sid) / 'state.json'


def turns_file(sid):
    return session_dir(sid) / 'turns.json'


def diff_file(sid, seq):
    return session_dir(sid) / f'diff-{int(seq)}.json'


def norm_key(path):
    return os.path.normcase(os.path.normpath(str(path)))


def _replace_with_retry(tmp_name, target):
    for attempt in range(10):
        try:
            os.replace(tmp_name, target)
            return True
        except PermissionError:
            if attempt == 9:
                return False
            time.sleep(0.05)
    return False


def atomic_write_json(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix='.' + path.name + '-', suffix='.tmp', dir=str(path.parent))
    try:
        with os.fdopen(fd, 'w', encoding='utf-8') as tmp:
            tmp.write(json.dumps(data, ensure_ascii=False))
        if not _replace_with_retry(tmp_name, path):
            raise PermissionError(f'cannot replace {path}')
    finally:
        try:
            os.unlink(tmp_name)
        except OSError:
            pass


def save_state(state):
    atomic_write_json(state_file(state['session_id']), state)


def load_state(sid, workspace=''):
    if sid in state_cache:
        state = state_cache[sid]
        if workspace and not state.get('workspace'):
            state['workspace'] = workspace
        return state
    sf = state_file(sid)
    if sf.exists():
        try:
            state = json.loads(sf.read_text(encoding='utf-8'))
            state.setdefault('next_seq', 0)
            if workspace and not state.get('workspace'):
                state['workspace'] = workspace
            open_turn = state.get('open')
            if isinstance(open_turn, dict):
                for field in ('files', 'pre_bash'):
                    mapping = open_turn.get(field)
                    if isinstance(mapping, dict):
                        merged = {}
                        for key, value in mapping.items():
                            nk = norm_key(key)
                            if nk not in merged:
                                merged[nk] = value
                        open_turn[field] = merged
            state_cache[sid] = state
            return state
        except Exception:
            pass
    state = {'session_id': sid, 'workspace': workspace or '', 'next_seq': 0, 'open': None}
    save_state(state)
    state_cache[sid] = state
    return state


def load_turns(sid):
    tf = turns_file(sid)
    turns = []
    if tf.exists():
        try:
            turns = json.loads(tf.read_text(encoding='utf-8'))
        except Exception:
            turns = []
    turns_cache[sid] = turns
    return turns


def workspace_for(session_id):
    state = load_state(session_id)
    if state.get('workspace') and os.path.isdir(state['workspace']):
        return state['workspace']
    try:
        found = next((s.get('workspace') for s in api('sessions') if s.get('id') == session_id), None)
        if found:
            state['workspace'] = found
            save_state(state)
            return found
    except Exception as exc:
        print(f'changes: lookup session {session_id} failed: {exc}', file=sys.stderr, flush=True)
    return state.get('workspace') or None


SKIP_DIRS = {'.git', 'node_modules', 'dist', 'build', '__pycache__', '.venv', 'venv', 'target',
             '.next', '.cache', '.idea', '.vscode', 'coverage', '.nori', 'vendor'}
MAX_SCAN_FILES = 4000


def scan_workspace_texts(workspace):
    out = {}
    if not workspace or not os.path.isdir(workspace):
        return out
    excluded_data = str(DATA_DIR.resolve())
    for root, dirs, files in os.walk(workspace):
        dirs[:] = [d for d in sorted(dirs) if d not in SKIP_DIRS and not os.path.join(root, d).startswith(excluded_data)]
        for fname in sorted(files):
            if len(out) >= MAX_SCAN_FILES:
                return out
            abs_path = os.path.join(root, fname)
            if os.path.islink(abs_path):
                continue
            data = read_bytes(abs_path)
            if data is not None:
                out[norm_key(abs_path)] = data
    return out


GIT_NO_WINDOW = getattr(subprocess, 'CREATE_NO_WINDOW', 0) if sys.platform == 'win32' else 0


def is_git_repo(workspace):
    now = time.time()
    cached = git_repo_cache.get(workspace)
    if cached and now - cached[0] < 60:
        return cached[1]
    ok = False
    if workspace and os.path.isdir(workspace):
        try:
            proc = subprocess.run(['git', 'rev-parse', '--is-inside-work-tree'], cwd=workspace,
                                  capture_output=True, timeout=15, creationflags=GIT_NO_WINDOW)
            ok = proc.returncode == 0 and proc.stdout.decode().strip() == 'true'
        except Exception:
            ok = False
    git_repo_cache[workspace] = (now, ok)
    return ok


def git_run(workspace, args):
    try:
        return subprocess.run(['git'] + args, cwd=workspace, capture_output=True,
                              timeout=15, creationflags=GIT_NO_WINDOW)
    except Exception:
        return None


def git_dirty_paths(workspace):
    proc = git_run(workspace, ['status', '--porcelain=v1', '-z', '-uall', '--', '.'])
    if proc is None or proc.returncode != 0 or not proc.stdout:
        return []
    tokens = proc.stdout.decode('utf-8', 'replace').split('\x00')
    paths = []
    i = 0
    while i < len(tokens):
        entry = tokens[i]
        i += 1
        if len(entry) < 4:
            continue
        xy, path = entry[:2], entry[3:]
        if 'R' in xy or 'C' in xy:
            i += 1
        if path and path != '.git' and not path.startswith('.git/'):
            paths.append(path)
    return paths


def git_head_bytes(workspace, rel):
    proc = git_run(workspace, ['show', f'HEAD:{rel}'])
    if proc is None or proc.returncode != 0:
        return None
    data = proc.stdout
    if len(data) > MAX_FILE_BYTES or b'\x00' in data[:8192]:
        return None
    return data


def read_bytes(path):
    try:
        p = Path(path)
        if not p.is_file() or p.stat().st_size > MAX_FILE_BYTES:
            return None
        data = p.read_bytes()
        return data if b'\x00' not in data[:8192] else None
    except OSError:
        return None


def save_blob(sid, data):
    digest = hashlib.sha256(data).hexdigest()
    bp = session_dir(sid) / 'blobs' / digest
    if bp.exists():
        return digest
    bp.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix='.blob-', suffix='.tmp', dir=str(bp.parent))
    try:
        with os.fdopen(fd, 'wb') as tmp:
            tmp.write(data)
        for attempt in range(10):
            if bp.exists():
                break
            try:
                os.replace(tmp_name, bp)
                break
            except PermissionError:
                if attempt == 9 and not bp.exists():
                    raise
                time.sleep(0.05)
    finally:
        try:
            os.unlink(tmp_name)
        except OSError:
            pass
    return digest


def blob_bytes(sid, digest):
    try:
        return (session_dir(sid) / 'blobs' / digest).read_bytes()
    except OSError:
        return None


def snapshot_into(sid, files_map, abs_path):
    key = norm_key(abs_path)
    if key in files_map:
        return
    p = Path(key)
    if p.is_file() and p.stat().st_size > MAX_FILE_BYTES:
        return
    data = read_bytes(key)
    if data is None and p.is_file():
        return
    files_map[key] = {'existed': data is not None, 'blob': save_blob(sid, data) if data is not None else None}


def baseline_bytes(sid, state, files_map, abs_path):
    entry = files_map.get(norm_key(abs_path))
    if entry is not None:
        return blob_bytes(sid, entry['blob']) if entry.get('blob') else None
    workspace = state.get('workspace') or ''
    if is_git_repo(workspace):
        rel = os.path.relpath(abs_path, workspace).replace(os.sep, '/')
        return git_head_bytes(workspace, rel)
    return None


def compute_diff(old_bytes, new_bytes):
    if old_bytes == new_bytes:
        return 0, 0, []
    old_lines = (old_bytes or b'').decode('utf-8', 'replace').splitlines()
    new_lines = (new_bytes or b'').decode('utf-8', 'replace').splitlines()
    rows = []
    added = 0
    deleted = 0
    old_no = 1
    new_no = 1
    for raw in difflib.unified_diff(old_lines, new_lines, n=3, lineterm=''):
        if raw.startswith('--- ') or raw.startswith('+++ '):
            continue
        if raw.startswith('@@'):
            m = re.search(r'@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@', raw)
            if m:
                old_no, new_no = int(m.group(1)), int(m.group(2))
            rows.append({'type': 'hunk', 'text': raw})
        elif raw.startswith('+'):
            rows.append({'type': 'add', 'text': raw[1:], 'new_no': new_no})
            new_no += 1
            added += 1
        elif raw.startswith('-'):
            rows.append({'type': 'del', 'text': raw[1:], 'old_no': old_no})
            old_no += 1
            deleted += 1
        else:
            text = raw[1:] if raw.startswith(' ') else raw
            rows.append({'type': 'ctx', 'text': text, 'old_no': old_no, 'new_no': new_no})
            old_no += 1
            new_no += 1
    return added, deleted, rows


def finalize_open(sid):
    state = load_state(sid)
    open_turn = state.get('open')
    if not open_turn:
        return
    state['open'] = None
    end_ms = int(time.time() * 1000)
    save_state(state)

    workspace = state.get('workspace') or ''
    files_map = open_turn['files']
    candidates = set(files_map.keys())

    files = []
    diff_map = {}
    total_added = 0
    total_deleted = 0
    for abs_path in sorted(candidates):
        if abs_path not in files_map and not abs_path.startswith(workspace.rstrip('/') + '/'):
            continue
        old = baseline_bytes(sid, state, files_map, abs_path)
        p = Path(abs_path)
        exists = p.is_file()
        if exists and read_bytes(abs_path) is None:
            continue
        new = read_bytes(abs_path) if exists else None
        added, deleted, rows = compute_diff(old, new)
        if added == 0 and deleted == 0:
            continue
        rel = os.path.relpath(abs_path, workspace) if workspace else abs_path
        rel_posix = rel.replace(os.sep, '/')
        if rel_posix.startswith('..') or os.path.isabs(rel_posix):
            path_value = abs_path
            display_dir = os.path.basename(os.path.dirname(abs_path.rstrip('/'))) or abs_path
        else:
            path_value = rel_posix
            directory = os.path.dirname(rel_posix)
            display_dir = directory if directory and directory != '.' else (os.path.basename(os.path.normpath(workspace)) or workspace)
        entry_existed = files_map.get(abs_path, {}).get('existed', old is not None)
        files.append({
            'path': path_value,
            'name': os.path.basename(rel_posix) if not os.path.isabs(path_value) else os.path.basename(abs_path),
            'dir': display_dir,
            'added': added,
            'deleted': deleted,
            'status': 'added' if not entry_existed and exists else ('deleted' if entry_existed and not exists else 'modified'),
        })
        diff_map[path_value] = {'rows': rows, 'added': added, 'deleted': deleted}
        total_added += added
        total_deleted += deleted

    if not files:
        return
    record = {
        'seq': open_turn['seq'],
        'user_text': open_turn.get('user_text', ''),
        'start_ms': open_turn.get('start_ms') or 0,
        'end_ms': end_ms,
        'children': open_turn.get('children') or [],
        'files': files,
        'count': len(files),
        'total_added': total_added,
        'total_deleted': total_deleted,
    }
    atomic_write_json(diff_file(sid, open_turn['seq']), diff_map)
    turns = list(load_turns(sid))
    turns.append(record)
    turns_cache[sid] = turns
    atomic_write_json(turns_file(sid), turns)


def ensure_open(sid, workspace, user_text=''):
    state = load_state(sid, workspace)
    if not state.get('open'):
        state['open'] = {'seq': state['next_seq'], 'user_text': user_text, 'files': {},
                         'start_ms': int(time.time() * 1000), 'children': []}
        state['next_seq'] += 1
        save_state(state)
    return state['open']


def baseline_entry(sid, data):
    return {'existed': data is not None, 'blob': save_blob(sid, data) if data is not None else None}


def git_file_bytes(workspace, rel):
    return git_head_bytes(workspace, rel)


journal_cache = {}


def journal_turns(sid):
    now = time.time()
    cached = journal_cache.get(sid)
    if cached and now - cached[0] < 3:
        return cached[1]
    turns = []
    try:
        entries = api(f'sessions/{sid}/journal')
        cur = None
        for entry in entries:
            kind = entry.get('kind')
            at = entry.get('at_ms') or 0
            if kind == 'user':
                if cur is not None:
                    turns.append(cur)
                cur = {'text': entry.get('text') or '', 'start_ms': at, 'end_ms': at}
            elif kind == 'turn_finished' and cur is not None:
                cur['end_ms'] = at
                turns.append(cur)
                cur = None
        if cur is not None:
            cur['end_ms'] = int(now * 1000)
            turns.append(cur)
    except Exception:
        pass
    journal_cache[sid] = (now, turns)
    return turns


def windows_for_records(records, jturns):
    """Assign each record [start_ms, end_ms] from its record fields or matching journal turn."""
    out = {}
    j = 0
    for r in records:
        ts, te = r.get('start_ms') or 0, r.get('end_ms') or 0
        if ts and te:
            out[r.get('seq')] = (ts, te)
            continue
        text = r.get('user_text') or ''
        found = None
        for k in range(j, len(jturns)):
            if jturns[k]['text'] == text:
                found = jturns[k]
                j = k + 1
                break
        if found is None:
            # Fallback: search whole journal for exact text not yet consumed
            used_starts = {v[0] for v in out.values()}
            for cand in jturns:
                if cand['text'] == text and cand['start_ms'] not in used_starts:
                    found = cand
                    break
        if found is not None:
            out[r.get('seq')] = (found['start_ms'], found['end_ms'])
    return out


def text_ordinal(sid, user_text, turn):
    if not user_text or not isinstance(turn, int):
        return 0
    jmt = journal_turns(sid)
    if 0 <= turn < len(jmt) and jmt[turn]['text'] == user_text:
        return sum(1 for w in jmt[:turn] if w['text'] == user_text)
    return 0


def match_own_record(sid, own, own_seq=None, turn=None, user_text=None):
    if own_seq is not None:
        rec = next((r for r in own if r.get('seq') == own_seq), None)
        if rec is not None:
            return rec
    if own and user_text:
        matches = [r for r in own if (r.get('user_text') or '') == user_text]
        if matches:
            ordinal = text_ordinal(sid, user_text, turn)
            return matches[min(ordinal, len(matches) - 1)]
    return None


def turn_cards(sid, own_seq=None, turn=None, user_text=None, meta=None):
    own = load_turns(sid)
    info = session_map().get(sid) or {}
    own_rec = match_own_record(sid, own, own_seq, turn, user_text)
    own_cards = [dict(own_rec, source_session_id=sid, source_title=None)] if own_rec and own_rec.get('count') else []

    if not info.get('profile'):
        return {'cards': own_cards}

    m_start = (meta or {}).get('start_ms') or 0
    m_end = (meta or {}).get('end_ms') or 0
    if not (m_start and m_end):
        jmt = journal_turns(sid)
        chosen = None
        if user_text:
            same = [w for w in jmt if w['text'] == user_text]
            if same:
                ordinal = text_ordinal(sid, user_text, turn)
                chosen = same[min(ordinal, len(same) - 1)]
        if chosen is None and isinstance(turn, int) and 0 <= turn < len(jmt):
            chosen = jmt[turn]
        if chosen is not None:
            m_start, m_end = chosen['start_ms'], chosen['end_ms']
    if not m_start or not m_end:
        return {'cards': own_cards}
    merged = manager_overlap_cards(sid, m_start, m_end)['cards'] + own_cards
    seen = set()
    deduped = []
    for c in merged:
        key = (c.get('source_session_id'), c.get('seq'))
        if key in seen:
            continue
        seen.add(key)
        deduped.append(c)
    return {'cards': deduped}


def manager_overlap_cards(sid, m_start, m_end):
    candidates = set()
    for other_sid, other_info in session_map().items():
        if other_sid != sid and not other_info.get('profile'):
            if (SESSIONS_DIR / other_sid / 'turns.json').exists():
                candidates.add(other_sid)
    root = SESSIONS_DIR
    if root.exists():
        for pdir in root.iterdir():
            if pdir.is_dir() and (pdir / 'turns.json').exists() and not (session_map().get(pdir.name) or {}).get('profile'):
                candidates.add(pdir.name)

    out = []
    for tid in sorted(candidates):
        if tid == sid:
            continue
        tinfo = session_map().get(tid) or {}
        if tinfo.get('profile'):
            continue
        tturns = [t for t in load_turns(tid) if t.get('count')]
        if not tturns:
            continue
        wmap = windows_for_records(tturns, journal_turns(tid))
        for tr in tturns:
            win = wmap.get(tr.get('seq'))
            if not win or not win[0]:
                continue
            ts, te = win
            if ts < m_end and te > m_start:
                title = tinfo.get('title') or (tr.get('user_text') or tid[:8])[:60]
                out.append((ts, te, dict(tr, source_session_id=tid, source_title=title)))
    out.sort(key=lambda item: (item[0], item[1]))
    return {'cards': [item[2] for item in out]}


def hook(msg):
    etype = msg.get('hook')
    event = (msg.get('payload') or {}).get('event') or {}
    session = (msg.get('payload') or {}).get('session') or {}
    sid = session.get('session_id') or event.get('session_id')
    workspace = session.get('workspace') or ''
    if not sid:
        return {}

    if etype == 'turn_started':
        finalize_open(sid)
        state = load_state(sid, workspace)
        open_turn = {'seq': state['next_seq'], 'user_text': event.get('text') or '', 'files': {},
                     'start_ms': int(time.time() * 1000), 'children': [], 'pre_bash': {}}
        state['next_seq'] += 1
        state['open'] = open_turn
        save_state(state)
    elif etype == 'before_tool':
        call = event.get('call') or {}
        args = call.get('arguments') if isinstance(call.get('arguments'), dict) else {}
        name = call.get('name')
        if name == 'dispatch' and isinstance(args.get('id'), str) and args['id']:
            state = load_state(sid, workspace)
            open_turn = ensure_open(sid, workspace)
            children = open_turn.setdefault('children', [])
            if args['id'] not in children:
                children.append(args['id'])
            save_state(state)
        elif name in ('edit', 'write'):
            raw_path = args.get('path') or args.get('file_path')
            if isinstance(raw_path, str) and raw_path and workspace:
                state = load_state(sid, workspace)
                open_turn = ensure_open(sid, workspace)
                abs_path = os.path.abspath(raw_path if os.path.isabs(raw_path) else str(Path(workspace) / raw_path))
                snapshot_into(sid, open_turn['files'], abs_path)
                save_state(state)
        elif name == 'bash' and workspace:
            state = load_state(sid, workspace)
            open_turn = ensure_open(sid, workspace)
            pre_bash = open_turn.get('pre_bash') or {}
            snapshot = scan_workspace_texts(workspace)
            for abs_path, data in snapshot.items():
                if abs_path not in pre_bash and abs_path not in open_turn['files']:
                    pre_bash[abs_path] = baseline_entry(sid, data)
            open_turn['pre_bash'] = pre_bash
            save_state(state)
    elif etype == 'after_tool':
        call = event.get('call') or {}
        if call.get('name') == 'bash' and workspace:
            state = load_state(sid, workspace)
            open_turn = ensure_open(sid, workspace)
            pre_bash = open_turn.get('pre_bash') or {}
            current = scan_workspace_texts(workspace)
            all_paths = list(dict.fromkeys(list(pre_bash.keys()) + list(current.keys())))
            for abs_path in all_paths:
                entry = pre_bash.get(abs_path) or baseline_entry(sid, None)
                old_bytes = blob_bytes(sid, entry['blob']) if entry.get('blob') else None
                new_bytes = current.get(abs_path)
                if old_bytes != new_bytes and abs_path not in open_turn['files']:
                    open_turn['files'][abs_path] = entry
            open_turn['pre_bash'] = {}
            save_state(state)
    elif etype in ('turn_finished', 'turn_failed'):
        finalize_open(sid)
    return {}


DESCRIPTION = dict(
    type='describe',
    hooks=['turn_started', 'before_tool', 'after_tool', 'turn_finished', 'turn_failed'],
)


def respond(msg):
    if msg.get('type') == 'describe':
        return DESCRIPTION
    if msg.get('method') == 'plugin_api':
        op = msg.get('op')
        params = msg.get('params') or {}
        if op == 'turn_cards':
            return dict(type='result', data=turn_cards(
                str(params.get('session_id') or ''),
                params.get('own_seq') if params.get('own_seq') is not None else None,
                int(params['turn']) if params.get('turn') is not None else None,
                params.get('user_text'),
                params.get('meta') if isinstance(params.get('meta'), dict) else None,
            ))
        if op == 'turns':
            sid = str(params.get('session_id') or '')
            return dict(type='result', data={'turns': list(load_turns(sid)) if sid else []})
        if op == 'diff':
            sid = str(params.get('session_id') or '')
            seq = int(params.get('seq') or 0)
            path = str(params.get('path') or '')
            df = diff_file(sid, seq) if sid else None
            data = {}
            if df and df.exists():
                try:
                    parsed = json.loads(df.read_text(encoding='utf-8'))
                    data = parsed.get(path) or {} if isinstance(parsed, dict) else {}
                    if not isinstance(data, dict):
                        data = {}
                except Exception:
                    data = {}
            return dict(type='result', data={'rows': data.get('rows', []), 'added': data.get('added', 0), 'deleted': data.get('deleted', 0)})
        raise ValueError(f'未知调用：{op}')
    if msg.get('method') == 'hook':
        return dict(type='result', data=hook(msg))
    return dict(type='error', message='unsupported request')


if __name__ == '__main__':
    DATA_DIR.mkdir(parents=True, exist_ok=True)
    for line in sys.stdin:
        if not line.strip():
            continue
        try:
            message = json.loads(line)
        except Exception as exc:
            print(f'changes: invalid JSON line: {exc}', file=sys.stderr, flush=True)
            continue
        if not isinstance(message, dict):
            print('changes: ignoring non-object request', file=sys.stderr, flush=True)
            continue
        try:
            result = respond(message)
        except Exception as exc:
            result = dict(type='error', message=str(exc))
        if result.get('type') == 'error' and message.get('id') is None:
            print(f'changes: {result.get("message")}', file=sys.stderr, flush=True)
            continue
        sys.stdout.write(json.dumps(dict(result, id=message.get('id')), ensure_ascii=False) + '\n')
        sys.stdout.flush()
