"""단타 점검표 7칸 (직선님 영상 'Trade Checklist' 그대로) - 실시간 차트 아래 표 (api/live_router.py /live/{계좌}/check)

  우위 신호 5칸
    1 일봉 캔들      오늘 일봉이 양봉이면 매수 · 음봉이면 매도 (오늘은 이 방향만)
    2 이평선 (5분봉)  22이평이 120이평 위 = 정배열 매수 · 아래 = 역배열 매도
    3 이평선 (일봉)   같은 판정을 일봉으로
    4 추세선 (5분봉) 오르는 저점 두 개를 이은 상승 추세선 위면 매수 · 아래로 깨면 매도
                     (오르는 저점이 없으면 내려오는 고점 두 개를 이은 하락 추세선 아래면 매도 · 위로 뚫으면 매수)
    5 추세선 (일봉)   같은 판정을 일봉으로
  진입 신호 (5분봉 · 1시간봉 · 방금 마감한 봉)  ※ 차트를 몇 분봉으로 보든 늘 5분봉 · 1시간봉
    6 캔들           아래꼬리가 길면(봉 길이 40% 이상 · 위꼬리의 2배 이상) 매수 · 위꼬리가 길면 매도
    7 볼린저 밴드    종가 볼린저(20,2) · 시가 볼린저(4,4) 두 하단에 같이 닿으면 매수 · 두 상단이면 매도 (최근 3봉 안)

결과: 매수 몇 개 · 매도 몇 개 · 많은 쪽 ÷ 칸 수 (영상은 7칸 · 1시간봉 캔들 · 볼린저를 더해 9칸) · 60% 이상이면 '들어갈 만한 자리'
※ % 는 맞은 칸의 비율이지 이길 확률이 아님 (1년 검증에서 이런 점수의 방향 적중률은 50% 안팎)
"""
from __future__ import annotations

from services.edge_table import _bb, _ma_series, _pivots

TF = "5m"            # 차트 봉 간격과 상관없이 늘 5분봉 (영상: 5분봉에서 진입 타점)
MA_FAST, MA_SLOW, PV = 22, 120, 3
PASS_PCT = 60


def _row(k: str, name: str, tf: str, v: int, txt: str, group: str) -> dict:
    return {"k": k, "name": name, "tf": tf, "v": v, "txt": txt, "grp": group}


def day_candle(d1: list[dict]) -> tuple[int, str]:
    if not d1:
        return 0, "일봉 없음"
    b = d1[-1]
    if b["c"] > b["o"]:
        return 1, "오늘 일봉 양봉"
    if b["c"] < b["o"]:
        return -1, "오늘 일봉 음봉"
    return 0, "오늘 일봉 보합"


def ma_align(cs: list[dict], fast: int = MA_FAST, slow: int = MA_SLOW) -> tuple[int, str]:
    xs = [c["c"] for c in cs]
    f, s = _ma_series(xs, fast)[-1] if xs else None, _ma_series(xs, slow)[-1] if xs else None
    if f is None or s is None:
        return 0, f"봉이 모자라요 ({slow}개 필요)"
    if f > s:
        return 1, f"{fast}이평 {f:.2f} > {slow}이평 {s:.2f} 정배열"
    if f < s:
        return -1, f"{fast}이평 {f:.2f} < {slow}이평 {s:.2f} 역배열"
    return 0, "두 이평이 같음"


def trend_line(cs: list[dict], pv: int = PV) -> tuple[int, str]:
    cs = cs[-150:]
    if len(cs) < 2 * pv + 5:
        return 0, "봉이 모자라요"
    highs, lows = _pivots(cs, pv)
    n, p = len(cs) - 1, cs[-1]["c"]

    def at(a, b):
        (i1, p1), (i2, p2) = a, b
        return p2 + (p2 - p1) / (i2 - i1) * (n - i2)

    if len(lows) >= 2 and lows[-1][1] > lows[-2][1]:
        line = at(lows[-2], lows[-1])
        return (1, f"상승 추세선 {line:.2f} 위") if p >= line else (-1, f"상승 추세선 {line:.2f} 아래로 깸")
    if len(highs) >= 2 and highs[-1][1] < highs[-2][1]:
        line = at(highs[-2], highs[-1])
        return (-1, f"하락 추세선 {line:.2f} 아래") if p <= line else (1, f"하락 추세선 {line:.2f} 위로 뚫음")
    return 0, "오르는 저점 · 내려오는 고점이 없음 (추세선 없음)"


def wick(cs: list[dict]) -> tuple[int, str]:
    if not cs:
        return 0, "봉 없음"
    b = cs[-1]
    r = b["h"] - b["l"]
    if r <= 0:
        return 0, "움직임 없음"
    lo, up = min(b["o"], b["c"]) - b["l"], b["h"] - max(b["o"], b["c"])
    if lo >= 0.4 * r and lo >= 2 * up:
        return 1, f"아래꼬리 길게 ({lo / r * 100:.0f}%)"
    if up >= 0.4 * r and up >= 2 * lo:
        return -1, f"위꼬리 길게 ({up / r * 100:.0f}%)"
    return 0, "긴 꼬리 없음"


def double_band(cs: list[dict], look: int = 3) -> tuple[int, str]:
    if len(cs) < 25:
        return 0, "봉이 모자라요"
    for j in range(look):
        sub = cs[:len(cs) - j]
        a, b = _bb([c["c"] for c in sub], 20, 2), _bb([c["o"] for c in sub], 4, 4)
        if not a or not b:
            continue
        x, when = sub[-1], ("방금 봉" if j == 0 else f"{j}봉 전")
        if x["l"] <= min(a[2], b[2]):
            return 1, f"두 밴드 하단에 닿음 ({when})"
        if x["h"] >= max(a[1], b[1]):
            return -1, f"두 밴드 상단에 닿음 ({when})"
    return 0, f"최근 {look}봉 두 밴드에 같이 닿지 않음"


def evaluate(cs: list[dict], d1: list[dict], tf_label: str, h1: list[dict] | None = None) -> dict:
    """cs = 5분봉 (마감한 봉) · d1 = 일봉 (오늘 포함) · h1 = 1시간봉 (마감한 봉, 주면 캔들 · 볼린저를 1시간봉으로도)"""
    rows = [
        _row("일봉캔들", "일봉 캔들", "일봉", *day_candle(d1), "우위"),
        _row("이평선", "이평선", tf_label, *ma_align(cs), "우위"),
        _row("이평선", "이평선", "일봉", *ma_align(d1), "우위"),
        _row("추세선", "추세선", tf_label, *trend_line(cs), "우위"),
        _row("추세선", "추세선", "일봉", *trend_line(d1), "우위"),
        _row("캔들", "캔들", tf_label, *wick(cs), "진입"),
    ]
    if h1 is not None:
        rows.append(_row("캔들", "캔들", "1시간봉", *wick(h1), "진입"))
    rows.append(_row("볼린저", "볼린저 밴드", tf_label, *double_band(cs), "진입"))
    if h1 is not None:
        rows.append(_row("볼린저", "볼린저 밴드", "1시간봉", *double_band(h1), "진입"))
    return summary(rows)


def summary(rows: list[dict]) -> dict:
    buy = sum(1 for r in rows if r["v"] > 0)
    sell = sum(1 for r in rows if r["v"] < 0)
    side = "매수" if buy > sell else "매도" if sell > buy else ""
    pct = round(max(buy, sell) / len(rows) * 100, 2) if rows else 0
    return {"rows": rows, "buy": buy, "sell": sell, "side": side, "pct": pct, "pass": bool(side) and pct >= PASS_PCT,
            "verdict": (f"{side} 우위" if side else "중립") + (" · 60% 넘음" if side and pct >= PASS_PCT else "")}
