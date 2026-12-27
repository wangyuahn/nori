"""Translate Nori requests and streaming tool calls without forwarding private item metadata."""
import json


def messages(request, protocol, return_reasoning=False):
    rows = []
    if protocol == 'chat':
        rows.append(dict(role='system', content=request['system']))
    for item in request['items']:
        role, text = item['role'], item['content']
        calls = item.get('tool_calls', [])
        media = item.get('attachments', [])
        if protocol == 'anthropic':
            if role == 'tool':
                role = 'user'
                blocks = [dict(type='tool_result', tool_use_id=item['tool_call_id'], content=text,
                               is_error=item.get('is_error', False))]
            else:
                role = 'assistant' if role == 'assistant' else 'user'
                blocks = [dict(type='text', text=text)] if text else []
                for attachment in media:
                    url=attachment.get('data_url','')
                    media_type=attachment.get('mime_type','')
                    modality=attachment.get('modality')
                    if modality=='image' and url:
                        blocks.append(dict(type='image',source=dict(type='base64',media_type=media_type,data=url.split(',')[-1])))
                    elif modality=='audio' and url:
                        raise ValueError('Anthropic Messages 当前不接收此音频附件，请先转写为文本或改选支持音频的模型。')
                blocks.extend(dict(type='tool_use', id=c['id'], name=c['name'], input=c['arguments']) for c in calls)
            if blocks:
                if rows and rows[-1]['role'] == role:
                    rows[-1]['content'].extend(blocks)
                else:
                    rows.append(dict(role=role, content=blocks))
        elif protocol == 'responses':
            if role == 'tool':
                rows.append(dict(type='function_call_output', call_id=item['tool_call_id'], output=text))
            elif text or media:
                contents=[dict(type='input_text',text=text)] if text else []
                for attachment in media:
                    url=attachment.get('data_url',''); modality=attachment.get('modality')
                    if modality=='image' and url: contents.append(dict(type='input_image',image_url=url))
                    elif modality=='audio' and url: contents.append(dict(type='input_audio',input_audio=dict(data=url.split(',')[-1],format=attachment.get('mime_type','audio/wav').split('/')[-1])))
                    elif modality=='video' and url: raise ValueError('Responses 本地视频文件目前无法直接发送，请先附加视频关键帧图片或使用支持视频 URL 的服务商。')
                row = dict(role=role, content=contents)
                if item.get('sender') == 'manager':
                    row['name'] = 'manager'
                rows.append(row)
            rows.extend(dict(type='function_call', call_id=c['id'], name=c['name'],
                             arguments=json.dumps(c['arguments'])) for c in calls)
        else:
            content=[dict(type='text',text=text)] if text else []
            for attachment in media:
                url=attachment.get('data_url',''); modality=attachment.get('modality')
                if modality=='image' and url: content.append(dict(type='image_url',image_url=dict(url=url)))
                elif modality=='audio' and url: content.append(dict(type='input_audio',input_audio=dict(data=url.split(',')[-1],format=attachment.get('mime_type','audio/wav').split('/')[-1])))
                elif modality=='video' and url: raise ValueError('Chat Completions 不支持通用本地视频输入，请先附加视频关键帧图片。')
            row = dict(role=role, content=content if content else text)
            if item.get('sender') == 'manager':
                row['name'] = 'manager'
            if role == 'tool':
                row['tool_call_id'] = item['tool_call_id']
            if calls:
                row['tool_calls'] = [dict(type='function', id=c['id'], function=dict(
                    name=c['name'], arguments=json.dumps(c['arguments']))) for c in calls]
            # Only for opt-in / known reasoning_content providers (e.g. DeepSeek tool mode).
            # Never attach to non-assistant messages or send thinking into strict OpenAI schemas.
            if return_reasoning and role == 'assistant':
                thought = item.get('reasoning')
                if isinstance(thought, str) and thought.strip():
                    row['reasoning_content'] = thought
            rows.append(row)
    return rows


def _clean_thinking(thinking):
    t = dict(thinking)
    if 'budgetTokens' in t and 'budget_tokens' not in t:
        t['budget_tokens'] = t.pop('budgetTokens')
    else:
        t.pop('budgetTokens', None)
    return t


def apply_effort(body, protocol, effort, variants=None):
    """Apply per-model variant params (OpenCode/CC Switch `variants` schema) if declared for this
    variant key; otherwise pass the variant key itself through protocol-natively (no renaming)."""
    opts = None
    if effort and isinstance(variants, dict):
        found = variants.get(effort)
        if isinstance(found, dict):
            if found.get('disabled'):
                raise ValueError('思考档位 %s 被模型 variants 标记为 disabled（不支持关闭思考）' % effort)
            opts = found
    if protocol == 'responses':
        if opts is not None:
            v = opts.get('reasoning_effort', opts.get('reasoningEffort'))
            if v is not None:
                body['reasoning'] = dict(body.get('reasoning') or {}, effort=v)
            elif isinstance(opts.get('reasoning'), dict):
                body['reasoning'] = dict(opts['reasoning'])
            elif isinstance(opts.get('thinking'), dict) and opts['thinking'].get('type') == 'disabled':
                body['reasoning'] = dict(effort='none')
            elif effort:
                body['reasoning'] = dict(effort=effort)
        elif effort:
            body['reasoning'] = dict(effort=effort)
        return body
    if protocol == 'anthropic':
        if opts is not None:
            if isinstance(opts.get('thinking'), dict):
                th = _clean_thinking(opts['thinking'])
                body['thinking'] = th
                if th.get('type') == 'enabled' and isinstance(th.get('budget_tokens'), int):
                    body['max_tokens'] = max(body.get('max_tokens', 0), th['budget_tokens'] + 8192)
            elif opts.get('effort') is not None:
                body['output_config'] = dict(effort=opts['effort'])
            elif effort == 'none':
                body['thinking'] = dict(type='disabled')
            return body
        if effort == 'none':
            body['thinking'] = dict(type='disabled')
        elif effort:
            budgets = {'minimal':1024, 'low':2048, 'medium':4096, 'high':8192, 'xhigh':16384, 'max':32768, 'ultra':32768}
            budget = budgets.get(effort, 8192)
            body.update(thinking=dict(type='enabled', budget_tokens=budget), max_tokens=budget+8192)
        return body
    # chat / OpenAI-compatible chat completions: passthrough variant value verbatim by default.
    if opts is not None:
        v = opts.get('reasoning_effort', opts.get('reasoningEffort'))
        if v is not None:
            body['reasoning_effort'] = v
        elif effort and effort != 'none' and not opts.get('thinking'):
            body['reasoning_effort'] = effort
        elif effort == 'none' and not opts.get('thinking'):
            body['reasoning_effort'] = 'none'
        if isinstance(opts.get('thinking'), dict):
            body['thinking'] = _clean_thinking(opts['thinking'])
    elif effort:
        body['reasoning_effort'] = effort
    return body


def build(request, protocol, model, return_reasoning=False, variants=None):
    body = dict(model=model, stream=True)
    effort = request.get('reasoning_effort')
    tools = request['tools']
    rows = messages(request, protocol, return_reasoning)
    if protocol == 'responses':
        body.update(input=rows, instructions=request['system'], store=False)
        if tools:
            body['tools'] = [dict(type='function', **tool) for tool in tools]
        apply_effort(body, protocol, effort, variants)
        return 'responses', body
    body['messages'] = rows
    if protocol == 'anthropic':
        body.update(system=request['system'], max_tokens=8192)
        if tools:
            body['tools'] = [dict(name=t['name'], description=t['description'], input_schema=t['parameters']) for t in tools]
        apply_effort(body, protocol, effort, variants)
        return 'messages', body
    if tools:
        body['tools'] = [dict(type='function', function=t) for t in tools]
    apply_effort(body, protocol, effort, variants)
    return 'chat/completions', body


def usage(event, protocol):
    """Token usage as the API reports it in this event, or None when it reports none."""
    if protocol == 'chat':
        found = event.get('usage') or {}
        keys = ('prompt_tokens', 'completion_tokens')
    elif protocol == 'responses':
        found = (event.get('response') or {}).get('usage') or {}
        keys = ('input_tokens', 'output_tokens')
    else:
        found = event.get('usage') or (event.get('message') or {}).get('usage') or {}
        keys = ('input_tokens', 'output_tokens')
    found = {key: found[key] for key in keys if found.get(key)}
    return found or None


def stream(request, protocol, model, connect, emit, return_reasoning=False, variants=None):
    path, body = build(request, protocol, model, return_reasoning, variants=variants)
    calls = {}
    totals = {}
    completed = False
    event_count = 0
    with connect(path, body) as response:
        for line in response:
            if not line.startswith(b'data:'):
                continue
            raw = line[5:].strip()
            if raw == b'[DONE]':
                completed = protocol == 'chat' or completed
                break
            if not raw:
                continue
            try:
                event = json.loads(raw)
            except ValueError as exc:
                raise ValueError('流式响应包含无法解析的 JSON 事件行：%s（原始行片段 %s）' % (exc, raw[:1000].decode('utf-8', 'replace'))) from None
            event_count += 1
            kind = event.get('type')
            if event.get('error') or kind in ('error', 'response.failed', 'response.incomplete'):
                eobj = event.get('error') or (event.get('response') or {}).get('error') or {}
                msg = (eobj.get('message') if isinstance(eobj, dict) else str(eobj)) or (event.get('message') if isinstance(event.get('message'), str) else '') or '未附带 error.message'
                code = eobj.get('code') if isinstance(eobj, dict) else None
                etype = eobj.get('type') if isinstance(eobj, dict) else None
                raise ValueError('服务商流式返回错误事件：%s\n错误码/类型: code=%s, type=%s\n上游错误事件 JSON 原文:\n%s' % (
                    str(msg), code, etype,
                    json.dumps(event, ensure_ascii=False, indent=2)[:24000])) from None
            totals.update(usage(event, protocol) or {})
            if protocol == 'chat':
                if not event.get('choices'):
                    continue
                choice = event['choices'][0]
                delta = choice.get('delta') or {}
                if delta.get('content'):
                    emit(dict(text_delta=delta['content']))
                thought = delta.get('reasoning_content') or delta.get('reasoning')
                if thought:
                    emit(dict(reasoning_delta=thought))
                for part in delta.get('tool_calls') or []:
                    tool = calls.setdefault(part.get('index', 0), dict(id='', name='', arguments=''))
                    fn = part.get('function', {})
                    tool['id'] += part.get('id') or ''
                    tool['name'] += fn.get('name') or ''
                    tool['arguments'] += fn.get('arguments') or ''
                if choice.get('finish_reason') in ('length', 'content_filter'):
                    raise ValueError('输出被上游提前截断（finish_reason=%s）：通常是最大输出 token 上限耗尽（length）或内容安全过滤（content_filter）。已收到的 usage=%s，choice=%s' % (
                        choice.get('finish_reason'), json.dumps(totals), json.dumps(choice, ensure_ascii=False)[:2000]))
                completed |= bool(choice.get('finish_reason'))
            elif protocol == 'responses':
                if kind == 'response.output_text.delta':
                    emit(dict(text_delta=event['delta']))
                elif kind == 'response.reasoning_summary_text.delta':
                    emit(dict(reasoning_delta=event['delta']))
                elif kind == 'response.output_item.done' and event['item']['type']=='function_call':
                    item = event['item']
                    calls[item['call_id']] = dict(id=item['call_id'], name=item['name'], arguments=item['arguments'])
                elif kind == 'response.completed':
                    completed = True
                    break
            elif kind == 'content_block_start':
                block = event['content_block']
                if block['type'] == 'tool_use':
                    calls[event['index']] = dict(id=block['id'], name=block['name'], arguments='')
            elif kind == 'content_block_delta':
                part = event['delta']
                if part['type']=='text_delta':
                    emit(dict(text_delta=part['text']))
                elif part['type']=='thinking_delta':
                    emit(dict(reasoning_delta=part['thinking']))
                elif part['type']=='input_json_delta':
                    calls[event['index']]['arguments'] += part['partial_json']
            elif kind == 'message_delta' and event['delta'].get('stop_reason')=='max_tokens':
                raise ValueError('输出达到 Anthropic max_tokens 上限被截断（stop_reason=max_tokens，anthropic 协议默认 max_tokens=8192，思考预算较高时更容易触顶）')
            elif kind == 'message_stop':
                completed = True
                break
    if not completed:
        raise ValueError('未收到完整的流式结束标记（已接收 %d 个 SSE 数据事件，累计工具调用块 %d 个；可能是网络中途断开、代理空闲超时断流、或上游提前关闭连接）' % (event_count, len(calls)))
    if totals:
        emit(dict(usage=dict(input_tokens=totals.get('prompt_tokens', totals.get('input_tokens', 0)),
                             output_tokens=totals.get('completion_tokens', totals.get('output_tokens', 0)))))
    for tool in calls.values():
        try:
            tool['arguments'] = json.loads(tool['arguments'] or '{}')
        except ValueError as exc:
            raise ValueError('工具调用 %s (%s) 的参数 JSON 不完整/非法：%s；原始片段: %s' % (
                tool.get('name'), tool.get('id'), exc, str(tool.get('arguments'))[:2000])) from None
        emit(dict(tool_call=tool))
