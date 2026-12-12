"""텔레그램 /지침 (/guide) - 지침 목록 · 중요도(★1~5) · 고치기 · 더하기 · 지우기 · 규칙 켜고 끄기 · /무작위 (/random)

문구 버튼을 누를 때마다 ★ 가 하나씩 올라감 (★5 다음은 ★1). 바로 저장 (관리 화면 지침 탭과 같은 설정)
★ 가 많을수록 '무작위 지침' · '그날 첫 진입'에서 자주 나옴 (services/guidelines.py item_weight)
한 화면에 10개씩, ◀ ▶ 로 넘김
  /지침 추가 문구            (여러 줄이면 줄마다 하나씩)
  /지침 고치기 3 새 문구      (3번 문구를 바꿈 · ★ 그대로)
  /지침 지우기 3             (3번 문구를 지움 · '지우기 3 5 7' 처럼 여러 개도)
  /지침 규칙                 상황 지침 규칙 목록 - 버튼으로 켜고 끄기
  /지침 규칙 2 새 문구        2번 규칙이 보낼 문구 바꾸기 ('비우기' = 기본 동작)
숫자 기준값(분 · 횟수 등)은 관리 화면 '지침' 탭에서
"""
from __future__ import annotations

import html

PER = 10


def _items() -> tuple[list[str], dict]:
    from services.settings_service import get_settings
    g = get_settings().get("guidelines") or {}
    return [x for x in (g.get("items") or []) if str(x).strip()], dict(g.get("item_weights") or {})


def _stars(w: int) -> str:
    return "★" * w + "☆" * (5 - w)


def _view(page: int = 0) -> tuple[str, dict]:
    items, ws = _items()
    if not items:
        return "📌 <b>지침</b>\n지침 목록이 비어 있습니다. 관리 화면 '지침' 탭에서 넣어 주세요.", {"inline_keyboard": []}
    total = sum(max(1, min(5, int(ws.get(t, 1)))) for t in items)
    pages = (len(items) - 1) // PER + 1
    page = max(0, min(page, pages - 1))
    lines = [f"📌 <b>지침 중요도</b> · {len(items)}개" + (f" ({page + 1}/{pages})" if pages > 1 else ""),
             "문구를 누를 때마다 ★ 가 하나씩 올라갑니다 (★5 다음은 ★1). ★ 가 많을수록 자주 나옵니다.", ""]
    kb = []
    for i in range(page * PER, min(len(items), (page + 1) * PER)):
        t = items[i]
        w = max(1, min(5, int(ws.get(t, 1))))
        pct = round(w / total * 100)
        lines.append(f"<b>{i + 1}.</b> {_stars(w)} {pct}% · {html.escape(t)}")
        short = t if len(t) <= 22 else t[:21] + "…"
        kb.append([{"text": f"{_stars(w)} {short}", "callback_data": f"gd:t:{i}:{page}"}])
    lines += ["", "<i>✏️ /지침 추가 문구 · /지침 고치기 3 새 문구 · /지침 지우기 3 · /지침 규칙</i>"]
    kb.insert(0, [{"text": "🎲 무작위로 하나 보기", "callback_data": "gd:r"}, {"text": "⚙️ 상황 규칙", "callback_data": "gd:g"}])
    nav = []
    if page > 0:
        nav.append({"text": "◀", "callback_data": f"gd:p:{page - 1}"})
    if page < pages - 1:
        nav.append({"text": "▶", "callback_data": f"gd:p:{page + 1}"})
    if nav:
        kb.append(nav)
    return "\n".join(lines)[:4000], {"inline_keyboard": kb}


# ── 상황 규칙 (손절 직후 재진입 · 과매매 …) 켜고 끄기 · 문구 ──
def _rules() -> list[dict]:
    from services.guidelines import RULES
    return RULES


def _rules_view() -> tuple[str, dict]:
    from services.settings_service import get_settings
    g = get_settings().get("guidelines") or {}
    on_all = g.get("enabled", True)
    rs = g.get("rules") or {}
    lines = [f"⚙️ <b>상황 지침 규칙</b> · 전체 {'켜짐' if on_all else '<b>꺼짐</b>'}",
             "그 상황이 생긴 순간 보내는 지침이에요. 버튼으로 켜고 끕니다.", ""]
    kb = [[{"text": ("🟢 전체 켜짐 (누르면 끄기)" if on_all else "⚪ 전체 꺼짐 (누르면 켜기)"), "callback_data": "gd:k:_all"}]]
    for i, d in enumerate(_rules()):
        r = rs.get(d["key"]) or {}
        on = bool(r.get("enabled"))
        txt = (r.get("text") or "").strip()
        lines.append(f"<b>{i + 1}.</b> {'🟢' if on else '⚪'} <b>{html.escape(d['label'])}</b>")
        if not d.get("notext"):
            lines.append(f"   └ {html.escape(txt) if txt else '<i>(문구 없음 - 기본 동작)</i>'}")
        kb.append([{"text": f"{'🟢' if on else '⚪'} {i + 1}. {d['label']}", "callback_data": f"gd:k:{d['key']}"}])
    lines += ["", "<i>문구 바꾸기: /지침 규칙 2 새 문구 · /지침 규칙 2 비우기\n분 · 횟수 같은 기준값은 관리 화면 '지침' 탭</i>"]
    kb.append([{"text": "📋 지침 목록 · 중요도", "callback_data": "gd:p:0"}])
    return "\n".join(lines)[:4000], {"inline_keyboard": kb}


def _num(w: str, n: int) -> int | None:
    w = w.rstrip("번.")
    return int(w) - 1 if w.isdigit() and 1 <= int(w) <= n else None


def edit(arg: str) -> str:
    """/지침 추가 · 고치기 · 지우기 · 규칙 N 문구 - 돌려줌: 결과 문구 (HTML)"""
    from services.settings_service import update_settings, SettingsError
    a = (arg or "").strip()
    head, _, rest = a.partition(" ")
    if "\n" in head:                               # '/지침 추가\n문구' 처럼 줄을 바꿔 쓴 경우
        head, _, more = head.partition("\n")
        rest = more + (" " + rest if rest else "")
    rest = rest.strip()
    items, ws = _items()
    try:
        if head in ("추가", "더하기", "add"):
            new = [" ".join(x.split()) for x in rest.split("\n")]
            new = [x for x in new if x and x not in items]
            if not new:
                return "예: <code>/지침 추가 손절가 없으면 진입하지 않는다</code> (여러 줄이면 줄마다 하나씩 · 이미 있는 문구는 건너뜀)"
            update_settings({"guidelines": {"items": items + new}})
            return f"➕ {len(new)}개 추가 · 지금 {len(items) + len(new)}개\n" + "\n".join(f"□ {html.escape(x)}" for x in new)
        if head in ("고치기", "수정", "바꾸기", "edit"):
            n, _, t = rest.partition(" ")
            i = _num(n, len(items))
            t = " ".join(t.split())
            if i is None or not t:
                return "예: <code>/지침 고치기 3 새 문구</code> (번호는 /지침 목록의 숫자)"
            if t in items and items.index(t) != i:
                return "같은 문구가 이미 있어요."
            old = items[i]
            items[i] = t
            patch = {"items": items}
            if ws.get(old):
                patch["item_weights"] = {t: ws[old]}        # ★ 그대로
            update_settings({"guidelines": patch})
            return f"✏️ {i + 1}번 고침\n<s>{html.escape(old)}</s>\n→ {html.escape(t)}"
        if head in ("지우기", "삭제", "del", "delete"):
            idx = sorted({i for i in (_num(w, len(items)) for w in rest.replace(",", " ").split()) if i is not None})
            if not idx:
                return "예: <code>/지침 지우기 3</code> · <code>/지침 지우기 3 5 7</code> (번호는 /지침 목록의 숫자)"
            gone = [items[i] for i in idx]
            update_settings({"guidelines": {"items": [x for j, x in enumerate(items) if j not in idx]}})
            return f"🗑 {len(gone)}개 지움 · 남은 지침 {len(items) - len(gone)}개\n" + "\n".join(f"<s>{html.escape(x)}</s>" for x in gone)
        if head in ("규칙", "rule", "rules") and rest:
            rules = _rules()
            n, _, t = rest.partition(" ")
            i = _num(n, len(rules))
            if i is None or not t.strip():
                return "예: <code>/지침 규칙 2 새 문구</code> · <code>/지침 규칙 2 비우기</code> (번호는 /지침 규칙 목록의 숫자)"
            d = rules[i]
            if d.get("notext"):
                return f"'{html.escape(d['label'])}' 은 문구 없이 지침 목록에서 골라 보내요."
            t = "" if t.strip() in ("비우기", "지우기", "없음") else " ".join(t.split())
            update_settings({"guidelines": {"rules": {d["key"]: {"text": t}}}})
            return f"✏️ {i + 1}. {html.escape(d['label'])} 문구 → " + (html.escape(t) if t else "<i>(비움 - 기본 동작)</i>")
    except SettingsError as e:
        return f"⚠️ {html.escape(str(e))}"
    return ""


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    a = (arg or "").strip()
    if a in ("규칙", "rule", "rules"):
        text, kb = _rules_view()
        await live._send(client, token, cid, text, reply_markup=kb)
        return
    if a:
        msg = edit(a)
        if msg:
            await live._send(client, token, cid, msg)
            if a.startswith(("규칙", "rule")):
                text, kb = _rules_view()
                await live._send(client, token, cid, text, reply_markup=kb)
                return
        elif not a.isdigit():
            await live._send(client, token, cid, "예: <code>/지침</code> · <code>/지침 추가 문구</code> · <code>/지침 고치기 3 새 문구</code> · "
                                                 "<code>/지침 지우기 3</code> · <code>/지침 규칙</code>")
            return
    text, kb = _view(0)
    await live._send(client, token, cid, text, reply_markup=kb)


def _random_view() -> tuple[str, dict]:
    """지침 하나 - 중요도(★)가 높을수록 자주 (무작위 지침 알림과 같은 순서를 씀)"""
    from services.guidelines import _pick_items
    pick = _pick_items(1)
    if not pick:
        return "📌 지침 목록이 비어 있습니다. 관리 화면 '지침' 탭에서 넣어 주세요.", {"inline_keyboard": []}
    return (f"📌 <b>지침</b>\n\n□ {html.escape(pick[0])}",
            {"inline_keyboard": [[{"text": "🎲 하나 더", "callback_data": "gd:r"}, {"text": "📋 목록 · 중요도", "callback_data": "gd:p:0"}]]})


async def cmd_random(live, client, token, cid: str, arg: str = "") -> None:
    text, kb = _random_view()
    await live._send(client, token, cid, text, reply_markup=kb)


async def button(live, client, token, cid: str, data: str, message_id) -> str:
    p = data.split(":")
    ans = ""
    page = 0
    if len(p) >= 4 and p[1] == "t":
        from services.settings_service import update_settings
        i, page = int(p[2]), int(p[3])
        items, ws = _items()
        if not (0 <= i < len(items)):
            ans = "목록이 바뀌었습니다. 다시 불러왔습니다"
        else:
            t = items[i]
            w = max(1, min(5, int(ws.get(t, 1))))
            nw = 1 if w >= 5 else w + 1
            update_settings({"guidelines": {"item_weights": {t: nw}}})
            ans = f"{_stars(nw)} 저장"
    elif len(p) >= 3 and p[1] == "p":
        page = int(p[2])
    elif len(p) >= 3 and p[1] == "k":              # 상황 규칙 켜기 · 끄기
        from services.settings_service import update_settings, get_settings
        g = get_settings().get("guidelines") or {}
        if p[2] == "_all":
            on = not g.get("enabled", True)
            update_settings({"guidelines": {"enabled": on}})
            ans = f"지침 전체 {'켜짐' if on else '꺼짐'}"
        elif any(d["key"] == p[2] for d in _rules()):
            on = not bool(((g.get("rules") or {}).get(p[2]) or {}).get("enabled"))
            update_settings({"guidelines": {"rules": {p[2]: {"enabled": on}}}})
            ans = "켜짐" if on else "꺼짐"
    if len(p) >= 2 and p[1] in ("g", "k"):         # 상황 규칙 화면
        text, kb = _rules_view()
    elif len(p) >= 2 and p[1] == "r":              # 무작위로 하나 (메시지를 바꿔서 보여줌)
        text, kb = _random_view()
    else:
        text, kb = _view(page)
    r = await live._call(client, token, "editMessageText", chat_id=cid, message_id=message_id,
                         text=text, parse_mode="HTML", reply_markup=kb) if message_id else {}
    if not (r.get("ok") or "not modified" in str(r.get("description", ""))):
        await live._send(client, token, cid, text, reply_markup=kb)
    return ans
