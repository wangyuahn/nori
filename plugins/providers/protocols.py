"""Translate Nori requests and streaming tool calls without forwarding private item metadata."""
import json


def messages(request, protocol):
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
            rows.append(row)
    return rows


def build(request, protocol, model):
    body = dict(model=model, stream=True)
    effort = request.get('reasoning_effort')
    tools = request['tools']
    rows = messages(request, protocol)
    if protocol == 'responses':
        body.update(input=rows, instructions=request['system'], store=False)
        if tools:
            body['tools'] = [dict(type='function', **tool) for tool in tools]
        if effort:
            body['reasoning'] = dict(effort=effort)
        return 'responses', body
    body['messages'] = rows
    if protocol == 'anthropic':
        body.update(system=request['system'], max_tokens=8192)
        if tools:
            body['tools'] = [dict(name=t['name'], description=t['description'], input_schema=t['parameters']) for t in tools]
        if effort == 'none':
            body['thinking'] = dict(type='disabled')
        elif effort:
            budget = {'minimal':1024, 'low':2048, 'medium':4096, 'high':8192, 'xhigh':16384}[effort]
            body.update(thinking=dict(type='enabled', budget_tokens=budget), max_tokens=budget+8192)
        return 'messages', body
    if tools:
        body['tools'] = [dict(type='function', function=t) for t in tools]
    if effort:
        body['reasoning_effort'] = effort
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


def stream(request, protocol, model, connect, emit):
    path, body = build(request, protocol, model)
    calls = {}
    totals = {}
    completed = False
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
            event = json.loads(raw)
            kind = event.get('type')
            if event.get('error') or kind in ('error', 'response.failed', 'response.incomplete'):
                raise ValueError('服务商未能完成本次请求')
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
                    raise ValueError('服务商提前截断了输出')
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
                raise ValueError('服务商提前截断了输出')
            elif kind == 'message_stop':
                completed = True
                break
    if not completed:
        raise ValueError('未收到完整的流式回复，检查协议和地址')
    if totals:
        emit(dict(usage=dict(input_tokens=totals.get('prompt_tokens', totals.get('input_tokens', 0)),
                             output_tokens=totals.get('completion_tokens', totals.get('output_tokens', 0)))))
    for tool in calls.values():
        tool['arguments'] = json.loads(tool['arguments'] or '{}')
        emit(dict(tool_call=tool))
