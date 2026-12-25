import os
"""🔒 이 PC 안에서만 쓰는 주소 - 🦀 Rust 서버가 Python 서버에게 부탁할 때 (5단계부터)

  POST /internal/notify {"kind", "text"}  텔레그램 알림 보내기 - 중요도(/중요도) · 알림방(/알림방) 규칙은 Python 이 그대로
    지금은 kind="retrace" (↩️ 1시간봉 되돌림 - rust/server/src/retrace.rs) 만 받음

  POST /internal/tg-takeover  🦀 Rust 가 봇 메시지를 받기 시작 → {token, offset} (Python 은 getUpdates 를 쉼)
  POST /internal/tg-update {update}  Rust 가 받은 메시지 · 버튼 하나를 Python 이 처리 (이미 처리한 번호는 건너뜀)

  이 PC 에서 직접 온 요청만 (리버스 프록시 · 밖에서 온 건 로그인했어도 403)
"""
import httpx
import asyncio

from fastapi import APIRouter, HTTPException, Request
from pydantic import BaseModel

router = APIRouter(tags=["internal"])

KINDS = {"retrace"}


class NotifyIn(BaseModel):
    kind: str
    text: str


@router.post("/internal/notify")
async def notify(body: NotifyIn, request: Request):
    from services import access_service
    if not access_service.is_local(request.scope):
        raise HTTPException(403, "이 PC 안에서만 쓸 수 있어요")
    if body.kind not in KINDS:
        raise HTTPException(422, f"모르는 알림: {body.kind}")
    if not body.text.strip() or len(body.text) > 4000:
        raise HTTPException(422, "알림 글이 비었거나 너무 길어요")
    if body.kind == "retrace":
        from services import retrace
        await asyncio.to_thread(retrace._tg, body.text)
    return {"ok": True}


def _local(request: Request) -> None:
    from services import access_service
    if not access_service.is_local(request.scope):
        raise HTTPException(403, "이 PC 안에서만 쓸 수 있어요")


@router.post("/internal/tg-takeover")
async def tg_takeover(request: Request):
    _local(request)
    from services.telegram_live import live
    r = await live.rust_takeover()
    if r is None:
        raise HTTPException(409, "봇이 아직 정해지지 않았어요")
    return r


@router.post("/internal/tg-update")
async def tg_update(body: dict, request: Request):
    _local(request)
    from services.telegram_live import live
    return await live.inject(body.get("update") or {}, bool(body.get("handled")), body.get("sent") or [])


# 🦀 설정 저장 부탁 - Rust 가 텔레그램 설정 명령(/자동손절 배수 0.6 등)을 읽어 바꿀 값만 정하고, 저장은 Python 이
#   (settings.json 은 Python 혼자 씀 - 두 프로그램이 같이 쓰면 바꾼 것이 덮일 수 있어서 · 저장 규칙도 모듈 그대로)
SAVERS = {
    "auto_sl": ("services.auto_sl", "save_cfg"), "no_avg": ("services.no_avg", "save_cfg"),
    "nosl_guard": ("services.nosl_guard", "save_cfg"), "trail_sl": ("services.trail_sl", "save_cfg"),
    "profit_lock": ("services.profit_lock", "save_cfg"), "trade_chart": ("services.trade_chart", "save"),
    "ma_touch": ("services.ma_touch", "save_cfg"), "double_pattern": ("services.double_pattern", "save_cfg"),
    "countertrend": ("services.countertrend", "save_cfg"),
    "alerts": ("services.alert_level", "save"), "retrace": ("services.retrace", "save_cfg"),
    "fx": ("services.fx", "save_display"), "backup": ("services.backup", "save_cfg"),
    "room_route": ("services.rooms", "save_routes"),
    "margin_alert": ("services.margin_alert", "save_cfg"), "breakout": ("services.breakout", "save_cfg"), "margin_lock": ("services.margin_lock", "save_cfg"),
    "size_rule": ("services.size_rule", "save_cfg"), "float_loss": ("services.float_loss", "save_cfg"),
    "withdraw_notice": ("services.withdraw_notice", "save_cfg"),
}


# 🛠 관리 앱 (rust/server/src/admin.rs) - Rust 가 관리 화면 API 를 답할 때, Python 이 들고 있는 실행 상태만 물음
#   (워커가 도는지 · 켜는 중 · 켜기 실패 글 · EA 가 마지막으로 물은 때 · 최근 봇 대화방 · 업데이트 확인 중 등)
@router.get("/internal/admin-runtime-state")
async def admin_runtime_state(request: Request):
    _local(request)
    from api import admin_app, admin_router as AR
    from services import ea_status, updater
    from services.telegram_live import recent_chats, status as tg_status
    from services.telegram_service import TelegramService
    procs = AR.RUNTIME.get("worker_procs") or {}
    running = {}
    for k, p in list(procs.items()):
        try:
            running[str(k)] = p is not None and p.poll() is None
        except Exception:
            running[str(k)] = False
    ids = set(running) | {str(x) for x in AR.RUNTIME["starting"]} | {str(x) for x in AR.RUNTIME["start_errors"]}
    try:
        from db.session import AsyncSessionLocal
        from sqlalchemy import select
        from db.models.account import Account
        async with AsyncSessionLocal() as db:
            ids |= {str(a) for a in (await db.execute(select(Account.id))).scalars().all()}
    except Exception:
        pass
    return {"running": running, "starting": sorted(AR.RUNTIME["starting"]), "start_errors": {str(k): v for k, v in AR.RUNTIME["start_errors"].items()},
            "started_at": AR.RUNTIME["started_at"], "ea": {i: ea_status.state(int(i), AR.RUNTIME["started_at"]) for i in ids},
            "web_app": AR.RUNTIME.get("web_app"), "telegram_enabled": TelegramService().enabled, "version": AR._version(),
            "update_status": updater._status(), "recent_chats": list(reversed(recent_chats)), "tg_status": dict(tg_status),
            "listening": admin_app._current.get("host"), "admin_port": admin_app.ADMIN_PORT,
            "can_start": AR.RUNTIME.get("start_account") is not None, "can_restart": AR.RUNTIME.get("restart_terminal") is not None,
            "terminal_dir_for": AR.RUNTIME.get("terminal_dir_for") is not None}


@router.post("/internal/admin-runtime")
async def admin_runtime(body: dict, request: Request):
    """계좌 MT5 · 워커 켜기(start) · 끄기(stop) · MT5 재시작(restart_terminal) - 관리 화면과 같은 뒤에서 하기"""
    _local(request)
    from api import admin_router as AR
    aid, action = int(body.get("account_id")), str(body.get("action") or "")
    if action == "restart_terminal":
        if aid in AR.RUNTIME["starting"]:
            raise HTTPException(409, "이미 켜는 중입니다. 잠시 기다려 주세요.")
        if AR.RUNTIME.get("restart_terminal") is None:
            raise HTTPException(503, "이 서버에서는 MT5 재시작을 쓸 수 없습니다.")
        AR._run_in_background(aid, start=True, action="restart_terminal")
    elif action in ("start", "stop"):
        AR._run_in_background(aid, start=action == "start")
    else:
        raise HTTPException(422, "action")
    return {"ok": True}


@router.post("/internal/admin-rebind")
async def admin_rebind(request: Request):
    """관리 화면 원격 접속을 켜고 끈 뒤 - 관리 서버를 새 주소로 다시 엶"""
    _local(request)
    from api import admin_app
    asyncio.create_task(admin_app.rebind())
    return {"ok": True}


# 💰 /잔고 화면만 (Rust 가 /잔고 추가 · 삭제 · 은행을 저장한 뒤, 화면은 Rust 가 못 만들 때 - rust/server/src/wallets.rs)
@router.post("/internal/update-shutdown")
async def update_shutdown(request: Request):
    """🦀 Rust 가 새 버전을 받아 풀고 apply.flag 를 쓴 뒤 - 서버를 정상 종료 (지킴이 · start.bat 이 바꿔 끼우고 다시 켬)"""
    _local(request)
    from services import updater
    if not os.path.exists(updater.FLAG_FILE):
        raise HTTPException(409, "apply.flag 가 없습니다")
    import threading
    threading.Thread(target=updater._shutdown_server, daemon=True).start()
    return {"ok": True}


@router.post("/internal/ea-mark")
async def ea_mark(body: dict, request: Request):
    """🦀 Rust 가 EA 잠금 확인(/lock/status)에 직접 답한 뒤 - EA 연결 표시 · 예전 EA 알림 (services/ea_status.mark 그대로)"""
    _local(request)
    from services import ea_status
    ea = body.get("ea")
    await asyncio.to_thread(ea_status.mark, int(body["account_id"]), ea if isinstance(ea, str) else None,
                            str(body.get("account_number") or ""), bool(body.get("notify")), str(body.get("ip") or ""))
    return {"ok": True}


@router.post("/internal/wallet-cache-clear")
async def wallet_cache_clear(request: Request):
    """🦀 Rust 가 관리 화면 지갑 설정을 저장한 뒤 - 잔고 캐시 비움 (wallets.save_cfg 와 같게)"""
    _local(request)
    from services import wallets
    wallets._cache.clear()
    return {"ok": True}


@router.post("/internal/wallet-view")
async def wallet_view(body: dict, request: Request):
    _local(request)
    import html as _html
    from services import wallets
    from services.telegram_live import live, telegram_cfg
    token, cid = telegram_cfg()["bot_token"], str(body.get("cid") or "")
    if not token or not cid:
        return {"ok": False}
    wallets._cache.clear()
    client = live._client or httpx.AsyncClient()
    try:
        d = await wallets.summary(refresh=True)
    except Exception as e:
        await live._send(client, token, cid, f"잔고 조회 실패: {_html.escape(str(e))[:200]}")
        return {"ok": True}
    await live._send(client, token, cid, wallets.text(d) + "\n\n<i>/잔고 추가 네트워크 주소 이름 · /잔고 삭제 번호 · /잔고 목록 · /잔고 은행 토스 1234000 · /잔고 알림 끄기</i>")
    return {"ok": True}


@router.post("/internal/save")
async def save_cfg(body: dict, request: Request):
    _local(request)
    import importlib
    mod, patch = body.get("mod"), body.get("patch")
    if mod == "rooms_add":                       # /알림방 추가 이름 chat (Rust 가 그 방에 시험 글을 보낸 뒤)
        from services import rooms
        name, v = str(body.get("name") or "")[:20], str(body.get("chat") or "")
        xs = rooms.extras()
        hit = next((x for x in xs if x["name"] == name), None)
        if hit:
            hit["chat"] = v
        else:
            if len(xs) >= rooms.EXTRA_MAX:
                return {"ok": False, "error": f"❌ 내 방은 {rooms.EXTRA_MAX}개까지예요. /알림방 지우기 이름"}
            n = 1
            while any(x["key"] == f"x{n}" for x in xs):
                n += 1
            xs.append({"key": f"x{n}", "name": name, "chat": v})
        rooms.save_extras(xs)
        return {"ok": True}
    if mod == "rooms_del":                       # /알림방 지우기 이름
        from services import rooms
        name = str(body.get("name") or "")
        xs = rooms.extras()
        gone = [x["key"] for x in xs if x["name"] == name]
        if not gone:
            return {"ok": False, "error": f"❌ '{name}' 방이 없어요"}
        rooms.save_extras([x for x in xs if x["key"] not in gone])
        rooms.save_routes({k: None for k, v in rooms.routes().items() if v in gone})
        return {"ok": True}
    if mod == "room_chat":                       # /근거방 · /매물대방 · /일지방 · /흐름방 <chat id> | 끄기 (Rust 가 그 방에 시험 글을 보낸 뒤)
        from services import rooms
        name = str(body.get("name") or "")
        if name not in rooms.NAMES:
            raise HTTPException(422, f"모르는 방: {name}")
        rooms.set_chat(name, str(body.get("chat") or ""))
        return {"ok": True}
    if mod not in SAVERS or not isinstance(patch, dict):
        raise HTTPException(422, f"모르는 설정: {mod}")
    m, fn = SAVERS[mod]
    getattr(importlib.import_module(m), fn)(patch)
    return {"ok": True}


# 📊 실시간 현황 재료 중 Python 이 들고 있는 것 - Rust 가 워커에게 계좌 정보 · 포지션을 물은 뒤 부름 (rust/server/src/live.rs build)
#   잠금 상태 · EA 버전 경고 · 출금 가능 줄 · 원웨이 · 돌파캔들(BOB)
@router.post("/internal/live-extras")
async def live_extras(body: dict, request: Request):
    _local(request)
    from html import escape
    from db.models.account import Account
    from db.session import AsyncSessionLocal
    from services import trade_lock_service as lock_svc
    from services.telegram_live import live, live_show
    ids = [int(x) for x in body.get("accounts") or []]
    show = live_show()
    try:                                     # Python 이 직접 읽을 때 하던 기록 - SL/TP 를 언제 고쳤는지 · 브로커 종목 이름 (worker_client)
        from services import sltp, symbols
        for k, ps in (body.get("by_account") or {}).items():
            sltp.observe(int(k), ps)
            for p in ps or []:
                symbols.remember(p.get("symbol", ""))
    except Exception:
        pass
    out = {"locks": {}, "ea": {}, "withdraw": {}, "oneway": [], "bob": []}
    async with AsyncSessionLocal() as db:
        accs = {a.id: a for a in [await db.get(Account, i) for i in ids] if a is not None}
        for i in ids:
            try:
                out["locks"][str(i)] = await lock_svc.get_lock_state(db, i)
            except Exception:
                out["locks"][str(i)] = None
    for i, a in accs.items():
        if show["ea"]:
            try:
                from services import ea_status
                vi = ea_status.version_info(i)
                if vi.get("dup"):
                    out["ea"][str(i)] = (f"⚠️ EA 가 두 개 돌고 있음 (새 v{escape(vi['latest'])} + 예전 것) · 다른 차트나 다른 PC 의 MT5 에서 예전 EA 를 빼세요")
                elif vi["outdated"]:
                    out["ea"][str(i)] = (f"⚠️ EA {'v' + escape(vi['version']) if vi['version'] else '예전 버전'} → 최신 v{escape(vi['latest'])}"
                                         " · <b>MT5를 재시작하세요</b> (아래 🔁 MT5 버튼)")
            except Exception:
                pass
        if show["withdraw"] and str(i) in (body.get("connected") or []):
            out["withdraw"][str(i)] = (await live._withdraw_line(a)) or None
    try:
        from services import oneway
        out["oneway"] = oneway.live_lines(body.get("positions") or []) if show["oneway"] and not oneway.rust() else []
    except Exception:
        pass
    try:
        from services import breakout
        out["bob"] = breakout.live_lines() if show["bob"] and not breakout.rust() else []
    except Exception:
        pass
    return out


# 📈 Rust 가 평가금 기록 중 잡은 새 입금 · 출금 (rust/server/src/equity.rs) → 출금 알림 · 기부 몫이 꺼내 씀 (services/withdraw_notice.py)
@router.post("/internal/equity-events")
async def equity_events(body: dict, request: Request):
    _local(request)
    from services import equity_log
    for aid, amount, ts in body.get("deposits") or []:
        equity_log.new_deposits.append((int(aid), float(amount), int(ts)))
    for aid, amount, ts in body.get("withdrawals") or []:
        equity_log.new_withdrawals.append((int(aid), float(amount), int(ts)))
    return {"ok": True}


# 🦀 Rust 의 알림 루프가 보내는 일반 알림 (fcm_service.send 그대로 - 중요도 · 알림방 · 텔레그램 · 앱 푸시)
#   {title, body, type, buttons?} - type 은 알림 종류 (예: breakout)
@router.post("/internal/push")
async def push(body: dict, request: Request):
    _local(request)
    import json as _json
    title, text, kind = str(body.get("title") or ""), str(body.get("body") or ""), str(body.get("type") or "")
    if not title or not kind or len(title) + len(text) > 4000:
        raise HTTPException(422, "제목 · 종류가 없거나 너무 길어요")
    png = None
    ch = body.get("chart")
    if isinstance(ch, dict) and ch.get("kind") == "oneway":    # 📏 원웨이 차트 그림 (Rust 가 봉 · 다리를 줌 - 그림은 아직 Python)
        try:
            from services import oneway
            png = await asyncio.to_thread(oneway.chart_png, ch["label"], ch["tf"], ch["cs"], ch["d"], ch["leg"],
                                          float(ch["ktr"]), float(ch["retrace"]), ch["grade"])
        except Exception as e:
            print(f"[push] 차트 그림 실패: {e}")
    from services.fcm_service import get_fcm_service
    pl = {"type": kind, **({"rule": str(body["rule"])} if body.get("rule") else {})}      # rule: 지침 규칙마다 중요도 (guide:margin_use 등)
    await asyncio.to_thread(get_fcm_service().send, title, text, _json.dumps(pl), body.get("buttons"), png)
    return {"ok": True}


# 💸 Rust 의 알림 루프가 보내는 HTML 알림 (alert_level.send_html 그대로 - 중요도 · 알림방 · 긴급 다시 알림)
@router.post("/internal/send-html")
async def send_html(body: dict, request: Request):
    _local(request)
    import httpx
    from services import alert_level
    from services.telegram_live import live
    text = str(body.get("text") or "")
    if not text or len(text) > 4096:
        raise HTTPException(422, "글이 없거나 너무 길어요")
    markup = body.get("markup") if isinstance(body.get("markup"), dict) else {}
    client = live._client
    if client is None:
        async with httpx.AsyncClient() as c:
            r = await alert_level.send_html(live, c, str(body.get("kind") or "") or None, text, markup)
    else:
        r = await alert_level.send_html(live, client, str(body.get("kind") or "") or None, text, markup)
    return {"ok": bool((r or {}).get("ok"))}


# 🔔 Rust 가 텔레그램 알림을 바로 보낸 뒤 (rust/server/src/notify.rs)
#   note-message: 실시간 현황 '맨 아래 유지'가 이 알림 아래로 현황을 다시 내리도록 · fcm: 앱 푸시(Firebase)만 Python 이
@router.post("/internal/note-message")
async def note_msg(body: dict, request: Request):
    _local(request)
    from services.telegram_live import note_message
    note_message(body.get("chat_id"), body.get("message_id"))
    return {"ok": True}


# 📊 Rust 가 실시간 현황을 '맨 아래 유지'로 고칠 때 - 이 대화방에 마지막으로 올라온 메시지 번호
@router.get("/internal/latest-message")
async def latest_msg(chat_id: str, request: Request):
    _local(request)
    from services.telegram_live import latest_message
    return {"message_id": latest_message.get(str(chat_id), 0)}


@router.post("/internal/fcm")
async def fcm_only(body: dict, request: Request):
    _local(request)
    from services.fcm_service import init_firebase

    def _push():
        if init_firebase() is None:
            return
        try:
            from firebase_admin import messaging
            messaging.send(messaging.Message(data={"title": str(body.get("title") or ""), "body": str(body.get("body") or ""),
                                                   "payload": str(body.get("payload") or "{}")}, topic="all"))
        except Exception as e:
            print(f"[fcm] 앱 푸시 실패 (텔레그램은 보냄): {e}")
    await asyncio.to_thread(_push)
    return {"ok": True}


# 📝 Rust 가 체결 알림을 보낸 뒤 - 근거방 · 체결 차트 (api/trade.py _post_reason_chart 그대로 - rust/server/src/tn.rs notify_trade)
@router.post("/internal/reason-chart")
async def reason_chart(body: dict, request: Request):
    _local(request)
    from api import trade as T
    from schemas.trade import TradeCreate
    items = []
    for it in body.get("items") or []:
        d = TradeCreate(**(it.get("data") or {}))
        items.append((int(it.get("trade_id") or 0), d, T._kst_of(d)))
    if not items:
        raise HTTPException(422, "items 가 없어요")
    _, lead, kst = items[0]
    t = asyncio.create_task(T._post_reason_chart(int(body.get("account_id") or 0), lead, items, kst, str(body.get("title") or ""),
                                                 str(body.get("body") or ""), body.get("buttons"), [str(x) for x in body.get("notes") or []]))
    T._bg.add(t)
    t.add_done_callback(T._bg.discard)
    return {"ok": True}


# 🧱 Rust 가 하던 구간매매 단계별 설정을 넘겨 받음 (OANDA 시세 등 Rust 가 못 하는 순간 - rust/server/src/tgrid.rs hand_to_py)
@router.post("/internal/grid-wiz")
async def grid_wiz(body: dict, request: Request):
    _local(request)
    from services import telegram_grid
    wid, w = str(body.get("wid") or ""), body.get("w")
    if not wid or not isinstance(w, dict):
        raise HTTPException(422, "wid · w")
    w.setdefault("hist", [])
    w.setdefault("accounts", [])
    telegram_grid.WIZ[wid] = w
    return {"ok": True}


# 💬 Rust 가 텔레그램 '입력 기다리는 중'을 넣거나 뺌 (rust/server/src/tgp.rs) - Python 목록에도 (Rust 가 꺼져도 이어 받게)
@router.post("/internal/tg-pending")
async def tg_pending(body: dict, request: Request):
    _local(request)
    from services import telegram_live
    live = getattr(telegram_live, "_live", None) or getattr(telegram_live, "live", None)
    pend = getattr(live, "pending", None)
    if pend is None:
        return {"ok": False}
    cid, entry = str(body.get("cid") or ""), body.get("entry")
    if not cid:
        raise HTTPException(422, "cid")
    if entry is None:
        (pend.quiet_pop(cid) if hasattr(pend, "quiet_pop") else pend.pop(cid, None))
    else:
        (pend.quiet_set(cid, entry) if hasattr(pend, "quiet_set") else pend.__setitem__(cid, entry))
    return {"ok": True}


# 📦 Rust 가 체결 알림을 받을 때 · 묶어 보낼 때 - /묶기 기록에 넣음 (api/trade.py _arrivals · rust/server/src/tn.rs notify_trade)
# ⬆️ 텔레그램 /update 를 Rust 가 답할 때 - Python 이 세는 것까지 넣은 🦀 상태 줄 (services/rust_server.py status_line)
@router.post("/internal/status-line")
async def status_line(request: Request):
    _local(request)
    from services import rust_server
    return {"text": await rust_server.status_line()}


@router.post("/internal/arrival")
async def arrival(body: dict, request: Request):
    _local(request)
    from api import trade as T
    rid = str(body.get("id") or "")
    if "arrive" in body:
        T._arrivals.append({"arrive": body.get("arrive"), "deal": body.get("deal"), "symbol": body.get("symbol"), "kind": body.get("kind"),
                            "side": body.get("side"), "vol": body.get("vol"), "sent": None, "_rid": rid})
        del T._arrivals[:-40]
    else:
        for r in reversed(T._arrivals):
            if r.get("_rid") == rid:
                r["sent"] = body.get("sent")
                break
    return {"ok": True}


# 🧾 Rust 가 EA 체결 보고를 받아 거래 기록을 저장한 뒤 (rust/server/src/tshadow.rs - data/rust_trades.on 일 때만)
#   기록한 뒤에 하는 일(알림 · 지침 · 근거 추정 · 추가 리밋 · 청산 정보)은 Python 이 그대로 (api/trade.py _after)
@router.post("/internal/trade-after")
async def trade_after(body: dict, request: Request):
    _local(request)
    from sqlalchemy import select
    from api import trade as T
    from db.models.account import Account
    from db.models.trade import Trade
    from db.session import AsyncSessionLocal
    from schemas.trade import TradeCreate
    from services.fcm_service import get_fcm_service
    data = TradeCreate(**(body.get("data") or {}))
    T._mark_seen(data)                                   # EA 가 다시 보내 Python 이 받아도 한 번만
    async with AsyncSessionLocal() as db:
        account = (await db.execute(select(Account).where(Account.account_number == str(data.account_number)))).scalar_one_or_none()
        trade = await db.get(Trade, int(body.get("trade_id") or 0))
        if account is None or trade is None:
            raise HTTPException(404, "계좌 · 거래를 못 찾음")
        done = [x for x in (body.get("done") or []) if isinstance(x, str)]     # Rust 가 이미 한 일 (청산 정보 등)
        return await T._after(db, account, trade, data, T._kst_of(data), get_fcm_service(), done)
