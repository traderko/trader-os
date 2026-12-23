# services/telegram_tags.py
#
# 체결 알림에서 진입·청산 근거 고르기 (태그). 웹 화면 거래 상세의 태그(trade_tags · trade_tag_map)와 같은 것.
#   진입 알림  [⚡ 근거] 자주 쓰는 진입 근거 4개를 알림에 바로 - 한 번 누르면 저장 끝 (q.<태그id>, 켜기만 · 추정이면 확정)
#   진입 알림  [🏷 진입 근거]  → 진입 태그 목록 (누를 때마다 켜기·끄기, 바로 저장)
#   청산 알림  [🏷 청산 근거]  → 청산 태그 + 손실 태그(🔻)
#   [➕ 새 근거] 채팅으로 이름을 보내면 태그를 만들고 바로 선택 · [✏️ 메모] 근거 글(진입/청산 근거 칸) · [✅ 완료]
#   [📋 다른 거래의 근거 복사] 근거가 적힌 최근 거래를 골라 그 근거(태그 + 메모)를 그대로 (services/reason_copy.py)
#   [⚙️ 관리] 근거 이름 바꾸기 · 지우기 (붙은 거래 수를 보여 주고, 다른 근거로 옮기고 지울 수도 있음)
# 여러 건이 한 알림으로 묶였으면 그 거래들에 같이 저장.
#
# 버튼 데이터 (서버를 재시작해도 그대로 쓰이게 거래 번호를 버튼에 넣음 - 64바이트 안):
#   tg:<o|c>:<거래 번호들>:<show | t.<태그id> | new | memo | done>   번호들 = 12.15-18.20 (연속이면 범위로)
#
# /근거 (/reasons) [12시간|3일]  근거 없는 최근 거래를 묶음별로 + 버튼. 같은 목록을 정해진 시각·주기로 보내는 알림은
#   remind_loop() (관리 화면 텔레그램 탭 '근거 알림', 기본 꺼짐)

import html
from zoneinfo import ZoneInfo

from sqlalchemy import delete, select

KIND = {"o": ("진입", ["entry"], "entry_reason"), "c": ("청산", ["exit", "loss"], "exit_reason")}
TYPE_KR = {"entry": "진입", "exit": "청산", "loss": "손실"}
MAX_DATA = 64
KST = ZoneInfo("Asia/Seoul")


def _encode(ids: list[int]) -> str:
    ids = sorted(set(ids))
    segs, i = [], 0
    while i < len(ids):
        j = i
        while j + 1 < len(ids) and ids[j + 1] == ids[j] + 1:
            j += 1
        segs.append(str(ids[i]) if i == j else f"{ids[i]}-{ids[j]}")
        i = j + 1
    return ".".join(segs)


def _decode(tok: str) -> list[int]:
    out = []
    for seg in tok.split("."):
        if "-" in seg:
            a, b = seg.split("-", 1)
            if a.isdigit() and b.isdigit() and int(b) - int(a) < 500:
                out.extend(range(int(a), int(b) + 1))
        elif seg.isdigit():
            out.append(int(seg))
    return out


def ids_token(ids: list[int]) -> str | None:
    """버튼에 넣을 거래 번호들 (연속 번호는 범위로) - 그래도 너무 길면 앞에서부터 들어가는 만큼만"""
    ids = sorted(set(i for i in ids if i))
    out = []
    for i in ids:
        if len(f"tg:c:{_encode(out + [i])}:mv.99999.99999") > MAX_DATA:
            break
        out.append(i)
    return _encode(out) if out else None


def button(kind: str, ids: list[int]) -> list[dict] | None:
    """체결 알림 아래에 붙일 버튼 한 줄"""
    tok = ids_token([i for i in ids if i])
    if not tok:
        return None
    return [{"text": f"🏷 {KIND[kind][0]} 근거", "callback_data": f"tg:{kind}:{tok}:show"}]


QUICK_N = 4


async def quick_rows(db, ids: list[int]) -> list[list[dict]]:
    """진입 알림에 붙일 '한 번에 저장' 버튼 - 내가 직접 고른 횟수가 많은 진입 근거 순 (없으면 만든 순) QUICK_N 개"""
    tok = ids_token([i for i in ids if i])
    if not tok:
        return []
    from sqlalchemy import func
    from db.models.trade_tag import TradeTag, TagType
    from db.models.trade_tag_map import TradeTagMap
    used = func.count(TradeTagMap.trade_id)
    rows = (await db.execute(
        select(TradeTag.id, TradeTag.name, used)
        .outerjoin(TradeTagMap, (TradeTagMap.tag_id == TradeTag.id) & TradeTagMap.auto.is_(None))
        .where(TradeTag.type == TagType("entry"))
        .group_by(TradeTag.id, TradeTag.name)
        .order_by(used.desc(), TradeTag.id)
        .limit(QUICK_N))).all()
    btns = [{"text": f"⚡ {name}"[:30], "callback_data": f"tg:o:{tok}:q.{tid}"} for tid, name, _ in rows]
    return [btns[i:i + 2] for i in range(0, len(btns), 2)]


def _parse(data: str):
    parts = data.split(":")
    kind, tok, act = parts[1], parts[2], ":".join(parts[3:])
    return kind, _decode(tok), tok, act


async def _members(db, kind: str, ids: list[int]) -> tuple[list[int], int]:
    """웹에서 [📦 묶기] 한 묶음이면 묶음 안 거래 전부 (청산 근거는 청산된 것만) - (번호들, 늘어난 수)"""
    from api.trade_group import group_members
    from db.models.trade import Trade
    extra = [i for i in await group_members(db, ids) if i not in ids]
    if kind == "c" and extra:
        closed = set((await db.execute(select(Trade.id).where(Trade.id.in_(extra), Trade.close_time.isnot(None)))).scalars().all())
        extra = [i for i in extra if i in closed]
    return sorted(set(ids) | set(extra)), len(extra)


async def _screen(db, kind: str, ids: list[int], tok: str) -> tuple[str, dict]:
    from db.models.trade import Trade
    from db.models.trade_note import TradeNote
    from db.models.trade_tag import TradeTag
    from db.models.trade_tag_map import TradeTagMap
    label, types, field = KIND[kind]
    ids, grouped = await _members(db, kind, ids)
    trades = [t for t in [await db.get(Trade, i) for i in ids] if t is not None]
    if not trades:
        return "거래 기록을 찾지 못했습니다.", {"inline_keyboard": []}
    t0 = trades[0]
    net = sum((t.profit or 0) + (t.commission or 0) for t in trades if t.close_time)
    loss = kind == "c" and net < 0
    show_types = types                          # 청산이면 손실 근거도 항상 (익절 묶음 안의 손실 건에도 달 수 있게)
    from db.models.trade_tag import TagType
    tags = (await db.execute(select(TradeTag).where(TradeTag.type.in_([TagType(x) for x in show_types])).order_by(TradeTag.type, TradeTag.id))).scalars().all()
    maps = (await db.execute(select(TradeTagMap.tag_id, TradeTagMap.auto).where(TradeTagMap.trade_id == t0.id))).all()
    chosen = {m[0] for m in maps}
    guessed = {m[0] for m in maps if m[1]}       # 진입할 때 차트로 추정해서 붙인 근거 (services/tag_guess.py)
    note = (await db.execute(select(TradeNote).where(TradeNote.trade_id == t0.id))).scalar_one_or_none()
    memo = getattr(note, field, None) if note else None

    vol = sum(t.volume or 0 for t in trades)
    head = (f"🏷 <b>{label} 근거</b> · {html.escape(t0.symbol or '')} {t0.position} {vol:g}lot"
            + (f" (📦 묶음 {len(trades)}건)" if grouped else f" ({len(trades)}건)" if len(trades) > 1 else "")
            + (f" · {net:+,.2f}" if kind == "c" else ""))
    picked = [g for g in tags if g.id in chosen]
    lines = [head, "선택: " + (", ".join(html.escape(g.name) + (" (추정)" if g.id in guessed else "") for g in picked) if picked else "없음")]
    if memo:
        lines.append(f"메모: {html.escape(memo)}")
    if not tags:
        lines.append(f"\n아직 {label} 근거가 없습니다. [➕ 새 근거] 로 만들면 다음부터 버튼으로 나옵니다.")
    else:
        lines.append("\n누를 때마다 켜고 끕니다 (바로 저장)."
                     + ("\n❔ = 차트로 추정한 근거 · 누르면 확정(✅), 한 번 더 누르면 뺌" if guessed & {g.id for g in tags} else ""))

    kb, row = [], []
    for g in tags:
        mark = "❔ " if g.id in guessed else "✅ " if g.id in chosen else ""
        pre = "🔻" if g.type.value == "loss" else ""
        row.append({"text": f"{mark}{pre}{g.name}"[:40], "callback_data": f"tg:{kind}:{tok}:t.{g.id}"})
        if len(row) == 2:
            kb.append(row)
            row = []
    if row:
        kb.append(row)
    kb.append([{"text": "➕ 새 근거", "callback_data": f"tg:{kind}:{tok}:new"},
               {"text": "✏️ 메모", "callback_data": f"tg:{kind}:{tok}:memo"},
               {"text": "⚙️ 관리", "callback_data": f"tg:{kind}:{tok}:m"},
               {"text": "✅ 완료", "callback_data": f"tg:{kind}:{tok}:done"}])
    kb.append([{"text": f"📋 다른 거래의 {label} 근거 복사", "callback_data": f"tg:{kind}:{tok}:cp"}])
    if any(g.type.value == "loss" for g in tags):
        lines.append("🔻 = 손실 근거")
    return "\n".join(lines), {"inline_keyboard": kb}


async def _manage_screen(db, kind: str, tok: str, act: str = "m") -> tuple[str, dict]:
    """⚙️ 관리: 근거마다 [✏️ 이름 (붙은 수)] [🗑] / 지우기 확인 (옮길 근거 고르기)"""
    from db.models.trade_tag import TradeTag, TagType
    from api.trade_tag import usage_counts
    label, types, _ = KIND[kind]
    tags = (await db.execute(select(TradeTag).where(TradeTag.type.in_([TagType(x) for x in types]))
                             .order_by(TradeTag.type, TradeTag.id))).scalars().all()
    used = await usage_counts(db)
    back = {"text": "◀ 돌아가기", "callback_data": f"tg:{kind}:{tok}:back"}
    if act.startswith("md."):                  # 지우기 확인
        tid = int(act[3:])
        tag = next((g for g in tags if g.id == tid), None)
        if tag is None:
            return "이미 지워진 근거입니다.", {"inline_keyboard": [[back]]}
        n = used.get(tid, 0)
        others = [g for g in tags if g.type == tag.type and g.id != tid]
        text = (f"🗑 <b>'{html.escape(tag.name)}'</b> 근거를 지울까요?\n"
                + (f"이 근거가 <b>{n}건</b> 거래에 붙어 있습니다. 그냥 지우면 그 거래들에서 빠지고, 다른 근거로 옮기고 지울 수도 있습니다."
                   if n else "아직 어느 거래에도 안 붙어 있습니다."))
        kb = [[{"text": "🗑 지우기" + (" (근거에서 빼기)" if n else ""), "callback_data": f"tg:{kind}:{tok}:mx.{tid}"}]]
        if n:
            kb += [[{"text": f"→ '{g.name}' 쪽으로 옮기고 지우기"[:60], "callback_data": f"tg:{kind}:{tok}:mv.{tid}.{g.id}"}] for g in others[:6]]
        kb.append([{"text": "취소", "callback_data": f"tg:{kind}:{tok}:m"}])
        return text, {"inline_keyboard": kb}
    text = (f"⚙️ <b>{label} 근거 관리</b>\n✏️ 이름 바꾸기 · 🗑 지우기 (괄호 = 붙은 거래 수)"
            + ("\n🔻 = 손실 근거" if any(g.type.value == "loss" for g in tags) else "")
            + ("" if tags else f"\n\n아직 {label} 근거가 없습니다."))
    kb = [[{"text": f"✏️ {'🔻' if g.type.value == 'loss' else ''}{g.name} ({used.get(g.id, 0)})"[:50], "callback_data": f"tg:{kind}:{tok}:mr.{g.id}"},
           {"text": "🗑", "callback_data": f"tg:{kind}:{tok}:md.{g.id}"}] for g in tags]
    kb.append([back])
    return text, {"inline_keyboard": kb}


async def _edit_or_send(live, client, token, chat_id, message_id, text, markup):
    if message_id:
        r = await live._call(client, token, "editMessageText", chat_id=chat_id, message_id=message_id, text=text,
                             parse_mode="HTML", reply_markup=markup)
        if r.get("ok") or "not modified" in str(r.get("description", "")):
            return message_id
    r = await live._send(client, token, chat_id, text, reply_markup=markup)
    return r.get("result", {}).get("message_id") if r.get("ok") else None


async def _show(live, client, token, chat_id, kind, ids, tok, message_id=None, new=False):
    from db.session import AsyncSessionLocal
    async with AsyncSessionLocal() as db:
        text, markup = await _screen(db, kind, ids, tok)
    if message_id and not new:
        r = await live._call(client, token, "editMessageText", chat_id=chat_id, message_id=message_id, text=text,
                             parse_mode="HTML", reply_markup=markup)
        if r.get("ok") or "not modified" in str(r.get("description", "")):
            return message_id
    r = await live._send(client, token, chat_id, text, reply_markup=markup)
    return r.get("result", {}).get("message_id") if r.get("ok") else None


async def button_pressed(live, client, token, chat_id: str, data: str, message_id) -> str:
    from db.models.trade_tag import TradeTag
    from db.models.trade_tag_map import TradeTagMap
    from db.session import AsyncSessionLocal
    kind, ids, tok, act = _parse(data)
    if kind not in KIND or not ids:
        return "잘못된 버튼입니다"
    label, types, field = KIND[kind]
    if act == "show":                          # 체결 알림의 버튼 → 고르는 메시지를 새로 보냄
        await _show(live, client, token, chat_id, kind, ids, tok, new=True)
        return ""
    if act.startswith("q."):                  # 진입 알림의 ⚡ 버튼 - 한 번에 저장 (이미 있으면 그대로, 추정이면 확정)
        tag_id = int(act[2:])
        async with AsyncSessionLocal() as db:
            tag = await db.get(TradeTag, tag_id)
            if tag is None:
                return "지워진 근거입니다"
            ids, _ = await _members(db, kind, ids)
            rows = (await db.execute(select(TradeTagMap.trade_id, TradeTagMap.auto).where(
                TradeTagMap.tag_id == tag_id, TradeTagMap.trade_id.in_(ids)))).all()
            have = {r[0] for r in rows}
            if any(r[1] for r in rows):
                from sqlalchemy import update
                await db.execute(update(TradeTagMap).where(TradeTagMap.tag_id == tag_id, TradeTagMap.trade_id.in_(ids)).values(auto=None))
            for i in ids:
                if i not in have:
                    db.add(TradeTagMap(trade_id=i, tag_id=tag_id))
            await db.commit()
        return f"✅ {tag.name} 저장 (빼거나 더 고르려면 🏷 진입 근거)"[:190]
    if act.startswith("t."):
        tag_id = int(act[2:])
        async with AsyncSessionLocal() as db:
            tag = await db.get(TradeTag, tag_id)
            if tag is None:
                return "지워진 근거입니다"
            ids, _ = await _members(db, kind, ids)
            rows = (await db.execute(select(TradeTagMap.trade_id, TradeTagMap.auto).where(
                TradeTagMap.tag_id == tag_id, TradeTagMap.trade_id.in_(ids)))).all()
            have = [r[0] for r in rows]
            if any(r[0] == ids[0] and r[1] for r in rows):     # 추정 근거 → 누르면 확정 (직접 고른 근거로)
                from sqlalchemy import update
                await db.execute(update(TradeTagMap).where(TradeTagMap.tag_id == tag_id, TradeTagMap.trade_id.in_(ids))
                                 .values(auto=None))
                msg = f"{tag.name} 확정"
            elif ids[0] in have:               # 켜져 있으면 끄기 (묶음 전체)
                await db.execute(delete(TradeTagMap).where(TradeTagMap.tag_id == tag_id, TradeTagMap.trade_id.in_(ids)))
                msg = f"{tag.name} 뺌"
            else:
                for i in ids:
                    if i not in have:
                        db.add(TradeTagMap(trade_id=i, tag_id=tag_id))
                msg = f"{tag.name} 저장"
            await db.commit()
        await _show(live, client, token, chat_id, kind, ids, tok, message_id)
        return msg
    if act == "cp":                            # 📋 다른 거래에서 복사 - 근거가 적힌 최근 거래 고르기 (services/reason_copy.py)
        from services import reason_copy
        async with AsyncSessionLocal() as db:
            mids, _ = await _members(db, kind, ids)
            src = await reason_copy.sources(db, kind, mids, 8)
        back = {"text": "◀ 돌아가기", "callback_data": f"tg:{kind}:{tok}:back"}
        if not src:
            await _edit_or_send(live, client, token, chat_id, message_id, f"📋 {label} 근거가 적힌 다른 거래가 아직 없습니다.", {"inline_keyboard": [[back]]})
            return ""
        from datetime import datetime
        lines, kb = [f"📋 <b>어느 거래의 {label} 근거를 복사할까요?</b>", "지금 고른 근거는 그 거래 것으로 바뀌고, 메모는 그 거래에 메모가 있으면 덮어씁니다.\n"], []
        for i, x in enumerate(src, 1):
            t = datetime.fromisoformat(x["open_time"]) if x["open_time"] else None
            when = t.astimezone(KST).strftime("%m/%d %H:%M") if t else ""
            names = [g["name"] for ty in types for g in x["tags"][ty]]
            memo = " · ".join(x[f] for f in ([field] + (["loss_reason"] if kind == "c" else [])) if x[f])
            lines.append(f"{i}. {when} {html.escape(x['symbol'] or '')} {x['position'] or ''} - "
                         + html.escape(", ".join(names) or "(태그 없음)") + (f"\n   메모: {html.escape(memo[:80])}" if memo else ""))
            kb.append([{"text": f"{i}. {when} {x['symbol'] or ''} {x['position'] or ''} · {', '.join(names) or '메모만'}"[:60],
                        "callback_data": f"tg:{kind}:{tok}:cp.{x['id']}"}])
        kb.append([back])
        await _edit_or_send(live, client, token, chat_id, message_id, "\n".join(lines), {"inline_keyboard": kb})
        return ""
    if act.startswith("cp."):
        from services import reason_copy
        async with AsyncSessionLocal() as db:
            mids, _ = await _members(db, kind, ids)
            r = await reason_copy.copy(db, kind, int(act[3:]), mids)
        await _show(live, client, token, chat_id, kind, ids, tok, message_id)
        return (f"📋 복사했어요: {', '.join(r['tags']) or '태그 없음'}" + (" + 메모" if r["texts"] else ""))[:190]
    if act == "back":                          # 관리 → 고르기 화면 (같은 메시지)
        await _show(live, client, token, chat_id, kind, ids, tok, message_id)
        return ""
    if act == "m" or act.startswith("md."):
        async with AsyncSessionLocal() as db:
            text, markup = await _manage_screen(db, kind, tok, act)
        await _edit_or_send(live, client, token, chat_id, message_id, text, markup)
        return ""
    if act.startswith("mx.") or act.startswith("mv."):
        from api.trade_tag import remove_tag
        nums = act[3:].split(".")
        tid, to = int(nums[0]), (int(nums[1]) if len(nums) > 1 else None)
        async with AsyncSessionLocal() as db:
            tag, dest = await db.get(TradeTag, tid), (await db.get(TradeTag, to) if to else None)
            if tag is None:
                return "이미 지워진 근거입니다"
            name = tag.name
            n = await remove_tag(db, tid, to)
            text, markup = await _manage_screen(db, kind, tok)
        await _edit_or_send(live, client, token, chat_id, message_id, text, markup)
        return (f"'{name}' 지움" + (f" · {n}건을 '{dest.name}' 쪽으로 옮김" if dest and n else f" · {n}건에서 빠짐" if n else ""))[:190]
    if act.startswith("mr."):
        import time
        tid = int(act[3:])
        async with AsyncSessionLocal() as db:
            tag = await db.get(TradeTag, tid)
        if tag is None:
            return "이미 지워진 근거입니다"
        live.pending[chat_id] = {"type": "tag", "act": "rename", "tag": tid, "kind": kind, "ids": ids, "tok": tok,
                                 "mid": message_id, "at": time.time()}
        await live._send(client, token, chat_id, f"'<b>{html.escape(tag.name)}</b>' 의 새 이름을 보내 주세요. 이미 붙은 거래에도 새 이름으로 보입니다. (그만두려면 /cancel)")
        return "새 이름을 보내 주세요"
    if act in ("new", "memo"):
        import time
        live.pending[chat_id] = {"type": "tag", "act": act, "kind": kind, "ids": ids, "tok": tok,
                                 "mid": message_id, "at": time.time()}
        await live._send(client, token, chat_id,
                         f"새 {label} 근거 이름을 보내 주세요. (예: 시가박스 상단 돌파 · 그만두려면 /cancel)" if act == "new"
                         else f"{label} 근거 메모를 보내 주세요. 웹 거래 상세의 '{label} 근거' 칸에 들어갑니다. (그만두려면 /cancel)")
        return "채팅으로 보내 주세요"
    if act == "done":
        from db.session import AsyncSessionLocal as S
        async with S() as db:
            text, _ = await _screen(db, kind, ids, tok)
        text = text.split("\n\n")[0].replace("🏷", "✅", 1)
        await live._call(client, token, "editMessageText", chat_id=chat_id, message_id=message_id, text=text, parse_mode="HTML")
        return "저장했습니다"
    return ""


async def text_input(live, client, token, chat_id: str, text: str) -> None:
    """[➕ 새 근거] / [✏️ 메모] 뒤에 보낸 글"""
    from db.models.trade_note import TradeNote
    from db.models.trade_tag import TradeTag
    from db.models.trade_tag_map import TradeTagMap
    from db.session import AsyncSessionLocal
    p = live.pending.pop(chat_id, None) or {}
    kind, ids, tok = p.get("kind"), p.get("ids") or [], p.get("tok")
    if kind not in KIND or not ids:
        return
    label, types, field = KIND[kind]
    text = text.strip()
    if p.get("act") == "rename":
        name = text[:40]
        async with AsyncSessionLocal() as db:
            tag = await db.get(TradeTag, p.get("tag"))
            if tag is None:
                await live._send(client, token, chat_id, "이미 지워진 근거입니다.")
                return
            dup = (await db.execute(select(TradeTag.id).where(TradeTag.name == name, TradeTag.type == tag.type,
                                                              TradeTag.id != tag.id))).first()
            if not name or dup:
                live.pending[chat_id] = p
                await live._send(client, token, chat_id, f"'{html.escape(name)}' 근거가 이미 있습니다. 다른 이름을 보내 주세요. (그만두려면 /cancel)"
                                 if name else "이름을 보내 주세요.")
                return
            old_name, tag.name = tag.name, name
            await db.commit()
            text_, markup = await _manage_screen(db, kind, tok)
        old = p.get("mid")
        if old:
            await live._call(client, token, "deleteMessage", chat_id=chat_id, message_id=old)
        await live._send(client, token, chat_id, f"✏️ '{html.escape(old_name)}' → '<b>{html.escape(name)}</b>'\n\n" + text_, reply_markup=markup)
        return
    async with AsyncSessionLocal() as db:
        ids, _ = await _members(db, kind, ids)       # 묶음이면 묶음 전부에
        if p.get("act") == "new":
            name = text[:40]
            # 같은 이름이 다른 종류(예: 청산 근거)에 있어도 이 종류로 따로 만듦
            tag = next((t for t in (await db.execute(select(TradeTag).where(TradeTag.name == name))).scalars().all()
                        if t.type.value in types), None)
            if tag is None:
                from db.models.trade_tag import TagType
                tag = TradeTag(name=name, type=TagType(types[0]))
                db.add(tag)
                await db.flush()
            have = set((await db.execute(select(TradeTagMap.trade_id).where(
                TradeTagMap.tag_id == tag.id, TradeTagMap.trade_id.in_(ids)))).scalars().all())
            for i in ids:
                if i not in have:
                    db.add(TradeTagMap(trade_id=i, tag_id=tag.id))
        else:
            for i in ids:
                note = (await db.execute(select(TradeNote).where(TradeNote.trade_id == i))).scalar_one_or_none()
                if note is None:
                    note = TradeNote(trade_id=i)
                    db.add(note)
                setattr(note, field, text)
        await db.commit()
    # 고르는 메시지를 입력한 글 아래로 새로 보냄 (위로 스크롤하지 않아도 되게)
    old = p.get("mid")
    if old:
        await live._call(client, token, "deleteMessage", chat_id=chat_id, message_id=old)
    await _show(live, client, token, chat_id, kind, ids, tok, new=True)


# ── 근거 없는 거래 모아 보기 (/근거 · 근거 알림) ──────────────────────────
def _hours_arg(args: str, default: float) -> float:
    import re
    m = re.search(r"(\d+(?:\.\d+)?)\s*(일|d|시간|h)?", args or "")
    if not m:
        return default
    v = float(m.group(1))
    return v * 24 if (m.group(2) or "일") in ("일", "d") else v


async def untagged_groups(hours: float, gap_min: int = 30) -> list[dict]:
    """최근 hours 시간 안에 진입한 거래 중 근거가 빠진 것 - 같은 계좌·종목·방향으로 gap_min 분 안에 이어 들어간 건 한 묶음"""
    from datetime import datetime, timedelta
    from zoneinfo import ZoneInfo
    from sqlalchemy.orm import selectinload
    from db.models.trade import Trade
    from db.models.trade_tag_map import TradeTagMap
    from db.session import AsyncSessionLocal
    since = (datetime.now(ZoneInfo("Asia/Seoul")) - timedelta(hours=hours))
    async with AsyncSessionLocal() as db:
        rows = (await db.execute(select(Trade).where(Trade.open_time >= since).order_by(Trade.open_time)
                                 .options(selectinload(Trade.tags).selectinload(TradeTagMap.tag)))).scalars().all()
    groups: list[dict] = []
    last: dict = {}
    for t in rows:
        types = {getattr(m.tag.type, "value", m.tag.type) for m in t.tags if m.tag is not None}
        miss_o = "entry" not in types
        miss_c = bool(t.close_time) and not ({"exit", "loss"} & types)
        if not (miss_o or miss_c):
            continue
        gid = getattr(t, "group_id", None)            # 웹에서 직접 묶은 거래는 시간 간격과 상관없이 한 묶음
        key = ("g", gid) if gid else (t.account_id, t.symbol, t.position)
        g = last.get(key)
        if g is None or (not gid and (t.open_time - g["last"]).total_seconds() > gap_min * 60):
            g = {"grouped": bool(gid), "symbol": t.symbol, "side": t.position, "start": t.open_time, "last": t.open_time,
                 "ids": [], "open": [], "close": [], "vol": 0.0, "net": 0.0, "closed": 0}
            groups.append(g)
            last[key] = g
        g["last"] = t.open_time
        g["ids"].append(t.id)
        g["vol"] += t.volume or 0
        if t.close_time:
            g["closed"] += 1
            g["net"] += (t.profit or 0) + (t.commission or 0)
        if miss_o:
            g["open"].append(t.id)
        if miss_c:
            g["close"].append(t.id)
    return groups


def _period(hours: float) -> str:
    return f"최근 {hours / 24:g}일" if hours >= 24 and hours % 24 == 0 else f"최근 {hours:g}시간"


async def untagged_message(hours: float, limit: int = 10) -> tuple[str, dict] | None:
    """근거 없는 거래 목록 메시지 (없으면 None)"""
    from zoneinfo import ZoneInfo
    groups = await untagged_groups(hours)
    if not groups:
        return None
    n = sum(len(g["ids"]) for g in groups)
    lines = [f"🏷 <b>근거 없는 거래</b> · {_period(hours)} · {n}건 ({len(groups)}묶음)"]
    kb = []
    for i, g in enumerate(groups[-limit:][::-1], 1):          # 최근 것부터
        st = g["start"] if g["start"].tzinfo else g["start"].replace(tzinfo=ZoneInfo("Asia/Seoul"))
        st = st.astimezone(ZoneInfo("Asia/Seoul"))
        miss = " · ".join(x for x in (f"진입 {len(g['open'])}" if g["open"] else "", f"청산 {len(g['close'])}" if g["close"] else "") if x)
        lines.append(f"{i}. {'📦 ' if g.get('grouped') else ''}{st:%m/%d %H:%M} {html.escape(g['symbol'] or '')} {g['side']} {g['vol']:g}lot"
                     + (f" ({len(g['ids'])}건)" if len(g["ids"]) > 1 else "")
                     + (f" · {g['net']:+,.2f}" if g["closed"] else " · 보유 중")
                     + f"\n    빠진 근거: {miss}")
        row = []
        if g["open"]:
            tok = ids_token(g["open"])
            row.append({"text": f"{i}. 🏷 진입", "callback_data": f"tg:o:{tok}:show"})
        if g["close"]:
            tok = ids_token(g["close"])
            row.append({"text": f"{i}. 🏷 청산", "callback_data": f"tg:c:{tok}:show"})
        kb.append(row)
    if len(groups) > limit:
        lines.append(f"\n외 {len(groups) - limit}묶음 - 웹 거래내역 [🏷 근거 없음] 에서 한꺼번에 달 수 있습니다.")
    return "\n".join(lines), {"inline_keyboard": kb}


async def cmd_reasons(live, client, token, chat_id: str, args: str) -> None:
    """/근거 [12시간|3일] - 기본은 근거 알림 설정의 기간 (없으면 24시간)"""
    from services.settings_service import telegram_cfg
    hours = _hours_arg(args, float((telegram_cfg().get("reason_remind") or {}).get("lookback_hours") or 24))
    r = await untagged_message(hours)
    if r is None:
        await live._send(client, token, chat_id, f"✅ {_period(hours)} 근거 없는 거래가 없습니다.")
        return
    await live._send(client, token, chat_id, r[0], reply_markup=r[1])


# ── 근거 알림 (관리 화면 텔레그램 탭 '근거 알림') ─────────────────────────
def remind_slots(rr: dict) -> list[int]:
    """보낼 시각들 (하루 중 분, 한국 시간)"""
    def mins(hhmm: str) -> int:
        h, m = (hhmm or "00:00").split(":")
        return int(h) * 60 + int(m)
    if rr.get("mode") == "interval":
        start, end = mins(rr.get("start", "08:00")), mins(rr.get("end", "23:00"))
        span = (end - start) % 1440 or 1440               # 끝이 시작보다 이르면 자정을 넘김
        step = max(30, int(float(rr.get("every_hours", 2)) * 60))
        return sorted({(start + k) % 1440 for k in range(0, span + 1, step)})
    return sorted({mins(t) for t in rr.get("times") or []})


async def remind_loop() -> None:
    """정해진 시각(분)이 되면 근거 없는 거래 목록을 보냄. 하나도 없으면 안 보냄. 같은 분에는 한 번만."""
    import asyncio
    import re
    from datetime import datetime
    from zoneinfo import ZoneInfo
    from services.settings_service import telegram_cfg
    from services.telegram_service import TelegramService
    sent: set[str] = set()
    while True:
        try:
            from services import rust_server
            if await rust_server.handles("reason_remind"):     # 🦀 Rust 가 하고 있으면 쉼 (rust/server/src/rr.rs)
                await asyncio.sleep(20)
                continue
            cfg = telegram_cfg()
            rr = cfg.get("reason_remind") or {}
            now = datetime.now(ZoneInfo("Asia/Seoul"))
            key = now.strftime("%Y-%m-%d %H:%M")
            if rr.get("enabled") and key not in sent and now.hour * 60 + now.minute in remind_slots(rr):
                sent.add(key)
                if len(sent) > 200:
                    sent = {key}
                r = await untagged_message(float(rr.get("lookback_hours") or 24))
                if r is not None:
                    text = html.unescape(re.sub(r"<[^>]+>", "", r[0]))      # 알림 전송은 글자 그대로 (굵게 없음)
                    from services import reason_room                    # 📝 근거방이 있으면 그리로
                    room = reason_room.chat()
                    if room:
                        await asyncio.to_thread(TelegramService().send_now, "", text + "\n\n(근거 알림 · 관리 화면 텔레그램 탭에서 끄기·시각 변경)",
                                                r[1]["inline_keyboard"], chat_id=room)
                    else:
                        TelegramService().send("", text + "\n\n(근거 알림 · 관리 화면 텔레그램 탭에서 끄기·시각 변경)",
                                               r[1]["inline_keyboard"])
        except Exception as e:
            print(f"[근거 알림] {e}")
        await asyncio.sleep(20)
