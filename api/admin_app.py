# api/admin_app.py
#
# 관리 화면 전용 서버. main.py의 lifespan이 공개 API(:8000)와 같은 프로세스·같은 이벤트 루프에서
# 127.0.0.1:8100 으로 하나 더 띄운다.
#   - 같은 루프라 DB 엔진(asyncpg)을 그대로 같이 쓸 수 있다.
#   - 기본은 127.0.0.1에만 열리므로 다른 PC나 nginx를 거친 요청은 닿지 않는다.
#   - '관리 화면 원격 접속'(services/admin_remote.py)을 켜면 0.0.0.0 으로 다시 열고, 로그인·네트워크 검사를 한다.
#     켜고 끌 때 관리 서버만 다시 연다 (메인 서버·워커는 그대로).
# 포트는 .env 의 ADMIN_PORT 로 바꿀 수 있다.

import asyncio
import contextlib
import os
import socket
import sys
import time
import webbrowser

import uvicorn
from fastapi import FastAPI

from api import admin_router

ADMIN_HOST = "127.0.0.1"
ADMIN_PORT = int(os.getenv("ADMIN_PORT", "8100"))
# 서버를 켜면 관리 화면을 브라우저로 자동으로 연다. 끄려면 .env 에 TRADEROS_OPEN_BROWSER=0
OPEN_BROWSER = os.getenv("TRADEROS_OPEN_BROWSER", "1").strip().lower() not in ("0", "false", "no", "off")
ALREADY_OPEN_WAIT = 8   # 이미 열려 있던 관리 화면 탭이 다시 붙는지 기다리는 시간(초)

admin_app = FastAPI(title="TraderOS 관리", docs_url=None, redoc_url=None, openapi_url=None)


class _AdminRustFirst:
    """🦀 관리 API 도 Rust 먼저 (rust/server/src/admin.rs) - Rust /rs/health 의 routes 에 '/admin/api/…' 로 적힌 것만
    로그인 검사(admin_remote.check)를 여기서 먼저 하고, 통과하면 Rust 에게 · Rust 가 2xx 가 아니면 Python 이 원래대로
    (8100 직접 · :8000/admin 둘 다 이 앱을 지나감)
    바꾸는 요청(PUT · POST · PATCH · DELETE)도 같음 - Rust 는 아무것도 안 바꿨을 때만 2xx 가 아닌 답을 냄 (그래서 Python 이 다시 해도 한 번)"""

    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        path = scope.get("path", "") if scope["type"] == "http" else ""
        method = scope.get("method")
        if scope["type"] != "http" or method not in ("GET", "PUT", "POST", "PATCH", "DELETE") or not path.startswith("/api/"):
            return await self.app(scope, receive, send)
        try:
            from services import rust_server
            hit = await rust_server.route_for(method, "/admin" + path)
        except Exception:
            hit = False
        if not hit:
            return await self.app(scope, receive, send)
        try:
            from starlette.requests import Request
            from services import admin_remote
            req = Request(scope)
            ok, _, _ = admin_remote.check(req)
            if ok and method != "GET" and not admin_remote.is_local(req) and not admin_remote.same_origin(req):
                ok = False                           # 바꾸는 요청은 원래 규칙대로 (Python 이 판정)
        except Exception:
            ok = False
        if not ok:                                   # 거절 글은 Python 이 원래대로
            return await self.app(scope, receive, send)
        body = b""
        if method != "GET":
            more = True
            while more:
                m = await receive()
                body += m.get("body", b"")
                more = m.get("more_body", False)
        r = None
        try:
            from services.worker_client import shared_client
            qs = scope.get("query_string", b"").decode("latin-1")
            hdr = {"Content-Type": "application/json", "x-admin-local": "1" if admin_remote.is_local(req) else "0",
                   "x-admin-via": str(scope.get("traderos_via") or "")}
            r = await shared_client().request(method, f"{rust_server.BASE}/rs/admin{path}" + (f"?{qs}" if qs else ""),
                                              content=body if method != "GET" else None, headers=hdr, timeout=120)
            if not (200 <= r.status_code < 300 or (method == "GET" and r.status_code in (302, 307) and r.headers.get("location"))):
                r = None                                 # (바로가기 GET 은 Rust 의 307 도 그대로)
        except Exception:
            r = None
        if r is None:
            rust_server.FIRST["python"] += 1
            sent = False

            async def replay():
                nonlocal sent
                if not sent:
                    sent = True
                    return {"type": "http.request", "body": body, "more_body": False}
                return await receive()
            return await self.app(scope, replay if method != "GET" else receive, send)
        rust_server.FIRST["rust"] += 1
        await send({"type": "http.response.start", "status": r.status_code,
                    "headers": [(b"content-type", r.headers.get("content-type", "application/json").encode()),
                                (b"content-length", str(len(r.content)).encode()), (b"x-served-by", b"rust")]
                               + ([(b"location", r.headers["location"].encode())] if r.headers.get("location") else [])})
        await send({"type": "http.response.body", "body": r.content})


admin_app.add_middleware(_AdminRustFirst)
admin_app.include_router(admin_router.login_router)   # 로그인 화면·로그인 (원격일 때 로그인 전에도 열림)
admin_app.include_router(admin_router.router)

_current: dict = {"server": None, "task": None, "host": None}


class _EmbeddedServer(uvicorn.Server):
    """Ctrl+C 같은 종료 신호는 메인 서버(:8000)가 받게 하고, 이 서버는 신호 처리기를 건드리지 않음."""

    def install_signal_handlers(self) -> None:  # uvicorn 0.29 미만
        pass

    @contextlib.contextmanager
    def capture_signals(self):  # uvicorn 0.29 이상
        yield


def _rust_port() -> bool:
    """🦀 8100 을 Rust 가 엶 (data/rust_admin_port.on) - 이 앱은 127.0.0.1:8101 에서만 (Rust 가 넘겨줌)"""
    from services import admin_remote
    return os.path.exists(admin_remote.RUST_PORT_FLAG)


def _bind_host() -> str:
    from services import admin_remote
    if _rust_port():
        return ADMIN_HOST
    return "0.0.0.0" if admin_remote.cfg()["enabled"] else ADMIN_HOST


def public_host() -> str | None:
    """관리 화면이 지금 열린 주소 (Rust 가 8100 을 열면 원격 접속 설정대로 - Rust 가 2초 안에 다시 엶)"""
    if _rust_port():
        from services import admin_remote
        return "0.0.0.0" if admin_remote.cfg()["enabled"] else ADMIN_HOST
    return _current.get("host")


def _bind_port() -> int:
    return ADMIN_PORT + 1 if _rust_port() else ADMIN_PORT


def _make_socket(host: str) -> socket.socket:
    """직접 포트를 열어 uvicorn 에 넘김 - 포트를 못 열어도 uvicorn 이 프로세스를 끝내지(sys.exit) 않게"""
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    if sys.platform == "win32" and hasattr(socket, "SO_EXCLUSIVEADDRUSE"):
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)   # 다른 프로그램이 같은 포트를 가로채지 못하게
    else:
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    try:
        sock.bind((host, _bind_port()))
        sock.listen(128)
    except OSError:
        sock.close()
        raise
    sock.setblocking(False)
    return sock


def _serve(host: str) -> tuple[_EmbeddedServer | None, asyncio.Task | None]:
    try:
        sock = _make_socket(host)
    except OSError as e:
        print(f"[admin] 관리 화면 포트 {_bind_port()} 을(를) 열지 못했습니다: {e} (다른 프로그램이 쓰는 중인지 확인)")
        return None, None
    config = uvicorn.Config(admin_app, log_level="warning", lifespan="off")
    server = _EmbeddedServer(config)
    task = asyncio.create_task(server.serve(sockets=[sock]))
    _current.update(server=server, task=task, host=host)
    return server, task


def start_admin_server() -> tuple[_EmbeddedServer, asyncio.Task]:
    host = _bind_host()
    server, task = _serve(host)
    print(f"[admin] 관리 화면: http://{ADMIN_HOST}:{ADMIN_PORT}/" + (f" (🦀 Rust 가 받아 127.0.0.1:{_bind_port()} 로 넘김)" if _rust_port() else "")
          + ("  (원격 접속 켜짐 - 같은 네트워크·Tailscale 에서 비밀번호로)" if host != ADMIN_HOST else ""))
    if OPEN_BROWSER and server:
        asyncio.create_task(_open_browser_when_ready(server))
    return server, task


async def rebind() -> None:
    """원격 접속을 켜고 끌 때 관리 서버만 다시 연다"""
    host = _bind_host()
    if host == _current.get("host") or _rust_port():          # Rust 가 8100 을 열 때는 Rust 가 다시 엶
        return
    await asyncio.sleep(0.5)                  # 설정 저장 응답이 먼저 나가게
    old_server, old_task = _current.get("server"), _current.get("task")
    if old_server:
        old_server.should_exit = True
        with contextlib.suppress(Exception):
            await asyncio.wait_for(old_task, timeout=5)
    for _ in range(10):
        server, _task = _serve(host)
        if server:
            print(f"[admin] 관리 화면을 {host}:{ADMIN_PORT} 로 다시 열었습니다"
                  + (" (원격 접속 켜짐)" if host != ADMIN_HOST else " (이 PC에서만)"))
            return
        await asyncio.sleep(1)
    print("[admin] ⚠️ 관리 화면을 다시 열지 못했습니다 - 서버를 재시작하세요.")


async def _open_browser_when_ready(server: "_EmbeddedServer") -> None:
    """관리 서버가 뜨면 브라우저로 연다.
    서버를 재시작할 때마다 탭이 늘어나지 않게, 이미 열려 있던 관리 화면이 몇 초 안에
    다시 접속해 오면(화면이 4초마다 ping) 새로 열지 않는다."""
    for _ in range(100):                 # 최대 10초 - 포트를 못 열었으면 그냥 포기
        if getattr(server, "started", False):
            break
        await asyncio.sleep(0.1)
    else:
        return
    since = time.time()
    await asyncio.sleep(ALREADY_OPEN_WAIT)
    seen = admin_router.RUNTIME.get("page_seen_at") or 0
    try:                                  # 🦀 Rust 가 ping 을 받았으면 남긴 시각 (rust/server/src/main.rs /rs/admin/api/ping)
        from services.settings_service import DATA_DIR
        with open(os.path.join(DATA_DIR, "admin_page_seen.txt"), encoding="utf-8") as f:
            seen = max(seen, float(f.read().strip() or 0))
    except (OSError, ValueError):
        pass
    if seen >= since:
        return
    url = f"http://{ADMIN_HOST}:{ADMIN_PORT}/"
    try:
        await asyncio.to_thread(webbrowser.open, url)
    except Exception as e:
        print(f"[admin] 브라우저를 열지 못했습니다 ({e}). 직접 {url} 을 여세요.")


async def stop_admin_server(server: _EmbeddedServer, task: asyncio.Task) -> None:
    # 원격 접속을 켜고 끄면 서버가 바뀌므로 지금 떠 있는 것을 끈다
    server, task = _current.get("server") or server, _current.get("task") or task
    if not server:
        return
    server.should_exit = True
    with contextlib.suppress(Exception):
        await asyncio.wait_for(task, timeout=5)
