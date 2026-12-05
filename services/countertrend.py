"""역방향 진입 경고 - 그날 흐름과 반대로 들어가면 진입 알림 맨 위에 ⚠️ 줄을 붙임

판단 (진입 알림을 만들 때 한 번, MT5 5분봉으로)
  - 오늘 시작가: 아시아장 시작(브로커 01:00) 봉의 시가, KTR: 아시아장 5분 KTR (직전+첫 봉)
  - 거리 = (진입가 - 오늘 시작가) ÷ KTR, 매도면 부호를 뒤집음 → 음수 = 흐름과 반대
  - 20이평(5분 종가) 기울기 = 지금 20이평 - 5봉 전 20이평, 매도면 부호를 뒤집음 → 음수 = 반대
  - 거리 ≤ -기준(기본 1 KTR) 이고 20이평도 반대면 경고. 거리 ≤ -3 KTR 이면 '크게'
근거 (2025-11 ~ 2026-11 나스닥 · 골드 거래 24,468건, 서버 DB + MT5 5분봉)
  - 위 조건에 맞는 진입 6,280건 합계 -46,685 / 나머지 18,188건 +74,399
  - 오늘 시작가에서 3 KTR 넘게 반대로 간 뒤 들어간 6,195건 -53,948
  - 20이평과 같은 방향 +62,950 / 반대 방향 -35,236
명령: /역방향 · /역방향 끄기 · /역방향 켜기 · /역방향 2 (기준 KTR 배수)
저장: data/countertrend.json {"enabled": bool, "mult": float}
"""
from __future__ import annotations

import html
import json
import os
from datetime import datetime, timedelta

DEFAULTS = {"enabled": True, "mult": 1.0}
STRONG = 3.0
MA, SLOPE_BARS = 20, 5
STAT = "지난 1년 이런 진입: 6,280건 합계 -46,685 (나머지 진입은 +74,399)"


def _path() -> str:
    from db.session import DATA_DIR
    return os.path.join(DATA_DIR, "countertrend.json")


def cfg() -> dict:
    try:
        with open(_path(), encoding="utf-8") as f:
            return {**DEFAULTS, **json.load(f)}
    except (OSError, ValueError):
        return dict(DEFAULTS)


def save_cfg(patch: dict) -> dict:
    c = {**cfg(), **patch}
    p = _path()
    with open(p + ".tmp", "w", encoding="utf-8") as f:
        json.dump(c, f)
    os.replace(p + ".tmp", p)
    return c


def judge(candles: list[dict], day_open_ts: float, ktr: float, side: str, price: float, now_ts: float) -> dict | None:
    """candles: 5분봉 [{t,o,h,l,c}] 시간 순. 흐름 정보 {dist, slope, op} (판단할 수 없으면 None)"""
    if not ktr or ktr <= 0:
        return None
    first = next((c for c in candles if c["t"] <= day_open_ts < c["t"] + 300), None) or \
        next((c for c in candles if c["t"] >= day_open_ts), None)
    if first is None or first.get("o") is None:
        return None
    done = [c["c"] for c in candles if c["t"] + 300 <= now_ts and c.get("c") is not None]
    if len(done) < MA + SLOPE_BARS:
        return None
    ma_now = sum(done[-MA:]) / MA
    ma_old = sum(done[-MA - SLOPE_BARS:-SLOPE_BARS]) / MA
    sg = 1 if side.upper() == "BUY" else -1
    return {"dist": (price - first["o"]) / ktr * sg, "slope": (ma_now - ma_old) * sg, "op": first["o"], "ktr": ktr}


def warn_line(side: str, r: dict, mult: float) -> str | None:
    if r is None or r["dist"] > -mult or r["slope"] >= 0:
        return None
    sell = side.upper() == "SELL"
    big = "크게 " if r["dist"] <= -STRONG else ""
    return (f"⚠️ {big}역방향 진입 - 오늘 시작가 {r['op']:,.2f}보다 {abs(r['dist']):.1f} KTR "
            f"{'위' if sell else '아래'}에서 {'매도' if sell else '매수'} · 5분 20이평 {'상승' if sell else '하락'} 중\n"
            f"({STAT})")        # 체결 알림은 꾸밈 없는 글 (services/telegram_service.py)


async def check(account_id: int, symbol: str, side: str, price: float, now: datetime) -> str | None:
    """진입 알림에 붙일 경고 줄 (없으면 None). 봉을 못 받으면 조용히 None"""
    c = cfg()
    if not c["enabled"]:
        return None
    from services import grid
    opened = grid.session_open("asia", now)
    start = min(opened - timedelta(minutes=15), now - timedelta(minutes=5 * (MA + SLOPE_BARS + 3)))
    # 아시아장 KTR 은 직전 봉(쉬는 시간 앞 마지막 봉)도 써서, 월요일엔 금요일 봉까지 받아야 함
    cs = await grid._candles(account_id, symbol, "mt5", "5m", start - (timedelta(days=3) if opened.weekday() == 0 else timedelta(hours=2)), now)
    ktr = grid._ktr_from(cs, "asia", opened, "5m", "mt5")["ktr"]
    return warn_line(side, judge(cs, opened.timestamp(), ktr, side, price, now.timestamp()), c["mult"])


async def cmd(live, client, token, cid: str, args: str) -> None:
    a = args.strip()
    if a in ("끄기", "꺼", "off", "켜기", "켜", "on"):
        save_cfg({"enabled": a in ("켜기", "켜", "on")})
    elif a:
        try:
            m = float(a.replace("ktr", "").replace("KTR", "").strip())
            assert 0.2 <= m <= 10
            save_cfg({"mult": m, "enabled": True})
        except (ValueError, AssertionError):
            await live._send(client, token, cid, "예: <code>/역방향 1.5</code> (0.2 ~ 10 KTR) · <code>/역방향 끄기</code>")
            return
    c = cfg()
    await live._send(client, token, cid, (
        f"⚠️ <b>역방향 진입 경고</b>: {'켜짐' if c['enabled'] else '꺼짐'}\n"
        f"오늘 시작가(아시아장)에서 <b>{c['mult']:g} KTR</b> 넘게 반대로 간 뒤, 5분 20이평도 반대인데 들어가면 "
        "진입 알림 맨 위에 경고 줄을 붙입니다. (3 KTR 넘으면 '크게')\n"
        f"<i>{html.escape(STAT)}</i>\n"
        "<i>/역방향 끄기 · /역방향 켜기 · /역방향 2 (기준 KTR 배수)</i>"))
