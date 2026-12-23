"""🔒 이 PC 안에서만 쓰는 주소 - 🦀 Rust 서버가 Python 서버에게 부탁할 때 (5단계부터)

  POST /internal/notify {"kind", "text"}  텔레그램 알림 보내기 - 중요도(/중요도) · 알림방(/알림방) 규칙은 Python 이 그대로
    지금은 kind="retrace" (↩️ 1시간봉 되돌림 - rust/server/src/retrace.rs) 만 받음

  POST /internal/tg-takeover  🦀 Rust 가 봇 메시지를 받기 시작 → {token, offset} (Python 은 getUpdates 를 쉼)
  POST /internal/tg-update {update}  Rust 가 받은 메시지 · 버튼 하나를 Python 이 처리 (이미 처리한 번호는 건너뜀)

  이 PC 에서 직접 온 요청만 (리버스 프록시 · 밖에서 온 건 로그인했어도 403)
"""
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
}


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
        out["oneway"] = oneway.live_lines(body.get("positions") or []) if show["oneway"] else []
    except Exception:
        pass
    try:
        from services import breakout
        out["bob"] = breakout.live_lines() if show["bob"] else []
    except Exception:
        pass
    return out
