# services/grid.py
#
# 구간매매 (웹 화면 '구간' 탭) - KTR 값 구하기와 주문 계획(미리보기).
# 실제 주문은 계좌 워커(api/worker/worker_grid.py)가 MT5 로 넣는다.
#
# ── KTR ──────────────────────────────────────────────────────────────
#   장(아시아·유로·미장)마다 정하는 변동성 단위. 플러터 앱 'KTR 매매'와 같은 계산 (아래 코드)
#   장 시작 = 브로커 서버시간(뉴욕 + 7시간, 서머타임 자동) 아시아 01:00 / 미국 16:30, 유로는 런던 08:00
#            (미국·영국 서머타임 날짜가 다른 주에는 브로커 10:00 이 아니라 11:00 = 한국 17:00)
#           = 한국 시간 07:00 / 16:00 / 22:30 (서머타임), 08:00 / 17:00 / 23:30 (그 외)
#   시간봉 2분·5분·10분·1시간·2시간, 시세는 이 계좌 MT5 또는 OANDA(관리 화면에 API 토큰).
#
# ── 주문 계획 ───────────────────────────────────────────────────────
#   첫 진입은 시장가, 그다음부터 KTR 간격으로 리밋 주문 (매수면 아래로, 매도면 위로). 손절은 모두 같은 가격.
#   KTR 거래   : 정한 손실 한도 안에서 구간별 랏을 자동으로 맞춤 (동일 / 차등)
#   고정 랏 분할 : 구간마다 같은 랏. 손절은 KTR 배수로 직접, 또는 손실 %로 자동
#                (N개가 다 체결된 채 손절에 닿으면 총손실 = 잔고 × %가 되는 거리)
#   1랏이 가격 1만큼 움직일 때 손익·증거금은 MT5 로 계산 (브로커 계약 크기·환율 반영).

import asyncio
import math
import random
from datetime import datetime, timedelta, timezone
from zoneinfo import ZoneInfo

KST = ZoneInfo("Asia/Seoul")
NY = ZoneInfo("America/New_York")

SESSIONS = {   # id: (이름, 브로커 시각 시, 분)
    "asia": ("아시아장", 1, 0),
    "euro": ("유로장", 10, 0),
    "us": ("미장", 16, 30),
}
TIMEFRAMES = {"2m": ("M2", 2), "5m": ("M5", 5), "10m": ("M10", 10), "1h": ("H1", 60), "2h": ("H2", 120)}
OANDA_NAMES = {"gold": "XAU_USD", "nasdaq": "NAS100_USD", "oil": "WTICO_USD", "btc": "BTC_USD"}
OANDA_BASE = {"practice": "https://api-fxpractice.oanda.com/v3", "live": "https://api-fxtrade.oanda.com/v3"}
MAGIC_BASE = 71_700_000          # 구간매매 주문 magic = 71700000 ~ 71799999 (주문 묶음마다 하나)
#   71700000~71749999 = KTR 거래, 71750000~71799999 = 고정 랏 분할  (웹 화면도 같은 규칙: kindOfMagic)
MAX_LEVELS = 30


class GridError(Exception):
    pass


class GridPlanInvalid(GridError):
    """직접 넣은 구간 수가 손절선 밖으로 나가는 등 - 미리보기에서는 N별 비교표와 함께 보여줌 (주문은 거절)"""
    def __init__(self, msg: str, data: dict):
        super().__init__(msg)
        self.data = data


# ── 장 시작 시각 ──
def _broker_now(now: datetime) -> datetime:
    return now.astimezone(NY).replace(tzinfo=None) + timedelta(hours=7)


def _from_broker(b: datetime) -> datetime:
    return (b - timedelta(hours=7)).replace(tzinfo=NY).astimezone(KST)


def session_open(sid: str, now: datetime) -> datetime:
    """지금 이전 가장 최근의 그 장 시작 (KST) - 브로커 날짜 월~금
    유로장은 런던 08:00 (미국·영국 서머타임이 어긋나는 주에도 트레이딩뷰와 같게 - services/market_time.py)"""
    if sid == "euro":
        from services.market_time import euro_open_before
        return euro_open_before(now).astimezone(KST)
    _, hh, mm = SESSIONS[sid]
    b = _broker_now(now)
    for i in range(8):
        day = (b - timedelta(days=i)).date()
        if day.weekday() >= 5:
            continue
        t = datetime(day.year, day.month, day.day, hh, mm)
        if t <= b:
            return _from_broker(t)
    raise GridError("장 시작 시각을 찾지 못했습니다.")


def current_session(now: datetime) -> str:
    """가장 최근에 시작한 장"""
    return max(SESSIONS, key=lambda s: session_open(s, now))


# ── 캔들 ──
async def _candles_mt5(account_id: int, symbol: str, tf: str, start: datetime, end: datetime) -> list[dict]:
    from services.worker_client import worker_get
    rows = await worker_get(account_id, "/rates", {
        "symbol": symbol, "timeframe": TIMEFRAMES[tf][0],
        "from_ts": start.astimezone(timezone.utc).isoformat(), "to_ts": end.astimezone(timezone.utc).isoformat()})
    return [{"t": int(r["time"]), "h": float(r["high"]), "l": float(r["low"]), "c": float(r.get("close") or 0) or None,
             "o": float(r.get("open") or 0) or None, "v": int(r.get("tick_volume") or 0)} for r in rows]


def _candles_oanda_sync(instrument: str, tf: str, start: datetime, end: datetime) -> list[dict]:
    import requests
    from services.settings_service import get_settings
    cfg = get_settings().get("oanda") or {}
    token = (cfg.get("token") or "").strip()
    if not token:
        raise GridError("OANDA API 토큰이 없습니다. 관리 화면 → 텔레그램 탭 아래 'OANDA'에서 넣으세요.")
    base = OANDA_BASE.get(cfg.get("env") or "practice", OANDA_BASE["practice"])
    try:
        r = requests.get(f"{base}/instruments/{instrument}/candles", timeout=10,
                         headers={"Authorization": f"Bearer {token}"},
                         params={"granularity": TIMEFRAMES[tf][0], "price": "M",
                                 "from": start.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
                                 "to": end.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")})
    except Exception as e:
        raise GridError(f"OANDA 연결 실패: {str(e).replace(token, '***')}")
    if r.status_code == 401:
        raise GridError("OANDA 토큰이 맞지 않습니다 (연습/실계좌 환경도 확인하세요).")
    if r.status_code != 200:
        raise GridError(f"OANDA 응답 {r.status_code}: {r.text[:200]}")
    out = []
    for c in r.json().get("candles", []):
        t = datetime.fromisoformat(c["time"].split(".")[0].replace("Z", "") + "+00:00")
        out.append({"t": int(t.timestamp()), "h": float(c["mid"]["h"]), "l": float(c["mid"]["l"]), "c": float(c["mid"]["c"]), "o": float(c["mid"]["o"])})
    return out


async def _candles(account_id: int, group: str, source: str, tf: str, start: datetime, end: datetime) -> list[dict]:
    if source == "oanda":
        inst = OANDA_NAMES.get(group)
        if not inst:
            raise GridError(f"OANDA 종목 이름을 모릅니다: {group}")
        candles = await asyncio.to_thread(_candles_oanda_sync, inst, tf, start, end)
    else:
        try:
            candles = await _candles_mt5(account_id, group, tf, start, end)
        except Exception as e:
            raise GridError(f"MT5 봉을 받지 못했습니다: {getattr(e, 'detail', e)}")
    return sorted(candles, key=lambda c: c["t"])


def _ktr_from(candles: list[dict], sid: str, opened: datetime, tf: str, source: str) -> dict:
    mins = TIMEFRAMES[tf][1]
    o = int(opened.timestamp())
    # 장 시작을 품은 봉 (없으면 그 뒤 첫 봉)
    idx = next((i for i in range(len(candles) - 1, -1, -1) if candles[i]["t"] <= o < candles[i]["t"] + mins * 60), None)
    if idx is None:
        idx = next((i for i, c in enumerate(candles) if c["t"] >= o), None)
    if idx is None:
        raise GridError(f"{SESSIONS[sid][0]} 시작({opened:%m/%d %H:%M}) 봉을 아직 찾지 못했습니다.")
    used = [candles[idx]]
    if sid == "asia":
        if idx == 0:
            raise GridError("아시아장 직전 봉을 찾지 못했습니다.")
        used.insert(0, candles[idx - 1])
    hi, lo = max(c["h"] for c in used), min(c["l"] for c in used)
    return {
        "ktr": hi - lo, "session": sid, "session_name": SESSIONS[sid][0], "open": opened.isoformat(),
        "tf": tf, "source": source, "high": hi, "low": lo,
        "candles": [{"time": datetime.fromtimestamp(c["t"], KST).isoformat(), "high": c["h"], "low": c["l"]} for c in used],
    }


# ── 하루 ATR: 그 시간봉으로 하루치(최소 14개) 봉의 True Range 평균 ──
#   KTR 보다 그 뒤 몇 시간의 변동성을 더 잘 맞힘 (2025-10 ~ 2026-11 나스닥 · 골드 5분봉,
#   이후 4시간 평균 봉 크기와 로그 상관 KTR 0.63~0.72 · 하루 ATR 0.74~0.81 · 둘 같이 0.78~0.85).
#   방향은 알려 주지 않음 - 손절 폭 · 랏 크기를 정하는 참고용. 기본은 KTR 그대로, /grid ... atr 일 때만 씀.
ATR_MIN_BARS = 14


def atr_bars(tf: str) -> int:
    return max(ATR_MIN_BARS, 1440 // TIMEFRAMES[tf][1])


def _atr_from(candles: list[dict], tf: str, end_ts: float) -> dict | None:
    """end_ts 전에 끝난 봉으로 하루 ATR. 봉이 ATR_MIN_BARS 개도 안 되면 None"""
    mins = TIMEFRAMES[tf][1]
    done = [c for c in candles if c["t"] + mins * 60 <= end_ts]
    use = done[-(atr_bars(tf) + 1):]
    if len(use) < ATR_MIN_BARS + 1:
        return None
    trs = []
    for p, c in zip(use, use[1:]):
        pc = p.get("c")
        trs.append(c["h"] - c["l"] if pc is None else max(c["h"], pc) - min(c["l"], pc))
    return {"atr": sum(trs) / len(trs), "bars": len(trs), "tf": tf}


async def compute_atr(account_id: int, group: str, broker_symbol: str, source: str, tf: str,
                      end: datetime | None = None) -> dict:
    """end(기본 지금) 직전까지의 하루 ATR - 주말을 넘어가도 되게 넉넉히 받음"""
    if tf not in TIMEFRAMES:
        raise GridError("시간봉은 2m, 5m, 10m, 1h, 2h 중 하나입니다.")
    end = end or datetime.now(KST)
    span = timedelta(minutes=TIMEFRAMES[tf][1]) * (atr_bars(tf) + 2)
    candles = await _candles(account_id, broker_symbol or group, source, tf, end - span - timedelta(days=3), end)
    r = _atr_from(candles, tf, end.timestamp())
    if r is None:
        raise GridError("ATR 을 구할 봉이 모자랍니다.")
    return r


def _window(opens: list[datetime], tf: str, now: datetime) -> tuple[datetime, datetime]:
    span = timedelta(minutes=TIMEFRAMES[tf][1])
    # 아시아장 직전 봉은 주말을 넘어갈 수 있어 넉넉히
    return min(opens) - timedelta(days=3) - span * 3, min(now, max(opens) + span * 3)


async def compute_ktr(account_id: int, group: str, broker_symbol: str, source: str, tf: str,
                      session: str | None = None, now: datetime | None = None) -> dict:
    if tf not in TIMEFRAMES:
        raise GridError("시간봉은 2m, 5m, 10m, 1h, 2h 중 하나입니다.")
    now = now or datetime.now(KST)
    sid = session if session in SESSIONS else current_session(now)
    opened = session_open(sid, now)
    start, end = _window([opened], tf, now)
    candles = await _candles(account_id, broker_symbol or group, source, tf, start, end)
    return _ktr_from(candles, sid, opened, tf, source)


# ── 주요 지표 발표 KTR: ⭐ 주요 지표(services/key_events.py) 발표 시각을 품은 봉의 고가 − 저가 ──
async def key_event_slots(now: datetime, past_hours: int = 24, ahead_hours: int = 24) -> list[dict]:
    """표에 넣을 주요 지표 발표 시각: 지난 24시간에 나온 것 최근 2개 + 다음 24시간 안 첫 예정 1개.
    같은 시각에 여러 지표가 나오면 한 줄로 (CPI + 근원 CPI 등)."""
    from sqlalchemy import select
    from db.models.economic_event import EconomicEvent
    from db.session import AsyncSessionLocal
    from services.key_events import is_key, words
    lo, hi = (now - timedelta(hours=past_hours)).astimezone(timezone.utc), (now + timedelta(hours=ahead_hours)).astimezone(timezone.utc)
    async with AsyncSessionLocal() as db:
        rows = (await db.execute(select(EconomicEvent.event_name, EconomicEvent.event_time)
                                 .where(EconomicEvent.event_time >= lo, EconomicEvent.event_time <= hi)
                                 .order_by(EconomicEvent.event_time))).all()
    slots: dict[int, dict] = {}
    for name, t in rows:
        name = (name or "").replace("[FF] ", "").strip()
        if not is_key(name):
            continue
        t = t if t.tzinfo else t.replace(tzinfo=timezone.utc)
        ts = int(t.timestamp()) // 60 * 60
        sl = slots.setdefault(ts, {"id": f"ev{ts}", "time": datetime.fromtimestamp(ts, KST).isoformat(), "names": [], "ts": ts})
        if name not in sl["names"]:
            sl["names"].append(name)
    low = [w for w in words()]
    for sl in slots.values():
        first = sl["names"][0]
        hit = next((w for w in low if w.lower() in first.lower()), first)   # 짧은 이름: 맞은 강조 단어 (CPI, FOMC …)
        sl["name"] = hit + (f" 외 {len(sl['names']) - 1}" if len(sl["names"]) > 1 else "")
        sl["pending"] = sl["ts"] > now.timestamp()
    ordered = sorted(slots.values(), key=lambda x: x["ts"])
    past = [x for x in ordered if not x["pending"]][-2:]
    ahead = [x for x in ordered if x["pending"]][:1]
    return past + ahead


def _ktr_event(candles: list[dict], ts: int, tf: str, now: datetime) -> dict:
    mins = TIMEFRAMES[tf][1]
    c = next((c for c in candles if c["t"] <= ts < c["t"] + mins * 60), None)
    if c is None:
        raise GridError("발표 봉을 아직 찾지 못했습니다.")
    return {"ktr": c["h"] - c["l"], "high": c["h"], "low": c["l"],
            "live": now.timestamp() < c["t"] + mins * 60}      # 봉이 아직 안 끝남 (값이 더 커질 수 있음)


async def ktr_table(account_id: int, group: str, source: str, now: datetime | None = None) -> dict:
    """장 3개 × 시간봉 5개 KTR 표 + ⭐ 주요 지표 발표 줄. 시간봉마다 봉을 한 번만 받아서 다 계산"""
    now = now or datetime.now(KST)
    opens = {sid: session_open(sid, now) for sid in SESSIONS}
    cells: dict = {sid: {} for sid in SESSIONS}
    errors: dict = {}
    try:
        events = await key_event_slots(now)
    except Exception as e:
        print(f"[grid] 주요 지표 불러오기 실패: {e}")
        events = []
    for ev in events:
        cells[ev["id"]] = {}
    ev_times = [datetime.fromtimestamp(ev["ts"], KST) for ev in events if not ev["pending"]]
    for tf in TIMEFRAMES:
        try:
            start, end = _window(list(opens.values()) + ev_times, tf, now)
            candles = await _candles(account_id, group, source, tf, start, end)
        except GridError as e:
            errors[tf] = str(e)
            if "토큰" in str(e) or "OANDA 연결" in str(e):
                break                                   # 토큰 문제면 나머지도 같음
            continue
        for sid, opened in opens.items():
            try:
                r = _ktr_from(candles, sid, opened, tf, source)
                cells[sid][tf] = {"ktr": r["ktr"], "high": r["high"], "low": r["low"]}
            except GridError as e:
                cells[sid][tf] = {"error": str(e)}
        a = _atr_from(candles, tf, max(opens.values()).timestamp())   # 지금 장 시작 직전 하루 ATR (참고용) - 같은 봉으로
        if a:
            cells.setdefault("atr", {})[tf] = {"ktr": a["atr"], "bars": a["bars"]}
        for ev in events:
            if ev["pending"]:
                continue
            try:
                cells[ev["id"]][tf] = _ktr_event(candles, ev["ts"], tf, now)
            except GridError as e:
                cells[ev["id"]][tf] = {"error": str(e)}
    return {
        "symbol": group, "source": source, "current": current_session(now),
        "sessions": [{"id": sid, "name": SESSIONS[sid][0], "open": opens[sid].isoformat()} for sid in SESSIONS],
        "events": [{k: ev[k] for k in ("id", "name", "names", "time", "pending")} for ev in events],
        "tfs": list(TIMEFRAMES), "cells": cells, "errors": errors, "atr_bars": {tf: atr_bars(tf) for tf in TIMEFRAMES},
    }


# ── 주문 계획 ──
def _floor_step(v: float, step: float) -> float:
    return round(math.floor(v / step + 1e-9) * step, 8)


def avg_options(*, lot: float, point_value: float, ktr: float, stop_mode: str, stop_ktr: float | None,
                budget: float | None, equity: float, margin_per_lot: float | None, margin_free: float | None,
                min_gap: float) -> tuple[list[dict], int | None]:
    """고정 랏 분할: 구간 수 N 마다 손절 거리·여유·손실·증거금 + 자동 N.
    자동 N = 마지막 구간과 손절선 사이가 min_gap KTR 이상이고, 다 체결돼도 여유 증거금 안인 가장 큰 N.
    손실 % 방식이면 손실은 N과 상관없이 예산 그대로 - N을 늘릴수록 손절선이 가까워짐."""
    rows = []
    for n in range(1, MAX_LEVELS + 1):
        s = budget / (lot * point_value * ktr * n) + (n - 1) / 2 if stop_mode == "pct" else stop_ktr
        gap = s - (n - 1)                                  # 마지막 구간 → 손절선 (KTR)
        loss = lot * point_value * ktr * (n * s - n * (n - 1) / 2)
        margin = margin_per_lot * lot * n if margin_per_lot else None
        rows.append({"n": n, "stop_ktr": s, "gap": gap, "total_lot": round(lot * n, 8), "total_loss": loss,
                     "loss_pct": loss / equity * 100 if equity else None, "margin": margin,
                     "ok": gap > 1e-9, "gap_ok": gap >= min_gap - 1e-9,
                     "margin_ok": margin is None or margin_free is None or margin <= margin_free})
        if gap <= 1e-9:
            break                                          # 여기부터는 손절선 밖 - 한 줄만 보여주고 끝
    auto = max((r["n"] for r in rows if r["ok"] and r["gap_ok"] and r["margin_ok"]), default=None)
    return rows, auto


def build_plan(*, mode: str, side: str, entry: float, ktr: float, n: int | None, point_value: float,
               margin_per_lot: float | None, equity: float, digits: int,
               vol_min: float, vol_step: float, vol_max: float,
               risk_pct: float | None = None, method: str = "equal",
               lot: float | None = None, stop_mode: str = "ktr", stop_ktr: float | None = None,
               n_auto: bool = False, min_gap: float = 1.0, margin_free: float | None = None,
               stop_gap: float = 1.0, stop_price: float | None = None) -> dict:
    """구간별 가격·랏·손절 손실. point_value = 1랏이 가격 1만큼 움직일 때 손익(계좌 통화)
    KTR 거래 손절 = 마지막 구간에서 stop_gap KTR 더 간 곳 (첫 진입에서 (n-1+stop_gap) KTR)
    stop_mode="price" 면 손절가(주요 고점·저점·매물대)를 직접 받고 구간 수를 자동으로 정함
      KTR 거래: 마지막 구간과 손절가 사이가 stop_gap KTR 이상인 가장 큰 N (증거금 안)
      고정 랏 분할: 손절 KTR 배수 = 손절가까지 거리 / KTR 로 바꿔서 avg_options
    고정 랏 분할는 n_auto 면 구간 수를 자동으로 정함 (avg_options)"""
    side = "buy" if side.lower().startswith("b") else "sell"
    sgn = -1 if side == "buy" else 1                     # 다음 구간 방향 (매수는 아래로)
    if not (ktr > 0):
        raise GridError("KTR 값이 0 입니다.")
    if stop_mode == "price":
        if not (stop_price and stop_price > 0):
            raise GridError("손절가를 넣으세요.")
        d_price = (entry - stop_price) if side == "buy" else (stop_price - entry)
        if d_price <= 0:
            raise GridError(f"손절가({stop_price:,.{digits}f})가 {'지금 가격 위' if side == 'buy' else '지금 가격 아래'}입니다. "
                            f"{'매수는 아래' if side == 'buy' else '매도는 위'}에 넣으세요.")
        stop_ktr = d_price / ktr
    n_auto = bool(n_auto and (mode == "avg" or stop_mode == "price"))
    if not n_auto and not (n and 1 <= n <= MAX_LEVELS):
        raise GridError(f"구간 수는 1~{MAX_LEVELS} 입니다.")
    if point_value <= 0:
        raise GridError("이 종목의 1랏 손익을 계산하지 못했습니다.")
    warns: list[str] = []
    extra: dict = {}

    if mode == "ktr":
        if not (risk_pct and risk_pct > 0):
            raise GridError("손실 %를 넣으세요.")
        if not (stop_gap and 0 < stop_gap <= 10):
            raise GridError("손절 여유(마지막 구간 뒤 KTR)는 0보다 크고 10 이하여야 합니다.")
        budget = equity * risk_pct / 100
        extra = {"stop_gap": stop_gap}

        def ktr_lots(k: int, sd: float) -> tuple[list[float], bool]:
            raw, left = [], budget
            for i in range(k):
                dist = sd - i * ktr
                alloc = budget / k if method == "equal" else (left if i == k - 1 else left / 2)
                left -= alloc
                raw.append(alloc / (dist * point_value))
            out, bumped = [], False
            for v in raw:
                lv = min(_floor_step(v, vol_step), vol_max)
                if lv < vol_min:
                    lv, bumped = vol_min, True
                out.append(lv)
            return out, bumped

        if stop_mode == "price":                  # 손절가 고정 → 구간 수별 비교 + 자동 N
            stop_dist = stop_ktr * ktr
            opts = []
            for k in range(1, MAX_LEVELS + 1):
                gap = stop_ktr - (k - 1)
                if gap <= 1e-9:
                    opts.append({"n": k, "stop_ktr": stop_ktr, "gap": gap, "ok": False, "gap_ok": False, "margin_ok": False,
                                 "total_lot": None, "total_loss": None, "loss_pct": None, "margin": None})
                    break
                ls, _ = ktr_lots(k, stop_dist)
                tl = sum(ls)
                loss = sum(lv * (stop_dist - i * ktr) * point_value for i, lv in enumerate(ls))
                margin = margin_per_lot * tl if margin_per_lot else None
                opts.append({"n": k, "stop_ktr": stop_ktr, "gap": gap, "ok": True, "gap_ok": gap >= stop_gap - 1e-9,
                             "margin_ok": margin is None or margin_free is None or margin <= margin_free,
                             "total_lot": round(tl, 8), "total_loss": loss, "loss_pct": loss / equity * 100 if equity else None,
                             "margin": margin})
            auto = max((r["n"] for r in opts if r["ok"] and r["gap_ok"] and r["margin_ok"]), default=None)
            gap_max = max((r["n"] for r in opts if r["ok"] and r["gap_ok"]), default=None)
            info = {"options": opts, "n_auto": auto, "min_gap": stop_gap, "n_is_auto": n_auto, "stop_price": stop_price}
            extra.update(info)
            if n_auto:
                if auto is None:
                    raise GridPlanInvalid(
                        f"손절가까지 {stop_ktr:.2f} KTR 이라 1구간만 넣어도 손절 여유({stop_gap:g} KTR)가 안 됩니다. 손절가를 더 멀리 하거나 여유를 줄이세요."
                        if gap_max is None else "여유 증거금으로는 1구간도 넣을 수 없습니다. 손실 %를 줄이세요.", info)
                n = auto
                if gap_max and gap_max > auto:
                    warns.append(f"증거금 때문에 {auto}구간으로 줄였습니다 (손절 여유만 보면 {gap_max}구간까지 됨).")
            else:
                row = opts[n - 1] if n <= len(opts) else None
                if row is None or not row["ok"]:
                    raise GridPlanInvalid(f"{n}구간이면 마지막 구간({n - 1} KTR)이 손절가({stop_ktr:.2f} KTR)보다 멉니다. "
                                          + (f"{gap_max}구간까지 됩니다 (손절 여유 {stop_gap:g} KTR)." if gap_max else "구간 수를 줄이세요."), info)
                if not row["gap_ok"]:
                    warns.append(f"마지막 구간이 손절가에서 {row['gap']:.2f} KTR 밖에 안 떨어져 있습니다" + (f" (자동이면 {auto}구간)." if auto else "."))
        else:
            stop_dist = (n - 1 + stop_gap) * ktr
        lots, bumped = ktr_lots(n, stop_dist)
        if bumped:
            warns.append(f"손실 %에 비해 랏이 작아 최소 랏({vol_min:g})으로 올린 구간이 있습니다 - 실제 손실이 조금 큽니다.")
    elif mode == "avg":
        if not (lot and lot > 0):
            raise GridError("구간마다 넣을 랏을 넣으세요.")
        lv = min(max(_floor_step(lot, vol_step), vol_min), vol_max)
        if abs(lv - lot) > 1e-9:
            warns.append(f"랏을 브로커 단위에 맞춰 {lv:g}로 고쳤습니다.")
        budget = None
        price_mode = stop_mode == "price"
        if price_mode:
            stop_mode = "ktr"                     # 손절가까지 거리를 KTR 배수로 바꿔 같은 계산
        if stop_mode == "pct":
            if not (risk_pct and risk_pct > 0):
                raise GridError("손실 %를 넣으세요.")
            budget = equity * risk_pct / 100
        elif not (stop_ktr and stop_ktr > 0):
            raise GridError("손절 거리(KTR 배수)를 넣으세요.")
        opts, auto = avg_options(lot=lv, point_value=point_value, ktr=ktr, stop_mode=stop_mode, stop_ktr=stop_ktr,
                                 budget=budget, equity=equity, margin_per_lot=margin_per_lot, margin_free=margin_free,
                                 min_gap=min_gap)
        gap_max = max((r["n"] for r in opts if r["ok"] and r["gap_ok"]), default=None)
        info = {"options": opts, "n_auto": auto, "min_gap": min_gap, "n_is_auto": n_auto}
        if price_mode:
            info["stop_price"] = stop_price
        what = (f"손실 {risk_pct:g}%" if stop_mode == "pct" else
                f"손절가({stop_ktr:.2f} KTR)" if price_mode else f"손절 {stop_ktr:g} KTR")
        if n_auto:
            if auto is None:
                if gap_max is None:
                    raise GridPlanInvalid(
                        f"{what}로는 1구간만 넣어도 손절선이 {min_gap:g} KTR 보다 가깝습니다. "
                        + ("손실 %를 늘리거나 랏을 줄이세요." if stop_mode == "pct" else f"손절을 {min_gap:g} KTR 이상으로 하세요."), info)
                raise GridPlanInvalid("여유 증거금으로는 1구간도 넣을 수 없습니다. 랏을 줄이세요.", info)
            n = auto
            if gap_max and gap_max > auto:
                warns.append(f"증거금 때문에 {auto}구간으로 줄였습니다 (손절 여유만 보면 {gap_max}구간까지 됨).")
            elif auto == MAX_LEVELS:
                warns.append(f"구간 수는 최대 {MAX_LEVELS} 입니다.")
        else:
            row = opts[n - 1] if n <= len(opts) else None
            if row is None or not row["ok"]:
                s_n = budget / (lv * point_value * ktr * n) + (n - 1) / 2 if stop_mode == "pct" else stop_ktr
                raise GridPlanInvalid(
                    f"{n}구간이면 손절선({s_n:.2f} KTR)이 마지막 구간({n - 1} KTR)보다 안쪽입니다. "
                    + (f"{what}로는 {gap_max}구간까지 됩니다 (손절 여유 {min_gap:g} KTR)." if gap_max else "구간 수를 줄이세요."), info)
            if not row["gap_ok"]:
                warns.append(f"마지막 구간이 손절선에서 {row['gap']:.2f} KTR 밖에 안 떨어져 있습니다"
                             + (f" (자동이면 {auto}구간)." if auto else "."))
        s = opts[n - 1]["stop_ktr"]
        stop_dist = s * ktr
        lots = [lv] * n
        extra = info
    else:
        raise GridError("거래 방식이 잘못됐습니다.")

    prices = [entry + sgn * ktr * i for i in range(n)]

    sl = stop_price if stop_mode == "price" or extra.get("stop_price") else entry + sgn * stop_dist
    levels, cum_lot, cum_px, cum_loss = [], 0.0, 0.0, 0.0
    d = -sgn                                             # 이익 방향 (매수 +1, 매도 -1)

    def group_pnl(px: float, k: int) -> float:
        """1~k번까지 체결된 묶음 전체를 px 에서 닫을 때 손익"""
        return sum(lots[j] * d * (px - prices[j]) * point_value for j in range(k))

    for i, (p, lv) in enumerate(zip(prices, lots)):
        loss = lv * abs(sl - p) * point_value
        cum_lot += lv
        cum_px += lv * p
        cum_loss += loss
        avg = cum_px / cum_lot
        levels.append({
            "no": i + 1, "price": round(p, digits), "lot": lv, "dist_ktr": round(abs(sl - p) / ktr, 3),
            "loss": loss, "cum_lot": round(cum_lot, 8), "avg": round(avg, digits), "cum_loss": cum_loss,
            "margin": margin_per_lot * cum_lot if margin_per_lot else None,
            # 여기까지 체결된 뒤 되돌림 - 묶음 전체 기준 (포지션 하나의 '1KTR 수익'은 앞 포지션 손실을 빼먹어 뜻이 없음)
            "to_avg_ktr": abs(p - avg) / ktr,                       # 본전(평단)까지 몇 KTR 되돌려야 하나
            "to_avg_pts": abs(p - avg),                             # 같은 거리를 가격(포인트)으로
            "rebound_1ktr": group_pnl(p + d * ktr, i + 1),         # 1 KTR 되돌리면 묶음 손익
            "at_entry": group_pnl(prices[0], i + 1),                # 첫 진입가까지 돌아오면 묶음 손익
        })
    total_lot = cum_lot
    out = {
        "mode": mode, "side": side, "entry": round(entry, digits), "ktr": ktr, "n": n,
        "sl": round(sl, digits), "stop_dist": stop_dist, "stop_ktr": stop_dist / ktr,
        "levels": levels, "total_lot": round(total_lot, 8), "total_loss": cum_loss,
        "total_loss_pct": cum_loss / equity * 100 if equity else None,
        "margin_total": margin_per_lot * total_lot if margin_per_lot else None,
        "point_value": point_value, "equity": equity, "warnings": warns,
    }
    if mode == "ktr":
        out["budget"] = equity * risk_pct / 100
    out.update(extra)
    return out


def new_magic(mode: str = "ktr") -> int:
    return MAGIC_BASE + (50_000 if mode == "avg" else 0) + random.randint(0, 49_999)


def kind_of(magic) -> str | None:
    """구간매매 주문이면 'ktr' / 'avg', 아니면 None (직접 거래)"""
    try:
        m = int(magic or 0)
    except (TypeError, ValueError):
        return None
    if not (MAGIC_BASE <= m < MAGIC_BASE + 100_000):
        return None
    return "avg" if m >= MAGIC_BASE + 50_000 else "ktr"


# ── 계좌 워커와 함께 (웹 API·텔레그램이 같이 씀) ─────────────────────────
MODE_KR = {"ktr": "KTR 거래", "avg": "고정 랏 분할"}


class GridLocked(GridError):
    pass


def _detail(e: Exception) -> str:
    d = getattr(e, "detail", None)
    if isinstance(d, str) and d.startswith("{"):
        try:
            import json
            d = json.loads(d).get("detail") or d
        except Exception:
            pass
    return str(d or e)


def _f(v) -> float | None:
    if v in (None, ""):
        return None
    try:
        return float(v)
    except (TypeError, ValueError):
        raise GridError(f"숫자가 아닙니다: {v}")


def ktr_stop_gap() -> float:
    """KTR 거래 기본 손절 여유: 마지막 구간에서 몇 KTR 더 가면 손절 (관리 화면 설정, 기본 1)"""
    try:
        from services.settings_service import get_settings
        return float((get_settings().get("grid") or {}).get("ktr_stop_gap") or 1.0)
    except Exception:
        return 1.0


def min_gap() -> float:
    """고정 랏 분할 자동 구간 수: 마지막 구간과 손절선 사이 최소 여유 (KTR, 관리 화면 설정)"""
    try:
        from services.settings_service import get_settings
        return float((get_settings().get("grid") or {}).get("min_gap_ktr") or 1.0)
    except Exception:
        return 1.0


# ── 🧱 120이평 구간 (지킬님 3분 장기이평 · 백테스트 그대로) ──────────────
#   첫 진입 시장가 + step 마다 리밋, 모두 n 개 · 손절 = 첫 진입에서 (n - 0.5) × step · 구간마다 같은 랏 (기본 최소 랏)
#   익절: 1개만 체결 = 첫 진입 +1칸 (TP) · 2개 이상 체결 = 전부 첫 진입가 (리밋 주문 TP 는 처음부터 첫 진입가,
#         첫 포지션 TP 는 2번째가 체결되면 워커가 첫 진입가로 바꿈 - trade_lock_worker.py _ma120_loop) · 다 닫히면 남은 리밋 취소
#   설정: settings "ma120_grid" = {"gold": {"step": 10, "n": 6, "lot": null}, "nasdaq": {...}} (lot null = 최소 랏)
MA120_DEFAULT = {"gold": {"step": 10.0, "n": 6, "lot": None}, "nasdaq": {"step": 100.0, "n": 5, "lot": None}}
MA120_COMMENT = "MA120"


def ma120_cfg(group: str) -> dict | None:
    from services.settings_service import get_settings
    base = MA120_DEFAULT.get(group)
    if base is None:
        return None
    mine = ((get_settings().get("ma120_grid") or {}).get(group) or {})
    return {**base, **{k: v for k, v in mine.items() if k in base}}


def ma120_save(group: str, patch: dict) -> dict:
    from services.settings_service import get_settings, update_settings
    allc = dict(get_settings().get("ma120_grid") or {})
    cur = dict(allc.get(group) or {})
    for k in ("step", "n", "lot"):
        if k in patch:
            cur[k] = patch[k]
    allc[group] = cur
    update_settings({"ma120_grid": allc})
    return ma120_cfg(group)


def _ma120_body(body: dict) -> dict:
    """preset=ma120 → 고정 랏 분할 몸통 (간격 = ktr 자리, 손절 = (n - 0.5) 칸)"""
    from services import symbols
    gi = symbols.group_of(str(body.get("symbol") or "")) or symbols.group_by_key(str(body.get("symbol") or ""))
    c = ma120_cfg(gi["key"]) if gi else None
    if c is None:
        raise GridError("120이평 구간은 골드 · 나스닥만 됩니다.")
    step = _f(body.get("step")) or float(c["step"])
    n = int(_f(body.get("n")) or c["n"])
    if not (step > 0 and 1 <= n <= MAX_LEVELS):
        raise GridError("간격 · 구간 수가 잘못됐습니다.")
    return {**body, "mode": "avg", "ktr": step, "n": n, "n_auto": False, "stop_mode": "ktr", "stop_ktr": n - 0.5,
            "lot": _f(body.get("lot")) or (float(c["lot"]) if c.get("lot") else None), "preset": "ma120"}


async def make_plan(account_id: int, body: dict) -> dict:
    """body: symbol, side, mode(ktr|avg), ktr, n, risk_pct, method, lot, stop_mode, stop_ktr, stop_gap - 지금 시세 기준 계획
    preset="ma120" (+ step · n · lot · ma) 이면 🧱 120이평 구간 (_ma120_body)"""
    from services.worker_client import worker_get
    preset = body.get("preset") == "ma120"
    if preset:
        body = _ma120_body(body)
    symbol = str(body.get("symbol") or "")
    side = "buy" if str(body.get("side", "buy")).lower().startswith("b") else "sell"
    ktr, n = _f(body.get("ktr")), int(_f(body.get("n")) or 0)
    mode = str(body.get("mode") or "ktr")
    n_auto = (mode == "avg" or body.get("stop_mode") == "price") and (bool(body.get("n_auto")) or not n)   # 고정 랏 분할·손절가는 구간 수를 비우면 자동
    if not symbol or not ktr:
        raise GridError("종목과 KTR 값을 넣으세요.")
    try:
        # 지금 시세 → 그 가격의 1랏 증거금, 1랏이 가격 1만큼 움직일 때 손익 (MT5 계산)
        probe = await worker_get(account_id, "/calc", {"symbol": symbol, "side": side, "volume": 1, "price_open": 1})
        entry = probe["ask"] if side == "buy" else probe["bid"]
        if not entry:
            raise GridError("지금 시세를 받지 못했습니다 (장이 닫혔을 수 있습니다).")
        sgn = 1 if side == "buy" else -1
        c = await worker_get(account_id, "/calc", {"symbol": symbol, "side": side, "volume": 1,
                                                   "price_open": entry, "price_close": entry + sgn})
    except GridError:
        raise
    except Exception as e:
        raise GridError(_detail(e))
    equity = float(c.get("equity") or c.get("balance") or 0)
    if preset and not body.get("lot"):
        body["lot"] = float(c.get("volume_min") or 0.01)       # 기본 = 최소 랏
    plan = build_plan(
        n_auto=n_auto, min_gap=0.5 if preset else min_gap(), margin_free=c.get("margin_free"),
        stop_gap=_f(body.get("stop_gap")) or ktr_stop_gap(), stop_price=_f(body.get("stop_price")),
        mode=mode, side=side, entry=entry, ktr=ktr, n=n, point_value=abs(float(c.get("profit") or 0)),
        margin_per_lot=c.get("margin"), equity=equity, digits=int(c.get("digits") or 2),
        vol_min=float(c.get("volume_min") or 0.01), vol_step=float(c.get("volume_step") or 0.01),
        vol_max=float(c.get("volume_max") or 100), risk_pct=_f(body.get("risk_pct")),
        method=str(body.get("method") or "equal"), lot=_f(body.get("lot")),
        stop_mode=str(body.get("stop_mode") or "ktr"), stop_ktr=_f(body.get("stop_ktr")))
    plan.update(symbol=c["symbol"], digits=c.get("digits"), margin_free=c.get("margin_free"),
                currency=c.get("currency"), bid=c.get("bid"), ask=c.get("ask"), method=str(body.get("method") or "equal"))
    if plan.get("margin_total") and c.get("margin_free") is not None and plan["margin_total"] > c["margin_free"]:
        plan["warnings"].append("다 체결되면 필요한 증거금이 지금 여유 증거금보다 큽니다.")
    if preset:
        d = -1 if side == "buy" else 1                    # 다음 구간 방향 (반대가 이익)
        e0, step = plan["entry"], plan["ktr"]
        pv = plan["point_value"]
        lv = plan["levels"]
        # 몇 개 체결 뒤 익절이면 얼마 - 1개 = +1칸 · k개 = 전부 첫 진입가
        tps = [{"k": 1, "pnl": lv[0]["lot"] * step * pv}] + [{"k": k, "pnl": sum(lv[j]["lot"] * step * j * pv for j in range(k))} for k in range(2, len(lv) + 1)]
        plan.update(preset="ma120", tp_first=round(e0 - d * step, plan.get("digits") or 2), tp_rest=e0, tps=tps)
        try:
            ma = _f(body.get("ma"))
            if ma:
                plan["ma"] = ma
                plan["ma_gap"] = abs(e0 - ma)
                if abs(e0 - ma) > step * 0.5:
                    plan["warnings"].append(f"지금 가격이 120이평({ma:,.2f})에서 {abs(e0 - ma):,.2f} 떨어져 있어요 (반 칸 넘음) - 백테스트의 첫 진입 자리와 달라요.")
        except GridError:
            pass
    return plan


async def execute(db, acc, body: dict, via: str = "웹") -> dict:
    """거래 잠금 확인 → 지금 시세로 다시 계산 → 주문 → 텔레그램 알림"""
    from services.worker_client import worker_post
    if acc.lock_enabled:
        from services import trade_lock_service as lock_svc
        st = await lock_svc.get_lock_state(db, acc.id)
        if st.get("locked"):
            raise GridLocked("거래가 잠겨 있습니다. 잠금을 먼저 풀고 다시 하세요.")
    plan = await make_plan(acc.id, body)
    ma120 = plan.get("preset") == "ma120"
    try:
        res = await worker_post(acc.id, "/grid/place", {
            "symbol": plan["symbol"], "side": plan["side"], "ktr": plan["ktr"], "stop_dist": plan["stop_dist"],
            "sl": plan.get("stop_price"),         # 손절가를 직접 넣었으면 시세가 조금 움직여도 그 가격 그대로
            "lots": [lv["lot"] for lv in plan["levels"]], "magic": new_magic(plan["mode"]),
            "comment": MA120_COMMENT if ma120 else ("KTR" if plan["mode"] == "ktr" else "AVG"),
            **({"tp_first": plan["ktr"], "tp_rest_first": True} if ma120 else {})})
    except Exception as e:
        raise GridError(_detail(e))
    try:
        from services.fcm_service import get_fcm_service
        get_fcm_service().send(f"🧱 구간매매 시작 ({'120이평 구간' if ma120 else MODE_KR.get(plan['mode'], plan['mode'])} · {via})",
                               "\n".join(result_lines(acc.account_number, plan, res)), '{"type":"grid"}')
    except Exception as e:
        print(f"[grid] 알림 실패: {e}")
    return {"plan": plan, "result": res}


def result_lines(account_number, plan: dict, res: dict) -> list[str]:
    d = res.get("digits") or plan.get("digits") or 2
    ma120 = plan.get("preset") == "ma120"
    lines = [f"계좌 {account_number} · {res['symbol']} {res['side'].upper()} · "
             + (f"120이평 구간 {plan['ktr']:g}pt 간격 × {plan['n']}개" if ma120 else f"KTR {plan['ktr']:.{d}f} × {plan['n']}구간"),
             f"진입 {res['fill']:.{d}f} · 손절 {res['sl']:.{d}f} · 총 {plan['total_lot']:g}lot"
             + (f" · 익절 1개면 {res.get('tp_first', 0):.{d}f} · 여러 개면 {res['fill']:.{d}f} 에 전부" if ma120 and res.get("tp_first") else ""),
             f"다 체결되고 손절이면 {-plan['total_loss']:,.2f}"
             + (f" ({-plan['total_loss_pct']:.1f}%)" if plan.get("total_loss_pct") is not None else "")]
    if res.get("failed"):
        lines.append(f"⚠ 리밋 {len(res['failed'])}개 실패: " + ", ".join(f"{x['no']}번 {x['error']}" for x in res["failed"][:3]))
    return lines


async def grids(account_id: int) -> list[dict]:
    from services.worker_client import worker_get
    try:
        return await worker_get(account_id, "/grid/list")
    except Exception as e:
        raise GridError(_detail(e))


async def close(account_id: int, magic: int, pending_only: bool) -> dict:
    from services.worker_client import worker_post
    try:
        return await worker_post(account_id, "/grid/close", {"magic": magic, "pending_only": pending_only})
    except Exception as e:
        raise GridError(_detail(e))


async def detail(db, account_id: int, magic: int) -> dict:
    """구간매매 묶음 상세: 구간마다 체결(보유)·대기·청산 상태, 손절가, 평단, 손절·다음 구간에서의 손익"""
    from statistics import median
    from sqlalchemy import select
    from db.models.trade import Trade
    from services.worker_client import worker_get
    kind = kind_of(magic)
    if not kind:
        raise GridError("구간매매 주문 번호가 아닙니다.")
    try:
        live = await worker_get(account_id, "/grid/detail", {"magic": magic})
    except Exception:
        live = {"symbol": None, "positions": [], "orders": []}
    closed = (await db.execute(select(Trade).where(Trade.account_id == account_id, Trade.magic == magic)
                               .order_by(Trade.open_time))).scalars().all()
    open_tickets = {p["ticket"] for p in live["positions"]}
    symbol = live.get("symbol") or (closed[0].symbol if closed else None)
    if not symbol:
        raise GridError("이 구간매매의 포지션·주문·기록을 찾지 못했습니다.")
    if live["positions"]:
        side = "buy" if live["positions"][0]["type"] == 0 else "sell"
    elif live["orders"]:
        side = "buy" if live["orders"][0]["type"] in (2, 4) else "sell"
    else:
        side = "buy" if (closed[0].position or "BUY").upper() == "BUY" else "sell"
    sgn = 1 if side == "buy" else -1

    pv = None                                     # 1랏이 가격 1만큼 움직일 때 손익
    try:
        price = live.get("bid") or (live["positions"][0]["price_current"] if live["positions"] else None)
        if price:
            c = await worker_get(account_id, "/calc", {"symbol": symbol, "side": side, "volume": 1,
                                                       "price_open": price, "price_close": price + sgn})
            pv = abs(float(c.get("profit") or 0)) or None
    except Exception:
        pass

    def no_of(comment):
        try:
            return int(str(comment or "").rsplit(" ", 1)[-1])
        except ValueError:
            return None

    levels = []
    for t in closed:
        if t.ticket in open_tickets:
            continue
        levels.append({"status": "closed" if t.close_time else "open", "price": t.price_open, "lot": t.volume,
                       "profit": (t.profit or 0) + (t.commission or 0) if t.close_time else None,
                       "price_close": t.price_close, "time": t.open_time.isoformat() if t.open_time else None,
                       "close_time": t.close_time.isoformat() if t.close_time else None, "no": None})
    for p in live["positions"]:
        levels.append({"status": "open", "price": p["price_open"], "lot": p["volume"], "profit": p["profit"] + (p.get("swap") or 0),
                       "price_current": p["price_current"], "ticket": p["ticket"], "no": no_of(p.get("comment"))})
    for o in live["orders"]:
        levels.append({"status": "pending", "price": o["price"], "lot": o["volume"], "profit": None,
                       "ticket": o["ticket"], "no": no_of(o.get("comment"))})
    levels = [lv for lv in levels if not (lv["status"] == "open" and "ticket" not in lv)]   # DB 기록만 있고 MT5엔 없는 '보유'는 뺌
    levels.sort(key=lambda x: (-sgn * x["price"], x["status"] != "closed"))   # 매수는 위(첫 진입)에서 아래로

    prices = sorted({round(lv["price"], 6) for lv in levels})
    gaps = [b - a for a, b in zip(prices, prices[1:]) if b - a > 0]
    ktr = median(gaps) if gaps else None
    # 청산된 기록엔 구간 번호(주석)가 없으니, 번호를 아는 구간에서 KTR 간격으로 셈
    anchor = next((lv for lv in levels if lv["no"]), None)
    for i, lv in enumerate(levels, 1):
        if not lv["no"]:
            lv["no"] = max(1, anchor["no"] + round(sgn * (anchor["price"] - lv["price"]) / ktr)) if (anchor and ktr) else i
    sl = next((x.get("sl") for x in live["positions"] + live["orders"] if x.get("sl")), None)
    opn = [lv for lv in levels if lv["status"] == "open"]
    pend = [lv for lv in levels if lv["status"] == "pending"]
    lots = sum(lv["lot"] for lv in opn)
    avg = sum(lv["price"] * lv["lot"] for lv in opn) / lots if lots else None
    all_lots = lots + sum(lv["lot"] for lv in pend)
    avg_all = (sum(lv["price"] * lv["lot"] for lv in opn + pend) / all_lots) if all_lots else None

    def pnl_at(px, rows):
        return sum(sgn * (px - lv["price"]) * lv["lot"] * pv for lv in rows) if (pv and px is not None) else None

    nxt = max(pend, key=lambda x: sgn * x["price"]) if pend else None     # 다음에 체결될 대기 주문
    return {
        "magic": magic, "kind": kind, "kind_name": MODE_KR[kind], "symbol": symbol, "side": side,
        "digits": live.get("digits"), "ktr": ktr, "sl": sl, "levels": levels,
        "count": {"open": len(opn), "pending": len(pend), "closed": len([lv for lv in levels if lv["status"] == "closed"]), "all": len(levels)},
        "lots": lots, "avg": avg, "avg_all": avg_all, "all_lots": all_lots,
        "profit_open": sum(lv["profit"] or 0 for lv in opn),
        "profit_closed": sum(lv["profit"] or 0 for lv in levels if lv["status"] == "closed"),
        "at_sl_now": pnl_at(sl, opn) if sl else None, "at_sl_all": pnl_at(sl, opn + pend) if sl else None,
        "next_price": nxt["price"] if nxt else None, "at_next": pnl_at(nxt["price"], opn) if nxt else None,
        "price_now": (live.get("bid") if side == "buy" else live.get("ask")),
        "to_avg_ktr": (abs((live.get("bid") if side == "buy" else live.get("ask")) - avg) / ktr
                       if (avg and ktr and live.get("bid")) else None),
        "to_avg_pts": (abs((live.get("bid") if side == "buy" else live.get("ask")) - avg)
                       if (avg and live.get("bid")) else None),
        "started": min((lv.get("time") for lv in levels if lv.get("time")), default=None),
    }
