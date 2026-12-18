"""이익 중 자동 스탑 - 본절 이동 + 트레일링 (SL 따라가기)

  1) 본절: 이익이 +1R 이 되면 SL 을 본절로 옮김 - 본절 = 진입가 + 수수료 · 스왑만큼 (닿아도 순손익 0 근처)
     수수료 = 진입 거래의 수수료 × 2 (나갈 때도 같은 만큼 낸다고 봄) + 수수료(fee) · 스왑은 손해일 때만
     R = 처음 본 SL 까지의 거리 (진입가 ↔ 손실 쪽 SL). SL 이 없으면 1시간봉 ATR(14) × r_atr_k (기본 1.5)
  2) 트레일링: 본절 뒤로는 '가장 좋았던 가격 - 1시간봉 ATR × trail_k (기본 1.5)' 를 따라감
     매수면 최고가에서 아래로, 매도면 최저가에서 위로 · SL 은 이익 쪽으로만 움직임 (손실 쪽으로는 절대 안 옮김)
  - 모든 포지션 (직접 건 SL 도 · 직접 진입 · 차트 주문 · 구간매매 모두) · TP 는 건드리지 않음
  - 한 번에 ATR × min_step_k (기본 0.1) 이상 나아갈 때만 옮김 (주문 서버에 너무 자주 보내지 않게)
  - 브로커 최소 거리(stops level) 보다 현재가에 가까우면 그만큼 띄워서 검
  - 본절로 옮길 때 알림 · 트레일링은 조용히 (설정 notify_trail 로 매번 알림)

기본: 꺼짐 (켜는 사람만). 설정 settings "trail_sl" {enabled, be_r, trail_k, r_atr_k, min_step_k, notify_trail}
텔레그램: /트레일 (/trail) 켜기 · 끄기 · 본절 1 · 거리 1.5 · 알림 켜기|끄기
계좌별 워커(trade_lock_worker.py)가 2초마다 확인 · 상태 data/trail_sl/<계좌id>.json {ticket: {r, best, be}}
"""
from __future__ import annotations

import json
import os

DEFAULTS = {"enabled": False, "be_r": 1.0, "trail_k": 1.5, "r_atr_k": 1.5, "min_step_k": 0.1, "notify_trail": False}


def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("trail_sl") or {}
    out = dict(DEFAULTS)
    out["enabled"] = bool(raw.get("enabled", DEFAULTS["enabled"]))
    out["notify_trail"] = bool(raw.get("notify_trail", DEFAULTS["notify_trail"]))
    for k, lo, hi in (("be_r", 0.2, 10.0), ("trail_k", 0.0, 10.0), ("r_atr_k", 0.3, 10.0), ("min_step_k", 0.0, 2.0)):
        try:
            out[k] = min(hi, max(lo, float(raw.get(k, DEFAULTS[k]))))
        except (TypeError, ValueError):
            pass
    return out


def save_cfg(patch: dict) -> dict:
    from services.settings_service import get_settings, update_settings
    cur = dict(get_settings().get("trail_sl") or {})
    cur.update(patch)
    update_settings({"trail_sl": cur})
    return cfg()


def _path(account_id: int) -> str:
    from services.settings_service import DATA_DIR
    return os.path.join(DATA_DIR, "trail_sl", f"{account_id}.json")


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


def step(is_buy: bool, o: float, cur: float, sl: float, rec: dict, atr: float, c: dict, gap: float,
         be_off: float = 0.0) -> tuple[float | None, str]:
    """한 포지션 한 번 확인 → (옮길 SL 또는 None, 'be' | 'trail' | '')
    rec 는 {r, best, be} - 여기서 best · be 를 고침 (r 은 처음 본 때 정해 둠)
    sl = 지금 SL (0 이면 없음) · gap = 현재가와 SL 사이 최소 거리
    be_off = 본절을 진입가에서 이익 쪽으로 띄우는 거리 (수수료 · 스왑을 가격으로 바꾼 것)"""
    sgn = 1 if is_buy else -1
    best = rec.get("best")
    rec["best"] = cur if best is None else (max(best, cur) if is_buy else min(best, cur))
    r = rec.get("r") or 0
    if r <= 0 or atr <= 0:
        return None, ""
    gain = (cur - o) * sgn                       # 지금 이익 거리
    if not rec.get("be") and gain < r * c["be_r"]:
        return None, ""                          # 아직 +1R 안 됨
    be = o + sgn * max(be_off, 0)                # 본절 (수수료 · 스왑 포함)
    cand = be
    kind = "trail" if rec.get("be") else "be"
    if c["trail_k"] > 0:
        t = rec["best"] - sgn * atr * c["trail_k"]
        if (t - cand) * sgn > 0:
            cand = t                             # 따라가는 자리가 본절보다 이익 쪽이면 그쪽
    lim = cur - sgn * gap                        # 현재가에 너무 붙지 않게
    if (cand - lim) * sgn > 0:
        cand = lim
    if sl and (cand - sl) * sgn <= max(atr * c["min_step_k"], 0):
        if not rec.get("be") and (sl - be) * sgn >= 0:
            rec["be"] = True                     # 이미 본절 이상에 SL 이 있음 (직접 옮겼음)
        return None, ""
    if (cand - be) * sgn < 0:
        return None, ""                          # 본절 아래 (현재가가 너무 가까움) - 아직 안 옮김
    return cand, kind


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    w = [x.rstrip("배R") if x[:1].isdigit() else x for x in (arg or "").split()]
    w = [x for x in w if x]
    try:
        if w[:1] in (["켜기"], ["on"]):
            save_cfg({"enabled": True})
        elif w[:1] in (["끄기"], ["off"]):
            save_cfg({"enabled": False})
        elif w[:1] in (["본절"], ["be"]) and len(w) > 1:
            save_cfg({"be_r": float(w[1])})
        elif w[:1] in (["거리"], ["trail"]) and len(w) > 1:
            save_cfg({"trail_k": float(w[1])})
        elif w[:1] in (["알림"], ["notify"]) and len(w) > 1:
            save_cfg({"notify_trail": w[1] in ("켜기", "on")})
    except ValueError:
        pass
    c = cfg()
    text = (f"🎯 <b>이익 중 자동 스탑 {'켜짐' if c['enabled'] else '꺼짐'}</b>\n"
            f"1) 이익이 <b>+{c['be_r']:g}R</b> 이 되면 SL 을 <b>본절</b>로 (진입가 + 수수료 · 스왑만큼 - 닿아도 순손익 0 근처)\n"
            f"   R = 처음 SL 까지 거리 (SL 이 없으면 1시간봉 ATR × {c['r_atr_k']:g})\n"
            + (f"2) 그 뒤로는 가장 좋았던 가격에서 <b>1시간봉 ATR × {c['trail_k']:g}</b> 뒤를 따라감\n" if c["trail_k"] > 0
               else "2) 트레일링 꺼짐 - 본절 이동만\n")
            + "• 모든 포지션 · SL 은 이익 쪽으로만 · TP 는 그대로\n"
            f"• 알림: 본절 이동 때 {'· 트레일링 때마다' if c['notify_trail'] else '(트레일링은 조용히)'}\n"
            "\n<i>/트레일 켜기 · 끄기 · /트레일 본절 1 · /트레일 거리 1.5 (0 = 본절만) · /트레일 알림 켜기 · 끄기</i>")
    await live._send(client, token, cid, text)
