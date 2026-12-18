"""What a rules file is written with. Edit rules.py, not this file.

    from sdk import *

    style = prompt('style', '回答用中文，代码里的注释用英文。')   # every activity's system prompt carries it

    @on('turn_started')
    def _(event, session):
        if '测试' in event.text:
            inject(testing, to='self')                          # a one-time note in this session's context
"""

EVENTS = ('session_created', 'session_deleted', 'turn_started', 'before_model', 'model_responded',
          'context_usage', 'before_tool', 'after_tool', 'context_edited', 'turn_finished', 'turn_failed')


class _Fields(dict):
    """Event fields for a prompt's text; one it does not have is left as it is written."""

    def __missing__(self, key):
        return '{' + key + '}'


class Prompt:
    """A named piece of text. `id` is what the core lists it under."""

    def __init__(self, name, text, priority, to):
        self.name = name
        self.id = f'rules.{name}'
        self.text = text.strip()
        self.priority = priority
        self.to = to

    def render(self, fields):
        return self.text.format_map(_Fields(fields))

    def __str__(self):
        return self.text


prompts = {}
handlers = {}
pending = []


def prompt(name, text, *, priority=0, to='task'):
    """Put a prompt in the list under a unique name; its id is `rules.<name>`.

    `to` says whose system prompt carries it: 'task' (ordinary activities), 'manager', 'all', a
    profile id, a list of them, or 'none' for a prompt that is only injected when a rule fires.
    """
    if not name or not name.replace('_', '').replace('-', '').isalnum():
        raise ValueError('提示词名字只能用字母、数字、- 和 _')
    if name in prompts:
        raise ValueError(f'提示词 {name} 已经存在')
    item = Prompt(name, text, priority, to)
    prompts[name] = item
    return item


def on(*events):
    """Run the decorated function for each named event. It gets the event and the session it is about."""
    for event in events:
        if event not in EVENTS:
            raise ValueError(f'未知事件 {event}，可用：{", ".join(EVENTS)}')

    def register(function):
        for event in events:
            handlers.setdefault(event, []).append(function)
        return function

    return register


def when_context(percent, *, change=10):
    """Run the decorated function when a session's context usage first reaches `percent`.

    It then stays quiet for that session until usage has changed by `change` percent: it runs again
    when the context has grown by that much (a reminder) and re-arms when it has shrunk by that much.
    """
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
    """Put a prompt into the context of `to`: 'self' (the session of the event being handled), a
    session id, 'task', 'manager' or 'all'. Its text may use {used}, {window}, {percent} and the
    other fields of the event."""
    if not isinstance(item, Prompt):
        raise TypeError('inject 需要 prompt(...) 的结果')
    pending.append((item, to))
