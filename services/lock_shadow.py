# services/lock_shadow.py
#
# 🦀 6단계 - 잠금 판단(GET /lock/status) 을 Rust 가 먼저, Python 은 보조
#   - state(): Rust 서버에게 먼저 물음 (1초 안) → 성공하면 Rust 답 + Python 만 아는 값(일일 손실 · 수동 잠금 종류)을 붙여 돌려줌
#              실패(꺼짐 · 시간 초과 · 오류 · DB 값 못 읽음 · 설정 이상)하면 None → Python 이 원래대로 판단
#   - 계좌마다 30초에 한 번은 Python 도 같은 시각으로 판단해 두 답을 맞춰 봄
#       한 번이라도 다르면 그 뒤로는 Python 만 씀 (서버를 다시 켤 때까지) + 텔레그램 알림 + logs/rust_shadow.log
#   - API 키 검사 · EA 연결 표시는 지금처럼 Python (api/trade_lock_router.py)
#   - 숫자는 텔레그램 /update 에 (status_line)

import asyncio
import json
import os
import time
from datetime import datetime, timedelta, timezone

from services.trade_lock_service import KST

EVERY_SEC = 30
SKIP = ("daily_loss", "manual_kind")
_EPOCH = datetime(1970, 1, 1, tzinfo=timezone.utc)
_last: dict[int, float] = {}
_tasks: set = set()
STATS = {"same": 0, "diff": 0, "fail": 0, "rust": 0, "python": 0, "since": time.time(), "last_diff": None, "off": False}
_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LOG = os.path.join(_ROOT, "logs", "rust_shadow.log")


def now() -> datetime:
    return datetime.now(KST)


def _us(t: datetime) -> int:
    return (t - _EPOCH) // timedelta(microseconds=1)


def _strip(d: dict) -> dict:
    return {k: v for k, v in d.items() if k not in SKIP}


async def _ask_rust(account_id: int, at: datetime, timeout: float) -> dict:
    from services import rust_server
    from services.key_events import words
    from services.settings_service import lock_cfg
    from services.worker_client import shared_client
    if not rust_server.available():
        raise RuntimeError("Rust 서버 파일 없음")
    body = {"account_id": account_id, "now_us": _us(at), "cfg": lock_cfg(), "highlight": words()}
    r = await shared_client().post(rust_server.BASE + "/rs/lock/state", json=body, timeout=timeout)
    if r.status_code != 200:
        raise RuntimeError(f"HTTP {r.status_code} {r.text[:200]}")
    out = r.json()
    if not isinstance(out, dict) or not isinstance(out.get("locked"), bool) or "reason" not in out:
        raise RuntimeError(f"모양이 이상한 답: {str(out)[:200]}")
    return out


def _extras(account_id: int, out: dict, manual_raw: str | None) -> dict:
    """Python 메모리에만 있는 값 - services/trade_lock_service.get_lock_state 와 같은 규칙"""
    from services import loss_limit
    daily = loss_limit.public_info(account_id)
    if daily is not None:
        out["daily_loss"] = daily
    if out.get("reason") == "manual" and out.get("locked"):
        until = datetime.fromisoformat(manual_raw.replace(" ", "T")) if manual_raw else None
        if loss_limit.locked_by_limit(account_id, until):
            out["manual_kind"] = "loss_limit"
        else:
            from services import margin_lock
            if margin_lock.locked_by_margin(account_id, until):
                out["manual_kind"] = "margin"
            else:
                from services import whipsaw_lock
                if whipsaw_lock.locked_by_whipsaw(account_id, until):
                    out["manual_kind"] = "whipsaw"
    return out


async def state(db, account_id: int, at: datetime) -> dict:
    """EA 에 줄 잠금 상태 - Rust 먼저, 실패하면 Python. 가끔 두 답을 맞춰 봄"""
    from services import trade_lock_service as svc
    rs = None
    if not STATS["off"]:
        try:
            rs = await _ask_rust(account_id, at, 1.0)
        except Exception as e:
            STATS["fail"] += 1
            if STATS["fail"] <= 5 or STATS["fail"] % 100 == 0:
                _log(f"Rust 실패 → Python 이 판단 ({STATS['fail']}번째): {type(e).__name__} {e}")
    if rs is not None:
        manual_raw = rs.pop("_manual_lock_until", None)
        try:
            out = _extras(account_id, rs, manual_raw)
        except Exception as e:
            _log(f"Python 값 붙이기 실패 → Python 이 판단: {type(e).__name__} {e}")
            out = None
        if out is not None:
            t = time.time()
            if t - _last.get(account_id, 0) >= EVERY_SEC:          # 30초에 한 번은 Python 도 판단해 맞춰 봄
                _last[account_id] = t
                py = json.loads(json.dumps(await svc.get_lock_state(db, account_id, at), default=str))
                if _strip(py) != _strip(out):
                    _diff(account_id, at, py, out)
                    return py                                         # 다르면 이번 답도 Python 것
                STATS["same"] += 1
            STATS["rust"] += 1
            return out
    STATS["python"] += 1
    return await svc.get_lock_state(db, account_id, at)


def _diff(account_id: int, at: datetime, py: dict, rs: dict) -> None:
    a, b = _strip(py), _strip(rs)
    STATS["diff"] += 1
    STATS["last_diff"] = time.time()
    first = not STATS["off"]
    STATS["off"] = True
    try:                                                   # 🦀 Rust 가 EA 잠금 확인을 직접 하고 있었으면 (data/rust_lockst.on) 그것도 멈춤
        import httpx
        from services import rust_server
        httpx.post(rust_server.BASE + "/rs/lock/off", timeout=2)
    except Exception:
        pass
    keys = sorted(k for k in set(a) | set(b) if a.get(k) != b.get(k))
    _log(f"다름 → 이제 Python 만 씀 account={account_id} at={at.isoformat()} 다른 곳={keys}\n"
         f"  Python={json.dumps(a, ensure_ascii=False)}\n  Rust  ={json.dumps(b, ensure_ascii=False)}")
    if first:
        task = asyncio.create_task(asyncio.to_thread(_tg, f"🦀 <b>Rust 잠금 판단이 Python 과 달라요</b>\n다른 곳: {', '.join(keys)}\n"
                                                         f"→ 지금부터 잠금은 <b>Python 이 판단</b>해요 (서버를 다시 켤 때까지)\n자세한 건 logs\\rust_shadow.log"))
        _tasks.add(task)
        task.add_done_callback(_tasks.discard)


def _tg(text: str) -> None:
    import requests
    from services.settings_service import telegram_cfg
    c = telegram_cfg()
    if not (c["bot_token"] and c["chat_id"]):
        return
    try:
        requests.post(f"https://api.telegram.org/bot{c['bot_token']}/sendMessage",
                      json={"chat_id": c["chat_id"], "text": text, "parse_mode": "HTML"}, timeout=10)
    except Exception as e:
        print(f"[lock_shadow] 텔레그램 실패: {type(e).__name__}")


def _log(line: str) -> None:
    try:
        os.makedirs(os.path.dirname(LOG), exist_ok=True)
        with open(LOG, "a", encoding="utf-8") as f:
            f.write(f"[{datetime.now(KST):%Y-%m-%d %H:%M:%S}] {line}\n")
    except OSError:
        pass


def status_line() -> str | None:
    if not (STATS["rust"] or STATS["python"]):
        return None
    h = (time.time() - STATS["since"]) / 3600
    if STATS["off"]:
        head = "🦀 🔒 잠금 판단: ⚠️ Rust 가 Python 과 달라서 지금은 Python 이 판단 (logs/rust_shadow.log)"
    else:
        head = "🦀 🔒 잠금 판단: Rust 먼저 · Python 보조"
    return (f"{head}\n   Rust {STATS['rust']}번 · Python {STATS['python']}번 답함 · 맞춰 보기 {STATS['same']}번 같음 · {STATS['diff']}번 다름"
            + (f" · Rust 실패 {STATS['fail']}번" if STATS["fail"] else "") + f" ({h:.0f}시간째)")
