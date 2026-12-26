import sys

# Keep line-protocol stdio on UTF-8 regardless of OS locale (Chinese Windows defaults to GBK).
for _s in (sys.stdin, sys.stdout, sys.stderr):
    try:
        if hasattr(_s, 'reconfigure'):
            _s.reconfigure(encoding='utf-8', errors='replace')
    except Exception:
        pass

"""Expose tools from explicitly configured local MCP servers. No shell expansion."""
import asyncio
import json
import os
from pathlib import Path
import re
import sys


class Server:
    def __init__(self, child):
        self.child = child
        self.sequence = 0

    async def send(self, **body):
        self.child.stdin.write((json.dumps(dict(body, jsonrpc='2.0')) + '\n').encode())
        await self.child.stdin.drain()

    async def request(self, method, **params):
        self.sequence += 1
        await self.send(id=self.sequence, method=method, params=params)
        while True:
            line = await self.child.stdout.readline()
            if not line:
                raise RuntimeError('MCP server disconnected')
            response = json.loads(line)
            if 'method' in response:
                if 'id' in response:
                    answer = {'result': {}} if response['method'] == 'ping' else {
                        'error': {'code': -32601, 'message': 'Unsupported method'}}
                    await self.send(id=response['id'], **answer)
                continue
            if response.get('id') != self.sequence:
                continue
            if 'error' in response:
                raise RuntimeError(response['error']['message'])
            return response['result']

    async def discover(self):
        await self.request('initialize', protocolVersion='2025-06-18', capabilities={},
                           clientInfo={'name': 'nori', 'version': '0.1.0'})
        await self.send(method='notifications/initialized')
        tools = []
        params = {}
        while True:
            page = await self.request('tools/list', **params)
            tools.extend(page['tools'])
            if not page.get('nextCursor'):
                return tools
            params = {'cursor': page['nextCursor']}


async def main():
    path = Path(os.getenv('NORI_MCP_CONFIG') or Path(os.environ['NORI_PLUGIN_DATA']) / 'servers.json')
    servers = json.loads(path.read_text())['mcpServers'] if path.exists() else {}
    processes = []
    bindings = {}
    tools = []
    try:
        async with asyncio.timeout(24):
            for key, config in servers.items():
                child = await asyncio.create_subprocess_exec(config['command'], *config.get('args', []),
                    env={'PATH': os.getenv('PATH',''), 'HOME': os.getenv('HOME',''), **config.get('env', {})},
                    stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, limit=4_000_000)
                processes.append(child)
                server = Server(child)
                for tool in await server.discover():
                    name = re.sub('[^a-zA-Z0-9_-]', '_', f"mcp_{key}_{tool['name']}")[:64]
                    if name in bindings:
                        raise ValueError(f'duplicate tool {name}')
                    bindings[name] = (server, tool['name'])
                    tools.append(dict(name=name, description=tool.get('description', name), parameters=tool['inputSchema']))
        while line := await asyncio.to_thread(sys.stdin.readline):
            msg = json.loads(line)
            try:
                if msg['type'] == 'describe':
                    reply = dict(type='describe', tools=tools)
                else:
                    server, name = bindings[msg['name']]
                    result = await asyncio.wait_for(server.request('tools/call', name=name, arguments=msg['arguments']), 90)
                    reply = dict(type='result', content=json.dumps(result, ensure_ascii=False), is_error=result.get('isError', False))
            except Exception as exc:
                reply = dict(type='error', message=str(exc) or type(exc).__name__)
            print(json.dumps(dict(reply, id=msg.get('id'))), flush=True)
    finally:
        for child in processes:
            if child.returncode is None:
                child.kill()
            await child.wait()


try:
    asyncio.run(main())
except Exception as exc:
    print(json.dumps(dict(type='error', message=str(exc) or type(exc).__name__)), flush=True)
