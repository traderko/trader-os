"""자동 손절 (자동 SL) - SL 없이 진입하면 서버가 진입 직후 그 포지션에 SL 을 걸어 줌

  폭 정하기 (권장 방식 · ATR + 계좌 %):
    1) 기본 거리 = 1시간봉 ATR(14) × 배수 (기본 1.5) - 시장이 거칠면 넓게, 조용하면 좁게
    2) 그 거리에서 손실이 잔고의 '최대 %'(기본 3%)를 넘으면 3% 가 되는 거리로 좁힘
    3) 좁힌 거리가 ATR × 0.5 보다 짧으면 '랏이 너무 크다' 경고 (SL 이 잡음에 털릴 만큼 크게 들어감)
  - 진입하고 '대기' 초(기본 10초)가 지나도 SL 이 없는 포지션에만 검. 직접 건 SL 은 건드리지 않음
  - 이미 그 SL 거리보다 더 손실 중이면 걸지 않고 알림만 (걸면 바로 청산되므로) - 마지막 방어선은 /손절없음
  - 손실 계산은 MT5 order_calc_profit (종목 · 계좌 통화 그대로)
  - 포지션마다 한 번만 (실패하면 1분 뒤 다시, 3번까지)
  합계 위험 (같은 종목 · 같은 방향 묶음):
  - 다다다로 여러 번 들어가도 '그 묶음 SL 이 모두 걸리면 잃는 돈' 이 잔고의 '합계 %'(기본 5%) 를 넘지 않게
    새 포지션의 SL 을 좁힘 (이미 SL 있는 포지션들의 위험을 먼저 빼고 남은 만큼만)
  - 남은 한도가 너무 적어 ATR × 0.25 보다 좁아지면 그 거리에 걸고 '⚠️ 합계 위험 초과 · 더 들어가지 마세요'
  - 본절 위로 옮긴 SL(이익 확보)은 위험 0 으로 침 → 불타기는 앞 포지션 SL 을 올리면 계속 탈 수 있음
  묶음 손절 모드 (/자동손절 묶음 - 김직선 '비중 1% · 손절 10%' 구간매매용):
  - 포지션마다 따로 거는 대신, 같은 종목 · 같은 방향 묶음 전체에 '하나의 손절 가격'을 같이 걺
  - 그 가격에 닿으면 묶음 전체 손실 = 잔고의 '합계 %'(예 10%) 가 되도록 계산 (직접 건 SL 은 그대로 두고 그 위험을 먼저 뺌)
  - 1% 씩 구간을 더 들어갈 때마다 손절 가격이 가까워짐 → 더 들어갈 자리가 몇 칸 남았는지 알림에 보임
  - 이미 그 가격을 지났으면 걸지 않고 알림만 (자동 청산은 안 함)
  - 서버가 건 SL 만 옮김. 직접 SL 을 바꾸면(예: 본절 위로) 그 포지션은 손대지 않고, 이익 확보 SL 은 위험 0 으로 침

기본: 꺼짐 (켜는 사람만). 설정 settings "auto_sl" {enabled, delay_sec, atr_k, max_pct, small_k}
텔레그램: /자동손절 (/autosl) 켜기 · 끄기 · 배수 1.5 · 최대 3 · 대기 10
계좌별 워커(trade_lock_worker.py)가 2초마다 확인
상태: data/auto_sl/<계좌id>.json  {ticket: {"tries": n, "next": ts, "done": bool}}
"""
from __future__ import annotations

import json
import os

DEFAULTS = {"enabled": False, "delay_sec": 10, "atr_k": 1.5, "max_pct": 3.0, "small_k": 0.5, "group_pct": 5.0, "mode": "each"}
FLOOR_K = 0.25               # 합계 한도로 좁혀도 이보다 좁게는 안 걸음 (ATR 배수) - 너무 좁으면 바로 털림
RETRY_SEC = 60
MAX_TRIES = 3


def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("auto_sl") or {}
    out = dict(DEFAULTS)
    out["enabled"] = bool(raw.get("enabled", DEFAULTS["enabled"]))
    for k, lo, hi in (("atr_k", 0.3, 10.0), ("max_pct", 0.2, 50.0), ("small_k", 0.0, 5.0), ("group_pct", 0.0, 100.0)):
        try:
            out[k] = min(hi, max(lo, float(raw.get(k, DEFAULTS[k]))))
        except (TypeError, ValueError):
            pass
    out["mode"] = "group" if raw.get("mode") == "group" else "each"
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


def group_risk(items: list[tuple[bool, float, float, float]]) -> float:
    """같은 종목 · 같은 방향 포지션들의 SL 이 모두 걸리면 잃는 돈 [(매수?, 진입가, SL, 1당 손실)] - 이익 확보 SL 은 0"""
    tot = 0.0
    for is_buy, o, sl, lpu in items:
        if sl:
            tot += max(0.0, (o - sl if is_buy else sl - o) * lpu)
    return tot


def group_stop(is_buy: bool, managed: list[tuple[float, float]], budget: float) -> float | None:
    """묶음 손절 가격 (순수 계산 - 테스트용). managed = [(진입가, 1당 손실)] - 서버가 SL 을 맡은 포지션들
    budget = 이 포지션들이 그 가격에서 다 같이 잃어도 되는 돈. 돌려줌: 손절 가격 (못 구하면 None)"""
    w = sum(l for _, l in managed)
    if w <= 0 or budget <= 0:
        return None
    m = sum(o * l for o, l in managed)
    return (m - budget) / w if is_buy else (m + budget) / w


def plan(is_buy: bool, open_price: float, now_price: float, atr: float, loss_per_unit: float,
         balance: float, c: dict, min_gap: float = 0.0, other_risk: float = 0.0) -> dict:
    """SL 가격 정하기 (순수 계산 - 테스트용)
    loss_per_unit = 가격이 1 만큼 반대로 갈 때 이 포지션 손실 (계좌 통화)
    other_risk = 같은 종목 · 같은 방향의 다른 포지션들이 SL 에 다 걸리면 잃는 돈
    돌려줌: {"sl": 가격|None, "dist": 거리, "capped": 3% 로 좁혔나, "small": 랏이 너무 큰가,
             "grouped": 합계 한도로 좁혔나, "over": 합계 한도 초과, "why": 못 거는 이유}"""
    dist = c["atr_k"] * atr
    capped = grouped = over = False
    if loss_per_unit > 0 and balance > 0:
        cap = c["max_pct"] / 100 * balance / loss_per_unit
        if cap < dist:
            dist, capped = cap, True
        gp = c.get("group_pct", 0) or 0
        if gp > 0:
            room = gp / 100 * balance - other_risk          # 합계 한도에서 남은 돈
            gcap = max(room, 0.0) / loss_per_unit
            if gcap < dist:
                dist, grouped = gcap, True
                if dist < FLOOR_K * atr:                    # 너무 좁으면 바로 털리니 최소 거리에 걸고 경고
                    dist, over = FLOOR_K * atr, True
    small = (capped or grouped) and not over and dist < c["small_k"] * atr
    sl = open_price - dist if is_buy else open_price + dist
    # 이미 SL 너머(또는 거의 닿음)면 걸 수 없음 - 걸면 바로 청산
    if (is_buy and now_price - sl <= min_gap) or (not is_buy and sl - now_price <= min_gap):
        return {"sl": None, "dist": dist, "capped": capped, "small": small, "grouped": grouped, "over": over, "why": "already_past"}
    return {"sl": sl, "dist": dist, "capped": capped, "small": small, "grouped": grouped, "over": over, "why": ""}


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    # '1.5배' · '3%' · '10초' 의 단위만 떼고 읽음 ('배수' 같은 단어는 그대로)
    w = [x.rstrip("배%초") if x[:1].isdigit() else x for x in (arg or "").split()]
    w = [x for x in w if x]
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
            elif w[0] in ("합계", "group") and len(w) > 1:
                save_cfg({"group_pct": float(w[1])})
            elif w[0] in ("묶음", "group_mode", "구간"):
                save_cfg({"mode": "group", **({"group_pct": float(w[1])} if len(w) > 1 else {})})
            elif w[0] in ("개별", "each"):
                save_cfg({"mode": "each"})
            elif w[0] in ("대기", "wait") and len(w) > 1:
                save_cfg({"delay_sec": int(float(w[1]))})
        except ValueError:
            pass
    c = cfg()
    if c["mode"] == "group":
        text = (f"🛡 <b>자동 손절 {'켜짐' if c['enabled'] else '꺼짐'}</b> · <b>묶음 손절 모드</b>\n"
                f"같은 종목 · 같은 방향 포지션 전체에 <b>하나의 손절 가격</b>을 같이 겁니다\n"
                f"• 그 가격에 닿으면 묶음 전체 손실 = 잔고의 <b>{c['group_pct']:g}%</b>\n"
                f"• 구간을 더 들어갈 때마다 손절 가격이 가까워져요 - 알림에 '남은 거리'가 보입니다\n"
                f"• 진입하고 {c['delay_sec']}초 안에 직접 SL 을 걸면 그 포지션은 손대지 않음 (그 위험은 먼저 뺌)\n"
                f"• 이미 그 가격을 지났으면 걸지 않고 알림만\n\n"
                "<i>바꾸기: /자동손절 합계 10 · /자동손절 개별 (포지션마다 ATR 방식) · /자동손절 켜기 · 끄기 · 대기 10</i>")
        await live._send(client, token, cid, text)
        return
    text = (f"🛡 <b>자동 손절 {'켜짐' if c['enabled'] else '꺼짐'}</b>\n"
            f"SL 없이 진입하면 <b>{c['delay_sec']}초</b> 뒤 서버가 SL 을 걸어 줍니다\n"
            f"• 거리 = 1시간봉 ATR × <b>{c['atr_k']:g}</b>\n"
            f"• 그 거리에서 손실이 잔고의 <b>{c['max_pct']:g}%</b> 를 넘으면 {c['max_pct']:g}% 가 되는 거리로 좁힘\n"
            f"• 좁힌 거리가 ATR × {c['small_k']:g} 보다 짧으면 '랏이 너무 큼' 경고\n"
            + (f"• 같은 종목 · 같은 방향 묶음의 <b>합계 위험</b>(SL 이 다 걸리면 잃는 돈)이 잔고의 <b>{c['group_pct']:g}%</b> 를 넘지 않게 새 포지션 SL 을 좁힘 (다다다 대비)\n"
               if c.get("group_pct") else "• 합계 위험 한도: 꺼짐\n")
            + "• 직접 건 SL 은 건드리지 않음 · 이미 그 거리보다 더 손실 중이면 걸지 않고 알림만\n\n"
            "<i>바꾸기: /자동손절 켜기 · 끄기 · /자동손절 배수 0.6 · /자동손절 최대 3 · /자동손절 합계 5 (0 = 끄기) · /자동손절 대기 10\n"
            "구간매매(비중 1% · 손절 10%)면: /자동손절 묶음 10</i>")
    await live._send(client, token, cid, text)
