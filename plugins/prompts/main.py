"""Runs the rules in rules.py: prompts go into the system prompts they name, handlers run for every
event, and what a handler injects goes into the context of the sessions it names."""
import importlib.util
import json
import os
from pathlib import Path
import sys
import time
import urllib.error
import urllib.request

import sdk

HERE = Path(__file__).resolve().parent


def load_rules():
    sdk.prompts.clear()
    sdk.handlers.clear()
    sdk.pending.clear()
    spec = importlib.util.spec_from_file_location('rules', HERE / 'rules.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)


def api(path, data=None, method=None):
    request = urllib.request.Request(os.environ['NORI_BRIDGE_URL'] + '/api/' + path,
        None if data is None else json.dumps(data).encode(), {'Content-Type': 'application/json'}, method=method)
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.load(response)


sessions_cache = dict(at=0.0, items=[])


def sessions():
    if time.time() - sessions_cache['at'] > 5:
        try:
            sessions_cache['items'] = api('sessions')
        except Exception as exc:
            print(f'rules: listing sessions failed: {exc}', file=sys.stderr, flush=True)
        sessions_cache['at'] = time.time()
    return sessions_cache['items']


def profile_of(session_id):
    return next((s.get('profile') for s in sessions() if s['id'] == session_id), None)


def targets(to, self_id):
    """The session ids `to` names."""
    if to == 'self':
        return [self_id]
    if to == 'task':
        return [s['id'] for s in sessions() if not s.get('profile')]
    if to == 'manager':
        return [s['id'] for s in sessions() if s.get('profile') == 'manager']
    if to == 'all':
        return [s['id'] for s in sessions()]
    return [to]


def carries(item, profile):
    """Whether the system prompt of a session with this profile (None for an ordinary activity) carries the item."""
    if item.to == 'none':
        return False
    if item.to == 'all':
        return True
    named = item.to if isinstance(item.to, (list, tuple, set)) else [item.to]
    return (profile or 'task') in named


class Event(dict):
    __getattr__ = dict.get


class Session:
    def __init__(self, raw):
        self.id = raw.get('session_id')
        self.workspace = raw.get('workspace')
        self.dir = raw.get('session_dir')
        self.profile = None


def fields(event):
    ratio = event.get('ratio')
    return dict(event, percent=round(ratio * 100) if ratio is not None else '?',
                used=event.get('used'), window=event.get('window'), output=event.get('output'))


def note(item, event):
    return dict(role='user', name=item.id, content=item.render(fields(event)))


def describe():
    load_rules()
    ordered = sorted(sdk.prompts.values(), key=lambda item: (item.priority, item.name))
    return dict(type='describe', hooks=list(sdk.EVENTS), prompts=[
        dict(name=item.id, text=item.text, priority=item.priority)
        for item in ordered if carries(item, None)   # the core adds these to every ordinary activity
    ])


def hook(message):
    payload = message['payload']
    event = Event(payload['event'])
    session = Session(payload['session'])
    data = {}
    if event['type'] == 'before_model':
        # The core only adds prompts to ordinary activities; a profile's own prompt is extended here.
        request = event['request']
        session.profile = profile_of(session.id)
        extra = [item for item in sorted(sdk.prompts.values(), key=lambda item: (item.priority, item.name))
                 if carries(item, session.profile) and not (session.profile is None and carries(item, None))]
        if extra:
            data['system'] = request['system'] + ''.join(f'\n\n## {item.name}\n\n{item.text}' for item in extra)
    for function in sdk.handlers.get(event['type'], []):
        try:
            result = function(event, session)
            if isinstance(result, dict):
                data.update(result)
        except Exception as exc:
            print(f'rules: {function.__name__} failed: {exc}', file=sys.stderr, flush=True)
    items = []
    for item, to in sdk.pending:
        ids = targets(to, session.id)
        if to == 'self':
            items.append(note(item, event))
            continue
        for session_id in ids:
            try:
                api(f'sessions/{session_id}/context/insert', dict(source=item.id, items=[note(item, event)]), 'POST')
            except Exception as exc:
                print(f'rules: injecting {item.name} into {session_id} failed: {exc}', file=sys.stderr, flush=True)
    sdk.pending.clear()
    if items:
        data['insert'] = dict(source='rules', items=items)
    return dict(type='result', data=data)


def respond(message):
    if message['type'] == 'describe':
        return describe()
    if message['method'] == 'hook':
        return hook(message)
    return dict(type='error', message='unknown request')


if __name__ == '__main__':
    for line in sys.stdin:
        message = json.loads(line)
        try:
            result = respond(message)
        except Exception as exc:
            result = dict(type='error', message=str(exc))
        print(json.dumps(dict(result, id=message.get('id'))), flush=True)
