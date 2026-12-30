"""매물대 - 1시간봉 박스 · 거래가 몰렸던 가격대 표시 · 도착 알림 (텔레그램 /매물대)

박스 (트레이딩뷰에서 1시간봉에 치는 박스와 같은 모양)
  - 최근 N거래일(기본 20) 1시간봉에서, 가격이 BOX_K × 1시간 ATR 폭 안에 BOX_MIN_H 시간 넘게 머문 구간의 고가~저가
  - 앞에서부터 겹치지 않게 찾고, 가격대가 반 넘게 겹치는 박스는 하나로 합침
  - 박스 안에서 거래량이 가장 많이 몰린 가격 = 중심
거래량 봉우리
  - 같은 기간 5분봉(30일 넘으면 10분봉) 틱 거래량을 가격 칸(나스닥 20pt · 골드 $2)에 쌓은 뒤 상위 30% 안의 봉우리 큰 순서로 최대 4개
1시간 120이평 · 1시간 ATR(14)
도착 알림 (기본 켜짐 · 🔕 조용) - 박스와 120이평만
  - 가격이 박스(위아래 0.3 ATR 여유) 안으로 들어오면, 위에서 왔으면 지지 · 아래에서 왔으면 저항. 120이평은 0.3 ATR 안
  - 같은 자리는 2시간에 한 번
익절 자리 알림 (기본 켜짐 · 🔔 중요) - 이익 중인 포지션이 있을 때 그 이익 방향의 매물대에 닿으면
  (매물대 = 박스 · 횡보 끝 · AM · BOB · 주요 가격선(전일 · 저번주 고저 · 오늘 시가 · 지금 장 시가박스 상단 · 하단) · 120이평)
  - 매수 이익 중 + 저항 도착, 매도 이익 중 + 지지 도착 → '💰 익절 자리 도착' (계좌 · 개수 · 랏 · 지금 이익)
  - 이익을 본절까지 다 돌려주는 일(익절 못 하고 본절 청산)을 막으려는 것. /매물대 익절알림 끄기 · 켜기
근거 (2025-10 ~ 2026-11 나스닥 · 골드)
  - 매물대 혼자서는 반등 · 뚫림이 반반 (방향을 알려 주지 않음). 골드는 추세 쪽일 때만 조금 차이
  - 거래 기록으로 봐도 매물대 · 이평 근처 진입이 어중간한 중간 진입보다 결과가 좋았음
  - '돈이 몰린 2시간봉' (사람이 많이 물린 봉) 도 봤음 (2026-12-18 · 1분봉 8/26~12/18):
    거래량이 없어 1분봉 폭 합(활동량) 상위 10% 2시간봉의 몸통 · 고저를 매물대로 잡고, 12시간 뒤 다시 왔을 때
    1칸 반응 vs 반대로 1칸 뚫림 → 골드 80% · 나스닥 66% (몸통). 같은 폭 아무 가격 74% · 69%,
    아무 2시간봉 71% · 69% 와 비슷 → 지나간 가격대는 아무 가격보다 6~11%p 잘 반응하지만 '돈 몰린 봉'이 더 낫지는 않아서 안 넣음
진입 위치 알림 (기본 켜짐) - 진입 알림에 '이 자리가 매물대의 어디인지 · 매물대 너머 손절이면 ATR 몇 배 · 얼마' 를 붙임
  - 매수: 매물대 아래 1/3 = 좋은 자리 · 중간 · 위쪽 1/3 = 불리 (매도는 반대) · 매물대 밖이면 가장 가까운 매물대까지
  - 손절 거리가 자동 손절(ATR × 배수)보다 멀면 '자동 손절이 매물대 안쪽에 걸려 먼저 털릴 수 있음'
  - /매물대 진입알림 끄기 · 켜기
명령: /매물대 · /매물대 골드 · /매물대 골드 60일 · /매물대 기간 30 · /매물대 알림 끄기 · 켜기
저장: data/zones.json {"alert", "groups", "days", "sent": {key: epoch}, "near": {group: [key...]}}
"""
from __future__ import annotations

import asyncio
import html
import json
import os
import time
from datetime import datetime, timedelta
from zoneinfo import ZoneInfo

KST = ZoneInfo("Asia/Seoul")
BIN = {"nasdaq": 20.0, "gold": 2.0, "oil": 0.1, "btc": 200.0}
DAYS = 20                    # 기본 기간 (거래일)
BOX_K, BOX_MIN_H = 2.0, 8    # 박스: 1시간 ATR 의 2배 폭 안에 8시간 넘게
SHOW_BOXES, SHOW_PEAKS = 4, 4   # 지금 가격 위 · 아래로 박스 몇 개씩, 봉우리 몇 개
MA_N, ATR_N = 120, 14
NEAR = 0.3                   # 1시간 ATR 의 몇 배 안이면 '근처' · '겹침'
TOP_PCT, MAX_ZONES = 70, 6
REALERT_SEC = 2 * 3600
# 트레이딩뷰 지표(web_ui/zones_box.pine)와 같은 규칙 - 서버 알림이 같은 자리에서 오게
RANGE_K = 2.5                # 박스가 1시간 ATR 의 이 배수보다 넓으면 횡보 구간 (끝에서만 알림)
AM_L = AM_R = 3              # AM 변곡: 왼쪽 · 오른쪽 3봉
AM_WICK, AM_ATR = 0.4, 0.3   # 꼬리 ≥ 봉 길이 40% · ≥ ATR 0.3배
NEWS_K = 2.0                 # 뉴스봉 · 뉴스꼬리: 봉(꼬리)이 직전 ATR 의 2배 이상 → 끝 선만
AM_MAX = BOB_MAX = 20
LOOP_SEC = 60
DEFAULTS = {"alert": True, "tp_alert": True, "entry_note": True, "chart": True, "groups": ["nasdaq", "gold"], "days": DAYS,
            "source": "server", "tv_secret": ""}
# 알림 출처 (/매물대 알림원):
#   server = 서버가 MT5 봉으로 직접 계산 (트뷰 지표와 같은 규칙 · 데이터 출처 차이로 몇 달러 다를 수 있음)
#   tv     = 트레이딩뷰 지표 alert() 를 웹훅으로 받아서 (트뷰 화면과 똑같은 자리 · 유료 플랜 필요) - 서버 계산 알림은 끔
#   both   = 둘 다
SOURCES = {"server": "서버 계산", "tv": "트레이딩뷰 웹훅", "both": "둘 다"}
_cache: dict = {}            # (group, days) → (계산한 시각, 결과)


# ── 저장 ──
def _path() -> str:
    from db.session import DATA_DIR
    return os.path.join(DATA_DIR, "zones.json")


def _load() -> dict:
    try:
        with open(_path(), encoding="utf-8") as f:
            return {**DEFAULTS, **json.load(f)}
    except (OSError, ValueError):
        return dict(DEFAULTS)


def _save(d: dict) -> None:
    p = _path()
    with open(p + ".tmp", "w", encoding="utf-8") as f:
        json.dump(d, f, ensure_ascii=False)
    os.replace(p + ".tmp", p)


# ── 계산 ──
def profile(candles: list[dict], binw: float, min_bars: int = 100) -> list[dict]:
    """봉 [{h,l,v}] → 거래량 봉우리 [{lo, hi, mid, vol(최고 대비 %)}] 큰 순서"""
    cs = [c for c in candles if c.get("v")]
    if len(cs) < min_bars:
        return []
    lo = (min(c["l"] for c in cs) // binw) * binw
    n = int((max(c["h"] for c in cs) - lo) // binw) + 1
    vol = [0.0] * n
    for c in cs:
        a, b = int((c["l"] - lo) // binw), min(int((c["h"] - lo) // binw), n - 1)
        share = c["v"] / (b - a + 1)
        for i in range(a, b + 1):
            vol[i] += share
    sm = [(vol[max(i - 1, 0)] + vol[i] + vol[min(i + 1, n - 1)]) / 3 for i in range(n)]
    cut = sorted(sm)[int(len(sm) * TOP_PCT / 100)] if len(sm) > 3 else 0
    peaks = [i for i in range(1, n - 1) if sm[i] >= sm[i - 1] and sm[i] >= sm[i + 1] and sm[i] >= cut]
    peaks = sorted(peaks, key=lambda i: -sm[i])[:MAX_ZONES]
    top = max(sm) or 1
    return [{"lo": lo + i * binw, "hi": lo + (i + 1) * binw, "mid": lo + (i + 0.5) * binw, "vol": sm[i] / top * 100} for i in peaks]


def _ma_atr(h1: list[dict]) -> tuple[float | None, float | None, float | None]:
    """1시간봉 → (120이평, 하루 전 120이평, ATR14) - 끝나지 않은 마지막 봉은 뺌"""
    done = h1[:-1] if len(h1) > 1 else h1
    cl = [c["c"] for c in done if c.get("c") is not None]
    ma = sum(cl[-MA_N:]) / MA_N if len(cl) >= MA_N else None
    ma_old = sum(cl[-MA_N - 24:-24]) / MA_N if len(cl) >= MA_N + 24 else None
    trs = []
    for p, c in zip(done[-ATR_N - 1:], done[-ATR_N:]):
        pc = p.get("c")
        trs.append(c["h"] - c["l"] if pc is None else max(c["h"], pc) - min(c["l"], pc))
    atr = sum(trs) / len(trs) if trs else None
    return ma, ma_old, atr


def find_boxes(h1: list[dict], atr: float, k: float = BOX_K, min_h: int = BOX_MIN_H) -> list[dict]:
    """1시간봉 → 박스 [{t0, t1, hi, lo, n}] - 가격이 k×ATR 폭 안에 min_h 시간 넘게 머문 구간 (앞에서부터 안 겹치게)"""
    out, s, n = [], 0, len(h1)
    while s < n:
        hi, lo, e = h1[s]["h"], h1[s]["l"], s
        while e + 1 < n:
            nh, nl = max(hi, h1[e + 1]["h"]), min(lo, h1[e + 1]["l"])
            if nh - nl > k * atr:
                break
            hi, lo, e = nh, nl, e + 1
        if e - s + 1 >= min_h:
            out.append({"t0": h1[s]["t"], "t1": h1[e]["t"] + 3600, "hi": hi, "lo": lo, "n": e - s + 1})
            s = e + 1
        else:
            s += 1
    merged: list[dict] = []                     # 가격대가 반 넘게 겹치는 박스는 하나로
    for b in sorted(out, key=lambda b: b["lo"]):
        m = next((x for x in merged if min(x["hi"], b["hi"]) - max(x["lo"], b["lo"])
                  > 0.5 * min(x["hi"] - x["lo"], b["hi"] - b["lo"])), None)
        if m:
            m.update(t0=min(m["t0"], b["t0"]), t1=max(m["t1"], b["t1"]), hi=max(m["hi"], b["hi"]),
                     lo=min(m["lo"], b["lo"]), n=m["n"] + b["n"], count=m.get("count", 1) + 1)
        else:
            merged.append(dict(b, count=1))
    return merged


def _poc(candles: list[dict], t0: int, t1: int, lo: float, hi: float, binw: float) -> float | None:
    """그 시간 · 그 가격대 안에서 거래량이 가장 많이 몰린 가격 (합친 박스는 시간 안에 다른 가격대가 섞여서 가격으로도 거름)"""
    pk = [z for z in profile([c for c in candles if t0 <= c["t"] < t1], binw, min_bars=10) if lo <= z["mid"] <= hi]
    return pk[0]["mid"] if pk else None


def _atr_at(h1: list[dict], i: int, n: int = ATR_N) -> float | None:
    """i 번째 봉까지의 ATR(n) - 단순 평균"""
    if i < n:
        return None
    trs = []
    for j in range(i - n + 1, i + 1):
        pc = h1[j - 1].get("c")
        trs.append(h1[j]["h"] - h1[j]["l"] if pc is None else max(h1[j]["h"], pc) - min(h1[j]["l"], pc))
    return sum(trs) / n


def find_am(h1: list[dict]) -> list[dict]:
    """AM (꼬리 매물대) - 변곡 봉의 긴 꼬리. 아직 안 뚫린 것만 [{side 1=저항 · -1=지지, hi, lo, t, news}]"""
    out = []
    n = len(h1)
    for i in range(AM_L, n - AM_R):
        c = h1[i]
        o, cl = c.get("o"), c.get("c")
        if o is None or cl is None:
            continue
        rng = c["h"] - c["l"]
        atr, atrp = _atr_at(h1, i), _atr_at(h1, i - 1)
        if rng <= 0 or not atr:
            continue
        btop, bbot = max(o, cl), min(o, cl)
        left, right = h1[i - AM_L:i], h1[i + 1:i + 1 + AM_R]
        if all(x["h"] < c["h"] for x in left) and all(x["h"] <= c["h"] for x in right):
            w = c["h"] - btop
            if w >= AM_WICK * rng and w >= AM_ATR * atr:
                out.append({"side": 1, "hi": c["h"], "lo": btop, "t": c["t"], "i": i, "news": bool(atrp and w >= NEWS_K * atrp)})
        if all(x["l"] > c["l"] for x in left) and all(x["l"] >= c["l"] for x in right):
            w = bbot - c["l"]
            if w >= AM_WICK * rng and w >= AM_ATR * atr:
                out.append({"side": -1, "hi": bbot, "lo": c["l"], "t": c["t"], "i": i, "news": bool(atrp and w >= NEWS_K * atrp)})
    live = []
    for z in out:                                   # 종가가 꼬리 끝을 넘으면 뚫림 (변곡 확정 뒤부터)
        later = [x.get("c") for x in h1[z["i"] + AM_R + 1:] if x.get("c") is not None]
        if not any((cl > z["hi"]) if z["side"] == 1 else (cl < z["lo"]) for cl in later):
            live.append(z)
    return live[-AM_MAX:]


US_MAX = 10                  # 미장 되돌림봉 최대 개수


def find_usrev(h1: list[dict]) -> list[dict]:
    """미장 되돌림봉 - 미장에서 방향을 꺾은 1시간봉 (미장마다 하나).
    봉 전체(고가~저가)가 매물대 · 하락을 꺾었으면 지지(매수 우위), 상승을 꺾었으면 저항(매도 우위). 아직 안 뚫린 것만 [{side 1=저항 · -1=지지, hi, lo, t}]"""
    NYZ = ZoneInfo("America/New_York")
    cl = [c.get("c") for c in h1]
    out, day, trend, ktr, cand, done = [], None, 0, 0.0, None, False
    for i, c in enumerate(h1):
        if c.get("c") is None or c.get("o") is None or i == 0:
            continue
        ny = datetime.fromtimestamp(c["t"], NYZ)
        if ny.weekday() >= 5 or not 9 <= ny.hour <= 16:
            continue
        if ny.date() != day:                                # 새 미장 - 기존 추세 · KTR
            day, cand, done, trend = ny.date(), None, False, 0
            ktr = c["h"] - c["l"] if ny.hour == 9 else 0.0
            if i >= 23 and None not in cl[i - 23:i]:
                m1 = sum(cl[i - 20:i]) / 20                 # 직전 봉까지 20이평
                m4 = sum(cl[i - 23:i - 3]) / 20             # 그 3봉 전 20이평
                trend = 1 if m1 > m4 else -1 if m1 < m4 else 0
        if done or not trend or ktr <= 0:
            continue
        p = h1[i - 1]
        if cand is None:
            if trend < 0 and c["c"] > c["o"] and c["c"] > p["h"]:
                cand = (i, -1)
            elif trend > 0 and c["c"] < c["o"] and c["c"] < p["l"]:
                cand = (i, 1)
            continue
        j, side = cand
        b = h1[j]
        if (side == -1 and c["c"] >= b["c"] + ktr) or (side == 1 and c["c"] <= b["c"] - ktr):
            out.append({"side": side, "hi": b["h"], "lo": b["l"], "t": b["t"], "i": j})
            done = True
    live = []
    for z in out:                                         # 종가가 봉 끝을 넘으면 뚫림
        later = [x.get("c") for x in h1[z["i"] + 1:] if x.get("c") is not None]
        if not any((cl > z["hi"]) if z["side"] == 1 else (cl < z["lo"]) for cl in later):
            live.append(z)
    return live[-US_MAX:]


def _sd(xs: list[float]) -> float:
    m = sum(xs) / len(xs)
    return (sum((x - m) ** 2 for x in xs) / len(xs)) ** 0.5


def find_bob(h1: list[dict]) -> list[dict]:
    """BOB (돌파캔들) - 종가가 BB(20,2 · 종가) 와 BB(4,4 · 시가) 를 같이 넘은 봉. 아직 안 뚫린 것만 [{side, hi, lo, t, news}]"""
    out = []
    for i in range(20, len(h1)):
        cs = [x.get("c") for x in h1[i - 19:i + 1]]
        os_ = [x.get("o") for x in h1[i - 3:i + 1]]
        if None in cs or None in os_:
            continue
        m20, s20 = sum(cs) / 20, _sd(cs)
        m4, s4 = sum(os_) / 4, _sd(os_)
        c = h1[i]
        up = c["c"] > m20 + 2 * s20 and c["c"] > m4 + 4 * s4
        dn = c["c"] < m20 - 2 * s20 and c["c"] < m4 - 4 * s4
        if not (up or dn):
            continue
        atrp = _atr_at(h1, i - 1)
        out.append({"side": 1 if up else -1, "hi": c["h"], "lo": c["l"], "t": c["t"], "i": i,
                    "news": bool(atrp and c["h"] - c["l"] >= NEWS_K * atrp)})
    live = []
    for z in out:                                   # 상승 BOB 는 아래로, 하락 BOB 는 위로 종가가 넘으면 뚫림
        later = [x.get("c") for x in h1[z["i"] + 1:] if x.get("c") is not None]
        if not any((cl < z["lo"]) if z["side"] == 1 else (cl > z["hi"]) for cl in later):
            live.append(z)
    return live[-BOB_MAX:]


def key_levels(h1: list[dict]) -> list[tuple[str, float]]:
    """전일 고 · 저, 저번주 고 · 저, 오늘 시가 - 1시간봉을 브로커 날짜 · 주로 묶어서 [(이름, 가격)]"""
    from datetime import timezone as _tz
    days: dict = {}
    weeks: dict = {}
    for c in h1:
        d = datetime.fromtimestamp(c["t"], _tz.utc).date()      # MT5 봉 시각 = 브로커 시간
        w = d.isocalendar()[:2]
        for key, store in ((d, days), (w, weeks)):
            v = store.get(key)
            if v is None:
                store[key] = [c.get("o"), c["h"], c["l"]]
            else:
                v[1], v[2] = max(v[1], c["h"]), min(v[2], c["l"])
    out = []
    dk, wk = sorted(days), sorted(weeks)
    if len(dk) >= 2:
        _, h, l = days[dk[-2]]
        out += [("전일고", h), ("전일저", l)]
    if dk and days[dk[-1]][0] is not None:
        out.append(("오늘시가", days[dk[-1]][0]))
    if len(wk) >= 2:
        _, h, l = weeks[wk[-2]]
        out += [("저번주고", h), ("저번주저", l)]
    return out


async def _rust_compute(aid: int, group: str, days: int, fresh: bool) -> dict | None:
    """🦀 Rust 가 맡고 있으면 그 결과 (모양은 아래 compute 와 같음 · 가격선은 튜플로) - 안 되면 None → Python 이 계산"""
    try:
        from services import rust_server
        if not await rust_server.handles("zones"):
            return None
        from services.worker_client import shared_client
        res = await shared_client().get(rust_server.BASE + "/rs/zones/compute",
                                        params={"aid": aid, "group": group, "days": days, "fresh": 1 if fresh else 0}, timeout=60)
        if res.status_code != 200:
            return None
        r = res.json()
        r["levels"] = [tuple(x) for x in r.get("levels") or []]
        return r
    except Exception:
        return None


async def compute(aid: int, group: str, now: datetime | None = None, fresh: bool = False, days: int | None = None,
                  cache: bool = True) -> dict:
    """cache=False: 지난 시점(매매일지 - services/journal.py) - 저장된 결과를 쓰지도 덮어쓰지도 않음
    🦀 지금 시점 · 기억 쓰기면 Rust 가 기억한 결과를 먼저 (Rust · Python 이 같은 매물대를 보게 - rust/server/src/zn.rs)"""
    days = days or _load()["days"]
    if now is None and cache:
        r = await _rust_compute(aid, group, days, fresh)
        if r is not None:
            return r
    now = now or datetime.now(KST)
    from services import grid
    try:                                                     # 지금 장 시가박스(첫 1시간봉)가 다 만들어진 때 - 그 뒤엔 저장된 결과를 다시 계산
        _sid = grid.current_session(now)
        _opened = grid.session_open(_sid, now)
    except Exception:
        _sid = _opened = None
    hit = _cache.get((group, days)) if cache else None
    box_done = (datetime.fromtimestamp((int(_opened.timestamp()) // 3600 + 1) * 3600, KST) if _opened else None)   # 장 시작을 품은 1시간봉이 끝나는 때
    stale_box = bool(hit and box_done and hit[0] < box_done <= now)
    if hit and not fresh and not stale_box and (now - hit[0]) < timedelta(hours=1):
        return hit[1]
    span = timedelta(days=days * 7 / 5 + 3)                  # 거래일 → 달력 날 (주말 포함 넉넉히)
    tf = "5m" if days <= 30 else "10m"
    fine = await grid._candles(aid, group, "mt5", tf, now - span, now)
    h1 = await grid._candles(aid, group, "mt5", "1h", now - span - timedelta(days=8), now)
    ma, ma_old, atr = _ma_atr(h1)
    done = [c for c in h1[:-1] if c["t"] >= (now - span).timestamp()]
    trs = sorted(c["h"] - c["l"] for c in h1[-14 * 24:])
    box_atr = trs[len(trs) // 2] if trs else atr               # 박스 폭은 최근 2주 1시간봉 크기의 중간값으로 (튀는 봉에 안 흔들리게)
    binw = BIN.get(group, 1.0)
    boxes = find_boxes(done, box_atr) if box_atr else []
    for b in boxes:
        b["poc"] = _poc(fine, b["t0"], b["t1"], b["lo"], b["hi"], binw)
        b["ma"] = bool(ma and atr and (b["lo"] - NEAR * atr) <= ma <= (b["hi"] + NEAR * atr))
    for b in boxes:
        b["range"] = bool(box_atr and b["hi"] - b["lo"] > RANGE_K * box_atr)
    am = find_am(done)
    bob = find_bob(done)
    usrev = find_usrev(done)
    levels = key_levels(h1)
    if _opened is not None:                                  # 시가박스 = 지금 장(아시아 · 유로 · 미장) 첫 1시간봉 고가 · 저가 (다 만들어진 뒤에만)
        o = _opened.timestamp()
        box = next((c for c in h1 if c["t"] <= o < c["t"] + 3600), None)
        if box and now.timestamp() >= box["t"] + 3600:
            name = grid.SESSIONS[_sid][0]
            levels += [(f"{name} 시가박스 상단", box["h"]), (f"{name} 시가박스 하단", box["l"])]
    peaks = profile(fine[:-1], binw)[:SHOW_PEAKS]
    for z in peaks:
        z["ma"] = bool(ma and atr and abs(z["mid"] - ma) <= NEAR * atr)
    r = {"group": group, "days": days, "boxes": boxes, "zones": peaks, "ma": ma, "am": am, "bob": bob, "usrev": usrev, "levels": levels,
         "trend": None if ma is None or ma_old is None else ("up" if ma > ma_old else "down"), "atr": atr, "at": now.isoformat()}
    if cache:
        _cache[(group, days)] = (now, r)
    return r


async def _price(aid: int, group: str, now: datetime) -> tuple[float | None, float | None]:
    """(지금 가격, 1분 전쯤 가격) - 2분봉 끝 두 개"""
    from services import grid
    cs = await grid._candles(aid, group, "mt5", "2m", now - timedelta(minutes=30), now)
    if not cs or time.time() - cs[-1]["t"] > 30 * 60:
        return None, None
    return cs[-1]["c"], (cs[-2]["c"] if len(cs) > 1 else None)


async def _first_aid() -> int | None:
    from services.oneway import _account_ids
    ids = await _account_ids()
    return ids[0] if ids else None


# ── 보여 주기 ──
def _label(group: str) -> str:
    from services import symbols
    g = symbols.group_by_key(group) or {}
    return f"{g.get('icon', '')} {g.get('label', group)}".strip()


def _p(v: float, group: str) -> str:
    return f"{v:,.2f}" if group in ("gold", "oil") else f"{v:,.0f}"


def _date(ts: int) -> str:
    return datetime.fromtimestamp(ts, KST).strftime("%m/%d")


def text(r: dict, price: float | None) -> str:
    g = r["group"]
    atr = r["atr"] or 0
    trend = {"up": "상승 ↗", "down": "하락 ↘"}.get(r["trend"], "-")
    from services import ktr_now
    kt = ktr_now.get(g, "1h")

    def dist(lo: float, hi: float) -> str:
        if price is None or not atr:
            return ""
        if lo - NEAR * atr <= price <= hi + NEAR * atr:
            return "  ← 여기"
        d = (lo - price) if lo > price else (hi - price)
        return f"  {'+' if d > 0 else ''}{d / atr:.1f} ATR" + (f" · {'+' if d > 0 else ''}{d / kt:.1f} KTR" if kt else "")

    head = (f"📊 <b>{html.escape(_label(g))} 매물대</b> · 최근 {r['days']}거래일\n"
            f"지금 {_p(price, g) if price else '-'} · 1시간 120이평 {_p(r['ma'], g) if r['ma'] else '-'} ({trend}) · 1시간 ATR {atr:,.1f}" + (f" · KTR {kt:,.1f}" if kt else "") + "\n")
    # 박스: 지금 가격 위 · 아래로 가까운 것 SHOW_BOXES 개씩
    bx = r["boxes"]
    if price is not None:
        up = sorted([b for b in bx if b["lo"] > price], key=lambda b: b["lo"])[:SHOW_BOXES]
        dn = sorted([b for b in bx if b["lo"] <= price], key=lambda b: -b["hi"])[:SHOW_BOXES]
        bx = up + dn
    items = [(b["hi"], "box", b) for b in bx] + ([(r["ma"], "ma", None)] if r["ma"] else [])
    rows, placed = [], price is None
    for top, kind, b in sorted(items, key=lambda x: -x[0]):
        if not placed and price >= top:
            rows.append(f"── 지금 {_p(price, g)} ──")
            placed = True
        if kind == "ma":
            rows.append(f"〰 120이평 {_p(top, g)}{dist(top, top)}")
        else:
            when = _date(b["t0"]) + ("" if _date(b["t0"]) == _date(b["t1"] - 1) else f"~{_date(b['t1'] - 1)}")
            rows.append(f"▭ {_p(b['lo'], g)}~{_p(b['hi'], g)}{dist(b['lo'], b['hi'])}\n"
                        f"   {when} · {b['n']}시간" + (f" · 중심 {_p(b['poc'], g)}" if b.get("poc") else "")
                        + (" · 이평 겹침" if b["ma"] else ""))
    if not placed:
        rows.append(f"── 지금 {_p(price, g)} ──")
    peaks = [f"{'█' * max(1, round(z['vol'] / 20)):<5} {_p(z['mid'], g)}{dist(z['lo'], z['hi'])}{' · 이평 겹침' if z['ma'] else ''}"
             for z in sorted(r["zones"], key=lambda z: -z["mid"])]
    body = "<b>▭ 박스</b> (1시간봉에서 옆으로 머문 구간)\n<pre>" + html.escape("\n".join(rows) or "없음") + "</pre>"
    us = [f"{'⤴ 지지' if z['side'] == -1 else '⤵ 저항'} {_p(z['lo'], g)}~{_p(z['hi'], g)}{dist(z['lo'], z['hi'])} ({_hm(z['t'])})"
          for z in sorted(sorted(r.get("usrev") or [], key=lambda z: abs((z["lo"] + z["hi"]) / 2 - (price or 0)))[:4], key=lambda z: -z["hi"])]
    if us:
        body += "\n<b>미장 되돌림봉</b> (미장에서 방향을 꺾은 봉 · 지지면 매수 · 저항이면 매도 우위)\n<pre>" + html.escape("\n".join(us)) + "</pre>"
    if peaks:
        body += "\n<b>거래량 봉우리</b> (거래가 가장 많이 몰린 가격)\n<pre>" + html.escape("\n".join(peaks)) + "</pre>"
    tips = ("\n<i>매물대 혼자서는 반등 · 뚫림이 반반입니다. 방향은 흐름이 정하고, 매물대는 들어갈 자리와 손절 자리를 알려 줍니다.\n"
            "매물대 · 이평 근처 진입이 어중간한 중간 진입보다 낫습니다.\n"
            "기간 바꾸기: /매물대 골드 60일 · 기본값 /매물대 기간 30</i>")
    return head + body + tips


# ── 텔레그램 ──
async def cmd(live, client, token, cid: str, args: str) -> None:
    a = args.strip()
    st = _load()
    if a.startswith("기간"):
        try:
            d = int(a[2:].strip().rstrip("일"))
            assert 5 <= d <= 120
            st["days"] = d
            _save(st)
            _cache.clear()
        except (ValueError, AssertionError):
            await live._send(client, token, cid, "예: <code>/매물대 기간 30</code> (5 ~ 120거래일)")
            return
        await live._send(client, token, cid, f"📊 매물대 기본 기간: <b>최근 {st['days']}거래일</b> (알림도 이 기간으로)")
        return
    if a.startswith("알림원") or a.startswith("웹훅"):
        w = a.split()[1:] if a.startswith("알림원") else []
        m = {"서버": "server", "server": "server", "트뷰": "tv", "트레이딩뷰": "tv", "tv": "tv", "웹훅": "tv", "둘다": "both", "both": "both"}
        if w and w[0] in m:
            st["source"] = m[w[0]]
            _save(st)
        base = (st.get("tv_base") or "http://(내 서버 주소):8000").rstrip("/")
        url = f"{base}/hook/tv?token={tv_secret()}"
        src = st.get("source", "server")
        await live._send(client, token, cid,
                         f"📡 매물대 알림원: <b>{SOURCES.get(src, src)}</b>\n"
                         "• 서버 계산 = 서버가 MT5 봉으로 트뷰 지표와 같은 규칙(박스 · 횡보 구간 · AM · BOB · 전일/저번주 고저 · 오늘 시가 · 120이평)으로 계산. 데이터 출처 차이로 몇 달러 다를 수 있음\n"
                         "• 트레이딩뷰 웹훅 = 트뷰 지표 alert() 를 그대로 받음 - 트뷰 화면과 똑같은 자리 (유료 플랜)\n"
                         "• 둘 다 = 둘 다 받음 (같은 자리면 두 번 올 수 있음)\n\n"
                         "<b>트뷰 웹훅 설정</b>\n"
                         "1) 지표 설정 → 알림 → '알림 내용을 웹훅용 JSON 으로' 켜기\n"
                         "2) 알림 만들기 → 조건: TOS 박스 · 'alert() 함수 호출만' → 알림 탭 '웹훅 URL' 에 아래 주소\n"
                         f"<code>{html.escape(url)}</code>\n"
                         "3) /매물대 알림원 트뷰 (또는 둘다)\n"
                         "<i>주소의 token 은 비밀번호예요. 남에게 보이지 마세요.\n바꾸기: /매물대 알림원 서버 · 트뷰 · 둘다</i>")
        return
    if a.startswith("진입알림") or a.startswith("진입 알림"):
        w = a.replace("진입 알림", "진입알림").split()[1:] or [""]
        if w[0] in ("켜기", "켜", "on", "끄기", "꺼", "off"):
            st["entry_note"] = w[0] in ("켜기", "켜", "on")
            _save(st)
        await live._send(client, token, cid, f"📏 진입 위치 알림: <b>{'켜짐' if st.get('entry_note', True) else '꺼짐'}</b>\n"
                                             "진입하면 그 자리가 매물대의 어디인지(끝자락 · 중간), 매물대 너머 손절이면 1시간 ATR 몇 배 · 얼마인지 "
                                             "진입 알림에 붙여 드려요. 매수는 매물대 아래쪽, 매도는 위쪽 1/3 이 좋은 자리예요.\n"
                                             "<i>/매물대 진입알림 끄기 · /매물대 진입알림 켜기</i>")
        return
    if a.startswith("익절알림") or a.startswith("익절 알림"):
        w = a.replace("익절 알림", "익절알림").split()[1:] or [""]
        if w[0] in ("켜기", "켜", "on", "끄기", "꺼", "off"):
            st["tp_alert"] = w[0] in ("켜기", "켜", "on")
            _save(st)
        await live._send(client, token, cid, f"💰 익절 자리 알림: <b>{'켜짐' if st.get('tp_alert', True) else '꺼짐'}</b>\n"
                                             "이익 중인 매수가 저항에, 이익 중인 매도가 지지에 닿으면 알려 드려요.\n"
                                             "<i>/매물대 익절알림 끄기 · /매물대 익절알림 켜기</i>")
        return
    if a.startswith("차트"):
        w = a[2:].strip()
        if w in ("켜기", "켜", "on", "끄기", "꺼", "off"):
            st["chart"] = w in ("켜기", "켜", "on")
            _save(st)
        await live._send(client, token, cid, f"🖼 도착 알림 차트: <b>{'켜짐' if st.get('chart', True) else '꺼짐'}</b>\n"
                                             "📍 지지 · 저항 도착 알림에 5분봉 8시간 차트를 붙여요. 도착한 자리는 굵게, 근처 다른 자리는 흐리게.\n"
                                             "<i>/매물대 차트 끄기 · /매물대 차트 켜기</i>")
        return
    if a.startswith("알림"):
        w = a[2:].strip()
        if w in ("끄기", "꺼", "off", "켜기", "켜", "on"):
            st["alert"] = w in ("켜기", "켜", "on")
            _save(st)
        await live._send(client, token, cid, f"📍 매물대 도착 알림: <b>{'켜짐' if st['alert'] else '꺼짐'}</b>"
                                             f" ({', '.join(_label(g) for g in st['groups'])})\n<i>/매물대 알림 끄기 · /매물대 알림 켜기</i>")
        return
    groups, days = st["groups"], st["days"]
    words = a.split()
    for w in list(words):
        if w.rstrip("일").isdigit():
            days = max(5, min(120, int(w.rstrip("일"))))
            words.remove(w)
    a = " ".join(words)
    if a:
        from services.telegram_grid import _group
        g = _group(a)
        if not g:
            await live._send(client, token, cid, "예: <code>/매물대</code> · <code>/매물대 골드</code> · <code>/매물대 알림 끄기</code>")
            return
        groups = [g]
    aid = await _first_aid()
    if aid is None:
        await live._send(client, token, cid, "MT5 가 켜진 계좌가 없어서 봉을 받을 수 없습니다.")
        return
    now = datetime.now(KST)
    for g in groups:
        try:
            r = await asyncio.wait_for(compute(aid, g, now, days=days), 60)
            price, _ = await asyncio.wait_for(_price(aid, g, now), 20)
            await live._send(client, token, cid, text(r, price))
        except Exception as e:
            await live._send(client, token, cid, f"⚠️ {html.escape(_label(g))} 매물대 계산 실패: {html.escape(str(e))[:150]}")


# ── 도착 알림 ──
def _alert_levels(r: dict) -> list[tuple]:
    """알림을 볼 자리 [(key, lo, hi, kind, 정보)] - 트레이딩뷰 지표와 같은 규칙
    박스 = 안으로 들어올 때 · 횡보 구간(넓은 박스) = 위 · 아래 끝 · AM = 꼬리 구간(뉴스꼬리는 끝 선) ·
    BOB = 봉 구간(뉴스봉은 고점 · 저점 선) · 주요 가격선(전일 · 저번주 고저 · 오늘 시가) · 120이평"""
    out = []
    for b in r["boxes"]:
        k = f"b{b['lo']:.2f}-{b['hi']:.2f}"
        if b.get("range"):
            out += [(k + ":top", b["hi"], b["hi"], "range_top", b), (k + ":bot", b["lo"], b["lo"], "range_bot", b)]
        else:
            out.append((k, b["lo"], b["hi"], "box", b))
    for z in r.get("am") or []:
        k = f"am{z['t']}{z['side']}"
        if z["news"]:
            tip = z["hi"] if z["side"] == 1 else z["lo"]
            out.append((k, tip, tip, "am_news", z))
        else:
            out.append((k, z["lo"], z["hi"], "am", z))
    for z in r.get("bob") or []:
        k = f"bob{z['t']}"
        if z["news"]:
            out += [(k + ":hi", z["hi"], z["hi"], "bob_news_hi", z), (k + ":lo", z["lo"], z["lo"], "bob_news_lo", z)]
        else:
            out.append((k, z["lo"], z["hi"], "bob", z))
    for z in r.get("usrev") or []:
        out.append((f"us{z['t']}{z['side']}", z["lo"], z["hi"], "usrev", z))
    for name, p in r.get("levels") or []:
        out.append((f"lv:{name}:{p:.2f}", p, p, "level", name))
    if r.get("ma"):
        out.append(("ma", r["ma"], r["ma"], "ma", None))
    return out


def _hm(ts: int) -> str:
    return datetime.fromtimestamp(ts, KST).strftime("%m/%d %H:%M")


def _what(kind: str, b, lo: float, hi: float, g: str) -> str:
    if kind == "box":
        return (f"박스 {_p(lo, g)}~{_p(hi, g)} ({_date(b['t0'])} · {b['n']}시간"
                + (f" · 중심 {_p(b['poc'], g)}" if b.get("poc") else "") + ")" + (" · 120이평 겹침" if b.get("ma") else ""))
    if kind in ("range_top", "range_bot"):
        span = _date(b["t0"]) + ("" if _date(b["t0"]) == _date(b["t1"] - 1) else f"~{_date(b['t1'] - 1)}")
        return f"횡보 구간 {'위' if kind == 'range_top' else '아래'} 끝 {_p(lo, g)} (횡보 {_p(b['lo'], g)}~{_p(b['hi'], g)} · {span} · {b['n']}시간)"
    if kind == "am":
        return f"AM {'저항(위꼬리)' if b['side'] == 1 else '지지(아래꼬리)'} {_p(lo, g)}~{_p(hi, g)} ({_hm(b['t'])})"
    if kind == "am_news":
        return f"AM 뉴스꼬리 끝 {_p(lo, g)} ({_hm(b['t'])} · 꼬리 {_p(b['lo'], g)}~{_p(b['hi'], g)})"
    if kind == "bob":
        return f"{'상승' if b['side'] == 1 else '하락'} BOB {_p(lo, g)}~{_p(hi, g)} ({_hm(b['t'])})"
    if kind in ("bob_news_hi", "bob_news_lo"):
        return f"BOB 뉴스봉 {'고점' if kind == 'bob_news_hi' else '저점'} {_p(lo, g)} ({_hm(b['t'])})"
    if kind == "usrev":
        return f"미장 되돌림봉 {'지지' if b['side'] == -1 else '저항'} {_p(lo, g)}~{_p(hi, g)} ({_hm(b['t'])})"
    if kind == "level":
        return f"{b} {_p(lo, g)}"
    return f"1시간 120이평 {_p(lo, g)}"


# ── 알림 차트 (📍 지지 · 저항 도착 메시지에 붙임) ──
CHART_BARS = 96              # 5분봉 96개 = 8시간


def _short(kind: str, b) -> str:
    """차트 옆 글자 - 짧게"""
    if kind == "level":
        return str(b)
    return {"box": "박스", "range_top": "횡보 위끝", "range_bot": "횡보 아래끝", "am": "AM", "am_news": "AM 뉴스꼬리",
            "bob": "BOB", "usrev": "미장 되돌림봉", "bob_news_hi": "BOB 뉴스 고점", "bob_news_lo": "BOB 뉴스 저점", "ma": "1시간 120이평"}.get(kind, kind)


def chart_png(group: str, cs: list[dict], hit: tuple, others: list[tuple], side: str, price: float, atr: float) -> bytes | None:
    """5분봉 + 도착한 자리(굵게) + 화면 안의 다른 자리(흐리게) + 지금 가격 - 글자 크게 (순수 계산 · 실패하면 None)
    hit / others = (key, lo, hi, kind, 정보) - _alert_levels 와 같은 모양
    🦀 Rust 가 먼저 그림 (그릴 것을 적어 보냄 - rust/server/src/chart.rs spec_png) - 못 그리면 아래 matplotlib"""
    try:
        png = _chart_rust(group, cs, hit, others, side, price, atr)
        if png:
            return png
    except Exception as e:
        print(f"[zones] Rust 차트 실패 - matplotlib 으로: {e}")
    try:
        import io
        import matplotlib
        matplotlib.use("Agg")
        import matplotlib.pyplot as plt
        from matplotlib.patches import Rectangle
        from services.journal import _font
        _font()
        w = [b for b in cs if b.get("o") and b.get("c")][-CHART_BARS:]
        if len(w) < 10:
            return None
        _, lo, hi, kind, b = hit
        col = "#F23645" if side == "저항" else "#26A69A"
        y0 = min(min(x["l"] for x in w), lo)
        y1 = max(max(x["h"] for x in w), hi)
        pad = (y1 - y0) * 0.08 + atr * 0.3
        y0, y1 = y0 - pad, y1 + pad
        fig, ax = plt.subplots(figsize=(10, 6.2), dpi=110)
        fig.patch.set_facecolor("#131722")
        ax.set_facecolor("#131722")
        n = len(w)
        gap = (y1 - y0) * 0.045                                # 글자끼리 이만큼 떨어져야 씀 (겹치면 선만)
        used = [hi if side == "저항" else lo, price]
        for _k, olo, ohi, okind, ob in others:                 # 다른 자리 - 화면 안에 있는 것만 흐리게
            if not (y0 <= olo <= y1 or y0 <= ohi <= y1) or (olo, ohi) == (lo, hi):
                continue
            if ohi > olo:
                ax.add_patch(Rectangle((-1, olo), n + 2, ohi - olo, fc="#9E9E9E", alpha=0.10, lw=0, zorder=1))
            else:
                ax.axhline(olo, color="#9E9E9E", linewidth=1.2, linestyle="--", alpha=0.7, zorder=1)
            if lo - gap <= ohi <= hi + gap or any(abs(ohi - u) < gap for u in used):
                continue
            used.append(ohi)
            ax.text(n * 0.45, ohi, f"{_short(okind, ob)} {_p(ohi, group)}", color="#C8CBD2", fontsize=14, va="bottom", zorder=2)
        if hi - lo > atr * 0.02:                               # 도착한 자리 - 굵게
            ax.add_patch(Rectangle((-1, lo), n + 2, hi - lo, fc=col, alpha=0.25, lw=0, zorder=1))
            ax.axhline(lo, color=col, linewidth=1.5, zorder=2)
            ax.axhline(hi, color=col, linewidth=1.5, zorder=2)
            txt = f" {_short(kind, b)} {_p(lo, group)}~{_p(hi, group)}"
        else:
            ax.axhline(lo, color=col, linewidth=2.5, zorder=2)
            txt = f" {_short(kind, b)} {_p(lo, group)}"
        ax.text(0.2, hi if side == "저항" else lo, txt, color=col, fontsize=17, fontweight="bold",
                va="bottom" if side == "저항" else "top", zorder=6)
        for k, x in enumerate(w):
            up = x["c"] >= x["o"]
            c = "#26A69A" if up else "#F23645"
            ax.vlines(k, x["l"], x["h"], color=c, linewidth=1.1, zorder=3)
            ax.add_patch(Rectangle((k - 0.35, min(x["o"], x["c"])), 0.7, max(abs(x["c"] - x["o"]), atr * 0.01),
                                   fc=c, ec=c, lw=0.4, zorder=4))
        ax.axhline(price, color="#FFFFFF", linewidth=0.9, linestyle=":", alpha=0.8, zorder=5)
        ax.text(n + 1.6, price, f"지금 {_p(price, group)} ", color="#FFFFFF", fontsize=15, ha="right", va="bottom",
                fontweight="bold", zorder=6)
        ax.set_ylim(y0, y1)
        ax.set_xlim(-1, n + 2)
        step = max(1, n // 6)
        ax.set_xticks(range(0, n, step))
        ax.set_xticklabels([datetime.fromtimestamp(w[k]["t"], KST).strftime("%H:%M") for k in range(0, n, step)],
                           color="#B2B5BE", fontsize=13)
        ax.yaxis.tick_right()
        ax.tick_params(axis="y", colors="#B2B5BE", labelsize=14)
        for sp in ax.spines.values():
            sp.set_color("#2A2E39")
        ax.grid(color="#2A2E39", linewidth=0.6)
        label = "".join(ch for ch in _label(group) if not (0x2600 <= ord(ch) < 0x2800 or ord(ch) >= 0x1F000 or ord(ch) == 0xFE0F)).strip()
        ax.set_title(f"{label} {side} 도착 · 5분봉", color="#E6E8EE", fontsize=20, fontweight="bold", loc="left")
        fig.tight_layout()
        buf = io.BytesIO()
        fig.savefig(buf, format="png", facecolor=fig.get_facecolor())
        plt.close(fig)
        return buf.getvalue()
    except Exception as e:
        print(f"[zones] 차트 그림 실패: {e}")
        return None


def _chart_rust(group: str, cs: list[dict], hit: tuple, others: list[tuple], side: str, price: float, atr: float) -> bytes | None:
    """chart_png 와 같은 그림을 Rust 에게 (같은 계산 · 모양 목록으로)"""
    from services import rust_server
    w = [b for b in cs if b.get("o") and b.get("c")][-CHART_BARS:]
    if len(w) < 10:
        return None
    _, lo, hi, kind, b = hit
    col = "#F23645" if side == "저항" else "#26A69A"
    y0 = min(min(x["l"] for x in w), lo)
    y1 = max(max(x["h"] for x in w), hi)
    pad = (y1 - y0) * 0.08 + atr * 0.3
    y0, y1 = y0 - pad, y1 + pad
    n = len(w)
    gap = (y1 - y0) * 0.045
    used = [hi if side == "저항" else lo, price]
    low, texts = [], []
    for _k, olo, ohi, okind, ob in others:
        if not (y0 <= olo <= y1 or y0 <= ohi <= y1) or (olo, ohi) == (lo, hi):
            continue
        if ohi > olo:
            low.append({"type": "band", "lo": olo, "hi": ohi, "color": "#9E9E9E", "alpha": 0.10})
        else:
            low.append({"type": "hline", "y": olo, "color": "#9E9E9E", "width": 1.2, "dash": "--", "alpha": 0.7})
        if lo - gap <= ohi <= hi + gap or any(abs(ohi - u) < gap for u in used):
            continue
        used.append(ohi)
        texts.append({"type": "text", "x": n * 0.45, "y": ohi, "s": f"{_short(okind, ob)} {_p(ohi, group)}", "color": "#C8CBD2", "size": 14, "va": "bottom"})
    if hi - lo > atr * 0.02:
        low += [{"type": "band", "lo": lo, "hi": hi, "color": col, "alpha": 0.25},
                {"type": "hline", "y": lo, "color": col, "width": 1.5}, {"type": "hline", "y": hi, "color": col, "width": 1.5}]
        txt = f" {_short(kind, b)} {_p(lo, group)}~{_p(hi, group)}"
    else:
        low.append({"type": "hline", "y": lo, "color": col, "width": 2.5})
        txt = f" {_short(kind, b)} {_p(lo, group)}"
    items = low + texts
    bars_at = len(items)
    items += [{"type": "hline", "y": price, "color": "#FFFFFF", "width": 0.9, "dash": ":", "alpha": 0.8},
              {"type": "text", "x": 0.2, "y": hi if side == "저항" else lo, "s": txt, "color": col, "size": 17, "bold": True,
               "va": "bottom" if side == "저항" else "top"},
              {"type": "text", "x": n + 1.6, "y": price, "s": f"지금 {_p(price, group)} ", "color": "#FFFFFF", "size": 15, "bold": True,
               "ha": "right", "va": "bottom"}]
    return rust_server.chart("spec", {"xlim": [-1, n + 2], "ylim": [y0, y1], "bars": [{k: x[k] for k in ("t", "o", "h", "l", "c")} for x in w],
                                      "bar_min": atr * 0.01, "wick": 1.1, "bars_at": bars_at, "items": items,
                                      "xticks": {"step": max(1, n // 6), "fmt": "%H:%M", "size": 13}, "ytick_size": 14,
                                      "title": {"text": f"{_label(group)} {side} 도착 · 5분봉", "size": 20}})


async def _chart(aid: int, group: str, now: datetime, hit: tuple, others: list, side: str, price: float, atr: float) -> bytes | None:
    from services import grid
    try:
        cs = await asyncio.wait_for(grid._candles(aid, group, "mt5", "5m", now - timedelta(hours=10), now), 20)
    except Exception:
        return None
    return await asyncio.to_thread(chart_png, group, cs, hit, others, side, price, atr)


def _notify(title: str, body: str, kind: str = "zone", photo: bytes | None = None) -> None:
    try:
        from services.fcm_service import get_fcm_service
        get_fcm_service().send(title, body, json.dumps({"type": kind}), photo=photo)
    except Exception as e:
        print(f"[zones] 알림 실패: {e}")


async def _profit_positions(group: str, side: str) -> list[str]:
    """그 매물대에서 이익을 챙길 만한 포지션 요약 줄 (계좌마다) - 저항이면 이익 중인 매수, 지지면 이익 중인 매도"""
    from services import symbols
    from services.oneway import _account_ids
    from services.worker_client import worker_get
    want = 0 if side == "저항" else 1                    # 0 = 매수, 1 = 매도
    out = []
    for aid in await _account_ids():
        try:
            rows = await asyncio.wait_for(worker_get(aid, "/positions-all"), 6) or []
        except Exception:
            continue
        n = lots = pnl = 0.0
        for p in rows:
            g = symbols.group_of(p.get("symbol", ""))
            t = str(p.get("type")).lower()
            sd = 0 if t in ("0", "buy") or t.startswith("b") else 1
            if g and g.get("key") == group and sd == want:
                n += 1
                lots += p.get("volume") or 0
                pnl += (p.get("profit") or 0) + (p.get("swap") or 0)
        if n and pnl > 0:
            try:
                from services import fx
                won = fx.suffix(pnl)
            except Exception:
                won = ""
            acc = await _acc_name(aid)
            out.append(f"{acc} · {'매수' if want == 0 else '매도'} {int(n)}개 {lots:g}랏 · 이익 +{pnl:,.2f}{won}")
    return out


async def _acc_name(aid: int) -> str:
    from db.models.account import Account
    from db.session import AsyncSessionLocal
    try:
        async with AsyncSessionLocal() as db:
            a = await db.get(Account, aid)
        return (f"{a.label} · {a.account_number}" if getattr(a, "label", None) else str(a.account_number)) if a else str(aid)
    except Exception:
        return str(aid)


async def check_once(now: datetime | None = None) -> None:
    st = _load()
    if not st["alert"] and not st.get("tp_alert", True):
        return
    if st.get("source", "server") == "tv":                 # 트뷰 웹훅만 쓰면 서버 계산 알림은 끔
        return
    now = now or datetime.now(KST)
    aid = await _first_aid()
    if aid is None:
        return
    sent, near_prev = st.setdefault("sent", {}), st.setdefault("near", {})
    changed = False
    for g in st["groups"]:
        try:
            price, prev = await asyncio.wait_for(_price(aid, g, now), 20)
            if price is None or prev is None:
                continue
            r = await asyncio.wait_for(compute(aid, g, now), 40)
        except Exception:
            continue
        atr = r["atr"]
        if not atr:
            continue
        levels = _alert_levels(r)
        near_now = []
        for key, lo, hi, kind, b in levels:
            if not (lo - NEAR * atr <= price <= hi + NEAR * atr):
                continue
            near_now.append(key)
            k = f"{g}:{key}"
            if key in near_prev.get(g, []) or time.time() - sent.get(k, 0) < REALERT_SEC:
                continue
            if lo - NEAR * atr <= prev <= hi + NEAR * atr:       # 이미 안에 있던 중 (새로 들어온 게 아님)
                continue
            side = "지지" if prev > hi else "저항"
            what = _what(kind, b, lo, hi, g)
            flow = {"up": "상승", "down": "하락"}.get(r["trend"])
            if not flow:
                hint = "흐름이 분명하지 않아요."
            elif (r["trend"] == "up") == (side == "지지"):     # 상승 속 지지 · 하락 속 저항 = 흐름 쪽 되돌림
                hint = (f"{flow} 흐름 속 {side}{'예요' if side == '지지' else '이에요'}. {'받치고 다시 오르는지' if side == '지지' else '막히고 다시 내려가는지'} "
                        "확인하고 흐름 쪽으로 들어가세요.")
            else:                                               # 하락 속 지지 · 상승 속 저항 = 흐름과 반대 자리
                hint = (f"{flow} 흐름 속 {side}{'예요' if side == '지지' else '이에요'}. 여기서 {'사는' if side == '지지' else '파는'} 건 역방향이에요. "
                        f"{'아래로 뚫리는지' if side == '지지' else '위로 뚫리는지'} 보세요.")
            if st["alert"]:
                png = None
                if st.get("chart", True):                          # 5분봉 차트 그림 같이 (/매물대 차트 끄기)
                    png = await _chart(aid, g, now, (key, lo, hi, kind, b), levels, side, price, atr)
                _notify(f"📍 {_label(g)} {side} 도착",
                        f"{what} · 지금 {_p(price, g)}\n1시간 120이평 {'↗ 상승' if r['trend'] == 'up' else '↘ 하락' if r['trend'] == 'down' else '-'} · "
                        f"1시간 ATR {atr:,.1f}{_kval(g)}\n{hint}\n손절은 그 자리 너머, 크기는 그 거리에 맞추세요.", photo=png)
            if st.get("tp_alert", True):
                # 이익 중인 포지션이 그 이익 방향의 매물대에 닿음 → 익절 자리 (본절까지 다 돌려주지 않게)
                try:
                    pos_lines = await asyncio.wait_for(_profit_positions(g, side), 20)
                except Exception:
                    pos_lines = []
                if pos_lines:
                    edge = _p(lo if side == "저항" else hi, g)
                    try:
                        from services.fcm_service import get_fcm_service
                        get_fcm_service().send(
                            f"💰 {_label(g)} 익절 자리 도착 ({side})",
                            f"{what} · 지금 {_p(price, g)}\n" + "\n".join(pos_lines) +
                            f"\n여기서 일부(절반) 익절하거나, 나머지는 SL 을 이익 구간({edge} {'아래' if side == '저항' else '위'} 근처)으로 옮겨 "
                            "이익을 잠그세요. 뚫고 가면 남은 절반이 따라갑니다.",
                            '{"type":"zone_tp"}')
                    except Exception as e:
                        print(f"[zones] 익절 알림 실패: {e}")
            sent[k] = time.time()
            changed = True
        if near_now != near_prev.get(g, []):
            near_prev[g] = near_now
            changed = True
    if changed:
        st["sent"] = {k: v for k, v in sent.items() if time.time() - v < 86400}
        _save(st)


# ── 진입 위치 (진입 알림에 붙임) ──
STOP_PAD = 0.1               # 매물대 너머 손절 여유 (1시간 ATR 배수)


def _entry_zones(r: dict) -> list[tuple[str, float, float]]:
    """진입 위치를 잴 매물대 [(이름, lo, hi)] - 박스 · 횡보 구간 · AM · BOB (뉴스 선은 뺌)"""
    out = []
    for b in r.get("boxes") or []:
        out.append(("횡보 구간" if b.get("range") else "박스", b["lo"], b["hi"]))
    for z in r.get("am") or []:
        if not z["news"]:
            out.append(("AM " + ("저항" if z["side"] == 1 else "지지"), z["lo"], z["hi"]))
    for z in r.get("bob") or []:
        if not z["news"]:
            out.append(("상승 BOB" if z["side"] == 1 else "하락 BOB", z["lo"], z["hi"]))
    for z in r.get("usrev") or []:
        out.append(("미장 되돌림봉", z["lo"], z["hi"]))
    return [z for z in out if z[2] > z[1]]


def _kk(d: float, ktr: float | None) -> str:
    """' (KTR 1.2배)' - 못 구하면 ''"""
    return f" (KTR {abs(d) / ktr:.1f}배)" if ktr else ""


def _kval(g: str) -> str:
    """' · KTR 21.6' (services/ktr_now.py) - 못 구하면 ''"""
    from services import ktr_now
    return ktr_now.val(g, "1h")


def entry_note_text(is_buy: bool, price: float, r: dict, g: str, money_per_unit: float = 0.0,
                    balance: float = 0.0, auto_k: float | None = None, ktr: float | None = None) -> str | None:
    """진입 위치 문구 (순수 계산 - 테스트용). money_per_unit = 가격 1 움직일 때 이 진입 손익"""
    atr = r.get("atr")
    zs = _entry_zones(r)
    if not atr or not zs:
        return None
    inside = [z for z in zs if z[1] <= price <= z[2]]
    if inside:      # 손절 쪽 경계가 가장 가까운 매물대 (매수는 아래 경계가 가장 높은 것)
        name, lo, hi = max(inside, key=lambda z: z[1]) if is_buy else min(inside, key=lambda z: z[2])
        f = (price - lo) / (hi - lo)
        f = f if is_buy else 1 - f                       # 0 = 손절 쪽 끝 · 1 = 반대쪽 끝
        where = ("끝자락 (좋은 자리)" if f <= 1 / 3 else "중간" if f <= 2 / 3 else
                 ("위쪽 (매수엔 불리)" if is_buy else "아래쪽 (매도엔 불리)"))
        head = f"📏 {name} {_p(lo, g)}~{_p(hi, g)} 안 · {where} · 폭 ATR × {(hi - lo) / atr:.1f}" + _kk(hi - lo, ktr)
    else:           # 매물대 밖 - 손절 쪽으로 가장 가까운 매물대
        side = [z for z in zs if z[2] < price] if is_buy else [z for z in zs if z[1] > price]
        if not side:
            return f"📏 매물대 밖 · {'아래' if is_buy else '위'}로 가까운 매물대 없음 (손절 기준이 없는 자리)"
        name, lo, hi = max(side, key=lambda z: z[2]) if is_buy else min(side, key=lambda z: z[1])
        gap = (price - hi if is_buy else lo - price) / atr
        head = f"📏 매물대 밖 · {'아래' if is_buy else '위'} {name} {_p(lo, g)}~{_p(hi, g)} 까지 ATR × {gap:.1f}" + _kk(gap * atr, ktr)
    stop = lo - STOP_PAD * atr if is_buy else hi + STOP_PAD * atr
    k = abs(price - stop) / atr
    line = f"\n매물대 너머 손절 {_p(stop, g)} = ATR × {k:.1f}" + _kk(k * atr, ktr)
    if money_per_unit > 0:
        loss = abs(price - stop) * money_per_unit
        line += f" · -${loss:,.2f}" + (f" (잔고 {loss / balance * 100:.1f}%)" if balance > 0 else "")
    tips = []
    if k > 1.0:
        tips.append("손절이 멀어요 - 랏을 줄이거나 끝자락까지 기다리세요")
    if auto_k and k > auto_k:
        tips.append(f"자동 손절(ATR × {auto_k:g}{_kk(auto_k * atr, ktr)})은 " + ("매물대 안쪽에 걸려, 매물대가 깨지기 전에" if inside else "매물대에 닿기 전에 걸려, 매물대를 시험하기 전에")
                    + " 털릴 수 있어요")
    return head + line + "".join("\n• " + t for t in tips)


async def entry_note(account_id: int, symbol: str, side: str, price: float, volume: float,
                     contract_size: float | None = None) -> str | None:
    """진입 알림에 붙일 위치 문구 (없으면 None) - 매물대는 1시간마다 계산해 둔 것을 씀"""
    st = _load()
    if not st.get("entry_note", True):
        return None
    from services import symbols
    gi = symbols.group_of(symbol)
    g = gi and gi.get("key")
    if g not in BIN:
        return None
    r = await compute(account_id, g)
    mpu = float(contract_size or gi.get("point") or 0) * float(volume or 0)   # 1랏 · 가격 1 = 계약 크기 (모르면 묶음 기본값)
    bal = 0.0
    try:
        from services import equity_log
        e = equity_log.latest(account_id)
        bal = float(e["balance"]) if e else 0.0
    except Exception:
        pass
    auto_k = None
    try:
        from services import auto_sl
        c = auto_sl.cfg()
        auto_k = c["atr_k"] if c.get("enabled") else None
    except Exception:
        pass
    from services import ktr_now
    return entry_note_text(side.upper() == "BUY", price, r, g, mpu, bal, auto_k, ktr_now.get(g, "1h"))


# ── 트레이딩뷰 웹훅 (/hook/tv?token=…) ──
_tv_recent: dict[str, float] = {}
TV_DUP_SEC = 90


def tv_secret(create: bool = True) -> str:
    st = _load()
    if not st.get("tv_secret") and create:
        import secrets
        st["tv_secret"] = secrets.token_urlsafe(18)
        _save(st)
    return st.get("tv_secret") or ""


async def _tv_chart(group: str, d: dict, side: str) -> bytes | None:
    """트뷰 웹훅 알림 차트 - MT5 5분봉을 트뷰 가격에 맞춰 옮겨서(종목 이름 · 시세원마다 가격이 조금 달라서) 그 자리를 그림"""
    try:
        lo, hi = float(d.get("lo") or 0), float(d.get("hi") or 0)
        tvp = float(d.get("price") or 0)
    except (TypeError, ValueError):
        return None
    if not (lo or hi):
        return None
    lo, hi = (lo or hi), (hi or lo)
    lo, hi = min(lo, hi), max(lo, hi)
    aid = await _first_aid()
    if aid is None:
        return None
    from services import grid
    now = datetime.now(KST)
    cs = await asyncio.wait_for(grid._candles(aid, group, "mt5", "5m", now - timedelta(hours=10), now), 20)
    cs = [dict(b) for b in cs if b.get("o") and b.get("c")]
    if len(cs) < 10:
        return None
    off = (tvp - cs[-1]["c"]) if tvp else 0.0
    if abs(off) > cs[-1]["c"] * 0.01:                         # 1% 넘게 다르면 다른 종목 - 옮기지 않음
        off = 0.0
    for b in cs:
        for k in ("o", "h", "l", "c"):
            b[k] += off
    trs = [b["h"] - b["l"] for b in cs[-96:]]
    atr = sorted(trs)[len(trs) // 2] * 3 if trs else (hi - lo) or 1.0   # 5분봉 크기 중간값 × 3 ≈ 1시간 크기 (여백용)
    name = str(d.get("text") or "").split(" 도착")[0]
    name = name.split(" ", 1)[1] if " " in name else name
    while name and name.split()[-1].replace(".", "").replace("~", "").replace(",", "").isdigit():   # 끝의 가격 숫자는 뺌 (그림에 따로 씀)
        name = name.rsplit(" ", 1)[0] if " " in name else ""
    return await asyncio.to_thread(chart_png, group, cs, ("tv", lo, hi, "level", name[:30]), [], side,
                                   tvp or cs[-1]["c"], atr)


async def tv_hook(raw: str) -> dict:
    """트레이딩뷰 지표(zones_box.pine, '웹훅용 JSON' 켬)의 alert() 를 받아 텔레그램으로 · 익절 자리 알림도"""
    st = _load()
    if st.get("source", "server") not in ("tv", "both"):
        return {"ok": False, "why": "알림원이 '서버 계산' 이라 무시 (/매물대 알림원 트뷰)"}
    try:
        d = json.loads(raw)
        if not isinstance(d, dict):
            raise ValueError
    except ValueError:
        d = {"text": raw.strip()[:500]}                      # JSON 이 아니면 글자 그대로 전달
    txt = str(d.get("text") or "").strip()
    if not txt:
        return {"ok": False, "why": "내용 없음"}
    now = time.time()
    for k in [k for k, v in _tv_recent.items() if now - v > TV_DUP_SEC]:
        _tv_recent.pop(k, None)
    if txt in _tv_recent:                                   # 트뷰가 같은 알림을 다시 보내는 경우
        return {"ok": True, "dup": True}
    _tv_recent[txt] = now
    from services import symbols
    g = symbols.group_of(str(d.get("sym") or "")) if d.get("sym") else None
    group = g.get("key") if g else None
    side = d.get("side") if d.get("side") in ("지지", "저항") else ""
    title = f"📍 [트뷰] {_label(group) if group else str(d.get('sym') or '')} " + (f"{side} 도착" if side else "알림")
    if st["alert"]:
        png = None
        if st.get("chart", True) and group and side:          # 5분봉 차트 (/매물대 차트 끄기)
            try:
                png = await asyncio.wait_for(_tv_chart(group, d, side), 30)
            except Exception:
                png = None
        _notify(title, txt, "tv_zone", photo=png)           # 📍 매물대방이 있으면 그리로 (services/rooms.py)
    if side and group and st.get("tp_alert", True):
        try:
            pos_lines = await asyncio.wait_for(_profit_positions(group, side), 20)
        except Exception:
            pos_lines = []
        if pos_lines:
            try:
                lo, hi = float(d.get("lo") or 0), float(d.get("hi") or 0)
            except (TypeError, ValueError):
                lo = hi = 0.0
            edge = _p(lo if side == "저항" else hi, group) if (lo or hi) else "그 자리"
            from services.fcm_service import get_fcm_service
            get_fcm_service().send(
                f"💰 [트뷰] {_label(group)} 익절 자리 도착 ({side})",
                txt + "\n" + "\n".join(pos_lines) +
                f"\n여기서 일부(절반) 익절하거나, 나머지는 SL 을 이익 구간({edge} {'아래' if side == '저항' else '위'} 근처)으로 옮겨 "
                "이익을 잠그세요. 뚫고 가면 남은 절반이 따라갑니다.",
                '{"type":"tv_zone_tp"}')
    return {"ok": True}


async def loop() -> None:
    await asyncio.sleep(70)
    while True:
        try:
            from services import rust_server
            if not await rust_server.handles("zones"):         # 🦀 Rust 가 하고 있으면 쉼 (rust/server/src/zn.rs)
                await check_once()
        except Exception as e:
            print(f"[zones] 확인 실패: {e}")
        await asyncio.sleep(LOOP_SEC)
