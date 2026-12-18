"""목 · 금 주간 저점 근처 숏 경고 - 진입 알림에 한 줄

왜: 주 후반(목 · 금)에 이번 주 저점 근처에서 잡은 숏은 저점 아래로 꼬리를 찍고 되돌려 올라갈 때 물리기 쉽고,
    거기서 물타기를 하면 손실이 크게 불어남. 막지는 않고, 그 자리라는 것과 '틀리면 바로 자르기' 를
    진입하는 순간 한 번 보여 줌 (내 성적은 /통계 요일별에서 확인).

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


def text(price: float, low: float, atr: float, k: float, wd: int, digits: int = 2, ktr: float | None = None) -> str | None:
    """경고 문구 (순수 계산 - 테스트용). 조건이 안 맞으면 None"""
    if not atr or atr <= 0:
        return None
    dist = price - low
    if dist > k * atr:
        return None
    f = lambda v: f"{v:,.{digits}f}"
    where = (f"주간 저점 {f(low)} 보다 {f(-dist)} 아래" if dist < 0
             else f"주간 저점 {f(low)} 위 {f(dist)} (1시간 ATR {dist / atr:.1f}배" + (f" · KTR {dist / ktr:.1f}배" if ktr else "") + ")")
    return (f"⚠️ {DAY_KR[wd]}요일 주간 저점 근처 숏 - {where}\n"
            "저점 아래로 꼬리를 찍고 되돌려 올라가면 물타기 말고 바로 자르세요. "
            "저점 아래 꼬리 뒤 되돌림에 물리기 쉬운 자리예요 (내 목 · 금 성적은 /통계 요일별).")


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
    from services import ktr_now
    return text(price, low, _atr(h1), c["k"], wd, digits, ktr_now.get(gi["key"], "1h"))
