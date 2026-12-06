"""매물대 - 거래가 몰렸던 가격대 표시 · 도착 알림 (텔레그램 /매물대)

매물대 (자동)
  - 최근 5거래일(5분봉 1,440개)의 틱 거래량을 가격 칸(나스닥 20pt · 골드 $2)에 나눠 쌓고, 3칸 평균으로 다듬은 뒤
    상위 30% 안에 드는 봉우리를 큰 순서로 최대 6개 → 각 봉우리 ± 칸 반쪽 = 매물대
  - 1시간봉 120이평 · 1시간 ATR(14) 도 같이 봄. 매물대와 이평 거리가 0.3 ATR 안이면 '겹침'
  - 1시간마다 다시 계산 (계좌별 MT5 워커 /rates, tick_volume)
도착 알림 (기본 켜짐 · 🔕 조용)
  - 1분마다 지금 가격이 매물대나 120이평에 0.3 ATR 안으로 들어오면, 위에서 내려왔으면 지지 · 아래에서 올라왔으면 저항으로 알림
  - 같은 자리는 2시간에 한 번
근거 (2025-10 ~ 2026-11 나스닥 · 골드, 같은 규칙)
  - 매물대 혼자서는 반등 · 뚫림이 반반 (방향을 알려 주지 않음). 골드는 추세 쪽일 때만 조금 차이
  - 내 거래: 매물대 · 이평 근처 진입 6,188건 +49,402 / 그 밖 20,723건 -25,633
  - 지지 바로 위: 매도 2,596건 +35,836 (승률 64%) / 매수 514건 -2,793 (38%)
명령: /매물대 · /매물대 골드 · /매물대 알림 끄기 · /매물대 알림 켜기
저장: data/zones.json {"alert": bool, "groups": [...], "sent": {key: epoch}, "near": {group: [key...]}}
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
DAYS_BARS = 5 * 288          # 5분봉 5거래일
MA_N, ATR_N = 120, 14
NEAR = 0.3                   # 1시간 ATR 의 몇 배 안이면 '근처' · '겹침'
TOP_PCT, MAX_ZONES = 70, 6
REALERT_SEC = 2 * 3600
LOOP_SEC = 60
DEFAULTS = {"alert": True, "groups": ["nasdaq", "gold"]}
_cache: dict = {}            # group → (계산한 시각, 결과)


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
def profile(candles: list[dict], binw: float) -> list[dict]:
    """5분봉 [{h,l,v}] → 매물대 [{lo, hi, mid, vol(최고 대비 %)}] 큰 순서"""
    cs = [c for c in candles if c.get("v")]
    if len(cs) < 100:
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


async def compute(aid: int, group: str, now: datetime | None = None, fresh: bool = False) -> dict:
    now = now or datetime.now(KST)
    hit = _cache.get(group)
    if hit and not fresh and (now - hit[0]) < timedelta(hours=1):
        return hit[1]
    from services import grid
    m5 = await grid._candles(aid, group, "mt5", "5m", now - timedelta(days=9), now)
    h1 = await grid._candles(aid, group, "mt5", "1h", now - timedelta(days=14), now)
    zs = profile(m5[-DAYS_BARS - 1:-1], BIN.get(group, 1.0))
    ma, ma_old, atr = _ma_atr(h1)
    for z in zs:
        z["ma"] = bool(ma and atr and abs(z["mid"] - ma) <= NEAR * atr)
    r = {"group": group, "zones": zs, "ma": ma, "trend": None if ma is None or ma_old is None else ("up" if ma > ma_old else "down"),
         "atr": atr, "at": now.isoformat()}
    _cache[group] = (now, r)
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


def text(r: dict, price: float | None) -> str:
    g = r["group"]
    atr = r["atr"] or 0
    trend = {"up": "상승 ↗", "down": "하락 ↘"}.get(r["trend"], "-")
    head = (f"📊 <b>{html.escape(_label(g))} 매물대</b> (최근 5거래일 5분봉 거래량)\n"
            f"지금 {_p(price, g) if price else '-'} · 1시간 120이평 {_p(r['ma'], g) if r['ma'] else '-'} ({trend}) · 1시간 ATR {atr:,.1f}\n")
    rows = []
    items = [(z["mid"], "zone", z) for z in r["zones"]] + ([(r["ma"], "ma", None)] if r["ma"] else [])
    placed = price is None
    for mid, kind, z in sorted(items, key=lambda x: -x[0]):
        if not placed and price >= mid:
            rows.append(f"── 지금 {_p(price, g)} ──")
            placed = True
        dist = "" if price is None or not atr else ("  ← 여기" if abs(mid - price) <= NEAR * atr
                                                    else f"  {'+' if mid >= price else ''}{(mid - price) / atr:.1f} ATR")
        if kind == "ma":
            rows.append(f"〰 120이평 {_p(mid, g)}{dist}")
        else:
            bar = "█" * max(1, round(z["vol"] / 20))
            rows.append(f"{bar:<5} {_p(z['lo'], g)}~{_p(z['hi'], g)}{dist}{' · 이평 겹침' if z['ma'] else ''}")
    if not placed:
        rows.append(f"── 지금 {_p(price, g)} ──")
    tips = ("\n<i>매물대 혼자서는 반등 · 뚫림이 반반입니다. 방향은 흐름이 정하고, 매물대는 들어갈 자리와 손절 자리를 알려 줍니다.\n"
            "내 거래: 매물대 · 이평 근처 진입 +49,402 / 어중간한 중간 -25,633</i>")
    return head + "<pre>" + html.escape("\n".join(rows)) + "</pre>" + tips


# ── 텔레그램 ──
async def cmd(live, client, token, cid: str, args: str) -> None:
    a = args.strip()
    st = _load()
    if a.startswith("알림"):
        w = a[2:].strip()
        if w in ("끄기", "꺼", "off", "켜기", "켜", "on"):
            st["alert"] = w in ("켜기", "켜", "on")
            _save(st)
        await live._send(client, token, cid, f"📍 매물대 도착 알림: <b>{'켜짐' if st['alert'] else '꺼짐'}</b>"
                                             f" ({', '.join(_label(g) for g in st['groups'])})\n<i>/매물대 알림 끄기 · /매물대 알림 켜기</i>")
        return
    groups = st["groups"]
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
            r = await asyncio.wait_for(compute(aid, g, now), 40)
            price, _ = await asyncio.wait_for(_price(aid, g, now), 20)
            await live._send(client, token, cid, text(r, price))
        except Exception as e:
            await live._send(client, token, cid, f"⚠️ {html.escape(_label(g))} 매물대 계산 실패: {html.escape(str(e))[:150]}")


# ── 도착 알림 ──
def _notify(title: str, body: str) -> None:
    try:
        from services.fcm_service import get_fcm_service
        get_fcm_service().send(title, body, '{"type":"zone"}')
    except Exception as e:
        print(f"[zones] 알림 실패: {e}")


async def check_once(now: datetime | None = None) -> None:
    st = _load()
    if not st["alert"]:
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
        levels = [(f"z{z['mid']:.2f}", z["mid"], z) for z in r["zones"]] + ([("ma", r["ma"], None)] if r["ma"] else [])
        near_now = []
        for key, mid, z in levels:
            if abs(price - mid) > NEAR * atr:
                continue
            near_now.append(key)
            k = f"{g}:{key}"
            if key in near_prev.get(g, []) or time.time() - sent.get(k, 0) < REALERT_SEC:
                continue
            side = "지지" if prev > mid else "저항"
            what = (f"매물대 {_p(z['lo'], g)}~{_p(z['hi'], g)}" + (" (120이평 겹침)" if z["ma"] else "")) if z else f"1시간 120이평 {_p(mid, g)}"
            flow = {"up": "상승", "down": "하락"}.get(r["trend"])
            if not flow:
                hint = "흐름이 분명하지 않아요."
            elif (r["trend"] == "up") == (side == "지지"):     # 상승 속 지지 · 하락 속 저항 = 흐름 쪽 되돌림
                hint = (f"{flow} 흐름 속 {side}예요. {'받치고 다시 오르는지' if side == '지지' else '막히고 다시 내려가는지'} "
                        "확인하고 흐름 쪽으로 들어가세요.")
            else:                                               # 하락 속 지지 · 상승 속 저항 = 흐름과 반대 자리
                hint = (f"{flow} 흐름 속 {side}예요. 여기서 {'사는' if side == '지지' else '파는'} 건 역방향이에요. "
                        f"{'아래로 뚫리는지' if side == '지지' else '위로 뚫리는지'} 보세요.")
            _notify(f"📍 {_label(g)} {side} 도착",
                    f"{what} · 지금 {_p(price, g)}\n1시간 120이평 {'↗ 상승' if r['trend'] == 'up' else '↘ 하락' if r['trend'] == 'down' else '-'} · "
                    f"1시간 ATR {atr:,.1f}\n{hint}\n손절은 매물대 너머, 크기는 그 거리에 맞추세요.")
            sent[k] = time.time()
            changed = True
        if near_now != near_prev.get(g, []):
            near_prev[g] = near_now
            changed = True
    if changed:
        st["sent"] = {k: v for k, v in sent.items() if time.time() - v < 86400}
        _save(st)


async def loop() -> None:
    await asyncio.sleep(70)
    while True:
        try:
            await check_once()
        except Exception as e:
            print(f"[zones] 확인 실패: {e}")
        await asyncio.sleep(LOOP_SEC)
