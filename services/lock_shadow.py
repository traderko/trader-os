# services/lock_shadow.py
#
# 🦀 6단계 '그림자' - 잠금 판단(GET /lock/status)을 Rust 서버도 해 보게 하고 Python 답과 같은지만 맞춰 봄
#   - EA 에는 지금처럼 Python 답만 감 (Rust 답은 절대 안 씀). 그래서 Rust 가 틀려도 잠금은 안 바뀜
#   - 계좌마다 30초에 한 번만, EA 에 답한 뒤 따로 (EA 가 기다리지 않음)
#   - 같은 시각 · 같은 설정(Python lock_cfg)으로 물음 → DB 는 Rust 가 직접 읽음 (rust/server/src/lock.rs)
#   - 다르면 logs/rust_shadow.log 에 두 답을 적음 · 몇 번 같았는지는 텔레그램 /update 에 (status_line)
#   - daily_loss · manual_kind 는 Python 메모리에 있는 값이라 맞춰 보지 않음
#
# 며칠 동안 한 번도 안 다르면 그때 Rust 답을 쓸지 정함

import asyncio
import json
import os
import time
from datetime import datetime, timezone

from services.trade_lock_service import KST

EVERY_SEC = 30
SKIP = ("daily_loss", "manual_kind")
_EPOCH = datetime(1970, 1, 1, tzinfo=timezone.utc)
_last: dict[int, float] = {}
_tasks: set = set()
STATS = {"same": 0, "diff": 0, "fail": 0, "since": time.time(), "last_diff": None}
_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LOG = os.path.join(_ROOT, "logs", "rust_shadow.log")


def now() -> datetime:
    # 마이크로초까지 같게 넘기려고 - Rust 는 UTC 마이크로초로 받음
    return datetime.now(KST)


def _us(t: datetime) -> int:
    return (t - _EPOCH) // __import__("datetime").timedelta(microseconds=1)


def _strip(d: dict) -> dict:
    return {k: v for k, v in d.items() if k not in SKIP}


def check(account_id: int, at: datetime, py: dict) -> None:
    """EA 에 답한 뒤 부름 - 30초 안에 이미 맞춰 봤으면 아무것도 안 함"""
    t = time.time()
    if t - _last.get(account_id, 0) < EVERY_SEC:
        return
    _last[account_id] = t
    task = asyncio.create_task(_compare(account_id, at, json.loads(json.dumps(py, default=str))))
    _tasks.add(task)
    task.add_done_callback(_tasks.discard)


async def _compare(account_id: int, at: datetime, py: dict) -> None:
    from services import rust_server
    if not rust_server.available():
        return
    try:
        from services.key_events import words
        from services.settings_service import lock_cfg
        from services.worker_client import shared_client
        body = {"account_id": account_id, "now_us": _us(at), "cfg": lock_cfg(), "highlight": words()}
        r = await shared_client().post(rust_server.BASE + "/rs/lock/state", json=body, timeout=5)
        if r.status_code != 200:
            raise RuntimeError(f"HTTP {r.status_code} {r.text[:200]}")
        rs = r.json()
    except Exception as e:
        STATS["fail"] += 1
        if STATS["fail"] <= 5 or STATS["fail"] % 100 == 0:
            _log(f"실패 ({STATS['fail']}번째): {type(e).__name__} {e}")
        return
    a, b = _strip(py), _strip(rs)
    if a == b:
        STATS["same"] += 1
        return
    STATS["diff"] += 1
    STATS["last_diff"] = time.time()
    keys = sorted(k for k in set(a) | set(b) if a.get(k) != b.get(k))
    _log(f"다름 account={account_id} at={at.isoformat()} 다른 곳={keys}\n  Python={json.dumps(a, ensure_ascii=False)}\n  Rust  ={json.dumps(b, ensure_ascii=False)}")


def _log(line: str) -> None:
    try:
        os.makedirs(os.path.dirname(LOG), exist_ok=True)
        with open(LOG, "a", encoding="utf-8") as f:
            f.write(f"[{datetime.now(KST):%Y-%m-%d %H:%M:%S}] {line}\n")
    except OSError:
        pass


def status_line() -> str | None:
    n = STATS["same"] + STATS["diff"]
    if not n and not STATS["fail"]:
        return None
    h = (time.time() - STATS["since"]) / 3600
    line = f"🦀 🔒 잠금 판단 맞춰 보기 (그림자): {STATS['same']}번 같음 · {STATS['diff']}번 다름"
    if STATS["fail"]:
        line += f" · {STATS['fail']}번 못 물음"
    return line + f" ({h:.0f}시간째" + (" · 다른 건 logs/rust_shadow.log" if STATS["diff"] else "") + ")"
