"""상위봉 볼린저 수렴 검증 (텔레그램 /수렴 [일수] · /squeeze)

지킬님 관점: 큰 추세가 나온 뒤 4시간 · 8시간봉 20 볼린저 밴드가 평평해지며 수렴하면,
수렴이 끝난 뒤 '원래 추세 방향'으로 간다 → 그쪽을 우위로 둠.
이걸 MT5 4시간 · 8시간봉 지난 N일(기본 730일)로 확인해 봄.

── 정의 ─────────────────────────────────────────────────────────────
볼린저 = 종가 20, 2 (모표준편차) · 폭 = (상단 - 하단) ÷ 중심선 · ATR = 14봉 단순 평균
수렴 시작 봉 i : 폭이 직전 120봉 폭 중 아래 20% 안 (좁음) + 중심선이 5봉 동안 ATR × 0.5 안에서만 움직임 (평평)
직전 추세   : 중심선[i-5] - 중심선[i-35] 을 ATR 로 나눈 값 · 3 ATR 이상이면 ▲ · -3 이하면 ▼ · 그 사이는 '추세 없음'
수렴 끝     : i 뒤 40봉 안에서 종가가 처음 밴드 밖에서 마감한 봉 (위 = 위로 돌파 · 아래 = 아래로 돌파)
맞힌 비율   : 돌파 방향 = 직전 추세 방향 인 비율 (50% 근처 = 우위 없음)
그 뒤 흐름  : 돌파 봉 종가에서 6봉 뒤까지 돌파 방향으로 몇 ATR 갔나 (추세 방향 돌파 vs 반대 방향 돌파)
꾸준        : 앞 60% 기간 · 뒤 40% 기간 맞힌 비율이 둘 다 50% 넘으면 ✅

결과는 data/squeeze_check.json (마지막 검증) · 지금 4h · 8h 상태도 같이 보여 줌 (실시간 배지는 결과 보고 결정)
"""
from __future__ import annotations

import asyncio
import html
import json
import math
import os
import time
from datetime import datetime, timedelta, timezone
from zoneinfo import ZoneInfo

KST = ZoneInfo("Asia/Seoul")
TFS = [("4h", "H4", 4 * 3600, "4시간"), ("8h", "H8", 8 * 3600, "8시간")]
BB_N, BB_K = 20, 2.0
HIST = 120            # 폭 비교 구간
NARROW = 0.2          # 아래 20%
FLAT_N, FLAT_K = 5, 0.5
TREND_N, TREND_K, STRONG_K = 30, 3.0, 5.0
WAIT = 40             # 수렴 뒤 돌파를 기다리는 봉 수
FWD = 6               # 돌파 뒤 몇 봉을 볼지
START = HIST + BB_N + TREND_N + FLAT_N
_running = False


# ══ 계산 (봉 리스트만 받음 - 테스트 가능) ══════════════════════════════
def bands(cs: list[dict]) -> list[dict | None]:
    out: list[dict | None] = [None] * len(cs)
    for i in range(BB_N - 1, len(cs)):
        xs = [b["c"] for b in cs[i - BB_N + 1:i + 1]]
        m = sum(xs) / BB_N
        sd = math.sqrt(sum((x - m) ** 2 for x in xs) / BB_N)
        out[i] = {"m": m, "up": m + BB_K * sd, "lo": m - BB_K * sd, "w": (2 * BB_K * sd / m) if m else 0.0}
    return out


def atrs(cs: list[dict], n: int = 14) -> list[float | None]:
    tr = [cs[0]["h"] - cs[0]["l"]] + [max(b["h"] - b["l"], abs(b["h"] - a["c"]), abs(b["l"] - a["c"])) for a, b in zip(cs, cs[1:])]
    return [None if i < n else sum(tr[i - n + 1:i + 1]) / n for i in range(len(cs))]


def state_at(cs: list[dict], bb: list, at: list, i: int) -> dict | None:
    """i 번째 봉 마감 기준 - 좁음 · 평평 · 직전 추세 (ATR 단위)"""
    if i < START or bb[i] is None or not at[i]:
        return None
    w = bb[i]["w"]
    hist = [bb[k]["w"] for k in range(i - HIST, i) if bb[k]]
    pct = sum(1 for x in hist if x < w) / len(hist) if hist else 1.0
    flat = abs(bb[i]["m"] - bb[i - FLAT_N]["m"]) <= FLAT_K * at[i]
    tr = (bb[i - FLAT_N]["m"] - bb[i - FLAT_N - TREND_N]["m"]) / at[i]
    return {"pct": pct, "narrow": pct <= NARROW, "flat": flat, "trend": tr,
            "dir": 1 if tr >= TREND_K else -1 if tr <= -TREND_K else 0}


def episodes(cs: list[dict]) -> list[dict]:
    bb, at = bands(cs), atrs(cs)
    out, i, n = [], START, len(cs)
    while i < n:
        s = state_at(cs, bb, at, i)
        if not s or not (s["narrow"] and s["flat"]):
            i += 1
            continue
        brk, j = 0, None
        for k in range(i + 1, min(n, i + WAIT + 1)):
            if bb[k] is None:
                continue
            if cs[k]["c"] > bb[k]["up"]:
                brk, j = 1, k
                break
            if cs[k]["c"] < bb[k]["lo"]:
                brk, j = -1, k
                break
        fw = None
        if j is not None and j + FWD < n and at[j]:
            fw = brk * (cs[j + FWD]["c"] - cs[j]["c"]) / at[j]
        out.append({"t": cs[i]["t"], "dir": s["dir"], "trend": round(s["trend"], 2), "brk": brk,
                    "wait": (j - i) if j else None, "fw": fw})
        if j is None and i + WAIT >= n:                  # 아직 수렴 중 (끝이 안 남) - 셈에서 빠짐
            out[-1]["open"] = True
        i = (j + 1) if j is not None else i + WAIT + 1   # 한 수렴은 한 번만 셈
    return out


def _rate(eps: list[dict]) -> tuple[int, float]:
    xs = [e for e in eps if e["dir"] and e["brk"]]
    if not xs:
        return 0, 0.0
    return len(xs), sum(1 for e in xs if e["brk"] == e["dir"]) / len(xs)


def report(eps: list[dict]) -> dict:
    done = [e for e in eps if not e.get("open")]
    tr = [e for e in done if e["dir"]]
    strong = [e for e in tr if abs(e["trend"]) >= STRONG_K]
    k = int(len(tr) * 0.6)
    n, hit = _rate(tr)
    fw_with = [e["fw"] for e in tr if e["brk"] and e["brk"] == e["dir"] and e["fw"] is not None]
    fw_against = [e["fw"] for e in tr if e["brk"] and e["brk"] != e["dir"] and e["fw"] is not None]
    avg = lambda xs: (sum(xs) / len(xs)) if xs else None          # noqa: E731
    return {
        "all": len(done), "trend": len(tr), "no_trend": len(done) - len(tr),
        "no_break": sum(1 for e in tr if not e["brk"]),
        "n": n, "hit": hit, "ci": 1.96 * math.sqrt(hit * (1 - hit) / n) if n else 0.0,
        "strong": _rate(strong), "early": _rate(tr[:k]), "late": _rate(tr[k:]),
        "up": _rate([e for e in tr if e["dir"] > 0]), "down": _rate([e for e in tr if e["dir"] < 0]),
        "fw_with": (len(fw_with), avg(fw_with)), "fw_against": (len(fw_against), avg(fw_against)),
        "wait": avg([e["wait"] for e in tr if e["wait"]]),
    }


def now_state(cs: list[dict]) -> dict | None:
    """마지막 마감 봉 - 지금 수렴 중인지 · 직전 추세"""
    bb, at = bands(cs), atrs(cs)
    s = state_at(cs, bb, at, len(cs) - 1)
    if not s:
        return None
    s["t"] = cs[-1]["t"]
    return s


def _arrow(d: int) -> str:
    return "▲" if d > 0 else "▼" if d < 0 else "-"


def render(res: dict) -> str:
    L = [f"🔬 <b>상위봉 볼린저 수렴 검증</b> · 지난 {res['days']}일 · 4시간 · 8시간봉",
         "추세 뒤 20 볼린저가 좁아지고 평평해졌다가 밴드 밖으로 마감할 때, <b>원래 추세 방향</b>이었나", ""]
    for g, r in res["groups"].items():
        if r.get("error"):
            L.append(f"<b>{html.escape(r.get('label', g))}</b>: {html.escape(r['error'])}")
            L.append("")
            continue
        L.append(f"<b>{html.escape(r['label'])}</b>")
        for tf, kr in [(x[0], x[3]) for x in TFS]:
            x = r["tf"].get(tf)
            if not x:
                continue
            if x.get("error"):
                L.append(f"  {kr}봉: {html.escape(x['error'])}")
                continue
            p = x["rep"]
            if not p["n"]:
                L.append(f"  {kr}봉 {x['bars']}개: 추세 뒤 수렴이 끝난 경우가 없어요 (수렴 {p['all']}번)")
                continue
            mark = "✅ 꾸준" if p["early"][1] > .5 and p["late"][1] > .5 else "❌ 꾸준히 반대" if p["early"][1] < .5 and p["late"][1] < .5 else "들쭉날쭉"
            low = " · <i>표본이 적어 판단 보류</i>" if p["n"] < 30 else ""
            L.append(f"  <b>{kr}봉</b> 원래 추세 방향 돌파 <b>{p['hit'] * 100:.0f}%</b> ({p['n']}번 · ±{p['ci'] * 100:.0f}%) · {mark}{low}")
            sn, sh = p["strong"]
            L.append(f"    강한 추세(±{STRONG_K:.0f} ATR) 뒤 {sh * 100:.0f}% ({sn}번) · 상승 뒤 {p['up'][1] * 100:.0f}% ({p['up'][0]}) · "
                     f"하락 뒤 {p['down'][1] * 100:.0f}% ({p['down'][0]}) · 앞 60% {p['early'][1] * 100:.0f}% · 뒤 40% {p['late'][1] * 100:.0f}%")
            fa, fb = p["fw_with"], p["fw_against"]
            f = lambda v: f"{v[1]:+.2f} ATR ({v[0]}번)" if v[1] is not None else "-"     # noqa: E731
            L.append(f"    돌파 뒤 {FWD}봉 흐름: 추세 방향 돌파 {f(fa)} · 반대 방향 돌파 {f(fb)}"
                     + (f" · 수렴 뒤 돌파까지 평균 {p['wait']:.0f}봉" if p["wait"] else ""))
            L.append(f"    <i>수렴 {p['all']}번 중 추세 없음 {p['no_trend']} · {WAIT}봉 안에 돌파 없음 {p['no_break']}</i>")
        ns = [(kr, r["now"].get(tf)) for tf, _, _, kr in TFS if r.get("now", {}).get(tf)]
        if ns:
            parts = []
            for kr, s in ns:
                st = "수렴 중" if s["narrow"] and s["flat"] else "좁음" if s["narrow"] else "평평" if s["flat"] else "수렴 아님"
                parts.append(f"{kr} {st} · 직전 추세 {_arrow(s['dir'])} ({s['trend']:+.1f} ATR)")
            L.append("  지금: " + " | ".join(parts))
        L.append("")
    L += [f"<i>좁음 = 폭이 직전 {HIST}봉 중 아래 {NARROW * 100:.0f}% · 평평 = 중심선이 {FLAT_N}봉 동안 ATR × {FLAT_K} 안 · "
          f"추세 = 중심선이 그 전 {TREND_N}봉 동안 ±{TREND_K:.0f} ATR 이상",
          "50% 근처 = 우위 없음 · ± = 95% 범위 (표본이 적으면 넓음) · 4시간봉 기준은 MT5 브로커 시각</i>"]
    return "\n".join(L)


# ══ 데이터 ═══════════════════════════════════════════════════════════
async def _bars(aid: int, group: str, name: str, sec: int, start: datetime, now: datetime) -> list[dict]:
    from services.worker_client import worker_get
    rows = await worker_get(aid, "/rates", {
        "symbol": group, "timeframe": name,
        "from_ts": start.astimezone(timezone.utc).isoformat(), "to_ts": now.astimezone(timezone.utc).isoformat()})
    cs = [{"t": int(r["time"]), "o": float(r["open"]), "h": float(r["high"]), "l": float(r["low"]), "c": float(r["close"])}
          for r in rows if r.get("close")]
    return sorted((b for b in cs if b["t"] + sec <= now.timestamp()), key=lambda b: b["t"])


def _path() -> str:
    from db.session import DATA_DIR
    return os.path.join(DATA_DIR, "squeeze_check.json")


async def run(days: int = 730) -> dict:
    from services import edge_table as E, zones
    aid = await E._aid()
    if aid is None:
        raise ValueError("잠금을 켠 계좌가 없어 시세를 못 받아요")
    now = datetime.now(KST)
    res = {"at": now.isoformat(), "days": days, "groups": {}}
    for g in E.cfg()["groups"]:
        r = {"label": zones._label(g), "tf": {}, "now": {}}
        for tf, name, sec, kr in TFS:
            try:
                cs = await asyncio.wait_for(_bars(aid, g, name, sec, now - timedelta(days=days), now), 120)
                if len(cs) < START + 50:
                    raise ValueError(f"{kr}봉이 {len(cs)}개뿐이에요 (MT5 과거 봉)")
                eps = await asyncio.to_thread(episodes, cs)
                r["tf"][tf] = {"bars": len(cs), "rep": report(eps), "eps": eps[-200:]}
                r["now"][tf] = now_state(cs)
            except Exception as e:
                r["tf"][tf] = {"error": str(getattr(e, "detail", e))[:200]}
        res["groups"][g] = r
    try:
        with open(_path(), "w", encoding="utf-8") as fp:
            json.dump(res, fp, ensure_ascii=False)
    except OSError:
        pass
    return res


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    """/수렴 [일수] (/squeeze)"""
    global _running
    from services.tg_text import cut
    days = 730
    for x in (arg or "").split():
        x = x.rstrip("일")
        if x.isdigit():
            days = max(180, min(1095, int(x)))
    if _running:
        await live._send(client, token, cid, "이미 검증 중이에요 - 끝나면 보내 드려요")
        return
    _running = True
    try:
        await live._send(client, token, cid, f"🔬 지난 {days}일 4시간 · 8시간봉 볼린저 수렴을 찾아보고 있어요 (1분 안팎)…")
        t0 = time.time()
        res = await run(days)
        await live._send(client, token, cid, cut(render(res) + f"\n<i>{time.time() - t0:.0f}초 걸림</i>"))
    except Exception as e:
        await live._send(client, token, cid, f"검증 실패: {html.escape(str(getattr(e, 'detail', e))[:200])}")
    finally:
        _running = False
