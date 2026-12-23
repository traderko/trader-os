"""오늘 장 예측 (일봉 · 주봉) - 자동 예측 + 내 예측, 장이 끝나면 둘 다 채점해서 누가 더 잘 맞히나 쌓음

── 예측하는 것 (방향보다 '장의 크기 · 모양') ─────────────────────────────
  크기 : 오늘 폭(고가 - 저가)이 평소(지난 20일 평균 폭)보다 큰가 → 큰 장 · 보통 · 작은 장
  모양 : 추세일(|종가 - 시가| ÷ 폭 ≥ 0.6, 한쪽으로 쭉) · 박스일 · 보통
  방향 : 종가 > 시가 (상승) - 과거에 한쪽이 뚜렷할 때만 말함 (보통 '우세 없음')

── 보는 것 (어제까지의 일봉 · 주봉만) ──────────────────────────────────
  어제 폭 ÷ 평소 폭 (좁음 0.7 미만 · 넓음 1.5 이상) · NR7(어제 폭이 7일 중 가장 좁음) · 인사이드 데이(어제가 그제 안)
  어제 추세일이었나 · 종가가 지난주 고가 위 / 저가 아래 / 안 · 이번 주 이미 움직인 폭 ÷ 평소 주 폭 · 20일 이평 위 / 아래 · 요일
  조건마다 과거(MT5 일봉 몇 년치) 확률 → 평소보다 얼마나 다른지 평균 (표본 30개 미만 조건은 뺌)
  검증: 최근 250일을 '그날 전 데이터로만' 예측해 맞힌 비율을 같이 보여 줌 (미리 본 데이터로 맞히는 착시 없이)

── 내 예측 · 채점 ──────────────────────────────────────────────────
  텔레그램 아침 메시지 버튼 · /예측 나스닥 큰 추세 상승 [메모] · 웹 장 성격 칸
  장이 끝나면(다음 날 봉이 생기면) 자동 · 내 예측을 실제와 비교: 크기(큰 · 작은만) · 모양(추세 · 박스만) · 방향(상승 · 하락만)
  '보통' · '모름' 은 채점하지 않음 - /예측 기록 에서 누적 적중률 비교

저장: data/forecast.json {"days": {"YYYY-MM-DD|group": {auto, mine, actual}}, "stats": {group: ...}, "sent": 날짜}
설정: settings "forecast" {enabled(아침 메시지), groups}  (기본 꺼짐 - /예측 켜기)
"""
from __future__ import annotations

import asyncio
import html
import json
import os
import time
from datetime import datetime, timedelta, timezone

KST = timezone(timedelta(hours=9))
HIST = 1500                      # MT5 일봉 몇 개 (약 6년)
MIN_N = 30
TREND = 0.6
SIZE_KR = {"big": "큰 장", "mid": "보통", "small": "작은 장"}
SHAPE_KR = {"trend": "추세일", "mid": "보통", "box": "박스일"}
DIR_KR = {"up": "상승", "down": "하락", "none": "모름"}
WORDS = {"큰": ("size", "big"), "큼": ("size", "big"), "작은": ("size", "small"), "작음": ("size", "small"), "보통": ("size", "mid"),
         "추세": ("shape", "trend"), "박스": ("shape", "box"), "횡보": ("shape", "box"),
         "상승": ("dir", "up"), "하락": ("dir", "down"), "모름": ("dir", "none")}
DEFAULTS = {"enabled": False, "groups": ["nasdaq", "gold"]}
COND_KR = {
    "r1:narrow": "어제 폭이 좁았음 (평소 0.7배 미만)", "r1:wide": "어제 폭이 넓었음 (평소 1.5배 이상)", "r1:norm": "어제 폭 보통",
    "nr7": "어제 NR7 (7일 중 가장 좁음)", "inside": "어제 인사이드 데이", "t1": "어제 추세일",
    "w:above": "어제 종가가 지난주 고가 위", "w:below": "어제 종가가 지난주 저가 아래", "w:in": "어제 종가가 지난주 범위 안",
    "wk:used": "이번 주 이미 평소 주 폭만큼 움직임", "ma:above": "20일 이평 위", "ma:below": "20일 이평 아래",
    "dow:0": "월요일", "dow:1": "화요일", "dow:2": "수요일", "dow:3": "목요일", "dow:4": "금요일",
}


# ── 설정 ──
def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("forecast") or {}
    out = dict(DEFAULTS)
    out["enabled"] = bool(raw.get("enabled", False))
    if isinstance(raw.get("groups"), list):
        out["groups"] = [str(g) for g in raw["groups"]]
    return out


def save_cfg(patch: dict) -> dict:
    from services.settings_service import update_settings
    cur = cfg()
    cur.update({k: v for k, v in (patch or {}).items() if k in DEFAULTS})
    update_settings({"forecast": cur})
    return cfg()


# ── 일봉 계산 (MT5 없이) ──
def day_key(t: int) -> str:
    """MT5 일봉 시각(브로커 자정 = UTC 전날 21~22시) → 그 거래일 날짜"""
    return datetime.fromtimestamp(t + 12 * 3600, timezone.utc).strftime("%Y-%m-%d")


def _rng(b: dict) -> float:
    return b["h"] - b["l"]


def outcome(b: dict, atr: float) -> dict:
    r = _rng(b) or 1e-12
    return {"big": r >= atr, "trend": abs(b["c"] - b["o"]) / r >= TREND, "up": b["c"] > b["o"], "r": r / atr if atr else None,
            "body": abs(b["c"] - b["o"]) / r}


def features(ds: list[dict], i: int) -> tuple[list[str], float] | None:
    """i 번째 날을 예측할 때 쓰는 조건들 (ds[:i] 만 봄) · 평소 폭(ATR20)"""
    if i < 41:
        return None
    rs = [_rng(b) for b in ds[i - 20:i]]
    atr = sum(rs) / 20
    if not atr:
        return None
    p, pp = ds[i - 1], ds[i - 2]
    r1 = _rng(p) / atr
    out = ["r1:narrow" if r1 < 0.7 else "r1:wide" if r1 >= 1.5 else "r1:norm"]
    if _rng(p) <= min(_rng(b) for b in ds[i - 7:i]):
        out.append("nr7")
    if p["h"] <= pp["h"] and p["l"] >= pp["l"]:
        out.append("inside")
    if _rng(p) and abs(p["c"] - p["o"]) / _rng(p) >= TREND:
        out.append("t1")
    # 주봉: 거래일 날짜로 주 (월~금)
    dt = lambda b: datetime.strptime(b["k"], "%Y-%m-%d")
    d_i = dt(ds[i])
    wk = lambda d: (d - timedelta(days=d.weekday())).date()
    this_w = wk(d_i)
    prev = [b for b in ds[max(0, i - 15):i] if wk(dt(b)) < this_w]
    if prev:
        lw = wk(dt(prev[-1]))
        pw = [b for b in prev if wk(dt(b)) == lw]
        hi, lo = max(b["h"] for b in pw), min(b["l"] for b in pw)
        out.append("w:above" if p["c"] > hi else "w:below" if p["c"] < lo else "w:in")
    wtd = [b for b in ds[max(0, i - 6):i] if wk(dt(b)) == this_w]
    weeks: dict = {}
    for b in ds[max(0, i - 45):i]:
        weeks.setdefault(wk(dt(b)), []).append(b)
    wr = [max(x["h"] for x in v) - min(x["l"] for x in v) for k, v in weeks.items() if k < this_w and len(v) >= 4]
    if wtd and wr:
        if max(b["h"] for b in wtd) - min(b["l"] for b in wtd) >= sum(wr) / len(wr):
            out.append("wk:used")
    ma = sum(b["c"] for b in ds[i - 20:i]) / 20
    out.append("ma:above" if p["c"] > ma else "ma:below")
    out.append(f"dow:{d_i.weekday()}")
    return out, atr


def build_stats(ds: list[dict], upto: int | None = None) -> dict:
    """조건별 과거 확률 {base: {n, big, trend, up}, cond: {조건: {...}}} - ds[:upto] 안의 날만"""
    upto = len(ds) if upto is None else upto
    base = {"n": 0, "big": 0, "trend": 0, "up": 0}
    cond: dict = {}
    for i in range(41, upto):
        f = features(ds, i)
        if not f:
            continue
        fs, atr = f
        o = outcome(ds[i], atr)
        for d in [base] + [cond.setdefault(k, {"n": 0, "big": 0, "trend": 0, "up": 0}) for k in fs]:
            d["n"] += 1
            d["big"] += o["big"]
            d["trend"] += o["trend"]
            d["up"] += o["up"]
    return {"base": base, "cond": cond}


def _p(d: dict, k: str) -> float:
    return d[k] / d["n"] if d.get("n") else 0.0


def predict(st: dict, fs: list[str]) -> dict:
    """조건들 → 확률 · 이름. 평소와의 차이를 조건마다 구해 평균 (표본 적은 조건 뺌)"""
    b = st["base"]
    out = {"n_base": b["n"], "conds": []}
    for key in ("big", "trend", "up"):
        bp = _p(b, key)
        lifts = []
        for k in fs:
            c = st["cond"].get(k)
            if c and c["n"] >= MIN_N:
                lifts.append(_p(c, key) - bp)
        out[key] = max(0.0, min(1.0, bp + (sum(lifts) / len(lifts) if lifts else 0.0)))
        out[key + "_base"] = bp
    for k in fs:
        c = st["cond"].get(k)
        if c and c["n"] >= MIN_N:
            out["conds"].append({"k": k, "n": c["n"], "big": round(_p(c, "big") * 100), "trend": round(_p(c, "trend") * 100),
                                 "up": round(_p(c, "up") * 100)})
    gap = 0.08
    out["size"] = "big" if out["big"] >= out["big_base"] + gap else "small" if out["big"] <= out["big_base"] - gap else "mid"
    out["shape"] = "trend" if out["trend"] >= out["trend_base"] + gap else "box" if out["trend"] <= out["trend_base"] - gap else "mid"
    out["dir"] = "up" if out["up"] >= 0.58 else "down" if out["up"] <= 0.42 else "none"
    return out


def backtest(ds: list[dict], days: int = 250) -> dict:
    """최근 days 일을 '그날 전 데이터로 만든 통계'로 예측해서 맞힌 비율 (20일마다 통계 새로)"""
    res = {k: {"n": 0, "ok": 0} for k in ("size", "shape", "dir")}
    st, made = None, -999
    for i in range(max(300, len(ds) - days), len(ds)):
        if i - made >= 20 or st is None:
            st, made = build_stats(ds, i), i
        f = features(ds, i)
        if not f:
            continue
        fs, atr = f
        pr, o = predict(st, fs), outcome(ds[i], atr)
        if pr["size"] != "mid":
            res["size"]["n"] += 1
            res["size"]["ok"] += (pr["size"] == "big") == o["big"]
        if pr["shape"] != "mid":
            res["shape"]["n"] += 1
            res["shape"]["ok"] += (pr["shape"] == "trend") == o["trend"]
        if pr["dir"] != "none":
            res["dir"]["n"] += 1
            res["dir"]["ok"] += (pr["dir"] == "up") == o["up"]
    return res


def score(pred: dict, o: dict) -> dict:
    """예측 하나 채점 - {size, shape, dir: True/False/None(채점 안 함)}"""
    return {"size": None if pred.get("size") in (None, "mid") else (pred["size"] == "big") == o["big"],
            "shape": None if pred.get("shape") in (None, "mid") else (pred["shape"] == "trend") == o["trend"],
            "dir": None if pred.get("dir") in (None, "none") else (pred["dir"] == "up") == o["up"]}


# ── 저장 ──
def _path() -> str:
    from services.settings_service import DATA_DIR
    return os.path.join(DATA_DIR, "forecast.json")


def load() -> dict:
    try:
        with open(_path(), encoding="utf-8") as fp:
            return json.load(fp)
    except (OSError, ValueError):
        return {"days": {}, "stats": {}}


def _save(d: dict) -> None:
    keys = sorted(d.get("days", {}))
    for k in keys[:-1000]:
        d["days"].pop(k, None)
    tmp = _path() + ".tmp"
    with open(tmp, "w", encoding="utf-8") as fp:
        json.dump(d, fp, ensure_ascii=False)
    os.replace(tmp, _path())


# ── MT5 ──
async def _daily(group: str) -> list[dict]:
    from services import regime
    from services.worker_client import worker_get
    aid = await regime._aid()
    if aid is None:
        raise RuntimeError("잠금을 켠 계좌가 없어 시세를 못 받아요")
    now = datetime.now(timezone.utc)
    rows = await asyncio.wait_for(worker_get(aid, "/rates", {
        "symbol": group, "timeframe": "D1", "from_ts": (now - timedelta(days=HIST * 2)).isoformat(),
        "to_ts": (now + timedelta(days=1)).isoformat(), "count": HIST}), 30)
    ds = []
    for r in rows:
        if not r.get("open"):
            continue
        k = day_key(int(r["time"]))
        if datetime.strptime(k, "%Y-%m-%d").weekday() >= 5:
            continue                                  # 주말 짧은 봉 (코인 등) 빼고
        ds.append({"t": int(r["time"]), "k": k, "o": float(r["open"]), "h": float(r["high"]), "l": float(r["low"]),
                   "c": float(r["close"])})
    return sorted(ds, key=lambda b: b["t"])


def _today_index(ds: list[dict]) -> int:
    """오늘(지금 만들어지는 날) 봉 번호 - 아직 없으면 len(ds) (내일 아침 전)"""
    if ds and ds[-1]["t"] + 86400 > time.time():
        return len(ds) - 1
    return len(ds)


async def refresh(group: str, d: dict | None = None) -> dict:
    """그 종목의 일봉을 받아: 통계(하루 한 번) · 오늘 자동 예측 · 끝난 날 채점. d 를 고쳐서 돌려줌"""
    d = d or load()
    ds = await _daily(group)
    if len(ds) < 120:
        raise RuntimeError(f"일봉이 {len(ds)}개뿐이라 예측할 수 없어요")
    gst = d.setdefault("stats", {}).get(group) or {}
    if time.time() - float(gst.get("at") or 0) > 20 * 3600:
        st = await asyncio.to_thread(build_stats, ds, _today_index(ds))
        bt = await asyncio.to_thread(backtest, ds[:_today_index(ds)])
        gst = {"at": time.time(), "st": st, "bt": bt, "from": ds[0]["k"], "days": len(ds)}
        d["stats"][group] = gst
    i = _today_index(ds)
    if i == len(ds):                                   # 오늘 봉이 아직 없음 - 마지막 날 다음 평일
        nk = datetime.strptime(ds[-1]["k"], "%Y-%m-%d") + timedelta(days=1)
        while nk.weekday() >= 5:
            nk += timedelta(days=1)
        ds = ds + [{"t": ds[-1]["t"] + 86400, "k": nk.strftime("%Y-%m-%d"), "o": ds[-1]["c"], "h": ds[-1]["c"],
                    "l": ds[-1]["c"], "c": ds[-1]["c"], "future": True}]
    f = features(ds, i)
    days = d.setdefault("days", {})
    if f:
        key = f"{ds[i]['k']}|{group}"
        row = days.setdefault(key, {})
        if "auto" not in row:
            pr = predict(gst["st"], f[0])
            row["auto"] = {"size": pr["size"], "shape": pr["shape"], "dir": pr["dir"], "p": {k: round(pr[k] * 100) for k in ("big", "trend", "up")},
                           "base": {k: round(pr[k + "_base"] * 100) for k in ("big", "trend", "up")}, "conds": pr["conds"],
                           "atr": f[1], "t": time.time()}
    # 끝난 날 채점 (오늘 전 날들 - 그 날 봉이 끝났으면)
    by = {b["k"]: (j, b) for j, b in enumerate(ds) if not b.get("future")}
    for key, row in days.items():
        k, g = key.split("|", 1)
        if g != group or "actual" in row or k not in by:
            continue
        j, b = by[k]
        if b["t"] + 86400 > time.time():           # 아직 안 끝난 날
            continue
        atr = row.get("auto", {}).get("atr") or (features(ds, j) or (None, None))[1]
        if not atr:
            continue
        o = outcome(b, atr)
        row["actual"] = {**o, "range": round(_rng(b), 2)}
        for who in ("auto", "mine"):
            if row.get(who):
                row[who]["score"] = score(row[who], o)
    return d


def today_key(group: str, d: dict) -> str | None:
    ks = sorted(k for k in d.get("days", {}) if k.endswith("|" + group) and "auto" in d["days"][k])
    return ks[-1] if ks else None


def set_mine(group: str, patch: dict, note: str | None = None, key: str | None = None) -> dict:
    d = load()
    key = key or today_key(group, d)
    if not key:
        raise RuntimeError("오늘 예측이 아직 없어요 - 잠시 뒤 다시 해 보세요")
    row = d["days"].setdefault(key, {})
    if "actual" in row:
        raise RuntimeError("이미 끝난 날이라 바꿀 수 없어요")
    m = row.setdefault("mine", {"size": "mid", "shape": "mid", "dir": "none"})
    for k, v in patch.items():
        if k in ("size", "shape", "dir"):
            m[k] = v
    if note is not None:
        m["note"] = note[:200]
    m["t"] = time.time()
    _save(d)
    return m


def tally(d: dict, group: str | None = None) -> dict:
    """누적 적중 {auto|mine: {size|shape|dir: [맞힘, 채점한 수]}}"""
    out = {w: {k: [0, 0] for k in ("size", "shape", "dir")} for w in ("auto", "mine")}
    for key, row in d.get("days", {}).items():
        if group and not key.endswith("|" + group):
            continue
        for w in ("auto", "mine"):
            sc = (row.get(w) or {}).get("score") or {}
            for k, v in sc.items():
                if v is not None:
                    out[w][k][1] += 1
                    out[w][k][0] += bool(v)
    return out


# ── 화면 · 텔레그램 글 ──
def _glabel(g: str) -> str:
    from services import symbols
    return (symbols.group_by_key(g) or {}).get("label", g)


def _pct(a: list) -> str:
    return f"{round(a[0] / a[1] * 100)}% ({a[0]}/{a[1]})" if a[1] else "-"


def view(d: dict, groups: list[str]) -> dict:
    """웹 · 텔레그램 공용 - {group: {day, auto, mine, actual, bt, tally, from, days}}"""
    out = {}
    for g in groups:
        k = today_key(g, d)
        row = d["days"].get(k, {}) if k else {}
        gst = d.get("stats", {}).get(g) or {}
        out[g] = {"label": _glabel(g), "day": k.split("|")[0] if k else None, "auto": row.get("auto"), "mine": row.get("mine"),
                  "bt": gst.get("bt"), "from": gst.get("from"), "days": gst.get("days"), "tally": tally(d, g)}
    return out


def text(v: dict, buttons: bool = False) -> str:
    L = ["🔮 <b>오늘 장 예측</b> (일봉 · 주봉)"]
    for g, x in v.items():
        a = x.get("auto")
        L.append(f"\n<b>{html.escape(x['label'])}</b> {x.get('day') or ''}")
        if not a:
            L.append("· 아직 예측 없음")
            continue
        L.append(f"🤖 <b>{SIZE_KR[a['size']]} · {SHAPE_KR[a['shape']]} · 방향 {DIR_KR[a['dir']] if a['dir'] != 'none' else '우세 없음'}</b>")
        L.append(f"   큰 장 {a['p']['big']}% (평소 {a['base']['big']}%) · 추세일 {a['p']['trend']}% (평소 {a['base']['trend']}%) · 상승 {a['p']['up']}%")
        for c in a.get("conds", [])[:5]:
            L.append(f"   - {html.escape(COND_KR.get(c['k'], c['k']))}: 큰 장 {c['big']}% · 추세일 {c['trend']}% (n={c['n']})")
        m = x.get("mine")
        if m:
            L.append(f"✍️ 내 예측: <b>{SIZE_KR[m['size']]} · {SHAPE_KR[m['shape']]} · {DIR_KR[m['dir']]}</b>"
                     + (f" - {html.escape(m['note'])}" if m.get("note") else ""))
        bt = x.get("bt") or {}
        if bt:
            L.append(f"📏 최근 250일 자동 예측 적중 (그날 전 데이터로만): 크기 {_pct([bt['size']['ok'], bt['size']['n']])} · "
                     f"모양 {_pct([bt['shape']['ok'], bt['shape']['n']])} · 방향 {_pct([bt['dir']['ok'], bt['dir']['n']])}")
        t = x.get("tally")
        if t and any(t[w][k][1] for w in t for k in t[w]):
            L.append(f"🏁 실제 채점 누적 - 🤖 크기 {_pct(t['auto']['size'])} · 모양 {_pct(t['auto']['shape'])} · 방향 {_pct(t['auto']['dir'])}")
            L.append(f"                 ✍️ 크기 {_pct(t['mine']['size'])} · 모양 {_pct(t['mine']['shape'])} · 방향 {_pct(t['mine']['dir'])}")
    L.append("\n<i>큰 장 = 오늘 폭이 지난 20일 평균 폭 이상 · 추세일 = 몸통이 폭의 60% 이상. 방향은 대개 반반이에요.</i>")
    if buttons:
        L.append("<i>아래 버튼으로 내 예측을 넣으세요 (장 끝나면 같이 채점)</i>")
    return "\n".join(L)


def markup(groups: list[str]) -> dict:
    rows = []
    for g in groups:
        lab = _glabel(g)
        rows.append([{"text": f"{lab} 큰", "callback_data": f"fc:{g}:size:big"}, {"text": "보통", "callback_data": f"fc:{g}:size:mid"},
                     {"text": "작은", "callback_data": f"fc:{g}:size:small"}])
        rows.append([{"text": f"{lab} 추세", "callback_data": f"fc:{g}:shape:trend"}, {"text": "박스", "callback_data": f"fc:{g}:shape:box"},
                     {"text": "▲", "callback_data": f"fc:{g}:dir:up"}, {"text": "▼", "callback_data": f"fc:{g}:dir:down"}])
    return {"inline_keyboard": rows}


# ── 아침 메시지 · 채점 (서버 시작 때 loop) ──
LOOP_SEC = 300


async def check_once() -> None:
    c = cfg()
    d = load()
    for g in c["groups"]:
        try:
            d = await refresh(g, d)
        except Exception as e:
            print(f"[forecast] {g} 실패: {e}")
    _save(d)
    if not c["enabled"]:
        return
    v = view(d, c["groups"])
    day = max((x.get("day") or "" for x in v.values()), default="")
    if day and d.get("sent") != day and all(x.get("auto") for x in v.values()):
        d["sent"] = day
        _save(d)
        await asyncio.to_thread(_tg_send, text(v, True), markup(c["groups"]))
        print(f"[forecast] {day} 아침 예측 보냄")


def _tg_send(t: str, mk: dict) -> None:
    import requests
    from services.settings_service import telegram_cfg
    from services import alert_level
    c = telegram_cfg()
    if not (c["bot_token"] and c["chat_id"]):
        return
    lv, t = alert_level.decorate_html("forecast", t)
    if lv == "off":                                  # 🚫 끔 (/중요도)
        return
    try:
        requests.post(f"https://api.telegram.org/bot{c['bot_token']}/sendMessage",
                      json={"chat_id": __import__("services.rooms", fromlist=["to"]).to("forecast", c["chat_id"]), "text": t, "parse_mode": "HTML", "reply_markup": mk,
                            "disable_web_page_preview": True, **({"disable_notification": True} if lv == "quiet" else {})}, timeout=10)
    except Exception as e:
        print(f"[forecast] 텔레그램 실패: {e}")


async def loop() -> None:
    await asyncio.sleep(90)
    while True:
        try:
            from services import rust_server
            if not await rust_server.handles("forecast"):      # 🦀 Rust 가 하고 있으면 쉼 (rust/server/src/fc.rs)
                await check_once()
        except Exception as e:
            print(f"[forecast] 확인 실패: {e}")
        await asyncio.sleep(LOOP_SEC)


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    from services import regime
    w = (arg or "").split()
    msg = ""
    c = cfg()
    if w and w[0] in ("켜기", "on"):
        save_cfg({"enabled": True})
        msg = "🔔 아침 예측 메시지를 켰어요 (거래일 시작 뒤 한 번)\n\n"
    elif w and w[0] in ("끄기", "off"):
        save_cfg({"enabled": False})
        msg = "🔕 아침 예측 메시지를 껐어요\n\n"
    elif w and w[0] == "기록":
        d = load()
        L = ["🏁 <b>예측 기록</b> (최근 10거래일 · ✅ 맞음 ❌ 틀림 · 보통 · 모름은 채점 안 함)"]
        for key in sorted(d.get("days", {}), reverse=True)[:20]:
            row = d["days"][key]
            k, g = key.split("|", 1)
            act = row.get("actual")
            def mark(p):
                if not p:
                    return "-"
                sc = p.get("score") or {}
                f = lambda kk, kr: f"{kr[p[kk]]}{'' if sc.get(kk) is None else ('✅' if sc[kk] else '❌')}"
                return f"{f('size', SIZE_KR)} {f('shape', SHAPE_KR)} {f('dir', DIR_KR)}"
            L.append(f"\n<b>{k} {html.escape(_glabel(g))}</b>"
                     + (f" 실제: {'큰' if act['big'] else '작은'} 장 · {'추세일' if act['trend'] else '박스일'} · {'상승' if act['up'] else '하락'}"
                        if act else " (진행 중)"))
            L.append(f"🤖 {mark(row.get('auto'))}\n✍️ {mark(row.get('mine'))}")
        for g in c["groups"]:
            t = tally(d, g)
            L.append(f"\n<b>{html.escape(_glabel(g))} 누적</b> 🤖 크기 {_pct(t['auto']['size'])} · 모양 {_pct(t['auto']['shape'])} · 방향 {_pct(t['auto']['dir'])}"
                     f"\n                ✍️ 크기 {_pct(t['mine']['size'])} · 모양 {_pct(t['mine']['shape'])} · 방향 {_pct(t['mine']['dir'])}")
        await live._send(client, token, cid, "\n".join(L))
        return
    elif w:
        g = regime._gkey(w[0])
        patch, note = {}, []
        for x in w[1:] if g else []:
            if x in WORDS and WORDS[x][0] not in patch:
                patch[WORDS[x][0]] = WORDS[x][1]
            else:
                note.append(x)
        if g and patch:
            try:
                d = await refresh(g)
                _save(d)
                set_mine(g, patch, " ".join(note) or None)
                msg = f"✍️ {html.escape(_glabel(g))} 내 예측을 저장했어요\n\n"
            except Exception as e:
                msg = f"⚠️ {html.escape(str(e))}\n\n"
        else:
            msg = "⚠️ 예: /예측 나스닥 큰 추세 상승 [메모]\n\n"
    d = load()
    try:
        for g in c["groups"]:
            d = await refresh(g, d)
        _save(d)
    except Exception as e:
        msg += f"⚠️ {html.escape(str(e))}\n\n"
    v = view(d, c["groups"])
    await live._send(client, token, cid, msg + text(v, True) + "\n\n<i>/예측 나스닥 큰 추세 상승 [메모] · /예측 기록 · /예측 켜기 · 끄기 (아침 메시지)</i>",
                     reply_markup=markup(c["groups"]))


async def button(data: str) -> str:
    """fc:<group>:<size|shape|dir>:<값> - 내 예측 한 칸"""
    p = data.split(":")
    if len(p) != 4 or p[2] not in ("size", "shape", "dir"):
        return "잘못된 버튼"
    try:
        m = set_mine(p[1], {p[2]: p[3]})
    except Exception as e:
        return str(e)[:150]
    return f"✍️ {_glabel(p[1])} 내 예측: {SIZE_KR[m['size']]} · {SHAPE_KR[m['shape']]} · {DIR_KR[m['dir']]}"
