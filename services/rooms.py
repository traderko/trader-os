"""알림 전용 대화방 - 메인 대화방이 길어서 알림 종류별로 따로 받는 텔레그램 방

  📝 근거방 (reason)  : 진입 · 청산할 때 근거만 짧게 (services/reason_room.py) · /근거방
  📍 매물대방 (tv)     : 매물대 지지 · 저항 도착 + 익절 자리 알림 - 서버 계산 · 트레이딩뷰 웹훅 둘 다 · /매물대방 (예전 /트뷰방 도 됨)
  📒 일지방  (journal) : 매매일지 자동 그림 (묶음이 끝나면) · /일지방
  📊 현황방  (live)    : 실시간 현황 메시지만 (메인방엔 더 안 올라옴) · /현황방 - 현황의 SL/TP · 잠금 풀기 버튼도 그 방에서
  📈 흐름방  (flow)    : 장 흐름 알림 - 원웨이 · 장 성격 · 우위표 · 쌍봉 · 3/5분 120이평 터치 · 되돌림 · 아침 시나리오 ·
                         오늘 장 예측 · KTR 브리핑 · 지표 발표 예정 · /흐름방

  방을 정하면 그 알림은 메인 대신 그 방으로 (중요도를 🔴 긴급으로 바꾼 알림은 메인 + 긴급방 그대로)
  정해 둔 방들은 메인방처럼 명령 · 버튼이 다 됨 (내 그룹이니까 - 봇과 나만 있는 그룹으로 만들기)
  만들기: 텔레그램에서 그룹을 만들어 봇을 넣고 → 그 그룹에서 /id → 메인방에서 /매물대방 -100…  · 끄기: /매물대방 끄기

설정: settings "rooms" = {"tv": "", "journal": ""} · 근거방은 예전 그대로 settings "reason_room" = {"chat_id": ""}

내가 만든 방 (2026-12-19): settings "rooms_extra" = [{"key": "x…", "name": "이름", "chat": "-100…"}] (최대 EXTRA_MAX 개)
알림마다 방 고르기: settings "room_route" = {알림 종류: 방 key | "main"} - 없으면 KIND_ROOM 기본 (없으면 메인)
  관리 화면 텔레그램 탭 '알림 중요도 · 방' · 텔레그램 /알림방 (버튼 누를 때마다 다음 방)
  고른 방에 chat id 가 없으면 메인으로 (긴급으로 바꾼 알림은 메인 + 긴급방 그대로)
"""
from __future__ import annotations

import asyncio

NAMES = {"reason": "📝 근거방", "tv": "📍 매물대방", "journal": "📒 일지방", "live": "📊 현황방", "flow": "📈 흐름방"}
DESC = {"reason": "진입 · 청산할 때 근거만 짧게 (체결 알림은 메인방 그대로)",
        "tv": "매물대 지지 · 저항 도착 · 익절 자리 (서버 계산 · 트뷰 웹훅)",
        "journal": "매매일지 그림 (묶음이 끝나면 자동)",
        "live": "실시간 현황 (메인방엔 더 안 올라옴)",
        "flow": "원웨이 · 장 성격 · 우위표 · 쌍봉 · 120이평 터치 · 되돌림 · 시나리오 · 예측 · KTR 브리핑 · 지표 예정"}
CMD = {"reason": "/근거방", "tv": "/매물대방", "journal": "/일지방", "live": "/현황방", "flow": "/흐름방"}
# 알림 종류(kind) → 방 (텔레그램 · 푸시 공용 알림 FCMService.send 의 payload type)
KIND_ROOM = {"zone": "tv", "zone_tp": "tv", "tv_zone": "tv", "tv_zone_tp": "tv",   # 'tv' = 매물대방 (설정 키는 예전 이름 그대로)
             **{k: "flow" for k in ("oneway", "regime", "regime_brief", "edge_table", "double_pattern", "ma_touch", "retrace",
                                    "scenario", "forecast", "ktr_brief", "event")}}


EXTRA_MAX = 5
RALIAS = {"regime_brief": "regime"}                       # 보내는 이름 → /중요도 목록 이름


def extras() -> list[dict]:
    """내가 만든 방 [{key, name, chat}]"""
    from services.settings_service import get_settings
    out = []
    for x in get_settings().get("rooms_extra") or []:
        if isinstance(x, dict) and str(x.get("key") or "").startswith("x") and str(x.get("name") or "").strip():
            out.append({"key": str(x["key"]), "name": str(x["name"]).strip()[:20], "chat": str(x.get("chat") or "").strip()})
    return out[:EXTRA_MAX]


def save_extras(xs: list[dict]) -> None:
    from services.settings_service import update_settings
    update_settings({"rooms_extra": [{"key": x["key"], "name": x["name"], "chat": x.get("chat", "")} for x in xs][:EXTRA_MAX]})


def all_rooms() -> list[tuple[str, str]]:
    """알림을 보낼 수 있는 방 [(key, 이름)] - 정해진 방 + 내가 만든 방"""
    return list(NAMES.items()) + [(x["key"], f"🗂 {x['name']}") for x in extras()]


def label(key: str | None) -> str:
    if not key or key == "main":
        return "💬 메인"
    return dict(all_rooms()).get(key, key)


def valid_chat(v: str) -> bool:
    """텔레그램 chat id 모양 (-100… · 숫자 · @채널)"""
    import re
    v = (v or "").strip()
    return v == "" or bool(re.fullmatch(r"-?\d{5,20}|@[A-Za-z0-9_]{5,32}", v))


def routes() -> dict:
    from services.settings_service import get_settings
    r = get_settings().get("room_route") or {}
    return {str(k): str(v) for k, v in r.items()} if isinstance(r, dict) else {}


def save_routes(patch: dict) -> None:
    """{알림 종류: 방 key | 'main' | None(기본으로)}"""
    from services.settings_service import update_settings
    cur = routes()
    keys = {k for k, _ in all_rooms()} | {"main"}
    for k, v in patch.items():
        if v in (None, "", "default"):
            cur.pop(k, None)
        elif v in keys:
            cur[k] = v
    update_settings({"room_route": cur})


def default_room(kind: str) -> str:
    return KIND_ROOM.get(kind, "main")


def _cands(kind: str) -> list[str]:
    out = [kind]
    try:
        from services import alert_level
        n = alert_level.norm(kind)
        if n and n not in out:
            out.append(n)
    except Exception:
        pass
    if kind in RALIAS:
        out.append(RALIAS[kind])
    if kind.startswith("guide:") and "guide" not in out:
        out.append("guide")
    return out


def route_key(kind: str | None) -> str | None:
    """이 알림을 보낼 방 key (None = 메인) - 내가 고른 방 → 기본 방"""
    if not kind:
        return None
    ks = _cands(str(kind))
    r = routes()
    for k in ks:
        if k in r:
            return None if r[k] == "main" else r[k]
    for k in ks:
        if k in KIND_ROOM:
            return KIND_ROOM[k]
    return None


def chat(name: str) -> str:
    from services.settings_service import get_settings
    s = get_settings()
    if name.startswith("x"):
        return next((x["chat"] for x in extras() if x["key"] == name), "")
    if name == "reason":
        return str((s.get("reason_room") or {}).get("chat_id") or "").strip()
    return str((s.get("rooms") or {}).get(name) or "").strip()


def set_chat(name: str, v: str) -> None:
    from services.settings_service import get_settings, update_settings
    s = get_settings()
    if name == "reason":
        cur = dict(s.get("reason_room") or {})
        cur["chat_id"] = v
        update_settings({"reason_room": cur})
        return
    cur = dict(s.get("rooms") or {})
    cur[name] = v
    update_settings({"rooms": cur})


def room_of(cid: str) -> str | None:
    """이 대화방이 어느 알림방인지 (없으면 None)"""
    cid = str(cid or "")
    if not cid:
        return None
    for n, _ in all_rooms():
        if chat(n) == cid:
            return n
    return None


def trusted(cid: str) -> bool:
    """명령 · 버튼을 받아도 되는 대화방 - 메인 + 내가 정해 둔 알림 전용 방"""
    from services.settings_service import telegram_cfg
    cid = str(cid or "")
    return bool(cid) and (cid == str(telegram_cfg().get("chat_id") or "") or room_of(cid) is not None)


def to(kind: str | None, main):
    """보낼 대화방 - 정해진 방이 있으면 그 방, 없으면 main (긴급으로 바꾼 알림은 main)"""
    r = chat_for_kind(kind)
    if r:
        try:
            from services import alert_level
            if alert_level.level_of(kind) == "urgent":
                return main
        except Exception:
            pass
    return r or main


def chat_for_kind(kind: str | None) -> str | None:
    """이 알림을 보낼 방 - 정해진 방이 있으면 그 방, 아니면 None (= 메인)"""
    n = route_key(kind)
    return (chat(n) or None) if n else None


def post(name: str, text: str, buttons: list | None = None, room: str | None = None) -> dict:
    """그 방으로 글자 그대로 보내기 (동기 - asyncio.to_thread 로)"""
    import requests
    from services.settings_service import telegram_cfg
    t = telegram_cfg()
    room = room or chat(name)
    if not (t["bot_token"] and room):
        return {}
    body = {"chat_id": room, "text": text[:4000], "disable_web_page_preview": True}
    if buttons:
        body["reply_markup"] = {"inline_keyboard": buttons}
    url = f"https://api.telegram.org/bot{t['bot_token']}/sendMessage"
    try:
        out = requests.post(url, json=body, timeout=10).json()
        if not out.get("ok") and buttons:                  # 버튼 때문에 실패하면 버튼 없이라도
            body.pop("reply_markup", None)
            out = requests.post(url, json=body, timeout=10).json()
        return out
    except Exception as e:
        print(f"[rooms] {name} 보내기 실패: {e}")
        return {}


async def cmd(live, client, token, cid: str, name: str, arg: str = "") -> None:
    """/근거방 · /매물대방 · /일지방  <chat id> | 끄기 | (비우면 지금 상태)"""
    label, c = NAMES[name], CMD[name]
    v = (arg or "").strip().split()
    v = v[0] if v else ""
    if v in ("끄기", "off"):
        set_chat(name, "")
        await live._send(client, token, cid, f"{label}을 껐어요. 이 알림은 다시 메인방으로 와요.")
        return
    if v:
        r = await asyncio.to_thread(post, name, f"{label}이 됐어요 - 여기로 {DESC[name]} 알림이 와요.", None, v)
        if not r.get("ok"):
            await live._send(client, token, cid, f"❌ {v} 로 보내지 못했어요. 봇을 그 그룹에 넣었는지, "
                                                 "그 그룹에서 /id 로 받은 숫자(보통 -100…)인지 확인해 주세요.")
            return
        set_chat(name, v)
        await live._send(client, token, cid, f"✅ {label} 설정 완료 ({v})")
        return
    lines = ["<b>알림 전용 방</b>"]
    for n, lb in NAMES.items():
        lines.append(f"{lb}: {chat(n) or '없음'}  <i>({DESC[n]})</i>")
    lines.append(f"\n<i>만들기: 텔레그램에서 그룹을 만들고 이 봇을 넣기 → 그 그룹에서 /id → 여기서 {c} -100…\n끄기: {c} 끄기</i>")
    await live._send(client, token, cid, "\n".join(lines))


# ── /알림방 (/alertrooms) - 알림마다 보낼 방 고르기 (버튼 누를 때마다 다음 방) ──
PER = 10


def _choices() -> list[str]:
    """고를 수 있는 방 - 메인 + chat id 가 있는 방"""
    return ["main"] + [k for k, _ in all_rooms() if chat(k)]


def _view(page: int = 0) -> tuple[str, dict]:
    import html
    from services import alert_level
    cats = alert_level.CATEGORIES
    pages = (len(cats) - 1) // PER + 1
    page = max(0, min(page, pages - 1))
    rows = []
    for i in range(page * PER, min(len(cats), (page + 1) * PER)):
        k, lb = cats[i][0], cats[i][1]
        rk = route_key(k)
        rl = label(rk if (rk and chat(rk)) else None)
        rows.append([{"text": f"{rl.split()[0]} {lb}"[:60], "callback_data": f"ar:c:{i}:{page}"}])
    nav = []
    if page > 0:
        nav.append({"text": "◀", "callback_data": f"ar:p:{page - 1}"})
    nav.append({"text": f"{page + 1}/{pages}", "callback_data": f"ar:p:{page}"})
    if page < pages - 1:
        nav.append({"text": "▶", "callback_data": f"ar:p:{page + 1}"})
    rows.append(nav)
    have = [f"{lb}" + (f" <code>{html.escape(chat(k))}</code>" if chat(k) else " (없음)") for k, lb in all_rooms()]
    text = ("📮 <b>알림방</b> — 알림 버튼을 누를 때마다 💬 메인 → 정해 둔 방들 순서로 바뀜 (chat id 가 있는 방만)\n"
            + "\n".join(have) + "\n\n"
            "<i>방 정하기: /매물대방 · /흐름방 · /일지방 · /현황방 · /근거방 -100…\n"
            f"내 방 만들기 (최대 {EXTRA_MAX}개): /알림방 추가 이름 -100…  · 지우기: /알림방 지우기 이름\n"
            "그룹을 만들어 이 봇을 넣고 그 그룹에서 /id 로 chat id 확인 · 웹 관리 화면 텔레그램 탭에서도 바꿀 수 있어요</i>")
    return text, {"inline_keyboard": rows}


async def cmd_route(live, client, token, cid: str, arg: str = "") -> None:
    w = (arg or "").split()
    if w and w[0] in ("추가", "add") and len(w) >= 3:
        name, v = " ".join(w[1:-1])[:20], w[-1]
        if not valid_chat(v) or not v:
            await live._send(client, token, cid, "❌ chat id 모양이 아니에요 (그룹이면 보통 -100 으로 시작하는 숫자)")
            return
        r = await asyncio.to_thread(post, name, f"🗂 {name} 방이 됐어요 - /알림방 에서 고른 알림이 여기로 와요.", None, v)
        if not r.get("ok"):
            await live._send(client, token, cid, f"❌ {v} 로 보내지 못했어요. 봇을 그 그룹에 넣었는지 확인해 주세요.")
            return
        xs = extras()
        hit = next((x for x in xs if x["name"] == name), None)
        if hit:
            hit["chat"] = v
        else:
            if len(xs) >= EXTRA_MAX:
                await live._send(client, token, cid, f"❌ 내 방은 {EXTRA_MAX}개까지예요. /알림방 지우기 이름")
                return
            n = 1
            while any(x["key"] == f"x{n}" for x in xs):
                n += 1
            xs.append({"key": f"x{n}", "name": name, "chat": v})
        save_extras(xs)
    elif w and w[0] in ("지우기", "삭제", "del") and len(w) >= 2:
        name = " ".join(w[1:])
        xs = extras()
        gone = [x["key"] for x in xs if x["name"] == name]
        if not gone:
            await live._send(client, token, cid, f"❌ '{name}' 방이 없어요")
            return
        save_extras([x for x in xs if x["key"] not in gone])
        save_routes({k: None for k, v in routes().items() if v in gone})
    text, kb = _view(0)
    await live._send(client, token, cid, text, reply_markup=kb)


async def button(live, client, token, cid: str, data: str, message_id: int | None) -> str:
    from services import alert_level
    parts = data.split(":")
    ans, page = "", 0
    if parts[1] == "c" and len(parts) == 4:
        i, page = int(parts[2]), int(parts[3])
        k = alert_level.CATEGORIES[i][0]
        ch = _choices()
        rk = route_key(k)
        cur = rk if (rk and chat(rk)) else "main"
        nxt = ch[(ch.index(cur) + 1) % len(ch)] if cur in ch else "main"
        save_routes({k: None if nxt == default_room(k) else nxt})
        ans = label(nxt)
    elif parts[1] == "p":
        page = int(parts[2])
    text, kb = _view(page)
    await live._call(client, token, "editMessageText", chat_id=cid, message_id=message_id, text=text,
                     parse_mode="HTML", reply_markup=kb)
    return ans
