"""⚠️ 피해야 할 구간 - 진입 알림에 붙이는 체크 (지킬님 '피해야 할 구간' · 3분 장기이평 매매)

직접 한 진입(구간매매 주문 제외)마다 방금 마감한 봉 기준으로:
  ① 직전 미장(뉴욕 09:30~16:00) 고점 시험 후 실패 - 매수인데 최근 4시간 안에 미장 고점 ± 0.3칸까지 갔다가 지금 그 아래
     (매도는 반대로 미장 저점)
  ② 2시간봉 기본비가 반대 (마지막 두 봉 중 하나 - 20이평 기울기 + 밴드 찌름 · services/edge_table.bb_kind)
  ③ 4시간봉 기본비가 반대
  ④ 1시간 120이평이 진입 방향 바로 앞 (1.2칸 안 - 지킬님: 12포인트 먹으려다 180포인트 손절)
  ⑤ 1시간봉 볼린저 수축 (20,2 폭이 직전 120봉 중 아래 20%)
지킬님: 하나만 있어도 들어가지 않는 자리 · 포지션이 있으면 시간봉 장기이평에 닿을 때까지 기다리지 말고 정리

근거 (2026-12 · 저장된 1분봉 8/26~12/18 · 골드 3분 · 나스닥 5분 120이평 터치 + 1시간 같은 방향 · 새벽 2~8시 뺌)
  - ① 매수 쪽(미장 고점 실패)과 ② 를 빼면: 골드 +64 → +89칸 · 나스닥 -32 → +32.5칸 (앞 60% · 뒤 40% 기간 모두 +)
    뺀 거래: 골드 29번 -25칸 (손절 4) · 나스닥 28번 -64.5칸 (손절 7)
  - ① 매도 쪽(미장 저점 실패) · ③ · ④ · ⑤ 는 꾸준하지 않았음 (표시만, ✔ 없음)
  → ✔ = 내 데이터로 걸렀을 때 나아진 것
  - 15분 · 30분봉 기본비 반대 (지킬님: 여러 근거가 겹칠 때 15분 이상 기본비면 패스) 도 같은 방식으로 봤지만
    골드에서 걸린 거래가 오히려 손절 0번 · +40칸(15분) · +43칸(30분)이라 체크에 넣지 않음 (2026-12-18)
  - 15분봉 반대 크로스 뒤 첫 120이평 부근 (지킬님 11/27 '15분 골크 후 첫 장기까지 겹치는 자리') 도 봤지만
    걸린 거래가 골드 19번 손절 0 · +31칸, 나스닥 5번 손절 0 · +5칸이라 넣지 않음 (2026-12-18)

설정 settings "avoid_zone" {enabled(기본 켜짐), groups(골드 · 나스닥)} · /시나리오 피할구간 끄기 · 켜기
"""
from __future__ import annotations

import asyncio
import bisect
import math
import time
from datetime import datetime, timedelta, timezone
from zoneinfo import ZoneInfo

NY = ZoneInfo("America/New_York")
KAN = {"gold": 10.0, "nasdaq": 100.0}
DEFAULTS = {"enabled": True, "groups": ["gold", "nasdaq"]}
_cache: dict = {}


def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("avoid_zone") or {}
    gs = raw.get("groups")
    return {"enabled": bool(raw.get("enabled", True)),
            "groups": [str(g) for g in gs] if isinstance(gs, list) and gs else list(DEFAULTS["groups"])}


def save_cfg(patch: dict) -> dict:
    from services.settings_service import update_settings
    c = cfg()
    c.update(patch)
    update_settings({"avoid_zone": c})
    return cfg()


# ══ 계산 (봉 리스트만 받음 - 테스트 가능) ══════════════════════════════
def us_session(m5: list[dict], t: float) -> tuple[float, float] | None:
    """t 전에 끝난 가장 최근 미국 정규장(뉴욕 09:30~16:00) (고가, 저가)"""
    ts = [b["t"] for b in m5]
    ny = datetime.fromtimestamp(t, timezone.utc).astimezone(NY)
    for back in range(0, 6):
        d = (ny - timedelta(days=back)).date()
        s = datetime(d.year, d.month, d.day, 9, 30, tzinfo=NY).timestamp()
        e = datetime(d.year, d.month, d.day, 16, 0, tzinfo=NY).timestamp()
        if e > t:
            continue
        a, b = bisect.bisect_left(ts, s), bisect.bisect_left(ts, e)
        if b - a >= 12:
            w = m5[a:b]
            return max(x["h"] for x in w), min(x["l"] for x in w)
    return None


def _sma(xs: list[float], n: int) -> float | None:
    return sum(xs[-n:]) / n if len(xs) >= n else None


def check(side: int, price: float, t: float, kan: float, m5: list[dict], h1: list[dict], h2: list[dict], h4: list[dict]) -> list[dict]:
    """[{k, txt, ok(내 검증으로 걸렀을 때 나아짐)}] - 봉은 마감한 것만"""
    from services.edge_table import bb_kind
    out = []
    us = us_session(m5, t)
    rec = [b for b in m5 if b["t"] >= t - 4 * 3600]
    if us and rec:
        hi, lo = us
        if side > 0 and max(b["h"] for b in rec) >= hi - 0.3 * kan and price < hi:
            out.append({"k": "us", "ok": True, "txt": f"직전 미장 고점 {hi:,.2f} 시험 후 실패 - 매수는 위험"})
        if side < 0 and min(b["l"] for b in rec) <= lo + 0.3 * kan and price > lo:
            out.append({"k": "us", "ok": False, "txt": f"직전 미장 저점 {lo:,.2f} 시험 후 실패 - 매도는 위험"})
    for nm, cs, ok in (("2시간", h2, True), ("4시간", h4, False)):
        for j in (len(cs) - 1, len(cs) - 2):
            if j >= 25 and bb_kind(cs[max(0, j - 150):j + 1])["basic"] == -side:
                out.append({"k": nm, "ok": ok, "txt": f"{nm}봉 {'매도' if side > 0 else '매수'} 기본비 (반대 방향)"})
                break
    cl = [b["c"] for b in h1]
    ma = _sma(cl, 120)
    if ma is not None and 0 <= (ma - price) * side <= 1.2 * kan:
        out.append({"k": "ma", "ok": False, "txt": f"1시간 120이평 {ma:,.2f} 이 {abs(ma - price):,.1f}포인트 앞 - 닿기 전에 정리"})
    if len(cl) >= 141:
        ws = []
        for i in range(len(cl) - 121, len(cl)):
            xs = cl[i - 19:i + 1]
            m = sum(xs) / 20
            ws.append(4 * math.sqrt(sum((x - m) ** 2 for x in xs) / 20))
        if sum(1 for x in ws[:-1] if x < ws[-1]) / (len(ws) - 1) <= 0.2:
            out.append({"k": "sq", "ok": False, "txt": "1시간봉 볼린저 수축 - 어느 쪽으로 터질지 모름"})
    return out


def text(flags: list[dict]) -> str | None:
    if not flags:
        return None
    n_ok = sum(1 for f in flags if f["ok"])
    L = [f"⚠️ 피해야 할 구간 {len(flags)}개 걸림 (지킬님 체크리스트)"]
    L += [("✔ " if f["ok"] else "• ") + f["txt"] for f in flags]
    L.append("하나만 있어도 안 들어가는 자리예요" + (" · ✔ = 내 기록으로 걸렀을 때 나아진 것" if n_ok else "") + " · 들어갔다면 손절 짧게")
    return "\n".join(L)


# ══ 데이터 ═══════════════════════════════════════════════════════════
async def _bars(aid: int, group: str) -> dict:
    from services import checklist7 as K
    now = time.time()
    hit = _cache.get((aid, group))
    if hit and now - hit[0] < 60:
        return hit[1]
    got = {}
    for key, tf, n, sec in (("m5", "M5", 450, 300), ("h1", "H1", 200, 3600), ("h2", "H2", 200, 7200), ("h4", "H4", 200, 14400)):
        got[key] = [b for b in await K._rates(aid, group, tf, n) if b["t"] + sec <= now]
    _cache[(aid, group)] = (now, got)
    return got


async def entry_note(account_id: int, symbol: str, side: str, price: float) -> str | None:
    c = cfg()
    if not c["enabled"]:
        return None
    from services import symbols
    gi = symbols.group_of(symbol)
    g = gi.get("key") if gi else None
    if not g or g not in c["groups"]:
        return None
    b = await asyncio.wait_for(_bars(account_id, g), 8)
    me = 1 if str(side).upper() == "BUY" else -1
    kan = KAN.get(g) or 1.0
    return text(check(me, price, time.time(), kan, b["m5"], b["h1"], b["h2"], b["h4"]))
