# api/admin_router.py
#
# 웹 관리 화면.  브라우저에서  http://127.0.0.1:8100/  로 연다.  (api/admin_app.py가 띄움)
#
#   GET  /                      관리 화면 (admin_ui/index.html)
#   GET  /api/status            서버·계좌·워커·잠금 상태 한 번에
#   GET  /api/settings          설정 (텔레그램 토큰은 가려서)
#   PUT  /api/settings          설정 일부 저장 → 재시작 없이 바로 반영
#   POST /api/telegram/test     텔레그램 테스트 메시지
#   GET  /api/phrases           확인 문구 목록 (checkin + session)
#   POST /api/phrases           문구 추가
#   DELETE /api/phrases/{id}    문구 삭제(비활성화)
#   GET  /api/accounts          계좌 목록            POST /api/accounts        계좌 추가
#   PATCH /api/accounts/{id}    잠금 켜기/끄기, 기본 계좌, 비밀번호 변경
#   DELETE /api/accounts/{id}   계좌 삭제 (거래 기록이 없을 때만 - 있으면 PATCH archived=true 로 보관)
#   GET  /api/brokers           등록된 브로커 서버 목록
#   GET  /api/accounts/{id}/unlock-phrase   잠금 해제에 쓸 문구 하나 (지금 잠금 사유에 맞는 종류에서 무작위)
#   POST /api/accounts/{id}/unlock          문구를 입력해 잠금 해제 (EA·앱과 같은 규칙)
#   GET  /api/logs              로그 파일 목록
#   GET  /api/logs/{name}       로그 끝부분
#
#   GET/PUT /api/admin-remote   관리 화면 원격 접속 설정 (이 PC에서만)
#   POST /api/admin-login, /api/admin-logout   원격 로그인
#
# 보안: 공개 API(:8000)와 다른 포트(:8100)에 기본은 127.0.0.1로만 연다.
#   '관리 화면 원격 접속'을 켜면 같은 네트워크·Tailscale 에서 관리자 비밀번호로 들어올 수 있다 (services/admin_remote.py).
#   요청마다 admin_guard 가 확인한다.

import asyncio

import httpx
import os
import random
import time
from datetime import datetime

from fastapi import APIRouter, Depends, HTTPException, Request
from fastapi.responses import FileResponse, RedirectResponse
from pydantic import BaseModel
from sqlalchemy import delete, func, select, update
from sqlalchemy.exc import IntegrityError
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.orm import selectinload

from db.models.account import Account
from db.models.broker import Broker
from db.models.trade import Trade
from db.models.trade_lock import TradeLock
from db.models.trade_lock_phrase import TradeLockPhrase
from db.session import get_db
from services import trade_lock_service as lock_svc
from services.settings_service import WEEKDAY_KR, SettingsError, get_settings, update_settings
from services.telegram_service import TelegramService
from services import ea_installer
from services.crypto import CryptoService
from services import ea_status
from services.worker_client import worker_get

BASE_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ADMIN_HTML = os.path.join(BASE_DIR, "admin_ui", "index.html")

# main.py의 lifespan이 채움 (main을 import하면 순환참조라 이렇게 주입받음)
RUNTIME: dict = {
    "started_at": time.time(),
    "worker_procs": {},   # account_id -> subprocess.Popen
    "log_dir": os.path.join(BASE_DIR, "logs"),
    "start_account": None,   # async (account_id) -> None : 터미널·워커 실행
    "stop_account": None,    # async (account_id) -> None : 워커 종료
    "restart_terminal": None,  # async (account_id) -> None : MT5 껐다 켜기 + 워커 다시 실행
    "starting": set(),       # 지금 켜는 중인 account_id
    "start_errors": {},      # account_id -> 마지막 실행 오류
    "terminal_dir_for": None,  # (계좌번호) -> MT5 설치 폴더 (예: C:\\mt5\\12345678)
}


def mt5_login_state(account_number: str, info: dict | None = None) -> str:
    """이 계좌의 MT5가 로그인되어 있는지.
    ok: 로그인됨(또는 로그인 기록 있음) / needed: 터미널은 떴지만 로그인 기록 없음 / unknown: 판단 불가

    1순위는 워커가 MT5에서 직접 읽은 계좌 정보. MT5는 로그인 기록(common.ini 의 Login)을
    터미널을 닫을 때에야 파일에 쓰기 때문에, 처음 로그인한 직후에는 파일만 보면
    로그인돼 있어도 '필요'로 잘못 나온다."""
    if info and str(info.get("login") or "") == str(account_number):
        return "ok"
    fn = RUNTIME.get("terminal_dir_for")
    if fn is None:
        return "unknown"
    try:
        data_dir = ea_installer.find_data_dir(fn(account_number))
    except Exception:
        return "unknown"
    if not data_dir:
        return "unknown"
    return "ok" if ea_installer.has_logged_in(data_dir) else "needed"

def admin_guard(request: Request):
    from services import admin_remote
    ok, code, msg = admin_remote.check(request)
    if not ok:
        raise HTTPException(code, msg)


router = APIRouter(tags=["admin"], dependencies=[Depends(admin_guard)])
login_router = APIRouter(tags=["admin"])


# ── 화면 · 원격 로그인 ───────────────────────────────────────────────
_LOGIN_HTML = """<!doctype html><html lang="ko"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1"><title>TraderOS 관리 - 로그인</title>
<style>
:root{--bg:#f4f5f7;--card:#fff;--fg:#1d2330;--mute:#6b7280;--line:#d9dde3;--acc:#2f6fed;--bad:#c62828}
@media (prefers-color-scheme:dark){:root{--bg:#14171c;--card:#1d2128;--fg:#e6e8eb;--mute:#9aa1ab;--line:#30353d;--acc:#5b8cff;--bad:#ff6b6b}}
*{box-sizing:border-box}body{margin:0;min-height:100vh;display:grid;place-items:center;background:var(--bg);color:var(--fg);
font:15px/1.5 system-ui,-apple-system,"Malgun Gothic",sans-serif;padding:16px}
form{background:var(--card);border:1px solid var(--line);border-radius:12px;padding:24px;width:100%;max-width:340px}
h1{font-size:18px;margin:0 0 4px}p{color:var(--mute);margin:0 0 16px;font-size:13px}
input{width:100%;padding:10px 12px;border:1px solid var(--line);border-radius:8px;background:transparent;color:inherit;font:inherit}
button{margin-top:12px;width:100%;padding:10px;border:0;border-radius:8px;background:var(--acc);color:#fff;font:inherit;font-weight:600;cursor:pointer}
#err{color:var(--bad);font-size:13px;min-height:1.5em;margin:8px 0 0}
</style></head><body>
<form id="f"><h1>TraderOS 관리 화면</h1><p>관리자 비밀번호를 입력하세요.</p>
<input type="password" id="pw" autocomplete="current-password" autofocus required>
<button>로그인</button><div id="err"></div></form>
<script>
document.getElementById('f').onsubmit=async(e)=>{e.preventDefault();const err=document.getElementById('err');err.textContent='';
try{const r=await fetch('api/admin-login',{method:'POST',headers:{'Content-Type':'application/json'},
body:JSON.stringify({password:document.getElementById('pw').value})});
if(r.ok)return location.reload();const d=await r.json().catch(()=>({}));err.textContent=d.detail||('오류 '+r.status);}
catch(x){err.textContent='서버에 연결하지 못했습니다.';}};
</script></body></html>"""


@login_router.get("/", include_in_schema=False)
async def admin_page(request: Request):
    from fastapi.responses import HTMLResponse
    from services import admin_remote
    ok, code, msg = admin_remote.check_network(request)
    if not ok:
        raise HTTPException(code, msg)
    if not admin_remote.is_local(request) and not admin_remote.check_session(request.cookies.get(admin_remote.COOKIE)):
        return HTMLResponse(_LOGIN_HTML, headers={"Cache-Control": "no-store"})
    return FileResponse(ADMIN_HTML, media_type="text/html; charset=utf-8", headers={"Cache-Control": "no-store"})


class AdminLoginIn(BaseModel):
    password: str


@login_router.post("/api/admin-login")
async def admin_login(body: AdminLoginIn, request: Request):
    from fastapi.responses import JSONResponse
    from services import access_service, admin_remote
    ok, code, msg = admin_remote.check_network(request)
    if not ok:
        raise HTTPException(code, msg)
    if not admin_remote.same_origin(request):
        raise HTTPException(403, "다른 페이지에서 보낸 요청은 받지 않습니다.")
    key = "admin:" + admin_remote.remote_ip(request)
    wait = access_service.login_blocked(key)
    if wait:
        raise HTTPException(429, f"비밀번호를 여러 번 틀렸습니다. {wait // 60 + 1}분 뒤에 다시 시도하세요.")
    # 비밀번호 확인은 무거우므로(PBKDF2) 다른 요청을 막지 않게 스레드에서
    if not await asyncio.to_thread(admin_remote.verify, body.password):
        access_service.login_failed(key)
        print(f"[admin] 원격 로그인 실패 - {admin_remote.remote_ip(request)}")
        raise HTTPException(401, "비밀번호가 맞지 않습니다.")
    access_service.login_ok(key)
    token, max_age = admin_remote.make_session()
    print(f"[admin] 원격 로그인 - {admin_remote.remote_ip(request)}")
    res = JSONResponse({"ok": True})
    res.set_cookie(admin_remote.COOKIE, token, max_age=max_age, httponly=True, samesite="strict",
                   secure=request.url.scheme == "https", path="/")
    return res


@login_router.post("/api/admin-logout")
async def admin_logout():
    from fastapi.responses import JSONResponse
    from services import admin_remote
    res = JSONResponse({"ok": True})
    res.delete_cookie(admin_remote.COOKIE, path="/")
    return res


# ── 상태 ────────────────────────────────────────────────────────────
async def _account_info(account_id: int) -> dict | None:
    try:
        return await asyncio.wait_for(worker_get(account_id, "/account-info"), timeout=4)
    except Exception:
        return None


@router.get("/api/ping")
async def ping(request: Request):
    """관리 화면이 열려 있는지 알리는 용도 (서버 재시작 때 브라우저를 또 열지 않기 위해)"""
    from services import admin_remote
    local = admin_remote.is_local(request)
    if local:
        RUNTIME["page_seen_at"] = time.time()
    return {"ok": True, "remote": not local}


@router.get("/api/status")
async def status(db: AsyncSession = Depends(get_db)):
    result = await db.execute(select(Account).options(selectinload(Account.broker))
                              .where(Account.archived.is_(False)).order_by(Account.id))
    accounts = result.scalars().all()

    procs = RUNTIME.get("worker_procs") or {}

    async def one(acc: Account) -> dict:
        proc = procs.get(acc.id)
        worker = "off"
        if acc.lock_enabled:
            worker = "running" if proc is not None and proc.poll() is None else "stopped"
            if acc.id in RUNTIME["starting"]:
                worker = "starting"

        info = await _account_info(acc.id) if worker == "running" else None

        lock = None  # 잠금을 안 쓰는 계좌는 잠금 기록을 새로 만들지 않음
        if acc.lock_enabled:
            try:
                lock = await lock_svc.get_lock_state(db, acc.id)
            except Exception as e:
                lock = {"error": str(e)}

        return {
            "id": acc.id,
            "account_number": acc.account_number,
            "label": acc.label,
            "broker": acc.broker.name if acc.broker else None,
            "is_default": acc.is_default,
            "lock_enabled": acc.lock_enabled,
            "worker": worker,
            "start_error": RUNTIME["start_errors"].get(acc.id),
            "mt5_login": mt5_login_state(acc.account_number, info) if acc.lock_enabled else None,
            "ea": ea_status.state(acc.id, RUNTIME["started_at"]) if acc.lock_enabled else None,
            "mt5": None if info is None else {
                "balance": info.get("balance"),
                "equity": info.get("equity"),
                "margin": info.get("margin"),
                "margin_free": info.get("margin_free"),
                "margin_level": info.get("margin_level"),
                "currency": info.get("currency"),
            },
            "lock": lock,
        }

    # 같은 DB 세션을 여러 코루틴이 동시에 쓰면 안 되므로 순서대로
    items = [await one(a) for a in accounts]

    return {
        "now": datetime.now(lock_svc.KST).isoformat(),
        "uptime_sec": int(time.time() - RUNTIME["started_at"]),
        "web_app": RUNTIME.get("web_app"),   # {"port": 8000, "path": "/trader-os/"} - 플러터 웹 빌드가 있을 때만
        "accounts": items,
        "telegram_enabled": TelegramService().enabled,
        "version": _version(),
    }


def _version() -> dict:
    from services import updater
    v = updater.version_label()
    s = updater.summary()
    v["update_available"] = s["available"]
    v["latest"] = (s.get("latest") or {}).get("version") if s["available"] else None
    return v


# ── 설정 ────────────────────────────────────────────────────────────
def _mask(token: str) -> str:
    if not token:
        return ""
    return token[:6] + "…" + token[-4:] if len(token) > 12 else "…"


def _public_settings() -> dict:
    s = get_settings()
    token = s["telegram"]["bot_token"]
    s["telegram"] = {
        "bot_token_masked": _mask(token),
        "has_bot_token": bool(token),
        "chat_id": s["telegram"]["chat_id"],
        "live_enabled": s["telegram"].get("live_enabled", True),
        "live_interval_sec": s["telegram"].get("live_interval_sec", 10),
        "live_position": s["telegram"].get("live_position", "top"),
        "live_grid_button": s["telegram"].get("live_grid_button", False),
        "trade_sim": s["telegram"].get("trade_sim", True),
        "trade_batch_sec": s["telegram"].get("trade_batch_sec", 3),
        "trade_sim_mult": s["telegram"].get("trade_sim_mult", [10]),
        "env_fallback": not token and bool(os.getenv("TELEGRAM_BOT_TOKEN")),
    }
    oa = s.get("oanda") or {}
    s["oanda"] = {"has_token": bool(oa.get("token")), "token_masked": _mask(oa.get("token") or ""),
                  "env": oa.get("env", "practice")}         # 토큰은 화면에 보내지 않음
    s.pop("admin_remote", None)                       # 관리자 비밀번호 해시 - /api/admin-remote 에서 따로
    if isinstance(s.get("access"), dict):
        s["access"] = {k: v for k, v in s["access"].items() if k != "password_hash"}
    s["weekday_names"] = WEEKDAY_KR
    return s


@router.get("/api/settings")
async def read_settings():
    return _public_settings()


@router.get("/api/settings/defaults")
async def read_setting_defaults():
    """관리 화면의 '기본값' 표시·버튼용. 토큰·chat id·비밀번호·접속 방식은 기본값으로 되돌리지 않으므로 빼고 보냄"""
    import copy
    from services.settings_service import DEFAULTS
    d = copy.deepcopy(DEFAULTS)
    tg = {k: v for k, v in d["telegram"].items() if k not in ("bot_token", "chat_id")}
    d.pop("oanda", None)
    return {"lock": d["lock"], "telegram": tg, "guidelines": d["guidelines"],
            "access": {"session_days": d["access"]["session_days"]},
            "admin_remote": {"session_days": d["admin_remote"]["session_days"]}, "events": d["events"],
            "grid": d["grid"]}


@router.put("/api/settings")
async def write_settings(body: dict):
    patch: dict = {}

    if "lock" in body:
        if not isinstance(body["lock"], dict):
            raise HTTPException(400, "lock 형식이 잘못됐습니다.")
        patch["lock"] = body["lock"]

    if "telegram" in body:
        tg = body["telegram"] or {}
        patch["telegram"] = {}
        # 토큰은 화면에 가려서 보여주므로, 새로 입력했을 때만 바꾸고 비워 두면 기존 값 유지
        if tg.get("bot_token"):
            patch["telegram"]["bot_token"] = tg["bot_token"]
        if tg.get("clear_bot_token"):
            patch["telegram"]["bot_token"] = ""
        if "chat_id" in tg:
            patch["telegram"]["chat_id"] = tg["chat_id"]
        for k in ("live_enabled", "live_interval_sec", "live_position", "live_grid_button", "trade_sim", "trade_batch_sec", "trade_sim_mult", "reason_remind"):
            if k in tg:
                patch["telegram"][k] = tg[k]

    if "oanda" in body:
        oa = body["oanda"] or {}
        patch["oanda"] = {}
        if oa.get("token"):
            patch["oanda"]["token"] = str(oa["token"]).strip()
        if oa.get("clear_token"):
            patch["oanda"]["token"] = ""
        if "env" in oa:
            patch["oanda"]["env"] = oa["env"]

    if "grid" in body:
        gr = body["grid"] or {}
        patch["grid"] = {k: gr[k] for k in ("min_gap_ktr", "ktr_stop_gap", "addon_auto", "addon_ask", "addon_tf",
                                             "addon_mult", "addon_n", "addon_lot", "addon_sl_follow", "addon_src") if k in gr}

    if "pnl" in body:
        pn = body["pnl"] or {}
        patch["pnl"] = {k: pn[k] for k in ("withdraw_pct", "donate_enabled", "donate_pct") if k in pn}

    if "display" in body:
        dp = body["display"] or {}
        patch["display"] = {k: bool(dp[k]) for k in ("krw", "krw_balance", "krw_sltp") if k in dp}

    if "events" in body:
        ev = body["events"] or {}
        if "highlight" in ev:
            patch["events"] = {"highlight": ev["highlight"]}

    try:
        update_settings(patch)
    except SettingsError as e:
        raise HTTPException(400, str(e))
    return _public_settings()


# ── 바깥 접속 방식 (services/access_service.py) ──
class AccessIn(BaseModel):
    mode: str | None = None
    password: str | None = None
    session_days: int | None = None
    logout_all: bool = False


def _access_out() -> dict:
    from services import access_service as access
    cfg = access.access_cfg()
    return {"mode": cfg["mode"], "has_password": bool(cfg["password_hash"]), "session_days": cfg["session_days"],
            "tailscale_ips": access.tailscale_ips(), "port": int(os.getenv("TRADEROS_PORT", "8000"))}


@router.get("/api/access")
async def read_access():
    return _access_out()


@router.put("/api/access")
async def write_access(body: AccessIn):
    from services import access_service as access
    try:
        if body.password:
            access.set_password(body.password)          # 바꾸면 기존 로그인 모두 풀림
        patch = {}
        if body.mode is not None:
            patch["mode"] = body.mode
        if body.session_days is not None:
            patch["session_days"] = body.session_days
        if patch:
            update_settings({"access": patch})
        if body.logout_all:
            access.rotate_key()
    except (ValueError, SettingsError) as e:
        raise HTTPException(400, str(e))
    return _access_out()


@router.get("/api/telegram/chats")
async def telegram_chats():
    """최근 봇에게 말을 건 대화 (chat id 찾기). 봇 토큰을 저장한 뒤 봇에게 /start 를 보내면 2초 안에 나타남."""
    from services.telegram_live import recent_chats, status
    from services.settings_service import telegram_cfg
    chats = list(reversed(recent_chats))
    token = telegram_cfg()["bot_token"]
    if token:
        # 예전 방식(getUpdates)을 서버가 대신 해 봄 - 읽음 처리는 하지 않음
        try:
            async with httpx.AsyncClient() as c:
                r = (await c.get(f"https://api.telegram.org/bot{token}/getUpdates", timeout=10)).json()
            for u in reversed(r.get("result", [])):
                m = u.get("message") or u.get("edited_message") or (u.get("callback_query") or {}).get("message")
                ch = (m or {}).get("chat")
                if ch and all(x["chat_id"] != str(ch["id"]) for x in chats):
                    name = ch.get("title") or " ".join(x for x in (ch.get("first_name"), ch.get("last_name")) if x) or ch.get("username") or ""
                    chats.append({"chat_id": str(ch["id"]), "name": name, "at": m.get("date")})
        except Exception:
            pass
    return {"chats": chats, "status": status}


@router.get("/api/telegram/updates", include_in_schema=False)
async def telegram_updates_page():
    """예전 방식: 브라우저로 getUpdates 결과를 직접 보기 (이 PC에서만 열리는 관리 화면이라 토큰이 밖으로 안 나감)"""
    from services.settings_service import telegram_cfg
    token = telegram_cfg()["bot_token"]
    if not token:
        raise HTTPException(400, "봇 토큰을 먼저 저장하세요.")
    return RedirectResponse(f"https://api.telegram.org/bot{token}/getUpdates")


@router.post("/api/telegram/test")
async def telegram_test():
    ok, msg = await asyncio.to_thread(
        TelegramService().send_now, "✅ TraderOS 테스트", "관리 화면에서 보낸 테스트 메시지입니다."
    )
    if not ok:
        raise HTTPException(400, msg)
    return {"ok": True, "message": msg}


# ── 관리 화면 원격 접속 (services/admin_remote.py) - /api/admin-remote 는 원격에서 막힘 (이 PC에서만) ──
class AdminRemoteIn(BaseModel):
    enabled: bool | None = None
    password: str | None = None
    session_days: int | None = None
    logout_all: bool = False


def _admin_remote_out(request: Request) -> dict:
    from api import admin_app
    from services import access_service, admin_remote
    c = admin_remote.cfg()
    return {"enabled": c["enabled"], "has_password": bool(c["password_hash"]), "session_days": c["session_days"],
            "listening": admin_app._current.get("host"), "port": admin_app.ADMIN_PORT,
            "main_port": int(os.getenv("TRADEROS_PORT", "8000")),
            "lan_ips": admin_remote.lan_ips(), "tailscale_ips": access_service.tailscale_ips()}


@router.get("/api/admin-remote")
async def read_admin_remote(request: Request):
    return _admin_remote_out(request)


@router.put("/api/admin-remote")
async def write_admin_remote(body: AdminRemoteIn, request: Request):
    from api import admin_app
    from services import admin_remote
    try:
        if body.password:
            admin_remote.set_password(body.password)       # 바꾸면 원격 로그인 모두 풀림
        patch = {}
        if body.enabled is not None:
            patch["enabled"] = body.enabled
        if body.session_days is not None:
            patch["session_days"] = body.session_days
        if patch:
            update_settings({"admin_remote": patch})
        if body.logout_all:
            admin_remote.rotate_key()
    except (ValueError, SettingsError) as e:
        raise HTTPException(400, str(e))
    asyncio.create_task(admin_app.rebind())            # 켜고 끈 경우에만 실제로 다시 엶
    out = _admin_remote_out(request)
    out["listening"] = "0.0.0.0" if out["enabled"] else admin_app.ADMIN_HOST
    return out


# ── 물타기 차단 설정 (services/no_avg.py - 텔레그램 /물타기 와 같은 설정) ──────
def _no_avg_out() -> dict:
    from services import no_avg
    return {**no_avg.cfg(), "group_list": no_avg.group_list(), "modes": no_avg.MODES, "ktr_tfs": list(no_avg.KTR_TFS)}


@router.get("/api/no-avg")
async def read_no_avg():
    return _no_avg_out()


@router.put("/api/no-avg")
async def write_no_avg(body: dict):
    """보낸 항목만 바꿈 (사용 스위치는 {enabled} 만, 세부 설정은 전부)"""
    from services import no_avg
    patch = {k: v for k, v in (body or {}).items() if k in no_avg.DEFAULTS}
    try:
        no_avg.save_cfg(patch)
    except SettingsError as e:
        raise HTTPException(400, str(e))
    return _no_avg_out()


# ── 이번 주 경제지표 (지표일 잠금 확인용) ─────────────────────────────
@router.get("/api/events")
async def week_events(db: AsyncSession = Depends(get_db)):
    """이번 주(브로커 거래일 월~일)에 저장된 고영향 USD 지표 + 그날 '지표일 포함' 집중 구간이 언제 잠기는지"""
    from datetime import timedelta
    from db.models.economic_event import EconomicEvent
    from services import economic_event_service as ev
    from services import key_events
    from services.settings_service import lock_cfg

    now = datetime.now(lock_svc.KST)
    today = lock_svc.to_broker_wallclock(now).date()
    monday = today - timedelta(days=today.weekday())
    rows = (await db.execute(
        select(EconomicEvent).where(EconomicEvent.broker_date >= monday,
                                    EconomicEvent.broker_date <= monday + timedelta(days=6))
        .order_by(EconomicEvent.event_time)
    )).scalars().all()

    # 같은 시각에 einfomax 이름이 있으면 [FF] 이름은 숨김 (같은 지표)
    main_times = {r.event_time for r in rows if not r.event_name.startswith("[FF]")}
    sessions = [x for x in lock_cfg()["sessions"] if x["enabled"] and x["event_days"]]

    days: dict = {}
    for r in rows:
        if r.event_name.startswith("[FF]") and r.event_time in main_times:
            continue
        d = days.setdefault(r.broker_date, [])
        d.append({"name": r.event_name, "time": r.event_time.astimezone(lock_svc.KST).isoformat(),
                  "source": "ff" if r.event_name.startswith("[FF]") else "einfomax", "key": key_events.is_key(r.event_name)})

    out = []
    for i in range(7):
        bd = monday + timedelta(days=i)
        locks = []
        if days.get(bd):
            base = datetime(bd.year, bd.month, bd.day)
            has_key = any(e["key"] for e in days[bd])
            for x in sessions:
                if x.get("event_key_only", True) and not has_key:
                    continue                          # '주요 지표만' 구간은 ⭐ 지표가 있는 날만
                start = lock_svc.broker_wallclock_to_kst(base + timedelta(minutes=x["start_min"]))
                end = lock_svc.broker_wallclock_to_kst(base + timedelta(minutes=x["end_min"]))
                locks.append({"name": x["name"], "start": start.isoformat(), "end": end.isoformat()})
        out.append({"broker_date": bd.isoformat(), "weekday": WEEKDAY_KR[bd.weekday()],
                    "today": bd == today, "events": days.get(bd, []), "locks": locks})

    def h(src):
        x = ev.health[src]
        return {"ok_at": x["ok_at"], "saved": x["saved"], "error": x["error"], "fail_since": x["fail_since"]}
    health = {"einfomax": h("einfomax"), "ff": h("ff")}
    from services import rust_server
    if await rust_server.handles("economic"):         # 🦀 Rust 가 받는 중 (rust/server/src/ev.rs)
        try:
            from services.worker_client import shared_client
            j = (await shared_client().get(rust_server.BASE + "/rs/econ/health", timeout=3)).json()
            health = {k: j[k] for k in ("einfomax", "ff")}
        except Exception:
            pass
    return {"days": out, "total": sum(len(d["events"]) for d in out), "highlight": key_events.words(),
            "key_total": sum(1 for d in out for e in d["events"] if e["key"]),
            "event_sessions": [x["name"] for x in sessions],
            "health": health}


# ── 트레이딩 지침 (services/guidelines.py) ─────────────────────────────
def _guide_defaults() -> dict:
    """지침 기본값 (관리 화면의 '기본값' 버튼)"""
    import copy
    from services.settings_service import DEFAULTS
    return copy.deepcopy(DEFAULTS["guidelines"])


@router.get("/api/guidelines")
async def read_guidelines():
    from services import guidelines
    return {"settings": get_settings()["guidelines"], "rules": guidelines.RULES, "defaults": _guide_defaults()}


@router.put("/api/guidelines")
async def write_guidelines(body: dict, db: AsyncSession = Depends(get_db)):
    from services import guidelines
    old_items = set(get_settings()["guidelines"].get("items") or [])
    patch = {k: body[k] for k in ("enabled", "cooldown_min", "entry_gap_sec", "items", "rules", "sync_phrases") if k in body}
    if "item_weights" in body:                     # 통째로 바꿈 (합치면 지운 ★가 남음)
        from services.settings_service import get_settings as _gs
        cur = _gs()["guidelines"]
        cur_w = cur.get("item_weights") or {}
        patch["item_weights"] = {**{k: 1 for k in cur_w}, **(body.get("item_weights") or {})}
    try:
        update_settings({"guidelines": patch})
    except SettingsError as e:
        raise HTTPException(400, str(e))
    if guidelines.sync_on():                       # 새로 넣은 지침은 정기 재확인 문구에도
        new = [x for x in get_settings()["guidelines"]["items"] if x not in old_items]
        if new:
            await guidelines.add_items_as_phrases(db, only=new)
    return {"settings": get_settings()["guidelines"], "rules": guidelines.RULES, "defaults": _guide_defaults()}


@router.post("/api/guidelines/to-phrases")
async def guidelines_to_phrases(db: AsyncSession = Depends(get_db)):
    """지침 목록을 정기 재확인 문구로 추가"""
    from services import guidelines
    return await guidelines.add_items_as_phrases(db)


@router.post("/api/guidelines/test")
async def guidelines_test(body: dict | None = None):
    """규칙 하나(또는 무작위 지침)를 텔레그램으로 미리 보내 봄"""
    from services import guidelines
    key = (body or {}).get("key")
    r = (get_settings()["guidelines"]["rules"] or {}).get(key) if key else None
    items = get_settings()["guidelines"]["items"] or ["(지침 목록이 비어 있습니다)"]
    # 문구가 없는 규칙(무작위 지침 · 그날 첫 진입)은 그 규칙의 '개씩' 만큼 - 무작위 지침 미리 보내기 버튼은 무작위 지침 개수
    cr = r or (get_settings()["guidelines"]["rules"] or {}).get("random_items") or {}
    try:
        n = max(1, int(cr.get("count", 1)))
    except (TypeError, ValueError):
        n = 1
    text = (r or {}).get("text") or "\n".join(f"□ {x}" for x in random.sample(items, min(n, len(items))))
    label = next((x["label"] for x in guidelines.RULES if x["key"] == (key or "random_items")), "지침")
    await asyncio.to_thread(guidelines.send, text, f"(관리 화면에서 보낸 미리보기 · {label})")
    return {"ok": True}


# ── 확인 문구 ───────────────────────────────────────────────────────
class PhraseIn(BaseModel):
    phrase: str
    phrase_type: str = "checkin"


@router.get("/api/phrases")
async def list_phrases(db: AsyncSession = Depends(get_db)):
    result = await db.execute(
        select(TradeLockPhrase).where(TradeLockPhrase.is_active == True).order_by(TradeLockPhrase.id)
    )
    return [
        {"id": p.id, "phrase": p.phrase, "phrase_type": p.phrase_type, "weight": p.weight or 1}
        for p in result.scalars().all()
    ]


@router.patch("/api/phrases/{phrase_id}")
async def set_phrase_weight(phrase_id: int, body: dict, db: AsyncSession = Depends(get_db)):
    """확인 문구 중요도 ★1~5 (높을수록 잠금 풀 때 자주 나옴)"""
    from services.phrase_pick import weight_of
    row = await db.get(TradeLockPhrase, phrase_id)
    if row is None or not row.is_active:
        raise HTTPException(404, "없는 문구입니다.")
    w = weight_of(body.get("weight"))
    row.weight = None if w == 1 else w
    await db.commit()
    return {"id": row.id, "weight": w}


@router.post("/api/phrases")
async def add_phrase(body: PhraseIn, db: AsyncSession = Depends(get_db)):
    phrase = body.phrase.strip()
    if not phrase:
        raise HTTPException(400, "문구를 입력하세요.")
    ptype = body.phrase_type
    if ptype == lock_svc.PHRASE_TYPE_EVENT:
        pass                                          # 지표 발표일 전용
    elif ptype.startswith(lock_svc.PHRASE_TYPE_SESSION + ":"):
        sid = ptype.split(":", 1)[1]
        if sid not in {x["id"] for x in get_settings()["lock"]["sessions"]}:
            raise HTTPException(400, "없는 집중 구간입니다. 구간을 먼저 저장하세요.")
    elif ptype not in (lock_svc.PHRASE_TYPE_CHECKIN, lock_svc.PHRASE_TYPE_CONSEC, lock_svc.PHRASE_TYPE_SESSION):
        raise HTTPException(400, "phrase_type은 checkin, consec_loss, session, session:<구간id> 중 하나여야 합니다.")

    # 삭제(비활성화)했던 같은 문구가 있으면 되살림 - phrase 컬럼이 unique라서
    existing = (await db.execute(select(TradeLockPhrase).where(TradeLockPhrase.phrase == phrase))).scalar_one_or_none()
    if existing is not None:
        if existing.is_active and existing.phrase_type == body.phrase_type:
            raise HTTPException(400, "이미 등록된 문구입니다.")
        existing.is_active = True
        existing.phrase_type = body.phrase_type
        row = existing
    else:
        row = TradeLockPhrase(phrase=phrase, phrase_type=body.phrase_type, is_active=True)
        db.add(row)

    try:
        await db.commit()
    except IntegrityError:
        await db.rollback()
        raise HTTPException(400, "이미 등록된 문구입니다.")
    await db.refresh(row)
    from services import guidelines
    guidelines.phrase_added(row.phrase, row.phrase_type)     # 자동 추가가 켜져 있으면 지침에도
    return {"id": row.id, "phrase": row.phrase, "phrase_type": row.phrase_type}


@router.post("/api/phrases/to-guidelines")
async def phrases_to_guidelines(db: AsyncSession = Depends(get_db)):
    """정기 재확인 문구를 지침 목록으로 추가 (이미 있는 건 건너뜀)"""
    from services import guidelines
    return await guidelines.phrases_to_items(db)


class PhraseDefaultsIn(BaseModel):
    phrase_type: str            # checkin | consec_loss | session
    replace: bool = False       # True: 그 종류의 다른 문구는 지우고 기본 문구만


@router.get("/api/phrases/defaults")
async def phrase_defaults():
    from services.phrase_defaults import DEFAULT_PHRASES
    return DEFAULT_PHRASES


@router.post("/api/phrases/defaults")
async def restore_phrase_defaults(body: PhraseDefaultsIn, db: AsyncSession = Depends(get_db)):
    """기본 문구 넣기 - 없는 것만 추가(지운 것은 되살림). replace 면 그 종류의 다른 문구는 지움(비활성화)"""
    from services.phrase_defaults import DEFAULT_PHRASES
    defaults = DEFAULT_PHRASES.get(body.phrase_type)
    if defaults is None:
        raise HTTPException(400, "기본 문구가 있는 종류는 checkin, consec_loss, session 입니다.")
    removed = added = 0
    if body.replace:
        rows = (await db.execute(select(TradeLockPhrase).where(
            TradeLockPhrase.phrase_type == body.phrase_type, TradeLockPhrase.is_active == True))).scalars().all()
        for r in rows:
            if r.phrase not in defaults:
                r.is_active = False
                removed += 1
    for text in defaults:
        row = (await db.execute(select(TradeLockPhrase).where(TradeLockPhrase.phrase == text))).scalar_one_or_none()
        if row is None:
            db.add(TradeLockPhrase(phrase=text, phrase_type=body.phrase_type, is_active=True))
            added += 1
        elif not row.is_active or row.phrase_type != body.phrase_type:
            if row.is_active and not body.replace:
                continue                      # 다른 종류에서 쓰고 있는 같은 문구는 그대로 (phrase 는 unique)
            row.is_active, row.phrase_type = True, body.phrase_type
            added += 1
    await db.commit()
    return {"added": added, "removed": removed}


@router.delete("/api/phrases/{phrase_id}")
async def delete_phrase(phrase_id: int, db: AsyncSession = Depends(get_db)):
    row = (await db.execute(select(TradeLockPhrase).where(TradeLockPhrase.id == phrase_id))).scalar_one_or_none()
    if row is None:
        raise HTTPException(404, "문구를 찾을 수 없습니다.")
    row.is_active = False
    await db.commit()
    return {"deleted": True}


# ── 계좌 ────────────────────────────────────────────────────────────
class AccountIn(BaseModel):
    account_number: str
    password: str
    server: str                  # MT5 로그인 창의 서버 이름 (예: InfinoxLimited-MT5Live)
    lock_enabled: bool = True
    is_default: bool = False


class AccountPatch(BaseModel):
    label: str | None = None             # 계좌 이름 ("" = 지우기)
    archived: bool | None = None         # True = 보관 (MT5 끄고 목록에서 숨김, 거래 기록은 남김) · False = 꺼내기
    lock_enabled: bool | None = None
    is_default: bool | None = None
    password: str | None = None


def _account_out(acc: Account, info: dict | None = None) -> dict:
    return {
        "id": acc.id,
        "account_number": acc.account_number,
        "broker": acc.broker.name if acc.broker else None,
        "server": acc.broker.server if acc.broker else None,
        "is_default": acc.is_default,
        "lock_enabled": acc.lock_enabled,
        "archived": bool(acc.archived),
        "label": acc.label,
        "has_password": bool(acc.password_encrypted),
        # 지금 암호화 키로 풀리는지 - 키가 바뀌었으면(예: .env FERNET_KEY 삭제) 비밀번호를 다시 넣어야 함
        "password_ok": CryptoService().can_decrypt(acc.password_encrypted),
        "mt5_login": mt5_login_state(acc.account_number, info),
    }


async def _get_account(db: AsyncSession, account_id: int) -> Account:
    acc = (await db.execute(
        select(Account).options(selectinload(Account.broker)).where(Account.id == account_id)
    )).scalar_one_or_none()
    if acc is None:
        raise HTTPException(404, "계좌를 찾을 수 없습니다.")
    return acc


async def _make_default(db: AsyncSession, acc: Account) -> None:
    # 기본 계좌는 하나만 (PostgreSQL에 부분 unique 인덱스가 있어서 기존 것을 먼저 끔)
    await db.execute(update(Account).where(Account.id != acc.id).values(is_default=False))
    await db.flush()
    acc.is_default = True


_bg_tasks: set = set()


def _run_in_background(account_id: int, start: bool, action: str | None = None) -> None:
    """터미널 실행·MT5 설치본 복사는 오래 걸릴 수 있어서 응답을 먼저 보내고 뒤에서 처리.
    action: 'restart_terminal' 이면 MT5 재시작 (start=True 처럼 '켜는 중'으로 표시)"""
    fn = RUNTIME.get(action or ("start_account" if start else "stop_account"))
    if fn is None:
        return  # 관리 화면만 따로 띄운 경우(테스트 등)

    if start:
        RUNTIME["starting"].add(account_id)   # 응답 직후 상태 조회에서도 "켜는 중"으로 보이게
    RUNTIME["start_errors"].pop(account_id, None)

    async def job():
        try:
            await fn(account_id)
        except Exception as e:
            RUNTIME["start_errors"][account_id] = str(e)
            print(f"[admin] account_id={account_id} {'MT5 재시작' if action else ('실행' if start else '중지')} 실패: {e}")
        finally:
            RUNTIME["starting"].discard(account_id)

    task = asyncio.create_task(job())
    _bg_tasks.add(task)                      # 참조를 잡아둬야 중간에 사라지지 않음
    task.add_done_callback(_bg_tasks.discard)


@router.get("/api/brokers")
async def list_brokers(db: AsyncSession = Depends(get_db)):
    rows = (await db.execute(select(Broker).order_by(Broker.id))).scalars().all()
    return [{"id": b.id, "name": b.name, "server": b.server} for b in rows]


@router.get("/api/accounts")
async def list_accounts(db: AsyncSession = Depends(get_db)):
    rows = (await db.execute(
        select(Account).options(selectinload(Account.broker)).order_by(Account.id)
    )).scalars().all()
    procs = RUNTIME.get("worker_procs") or {}

    async def one(a: Account) -> dict:
        p = procs.get(a.id)
        running = a.lock_enabled and p is not None and p.poll() is None
        return _account_out(a, await _account_info(a.id) if running else None)

    return list(await asyncio.gather(*(one(a) for a in rows)))


@router.post("/api/accounts")
async def add_account(body: AccountIn, db: AsyncSession = Depends(get_db)):
    number = body.account_number.strip()
    server = body.server.strip()
    if not number.isdigit():
        raise HTTPException(400, "계좌번호는 숫자만 입력하세요.")
    if not body.password:
        raise HTTPException(400, "비밀번호를 입력하세요.")
    if not server:
        raise HTTPException(400, "서버 이름을 입력하세요. MT5 로그인 창에 나오는 이름 그대로 넣으면 됩니다.")

    if (await db.execute(select(Account).where(Account.account_number == number))).scalar_one_or_none():
        raise HTTPException(400, "이미 등록된 계좌번호입니다.")

    broker = (await db.execute(select(Broker).where(Broker.server == server))).scalar_one_or_none()
    if broker is None:
        # 브로커 이름은 서버 이름의 앞부분 (예: InfinoxLimited-MT5Live → InfinoxLimited)
        base = server.split("-")[0] or server
        name, n = base, 2
        while (await db.execute(select(Broker).where(Broker.name == name))).scalar_one_or_none():
            name, n = f"{base}{n}", n + 1
        broker = Broker(name=name, server=server)
        db.add(broker)
        await db.flush()

    acc = Account(
        account_number=number,
        password_encrypted=CryptoService().encrypt(body.password),
        broker_id=broker.id,
        lock_enabled=body.lock_enabled,
        is_default=False,
    )
    db.add(acc)
    await db.flush()

    has_default = (await db.execute(
        select(func.count()).select_from(Account).where(Account.is_default == True)
    )).scalar()
    if body.is_default or not has_default:   # 첫 계좌는 자동으로 기본 계좌
        await _make_default(db, acc)

    await db.commit()
    acc = await _get_account(db, acc.id)

    if acc.lock_enabled:
        _run_in_background(acc.id, start=True)
    return _account_out(acc)


@router.patch("/api/accounts/{account_id}")
async def edit_account(account_id: int, body: AccountPatch, db: AsyncSession = Depends(get_db)):
    acc = await _get_account(db, account_id)
    turned_on = turned_off = False

    if body.label is not None:
        from services.account import clean_label
        acc.label = clean_label(body.label)
    if body.archived is True and not acc.archived:
        # 보관: MT5 끄고, 기본 계좌였으면 다른 계좌를 기본으로
        acc.archived = True
        if acc.lock_enabled:
            acc.lock_enabled = False
            turned_off = True
        if acc.is_default:
            acc.is_default = False
            await db.flush()
            other = (await db.execute(select(Account).where(Account.id != acc.id, Account.archived.is_(False))
                                      .order_by(Account.lock_enabled.desc(), Account.id).limit(1))).scalar_one_or_none()
            if other is not None:
                other.is_default = True
        await db.commit()
        if turned_off:
            _run_in_background(account_id, start=False)
        return _account_out(await _get_account(db, account_id))
    if body.archived is False and acc.archived:
        acc.archived = False                 # 꺼내기 - MT5 는 꺼진 채로 (필요하면 'MT5 실행' 을 켬)
    if acc.archived and (body.is_default or body.lock_enabled):
        raise HTTPException(400, "보관한 계좌입니다. 먼저 '꺼내기'를 누르세요.")

    if body.password:
        acc.password_encrypted = CryptoService().encrypt(body.password)
    if body.is_default:
        await _make_default(db, acc)
        if not acc.lock_enabled and body.lock_enabled is None:    # 기본 계좌는 MT5 도 같이 켬
            body.lock_enabled = True
    if body.lock_enabled is not None and body.lock_enabled != acc.lock_enabled:
        acc.lock_enabled = body.lock_enabled
        turned_on, turned_off = body.lock_enabled, not body.lock_enabled

    await db.commit()
    if turned_on:
        _run_in_background(account_id, start=True)
    if turned_off:
        _run_in_background(account_id, start=False)
    return _account_out(await _get_account(db, account_id))


# ── 자동 업데이트 (services/updater.py) ─────────────────────────────
@router.get("/api/update")
async def update_status(check: bool = False):
    from services import updater
    if check:
        return await updater.check(notify=False)
    return updater.summary()


@router.get("/api/update/source")
async def update_source_get():
    """업데이트 받을 저장소 · 토큰이 있나 (토큰 자체는 안 돌려줌)"""
    from services import updater
    info = updater.release_info()
    return {**updater.source_public(), "using": info["repo"] if info else None}


@router.put("/api/update/source")
async def update_source_put(body: dict):
    """{repo?, token?} - 준 것만 바꿈, 빈 글자 = 지움 (repo 를 지우면 설치 파일에 적힌 저장소로)"""
    from services import updater
    try:
        out = updater.set_source(body.get("repo"), body.get("token"))
    except ValueError as e:
        raise HTTPException(400, str(e))
    print(f"[update] 업데이트 받을 곳: {out['repo'] or '(설치 파일 기본)'} · 토큰 {'있음' if out['has_token'] else '없음'}")
    info = updater.release_info()
    return {**out, "using": info["repo"] if info else None}


@router.get("/api/update/downloads")
async def update_downloads(refresh: bool = False):
    """GitHub 릴리스별 다운로드 횟수 (업데이트 탭)"""
    from services import updater
    try:
        return await updater.downloads(force=refresh)
    except Exception as e:
        raise HTTPException(502, f"GitHub 에서 다운로드 수를 못 가져왔습니다: {e}")


@router.post("/api/update/apply")
async def update_apply():
    from services import updater
    try:
        return updater.apply_in_background()
    except RuntimeError as e:
        raise HTTPException(400, str(e))


@router.post("/api/accounts/{account_id}/restart-mt5")
async def restart_mt5(account_id: int, db: AsyncSession = Depends(get_db)):
    """MT5를 정상 종료 후 다시 띄우고 워커도 다시 실행 (서버 재시작 없이)"""
    acc = await _get_account(db, account_id)
    if not acc.lock_enabled:
        raise HTTPException(400, "MT5 실행이 꺼진 계좌입니다. 먼저 MT5 실행을 켜세요.")
    if account_id in RUNTIME["starting"]:
        raise HTTPException(409, "이미 켜는 중입니다. 잠시 기다려 주세요.")
    if RUNTIME.get("restart_terminal") is None:
        raise HTTPException(503, "이 서버에서는 MT5 재시작을 쓸 수 없습니다.")
    _run_in_background(account_id, start=True, action="restart_terminal")
    return {"ok": True}


@router.delete("/api/accounts/{account_id}")
async def remove_account(account_id: int, db: AsyncSession = Depends(get_db)):
    acc = await _get_account(db, account_id)
    trades = (await db.execute(
        select(func.count()).select_from(Trade).where(Trade.account_id == account_id)
    )).scalar()
    if trades:
        raise HTTPException(400, f"거래 기록이 {trades}건 있어 삭제할 수 없습니다. 대신 '보관'을 누르세요 (목록에서 숨기고 거래 기록은 남김).")

    was_default = acc.is_default
    await db.execute(delete(TradeLock).where(TradeLock.account_id == account_id))
    await db.delete(acc)
    await db.flush()
    if was_default:   # 다른 계좌가 있으면 그중 첫 번째를 기본으로
        other = (await db.execute(select(Account).where(Account.archived.is_(False)).order_by(Account.id).limit(1))).scalar_one_or_none()
        if other is not None:
            other.is_default = True
    await db.commit()

    _run_in_background(account_id, start=False)
    return {"deleted": True}


# ── 잠금 해제 (EA 창·앱과 같은 규칙: 지금 사유에 맞는 문구를 정확히 입력해야 풀림) ──
class UnlockIn(BaseModel):
    phrase: str


@router.get("/api/accounts/{account_id}/unlock-phrase")
async def unlock_phrase(account_id: int, db: AsyncSession = Depends(get_db)):
    await _get_account(db, account_id)
    state = await lock_svc.get_lock_state(db, account_id)
    if not state["locked"]:
        return {"locked": False}
    if state["reason"] == "manual":
        return {"locked": True, "reason": "manual", "phrase": None,
                "message": "수동 잠금은 문구로 풀 수 없습니다. 설정한 시간이 지나야 풀립니다."}

    types = state.get("phrase_types") or [state["phrase_type"]]
    rows = (await db.execute(
        select(TradeLockPhrase.phrase, TradeLockPhrase.weight)
        .where(TradeLockPhrase.is_active == True, TradeLockPhrase.phrase_type.in_(types))
    )).all()
    if not rows:
        return {"locked": True, "reason": state["reason"], "phrase": None,
                "message": "이 잠금에 쓸 문구가 없습니다. 확인 문구 탭에서 먼저 추가하세요."}
    from services.phrase_pick import pick
    return {"locked": True, "reason": state["reason"], "phrase": pick(rows)}


@router.post("/api/accounts/{account_id}/unlock")
async def unlock(account_id: int, body: UnlockIn, db: AsyncSession = Depends(get_db)):
    acc = await _get_account(db, account_id)
    try:
        return await lock_svc.confirm_unlock(db, account_id, acc.account_number, body.phrase.strip())
    except lock_svc.PhraseMismatchError:
        raise HTTPException(400, "문구가 정확히 일치하지 않습니다. 띄어쓰기까지 똑같이 입력하세요.")
    except lock_svc.ManualLockActiveError:
        raise HTTPException(403, "수동 잠금은 문구로 풀 수 없습니다. 설정한 시간이 지나야 풀립니다.")


@router.post("/api/accounts/{account_id}/loss-limit-release")
async def loss_limit_release(account_id: int, db: AsyncSession = Depends(get_db)):
    """일일 손실 한도 잠금 풀기 - 관리 화면에서만 (웹·텔레그램에는 없음)"""
    acc = await _get_account(db, account_id)
    if not await lock_svc.release_loss_limit_lock(db, account_id):
        raise HTTPException(400, "일일 손실 한도로 걸린 잠금이 아닙니다.")
    from services import loss_limit
    loss_limit.log_event(account_id, "release", loss_limit.read_state(account_id))
    print(f"[loss_limit] {acc.account_number} 관리 화면에서 손실 한도 잠금을 풀었습니다")
    try:
        from services.fcm_service import get_fcm_service
        get_fcm_service().send("🔓 일일 손실 한도 잠금 해제", f"계좌 {acc.account_number}: 관리 화면에서 손실 한도 잠금을 풀었습니다.",
                               '{"type":"daily_loss_release"}')
    except Exception:
        pass
    return {"status": "released"}


@router.post("/api/accounts/{account_id}/loss-limit-reset")
async def loss_limit_reset(account_id: int, db: AsyncSession = Depends(get_db)):
    """일일 손실을 0%부터 다시 - 지금 평가금을 새 기준으로 (경고 · 차단 · 청산 단계도 처음부터). 관리 화면에서만.
    손실 한도 잠금이 걸려 있으면 같이 풂. 실제 초기화는 계좌 워커가 2초 안에 (services/loss_limit.request_reset)"""
    from services import loss_limit
    acc = await _get_account(db, account_id)
    released = await lock_svc.release_loss_limit_lock(db, account_id)
    if released:
        loss_limit.log_event(account_id, "release", loss_limit.read_state(account_id), "0%부터 다시 하면서")
    loss_limit.request_reset(account_id)
    print(f"[loss_limit] {acc.account_number} 관리 화면에서 0%부터 다시" + (" (손실 한도 잠금도 풂)" if released else ""))
    return {"status": "reset", "released": released}


# ── 로그 ────────────────────────────────────────────────────────────
def _log_dir() -> str:
    return RUNTIME.get("log_dir") or os.path.join(BASE_DIR, "logs")


@router.get("/api/wallets")
async def wallets_get(refresh: bool = False):
    """바이낸스(읽기 전용 키) · 개인 지갑(여러 네트워크) 잔고 (services/wallets.py)"""
    from services import banks, wallets
    c = wallets.cfg()
    c["banks"] = banks.cfg()
    try:
        data = await wallets.summary(refresh=refresh)
    except Exception as e:
        data = {"error": str(e)}
    return {"config": c, "data": data}


@router.put("/api/wallets")
async def wallets_put(body: dict):
    from services import wallets
    try:
        if body.get("binance_clear"):
            wallets.save_binance(None, None, clear=True)
        elif body.get("binance_key") or body.get("binance_secret"):
            wallets.save_binance(body.get("binance_key"), body.get("binance_secret"))   # 암호화해서 저장 · 응답에 Secret 없음
        from services import banks
        if body.get("codef_clear"):
            banks.clear_codef()
        elif body.get("codef_keys"):
            k = body["codef_keys"]
            banks.set_codef_keys(k.get("client_id"), k.get("client_secret"), k.get("public_key"))   # 암호화해서 저장
        if body.get("manual_banks") is not None:
            banks.set_manual(body["manual_banks"])
        c = wallets.save_cfg(lst=body.get("list"), notify=body.get("notify"))
    except ValueError as e:
        raise HTTPException(400, str(e))
    return {"config": c}


@router.post("/api/wallets/bank")
async def wallets_bank(body: dict):
    """CODEF 은행 연결/해제 - 인터넷뱅킹 비밀번호는 CODEF 공개키로 암호화해서 CODEF 로만 보내고 저장하지 않음"""
    from services import banks, wallets
    try:
        if body.get("disconnect"):
            await banks.disconnect_bank(str(body.get("organization") or ""))
        else:
            await banks.connect_bank(str(body.get("organization") or ""), str(body.get("login_id") or "").strip(),
                                     str(body.get("password") or ""), str(body.get("birth") or ""),
                                     str(body.get("cert_der") or ""), str(body.get("cert_key") or ""))
    except ValueError as e:
        raise HTTPException(400, str(e))
    except Exception as e:
        raise HTTPException(400, f"은행 연결 실패: {e}")
    wallets._cache.clear()
    return {"ok": True}


@router.get("/api/logs")
async def list_logs():
    d = _log_dir()
    if not os.path.isdir(d):
        return []
    files = []
    for name in sorted(os.listdir(d)):
        path = os.path.join(d, name)
        if os.path.isfile(path) and name.endswith(".log"):
            st = os.stat(path)
            files.append({"name": name, "size": st.st_size, "modified": int(st.st_mtime)})
    return files


@router.get("/api/logs/{name}")
async def read_log(name: str, lines: int = 300):
    # 경로 조작 방지: 로그 폴더 안의 .log 파일 이름만 허용
    if os.path.basename(name) != name or not name.endswith(".log"):
        raise HTTPException(400, "잘못된 파일 이름")
    path = os.path.join(_log_dir(), name)
    if not os.path.isfile(path):
        raise HTTPException(404, "로그 파일이 없습니다.")

    lines = max(10, min(lines, 2000))
    with open(path, "rb") as f:
        f.seek(0, os.SEEK_END)
        size = f.tell()
        f.seek(max(0, size - 400_000))  # 끝 400KB만 읽음
        text = f.read().decode("utf-8", errors="replace")
    return {"name": name, "lines": text.splitlines()[-lines:]}


# ── 알림 중요도 (services/alert_level.py) - 관리 화면 텔레그램 탭 '알림 중요도' ──
@router.get("/api/alerts")
async def read_alerts():
    from services import alert_level as al, rooms
    c = al.cfg()
    rt = rooms.routes()
    return {"levels": list(al.LEVELS), "level_kr": al.LEVEL_KR,
            "categories": [{"kind": k, "label": lb, "group": g, "default": al._DEFAULT_LEVEL.get(k, d), "level": c["levels"][k],
                            "room_default": rooms.default_room(k), "room": rt.get(k, "")} for k, lb, d, g in al.CATEGORIES],
            "rooms": [{"key": k, "label": lb, "chat": rooms.chat(k), "desc": rooms.DESC.get(k, "")} for k, lb in rooms.NAMES.items()],
            "rooms_extra": rooms.extras(), "rooms_extra_max": rooms.EXTRA_MAX,
            "urgent_chat_id": c["urgent_chat_id"], "repeat_min": c["repeat_min"], "repeat_max": c["repeat_max"]}


@router.put("/api/alerts")
async def write_alerts(body: dict):
    from services import alert_level as al, rooms
    if isinstance(body.get("rooms"), dict):                   # 정해진 방 chat id (services/rooms.py)
        for k, v in body["rooms"].items():
            v = str(v or "").strip()
            if k not in rooms.NAMES:
                continue
            if not rooms.valid_chat(v):
                raise HTTPException(400, f"{rooms.NAMES[k]} chat id 모양이 아닙니다 (그룹이면 -100 으로 시작하는 숫자)")
            if v != rooms.chat(k):
                rooms.set_chat(k, v)
    if isinstance(body.get("rooms_extra"), list):             # 내가 만든 방
        xs, used = [], set()
        for x in body["rooms_extra"][:rooms.EXTRA_MAX]:
            if not isinstance(x, dict):
                continue
            name, v = str(x.get("name") or "").strip()[:20], str(x.get("chat") or "").strip()
            if not name:
                continue
            if not rooms.valid_chat(v):
                raise HTTPException(400, f"'{name}' chat id 모양이 아닙니다 (그룹이면 -100 으로 시작하는 숫자)")
            key = str(x.get("key") or "")
            if not key.startswith("x") or key in used:
                n = 1
                while f"x{n}" in used or any(str(y.get("key")) == f"x{n}" for y in body["rooms_extra"] if isinstance(y, dict)):
                    n += 1
                key = f"x{n}"
            used.add(key)
            xs.append({"key": key, "name": name, "chat": v})
        gone = {x["key"] for x in rooms.extras()} - used
        rooms.save_extras(xs)
        if gone:
            rooms.save_routes({k: None for k, v in rooms.routes().items() if v in gone})
    if isinstance(body.get("routes"), dict):                  # 알림마다 보낼 방 {종류: 방 key | 'main' | ''(기본)}
        cats = {k for k, *_ in al.CATEGORIES}
        rooms.save_routes({k: (None if (v in ("", None) or v == rooms.default_room(k)) else v)
                           for k, v in body["routes"].items() if k in cats})
    patch = {}
    if isinstance(body.get("levels"), dict):
        patch["levels"] = body["levels"]
    if "urgent_chat_id" in body:
        patch["urgent_chat_id"] = str(body.get("urgent_chat_id") or "").strip()
    for k, lo, hi in (("repeat_min", 1, 60), ("repeat_max", 0, 20)):
        if k in body:
            try:
                v = int(body[k])
            except (TypeError, ValueError):
                raise HTTPException(400, f"{k} 는 숫자여야 합니다.")
            if not lo <= v <= hi:
                raise HTTPException(400, f"{'다시 알림 간격' if k == 'repeat_min' else '다시 알림 횟수'}는 {lo}~{hi} 사이여야 합니다.")
            patch[k] = v
    al.save(patch)
    return await read_alerts()


@router.post("/api/alerts/test")
async def test_alert(body: dict | None = None):
    from services import alert_level as al
    from services.telegram_service import TelegramService
    lv = (body or {}).get("level", "urgent")
    if lv not in al.LEVELS:
        raise HTTPException(400, "level")
    TelegramService().send(f"알림 중요도 시험 · {al.LEVEL_KR[lv]}", "이렇게 보입니다." + (" [✅ 확인] 을 누르면 다시 알림이 멈춥니다." if lv == "urgent" else ""),
                           kind=f"__test_{lv}")
    return {"ok": True}
