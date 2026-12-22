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
import time
import urllib.request

DATA_DIR = Path(os.environ.get('NORI_PLUGIN_DATA') or (Path.home() / '.nori' / 'plugin-data' / 'changes'))
SESSIONS_DIR = DATA_DIR / 'sessions'
MAX_FILE_BYTES = 2 * 1024 * 1024
MAX_START_SNAPSHOTS = 300

state_cache = {}
turns_cache = {}
git_repo_cache = {}


def api(path):
    req = urllib.request.Request(os.environ['NORI_BRIDGE_URL'] + '/api/' + path)
    with urllib.request.urlopen(req, timeout=15) as response:
        return json.load(response)


def session_dir(sid):
    return SESSIONS_DIR / sid


def state_file(sid):
    return session_dir(sid) / 'state.json'


def turns_file(sid):
    return session_dir(sid) / 'turns.json'


def diff_file(sid, seq):
    return session_dir(sid) / f'diff-{int(seq)}.json'


def atomic_write_json(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + '.tmp')
    tmp.write_text(json.dumps(data, ensure_ascii=False), encoding='utf-8')
    tmp.replace(path)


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
            state_cache[sid] = state
            return state
        except Exception:
            pass
    state = {'session_id': sid, 'workspace': workspace or '', 'next_seq': 0, 'open': None}
    save_state(state)
    state_cache[sid] = state
    return state


def load_turns(sid):
    if sid in turns_cache:
        return turns_cache[sid]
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
        print(f'changes: lookup session {session_id} failed: {exc}', flush=True)
    return state.get('workspace') or None


def is_git_repo(workspace):
    now = time.time()
    cached = git_repo_cache.get(workspace)
    if cached and now - cached[0] < 60:
        return cached[1]
    ok = False
    if workspace and os.path.isdir(workspace):
        try:
            proc = subprocess.run(['git', 'rev-parse', '--is-inside-work-tree'], cwd=workspace,
                                  capture_output=True, timeout=10)
            ok = proc.returncode == 0 and proc.stdout.decode().strip() == 'true'
        except Exception:
            ok = False
    git_repo_cache[workspace] = (now, ok)
    return ok


def git_run(workspace, args):
    try:
        return subprocess.run(['git'] + args, cwd=workspace, capture_output=True, timeout=20)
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
    bp.parent.mkdir(parents=True, exist_ok=True)
    if not bp.exists():
        tmp = bp.with_name(bp.name + '.tmp')
        tmp.write_bytes(data)
        tmp.replace(bp)
    return digest


def blob_bytes(sid, digest):
    try:
        return (session_dir(sid) / 'blobs' / digest).read_bytes()
    except OSError:
        return None


def snapshot_into(sid, files_map, abs_path):
    if abs_path in files_map:
        return
    p = Path(abs_path)
    if p.is_file() and p.stat().st_size > MAX_FILE_BYTES:
        return
    data = read_bytes(abs_path)
    if data is None and p.is_file():
        return
    files_map[abs_path] = {'existed': data is not None, 'blob': save_blob(sid, data) if data is not None else None}


def baseline_bytes(sid, state, files_map, abs_path):
    entry = files_map.get(abs_path)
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
    save_state(state)

    workspace = state.get('workspace') or ''
    files_map = open_turn['files']
    candidates = set(files_map.keys())
    if workspace and is_git_repo(workspace):
        for rel in git_dirty_paths(workspace):
            candidates.add(str(Path(workspace) / rel))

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
            display_dir = directory if directory and directory != '.' else workspace.rstrip('/').split('/')[-1]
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
        state['open'] = {'seq': state['next_seq'], 'user_text': user_text, 'files': {}}
        state['next_seq'] += 1
        save_state(state)
    return state['open']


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
        open_turn = {'seq': state['next_seq'], 'user_text': event.get('text') or '', 'files': {}}
        state['next_seq'] += 1
        state['open'] = open_turn
        if workspace and is_git_repo(workspace):
            for i, rel in enumerate(git_dirty_paths(workspace)):
                if i >= MAX_START_SNAPSHOTS:
                    break
                snapshot_into(sid, open_turn['files'], str(Path(workspace) / rel))
        save_state(state)
    elif etype == 'before_tool':
        call = event.get('call') or {}
        if call.get('name') in ('edit', 'write') and isinstance(call.get('arguments'), dict):
            raw_path = call['arguments'].get('path') or call['arguments'].get('file_path')
            if isinstance(raw_path, str) and raw_path and workspace:
                state = load_state(sid, workspace)
                open_turn = ensure_open(sid, workspace)
                abs_path = os.path.abspath(raw_path if os.path.isabs(raw_path) else str(Path(workspace) / raw_path))
                snapshot_into(sid, open_turn['files'], abs_path)
                save_state(state)
    elif etype in ('turn_finished', 'turn_failed'):
        finalize_open(sid)
    return {}


DESCRIPTION = dict(
    type='describe',
    hooks=['turn_started', 'before_tool', 'turn_finished', 'turn_failed'],
)


def respond(msg):
    if msg.get('type') == 'describe':
        return DESCRIPTION
    if msg.get('method') == 'plugin_api':
        op = msg.get('op')
        params = msg.get('params') or {}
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
                    data = json.loads(df.read_text(encoding='utf-8')).get(path) or {}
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
        message = json.loads(line)
        try:
            result = respond(message)
        except Exception as exc:
            result = dict(type='error', message=str(exc))
        print(json.dumps(dict(result, id=message.get('id'))), flush=True)
