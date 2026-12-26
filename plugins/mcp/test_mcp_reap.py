import asyncio
import importlib.util
from pathlib import Path
import sys
import types
import unittest
from unittest import mock

_MOD_PATH = Path(__file__).resolve().parent / 'main.py'
spec = importlib.util.spec_from_file_location('mcp_main_under_test', str(_MOD_PATH))
mcp_main = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mcp_main)


class ReapChildTest(unittest.TestCase):
    def test_reap_normal_sleep_process(self):
        async def run():
            child = await asyncio.create_subprocess_exec(
                sys.executable, '-c', 'import time; time.sleep(30)',
                stdout=asyncio.subprocess.DEVNULL,
                stderr=asyncio.subprocess.DEVNULL,
            )
            self.assertIsNone(child.returncode)
            await asyncio.wait_for(mcp_main.reap_child(child), timeout=5)
            self.assertIsNotNone(child.returncode)
        asyncio.run(run())

    def test_win32_taskkill_tree_invoked_and_fallback_reaps(self):
        async def run():
            child = await asyncio.create_subprocess_exec(
                sys.executable, '-c', 'import time; time.sleep(30)',
                stdout=asyncio.subprocess.DEVNULL,
                stderr=asyncio.subprocess.DEVNULL,
            )
            killer = mock.Mock()
            killer.wait = mock.AsyncMock(return_value=0)
            calls = []

            async def fake_exec(*args, **kwargs):
                calls.append((args, kwargs))
                return killer

            fake_sys = types.SimpleNamespace(platform='win32')
            try:
                with mock.patch.object(mcp_main, 'sys', fake_sys), \
                        mock.patch('asyncio.create_subprocess_exec', side_effect=fake_exec):
                    await mcp_main.reap_child(child)
            finally:
                if child.returncode is None:
                    child.kill()
                    await child.wait()

            self.assertEqual(len(calls), 1)
            self.assertEqual(calls[0][0], ('taskkill', '/PID', str(child.pid), '/T', '/F'))
            self.assertEqual(calls[0][1]['stdout'], asyncio.subprocess.DEVNULL)
            self.assertEqual(calls[0][1]['stderr'], asyncio.subprocess.DEVNULL)
            self.assertIsNotNone(child.returncode)
        asyncio.run(run())

    def test_win32_taskkill_failure_and_timeout_ignored(self):
        for mode in ('nonzero', 'timeout', 'spawn_error'):
            async def run():
                child = await asyncio.create_subprocess_exec(
                    sys.executable, '-c', 'import time; time.sleep(30)',
                    stdout=asyncio.subprocess.DEVNULL,
                    stderr=asyncio.subprocess.DEVNULL,
                )
                killer = mock.Mock()
                if mode == 'timeout':
                    async def hang():
                        await asyncio.sleep(30)
                    killer.wait = hang
                    killer.kill = mock.Mock()
                else:
                    killer.wait = mock.AsyncMock(return_value=128)
                    killer.kill = mock.Mock()

                async def fake_exec(*args, **kwargs):
                    if mode == 'spawn_error':
                        raise FileNotFoundError('taskkill missing')
                    return killer

                fake_sys = types.SimpleNamespace(platform='win32')
                orig_wait_for = asyncio.wait_for

                async def fast_wait_for(coro, timeout):
                    return await orig_wait_for(coro, 0.05 if mode == 'timeout' else timeout)

                try:
                    with mock.patch.object(mcp_main, 'sys', fake_sys), \
                            mock.patch('asyncio.create_subprocess_exec', side_effect=fake_exec), \
                            mock.patch('asyncio.wait_for', side_effect=fast_wait_for):
                        await mcp_main.reap_child(child)
                finally:
                    if child.returncode is None:
                        child.kill()
                        await child.wait()
                self.assertIsNotNone(child.returncode)
            asyncio.run(run())


if __name__ == '__main__':
    unittest.main()
