"""Rules and prompt DSL for Manager's built-in prompt engine (`rules.py`).

    from sdk import *

    style = prompt('style', '回答用中文。', to='task')

    @on('turn_started')
    def _(event, session):
        if '测试' in event.text:
            inject('rules.style', to='self')
"""

EVENTS = ('session_created', 'session_deleted', 'turn_started', 'before_model', 'model_responded',
          'context_usage', 'before_tool', 'after_tool', 'context_edited', 'turn_finished', 'turn_failed')


class Prompt:
    def __init__(self, name, text, priority, to):
        self.name = name
        self.id = f'rules.{name}'
        self.text = text.strip()
        self.priority = priority
        self.to = to


# Keep these containers' identities stable across reloads: handlers close over them.
prompts = {}
handlers = {}
pending = []


def prompt(name, text, *, priority=0, to='task'):
    if not isinstance(name, str) or not name.strip() or not name.replace('_', '').replace('-', '').replace('.', '').isalnum():
        raise ValueError('提示词名字只能用字母、数字、-、_ 和 .，且不能为空')
    if name in prompts:
        raise ValueError(f'提示词 {name} 已经存在（代码内 prompt 名字需唯一）')
    item = Prompt(name, text, int(priority or 0), to)
    prompts[name] = item
    return item


def on(*events):
    for event in events:
        if event not in EVENTS:
            raise ValueError(f'未知事件 {event}，可用：{", ".join(EVENTS)}')

    def register(function):
        for event in events:
            handlers.setdefault(event, []).append(function)
        return function

    return register


def when_context(percent, *, change=10):
    """Run when context usage first reaches `percent`; re-arm after usage drops by `change` percent."""
    percent = float(percent)

    def decorate(function):
        fired = {}

        @on('context_usage')
        def watch(event, session):
            ratio, used = event.get('ratio'), event.get('used') or 0
            if ratio is None:
                return
            last = fired.get(session.id)
            if last is not None:
                if abs(used - last) < last * change / 100:
                    return
                if used < last:
                    del fired[session.id]
                    return
            if ratio >= percent / 100:
                fired[session.id] = used
                function(event, session)

        return function

    return decorate


def inject(item, to='self'):
    """Queue a prompt (a prompt() result, or a prompt name/id string) for injection.

    `to` is 'self', a session id, 'task', 'manager', 'all', or a profile id.
    """
    if not isinstance(item, (Prompt, str)):
        raise TypeError('inject 需要 prompt(...) 的结果或提示词名字/id 字符串')
    pending.append((item, to))
