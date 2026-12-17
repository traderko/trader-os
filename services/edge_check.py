"""더캔이지추격깨 우위표 검증 (텔레그램 /우위표 검증 [일수]) · 진입 알림 '우위표 반대' 경고

── 검증 ────────────────────────────────────────────────────────────
MT5 에서 지난 N일(기본 365 · 최대 730) 1시간 · 2시간봉을 받아, 봉이 마감할 때마다 우위표 7칸을 다시 매기고
  ① 4시간 뒤 가격이 표 방향으로 갔는지 (같은 기간 평균 흐름을 빼고 1시간 ATR 단위 · 맞힌 비율)
  ② 칸마다 같은 것 - 앞 60% 기간과 뒤 40% 기간 결과가 같은 쪽이면 '꾸준', 뒤집히면 '들쭉날쭉'
  ③ 이격도 과열을 역방향(지금 설정 rev)으로 볼 때와 순방향(trend)으로 볼 때 비교
  ④ 실제 내 거래: 진입 직전 마감한 봉의 표와 같은 방향 · 반대 방향으로 들어간 거래의 평균 R (잔고 $50 이상만)
매물대 보조 판정(지지저항 칸의 ※)은 지난 시점 매물대를 다시 만들기 무거워서 빼고 시가봉 판정만 씀.
결과는 data/edge_check.json 에 저장 (마지막 검증).

처음 4개월(2026-08 ~ 12, 두 종목 모두 하락장)로 해 본 결과 (서버 밖에서):
  - 7칸 합계 방향이 4시간 뒤 맞은 비율 47~53% (방향 예측력 없음) · 칸 조합을 바꿔도 앞/뒤 기간에서 뒤집힘
  - 실제 거래 (합 4 이상): 나스닥은 표와 반대로 들어간 거래가 같은 방향보다 꾸준히 나빴음
    (1시간 -0.49R vs -0.11R · 2시간 -0.44R vs +0.17R), 골드는 아니었음 (반대도 +0.49R 등 들쭉날쭉)
  → 표를 방향 예측보다 '강하게 반대일 때 들어가지 않기' 거르개로 씀 - 기본은 나스닥만 (아래 경고)

── 진입 알림 경고 ────────────────────────────────────────────────────
직접 한 진입이 방금 마감한 우위표(설정 tf · 1시간 기본)와 반대 방향이고 |합계| ≥ min(기본 4) 이면 진입 알림 맨 위에 ⚠️ 한 줄.
막지는 않음. 같은 봉의 표는 한 번만 계산 (나눠 들어가도 빠름). 매물대 보조 판정은 빼고 계산 (빠르게 · 검증과 같은 기준).
설정 settings "edge_warn" {enabled(기본 꺼짐), min(기본 4), groups(기본 ["nasdaq"])}
  2026-12 1년(365일) 검증에서 나스닥도 근거가 사라짐 (같은 방향 · 강함 -0.57R vs 반대 · 강함 -0.53R) → 기본 꺼짐.
  /우위표 검증 의 '내 거래' 줄에서 반대 · 강함이 꾸준히 나쁜 종목이 보일 때만 켜기
텔레그램 /우위표 경고 켜기 · 끄기 · 기준 4 · 종목 나스닥 골드
"""
from __future__ import annotations

import asyncio
import bisect
import html
import json
import os
import time
from datetime import datetime, timedelta, timezone
from zoneinfo import ZoneInfo

KST = ZoneInfo("Asia/Seoul")
NY = ZoneInfo("America/New_York")
NAMES = ["더블비", "캔들", "이평", "지지저항", "추세", "이격도", "깨"]
BB_NAMES = ["수축원비", "돌파더블비", "기본더블비", "변곡더블비", "예전 더 판정"]
R_MIN_BAL = 50.0
WARMUP = 130          # 120이평 + 기울기 3봉 + 여유
WIN = 200
H_FWD = 4             # 몇 시간 뒤를 볼지
_running = False


# ══ 설정 ═══════════════════════════════════════════════════════════
WARN_GROUPS = ["nasdaq"]


def warn_cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("edge_warn") or {}
    try:
        mn = min(7, max(1, int(raw.get("min", 4))))
    except (TypeError, ValueError):
        mn = 4
    gs = raw.get("groups")
    gs = [str(g) for g in gs] if isinstance(gs, list) else list(WARN_GROUPS)
    return {"enabled": bool(raw.get("enabled", False)), "min": mn, "groups": gs}


def save_warn(patch: dict) -> dict:
    from services.settings_service import update_settings
    cur = warn_cfg()
    cur.update(patch)
    update_settings({"edge_warn": cur})
    return warn_cfg()


async def warn_cmd(live, client, token, cid: str, w: list[str]) -> None:
    """/우위표 경고 켜기 · 끄기 · 기준 4 · 종목 나스닥 골드"""
    from services import edge_table as E
    head = ""
    if w and w[0] in ("켜기", "on"):
        save_warn({"enabled": True})
    elif w and w[0] in ("끄기", "off"):
        save_warn({"enabled": False})
    elif w and w[0] in ("기준", "min") and len(w) > 1 and w[1].lstrip("+-").isdigit():
        save_warn({"min": abs(int(w[1]))})
    elif w and w[0] in ("종목", "groups"):
        gs = [g for g in (E._gkey(x) for x in w[1:]) if g]
        if gs:
            save_warn({"groups": gs})
        else:
            head = "종목 이름을 못 찾았어요 (예: /우위표 경고 종목 나스닥 골드)\n"
    c = warn_cfg()
    await live._send(client, token, cid, head +
                     f"⚠️ <b>우위표 반대 진입 경고 {'켜짐' if c['enabled'] else '꺼짐'}</b> · 합계 ±{c['min']} 이상이 반대일 때 · "
                     f"{', '.join(c['groups']) or '종목 없음'} · {E.TF_KR[E.cfg()['tf']]}봉 표\n"
                     "<i>/우위표 경고 켜기 · 끄기 · 기준 4 · 종목 나스닥 골드\n"
                     "종목마다 근거가 다를 수 있어요 - /우위표 검증 의 '내 거래' 줄에서 반대 · 강함이 같은 방향보다 나쁜 종목만 켜세요</i>")


def _off(t: float) -> float:
    """브로커 시간 = 뉴욕 + 7시간 (그 봉 시각의 서머타임으로)"""
    return datetime.fromtimestamp(t, timezone.utc).astimezone(NY).utcoffset().total_seconds() + 7 * 3600


def _bdate(t: float):
    return datetime.fromtimestamp(t + _off(t), timezone.utc).date()


# ══ 계산 (봉 리스트만 받음 - 테스트 가능) ══════════════════════════════
def table_rows(cs: list[dict], h1: list[dict], sec: int, c: dict) -> list[dict]:
    """cs 의 봉마다 (마감 뒤) 우위표 7칸 v · 4시간 뒤 수익(1시간 ATR 단위 대신 그 시간봉 ATR) · DI"""
    from services import edge_table as E
    h1t = [b["t"] for b in h1]
    out = []
    for i in range(WARMUP, len(cs)):
        win = cs[max(0, i - WIN + 1):i + 1]
        x = cs[i]
        tclose = x["t"] + sec
        j = bisect.bisect_right(h1t, tclose - 3600)
        rows = E.evaluate(win, h1[max(0, j - 60):j], _bdate, c, [], None)
        atr = E._atr(win)
        if not atr:
            continue
        tt = tclose + H_FWD * 3600 - 3600                    # 4시간 뒤에 끝나는 1시간봉
        k = bisect.bisect_left(h1t, tt)
        fw = (h1[k]["c"] - x["c"]) / atr if k < len(h1) and h1t[k] == tt else None
        m = sum(b["c"] for b in win[-14:]) / 14
        k = E.bb_kind(win, c["ma_fast"], c["ma_type"])
        out.append({"t": x["t"], "end": tclose, "v": [r[2]["v"] for r in rows], "fw": fw, "di": 100 * (x["c"] - m) / m,
                    "bb": [k["sq_v"], k["brk"], k["basic"], k["rev"], k["old"]]})
    return out


def _edge(rows: list[dict], sig) -> tuple[int, float, float]:
    """(신호 수, 신호 방향 × 4시간 뒤 수익 평균(흐름 뺌), 맞힌 비율)"""
    allf = [r["fw"] for r in rows if r["fw"] is not None]
    if not allf:
        return 0, 0.0, 0.0
    drift = sum(allf) / len(allf)
    xs, hit = [], 0
    for r in rows:
        s = sig(r)
        if s and r["fw"] is not None:
            xs.append(s * (r["fw"] - drift))
            hit += s * r["fw"] > 0
    return len(xs), (sum(xs) / len(xs) if xs else 0.0), (hit / len(xs) if xs else 0.0)


def _sgn(x: float) -> int:
    return 1 if x > 0 else -1 if x < 0 else 0


def factor_report(rows: list[dict], strong: int) -> dict:
    k = int(len(rows) * 0.6)
    out = {"n": len(rows), "factors": []}
    tot = lambda r: _sgn(sum(r["v"]))                                       # noqa: E731
    out["total"] = _edge(rows, tot)
    out["strong"] = _edge(rows, lambda r: _sgn(sum(r["v"])) if abs(sum(r["v"])) >= strong else 0)
    for i, nm in enumerate(NAMES):
        f = lambda r, i=i: _sgn(r["v"][i])                                  # noqa: E731
        a, b = _edge(rows[:k], f), _edge(rows[k:], f)
        out["factors"].append({"name": nm, "all": _edge(rows, f), "early": a, "late": b})
    rev = lambda r: (-1 if r["di"] >= 1 else 1 if r["di"] <= -1 else 1 if r["di"] >= .5 else -1 if r["di"] <= -.5 else 0)    # noqa: E731
    trd = lambda r: (1 if r["di"] >= .5 else -1 if r["di"] <= -.5 else 0)                                                   # noqa: E731
    out["di_rev"], out["di_trend"] = _edge(rows, rev), _edge(rows, trd)
    sqb = lambda r: _sgn(r["bb"][0]) if r.get("bb") and abs(r["bb"][0]) == 2 else 0      # noqa: E731
    out["sq_body"] = _edge(rows, sqb)                                     # 수축원비 몸통만
    out["bb"] = []                                       # 더블비 종류별 (돌파 · 기본 · 변곡 · 예전 판정)
    for i, nm in enumerate(BB_NAMES):
        f = lambda r, i=i: _sgn((r.get("bb") or [0] * 5)[i])               # noqa: E731
        out["bb"].append({"name": nm, "all": _edge(rows, f), "early": _edge(rows[:k], f), "late": _edge(rows[k:], f)})
    return out


def trade_report(rows: list[dict], trades: list[dict], strong: int) -> dict:
    """trades: [{open(ts), side(+1/-1), net, bal}] - 진입 직전 마감한 봉의 표와 비교"""
    ends = [r["end"] for r in rows]
    buckets = {"same_strong": [], "same": [], "zero": [], "opp": [], "opp_strong": []}
    wins = {k: [0, 0] for k in buckets}
    for t in trades:
        i = bisect.bisect_right(ends, t["open"]) - 1
        if i < 0 or t["open"] - ends[i] > 3 * 3600:
            continue
        s = sum(rows[i]["v"]) * t["side"]
        keys = ["same_strong", "same"] if s >= strong else ["same"] if s > 0 else ["zero"] if s == 0 else \
            ["opp_strong", "opp"] if s <= -strong else ["opp"]
        r = t["net"] / (t["bal"] * 0.01) if t.get("bal") and t["bal"] >= R_MIN_BAL else None
        for kk in keys:
            if r is not None:
                buckets[kk].append(r)
            wins[kk][0 if t["net"] > 0 else 1] += t["net"] != 0
    return {k: {"n": len(v), "avg": (sum(v) / len(v) if v else None), "win": wins[k]} for k, v in buckets.items()}


def render(res: dict, days: int, strong: int) -> str:
    from services import edge_table as E
    L = [f"🔬 <b>우위표 검증</b> · 지난 {days}일 · {H_FWD}시간 뒤 가격 기준 (같은 기간 평균 흐름을 빼고 봄)", ""]
    for key, r in res["groups"].items():
        if r.get("error"):
            L.append(f"<b>{html.escape(key)}</b>: {html.escape(r['error'])}")
            continue
        for tf, fr in r["tf"].items():
            n, m, hit = fr["total"]
            ns, ms, hs = fr["strong"]
            L.append(f"<b>{html.escape(r['label'])} · {E.TF_KR[tf]}봉</b> {fr['n']}개")
            L.append(f"  합계 방향 맞힌 비율 <b>{hit * 100:.0f}%</b> ({n}번) · 강할 때(±{strong}) {hs * 100:.0f}% ({ns}번) · 평균 {ms:+.2f}ATR")
            def mk(f):
                e, l = f["early"][1], f["late"][1]
                return "꾸준 ✅" if e > 0 and l > 0 else "꾸준히 반대 ❌" if e < 0 and l < 0 else "들쭉날쭉"
            L.append("  칸: " + " · ".join(f"{f['name']} {f['all'][2] * 100:.0f}% {mk(f)}" for f in fr["factors"]))
            if fr.get("bb"):
                L.append("  더블비 나눠 보기: " + " · ".join(f"{f['name']} {f['all'][2] * 100:.0f}% ({f['all'][0]}번) {mk(f)}" for f in fr["bb"])
                         + (f" · 수축원비 몸통만 {fr['sq_body'][2] * 100:.0f}% ({fr['sq_body'][0]}번)" if fr.get("sq_body") else ""))
            L.append(f"  이격도 과열 역방향(지금) {fr['di_rev'][2] * 100:.0f}% vs 순방향 {fr['di_trend'][2] * 100:.0f}%")
        tr = r.get("trades")
        if tr:
            f = lambda k: (f"{tr[k]['avg']:+.2f}R ({tr[k]['n']}건)" if tr[k]["avg"] is not None else "-")    # noqa: E731
            L.append(f"  내 거래 (진입 직전 {E.TF_KR[res['trade_tf']]}봉 표와 비교): 같은 방향 · 강함 {f('same_strong')} · "
                     f"같은 방향 {f('same')} · 중립 {f('zero')} · 반대 {f('opp')} · <b>반대 · 강함 {f('opp_strong')}</b>")
        L.append("")
    L += ["<i>맞힌 비율 50% 근처 = 방향 예측력 없음 · '꾸준' = 앞 60% 기간과 뒤 40% 기간 모두 맞는 쪽",
          "매물대 보조 판정은 빼고 계산 · 나눠 들어간 거래는 한 건씩 셈 (숫자가 실제보다 강하게 보일 수 있음)</i>"]
    return "\n".join(L)


# ══ 데이터 ═══════════════════════════════════════════════════════════
async def _trades(group: str) -> list[dict]:
    from sqlalchemy import select
    from db.models.trade import Trade
    from db.session import AsyncSessionLocal
    from services import symbols
    out = []
    async with AsyncSessionLocal() as db:
        rows = (await db.execute(select(Trade.symbol, Trade.position, Trade.open_time, Trade.profit, Trade.commission,
                                        Trade.balance_before).where(Trade.close_time.isnot(None)))).all()
    for sym, pos, ot, pf, cm, bal in rows:
        g = symbols.group_of(sym or "")
        if not g or g.get("key") != group or ot is None:
            continue
        ts = (ot if ot.tzinfo else ot.replace(tzinfo=timezone.utc)).timestamp()
        out.append({"open": ts, "side": 1 if str(pos).lower().startswith(("b", "0")) else -1,
                    "net": (pf or 0) + (cm or 0), "bal": bal})
    return out


def _path() -> str:
    from db.session import DATA_DIR
    return os.path.join(DATA_DIR, "edge_check.json")


async def run(days: int = 365) -> dict:
    from services import edge_table as E, grid, zones
    c = E.cfg()
    aid = await E._aid()
    if aid is None:
        raise ValueError("잠금을 켠 계좌가 없어 시세를 못 받아요")
    now = datetime.now(KST)
    res = {"at": now.isoformat(), "days": days, "groups": {}, "trade_tf": c["tf"]}
    for g in c["groups"]:
        try:
            h1 = E._clean(await asyncio.wait_for(grid._candles(aid, g, "mt5", "1h", now - timedelta(days=days), now), 120), 3600, now)
            if len(h1) < WARMUP + 50:
                raise ValueError(f"1시간봉이 {len(h1)}개뿐이에요 (MT5 과거 봉)")
            h2 = E._clean(await asyncio.wait_for(grid._candles(aid, g, "mt5", "2h", now - timedelta(days=days), now), 120), 7200, now)
            r = {"label": zones._label(g), "tf": {}}
            rows_by = {}
            for tf, cs, sec in (("1h", h1, 3600), ("2h", h2, 7200)):
                if len(cs) < WARMUP + 50:
                    continue
                rows = await asyncio.to_thread(table_rows, cs, h1, sec, c)
                rows_by[tf] = rows
                r["tf"][tf] = factor_report(rows, c["strong"])
            if c["tf"] in rows_by:
                r["trades"] = trade_report(rows_by[c["tf"]], await _trades(g), 4)
            res["groups"][g] = r
        except Exception as e:
            res["groups"][g] = {"error": str(getattr(e, "detail", e))[:200]}
    try:
        with open(_path(), "w", encoding="utf-8") as fp:
            json.dump(res, fp, ensure_ascii=False)
    except OSError:
        pass
    return res


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    """/우위표 검증 [일수]"""
    global _running
    from services import edge_table as E
    from services.tg_text import cut
    days = 365
    for x in (arg or "").split():
        x = x.rstrip("일")
        if x.isdigit():
            days = max(60, min(730, int(x)))
    if _running:
        await live._send(client, token, cid, "이미 검증 중이에요 - 끝나면 보내 드려요")
        return
    _running = True
    try:
        await live._send(client, token, cid, f"🔬 지난 {days}일 우위표를 다시 매겨 보고 있어요 (1~3분)…")
        t0 = time.time()
        res = await run(days)
        txt = render(res, days, E.cfg()["strong"]) + f"\n<i>{time.time() - t0:.0f}초 걸림</i>"
        await live._send(client, token, cid, cut(txt))
    except Exception as e:
        await live._send(client, token, cid, f"검증 실패: {html.escape(str(getattr(e, 'detail', e))[:200])}")
    finally:
        _running = False


# ══ 진입 알림 경고 ═════════════════════════════════════════════════════
_cache: dict[tuple, tuple[int, list[int]]] = {}       # (종목, 시간봉) → (마감 봉 시각, 7칸)


async def _latest(aid: int, group: str, tf: str) -> tuple[int, list[int]] | None:
    from services import edge_table as E, grid
    sec = E.TFS[tf]
    now = datetime.now(KST)
    hit = _cache.get((group, tf))
    if hit and now.timestamp() < hit[0] + 2 * sec:        # 다음 봉이 아직 안 끝남 → 같은 표 (나눠 들어가도 한 번만 셈)
        return hit
    cs = E._clean(await grid._candles(aid, group, "mt5", tf, now - timedelta(days=30 if tf == "1h" else 55), now), sec, now)
    if len(cs) < WARMUP:
        return None
    h1 = cs if tf == "1h" else E._clean(await grid._candles(aid, group, "mt5", "1h", now - timedelta(days=5), now), 3600, now)
    rows = E.evaluate(cs[-WIN:], h1, _bdate, E.cfg(), [], None)
    val = (cs[-1]["t"], [r[2]["v"] for r in rows])
    _cache[(group, tf)] = val
    return val


async def entry_note(account_id: int, symbol: str, side: str) -> str | None:
    w = warn_cfg()
    if not w["enabled"]:
        return None
    from services import edge_table as E, symbols
    gi = symbols.group_of(symbol)
    if not gi or gi.get("key") not in w["groups"]:
        return None
    tf = E.cfg()["tf"]
    got = await asyncio.wait_for(_latest(account_id, gi["key"], tf), 8)
    if not got:
        return None
    _, v = got
    sc = sum(v)
    me = 1 if str(side).upper() == "BUY" else -1
    if sc * me > -w["min"]:
        return None
    against = [NAMES[i] for i, x in enumerate(v) if x * me < 0]
    return (f"⚠️ 우위표 반대 진입 - {E.TF_KR[tf]}봉 더캔이지추격깨 합계 {sc:+d} ({'매도' if sc < 0 else '매수'} 우위)인데 "
            f"{'매수' if me > 0 else '매도'}\n반대 칸: {' · '.join(against)}\n"
            "이 종목은 표가 강하게 반대일 때 들어간 거래가 더 나빴어요 (/우위표 검증 '내 거래'). 근거가 확실할 때만, 작게.")
