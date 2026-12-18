"""오늘 목표 이익 잠금 - 그날 이익이 목표(R)에 닿으면 다음 거래일까지 새 진입 차단 (잘한 날 지키기)

  R = 그날 시작 평가금의 1% (일일 손실 한도와 같은 기준 · 입출금은 빼고 셈)
  이익 = 지금 평가금 - 기준 (들고 있는 포지션의 평가손익 포함)
  - 목표 이상이 10초 계속되면 → 다음 거래일 시작(한국 07:00 / 08:00)까지 새 진입 잠금 (문구로 풀 수 없음) · 대기 주문 취소
  - 들고 있는 포지션은 그대로 (이익 중 자동 스탑 /트레일 을 같이 켜 두면 지키기 쉬움)
  - 잠금 칸은 일일 손실 한도와 같은 칸 (관리 화면 '손실 한도 잠금 풀기' 버튼으로 풀 수 있음)
  - 실제 확인 · 잠금은 계좌 워커의 일일 손실 확인(trade_lock_worker.py _loss_limit_loop)이 같이 함

기본: 꺼짐. 설정 settings "profit_lock" {enabled, target_r(기본 3)}
텔레그램: /목표 (/target) · /목표 켜기 · 끄기 · /목표 3 (3R 로 바꾸기)
"""
from __future__ import annotations

DEFAULTS = {"enabled": False, "target_r": 3.0}


def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("profit_lock") or {}
    out = dict(DEFAULTS)
    out["enabled"] = bool(raw.get("enabled", DEFAULTS["enabled"]))
    try:
        out["target_r"] = min(100.0, max(0.1, float(raw.get("target_r", DEFAULTS["target_r"]))))
    except (TypeError, ValueError):
        pass
    return out


def save_cfg(patch: dict) -> dict:
    from services.settings_service import get_settings, update_settings
    cur = dict(get_settings().get("profit_lock") or {})
    cur.update(patch)
    update_settings({"profit_lock": cur})
    return cfg()


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    w = [x.rstrip("R%r") if x[:1].isdigit() else x for x in (arg or "").split()]
    w = [x for x in w if x]
    msg = ""
    try:
        if w[:1] in (["켜기"], ["켜"], ["on"]):
            save_cfg({"enabled": True})
        elif w[:1] in (["끄기"], ["꺼"], ["off"]):
            save_cfg({"enabled": False})
            msg = "\n<i>오늘 이미 걸린 잠금은 그대로예요 (다음 거래일에 풀림)</i>"
        elif w and w[0].replace(".", "", 1).isdigit():
            save_cfg({"target_r": float(w[0]), **({"enabled": True} if len(w) > 1 and w[1] in ("켜기", "on") else {})})
    except ValueError:
        pass
    c = cfg()
    lines = [f"🎯 <b>오늘 목표 이익 잠금 {'켜짐' if c['enabled'] else '꺼짐'}</b> · 목표 <b>+{c['target_r']:g}R</b>",
             f"그날 이익이 +{c['target_r']:g}R (시작 평가금의 {c['target_r']:g}%) 에 닿으면 다음 거래일까지 새 진입을 막아요",
             "들고 있는 포지션 평가손익도 포함 · 지금 포지션은 그대로 · 문구로 풀 수 없음", ""]
    try:
        from sqlalchemy import select
        from db.models.account import Account
        from db.session import AsyncSessionLocal
        from services import loss_limit as LL
        from datetime import datetime
        from zoneinfo import ZoneInfo
        day = LL.trading_day(datetime.now(ZoneInfo("Asia/Seoul")))
        async with AsyncSessionLocal() as db:
            accs = (await db.execute(select(Account))).scalars().all()
        for a in accs:
            if getattr(a, "archived", False):
                continue
            st = LL.read_state(a.id)
            if st.get("day") != day or "pct" not in st:
                continue
            r = -float(st.get("pct") or 0)
            bar = "🔒 오늘 잠김" if st.get("profit_locked") else f"목표까지 {max(0.0, c['target_r'] - r):.1f}R"
            lines.append(f"• {a.account_number}: 오늘 {r:+.1f}R · {bar}")
    except Exception as e:
        print(f"[profit_lock] 계좌 목록 실패: {e}")
    lines.append("\n<i>/목표 켜기 · 끄기 · /목표 3 (3R 로 바꾸기)</i>" + msg)
    await live._send(client, token, cid, "\n".join(lines))
