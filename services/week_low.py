"""목 · 금 주간 저점 근처 숏 경고 - 진입 알림에 한 줄

왜: 목 · 금에 가격이 이번 주 저점 가까이 오면 숏을 잡고, 저점 아래로 꼬리를 찍고 되돌려 올라갈 때 계속 물타기하다
    계좌 절반을 잃은 일이 여러 번 (지난 거래로 재 보니 목 · 금 평균 R 이 다른 요일보다 훨씬 나쁨 - /통계 요일별).
    막지는 않고, 그 자리라는 것과 '틀리면 바로 자르기' 를 진입하는 순간 한 번 보여 줌.

조건 (모두)
  - 매도 진입 (직접 한 진입 - 구간매매 주문 제외는 부르는 쪽 api/trade.py 에서)
  - 거래일이 목 · 금 (거래일 = 뉴욕 18:00 에 바뀜 - 한국 토요일 새벽 미장도 금요일)
  - 진입가가 이번 주 저점 + 1시간 ATR × k 아래 (저점 아래로 이미 내려간 것도)
이번 주 = 월요일 거래일 시작(뉴욕 일요일 18:00)부터 지금까지의 1시간봉
설정 settings "week_low" {enabled(기본 켜짐), k(기본 1.0), weekdays(기본 [3, 4] = 목 · 금)}
"""
from __future__ import annotations

import asyncio
from datetime import datetime, timedelta
from zoneinfo import ZoneInfo

KST = ZoneInfo("Asia/Seoul")
NY = ZoneInfo("America/New_York")
ATR_N = 14
DAY_KR = ["월", "화", "수", "목", "금", "토", "일"]


def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("week_low") or {}
    try:
        k = min(5.0, max(0.1, float(raw.get("k", 1.0))))
    except (TypeError, ValueError):
        k = 1.0
    wd = raw.get("weekdays")
    wd = [int(x) for x in wd if str(x).isdigit() and 0 <= int(x) <= 4] if isinstance(wd, list) else [3, 4]
    return {"enabled": bool(raw.get("enabled", True)), "k": k, "weekdays": wd}


def week_start(now: datetime) -> tuple[datetime, int]:
    """(이번 주 시작 = 월요일 거래일 시작, 지금 거래일 요일 0=월)"""
    from services.loss_limit import trading_day
    td = datetime.fromisoformat(trading_day(now)).date()
    mon = td - timedelta(days=td.weekday())
    d = mon - timedelta(days=1)
    return datetime(d.year, d.month, d.day, 18, 0, tzinfo=NY).astimezone(KST), td.weekday()


def _atr(h1: list[dict]) -> float | None:
    trs = []
    for a, b in zip(h1, h1[1:]):
        trs.append(max(b["h"] - b["l"], abs(b["h"] - a["c"]) if a.get("c") else 0, abs(b["l"] - a["c"]) if a.get("c") else 0))
    trs = trs[-ATR_N:]
    return sum(trs) / len(trs) if trs else None


def text(price: float, low: float, atr: float, k: float, wd: int, digits: int = 2) -> str | None:
    """경고 문구 (순수 계산 - 테스트용). 조건이 안 맞으면 None"""
    if not atr or atr <= 0:
        return None
    dist = price - low
    if dist > k * atr:
        return None
    f = lambda v: f"{v:,.{digits}f}"
    where = (f"주간 저점 {f(low)} 보다 {f(-dist)} 아래" if dist < 0
             else f"주간 저점 {f(low)} 위 {f(dist)} (1시간 ATR {dist / atr:.1f}배)")
    return (f"⚠️ {DAY_KR[wd]}요일 주간 저점 근처 숏 - {where}\n"
            "저점 아래로 꼬리를 찍고 되돌려 올라가면 물타기 말고 바로 자르세요. "
            "예전에 이 자리에서 계좌 절반을 여러 번 잃었어요 (/통계 요일별에서 목 · 금 성적 확인).")


async def entry_note(account_id: int, symbol: str, side: str, price: float, now: datetime | None = None) -> str | None:
    c = cfg()
    if not c["enabled"] or str(side).upper() != "SELL":
        return None
    now = now or datetime.now(KST)
    start, wd = week_start(now)
    if wd not in c["weekdays"]:
        return None
    from services import grid, symbols
    gi = symbols.group_of(symbol)
    if not gi:
        return None
    h1 = await asyncio.wait_for(grid._candles(account_id, gi["key"], "mt5", "1h", start - timedelta(days=4), now), 6)
    week = [b for b in h1 if b["t"] >= start.timestamp()]
    if not week:
        return None
    low = min(b["l"] for b in week)
    digits = 2 if price < 10000 else 1
    return text(price, low, _atr(h1), c["k"], wd, digits)
