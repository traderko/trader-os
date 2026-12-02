"""평가손실 경고 - 들고 있는 포지션의 평가손실이 잔고의 정한 % 를 넘을 때마다 알림 (청산은 안 함)

알림은 지침 규칙 'float_loss'(services/guidelines.py 주기 확인 20초마다)가 보냄. 설정은 관리 화면 지침 탭과 같은 곳
  평가손실 % = (평가금 - 잔고) ÷ 잔고 (스왑 포함, 그 계좌 포지션 전부 · SL 이 있어도)
  단계마다 한 번 - 단계 아래로 내려갔다가 다시 넘으면 또 (repeat 분마다 다시, 0 = 한 번만)

텔레그램 /손실률 (/lossrate)
  /손실률                 : 지금 설정 · 계좌별 평가손실
  /손실률 5 10 20         : 단계 바꾸기 (0.5~100, 최대 6개)
  /손실률 끄기 | 켜기
  /손실률 다시 10         : 그 단계 위에 있는 동안 10분마다 다시 (0 = 한 번만)
"""
from __future__ import annotations

import asyncio
import html

DEFAULT_LEVELS = [5, 10, 20]


def cfg() -> dict:
    from services.settings_service import get_settings
    g = get_settings().get("guidelines") or {}
    r = (g.get("rules") or {}).get("float_loss") or {}
    lv = []
    for v in r.get("levels") or DEFAULT_LEVELS:
        try:
            f = float(v)
        except (TypeError, ValueError):
            continue
        if 0 < f <= 100:
            lv.append(f)
    return {"enabled": bool(r.get("enabled", True)) and bool(g.get("enabled", True)),
            "rule_on": bool(r.get("enabled", True)), "all_on": bool(g.get("enabled", True)),
            "levels": sorted(set(lv))[:6] or DEFAULT_LEVELS, "repeat": int(r.get("repeat", 0) or 0)}


def save_cfg(patch: dict) -> dict:
    from services.settings_service import get_settings, update_settings
    g = dict(get_settings().get("guidelines") or {})
    rules = dict(g.get("rules") or {})
    r = dict(rules.get("float_loss") or {})
    r.update(patch)
    rules["float_loss"] = r
    update_settings({"guidelines": {**g, "rules": rules}})
    return cfg()


async def cmd(live, client, token, cid: str, arg: str) -> None:
    words = (arg or "").replace(",", " ").replace("%", " ").split()
    if words and words[0] in ("끄기", "off"):
        save_cfg({"enabled": False})
    elif words and words[0] in ("켜기", "on"):
        save_cfg({"enabled": True})
    elif words and words[0] in ("다시", "repeat"):
        try:
            save_cfg({"repeat": max(0, min(240, int(float(words[1]))))})
        except (IndexError, ValueError):
            pass
    elif words:
        nums = []
        for w in words:
            try:
                nums.append(float(w))
            except ValueError:
                pass
        nums = sorted({n for n in nums if 0.5 <= n <= 100})[:6]
        if nums:
            save_cfg({"levels": nums, "enabled": True})
    from services.withdraw_notice import _accounts
    from services.worker_client import worker_get
    c = cfg()
    lines = [f"📉 평가손실 경고 <b>{'켜짐' if c['enabled'] else '꺼짐'}</b> · 잔고의 "
             + " · ".join(f"{v:g}%" for v in c["levels"]) + " 넘으면 알림 (청산은 안 함)"
             + (f" · 그 위에 있는 동안 {c['repeat']}분마다 다시" if c["repeat"] else " · 단계마다 한 번")
             + ("" if c["all_on"] else "\n(지침 알림 전체가 꺼져 있어 안 옴 - 관리 화면 지침 탭)")]
    for acc in await _accounts():
        try:
            info = await asyncio.wait_for(worker_get(acc.id, "/account-info"), 5)
            bal, eq = float(info.get("balance") or 0), float(info.get("equity") or 0)
            fl = eq - bal
            lines.append(f"{html.escape(str(acc.account_number))}: 지금 평가손익 {fl:+,.2f}"
                         + (f" (잔고의 {fl / bal * 100:+.1f}%)" if bal > 0 else ""))
        except Exception:
            lines.append(f"{html.escape(str(acc.account_number))}: MT5 연결 안 됨")
    lines.append("<i>바꾸기: /손실률 5 10 20 · /손실률 끄기 · 켜기 · /손실률 다시 10 (분, 0 = 한 번만)</i>")
    await live._send(client, token, cid, "\n".join(lines))
