# services/rust_server.py
#
# 🦀 Rust 서버(traderos_server.exe) 켜고 끄기 - Python 서버(FastAPI) 옆에서 127.0.0.1:8200 으로 돎
#   - 파일: native/traderos_server.exe (rust/server 를 릴리스 때 Windows 에서 빌드) - 없으면 아무것도 안 함
#   - 서버가 켜질 때 남아 있던 것을 끄고 새로 켬 · 죽으면 1분 안에 다시 켬 · 서버가 꺼질 때 같이 끔
#   - 웹은 /rs/… 로 부르면 FastAPI 가 여기로 넘겨줌 (api/rs_router.py) - 꺼져 있으면 웹이 Python 주소로 다시 부름
#   - 출력: logs/rust_server.log

import asyncio
import os
import subprocess
import sys
import time

PORT = 8200
BASE = f"http://127.0.0.1:{PORT}"
PY_BASE = "http://127.0.0.1:8000"   # Rust 가 알림을 부탁하는 곳 (POST /internal/notify - api/internal_router.py)
_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXE = os.path.join(_ROOT, "native", "traderos_server.exe" if os.name == "nt" else "traderos_server")
_proc: subprocess.Popen | None = None
_started_at = 0.0
_starts = 0


def available() -> bool:
    return os.path.isfile(EXE)


def _kill_leftover() -> None:
    """지난번 서버가 비정상으로 꺼져 남은 traderos_server 끄기 (포트 8200 을 잡고 있으면 새로 못 켬)"""
    if os.name == "nt":
        subprocess.run(["taskkill", "/F", "/IM", "traderos_server.exe"], capture_output=True)


def start() -> bool:
    global _proc, _started_at, _starts
    if not available():
        return False
    if _proc and _proc.poll() is None:
        return True
    _kill_leftover()
    from db.session import DATA_DIR
    log_dir = os.path.join(_ROOT, "logs")
    os.makedirs(log_dir, exist_ok=True)
    log = open(os.path.join(log_dir, "rust_server.log"), "a", encoding="utf-8")
    flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    try:
        _proc = subprocess.Popen([EXE, "--port", str(PORT), "--data", DATA_DIR, "--py", PY_BASE], stdout=log, stderr=log,
                                 cwd=_ROOT, creationflags=flags)
    except Exception as e:
        print(f"[rust] 🦀 Rust 서버 못 켬: {e}")
        _proc = None
        return False
    _started_at = time.time()
    _starts += 1
    print(f"[rust] 🦀 Rust 서버 켬 (pid {_proc.pid}, 포트 {PORT})")
    return True


def stop() -> None:
    global _proc
    if _proc and _proc.poll() is None:
        try:
            _proc.terminate()
            _proc.wait(5)
        except Exception:
            try:
                _proc.kill()
            except Exception:
                pass
    _proc = None


async def watch() -> None:
    """죽으면 다시 켬 (1분마다 확인)"""
    while True:
        await asyncio.sleep(60)
        try:
            if available() and (_proc is None or _proc.poll() is not None):
                print("[rust] Rust 서버가 꺼져 있어 다시 켬")
                start()
        except Exception as e:
            print(f"[rust] 확인 실패: {e}")


_jobs: dict = {"at": 0.0, "jobs": []}


async def handles(job: str) -> bool:
    """Rust 서버가 지금 그 일을 맡아 하고 있나 (/rs/health 의 "jobs" · 15초 기억)
      5단계: "retrace" (↩️ 1시간봉 되돌림 알림) - 맡고 있으면 Python 은 계산만 하고 안 보냄 (두 번 안 가게)
      Rust 가 꺼져 있거나 대답이 없으면 False → Python 이 그대로 보냄"""
    if not available():
        return False
    if time.time() - _jobs["at"] > 15:
        try:
            from services.worker_client import shared_client
            r = await shared_client().get(BASE + "/rs/health", timeout=2)
            _jobs["jobs"] = list(r.json().get("jobs") or [])
        except Exception:
            _jobs["jobs"] = []
        _jobs["at"] = time.time()
    return job in _jobs["jobs"]


async def status() -> dict:
    """{"on": bool, "version", "uptime_s", "why"} - /update 등에 보여 줌"""
    if not available():
        return {"on": False, "why": "이 버전에는 Rust 서버 파일이 없어요"}
    try:
        from services.worker_client import shared_client
        r = await shared_client().get(BASE + "/rs/health", timeout=2)
        j = r.json()
        return {"on": True, "version": j.get("version"), "uptime_s": j.get("uptime_s"), "jobs": j.get("jobs") or [], "starts": _starts}
    except Exception as e:
        return {"on": False, "why": f"응답 없음 ({type(e).__name__})", "starts": _starts}


async def status_line() -> str:
    from services import native
    s = await status()
    if s["on"]:
        up = int(s.get("uptime_s") or 0)
        t = f"{up // 3600}시간 {up % 3600 // 60}분" if up >= 3600 else f"{up // 60}분"
        line = f"🦀 Rust 서버 v{s['version']} 켜짐 · {t}째"
        if "retrace" in (s.get("jobs") or []):
            line += "\n🦀 ↩️ 1시간봉 되돌림 알림은 Rust 가 보냄"
    else:
        line = f"🦀 Rust 서버 꺼짐 · {s.get('why', '')}"
    try:
        from services import lock_shadow
        sl = lock_shadow.status_line()
        if sl:
            line += "\n" + sl
    except Exception:
        pass
    m = native.rs()
    line += f"\n🦀 Rust 계산 모듈 {'v' + str(native.STATUS.get('version')) if m else '없음'}"
    return line
