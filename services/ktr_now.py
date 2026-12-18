"""ATR 옆에 KTR 도 같이 보여주기 (거리 → 'KTR 몇 배')

  KTR 은 services/ktr_brief.py 가 장마다 구해 data/analysis.db 의 ktr 표에 저장해 둔 값을 읽기만 함
  (여기서 MT5 에 묻지 않음 → 워커 · 동기 코드에서도 바로 씀).
  - 같은 시간봉끼리 비교: 1시간 ATR 옆에는 1시간 KTR, 5분 ATR 옆에는 5분 KTR
  - 지금 = 가장 최근에 시작한 장 (아시아 · 유로 · 미장 중) 의 KTR · at 을 주면 그 시각 기준 (지난 거래 분석용)
  - 4일 넘게 지난 값뿐이거나 (저장된 게 없는 종목 등) 못 구하면 None → 문구에서 KTR 을 빼고 ATR 만
"""
from __future__ import annotations

import os
import sqlite3
import time

_cache: dict = {}
CACHE_SEC = 120
MAX_AGE = 4 * 86400
TFS = ("2m", "5m", "10m", "1h", "2h")


def _group(name: str | None) -> str | None:
    if not name:
        return None
    try:
        from services import symbols
        if symbols.group_by_key(name):
            return name
        g = symbols.group_of(name)
        return g["key"] if g else None
    except Exception:
        return None


def _path() -> str:
    from db.session import DATA_DIR
    return os.path.join(DATA_DIR, "analysis.db")


def get(name: str | None, tf: str = "1h", at: float | None = None) -> float | None:
    """그 종목 (묶음 이름이나 브로커 종목) · 그 시간봉 KTR. 없으면 None"""
    g = _group(name)
    if not g or tf not in TFS:
        return None
    now = time.time()
    t = float(at) if at else now
    key = (g, tf, int(t // 60) if at else None)
    c = _cache.get(key)
    if c and now - c[0] < CACHE_SEC:
        return c[1]
    v = None
    try:
        p = _path()
        if os.path.exists(p):
            con = sqlite3.connect(f"file:{p}?mode=ro", uri=True, timeout=2)
            try:
                r = con.execute("SELECT ktr FROM ktr WHERE symbol=? AND tf=? AND ktr>0 AND open_ts<=? AND open_ts>=? "
                                "ORDER BY open_ts DESC LIMIT 1", (f"group:{g}", tf, int(t), int(t - MAX_AGE))).fetchone()
            finally:
                con.close()
            v = float(r[0]) if r and r[0] else None
    except Exception:
        v = None
    if len(_cache) > 500:
        _cache.clear()
    _cache[key] = (now, v)
    return v


def mult(dist: float | None, name: str | None, tf: str = "1h", at: float | None = None) -> float | None:
    k = get(name, tf, at)
    return (abs(dist) / k) if (k and dist is not None) else None


def x(dist: float | None, name: str | None, tf: str = "1h", at: float | None = None, sign: bool = False) -> str:
    """' (KTR 1.2배)' - 거리를 KTR 배수로. 못 구하면 ''"""
    k = get(name, tf, at)
    if not k or dist is None:
        return ""
    return f" (KTR {dist / k:+.1f}배)" if sign else f" (KTR {abs(dist) / k:.1f}배)"


def val(name: str | None, tf: str = "1h", nd: int = 1) -> str:
    """' · KTR 21.6' - 지금 KTR 값. 못 구하면 ''"""
    k = get(name, tf)
    return f" · KTR {k:,.{nd}f}" if k else ""
