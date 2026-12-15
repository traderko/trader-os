"""손실회피 체크 알림의 [예 / 아니오] 버튼 - 누른 답을 그 진입의 거래들에 저장 (웹 거래내역에 🧠 로 표시)

버튼 데이터:  la:<거래 번호들>:<y | n>      (번호들은 services/telegram_tags.py 의 ids_token 방식, 64바이트 안)
저장 값 (trades.loss_aversion):  'ask' 알림만 감(답 없음) · 'yes' 예 - 잃기 싫어서 들어감 · 'no' 아니오 - 계획대로
  - 0.5랏씩 나눠 들어간 진입은 알림 뒤에 이어 체결된 것까지 한꺼번에 (직전 체결에서 entry_gap_sec 안으로 이어진 것)
  - 답은 다시 눌러 바꿀 수 있음
"""
from __future__ import annotations

from datetime import timedelta

from sqlalchemy import select, update

VALUE = {"y": "yes", "n": "no"}
LABEL = {"yes": "예 (잃기 싫어서)", "no": "아니오 (계획대로)"}


async def _expand(db, ids: list[int]) -> list[int]:
    """알림에 담긴 거래 + 이어서 체결된 같은 종목·방향 거래 (한 번의 진입)"""
    from db.models.trade import Trade
    from services.guidelines import entry_gap
    base = (await db.execute(select(Trade).where(Trade.id.in_(ids)))).scalars().all()
    if not base:
        return []
    out = {t.id for t in base}
    gap = timedelta(seconds=entry_gap())
    for acc, sym, pos in {(t.account_id, t.symbol, t.position) for t in base}:
        start = min(t.open_time for t in base if (t.account_id, t.symbol, t.position) == (acc, sym, pos) and t.open_time)
        rows = (await db.execute(select(Trade).where(
            Trade.account_id == acc, Trade.symbol == sym, Trade.position == pos,
            Trade.open_time >= start, Trade.open_time <= start + timedelta(hours=6)).order_by(Trade.open_time))).scalars().all()
        last = None
        for t in rows:
            if last is None or t.open_time - last <= gap:
                out.add(t.id)
                last = t.open_time
            else:
                break
    return sorted(out)


def _markup(tok: str, chosen: str | None) -> dict:
    mark = lambda v: ("✅ " if chosen == v else "")
    return {"inline_keyboard": [[
        {"text": mark("yes") + LABEL["yes"], "callback_data": f"la:{tok}:y"},
        {"text": mark("no") + LABEL["no"], "callback_data": f"la:{tok}:n"}]]}


async def button(live, client, token, chat_id: str, data: str, message: dict) -> str:
    from db.models.trade import Trade
    from db.session import AsyncSessionLocal
    from services.telegram_tags import _decode
    parts = data.split(":")
    if len(parts) != 3 or parts[2] not in VALUE:
        return "알 수 없는 버튼입니다"
    tok, val = parts[1], VALUE[parts[2]]
    ids = _decode(tok)
    if not ids:
        return "거래 번호를 읽지 못했습니다"
    async with AsyncSessionLocal() as db:
        ids = await _expand(db, ids)
        if not ids:
            return "거래를 찾지 못했습니다 (지워졌을 수 있어요)"
        await db.execute(update(Trade).where(Trade.id.in_(ids)).values(loss_aversion=val))
        await db.commit()
    try:                                   # 고른 쪽에 ✅ (다시 눌러 바꿀 수 있음)
        await live._call(client, token, "editMessageReplyMarkup", chat_id=chat_id, message_id=message.get("message_id"),
                         reply_markup=_markup(tok, val))
    except Exception as e:
        print(f"[la_answer] 버튼 갱신 실패 (무시): {e}")
    return f"🧠 '{'예' if val == 'yes' else '아니오'}'로 기록했어요 - 거래내역에 표시됩니다"
