"""📈 체결 차트 - 진입 · 청산 때 차트 그림 (기본 5분봉 위 · 1시간봉 아래를 합친 한 장)
  근거방이 있으면 근거 글 · 근거 버튼과 한 메시지로 (services/reason_room.py · 글이 1000자 넘으면 따로)
  색 고정: 20이평 형광 녹색 · 120이평 주황 · 볼린저(20,2) 흰색(안쪽 채움) · 볼린저(4,4 시가) 빨강 · 양봉 초록 · 음봉 빨강 (트레이딩뷰 화면처럼)

  그림: 캔들 + 더블비(20이평 · 볼린저 20,2 종가 · 볼린저 4,4 시가) + 120이평(장기)
        + 시가박스(아시아 · 유로 · 미장 첫 1시간봉 고가~저가, 최근 3개) + 가까운 매물대(services/zones.py, 최대 5개)
        + 진입 ▲▼ · 청산 ✕ · SL · TP 선
  그림 아래 시간봉 버튼 (2m · 3m · 5m · 10m · 1h · 2h · 4h) - 누르면 맨 위 칸이 그 시간봉으로 바뀜
  어디로: 📝 근거방이 있으면 근거방 (근거 글 바로 아래), 없으면 체결 알림이 가는 방
  구간매매(🧱) 주문은 빼고 · 체결 알림 중요도가 🚫 끔이면 안 보냄

설정: settings "trade_chart" = {"on": True, "tfs": ["5m", "1h"]}
  텔레그램 /체결차트 (지금 상태) · /체결차트 끄기 · 켜기 · /체결차트 5m 1h (1~3개 · 5분 1시간 처럼 써도 됨)
버튼이 다시 그릴 때 쓰는 거래 정보: data/trade_chart.json (최근 300건)
"""
from __future__ import annotations

import asyncio
import json
import os
import secrets
import time
from datetime import datetime, timedelta, timezone
from zoneinfo import ZoneInfo

KST = ZoneInfo("Asia/Seoul")
TF = {"2m": ("M2", 2), "3m": ("M3", 3), "5m": ("M5", 5), "10m": ("M10", 10), "1h": ("H1", 60), "2h": ("H2", 120), "4h": ("H4", 240)}
TF_KR = {t: t for t in ("2m", "3m", "5m", "10m", "1h", "2h", "4h")}   # 표기는 트레이딩뷰처럼 5m · 1h (사용자 요청)
BG, FILL, UP, DN = "#141414", "#1C262F", "#00FF00", "#F23645"      # 색 - 트레이딩뷰 화면처럼
TF_IN = {"2분": "2m", "2m": "2m", "3분": "3m", "3m": "3m", "5분": "5m", "5m": "5m", "10분": "10m", "10m": "10m",
         "1시간": "1h", "1h": "1h", "60분": "1h", "2시간": "2h", "2h": "2h", "4시간": "4h", "4h": "4h"}
DEFAULTS = {"on": True, "tfs": ["5m", "1h"]}
BARS = 100                   # 그림에 보이는 봉 수
WARM = 130                   # 120이평 · 볼린저 계산용 앞쪽 봉
KEEP = 300
MAX_ZONES = 5
BOX_MAX = 3
SESS_COL = {"asia": "#7E8CE0", "euro": "#66BB6A", "us": "#26C6DA"}


# ── 설정 ──
def cfg() -> dict:
    from services.settings_service import get_settings
    c = {**DEFAULTS, **(get_settings().get("trade_chart") or {})}
    tfs = [t for t in c.get("tfs") or [] if t in TF][:3]
    c["tfs"] = tfs or list(DEFAULTS["tfs"])
    return c


def save(patch: dict) -> None:
    from services.settings_service import get_settings, update_settings
    cur = {**DEFAULTS, **(get_settings().get("trade_chart") or {})}
    cur.update(patch)
    update_settings({"trade_chart": cur})


# ── 거래 정보 저장 (버튼으로 다시 그릴 때) ──
def _path() -> str:
    from db.session import DATA_DIR
    return os.path.join(DATA_DIR, "trade_chart.json")


def _load() -> dict:
    try:
        with open(_path(), encoding="utf-8") as f:
            d = json.load(f)
        return d if isinstance(d, dict) else {}
    except Exception:
        return {}


def _remember(ctx: dict) -> str:
    d = _load()
    ref = secrets.token_hex(4)
    d[ref] = {**ctx, "saved": time.time()}
    if len(d) > KEEP:
        for k in sorted(d, key=lambda k: d[k].get("saved", 0))[:len(d) - KEEP]:
            d.pop(k, None)
    try:
        tmp = _path() + ".tmp"
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(d, f, ensure_ascii=False)
        os.replace(tmp, _path())
    except Exception as e:
        print(f"[체결차트] 저장 실패: {e}")
    return ref


# ── 계산 ──
def _sma(xs: list[float], n: int, i: int) -> float | None:
    return sum(xs[i - n + 1:i + 1]) / n if i >= n - 1 else None


def _bb(xs: list[float], n: int, k: float, i: int) -> tuple[float, float, float] | None:
    if i < n - 1:
        return None
    w = xs[i - n + 1:i + 1]
    m = sum(w) / n
    sd = (sum((x - m) ** 2 for x in w) / n) ** 0.5
    return m, m + k * sd, m - k * sd


def _idx(bars: list[dict], ts: float, mins: int) -> float | None:
    """그 시각의 봉 위치 (그림 x)"""
    if not bars:
        return None
    if ts < bars[0]["t"]:
        return None
    for k in range(len(bars) - 1, -1, -1):
        if bars[k]["t"] <= ts:
            return float(k) if ts < bars[k]["t"] + mins * 60 else float(k)
    return None


def _sessions(t0: float, t1: float) -> list[tuple[str, float]]:
    """그 사이에 시작한 장 [(장 id, 시작 시각)] - 최근 것부터"""
    from services import grid
    out = []
    for sid in grid.SESSIONS:
        t = datetime.fromtimestamp(t1, KST)
        for _ in range(12):
            try:
                o = grid.session_open(sid, t)
            except Exception:
                break
            if o.timestamp() < t0:
                break
            out.append((sid, o.timestamp()))
            t = o - timedelta(seconds=1)
    return sorted(out, key=lambda x: -x[1])


async def _rates(aid: int, symbol: str, tf: str, t0: float, t1: float) -> list[dict]:
    from services.worker_client import worker_get
    rows = await worker_get(aid, "/rates", {"symbol": symbol, "timeframe": TF[tf][0],
                                            "from_ts": datetime.fromtimestamp(t0, timezone.utc).isoformat(),
                                            "to_ts": datetime.fromtimestamp(t1, timezone.utc).isoformat()}, timeout=20.0)
    out = []
    for r in rows:
        c = float(r.get("close") or 0)
        if not c:
            continue
        out.append({"t": int(r["time"]), "o": float(r.get("open") or 0) or c, "h": float(r["high"]), "l": float(r["low"]), "c": c})
    return sorted(out, key=lambda x: x["t"])


def _window(ctx: dict, tf: str, now: float) -> tuple[float, float]:
    """그림 끝 · 시작 - 진입(과 청산)이 다 들어가게"""
    sec = TF[tf][1] * 60
    t_in = ctx["entry"][0]
    t_last = (ctx.get("exit") or [None])[0] or t_in
    end = min(now, t_last + max(BARS // 8, 3) * sec)
    start = end - BARS * sec
    if t_in - 8 * sec < start:
        start = t_in - 8 * sec
    return start, end


async def data(ctx: dict, tf: str) -> dict | None:
    """그림에 쓸 봉 · 시가박스 · 매물대"""
    now = time.time()
    sec = TF[tf][1] * 60
    start, end = _window(ctx, tf, now)
    back = (WARM + BARS) * sec * 2 + 4 * 86400
    raw = await _rates(ctx["aid"], ctx["symbol"], tf, start - back, end + sec)
    raw = [b for b in raw if b["t"] <= end]
    if len(raw) < 20:
        return None
    k_in = next((k for k, b in enumerate(raw) if b["t"] + sec > ctx["entry"][0]), len(raw) - 1)
    first = max(0, min(len(raw) - BARS, k_in - 8))      # 봉 수로 (휴장 · 주말 빈 시간이 있어도 BARS 개)
    if len(raw) - first > BARS * 3:                    # 거래가 길어도 너무 많이는 안 그림
        first = len(raw) - BARS * 3
    cl, op = [b["c"] for b in raw], [b["o"] for b in raw]
    ind = []
    for i in range(first, len(raw)):
        bb20, bb4 = _bb(cl, 20, 2, i), _bb(op, 4, 4, i)
        ind.append({"ma20": bb20[0] if bb20 else None, "u20": bb20[1] if bb20 else None, "l20": bb20[2] if bb20 else None,
                    "u4": bb4[1] if bb4 else None, "l4": bb4[2] if bb4 else None, "ma120": _sma(cl, 120, i)})
    bars = raw[first:]
    boxes = []                                         # 시가박스 = 장 시작을 품은 1시간봉 고가 · 저가
    try:
        ss = _sessions(bars[0]["t"] - 3600, bars[-1]["t"] + sec)[:BOX_MAX]
        if ss:
            h1 = await _rates(ctx["aid"], ctx["symbol"], "1h", ss[-1][1] - 7200, max(o for _, o in ss) + 7200)
            from services import grid
            for sid, o in ss:
                b = next((c for c in h1 if c["t"] <= o < c["t"] + 3600), None)
                if b and b["t"] + 3600 <= now + 60:
                    boxes.append({"sid": sid, "name": grid.SESSIONS[sid][0], "t0": b["t"], "hi": b["h"], "lo": b["l"]})
    except Exception as e:
        print(f"[체결차트] 시가박스 실패: {e}")
    zs = []
    try:
        from services import symbols, zones
        g = symbols.group_of(ctx["symbol"])
        if g:
            r = await asyncio.wait_for(zones.compute(ctx["aid"], g["key"]), 25)
            for name, lo, hi in zones._entry_zones(r):
                zs.append((name, lo, hi))
            for z in r.get("zones") or []:
                zs.append(("매물대", z["lo"], z["hi"]))
            if r.get("ma"):
                pass                                   # 1시간 120이평은 1시간 차트의 선으로 보임
    except Exception as e:
        print(f"[체결차트] 매물대 실패: {e}")
    return {"bars": bars, "ind": ind, "boxes": boxes, "zones": zs}


def _p(v: float, digits: int) -> str:
    return f"{v:,.{digits}f}"


def _draw(ax, ctx: dict, tf: str, d: dict) -> None:
    """그림 한 칸 - 캔들 · 더블비 · 120이평 · 시가박스 · 매물대 · 진입 · 청산 · SL · TP (글자 크게)"""
    from matplotlib.patches import Rectangle
    bars, ind = d["bars"], d["ind"]
    n = len(bars)
    mins = TF[tf][1]
    dg = int(ctx.get("digits", 2))
    buy = str(ctx.get("side", "")).upper() == "BUY"
    t_in, p_in = ctx["entry"]
    ex = ctx.get("exit")
    lo = min(b["l"] for b in bars)
    hi = max(b["h"] for b in bars)
    for v in [p_in] + ([ex[1]] if ex else []):
        lo, hi = min(lo, v), max(hi, v)
    rng = hi - lo or 1.0
    far = []
    for name, v in (("SL", ctx.get("sl")), ("TP", ctx.get("tp"))):
        if v:
            if lo - rng * 0.35 <= v <= hi + rng * 0.35:
                lo, hi = min(lo, v), max(hi, v)
            else:
                far.append(f"{name} {_p(v, dg)}")
    pad = (hi - lo) * 0.06
    y0, y1 = lo - pad, hi + pad
    ax.set_facecolor(BG)
    gap = (y1 - y0) * 0.05
    labels: list[tuple] = []                       # (우선순위, x, y, 글자, 색, 크기, 오른쪽 칸인지, 굵게) - 겹치면 우선순위 낮은 것을 뺌
    R = n + 1.0                                    # 오른쪽 빈 칸 (가격 글자 자리)

    def lab(x, y, s, col, size=13, pri=5, right=False, bold=False):
        labels.append((pri, x, y, s, col, size, right, bold))

    # 매물대 - 가까운 것만 흐리게
    ref = ex[1] if ex else p_in
    zs = [z for z in d.get("zones") or [] if z[2] >= y0 and z[1] <= y1
          and (z[2] - z[1]) <= (y1 - y0) * 0.3]           # 화면의 30% 넘게 넓은 매물대는 빼고 (화면이 회색으로 덮여서)
    zs = sorted(zs, key=lambda z: min(abs(ref - z[1]), abs(ref - z[2])))[:MAX_ZONES]
    for name, zlo, zhi in zs:
        ax.add_patch(Rectangle((-1, zlo), n + 2, max(zhi - zlo, rng * 0.004), fc="#9E9E9E", alpha=0.13, lw=0, zorder=1))
        ly = min(zhi, y1 - (y1 - y0) * 0.04)               # 위쪽이 화면 밖이면 화면 안쪽에 (잘리지 않게)
        if ly > max(zlo, y0):
            lab(0, ly, f"{name} {_p(zlo, dg)}~{_p(zhi, dg)}", "#C8CBD2", 12, pri=6)
    # 시가박스
    for b in d.get("boxes") or []:
        x0 = _idx(bars, b["t0"], mins)
        if x0 is None:
            x0 = -1
        w = min(n + 1 - x0, max(60 / mins * 8, 3))       # 대략 그 장 동안 (8시간)
        col = SESS_COL.get(b["sid"], "#9E9E9E")
        ax.add_patch(Rectangle((x0 - 0.4, b["lo"]), w, b["hi"] - b["lo"], fc=col, alpha=0.10, ec=col, lw=1.2, ls="--", zorder=2))
        if y0 <= b["hi"] <= y1 - (y1 - y0) * 0.04:
            lab(max(x0, 0), b["hi"], f"{b['name']} 시가박스", col, 12, pri=5)
    # 볼린저 · 이평
    xs = list(range(n))

    def line(key, col, lw, ls="-", alpha=1.0):
        pts = [(x, ind[x][key]) for x in xs if ind[x][key] is not None]
        if pts:
            ax.plot([p[0] for p in pts], [p[1] for p in pts], color=col, lw=lw, ls=ls, alpha=alpha, zorder=4)
    line("u20", "#FFFFFF", 1.1, alpha=0.85)         # 색 고정 (사용자 요청 2026-12-19): 볼린저 20,2 흰색
    line("l20", "#FFFFFF", 1.1, alpha=0.85)
    line("u4", DN, 1.2)                             # 볼린저 4,4 (시가) 빨강
    line("l4", DN, 1.2)
    pts = [x for x in xs if ind[x]["u20"] is not None]  # 볼린저(20,2) 안쪽 채우기
    if pts:
        ax.fill_between(pts, [ind[x]["l20"] for x in pts], [ind[x]["u20"] for x in pts], color=FILL, lw=0, zorder=0.5)
    line("ma20", "#39FF14", 2.0)                    # 20이평 형광 녹색
    line("ma120", "#FF9800", 2.6)                   # 120이평 주황
    # 캔들
    for k, x in enumerate(bars):
        up = x["c"] >= x["o"]
        c = UP if up else DN
        ax.vlines(k, x["l"], x["h"], color=c, linewidth=1.0, zorder=5)
        ax.add_patch(Rectangle((k - 0.35, min(x["o"], x["c"])), 0.7, max(abs(x["c"] - x["o"]), rng * 0.002),
                               fc=c, ec=c, lw=0.3, zorder=6))
    # SL · TP
    for name, v, col in (("SL", ctx.get("sl"), "#F23645"), ("TP", ctx.get("tp"), UP)):
        if v and y0 <= v <= y1:
            ax.axhline(v, color=col, lw=1.4, ls="--", zorder=7)
            lab(R, v, f"{name} {_p(v, dg)}", col, 14, pri=3, right=True, bold=True)
    # 진입 · 청산
    xi = _idx(bars, t_in, mins)
    cin = UP if buy else DN
    if xi is not None:
        ax.scatter([xi], [p_in], marker="^" if buy else "v", s=260, color=cin, edgecolors="white", linewidths=1.2, zorder=9)
    ax.axhline(p_in, color=cin, lw=0.9, ls=":", alpha=0.9, zorder=7)
    lab(R, p_in, f"진입 {_p(p_in, dg)}", cin, 15, pri=1, right=True, bold=True)
    if ex:
        xe = _idx(bars, ex[0], mins)
        if xe is None:
            xe = n - 1
        ax.scatter([xe], [ex[1]], marker="X", s=240, color="#FFFFFF", edgecolors=BG, linewidths=1.0, zorder=9)
        if xi is not None:
            ax.plot([xi, xe], [p_in, ex[1]], color="#FFFFFF", lw=1.0, ls=":", alpha=0.7, zorder=8)
        if abs(ex[1] - p_in) < gap:                    # 진입 · 청산 가격이 붙어 있으면 한 줄로 (청산이 가려지지 않게)
            labels[:] = [z for z in labels if z[0] != 1]
            lab(R, (p_in + ex[1]) / 2, f"진입 {_p(p_in, dg)}\n청산 {_p(ex[1], dg)}", "#FFFFFF", 14, pri=1, right=True, bold=True)
        else:
            lab(R, ex[1], f"청산 {_p(ex[1], dg)}", "#FFFFFF", 15, pri=2, right=True, bold=True)
    put: list[tuple[bool, float, int]] = []
    for pri, x, y, txt, col, size, right, bold in sorted(labels, key=lambda z: z[0]):
        k = txt.count("\n") + 1                       # 줄 수 - 두 줄 글자는 그만큼 자리를 더 차지
        if any((rr == right or x > n * 0.6) and abs(y - u) < gap * (k + kk) / 2 for rr, u, kk in put):
            continue
        put.append((right, y, k))
        ax.text(x, y, txt, color=col, fontsize=size, ha="left", va="center" if right else "bottom", zorder=10, clip_on=True,
                fontweight="bold" if bold else None, bbox=dict(fc=BG, ec="none", alpha=0.8, pad=1.5))
    ax.set_ylim(y0, y1)
    ax.set_xlim(-1, n + n * 0.2)
    step = max(1, n // 6)
    fmt = "%H:%M" if mins < 60 else "%m/%d %H시"
    ax.set_xticks(range(0, n, step))
    ax.set_xticklabels([datetime.fromtimestamp(bars[k]["t"], KST).strftime(fmt) for k in range(0, n, step)],
                       color="#B2B5BE", fontsize=13)
    ax.yaxis.tick_right()
    ax.tick_params(axis="y", colors="#B2B5BE", labelsize=14)
    for sp in ax.spines.values():
        sp.set_color("#2A2E39")
    ax.grid(color="#2A2E39", linewidth=0.6)
    title = f"{ctx.get('label') or ctx['symbol']} {'매수' if buy else '매도'} {'청산' if ex else '진입'} · {TF_KR[tf]}"
    ax.set_title(title, color="#E6E8EE", fontsize=20, fontweight="bold", loc="left")
    if far:
        ax.text(0.99, 1.01, " · ".join(far) + " (화면 밖)", transform=ax.transAxes, ha="right", va="bottom",
                color="#B2B5BE", fontsize=12)


def _spec(ctx: dict, tf: str, d: dict) -> dict:
    """🦀 _draw 와 같은 그림을 Rust 에 넘길 모양 목록으로 (rust/server/src/chart.rs spec)"""
    bars, ind = d["bars"], d["ind"]
    n = len(bars)
    mins = TF[tf][1]
    dg = int(ctx.get("digits", 2))
    buy = str(ctx.get("side", "")).upper() == "BUY"
    t_in, p_in = ctx["entry"]
    ex = ctx.get("exit")
    lo = min(b["l"] for b in bars)
    hi = max(b["h"] for b in bars)
    for v in [p_in] + ([ex[1]] if ex else []):
        lo, hi = min(lo, v), max(hi, v)
    rng = hi - lo or 1.0
    far = []
    for name, v in (("SL", ctx.get("sl")), ("TP", ctx.get("tp"))):
        if v:
            if lo - rng * 0.35 <= v <= hi + rng * 0.35:
                lo, hi = min(lo, v), max(hi, v)
            else:
                far.append(f"{name} {_p(v, dg)}")
    pad = (hi - lo) * 0.06
    y0, y1 = lo - pad, hi + pad
    gap = (y1 - y0) * 0.05
    labels: list[tuple] = []
    R = n + 1.0
    it: list[dict] = []

    def lab(x, y, s, col, size=13, pri=5, right=False, bold=False):
        labels.append((pri, x, y, s, col, size, right, bold))

    ref = ex[1] if ex else p_in
    zs = [z for z in d.get("zones") or [] if z[2] >= y0 and z[1] <= y1 and (z[2] - z[1]) <= (y1 - y0) * 0.3]
    zs = sorted(zs, key=lambda z: min(abs(ref - z[1]), abs(ref - z[2])))[:MAX_ZONES]
    for name, zlo, zhi in zs:
        it.append({"type": "band", "lo": zlo, "hi": zlo + max(zhi - zlo, rng * 0.004), "x0": -1, "x1": n + 1, "color": "#9E9E9E", "alpha": 0.13})
        ly = min(zhi, y1 - (y1 - y0) * 0.04)
        if ly > max(zlo, y0):
            lab(0, ly, f"{name} {_p(zlo, dg)}~{_p(zhi, dg)}", "#C8CBD2", 12, pri=6)
    for b in d.get("boxes") or []:
        x0 = _idx(bars, b["t0"], mins)
        if x0 is None:
            x0 = -1
        w = min(n + 1 - x0, max(60 / mins * 8, 3))
        col = SESS_COL.get(b["sid"], "#9E9E9E")
        it.append({"type": "box", "x0": x0 - 0.4, "w": w, "lo": b["lo"], "hi": b["hi"], "color": col, "alpha": 0.10,
                   "edge": col, "edge_alpha": 0.10, "edge_width": 1.2, "edge_dash": "--"})
        if y0 <= b["hi"] <= y1 - (y1 - y0) * 0.04:
            lab(max(x0, 0), b["hi"], f"{b['name']} 시가박스", col, 12, pri=5)
    xs = list(range(n))
    pts = [x for x in xs if ind[x]["u20"] is not None]
    if pts:
        it.append({"type": "fill", "xs": pts, "lo": [ind[x]["l20"] for x in pts], "hi": [ind[x]["u20"] for x in pts], "color": FILL})

    def line(key, col, lw, alpha=1.0):
        ps = [[x, ind[x][key]] for x in xs if ind[x][key] is not None]
        if ps:
            it.append({"type": "poly", "pts": ps, "color": col, "width": lw, "alpha": alpha})
    line("u20", "#FFFFFF", 1.1, 0.85)
    line("l20", "#FFFFFF", 1.1, 0.85)
    line("u4", DN, 1.2)
    line("l4", DN, 1.2)
    line("ma20", "#39FF14", 2.0)
    line("ma120", "#FF9800", 2.6)
    bars_at = len(it)
    for name, v, col in (("SL", ctx.get("sl"), "#F23645"), ("TP", ctx.get("tp"), UP)):
        if v and y0 <= v <= y1:
            it.append({"type": "hline", "y": v, "color": col, "width": 1.4, "dash": "--"})
            lab(R, v, f"{name} {_p(v, dg)}", col, 14, pri=3, right=True, bold=True)
    xi = _idx(bars, t_in, mins)
    cin = UP if buy else DN
    it.append({"type": "hline", "y": p_in, "color": cin, "width": 0.9, "dash": ":", "alpha": 0.9})
    lab(R, p_in, f"진입 {_p(p_in, dg)}", cin, 15, pri=1, right=True, bold=True)
    marks = []
    if xi is not None:
        marks.append({"type": "marker", "x": xi, "y": p_in, "shape": "^" if buy else "v", "r": 13, "color": cin, "edge": "#FFFFFF", "edge_width": 1.2})
    if ex:
        xe = _idx(bars, ex[0], mins)
        if xe is None:
            xe = n - 1
        if xi is not None:
            it.append({"type": "seg", "x0": xi, "y0": p_in, "x1": xe, "y1": ex[1], "color": "#FFFFFF", "width": 1.0, "dash": ":", "alpha": 0.7})
        marks.append({"type": "marker", "x": xe, "y": ex[1], "shape": "X", "r": 11, "color": "#FFFFFF", "edge": BG, "edge_width": 1.0})
        if abs(ex[1] - p_in) < gap:
            labels[:] = [z for z in labels if z[0] != 1]
            lab(R, (p_in + ex[1]) / 2, f"진입 {_p(p_in, dg)}\n청산 {_p(ex[1], dg)}", "#FFFFFF", 14, pri=1, right=True, bold=True)
        else:
            lab(R, ex[1], f"청산 {_p(ex[1], dg)}", "#FFFFFF", 15, pri=2, right=True, bold=True)
    it += marks
    put: list[tuple[bool, float, int]] = []
    for pri, x, y, txt, col, size, right, bold in sorted(labels, key=lambda z: z[0]):
        k = txt.count("\n") + 1
        if any((rr == right or x > n * 0.6) and abs(y - u) < gap * (k + kk) / 2 for rr, u, kk in put):
            continue
        put.append((right, y, k))
        if y0 <= y <= y1:
            it.append({"type": "text", "x": x, "y": y, "s": txt, "color": col, "size": size, "bold": bold,
                       "va": "center" if right else "bottom", "bg": BG, "bg_alpha": 0.8, "clip": True})
    if far:
        it.append({"type": "atext", "x": 0.99, "y": 1.01, "s": " · ".join(far) + " (화면 밖)", "ha": "right", "color": "#B2B5BE", "size": 12})
    title = f"{ctx.get('label') or ctx['symbol']} {'매수' if buy else '매도'} {'청산' if ex else '진입'} · {TF_KR[tf]}"
    return {"bg": BG, "xlim": [-1, n + n * 0.2], "ylim": [y0, y1], "up": UP, "dn": DN,
            "bars": [{"t": b["t"], "o": b["o"], "h": b["h"], "l": b["l"], "c": b["c"]} for b in bars],
            "bar_min": rng * 0.002, "wick": 1.0, "bars_at": bars_at, "items": it,
            "xticks": {"step": max(1, n // 6), "fmt": "%H:%M" if mins < 60 else "%m/%d %H시", "size": 13},
            "ytick_size": 14, "title": {"text": title, "size": 20}}


def _png_rust(ctx: dict, panels: list[tuple[str, dict]]) -> bytes | None:
    """🦀 Rust 로 먼저 그림 - 못 그리면 None (matplotlib 으로)"""
    try:
        from services import rust_server
        return rust_server.chart("spec", {"w": 1100, "panel_h": 616, "bg": BG, "panels": [_spec(ctx, tf, d) for tf, d in panels]})
    except Exception as e:
        print(f"[체결차트] Rust 그림 실패: {e}")
        return None


def png_multi(ctx: dict, panels: list[tuple[str, dict]]) -> bytes | None:
    """여러 시간봉을 위아래로 합친 그림 한 장 (순수 계산 · 실패하면 None)"""
    try:
        import io
        import matplotlib
        matplotlib.use("Agg")
        import matplotlib.pyplot as plt
        from services.journal import _font
        _font()
        panels = [(tf, d) for tf, d in panels if d]
        if not panels:
            return None
        rs = _png_rust(ctx, panels)
        if rs:
            return rs
        fig, axs = plt.subplots(len(panels), 1, figsize=(10, 5.6 * len(panels)), dpi=110)
        fig.patch.set_facecolor(BG)
        if len(panels) == 1:
            axs = [axs]
        for ax, (tf, d) in zip(axs, panels):
            _draw(ax, ctx, tf, d)
        fig.tight_layout(h_pad=1.6)
        buf = io.BytesIO()
        fig.savefig(buf, format="png", facecolor=fig.get_facecolor())
        plt.close(fig)
        return buf.getvalue()
    except Exception as e:
        print(f"[체결차트] 그림 실패: {e}")
        return None


def png(ctx: dict, tf: str, d: dict) -> bytes | None:
    return png_multi(ctx, [(tf, d)])


LEGEND = "형광녹색 20이평 · 흰색 볼린저(20,2 · 안쪽 채움) · 빨강 볼린저(4,4 시가) · 주황 120이평 · 회색 매물대 · 점선 박스 시가박스"


def caption(ctx: dict, tfs: list[str]) -> str:
    buy = str(ctx.get("side", "")).upper() == "BUY"
    return (f"📈 {ctx.get('label') or ctx['symbol']} {'매수' if buy else '매도'} {'청산' if ctx.get('exit') else '진입'}"
            f" · {' · '.join(TF_KR[t] for t in tfs)}\n{LEGEND}")


def buttons(ref: str, tf: str) -> list:
    b = [{"text": ("· " + TF_KR[t] + " ·") if t == tf else TF_KR[t], "callback_data": f"tc:{ref}:{t}"} for t in TF]
    return [b[:4], b[4:]]                              # 분봉 한 줄 · 시간봉 한 줄 (버튼 글자 크게)


# ── 텔레그램 ──
def _tg_photo(chat_id: str, photo: bytes, cap: str, kb: list) -> bool:
    import requests
    from services.settings_service import telegram_cfg
    t = telegram_cfg()
    if not (t["bot_token"] and chat_id):
        return False
    try:
        r = requests.post(f"https://api.telegram.org/bot{t['bot_token']}/sendPhoto",
                          data={"chat_id": chat_id, "caption": cap[:1000], "disable_notification": "true",
                                "reply_markup": json.dumps({"inline_keyboard": kb})},
                          files={"photo": ("chart.png", photo, "image/png")}, timeout=30)
        if r.status_code != 200:
            print(f"[체결차트] 보내기 실패 {r.status_code}: {r.text[:200]}")
        return r.status_code == 200
    except Exception as e:
        print(f"[체결차트] 보내기 오류: {str(e).replace(t['bot_token'], '***')}")
        return False


def _tg_edit(chat_id: str, message_id: int, photo: bytes, cap: str, kb: list) -> bool:
    import requests
    from services.settings_service import telegram_cfg
    t = telegram_cfg()
    try:
        r = requests.post(f"https://api.telegram.org/bot{t['bot_token']}/editMessageMedia",
                          data={"chat_id": chat_id, "message_id": str(message_id),
                                "media": json.dumps({"type": "photo", "media": "attach://p", "caption": cap[:1000]}),
                                "reply_markup": json.dumps({"inline_keyboard": kb})},
                          files={"p": ("chart.png", photo, "image/png")}, timeout=30)
        if r.status_code != 200:
            print(f"[체결차트] 바꾸기 실패 {r.status_code}: {r.text[:200]}")
        return r.status_code == 200
    except Exception as e:
        print(f"[체결차트] 바꾸기 오류: {str(e).replace(t['bot_token'], '***')}")
        return False


def target(kind: str) -> str:
    """근거방 → 체결 알림 방 → 메인"""
    from services import rooms
    from services.settings_service import telegram_cfg
    return rooms.chat("reason") or rooms.chat_for_kind(kind) or telegram_cfg().get("chat_id") or ""


def _label(symbol: str) -> str:
    try:
        from services import symbols
        g = symbols.group_of(symbol)
        if g:
            name = g.get("label") or g.get("name") or g["key"]
            return "".join(ch for ch in str(name) if not (0x2600 <= ord(ch) < 0x2800 or ord(ch) >= 0x1F000 or ord(ch) == 0xFE0F)).strip()
    except Exception:
        pass
    return symbol


def _update(ref: str, ctx: dict) -> None:
    d = _load()
    d[ref] = {**ctx, "saved": time.time()}
    try:
        tmp = _path() + ".tmp"
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(d, f, ensure_ascii=False)
        os.replace(tmp, _path())
    except Exception as e:
        print(f"[체결차트] 저장 실패: {e}")


async def image(ctx: dict, tfs: list[str]) -> bytes | None:
    """시간봉마다 한 칸 - 위아래로 합친 그림 한 장"""
    panels = []
    for tf in tfs:
        try:
            panels.append((tf, await data(ctx, tf)))
        except Exception as e:
            print(f"[체결차트] {tf} 봉 실패: {e}")
    return await asyncio.to_thread(png_multi, ctx, panels)


def wanted(kind: str) -> bool:
    if not cfg().get("on"):
        return False
    try:
        from services import alert_level
        return not alert_level.is_off(kind)
    except Exception:
        return True


def _prep(ctx: dict) -> dict:
    return {**ctx, "label": ctx.get("label") or _label(ctx["symbol"]), "tfs": list(ctx.get("tfs") or cfg()["tfs"])}


async def send_with_text(cid: str, text: str, tag_rows: list, ctx: dict) -> bool:
    """근거 글 + 그림 한 장 + 근거 버튼 + 시간봉 버튼을 한 메시지로 (글이 길면 False - 따로 보내게)"""
    if not cid or len(text) > 1000:
        return False
    ctx = _prep(ctx)
    img = await image(ctx, ctx["tfs"])
    if not img:
        return False
    ref = _remember({**ctx, "caption": text, "tag_rows": tag_rows or []})
    return await asyncio.to_thread(_tg_photo, cid, img, text, (tag_rows or []) + buttons(ref, ctx["tfs"][0]))


async def post(ctx: dict, cid: str | None = None) -> None:
    """그림만 따로 (근거방이 없거나 근거 글이 길 때) - 위아래로 합친 한 장"""
    kind = "trade_close" if ctx.get("exit") else "trade_open"
    if not wanted(kind):
        return
    cid = cid or target(kind)
    if not cid:
        return
    ctx = _prep(ctx)
    try:
        img = await image(ctx, ctx["tfs"])
        if img:
            ref = _remember(ctx)
            await asyncio.to_thread(_tg_photo, cid, img, caption(ctx, ctx["tfs"]), buttons(ref, ctx["tfs"][0]))
    except Exception as e:
        print(f"[체결차트] 실패: {e}")


async def button(cid: str, data_: str, message_id: int | None) -> str:
    """tc:<ref>:<tf> - 맨 위 칸을 그 시간봉으로 바꿈 (아래 칸은 그대로)"""
    parts = data_.split(":")
    if len(parts) != 3 or parts[2] not in TF:
        return "알 수 없는 버튼"
    ref, tf = parts[1], parts[2]
    ctx = _load().get(ref)
    if not ctx:
        return "오래된 차트라 다시 그릴 수 없어요"
    tfs = [t for t in (ctx.get("tfs") or [ctx.get("tf") or "5m"]) if t in TF] or ["5m"]
    tfs = [tf] + tfs[1:]
    img = await image(ctx, tfs)
    if not img:
        return "봉을 받지 못했어요"
    ctx["tfs"] = tfs
    _update(ref, ctx)
    cap = ctx.get("caption") or caption(ctx, tfs)
    ok = await asyncio.to_thread(_tg_edit, cid, int(message_id or 0), img, cap, (ctx.get("tag_rows") or []) + buttons(ref, tf))
    return f"위 칸 {TF_KR[tf]}" if ok else "바꾸지 못했어요"


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    """/체결차트 · /체결차트 끄기 · 켜기 · /체결차트 5분 1시간"""
    w = (arg or "").split()
    if w and w[0] in ("끄기", "off"):
        save({"on": False})
    elif w and w[0] in ("켜기", "on"):
        save({"on": True})
    elif w:
        tfs = [TF_IN.get(x.lower()) for x in w]
        if not all(tfs):
            await live._send(client, token, cid, "❌ 시간봉은 2m · 3m · 5m · 10m · 1h · 2h · 4h 중에서 1~3개 (예: /체결차트 5m 1h)")
            return
        save({"tfs": list(dict.fromkeys(tfs))[:3], "on": True})
    c = cfg()
    await live._send(client, token, cid,
                     f"📈 <b>체결 차트</b> {'켜짐' if c['on'] else '꺼짐'} · 기본 {' · '.join(TF_KR[t] for t in c['tfs'])}\n"
                     "진입 · 청산 때 근거방 글에 그림을 붙여서 (근거방이 없으면 체결 알림 방으로 그림만)\n"
                     f"{LEGEND}\n"
                     "그림은 시간봉마다 한 칸씩 위아래로 합친 한 장 · 아래 버튼으로 맨 위 칸 시간봉을 바꿀 수 있어요.\n"
                     "<i>/체결차트 5m 1h (1~3개) · /체결차트 끄기 · 켜기</i>")
