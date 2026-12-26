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
import shutil
import subprocess
import sys
import tempfile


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
            try:
                response = json.loads(line)
            except ValueError:
                continue
            if not isinstance(response, dict):
                continue
            if 'method' in response:
                if 'id' in response:
                    answer = {'result': {}} if response['method'] == 'ping' else {
                        'error': {'code': -32601, 'message': 'Unsupported method'}}
                    await self.send(id=response['id'], **answer)
                continue
            if response.get('id') != self.sequence:
                continue
            if 'error' in response:
                error = response['error']
                message = error.get('message') if isinstance(error, dict) else str(error)
                raise RuntimeError(str(message or error))
            return response.get('result') or {}


async def discover(server):
    await server.request('initialize', protocolVersion='2025-06-18', capabilities={},
                         clientInfo={'name': 'nori', 'version': '0.1.0'})
    await server.send(method='notifications/initialized')
    tools = []
    params = {}
    while True:
        page = await server.request('tools/list', **params)
        tools.extend(page.get('tools') or [])
        if not page.get('nextCursor'):
            return tools
        params = {'cursor': page['nextCursor']}


def launch_command(config, env):
    command = config['command']
    args = list(config.get('args') or [])
    if sys.platform == 'win32':
        resolved = shutil.which(command, path=env.get('PATH')) or command
        if resolved.lower().endswith(('.cmd', '.bat')):
            # create_subprocess_shell passes the raw string to Popen(shell=True), which runs
            # '<COMSPEC> /c "<cmdline>"'; cmd strips only the outer quote pair and list2cmdline
            # never backslash-escapes the inner quotes.
            return subprocess.list2cmdline([resolved] + args), True
        return [resolved] + args, False
    return [command] + args, False


async def reap_child(child):
    if sys.platform == 'win32':
        try:
            killer = await asyncio.create_subprocess_exec(
                'taskkill', '/PID', str(child.pid), '/T', '/F',
                creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0),
                stdout=asyncio.subprocess.DEVNULL,
                stderr=asyncio.subprocess.DEVNULL,
            )
            try:
                await asyncio.wait_for(killer.wait(), timeout=3)
            except BaseException:
                try:
                    killer.kill()
                except Exception:
                    pass
        except BaseException:
            pass
    try:
        if child.returncode is None:
            child.terminate()
    except Exception:
        pass
    try:
        await asyncio.wait_for(child.wait(), timeout=1.0)
        return
    except BaseException:
        pass
    if child.returncode is None:
        try:
            child.kill()
        except Exception:
            pass
    try:
        await asyncio.wait_for(child.wait(), timeout=1.0)
    except BaseException:
        pass


async def start_server(key, config, data_root):
    env = {**os.environ, **(config.get('env') or {})}
    safe_key = re.sub('[^a-zA-Z0-9_.-]', '_', str(key)) or 'server'
    cwd = (data_root / 'mcp-cwd' / safe_key).resolve()
    cwd.mkdir(parents=True, exist_ok=True)
    cmd, use_shell = launch_command(config, env)
    kwargs = dict(env=env, cwd=str(cwd), stdin=asyncio.subprocess.PIPE,
                  stdout=asyncio.subprocess.PIPE, limit=4_000_000)
    if sys.platform == 'win32':
        kwargs['creationflags'] = getattr(subprocess, 'CREATE_NO_WINDOW', 0)
    child = None
    try:
        if use_shell:
            child = await asyncio.create_subprocess_shell(cmd, **kwargs)
        else:
            child = await asyncio.create_subprocess_exec(*cmd, **kwargs)
        server = Server(child)
        tools = await discover(server)
        return server, tools, child
    except BaseException:
        if child is not None:
            await reap_child(child)
        raise


async def main():
    data_root = Path(os.environ.get('NORI_PLUGIN_DATA') or tempfile.gettempdir()).resolve()
    data_root.mkdir(parents=True, exist_ok=True)
    path = Path(os.getenv('NORI_MCP_CONFIG') or data_root / 'servers.json')
    try:
        raw = json.loads(path.read_text(encoding='utf-8')) if path.exists() else {}
        servers = raw.get('mcpServers', {}) if isinstance(raw, dict) else {}
        if not isinstance(servers, dict):
            servers = {}
    except Exception as exc:
        print(f'mcp: cannot read {path}: {exc}', file=sys.stderr, flush=True)
        servers = {}
    processes = []
    bindings = {}
    tools = []
    server_errors = {}
    loop = asyncio.get_running_loop()
    startup_deadline = loop.time() + 21.0

    async def start_one(key, config):
        budget = max(1.0, startup_deadline - loop.time())
        try:
            server, discovered, child = await asyncio.wait_for(start_server(key, config, data_root), timeout=budget)
            return key, server, discovered, child, None
        except Exception as exc:
            message = f'startup timed out after {budget:.0f}s' if isinstance(exc, asyncio.TimeoutError) and not str(exc) else (str(exc) or type(exc).__name__)
            return key, None, None, None, message

    try:
        tasks = []
        for key, config in servers.items():
            if not isinstance(config, dict) or not config.get('command'):
                server_errors[key] = 'invalid server config'
                print(f'mcp: server {key} has invalid config', file=sys.stderr, flush=True)
                continue
            tasks.append(start_one(key, config))
        results = await asyncio.gather(*tasks, return_exceptions=True) if tasks else []
        for item in results:
            if isinstance(item, BaseException):
                print(f'mcp: unexpected startup error: {item}', file=sys.stderr, flush=True)
                continue
            key, server, discovered, child, error = item
            if error is not None:
                server_errors[key] = error
                print(f'mcp: server {key} failed to start: {error}', file=sys.stderr, flush=True)
                continue
            processes.append(child)
            for tool in discovered:
                if not isinstance(tool, dict) or not tool.get('name'):
                    continue
                name = re.sub('[^a-zA-Z0-9_-]', '_', f"mcp_{key}_{tool['name']}")[:64]
                if name in bindings:
                    print(f'mcp: duplicate tool {name} from {key}, skipped', file=sys.stderr, flush=True)
                    continue
                bindings[name] = (server, tool['name'])
                tools.append(dict(name=name, description=tool.get('description') or name, parameters=tool.get('inputSchema') or {'type': 'object'}))
        while True:
            line = await asyncio.to_thread(sys.stdin.readline)
            if not line:
                break
            if not line.strip():
                continue
            try:
                msg = json.loads(line)
            except Exception as exc:
                print(f'mcp: invalid JSON line: {exc}', file=sys.stderr, flush=True)
                continue
            if not isinstance(msg, dict):
                print('mcp: ignoring non-object request', file=sys.stderr, flush=True)
                continue
            try:
                if msg.get('type') == 'describe':
                    reply = dict(type='describe', tools=tools, errors=server_errors)
                elif msg.get('type') == 'ping' or msg.get('method') == 'ping' or (
                        msg.get('method') == 'plugin_api' and msg.get('op') == 'ping'):
                    reply = dict(type='result', data={'ok': True})
                else:
                    server, name = bindings[msg.get('name')]
                    result = await asyncio.wait_for(server.request('tools/call', name=name, arguments=msg.get('arguments') or {}), 90)
                    reply = dict(type='result', content=json.dumps(result, ensure_ascii=False), is_error=result.get('isError', False))
            except Exception as exc:
                reply = dict(type='error', message=str(exc) or type(exc).__name__)
            if msg.get('id') is not None or reply.get('type') == 'describe':
                sys.stdout.write(json.dumps(dict(reply, id=msg.get('id')), ensure_ascii=False) + '\n')
                sys.stdout.flush()
    finally:
        if processes:
            try:
                await asyncio.gather(*(reap_child(c) for c in processes), return_exceptions=True)
            except Exception:
                pass


if __name__ == '__main__':
    try:
        asyncio.run(main())
    except Exception as exc:
        print(f'mcp: fatal: {exc}', file=sys.stderr, flush=True)
        sys.stdout.write(json.dumps(dict(type='error', message=str(exc) or type(exc).__name__)) + '\n')
        sys.stdout.flush()
