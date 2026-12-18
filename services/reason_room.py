"""📝 근거방 - 진입 · 청산할 때 '근거'만 짧게 따로 받는 텔레그램 대화방

메인 대화방은 체결 · 잠금 · 장 알림이 섞여 길어서, 내가 왜 들어갔고 왜 나왔는지만 모아 보는 방.
  진입: 🟢 진입 · 종목 방향 랏 / 가격 · SL · TP / 자동 판단(역방향 · 피할 구간 · 우위표 반대 · 주간 저점 · 비중 · 매물대)
        + ⚡ 빠른 근거 · 🏷 진입 근거 버튼 (누르면 바로 저장 - 메인방 버튼과 같음)
  청산: ✅ 익절 / 🔴 손절 · 손익 / 가격 → 가격 · 보유 시간 / 청산 이유 · SL · TP / 그때 고른 진입 근거
        + 🏷 청산 근거 버튼
  정해진 시각의 '근거 없는 거래' 알림도 근거방이 있으면 그리로
체결 알림 자체는 메인방에 그대로 (근거방은 추가로 한 번 더)
구간매매(🧱) 주문은 계획된 것이라 빼고

설정: settings "reason_room" = {"chat_id": ""}
  텔레그램 (메인방) /근거방 <chat id> · /근거방 끄기 · /근거방 (지금 상태)
  chat id: 그룹을 만들어 봇을 넣고 그 그룹에서 /id
"""
from __future__ import annotations

import asyncio
import re

KEY = "reason_room"


def chat() -> str:
    from services.settings_service import get_settings
    return str((get_settings().get(KEY) or {}).get("chat_id") or "").strip()


def is_room(cid: str) -> bool:
    c = chat()
    return bool(c) and str(cid) == c


def set_chat(v: str) -> None:
    from services.settings_service import get_settings, update_settings
    cur = dict(get_settings().get(KEY) or {})
    cur["chat_id"] = v
    update_settings({KEY: cur})


def _post(text: str, buttons: list | None = None, room: str | None = None) -> dict:
    import requests
    from services.settings_service import telegram_cfg
    t = telegram_cfg()
    room = room or chat()
    if not (t["bot_token"] and room):
        return {}
    body = {"chat_id": room, "text": text[:4000], "disable_web_page_preview": True}
    if buttons:
        body["reply_markup"] = {"inline_keyboard": buttons}
    try:
        r = requests.post(f"https://api.telegram.org/bot{t['bot_token']}/sendMessage", json=body, timeout=10)
        out = r.json()
        if not out.get("ok") and buttons:          # 버튼 때문에 실패하면 버튼 없이라도
            body.pop("reply_markup", None)
            out = requests.post(f"https://api.telegram.org/bot{t['bot_token']}/sendMessage", json=body, timeout=10).json()
        return out
    except Exception as e:
        print(f"[근거방] 보내기 실패: {e}")
        return {}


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
    lines.append("👇 근거 남기기" if entry else "👇 청산 근거 남기기")
    return "\n".join(lines)


async def post_trade(entry: bool, title: str, body: str, buttons: list | None, notes: list[str], trade_ids: list[int]) -> None:
    """체결 알림을 보낸 뒤 - 근거방이 있으면 근거만 짧게"""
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
    await asyncio.to_thread(_post, text, tag_rows(buttons))


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    """/근거방 <chat id> · /근거방 끄기 · /근거방"""
    v = (arg or "").strip().split()
    v = v[0] if v else ""
    if v in ("끄기", "off"):
        set_chat("")
        await live._send(client, token, cid, "📝 근거방을 껐어요. 근거 버튼은 메인방 체결 알림에서 그대로 쓸 수 있어요.")
        return
    if v:
        r = await asyncio.to_thread(_post, "📝 이 대화방이 <근거방>이 됐어요.\n진입 · 청산할 때 근거만 짧게 여기로 와요 (체결 알림은 메인방에 그대로).", None, v)
        if not r.get("ok"):
            await live._send(client, token, cid, f"❌ {v} 로 보내지 못했어요. 봇을 그 그룹에 넣었는지, 그 그룹에서 /id 로 받은 숫자(보통 -100…)인지 확인해 주세요.")
            return
        set_chat(v)
        await live._send(client, token, cid, f"✅ 근거방 설정 완료 ({v})")
        return
    c = chat()
    await live._send(client, token, cid,
                     (f"📝 근거방: {c}\n끄기: /근거방 끄기" if c else "📝 근거방: 없음") +
                     "\n\n<i>만들기: 텔레그램에서 그룹을 만들고 이 봇을 넣기 → 그 그룹에서 /id → 여기서 /근거방 -100…</i>")
