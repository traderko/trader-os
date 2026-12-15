"""더캔이지추격깨 우위표 - 시간봉(1시간 · 2시간)이 마감될 때마다 '지금 매수 쪽이 유리한지 매도 쪽이 유리한지'를 7칸 표로

  더  더블비      시가 볼린저(4,4) + 종가 볼린저(20,2)
  캔  캔들        망치 · 역망치 · 도지 · 꼬리 없는 장대봉 (방금 마감한 봉)
  이  이평        20이평 우상향/우하향 · 20/120 골든 · 데드크로스
  지  지지저항    매물대(services/zones.py)에서 지금 가격이 어디 있는지
  추  추세        고점 · 저점 흐름 + 추세선 + 되돌림 %
  격  이격도      종가 ÷ 20이평 - 평소보다 너무 벌어졌으면 되돌림 쪽
  깨  오늘시가    오늘 일봉 시가를 위로 깼나 아래로 깼나

칸마다 🟢 매수 우위(+1) · 🔴 매도 우위(-1) · ⚪ 중립(0) 으로 세고, 🟢 수 - 🔴 수가 min_diff(기본 2) 이상이면 한쪽 우위, 아니면 '팽팽'.
※ 칸이 같은 방향을 가리킨다고 이기는 건 아님 - 지금 장을 한눈에 보려는 정리표 (매물대처럼 방향을 알려 주지 않는 칸은 근접 여부만 봄)

판단 규칙 (끝난 봉만 · 지지저항과 오늘시가는 지금 가격)
  더  종가가 시가볼린저(4,4) 상단 위 = 🟢 · 하단 아래 = 🔴 · 밴드 안이면 종가가 20/2 중심선과 시가 4이평 둘 다 위 = 🟢 · 둘 다 아래 = 🔴 · 엇갈리면 ⚪
  캔  도지(몸통 ≤ 봉 길이 10%) ⚪ 전환 경고
      꼬리 없는 장대봉(몸통 ≥ 직전 20봉 평균의 1.2배 + 위·아래 꼬리 각 10% 이하) 양봉 🟢 · 음봉 🔴
      망치(아래꼬리 ≥ 몸통 2배, 위꼬리 ≤ 봉 15%) 직전 5봉이 내려온 뒤 = 🟢 · 올라간 뒤 = 🔴(교수형)
      역망치(위꼬리 ≥ 몸통 2배, 아래꼬리 ≤ 봉 15%) 내려온 뒤 = 🟢 · 올라간 뒤 = 🔴(유성형)  그 밖은 ⚪
  이  빠른이평(20) 3봉 기울기와 빠른 vs 느린(120)이평 위치가 같은 방향이면 그쪽 · 엇갈리면 ⚪ (최근 5봉 안에 골든 · 데드크로스가 있으면 그 방향)
  지  박스 · 거래량 봉우리 · 120이평 안이면 아래 1/3 🟢(지지 쪽) · 위 1/3 🔴(저항 쪽) · 중간 ⚪,
      밖이면 가장 가까운 지지(아래)가 0.5 ATR 안 🟢 · 저항(위)이 0.5 ATR 안 🔴 · 둘 다 아니면 ⚪
  추  고점 · 저점이 둘 다 높아지면 상승 · 둘 다 낮아지면 하락 (3봉 고점 · 저점 기준) → 마지막 두 저점(고점)을 이은 추세선을 지키고 있고
      마지막 파동 되돌림이 61.8% 이하면 그 방향 · 추세선 이탈이나 61.8% 초과는 ⚪ (되돌림 38.2% 이하 얕음 · 61.8% 이하 보통 · 초과 깊음)
  격  이격도 = 종가 ÷ 이평 × 100. 최근 100봉 이격도 평균에서 σ 가 +disp_z(기본 2.0) 이상이면 과열 🔴 · -disp_z 이하면 침체 🟢 (되돌림 우위)
  깨  오늘(브로커 날짜 = 일봉) 시가에서 0.1 ATR 넘게 벗어난 쪽 = 지금 가격이 위 🟢 · 아래 🔴 · 시가 부근 ⚪.
      오늘 처음 깬 방향·시각을 같이 보여 줌 · 3번 넘게 왔다갔다 했으면 ⚪

설정 data/settings.json "edge_table": {enabled, groups, tf(1h|2h), ma_fast, ma_slow, disp_n, disp_z, min_diff}  기본 꺼짐
텔레그램 /우위표 (/edge) - 지금 표 · 켜기 · 끄기 · 주기 1h|2h · 종목 나스닥 골드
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
DEFAULTS = {"enabled": False, "groups": ["nasdaq", "gold"], "tf": "1h", "ma_fast": 20, "ma_slow": 120,
            "disp_n": 20, "disp_z": 2.0, "min_diff": 2}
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
    for k, lo, hi, cast in (("ma_fast", 3, 200, int), ("ma_slow", 10, 400, int), ("disp_n", 5, 200, int),
                            ("disp_z", 0.5, 6.0, float), ("min_diff", 1, 7, int)):
        try:
            out[k] = min(hi, max(lo, cast(raw.get(k, DEFAULTS[k]))))
        except (TypeError, ValueError):
            pass
    if out["ma_fast"] >= out["ma_slow"]:
        out["ma_fast"], out["ma_slow"] = DEFAULTS["ma_fast"], DEFAULTS["ma_slow"]
    return out


def save_cfg(patch: dict) -> dict:
    from services.settings_service import update_settings
    cur = cfg()
    cur.update({k: v for k, v in (patch or {}).items() if k in DEFAULTS})
    update_settings({"edge_table": cur})
    return cfg()


# ══ 계산 (DB · MT5 없이 - 봉 리스트 [{t,o,h,l,c}] 만 받음) ═══════════════
def _sma(xs: list[float], n: int) -> float | None:
    return sum(xs[-n:]) / n if len(xs) >= n else None


def _bb(xs: list[float], n: int, k: float) -> tuple[float, float, float] | None:
    if len(xs) < n:
        return None
    w = xs[-n:]
    m = sum(w) / n
    sd = statistics.pstdev(w)
    return m, m + k * sd, m - k * sd


def _f(v: float, big: bool = True) -> str:
    return f"{v:,.0f}" if big and abs(v) >= 1000 else f"{v:,.2f}"


def double_bb(cs: list[dict]) -> dict:
    """더블비 - 시가 볼린저(4,4) + 종가 볼린저(20,2)"""
    if len(cs) < 20:
        return {"v": 0, "txt": "봉이 모자라요"}
    o, c = [x["o"] for x in cs], [x["c"] for x in cs]
    b4, b20 = _bb(o, 4, 4), _bb(c, 20, 2)
    p = c[-1]
    m4, u4, l4 = b4
    m20, u20, l20 = b20
    if p > u4:
        v, a = 1, "종가가 시가볼린저(4,4) 상단 위"
    elif p < l4:
        v, a = -1, "종가가 시가볼린저(4,4) 하단 아래"
    else:
        up, dn = p > m20 and p > m4, p < m20 and p < m4
        v = 1 if up else -1 if dn else 0
        a = "시가볼(4,4) 안 · " + ("중심선 둘 다 위" if up else "중심선 둘 다 아래" if dn else "중심선 엇갈림")
    b = "20/2 상단 위(과열 주의)" if p > u20 else "20/2 하단 아래(과매도 주의)" if p < l20 else ("20/2 중심 위" if p > m20 else "20/2 중심 아래")
    return {"v": v, "txt": f"{a} · {b}"}


def candle(cs: list[dict]) -> dict:
    """방금 마감한 봉의 모양"""
    if len(cs) < 8:
        return {"v": 0, "txt": "봉이 모자라요"}
    x = cs[-1]
    o, h, l, c = x["o"], x["h"], x["l"], x["c"]
    rng = h - l
    if rng <= 0:
        return {"v": 0, "txt": "움직임 없는 봉"}
    body, upw, low = abs(c - o), h - max(o, c), min(o, c) - l
    prev = cs[-21:-1]
    avg_body = sum(abs(y["c"] - y["o"]) for y in prev) / len(prev)
    flow = cs[-2]["c"] - cs[-7]["c"]          # 직전 5봉 흐름
    down_b, up_b = flow < 0, flow > 0
    side = "양봉" if c > o else "음봉"
    if body <= 0.1 * rng:
        return {"v": 0, "txt": "도지 (방향 없음 · 전환 경고)"}
    if body >= 1.2 * avg_body and upw <= 0.1 * rng and low <= 0.1 * rng:
        return {"v": 1 if c > o else -1, "txt": f"꼬리 없는 장대{side} ({'상승' if c > o else '하락'} 힘)"}
    if low >= 2 * body and upw <= 0.15 * rng:
        if down_b:
            return {"v": 1, "txt": f"망치 ({side} · 하락 뒤 반등 신호)"}
        if up_b:
            return {"v": -1, "txt": f"망치 모양 ({side} · 상승 뒤 교수형 · 약세 신호)"}
        return {"v": 0, "txt": f"망치 모양 ({side} · 앞 흐름 없음)"}
    if upw >= 2 * body and low <= 0.15 * rng:
        if down_b:
            return {"v": 1, "txt": f"역망치 ({side} · 하락 뒤 반등 시도)"}
        if up_b:
            return {"v": -1, "txt": f"역망치 모양 ({side} · 상승 뒤 유성형 · 약세 신호)"}
        return {"v": 0, "txt": f"역망치 모양 ({side} · 앞 흐름 없음)"}
    return {"v": 0, "txt": f"특징 없는 {side}"}


def ma_view(cs: list[dict], fast: int, slow: int) -> dict:
    """이평 - 빠른이평 기울기 · 빠른 vs 느린 위치 · 최근 골든/데드크로스"""
    c = [x["c"] for x in cs]
    if len(c) < slow + 6:
        return {"v": 0, "txt": f"봉이 모자라요 ({slow}이평은 {slow + 6}봉 필요)"}
    f_now, f_prev, s_now = _sma(c, fast), _sma(c[:-3], fast), _sma(c, slow)
    slope = (f_now - f_prev) / f_now
    s1 = 1 if slope > 0.0001 else -1 if slope < -0.0001 else 0
    s2 = 1 if f_now > s_now else -1
    cross = None                                   # 최근 5봉 안 크로스 (몇 봉 전, 방향)
    for k in range(5):
        j = len(c) - k
        d_now = _sma(c[:j], fast) - _sma(c[:j], slow)
        d_old = _sma(c[:j - 1], fast) - _sma(c[:j - 1], slow)
        if d_old <= 0 < d_now:
            cross = (k, 1)
            break
        if d_old >= 0 > d_now:
            cross = (k, -1)
            break
    v = s1 if s1 == s2 else 0
    if v == 0 and cross:
        v = cross[1]
    txt = (f"{fast}이평 " + ("우상향" if s1 > 0 else "우하향" if s1 < 0 else "횡보")
           + f" · {fast}{'>' if s2 > 0 else '<'}{slow}")
    if cross:
        txt += f" · {'골든' if cross[1] > 0 else '데드'}크로스 {cross[0]}봉 전" if cross[0] else f" · {'골든' if cross[1] > 0 else '데드'}크로스 방금"
    return {"v": v, "txt": txt}


def sr_view(price: float | None, zones: list[tuple[str, float, float]], atr: float | None) -> dict:
    """지지저항 - zones: [(이름, lo, hi)] (hi == lo 이면 선)"""
    if price is None or not atr:
        return {"v": 0, "txt": "가격 · ATR 을 못 받았어요"}
    if not zones:
        return {"v": 0, "txt": "근처에 잡힌 매물대 없음"}
    inside = [z for z in zones if z[1] <= price <= z[2] and z[2] > z[1]]
    if inside:
        n, lo, hi = min(inside, key=lambda z: z[2] - z[1])          # 겹치면 가장 좁은 것
        pos = (price - lo) / (hi - lo)
        rng = f"{_f(lo)}~{_f(hi)}"
        if pos < 1 / 3:
            return {"v": 1, "txt": f"{n} {rng} 안 · 아래쪽 (지지 쪽)"}
        if pos > 2 / 3:
            return {"v": -1, "txt": f"{n} {rng} 안 · 위쪽 (저항 쪽)"}
        return {"v": 0, "txt": f"{n} {rng} 안 · 가운데"}
    below = [z for z in zones if z[2] < price]
    above = [z for z in zones if z[1] > price]
    sup = max(below, key=lambda z: z[2]) if below else None
    res = min(above, key=lambda z: z[1]) if above else None
    ds = (price - sup[2]) / atr if sup else None
    dr = (res[1] - price) / atr if res else None
    if ds is not None and ds <= NEAR_ATR and (dr is None or ds <= dr):
        return {"v": 1, "txt": f"{sup[0]} {_f(sup[2])} 바로 위 ({ds:.1f}ATR) · 지지 근접"}
    if dr is not None and dr <= NEAR_ATR:
        return {"v": -1, "txt": f"{res[0]} {_f(res[1])} 바로 아래 ({dr:.1f}ATR) · 저항 근접"}
    bits = []
    if sup:
        bits.append(f"지지 {_f(sup[2])} -{ds:.1f}ATR")
    if res:
        bits.append(f"저항 {_f(res[1])} +{dr:.1f}ATR")
    return {"v": 0, "txt": "매물대에서 떨어짐 · " + " · ".join(bits)}


def _pivots(cs: list[dict], n: int = 3) -> tuple[list[tuple[int, float]], list[tuple[int, float]]]:
    """3봉 고점 · 저점 → (고점들, 저점들) [(인덱스, 가격)]
    왼쪽 n봉보다 높고(낮고) 오른쪽 n봉보다 같거나 높은(낮은) 봉 - 같은 값이 이어지면 먼저 나온 봉"""
    highs, lows = [], []
    for i in range(n, len(cs) - n):
        left, right = cs[i - n:i], cs[i + 1:i + n + 1]
        if cs[i]["h"] > max(x["h"] for x in left) and cs[i]["h"] >= max(x["h"] for x in right):
            highs.append((i, cs[i]["h"]))
        if cs[i]["l"] < min(x["l"] for x in left) and cs[i]["l"] <= min(x["l"] for x in right):
            lows.append((i, cs[i]["l"]))
    return highs, lows


def _with_provisional(cs: list[dict], highs: list, lows: list) -> tuple[list, list]:
    """아직 3봉이 안 지나 확정 안 된 최신 고점 · 저점도 포함 - 마지막 확정 피벗 뒤의 최고점(저점)을 임시 피벗으로
    (이게 없으면 방금 만든 고점이 빠져서 되돌림을 엉뚱한 파동으로 잼)"""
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


def trend_view(cs: list[dict]) -> dict:
    """추세 - 고점 · 저점 흐름 + 추세선 + 마지막 파동 되돌림 %"""
    cs = cs[-80:]
    if len(cs) < 20:
        return {"v": 0, "txt": "봉이 모자라요"}
    highs, lows = _with_provisional(cs, *_pivots(cs))
    if len(highs) < 2 or len(lows) < 2:
        return {"v": 0, "txt": "고점 · 저점이 아직 모자라요"}
    n, p = len(cs) - 1, cs[-1]["c"]
    hh, hl = highs[-1][1] > highs[-2][1], lows[-1][1] > lows[-2][1]
    lh, ll = highs[-1][1] < highs[-2][1], lows[-1][1] < lows[-2][1]
    d = 1 if hh and hl else -1 if lh and ll else 0
    # 되돌림: 마지막 파동 (더 나중 피벗이 끝, 반대 종류의 마지막 피벗이 시작)
    (hi_i, hi_p), (lo_i, lo_p) = highs[-1], lows[-1]
    retr = None
    if hi_i > lo_i and hi_p > lo_p:
        retr = (hi_p - p) / (hi_p - lo_p) * 100        # 오른 파동 → 얼마나 내려왔나
    elif lo_i > hi_i and hi_p > lo_p:
        retr = (p - lo_p) / (hi_p - lo_p) * 100        # 내린 파동 → 얼마나 올라왔나
    rtxt = ""
    if retr is not None:
        r = max(retr, 0.0)
        rtxt = (" · 되돌림 100% 넘음 (시작점까지 되돌림)" if r > 100
                else f" · 되돌림 {r:.0f}% ({'얕음' if r <= 38.2 else '보통' if r <= 61.8 else '깊음'})")
    if d == 0:
        return {"v": 0, "txt": "고점 · 저점이 엇갈림 (추세 불명확)" + rtxt}
    pts = lows if d == 1 else highs
    (i1, p1), (i2, p2) = pts[-2], pts[-1]
    line = p2 + (p2 - p1) / (i2 - i1) * (n - i2)
    broke = p < line if d == 1 else p > line
    name = "상승" if d == 1 else "하락"
    if broke or (retr is not None and retr > 100):
        return {"v": 0, "txt": f"{name} 흐름이었지만 추세선 {_f(line)} 이탈" + rtxt}
    if retr is not None and retr > 61.8:
        return {"v": 0, "txt": f"{name} 흐름 · 추세선 {_f(line)} 유지" + rtxt + " → 추세 의심"}
    return {"v": d, "txt": f"{name} 추세 · 추세선 {_f(line)} {'위' if d == 1 else '아래'} 유지" + rtxt}


def disp_view(cs: list[dict], n: int, z_thr: float) -> dict:
    """이격도 - 종가 ÷ n이평 × 100 을 최근 100봉 평균에 견줌 (벌어졌으면 되돌림 쪽)"""
    c = [x["c"] for x in cs]
    if len(c) < n + 30:
        return {"v": 0, "txt": "봉이 모자라요"}
    ds = []
    for j in range(max(n, len(c) - 100), len(c) + 1):
        ds.append(c[j - 1] / _sma(c[:j], n) * 100)
    now, hist = ds[-1], ds[:-1]
    sd = statistics.pstdev(hist) if len(hist) > 5 else 0
    z = (now - statistics.fmean(hist)) / sd if sd > 0 else 0.0
    if z >= z_thr:
        return {"v": -1, "txt": f"{now:.2f}% (평소보다 {z:+.1f}σ) 과열 → 되돌림 쪽"}
    if z <= -z_thr:
        return {"v": 1, "txt": f"{now:.2f}% (평소보다 {z:+.1f}σ) 침체 → 반등 쪽"}
    return {"v": 0, "txt": f"{now:.2f}% (평소보다 {z:+.1f}σ) 보통"}


def open_view(price: float | None, day: list[dict], atr: float | None, hm=None) -> dict:
    """오늘 시가 - day: 오늘(브로커 날짜) 끝난 1시간봉 · 첫 봉의 시가가 오늘 시가"""
    if not day or price is None:
        return {"v": 0, "txt": "오늘 첫 봉이 아직 안 끝났어요"}
    op = day[0]["o"]
    buf = OPEN_BUF * (atr or 0)
    side = lambda x: 1 if x > op + buf else -1 if x < op - buf else 0
    first, seq = None, []
    for x in day:                                   # 처음 깬 방향 · 시각, 위아래로 몇 번 넘나들었나
        s = side(x["c"])
        if s != 0:
            if first is None:
                first = (s, x["t"])
            if not seq or seq[-1] != s:
                seq.append(s)
    cur = side(price)
    if cur != 0 and (not seq or seq[-1] != cur):
        seq.append(cur)
    cross = max(0, len(seq) - 1)
    ftxt = "아직 안 깸" if first is None else f"{(hm(first[1]) + '봉 ') if hm else ''}{'위로' if first[0] > 0 else '아래로'} 처음 깸"
    where = "위" if cur > 0 else "아래" if cur < 0 else "부근"
    base = f"오늘시가 {_f(op)} {where} ({price - op:+,.1f}) · {ftxt}"
    if cross >= 3:
        return {"v": 0, "txt": base + f" · 위아래 {cross}번 왔다갔다"}
    return {"v": cur, "txt": base + (f" · 위아래 {cross}번 넘나듦" if cross else "")}


def verdict(votes: list[int], min_diff: int) -> tuple[str, int, int, int]:
    up, dn = sum(1 for v in votes if v > 0), sum(1 for v in votes if v < 0)
    neu = len(votes) - up - dn
    d = up - dn
    word = "🟢 매수 우위" if d >= min_diff else "🔴 매도 우위" if d <= -min_diff else "⚪ 팽팽 (관망)"
    return word, up, dn, neu


def render(label: str, tf: str, closed_at: str, price: float | None, rows: list[tuple[str, str, dict]], min_diff: int) -> str:
    """텔레그램 HTML"""
    word, up, dn, neu = verdict([r[2]["v"] for r in rows], min_diff)
    lines = [f"📊 <b>더캔이지추격깨</b> · {html.escape(label)} · {TF_KR[tf]}봉 ({closed_at} 마감)"
             + (f"\n지금 {_f(price)}" if price is not None else ""), ""]
    for k, name, r in rows:
        lines.append(f"{ICON[r['v']]} <b>{k}</b> {name} · {html.escape(r['txt'])}")
    lines += ["", f"🟢 {up} : 🔴 {dn} : ⚪ {neu}  →  <b>{word}</b>",
              f"<i>🟢 − 🔴 이 {min_diff} 이상이면 한쪽 우위 · 정리표일 뿐 진입 신호는 아니에요</i>"]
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
    """{text, rows, label, ...} - 마감한 봉 기준 우위표"""
    from services import grid, zones
    c = cfg()
    tf = tf or c["tf"]
    now = now or datetime.now(KST)
    sec = TFS[tf]
    span = timedelta(days=24 if tf == "1h" else 45)
    cs = _clean(await grid._candles(aid, group, "mt5", tf, now - span, now), sec, now)
    if len(cs) < 25:
        raise ValueError("봉이 모자라요 (MT5 연결 · 과거 봉을 확인하세요)")
    h1 = _clean(await grid._candles(aid, group, "mt5", "1h", now - timedelta(days=4), now), 3600, now) if tf != "1h" else cs
    today = _broker_date(h1[-1]["t"], now) if h1 else None
    day = [x for x in h1 if _broker_date(x["t"], now) == today] if today else []

    price = None
    try:
        price, _ = await zones._price(aid, group, now)
    except Exception:
        pass
    if price is None:
        price = cs[-1]["c"]

    zr, zerr = None, None                                       # 매물대 (1시간 박스 · 거래량 봉우리 · 120이평)
    try:
        zr = await asyncio.wait_for(zones.compute(aid, group, now), 40)
    except Exception as e:
        zerr = f"{getattr(e, 'detail', e)}"[:80]
    atr = (zr or {}).get("atr") or _atr(cs)

    if zr:
        zl = list(zones._entry_zones(zr))
        zl += [("거래량 봉우리", z["lo"], z["hi"]) for z in zr.get("zones") or []]
        if zr.get("ma"):
            zl.append(("1시간 120이평", zr["ma"], zr["ma"]))
        sr = sr_view(price, [z for z in zl if z[2] >= z[1]], zr.get("atr"))
    else:
        sr = {"v": 0, "txt": f"매물대를 못 받았어요 ({zerr})"}

    rows = [("더", "더블비", double_bb(cs)), ("캔", "캔들", candle(cs)),
            ("이", "이평", ma_view(cs, c["ma_fast"], c["ma_slow"])), ("지", "지지저항", sr),
            ("추", "추세", trend_view(cs)), ("격", "이격도", disp_view(cs, c["disp_n"], c["disp_z"])),
            ("깨", "시가", open_view(price, day, _atr(h1) if h1 else atr, _hm))]
    label = zones._label(group)
    closed_at = _hm(cs[-1]["t"] + sec)
    return {"text": render(label, tf, closed_at, price, rows, c["min_diff"]), "rows": rows, "label": label,
            "tf": tf, "closed_t": cs[-1]["t"], "price": price, "verdict": verdict([r[2]["v"] for r in rows], c["min_diff"])[0]}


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
    try:
        requests.post(f"https://api.telegram.org/bot{c['bot_token']}/sendMessage",
                      json={"chat_id": c["chat_id"], "text": text, "parse_mode": "HTML", "disable_web_page_preview": True,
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
            await asyncio.to_thread(_tg, r["text"])
            print(f"[edge_table] {g} {c['tf']} {r['verdict']}" + (" (첫 확인)" if first_seen else ""))
        except Exception as e:
            print(f"[edge_table] {g} 실패: {getattr(e, 'detail', e)}")


async def loop() -> None:
    await asyncio.sleep(75)
    while True:
        try:
            await check_once()
        except Exception as e:
            print(f"[edge_table] 확인 실패: {e}")
        await asyncio.sleep(LOOP_SEC)


# ══ 텔레그램 /우위표 ═════════════════════════════════════════════════
HELP = ("<i>/우위표 - 지금 표 (설정한 종목)\n/우위표 골드 2h - 그 종목 · 시간봉으로 한 번\n"
        "/우위표 켜기 · 끄기 - 봉이 마감할 때마다 자동으로\n/우위표 주기 1h | 2h\n/우위표 종목 나스닥 골드</i>")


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
              f"{', '.join(c['groups'])}")
    if w and w[0] in ("켜기", "on", "끄기", "off", "주기", "시간봉", "tf", "종목", "groups"):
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
