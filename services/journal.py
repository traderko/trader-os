"""매매일지 자동 차트 (텔레그램 /일지) - 거래 묶음마다 '왼쪽 5분봉 · 오른쪽 1시간봉(5분봉과 같은 크기, 아래 RSI · DI) + 표 + 규칙 점검' 그림 한 장

── 거래 묶음 ──
  같은 계좌 · 같은 종목에서 앞 거래 청산 뒤 30분 안에 다음 진입이 있으면 한 묶음 (세션) · 4시간을 넘으면 나눔
  표의 한 줄 = 같은 방향 · 90초 안에 같이 들어가고 같이 나간 거래들 (예: SELL 0.3 (3건))

── 그림 ──
  5분봉: 첫 진입 3시간 전 ~ 마지막 청산 1시간 반 뒤 · 1시간봉: 첫 진입 4일 전 ~ 마지막 청산 10시간 뒤
  매물대 · 횡보 구간 · AM · BOB = 첫 진입 시점 기준으로 다시 계산 (services/zones.py compute, 그때 보이던 것)
  주요 가격선(전일 · 저번주 고저 · 오늘 시가) · 장마다 시가박스(첫 1시간봉) · 20 · 120 이평
  볼린저 (20,2 · 종가 - 회색) · (4,4 · 시가 - 빨강) = 더블비 · 캔들 양봉 #00FF00 · 음봉 #F23645
  진입 ▲(매수) ▼(매도) · 청산 ● · 점선 = 진입→청산 (초록 = 이익, 빨강 = 손실) · #번호 = 표의 줄

── 규칙 점검 (그림 오른쪽 아래 · 메시지) ──
  비중 1%: 한 칸(골드 10 · 나스닥 100 · 오일 1포인트) 밀리면 잔고 1% 인 랏 대비 몇 배 (services/size_rule.py)
  묶음 손실 10%: 같은 묶음 안에서 (실현 + 평가 손실)이 잔고의 몇 %까지 갔는지 - 5분봉의 가장 불리한 가격으로
  반대 방향 연속 진입: 30분 안에 매수 ↔ 매도를 바꿔 들어간 횟수 (1구간 회피 규칙 4번)
  손절 직후 재진입: 손실 청산 5분 안에 다시 들어간 횟수
  매물대 위치: 진입이 매물대 끝자락 · 중간 · 불리한 쪽 · 밖 몇 번
  잘한 것 하나 · 고칠 것 하나 (규칙으로 고름)

── 언제 ──
  /일지 = 오늘(브로커 날짜 아님 - 한국 07:00 기준 하루) · /일지 12-10 · /일지 어제
  자동: 묶음이 끝나고 60분 동안 새 진입이 없으면 그 묶음 그림을 보냄 (기본 켜짐 · /일지 자동 끄기)
  그림 그리기는 matplotlib (requirements.txt)
"""
from __future__ import annotations

import contextlib
import contextvars
import asyncio
import io
import json
import os
import time
from datetime import date, datetime, timedelta, timezone
from zoneinfo import ZoneInfo

KST = ZoneInfo("Asia/Seoul")
UTC = timezone.utc
GAP_SEC = 30 * 60            # 이만큼 비면 다른 묶음
SPAN_SEC = 4 * 3600          # 묶음이 이보다 길어지면 다음 진입부터 새 묶음 (차트가 너무 길어지지 않게)
END_SEC = 60 * 60            # 자동: 마지막 청산 뒤 이만큼 새 진입이 없으면 묶음 끝
ROW_SEC = 90                 # 같이 들어가고 나간 거래 = 한 줄
FLIP_SEC = 30 * 60
REVENGE_SEC = 5 * 60
DAY_START_H = 7              # 하루 = 한국 07:00 ~ 다음 날 07:00
MAX_ROWS = 12
STATE = "journal.json"
LOOP_SEC = 300
STEP = {"gold": 10.0, "nasdaq": 100.0, "oil": 1.0}
MIN_LOT = {"nasdaq": 0.1}                # 종목 최소 랏 (없으면 0.01)
WARN_X = 1.5
LABEL = {"gold": "골드", "nasdaq": "나스닥", "oil": "오일", "btc": "비트"}

BG, FG, GRID = "#131722", "#D1D4DC", "#2A2E39"
GRID_IN = "#1F2430"                                  # 차트 안 격자 (웹 실시간 차트와 같게)
UP, DN = "#26A69A", "#EF5350"
TL_RES, TL_SUP = "#F23645", "#26A69A"       # 자동 추세선 (하락 = 저항 · 상승 = 지지) - 웹 실시간 차트와 같은 색
C_BOX, C_RANGE, C_LV, C_OB, C_MA = "#7E8FD8", "#F0A030", "#C8B040", "#29B6F6", "#7CFC00"
C_AM_R, C_AM_S, C_BOB_U, C_BOB_D = "#FF5252", "#26C281", "#00E676", "#FF4081"
C_OB_SESS = {"아시아": "#FFD54F", "유로": "#29B6F6", "미장": "#CE93D8"}   # 장마다 시가박스 색 (노랑 · 하늘 · 보라)
C_BULL, C_BEAR = "#00FF00", "#F23645"              # 캔들 (트레이딩뷰와 같게)
C_MA120, C_BB4, C_BB20 = "#FF9800", "#B22833", "#B8B8B8"   # 120 이평 · 볼린저(4,4 시가) · 볼린저(20,2 종가)
STYLE = 10                   # 그림 모양을 바꾸면 올림 - 저장해 둔 예전 그림을 다시 그리게


# 금액 대신 R (기본) - 일지 그림 · 묶음 설명 · 카페 글 · 텔레그램 일지에 손익 금액 · 잔고 · 수익률 % 를 쓰지 않고
#   승패와 R 로만 (1R = 그 묶음 첫 거래 직전 잔고의 1% = 규칙의 비중 1%). 금액은 거래내역에만.
#   웹 일지 탭: '💵 금액 보기' 버튼을 누르면 그 화면만 금액 · % (요청마다 money=1 - money_mode)
#   카페 글 (services/cafe_post.py): 언제나 R - 금액은 절대 안 씀
#   텔레그램 일지: settings.json "journal": {"show_money": true} 면 금액 (그림 · 요약은 모드마다 따로 저장)
_MONEY: contextvars.ContextVar = contextvars.ContextVar("journal_money", default=None)


def show_money() -> bool:
    v = _MONEY.get()
    if v is not None:
        return bool(v)
    from services.settings_service import get_settings
    return bool((get_settings().get("journal") or {}).get("show_money", False))


@contextlib.contextmanager
def money_mode(on: bool | None):
    """이 안에서만 금액 모드를 정함 (None = 설정대로) - 여기서 시작한 그리기 작업도 같은 모드로 그림"""
    tok = _MONEY.set(on)
    try:
        yield
    finally:
        _MONEY.reset(tok)


R_MIN_BAL = 50.0     # 잔고가 이보다 작으면 R 을 안 씀 - $5 잔고면 1R = 5센트라 -300R 처럼 부풀어 일지 · 카페 글을 망침 (/통계 와 같은 기준)


def r_of(pnl: float, bal: float) -> float | None:
    """R = 손익 ÷ 잔고의 1%. 잔고를 모르거나 R_MIN_BAL 미만이면 None (R 생략)"""
    return pnl / (bal * 0.01) if bal and bal >= R_MIN_BAL else None


def pnl_txt(pnl: float, bal: float, money: bool | None = None) -> str:
    """금액 모드: +12.34$ (+5.0%) · R 모드: +5.0R (잔고를 모르면 이익 · 손실)"""
    if show_money() if money is None else money:
        return f"{pnl:+,.2f}$" + (f" ({pnl / bal * 100:+.1f}%)" if bal and bal > 0 else "")
    r = r_of(pnl, bal)
    if r is not None:
        return f"{r:+.2f}R"
    word = "이익" if pnl > 0 else "손실" if pnl < 0 else "본전"
    return word + (" (잔고가 작아 R 생략)" if bal and bal > 0 else "")


def _mode_sfx() -> str:
    return "" if show_money() else ".r"


# ── 설정 · 보낸 기록 ──
def _path() -> str:
    from db.session import DATA_DIR
    return os.path.join(DATA_DIR, STATE)


def _load() -> dict:
    try:
        with open(_path(), encoding="utf-8") as f:
            st = json.load(f)
    except Exception:
        st = {}
    st.setdefault("auto", True)
    st.setdefault("sent", {})
    return st


def _save(st: dict) -> None:
    tmp = _path() + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(st, f, ensure_ascii=False)
    os.replace(tmp, _path())


# ── 거래 → 묶음 · 줄 ──
def _ts(d) -> float:
    if isinstance(d, str):
        d = datetime.fromisoformat(d)
    if d.tzinfo is None:
        d = d.replace(tzinfo=UTC)
    return d.timestamp()


def sessions(trades: list[dict]) -> list[list[dict]]:
    """trades = [{open, close (epoch), side, vol, po, pc, pnl, bal, ticket}] 같은 계좌 · 같은 종목 → 묶음들"""
    out: list[list[dict]] = []
    last_close = None
    for t in sorted(trades, key=lambda x: x["open"]):
        if (out and last_close is not None and t["open"] - last_close <= GAP_SEC
                and t["open"] - out[-1][0]["open"] <= SPAN_SEC):
            out[-1].append(t)
            last_close = max(last_close, t["close"])
        else:
            out.append([t])
            last_close = t["close"]
    return out


def rows(sess: list[dict]) -> list[dict]:
    out: list[dict] = []
    for t in sorted(sess, key=lambda x: (x["open"], x["close"])):
        r = next((r for r in out[::-1] if r["side"] == t["side"] and abs(r["open"] - t["open"]) <= ROW_SEC
                  and abs(r["close"] - t["close"]) <= ROW_SEC), None)
        if r is None:
            out.append({**t, "n": 1, "ts": [t]})
        else:
            r["ts"].append(t)
            v = r["vol"] + t["vol"]
            r["po"] = (r["po"] * r["vol"] + t["po"] * t["vol"]) / v
            r["pc"] = (r["pc"] * r["vol"] + t["pc"] * t["vol"]) / v
            r["vol"], r["pnl"], r["n"] = v, r["pnl"] + t["pnl"], r["n"] + 1
            r["close"] = max(r["close"], t["close"])
    return out


def _dir(side: str) -> int:
    return 1 if side == "BUY" else -1


def excursion(r: dict, m1: list[dict]) -> tuple[float, float]:
    """(최대 이익 pt, 최대 손실 pt) - 진입 분 ~ 청산 분 1분봉 (진입 분 안의 진입 전 가격이 섞일 수 있음)"""
    d = _dir(r["side"])
    hs = [c for c in m1 if r["open"] // 60 * 60 <= c["t"] <= r["close"]]
    if not hs:
        return 0.0, 0.0
    hi, lo = max(c["h"] for c in hs), min(c["l"] for c in hs)
    fav = (hi - r["po"]) if d > 0 else (r["po"] - lo)
    adv = (r["po"] - lo) if d > 0 else (hi - r["po"])
    return max(0.0, fav), max(0.0, adv)


# ── 규칙 점검 ──
def _zone_spot(is_buy: bool, price: float, z: dict | None) -> str:
    if not z:
        return "?"
    from services.zones import _entry_zones
    zs = _entry_zones(z)
    inside = [x for x in zs if x[1] <= price <= x[2]]
    if not inside:
        return "밖"
    _, lo, hi = max(inside, key=lambda x: x[1]) if is_buy else min(inside, key=lambda x: x[2])
    f = (price - lo) / (hi - lo)
    f = f if is_buy else 1 - f
    return "끝자락" if f <= 1 / 3 else "중간" if f <= 2 / 3 else "불리"


def _sess_bal(sess: list[dict]) -> float:
    """묶음 잔고 = 먼저 청산한 거래의 직전 잔고 (1R = 이것의 1%)"""
    return next((t["bal"] for t in sorted(sess, key=lambda x: x["close"]) if t.get("bal")), 0.0) or 0.0


def review(group: str, sess: list[dict], rs: list[dict], m1: list[dict], cs: float, z: dict | None) -> dict:
    """규칙 점검 결과 {lines, bad, good, unit, bal, dd, ...}"""
    bal = _sess_bal(sess)
    step = STEP.get(group)
    unit = bal * 0.01 / (step * cs) if bal > 0 and step and cs > 0 else 0.0
    ml = MIN_LOT.get(group, 0.01)
    ueff = max(unit, ml) if unit else 0.0               # 잔고가 작으면 최소 랏 기준으로 봄
    for r in rs:
        r["x"] = r["vol"] / unit if unit else 0.0
        r["over"] = bool(ueff and r["vol"] > WARN_X * ueff + 1e-9)
    pnl = sum(t["pnl"] for t in sess)
    # 묶음 손실 최대 (실현 + 평가) - 1분봉마다 가장 불리한 가격으로
    dd, dd_t = 0.0, None
    t0, t1 = min(t["open"] for t in sess), max(t["close"] for t in sess)
    for c in m1:
        if not (t0 - 60 < c["t"] <= t1):
            continue
        end = c["t"] + 60
        real = sum(t["pnl"] for t in sess if t["close"] <= c["t"])
        flo = 0.0
        for t in sess:
            if t["open"] < end and t["close"] > c["t"]:
                worst = c["l"] if t["side"] == "BUY" else c["h"]
                flo += (worst - t["po"]) * _dir(t["side"]) * t["vol"] * cs
        v = real + flo
        if v < dd:
            dd, dd_t = v, c["t"]
    dd_pct = -dd / bal * 100 if bal > 0 else 0.0
    # 같은 방향 최대 동시 랏
    stack = 0.0
    for t in sess:
        s = sum(u["vol"] for u in sess if u["side"] == t["side"] and u["open"] <= t["open"] < u["close"])
        stack = max(stack, s)
    flips = sum(1 for a, b in zip(rs, rs[1:]) if a["side"] != b["side"] and b["open"] - a["open"] <= FLIP_SEC)
    revenge = 0
    for i, r in enumerate(rs):
        if any(p["pnl"] < 0 and 0 <= r["open"] - p["close"] <= REVENGE_SEC for p in rs[:i]):
            revenge += 1
    spots: dict[str, int] = {}
    for r in rs:
        k = _zone_spot(r["side"] == "BUY", r["po"], z)
        spots[k] = spots.get(k, 0) + 1
    big = [r for r in rs if r["over"]]
    maxx = max((r["x"] for r in rs), default=0.0)
    maxe = max((r["vol"] / ueff for r in rs), default=0.0) if ueff else 0.0
    money = show_money()
    wins, loses = sum(1 for r in rs if r["pnl"] > 0), sum(1 for r in rs if r["pnl"] < 0)
    lines = [f"거래 {len(sess)}건 · {len(rs)}줄 · {wins}승 {loses}패 · " + (f"손익 {pnl_txt(pnl, bal, True)}" if money else f"결과 {pnl_txt(pnl, bal, False)}")]
    if unit:
        lines.append(f"비중 1% = {unit:.3f}lot" + (f" (잔고 ${bal:,.0f})" if money else "") + f" · 가장 큰 진입 {maxx:.1f}배 · 너무 큰 줄 {len(big)}개")
        if unit < ml:
            lines.append(f"잔고가 작아 최소 {ml:g}lot 도 {ml / unit:.1f}% - 최소 랏 기준으로 봄")
        lines.append(f"같은 방향 최대 동시 {stack:g}lot = 1%의 {stack / unit:.1f}배")
    lines.append(f"묶음 손실 최대 {dd_pct:.1f}% (한도 10%)" + (f" · {datetime.fromtimestamp(dd_t, KST):%H:%M}" if dd_t else ""))
    lines.append(f"반대 방향 연속 진입 {flips}번 · 손절 5분 안 재진입 {revenge}번")
    if z:
        lines.append("매물대 위치: " + " · ".join(f"{k} {v}" for k, v in sorted(spots.items(), key=lambda kv: -kv[1])))
    # 고칠 것 하나 (가장 큰 문제부터)
    bad = None
    if dd_pct > 10:
        bad = f"묶음 손실이 잔고의 {dd_pct:.0f}%까지 갔어요 - 10%에서 끊었어야 해요"
    elif ueff and maxe > 3:
        bad = f"비중이 기준의 {maxe:.0f}배인 진입이 있었어요 - 랏을 {ueff:.2f}로"
    elif flips >= 3:
        bad = f"30분 안에 방향을 {flips}번 바꿨어요 - 익절은 해도 반대 진입은 쉬기"
    elif revenge >= 2:
        bad = f"손절하고 5분 안에 {revenge}번 다시 들어갔어요"
    elif spots.get("중간", 0) + spots.get("불리", 0) > spots.get("끝자락", 0):
        bad = "매물대 중간 · 불리한 쪽 진입이 끝자락보다 많았어요"
    # 잘한 것 하나: 비중을 지킨 이익 중 가장 큰 것
    ok = [r for r in rs if r["pnl"] > 0 and not r["over"]]
    best = max(ok, key=lambda r: r["pnl"], default=None)
    good = None
    if best:
        i = rs.index(best) + 1
        fav, _ = excursion(best, m1)
        good = (f"#{i} {best['side']} {best['vol']:g}lot → {pnl_txt(best['pnl'], bal, money).split(' (')[0]} ({(best['pc'] - best['po']) * _dir(best['side']):+.1f}pt)"
                + (" · 비중을 지킨 채 길게 들고 감" if fav and abs(best['pc'] - best['po']) >= 0.5 * fav else ""))
    return {"lines": lines, "bad": bad, "good": good, "unit": unit, "bal": bal, "pnl": pnl, "dd": dd_pct,
            "flips": flips, "revenge": revenge, "spots": spots, "maxx": maxx}


# ── 시가박스 (장마다 첫 1시간봉) ──
def opening_boxes(c1h: list[dict], t0: float, t1: float) -> list[tuple[str, float, float, float]]:
    from services import grid
    out, seen = [], set()
    for sid, nm in (("asia", "아시아"), ("euro", "유로"), ("us", "미장")):
        t = datetime.fromtimestamp(t1, KST)
        for _ in range(8):
            try:
                op = grid.session_open(sid, t)
            except Exception:
                break
            if op.timestamp() < t0 - 86400:
                break
            ot = op.timestamp()
            c = next((c for c in c1h if c["t"] <= ot < c["t"] + 3600), None)
            if c and (sid, c["t"]) not in seen:
                seen.add((sid, c["t"]))
                out.append((nm, ot, c["h"], c["l"]))
            t = op - timedelta(minutes=1)
    return out


# ── 그림 ──
def _font():
    import logging
    import matplotlib
    logging.getLogger("matplotlib.font_manager").setLevel(logging.ERROR)
    matplotlib.rcParams["font.family"] = ["Malgun Gothic", "NanumGothic", "Noto Sans CJK KR", "Noto Sans CJK JP",
                                          "AppleGothic", "DejaVu Sans"]
    matplotlib.rcParams["axes.unicode_minus"] = False


def _merge_levels(levels: list[tuple[str, float]], tol: float) -> list[tuple[str, float]]:
    out: list[list] = []
    for n, p in sorted(levels, key=lambda x: x[1]):
        if out and p - out[-1][2] <= tol:
            out[-1][0] += " · " + n
            out[-1][1].append(p)
        else:
            out.append([n, [p], p])
    return [(n, sum(ps) / len(ps)) for n, ps, _ in out]


def _sma(cs: list[dict], n: int = 20, key: str = "c") -> dict[int, float]:
    out, s = {}, 0.0
    for i, c in enumerate(cs):
        s += c[key]
        if i >= n:
            s -= cs[i - n][key]
        if i >= n - 1:
            out[c["t"]] = s / n
    return out


def _bb(cs: list[dict], n: int, k: float, key: str) -> tuple[dict, dict]:
    """볼린저 위 · 아래 {t: 값} (표준편차는 모집단 - 트레이딩뷰와 같게)"""
    up, dn = {}, {}
    for i in range(n - 1, len(cs)):
        w = [cs[j][key] for j in range(i - n + 1, i + 1)]
        m = sum(w) / n
        sd = (sum((x - m) ** 2 for x in w) / n) ** 0.5
        up[cs[i]["t"]], dn[cs[i]["t"]] = m + k * sd, m - k * sd
    return up, dn


def _rma(src: list, n: int) -> list:
    """트레이딩뷰 ta.rma - 처음 n 개 단순평균, 그 뒤 1/n 지수평균"""
    out, prev, win = [None] * len(src), None, []
    for i, v in enumerate(src):
        if prev is None:
            if v is None:
                win = []
                continue
            win.append(v)
            win = win[-n:]
            if len(win) == n:
                prev = sum(win) / n
                out[i] = prev
        else:
            prev = (v or 0) / n + prev * (1 - 1 / n)
            out[i] = prev
    return out


TL = {"L": 5, "R": 5, "max": 2, "brk": 0.15}


def auto_trendlines(cs: list[dict], upto: int | None = None) -> list[dict]:
    """자동 추세선 - 트뷰 zones_box.pine '추세선 (자동)' · 웹 실시간 차트와 같은 규칙
    변곡(왼쪽 · 오른쪽 5봉) 고점이 바로 전 고점보다 낮으면 이은 하락 추세선(side 1, 저항) · 저점이 높아지면 상승 추세선(-1, 지지)
    끝난 봉 종가가 선을 ATR(14) × 0.15 넘게 넘으면 지움 · 방향마다 최근 2개. upto = 이 봉 번호까지만 보고 (그 시점 기준)
    → [{side, i1, p1, i2, p2}] (봉 번호는 cs 기준)"""
    n = len(cs) if upto is None else min(len(cs), upto + 1)
    L, R, mx, brk = TL["L"], TL["R"], TL["max"], TL["brk"]
    tr = [None] + [max(cs[i]["h"] - cs[i]["l"], abs(cs[i]["h"] - cs[i - 1]["c"]), abs(cs[i]["l"] - cs[i - 1]["c"])) for i in range(1, n)]
    atr = _rma(tr, 14)
    out: list[dict] = []
    ph = pl = None

    def is_ph(i):
        h = cs[i]["h"]
        return all((cs[k]["h"] < h) if k < i else (cs[k]["h"] <= h) for k in range(i - L, i + R + 1) if k != i)

    def is_pl(i):
        lo = cs[i]["l"]
        return all((cs[k]["l"] > lo) if k < i else (cs[k]["l"] >= lo) for k in range(i - L, i + R + 1) if k != i)

    def add(side, a, b):
        out.append({"side": side, "i1": a[0], "p1": a[1], "i2": b[0], "p2": b[1]})
        same = [x for x in out if x["side"] == side]
        if len(same) > mx:
            out.remove(same[0])

    for j in range(L + R, n):
        i = j - R
        if is_ph(i):
            p = (i, cs[i]["h"])
            if ph and p[1] < ph[1]:
                add(1, ph, p)
            ph = p
        if is_pl(i):
            p = (i, cs[i]["l"])
            if pl and p[1] > pl[1]:
                add(-1, pl, p)
            pl = p
        gap = brk * (atr[j] or 0)
        for t in list(out):
            y = t["p1"] + (t["p2"] - t["p1"]) * (j - t["i1"]) / (t["i2"] - t["i1"])
            if (t["side"] == 1 and cs[j]["c"] > y + gap) or (t["side"] == -1 and cs[j]["c"] < y - gap):
                out.remove(t)
    return out


def _tl_window(full: list[dict], win: list[dict]) -> list[dict]:
    """그림 구간(win)의 마지막 봉 기준 자동 추세선 → win 봉 번호로"""
    if not win:
        return []
    idx = {c["t"]: i for i, c in enumerate(full)}
    a, b = idx.get(win[0]["t"]), idx.get(win[-1]["t"])
    if a is None or b is None:
        return []
    return [{**t, "i1": t["i1"] - a, "i2": t["i2"] - a} for t in auto_trendlines(full, b)]


# 아래 RSI · DI 칸 - 웹 실시간 차트(LVS)와 같은 계산 · 색 (사용자 트뷰 'Perfect RSI + DI(Scaling) Setup V1')
OSC = {"rsi": "#7E57C2", "plus": "#00E676", "minus": "#F23645", "gray": "#787B86", "band": "#9C27B0"}


def osc(cs: list[dict]) -> dict:
    """{rsi:{t:v}, di:{t:v}, bbu, bbl, bbm} - RSI 14 (ta.rsi) · DI = 100 × (종가 − SMA14) / SMA14 · DI 볼린저 20, 2"""
    cl = [c["c"] for c in cs]
    up = [None] + [max(cl[i] - cl[i - 1], 0) for i in range(1, len(cl))]
    dn = [None] + [-min(cl[i] - cl[i - 1], 0) for i in range(1, len(cl))]
    u, d = _rma(up, 14), _rma(dn, 14)
    rsi = {}
    for i, c in enumerate(cs):
        if u[i] is None or d[i] is None:
            continue
        rsi[c["t"]] = 100.0 if d[i] == 0 else 0.0 if u[i] == 0 else 100 - 100 / (1 + u[i] / d[i])
    sma = _sma(cs, 14)
    dis = [{"t": c["t"], "c": 100 * (c["c"] - sma[c["t"]]) / sma[c["t"]]} for c in cs if c["t"] in sma and sma[c["t"]]]
    bbu, bbl = _bb(dis, 20, 2, "c")
    return {"rsi": rsi, "di": {x["t"]: x["c"] for x in dis}, "bbu": bbu, "bbl": bbl, "bbm": _sma(dis, 20)}


def _osc_panel(ax, cs: list[dict], o: dict, kind: str, tf_sec: int, last: bool):
    """1시간봉 아래 RSI · DI 칸 (봉 번호는 위 캔들 칸과 같게)"""
    n = len(cs)
    ax.set_facecolor(BG)
    for sp in ax.spines.values():
        sp.set_color(GRID)
    ax.tick_params(colors=FG, labelsize=10)
    ax.grid(axis="x", color=GRID_IN, lw=0.5)
    ax.yaxis.tick_right()
    ax.set_xlim(-0.5, n - 0.5)
    v = [o[kind].get(c["t"]) for c in cs]
    xs = [i for i in range(n) if v[i] is not None]
    if kind == "rsi":
        ob, os_, mid = 70, 30, 50
        ys = [v[i] for i in xs] or [50]
        y0, y1 = min(25, min(ys) - 3), max(75, max(ys) + 3)
        ax.axhspan(os_, ob, color=OSC["band"], alpha=0.10, lw=0)
        if xs:
            ax.fill_between(xs, [max(v[i], ob) for i in xs], ob, color=OSC["minus"], alpha=0.45, lw=0)
            ax.fill_between(xs, [min(v[i], os_) for i in xs], os_, color=OSC["plus"], alpha=0.45, lw=0)
        for lv_, al in ((ob, 1), (mid, 0.5), (os_, 1)):
            ax.axhline(lv_, color=OSC["gray"], lw=0.8, ls=(0, (4, 4)), alpha=al)
        if xs:
            ax.plot(xs, [v[i] for i in xs], color=OSC["rsi"], lw=1.3)
        ax.set_yticks([30, 50, 70])
        nm = "RSI 14"
    else:
        ys = [v[i] for i in xs] or [0]
        bu = [o["bbu"].get(c["t"]) for c in cs]
        bl = [o["bbl"].get(c["t"]) for c in cs]
        bm = [o["bbm"].get(c["t"]) for c in cs]
        allv = ys + [x for x in bu + bl if x is not None]
        y0, y1 = min(-1.3, min(allv) * 1.08), max(1.3, max(allv) * 1.08)
        ax.axhspan(-1, 1, color=OSC["band"], alpha=0.10, lw=0)
        if xs:
            ax.fill_between(xs, [max(v[i], 1) for i in xs], 1, color=OSC["minus"], alpha=0.45, lw=0)
            ax.fill_between(xs, [min(v[i], -1) for i in xs], -1, color=OSC["plus"], alpha=0.45, lw=0)
        for lv_, ls, al in ((1, "-", 1), (0.5, (0, (4, 4)), 1), (0, (0, (4, 4)), 0.5), (-0.5, (0, (4, 4)), 1), (-1, "-", 1)):
            ax.axhline(lv_, color=OSC["gray"], lw=0.8, ls=ls, alpha=al)
        for arr, col, al in ((bu, "#FFFFFF", 0.9), (bl, "#FFFFFF", 0.9), (bm, "#FFFFFF", 0.25)):
            bx = [i for i in range(n) if arr[i] is not None]
            if bx:
                ax.plot(bx, [arr[i] for i in bx], color=col, lw=0.8, alpha=al)
        # 0 위 초록 · 아래 빨강 (선 조각마다 색)
        for a, b in zip(xs, xs[1:]):
            if b != a + 1:
                continue
            ax.plot([a, b], [v[a], v[b]], color=OSC["plus"] if v[b] >= 0 else OSC["minus"], lw=1.8, solid_capstyle="round")
        ax.set_yticks([-1, 0, 1])
        nm = "DI 14"
    ax.set_ylim(y0, y1)
    if xs:
        lv_ = v[xs[-1]]
        col = OSC["rsi"] if kind == "rsi" else (OSC["plus"] if lv_ >= 0 else OSC["minus"])
        ax.text(1.0, lv_, f" {lv_:.2f} ", transform=ax.get_yaxis_transform(), color="white", fontsize=10, va="center", ha="left",
                clip_on=False, bbox={"boxstyle": "square,pad=0.2", "fc": col, "ec": "none"})
    ax.text(0.005, 0.95, nm, transform=ax.transAxes, color="#8A8F9C", fontsize=11, va="top", ha="left")
    ts = [c["t"] for c in cs]
    step = max(1, n // 5)
    ticks = list(range(0, n, step))
    ax.set_xticks(ticks)
    if last:
        ax.set_xticklabels([datetime.fromtimestamp(ts[i], KST).strftime("%m/%d %H시") for i in ticks])
    else:
        ax.set_xticklabels([])


def indicators(cs: list[dict]) -> dict:
    """20 · 120 이평, 볼린저 20,2(종가) · 4,4(시가)"""
    xs = []
    for i, c in enumerate(cs):
        o = c.get("o") if c.get("o") is not None else (cs[i - 1]["c"] if i else c["c"])
        xs.append({**c, "o": o})
    u20, d20 = _bb(xs, 20, 2, "c")
    u4, d4 = _bb(xs, 4, 4, "o")
    return {"ma20": _sma(xs, 20), "ma120": _sma(xs, 120), "bb20u": u20, "bb20l": d20, "bb4u": u4, "bb4l": d4}


def _near_ext(lo: float, hi: float, z: dict | None, levels, oboxes, t_from: float, ext: float) -> tuple[float, float]:
    """캔들 범위 바로 위 · 아래의 가장 가까운 매물대 · 횡보 · AM · 시가박스 · 주요 가격선이 보이게 넓힘 (각 방향 ext 까지만)"""
    spans: list[tuple[float, float]] = []
    for q in (z or {}).get("am") or []:
        spans.append((q["lo"], q["hi"]))
    for b in (z or {}).get("boxes") or []:
        spans.append((b["lo"], b["hi"]))
    for _nm, ot, h, l in oboxes or []:
        if ot >= t_from:
            spans.append((l, h))
    for _nm, p in levels or []:
        spans.append((p, p))
    up = [s for s in spans if s[0] > hi and s[0] - hi <= ext]
    dn = [s for s in spans if s[1] < lo and lo - s[1] <= ext]
    if up:
        a, b = min(up, key=lambda s: s[0])
        hi = min(b, hi + ext)
    if dn:
        a, b = max(dn, key=lambda s: s[1])
        lo = max(a, lo - ext)
    return lo, hi


def _panel(ax, cs: list[dict], tf_sec: int, z: dict | None, levels, oboxes, rs: list[dict], group: str, title: str,
           show_labels: bool, ob_from: float = 0.0, ind: dict | None = None, tl: list[dict] | None = None,
           near: bool = False):
    from matplotlib.patches import Rectangle
    n = len(cs)
    if n == 0:
        ax.text(0.5, 0.5, "봉 없음", color=FG, transform=ax.transAxes, ha="center")
        return
    ts = [c["t"] for c in cs]

    def xi(t: float) -> float:
        """시각 → 봉 번호 (봉 사이는 비례)"""
        import bisect
        i = bisect.bisect_right(ts, t) - 1
        if i < 0:
            return -0.5
        return i + min(1.0, (t - ts[i]) / tf_sec) - 0.5

    lo = min(c["l"] for c in cs)
    hi = max(c["h"] for c in cs)
    for r in rs:
        lo, hi = min(lo, r["po"], r["pc"]), max(hi, r["po"], r["pc"])
    # 120 이평이 조금 벗어나 있으면 보이게 넓힘 (캔들 폭의 절반까지만 - 캔들이 납작해지지 않게)
    ind = ind if ind is not None else indicators(cs)
    m120 = [ind["ma120"][c["t"]] for c in cs if c["t"] in ind["ma120"]]
    base = hi - lo
    if m120:
        ext = base * (0.2 if near else 0.5)          # 1시간봉은 캔들이 크게 보이는 게 먼저
        lo, hi = max(min(lo, min(m120)), lo - ext), min(max(hi, max(m120)), hi + ext)
    if near:                                         # 1시간봉: 바로 위 · 아래 매물대 · 주요 가격선이 보이게 (캔들 폭의 30%까지)
        lo, hi = _near_ext(lo, hi, z, levels, oboxes, ob_from, base * 0.3)
    pad = (hi - lo) * 0.06 or 1.0
    y0, y1 = lo - pad, hi + pad
    # 오른쪽 안쪽 이름표 (겹치면 건너뜀)
    used: list[float] = []
    gap = (y1 - y0) * 0.035

    def tag(y: float, text: str, col: str):
        y = min(max(y, y0 + gap * 0.5), y1 - gap * 0.5)
        if any(abs(y - u) < gap for u in used):
            return
        used.append(y)
        ax.text(n - 1.2, y, text, color=col, fontsize=11, ha="right", va="center", zorder=7, clip_on=True,
                bbox={"boxstyle": "round,pad=0.15", "fc": BG, "ec": "none", "alpha": 0.75})

    def box(a: float, b: float, lo_: float, hi_: float, col: str, alpha: float, dash: bool, news: bool = False):
        """웹 실시간 차트(JvBoxes)와 같게: 연한 칠 · 테두리 · 가운데 연한 실선"""
        ax.add_patch(Rectangle((a, lo_), b - a, hi_ - lo_, fill=True, fc=col, alpha=alpha / 3 if news else alpha, lw=0, zorder=1))
        ax.add_patch(Rectangle((a, lo_), b - a, hi_ - lo_, fill=False, ec=col, alpha=0.9, lw=1.0,
                               ls=(0, (4, 3)) if (dash or news) else "-", zorder=1))
        ax.plot([a, b], [(lo_ + hi_) / 2] * 2, color=col, alpha=0.4, lw=0.9, zorder=1)

    # 시가박스 (장마다 색 점선)
    for nm, ot, h, l in oboxes:
        if ot < ob_from or ot > ts[-1] + tf_sec or ot + 86400 < ts[0] or h < y0 or l > y1:
            continue
        a, b = max(-0.5, xi(ot)), min(n - 0.5, xi(ot + 86400))
        co = C_OB_SESS.get(nm, C_OB)
        box(a, b, l, h, co, 0.10, True)
        ax.text(a + 0.3, min(h, y1), f"{nm} 시가박스", color=co, fontsize=11, va="top", zorder=7, clip_on=True,
                bbox={"boxstyle": "round,pad=0.15", "fc": BG, "ec": "none", "alpha": 0.75})
    # AM · BOB · 매물대 · 횡보 (테두리 + 오른쪽 이름표 - 겹치면 앞의 것 우선)
    if z:
        for k, zs in (("AM", z.get("am") or []), ("BOB", z.get("bob") or [])):
            for q in zs:
                if q["hi"] < y0 or q["lo"] > y1:
                    continue
                a = max(-0.5, xi(q["t"]))
                if k == "AM":
                    col, nm = (C_AM_R, "AM 저항") if q["side"] == 1 else (C_AM_S, "AM 지지")
                else:
                    col, nm = (C_BOB_U, "BOB ▲") if q["side"] == 1 else (C_BOB_D, "BOB ▼")
                news = bool(q.get("news"))
                box(a, n - 0.5, q["lo"], q["hi"], col, 0.20, False, news)
                tag((q["hi"] + q["lo"]) / 2, nm + (" 뉴스" if news else "") + " " + datetime.fromtimestamp(q["t"], KST).strftime("%m/%d %H시"),
                    col)
        for b in z.get("boxes") or []:
            if b["hi"] < y0 or b["lo"] > y1:
                continue
            a = max(-0.5, xi(b["t0"]))
            rg = bool(b.get("range"))
            col = C_RANGE if rg else C_BOX
            box(a, n - 0.5, b["lo"], b["hi"], col, 0.05 if rg else 0.20, rg)
            if rg:
                tag(b["hi"], "횡보 위끝", col)
                tag(b["lo"], "횡보 아래끝", col)
            else:
                tag((b["hi"] + b["lo"]) / 2, "매물대", col)
    # 캔들
    for i, c in enumerate(cs):
        o = c.get("o") if c.get("o") is not None else (cs[i - 1]["c"] if i else c["c"])
        cl = c["c"] if c.get("c") is not None else o
        col = C_BULL if cl >= o else C_BEAR
        ax.vlines(i, c["l"], c["h"], color=col, lw=0.8)
        ax.add_patch(Rectangle((i - 0.35, min(o, cl)), 0.7, max(abs(cl - o), (y1 - y0) * 0.0015), fc=col, ec=col, lw=0.4))
    # 볼린저 · 이평
    for k, col, lw, al in (("bb20u", C_BB20, 0.9, 1.0), ("bb20l", C_BB20, 0.9, 1.0), ("bb4u", C_BB4, 0.9, 1.0),
                           ("bb4l", C_BB4, 0.9, 1.0), ("ma120", C_MA120, 1.6, 1.0), ("ma20", C_MA, 1.6, 1.0)):
        v = [ind[k].get(c["t"]) for c in cs]
        xs = [i for i in range(n) if v[i] is not None]
        if xs:
            ax.plot(xs, [v[i] for i in xs], color=col, lw=lw, alpha=al)
    # 주요 가격선
    for nm, p in levels:
        if y0 <= p <= y1:
            ax.axhline(p, color=C_LV, lw=0.9, ls=(0, (3, 3)))
            if show_labels:
                ax.text(n - 0.5, p, f" {nm} {_fmt(p, group)}", color=C_LV, fontsize=12, va="center", ha="left", clip_on=False)
    # 거래
    for k, r in enumerate(rs, 1):
        xa, xb = xi(r["open"]), xi(r["close"])
        if xb < -0.5 or xa > n - 0.5:
            continue
        win = r["pnl"] >= 0
        ax.plot([xa, xb], [r["po"], r["pc"]], color=UP if win else DN, lw=1.2, ls="--", alpha=0.9)
        ax.scatter([xa], [r["po"]], marker="^" if r["side"] == "BUY" else "v", s=170 if r["n"] == 1 else 240,
                   color="#4CAF50" if r["side"] == "BUY" else "#FF5252", edgecolors="white", linewidths=0.6, zorder=5)
        ax.scatter([xb], [r["pc"]], marker="o", s=55, color="white", zorder=5)
        if not show_labels:                          # 번호는 5분봉에만 (1시간봉은 겹쳐서)
            ax.text(xa, r["po"], f" #{k}", color="white", fontsize=12, va="bottom" if r["side"] == "BUY" else "top", zorder=6)
    # 자동 추세선 (오른쪽 끝까지 늘림)
    for t in tl or []:
        k = (t["p2"] - t["p1"]) / (t["i2"] - t["i1"])
        xe = n - 0.5
        ax.plot([t["i1"], xe], [t["p1"], t["p1"] + k * (xe - t["i1"])], color=TL_RES if t["side"] == 1 else TL_SUP, lw=2, alpha=0.95, zorder=4,
                solid_capstyle="round")
    ax.set_xlim(-0.5, n - 0.5)
    ax.set_ylim(y0, y1)
    ax.set_facecolor(BG)
    ax.grid(color=GRID_IN, lw=0.6)
    ax.tick_params(colors=FG, labelsize=11)
    for s in ax.spines.values():
        s.set_color(GRID)
    ax.yaxis.tick_left()
    step = max(1, n // (8 if tf_sec < 3600 else 5))
    ticks = list(range(0, n, step))
    fmt = "%H:%M" if tf_sec < 3600 else "%m/%d %H시"
    ax.set_xticks(ticks)
    ax.set_xticklabels([datetime.fromtimestamp(ts[i], KST).strftime(fmt) for i in ticks])
    ax.set_title(title, color=FG, fontsize=14, loc="left")


def _fmt(p: float, group: str) -> str:
    return f"{p:,.2f}" if group in ("gold", "oil") else f"{p:,.1f}"


# 그림 배치 (인치) - 왼쪽 5분봉 · 오른쪽 1시간봉을 같은 크기로 (1시간봉이 5분봉만큼 크게 - 그림은 세로로 길어짐)
#   윗줄: 5분봉 | 1시간봉  ·  가운데줄: 거래 표 | RSI · DI (1시간봉 아래)  ·  맨 아래: 규칙 점검
FIG_W = 20.1                                 # 그림 너비 (오른쪽 끝 2.3인치 = 가격선 이름표 자리)
AX_L, COL_W, COL_GAP = 0.81, 8.2, 0.6        # 왼쪽 여백 · 차트 너비(둘 다 같게) · 두 차트 사이
CH_H = 7.4                                   # 5분봉 · 1시간봉 높이 (둘 다 같게)
FIG_TOP, ROW2_H, RULES_H = 0.9, 3.6, 3.5     # 제목 자리 · 가운데줄 높이 · 규칙 점검 높이
OSC_H, OSC_GAP = 1.4, 0.12                   # RSI · DI 높이 · 둘 사이


def _layout() -> tuple[float, dict]:
    """(그림 높이 인치, {이름: [왼쪽, 아래, 너비, 높이] (그림 비율)})"""
    y2 = FIG_TOP + CH_H + 0.75                       # 가운데줄 위 (5분봉 · 1시간봉 x 축 글자 자리)
    y3 = y2 + ROW2_H + 0.25
    fig_h = y3 + RULES_H + 0.25
    xr = AX_L + COL_W + COL_GAP
    spec = {"a5": (AX_L, FIG_TOP, COL_W, CH_H), "a1": (xr, FIG_TOP, COL_W, CH_H),
            "rsi": (xr, y2, COL_W, OSC_H), "di": (xr, y2 + OSC_H + OSC_GAP, COL_W, OSC_H),
            "tb": (AX_L, y2, COL_W, ROW2_H), "rl": (AX_L, y3, 2 * COL_W + COL_GAP, RULES_H)}
    return fig_h, {k: [x / FIG_W, 1 - (y + h) / fig_h, w / FIG_W, h / fig_h] for k, (x, y, w, h) in spec.items()}


H1_MIN, H1_MAX = 12, 60   # 일지 그림 1시간봉: 첫 진입 전 최소 · 최대 몇 봉 (그 사이는 거래일 시작 2봉 전부터)
H1_BARS = 40              # 1시간봉 차트가 넓어서 봉이 이보다 적으면 굵게 늘어나 보임 → 최소 이만큼은 보이게 앞쪽 봉을 더 넣음 (H1_MAX 까지)


def render(group: str, sess: list[dict], rs: list[dict], c5: list[dict], c1h: list[dict], z: dict | None,
           levels: list[tuple[str, float]], oboxes, rv: dict, acc_name: str, m1: list[dict] | None = None) -> bytes:
    """일지 그림 PNG - 🦀 Rust 로 먼저 (services/rsplot.py 가 아래 그리기 호출을 적어 넘김) · 안 되면 matplotlib"""
    args = (group, sess, rs, c5, c1h, z, levels, oboxes, rv, acc_name, m1)
    try:
        from services import rsplot, rust_server
        if rust_server.available():
            return _render(rsplot, *args)
    except Exception as e:
        print(f"[journal] Rust 그림 실패 (matplotlib 으로): {e}")
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt
    _font()
    return _render(plt, *args)


def _render(plt, group: str, sess: list[dict], rs: list[dict], c5: list[dict], c1h: list[dict], z: dict | None,
            levels: list[tuple[str, float]], oboxes, rv: dict, acc_name: str, m1: list[dict] | None = None) -> bytes:
    """그리기 - plt 는 matplotlib.pyplot 또는 services.rsplot (같은 호출)"""
    t0, t1 = min(t["open"] for t in sess), max(t["close"] for t in sess)
    w5 = [c for c in c5 if t0 - 3 * 3600 <= c["t"] <= t1 + 5400][-420:]
    # 1시간봉: 그 거래일 시작 조금 전 ~ 청산 뒤 8시간 (트레이딩뷰에서 오늘 봉이 크게 보이게 찍는 것처럼)
    #   진입 전 최소 H1_MIN 봉 · 최대 H1_MAX 봉 (예전 4일 · 130봉은 봉이 너무 작았음)
    i0 = next((i for i, c in enumerate(c1h) if c["t"] + 3600 > t0), len(c1h))
    ds = day_range(trading_day(datetime.fromtimestamp(t0, KST)))[0]
    i_ds = next((i for i, c in enumerate(c1h) if c["t"] >= ds), i0)
    a1_ = max(0, i0 - H1_MAX, min(i_ds - 2, i0 - H1_MIN))
    n_end = sum(1 for c in c1h if c["t"] <= t1 + 8 * 3600)
    a1_ = max(0, i0 - H1_MAX, min(a1_, n_end - H1_BARS))
    w1 = c1h[a1_:n_end]
    atr = (z or {}).get("atr") or 0
    lv = _merge_levels(levels, 0.3 * atr if atr else 0)
    fig_h, R = _layout()
    fig = plt.figure(figsize=(FIG_W, fig_h), dpi=100, facecolor=BG)
    a5, a1, ar1, ad1 = (fig.add_axes(R[k]) for k in ("a5", "a1", "rsi", "di"))     # 왼쪽 5분봉 · 오른쪽 1시간봉 (아래로 RSI · DI)
    d0, d1 = datetime.fromtimestamp(t0, KST), datetime.fromtimestamp(t1, KST)
    lab = LABEL.get(group, group)
    _panel(a5, w5, 300, z, lv, oboxes, rs, group, f"{lab} · 5분", False, ind=indicators(c5), tl=_tl_window(c5, w5))
    _panel(a1, w1, 3600, z, lv, oboxes, rs, group, f"{lab} · 1시간", True, ob_from=t0 - 86400, ind=indicators(c1h), tl=_tl_window(c1h, w1),
           near=True)
    a1.set_xticklabels([])
    o1 = osc(c1h)
    _osc_panel(ar1, w1, o1, "rsi", 3600, False)
    _osc_panel(ad1, w1, o1, "di", 3600, True)
    pnl = rv["pnl"]
    wd = "월화수목금토일"[d0.weekday()]
    money = show_money()
    fig.suptitle(f"{acc_name} · {lab} · {d0:%m/%d}({wd}) {d0:%H:%M} ~ {d1:%H:%M} · {len(sess)}건 · {pnl_txt(pnl, rv['bal'], money)}",
                 color=UP if pnl >= 0 else DN, fontsize=16, x=0.02, ha="left", y=1 - 0.13 / fig_h)
    # 표
    at = fig.add_axes(R["tb"])
    at.axis("off")
    r1 = r_of(1.0, rv["bal"])                             # 1달러가 몇 R (잔고를 모르거나 작으면 None → 이익/손실만 - R 모드에서 금액이 새지 않게)
    hdr = ["#", "진입 → 청산", "방향 · 랏", "손익 $" if money else "R" if r1 is not None else "결과", "pt", "최대 이익", "최대 손실", "1% 대비"]
    rcell = ((lambda v: f"{v:+,.2f}") if money else (lambda v: f"{v * r1:+.2f}") if r1 is not None
             else (lambda v: "이익" if v > 0 else "손실" if v < 0 else "본전"))
    show = list(enumerate(rs, 1))
    if len(show) > MAX_ROWS:
        show = show[:MAX_ROWS // 2] + [None] + show[-(MAX_ROWS // 2 - 1):]
    cells, colors = [], []
    for it in show:
        if it is None:
            cells.append(["…", f"{len(rs) - MAX_ROWS + 1}줄 생략", "", "", "", "", "", ""])
            colors.append([FG] * 8)
            continue
        k, r = it
        fav, adv = excursion(r, m1 or c5)
        pt = (r["pc"] - r["po"]) * _dir(r["side"])
        cells.append([f"#{k}", f"{datetime.fromtimestamp(r['open'], KST):%H:%M} → {datetime.fromtimestamp(r['close'], KST):%H:%M}",
                      f"{r['side']} {r['vol']:g}" + (f" ({r['n']}건)" if r["n"] > 1 else ""), rcell(r["pnl"]), f"{pt:+.1f}",
                      f"+{fav:.1f}", f"-{adv:.1f}", f"{r['x']:.1f}배" if r.get("x") else "-"])
        c = UP if r["pnl"] >= 0 else DN
        colors.append([FG, FG, "#4CAF50" if r["side"] == "BUY" else "#FF5252", c, c, UP, DN,
                       DN if r.get("over") else FG])
    tb = at.table(cellText=cells, colLabels=hdr, loc="upper left", cellLoc="center",
                  colWidths=[0.05, 0.19, 0.16, 0.11, 0.1, 0.12, 0.12, 0.1])
    tb.auto_set_font_size(False)
    tb.set_fontsize(12)
    tb.scale(1, 1.4)
    for (i, j), cell in tb.get_celld().items():
        cell.set_edgecolor(GRID)
        cell.set_facecolor("#1E222D" if i == 0 else BG)
        cell.get_text().set_color(FG if i == 0 else colors[i - 1][j])
    # 규칙 점검
    ar = fig.add_axes(R["rl"])
    ar.axis("off")
    txt = "규칙 점검\n" + "\n".join("· " + s for s in rv["lines"])
    ar.text(0, 1, txt, color=FG, fontsize=13, va="top", linespacing=1.6)
    y = 1 - (len(rv["lines"]) + 1.6) * 0.1
    if rv.get("good"):
        ar.text(0, y, "잘한 것: " + rv["good"], color=UP, fontsize=13, va="top", wrap=True)
        y -= 0.12
    if rv.get("bad"):
        ar.text(0, y, "고칠 것: " + rv["bad"], color=DN, fontsize=13, va="top", wrap=True)
    buf = io.BytesIO()
    fig.savefig(buf, format="png", facecolor=BG)
    plt.close(fig)
    return buf.getvalue()


# ── 데이터 모으기 ──
async def _trades(day_from: float, day_to: float, aid: int | None = None) -> dict[tuple[int, str], list[dict]]:
    """(계좌, 종목 묶음) → 거래들 - 청산이 이 기간 안 (보관한 계좌 빼고)"""
    from sqlalchemy import select
    from db.session import AsyncSessionLocal
    from db.models.trade import Trade
    from db.models.account import Account
    from services import symbols
    out: dict[tuple[int, str], list[dict]] = {}
    async with AsyncSessionLocal() as db:
        q = (select(Trade).join(Account).where(Account.archived == False)  # noqa: E712
             .where(Trade.close_time >= datetime.fromtimestamp(day_from, UTC)).where(Trade.close_time < datetime.fromtimestamp(day_to, UTC)))
        if aid:
            q = q.where(Trade.account_id == aid)
        for t in (await db.execute(q)).scalars().all():
            g = symbols.group_of(t.symbol or "")
            if not g or t.open_time is None or t.close_time is None:
                continue
            out.setdefault((t.account_id, g["key"]), []).append({
                "id": t.id, "ticket": t.ticket, "open": _ts(t.open_time), "close": _ts(t.close_time), "side": (t.position or "").upper(),
                "vol": float(t.volume or 0), "po": float(t.price_open or 0), "pc": float(t.price_close or 0),
                "pnl": float(t.profit or 0) + float(t.commission or 0), "bal": float(t.balance_before or 0), "magic": t.magic})
    return out


async def _m1(aid: int, group: str, t0: float, t1: float) -> list[dict]:
    """1분봉 (최대 이익 · 손실, 묶음 손실 계산용) - 워커 /rates M1"""
    from services.worker_client import worker_get
    rows_ = await worker_get(aid, "/rates", {"symbol": group, "timeframe": "M1",
                                             "from_ts": datetime.fromtimestamp(t0, UTC).isoformat(),
                                             "to_ts": datetime.fromtimestamp(t1, UTC).isoformat()})
    out = [{"t": int(r["time"]), "h": float(r["high"]), "l": float(r["low"]), "c": float(r["close"]), "o": float(r["open"])}
           for r in rows_]
    await asyncio.to_thread(_keep_m1, group, out)
    return out


def _keep_m1(group: str, cs: list[dict]) -> None:
    """받은 1분봉을 data/analysis.db 에도 넣어 둠 - MT5 가 꺼져 있을 때 일지 차트를 이것으로 (마감한 봉만)"""
    try:
        from services import analysis, symbols
        now = time.time()
        rows_ = [(symbols.display_name(group), c["t"], c["h"], c["l"], c["c"]) for c in cs if c["t"] + 60 <= now]
        if rows_:
            with analysis._lock:
                db_ = analysis._db()
                db_.executemany("INSERT OR REPLACE INTO bars VALUES (?,?,?,?,?)", rows_)
                db_.commit()
    except Exception as e:
        print(f"[journal] 1분봉 저장 실패 (무시): {e}")


def _stored(group: str, sec: int, t0: float, t1: float) -> list[dict]:
    """MT5 가 꺼져 있을 때 - 거래 분석이 저장해 둔 1분봉(data/analysis.db)으로 봉 만들기
    시가가 저장돼 있지 않아 시가 = 직전 1분봉 종가 · 분석 탭이 받아 둔 날짜만 있음"""
    from services import analysis, symbols
    try:
        with analysis._lock:
            names = [r[0] for r in analysis._db().execute("SELECT DISTINCT symbol FROM bars").fetchall()]
    except Exception:
        return []
    best: list = []
    for nm in names:
        gi = symbols.group_of(nm)
        if not gi or gi["key"] != group:
            continue
        b = analysis._bars(nm, int(t0) - 60, int(t1))
        if len(b) > len(best):
            best = b
    out: list[dict] = []
    prev = None
    for t, h, l, c in best:
        if t < t0 and prev is None:
            prev = c
            continue
        if t < t0:
            prev = c
            continue
        k = t // sec * sec
        if out and out[-1]["t"] == k:
            x = out[-1]
            x["h"], x["l"], x["c"] = max(x["h"], h), min(x["l"], l), c
        else:
            out.append({"t": k, "o": prev if prev is not None else c, "h": h, "l": l, "c": c, "v": 0})
        prev = c
    return out


_OFFLINE = contextvars.ContextVar("journal_offline", default=None)   # 차트를 저장된 봉으로 그렸으면 [True]


async def _cs(aid: int, group: str, tf: str, f: float, end: float) -> list[dict]:
    """grid._candles (MT5) - 못 받으면 저장된 1분봉으로 · 그것도 없으면 알기 쉬운 오류"""
    from services import grid
    sec = {"1m": 60, "5m": 300, "10m": 600, "1h": 3600, "2h": 7200}[tf]
    try:
        if tf == "1m":
            return await _m1(aid, group, f, end)
        return await grid._candles(aid, group, "mt5", tf, datetime.fromtimestamp(f, KST), datetime.fromtimestamp(end, KST))
    except Exception as e:
        cs = await asyncio.to_thread(_stored, group, sec, f, end)
        if not cs:
            raise ValueError("MT5 가 꺼져 있어서 봉을 받지 못했어요 (저장된 1분봉도 없는 날이에요). MT5 를 켜고 다시 열어 주세요.") from e
        flag = _OFFLINE.get()
        if flag is not None:
            flag.append(True)
        return cs


async def _lead(fetch, t_need: float, sec: int, n: int = 125, back0: float | None = None) -> list[dict]:
    """t_need 앞에 봉이 n개 이상 있게 받기 - 주말 · 휴장 · 매일 쉬는 시간으로 모자라면 더 앞부터 다시 (120 이평이 처음부터 보이게)
    fetch(시작 epoch) → 봉들"""
    back = back0 if back0 is not None else n * sec * 1.3
    cs: list[dict] = []
    for _ in range(4):
        cs = await fetch(t_need - back)
        if sum(1 for c in cs if c.get("t", c.get("time", 0)) < t_need) >= n or back > 40 * 86400:
            break
        back += 3 * 86400 if sec < 3600 else 7 * 86400
    return cs


async def _acc_name(aid: int) -> str:
    try:
        from db.session import AsyncSessionLocal
        from db.models.account import Account
        from services.account import acc_name
        async with AsyncSessionLocal() as db:
            a = await db.get(Account, aid)
        return acc_name(a) if a else str(aid)
    except Exception:
        return str(aid)


async def _acc_label(aid: int) -> str:
    """계좌번호 없이 이름만 (그림용)"""
    try:
        from db.session import AsyncSessionLocal
        from db.models.account import Account
        async with AsyncSessionLocal() as db:
            a = await db.get(Account, aid)
        return (getattr(a, "label", None) or "계좌") if a else "계좌"
    except Exception:
        return "계좌"


async def build_session(aid: int, group: str, sess: list[dict], out: dict | None = None) -> tuple[bytes, str]:
    """묶음 하나 → (그림 PNG, 메시지) · out 을 주면 규칙 점검 요약을 채움 (카페 글 - services/cafe_post.py)"""
    from services import grid, zones, symbols
    t0, t1 = min(t["open"] for t in sess), max(t["close"] for t in sess)
    d0 = datetime.fromtimestamp(t0, KST)
    end = datetime.fromtimestamp(min(time.time(), t1 + 10 * 3600), KST)
    # 5분봉: 차트 시작(첫 진입 3시간 전)보다 120봉 더 앞부터 - 120 이평이 처음부터 보이게
    c5 = await _lead(lambda f: grid._candles(aid, group, "mt5", "5m", datetime.fromtimestamp(f, KST), end), t0 - 3 * 3600, 300)
    c1h = await _lead(lambda f: grid._candles(aid, group, "mt5", "1h", datetime.fromtimestamp(f, KST), end), t0 - 4 * 86400, 3600,
                      back0=8 * 86400)
    try:
        m1 = await _m1(aid, group, t0 - 120, t1 + 60)
    except Exception as e:
        print(f"[journal] 1분봉 실패 (5분봉으로): {e}")
        m1 = []
    m1 = m1 or c5
    try:
        z = await asyncio.wait_for(zones.compute(aid, group, d0, days=None, cache=False), 90)
    except Exception as e:
        print(f"[journal] 매물대 계산 실패 (빼고 그림): {e}")
        z = None
    h_before = [c for c in c1h if c["t"] + 3600 <= t0]
    levels = zones.key_levels(h_before) if h_before else []
    oboxes = opening_boxes(c1h, t0 - 4 * 86400, t1)
    gi = next((g for g in symbols.groups() if g["key"] == group), None)
    cs = float((gi or {}).get("point") or 1)
    rs = rows(sess)
    rv = review(group, sess, rs, m1, cs, z)
    name = await _acc_name(aid)
    # 그림에는 계좌번호를 넣지 않음 (카페 글 등에 올림) - 계좌 이름만, 없으면 '계좌'
    png = await asyncio.to_thread(render, group, sess, rs, c5, c1h, z, levels, oboxes, rv, await _acc_label(aid), m1)
    lab = LABEL.get(group, group)
    msg = (f"📒 매매일지 · {name} · {lab} {d0:%m/%d %H:%M}~{datetime.fromtimestamp(t1, KST):%H:%M}\n"
           + "\n".join("· " + s for s in rv["lines"])
           + (f"\n👍 {rv['good']}" if rv.get("good") else "") + (f"\n✋ {rv['bad']}" if rv.get("bad") else ""))
    if out is not None:
        out.update({k: rv.get(k) for k in ("lines", "good", "bad", "unit", "bal", "pnl", "dd", "flips", "revenge", "spots", "maxx")})
        out.update({"group": group, "t0": t0, "t1": t1, "n": len(sess),
                    "rows": [{"side": r["side"], "vol": r["vol"], "pnl": round(r["pnl"], 2), "x": round(r.get("x") or 0, 2),
                              "over": bool(r.get("over"))} for r in rs]})
    return png, msg


def day_range(d: date) -> tuple[float, float]:
    a = datetime(d.year, d.month, d.day, DAY_START_H, tzinfo=KST)
    return a.timestamp(), (a + timedelta(days=1)).timestamp()


def trading_day(now: datetime | None = None) -> date:
    now = (now or datetime.now(KST)).astimezone(KST)
    return (now - timedelta(hours=DAY_START_H)).date()


# ── 웹 (거래내역 옆 '일지' 탭 - api/journal_router.py) ──
_jobs: dict[str, asyncio.Task] = {}


def _png_dir() -> str:
    from db.session import DATA_DIR
    d = os.path.join(DATA_DIR, "journal")
    os.makedirs(d, exist_ok=True)
    return d


def _png_path(key: str) -> str:
    return os.path.join(_png_dir(), f"{key}.v{STYLE}{_mode_sfx()}.png")


def _txt_path(key: str) -> str:
    return os.path.join(_png_dir(), key + _mode_sfx() + ".txt")


def job_key(key: str) -> str:
    """그리는 작업 이름 - 금액 · R 그림은 따로 그림"""
    return key + _mode_sfx()


def sess_key(d: date, aid: int, group: str, sess: list[dict]) -> str:
    tk = sorted(t["ticket"] for t in sess)
    return f"{d:%Y%m%d}_{aid}_{group}_{tk[0]}_{tk[-1]}_{len(tk)}"


async def list_day(d: date, aid: int | None = None, money: bool = False) -> list[dict]:
    """그날 묶음 목록 (그림 없이 - 빠름) · r = 묶음 결과 R (그림 · 설명과 같은 기준) · pnl(금액)은 money 일 때만"""
    with money_mode(money):
        return await _list_day(d, aid)


async def _list_day(d: date, aid: int | None) -> list[dict]:
    money = show_money()
    f, t = day_range(d)
    out = []
    for (a, g), ts in sorted((await _trades(f, t, aid)).items()):
        for s in sessions(ts):
            rs = rows(s)
            out.append({"key": sess_key(d, a, g, s), "account_id": a, "group": g, "label": LABEL.get(g, g),
                        "t0": min(x["open"] for x in s), "t1": max(x["close"] for x in s), "n": len(s), "rows": len(rs),
                        "pnl": round(sum(x["pnl"] for x in s), 2) if money else None,
                        "r": (lambda v: None if v is None else round(v, 2))(r_of(sum(x["pnl"] for x in s), _sess_bal(s))),
                        "win": sum(1 for x in s if x["pnl"] > 0), "loss": sum(1 for x in s if x["pnl"] < 0),
                        "ready": os.path.exists(_png_path(sess_key(d, a, g, s)))})
    out.sort(key=lambda x: x["t0"])
    return out


# ── 🏆 잘한 거래 · 잘못한 거래 (웹 일지 탭 · 텔레그램 /베스트) ──────────────────────
RANK_MAX_DAYS = 366


async def ranked(d_from: date, d_to: date, aid: int | None = None, n: int = 10, money: bool = False,
                 causes: bool = True) -> dict:
    """기간 안 묶음을 결과 순으로 - 가장 잘한 n · 가장 잘못한 n
    순위 기준: R (1R = 묶음 직전 잔고의 1% · 잔고 $50 미만은 R 이 없어 순위에서 빠짐) · money=True 면 손익 금액
    묶음마다: 날짜 · 종목 · 방향 · 거래 수 · 승패 · 들고 간 시간 · 진입 근거 · 손실회피 답"""
    if (d_to - d_from).days > RANK_MAX_DAYS:
        d_from = d_to - timedelta(days=RANK_MAX_DAYS)
    items, skipped = [], 0
    d = d_from
    while d <= d_to:
        if True:
            f, t = day_range(d)
            for (a, g), ts in (await _trades(f, t, aid)).items():
                for s_ in sessions(ts):
                    pnl = sum(x["pnl"] for x in s_)
                    r = r_of(pnl, _sess_bal(s_))
                    if r is None and not money:
                        skipped += 1
                        continue
                    vb = sum(x["vol"] for x in s_ if x["side"].startswith("B"))
                    vs = sum(x["vol"] for x in s_ if x["side"].startswith("S"))
                    items.append({"key": sess_key(d, a, g, s_), "day": d.isoformat(), "group": g, "label": LABEL.get(g, g),
                                  "account_id": a, "t0": min(x["open"] for x in s_), "t1": max(x["close"] for x in s_),
                                  "n": len(s_), "win": sum(1 for x in s_ if x["pnl"] > 0), "loss": sum(1 for x in s_ if x["pnl"] < 0),
                                  "side": "매수" if vb > vs else "매도" if vs > vb else "양쪽", "vol": round(vb + vs, 2),
                                  "r": None if r is None else round(r, 2), "pnl": round(pnl, 2) if money else None,
                                  "ids": [x["id"] for x in s_ if x.get("id")]})
        d += timedelta(days=1)
    val = (lambda x: x["pnl"]) if money else (lambda x: x["r"])        # noqa: E731
    items.sort(key=val, reverse=True)
    best = [x for x in items if val(x) > 0][:n]
    worst = [x for x in reversed(items) if val(x) < 0][:n]
    await _rank_tags(best + worst)
    if causes and worst:                                     # 잘못한 묶음마다 손절 원인 ①~④ (services/loss_cause.py)
        from services import loss_cause
        try:
            await loss_cause.add_causes(worst)
        except Exception as e:
            print(f"[journal] 손절 원인 실패: {e}")
    for x in best + worst:
        x.pop("ids", None)
    pos = [val(x) for x in items if val(x) > 0]
    neg = [val(x) for x in items if val(x) < 0]
    return {"from": d_from.isoformat(), "to": d_to.isoformat(), "money": money, "count": len(items), "skipped": skipped,
            "best": best, "worst": worst,
            "share": {"best_sum": round(sum(val(x) for x in best), 2), "pos_sum": round(sum(pos), 2),
                      "worst_sum": round(sum(val(x) for x in worst), 2), "neg_sum": round(sum(neg), 2)}}


async def _rank_tags(items: list[dict]) -> None:
    """묶음마다 진입 근거 (내가 고른 것 + ❔ 추정) · 손실회피 답"""
    ids = [i for x in items for i in x.get("ids") or []]
    for x in items:
        x["tags"], x["la"] = [], None
    if not ids:
        return
    from sqlalchemy import select
    from db.session import AsyncSessionLocal
    from db.models.trade import Trade
    from db.models.trade_tag import TradeTag, TagType
    from db.models.trade_tag_map import TradeTagMap
    async with AsyncSessionLocal() as db:
        tg = (await db.execute(select(TradeTagMap.trade_id, TradeTag.name, TradeTagMap.auto).join(TradeTag, TradeTag.id == TradeTagMap.tag_id)
                               .where(TradeTagMap.trade_id.in_(ids), TradeTag.type == TagType("entry")))).all()
        la = {}
        try:
            la = dict((await db.execute(select(Trade.id, Trade.loss_aversion).where(Trade.id.in_(ids)))).all())
        except Exception:
            pass
    by: dict[int, list[str]] = {}
    for tid, name, auto in tg:
        by.setdefault(tid, []).append(name + ("❔" if auto else ""))
    for x in items:
        seen: list[str] = []
        for i in x.get("ids") or []:
            for nm in by.get(i, []):
                if nm not in seen and nm.rstrip("❔") not in seen:
                    seen.append(nm)
            if la.get(i) and not x["la"]:
                x["la"] = la[i]
        x["tags"] = seen[:4]


def rank_text(res: dict, k: int = 5) -> str:
    """텔레그램 /베스트 글"""
    import html as _h
    u = (lambda v: f"{v:+,.2f}$") if res["money"] else (lambda v: f"{v:+.2f}R")      # noqa: E731
    def line(i, x):
        t0 = datetime.fromtimestamp(x["t0"], KST)
        hold = int((x["t1"] - x["t0"]) // 60)
        tags = (" · " + ", ".join(_h.escape(t) for t in x["tags"])) if x["tags"] else " · 근거 없음"
        cz = "".join(f"\n   🔍 {_h.escape(c['txt'])}" for c in (x.get("causes") or [])[:3])    # 손절 원인 (잘못한 것만)
        return (f"{i}. <b>{u(x['pnl'] if res['money'] else x['r'])}</b> {t0:%m/%d %H:%M} {_h.escape(x['label'])} {x['side']} "
                f"{x['n']}건 {x['win']}승 {x['loss']}패 · {hold // 60}시간 {hold % 60}분{tags}{cz}")
    sh = res["share"]
    L = [f"🏆 <b>잘한 거래 · 잘못한 거래</b> · {res['from'][5:]} ~ {res['to'][5:]} · 묶음 {res['count']}개", "", "<b>👍 가장 잘한</b>"]
    L += [line(i, x) for i, x in enumerate(res["best"][:k], 1)] or ["없음"]
    L += ["", "<b>👎 가장 잘못한</b>"]
    L += [line(i, x) for i, x in enumerate(res["worst"][:k], 1)] or ["없음"]
    if sh["pos_sum"] and sh["neg_sum"]:
        L += ["", f"<i>위 {min(k, len(res['best']))}개가 이익의 {sum((x['pnl'] if res['money'] else x['r']) for x in res['best'][:k]) / sh['pos_sum'] * 100:.0f}% · "
                  f"아래 {min(k, len(res['worst']))}개가 손실의 {sum((x['pnl'] if res['money'] else x['r']) for x in res['worst'][:k]) / sh['neg_sum'] * 100:.0f}%</i>"]
    if res["skipped"]:
        L.append(f"<i>잔고가 작아(${R_MIN_BAL:g} 미만) R 이 없는 묶음 {res['skipped']}개는 뺌</i>")
    L.append("<i>/베스트 [일수] [개수] [금액] - 예: /베스트 90 10 · 끝에 금액을 붙이면 수익금 순 · 웹 일지 탭 🏆 에서 차트로 · 🔍 = 손절 원인 (/손절원인)</i>")
    return "\n".join(L)


async def _find(key: str) -> tuple[int, str, list[dict]]:
    ds, a, g, first, last, n = key.split("_")
    d = date(int(ds[:4]), int(ds[4:6]), int(ds[6:]))
    f, t = day_range(d)
    ts = (await _trades(f, t, int(a))).get((int(a), g)) or []
    s = next((x for x in sessions(ts) if sess_key(d, int(a), g, x) == key), None)
    if s is None:
        raise ValueError("그 묶음을 찾지 못했어요 (거래가 바뀌었으면 목록을 새로 여세요)")
    return int(a), g, s


async def _make(key: str) -> None:
    a, g, s = await _find(key)
    info: dict = {}
    png, msg = await build_session(a, g, s, info)
    path = _png_path(key)
    with open(path + ".tmp", "wb") as fp:
        fp.write(png)
    os.replace(path + ".tmp", path)
    with open(_txt_path(key), "w", encoding="utf-8") as fp:
        fp.write(msg)
    with open(info_path(key), "w", encoding="utf-8") as fp:
        json.dump(info, fp, ensure_ascii=False)


def info_path(key: str) -> str:
    """묶음 규칙 점검 요약 (JSON) - 카페 글 설명 · 분석에 씀"""
    return os.path.join(_png_dir(), key + _mode_sfx() + ".json")


# ── 조작 가능한 차트 (웹 - Lightweight Charts) 용 데이터 ──
CHART_TF = {"1m": (3 * 3600, 2 * 3600), "5m": (14 * 3600, 8 * 3600), "1h": (10 * 86400, 3 * 86400)}   # (앞, 뒤) 여유
_chart_cache: dict[tuple[str, str], tuple[float, dict]] = {}


async def chart_data(key: str, tf: str, money: bool = False) -> dict:
    """money=False 면 거래 손익을 R 로 바꿔 보냄 (pnl 자리에 R · unit:"R")"""
    with money_mode(money):
        res = await _chart_data(key, tf)
    if money:
        return res
    bal = res.get("bal") or 0
    rv = r_of(1.0, bal)                                   # 잔고가 작으면 None → 거래마다 R 없이 (웹은 '-')
    return {**res, "unit": "R", "trades": [dict(r, pnl=None if rv is None else round(r["pnl"] * rv, 2)) for r in res["trades"]]}


async def _chart_data(key: str, tf: str) -> dict:
    """{group, label, tf, digits, candles:[{time,open,high,low,close}], trades:[…], levels:[{name, price}], lines:[…]}
    캔들 시각 = UTC epoch 초 (웹이 한국 시각으로 보여 줌) · 10분 동안 기억"""
    import re
    if not re.fullmatch(r"\d{8}_\d+_[a-z]+_\d+_\d+_\d+", key or "") or tf not in CHART_TF:
        raise ValueError("잘못된 요청")
    ck = (key, tf + _mode_sfx())
    hit = _chart_cache.get(ck)
    if hit and time.time() - hit[0] < 600:
        return hit[1]
    from services import grid, symbols, zones
    aid, g, sess = await _find(key)
    t0, t1 = min(t["open"] for t in sess), max(t["close"] for t in sess)
    before, after = CHART_TF[tf]
    end = min(time.time(), t1 + after)
    sec = {"1m": 60, "5m": 300, "1h": 3600}[tf]
    off = []
    tok = _OFFLINE.set(off)
    try:
        cs = await _lead(lambda f: _cs(aid, g, tf, f, end), t0 - before, sec)
        m1 = cs if tf == "1m" else []
        if not m1:
            try:
                m1 = await _cs(aid, g, "1m", t0 - 120, t1 + 60)
            except Exception:
                m1 = []
        try:
            c1h = await _cs(aid, g, "1h", t0 - 12 * 86400, t0)
        except ValueError:
            c1h = []
    finally:
        _OFFLINE.reset(tok)
    h_before = [c for c in c1h if c["t"] + 3600 <= t0]
    lv = zones.key_levels(h_before) if h_before else []
    gi = next((x for x in symbols.groups() if x["key"] == g), None)
    csz = float((gi or {}).get("point") or 1)
    rs = rows(sess)
    rv = review(g, sess, rs, m1 or cs, csz, None)
    out_rows = []
    for k, r in enumerate(rs, 1):
        fav, adv = excursion(r, m1 or cs)
        out_rows.append({"n": k, "side": r["side"], "vol": round(r["vol"], 2), "cnt": r["n"], "open": int(r["open"]), "close": int(r["close"]),
                         "po": r["po"], "pc": r["pc"], "pnl": round(r["pnl"], 2), "pt": round((r["pc"] - r["po"]) * _dir(r["side"]), 2),
                         "fav": round(fav, 2), "adv": round(adv, 2), "x": round(r.get("x", 0), 1), "over": bool(r.get("over"))})
    prev = None
    candles = []
    for c in cs:
        o = c.get("o") if c.get("o") is not None else (prev if prev is not None else c["c"])
        candles.append({"time": int(c["t"]), "open": o, "high": c["h"], "low": c["l"], "close": c["c"]})
        prev = c["c"]
    if off:                                               # MT5 꺼짐 - 매물대 계산(워커 필요)은 건너뜀
        boxes = []
    else:
        boxes = await zone_boxes(aid, g, t0, cache=False)
    try:
        boxes += await ob_boxes(aid, g, (t0 - 86400) if tf == "1h" else (t0 - before), end)   # 1시간봉은 그날 것만
    except ValueError:
        pass
    res = {"group": g, "label": LABEL.get(g, g), "tf": tf, "digits": 2 if g in ("gold", "oil") else 1, "boxes": boxes,
           "t0": int(t0), "t1": int(t1), "candles": candles, "trades": out_rows,
           "levels": [{"name": n, "price": p} for n, p in lv],
           "lines": rv["lines"], "good": rv.get("good"), "bad": rv.get("bad"), "account": await _acc_name(aid),
           "bal": rv.get("bal") or 0, "unit": "$",
           "offline": bool(off)}
    if not off:                                           # 저장된 봉으로 그린 건 기억하지 않음 (MT5 켜면 바로 제대로)
        _chart_cache[ck] = (time.time(), res)
    for k in [k for k, v in _chart_cache.items() if time.time() - v[0] > 600]:
        _chart_cache.pop(k, None)
    return res


async def zone_boxes(aid: int, g: str, at: float, cache: bool = False) -> list[dict]:
    """at 시점 매물대 · 횡보 · AM · BOB 박스 [{t0, lo, hi, kind, label, news?}] - 조작 차트 · 실시간 차트 (services/zones.py)"""
    from services import zones
    boxes = []
    try:
        # 기억 쓰기(지금 시점 - 실시간 차트)면 시각을 넘기지 않음 → Rust 가 기억한 매물대를 같이 씀 (services/zones.py compute)
        z = await asyncio.wait_for(zones.compute(aid, g, None if cache else datetime.fromtimestamp(at, KST), cache=cache), 90)
    except Exception as e:
        print(f"[journal] 차트 매물대 실패 (빼고 보냄): {e}")
        z = None
    if z:
        for b in z.get("boxes") or []:
            boxes.append({"t0": int(b["t0"]), "lo": b["lo"], "hi": b["hi"], "kind": "range" if b.get("range") else "box",
                          "label": "횡보" if b.get("range") else "매물대"})
        for k, zs in (("am", z.get("am") or []), ("bob", z.get("bob") or [])):
            for q in zs:
                up = q["side"] == 1
                kind = ("am_r" if up else "am_s") if k == "am" else ("bob_u" if up else "bob_d")
                nm = ("AM 저항" if up else "AM 지지") if k == "am" else ("BOB ▲" if up else "BOB ▼")
                boxes.append({"t0": int(q["t"]), "lo": q["lo"], "hi": q["hi"], "kind": kind, "news": bool(q.get("news")),
                              "label": nm + (" 뉴스" if q.get("news") else "") + " " + datetime.fromtimestamp(q["t"], KST).strftime("%m/%d %H시")})
    return boxes


async def ob_boxes(aid: int, g: str, t_from: float, end: float) -> list[dict]:
    """t_from ~ end 사이 장마다 시가박스 [{t0, t1, lo, hi, kind:"ob", color, label}]"""
    c1h_all = await _cs(aid, g, "1h", t_from - 86400, end)
    return [{"t0": int(ot), "t1": int(ot + 86400), "lo": l, "hi": h, "kind": "ob", "color": C_OB_SESS.get(nm, C_OB),
             "label": f"{nm} 시가박스"} for nm, ot, h, l in opening_boxes(c1h_all, t_from, end)]


def png_status(key: str, redraw: bool = False, money: bool | None = False) -> dict:
    """{ready, path} 또는 그리는 중 {pending} · 실패 {error} - 없으면 그리기 시작 · redraw = 저장된 그림을 지우고 다시
    money: True 금액 그림 · False R 그림 (기본 - 카페 글도 이것) · None 설정대로"""
    with money_mode(money):
        return _png_status(key, redraw)


def _png_status(key: str, redraw: bool) -> dict:
    import re
    if not re.fullmatch(r"\d{8}_\d+_[a-z]+_\d+_\d+_\d+", key or ""):
        return {"error": "잘못된 묶음 이름"}
    path = _png_path(key)
    jk = job_key(key)
    if redraw and not (_jobs.get(jk) and not _jobs[jk].done()):
        _jobs.pop(jk, None)
        for p in (path, _txt_path(key), info_path(key)):
            try:
                os.remove(p)
            except FileNotFoundError:
                pass
    if os.path.exists(path):
        return {"ready": True, "path": path}
    job = _jobs.get(jk)
    if job and job.done():
        _jobs.pop(jk, None)
        err = job.exception()
        if err:
            return {"error": str(err)}
        return {"ready": True, "path": path} if os.path.exists(path) else {"error": "그림을 못 만들었어요"}
    if not job:
        for k in [k for k, j in _jobs.items() if j.done()]:
            _jobs.pop(k, None)
        _jobs[jk] = asyncio.get_running_loop().create_task(_make(key))
    return {"pending": True}


# ── 텔레그램 보내기 ──
def _send_photo_sync(png: bytes, caption: str, chat_id: str | None = None) -> tuple[bool, str]:
    import requests
    from services.settings_service import telegram_cfg
    cfg = telegram_cfg()
    if not (cfg.get("bot_token") and (chat_id or cfg.get("chat_id"))):
        return False, "텔레그램 설정 없음"
    try:
        r = requests.post(f"https://api.telegram.org/bot{cfg['bot_token']}/sendPhoto",
                          data={"chat_id": chat_id or cfg["chat_id"], "caption": caption[:1000]},
                          files={"photo": ("journal.png", png, "image/png")}, timeout=60)
        j = r.json()
        return bool(j.get("ok")), str(j.get("description") or "")
    except Exception as e:
        return False, str(e)


def _parse_day(arg: str, now: datetime) -> date | None:
    a = (arg or "").strip()
    td = trading_day(now)
    if not a or a in ("오늘", "today"):
        return td
    if a in ("어제", "yesterday"):
        return td - timedelta(days=1)
    a = a.replace("/", "-").replace(".", "-")
    p = [x for x in a.split("-") if x]
    try:
        if len(p) == 2:
            d = date(td.year, int(p[0]), int(p[1]))
            return d if d <= td else date(td.year - 1, int(p[0]), int(p[1]))
        if len(p) == 3:
            y = int(p[0])
            return date(y + 2000 if y < 100 else y, int(p[1]), int(p[2]))
    except ValueError:
        return None
    return None


# ── 잘못된 순 (텔레그램 /일지 나쁜순) ──
WORST_WORDS = ("나쁜순", "나쁜", "최악", "순위", "worst")
WORST_TOP = 10


def badness(group: str, unit: float, vols: list[float], dd: float, flips: int, revenge: int, pnl: float, bal: float) -> tuple[float, list[str]]:
    """잘못 점수 (클수록 나쁨) · 이유 - 규칙 점검과 같은 기준
    묶음 손실 최대 % (10% 넘으면 +20) · 비중 1.5배 넘은 만큼 × 4 (최대 30) · 반대 진입 · 손절 5분 안 재진입 한 번에 4 · 실현 손실 %"""
    ml = MIN_LOT.get(group, 0.01)
    ueff = max(unit, ml) if unit else 0.0
    maxe = max((v / ueff for v in vols), default=0.0) if ueff else 0.0
    loss = -pnl / bal * 100 if pnl < 0 and bal > 0 else 0.0
    sc = dd + (20 if dd > 10 else 0) + (min(30.0, (maxe - WARN_X) * 4) if maxe > WARN_X else 0) + 4 * flips + 4 * revenge + loss
    why = []
    if dd > 10:
        why.append(f"묶음 손실 최대 {dd:.0f}% (한도 10%)")
    elif dd >= 3:
        why.append(f"묶음 손실 최대 {dd:.0f}%")
    if maxe > WARN_X:
        why.append(f"비중 기준의 {maxe:.1f}배")
    if flips:
        why.append(f"30분 안 반대 진입 {flips}번")
    if revenge:
        why.append(f"손절 5분 안 재진입 {revenge}번")
    return sc, why


async def _score(d: date, aid: int, g: str, sess: list[dict]) -> dict:
    """묶음 하나의 잘못 점수 - 그려 둔 요약(JSON)이 있으면 그걸, 없으면 1분봉으로 규칙 점검만 (그림 없이)"""
    from services import symbols
    key = sess_key(d, aid, g, sess)
    info = None
    try:
        with open(info_path(key), encoding="utf-8") as fp:
            info = json.load(fp)
    except Exception:
        info = None
    if not info:
        t0, t1 = min(t["open"] for t in sess), max(t["close"] for t in sess)
        try:
            m1 = await _m1(aid, g, t0 - 120, t1 + 60)
        except Exception:
            m1 = []
        gi = next((x for x in symbols.groups() if x["key"] == g), None)
        rs = rows(sess)
        rv = review(g, sess, rs, m1, float((gi or {}).get("point") or 1), None)
        info = {**{k: rv.get(k) for k in ("unit", "bal", "pnl", "dd", "flips", "revenge")}, "rows": [{"vol": r["vol"]} for r in rs]}
    pnl = float(info.get("pnl") or 0)
    bal = float(info.get("bal") or 0)
    sc, why = badness(g, float(info.get("unit") or 0), [float(r["vol"]) for r in info.get("rows") or []], float(info.get("dd") or 0),
                      int(info.get("flips") or 0), int(info.get("revenge") or 0), pnl, bal)
    return {"key": key, "aid": aid, "group": g, "t0": min(t["open"] for t in sess), "n": len(sess), "pnl": pnl, "bal": bal,
            "score": sc, "why": why}


async def worst_cmd(live, client, token, cid: str, arg: str = "") -> None:
    """/일지 나쁜순 [7일 · 30일 · 오늘 · 어제 · 12-10] → 잘못된 묶음부터 목록 + 번호 버튼 (누르면 그 묶음 그림)"""
    import re
    a = (arg or "").strip()
    td = trading_day(datetime.now(KST))
    m = re.fullmatch(r"(\d+)\s*일", a)
    if not a or m:
        n = max(1, min(60, int(m.group(1)) if m else 7))
        d_from, d_to, span = td - timedelta(days=n - 1), td, f"최근 {n}일"
    else:
        d = _parse_day(a, datetime.now(KST))
        if d is None:
            await live._send(client, token, cid, "예: <code>/일지 나쁜순</code> (최근 7일) · <code>/일지 나쁜순 30일</code> · "
                                                 "<code>/일지 나쁜순 오늘</code> · <code>/일지 나쁜순 12-10</code>")
            return
        d_from = d_to = d
        span = f"{d:%m/%d}"
    await live._send(client, token, cid, f"📒 {span} 묶음을 잘못된 순으로 고르는 중…")
    items = []
    d = d_from
    while d <= d_to:
        f, t = day_range(d)
        for (aid, g), ts in sorted((await _trades(f, t)).items()):
            for s in sessions(ts):
                try:
                    items.append(await _score(d, aid, g, s))
                except Exception as e:
                    print(f"[journal] 나쁜순 점수 실패 ({aid} {g}): {e}")
        d += timedelta(days=1)
    if not items:
        await live._send(client, token, cid, f"📒 {span} 에 청산한 거래가 없어요.")
        return
    items.sort(key=lambda x: (-x["score"], x["pnl"]))
    top = items[:WORST_TOP]
    accs = {x["aid"] for x in items}
    names = {aid: await _acc_label(aid) for aid in accs} if len(accs) > 1 else {}
    lines = [f"📒 <b>잘못된 순 · {span}</b> · 묶음 {len(items)}개" + (f" 중 {len(top)}개" if len(items) > len(top) else ""), ""]
    for i, x in enumerate(top, 1):
        d0 = datetime.fromtimestamp(x["t0"], KST)
        who = (names.get(x["aid"]) + " · ") if names else ""
        lines.append(f"<b>{i}.</b> {d0:%m/%d}({'월화수목금토일'[d0.weekday()]}) {d0:%H:%M} · {who}{LABEL.get(x['group'], x['group'])} · "
                     f"{x['n']}건 · <b>{pnl_txt(x['pnl'], x['bal'])}</b>")
        lines.append("   ✋ " + (" · ".join(x["why"]) if x["why"] else "큰 문제 없음"))
    lines += ["", "<i>번호를 누르면 그 묶음 일지(그림)를 보내요 · 점수 = 묶음 손실 최대 % + 비중 초과 + 반대 진입 · 재진입 + 손실 %</i>"]
    btns = [{"text": str(i), "callback_data": f"jr:{x['key']}"} for i, x in enumerate(top, 1) if len(f"jr:{x['key']}".encode()) <= 64]
    kb = [btns[i:i + 5] for i in range(0, len(btns), 5)]
    extra = {"reply_markup": {"inline_keyboard": kb}} if kb else {}
    await live._send(client, token, cid, "\n".join(lines), **extra)


async def send_key(live, client, token, cid: str, key: str) -> None:
    """묶음 하나 그림 보내기 (나쁜순 번호 버튼) - 그려 둔 게 있으면 그대로, 없으면 그려서"""
    try:
        st = png_status(key, money=None)                  # 텔레그램은 설정대로 (기본 R)
        if st.get("pending"):
            with money_mode(None):
                job = _jobs.get(job_key(key))
            if job:
                await asyncio.wait({job})
            st = png_status(key, money=None)
        if st.get("error"):
            raise ValueError(st["error"])
        with open(st["path"], "rb") as fp:
            png = fp.read()
        try:
            with money_mode(None):
                tp = _txt_path(key)
            with open(tp, encoding="utf-8") as fp:
                msg = fp.read()
        except Exception:
            msg = "📒 매매일지"
        ok, why = await asyncio.to_thread(_send_photo_sync, png, msg, cid)
        if not ok:
            await live._send(client, token, cid, f"⚠️ 그림을 보내지 못했어요: {why}")
    except Exception as e:
        from services.telegram_live import command_error_text
        await live._send(client, token, cid, command_error_text(e))


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    st = _load()
    a = (arg or "").strip()
    if a.split()[:1] and a.split()[0] in WORST_WORDS:
        await worst_cmd(live, client, token, cid, " ".join(a.split()[1:]))
        return
    if a.startswith("자동"):
        w = a.split()[1:] or [""]
        if w[0] in ("켜기", "켜", "on", "끄기", "꺼", "off"):
            st["auto"] = w[0] in ("켜기", "켜", "on")
            _save(st)
        await live._send(client, token, cid, f"📒 매매일지 자동 보내기: <b>{'켜짐' if st['auto'] else '꺼짐'}</b>\n"
                                             "거래 묶음이 끝나고 60분 동안 새 진입이 없으면 그 묶음 차트를 보내요.\n"
                                             "<i>/일지 자동 끄기 · /일지 자동 켜기</i>")
        return
    d = _parse_day(a, datetime.now(KST))
    if d is None:
        await live._send(client, token, cid, "예: <code>/일지</code> (오늘) · <code>/일지 어제</code> · <code>/일지 12-10</code> · "
                                             "<code>/일지 나쁜순</code> (잘못된 묶음부터) · <code>/일지 자동 끄기</code>")
        return
    f, t = day_range(d)
    data = await _trades(f, t)
    if not data:
        await live._send(client, token, cid, f"📒 {d:%m/%d} (한국 07:00 기준 하루) 에 청산한 거래가 없어요.")
        return
    jobs = [(aid, g, s) for (aid, g), ts in sorted(data.items()) for s in sessions(ts)]
    await live._send(client, token, cid, f"📒 {d:%m/%d} 매매일지 · 묶음 {len(jobs)}개 그리는 중…")
    for aid, g, s in jobs:
        try:
            png, msg = await build_session(aid, g, s)
            ok, why = await asyncio.to_thread(_send_photo_sync, png, msg, cid)
            if not ok:
                await live._send(client, token, cid, f"⚠️ 그림을 보내지 못했어요: {why}")
        except Exception as e:
            from services.telegram_live import command_error_text
            await live._send(client, token, cid, command_error_text(e))


# ── 자동 (묶음이 끝나면) ──
async def _auto_once(st: dict) -> None:
    now = time.time()
    data = await _trades(now - 36 * 3600, now)
    for (aid, g), ts in data.items():
        for s in sessions(ts):
            last = max(t["close"] for t in s)
            if now - last < END_SEC:
                continue                                  # 아직 묶음이 이어질 수 있음
            key = f"{aid}:{g}:{min(t['ticket'] for t in s)}"
            if key in st["sent"]:
                continue
            st["sent"][key] = now
            _save(st)
            try:
                png, msg = await build_session(aid, g, s)
                from services import rooms                # 📒 일지방이 있으면 그리로 (services/rooms.py)
                ok, why = await asyncio.to_thread(_send_photo_sync, png, msg, rooms.chat("journal") or None)
                if not ok:
                    print(f"[journal] 보내기 실패: {why}")
            except Exception as e:
                print(f"[journal] 일지 그림 실패: {e}")
    for k in [k for k, v in st["sent"].items() if now - v > 7 * 86400]:
        st["sent"].pop(k, None)


async def loop() -> None:
    await asyncio.sleep(90)
    st = _load()
    if not st["sent"]:                                    # 처음 켤 때 지난 묶음을 한꺼번에 보내지 않게
        now = time.time()
        try:
            for (aid, g), ts in (await _trades(now - 36 * 3600, now)).items():
                for s in sessions(ts):
                    st["sent"][f"{aid}:{g}:{min(t['ticket'] for t in s)}"] = now
            _save(st)
        except Exception as e:
            print(f"[journal] 시작 기록 실패: {e}")
    while True:
        try:
            st = _load()
            from services import rust_server
            if st["auto"] and not await rust_server.handles("journal"):   # 🦀 Rust 가 하고 있으면 쉼 (rust/server/src/jn.rs)
                await _auto_once(st)
        except Exception as e:
            print(f"[journal] 자동 일지 실패: {e}")
        await asyncio.sleep(LOOP_SEC)
