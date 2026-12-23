# services/rust_procs.py
#
# 🧭 지킴이(Rust - rust/server/src/sv.rs)에게 계좌 워커 켜기 · 끄기를 부탁
#   start.bat 이 지킴이로 서버를 켜면 환경변수 TRADEROS_SUPERVISOR 가 있음 → 워커는 지킴이가 켜고, 죽으면 다시 켬
#   Python 이 다시 켜져도 워커는 그대로 (같은 명령이면 켜 둔 것을 그대로 씀)
#   지킴이에게 못 물으면 None → main.py 가 예전처럼 직접 켬
#   WorkerProc 는 subprocess.Popen 처럼 쓰임 (poll · terminate · kill · wait · pid) - main.py · 관리 화면 · 업데이트가 그대로 씀

import json
import os
import threading
import time
import urllib.request

URL = os.getenv("TRADEROS_SUPERVISOR", "").rstrip("/")
STATS = {"started": 0, "reused": 0}


def on() -> bool:
    return bool(URL)


def _call(method: str, path: str, body: dict | None = None, timeout: float = 5.0):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(URL + path, data=data, method=method, headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return json.loads(r.read().decode("utf-8"))


_cache = {"at": 0.0, "v": {}}
_cache_lock = threading.Lock()


def workers(max_age: float = 2.0) -> dict:
    """{id: {pid, running, want, starts, exit}} - 2초 동안은 기억한 것 (관리 화면이 자주 물어서)"""
    with _cache_lock:
        if time.time() - _cache["at"] > max_age:
            try:
                _cache["v"] = _call("GET", "/proc/workers", timeout=2)
            except Exception:
                _cache["v"] = {}
            _cache["at"] = time.time()
        return _cache["v"]


class WorkerProc:
    """지킴이가 켠 워커 - subprocess.Popen 처럼"""

    def __init__(self, account_id: int, pid: int | None):
        self.account_id = account_id
        self.pid = pid
        self.returncode = None
        self._stopped = False

    def poll(self):
        if self._stopped:
            return self.returncode if self.returncode is not None else 0
        w = workers().get(str(self.account_id))
        if w is None:
            return -1                    # 지킴이가 모름 (지킴이가 다시 켜졌거나 끔) → main.py watchdog 이 다시 부탁
        if w.get("pid"):
            self.pid = w["pid"]
        if w.get("running") or w.get("want"):
            return None                  # 켜져 있거나 지킴이가 다시 켜는 중
        return w.get("exit") if w.get("exit") is not None else -1

    def terminate(self):
        if self._stopped:
            return
        self._stopped = True
        try:
            r = _call("POST", "/proc/worker/stop", {"id": self.account_id}, timeout=10)
            self.returncode = r.get("exit") if r.get("exit") is not None else 0
        except Exception as e:
            print(f"[procs] account={self.account_id} 워커 끄기 부탁 실패: {e}")
            self.returncode = -1
        with _cache_lock:
            _cache["at"] = 0.0

    kill = terminate

    def wait(self, timeout=None):
        if not self._stopped:
            end = time.time() + (timeout if timeout is not None else 1e9)
            while self.poll() is None:
                if time.time() > end:
                    import subprocess
                    raise subprocess.TimeoutExpired(f"worker {self.account_id}", timeout)
                time.sleep(0.5)
        return self.returncode


def spawn_worker(account_id: int, cmd: list[str]) -> WorkerProc | None:
    """지킴이에게 워커를 켜 달라고 - 못 하면 None (main.py 가 직접)"""
    if not on():
        return None
    try:
        r = _call("POST", "/proc/worker/start", {"id": account_id, "cmd": cmd}, timeout=15)
    except Exception as e:
        print(f"[procs] account={account_id} 지킴이에게 워커 켜기 부탁 실패 - 직접 켬: {e}")
        return None
    STATS["reused" if r.get("reused") else "started"] += 1
    with _cache_lock:
        _cache["at"] = 0.0
    how = "켜 둔 것을 그대로 씀" if r.get("reused") else "새로 켬"
    print(f"[lifespan] account={account_id} 워커 - 지킴이가 {how} (pid={r.get('pid')})")
    return WorkerProc(account_id, r.get("pid"))


def status_line() -> str | None:
    """/update 한 줄"""
    if not on():
        return None
    try:
        h = _call("GET", "/proc/health", timeout=2)
    except Exception:
        return "🧭 지킴이: 대답 없음"
    ws = workers(0)
    restarts = sum(max(0, int(w.get("starts") or 0) - 1) for w in ws.values())
    line = (f"🧭 지킴이(Rust)가 Python · Rust 서버 · 워커 {len(ws)}개를 지켜봄 · "
            f"Python 다시 켬 {max(0, int(h.get('python_starts') or 1) - 1)}번 · Rust 서버 다시 켬 {max(0, int(h.get('server_starts') or 1) - 1)}번 · "
            f"워커 다시 켬 {restarts}번")
    if STATS["reused"]:
        line += f" · Python 이 다시 켜질 때 그대로 둔 워커 {STATS['reused']}개"
    return line
