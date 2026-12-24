# services/rust_mt5.py
#
# 🖥 MT5 터미널 켜기 · 끄기 · config.ini 만들기를 Rust(rust/server/src/mt5run.rs · mt5.rs)에게 부탁
#   data/rust_mt5.on 이 있고 Rust 서버가 떠 있을 때만. Rust 가 409(꺼짐 · 못 함)면 None → main.py 가 예전처럼 직접
#   Rust 는 MT5 를 따로 떨어진 프로그램으로 띄움 → 서버 · Python 을 껐다 켜도 MT5 는 그대로

import json
import os
import urllib.error
import urllib.request

from services.settings_service import DATA_DIR

FLAG = os.path.join(DATA_DIR, "rust_mt5.on")


def on() -> bool:
    if not os.path.exists(FLAG):
        return False
    try:
        from services import rust_server
        return rust_server.available()
    except Exception:
        return False


def _call(method: str, path: str, body: dict | None = None, timeout: float = 300.0):
    """(상태 코드, 답) - 연결 못 하면 (0, None)"""
    from services import rust_server
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(rust_server.BASE + path, data=data, method=method, headers={"Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return r.status, json.loads(r.read().decode("utf-8") or "null")
    except urllib.error.HTTPError as e:
        try:
            return e.code, json.loads(e.read().decode("utf-8") or "null")
        except ValueError:
            return e.code, None
    except Exception:
        return 0, None


class RustTerminal:
    """Rust 가 띄운(또는 이미 떠 있던) 터미널 - main.py 는 poll() 만 씀"""
    def __init__(self, pid: int):
        self.pid = pid

    def poll(self):
        code, d = _call("GET", f"/rs/mt5/alive?pid={self.pid}", timeout=10)
        if code == 200 and isinstance(d, dict):
            return None if d.get("alive") else 0
        return 0


def generate() -> bool:
    """config.ini · 프리셋 - Rust 가 했으면 True"""
    if not on():
        return False
    code, _ = _call("POST", "/rs/mt5/config", {}, timeout=60)
    return code == 200


def _job(path: str, account_id: int, terminal_path: str):
    if not on():
        return None
    code, d = _call("POST", path, {"account_id": account_id, "terminal_path": terminal_path})
    if code == 200 and isinstance(d, dict) and d.get("pid"):
        return RustTerminal(int(d["pid"]))
    if code == 500:
        raise RuntimeError((d or {}).get("detail") or "MT5 작업 실패")
    return None                          # 꺼짐 · 연결 못 함 → Python 이 직접


def launch(account_id: int, terminal_path: str):
    """_launch_terminal_with_ea 대신 - RustTerminal · None(=Python 이 직접)"""
    return _job("/rs/mt5/launch", account_id, terminal_path)


def restart(account_id: int, terminal_path: str):
    """_restart_terminal_blocking 대신"""
    return _job("/rs/mt5/restart", account_id, terminal_path)
