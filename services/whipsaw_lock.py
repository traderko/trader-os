"""양방향 손절 잠금 - 매수 손절 뒤 바로 매도 손절(또는 그 반대)이 나오면 정한 시간 동안 풀 수 없게 잠금

흔들리는 장(방향이 계속 바뀌는 장)에서 양쪽으로 연달아 손절을 맞은 직후가 가장 위험한 시간이라서 만든 잠금.
(지난 거래 분석: 양방향 연속 손실 직후 30분 안의 거래가 크게 마이너스, 1시간 뒤부터는 대체로 플러스)

동작 (계좌별 워커 trade_lock_worker.py 가 5초마다 확인)
  - 최근 lookback_hours 안의 청산 기록을 시간 순으로 보고, 같은 방향으로 MERGE_SEC 안에 나눠 닫힌 것은 한 번으로 묶음
  - 마지막 두 번이 둘 다 손실(잔고의 MIN_LOSS_PCT % 이상)이고 방향이 다르면 → 잠금 (그 사이에 이익 청산이 있으면 끊김)
  - 수동 잠금과 같은 칸을 씀 → 확인 문구로 못 풂, 잠근 뒤 새로 들어간 포지션은 TradeLock EA 가 바로 청산 (EA 는 그대로)
  - 잠그면서 문구 해제 기록(unlocked_until)도 지움 → 시간이 지나면 정기 재확인 문구를 다시 입력해야 거래 가능
  - 이미 더 늦게까지 걸린 잠금(수동 · 손실 한도)이 있으면 그대로 둠
  - 같은 손절 쌍으로는 한 번만 잠금 (마지막 손절 시각을 key 로 기억)
설정 (기본 꺼짐): settings lock.whipsaw_enabled / whipsaw_lock_minutes / whipsaw_lookback_hours (관리 화면 잠금 규칙)
상태: data/whipsaw_lock/<계좌id>.json {"locked": bool, "until": iso, "since": iso, "key": epoch}
"""
from __future__ import annotations

import json
import os
from datetime import datetime, timedelta
from zoneinfo import ZoneInfo

KST = ZoneInfo("Asia/Seoul")
MERGE_SEC = 60       # 같은 방향으로 이 초 안에 닫힌 건 한 번의 청산으로 봄 (여러 개로 나눠 들어간 포지션)
MIN_GAP_SEC = 30     # 매수 · 매도를 거의 동시에 닫은 건(양방향 동시 정리) 방향을 바꾼 손절로 보지 않음
MIN_LOSS_PCT = 0.1   # 잔고의 이 % 보다 작은 손실(본전 근처 정리)은 손절로 세지 않음
                     # (지난 거래로 돌려 보니 이걸 빼면 잠금 횟수가 3분의 2로 줄고 막아 준 손실은 거의 같음)
DEFAULTS = {"enabled": False, "minutes": 60, "lookback_hours": 6}


def cfg() -> dict:
    from services.settings_service import lock_cfg
    L = lock_cfg()
    return {
        "enabled": bool(L.get("whipsaw_enabled", DEFAULTS["enabled"])) and bool(L.get("enabled", True)),   # 전체 자동 잠금을 끄면 같이 꺼짐
        "minutes": int(L.get("whipsaw_lock_minutes", DEFAULTS["minutes"])),
        "lookback_hours": int(L.get("whipsaw_lookback_hours", DEFAULTS["lookback_hours"])),
    }


def _dir() -> str:
    from services.settings_service import DATA_DIR
    return os.path.join(DATA_DIR, "whipsaw_lock")


def read_state(account_id: int) -> dict:
    try:
        with open(os.path.join(_dir(), f"{account_id}.json"), encoding="utf-8") as f:
            return json.load(f)
    except (OSError, ValueError):
        return {}


def write_state(account_id: int, st: dict) -> None:
    os.makedirs(_dir(), exist_ok=True)
    p = os.path.join(_dir(), f"{account_id}.json")
    with open(p + ".tmp", "w", encoding="utf-8") as f:
        json.dump(st, f, ensure_ascii=False)
    os.replace(p + ".tmp", p)


def merge_closes(closes: list[tuple[float, str, float, str]]) -> list[dict]:
    """[(청산 시각 epoch, 'b'|'s' 포지션 방향, 손익, 종목)] → 같은 방향 연속 청산을 MERGE_SEC 안이면 하나로 묶은 목록 (시간 순)"""
    out: list[dict] = []
    for t, side, pnl, sym in sorted(closes, key=lambda x: x[0]):
        last = out[-1] if out else None
        if last and last["side"] == side and t - last["t"] <= MERGE_SEC:
            last["t"], last["pnl"], last["n"] = t, last["pnl"] + pnl, last["n"] + 1
            if sym not in last["syms"]:
                last["syms"].append(sym)
        else:
            out.append({"t": t, "side": side, "pnl": pnl, "n": 1, "syms": [sym]})
    return out


def detect(closes: list[tuple[float, str, float, str]], lookback_sec: float, now_ts: float,
           min_loss: float = 0.0) -> tuple[dict, dict] | None:
    """마지막 두 번의 청산이 둘 다 min_loss 이상 손실이고 방향이 다르면 (앞, 뒤), 아니면 None"""
    ev = [e for e in merge_closes(closes) if e["t"] >= now_ts - lookback_sec]
    if len(ev) < 2:
        return None
    a, b = ev[-2], ev[-1]
    if a["pnl"] < 0 and b["pnl"] < 0 and -a["pnl"] >= min_loss and -b["pnl"] >= min_loss and a["side"] != b["side"] and b["t"] - a["t"] >= MIN_GAP_SEC:
        return a, b
    return None


def _same(a: datetime | None, b: str | None) -> bool:
    if a is None or not b:
        return False
    a = a if a.tzinfo else a.replace(tzinfo=KST)
    return abs((a - datetime.fromisoformat(b)).total_seconds()) < 120


def locked_by_whipsaw(account_id: int, manual_until: datetime | None) -> bool:
    """지금 걸린 수동 잠금이 이 양방향 손절 잠금인지"""
    st = read_state(account_id)
    return bool(st.get("locked")) and _same(manual_until, st.get("until"))


async def lock(db, account_id: int, until: datetime) -> tuple[bool, datetime]:
    """until 까지 풀 수 없는 잠금. (이 잠금을 걸었는지, 실제로 풀리는 시각)
    이미 더 늦게까지 걸린 다른 잠금이 있으면 그대로 두고 (False, 그 시각)"""
    from services.trade_lock_service import _get_or_create_lock
    now = datetime.now(KST)
    lk = await _get_or_create_lock(db, account_id)
    cur = lk.manual_lock_until.replace(tzinfo=KST) if lk.manual_lock_until else None
    lk.unlocked_until = None            # 문구로 풀어 둔 것도 끝냄 → 잠금이 끝나면 확인 문구를 다시 입력해야 함
    if cur is not None and cur >= until:
        await db.commit()
        return False, cur
    if cur is None or cur <= now:
        lk.manual_lock_since = now.replace(tzinfo=None)
    lk.manual_lock_until = until.astimezone(KST).replace(tzinfo=None)
    await db.commit()
    return True, until
