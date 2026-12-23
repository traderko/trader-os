"""원웨이 장 알림 - 장 시작 뒤 되돌림 없이 한 방향으로 N KTR 이상 가면 텔레그램(푸시)으로 알림

── 재는 법 ──────────────────────────────────────────────────────────
  KTR      : 지금 장(아시아·유로·미장)의 KTR (services/grid.py 와 같은 계산)
             2분 · 5분 · 10분 · 1시간 · 2시간 KTR 을 각각 따로 봄 (시간봉마다 단계·되돌림 허용이 따로)
  한 방향 다리 : 장 시작부터 2분봉 고가·저가로
               상승 다리 = 기준 저점 → 그 뒤 최고점. 최고점에서 '되돌림 허용(그 시간봉 KTR 배수)'보다 더 내려오면
                          그 자리에서 새 다리를 시작 (그 전까지 간 거리는 버림)
               하락 다리 = 반대
             그래서 '올랐다 내렸다 하며 폭만 큰 장'은 안 잡히고, 한쪽으로 쭉 간 것만 잡힘
  알림     : 시간봉마다 다리 길이가 단계를 넘을 때 한 번씩. 같은 순간 여러 시간봉이 넘으면 한 메시지로 묶음
             주 단계 이상 갔던 다리가 되돌림 허용을 넘게 꺾이면 '멈춤' 알림 한 번
             그 방향과 반대인 포지션(원웨이 상승인데 매도 보유)이 있으면 ⚠️ 로 같이 알려줌
  장마다 새로 셈 (장이 바뀌면 그 장의 KTR로 처음부터). 1시간·2시간 KTR은 장 시작 뒤 그 봉이 끝나야 셈
  평소 KTR : 지난 20거래일 같은 장 · 같은 시간봉 시작 봉 KTR 의 평균 (장마다 한 번, 뒤에서 계산)
             오늘 KTR ÷ 평소 KTR = 시작 크기 (0.7 미만 작은 시작 · 1.3 넘으면 큰 시작)
             움직임 ÷ 평소 KTR 도 같이 보여 줌 - 봉 하나로 잰 오늘 KTR 이 지표 봉 등으로 너무 크거나 작게 잡혔는지 확인용
             (알림 기준은 그대로 오늘 KTR)

  부담: KTR은 장마다 시간봉별로 한 번만 구하고(캐시), 1분마다 종목당 2분봉 한 번만 받아 모든 시간봉을 같이 계산.
        텔레그램 버튼 처리와는 따로 도는 작업이라 버튼이 느려지지 않음

── 설정 ─ data/settings.json "oneway" (텔레그램 /원웨이 에서 바꿈) ──
  enabled · groups(["gold","nasdaq"]) · tfs: {시간봉: {on, levels, main, retrace}}
시세는 MT5 (잠금을 켠 계좌 중 워커가 켜진 첫 계좌). 상태는 data/oneway.json (재시작해도 같은 알림을 또 보내지 않게)

🦀 Rust 서버가 맡고 있으면 (/rs/health jobs 에 "oneway" · rust/server/src/ow.rs) 1분 확인 · 알림 · 상태 파일 · 실시간 현황 줄은 Rust 가
   (알림 차트 그림만 여기 chart_png 로 - api/internal_router.py /internal/push) · /원웨이 명령 · 지난 날짜는 그대로 Python
"""
from __future__ import annotations

from services.tg_text import cut as _tg_cut   # 텔레그램 4096자 - 서식 태그 안 깨지게 자르기
import asyncio
import html
import json
import os
import time
from datetime import datetime, timedelta

from services import grid, symbols

KST = grid.KST
LOOP_SEC = 60
PATH_TF = "2m"
TFS = ["2m", "5m", "10m", "1h", "2h"]
TF_KR = {"2m": "2분", "5m": "5분", "10m": "10분", "1h": "1시간", "2h": "2시간"}
_MIN = {"on": True, "levels": [3, 5, 7], "main": 5, "retrace": 2.0}
_HOUR = {"on": True, "levels": [3, 4], "main": 3, "retrace": 1.0}
DEFAULTS = {"enabled": True, "groups": ["gold", "nasdaq"],
            "tfs": {"2m": dict(_MIN, on=False), "5m": dict(_MIN), "10m": dict(_MIN), "1h": dict(_HOUR), "2h": dict(_HOUR)}}


# ── 설정 ──
def _tf_cfg(base: dict, raw) -> dict:
    t = dict(base)
    if isinstance(raw, dict):
        t.update({k: raw[k] for k in base if k in raw})
    try:
        t["levels"] = sorted({float(x) for x in t["levels"] if float(x) > 0})[:5] or base["levels"]
        t["retrace"] = max(0.3, float(t["retrace"]))
        t["main"] = float(t["main"])
        t["on"] = bool(t["on"])
    except (TypeError, ValueError):
        t = dict(base)
    return t


def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("oneway") or {}
    c = {"enabled": bool(raw.get("enabled", True)), "chart": bool(raw.get("chart", True)),
         "groups": [g for g in (raw.get("groups") or DEFAULTS["groups"]) if symbols.group_by_key(g)] or DEFAULTS["groups"],
         "tfs": {tf: _tf_cfg(DEFAULTS["tfs"][tf], (raw.get("tfs") or {}).get(tf)) for tf in TFS}}
    return c


def save_cfg(patch: dict, tf: str | None = None) -> dict:
    from services.settings_service import get_settings, update_settings
    cur = dict(get_settings().get("oneway") or {})
    if tf:
        tfs = dict(cur.get("tfs") or {})
        tfs[tf] = dict(tfs.get(tf) or {}, **patch)
        cur["tfs"] = tfs
    else:
        cur.update(patch)
    update_settings({"oneway": cur})
    return cfg()


# ── 상태 (보낸 알림) ──
def _state_path() -> str:
    from services.settings_service import DATA_DIR
    return os.path.join(DATA_DIR, "oneway.json")


_state: dict | None = None


def _load() -> dict:
    global _state
    if _state is None:
        try:
            with open(_state_path(), encoding="utf-8") as f:
                _state = json.load(f)
        except (OSError, ValueError):
            _state = {}
    return _state


def rust() -> bool:
    """🦀 Rust 서버가 원웨이 알림을 맡고 있나 (rust_server._refresh 가 채움)"""
    try:
        from services import rust_server
        return rust_server.available() and "oneway" in (rust_server._jobs.get("jobs") or []) and time.time() - rust_server._jobs["at"] < 120
    except Exception:
        return False


def _save() -> None:
    if rust():                                   # Rust 가 맡은 동안은 Rust 만 씀
        return
    try:
        # 오래된 장 기록은 정리 (3일)
        cut = time.time() - 3 * 86400
        for k in [k for k, v in _state.items() if v.get("at", 0) < cut]:
            _state.pop(k, None)
        tmp = _state_path() + ".tmp"
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(_state, f, ensure_ascii=False)
        os.replace(tmp, _state_path())
    except OSError as e:
        print(f"[oneway] 상태 저장 실패: {e}")


# ── 다리 계산 ──
def legs(candles: list[dict], th: float) -> dict:
    """지금 살아 있는 상승·하락 다리 - 🦀 Rust(traderos_rs.legs)가 있으면 Rust 로, 없으면 Python (_legs_py, 같은 계산)"""
    from services import native
    m = native.rs()
    if m is not None and native.checked("oneway.legs", _legs_py, m.legs, _LEGS_SAMPLES):
        return m.legs(candles, th)
    return _legs_py(candles, th)


# Rust · Python 결과 맞춰 보기용 (꺾임 · 새 다리 · 같은 봉 안 되돌림이 다 들어가게)
_LEGS_SAMPLES = [
    ([{"h": h, "l": l, "t": t} for h, l, t in [(101.0, 100.0, 0), (105.0, 102.0, 120), (110.0, 107.0, 240), (109.0, 108.0, 360)]], 3.0),
    ([{"h": h, "l": l, "t": t} for h, l, t in [(101.0, 100.0, 0), (110.0, 104.0, 120), (106.0, 105.0, 240), (103.0, 99.0, 360)]], 3.0),
    ([{"h": 4000.0 + (i * 7) % 13, "l": 3990.0 + (i * 5) % 11, "t": i * 120} for i in range(300)], 6.5),
    ([], 3.0),
]


def _legs_py(candles: list[dict], th: float) -> dict:
    """2분봉(시간순) → 지금 살아 있는 상승·하락 다리.
    th: 되돌림 허용 (가격). 다리 끝에서 th 넘게 되돌리면 그 자리에서 새 다리 시작.
    반환 {"up": {...}, "down": {...}} - start(시작가) · end(끝 가격) · len · pull(지금까지 되돌림) · t0 · t1"""
    up = down = None
    for c in candles:
        h, l, t = c["h"], c["l"], c["t"]
        if up is None:
            up = {"start": l, "end": l, "pull": 0.0, "t0": t, "t1": t}
            down = {"start": h, "end": h, "pull": 0.0, "t0": t, "t1": t}
        # 상승 다리
        if l < up["start"]:                                    # 시작보다 더 내려가면 시작점을 내림
            up.update(start=l, end=l, pull=0.0, t0=t, t1=t)
        else:
            if h > up["end"]:
                up.update(end=h, t1=t, pull=0.0)
            up["pull"] = max(up["pull"], up["end"] - l)
            if up["pull"] > th:                                # 꺾임 → 되돌린 저점에서 새로
                up.update(start=l, end=l, pull=0.0, t0=t, t1=t)
        # 하락 다리
        if h > down["start"]:
            down.update(start=h, end=h, pull=0.0, t0=t, t1=t)
        else:
            if l < down["end"]:
                down.update(end=l, t1=t, pull=0.0)
            down["pull"] = max(down["pull"], h - down["end"])
            if down["pull"] > th:
                down.update(start=h, end=h, pull=0.0, t0=t, t1=t)
    out = {}
    for k, d in (("up", up), ("down", down)):
        if d:
            out[k] = dict(d, len=abs(d["end"] - d["start"]))
    return out


# ── 시세 ──
_ktr_cache: dict = {}


async def _account_ids() -> list[int]:
    from sqlalchemy import select
    from db.models.account import Account
    from db.session import AsyncSessionLocal
    async with AsyncSessionLocal() as db:
        return list((await db.execute(select(Account.id).where(Account.lock_enabled == True).order_by(Account.id))).scalars().all())


async def _ktrs(aid: int, group: str, sid: str, opened: datetime, now: datetime) -> dict:
    """{tf: ktr} - 장 시작 봉이 다 만들어진 시간봉만. 장마다 시간봉별로 한 번 구해 둠"""
    out = {}
    for tf in TFS:
        key = (group, sid, opened.isoformat(), tf)
        if key in _ktr_cache:
            out[tf] = _ktr_cache[key]
            continue
        if now < opened + timedelta(minutes=grid.TIMEFRAMES[tf][1]):
            continue                                  # KTR 봉이 아직 안 끝남
        try:
            start, end = grid._window([opened], tf, now)
            candles = await grid._candles(aid, group, "mt5", tf, start, end)
            k = grid._ktr_from(candles, sid, opened, tf, "mt5")["ktr"]
        except grid.GridError:
            continue
        if k > 0:
            _ktr_cache[key] = out[tf] = k
    old = (now - timedelta(days=2)).isoformat()
    for k in [k for k in _ktr_cache if k[2] < old]:
        _ktr_cache.pop(k, None)
    return out


# ── 평소 KTR (지난 20거래일 같은 장 시작 봉 평균) ──
AVG_DAYS = 20
_avg_cache: dict = {}            # (group, sid, opened, tf) → {"avg", "n"}
_avg_busy: set = set()


def _past_opens(sid: str, opened: datetime, n: int) -> list[datetime]:
    out, t = [], opened - timedelta(minutes=1)
    for _ in range(n * 2):
        if len(out) >= n:
            break
        try:
            o = grid.session_open(sid, t)
        except grid.GridError:
            break
        out.append(o)
        t = o - timedelta(minutes=1)
    return out


async def _avg_compute(aid: int, group: str, sid: str, opened: datetime) -> None:
    key0 = (group, sid, opened.isoformat())
    try:
        opens = _past_opens(sid, opened, AVG_DAYS)
        sem = asyncio.Semaphore(4)
        for tf in TFS:
            span = timedelta(minutes=grid.TIMEFRAMES[tf][1])

            async def one(o):
                async with sem:
                    try:
                        cs = await grid._candles(aid, group, "mt5", tf, o - span * 3, o + span * 2)
                        return grid._ktr_from(cs, sid, o, tf, "mt5")["ktr"]
                    except Exception:
                        return None             # 그날 봉이 없음 (휴장 · 월요일 아시아장 직전 봉 없음 등)
            vals = [v for v in await asyncio.gather(*(one(o) for o in opens)) if v and v > 0]
            if len(vals) >= 5:
                _avg_cache[key0 + (tf,)] = {"avg": sum(vals) / len(vals), "n": len(vals)}
    finally:
        _avg_busy.discard(key0)
    old = (opened - timedelta(days=2)).isoformat()
    for k in [k for k in _avg_cache if k[2] < old]:
        _avg_cache.pop(k, None)


def _avg_for(aid: int, group: str, sid: str, opened: datetime) -> dict:
    """{tf: avg} - 없으면 뒤에서 계산을 시작하고 빈 dict (다음 확인부터 나옴)"""
    key0 = (group, sid, opened.isoformat())
    out = {tf: v["avg"] for tf in TFS if (v := _avg_cache.get(key0 + (tf,)))}
    if not out and key0 not in _avg_busy:
        _avg_busy.add(key0)
        try:
            asyncio.get_running_loop().create_task(_avg_compute(aid, group, sid, opened))
        except RuntimeError:
            _avg_busy.discard(key0)
    return out


def start_word(r: float) -> str:
    return "큰 시작" if r > 1.3 else "작은 시작" if r < 0.7 else "보통"


def _avg_note(k_today: float, k_avg: float, main: float) -> str:
    """오늘 KTR 기준과 평소 KTR 기준이 원웨이 판정에서 엇갈리면 한 줄"""
    if k_today >= main > k_avg:
        return "오늘 KTR 이 작게 잡혀 크게 나왔을 수 있음 (평소 기준으로는 원웨이 아래)"
    if k_avg >= main > k_today:
        return "오늘 KTR 이 크게 잡힘 (지표 봉 등) - 평소 기준으로는 원웨이"
    return ""


async def measure(aid: int, group: str, now: datetime | None = None, c: dict | None = None) -> dict | None:
    """지금 장의 원웨이 상태 - 시간봉마다 {ktr, legs}. KTR을 하나도 못 구했으면 None"""
    c = c or cfg()
    now = now or datetime.now(KST)
    sid = grid.current_session(now)
    opened = grid.session_open(sid, now)
    ktrs = await _ktrs(aid, group, sid, opened, now)
    if not ktrs:
        return None
    candles = await grid._candles(aid, group, "mt5", PATH_TF, opened, now + timedelta(minutes=2))
    candles = [x for x in candles if x["t"] >= int(opened.timestamp())]
    if not candles:
        return None
    avg = _avg_for(aid, group, sid, opened)
    per = {tf: {"ktr": k, "avg": avg.get(tf), "legs": legs(candles, c["tfs"][tf]["retrace"] * k)} for tf, k in ktrs.items()}
    return {"group": group, "aid": aid, "sid": sid, "session": grid.SESSIONS[sid][0], "opened": opened, "tfs": per,
            "last_t": candles[-1]["t"], "lo": min(x["l"] for x in candles), "hi": max(x["h"] for x in candles)}


# ── 알림 ──
def _p(v: float) -> str:
    return f"{v:,.2f}"


async def _counter_positions(group: str, direction: str) -> str:
    """그 종목에서 원웨이 반대 방향 포지션 요약 ('' 이면 없음)"""
    from services.worker_client import worker_get
    want = 1 if direction == "up" else 0          # 상승이면 매도(1)가 역방향
    n = lots = pnl = 0
    for aid in await _account_ids():
        try:
            rows = await asyncio.wait_for(worker_get(aid, "/positions-all"), 5)
        except Exception:
            continue
        for p in rows:
            g = symbols.group_of(p.get("symbol", ""))
            side = 0 if str(p.get("type")).lower() in ("0", "buy") or str(p.get("type")).lower().startswith("b") else 1
            if g and g.get("key") == group and side == want:   # type 이 0/1 이든 "BUY"/"SELL" 이든
                n += 1
                lots += p.get("volume") or 0
                pnl += (p.get("profit") or 0) + (p.get("swap") or 0)
    if not n:
        return ""
    return f"⚠️ 역방향 {'매도' if want == 1 else '매수'} {n}개 {lots:g}랏 보유 중 ({pnl:+,.2f})"


def _label(group: str) -> str:
    g = symbols.group_by_key(group) or {}
    return f"{g.get('icon', '')} {g.get('label', group)}".strip()


def _grade(x: float, t: dict) -> str:
    return "강한 원웨이" if x >= t["main"] and t["levels"] and x >= max(t["levels"]) and max(t["levels"]) > t["main"] \
        else "원웨이" if x >= t["main"] else "조짐"


def _notify(title: str, body: str, photo: bytes | None = None) -> None:
    try:
        from services.fcm_service import get_fcm_service
        get_fcm_service().send(title, body, '{"type":"oneway"}', photo=photo)
    except Exception as e:
        print(f"[oneway] 알림 실패: {e}")


# ── 알림 차트 (원웨이 · 조짐 메시지에 붙임) ──
CHART_TF = {"2m": "2m", "5m": "5m", "10m": "10m", "1h": "10m", "2h": "10m"}    # 1 · 2시간은 봉이 적어 10분봉으로
CHART_BARS = 120


def chart_png(label: str, tf: str, cs: list[dict], d: str, leg: dict, ktr: float, retrace: float, grade: str) -> bytes | None:
    """다리 시작 ~ 지금 캔들 + 시작선 · 1 · 2 · 3… KTR 계단 · 멈춤선 · 지금 가격 - 글자 크게 (순수 계산 · 실패하면 None)"""
    try:
        import io
        import matplotlib
        matplotlib.use("Agg")
        import matplotlib.pyplot as plt
        from matplotlib.patches import Rectangle
        from services.journal import _font
        _font()
        sec = grid.TIMEFRAMES[tf][1] * 60
        w = [b for b in cs if b.get("o") and b.get("c")]
        i0 = next((k for k, b in enumerate(w) if b["t"] + sec > leg["t0"]), max(0, len(w) - 40))
        w = w[max(0, i0 - 15):][-CHART_BARS:]
        if len(w) < 5 or ktr <= 0:
            return None
        up = d == "up"
        start, end = leg["start"], leg["end"]
        stop = end - retrace * ktr if up else end + retrace * ktr
        y0 = min(min(b["l"] for b in w), stop, start)
        y1 = max(max(b["h"] for b in w), stop, start)
        pad = (y1 - y0) * 0.07
        y0, y1 = y0 - pad, y1 + pad
        n = len(w)
        fig, ax = plt.subplots(figsize=(10, 6.2), dpi=110)
        fig.patch.set_facecolor("#131722")
        ax.set_facecolor("#131722")
        col = "#26A69A" if up else "#F23645"
        kn = int(abs(end - start) / ktr) + 1                   # KTR 계단 (시작에서 끝 너머 1칸까지) - 글자는 6개 안팎으로
        kstep = max(1, -(-kn // 6))
        for k in range(1, min(kn, 30) + 1):
            y = start + k * ktr if up else start - k * ktr
            if not y0 <= y <= y1:
                break
            ax.axhline(y, color="#787B86", linewidth=0.8, linestyle=":", alpha=0.7, zorder=1)
            if k % kstep == 0:
                ax.text(-0.6, y, f"{k} KTR", color="#B2B5BE", fontsize=13, va="bottom", zorder=2)
        ax.axhline(start, color=col, linewidth=1.6, zorder=2)
        ax.text(-0.6, start, f"시작 {_p(start)}", color=col, fontsize=15, fontweight="bold", va="top" if up else "bottom", zorder=6)
        ax.axhline(stop, color="#FFB74D", linewidth=1.8, linestyle="--", zorder=2)
        ax.text(n * 0.4, stop, f"여기 오면 멈춤 {_p(stop)}", color="#FFB74D", fontsize=15, fontweight="bold",
                va="top" if up else "bottom", zorder=6)
        idx = {b["t"]: j for j, b in enumerate(w)}
        j0 = next((j for j, b in enumerate(w) if b["t"] + sec > leg["t0"]), None)
        j1 = next((j for j, b in enumerate(w) if b["t"] + sec > leg["t1"]), None)
        if j0 is not None and j1 is not None and j1 >= j0:
            ax.annotate("", xy=(j1, end), xytext=(j0, start), zorder=2,
                        arrowprops=dict(arrowstyle="-|>", color=col, lw=2.0, alpha=0.45, mutation_scale=26))
        for j, b in enumerate(w):
            c = "#26A69A" if b["c"] >= b["o"] else "#F23645"
            ax.vlines(j, b["l"], b["h"], color=c, linewidth=1.1, zorder=3)
            ax.add_patch(Rectangle((j - 0.35, min(b["o"], b["c"])), 0.7, max(abs(b["c"] - b["o"]), ktr * 0.01),
                                   fc=c, ec=c, lw=0.4, zorder=4))
        price = w[-1]["c"]
        ax.axhline(price, color="#FFFFFF", linewidth=0.9, linestyle=":", alpha=0.8, zorder=5)
        ax.text(n + 1.6, price, f"지금 {_p(price)} ", color="#FFFFFF", fontsize=15, ha="right",
                va="bottom" if up else "top", fontweight="bold", zorder=6)
        ax.set_ylim(y0, y1)
        ax.set_xlim(-1, n + 2)
        step = max(1, n // 6)
        ax.set_xticks(range(0, n, step))
        ax.set_xticklabels([datetime.fromtimestamp(w[j]["t"], KST).strftime("%H:%M") for j in range(0, n, step)], color="#B2B5BE", fontsize=13)
        ax.yaxis.tick_right()
        ax.tick_params(axis="y", colors="#B2B5BE", labelsize=14)
        for sp in ax.spines.values():
            sp.set_color("#2A2E39")
        ax.grid(color="#2A2E39", linewidth=0.6)
        lb = "".join(ch for ch in label if not (0x2600 <= ord(ch) < 0x2800 or ord(ch) >= 0x1F000 or ord(ch) == 0xFE0F)).strip()
        ax.set_title(f"{lb} {'상승' if up else '하락'} {grade} · {TF_KR.get(tf, tf)}봉 · {(end - start) / ktr if up else (start - end) / ktr:.1f} KTR",
                     color="#E6E8EE", fontsize=20, fontweight="bold", loc="left")
        fig.tight_layout()
        buf = io.BytesIO()
        fig.savefig(buf, format="png", facecolor=fig.get_facecolor())
        plt.close(fig)
        return buf.getvalue()
    except Exception as e:
        print(f"[oneway] 차트 그림 실패: {e}")
        return None


async def _chart(m: dict, tf: str, d: str, leg: dict, ktr: float, retrace: float, grade: str, now: datetime) -> bytes | None:
    ctf = CHART_TF.get(tf, "5m")
    sec = grid.TIMEFRAMES[ctf][1] * 60
    t0 = datetime.fromtimestamp(min(leg["t0"], m["opened"].timestamp()) - 20 * sec, KST)
    try:
        cs = await asyncio.wait_for(grid._candles(m["aid"], m["group"], "mt5", ctf, t0, now + timedelta(minutes=2)), 20)
    except Exception:
        return None
    return await asyncio.to_thread(chart_png, _label(m["group"]), ctf, cs, d, leg, ktr, retrace, grade)


def _all_line(m: dict, d: str) -> str:
    """방향 d 의 다리를 시간봉마다 KTR 배수로 한 줄"""
    out = []
    for tf in TFS:
        x = m["tfs"].get(tf)
        if x and x["legs"].get(d):
            out.append(f"{TF_KR[tf]} {x['legs'][d]['len'] / x['ktr']:.1f}")
    return " · ".join(out) + " KTR"


# 지금 살아 있는 원웨이(조짐 이상) - 텔레그램 실시간 현황 메시지 맨 위에 계속 보여 줌 (알림이 다른 알림에 묻혀도 보이게)
ACTIVE: dict[str, dict] = {}


def live_lines(positions: list[dict] | None = None) -> list[str]:
    """실시간 현황에 넣을 줄. positions: 모든 계좌의 /positions-all (역방향 보유 표시용)"""
    out = []
    if rust():
        return out
    for group, a in list(ACTIVE.items()):
        if time.time() - a["at"] > 5 * 60:                    # 5분 넘게 갱신이 없으면 (워커 끊김 등) 안 보임
            continue
        for d in ("up", "down"):
            hs = a["dirs"].get(d)
            if not hs:
                continue
            grade = "원웨이" if any(h[2] <= h[1] for h in hs) else "조짐"
            arrow, word = ("▲", "상승") if d == "up" else ("▼", "하락")
            name = symbols.display_name(group)        # 실시간 현황은 종목명 · 이모지 없이 (경고 ⚠️ 만)
            line = (f"{arrow} {html.escape(name)} <b>{word} {grade}</b> · "
                    + " · ".join(f"{TF_KR[h[0]]} {h[1]:.1f}" for h in hs) + f" KTR · {a['session']}")
            # 시작점 → 끝 · 멈춤선 (가장 큰 시간봉 기준 - 되돌림 허용이 넓어 멈춤선이 가장 멀고 의미가 큼)
            big = max(hs, key=lambda h: TFS.index(h[0]))
            leg = big[3]
            t0 = datetime.fromtimestamp(leg["t0"], KST)
            line += (f"\n   {_p(leg['start'])} ({t0:%H:%M}) → {_p(leg['end'])} · "
                     f"{_p(leg['stop'])} {'아래면' if d == 'up' else '위면'} 멈춤")
            if leg.get("avg"):            # 평소 KTR 기준 배수 · 시작 크기
                ks = [(h[0], h[3]["len"] / h[3]["avg"]) for h in hs if h[3].get("avg")]
                r = leg["ktr"] / leg["avg"]
                line += (f"\n   평소 기준 " + " · ".join(f"{TF_KR[tf]} {k:.1f}" for tf, k in ks)
                         + f" KTR · 시작 {r:.1f}배 ({start_word(r)})")
                note = _avg_note(big[1], leg["len"] / leg["avg"], big[2])
                if note:
                    line += f"\n   <i>{note}</i>"
            if positions:
                want = 1 if d == "up" else 0
                ps = [p for p in positions if (symbols.group_of(p.get("symbol", "")) or {}).get("key") == group
                      and (0 if str(p.get("type")).lower() in ("0", "buy") or str(p.get("type")).lower().startswith("b") else 1) == want]
                if ps:
                    pnl = sum((p.get("profit") or 0) + (p.get("swap") or 0) for p in ps)
                    line += (f"\n      ⚠️ <b>역방향 {'매도' if want else '매수'} {len(ps)}개 "
                             f"{sum(p.get('volume') or 0 for p in ps):g}랏</b> ({pnl:+,.2f})")
            out.append(line)
    return out


async def check_once(now: datetime | None = None) -> None:
    c = cfg()
    if not c["enabled"]:
        ACTIVE.clear()
        return
    now = now or datetime.now(KST)
    ids = await _account_ids()
    st = _load()
    changed = False
    for group in c["groups"]:
        m = None
        for aid in ids:
            try:
                m = await asyncio.wait_for(measure(aid, group, now, c), 30)
                break
            except Exception:
                continue
        if not m or time.time() - m["last_t"] > 30 * 60:      # 장이 쉬는 중 (주말 등)
            ACTIVE.pop(group, None)
            continue
        dirs = {"up": [], "down": []}                         # 실시간 현황용: 켠 시간봉 중 첫 단계 이상인 다리
        for tf, x in m["tfs"].items():
            t = c["tfs"][tf]
            if not t["on"]:
                continue
            for d, leg in x["legs"].items():
                k = leg["len"] / x["ktr"]
                if t["levels"] and k >= min(t["levels"]):
                    stop = leg["end"] - t["retrace"] * x["ktr"] if d == "up" else leg["end"] + t["retrace"] * x["ktr"]
                    dirs[d].append((tf, k, t["main"], dict(leg, stop=stop, ktr=x["ktr"], avg=x.get("avg"))))
        if dirs["up"] or dirs["down"]:
            ACTIVE[group] = {"at": time.time(), "session": m["session"], "dirs": dirs}
        else:
            ACTIVE.pop(group, None)
        skey = f"{group}|{m['opened'].isoformat()}"
        rec = st.setdefault(skey, {"at": time.time(), "legs": {}})
        hits = {"up": [], "down": []}                         # 이번에 단계를 넘은 시간봉
        live_keys = set()
        for tf, x in m["tfs"].items():
            t = c["tfs"][tf]
            for d, leg in x["legs"].items():
                lkey = f"{tf}|{d}|{leg['t0']}|{leg['start']}"
                live_keys.add(lkey)
                info = rec["legs"].get(lkey)
                k = leg["len"] / x["ktr"]
                if info:
                    info["max"] = max(info.get("max", 0), k)
                    info.update(start=leg["start"], end=leg["end"], t0=leg["t0"], t1=leg.get("t1", leg["t0"]), ktr=x["ktr"])   # 멈춤 알림 차트용
                if not t["on"]:
                    continue
                sent = info.get("lv", 0) if info else 0
                hit = [lv for lv in t["levels"] if k >= lv and lv > sent]
                if hit:
                    rec["legs"][lkey] = dict(info or {}, lv=max(hit), max=k, d=d, tf=tf, main=t["main"],
                                             start=leg["start"], end=leg["end"], t0=leg["t0"], t1=leg.get("t1", leg["t0"]), ktr=x["ktr"])
                    hits[d].append((tf, k, t, leg, x["ktr"]))
                    changed = True
        for d, hs in hits.items():
            if not hs:
                continue
            arrow, word = ("🚀", "상승") if d == "up" else ("🔻", "하락")
            top = max(hs, key=lambda h: (h[1] >= h[2]["main"], TFS.index(h[0])))      # 큰 시간봉 · 주 단계 넘은 것 우선
            title = f"{arrow} {_label(group)} {word} " + " · ".join(f"{TF_KR[tf]} {k:.1f}" for tf, k, *_ in hs) + " KTR"
            title += f" ({_grade(top[1], top[2])})"
            leg, ktr = top[3], top[4]
            body = (f"{m['session']} · {TF_KR[top[0]]} KTR {_p(ktr)}\n"
                    f"{_p(leg['start'])} → {_p(leg['end'])} ({leg['len']:,.2f} 움직임 · 되돌림 {leg['pull'] / ktr:.1f} / 허용 {top[2]['retrace']:g} KTR)\n"
                    f"{_p(leg['end'] - top[2]['retrace'] * ktr if d == 'up' else leg['end'] + top[2]['retrace'] * ktr)} "
                    f"{'아래로' if d == 'up' else '위로'} 오면 멈춤\n"
                    f"전체: {_all_line(m, d)}")
            avg = m["tfs"][top[0]].get("avg")
            if avg:
                r = ktr / avg
                body += (f"\n평소 KTR {_p(avg)} → 오늘 {r:.1f}배 ({start_word(r)}) · 평소 기준 {leg['len'] / avg:.1f} KTR")
                note = _avg_note(top[1], leg["len"] / avg, top[2]["main"])
                if note:
                    body += "\n" + note
            warn = await _counter_positions(group, d)
            if warn:
                body += "\n" + warn
            png = None
            if c.get("chart", True):                          # 차트 그림 같이 (/원웨이 차트 끄기)
                png = await _chart(m, top[0], d, leg, ktr, top[2]["retrace"], _grade(top[1], top[2]), now)
            _notify(title, body, photo=png)
        # 주 단계 이상 갔던 다리가 꺾였으면 멈춤 알림 한 번 (같은 방향은 가장 큰 시간봉 하나만)
        ended = {}
        for lkey, info in rec["legs"].items():
            if lkey not in live_keys and not info.get("ended") and info.get("lv", 0) >= info.get("main", 99):
                info["ended"] = True
                changed = True
                d = info.get("d")
                if d not in ended or TFS.index(info.get("tf", "2m")) > TFS.index(ended[d].get("tf", "2m")):
                    ended[d] = info
        for d, info in ended.items():
            t = c["tfs"].get(info.get("tf"), _MIN)
            png = None
            if c.get("chart", True) and info.get("start") is not None and info.get("ktr"):     # 멈춤도 차트 (다리 · 멈춤선 · 지금 가격)
                lg = {"start": info["start"], "end": info["end"], "t0": info["t0"], "t1": info.get("t1", info["t0"])}
                try:
                    png = await _chart(m, info.get("tf", "10m"), d, lg, info["ktr"], t["retrace"], "멈춤", now)
                except Exception as e:
                    print(f"[oneway] 멈춤 차트 실패: {e}")
            _notify(f"⏸ {_label(group)} 원웨이 {'상승' if d == 'up' else '하락'} 멈춤",
                    f"{m['session']} · {TF_KR.get(info.get('tf'), '')} 최대 {info.get('max', 0):.1f} KTR 간 뒤 {t['retrace']:g} KTR 넘게 되돌림",
                    photo=png)
    if changed:
        _save()


async def loop() -> None:
    await asyncio.sleep(45)
    while True:
        try:
            from services import rust_server
            if not await rust_server.handles("oneway"):     # 🦀 Rust 가 맡으면 쉼
                await check_once()
        except Exception as e:
            print(f"[oneway] 확인 실패: {e}")
        await asyncio.sleep(LOOP_SEC)


# ── 지난 날짜 확인 (/원웨이 11/5) ──
def max_legs(candles: list[dict], th: float) -> dict:
    """legs() 와 같은 규칙으로 걸으면서, 그 구간에서 가장 길었던 상승·하락 다리 (끝난 다리 포함)"""
    best = {"up": None, "down": None}
    up = down = None
    for c in candles:
        h, l, t = c["h"], c["l"], c["t"]
        if up is None:
            up = {"start": l, "end": l, "pull": 0.0, "t0": t, "t1": t}
            down = {"start": h, "end": h, "pull": 0.0, "t0": t, "t1": t}
        if l < up["start"]:
            up.update(start=l, end=l, pull=0.0, t0=t, t1=t)
        else:
            if h > up["end"]:
                up.update(end=h, t1=t, pull=0.0)
                if best["up"] is None or up["end"] - up["start"] > best["up"]["len"]:
                    best["up"] = dict(up, len=up["end"] - up["start"])
            up["pull"] = max(up["pull"], up["end"] - l)
            if up["pull"] > th:
                up.update(start=l, end=l, pull=0.0, t0=t, t1=t)
        if h > down["start"]:
            down.update(start=h, end=h, pull=0.0, t0=t, t1=t)
        else:
            if l < down["end"]:
                down.update(end=l, t1=t, pull=0.0)
                if best["down"] is None or down["start"] - down["end"] > best["down"]["len"]:
                    best["down"] = dict(down, len=down["start"] - down["end"])
            down["pull"] = max(down["pull"], h - down["end"])
            if down["pull"] > th:
                down.update(start=h, end=h, pull=0.0, t0=t, t1=t)
    return {k: v for k, v in best.items() if v}


def parse_day(word: str, now: datetime | None = None):
    """'11/5' '11.5' '1105' '2026-11-05' '어제' '오늘' → date (거래일). 못 읽으면 None"""
    import re
    from datetime import date
    from services.loss_limit import trading_day
    now = now or datetime.now(KST)
    today = date.fromisoformat(trading_day(now))
    w = (word or "").strip().lower()
    if w in ("오늘", "today"):
        return today
    if w in ("어제", "yesterday"):
        d = today - timedelta(days=1)
        while d.weekday() >= 5:
            d -= timedelta(days=1)
        return d
    m = re.fullmatch(r"(\d{4})[-./](\d{1,2})[-./](\d{1,2})", w)
    try:
        if m:
            return date(int(m[1]), int(m[2]), int(m[3]))
        m = re.fullmatch(r"(\d{1,2})[-./](\d{1,2})", w) or re.fullmatch(r"(\d{2})(\d{2})", w)
        if m:
            d = date(today.year, int(m[1]), int(m[2]))
            return d if d <= today else date(today.year - 1, d.month, d.day)
    except ValueError:
        return None
    return None


def _day_sessions(day) -> list[tuple[str, datetime, datetime]]:
    """거래일 day 의 (장 id, 시작, 끝) - 끝 = 다음 장 시작 (미장은 거래일 끝)"""
    from zoneinfo import ZoneInfo
    NY = ZoneInfo("America/New_York")
    end = datetime(day.year, day.month, day.day, 18, 0, tzinfo=NY).astimezone(KST)
    ref = end - timedelta(seconds=1)
    opens = [(sid, grid.session_open(sid, ref)) for sid in ("asia", "euro", "us")]
    out = []
    for i, (sid, o) in enumerate(opens):
        e = opens[i + 1][1] if i + 1 < len(opens) else end
        out.append((sid, o, e))
    return out


async def day_report(day, groups: list[str] | None = None, brief: bool = False) -> str:
    """brief=True: 끝난 장의 판정 줄만 (지금 /원웨이 화면 아래 '오늘 지난 장'용)"""
    c = cfg()
    groups = groups or c["groups"]
    WEEK = "월화수목금토일"
    L = [f"📏 <b>원웨이 확인</b> · {day.month}/{day.day}({WEEK[day.weekday()]}) 거래일",
         "<i>장마다 그 장 KTR로, 되돌림 허용을 넘지 않고 간 가장 긴 다리 · 🔥 = 원웨이 기준 이상</i>"]
    if day.weekday() >= 5:
        return "\n".join(L + ["", "주말이라 장이 없습니다."])
    sess = _day_sessions(day)
    now = datetime.now(KST)
    if sess[0][1] > now:
        return "\n".join(L + ["", "아직 오지 않은 날입니다."])
    ids = await _account_ids()
    if brief:
        L = []
        sess = [x for x in sess if x[2] <= now]          # 끝난 장만
        if not sess:
            return ""
    for group in groups:
        if not brief:
            L.append("")
            L.append(f"<b>{html.escape(_label(group))}</b>")
        aid, err = None, ""
        # KTR: 시간봉마다 봉을 한 번 받아서 세 장 모두 계산
        ktr = {sid: {} for sid, _, _ in sess}
        for tf in TFS:
            got = False
            for a in ([aid] if aid else ids):
                try:
                    start, end = grid._window([o for _, o, _ in sess], tf, now)
                    candles = await asyncio.wait_for(grid._candles(a, group, "mt5", tf, start, end), 30)
                except Exception as e:
                    err = str(getattr(e, "detail", e))[:150]
                    continue
                aid, got = a, True
                for sid, o, _ in sess:
                    try:
                        ktr[sid][tf] = grid._ktr_from(candles, sid, o, tf, "mt5")["ktr"]
                    except grid.GridError:
                        pass
                break
            if not got and not aid:
                break
        if not aid:
            if not brief:
                L.append(html.escape(err or "MT5 연결 안 됨"))
            continue
        try:
            path = await asyncio.wait_for(grid._candles(aid, group, "mt5", PATH_TF, sess[0][1], min(now, sess[-1][2])), 30)
        except Exception as e:
            if not brief:
                L.append(html.escape(str(getattr(e, "detail", e))[:150]))
            continue
        for sid, o, e in sess:
            cs = [x for x in path if int(o.timestamp()) <= x["t"] < int(e.timestamp())]
            name = grid.SESSIONS[sid][0]
            if not cs:
                L.append(f"· {name}: 봉 없음" + (" (아직 안 열림)" if o > now else ""))
                continue
            width = max(x["h"] for x in cs) - min(x["l"] for x in cs)
            rows, hits = [], {"up": [], "down": []}
            for tf in TFS:
                k = ktr[sid].get(tf)
                if not k:
                    continue
                t = c["tfs"][tf]
                best = max_legs(cs, t["retrace"] * k)
                parts = []
                for d in ("up", "down"):
                    b = best.get(d)
                    if not b:
                        continue
                    x = b["len"] / k
                    if x >= t["main"] and t["on"]:             # 판정은 알림을 켠 시간봉만 (꺼진 건 줄에만 표시)
                        hits[d].append(f"{TF_KR[tf]} {x:.1f}")
                    parts.append(f"{'🔥' if x >= t['main'] else ('↗' if d == 'up' else '↘')}{x:.1f}")
                rows.append(f"   {TF_KR[tf]} {_p(k)}: " + "  ".join(parts))
            verdict = []
            for d, word in (("up", "상승"), ("down", "하락")):
                if hits[d]:
                    verdict.append(f"원웨이 {word} ({' · '.join(hits[d])})")
            L.append(f"· <b>{name}</b> {o:%H:%M}~{e:%H:%M} · 폭 {_p(width)} → " + (" / ".join(verdict) if verdict else "원웨이 아님"))
            # 가장 긴 다리 시각 (원웨이였으면)
            for d in ("up", "down"):
                if hits[d]:
                    tf0 = next(tf for tf in reversed(TFS) if ktr[sid].get(tf) and any(h.startswith(TF_KR[tf] + " ") for h in hits[d]))
                    b = max_legs(cs, c["tfs"][tf0]["retrace"] * ktr[sid][tf0])[d]
                    t0 = datetime.fromtimestamp(b["t0"], KST)
                    t1 = datetime.fromtimestamp(b["t1"], KST)
                    L.append(f"   {'↗' if d == 'up' else '↘'} {t0:%H:%M}~{t1:%H:%M} {_p(b['start'])} → {_p(b['end'])}")
            if not brief:
                L += rows
    return _tg_cut("\n".join(L))


def _day_markup(day, groups: list[str] | None) -> dict:
    from services.loss_limit import trading_day
    prev, nxt = day - timedelta(days=1), day + timedelta(days=1)
    while prev.weekday() >= 5:
        prev -= timedelta(days=1)
    while nxt.weekday() >= 5:
        nxt += timedelta(days=1)
    g = ",".join(groups or [])
    row = [{"text": f"◀ {prev.month}/{prev.day}", "callback_data": f"ow:d:{prev.isoformat()}:{g}"[:64]}]
    if nxt.isoformat() <= trading_day(datetime.now(KST)):
        row.append({"text": f"{nxt.month}/{nxt.day} ▶", "callback_data": f"ow:d:{nxt.isoformat()}:{g}"[:64]})
    return {"inline_keyboard": [row]}


# ── 텔레그램 /원웨이 (/oneway) ──
def _status_markup(c: dict) -> dict:
    return {"inline_keyboard": [
        [{"text": ("✅ " if c["tfs"][tf]["on"] else "▫️ ") + TF_KR[tf], "callback_data": f"ow:tf:{tf}"} for tf in TFS],
        [{"text": "🔕 알림 끄기" if c["enabled"] else "🔔 알림 켜기", "callback_data": "ow:on:" + ("0" if c["enabled"] else "1")},
         {"text": "🔄 새로고침", "callback_data": "ow:r"}],
    ]}


async def status_text() -> str:
    c = cfg()
    L = [f"📏 <b>원웨이</b> · 알림 {'켜짐' if c['enabled'] else '꺼짐'} · 되돌림 허용 넘으면 새로 셈"]
    for tf in TFS:
        t = c["tfs"][tf]
        L.append(f"{'✅' if t['on'] else '▫️'} {TF_KR[tf]}: 단계 {' · '.join(f'{x:g}' for x in t['levels'])} (원웨이 {t['main']:g}) · 되돌림 {t['retrace']:g}")
    ids = await _account_ids()
    for group in c["groups"]:
        m, err = None, ""
        for aid in ids:
            try:
                m = await asyncio.wait_for(measure(aid, group, None, c), 30)
                break
            except Exception as e:
                err = str(getattr(e, "detail", e))[:120]
        L.append("")
        if not m:
            L.append(f"{html.escape(_label(group))}: {html.escape(err) or 'KTR을 아직 못 구함 (장 시작 직후이거나 MT5 연결 안 됨)'}")
            continue
        L.append(f"<b>{html.escape(_label(group))}</b> · {m['session']} · 장 폭 {_p(m['hi'] - m['lo'])}")
        L.append("   <i>숫자 = 오늘 KTR 배수 (괄호 = 평소 KTR 배수) · 평소 = 지난 20거래일 같은 장 시작 봉 평균</i>")
        for tf in TFS:
            x = m["tfs"].get(tf)
            if not x:
                L.append(f"   {TF_KR[tf]}: 장 시작 봉이 아직 안 끝남")
                continue
            t = c["tfs"][tf]
            parts = []
            for d in ("up", "down"):
                leg = x["legs"].get(d)
                if leg:
                    k = leg["len"] / x["ktr"]
                    parts.append(f"{'🔥' if k >= t['main'] else ('↗' if d == 'up' else '↘')}{k:.1f}"
                                 + (f"({leg['len'] / x['avg']:.1f})" if x.get("avg") else ""))
            if x.get("avg"):
                r = x["ktr"] / x["avg"]
                head = f"   {TF_KR[tf]} KTR {_p(x['ktr'])} · 평소 {_p(x['avg'])} {r:.1f}배{' ' + start_word(r) if start_word(r) != '보통' else ''}"
            else:
                head = f"   {TF_KR[tf]} KTR {_p(x['ktr'])} · 평소 계산 중"
            L.append(head + ": " + "  ".join(parts))
        # 오늘 이미 끝난 장도 원웨이였는지 (지금 장만 보면 아침 아시아장 원웨이를 놓쳐 보임)
        try:
            from datetime import date
            from services.loss_limit import trading_day
            done = await asyncio.wait_for(day_report(date.fromisoformat(trading_day(datetime.now(KST))), [group], brief=True), 40)
        except Exception:
            done = ""
        if done:
            L.append("   <i>오늘 지난 장</i>")
            L += ["   " + x for x in done.splitlines()]
    from services import native                         # 다리 계산을 무엇으로 하는지 (🦀 Rust 모듈 · services/native.py)
    used = (native.STATUS.get("uses") or {}).get("oneway.legs")
    L += ["", f"<i>다리 계산: {'🦀 Rust (traderos_rs ' + str(native.STATUS.get('version')) + ')' if used == 'Rust' else (used or 'Python')}</i>"]
    L += ["", "<i>위 버튼: 시간봉별 알림 켜기/끄기\n지난 날: /원웨이 11/5 (또는 어제 · /원웨이 11/5 gold)\n바꾸기: /원웨이 1h 단계 3 4 · /원웨이 1h 원웨이 3 · /원웨이 5m 되돌림 2 · /원웨이 종목 gold nasdaq</i>"]
    return _tg_cut("\n".join(L))


async def cmd(live, client, token, cid: str, arg: str) -> None:
    words = (arg or "").replace(",", " ").split()
    day = parse_day(words[0]) if words else None
    if words and words[0] in ("날짜", "day") and len(words) > 1:
        day, words = parse_day(words[1]), words[1:]
    if day:                                           # /원웨이 11/5 [gold] → 그날 원웨이였는지
        groups = [w for w in words[1:] if symbols.group_by_key(w)] or None
        await live._send(client, token, cid, "⏳ " + f"{day.month}/{day.day} 시세를 불러오는 중…")
        try:
            text = await day_report(day, groups)
        except Exception as e:
            text = f"확인 실패: {html.escape(str(e))[:200]}"
        await live._send(client, token, cid, text, reply_markup=_day_markup(day, groups))
        return
    if words:
        tf = None
        if words[0].lower() in TFS:
            tf, words = words[0].lower(), words[1:]
        k, vals = (words[0], words[1:]) if words else ("", [])
        try:
            if k in ("단계", "levels") and vals and tf:
                save_cfg({"levels": sorted({float(v) for v in vals})}, tf)
            elif k in ("원웨이", "주단계", "main") and vals and tf:
                save_cfg({"main": float(vals[0])}, tf)
            elif k in ("되돌림", "retrace") and vals and tf:
                save_cfg({"retrace": max(0.3, float(vals[0]))}, tf)
            elif k in ("차트", "chart") and not tf:             # /원웨이 차트 끄기 · 켜기
                if vals and vals[0] in ("끄기", "off", "켜기", "on"):
                    save_cfg({"chart": vals[0] in ("켜기", "on")})
                await live._send(client, token, cid, f"🖼 원웨이 알림 차트: <b>{'켜짐' if cfg()['chart'] else '꺼짐'}</b>\n"
                                 "원웨이 · 조짐 알림에 차트(시작선 · KTR 계단 · 멈춤선)를 붙여요.\n<i>/원웨이 차트 끄기 · /원웨이 차트 켜기</i>")
                return
            elif k in ("켜기", "on"):
                save_cfg({"on": True}, tf) if tf else save_cfg({"enabled": True})
            elif k in ("끄기", "off"):
                save_cfg({"on": False}, tf) if tf else save_cfg({"enabled": False})
            elif k in ("종목", "groups") and vals:
                ok = [v for v in vals if symbols.group_by_key(v)]
                if not ok:
                    raise ValueError("종목 key: " + ", ".join(g["key"] for g in symbols.groups()))
                save_cfg({"groups": ok})
            else:
                raise ValueError("예) /원웨이 1h 단계 3 4 · /원웨이 5m 되돌림 2 (시간봉: " + " ".join(TFS) + ")")
        except ValueError as e:
            await live._send(client, token, cid, f"설정을 못 바꿨습니다: {html.escape(str(e))}")
            return
    await live._send(client, token, cid, await status_text(), reply_markup=_status_markup(cfg()))


async def button(live, client, token, cid: str, data: str, message_id) -> str:
    parts = data.split(":")
    ans = ""
    if len(parts) >= 3 and parts[1] == "d":           # 지난 날짜 ◀ ▶
        from datetime import date
        try:
            day = date.fromisoformat(parts[2])
        except ValueError:
            return "잘못된 날짜"
        groups = [g for g in (parts[3].split(",") if len(parts) > 3 else []) if g] or None
        text = await day_report(day, groups)
        kb = _day_markup(day, groups)
        r = await live._call(client, token, "editMessageText", chat_id=cid, message_id=message_id,
                             text=text, parse_mode="HTML", reply_markup=kb) if message_id else {}
        if not (r.get("ok") or "not modified" in str(r.get("description", ""))):
            await live._send(client, token, cid, text, reply_markup=kb)
        return ""
    if len(parts) >= 3 and parts[1] == "tf" and parts[2] in TFS:
        on = not cfg()["tfs"][parts[2]]["on"]
        save_cfg({"on": on}, parts[2])
        ans = f"{TF_KR[parts[2]]} {'켬' if on else '끔'}"
    elif len(parts) >= 3 and parts[1] == "on":
        save_cfg({"enabled": parts[2] == "1"})
        ans = "알림 켬" if parts[2] == "1" else "알림 끔"
    text, kb = await status_text(), _status_markup(cfg())
    r = await live._call(client, token, "editMessageText", chat_id=cid, message_id=message_id,
                         text=text, parse_mode="HTML", reply_markup=kb) if message_id else {}
    if not (r.get("ok") or "not modified" in str(r.get("description", ""))):
        await live._send(client, token, cid, text, reply_markup=kb)
    return ans
