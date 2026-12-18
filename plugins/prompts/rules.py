"""Your rules: plain Python, written with the functions in sdk.py.

A prompt gets a unique name and the id `rules.<name>`. `to` says whose system prompt carries it:
'task', 'manager', 'all', a profile id, or 'none' for a prompt that is only injected when a rule fires.
An injected prompt's text may use {used}, {window}, {percent} and the other fields of the event.
"""
from sdk import *

# 上下文占用达到 80% 时，要求模型整理上下文文件。改 80 可以调整阈值，删掉这个函数就关闭它。
compact = prompt('compact', """
上下文已占用约 {percent}%（{used} / {window} tokens）。请现在整理上下文：用 write 或 edit 工具改写系统提示里给出的上下文文件，把过时的历史、重复的输出和不再需要的工具结果压缩成一段简短的事实摘要，保留最新的请求、已确认的决定、路径、进展和下一步；保持工具调用与结果成对。整理后继续当前任务。
""", to='none')


@when_context(80)
def ask_to_compact(event, session):
    inject(compact, to='self')


# 例子：给所有普通活动加一段固定要求。
# style = prompt('style', '回答用中文；代码里的注释用英文。')

# 例子：用户提到测试时，往当前会话注入一段提醒。
# testing = prompt('testing', '改完代码后运行相关测试，把结果贴出来。', to='none')
#
# @on('turn_started')
# def _(event, session):
#     if '测试' in event.text:
#         inject(testing, to='self')
