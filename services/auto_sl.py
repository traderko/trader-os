"""자동 손절 (자동 SL) - SL 없이 진입하면 서버가 진입 직후 그 포지션에 SL 을 걸어 줌

  폭 정하기 (권장 방식 · ATR + 계좌 %):
    1) 기본 거리 = 1시간봉 ATR(14) × 배수 (기본 1.5) - 시장이 거칠면 넓게, 조용하면 좁게
    2) 그 거리에서 손실이 잔고의 '최대 %'(기본 3%)를 넘으면 3% 가 되는 거리로 좁힘
    3) 좁힌 거리가 ATR × 0.5 보다 짧으면 '랏이 너무 크다' 경고 (SL 이 잡음에 털릴 만큼 크게 들어감)
  - 진입하고 '대기' 초(기본 10초)가 지나도 SL 이 없는 포지션에만 검. 직접 건 SL 은 건드리지 않음
  - 이미 그 SL 거리보다 더 손실 중이면 걸지 않고 알림만 (걸면 바로 청산되므로) - 마지막 방어선은 /손절없음
  - 손실 계산은 MT5 order_calc_profit (종목 · 계좌 통화 그대로)
  - 포지션마다 한 번만 (실패하면 1분 뒤 다시, 3번까지)

기본: 꺼짐 (켜는 사람만). 설정 settings "auto_sl" {enabled, delay_sec, atr_k, max_pct, small_k}
텔레그램: /자동손절 (/autosl) 켜기 · 끄기 · 배수 1.5 · 최대 3 · 대기 10
계좌별 워커(trade_lock_worker.py)가 2초마다 확인
상태: data/auto_sl/<계좌id>.json  {ticket: {"tries": n, "next": ts, "done": bool}}
"""
from __future__ import annotations

import json
import os

DEFAULTS = {"enabled": False, "delay_sec": 10, "atr_k": 1.5, "max_pct": 3.0, "small_k": 0.5}
RETRY_SEC = 60
MAX_TRIES = 3


def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("auto_sl") or {}
    out = dict(DEFAULTS)
    out["enabled"] = bool(raw.get("enabled", DEFAULTS["enabled"]))
    for k, lo, hi in (("atr_k", 0.3, 10.0), ("max_pct", 0.2, 50.0), ("small_k", 0.0, 5.0)):
        try:
            out[k] = min(hi, max(lo, float(raw.get(k, DEFAULTS[k]))))
        except (TypeError, ValueError):
            pass
    try:
        out["delay_sec"] = min(600, max(0, int(raw.get("delay_sec", DEFAULTS["delay_sec"]))))
    except (TypeError, ValueError):
        pass
    return out


def save_cfg(patch: dict) -> dict:
    from services.settings_service import get_settings, update_settings
    cur = dict(get_settings().get("auto_sl") or {})
    cur.update(patch)
    update_settings({"auto_sl": cur})
    return cfg()


def _path(account_id: int) -> str:
    from services.settings_service import DATA_DIR
    return os.path.join(DATA_DIR, "auto_sl", f"{account_id}.json")


def read_state(account_id: int) -> dict:
    try:
        with open(_path(account_id), encoding="utf-8") as f:
            return json.load(f)
    except (OSError, ValueError):
        return {}


def write_state(account_id: int, st: dict) -> None:
    p = _path(account_id)
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p + ".tmp", "w", encoding="utf-8") as f:
        json.dump(st, f, ensure_ascii=False)
    os.replace(p + ".tmp", p)


def atr14(rates) -> float | None:
    """끝난 1시간봉들(오래된 것 → 최근, high/low/close)로 ATR(14) - 단순 평균"""
    if rates is None or len(rates) < 15:
        return None
    trs = []
    for i in range(1, len(rates)):
        h, l, pc = float(rates[i]["high"]), float(rates[i]["low"]), float(rates[i - 1]["close"])
        trs.append(max(h - l, abs(h - pc), abs(l - pc)))
    trs = trs[-14:]
    return sum(trs) / len(trs) if trs else None


def plan(is_buy: bool, open_price: float, now_price: float, atr: float, loss_per_unit: float,
         balance: float, c: dict, min_gap: float = 0.0) -> dict:
    """SL 가격 정하기 (순수 계산 - 테스트용)
    loss_per_unit = 가격이 1 만큼 반대로 갈 때 이 포지션 손실 (계좌 통화)
    돌려줌: {"sl": 가격|None, "dist": 거리, "capped": 3% 로 좁혔나, "small": 랏이 너무 큰가, "why": 못 거는 이유}"""
    dist = c["atr_k"] * atr
    capped = False
    if loss_per_unit > 0 and balance > 0:
        cap = c["max_pct"] / 100 * balance / loss_per_unit
        if cap < dist:
            dist, capped = cap, True
    small = capped and dist < c["small_k"] * atr
    sl = open_price - dist if is_buy else open_price + dist
    # 이미 SL 너머(또는 거의 닿음)면 걸 수 없음 - 걸면 바로 청산
    if (is_buy and now_price - sl <= min_gap) or (not is_buy and sl - now_price <= min_gap):
        return {"sl": None, "dist": dist, "capped": capped, "small": small, "why": "already_past"}
    return {"sl": sl, "dist": dist, "capped": capped, "small": small, "why": ""}


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    w = (arg or "").replace("%", " ").replace("배", " ").replace("초", " ").split()
    if w:
        try:
            if w[0] in ("켜기", "on"):
                save_cfg({"enabled": True})
            elif w[0] in ("끄기", "off"):
                save_cfg({"enabled": False})
            elif w[0] in ("배수", "atr") and len(w) > 1:
                save_cfg({"atr_k": float(w[1])})
            elif w[0] in ("최대", "max") and len(w) > 1:
                save_cfg({"max_pct": float(w[1])})
            elif w[0] in ("대기", "wait") and len(w) > 1:
                save_cfg({"delay_sec": int(float(w[1]))})
        except ValueError:
            pass
    c = cfg()
    text = (f"🛡 <b>자동 손절 {'켜짐' if c['enabled'] else '꺼짐'}</b>\n"
            f"SL 없이 진입하면 <b>{c['delay_sec']}초</b> 뒤 서버가 SL 을 걸어 줍니다\n"
            f"• 거리 = 1시간봉 ATR × <b>{c['atr_k']:g}</b>\n"
            f"• 그 거리에서 손실이 잔고의 <b>{c['max_pct']:g}%</b> 를 넘으면 {c['max_pct']:g}% 가 되는 거리로 좁힘\n"
            f"• 좁힌 거리가 ATR × {c['small_k']:g} 보다 짧으면 '랏이 너무 큼' 경고\n"
            "• 직접 건 SL 은 건드리지 않음 · 이미 그 거리보다 더 손실 중이면 걸지 않고 알림만\n\n"
            "<i>바꾸기: /자동손절 켜기 · 끄기 · /자동손절 배수 1.5 · /자동손절 최대 3 · /자동손절 대기 10</i>")
    await live._send(client, token, cid, text)
