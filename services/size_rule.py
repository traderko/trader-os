"""비중 1% 규칙 (김직선 절대규칙 '비중 1% · 손절 10%' 의 앞쪽 절반)

1% = 한 칸이 반대로 가면 잔고의 1% 를 잃는 크기. 한 칸: 골드 10 · 나스닥 100 · 오일 1 포인트
  예) 잔고 $1,000 → 골드 0.01lot · 나스닥 0.1lot
진입 알림에 '이번 진입이 1% 기준의 몇 배인지 · 한 칸 밀리면 잔고 몇 %' 를 붙임 (구간매매 주문 제외)
  - 기준의 1.5배를 넘으면 ⚠️ · 잔고가 작아 최소 랏도 1% 를 넘으면 그렇게 알려 줌
  - 같은 방향 전체(이미 든 것 포함)가 한 칸에 몇 % 인지도
손절 10% (묶음 전체) 는 /자동손절 묶음 10 이 맡음 (services/auto_sl.py)
설정 settings "size_rule" {enabled(기본 켜짐), pct(기본 1)} · 텔레그램 /비중 켜기 · 끄기 · 기준 1
"""
from __future__ import annotations

STEP = {"gold": 10.0, "nasdaq": 100.0, "oil": 1.0}      # 한 칸 (포인트)
LABEL = {"gold": "골드", "nasdaq": "나스닥", "oil": "오일"}
MIN_LOT = {"nasdaq": 0.1}                # 종목 최소 랏 (없으면 0.01)
WARN_X = 1.5


def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("size_rule") or {}
    try:
        pct = min(10.0, max(0.1, float(raw.get("pct", 1.0))))
    except (TypeError, ValueError):
        pct = 1.0
    return {"enabled": bool(raw.get("enabled", True)), "pct": pct}


def save_cfg(patch: dict) -> dict:
    from services.settings_service import get_settings, update_settings
    cur = dict(get_settings().get("size_rule") or {})
    cur.update(patch)
    update_settings({"size_rule": cur})
    return cfg()


def text(g: str, vol: float, balance: float, cs: float, pct: float = 1.0, side_vol: float | None = None) -> str | None:
    """진입 알림에 붙일 문구 (순수 계산 - 테스트용). cs = 1lot 이 가격 1 움직일 때 손익 (계약 크기)"""
    step = STEP.get(g)
    if not step or balance <= 0 or cs <= 0 or vol <= 0:
        return None
    unit = balance * pct / 100 / (step * cs)                 # 1% 기준 랏
    per_lot_step = step * cs                                  # 1lot 이 한 칸에 잃는 돈
    loss = vol * per_lot_step
    x = vol / unit
    out = [f"⚖️ 비중: 이번 {vol:g}lot = {pct:g}% 기준 {unit:.3f}lot 의 {x:.1f}배 · "
           f"{LABEL[g]} {step:g}포인트 밀리면 -${loss:,.2f} (잔고 {loss / balance * 100:.1f}%)"]
    if side_vol and side_vol > vol + 1e-9:
        out.append(f"같은 방향 전체 {side_vol:g}lot · {step:g}포인트에 잔고 {side_vol * per_lot_step / balance * 100:.1f}%")
    ml = MIN_LOT.get(g, 0.01)
    if unit < ml:
        out.append(f"잔고 ${balance:,.0f} 에서는 최소 랏 {ml:g}lot 도 {ml * per_lot_step / balance * 100:.1f}% 예요 "
                   f"({pct:g}% 를 지키려면 잔고 ${ml * per_lot_step * 100 / pct:,.0f} 이상).")
    if x > WARN_X and vol > ml + 1e-9:
        out.append(f"⚠️ {pct:g}% 규칙보다 {x:.1f}배 커요 - 손절 10% 까지 버틸 칸이 그만큼 줄어요. 다음 진입은 {max(unit, ml):.2f}lot 으로.")
    return "\n".join(out)


async def entry_note(account_id: int, symbol: str, side: str, vol: float, positions: list[dict]) -> str | None:
    c = cfg()
    if not c["enabled"]:
        return None
    from services import symbols, equity_log
    gi = symbols.group_of(symbol)
    g = gi and gi.get("key")
    if g not in STEP:
        return None
    e = equity_log.latest(account_id)
    bal = float(e["balance"]) if e else 0.0
    cs = next((float(p["contract_size"]) for p in positions if p.get("contract_size")), None) or float(gi.get("point") or 0)
    t = 0 if side.upper() == "BUY" else 1
    side_vol = sum(float(p.get("volume") or 0) for p in positions if p.get("type") == t) or None
    return text(g, vol, bal, cs, c["pct"], side_vol)


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    w = [x.rstrip("%") for x in (arg or "").split()]
    try:
        if w and w[0] in ("켜기", "on"):
            save_cfg({"enabled": True})
        elif w and w[0] in ("끄기", "off"):
            save_cfg({"enabled": False})
        elif w and w[0] in ("기준", "pct") and len(w) > 1:
            save_cfg({"pct": float(w[1])})
    except ValueError:
        pass
    c = cfg()
    from services import equity_log
    from db.session import AsyncSessionLocal
    lines = [f"⚖️ <b>비중 {c['pct']:g}% 규칙 {'켜짐' if c['enabled'] else '꺼짐'}</b>",
             f"{c['pct']:g}% = 한 칸(골드 10 · 나스닥 100 · 오일 1포인트)이 반대로 가면 잔고의 {c['pct']:g}% 를 잃는 크기",
             "진입 알림에 '이번 진입이 기준의 몇 배인지 · 한 칸 밀리면 잔고 몇 %' 가 붙어요 (1.5배 넘으면 ⚠️)", ""]
    try:
        from sqlalchemy import select
        from db.models.account import Account
        async with AsyncSessionLocal() as db:
            accs = (await db.execute(select(Account))).scalars().all()
        for a in accs:
            if getattr(a, "archived", False):
                continue
            e = equity_log.latest(a.id)
            if not e or not e.get("balance"):
                continue
            b = float(e["balance"])
            lines.append(f"• {a.account_number}: 잔고 ${b:,.0f} → 골드 {b * c['pct'] / 100 / 1000:.3f}lot · 나스닥 {b * c['pct'] / 100 / 100:.2f}lot")
    except Exception as ex:
        print(f"[size_rule] 계좌 목록 실패: {ex}")
    lines += ["", "손절 10%(묶음 전체)는 <code>/자동손절 묶음 10</code>",
              "<i>바꾸기: /비중 켜기 · 끄기 · /비중 기준 1</i>"]
    await live._send(client, token, cid, "\n".join(lines))
