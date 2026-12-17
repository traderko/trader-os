"""더블탑 · 더블바텀 알림 (텔레그램 /쌍봉 · /double)

봉이 마감할 때마다 (기본 1시간 · 2시간 - 5분 · 10분도 켤 수 있음, 종목은 설정) 마감한 봉만으로 찾음.

더블탑 (더블바텀은 위아래 반대)
  1차 고점  = 좌우 PV(3)봉보다 높은 피벗 고점 (오른쪽 3봉이 지나 확정된 것)
  넥라인    = 1차 고점 뒤 가장 낮은 저가 (두 고점 사이 골짜기) - 1차 고점보다 DEPTH(1.0) × ATR 넘게 내려와야 함
  2차 고점  = 골짜기 뒤 가장 높은 고가 - 1차 고점과 TOL(기본 0.3) × ATR 안 (더 높아도 낮아도)
  두 고점 사이 GAP_MIN(5) ~ GAP_MAX(60) 봉 · 2차 고점까지 1차 고점보다 TOL 넘게 높이 간 봉이 없어야 함
  ATR = 그 시간봉 14봉 평균 True Range

알림 두 번 (같은 모양은 단계마다 한 번만)
  ① 꺾임  : 2차 고점이 최근 3봉 안 + 방금 마감한 봉이 음봉이고 2차 고점보다 0.3 ATR 넘게 내려와 마감
  ② 확정  : 방금 마감한 봉의 종가가 넥라인 아래 (직전 봉 종가는 넥라인 위) · 2차 고점이 최근 30봉 안
            목표 = 넥라인 - (고점 - 넥라인) (높이만큼 · 흔히 쓰는 기준일 뿐)
  막지 않음 · 포지션과 상관없이 알림 (중요도 /중요도 '더블탑 · 더블바텀')

설정 settings "double_pattern" {enabled(기본 켜짐), groups(골드 · 나스닥), tfs(기본 1h · 2h), tol(0.3), stage(both|turn|neck)}
기록 data/double_pattern.json {"sent": {키: 시각}} - 같은 모양을 다시 안 보내게 (3일 지나면 지움)
"""
from __future__ import annotations

import asyncio
import html
import json
import os
import time
from datetime import datetime, timedelta
from zoneinfo import ZoneInfo

KST = ZoneInfo("Asia/Seoul")
PV, DEPTH, GAP_MIN, GAP_MAX, RECENT_TURN, RECENT_NECK, TURN_DROP = 3, 1.0, 5, 60, 3, 30, 0.3
TF_SEC = {"5m": 300, "10m": 600, "1h": 3600, "2h": 7200}
TF_KR = {"5m": "5분", "10m": "10분", "1h": "1시간", "2h": "2시간"}
SPAN = {"5m": timedelta(days=2), "10m": timedelta(days=3), "1h": timedelta(days=15), "2h": timedelta(days=30)}
DEFAULTS = {"enabled": True, "groups": ["gold", "nasdaq"], "tfs": ["1h", "2h"], "tol": 0.3, "stage": "both"}
# 5분 · 10분봉은 종목 하나에 하루 26 · 13번쯤이라 기본은 1시간 · 2시간만 (/쌍봉 시간봉 5m 10m 1h 2h 로 켬)
LOOP_SEC = 20
_done: dict[tuple, int] = {}          # (종목, 시간봉) → 마지막으로 본 마감 봉 시각


# ══ 설정 ═══════════════════════════════════════════════════════════
def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("double_pattern") or {}
    out = dict(DEFAULTS)
    out["enabled"] = bool(raw.get("enabled", True))
    if isinstance(raw.get("groups"), list) and raw["groups"]:
        out["groups"] = [str(g) for g in raw["groups"]][:6]
    if isinstance(raw.get("tfs"), list):
        out["tfs"] = [t for t in raw["tfs"] if t in TF_SEC]
    try:
        out["tol"] = min(2.0, max(0.05, float(raw.get("tol", 0.3))))
    except (TypeError, ValueError):
        pass
    out["stage"] = raw.get("stage") if raw.get("stage") in ("both", "turn", "neck") else "both"
    return out


def save_cfg(patch: dict) -> dict:
    from services.settings_service import update_settings
    cur = cfg()
    cur.update({k: v for k, v in patch.items() if k in DEFAULTS})
    update_settings({"double_pattern": cur})
    return cfg()


# ══ 찾기 (봉 리스트만 - 테스트 가능) ═══════════════════════════════════
def atr(cs: list[dict], n: int = 14) -> float | None:
    trs = [max(x["h"], p["c"]) - min(x["l"], p["c"]) for p, x in zip(cs[-n - 1:], cs[-n:])]
    return sum(trs) / len(trs) if trs else None


def _pivots(cs: list[dict], top: bool) -> list[int]:
    out = []
    for i in range(PV, len(cs) - PV):
        if top:
            if cs[i]["h"] >= max(x["h"] for x in cs[i - PV:i]) and cs[i]["h"] > max(x["h"] for x in cs[i + 1:i + PV + 1]):
                out.append(i)
        elif cs[i]["l"] <= min(x["l"] for x in cs[i - PV:i]) and cs[i]["l"] < min(x["l"] for x in cs[i + 1:i + PV + 1]):
            out.append(i)
    return out


def find(cs: list[dict], tol: float = 0.3) -> list[dict]:
    """방금 마감한 봉(cs[-1])에서 생긴 알림 [{kind: top|bottom, stage: turn|neck, p1, t1, p2, t2, neck, tn, atr, target}]"""
    if len(cs) < 40:
        return []
    a = atr(cs)
    if not a:
        return []
    n = len(cs) - 1
    x, prev = cs[-1], cs[-2]
    out = []
    for top in (True, False):
        s = 1 if top else -1                       # 고점 쪽 부호 (더블바텀은 뒤집어서 같은 계산)
        hi = (lambda b: b["h"]) if top else (lambda b: -b["l"])
        lo = (lambda b: b["l"]) if top else (lambda b: -b["h"])
        found = False
        for i1 in reversed(_pivots(cs[:n + 1 - PV], top)):         # 오른쪽 PV 봉이 지난 확정 피벗만 (최근 것부터)
            if n - i1 > GAP_MAX + RECENT_NECK:
                break
            p1 = hi(cs[i1])
            # 2차 고점: 최근 것부터 - 1차와 tol ATR 안, 그 뒤로 더 높은 봉 없음, 넥라인 = 두 고점 사이 가장 낮은 곳
            for j2 in range(n, i1 + GAP_MIN - 1, -1):
                if j2 - i1 > GAP_MAX:
                    break
                p2 = hi(cs[j2])
                if abs(p2 - p1) > tol * a or any(hi(cs[k]) > p2 for k in range(j2 + 1, n + 1)):
                    continue
                mid = range(i1 + 1, j2)
                jn = min(mid, key=lambda j: lo(cs[j]))
                neck = lo(cs[jn])
                if p1 - neck < DEPTH * a or max(hi(cs[j]) for j in mid) > p1 + tol * a:
                    continue
                found = True
                break
            if found:
                break
        if not found:
            continue
        ev = {"kind": "top" if top else "bottom", "p1": s * p1, "t1": cs[i1]["t"], "p2": s * p2, "t2": cs[j2]["t"],
              "neck": s * neck, "tn": cs[jn]["t"], "atr": a, "target": s * (neck - (max(p1, p2) - neck))}
        cl = lambda b: s * b["c"]                                         # noqa: E731
        op = lambda b: s * b["o"]                                         # noqa: E731
        if n - j2 < RECENT_TURN and cl(x) < op(x) and cl(x) < p2 - TURN_DROP * a and j2 < n:
            out.append(dict(ev, stage="turn"))
        if n - j2 <= RECENT_NECK and cl(x) < neck <= cl(prev):
            out.append(dict(ev, stage="neck"))
    return out


# ══ 글 ═════════════════════════════════════════════════════════════
def _f(v: float) -> str:
    return f"{v:,.1f}" if abs(v) >= 1000 else f"{v:,.2f}"


def _hm(t: int) -> str:
    return datetime.fromtimestamp(t, KST).strftime("%m/%d %H:%M")


def text(label: str, tf: str, ev: dict, price: float | None = None) -> str:
    top = ev["kind"] == "top"
    name = "더블탑" if top else "더블바텀"
    first, second = ("1차 고점", "2차 고점") if top else ("1차 저점", "2차 저점")
    head = (f"{'📉' if top else '📈'} <b>{html.escape(label)} {TF_KR[tf]}봉 {name}</b> · "
            + ("두 번째 " + ("고점에서 꺾임" if top else "저점에서 반등") if ev["stage"] == "turn"
               else f"넥라인 {'아래' if top else '위'}로 마감 (확정)"))
    lines = [head,
             f"{first} {_f(ev['p1'])} ({_hm(ev['t1'])}) · {second} {_f(ev['p2'])} ({_hm(ev['t2'])}) · 차이 {abs(ev['p2'] - ev['p1']) / ev['atr']:.2f}ATR",
             f"넥라인 {_f(ev['neck'])} ({_hm(ev['tn'])})" + (f" · 지금 {_f(price)}" if price is not None else "")]
    if ev["stage"] == "turn":
        lines.append(f"<i>아직 확정 전 - 넥라인 {_f(ev['neck'])} 을 {'깨고' if top else '넘고'} 마감해야 확정이에요</i>")
    else:
        lines.append(f"높이만큼 목표 {_f(ev['target'])} · <i>{'2차 고점' if top else '2차 저점'} {_f(ev['p2'])} 을 다시 {'넘으면' if top else '깨면'} 무효</i>")
    return "\n".join(lines)


# ══ 데이터 · 알림 ═══════════════════════════════════════════════════
def _path() -> str:
    from db.session import DATA_DIR
    return os.path.join(DATA_DIR, "double_pattern.json")


def _load() -> dict:
    try:
        with open(_path(), encoding="utf-8") as fp:
            d = json.load(fp)
        return d if isinstance(d, dict) else {}
    except (OSError, ValueError):
        return {}


def _save(d: dict) -> None:
    try:
        with open(_path() + ".tmp", "w", encoding="utf-8") as fp:
            json.dump(d, fp)
        os.replace(_path() + ".tmp", _path())
    except OSError:
        pass


def _tg(text_: str) -> None:
    import requests
    from services import alert_level
    from services.settings_service import telegram_cfg
    c = telegram_cfg()
    if not (c["bot_token"] and c["chat_id"]):
        return
    lv, text_ = alert_level.decorate_html("double_pattern", text_)
    try:
        requests.post(f"https://api.telegram.org/bot{c['bot_token']}/sendMessage",
                      json={"chat_id": c["chat_id"], "text": text_, "parse_mode": "HTML", "disable_web_page_preview": True,
                            **({"disable_notification": True} if lv == "quiet" else {})}, timeout=10)
    except Exception as e:
        print(f"[double] 텔레그램 실패: {e}")


async def check_once(now: datetime | None = None) -> int:
    """마감한 봉이 새로 생긴 (종목, 시간봉)만 봉을 받아 찾음 - 보낸 알림 수"""
    from services import edge_table as E, grid, zones
    c = cfg()
    if not c["enabled"] or not c["tfs"]:
        return 0
    now = now or datetime.now(KST)
    ts = now.timestamp()
    aid = None
    st = _load()
    sent = st.setdefault("sent", {})
    n_sent = 0
    for g in c["groups"]:
        for tf in c["tfs"]:
            sec = TF_SEC[tf]
            closed = int(ts // sec) * sec - sec                    # 방금 마감했을 봉의 시작 (대략 - 브로커 시간 칸은 시간봉에서 같음)
            if _done.get((g, tf), 0) >= closed or ts - (closed + sec) < 5:
                continue
            if aid is None:
                aid = await E._aid()
                if aid is None:
                    return 0
            try:
                cs = E._clean(await asyncio.wait_for(grid._candles(aid, g, "mt5", tf, now - SPAN[tf], now), 20), sec, now)
            except Exception:
                continue
            if not cs:
                continue
            _done[(g, tf)] = cs[-1]["t"] if cs[-1]["t"] >= closed else closed
            if ts - (cs[-1]["t"] + sec) > max(sec, 600):          # 마감한 지 오래된 봉 (장 쉬는 중)
                continue
            for ev in find(cs, c["tol"]):
                if c["stage"] != "both" and ev["stage"] != c["stage"]:
                    continue
                key = f"{g}:{tf}:{ev['kind']}:{ev['t1']}:{ev['t2']}:{ev['stage']}"
                if key in sent:
                    continue
                sent[key] = int(ts)
                _tg(text(zones._label(g), tf, ev, cs[-1]["c"]))
                n_sent += 1
    st["sent"] = {k: v for k, v in sent.items() if ts - v < 3 * 86400}
    _save(st)
    return n_sent


async def loop() -> None:
    await asyncio.sleep(30)
    while True:
        try:
            await check_once()
        except asyncio.CancelledError:
            raise
        except Exception as e:
            print(f"[double] 실패: {e}")
        await asyncio.sleep(LOOP_SEC)


# ══ 텔레그램 /쌍봉 ═════════════════════════════════════════════════════
HELP = ("<i>/쌍봉 켜기 · 끄기 · /쌍봉 시간봉 5m 10m 1h 2h · /쌍봉 종목 골드 나스닥\n"
        "/쌍봉 기준 0.3 (두 고점 차이 ATR 배수) · /쌍봉 꺾임만 · 확정만 · 둘다</i>")


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    from services import edge_table as E
    w = (arg or "").split()
    head = ""
    if w and w[0] in ("켜기", "on"):
        save_cfg({"enabled": True})
    elif w and w[0] in ("끄기", "off"):
        save_cfg({"enabled": False})
    elif w and w[0] in ("시간봉", "tf"):
        tfs = [x.lower() for x in w[1:] if x.lower() in TF_SEC]
        if tfs:
            save_cfg({"tfs": tfs})
        else:
            head = "시간봉은 5m 10m 1h 2h 중에서 적어 주세요\n"
    elif w and w[0] in ("종목", "groups"):
        gs = [g for g in (E._gkey(x) for x in w[1:]) if g]
        if gs:
            save_cfg({"groups": gs})
        else:
            head = "종목 이름을 못 찾았어요 (예: /쌍봉 종목 골드 나스닥)\n"
    elif w and w[0] in ("기준", "tol") and len(w) > 1:
        try:
            save_cfg({"tol": float(w[1])})
        except ValueError:
            head = "숫자로 적어 주세요 (예: /쌍봉 기준 0.3)\n"
    elif w and w[0] in ("꺾임만", "확정만", "둘다"):
        save_cfg({"stage": {"꺾임만": "turn", "확정만": "neck", "둘다": "both"}[w[0]]})
    c = cfg()
    stage = {"both": "꺾일 때 · 넥라인 깨고 마감할 때", "turn": "꺾일 때만", "neck": "넥라인 깨고 마감할 때만"}[c["stage"]]
    await live._send(client, token, cid, head +
                     f"📉📈 <b>더블탑 · 더블바텀 알림 {'켜짐' if c['enabled'] else '꺼짐'}</b>\n"
                     f"종목 {', '.join(c['groups'])} · 시간봉 {' · '.join(TF_KR[t] for t in c['tfs']) or '없음'}\n"
                     f"두 고점(저점) 차이 ATR {c['tol']:g}배 안 · 알림: {stage}\n" + HELP)
