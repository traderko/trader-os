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
근거 (2025-10 ~ 2026-11 나스닥 · 골드)
  - 매물대 혼자서는 반등 · 뚫림이 반반 (방향을 알려 주지 않음). 골드는 추세 쪽일 때만 조금 차이
  - 내 거래: 매물대 · 이평 근처 진입 6,188건 +49,402 / 그 밖 20,723건 -25,633
  - 지지 바로 위: 매도 2,596건 +35,836 (승률 64%) / 매수 514건 -2,793 (38%)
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
LOOP_SEC = 60
DEFAULTS = {"alert": True, "groups": ["nasdaq", "gold"], "days": DAYS}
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


async def compute(aid: int, group: str, now: datetime | None = None, fresh: bool = False, days: int | None = None) -> dict:
    now = now or datetime.now(KST)
    days = days or _load()["days"]
    hit = _cache.get((group, days))
    if hit and not fresh and (now - hit[0]) < timedelta(hours=1):
        return hit[1]
    from services import grid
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
    peaks = profile(fine[:-1], binw)[:SHOW_PEAKS]
    for z in peaks:
        z["ma"] = bool(ma and atr and abs(z["mid"] - ma) <= NEAR * atr)
    r = {"group": group, "days": days, "boxes": boxes, "zones": peaks, "ma": ma,
         "trend": None if ma is None or ma_old is None else ("up" if ma > ma_old else "down"), "atr": atr, "at": now.isoformat()}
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

    def dist(lo: float, hi: float) -> str:
        if price is None or not atr:
            return ""
        if lo - NEAR * atr <= price <= hi + NEAR * atr:
            return "  ← 여기"
        d = (lo - price) if lo > price else (hi - price)
        return f"  {'+' if d > 0 else ''}{d / atr:.1f} ATR"

    head = (f"📊 <b>{html.escape(_label(g))} 매물대</b> · 최근 {r['days']}거래일\n"
            f"지금 {_p(price, g) if price else '-'} · 1시간 120이평 {_p(r['ma'], g) if r['ma'] else '-'} ({trend}) · 1시간 ATR {atr:,.1f}\n")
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
    if peaks:
        body += "\n<b>거래량 봉우리</b> (거래가 가장 많이 몰린 가격)\n<pre>" + html.escape("\n".join(peaks)) + "</pre>"
    tips = ("\n<i>매물대 혼자서는 반등 · 뚫림이 반반입니다. 방향은 흐름이 정하고, 매물대는 들어갈 자리와 손절 자리를 알려 줍니다.\n"
            "내 거래: 매물대 · 이평 근처 진입 +49,402 / 어중간한 중간 -25,633\n"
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
        levels = [(f"b{b['lo']:.2f}-{b['hi']:.2f}", b["lo"], b["hi"], b) for b in r["boxes"]] \
            + ([("ma", r["ma"], r["ma"], None)] if r["ma"] else [])
        near_now = []
        for key, lo, hi, b in levels:
            if not (lo - NEAR * atr <= price <= hi + NEAR * atr):
                continue
            near_now.append(key)
            k = f"{g}:{key}"
            if key in near_prev.get(g, []) or time.time() - sent.get(k, 0) < REALERT_SEC:
                continue
            if lo - NEAR * atr <= prev <= hi + NEAR * atr:       # 이미 안에 있던 중 (새로 들어온 게 아님)
                continue
            side = "지지" if prev > hi else "저항"
            what = (f"박스 {_p(lo, g)}~{_p(hi, g)} ({_date(b['t0'])} · {b['n']}시간"
                    + (f" · 중심 {_p(b['poc'], g)}" if b.get("poc") else "") + ")" + (" · 120이평 겹침" if b["ma"] else "")) \
                if b else f"1시간 120이평 {_p(lo, g)}"
            flow = {"up": "상승", "down": "하락"}.get(r["trend"])
            if not flow:
                hint = "흐름이 분명하지 않아요."
            elif (r["trend"] == "up") == (side == "지지"):     # 상승 속 지지 · 하락 속 저항 = 흐름 쪽 되돌림
                hint = (f"{flow} 흐름 속 {side}{'예요' if side == '지지' else '이에요'}. {'받치고 다시 오르는지' if side == '지지' else '막히고 다시 내려가는지'} "
                        "확인하고 흐름 쪽으로 들어가세요.")
            else:                                               # 하락 속 지지 · 상승 속 저항 = 흐름과 반대 자리
                hint = (f"{flow} 흐름 속 {side}{'예요' if side == '지지' else '이에요'}. 여기서 {'사는' if side == '지지' else '파는'} 건 역방향이에요. "
                        f"{'아래로 뚫리는지' if side == '지지' else '위로 뚫리는지'} 보세요.")
            _notify(f"📍 {_label(g)} {side} 도착",
                    f"{what} · 지금 {_p(price, g)}\n1시간 120이평 {'↗ 상승' if r['trend'] == 'up' else '↘ 하락' if r['trend'] == 'down' else '-'} · "
                    f"1시간 ATR {atr:,.1f}\n{hint}\n손절은 그 자리 너머, 크기는 그 거리에 맞추세요.")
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
