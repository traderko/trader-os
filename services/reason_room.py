"""📝 근거방 - 진입 · 청산할 때 '근거'만 짧게 따로 받는 텔레그램 대화방

메인 대화방은 체결 · 잠금 · 장 알림이 섞여 길어서, 내가 왜 들어갔고 왜 나왔는지만 모아 보는 방.
  진입: 🟢 진입 · 종목 방향 랏 / 가격 · SL · TP / 자동 판단(역방향 · 피할 구간 · 우위표 반대 · 주간 저점 · 비중 · 매물대)
        + ⚡ 빠른 근거 · 🏷 진입 근거 버튼 (누르면 바로 저장 - 메인방 버튼과 같음)
  청산: ✅ 익절 / 🔴 손절 · 손익 / 가격 → 가격 · 보유 시간 / 청산 이유 · SL · TP / 그때 고른 진입 근거
        + 🏷 청산 근거 · 🏷 진입 근거 버튼 (청산할 때 진입 근거도 남기거나 고칠 수 있게)
  정해진 시각의 '근거 없는 거래' 알림도 근거방이 있으면 그리로
체결 알림 자체는 메인방에 그대로 (근거방은 추가로 한 번 더)
📈 체결 차트(services/trade_chart.py)가 켜져 있으면 근거 글을 차트 그림 한 장에 붙여서 (1000자 넘으면 글 · 그림 따로)
구간매매(🧱) 주문은 계획된 것이라 빼고

설정: settings "reason_room" = {"chat_id": ""} (services/rooms.py - 매물대방 · 일지방과 같은 방식)
  텔레그램 (메인방) /근거방 <chat id> · /근거방 끄기 · /근거방 (지금 상태)
  chat id: 그룹을 만들어 봇을 넣고 그 그룹에서 /id
"""
from __future__ import annotations

import asyncio
import re

def chat() -> str:
    from services import rooms
    return rooms.chat("reason")


def is_room(cid: str) -> bool:
    from services import rooms
    return rooms.room_of(cid) == "reason"


def _post(text: str, buttons: list | None = None, room: str | None = None) -> dict:
    from services import rooms
    return rooms.post("reason", text, buttons, room)


def tag_rows(buttons: list | None) -> list:
    """체결 알림 버튼 중 근거 버튼(tg:)만"""
    out = []
    for row in buttons or []:
        r = [b for b in row if str(b.get("callback_data", "")).startswith("tg:")]
        if r:
            out.append(r)
    return out


def compose(entry: bool, title: str, body: str, notes: list[str], tags: list[str]) -> str:
    lines = [title.strip()]
    b = [x for x in (body or "").split("\n") if x.strip()]
    if entry:
        keep = [x for x in b if x.startswith("가격") or x.startswith("SL")]
        lines += [re.sub(r" · 계좌 \S+", "", x) for x in keep]
        if notes:
            lines += ["", "🔎 자동 판단"] + [n.strip() for n in notes if n and n.strip()]
    else:
        first = (body or "").split("\n\n")[0].split("\n")          # 배수 시뮬레이션 등 뒤에 붙은 건 빼고
        lines += [x for x in first if x.strip() and not x.startswith(("손익 ", "오늘 누적", "남은 포지션"))]
        lines.append("📝 진입 근거: " + (", ".join(tags) if tags else "없음 (아래 버튼으로 남기기)"))
    lines.append("")
    lines.append("👇 근거 남기기" if entry else "👇 근거 남기기 (청산 · 진입)")
    return "\n".join(lines)


async def post_trade(entry: bool, title: str, body: str, buttons: list | None, notes: list[str], trade_ids: list[int],
                     chart: dict | None = None) -> None:
    """체결 알림을 보낸 뒤 - 근거방이 있으면 근거만 짧게
    chart: 체결 차트 정보 (services/trade_chart.py) - 있으면 그림 한 장에 이 글을 붙여 보냄 (글이 길면 글 따로 · 그림 따로)"""
    if not chat():
        return
    tags: list[str] = []
    if not entry:
        try:
            from services.telegram_report import _entry_tags
            got = await _entry_tags(trade_ids)
            tags = list(dict.fromkeys(n for tid in trade_ids for n in got.get(tid, [])))
        except Exception as e:
            print(f"[근거방] 진입 근거 읽기 실패: {e}")
    text = compose(entry, title, body, notes, tags)
    if chart:
        from services import trade_chart
        if trade_chart.wanted("trade_open" if entry else "trade_close"):
            try:
                if await trade_chart.send_with_text(chat(), text, tag_rows(buttons), chart):
                    return
            except Exception as e:
                print(f"[근거방] 차트 붙이기 실패: {e}")
            await asyncio.to_thread(_post, text, tag_rows(buttons))
            await trade_chart.post(chart, chat())
            return
    await asyncio.to_thread(_post, text, tag_rows(buttons))


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    """/근거방 <chat id> · /근거방 끄기 · /근거방 (services/rooms.py)"""
    from services import rooms
    await rooms.cmd(live, client, token, cid, "reason", arg)
