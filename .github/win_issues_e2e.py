import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
NORI_EXE = os.path.join(REPO, "target", "debug", "nori.exe")
BUNDLED = os.path.join(REPO, "apps", "nori-desktop", "bundled-plugins")
PY_PLUGIN_IDS = ["changes", "manager", "mcp", "providers", "search"]


def free_port():
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def http_json(port, method, path, body=None, timeout=30):
    data = json.dumps(body).encode("utf-8") if body is not None else None
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        data=data,
        method=method,
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        raw = resp.read().decode("utf-8")
        return json.loads(raw) if raw.strip() else None


def pid_alive(pid):
    out = subprocess.run(
        ["tasklist", "/FI", f"PID eq {pid}", "/FO", "CSV", "/NH"],
        capture_output=True, text=True, timeout=10,
    ).stdout
    for line in out.splitlines():
        parts = [p.strip('"') for p in line.split('","')]
        if len(parts) >= 2 and parts[1] == str(pid):
            return True
    return False


def wait_health(port, timeout_s=30):
    deadline = time.time() + timeout_s
    while time.time() < deadline:
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/api/health", timeout=2) as r:
                if r.status == 200:
                    return
        except Exception:
            time.sleep(0.2)
    raise AssertionError(f"server on port {port} did not become healthy within {timeout_s}s")


def wait_plugins_running(port, timeout_s=45):
    deadline = time.time() + timeout_s
    last = []
    while time.time() < deadline:
        try:
            last = http_json(port, "GET", "/api/plugins", timeout=20)
            by_id = {p["id"]: p for p in last}
            if all(by_id.get(i, {}).get("running") and not by_id.get(i, {}).get("error") for i in PY_PLUGIN_IDS):
                return last
        except Exception:
            pass
        time.sleep(0.5)
    summary = {p["id"]: (p.get("running"), p.get("error")) for p in last} if last else "none"
    raise AssertionError(f"expected all 5 python plugins running without error, last state: {summary}")


def tail_log(path, n=80):
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            return "\n".join(f.readlines()[-n:])
    except Exception as e:
        return f"<no log: {e}>"


def test_issue2_gbk_env(tmp_root):
    home = os.path.join(tmp_root, "home_gbk")
    os.makedirs(home, exist_ok=True)
    port = free_port()
    log_path = os.path.join(tmp_root, "gbk_server.log")
    logf = open(log_path, "wb")
    env = dict(os.environ)
    env.update({
        "NORI_HOME": home,
        "NORI_BUNDLED_PLUGINS": BUNDLED,
        "PYTHONIOENCODING": "gbk",
        "PYTHONUTF8": "0",
    })
    proc = subprocess.Popen([NORI_EXE, "serve", "--root", home, "--port", str(port)], env=env, stdout=logf, stderr=subprocess.STDOUT)
    try:
        wait_health(port, 30)
        plugins = wait_plugins_running(port, 45)
        settings = http_json(port, "GET", "/api/settings", timeout=20)
        tools = http_json(port, "GET", "/api/tools", timeout=20)
        assert len(settings.get("providers", [])) >= 1, f"expected providers from providers plugin, got {settings.get('providers')}"
        assert len(tools) > 0, "expected tools registered"
        by_id = {p["id"]: p for p in plugins}
        print(f"PASS issue #2: parent env PYTHONIOENCODING=gbk PYTHONUTF8=0 -> all 5 Python plugins (incl. Manager) running cleanly, providers={settings.get('providers')}")
    except Exception:
        print("=== GBK server log tail ===\n" + tail_log(log_path), flush=True)
        raise
    finally:
        proc.kill()
        try:
            proc.wait(timeout=10)
        except Exception:
            pass
        logf.close()


def run_server_under_supervisor(home_abs, root_arg, cwd_dir, tmp_root, tag):
    port = free_port()
    log_path = os.path.join(tmp_root, f"{tag}_server.log")
    logf = open(log_path, "wb")
    sup_py = (
        "import os, subprocess, sys, time\n"
        "exe = sys.argv[1]\n"
        "args = [exe, 'serve', '--root', sys.argv[2], '--port', sys.argv[3]]\n"
        "env = dict(os.environ)\n"
        "env['NORI_PARENT_PID'] = str(os.getpid())\n"
        "p = subprocess.Popen(args, cwd=sys.argv[4], env=env, stdout=sys.stdout, stderr=sys.stderr)\n"
        "open(sys.argv[5], 'w').write(str(p.pid))\n"
        "sys.stdout.flush()\n"
        "time.sleep(300)\n"
    )
    sup_path = os.path.join(tmp_root, f"{tag}_supervisor.py")
    with open(sup_path, "w", encoding="utf-8") as f:
        f.write(sup_py)
    pid_file = os.path.join(tmp_root, f"{tag}_server.pid")
    sup = subprocess.Popen(
        [sys.executable, sup_path, NORI_EXE, root_arg, str(port), cwd_dir, pid_file],
        cwd=cwd_dir, env={**os.environ, "NORI_HOME": home_abs, "NORI_BUNDLED_PLUGINS": BUNDLED},
        stdout=logf, stderr=subprocess.STDOUT,
    )
    return sup, pid_file, port, log_path, logf


def test_issue6_restart_persistence(tmp_root):
    home_abs = os.path.join(tmp_root, "home_restart")
    cwd_dir = os.path.join(tmp_root, "workdir")
    os.makedirs(home_abs, exist_ok=True)
    os.makedirs(cwd_dir, exist_ok=True)
    rel_root = os.path.relpath(home_abs, cwd_dir)

    sup, pid_file, port, log_path, logf = run_server_under_supervisor(home_abs, rel_root, cwd_dir, tmp_root, "r1")
    server_pid = None
    proc2 = None
    logf2 = None
    try:
        wait_health(port, 35)
        for _ in range(50):
            if os.path.exists(pid_file):
                break
            time.sleep(0.1)
        server_pid = int(open(pid_file).read().strip())
        wait_plugins_running(port, 45)

        patched = http_json(port, "PATCH", "/api/settings", {"reasoning_effort": "low", "disabled_tools": ["glob"]}, timeout=20)
        assert patched.get("reasoning_effort") == "low", f"patch response unexpected: {patched}"

        uid = http_json(
            port, "POST", "/api/providers/providers",
            {"op": "save", "provider": {
                "name": "RestartVerifyProvider",
                "base": "http://127.0.0.1:59999/v1",
                "protocol": "chat",
                "key": "sk-verify-123",
                "models": [{"id": "verify-model-1"}],
            }},
            timeout=30,
        )
        assert uid, f"save provider returned empty uid: {uid}"
        rows = http_json(port, "POST", "/api/providers/providers", {"op": "list"}, timeout=20)
        assert any(r.get("name") == "RestartVerifyProvider" for r in rows), f"saved provider not listed before restart: {rows}"

        print(f"Saved settings and provider; killing supervisor (parent pid {sup.pid}) via TerminateProcess to simulate Electron crash; server pid {server_pid} ...", flush=True)
        sup.kill()
        sup.wait(timeout=10)
        logf.close()

        deadline = time.time() + 15
        exited_on_own = False
        while time.time() < deadline:
            if not pid_alive(server_pid):
                exited_on_own = True
                break
            time.sleep(0.5)
        assert exited_on_own, f"orphan backend pid {server_pid} still running 15s after parent killed"
        print("Parent watchdog confirmed: orphan backend exited on its own after parent process was killed", flush=True)

        # Brief wait for any lingering plugin file handles to close after server exit.
        time.sleep(2)
        port2 = free_port()
        log_path2 = os.path.join(tmp_root, "r2_server.log")
        logf2 = open(log_path2, "wb")
        proc2 = subprocess.Popen(
            [NORI_EXE, "serve", "--root", rel_root, "--port", str(port2)],
            cwd=cwd_dir, env={**os.environ, "NORI_HOME": home_abs, "NORI_BUNDLED_PLUGINS": BUNDLED},
            stdout=logf2, stderr=subprocess.STDOUT,
        )
        wait_health(port2, 35)
        settings2 = http_json(port2, "GET", "/api/settings", timeout=25)
        assert settings2.get("settings", {}).get("reasoning_effort") == "low", f"settings lost after restart: {settings2.get('settings')}"
        assert "glob" in settings2.get("settings", {}).get("disabled_tools", []), f"disabled_tools lost after restart: {settings2.get('settings')}"

        rows2 = http_json(port2, "POST", "/api/providers/providers", {"op": "list"}, timeout=25)
        match = [r for r in rows2 if r.get("name") == "RestartVerifyProvider"]
        assert match, f"provider missing after restart: {rows2}"
        model_ids = [m.get("id") for m in match[0].get("models", [])]
        assert "verify-model-1" in model_ids, f"saved model missing after restart: {model_ids}"
        print("PASS issue #6: after simulated desktop crash (parent TerminateProcess) and relative --root restart, settings and provider config persisted", flush=True)
    except Exception:
        print("=== r1 server log tail ===\n" + tail_log(log_path), flush=True)
        if logf2 is not None:
            try:
                logf2.flush()
            except Exception:
                pass
        if os.path.exists(os.path.join(tmp_root, "r2_server.log")):
            print("=== r2 server log tail ===\n" + tail_log(os.path.join(tmp_root, "r2_server.log")), flush=True)
        raise
    finally:
        if sup.poll() is None:
            sup.kill()
            sup.wait(timeout=5)
        if server_pid and pid_alive(server_pid):
            subprocess.run(["taskkill", "/PID", str(server_pid), "/T", "/F"], capture_output=True, timeout=15)
        if proc2 is not None and proc2.poll() is None:
            proc2.kill()
            proc2.wait(timeout=10)
        logf.close()
        if logf2 is not None:
            logf2.close()


def main():
    assert os.path.isfile(NORI_EXE), f"missing built binary {NORI_EXE}"
    tmp_root = tempfile.mkdtemp(prefix="nori-win-verify-")
    try:
        test_issue2_gbk_env(tmp_root)
        test_issue6_restart_persistence(tmp_root)
        print("ALL PYTHON E2E ISSUE CHECKS PASSED", flush=True)
    finally:
        shutil.rmtree(tmp_root, ignore_errors=True)


if __name__ == "__main__":
    main()
