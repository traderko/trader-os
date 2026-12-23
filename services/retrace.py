"""1시간봉 되돌림 - 방금 끝난 1시간봉의 고가 ↔ 저가 를 지금 봉에서 몇 % 되돌렸나

  기준 봉 = 가장 최근에 마감한 1시간봉 (H, L, 범위 R = H − L)
  하락 봉(종가 < 시가, 고가 → 저가) : 되돌림 % = (가격 − L) ÷ R × 100   (저가에서 얼마나 올라왔나)
  상승 봉(종가 > 시가, 저가 → 고가) : 되돌림 % = (H − 가격) ÷ R × 100   (고가에서 얼마나 내려왔나)
  종가 = 시가 면 종가가 저가 쪽에 가까우면 하락 봉으로
  레벨 25 · 33.3 · 50 · 66.7 · 75 · 100(다 되돌림) - '최대' 는 기준 봉이 끝난 뒤 지금까지 가장 많이 되돌린 %

  실시간 차트: GET /live/retrace → 레벨 선 · 지금 % · 최대 % (웹 '되돌림' 버튼으로 켜고 끔)
  텔레그램 알림: 최대 % 가 alert_levels(기본 50 · 100)를 처음 넘을 때 한 번씩 (기준 봉마다). big_only 면 범위가
      최근 20봉 평균 × min_ratio 이상인 '큰 봉' 만 (매시간 울리지 않게). 중요도 '1시간봉 되돌림'
  과거 통계: data/analysis.db 1분봉으로 하루 한 번 - 레벨마다 '다음 1시간 안 도달' 비율 (모든 봉 · 큰 봉) → retrace_stats.json

설정 data/settings.json "retrace": {enabled(알림), groups, alert_levels, big_only, min_ratio}
텔레그램 /되돌림 (/retrace) - 지금 상태 · 켜기 · 끄기 · 알림 50 100 · 큰봉만 · 모든봉
"""

import asyncio
import html
import json
import os
import statistics
import time
from datetime import datetime, timedelta, timezone

KST = timezone(timedelta(hours=9))
LEVELS = (25.0, 33.3, 50.0, 66.7, 75.0, 100.0)
DEFAULTS = {"enabled": True, "groups": ["nasdaq", "gold"], "alert_levels": [50.0, 100.0], "big_only": True, "min_ratio": 1.0}
LOOP_SEC = 20
AVG_N = 20
STATS_EVERY = 24 * 3600


def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("retrace") or {}
    out = dict(DEFAULTS)
    out["enabled"] = bool(raw.get("enabled", DEFAULTS["enabled"]))
    out["big_only"] = bool(raw.get("big_only", DEFAULTS["big_only"]))
    if isinstance(raw.get("groups"), list) and raw["groups"]:
        out["groups"] = [str(g) for g in raw["groups"]][:6]
    if isinstance(raw.get("alert_levels"), list):
        out["alert_levels"] = sorted({_lv(x) for x in raw["alert_levels"] if _lv(x) is not None})
    try:
        out["min_ratio"] = min(5.0, max(0.1, float(raw.get("min_ratio", DEFAULTS["min_ratio"]))))
    except (TypeError, ValueError):
        pass
    return out


def _lv(x) -> float | None:
    """33 → 33.3, 66 · 67 → 66.7 처럼 가까운 레벨로"""
    try:
        v = float(x)
    except (TypeError, ValueError):
        return None
    best = min(LEVELS, key=lambda L: abs(L - v))
    return best if abs(best - v) <= 1.5 else None


def save_cfg(patch: dict) -> dict:
    from services.settings_service import update_settings
    cur = cfg()
    cur.update({k: v for k, v in (patch or {}).items() if k in DEFAULTS})
    update_settings({"retrace": cur})
    return cfg()


def _data_dir() -> str:
    from db.session import DATA_DIR
    return DATA_DIR


def _f(v: float) -> str:
    return f"{v:,.1f}" if abs(v) >= 1000 else f"{v:,.2f}"


def _lvtxt(lv: float) -> str:
    return f"{lv:g}%"


# ══ 계산 ════════════════════════════════════════════════════════════
def compute(cs: list[dict], now_ts: float, price: float | None = None, min_ratio: float = 1.0) -> dict:
    """cs = 1시간봉 [{t,o,h,l,c}] (진행 중인 봉 포함 가능). 마감한 마지막 봉을 기준으로"""
    closed = [x for x in cs if x["t"] + 3600 <= now_ts and x.get("o") and x.get("c")]
    if not closed:
        raise ValueError("마감한 1시간봉이 없어요")
    b = closed[-1]
    H, L, o, c = b["h"], b["l"], b["o"], b["c"]
    R = H - L
    if R <= 0:
        raise ValueError("기준 봉 범위가 0이에요")
    down = c < o or (c == o and c - L < H - c)
    after = [x for x in cs if x["t"] >= b["t"] + 3600]
    if price is None:
        price = after[-1]["c"] if after and after[-1].get("c") else c
    hi = max([x["h"] for x in after] + [price])
    lo = min([x["l"] for x in after] + [price])
    pct = (lambda p: (p - L) / R * 100) if down else (lambda p: (H - p) / R * 100)
    now_pct = pct(price)
    max_pct = pct(hi) if down else pct(lo)
    beyond = (lo < L) if down else (hi > H)          # 되돌리기 전에 기준 봉 끝을 더 넘어갔나
    prev = [x["h"] - x["l"] for x in closed[-AVG_N - 1:-1]]
    avg = statistics.mean(prev) if prev else R
    levels = [{"pct": lv, "price": round(L + R * lv / 100 if down else H - R * lv / 100, 5), "hit": max_pct >= lv} for lv in LEVELS]
    return {"bar": {"t": b["t"], "o": o, "h": H, "l": L, "c": c}, "dir": "down" if down else "up", "range": R, "avg": avg,
            "ratio": R / avg if avg else 1.0, "big": R >= avg * min_ratio, "price": price, "now_pct": now_pct,
            "max_pct": max_pct, "close_pct": pct(c), "beyond": beyond, "levels": levels, "end_t": b["t"] + 3600}


async def measure(aid: int, group: str, now: datetime | None = None) -> dict:
    from services import grid, zones
    now = now or datetime.now(KST)
    cs = await grid._candles(aid, group, "mt5", "1h", now - timedelta(hours=40), now)
    price = None
    try:
        price, _ = await zones._price(aid, group, now)
    except Exception:
        pass
    r = compute(cs, now.timestamp(), price, cfg()["min_ratio"])
    r["group"] = group
    r["label"] = zones._label(group)
    st = stats_load().get(group) or {}
    r["stats"] = st.get("big" if r["big"] else "all") or {}
    return r


async def _aid() -> int | None:
    from services import oneway
    ids = await oneway._account_ids()
    return ids[0] if ids else None


async def board(groups: list[str] | None = None) -> dict:
    aid = await _aid()
    if aid is None:
        return {"error": "잠금을 켠 계좌가 없어 시세를 못 받아요"}
    out = {}
    for g in groups or cfg()["groups"]:
        try:
            out[g] = await asyncio.wait_for(measure(aid, g), 30)
        except Exception as e:
            out[g] = {"error": str(getattr(e, "detail", e))[:150]}
    return {"groups": out}


def _hm(ts: int) -> str:
    return datetime.fromtimestamp(ts, KST).strftime("%H:%M")


def text_of(r: dict, head: str = "") -> str:
    b = r["bar"]
    arrow = f"{_f(b['h'])} → {_f(b['l'])}" if r["dir"] == "down" else f"{_f(b['l'])} → {_f(b['h'])}"
    lines = [head or f"↩️ <b>{html.escape(r['label'])}</b> 1시간봉 되돌림",
             f"{_hm(b['t'])} 봉 {'하락' if r['dir'] == 'down' else '상승'} {arrow} (범위 {_f(r['range'])} · 평소의 {r['ratio']:.1f}배)",
             f"지금 {_f(r['price'])} · 되돌림 <b>{r['now_pct']:.0f}%</b> (최대 {r['max_pct']:.0f}%)"
             + (" · 되돌리기 전에 봉 끝을 더 넘어감" if r["beyond"] else "")]
    nxt = next((x for x in r["levels"] if not x["hit"]), None)
    hit = [x for x in r["levels"] if x["hit"]]
    if hit:
        lines.append("닿은 레벨: " + " · ".join(_lvtxt(x["pct"]) for x in hit))
    if nxt:
        p = (r.get("stats") or {}).get(str(nxt["pct"]))
        lines.append(f"다음 {_lvtxt(nxt['pct'])} = {_f(nxt['price'])}"
                     + (f" · 과거 {'큰 ' if r['big'] else ''}봉이 1시간 안에 여기까지 온 비율 {p:.0f}%" if p is not None else ""))
    return "\n".join(lines)


# ══ 과거 통계 (data/analysis.db 1분봉) ═══════════════════════════════
def _stats_path() -> str:
    return os.path.join(_data_dir(), "retrace_stats.json")


_stats_cache: dict = {"at": 0.0, "d": {}}


def stats_load() -> dict:
    if time.time() - _stats_cache["at"] < 300:
        return _stats_cache["d"]
    try:
        with open(_stats_path(), encoding="utf-8") as fp:
            d = json.load(fp)
    except (OSError, ValueError):
        d = {}
    _stats_cache.update(at=time.time(), d=d.get("groups") or {})
    return _stats_cache["d"]


def stats_compute() -> dict:
    """레벨마다 '기준 봉이 끝난 뒤 1시간 안에 닿은 비율 %' - 모든 봉 · 큰 봉(최근 20봉 평균 이상)"""
    import bisect
    import sqlite3
    from services import symbols
    from services.analysis import DB_PATH
    con = sqlite3.connect(DB_PATH)
    out = {}
    for (sym,) in con.execute("SELECT symbol FROM bars GROUP BY symbol HAVING COUNT(*) > 20000").fetchall():
        g = (symbols.group_of(sym) or {}).get("key")
        if not g:
            continue
        mins = con.execute("SELECT t, h, l, c FROM bars WHERE symbol=? ORDER BY t", (sym,)).fetchall()
        bars, prev = {}, None
        for t, h, l, c in mins:
            o = prev if prev is not None else c
            prev = c
            k = t - t % 3600
            b = bars.get(k)
            if b is None:
                bars[k] = [o, h, l, c]
            else:
                b[1], b[2], b[3] = max(b[1], h), min(b[2], l), c
        ks = sorted(bars)
        rng = [bars[k][1] - bars[k][2] for k in ks]
        ts = [m[0] for m in mins]
        cnt = {"all": [0, {lv: 0 for lv in LEVELS}], "big": [0, {lv: 0 for lv in LEVELS}]}
        for i, k in enumerate(ks):
            o, H, L, c = bars[k]
            R = H - L
            if R <= 0:
                continue
            j, e = bisect.bisect_left(ts, k + 3600), bisect.bisect_left(ts, k + 7200)
            seg = mins[j:e]
            if not seg or seg[0][0] - (k + 3600) > 600:
                continue
            down = c < o or (c == o and c - L < H - c)
            mx = max((x[1] - L) / R * 100 for x in seg) if down else max((H - x[2]) / R * 100 for x in seg)
            kinds = ["all"] + (["big"] if i >= AVG_N and R >= statistics.mean(rng[i - AVG_N:i]) else [])
            for kind in kinds:
                cnt[kind][0] += 1
                for lv in LEVELS:
                    if mx >= lv:
                        cnt[kind][1][lv] += 1
        out[g] = {kind: {str(lv): round(n_lv / n * 100, 1) for lv, n_lv in d.items()} for kind, (n, d) in cnt.items() if n}
        out[g]["n"] = {kind: n for kind, (n, _) in cnt.items()}
    con.close()
    return {"at": time.time(), "groups": out}


def stats_write() -> None:
    d = stats_compute()
    tmp = _stats_path() + ".tmp"
    with open(tmp, "w", encoding="utf-8") as fp:
        json.dump(d, fp, ensure_ascii=False)
    os.replace(tmp, _stats_path())
    _stats_cache["at"] = 0.0


# ══ 알림 ════════════════════════════════════════════════════════════
_sent: dict[str, set] = {}          # "group|기준봉 t" → 이미 알린 레벨
_started = False                    # 서버를 켠 뒤 첫 확인 - 그때 이미 닿아 있던 레벨은 알리지 않음


def _tg(text: str) -> None:
    import requests
    from services import alert_level
    from services.settings_service import telegram_cfg
    c = telegram_cfg()
    if not (c["bot_token"] and c["chat_id"]):
        return
    lv, text = alert_level.decorate_html("retrace", text)
    if lv == "off":                                  # 🚫 끔 (/중요도)
        return
    try:
        requests.post(f"https://api.telegram.org/bot{c['bot_token']}/sendMessage",
                      json={"chat_id": __import__("services.rooms", fromlist=["to"]).to("retrace", c["chat_id"]), "text": text, "parse_mode": "HTML", "disable_web_page_preview": True,
                            **({"disable_notification": True} if lv == "quiet" else {})}, timeout=10)
    except Exception as e:
        print(f"[retrace] 텔레그램 실패: {e}")


async def check_once() -> None:
    global _started
    c = cfg()
    if not c["enabled"] or not c["alert_levels"]:
        return
    aid = await _aid()
    if aid is None:
        return
    for g in c["groups"]:
        try:
            r = await asyncio.wait_for(measure(aid, g), 30)
        except Exception as e:
            print(f"[retrace] {g} 실패: {getattr(e, 'detail', e)}")
            continue
        key = f"{g}|{r['bar']['t']}"
        if key not in _sent:
            # 새 기준 봉: 그 봉 종가가 이미 넘어 있는 레벨은 봉 안에서 되돌린 것 (꼬리) - 그 뒤 새로 닿는 레벨만 알림
            # 서버를 켠 직후 첫 확인이면 이미 닿아 있던 레벨도 알리지 않고 기억만
            _sent[key] = {lv for lv in c["alert_levels"] if r["close_pct"] >= lv or (not _started and r["max_pct"] >= lv)}
        done = _sent[key]
        new = [lv for lv in c["alert_levels"] if r["max_pct"] >= lv and lv not in done]
        done.update(new)
        if not new or (c["big_only"] and not r["big"]):
            continue
        top = max(new)
        try:                                         # 🦀 Rust 서버가 이 알림을 맡고 있으면 계산(기억)만 하고 안 보냄 - 두 번 안 가게
            from services import rust_server
            if await rust_server.handles("retrace"):
                continue
        except Exception:
            pass
        head = (f"↩️ <b>{html.escape(r['label'])}</b> 1시간봉 " + ("<b>다 되돌림 (100%)</b>" if top >= 100 else f"되돌림 <b>{_lvtxt(top)}</b> 도달"))
        await asyncio.to_thread(_tg, text_of(r, head) + "\n<i>/되돌림</i>")
        print(f"[retrace] {g} {_hm(r['bar']['t'])} 봉 {_lvtxt(top)} 알림")
    _started = True
    for k in [k for k in _sent if int(k.split("|")[1]) < time.time() - 6 * 3600]:
        del _sent[k]


async def loop() -> None:
    await asyncio.sleep(60)
    last_stats = 0.0
    try:
        with open(_stats_path(), encoding="utf-8") as fp:
            last_stats = float(json.load(fp).get("at") or 0)
    except (OSError, ValueError):
        pass
    while True:
        try:
            await check_once()
        except Exception as e:
            print(f"[retrace] 확인 실패: {e}")
        if time.time() - last_stats > STATS_EVERY:
            last_stats = time.time()
            try:                       # 따로 도는 프로그램으로 · 낮은 우선순위 (서버 응답이 느려지지 않게 - services.regime 과 같은 방식)
                import sys
                from services.settings_service import BASE_DIR
                t0 = time.time()
                p = await asyncio.create_subprocess_exec(sys.executable, "-m", "services.retrace", cwd=BASE_DIR,
                                                         **({"creationflags": 0x00004000} if os.name == "nt" else {}))
                rc = await p.wait()
                print(f"[retrace] 과거 통계 다시 구함 (끝 코드 {rc} · {time.time() - t0:.0f}초)")
            except Exception as e:
                print(f"[retrace] 통계 실패: {e}")
        await asyncio.sleep(LOOP_SEC)


# ══ 텔레그램 /되돌림 ════════════════════════════════════════════════
HELP = ("<i>/되돌림 - 지금 상태 (방금 끝난 1시간봉을 얼마나 되돌렸나)\n/되돌림 켜기 · 끄기 - 알림\n"
        "/되돌림 알림 50 100 - 알릴 레벨 (25 33 50 66 75 100)\n/되돌림 큰봉만 · 모든봉 - 평소보다 큰 봉만 알릴지</i>")


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    w = (arg or "").split()
    head = ""
    if w and w[0] in ("켜기", "on"):
        save_cfg({"enabled": True})
        head = "✅ 알림을 켰어요\n"
    elif w and w[0] in ("끄기", "off"):
        save_cfg({"enabled": False})
        head = "🔕 알림을 껐어요 (/되돌림 으로 상태는 볼 수 있어요)\n"
    elif w and w[0] in ("알림", "레벨", "levels"):
        lv = sorted({_lv(x.rstrip("%")) for x in w[1:] if _lv(x.rstrip("%")) is not None})
        if lv:
            save_cfg({"alert_levels": lv})
            head = "✅ 알릴 레벨: " + " · ".join(_lvtxt(x) for x in lv) + "\n"
        else:
            head = "레벨을 못 읽었어요 (예: /되돌림 알림 50 100)\n"
    elif w and w[0] in ("큰봉만", "big"):
        save_cfg({"big_only": True})
        head = "✅ 평소보다 큰 봉(최근 20봉 평균 이상)만 알려요\n"
    elif w and w[0] in ("모든봉", "all"):
        save_cfg({"big_only": False})
        head = "✅ 모든 1시간봉을 알려요\n"
    c = cfg()
    status = (f"⏰ 알림 <b>{'켜짐' if c['enabled'] else '꺼짐'}</b> · 레벨 {' · '.join(_lvtxt(x) for x in c['alert_levels']) or '없음'} · "
              f"{'큰 봉만' if c['big_only'] else '모든 봉'} · {', '.join(c['groups'])}")
    res = await board(c["groups"])
    if res.get("error"):
        await live._send(client, token, cid, head + html.escape(res["error"]) + "\n" + status)
        return
    parts = []
    for g, r in res["groups"].items():
        parts.append(f"{html.escape(g)}: {html.escape(r['error'])}" if r.get("error") else text_of(r))
    await live._send(client, token, cid, head + "\n\n".join(parts) + "\n\n" + status + "\n" + HELP)


if __name__ == "__main__":
    stats_write()
