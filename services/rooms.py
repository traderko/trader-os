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


def chat(name: str) -> str:
    from services.settings_service import get_settings
    s = get_settings()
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
    for n in NAMES:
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
    n = KIND_ROOM.get(kind or "")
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
