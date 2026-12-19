# api/live_router.py
#
# 실시간 차트 (웹 '⚡ 실시간' 탭)
#   GET  /live/{계좌번호}?group=nasdaq&tf=1m&since=0   봉 (since 를 주면 그 뒤 것만) + 이 종목 포지션 + 비중 · 묶음 손실
#   GET  /live/{계좌번호}/at?group=nasdaq&tf=1m&t=<UTC 초>   📅 날짜로 이동 - 그 시각 앞 450봉 · 뒤 300봉 (실시간 차트 '날짜 이동')
#   GET  /live/{계좌번호}/boxes?group=nasdaq&tf=1m     매물대 · 횡보 · AM · BOB · 시가박스 · 주요 가격선 (지금 기준, 몇 분마다)
#   POST /live/{계좌번호}/close {tickets:[…]}           포지션 청산 (차트 아래 [청산] · [전부 청산])
#   POST /live/{계좌번호}/market {group, side, lot, sl?} 랏만 넣고 바로 시장가 (거래 잠금이면 거절)
#   GET  /live/drawings/{종목}  ·  PUT /live/drawings/{종목} [선…]   차트에 그린 추세선 (종목마다, 폰 · PC 같이) - data/drawings.json
#   진입은 구간매매와 같은 길 (/accounts/{계좌번호}/grid/plan · /grid/execute - 거래 잠금 확인 · 손절 필수)
#
#   1% = 한 칸(골드 10 · 나스닥 100 · 오일 1 포인트) 밀리면 잔고 1% (services/size_rule.py)
#   묶음 손실 = 이 종목 포지션 평가손익 합계 / 잔고 - 한도 10% (자동손절 '묶음' 모드면 그 %)

from __future__ import annotations

import time
from datetime import datetime, timezone

from fastapi import APIRouter, Body, Depends, HTTPException
from sqlalchemy.ext.asyncio import AsyncSession

from db.session import get_db
from services import journal
from services.account import get_account_or_default

router = APIRouter(prefix="/live", tags=["live"])

TF = {"1m": ("M1", 60), "2m": ("M2", 120), "3m": ("M3", 180), "5m": ("M5", 300), "10m": ("M10", 600), "15m": ("M15", 900),
      "30m": ("M30", 1800), "1h": ("H1", 3600), "2h": ("H2", 7200), "3h": ("H3", 10800),
      "4h": ("H4", 14400), "8h": ("H8", 28800), "1d": ("D1", 86400), "1w": ("W1", 604800), "1M": ("MN1", 2592000)}
OLDEST = 946684800     # 2000-01-01 - 월봉 600개면 수십 년 전이라 (Windows 는 1970 이전 시각을 못 다룸)
FIRST = 600            # 처음 보내는 봉 수 (120 이평이 앞에서부터 보이게 넉넉히)


async def _acc(db, account_number: int):
    try:
        return await get_account_or_default(db, account_number)
    except ValueError as e:
        raise HTTPException(404, str(e))


def _err(e: Exception) -> str:
    from services.grid import _detail
    return _detail(e)            # 워커 오류 {"detail": …} 이면 그 문장만


async def _rates(aid: int, group: str, tf: str, start: float, end: float, count: int = 0) -> list[dict]:
    """start ~ end 봉 · count 를 주면 최근 count 개 (start 는 무시)"""
    from services.worker_client import worker_get
    start = max(start, OLDEST)
    q = {"symbol": group, "timeframe": TF[tf][0],
         "from_ts": datetime.fromtimestamp(start, timezone.utc).isoformat(),
         "to_ts": datetime.fromtimestamp(end, timezone.utc).isoformat()}
    if count:
        q["count"] = count
    rows = await worker_get(aid, "/rates", q, timeout=20.0)
    out = []
    for r in rows:
        c = float(r.get("close") or 0)
        o = float(r.get("open") or 0) or c
        out.append({"time": int(r["time"]), "open": o, "high": float(r["high"]), "low": float(r["low"]), "close": c})
    return sorted(out, key=lambda c: c["time"])


def risk(group: str, pos: list[dict], balance: float, cs: float, pct: float, limit: float) -> dict:
    """비중 · 묶음 손실 (순수 계산 - 테스트용). pos = [{side, vol, profit}]"""
    from services import size_rule
    step = size_rule.STEP.get(group)
    out: dict = {"balance": balance, "pct": pct, "limit": limit, "step": step, "warn": []}
    pnl = sum(p["profit"] for p in pos)
    out["pnl"] = round(pnl, 2)
    out["loss_pct"] = round(-pnl / balance * 100, 2) if balance > 0 and pnl < 0 else 0.0
    if step and balance > 0 and cs > 0:
        unit = balance * pct / 100 / (step * cs)
        out["unit"] = round(unit, 4)
        for side in ("BUY", "SELL"):
            v = sum(p["vol"] for p in pos if p["side"] == side)
            if v:
                x = v / unit
                out[side.lower()] = {"vol": round(v, 2), "x": round(x, 2), "step_pct": round(v * step * cs / balance * 100, 2)}
                if x > size_rule.WARN_X:
                    out["warn"].append(f"{'매수' if side == 'BUY' else '매도'} {v:g}lot = {pct:g}% 기준의 {x:.1f}배")
    if out["loss_pct"] >= limit:
        out["warn"].append(f"묶음 손실 {out['loss_pct']:.1f}% - 한도 {limit:g}% 를 넘었어요")
    elif out["loss_pct"] >= limit * 0.8:
        out["warn"].append(f"묶음 손실 {out['loss_pct']:.1f}% - 한도 {limit:g}% 가까이")
    return out


def _limit() -> float:
    try:
        from services import auto_sl
        c = auto_sl.cfg()
        if c.get("mode") == "group" and c.get("group_pct"):
            return float(c["group_pct"])
    except Exception:
        pass
    return 10.0


def _draw_path() -> str:
    import os
    from db.session import DATA_DIR
    return os.path.join(DATA_DIR, "drawings.json")


def _draw_load() -> dict:
    import json
    try:
        with open(_draw_path(), encoding="utf-8") as fp:
            d = json.load(fp)
        return d if isinstance(d, dict) else {}
    except (OSError, ValueError):
        return {}


@router.get("/drawings/{group}")
async def drawings(group: str):
    return _draw_load().get(group, [])


@router.put("/drawings/{group}")
async def drawings_save(group: str, body: list = Body(...)):      # Body(...) - 없으면 FastAPI 가 {"body": [...]} 를 기다려서 저장이 늘 422 였음
    """추세선 [{id, t1, p1, t2, p2, ext}] - t 는 UTC 초 · ext = 오른쪽으로 연장"""
    import json
    import os
    out = []
    for x in body[:200]:
        try:
            out.append({"id": str(x.get("id") or "")[:40], "t1": int(x["t1"]), "p1": float(x["p1"]), "t2": int(x["t2"]), "p2": float(x["p2"]),
                        "ext": bool(x.get("ext"))})
        except (KeyError, TypeError, ValueError, AttributeError):
            continue
    d = _draw_load()
    d[group[:20]] = out
    tmp = _draw_path() + ".tmp"
    with open(tmp, "w", encoding="utf-8") as fp:
        json.dump(d, fp, ensure_ascii=False)
    os.replace(tmp, _draw_path())
    return {"saved": len(out)}


# ── 실시간 차트 설정 서버 저장 (웹 '☁️ 서버 저장' 일 때) - 종목 · 봉 간격 · 위치 · 박스 켜기 등 traderos.lv* 키 ──
PREFS_MAX = 1_000_000


def _prefs_path() -> str:
    import os
    from db.session import DATA_DIR
    return os.path.join(DATA_DIR, "ui_prefs.json")


def _prefs_load() -> dict:
    import json
    try:
        with open(_prefs_path(), encoding="utf-8") as fp:
            d = json.load(fp)
        return d if isinstance(d, dict) else {}
    except (OSError, ValueError):
        return {}


@router.get("/prefs")
async def prefs_get():
    """{브라우저 저장소 키: 값(JSON 글자)} - 모든 기기가 같이 씀"""
    return _prefs_load()


@router.put("/prefs")
async def prefs_put(body: dict):
    """{set: {키: 값 글자 | null(지움)}} 를 합쳐 저장. 키는 traderos.lv 로 시작하는 것만"""
    import json
    import os
    d = _prefs_load()
    for k, v in ((body or {}).get("set") or {}).items():
        if not isinstance(k, str) or not k.startswith("traderos.lv") or len(k) > 120:
            continue
        if v is None:
            d.pop(k, None)
        elif isinstance(v, str) and len(v) <= 20000:
            d[k] = v
    raw = json.dumps(d, ensure_ascii=False)
    if len(raw) > PREFS_MAX:
        raise HTTPException(413, "설정이 너무 많습니다")
    tmp = _prefs_path() + ".tmp"
    with open(tmp, "w", encoding="utf-8") as fp:
        fp.write(raw)
    os.replace(tmp, _prefs_path())
    return {"saved": len(d)}


# ── 장 성격 (services/regime.py) - 웹 포지션 탭 · 실시간 차트 위 ──
@router.get("/retrace")
async def retrace_get(group: str):
    """1시간봉 되돌림 - 방금 끝난 1시간봉 기준 레벨 · 지금 % · 최대 % (services/retrace.py) · 실시간 차트"""
    from services import retrace
    aid = await retrace._aid()
    if aid is None:
        raise HTTPException(404, "잠금을 켠 계좌가 없습니다")
    try:
        return await retrace.measure(aid, group)
    except ValueError as e:
        raise HTTPException(404, str(e))


@router.get("/regime")
async def regime_board(fresh: int = 0):
    from services import regime
    return await regime.board(force=bool(fresh))


@router.put("/regime/manual")
async def regime_manual(body: dict):
    """내 판단 {group, state(up|down|range|vol|quiet|none), note}"""
    import json
    from services import regime
    g, st = str(body.get("group") or ""), str(body.get("state") or "")
    if st not in regime.MANUAL_STATES or not g:
        raise HTTPException(400, "종목 · 판단을 확인하세요")
    r = await regime.board([g])
    auto = {tf: (x or {}).get("state") for tf, x in ((r["groups"].get(g) or {}).get("tfs") or {}).items()}
    return regime.manual_set(g, st, str(body.get("note") or ""), auto=json.dumps(auto))


@router.get("/forecast")
async def forecast_view():
    """오늘 장 예측 (일봉 · 주봉) - 자동 · 내 예측 · 적중"""
    from services import forecast
    c = forecast.cfg()
    return {"cfg": c, "groups": forecast.view(forecast.load(), c["groups"]), "size": forecast.SIZE_KR, "shape": forecast.SHAPE_KR,
            "dir": forecast.DIR_KR, "cond": forecast.COND_KR}


@router.put("/forecast/mine")
async def forecast_mine(body: dict):
    """내 예측 {group, size?, shape?, dir?, note?}"""
    from services import forecast
    g = str(body.get("group") or "")
    patch = {k: str(body[k]) for k in ("size", "shape", "dir") if body.get(k) in {"size": forecast.SIZE_KR, "shape": forecast.SHAPE_KR,
                                                                                    "dir": forecast.DIR_KR}[k]}
    try:
        return forecast.set_mine(g, patch, body.get("note"))
    except RuntimeError as e:
        raise HTTPException(400, str(e))


@router.put("/forecast/cfg")
async def forecast_cfg(body: dict):
    from services import forecast
    return forecast.save_cfg({k: v for k, v in (body or {}).items() if k in forecast.DEFAULTS})


@router.put("/regime/cfg")
async def regime_cfg(body: dict):
    from services import regime
    return regime.save_cfg({k: v for k, v in (body or {}).items() if k in regime.DEFAULTS})


@router.get("/{account_number}")
async def snap(account_number: int, group: str, tf: str = "1m", since: int = 0, db: AsyncSession = Depends(get_db)):
    from services import equity_log, size_rule, symbols
    from services.worker_client import worker_get
    if tf not in TF:
        raise HTTPException(400, "tf 는 " + " · ".join(TF))
    acc = await _acc(db, account_number)
    sec, now = TF[tf][1], time.time()
    try:
        if since:
            cs = await _rates(acc.id, group, tf, since - sec, now + 60)
        else:
            cs = await _rates(acc.id, group, tf, now - sec, now + 60, count=FIRST)
    except Exception as e:
        raise HTTPException(502, f"봉을 받지 못했어요: {_err(e)}")
    pos, csize = [], None
    try:
        for p in await worker_get(acc.id, "/positions-all", timeout=5.0) or []:   # /positions 는 종목을 꼭 받아야 해서 (422)
            gi = symbols.group_of(p.get("symbol") or "")
            if gi and gi.get("key") == group:
                if p.get("contract_size"):
                    csize = float(p["contract_size"])
                pos.append({"ticket": p["ticket"], "symbol": p["symbol"], "side": "BUY" if p.get("type") == 0 else "SELL",
                            "vol": float(p.get("volume") or 0), "open": float(p.get("price_open") or 0),
                            "sl": float(p.get("sl") or 0), "tp": float(p.get("tp") or 0), "profit": float(p.get("profit") or 0)})
    except Exception as e:
        print(f"[live] 포지션 실패: {_err(e)}")
    e = equity_log.latest(acc.id)
    gi = symbols.group_by_key(group) or {}
    rk = risk(group, pos, float(e["balance"]) if e else 0.0, csize or float(gi.get("point") or 0), size_rule.cfg()["pct"], _limit())
    return {"group": group, "label": journal.LABEL.get(group, group), "tf": tf, "now": int(now),
            "digits": 2 if group in ("gold", "oil") else 1, "candles": cs, "positions": pos, "risk": rk}


AT_BEFORE, AT_AFTER = 450, 300      # 📅 날짜로 이동 - 그 시각 앞 · 뒤 봉 수


@router.get("/{account_number}/at")
async def at(account_number: int, group: str, tf: str = "1m", t: int = 0, db: AsyncSession = Depends(get_db)):
    """📅 날짜로 이동 (트뷰 '날짜로 이동'처럼) - 그 시각 앞 AT_BEFORE 봉 · 뒤 AT_AFTER 봉
    앞 · 뒤를 따로 받음 (워커는 한 번에 5000봉까지 · 주말이 끼면 시간으로 3일 더)"""
    if tf not in TF:
        raise HTTPException(400, "tf 는 " + " · ".join(TF))
    acc = await _acc(db, account_number)
    sec, now = TF[tf][1], time.time()
    t = int(min(max(t or now, OLDEST + sec * AT_BEFORE * 2), now))
    gap = 3 * 86400 if sec < 86400 else 0
    try:
        before = await _rates(acc.id, group, tf, t - AT_BEFORE * sec * 1.3 - gap, t + 1)
        after = await _rates(acc.id, group, tf, t + 1, min(now + 60, t + AT_AFTER * sec * 1.3 + gap)) if t < now - sec else []
    except Exception as e:
        raise HTTPException(502, f"봉을 받지 못했어요: {_err(e)}")
    seen = {c["time"]: c for c in before + after}
    cs = [seen[k] for k in sorted(seen)]
    i = next((k for k, c in enumerate(cs) if c["time"] > t), len(cs))
    return {"group": group, "tf": tf, "t": t, "candles": cs[max(0, i - AT_BEFORE):i + AT_AFTER]}


_edge_cache: dict[tuple, dict] = {}


@router.get("/{account_number}/check")
async def check(account_number: int, group: str, tf: str = "5m", db: AsyncSession = Depends(get_db)):
    """실시간 차트 아래 단타 점검표 (services/checklist7.py) - 차트 봉 간격과 상관없이 늘 5분봉 + 일봉 + 1시간봉
    tf 는 예전 호출과 맞추려고 받기만 함"""
    from services import checklist7 as K
    acc = await _acc(db, account_number)
    try:
        return await K.build(acc.id, group)
    except ValueError as e:
        raise HTTPException(400, str(e))
    except Exception as e:
        raise HTTPException(502, f"봉을 받지 못했어요: {_err(e)}")


@router.get("/{account_number}/scenario")
async def scenario(account_number: int, group: str, fresh: bool = False, db: AsyncSession = Depends(get_db)):
    """실시간 차트 아래 🧭 오늘 시나리오 (services/scenario.py) - 주봉 ~ 1시간봉 + 가까운 매물대 · 5분 동안 같은 결과"""
    from services import scenario as S
    acc = await _acc(db, account_number)
    try:
        return await S.build(acc.id, group, fresh=fresh)
    except ValueError as e:
        raise HTTPException(400, str(e))
    except Exception as e:
        raise HTTPException(502, f"봉을 받지 못했어요: {_err(e)}")


@router.get("/{account_number}/edge")
async def edge(account_number: int, group: str, tf: str = "1h", db: AsyncSession = Depends(get_db)):
    """실시간 차트 위 더캔이지추격깨 우위표 - 차트 봉 간격으로, 방금 마감한 봉 기준 7칸 + 최근 8봉 (services/edge_table.py)
    같은 마감 봉이면 다시 계산하지 않음 · 매물대 보조 판정은 저장된 것이 바로 있을 때만"""
    from services import edge_table as E
    if tf not in TF:
        raise HTTPException(400, "tf 는 " + " · ".join(TF))
    acc = await _acc(db, account_number)
    sec, now = TF[tf][1], time.time()
    try:
        raw = await _rates(acc.id, group, tf, now - sec, now + 60, count=E.WIN_LIVE + 2)
        h1raw = raw if tf == "1h" else await _rates(acc.id, group, "1h", now - 3600, now + 60, count=150)
    except Exception as e:
        raise HTTPException(502, f"봉을 받지 못했어요: {_err(e)}")
    conv = lambda xs, s: [{"t": x["time"], "o": x["open"], "h": x["high"], "l": x["low"], "c": x["close"]}   # noqa: E731
                          for x in xs if x["time"] + s <= now]
    cs, h1 = conv(raw, sec), conv(h1raw, 3600)
    if len(cs) < 30:
        raise HTTPException(400, "봉이 모자라요")
    key = (acc.id, group, tf, cs[-1]["t"])
    if key in _edge_cache:
        return _edge_cache[key]
    c = E.cfg()
    zl, zatr = [], None
    try:                                                      # ※ 매물대 - 저장된 결과가 금방 나올 때만 (없으면 시가봉 판정만)
        import asyncio
        from services import zones
        zr = await asyncio.wait_for(zones.compute(acc.id, group), 3)
        zl = [z for z in list(zones._entry_zones(zr)) + [("거래량 봉우리", z["lo"], z["hi"]) for z in zr.get("zones") or []]
              + ([("1시간 120이평", zr["ma"], zr["ma"])] if zr.get("ma") else []) if z[2] >= z[1]]
        zatr = zr.get("atr")
    except Exception:
        pass
    bdate = lambda t: E._broker_date(t, datetime.fromtimestamp(t, timezone.utc))     # noqa: E731
    rows = E.evaluate(cs, h1, bdate, c, zl, zatr)
    hist = []
    for j in range(E.HIST - 1, 0, -1):
        sub = cs[:len(cs) - j]
        if len(sub) >= 30:
            hist.append({"t": sub[-1]["t"] + sec, "v": [r[2]["v"] for r in E.evaluate(sub, h1, bdate, c, zl, zatr)]})
    hist.append({"t": cs[-1]["t"] + sec, "v": [r[2]["v"] for r in rows]})
    sc = E.score_of(rows)
    out = {"group": group, "tf": tf, "closed_t": cs[-1]["t"] + sec, "score": sc, "strong": c["strong"],
           "verdict": E.verdict(sc, c["strong"]), "zones": bool(zl),
           "rows": [{"k": k, "name": nm, "v": r["v"], "txt": r["txt"]} for k, nm, r in rows], "hist": hist}
    if len(_edge_cache) > 200:
        _edge_cache.clear()
    _edge_cache[key] = out
    return out


@router.get("/{account_number}/boxes")
async def boxes(account_number: int, group: str, tf: str = "1m", db: AsyncSession = Depends(get_db)):
    from services import grid, zones
    acc = await _acc(db, account_number)
    now = time.time()
    out = await journal.zone_boxes(acc.id, group, now, cache=True)
    try:
        out += await journal.ob_boxes(acc.id, group, now - (2 * 86400 if TF.get(tf, ("", 3600))[1] < 3600 else 86400), now)
    except Exception as e:
        print(f"[live] 시가박스 실패: {_err(e)}")
    lv = []
    try:
        c1h = await grid._candles(acc.id, group, "mt5", "1h", datetime.fromtimestamp(now - 12 * 86400, journal.KST),
                                  datetime.fromtimestamp(now, journal.KST))
        lv = [{"name": n, "price": p} for n, p in zones.key_levels([c for c in c1h if c["t"] + 3600 <= now])]
    except Exception as e:
        print(f"[live] 주요 가격선 실패: {_err(e)}")
    return {"group": group, "boxes": out, "levels": lv}


@router.post("/{account_number}/close")
async def close(account_number: int, body: dict, db: AsyncSession = Depends(get_db)):
    from services.worker_client import worker_post
    acc = await _acc(db, account_number)
    tickets = [int(t) for t in body.get("tickets") or []][:50]
    if not tickets:
        raise HTTPException(400, "청산할 포지션이 없어요")
    try:
        return await worker_post(acc.id, "/grid/close-tickets", {"tickets": tickets}, timeout=30.0)
    except Exception as e:
        raise HTTPException(502, f"청산 실패: {_err(e)}")


@router.post("/{account_number}/market")
async def market(account_number: int, body: dict, db: AsyncSession = Depends(get_db)):
    from services.worker_client import worker_post
    acc = await _acc(db, account_number)
    if acc.lock_enabled:
        from services import trade_lock_service as lock_svc
        st = await lock_svc.get_lock_state(db, acc.id)
        if st.get("locked"):
            raise HTTPException(423, "거래가 잠겨 있어요. 잠금을 먼저 풀고 다시 하세요.")
    side = "buy" if str(body.get("side", "")).lower().startswith("b") else "sell"
    try:
        lot = float(body.get("lot") or 0)
        sl = float(body["sl"]) if body.get("sl") else None
    except (TypeError, ValueError):
        raise HTTPException(400, "랏 · 손절가는 숫자로")
    if lot <= 0:
        raise HTTPException(400, "랏을 넣으세요")
    try:
        return await worker_post(acc.id, "/grid/market", {"symbol": body.get("group"), "side": side, "lot": lot, "sl": sl}, timeout=20.0)
    except Exception as e:
        raise HTTPException(400, _err(e))
