"""장 성격 - 지금 장이 한쪽으로 가는 장인지, 왔다 갔다 하는 장인지 (원웨이 알림보다 일찍)

── 판단 (시간봉마다 따로: 5분 · 10분 · 1시간, 끝난 봉만) ─────────────────
  K        : 그 장 · 그 시간봉의 KTR (구간매매 · 원웨이와 같은 계산)
  시가박스 : 그 장 KTR 봉의 고가 · 저가
  최근 N봉 (5분 12봉 = 1시간 · 10분 9봉 = 1시간 반 · 1시간 6봉)
    효율    = |순이동| ÷ 움직인 총거리 (종가 기준) - 1 에 가까우면 한쪽으로, 0 에 가까우면 지그재그
    순이동  = N봉 전 종가 → 지금 종가 (K 배수)
    되돌림  = 그 방향 최고점(최저점)에서 지금 종가까지 (K 배수) - 얕을수록 강한 추세
    박스    = 시가박스를 그 방향으로 0.25K 넘게 벗어난 채 끝난 봉이 연속 몇 개
    BB 폭   = 볼린저(20, 2) 폭 ÷ 최근 100봉 폭의 중간값 - 1.6 넘으면 확대, 0.7 밑이면 응축
  성격
    ↗ / ↘ 추세   : 효율 · 순이동이 민감도 기준 이상 + 되돌림이 얕음 + (박스를 벗어나 유지 또는 순이동이 기준 + 1K 이상)
                   그 장 시작가에서 3K 안 갔으면 '초입', 넘었으면 '진행 중' (원웨이 첫 단계가 3K)
    ⚡ 변동성 확대 : BB 폭 확대인데 효율이 낮음 - 크게 흔들리지만 방향 없음
    ↔ 횡보       : 효율 0.3 미만 + BB 폭 보통 이하 + 최근 N봉이 시가박스 ±1K 안
    💤 응축       : BB 폭 0.7 미만 - 조용함 (곧 터질 수 있음)
    · 혼조        : 위 어디에도 안 맞음
  민감도 (빠르게 · 균형 · 정확하게): 추세 기준 (효율 · 순이동 · 되돌림 · 박스 유지 봉 수)
  바뀜 확인: 새 성격이 '확인 봉 수'만큼 이어져야 바뀐 것으로 봄 (알림 · 화면 같은 기준) - 깜빡임 방지

설정 data/settings.json "regime": {enabled(알림), groups, tfs(알림 볼 시간봉), sens(fast|bal|acc)}
텔레그램 /장성격 · 실시간 차트 위 · 웹 포지션 탭 위
"""
from __future__ import annotations

from statistics import median

TFS = ("5m", "10m", "1h")
TF_KR = {"5m": "5분", "10m": "10분", "1h": "1시간"}
LOOK = {"5m": 12, "10m": 9, "1h": 6}          # 최근 몇 봉
SENS = {   # 효율 · 순이동(K) · 되돌림 최대(K) · 박스 유지 봉 · 바뀜 확인 봉
    "fast": {"er": 0.40, "net": 1.2, "pb": 1.0, "hold": 1, "confirm": 1, "kr": "빠르게"},
    "bal": {"er": 0.50, "net": 1.8, "pb": 0.8, "hold": 2, "confirm": 2, "kr": "균형"},
    "acc": {"er": 0.60, "net": 2.5, "pb": 0.6, "hold": 3, "confirm": 3, "kr": "정확하게"},
    "custom": {"er": 0.50, "net": 1.8, "pb": 0.8, "hold": 2, "confirm": 2, "kr": "직접 설정"},   # settings 의 custom 값으로 덮음
}
CUSTOM_KEYS = {"er": (0.05, 1.0), "net": (0.2, 20.0), "pb": (0.1, 10.0), "hold": (0, 20), "confirm": (1, 10)}
MODES = {"board": "상태판만 (알림 없음)", "signal": "신호 알림", "brief": "장 시작 1시간 뒤 브리핑", "both": "신호 + 브리핑"}
STATES = {
    "up": ("↗", "상승 추세"), "down": ("↘", "하락 추세"), "vol": ("⚡", "변동성 확대"),
    "range": ("↔", "횡보"), "quiet": ("💤", "응축"), "mixed": ("·", "혼조"),
}
ONEWAY_K = 3.0          # 장 시작가에서 이만큼(K) 가기 전이면 '초입'
_stats_dirty = False
DEFAULTS = {"enabled": False, "mode": "both", "groups": ["nasdaq", "gold"], "tfs": ["10m", "1h"], "sens": "bal",
            "custom": {k: v for k, v in SENS["custom"].items() if k != "kr"}}


def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("regime") or {}
    out = dict(DEFAULTS)
    out["enabled"] = bool(raw.get("enabled", DEFAULTS["enabled"]))
    if isinstance(raw.get("groups"), list):
        out["groups"] = [str(g) for g in raw["groups"]]
    if isinstance(raw.get("tfs"), list):
        out["tfs"] = [t for t in raw["tfs"] if t in TFS]
    out["sens"] = raw.get("sens") if raw.get("sens") in SENS else DEFAULTS["sens"]
    out["mode"] = raw.get("mode") if raw.get("mode") in MODES else DEFAULTS["mode"]
    cu = dict(DEFAULTS["custom"])
    for k, (lo, hi) in CUSTOM_KEYS.items():
        try:
            v = float((raw.get("custom") or {}).get(k, cu[k]))
            cu[k] = min(hi, max(lo, int(v) if k in ("hold", "confirm") else v))
        except (TypeError, ValueError):
            pass
    out["custom"] = cu
    SENS["custom"].update(cu)
    return out


def save_cfg(patch: dict) -> dict:
    from services.settings_service import update_settings
    cur = cfg()
    global _stats_dirty
    for k, v in (patch or {}).items():
        if k == "custom" and isinstance(v, dict):
            cur["custom"] = {**cur["custom"], **v}
            _stats_dirty = True                      # 직접 설정 값이 바뀌면 과거 통계도 다시
        elif k in DEFAULTS:
            cur[k] = v
    update_settings({"regime": cur})
    return cfg()


# ── 계산 (MT5 없이 - 봉 · KTR · 시가박스만 받아서) ──
def _bbw(closes: list[float], i: int) -> float | None:
    if i < 19:
        return None
    w = closes[i - 19:i + 1]
    m = sum(w) / 20
    if not m:
        return None
    sd = (sum((x - m) ** 2 for x in w) / 20) ** 0.5
    return 4 * sd / m


def metrics(cs: list[dict], i: int, tf: str, K: float, box: tuple[float, float] | None, s_open: float | None) -> dict | None:
    """i 번째 봉(끝난 봉)에서 잰 값. cs: [{t, h, l, c}] 시간순"""
    n = LOOK[tf]
    if i < n or not K or K <= 0:
        return None
    cl = [c["c"] for c in cs]
    net = cl[i] - cl[i - n]
    path = sum(abs(cl[j] - cl[j - 1]) for j in range(i - n + 1, i + 1)) or 1e-12
    er = abs(net) / path
    up = net >= 0
    win = cs[i - n + 1:i + 1]
    pb = ((max(c["h"] for c in win) - cl[i]) if up else (cl[i] - min(c["l"] for c in win))) / K
    hold_up = hold_dn = 0
    inside = True
    if box:
        lo, hi = box
        for j in range(i, max(-1, i - n), -1):
            if cl[j] > hi + 0.25 * K:
                hold_up += 1
            else:
                break
        for j in range(i, max(-1, i - n), -1):
            if cl[j] < lo - 0.25 * K:
                hold_dn += 1
            else:
                break
        inside = all(lo - K <= c["l"] and c["h"] <= hi + K for c in win)
    bw = [_bbw(cl, j) for j in range(max(19, i - 99), i + 1)]
    bw = [x for x in bw if x]
    bbr = (bw[-1] / median(bw)) if len(bw) >= 20 and median(bw) else 1.0
    from_open = ((cl[i] - s_open) / K) if s_open else 0.0
    return {"er": er, "net": net / K, "pb": pb, "hold_up": hold_up, "hold_dn": hold_dn, "inside": inside,
            "bbr": bbr, "from_open": from_open}


def classify(m: dict | None, sens: str = "bal") -> str:
    if not m:
        return "mixed"
    p = SENS[sens]
    for d, sgn, hold in (("up", 1, m["hold_up"]), ("down", -1, m["hold_dn"])):
        if sgn * m["net"] >= p["net"] and m["er"] >= p["er"] and m["pb"] <= p["pb"] \
                and (hold >= p["hold"] or sgn * m["net"] >= p["net"] + 1):
            return d
    if m["bbr"] >= 1.6 and m["er"] < p["er"]:
        return "vol"
    if m["er"] < 0.3 and m["bbr"] < 1.2 and m["inside"]:
        return "range"
    if m["bbr"] < 0.7:
        return "quiet"
    return "mixed"


def run(cs: list[dict], tf: str, K: float, box, s_open, sens: str = "bal", start: int = 0) -> list[dict]:
    """봉마다 성격 (바뀜 확인 반영). [{t, raw, state, since(그 성격이 시작된 봉 t), m}]"""
    p = SENS[sens]
    out, state, since, cand, cnt = [], "mixed", None, None, 0
    for i in range(start, len(cs)):
        m = metrics(cs, i, tf, K, box, s_open)
        raw = classify(m, sens)
        if raw == state:
            cand, cnt = None, 0
        elif raw == cand:
            cnt += 1
        else:
            cand, cnt = raw, 1
        if cand and cnt >= p["confirm"]:
            state, since, cand, cnt = cand, cs[i]["t"], None, 0
        out.append({"t": cs[i]["t"], "raw": raw, "state": state, "since": since, "m": m})
    return out


def describe(st: str, m: dict | None) -> tuple[str, str]:
    """(한 줄 이름, 이유) - 화면 · 텔레그램"""
    icon, name = STATES[st]
    if st in ("up", "down") and m:
        stage = "초입" if abs(m["from_open"]) < ONEWAY_K else "진행 중"
        name = f"{name} {stage}"
    if not m:
        return f"{icon} {name}", "봉이 아직 모자라요"
    why = [f"효율 {m['er']:.2f}", f"순이동 {m['net']:+.1f}K", f"되돌림 {m['pb']:.1f}K", f"BB 폭 ×{m['bbr']:.1f}",
           f"장 시작가 대비 {m['from_open']:+.1f}K"]
    if m["hold_up"]:
        why.append(f"시가박스 위 {m['hold_up']}봉")
    elif m["hold_dn"]:
        why.append(f"시가박스 아래 {m['hold_dn']}봉")
    return f"{icon} {name}", " · ".join(why)


# ══ 실시간 (MT5 · 워커) ══════════════════════════════════════════════
import asyncio as _aio
import json as _json
import os as _os
import time as _time
from datetime import datetime as _dt, timedelta as _td

_board_cache: dict = {}         # group → (구한 시각, 결과)
BOARD_TTL = 30


def _data_dir() -> str:
    from services.settings_service import DATA_DIR
    return DATA_DIR


def _session_bits(cs: list[dict], opened, tf: str, sid: str):
    """(시작 봉 번호, 시가박스(lo, hi), 장 시작가)"""
    from services import grid
    sec = grid.TIMEFRAMES[tf][1] * 60
    o = int(opened.timestamp())
    i0 = next((i for i in range(len(cs) - 1, -1, -1) if cs[i]["t"] <= o < cs[i]["t"] + sec), None)
    if i0 is None:
        i0 = next((i for i, c in enumerate(cs) if c["t"] >= o), None)
    if i0 is None:
        return None, None, None
    used = cs[max(0, i0 - 1):i0 + 1] if sid == "asia" and i0 > 0 else [cs[i0]]
    box = (min(c["l"] for c in used), max(c["h"] for c in used))
    s_open = cs[i0 - 1]["c"] if i0 > 0 else cs[i0].get("o") or cs[i0]["c"]
    return i0, box, s_open


async def measure_group(aid: int, group: str, sens: str | None = None, now=None) -> dict:
    """{tf: {state, raw, since, name, why, m, K}} - 지금 장 · 끝난 봉 기준"""
    from services import grid, oneway
    c = cfg()
    sens = sens or c["sens"]
    now = now or _dt.now(grid.KST)
    sid = grid.current_session(now)
    opened = grid.session_open(sid, now)
    ks = await oneway._ktrs(aid, group, sid, opened, now)
    out = {"sid": sid, "session": grid.SESSIONS[sid][0], "opened": opened.isoformat(), "tfs": {}}
    for tf in TFS:
        K = ks.get(tf)
        if not K:
            out["tfs"][tf] = {"state": None, "name": "장 시작 봉 대기", "why": "이 장의 KTR 이 아직 안 정해졌어요"}
            continue
        sec = grid.TIMEFRAMES[tf][1] * 60
        try:
            cs = await grid._candles(aid, group, "mt5", tf, opened - _td(seconds=sec * 130), now)
        except grid.GridError as e:
            out["tfs"][tf] = {"state": None, "name": "봉 못 받음", "why": str(e)}
            continue
        cs = [x for x in cs if x.get("c") is not None and x["t"] + sec <= now.timestamp()]   # 끝난 봉만
        i0, box, so = _session_bits(cs, opened, tf, sid)
        if i0 is None:
            out["tfs"][tf] = {"state": None, "name": "봉 대기", "why": "장 시작 봉이 아직 없어요"}
            continue
        tr = run(cs, tf, K, box, so, sens, start=i0)
        last = tr[-1] if tr else None
        st = last["state"] if last else "mixed"
        name, why = describe(st, last["m"] if last else None)
        out["tfs"][tf] = {"state": st, "raw": last["raw"] if last else None, "since": last["since"] if last else None,
                          "t": last["t"] if last else None, "name": name, "why": why, "K": K,
                          "m": last["m"] if last else None, "elapsed": len(cs) - 1 - i0}
    return out


async def _aid() -> int | None:
    from services import oneway
    ids = await oneway._account_ids()
    return ids[0] if ids else None


async def board(groups: list[str] | None = None, force: bool = False) -> dict:
    """웹 · 실시간 차트 · 텔레그램용 - {cfg, groups: {g: {label, session, tfs, manual, stats}}}"""
    c = cfg()
    gs = groups or c["groups"] or ["nasdaq", "gold"]
    aid = await _aid()
    res = {"cfg": c, "modes": MODES, "sens_list": {k: v["kr"] for k, v in SENS.items()}, "states": STATES,
           "tf_kr": TF_KR, "groups": {}}
    if aid is None:
        res["error"] = "잠금을 켠 계좌가 없어 시세를 못 받아요"
        return res
    st = stats_load()
    man = manual_load().get("current", {})
    for g in gs:
        hit = _board_cache.get((g, c["sens"]))
        if hit and not force and _time.time() - hit[0] < BOARD_TTL:
            r = hit[1]
        else:
            try:
                r = await _aio.wait_for(measure_group(aid, g, c["sens"]), 25)
            except Exception as e:
                r = {"error": f"{getattr(e, 'detail', e)}"[:200], "tfs": {}}
            _board_cache[(g, c["sens"])] = (_time.time(), r)
        for tf, x in (r.get("tfs") or {}).items():
            x["stat"] = stat_line(st, g, tf, c["sens"], x.get("state"), x.get("m"))
        res["groups"][g] = {"label": _glabel(g), **r, "manual": man.get(g)}
    return res


def _glabel(g: str) -> str:
    from services import symbols
    x = symbols.group_by_key(g) or {}
    return x.get("label", g)


# ══ 내 판단 (직접 넣기) ═════════════════════════════════════════════
MANUAL_STATES = {"up": "↗ 상승 추세", "down": "↘ 하락 추세", "range": "↔ 횡보", "vol": "⚡ 변동성 확대", "quiet": "💤 응축",
                 "none": "판단 지우기"}
MANUAL_WORDS = {"상승": "up", "위": "up", "up": "up", "하락": "down", "아래": "down", "down": "down", "횡보": "range",
                "박스": "range", "range": "range", "확대": "vol", "변동성": "vol", "vol": "vol", "응축": "quiet",
                "조용": "quiet", "quiet": "quiet", "지우기": "none", "없음": "none", "none": "none"}


def _manual_path() -> str:
    return _os.path.join(_data_dir(), "regime_manual.json")


def manual_load() -> dict:
    try:
        with open(_manual_path(), encoding="utf-8") as fp:
            return _json.load(fp)
    except (OSError, ValueError):
        return {"current": {}, "log": []}


def manual_set(group: str, state: str, note: str = "", auto: str | None = None) -> dict:
    """내 판단 넣기 - current 에 두고 log 에 남김 (나중에 맞았는지 볼 수 있게)"""
    d = manual_load()
    d.setdefault("current", {})
    d.setdefault("log", [])
    now = _time.time()
    if state == "none":
        d["current"].pop(group, None)
    else:
        d["current"][group] = {"state": state, "note": (note or "")[:200], "t": now, "auto": auto}
    d["log"].append({"group": group, "state": state, "note": (note or "")[:200], "t": now, "auto": auto})
    d["log"] = d["log"][-500:]
    tmp = _manual_path() + ".tmp"
    with open(tmp, "w", encoding="utf-8") as fp:
        _json.dump(d, fp, ensure_ascii=False)
    _os.replace(tmp, _manual_path())
    return d["current"].get(group) or {}


# ══ 과거 통계 (data/analysis.db 1분봉으로 - 하루 한 번) ══════════════════
STATS_EVERY = 24 * 3600


def _stats_path() -> str:
    return _os.path.join(_data_dir(), "regime_stats.json")


def stats_load() -> dict:
    try:
        with open(_stats_path(), encoding="utf-8") as fp:
            return _json.load(fp)
    except (OSError, ValueError):
        return {}


def _agg(rows, mins: int) -> list[dict]:
    out: dict = {}
    sec = mins * 60
    for t, h, l, c in rows:
        k = t // sec * sec
        b = out.get(k)
        if b is None:
            out[k] = {"t": k, "h": h, "l": l, "c": c}
        else:
            b["h"] = max(b["h"], h)
            b["l"] = min(b["l"], l)
            b["c"] = c
    return [out[k] for k in sorted(out)]


def stats_compute() -> dict:
    """성격이 바뀐 순간마다 그 뒤 어떻게 됐는지 (종목 · 시간봉 · 민감도 · 성격별)
       추세: 그 방향으로 1K 먼저 갔나 (반대 1K 먼저면 틀림) · 횡보: 다음 N봉이 ±1.5K 안 · 전부: 남은 장 폭 (K)
       장 시작 1시간 뒤(5분봉) 모습별: 남은 장 폭 · 장 끝까지 그 방향으로 더 간 평균"""
    import sqlite3
    from services import symbols
    from services.analysis import DB_PATH
    con = sqlite3.connect(DB_PATH)
    syms = [r[0] for r in con.execute("SELECT symbol, COUNT(*) n FROM bars GROUP BY symbol HAVING n > 20000")]
    out = {"at": _time.time(), "sig": {}, "brief": {}}
    for sym in syms:
        g = (symbols.group_of(sym) or {}).get("key")
        if not g:
            continue
        raw = con.execute("SELECT t, h, l, c FROM bars WHERE symbol=? ORDER BY t", (sym,)).fetchall()
        for tf, mins in (("5m", 5), ("10m", 10), ("1h", 60)):
            cs = _agg(raw, mins)
            idx = {c["t"]: i for i, c in enumerate(cs)}
            sec = mins * 60
            ks = sorted(con.execute("SELECT open_ts, ktr FROM ktr WHERE symbol=? AND tf=? AND ktr>0", (f"group:{g}", tf)).fetchall())
            for sens in SENS:
                acc: dict = {}
                for j, (ot, K) in enumerate(ks):
                    end = min(ks[j + 1][0] if j + 1 < len(ks) else ot + 8 * 3600, ot + 12 * 3600)
                    ob = ot // sec * sec
                    if ob not in idx or idx[ob] < 120:
                        continue
                    i0 = idx[ob]
                    box, so = (cs[i0]["l"], cs[i0]["h"]), cs[i0 - 1]["c"]
                    i1 = i0
                    while i1 + 1 < len(cs) and cs[i1 + 1]["t"] < end:
                        i1 += 1
                    prev = "mixed"
                    for r in run(cs[:i1 + 1], tf, K, box, so, sens, start=i0):
                        stt = r["state"]
                        if stt != prev and r["m"]:
                            i = idx[r["t"]]
                            e = cs[i]["c"]
                            a = acc.setdefault(stt, {"n": 0, "ok": 0, "bad": 0, "rng": []})
                            a["n"] += 1
                            fut = cs[i + 1:i1 + 1]
                            if fut:
                                a["rng"].append((max(b["h"] for b in fut) - min(b["l"] for b in fut)) / K)
                            if stt in ("up", "down"):
                                sg = 1 if stt == "up" else -1
                                for b in cs[i + 1:i + 1 + 3 * LOOK[tf]]:
                                    fav = (b["h"] - e) if sg > 0 else (e - b["l"])
                                    adv = (e - b["l"]) if sg > 0 else (b["h"] - e)
                                    if adv >= K:
                                        a["bad"] += 1
                                        break
                                    if fav >= K:
                                        a["ok"] += 1
                                        break
                            elif stt == "range":
                                fw = cs[i + 1:i + 1 + LOOK[tf]]
                                if fw:
                                    if all(abs(b["h"] - e) < 1.5 * K and abs(e - b["l"]) < 1.5 * K for b in fw):
                                        a["ok"] += 1
                                    else:
                                        a["bad"] += 1
                        prev = stt
                for stt, a in acc.items():
                    rg = sorted(a.pop("rng"))
                    a["rng_med"] = round(rg[len(rg) // 2], 1) if rg else None
                    out["sig"][f"{g}|{tf}|{sens}|{stt}"] = a
            if tf != "5m":
                continue
            # 장 시작 1시간 뒤 모습별
            buckets: dict = {}
            for j, (ot, K) in enumerate(ks):
                end = min(ks[j + 1][0] if j + 1 < len(ks) else ot + 8 * 3600, ot + 12 * 3600)
                ob = ot // sec * sec
                if ob not in idx or idx[ob] < 120:
                    continue
                i0 = idx[ob]
                i = i0 + 12
                i1 = i0
                while i1 + 1 < len(cs) and cs[i1 + 1]["t"] < end:
                    i1 += 1
                if i1 - i < 6:
                    continue
                m = metrics(cs, i, "5m", K, (cs[i0]["l"], cs[i0]["h"]), cs[i0 - 1]["c"])
                if not m:
                    continue
                fut = cs[i + 1:i1 + 1]
                rng = (max(b["h"] for b in fut) - min(b["l"] for b in fut)) / K
                sg = 1 if m["from_open"] >= 0 else -1
                cont = (cs[i1]["c"] - cs[i]["c"]) * sg / K
                for key in brief_keys(m):
                    b = buckets.setdefault(key, {"n": 0, "rng": [], "cont": 0.0, "big": 0})
                    b["n"] += 1
                    b["rng"].append(rng)
                    b["cont"] += cont
                    b["big"] += rng >= 4
            for key, b in buckets.items():
                rg = sorted(b["rng"])
                out["brief"][f"{g}|{key}"] = {"n": b["n"], "rng_med": round(rg[len(rg) // 2], 1),
                                              "cont": round(b["cont"] / b["n"], 2), "big": round(b["big"] / b["n"] * 100)}
    con.close()
    return out


def brief_keys(m: dict) -> list[str]:
    """장 시작 1시간 뒤 모습 → 통계 묶음 이름들"""
    er = "er:hi" if m["er"] >= 0.5 else "er:mid" if m["er"] >= 0.3 else "er:lo"
    fo = abs(m["from_open"])
    fo = "fo:3+" if fo >= 3 else "fo:2" if fo >= 2 else "fo:1" if fo >= 1 else "fo:0"
    bb = "bb:sq" if m["bbr"] < 0.8 else "bb:wide" if m["bbr"] >= 1.8 else "bb:mid"
    return [er, fo, bb]


BRIEF_KR = {"er:hi": "한쪽으로 깔끔하게 (효율 0.5 이상)", "er:mid": "조금 한쪽 (효율 0.3~0.5)", "er:lo": "지그재그 (효율 0.3 미만)",
            "fo:3+": "장 시작가에서 3K 넘게", "fo:2": "장 시작가에서 2~3K", "fo:1": "장 시작가에서 1~2K", "fo:0": "장 시작가 근처 (1K 안)",
            "bb:sq": "BB 폭 응축", "bb:mid": "BB 폭 보통", "bb:wide": "BB 폭 이미 확대"}


def stat_line(st: dict, g: str, tf: str, sens: str, state: str | None, m: dict | None = None) -> str:
    """그 성격이 과거에 어땠는지 한 줄"""
    a = (st.get("sig") or {}).get(f"{g}|{tf}|{sens}|{state}") if state else None
    if not a or not a.get("n"):
        return ""
    if state in ("up", "down"):
        k = a["ok"] + a["bad"]
        return (f"과거 {a['n']}번: 그 방향 1K 먼저 {round(a['ok'] / k * 100) if k else 0}% · 반대 1K 먼저 {round(a['bad'] / k * 100) if k else 0}%"
                + (f" · 남은 장 폭 {a['rng_med']}K" if a.get("rng_med") is not None else ""))
    if state == "range":
        k = a["ok"] + a["bad"]
        return f"과거 {a['n']}번: 다음 {LOOK[tf]}봉 ±1.5K 안 {round(a['ok'] / k * 100) if k else 0}%" + (
            f" · 남은 장 폭 {a['rng_med']}K" if a.get("rng_med") is not None else "")
    return f"과거 {a['n']}번: 남은 장 폭 {a['rng_med']}K" if a.get("rng_med") is not None else ""


async def stats_loop() -> None:
    global _stats_dirty
    await _aio.sleep(120)
    while True:
        try:
            st = stats_load()
            flag = _os.path.join(_data_dir(), "regime_stats.dirty")     # 🦀 Rust 가 직접 설정 값을 바꾸면 이 파일을 둠
            if _os.path.exists(flag):
                _stats_dirty = True
                try:
                    _os.remove(flag)
                except OSError:
                    pass
            if _stats_dirty or _time.time() - float(st.get("at") or 0) > STATS_EVERY:
                _stats_dirty = False
                # 따로 도는 프로그램으로 (서버 응답이 느려지지 않게 · 낮은 우선순위) - 몇 분 걸릴 수 있음
                import sys
                from services.settings_service import BASE_DIR
                t0 = _time.time()
                p = await _aio.create_subprocess_exec(sys.executable, "-m", "services.regime", cwd=BASE_DIR,
                                                      **({"creationflags": 0x00004000} if _os.name == "nt" else {}))
                rc = await p.wait()
                print(f"[regime] 과거 통계 다시 구함 (끝 코드 {rc} · {_time.time() - t0:.0f}초)")
        except Exception as e:
            print(f"[regime] 과거 통계 실패: {e}")
        await _aio.sleep(600)


# ══ 알림 (신호 · 브리핑) ═════════════════════════════════════════════
LOOP_SEC = 60
SIG_GAP = 20 * 60               # 같은 종목 · 시간봉 신호는 20분에 한 번까지
_last: dict = {}                # (group, tf) → (state, 보낸 시각)
_brief_done: set = set()        # (group, 장 시작) - 브리핑 보낸 장


def _tg(text: str, kind: str = "regime") -> None:
    import requests
    from services.settings_service import telegram_cfg
    from services import alert_level
    c = telegram_cfg()
    if not (c["bot_token"] and c["chat_id"]):
        return
    lv, text = alert_level.decorate_html(kind, text)
    if lv == "off":                                  # 🚫 끔 (/중요도)
        return
    try:
        requests.post(f"https://api.telegram.org/bot{c['bot_token']}/sendMessage",
                      json={"chat_id": __import__("services.rooms", fromlist=["to"]).to(kind, c["chat_id"]), "text": text, "parse_mode": "HTML", "disable_web_page_preview": True,
                            **({"disable_notification": True} if lv == "quiet" else {})}, timeout=10)
    except Exception as e:
        print(f"[regime] 텔레그램 실패: {e}")


def _esc(x: str) -> str:
    import html
    return html.escape(str(x or ""))


def brief_text(g: str, r: dict, st: dict) -> str:
    m = ((r.get("tfs") or {}).get("5m") or {}).get("m")
    lines = [f"🧭 <b>{_esc(_glabel(g))} {r.get('session', '')} 1시간 뒤 장 성격</b>"]
    for tf in TFS:
        x = (r.get("tfs") or {}).get(tf) or {}
        lines.append(f"· {TF_KR[tf]}: <b>{_esc(x.get('name', '-'))}</b>")
    if m:
        lines.append("")
        lines.append("<b>과거 이런 1시간 뒤엔</b> (남은 장 폭 중간값 · 4K 이상 간 비율 · 지금 방향으로 장 끝까지 평균)")
        for key in brief_keys(m):
            b = (st.get("brief") or {}).get(f"{g}|{key}")
            if b and b["n"] >= 8:
                lines.append(f"· {BRIEF_KR[key]}: {b['rng_med']}K · {b['big']}% · {b['cont']:+.2f}K (n={b['n']})")
    lines.append("\n<i>방향 예측이 아니라 장의 모습이에요 - /장성격</i>")
    return "\n".join(lines)


async def check_once() -> None:
    c = cfg()
    if not c["enabled"] or c["mode"] == "board":
        return
    from services import grid
    now = _dt.now(grid.KST)
    res = await board(c["groups"], force=True)
    st = stats_load()
    for g, r in (res.get("groups") or {}).items():
        if r.get("error"):
            continue
        if c["mode"] in ("signal", "both"):
            for tf in c["tfs"]:
                x = (r.get("tfs") or {}).get(tf) or {}
                s_ = x.get("state")
                if not s_ or s_ == "mixed":
                    continue
                key = (g, tf)
                old = _last.get(key)
                if old is None:
                    _last[key] = (s_, _time.time())          # 처음 본 건 기준으로만
                    continue
                if old[0] == s_ or _time.time() - old[1] < SIG_GAP:
                    if old[0] != s_:
                        _last[key] = (s_, old[1])
                    continue
                _last[key] = (s_, _time.time())
                man = r.get("manual")
                text = (f"🧭 <b>{_esc(_glabel(g))} {TF_KR[tf]}: {_esc(x['name'])}</b>\n{_esc(x.get('why'))}"
                        + (f"\n📊 {_esc(x['stat'])}" if x.get("stat") else "")
                        + (f"\n✍️ 내 판단: {_esc(MANUAL_STATES.get(man['state'], man['state']))}" if man else "")
                        + f"\n<i>민감도 {SENS[c['sens']]['kr']} · 방향 예측이 아니라 지금까지의 모습이에요</i>")
                await _aio.to_thread(_tg, text)
        if c["mode"] in ("brief", "both"):
            x5 = (r.get("tfs") or {}).get("5m") or {}
            key = (g, r.get("opened"))
            if key not in _brief_done and (x5.get("elapsed") or 0) >= 12:
                _brief_done.add(key)
                if (x5.get("elapsed") or 0) <= 18:           # 1시간 ~ 1시간 30분 사이에만 (서버 재시작 뒤 늦게 보내지 않게)
                    await _aio.to_thread(_tg, brief_text(g, r, st))
    old = (now - _td(days=2)).isoformat()
    for k in [k for k in _brief_done if (k[1] or "") < old]:
        _brief_done.discard(k)


async def loop() -> None:
    _aio.get_running_loop().create_task(stats_loop())
    await _aio.sleep(60)
    while True:
        try:
            from services import rust_server
            if not await rust_server.handles("regime"):        # 🦀 Rust 가 하고 있으면 쉼 (rust/server/src/rg.rs) - 과거 통계는 계속 여기서
                await check_once()
        except Exception as e:
            print(f"[regime] 확인 실패: {e}")
        await _aio.sleep(LOOP_SEC)


# ══ 텔레그램 /장성격 ═════════════════════════════════════════════════
HELP = ("<i>/장성격 나스닥 횡보 [메모] - 내 판단 넣기 (상승 · 하락 · 횡보 · 확대 · 응축 · 지우기)\n"
        "/장성격 켜기 · 끄기 - 알림\n"
        "/장성격 방식 상태판 | 신호 | 브리핑 | 둘다\n"
        "/장성격 민감도 빠르게 | 균형 | 정확하게 | 직접\n"
        "/장성격 직접 효율 0.5 순이동 1.8 되돌림 0.8 박스 2 확인 2\n"
        "/장성격 시간봉 5m 10m 1h (알림 볼 시간봉)\n"
        "/장성격 기록 - 내 판단 기록</i>")


def _gkey(word: str) -> str | None:
    from services import symbols
    w = (word or "").lower()
    for g in symbols.groups():
        if w in (g["key"].lower(), (g.get("label") or "").lower()):
            return g["key"]
    return None


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    w = (arg or "").split()
    note = ""
    if w:
        a = w[0].lower()
        g = _gkey(w[0])
        if g and len(w) >= 2 and w[1].lower() in MANUAL_WORDS:
            stt = MANUAL_WORDS[w[1].lower()]
            note = " ".join(w[2:])
            r = await board([g])
            auto = {tf: (x or {}).get("state") for tf, x in ((r["groups"].get(g) or {}).get("tfs") or {}).items()}
            manual_set(g, stt, note, auto=_json.dumps(auto))
            note = f"✍️ {_esc(_glabel(g))} 내 판단: <b>{_esc(MANUAL_STATES[stt])}</b> 저장했어요\n\n"
        elif a in ("켜기", "on"):
            save_cfg({"enabled": True})
        elif a in ("끄기", "off"):
            save_cfg({"enabled": False})
        elif a == "방식" and len(w) > 1:
            m = {"상태판": "board", "신호": "signal", "브리핑": "brief", "둘다": "both", "둘": "both"}.get(w[1])
            if m:
                save_cfg({"mode": m})
        elif a == "민감도" and len(w) > 1:
            m = {"빠르게": "fast", "균형": "bal", "정확하게": "acc", "직접": "custom"}.get(w[1])
            if m:
                save_cfg({"sens": m})
        elif a == "직접":
            keys = {"효율": "er", "순이동": "net", "되돌림": "pb", "박스": "hold", "확인": "confirm"}
            patch = {}
            for i in range(1, len(w) - 1, 2):
                k = keys.get(w[i])
                try:
                    if k:
                        patch[k] = float(w[i + 1])
                except ValueError:
                    pass
            if patch:
                save_cfg({"custom": patch, "sens": "custom"})
        elif a == "시간봉":
            tfs = [t for t in w[1:] if t in TFS]
            if tfs:
                save_cfg({"tfs": tfs})
        elif a == "기록":
            log = manual_load().get("log", [])[-15:]
            lines = ["✍️ <b>내 판단 기록</b> (최근 15개)"]
            from services import grid
            for x in reversed(log):
                t = _dt.fromtimestamp(x["t"], grid.KST).strftime("%m/%d %H:%M")
                lines.append(f"· {t} {_esc(_glabel(x['group']))} {_esc(MANUAL_STATES.get(x['state'], x['state']))}"
                             + (f" - {_esc(x['note'])}" if x.get("note") else ""))
            await live._send(client, token, cid, "\n".join(lines))
            return
    c = cfg()
    r = await board()
    lines = [note + f"🧭 <b>장 성격</b> · 알림 {'켜짐' if c['enabled'] else '꺼짐'} · {MODES[c['mode']]} · 민감도 {SENS[c['sens']]['kr']}"]
    if r.get("error"):
        lines.append(f"⚠️ {_esc(r['error'])}")
    for g, x in (r.get("groups") or {}).items():
        lines.append(f"\n<b>{_esc(x['label'])}</b> {_esc(x.get('session', ''))}")
        if x.get("error"):
            lines.append(f"⚠️ {_esc(x['error'])}")
        for tf in TFS:
            y = (x.get("tfs") or {}).get(tf) or {}
            lines.append(f"· {TF_KR[tf]}: <b>{_esc(y.get('name', '-'))}</b>" + (f"\n   {_esc(y['stat'])}" if y.get("stat") else ""))
        man = x.get("manual")
        if man:
            from services import grid
            lines.append(f"✍️ 내 판단: {_esc(MANUAL_STATES.get(man['state'], man['state']))} "
                         f"({_dt.fromtimestamp(man['t'], grid.KST):%m/%d %H:%M})" + (f" - {_esc(man['note'])}" if man.get("note") else ""))
    lines.append("\n" + HELP)
    await live._send(client, token, cid, "\n".join(lines))


def stats_write() -> None:
    res = stats_compute()
    tmp = _stats_path() + ".tmp"
    with open(tmp, "w", encoding="utf-8") as fp:
        _json.dump(res, fp, ensure_ascii=False)
    _os.replace(tmp, _stats_path())


if __name__ == "__main__":        # python -m services.regime  (서버가 하루 한 번 따로 실행)
    stats_write()
