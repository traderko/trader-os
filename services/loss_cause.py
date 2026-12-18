"""손절 원인 자동 분석 - 지킬님 글의 '손절이 나는 4가지' 를 손실 묶음마다 5분봉으로 확인

  ① 기본더블비 반대   첫 진입 직전 3봉 안에 기본더블비가 나왔는데 반대로 들어감
                     (20이평 기울기 ↑ + 저가가 종가 볼린저(20,2) · 시가 볼린저(4,4) 하단 둘 다 찌름 = 매수 자리, 반대는 매도 자리)
  ② 120이평 반대      정배열(20 > 120)에서 120이평에 닿은 자리(±ATR 0.3) = 매수 자리인데 매도 · 역배열이면 반대
  ③ 돌파봉 무시       첫 진입 30분 전 ~ 묶음 끝 사이에 내 방향과 반대로 돌파봉이 나왔는데 들고 있었음
                     (몸통 ≥ ATR × 1.2 + 직전 20봉 고가 · 저가를 넘어 마감)
  ④ 미장 · 전일 고저 깬 뒤 역매매
                     진입 전 1시간 안에 직전 미국 정규장(뉴욕 09:30~16:00) 또는 전일(한국 07:00 기준 하루) 저가를 깨고 마감했는데 매수
                     (고가를 뚫었는데 매도) - '많이 빠졌네' 역매매
  ATR = 5분봉 ATR(14) · 봉은 MT5 (꺼져 있으면 저장된 1분봉) · 한 묶음에 여러 개가 붙을 수 있음 · 아무것도 없으면 '해당 없음'
  ※ 이전 AM 은 그때 차트에 보이던 AM 을 다시 만들기 어려워 아직 안 봄

쓰는 곳: 🏆 잘못한 거래 목록 (journal.ranked) · 텔레그램 /손절원인 [일수] (/losscause)
"""
from __future__ import annotations

import asyncio
from datetime import datetime, timedelta, timezone
from zoneinfo import ZoneInfo

from services.edge_table import _atr, _bb, _ma_series

NY = ZoneInfo("America/New_York")
KST = ZoneInfo("Asia/Seoul")
SEC = 300
NAMES = {"bb": "기본더블비 반대", "ma": "120이평 반대", "brk": "돌파봉 무시", "lvl": "미장 · 전일 고저 깬 뒤 역매매"}
ICON = {"bb": "①", "ma": "②", "brk": "③", "lvl": "④"}


def _hm(t: float) -> str:
    return datetime.fromtimestamp(t, KST).strftime("%H:%M")


def _kx(d: float, group: str | None, at: float) -> str:
    """' · KTR 1.3배' - 그 시각의 5분 KTR 기준 (services/ktr_now.py) · 못 구하면 ''"""
    from services import ktr_now
    m = ktr_now.mult(d, group, "5m", at)
    return f" · KTR {m:.1f}배" if m is not None else ""


def detect(cs: list[dict], side: int, t0: float, t1: float, group: str | None = None) -> list[dict]:
    """cs = 5분봉 (오래된 → 최근, t = 봉 시작 epoch) · side = +1 매수 / -1 매도 · t0 = 첫 진입 · t1 = 묶음 끝
    → [{k, txt}]"""
    pre = [c for c in cs if c["t"] + SEC <= t0]                # 진입 전에 마감한 봉
    if len(pre) < 125:
        return []
    out: list[dict] = []
    atr = _atr(pre) or 0
    if atr <= 0:
        return []
    closes, opens = [c["c"] for c in pre], [c["o"] for c in pre]
    ma20, ma120 = _ma_series(closes, 20), _ma_series(closes, 120)
    n = len(pre)

    # ① 기본더블비
    for j in range(n - 1, n - 4, -1):
        if ma20[j] is None or ma20[j - 3] is None:
            continue
        a, b = _bb(closes[:j + 1], 20, 2), _bb(opens[:j + 1], 4, 4)
        if not a or not b:
            continue
        x, up = pre[j], ma20[j] > ma20[j - 3]
        sig = 1 if (up and x["l"] <= min(a[2], b[2])) else -1 if (not up and x["h"] >= max(a[1], b[1])) else 0
        if sig and sig == -side:
            out.append({"k": "bb", "txt": f"{_hm(x['t'])} 기본더블비 {'매수' if sig > 0 else '매도'} 자리에서 {'매도' if side < 0 else '매수'}"})
            break

    # ② 120이평
    if ma20[-1] is not None and ma120[-1] is not None:
        trend = 1 if ma20[-1] > ma120[-1] else -1
        m = ma120[-1]
        touch = any(c["l"] <= m + 0.3 * atr and c["h"] >= m - 0.3 * atr for c in pre[-3:])
        if touch and trend == -side:
            out.append({"k": "ma", "txt": f"{'정배열' if trend > 0 else '역배열'} 120이평({m:.2f}) {'지지' if trend > 0 else '저항'} 자리에서 "
                                          f"{'매도' if side < 0 else '매수'}"})

    # ③ 돌파봉 (진입 30분 전 ~ 묶음 끝)
    for i, x in enumerate(cs):
        if x["t"] < t0 - 30 * 60 or x["t"] + SEC > t1 or i < 20:
            continue
        a2 = _atr(cs[:i]) or atr
        body = abs(x["c"] - x["o"])
        hh, ll = max(c["h"] for c in cs[i - 20:i]), min(c["l"] for c in cs[i - 20:i])
        d = 1 if (x["c"] > x["o"] and x["c"] > hh) else -1 if (x["c"] < x["o"] and x["c"] < ll) else 0
        if d and d == -side and body >= 1.2 * a2:
            out.append({"k": "brk", "txt": f"{_hm(x['t'])} {'상승' if d > 0 else '하락'} 돌파봉 (몸통 ATR × {body / a2:.1f}{_kx(body, group, x['t'])}) 반대로 들고 있음"})
            break

    # ④ 미장 · 전일 고저 깬 뒤 역매매 (진입 전 1시간)
    lv = _levels(pre, t0)
    last = [c for c in pre if c["t"] >= t0 - 3600]
    for name, hi, lo in lv:
        if side > 0 and lo is not None and any(c["c"] < lo for c in last):
            out.append({"k": "lvl", "txt": f"{name} 저가 {lo:.2f} 깨고 마감한 뒤 매수 (역매매)"})
            break
        if side < 0 and hi is not None and any(c["c"] > hi for c in last):
            out.append({"k": "lvl", "txt": f"{name} 고가 {hi:.2f} 뚫고 마감한 뒤 매도 (역매매)"})
            break
    return out


def _levels(pre: list[dict], t0: float) -> list[tuple[str, float | None, float | None]]:
    """직전 미국 정규장 (뉴욕 09:30~16:00, t0 전에 끝난 것) · 전일 (거래일 = 뉴욕 18:00 에 바뀜) 고가 · 저가"""
    out = []
    ny0 = datetime.fromtimestamp(t0, timezone.utc).astimezone(NY)
    for back in range(0, 5):
        d = (ny0 - timedelta(days=back)).date()
        s = datetime(d.year, d.month, d.day, 9, 30, tzinfo=NY).timestamp()
        e = datetime(d.year, d.month, d.day, 16, 0, tzinfo=NY).timestamp()
        if e > t0:
            continue
        w = [c for c in pre if s <= c["t"] < e]
        if len(w) >= 20:
            out.append(("미장", max(c["h"] for c in w), min(c["l"] for c in w)))
            break
    td = (ny0.replace(tzinfo=None) + timedelta(hours=6)).date()           # 지금 거래일
    pd = td - timedelta(days=1)
    s = datetime(pd.year, pd.month, pd.day, 18, 0, tzinfo=NY) - timedelta(days=1)
    e = datetime(pd.year, pd.month, pd.day, 18, 0, tzinfo=NY)
    w = [c for c in pre if s.timestamp() <= c["t"] < e.timestamp()]
    if len(w) >= 50:
        out.append(("전일", max(c["h"] for c in w), min(c["l"] for c in w)))
    return out


_cache: dict[tuple, list[dict]] = {}


async def _bars(aid: int, group: str, f: float, t: float) -> list[dict]:
    """5분봉 - journal._cs (MT5, 안 되면 저장된 1분봉). (계좌, 종목, 30분 단위) 로 기억"""
    from services import journal
    key = (aid, group, int(f // 1800), int(t // 1800))          # 진행 중인 날은 30분마다 새로
    if key not in _cache:
        if len(_cache) > 400:
            _cache.clear()
        _cache[key] = await journal._cs(aid, group, "5m", f, t)
    return _cache[key]


async def for_session(item: dict) -> list[dict]:
    """ranked() 의 묶음 하나 (account_id · group · t0 · t1 · side) → 원인 목록 (봉을 못 받으면 [])"""
    side = 1 if item.get("side") == "매수" else -1 if item.get("side") == "매도" else 0
    if not side:
        return []
    t0, t1 = float(item["t0"]), float(item["t1"])
    try:
        d0 = t0 // 86400 * 86400                               # 같은 날 묶음끼리 같은 봉을 나눠 씀
        end = min(max(d0 + 86400, t1 + SEC), datetime.now(timezone.utc).timestamp())
        cs = await asyncio.wait_for(_bars(item["account_id"], item["group"], d0 - 3 * 86400, end), 30)
    except Exception:
        return []
    return detect([c for c in cs if c.get("o") is not None], side, t0, t1, item.get("group"))


async def add_causes(items: list[dict]) -> None:
    for x in items:
        x["causes"] = await for_session(x)


async def report(days: int = 30, aid: int | None = None) -> dict:
    """기간 안 손실 묶음 전부 - 원인별 몇 묶음 · 몇 R"""
    from services import journal
    to = journal.trading_day(datetime.now(KST))
    res = await journal.ranked(to - timedelta(days=days - 1), to, aid, n=100000)
    worst = res["worst"]
    stat = {k: {"n": 0, "r": 0.0} for k in NAMES}
    none_n, none_r, total_r = 0, 0.0, 0.0
    for x in worst:
        cz = x.get("causes")
        if cz is None:
            cz = x["causes"] = await for_session(x)
        r = x.get("r") or 0
        total_r += r
        ks = {c["k"] for c in cz}
        for k in ks:
            stat[k]["n"] += 1
            stat[k]["r"] += r
        if not ks:
            none_n += 1
            none_r += r
    return {"days": days, "loss_n": len(worst), "total_r": round(total_r, 2), "stat": stat,
            "none": {"n": none_n, "r": round(none_r, 2)}, "worst": worst[:5]}


def report_text(rep: dict) -> str:
    L = [f"🔍 <b>손절 원인 · 최근 {rep['days']}일</b>",
         f"손실 묶음 {rep['loss_n']}개 · 합계 {rep['total_r']:+.1f}R", ""]
    if not rep["loss_n"]:
        return "\n".join(L + ["손실 묶음이 없어요 👏"])
    for k, nm in NAMES.items():
        s = rep["stat"][k]
        pct = s["n"] / rep["loss_n"] * 100
        L.append(f"{ICON[k]} {nm}: <b>{s['n']}묶음 ({pct:.0f}%)</b> · {s['r']:+.1f}R")
    L.append(f"· 해당 없음: {rep['none']['n']}묶음 · {rep['none']['r']:+.1f}R")
    L.append("\n<b>가장 크게 잃은 묶음</b>")
    for x in rep["worst"]:
        cz = " · ".join(ICON[c["k"]] for c in x.get("causes") or []) or "해당 없음"
        L.append(f"• {x['day'][5:]} {_hm(x['t0'])} {x['label']} {x['side']} {x['r']:+.1f}R - {cz}")
        for c in (x.get("causes") or [])[:2]:
            L.append(f"   {ICON[c['k']]} {c['txt']}")
    L.append("\n<i>한 묶음에 여러 원인이 겹칠 수 있어요 · 5분봉 기준 · /손절원인 90 = 90일</i>")
    return "\n".join(L)


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    import re
    m = re.search(r"(\d+)", arg or "")
    days = max(1, min(366, int(m.group(1)))) if m else 30
    await live._send(client, token, cid, f"🔍 최근 {days}일 손실 묶음을 5분봉으로 확인하는 중… (조금 걸려요)")
    try:
        rep = await report(days)
        from services.tg_text import cut
        await live._send(client, token, cid, cut(report_text(rep), 3900))
    except Exception as e:
        await live._send(client, token, cid, f"손절 원인을 못 만들었어요: {e}")
