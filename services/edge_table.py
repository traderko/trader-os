"""더캔이지추격깨 우위표 - 시간봉(1시간 · 2시간)이 마감될 때마다 7칸 표로 (트레이딩뷰 '더캔이지추격깨' 스크립트와 같은 판정)

  더  더블비      종가 볼린저(20,2) + 시가 볼린저(4,4)
  캔  캔들        망치 · 역망치 · 도지 · 꼬리 없는 장대봉
  이  이평        20 · 120 정배열/역배열 + 두 이평 기울기 (골든 · 데드크로스는 설명으로)
  지  지지저항    오늘 시가봉(첫 1시간봉) 위아래 지지 · 저항 + 매물대(services/zones.py) 근접
  추  추세        피벗 고점 · 저점 흐름 (+ 추세선 · 되돌림 %)
  격  이격도      DI = 100 × (종가 − 14이평) ÷ 14이평
  깨  깨          오늘 시가 · 시가봉 위/아래 + 오늘 고가 · 저가 갱신

칸마다 +1 매수 · -1 매도 · 0 중립, 합계(-7 ~ +7)가 + 면 매수 · - 면 매도 · 0 이면 중립. |합계| ≥ strong(기본 5) 이면 '강한 우위'
(트뷰 스크립트의 alertcondition ±5 와 같음). 모두 방금 끝난 봉(트뷰 '직전 확정 봉') 기준.

판단 규칙 (트뷰 스크립트 그대로 · ※ 는 서버에서 덧붙인 것)
  더  (2026-12 사용자 정의로 바꿈 - 예전: 밴드마다 돌파 +1 / 꼬리 -1 을 더한 부호)
      돌파더블비  두 밴드(종가 20/2 · 시가 4/4) 모두 넘어서 마감 → 그 방향 (상단 +1 · 하단 -1)
      기본더블비  추세 중 되돌림: 20이평 우상향(3봉 전보다 위)인데 저가가 하단 밴드 하나 이상 찌름 → +1
                  20이평 우하향인데 고가가 상단 밴드 하나 이상 찌름 → -1
      변곡더블비  두 밴드 모두 찌르고 꼬리로 (밴드 안에서) 마감 → 반대 방향 (상단 꼬리 -1 · 하단 꼬리 +1)
      수축원비    (가장 먼저 · 더블비보다 강함) 시가 4/4 볼린저 폭이 최근 20봉 평균 폭의 절반 이하로 오므라든 봉에서
                  하단에 닿으면 상방 · 상단에 닿으면 하방 (몸통으로 닿으면 '강함' 표시 · 점수는 ±1)
                  처음엔 몸통 ±2 였는데 1년 검증(1h · 2h)과 4개월 5분 · 10분봉에서 맞힌 비율 44~53% 라 다른 칸과 같게 ±1
                  (양쪽에 다 닿으면 몸통이 닿은 쪽 하나만, 몸통도 양쪽이면 판정 안 함)
      먼저 맞는 것 하나 (수축원비 → 돌파 → 기본 → 변곡) · 설명에 밴드 폭 확장/수축
      합계는 -7 ~ +7
  캔  망치(아래꼬리 ≥ 몸통×2, 위꼬리 ≤ 봉 25%) +1 · 역망치(반대) -1 · 도지(몸통 ≤ 10%) 0 · 꽉찬 봉(몸통 ≥ 70%) 양봉 +1 / 음봉 -1
  이  부호(정배열 + 20이평 3봉 기울기 + 120이평 3봉 기울기)   ※ 최근 5봉 골든 · 데드크로스 표시
  지  전 봉 종가 ≥ 시가봉 고가이고 이번 봉이 고가까지 내려왔다 위에서 마감 = +1(상단 지지)
      전 봉 종가 ≤ 시가봉 저가이고 저가까지 올라왔다 아래에서 마감 = -1(하단 저항)
      ※ 시가봉 판정이 없으면 매물대 0.5 ATR 안 지지 +1 · 저항 -1 (트뷰엔 없는 보조)
  추  3봉 피벗: 저점↑ 고점↑ = +1 · 저점↓ 고점↓ = -1   ※ 추세선(마지막 두 저점/고점) 유지 여부 · 마지막 파동 되돌림 % 표시
  격  DI ≥ +1.0 과매수 · ≤ -1.0 과매도 (역추세: 과매수 -1 / 순추세: +1)
      0.5 부근(0.4 ~ 0.6) 상승추세지속형 +1 · -0.4 ~ -0.6 하락추세지속형 -1
      0.6 ~ 1.0 은 '강세' · -0.6 ~ -1.0 은 '약세' (0점 - 과매수 · 과매도로 가는 중) · ±0.4 안은 중심 부근
  깨  부호(시가 위/아래 + 시가봉 위/아래 + 오늘 고가 갱신 - 저가 갱신)

설정 data/settings.json "edge_table": {enabled, groups, tf(1h|2h), ma_type(SMA|EMA), ma_fast, ma_slow, di_len, di_trend, di_ob,
      di_mode(rev|trend), strong, only_strong}  기본 꺼짐
텔레그램 /우위표 (/edge) - 지금 표 · 켜기 · 끄기 · 주기 1h|2h · 종목 나스닥 골드 · 강할때만 · 다보내기 · 검증 [일수]
검증 · 진입 알림 '우위표 반대' 경고는 services/edge_check.py
"""
from __future__ import annotations

import asyncio
import html
import statistics
import time
from datetime import datetime, timedelta, timezone
from zoneinfo import ZoneInfo

KST = ZoneInfo("Asia/Seoul")
TFS = {"1h": 3600, "2h": 7200}
TF_KR = {"1h": "1시간", "2h": "2시간"}
ROWS = [("더", "더블비"), ("캔", "캔들"), ("이", "이평"), ("지", "지지저항"), ("추", "추세"), ("격", "이격도"), ("깨", "시가")]
ICON = {1: "🟢", -1: "🔴", 0: "⚪"}
DEFAULTS = {"enabled": False, "groups": ["nasdaq", "gold"], "tf": "1h", "ma_type": "SMA", "ma_fast": 20, "ma_slow": 120,
            "di_len": 14, "di_trend": 0.5, "di_band": 0.1, "di_ob": 1.0, "di_mode": "rev", "strong": 5, "only_strong": False}
HIST = 8                     # 표 아래 '최근 봉' 줄 (트뷰 패널의 봉 아래 색 네모)
WIN_LIVE = 200               # 실시간 차트 위 우위표 - 받을 봉 수 (120이평 + 여유)
LOOP_SEC = 60
FRESH_SEC = 15 * 60          # 마감한 지 이 시간 안일 때만 자동으로 보냄 (서버를 켠 순간 옛 봉을 보내지 않게)
NEAR_ATR = 0.5               # 지지저항: 이 ATR 안이면 '근접'
OPEN_BUF = 0.1               # 오늘시가: 이 ATR 넘게 벗어나야 '깼다'
_sent: dict[tuple, int] = {}   # (종목, 시간봉) → 마지막으로 보낸(또는 본) 봉 시각


# ══ 설정 ═══════════════════════════════════════════════════════════
def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("edge_table") or {}
    out = dict(DEFAULTS)
    out["enabled"] = bool(raw.get("enabled", DEFAULTS["enabled"]))
    if isinstance(raw.get("groups"), list) and raw["groups"]:
        out["groups"] = [str(g) for g in raw["groups"]][:6]
    out["tf"] = raw.get("tf") if raw.get("tf") in TFS else DEFAULTS["tf"]
    out["ma_type"] = raw.get("ma_type") if raw.get("ma_type") in ("SMA", "EMA") else DEFAULTS["ma_type"]
    out["di_mode"] = raw.get("di_mode") if raw.get("di_mode") in ("rev", "trend") else DEFAULTS["di_mode"]
    out["only_strong"] = bool(raw.get("only_strong", DEFAULTS["only_strong"]))
    for k, lo, hi, cast in (("ma_fast", 3, 200, int), ("ma_slow", 10, 400, int), ("di_len", 2, 100, int),
                            ("di_trend", 0.05, 10.0, float), ("di_band", 0.0, 5.0, float), ("di_ob", 0.1, 20.0, float), ("strong", 1, 8, int)):
        try:
            out[k] = min(hi, max(lo, cast(raw.get(k, DEFAULTS[k]))))
        except (TypeError, ValueError):
            pass
    if out["ma_fast"] >= out["ma_slow"]:
        out["ma_fast"], out["ma_slow"] = DEFAULTS["ma_fast"], DEFAULTS["ma_slow"]
    if out["di_trend"] >= out["di_ob"]:
        out["di_trend"], out["di_ob"] = DEFAULTS["di_trend"], DEFAULTS["di_ob"]
    out["di_band"] = min(out["di_band"], out["di_trend"], out["di_ob"] - out["di_trend"])   # 추세지속형 칸이 0 · 과매수를 넘지 않게
    return out


def save_cfg(patch: dict) -> dict:
    from services.settings_service import update_settings
    cur = cfg()
    cur.update({k: v for k, v in (patch or {}).items() if k in DEFAULTS})
    update_settings({"edge_table": cur})
    return cfg()


# ══ 계산 (DB · MT5 없이 - 봉 리스트 [{t,o,h,l,c}] 만 받음) ═══════════════
def _sgn(x: float) -> int:
    return 1 if x > 0 else -1 if x < 0 else 0


def _bb(xs: list[float], n: int, k: float) -> tuple[float, float, float] | None:
    if len(xs) < n:
        return None
    w = xs[-n:]
    m = sum(w) / n
    sd = statistics.pstdev(w)
    return m, m + k * sd, m - k * sd


def _ma_series(xs: list[float], n: int, typ: str = "SMA") -> list[float | None]:
    """이평 값들 (xs 와 같은 길이, 앞쪽 모자란 곳은 None) - EMA 는 첫 n개 평균에서 시작"""
    out: list[float | None] = [None] * len(xs)
    if len(xs) < n:
        return out
    if typ == "EMA":
        a = 2 / (n + 1)
        e = sum(xs[:n]) / n
        out[n - 1] = e
        for i in range(n, len(xs)):
            e = a * xs[i] + (1 - a) * e
            out[i] = e
        return out
    s = sum(xs[:n])
    out[n - 1] = s / n
    for i in range(n, len(xs)):
        s += xs[i] - xs[i - n]
        out[i] = s / n
    return out


def _f(v: float, big: bool = True) -> str:
    return f"{v:,.0f}" if big and abs(v) >= 1000 else f"{v:,.2f}"


# ── ① 더블비 ──────────────────────────────────────────────────────
def _bb_state(src: list[float], n: int, k: float, x: dict) -> tuple[str, int]:
    """트뷰 bbState - 돌파 마감 +1 · 찌르고 꼬리 -1 · 이탈 마감 -1 · 하단 찌르고 꼬리 +1, 밴드 폭이 전 봉보다 넓어졌나"""
    _, up, lo = _bb(src, n, k)
    _, up0, lo0 = _bb(src[:-1], n, k)
    if x["c"] > up:
        s, b = "상단 돌파 마감", 1
    elif x["h"] > up:
        s, b = "상단 찌르고 꼬리", -1
    elif x["c"] < lo:
        s, b = "하단 이탈 마감", -1
    elif x["l"] < lo:
        s, b = "하단 찌르고 꼬리", 1
    else:
        s, b = "밴드 안", 0
    return s + (" · 확장" if up - lo > up0 - lo0 else " · 수축"), b


SQ_K, SQ_N = 0.5, 20          # 수축원비: 4/4 폭이 최근 SQ_N 봉 평균 폭의 SQ_K 배 이하


def squeeze_bb(cs: list[dict]) -> tuple[int, str]:
    """수축원비 (시가 4/4 볼린저만) → (점수 -2~+2, 설명) - 하단 닿음 = 상방 · 상단 닿음 = 하방, 몸통 ±2 · 꼬리 ±1"""
    if len(cs) < SQ_N + 5:
        return 0, ""
    op = [y["o"] for y in cs]
    widths = []
    for j in range(len(op) - SQ_N, len(op)):
        b = _bb(op[:j + 1], 4, 4.0)
        widths.append(b[1] - b[2])
    w, avg = widths[-1], sum(widths) / len(widths)
    if not avg or w > SQ_K * avg:
        return 0, ""
    _, up, lo = _bb(op, 4, 4.0)
    x = cs[-1]
    bt, bb = max(x["o"], x["c"]), min(x["o"], x["c"])
    lo_w, up_w = x["l"] <= lo, x["h"] >= up                # 꼬리 포함 닿음
    lo_b, up_b = bb <= lo, bt >= up                        # 몸통이 닿음
    pct = f"폭 평소의 {w / avg:.0%}"
    if lo_b and not up_b:
        return 2, f"⭐ 수축원비 - 오므라든 4/4 하단에 몸통 (상방 · 강함) · {pct}"
    if up_b and not lo_b:
        return -2, f"⭐ 수축원비 - 오므라든 4/4 상단에 몸통 (하방 · 강함) · {pct}"
    if lo_b and up_b:
        return 0, f"수축원비 - 몸통이 4/4 위아래 다 닿음 (방향 판정 안 함) · {pct}"
    if lo_w and not up_w:
        return 1, f"⭐ 수축원비 - 오므라든 4/4 하단에 꼬리 (상방) · {pct}"
    if up_w and not lo_w:
        return -1, f"⭐ 수축원비 - 오므라든 4/4 상단에 꼬리 (하방) · {pct}"
    if lo_w and up_w:
        return 0, f"수축원비 - 꼬리가 4/4 위아래 다 닿음 (방향 판정 안 함) · {pct}"
    return 0, f"4/4 수축 중 ({pct}) · 아직 안 닿음"


def bb_kind(cs: list[dict], fast: int = 20, typ: str = "SMA") -> dict:
    """더블비 종류 - {"sq_v": 수축원비 -2~+2, "brk": 돌파 ±1, "basic": 기본 ±1, "rev": 변곡 ±1, "old": 예전 판정,
    "ma": 20이평 기울기, "sq": 20/2 수축(1)/확장(-1)}"""
    x = cs[-1]
    cl, op = [y["c"] for y in cs], [y["o"] for y in cs]
    _, u20, l20 = _bb(cl, 20, 2.0)
    _, u4, l4 = _bb(op, 4, 4.0)
    _, u20o, l20o = _bb(cl[:-1], 20, 2.0)
    brk = 1 if x["c"] > u20 and x["c"] > u4 else -1 if x["c"] < l20 and x["c"] < l4 else 0
    rev = (-1 if x["h"] > u20 and x["h"] > u4 and x["c"] <= u20 and x["c"] <= u4 else
           1 if x["l"] < l20 and x["l"] < l4 and x["c"] >= l20 and x["c"] >= l4 else 0)
    ms = _ma_series(cl, fast, typ)
    slope = _sgn(ms[-1] - ms[-4]) if len(ms) >= 4 and ms[-4] is not None else 0
    basic = 1 if slope > 0 and x["l"] < max(l20, l4) else -1 if slope < 0 and x["h"] > min(u20, u4) else 0
    old = _sgn(_bb_state(cl, 20, 2.0, x)[1] + _bb_state(op, 4, 4.0, x)[1])
    sq_v, sq_t = squeeze_bb(cs)
    return {"sq_v": sq_v, "sq_t": sq_t, "brk": brk, "basic": basic, "rev": rev, "old": old, "ma": slope,
            "sq": 1 if u20 - l20 < u20o - l20o else -1, "u20": u20, "l20": l20, "u4": u4, "l4": l4}


def double_bb(cs: list[dict], fast: int = 20, typ: str = "SMA") -> dict:
    """더블비 - 수축원비 → 돌파더블비 → 기본더블비 → 변곡더블비 (먼저 맞는 것 하나)"""
    if len(cs) < 25:
        return {"v": 0, "txt": "봉이 모자라요"}
    k = bb_kind(cs, fast, typ)
    w = " · 밴드 수축" if k["sq"] > 0 else " · 밴드 확장"
    if k["sq_v"]:                                      # 표 점수는 ±1 (1년 검증에서 몸통 ±2 근거가 안 보여 낮춤) · 설명에 몸통/꼬리
        return {"v": _sgn(k["sq_v"]), "txt": k["sq_t"]}
    w += f" | {k['sq_t']}" if k["sq_t"] else ""
    if k["brk"]:
        return {"v": k["brk"], "txt": f"돌파더블비 - 두 밴드 {'위로 돌파' if k['brk'] > 0 else '아래로 이탈'} 마감" + w}
    if k["basic"]:
        return {"v": k["basic"], "txt": f"기본더블비 - {fast}이평 {'우상향 · 하단' if k['basic'] > 0 else '우하향 · 상단'} 찌름 (되돌림)" + w}
    if k["rev"]:
        return {"v": k["rev"], "txt": f"변곡더블비 - 두 밴드 {'상단' if k['rev'] < 0 else '하단'} 찌르고 꼬리 마감" + w}
    x = cs[-1]
    where = ("상단 근처" if x["c"] > (k["u20"] + k["l20"]) / 2 else "하단 근처")
    return {"v": 0, "txt": f"해당 없음 (밴드 안 · {where} · {fast}이평 {'우상향' if k['ma'] > 0 else '우하향' if k['ma'] < 0 else '평평'})" + w}


# ── ② 캔들 ────────────────────────────────────────────────────────
def candle(cs: list[dict]) -> dict:
    """트뷰와 같은 순서: 망치 → 역망치 → 도지 → 꽉찬 봉 (※ 앞 5봉 흐름은 설명만)"""
    if len(cs) < 7:
        return {"v": 0, "txt": "봉이 모자라요"}
    x = cs[-1]
    o, h, l, c = x["o"], x["h"], x["l"], x["c"]
    rng, body = h - l, abs(c - o)
    upw, low = h - max(o, c), min(o, c) - l
    flow = cs[-2]["c"] - cs[-7]["c"]
    ctx = " · 하락 뒤" if flow < 0 else " · 상승 뒤" if flow > 0 else ""
    if rng <= 0:
        return {"v": 0, "txt": "도지 (움직임 없음)"}
    if low >= 2 * body and upw <= 0.25 * rng:
        return {"v": 1, "txt": "망치 (아래꼬리 긺)" + ctx + (" ※ 교수형일 수 있음" if flow > 0 else "")}
    if upw >= 2 * body and low <= 0.25 * rng:
        return {"v": -1, "txt": "역망치 (위꼬리 긺)" + ctx + (" ※ 반등 시도일 수 있음" if flow < 0 else "")}
    if body / rng <= 0.1:
        return {"v": 0, "txt": "도지 (방향 없음 · 전환 경고)"}
    if body / rng >= 0.7:
        return {"v": 1 if c > o else -1, "txt": f"꼬리 없는 장대{'양봉' if c > o else '음봉'} (몸통 {body / rng:.0%})"}
    return {"v": 0, "txt": f"{'양봉' if c > o else '음봉'} (보통)"}


# ── ③ 이평 ────────────────────────────────────────────────────────
def ma_view(cs: list[dict], fast: int, slow: int, typ: str = "SMA") -> dict:
    """부호(정배열 + 단기 기울기 + 장기 기울기) - 기울기는 3봉 전과 비교 (※ 최근 5봉 골든 · 데드크로스 표시)"""
    c = [x["c"] for x in cs]
    if len(c) < slow + 5:
        return {"v": 0, "txt": f"봉이 모자라요 ({slow}이평은 {slow + 5}봉 필요)"}
    ms, ml = _ma_series(c, fast, typ), _ma_series(c, slow, typ)
    align = _sgn(ms[-1] - ml[-1])
    ss, sl = _sgn(ms[-1] - ms[-4]), _sgn(ml[-1] - ml[-4])
    word = lambda v: "우상향" if v > 0 else "우하향" if v < 0 else "평평"
    txt = f"{'정배열' if align > 0 else '역배열' if align < 0 else '겹침'} · {fast} {word(ss)} · {slow} {word(sl)}"
    for k in range(5):                                # 최근 5봉 안 크로스
        j = len(c) - 1 - k
        if ml[j - 1] is None:
            break
        d_now, d_old = ms[j] - ml[j], ms[j - 1] - ml[j - 1]
        if d_old <= 0 < d_now or d_old >= 0 > d_now:
            txt += f" · {'골든' if d_now > 0 else '데드'}크로스 {'방금' if k == 0 else f'{k}봉 전'}"
            break
    return {"v": _sgn(align + ss + sl), "txt": txt}


# ── 오늘 시가 · 시가봉 (④ · ⑦ 같이 씀) ─────────────────────────────
def day_info(bar: dict, h1: list[dict], bdate) -> dict | None:
    """bar 가 속한 날(브로커 날짜)의 시가 · 시가봉(첫 1시간봉) 고가 · 저가, bar 전까지의 오늘 고가 · 저가
    bdate: 봉 시각 → 브로커 날짜"""
    d = bdate(bar["t"])
    day = [x for x in h1 if bdate(x["t"]) == d]
    if not day or day[0]["t"] > bar["t"]:
        return None
    first = day[0]
    pre = [x for x in day if x["t"] < bar["t"]]
    return {"op": first["o"], "obh": first["h"], "obl": first["l"], "first_t": first["t"],
            "dh": max(x["h"] for x in pre) if pre else None, "dl": min(x["l"] for x in pre) if pre else None}


# ── ④ 지지저항 ────────────────────────────────────────────────────
def _zone_near(price: float, zones: list[tuple[str, float, float]], atr: float | None, ktr: float | None = None) -> tuple[int, str]:
    """※ 매물대(services/zones.py) 0.5 ATR 안 지지 +1 · 저항 -1"""
    if not atr or not zones:
        return 0, ""
    inside = [z for z in zones if z[1] <= price <= z[2] and z[2] > z[1]]
    if inside:
        n, lo, hi = min(inside, key=lambda z: z[2] - z[1])
        return 0, f"{n} {_f(lo)}~{_f(hi)} 안"
    below = [z for z in zones if z[2] < price]
    above = [z for z in zones if z[1] > price]
    sup = max(below, key=lambda z: z[2]) if below else None
    res = min(above, key=lambda z: z[1]) if above else None
    ds = (price - sup[2]) / atr if sup else None
    dr = (res[1] - price) / atr if res else None
    if ds is not None and ds <= NEAR_ATR and (dr is None or ds <= dr):
        return 1, f"{sup[0]} {_f(sup[2])} 지지 근접 ({ds:.1f}ATR" + (f" · {ds * atr / ktr:.1f}KTR" if ktr else "") + ")"
    if dr is not None and dr <= NEAR_ATR:
        return -1, f"{res[0]} {_f(res[1])} 저항 근접 ({dr:.1f}ATR" + (f" · {dr * atr / ktr:.1f}KTR" if ktr else "") + ")"
    bits = ([f"지지 {_f(sup[2])}"] if sup else []) + ([f"저항 {_f(res[1])}"] if res else [])
    return 0, " · ".join(bits)


def sr_view(cs: list[dict], day: dict | None, zones: list | None = None, atr: float | None = None, ktr: float | None = None) -> dict:
    """트뷰: 시가봉 상단 지지 +1 · 하단 저항 -1 · 안(공방) · 관통 · 미접촉 → 판정이 없으면 ※ 매물대 근접"""
    if len(cs) < 2:
        return {"v": 0, "txt": "봉이 모자라요"}
    x, c1 = cs[-1], cs[-2]["c"]
    v = 0
    if day is None:
        s = "시가봉 대기"
    else:
        hi, lo = day["obh"], day["obl"]
        touch = x["h"] >= lo and x["l"] <= hi
        if c1 >= hi and x["l"] <= hi and x["c"] > hi:
            s, v = f"시가봉 상단 {_f(hi)} 지지", 1
        elif c1 <= lo and x["h"] >= lo and x["c"] < lo:
            s, v = f"시가봉 하단 {_f(lo)} 저항", -1
        elif touch and lo <= x["c"] <= hi:
            s = f"시가봉 {_f(lo)}~{_f(hi)} 안 (공방)"
        elif touch:
            s = "시가봉 관통"
        else:
            s = "시가봉 위 (미접촉)" if x["c"] > hi else "시가봉 아래 (미접촉)"
    zv, zt = _zone_near(x["c"], zones or [], atr, ktr)
    if v == 0 and zv:
        v = zv
    return {"v": v, "txt": s + (f" | ※ {zt}" if zt else "")}


# ── ⑤ 추세 ────────────────────────────────────────────────────────
def _pivots(cs: list[dict], n: int = 3) -> tuple[list[tuple[int, float]], list[tuple[int, float]]]:
    """좌우 n봉 피벗 고점 · 저점 [(인덱스, 가격)] - 트뷰 ta.pivothigh/low 처럼 오른쪽 n봉이 지나야 확정
    (같은 값이 이어지면 가장 오른쪽 봉)"""
    highs, lows = [], []
    for i in range(n, len(cs) - n):
        left, right = cs[i - n:i], cs[i + 1:i + n + 1]
        if cs[i]["h"] >= max(x["h"] for x in left) and cs[i]["h"] > max(x["h"] for x in right):
            highs.append((i, cs[i]["h"]))
        if cs[i]["l"] <= min(x["l"] for x in left) and cs[i]["l"] < min(x["l"] for x in right):
            lows.append((i, cs[i]["l"]))
    return highs, lows


def _with_provisional(cs: list[dict], highs: list, lows: list) -> tuple[list, list]:
    """※ 되돌림 % 용 - 아직 확정 안 된 최신 고점 · 저점도 포함 (마지막 확정 피벗 뒤의 최고점 · 최저점)"""
    allp = sorted([(i, p, "H") for i, p in highs] + [(i, p, "L") for i, p in lows])
    if not allp:
        return highs, lows
    i0, p0, k0 = allp[-1]
    tail = cs[i0 + 1:]
    if not tail:
        return highs, lows
    if k0 == "L":
        j = max(range(len(tail)), key=lambda x: tail[x]["h"])
        if tail[j]["h"] > p0:
            highs = highs + [(i0 + 1 + j, tail[j]["h"])]
    else:
        j = min(range(len(tail)), key=lambda x: tail[x]["l"])
        if tail[j]["l"] < p0:
            lows = lows + [(i0 + 1 + j, tail[j]["l"])]
    return highs, lows


def trend_view(cs: list[dict], pv: int = 3) -> dict:
    """트뷰: 저점↑ 고점↑ +1 · 저점↓ 고점↓ -1 · (수렴 · 확산)  ※ 추세선 유지 · 되돌림 %"""
    cs = cs[-120:]
    if len(cs) < 20:
        return {"v": 0, "txt": "봉이 모자라요"}
    highs, lows = _pivots(cs, pv)
    if len(highs) < 2 or len(lows) < 2:
        return {"v": 0, "txt": "피벗 부족"}
    hh, lh = highs[-1][1] > highs[-2][1], highs[-1][1] < highs[-2][1]
    hl, ll = lows[-1][1] > lows[-2][1], lows[-1][1] < lows[-2][1]
    v = 1 if hl and hh else -1 if ll and lh else 0
    txt = (("저점↑" if hl else "저점↓" if ll else "저점=") + " " + ("고점↑" if hh else "고점↓" if lh else "고점=")
           + (" (수렴)" if hl and lh else " (확산)" if hh and ll else ""))
    n, p = len(cs) - 1, cs[-1]["c"]
    extra = []
    if v:                                           # ※ 추세선: 마지막 두 저점(상승) · 고점(하락)을 이은 선
        (i1, p1), (i2, p2) = (lows if v > 0 else highs)[-2:]
        line = p2 + (p2 - p1) / (i2 - i1) * (n - i2)
        broke = p < line if v > 0 else p > line
        extra.append(f"추세선 {_f(line)} {'이탈 ⚠' if broke else '유지'}")
    ph, pl = _with_provisional(cs, highs, lows)     # ※ 되돌림: 마지막 파동
    (hi_i, hi_p), (lo_i, lo_p) = ph[-1], pl[-1]
    if hi_p > lo_p:
        r = (hi_p - p) / (hi_p - lo_p) * 100 if hi_i > lo_i else (p - lo_p) / (hi_p - lo_p) * 100
        r = max(r, 0.0)
        extra.append(f"{'상승' if hi_i > lo_i else '하락'} 파동 되돌림 "
                     + ("100% 넘음" if r > 100 else f"{r:.0f}% ({'얕음' if r <= 38.2 else '보통' if r <= 61.8 else '깊음'})"))
    return {"v": v, "txt": txt + (" | ※ " + " · ".join(extra) if extra else "")}


# ── ⑥ 이격도 ──────────────────────────────────────────────────────
def di_view(cs: list[dict], n: int = 14, trend: float = 0.5, ob: float = 1.0, mode: str = "rev", band: float = 0.1) -> dict:
    """트뷰 Perfect RSI + DI 와 같은 DI = 100 × (종가 − n이평) ÷ n이평
    추세지속형은 trend 부근(trend ± band, 기본 0.4 ~ 0.6)만 · 그 위 ~ 과매수 전은 강세 · 약세 0점"""
    c = [x["c"] for x in cs]
    if len(c) < n:
        return {"v": 0, "txt": "봉이 모자라요"}
    m = sum(c[-n:]) / n
    di = 100 * (c[-1] - m) / m
    sign = -1 if mode == "rev" else 1
    if di >= ob:
        v, z = sign, "과매수" + (" → 되돌림 쪽" if mode == "rev" else " → 힘 강함")
    elif di <= -ob:
        v, z = -sign, "과매도" + (" → 반등 쪽" if mode == "rev" else " → 힘 약함")
    elif di > trend + band:
        v, z = 0, "강세 · 과매수 전"
    elif di < -trend - band:
        v, z = 0, "약세 · 과매도 전"
    elif di >= trend - band:
        v, z = 1, "상승추세지속형"
    elif di <= -trend + band:
        v, z = -1, "하락추세지속형"
    else:
        v, z = 0, "중심 부근"
    return {"v": v, "txt": f"DI {di:+.2f} · {z}"}


# ── ⑦ 깨 ──────────────────────────────────────────────────────────
def break_view(cs: list[dict], day: dict | None, hm=None) -> dict:
    """트뷰: 부호(오늘 시가 위/아래 + 시가봉 위/아래 + 고가 갱신 - 저가 갱신)"""
    if day is None or len(cs) < 2:
        return {"v": 0, "txt": "오늘 시가봉이 아직 없어요"}
    x, c1 = cs[-1], cs[-2]["c"]
    c, op, hi, lo = x["c"], day["op"], day["obh"], day["obl"]
    o_side = _sgn(c - op)
    if c > op >= c1:
        ot = "시가 상향돌파"
    elif c < op <= c1:
        ot = "시가 하향이탈"
    else:
        ot = "시가 위" if o_side > 0 else "시가 아래" if o_side < 0 else "시가"
    b_side = 1 if c > hi else -1 if c < lo else 0
    if c > hi >= c1:
        bt = "시가봉 상단돌파"
    elif c < lo <= c1:
        bt = "시가봉 하단이탈"
    else:
        bt = "시가봉 위" if b_side > 0 else "시가봉 아래" if b_side < 0 else "시가봉 안"
    up = day["dh"] is not None and x["h"] > day["dh"]
    dn = day["dl"] is not None and x["l"] < day["dl"]
    txt = f"{ot} ({_f(op)}, {c - op:+,.1f}) · {bt}" + (" · 고가갱신" if up else "") + (" · 저가갱신" if dn else "")
    return {"v": _sgn(o_side + b_side + (1 if up else 0) - (1 if dn else 0)), "txt": txt}


# ── 합치기 ────────────────────────────────────────────────────────
def evaluate(cs: list[dict], h1: list[dict], bdate, c: dict, zones: list | None = None, zatr: float | None = None,
             hm=None, zktr: float | None = None) -> list[tuple[str, str, dict]]:
    """cs 의 마지막 봉(끝난 봉) 기준 7칸"""
    day = day_info(cs[-1], h1, bdate)
    return [("더", "더블비", double_bb(cs, c["ma_fast"], c["ma_type"])), ("캔", "캔들", candle(cs)),
            ("이", "이평", ma_view(cs, c["ma_fast"], c["ma_slow"], c["ma_type"])),
            ("지", "지지저항", sr_view(cs, day, zones, zatr, zktr)), ("추", "추세", trend_view(cs)),
            ("격", "이격도", di_view(cs, c["di_len"], c["di_trend"], c["di_ob"], c["di_mode"], c["di_band"])),
            ("깨", "깨", break_view(cs, day, hm))]


def score_of(rows: list) -> int:
    return sum(r[2]["v"] for r in rows)


def verdict(score: int, strong: int = 5) -> str:
    w = "🟢 매수" if score > 0 else "🔴 매도" if score < 0 else "⚪ 중립"
    return w + (" · 강한 우위 ⭐" if abs(score) >= strong else "")


def render(label: str, tf: str, closed_at: str, price: float | None, rows: list[tuple[str, str, dict]],
           hist: list[tuple[str, list[int]]] | None = None, strong: int = 5) -> str:
    """텔레그램 HTML - 7칸 + 합계, 아래에 최근 봉 색 줄 (트뷰 패널처럼)"""
    sc = score_of(rows)
    lines = [f"📊 <b>더캔이지추격깨</b> · {html.escape(label)} · {TF_KR[tf]}봉 ({closed_at} 마감)"
             + (f"\n지금 {_f(price)}" if price is not None else ""), ""]
    for k, name, r in rows:
        lines.append(f"{ICON[_sgn(r['v'])] * max(1, abs(r['v']))} <b>{k}</b> {name} · {html.escape(r['txt'])}")
    lines += ["", f"합계 <b>{sc:+d} / 7</b>  →  <b>{verdict(sc, strong)}</b>"]
    if hist:
        lines += ["", f"<b>최근 {len(hist)}봉</b> (왼쪽 오래된 봉 → 오른쪽 방금)"]
        for i, (k, name, _) in enumerate(rows):
            lines.append(f"{k} " + "".join(ICON[_sgn(h[1][i])] for h in hist))
        lines.append("합계 " + " ".join(f"{sum(h[1]):+d}" for h in hist))
        lines.append(f"<i>{hist[0][0]} ~ {hist[-1][0]} 마감</i>")
    lines.append(f"<i>정리표일 뿐 진입 신호는 아니에요 · ±{strong} 이상이면 강한 우위</i>")
    return "\n".join(lines)


# ══ 데이터 (MT5 봉 · 매물대) ═════════════════════════════════════════
def _broker_date(t: int, now: datetime):
    """봉 시각(UTC epoch) → 브로커 날짜 (브로커 시간 = 뉴욕 + 7시간, 서머타임 자동)"""
    from services.guidelines import _broker_offset_sec
    return datetime.fromtimestamp(t + _broker_offset_sec(now), timezone.utc).date()


def _hm(ts: int) -> str:
    return datetime.fromtimestamp(ts, KST).strftime("%H:%M")


def _clean(cs: list[dict], sec: int, now: datetime) -> list[dict]:
    return [x for x in cs if x.get("c") is not None and x.get("o") is not None and x["t"] + sec <= now.timestamp()]


async def _aid() -> int | None:
    from services import oneway
    ids = await oneway._account_ids()
    return ids[0] if ids else None


async def latest_closed(aid: int, group: str, tf: str, now: datetime | None = None) -> int | None:
    """가장 최근에 마감한 봉의 시작 시각 (UTC epoch) - 새 봉이 마감했는지 가볍게 볼 때"""
    from services import grid
    now = now or datetime.now(KST)
    cs = _clean(await grid._candles(aid, group, "mt5", tf, now - timedelta(hours=10), now), TFS[tf], now)
    return cs[-1]["t"] if cs else None


async def build(aid: int, group: str, tf: str | None = None, now: datetime | None = None) -> dict:
    """{text, rows, score, ...} - 방금 마감한 봉 기준 우위표 + 최근 HIST 봉 색 줄"""
    from services import grid, zones
    c = cfg()
    tf = tf or c["tf"]
    now = now or datetime.now(KST)
    sec = TFS[tf]
    span = timedelta(days=30 if tf == "1h" else 55)
    cs = _clean(await grid._candles(aid, group, "mt5", tf, now - span, now), sec, now)
    if len(cs) < 25:
        raise ValueError("봉이 모자라요 (MT5 연결 · 과거 봉을 확인하세요)")
    h1 = _clean(await grid._candles(aid, group, "mt5", "1h", now - timedelta(days=5), now), 3600, now) if tf != "1h" else cs
    bdate = lambda t: _broker_date(t, now)

    price = None
    try:
        price, _ = await zones._price(aid, group, now)
    except Exception:
        pass

    zl, zatr = [], None                                         # ※ 매물대 (1시간 박스 · 거래량 봉우리 · 120이평)
    try:
        zr = await asyncio.wait_for(zones.compute(aid, group, now), 40)
        zl = list(zones._entry_zones(zr)) + [("거래량 봉우리", z["lo"], z["hi"]) for z in zr.get("zones") or []]
        if zr.get("ma"):
            zl.append(("1시간 120이평", zr["ma"], zr["ma"]))
        zl = [z for z in zl if z[2] >= z[1]]
        zatr = zr.get("atr")
    except Exception as e:
        print(f"[edge_table] 매물대 못 받음 (시가봉만 봄): {getattr(e, 'detail', e)}")

    from services import ktr_now
    zktr = ktr_now.get(group, "1h")
    rows = evaluate(cs, h1, bdate, c, zl, zatr, _hm, zktr)
    hist = []                                                   # 최근 봉마다 같은 판정 (매물대는 지금 것으로)
    for j in range(HIST - 1, -1, -1):
        sub = cs[:len(cs) - j]
        if len(sub) < 25:
            continue
        rw = rows if j == 0 else evaluate(sub, h1, bdate, c, zl, zatr, _hm, zktr)
        hist.append((_hm(sub[-1]["t"] + sec), [r[2]["v"] for r in rw]))
    label = zones._label(group)
    sc = score_of(rows)
    return {"text": render(label, tf, _hm(cs[-1]["t"] + sec), price, rows, hist, c["strong"]), "rows": rows,
            "label": label, "tf": tf, "closed_t": cs[-1]["t"], "price": price, "score": sc, "verdict": verdict(sc, c["strong"])}


def _atr(cs: list[dict], n: int = 14) -> float | None:
    trs = []
    for p, x in zip(cs[-n - 1:], cs[-n:]):
        trs.append(max(x["h"], p["c"]) - min(x["l"], p["c"]))
    return sum(trs) / len(trs) if trs else None


# ══ 자동 발송 ═══════════════════════════════════════════════════════
def _tg(text: str) -> None:
    import requests
    from services import alert_level
    from services.settings_service import telegram_cfg
    c = telegram_cfg()
    if not (c["bot_token"] and c["chat_id"]):
        return
    lv, text = alert_level.decorate_html("edge_table", text)
    if lv == "off":                                  # 🚫 끔 (/중요도)
        return
    try:
        requests.post(f"https://api.telegram.org/bot{c['bot_token']}/sendMessage",
                      json={"chat_id": __import__("services.rooms", fromlist=["to"]).to("edge_table", c["chat_id"]), "text": text, "parse_mode": "HTML", "disable_web_page_preview": True,
                            **({"disable_notification": True} if lv == "quiet" else {})}, timeout=10)
    except Exception as e:
        print(f"[edge_table] 텔레그램 실패: {e}")


async def check_once() -> None:
    c = cfg()
    if not c["enabled"]:
        return
    aid = await _aid()
    if aid is None:
        return
    now = datetime.now(KST)
    for g in c["groups"]:
        try:
            t = await latest_closed(aid, g, c["tf"], now)
            if t is None or _sent.get((g, c["tf"])) == t:
                continue
            fresh = now.timestamp() - (t + TFS[c["tf"]]) <= FRESH_SEC
            first_seen = (g, c["tf"]) not in _sent
            _sent[(g, c["tf"])] = t
            if not fresh:                       # 서버를 켰을 때 이미 지난 봉이면 보내지 않고 기억만
                continue
            r = await asyncio.wait_for(build(aid, g, c["tf"], now), 60)
            if c["only_strong"] and abs(r["score"]) < c["strong"]:     # 강할 때만 (트뷰 alertcondition ±5 처럼)
                print(f"[edge_table] {g} {c['tf']} 합계 {r['score']:+d} - 약해서 안 보냄")
                continue
            await asyncio.to_thread(_tg, r["text"])
            print(f"[edge_table] {g} {c['tf']} {r['verdict']}" + (" (첫 확인)" if first_seen else ""))
        except Exception as e:
            print(f"[edge_table] {g} 실패: {getattr(e, 'detail', e)}")


async def loop() -> None:
    await asyncio.sleep(75)
    while True:
        try:
            from services import rust_server
            if not await rust_server.handles("edge_table"):    # 🦀 Rust 가 하고 있으면 쉼 (rust/server/src/et.rs)
                await check_once()
        except Exception as e:
            print(f"[edge_table] 확인 실패: {e}")
        await asyncio.sleep(LOOP_SEC)


# ══ 텔레그램 /우위표 ═════════════════════════════════════════════════
HELP = ("<i>/우위표 - 지금 표 (설정한 종목)\n/우위표 골드 2h - 그 종목 · 시간봉으로 한 번\n"
        "/우위표 켜기 · 끄기 - 봉이 마감할 때마다 자동으로\n/우위표 주기 1h | 2h\n/우위표 종목 나스닥 골드\n"
        "/우위표 강할때만 · 다보내기 - 합계 ±5 이상일 때만 자동으로 보낼지\n"
        "/우위표 검증 [일수] - 지난 1년(기본) 표가 맞았는지 · 칸별 · 내 거래와 비교\n"
        "/우위표 경고 - 표와 강하게 반대로 진입하면 ⚠️ (기본 나스닥만 · 켜기 · 끄기 · 기준 4 · 종목)</i>")


def _gkey(word: str) -> str | None:
    from services import symbols
    w = (word or "").lower()
    for g in symbols.groups():
        if w in (g["key"].lower(), (g.get("label") or "").lower()):
            return g["key"]
    return None


def _tf_word(w: str) -> str | None:
    w = (w or "").lower().replace("시간", "h").replace("분", "m")
    return w if w in TFS else None


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    w = (arg or "").split()
    head = ""
    groups, tf = None, None
    if w and w[0] in ("켜기", "on"):
        save_cfg({"enabled": True})
        head = "✅ 켰어요 - 봉이 마감할 때마다 보냅니다\n"
    elif w and w[0] in ("끄기", "off"):
        save_cfg({"enabled": False})
        head = "🔕 껐어요 (/우위표 로 지금 표는 볼 수 있어요)\n"
    elif w and w[0] in ("주기", "시간봉", "tf"):
        t = _tf_word(w[1]) if len(w) > 1 else None
        if t:
            save_cfg({"tf": t})
            head = f"✅ {TF_KR[t]}봉이 마감할 때마다 · 표도 {TF_KR[t]}봉 기준으로 만듭니다\n"
        else:
            head = "주기는 1h 또는 2h 로 적어 주세요\n"
    elif w and w[0] in ("강할때만", "strong"):
        save_cfg({"only_strong": True})
        head = f"✅ 합계가 ±{cfg()['strong']} 이상일 때만 자동으로 보냅니다\n"
    elif w and w[0] in ("다보내기", "all"):
        save_cfg({"only_strong": False})
        head = "✅ 봉이 마감할 때마다 다 보냅니다\n"
    elif w and w[0] in ("경고", "warn"):
        from services import edge_check                  # 우위표 반대 진입 경고 설정
        await edge_check.warn_cmd(live, client, token, cid, w[1:])
        return
    elif w and w[0] in ("검증", "check", "backtest"):
        from services import edge_check                  # 지난 N일 다시 매겨 보기 (services/edge_check.py)
        await edge_check.cmd(live, client, token, cid, " ".join(w[1:]))
        return
    elif w and w[0] in ("종목", "groups"):
        gs = [g for g in (_gkey(x) for x in w[1:]) if g]
        if gs:
            save_cfg({"groups": gs})
            head = f"✅ 종목: {', '.join(gs)}\n"
        else:
            head = "종목 이름을 못 찾았어요 (예: /우위표 종목 나스닥 골드)\n"
    else:
        for x in w:
            if _gkey(x):
                groups = (groups or []) + [_gkey(x)]
            elif _tf_word(x):
                tf = _tf_word(x)
    c = cfg()
    status = (f"⏰ 자동 발송 <b>{'켜짐' if c['enabled'] else '꺼짐'}</b> · {TF_KR[c['tf']]}봉 마감마다 · "
              f"{', '.join(c['groups'])}" + (f" · 합계 ±{c['strong']} 이상일 때만" if c["only_strong"] else ""))
    if w and w[0] in ("켜기", "on", "끄기", "off", "주기", "시간봉", "tf", "종목", "groups", "강할때만", "strong", "다보내기", "all"):
        await live._send(client, token, cid, head + status + "\n\n" + HELP)
        return
    aid = await _aid()
    if aid is None:
        await live._send(client, token, cid, "잠금을 켠 계좌가 없어 시세를 못 받아요")
        return
    sent = 0
    for g in (groups or c["groups"]):
        try:
            r = await asyncio.wait_for(build(aid, g, tf or c["tf"]), 60)
            await live._send(client, token, cid, r["text"])
            sent += 1
        except Exception as e:
            await live._send(client, token, cid, f"{html.escape(g)} 표를 못 만들었어요: {html.escape(str(getattr(e, 'detail', e))[:150])}")
    if sent:
        await live._send(client, token, cid, status + "\n" + HELP)
