"""🎯 3분 · 5분 120이평 터치 알림 (텔레그램 /장기 · /matouch) - 지킬님 '3분 장기이평 매매'

골드 3분봉 · 나스닥 5분봉 (종목마다 바꿀 수 있음) 에서
  정배열(20이평 > 120이평) 이면 120이평 = 매수 자리, 역배열이면 매도 자리
  ① 다가옴 : 아직 안 닿았는데 120이평까지 0.3칸 안 (닿을 듯 말 듯해서 놓치는 것 - 카페 댓글)
  ② 터치   : 지금 만드는 봉이 120이평에 닿음 (매수면 저가 ≤ 120이평)
  한 번 닿으면 '무장 해제' → 종가가 그 방향으로 120이평에서 0.5칸 넘게 벌어졌다가 다시 올 때만 또 알림
  (내 백테스트 /tmp/m3/bt3.py 와 같은 규칙: 120이평은 방금 마감한 봉까지로 계산, 닿음은 지금 봉 고가 · 저가)
기본 걸러내기 (백테스트 기준과 같음 · 설정으로 끌 수 있음)
  - 1시간봉 20 · 120이평 배열이 같은 방향일 때만 (반대면 역매매)
  - 한국 새벽 2~8시는 안 보냄
알림에 붙는 것
  - 골크 · 데크 뒤 몇 번째 터치인지 (첫 터치 = 지킬님 기본 자리)
  - 크로스한 지 15봉 안이면 '반대 포지션 정리 자리' - 데크 뒤 120이평 재시험에서 정리 (내 백테스트: 골드 손절 20 → 10번)
  - ⚠️ 피해야 할 구간 체크 (services/avoid_zone.py)
근거 (2026-12 · 저장된 1분봉 8/26~12/18): 골드 3분 233번 승 91% 손절 20 +64칸 · 나스닥 5분 -32칸
  → 나스닥은 피해야 할 구간(✔)을 빼야 +32.5칸
설정 settings "ma_touch" {enabled, groups, tf {종목: M3 | M5}, near(칸, 0.3), stage(both|near|touch), h1(true), night(true)}
"""
from __future__ import annotations

import asyncio
import html
import time
from datetime import datetime
from zoneinfo import ZoneInfo

KST = ZoneInfo("Asia/Seoul")
KAN = {"gold": 10.0, "nasdaq": 100.0}
TF_SEC = {"M3": 180, "M5": 300}
TF_KR = {"M3": "3분", "M5": "5분"}
DEFAULTS = {"enabled": True, "groups": ["gold", "nasdaq"], "tf": {"gold": "M3", "nasdaq": "M5"},
            "near": 0.3, "stage": "both", "h1": True, "night": True}
REARM, RECENT_X, LOOP_SEC, NBARS = 0.5, 15, 15, 300
_sent: dict = {}                     # (종목, 방향, 단계) → 무장 키 (같은 자리 한 번만)


# ══ 설정 ═══════════════════════════════════════════════════════════
def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("ma_touch") or {}
    out = {**DEFAULTS, "tf": dict(DEFAULTS["tf"])}
    out["enabled"] = bool(raw.get("enabled", True))
    if isinstance(raw.get("groups"), list) and raw["groups"]:
        out["groups"] = [str(g) for g in raw["groups"]][:6]
    if isinstance(raw.get("tf"), dict):
        out["tf"].update({str(k): v for k, v in raw["tf"].items() if v in TF_SEC})
    try:
        out["near"] = min(2.0, max(0.0, float(raw.get("near", 0.3))))
    except (TypeError, ValueError):
        pass
    out["stage"] = raw.get("stage") if raw.get("stage") in ("both", "near", "touch") else "both"
    out["h1"] = bool(raw.get("h1", True))
    out["night"] = bool(raw.get("night", True))
    return out


def save_cfg(patch: dict) -> dict:
    from services.settings_service import update_settings
    cur = cfg()
    cur.update({k: v for k, v in patch.items() if k in DEFAULTS})
    update_settings({"ma_touch": cur})
    return cfg()


# ══ 계산 (봉 리스트만 - 테스트 가능) ═══════════════════════════════════
def _sma(xs: list[float], n: int) -> list[float | None]:
    out, s = [None] * len(xs), 0.0
    for i, x in enumerate(xs):
        s += x
        if i >= n:
            s -= xs[i - n]
        if i >= n - 1:
            out[i] = s / n
    return out


def state(closed: list[dict], kan: float) -> dict | None:
    """마감한 봉만 → 지금 봉에 쓸 {al(1 정배열 · -1 역배열), ma, armed, arm_t(무장된 봉), cross_ago, touches(크로스 뒤 터치 수)}
    마감한 봉들을 처음부터 다시 돌려 무장 상태를 만듦 (서버를 다시 켜도 같은 결과)"""
    if len(closed) < 122:
        return None
    cl = [b["c"] for b in closed]
    m20, m120 = _sma(cl, 20), _sma(cl, 120)
    armed, arm_t, touches = {1: True, -1: True}, {1: closed[0]["t"], -1: closed[0]["t"]}, 0
    last_al, cross_i = None, None
    for i in range(120, len(closed)):
        p = i - 1
        if m120[p] is None:
            continue
        al = 1 if m20[p] > m120[p] else -1
        if last_al is not None and al != last_al:
            cross_i, touches = p, 0
        last_al = al
        b, ma = closed[i], m120[p]
        if (b["c"] - ma) * al > kan * REARM and not armed[al]:
            armed[al], arm_t[al] = True, b["t"]
        if (b["l"] <= ma) if al > 0 else (b["h"] >= ma):
            if armed[al]:
                touches += 1
            armed[al] = False
    n = len(closed) - 1
    al = 1 if m20[n] > m120[n] else -1
    if last_al is not None and al != last_al:
        cross_i, touches = n, 0
    return {"al": al, "ma": m120[n], "m20": m20[n], "armed": armed[al], "arm_t": arm_t[al],
            "cross_ago": (n - cross_i) if cross_i is not None else None, "touches": touches}


def judge(st: dict, cur: dict, kan: float, near: float) -> str | None:
    """지금 만드는 봉 cur 로 'touch' · 'near' · None"""
    if not st or not st["armed"]:
        return None
    al, ma = st["al"], st["ma"]
    if (cur["l"] <= ma) if al > 0 else (cur["h"] >= ma):
        return "touch"
    gap = (cur["l"] - ma) if al > 0 else (ma - cur["h"])
    if near > 0 and 0 < gap <= near * kan:
        return "near"
    return None


def h1_dir(h1: list[dict]) -> int | None:
    cl = [b["c"] for b in h1]
    if len(cl) < 120:
        return None
    a, b = sum(cl[-20:]) / 20, sum(cl[-120:]) / 120
    return 1 if a > b else -1


def text(label: str, tf: str, kind: str, st: dict, price: float, h1: int | None, az: str | None) -> str:
    side = "매수" if st["al"] > 0 else "매도"
    head = "🎯" if kind == "touch" else "👀"
    what = "120이평 터치" if kind == "touch" else "120이평 0.3칸 앞"
    L = [f"{head} <b>{html.escape(label)} {TF_KR[tf]} {what} - {side} 자리</b>",
         f"지금 {price:,.2f} · {TF_KR[tf]} 120이평 {st['ma']:,.2f} ({'정배열 · 골크' if st['al'] > 0 else '역배열 · 데크'})"]
    if st["cross_ago"] is not None:
        nth = st["touches"] + 1
        L.append(f"{'골크' if st['al'] > 0 else '데크'} {st['cross_ago']}봉 전 · 그 뒤 <b>{nth}번째</b> 터치"
                 + (" (첫 터치 = 기본 자리)" if nth == 1 else ""))
        if st["cross_ago"] <= RECENT_X:
            L.append(f"↔ 방금 {'골크' if st['al'] > 0 else '데크'} - {'매도' if st['al'] > 0 else '매수'} 포지션이 있으면 여기서 정리하는 자리")
    if h1 is not None:
        L.append(f"1시간 {'정배열' if h1 > 0 else '역배열'} - {'같은 방향' if h1 == st['al'] else '반대 (역매매 · 짧게)'}")
    if az:
        L.append(html.escape(az))
    L.append("<i>틀리면 손절 · 생각 많이 하지 말고 기계적으로 (지킬님)</i>")
    return "\n".join(L)


# ══ 보내기 ═══════════════════════════════════════════════════════════
def _tg(text_: str, buttons: list | None = None) -> None:
    import requests
    from services import alert_level
    from services.settings_service import telegram_cfg
    c = telegram_cfg()
    if not (c["bot_token"] and c["chat_id"]):
        return
    lv, text_ = alert_level.decorate_html("ma_touch", text_)
    if lv == "off":                                  # 🚫 끔 (/중요도)
        return
    try:
        requests.post(f"https://api.telegram.org/bot{c['bot_token']}/sendMessage",
                      json={"chat_id": __import__("services.rooms", fromlist=["to"]).to("ma_touch", c["chat_id"]), "text": text_, "parse_mode": "HTML", "disable_web_page_preview": True,
                            **({"reply_markup": {"inline_keyboard": buttons}} if buttons else {}),
                            **({"disable_notification": True} if lv == "quiet" else {})}, timeout=10)
    except Exception as e:
        print(f"[ma_touch] 텔레그램 실패: {e}")


async def check_once(now: float | None = None) -> int:
    from services import avoid_zone, checklist7 as K, edge_table as E, zones
    c = cfg()
    if not c["enabled"]:
        return 0
    now = now or time.time()
    if c["night"] and 2 <= datetime.fromtimestamp(now, KST).hour < 8:
        return 0
    aid = await E._aid()
    if aid is None:
        return 0
    n = 0
    for g in c["groups"]:
        tf = c["tf"].get(g, "M5")
        sec, kan = TF_SEC[tf], KAN.get(g)
        if not kan:
            continue
        try:
            bars = await asyncio.wait_for(K._rates(aid, g, tf, NBARS), 20)
        except Exception:
            continue
        if len(bars) < 125:
            continue
        cur = bars[-1]
        if cur["t"] + sec <= now or now - cur["t"] > 2 * sec:      # 지금 만드는 봉이 없음 (장 쉬는 중)
            continue
        st = state([b for b in bars if b["t"] + sec <= now], kan)
        kind = judge(st, cur, kan, c["near"])
        if not kind or (c["stage"] != "both" and kind != c["stage"]):
            continue
        key = (g, st["al"], kind)
        if _sent.get(key) == st["arm_t"]:
            continue
        if kind == "near" and _sent.get((g, st["al"], "touch")) == st["arm_t"]:
            continue
        az_txt, h1 = None, None
        try:
            b = await asyncio.wait_for(avoid_zone._bars(aid, g), 15)
            h1 = h1_dir(b["h1"])
            flags = avoid_zone.check(st["al"], cur["c"], now, kan, b["m5"], b["h1"], b["h2"], b["h4"])
            az_txt = avoid_zone.text(flags)
        except Exception:
            pass
        _sent[key] = st["arm_t"]
        if c["h1"] and h1 is not None and h1 != st["al"]:
            continue
        btn = None
        try:                                          # 🧱 이대로 구간 주문 (services/grid.py MA120 · 누르면 미리보기 → 주문 실행)
            from services import grid as _grid
            gc = _grid.ma120_cfg(g)
            if gc:
                lot_t = f"{gc['lot']:g}" if gc.get("lot") else "최소"
                btn = [[{"text": f"🧱 이대로 구간 {'매수' if st['al'] > 0 else '매도'} ({lot_t}랏 × {gc['n']}개)",
                         "callback_data": f"m120:{g}:{'buy' if st['al'] > 0 else 'sell'}:{st['ma']:.2f}"}]]
        except Exception:
            btn = None
        await asyncio.to_thread(_tg, text(zones._label(g), tf, kind, st, cur["c"], h1, az_txt), btn)
        n += 1
    return n


async def loop() -> None:
    await asyncio.sleep(40)
    while True:
        try:
            from services import rust_server
            if not await rust_server.handles("ma_touch"):     # 🦀 Rust 가 하고 있으면 쉼 (rust/server/src/matouch.rs)
                await check_once()
        except asyncio.CancelledError:
            raise
        except Exception as e:
            print(f"[ma_touch] 실패: {e}")
        await asyncio.sleep(LOOP_SEC)


# ══ 텔레그램 /장기 ═════════════════════════════════════════════════════
HELP = ("<i>/장기 켜기 · 끄기 · /장기 골드 3분 · /장기 나스닥 5분 · /장기 다가옴 0.3 (칸 · 0이면 끔)\n"
        "/장기 터치만 · 다가옴만 · 둘다 · /장기 1시간 끄기 · 켜기 (반대 방향도 알림) · /장기 새벽 끄기 · 켜기</i>")


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    from services import edge_table as E, zones
    w = (arg or "").split()
    head = ""
    if w and w[0] in ("켜기", "on"):
        save_cfg({"enabled": True})
    elif w and w[0] in ("끄기", "off"):
        save_cfg({"enabled": False})
    elif w and w[0] in ("다가옴", "near") and len(w) > 1:
        try:
            save_cfg({"near": float(w[1])})
        except ValueError:
            head = "숫자로 적어 주세요 (예: /장기 다가옴 0.3)\n"
    elif w and w[0] in ("터치만", "다가옴만", "둘다"):
        save_cfg({"stage": {"터치만": "touch", "다가옴만": "near", "둘다": "both"}[w[0]]})
    elif w and w[0] in ("1시간", "새벽") and len(w) > 1 and w[1] in ("켜기", "끄기"):
        save_cfg({"h1" if w[0] == "1시간" else "night": w[1] == "켜기"})
    elif w and E._gkey(w[0]):
        g = E._gkey(w[0])
        tf = {"3분": "M3", "3m": "M3", "m3": "M3", "5분": "M5", "5m": "M5", "m5": "M5"}.get(w[1].lower()) if len(w) > 1 else None
        c = cfg()
        if tf:
            save_cfg({"tf": {**c["tf"], g: tf}, "groups": c["groups"] if g in c["groups"] else c["groups"] + [g]})
        elif len(w) > 1 and w[1] == "빼기":
            save_cfg({"groups": [x for x in c["groups"] if x != g] or c["groups"]})
        else:
            head = "예: /장기 골드 3분 · /장기 나스닥 5분 · /장기 골드 빼기\n"
    elif w:
        head = "모르는 말이에요\n"
    c = cfg()
    tfs = " · ".join(f"{zones._label(g)} {TF_KR.get(c['tf'].get(g, 'M5'))}" for g in c["groups"])
    stage = {"both": "다가올 때 · 닿을 때", "near": "다가올 때만", "touch": "닿을 때만"}[c["stage"]]
    await live._send(client, token, cid, head +
                     f"🎯 <b>120이평 터치 알림 {'켜짐' if c['enabled'] else '꺼짐'}</b>\n"
                     f"{tfs} · {stage} (다가옴 {c['near']:g}칸)\n"
                     f"1시간 같은 방향만 {'켜짐' if c['h1'] else '꺼짐'} · 새벽 2~8시 쉼 {'켜짐' if c['night'] else '꺼짐'}\n" + HELP)
