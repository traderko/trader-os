# services/rust_server.py
#
# 🦀 Rust 서버(traderos_server.exe) 켜고 끄기 - Python 서버(FastAPI) 옆에서 127.0.0.1:8200 으로 돎
#   - 파일: native/traderos_server.exe (rust/server 를 릴리스 때 Windows 에서 빌드) - 없으면 아무것도 안 함
#   - 서버가 켜질 때 남아 있던 것을 끄고 새로 켬 · 죽으면 1분 안에 다시 켬 · 서버가 꺼질 때 같이 끔
#   - 웹은 /rs/… 로 부르면 FastAPI 가 여기로 넘겨줌 (api/rs_router.py) - 꺼져 있으면 웹이 Python 주소로 다시 부름
#   - 출력: logs/rust_server.log

import asyncio
import json
import os
import subprocess
import sys
import time

PORT = 8200
BASE = f"http://127.0.0.1:{PORT}"
# 🚪 정문: start.bat 이 Rust 서버가 있으면 Python 을 127.0.0.1:8001 에 띄움 (TRADEROS_PY_PORT) → Rust 가 0.0.0.0:8000 을 받아 Python 에게 넘김
#   EA(127.0.0.1:8000) · nginx · 웹 · 앱 주소는 그대로. Rust 정문이 안 열리면 Python 이 8000 을 대신 엶 (front_guard)
PY_PORT = int(os.getenv("TRADEROS_PY_PORT", "8000"))
FRONT = PY_PORT != 8000
PUBLIC_PORT = 8000
PY_BASE = f"http://127.0.0.1:{PY_PORT}"   # Rust 가 알림을 부탁하는 곳 (POST /internal/notify - api/internal_router.py)
FRONT_STATE = {"fallback": False, "since": None, "fails": 0}
_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXE = os.path.join(_ROOT, "native", "traderos_server.exe" if os.name == "nt" else "traderos_server")
_proc: subprocess.Popen | None = None
# 🧭 지킴이(start.bat → traderos_server --supervise)가 Rust 서버를 켜고 지켜봄 → Python 은 켜지도 끄지도 않음
SUPERVISED = bool(os.getenv("TRADEROS_SUPERVISOR"))
_started_at = 0.0
_starts = 0


def available() -> bool:
    return os.path.isfile(EXE)


def _kill_leftover() -> None:
    """지난번 서버가 비정상으로 꺼져 남은 traderos_server 끄기 (포트 8200 을 잡고 있으면 새로 못 켬)"""
    if os.name == "nt":
        subprocess.run(["taskkill", "/F", "/IM", "traderos_server.exe"], capture_output=True)


def start() -> bool:
    global _proc, _started_at, _starts
    if not available():
        return False
    if SUPERVISED:
        return True                    # 지킴이가 켬 (여기서 traderos_server.exe 를 끄면 지킴이까지 꺼짐)
    if _proc and _proc.poll() is None:
        return True
    _kill_leftover()
    from db.session import DATA_DIR
    log_dir = os.path.join(_ROOT, "logs")
    os.makedirs(log_dir, exist_ok=True)
    log = open(os.path.join(log_dir, "rust_server.log"), "a", encoding="utf-8")
    flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    try:
        args = [EXE, "--port", str(PORT), "--data", DATA_DIR, "--py", PY_BASE]
        if FRONT and not FRONT_STATE["fallback"]:      # 정문 - Python 이 대신 받고 있으면 Rust 는 안 엶
            args += ["--front", f"0.0.0.0:{PUBLIC_PORT}", "--front-to", PY_BASE]
        _proc = subprocess.Popen(args, stdout=log, stderr=log, cwd=_ROOT, creationflags=flags)
    except Exception as e:
        print(f"[rust] 🦀 Rust 서버 못 켬: {e}")
        _proc = None
        return False
    _started_at = time.time()
    _starts += 1
    print(f"[rust] 🦀 Rust 서버 켬 (pid {_proc.pid}, 포트 {PORT})")
    return True


def stop() -> None:
    global _proc
    if SUPERVISED:
        return
    if _proc and _proc.poll() is None:
        try:
            _proc.terminate()
            _proc.wait(5)
        except Exception:
            try:
                _proc.kill()
            except Exception:
                pass
    _proc = None


async def watch() -> None:
    """죽으면 다시 켬 (1분마다 확인) - 지킴이가 있으면 지킴이가 함"""
    if SUPERVISED:
        return
    while True:
        await asyncio.sleep(60)
        try:
            if available() and (_proc is None or _proc.poll() is not None):
                print("[rust] Rust 서버가 꺼져 있어 다시 켬")
                start()
        except Exception as e:
            print(f"[rust] 확인 실패: {e}")


async def _port_open(port: int) -> bool:
    try:
        r, w = await asyncio.wait_for(asyncio.open_connection("127.0.0.1", port), 1.5)
        w.close()
        return True
    except Exception:
        return False


async def front_guard(app) -> None:
    """🚪 정문 지키기 (FRONT 일 때) - 5초마다 8000 이 열려 있는지. 10초 넘게 닫혀 있으면 Python 이 8000 을 대신 엶
    (Rust 가 안 켜지거나 죽었을 때 EA 잠금 확인이 끊기지 않게) - 그 뒤로는 서버를 다시 켤 때까지 Python 이 8000"""
    if not FRONT:
        return
    await asyncio.sleep(15)
    while not FRONT_STATE["fallback"]:
        try:
            if await _port_open(PUBLIC_PORT):
                FRONT_STATE["fails"] = 0
            else:
                FRONT_STATE["fails"] += 1
                if FRONT_STATE["fails"] >= 2:
                    import uvicorn
                    print(f"[rust] 🚪 Rust 정문(:{PUBLIC_PORT})이 닫혀 있어 Python 이 대신 엶")
                    FRONT_STATE["fallback"], FRONT_STATE["since"] = True, time.time()
                    srv = uvicorn.Server(uvicorn.Config(app, host="0.0.0.0", port=PUBLIC_PORT, lifespan="off", log_level="warning"))
                    asyncio.create_task(srv.serve())
                    return
        except Exception as e:
            print(f"[rust] 정문 확인 실패: {e}")
        await asyncio.sleep(5)


def front_line() -> str | None:
    if not FRONT:
        return None
    if FRONT_STATE["fallback"]:
        return f"🚪 정문(:{PUBLIC_PORT}): Rust 가 안 열려 Python 이 대신 받는 중 (서버를 다시 켜면 다시 Rust)"
    return f"🚪 정문(:{PUBLIC_PORT})은 Rust · Python 은 127.0.0.1:{PY_PORT}"


_jobs: dict = {"at": 0.0, "jobs": [], "routes": [], "shadow": [], "watch": [], "once": []}


async def _refresh() -> None:
    """/rs/health 를 15초에 한 번만 물어 기억 (맡은 일 jobs · 먼저 받는 주소 routes)"""
    if time.time() - _jobs["at"] <= 15:
        return
    _jobs["at"] = time.time()
    try:
        from services.worker_client import shared_client
        r = await shared_client().get(BASE + "/rs/health", timeout=2)
        j = r.json()
        _jobs["jobs"] = list(j.get("jobs") or [])
        pat = lambda xs: [(x.split(" ", 1)[0], x.split(" ", 1)[1].strip("/").split("/")) for x in (xs or []) if isinstance(x, str) and " /" in x]
        _jobs["routes"] = pat(j.get("routes"))
        _jobs["shadow"] = pat(j.get("shadow"))
        _jobs["watch"] = pat(j.get("watch"))
        _jobs["once"] = pat(j.get("once"))
    except Exception:
        _jobs["jobs"], _jobs["routes"], _jobs["shadow"], _jobs["watch"], _jobs["once"] = [], [], [], [], []


def _match(pat: list[str], segs: list[str]) -> bool:
    return len(pat) == len(segs) and all(p == s or (p.startswith("{") and p.endswith("}") and s) for p, s in zip(pat, segs))


async def route_for(method: str, path: str) -> bool:
    """이 요청을 Rust 가 먼저 받나 (Rust /rs/health 의 routes) - Rust 가 꺼져 있으면 False
    지켜보다 Python 과 달랐던 주소(LATCHED)는 서버를 다시 켤 때까지 Python 이"""
    if not available():
        return False
    await _refresh()
    segs = path.strip("/").split("/")
    return any(m == method and _match(p, segs) and f"{m} /" + "/".join(p) not in LATCHED for m, p in _jobs["routes"])


async def once_for(method: str, path: str) -> bool:
    """🧱 주문 주소인가 (Rust /rs/health 의 once) - Rust 답을 끝까지 그대로 (실패해도 Python 이 다시 주문하지 않게)"""
    if not available():
        return False
    await _refresh()
    segs = path.strip("/").split("/")
    return any(m == method and _match(p, segs) for m, p in _jobs.get("once") or [])


async def watch_for(method: str, path: str) -> str | None:
    """👀 그림자에서 넘어와 지켜보는 주소면 그 모양 - Rust 가 답한 뒤 Python 도 뒤에서 답을 내 맞춰 봄"""
    if not available():
        return None
    await _refresh()
    segs = path.strip("/").split("/")
    for m, p in _jobs["watch"]:
        if m == method and _match(p, segs):
            return f"{m} /" + "/".join(p)
    return None


# 👀 지켜보기 - 주소마다 30초에 한 번 · {same, diff, changed(다시 물으니 같음), skip}
WATCH: dict[str, dict] = {}
LATCHED: set[str] = set()
_watch_last: dict[str, float] = {}
WATCH_EVERY = 30.0


def watch_due(route: str) -> bool:
    if route in LATCHED:
        return False
    t = time.time()
    if t - _watch_last.get(route, 0) < WATCH_EVERY:
        return False
    _watch_last[route] = t
    return True


async def _py_answer(app, scope) -> tuple[int, bytes]:
    """Python 이 같은 GET 에 낼 답 (보내지 않고 모으기만)"""
    got = {"status": 0, "body": b""}

    async def rcv():
        return {"type": "http.request", "body": b"", "more_body": False}

    async def snd(m):
        if m["type"] == "http.response.start":
            got["status"] = m["status"]
        elif m["type"] == "http.response.body":
            got["body"] += m.get("body", b"")
    await app(dict(scope), rcv, snd)
    return got["status"], got["body"]


async def watch_check(app, scope, route: str, path: str, qs: str, rs_body: bytes) -> None:
    """Rust 가 이미 답한 뒤 - Python 답을 내 맞춰 봄. 다르면 둘 다 한 번 더 물어 (그 사이 값이 바뀌었을 수도) 그래도 다르면
    그 주소는 Python 으로 + 텔레그램 알림 + logs/rust_shadow_routes.log"""
    st = WATCH.setdefault(route, {"same": 0, "diff": 0, "changed": 0, "skip": 0})
    try:
        rs = json.loads(rs_body)
        code, body = await _py_answer(app, scope)
        if code != 200:
            st["skip"] += 1
            return
        py = json.loads(body)
        if py == rs:
            st["same"] += 1
            return
        from services.worker_client import shared_client
        r = await shared_client().get(f"{BASE}/rs{path}" + (f"?{qs}" if qs else ""), timeout=8)
        code2, body2 = await _py_answer(app, scope)
        if r.status_code == 200 and code2 == 200 and r.json() == json.loads(body2):
            st["changed"] += 1
            return
        st["diff"] += 1
        LATCHED.add(route)
        _shadow_log(route, f"👀 지켜보다 다름 → Python 으로 {path}?{qs}\n  Python={json.dumps(py, ensure_ascii=False)[:1500]}\n"
                           f"  Rust  ={json.dumps(rs, ensure_ascii=False)[:1500]}", 1)
        from services import lock_shadow
        await asyncio.to_thread(lock_shadow._tg, f"🦀 <b>Rust 답이 Python 과 달라요</b>\n주소: {route}\n"
                                                 f"→ 이 주소는 지금부터 <b>Python 이 답해요</b> (서버를 다시 켤 때까지)\n자세한 건 logs\\rust_shadow_routes.log")
    except Exception as e:
        st["skip"] += 1
        print(f"[rust] 지켜보기 실패 {route}: {type(e).__name__}")


async def shadow_for(method: str, path: str) -> str | None:
    """🌒 그림자 주소면 그 주소 모양 ("GET /trades/{trade_id}") - Python 이 답하고 Rust 답과 맞춰 봄"""
    if not available():
        return None
    await _refresh()
    segs = path.strip("/").split("/")
    for m, p in _jobs["shadow"]:
        if m == method and _match(p, segs):
            return f"{m} /" + "/".join(p)
    return None


# 🌒 그림자 비교 - 주소마다 {same, diff, skip, fail} · 다르면 logs/rust_shadow_routes.log
SHADOW: dict[str, dict] = {}
_shadow_last: dict[str, float] = {}
_shadow_tasks: set = set()
SHADOW_EVERY = 3.0          # 주소마다 3초에 한 번만 맞춰 봄 (부담 줄이기)


def shadow_check(route: str, path: str, qs: str, py_body: bytes) -> None:
    t = time.time()
    if t - _shadow_last.get(route, 0) < SHADOW_EVERY:
        return
    _shadow_last[route] = t
    task = asyncio.create_task(_shadow_compare(route, path, qs, py_body))
    _shadow_tasks.add(task)
    task.add_done_callback(_shadow_tasks.discard)


async def _shadow_compare(route: str, path: str, qs: str, py_body: bytes) -> None:
    import json
    st = SHADOW.setdefault(route, {"same": 0, "diff": 0, "skip": 0, "fail": 0})
    try:
        py = json.loads(py_body)
    except ValueError:
        return
    try:
        from services.worker_client import shared_client
        r = await shared_client().get(f"{BASE}/rs{path}" + (f"?{qs}" if qs else ""), timeout=8)
    except Exception as e:
        st["fail"] += 1
        return
    if r.status_code == 409:
        st["skip"] += 1                     # Rust 가 '이건 Python 이' 라고 한 경우
        return
    if r.status_code != 200:
        st["fail"] += 1
        _shadow_log(route, f"Rust {r.status_code}: {r.text[:300]}", st["fail"])
        return
    try:
        rs = r.json()
    except ValueError:
        st["fail"] += 1
        return
    if rs == py:
        st["same"] += 1
        return
    st["diff"] += 1
    _shadow_log(route, f"다름 {path}?{qs}\n  Python={json.dumps(py, ensure_ascii=False)[:1500]}\n  Rust  ={json.dumps(rs, ensure_ascii=False)[:1500]}", st["diff"])


def _shadow_log(route: str, msg: str, n: int) -> None:
    if n > 5 and n % 100:
        return
    try:
        from datetime import datetime, timedelta, timezone
        p = os.path.join(_ROOT, "logs", "rust_shadow_routes.log")
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(p, "a", encoding="utf-8") as f:
            f.write(f"[{datetime.now(timezone(timedelta(hours=9))):%Y-%m-%d %H:%M:%S}] {route} {msg}\n")
    except OSError:
        pass


# 📊 실시간 현황 그림자 - Python 이 1분에 한 번 자기 재료를 Rust 에게 주고 글 · 버튼을 맞춰 봄
LIVE = {"same": 0, "diff": 0, "fail": 0}


async def live_check(inp: dict, py_text: str, py_markup: dict) -> None:
    try:
        from services.worker_client import shared_client
        body = json.dumps(inp, ensure_ascii=False, default=str)
        r = await shared_client().post(BASE + "/rs/live/render", content=body.encode(),
                                       headers={"Content-Type": "application/json"}, timeout=5)
        if r.status_code != 200:
            LIVE["fail"] += 1
            _shadow_log("📊 실시간 현황", f"Rust {r.status_code}: {r.text[:300]}", LIVE["fail"])
            return
        j = r.json()
    except Exception as e:
        LIVE["fail"] += 1
        return
    if j.get("text") == py_text and j.get("markup") == py_markup:
        LIVE["same"] += 1
        return
    LIVE["diff"] += 1
    import difflib
    d = "\n".join(difflib.unified_diff(py_text.split("\n"), (j.get("text") or "").split("\n"), "Python", "Rust", lineterm="", n=1))
    if j.get("markup") != py_markup:
        d += f"\n  버튼 Python={json.dumps(py_markup, ensure_ascii=False)[:800]}\n  버튼 Rust  ={json.dumps(j.get('markup'), ensure_ascii=False)[:800]}"
    _shadow_log("📊 실시간 현황", "다름\n" + d[:3000] + "\n  재료=" + body[:4000], LIVE["diff"])


# 📊 실시간 현황 - 그림자에서 20번 같고 한 번도 다르지 않으면 Rust 가 재료를 모아 글을 만듦 (Python 은 고정 메시지만 고침)
#   그래도 10분에 한 번은 Python 이 직접 만들어 맞춰 봄 · Rust 가 실패하면 그때그때 Python 이
LIVE_BUILD = {"rust": 0, "python": 0}
LIVE_READY_SAME = 20


def live_ready() -> bool:
    return available() and LIVE["same"] >= LIVE_READY_SAME and LIVE["diff"] == 0


async def live_build() -> dict | None:
    try:
        from services.worker_client import shared_client
        r = await shared_client().get(BASE + "/rs/live/build", timeout=15)
        if r.status_code == 200:
            j = r.json()
            if isinstance(j.get("text"), str) and isinstance(j.get("markup"), dict):
                LIVE_BUILD["rust"] += 1
                return j
    except Exception:
        pass
    LIVE_BUILD["python"] += 1
    return None


async def live_force() -> None:
    """🦀 실시간 현황 바로 갱신 (Rust 가 고치는 중일 때 - rust/server/src/lvl.rs)"""
    try:
        from services.worker_client import shared_client
        await shared_client().post(BASE + "/rs/live/force", timeout=3)
    except Exception:
        pass


def tg_pending(cid: str, entry: dict | None) -> None:
    """🦀 텔레그램 '입력 기다리는 중'을 Rust 에게 (rust/server/src/tgp.rs - 같은 목록을 나눠 가짐) · 기다리지 않음"""
    import json as _json
    try:
        body = {"cid": str(cid), "entry": _json.loads(_json.dumps(entry, default=str)) if entry is not None else None}
        loop = asyncio.get_running_loop()
    except Exception:
        return

    async def _go():
        try:
            from services.worker_client import shared_client
            await shared_client().post(BASE + "/rs/tg/pending", json=body, timeout=3)
        except Exception:
            pass
    t = loop.create_task(_go())
    _bg_pending.add(t)
    t.add_done_callback(_bg_pending.discard)


_bg_pending: set = set()


async def guide_margin_entry(aid: int, acc: str, entry: str) -> bool:
    """🦀 진입 때 비중 경고를 Rust 에게 (증거금 단계 기록이 Rust 에 있어서 - rust/server/src/gd.rs). False = Python 이 직접"""
    try:
        from services.worker_client import shared_client
        r = await shared_client().post(BASE + "/rs/guide/margin-entry", json={"aid": aid, "acc": acc, "entry": entry}, timeout=30)
        return r.status_code == 200
    except Exception:
        return False


async def addon_sweep(aid: int) -> bool:
    """🦀 청산 뒤 추가 리밋 정리를 Rust 에게 (rust/server/src/ad.rs). False = Python 이 직접"""
    try:
        from services.worker_client import shared_client
        r = await shared_client().post(BASE + "/rs/addon/sweep", json={"aid": aid}, timeout=5)
        return r.status_code == 200
    except Exception:
        return False


def live_line() -> str | None:
    n = LIVE["same"] + LIVE["diff"] + LIVE["fail"]
    if not n:
        return None
    line = f"📊 실시간 현황 그림자 (1분마다 · 같은 재료로 Rust 가 만든 글): 같음 {LIVE['same']} · 다름 {LIVE['diff']}"
    if LIVE["fail"]:
        line += f" · Rust 실패 {LIVE['fail']}"
    if LIVE["diff"] or LIVE["fail"]:
        line += " (logs/rust_shadow_routes.log)"
    if live_ready() or LIVE_BUILD["rust"]:
        line += f"\n📊 실시간 현황은 Rust 가 만듦 · {LIVE_BUILD['rust']}번 (Rust 실패로 Python 이 {LIVE_BUILD['python']}번) · 10분마다 Python 도 만들어 맞춰 봄"
    elif not LIVE["diff"]:
        line += f" · {LIVE_READY_SAME}번 같으면 Rust 가 만들기 시작"
    return line


def watch_line() -> str | None:
    if not WATCH:
        return None
    tot = {k: sum(v[k] for v in WATCH.values()) for k in ("same", "diff", "changed", "skip")}
    line = f"👀 넘어온 주소 지켜보기 ({len(_jobs['watch'])}개 · 30초마다): 같음 {tot['same']} · 다름 {tot['diff']}"
    if tot["changed"]:
        line += f" · 그 사이 바뀜 {tot['changed']}"
    if LATCHED:
        line += "\n   Python 으로 돌아간 곳: " + ", ".join(sorted(LATCHED)[:6]) + " (logs/rust_shadow_routes.log)"
    return line


def shadow_line() -> str | None:
    if not SHADOW:
        return None
    tot = {k: sum(v[k] for v in SHADOW.values()) for k in ("same", "diff", "skip", "fail")}
    line = f"🌒 그림자 비교 (주소 {len(_jobs['shadow'])}개): 같음 {tot['same']} · 다름 {tot['diff']}"
    if tot["skip"]:
        line += f" · Python 몫 {tot['skip']}"
    if tot["fail"]:
        line += f" · Rust 실패 {tot['fail']}"
    bad = [r for r, v in SHADOW.items() if v["diff"] or v["fail"]]
    if bad:
        line += "\n   다른 곳: " + ", ".join(bad[:6]) + " (logs/rust_shadow_routes.log)"
    return line


# 🦀 Rust 먼저 · Python 보조 - 몇 번 Rust 가 답했고 몇 번 Python 이 대신 답했나 (/update)
FIRST = {"rust": 0, "python": 0, "since": time.time()}


async def handles(job: str) -> bool:
    """Rust 서버가 지금 그 일을 맡아 하고 있나 (/rs/health 의 "jobs" · 15초 기억)
      5단계: "retrace" (↩️ 1시간봉 되돌림 알림) - 맡고 있으면 Python 은 계산만 하고 안 보냄 (두 번 안 가게)
      Rust 가 꺼져 있거나 대답이 없으면 False → Python 이 그대로 보냄"""
    if not available():
        return False
    await _refresh()
    return job in _jobs["jobs"]


async def status() -> dict:
    """{"on": bool, "version", "uptime_s", "why"} - /update 등에 보여 줌"""
    if not available():
        return {"on": False, "why": "이 버전에는 Rust 서버 파일이 없어요"}
    try:
        from services.worker_client import shared_client
        r = await shared_client().get(BASE + "/rs/health", timeout=2)
        j = r.json()
        return {"on": True, "version": j.get("version"), "uptime_s": j.get("uptime_s"), "jobs": j.get("jobs") or [],
                "tg_handled": j.get("tg_handled"), "lock_fallbacks": j.get("lock_fallbacks"), "lock_direct": j.get("lock_direct"), "lock_direct_off": j.get("lock_direct_off"), "access": j.get("access"), "trades_shadow": j.get("trades_shadow"), "notify_sent": j.get("notify_sent"), "chart_font": j.get("chart_font"), "starts": _starts}
    except Exception as e:
        return {"on": False, "why": f"응답 없음 ({type(e).__name__})", "starts": _starts}


async def status_line() -> str:
    from services import native
    s = await status()
    if s["on"]:
        up = int(s.get("uptime_s") or 0)
        t = f"{up // 3600}시간 {up % 3600 // 60}분" if up >= 3600 else f"{up // 60}분"
        line = f"🦀 Rust 서버 v{s['version']} 켜짐 · {t}째"
        if "retrace" in (s.get("jobs") or []):
            line += "\n🦀 ↩️ 1시간봉 되돌림 알림은 Rust 가 보냄"
        if "fx" in (s.get("jobs") or []):
            line += "\n🦀 💱 원화 환율은 Rust 가 받음 (Python 은 그 값을 씀)"
        if "backup" in (s.get("jobs") or []):
            line += "\n🦀 💾 매일 자동 백업은 Rust 가 만들고 보냄"
        if "bob" in (s.get("jobs") or []):
            line += "\n🦀 📈 돌파캔들(BOB) 확인 · 알림 · /돌파 는 Rust 가"
        if "oneway" in (s.get("jobs") or []):
            line += "\n🦀 📏 원웨이 확인 · 알림 · 차트 그림은 Rust 가 (/원웨이 명령은 Python)"
        if "withdraw" in (s.get("jobs") or []):
            line += "\n🦀 💸 출금 알림 (장 바뀌기 전 · 출금 확인 · 큰 수익) 은 Rust 가"
        if "wallets" in (s.get("jobs") or []):
            line += "\n🦀 📥 지갑 입금 알림 (바이낸스 · 개인 지갑) 은 Rust 가 (/잔고 · 은행은 Python)"
        if "ma_touch" in (s.get("jobs") or []):
            line += "\n🦀 🎯 3분 · 5분 120이평 터치 알림 (피해야 할 구간 체크 포함) 은 Rust 가 (/장기 명령은 Python)"
        if "weather" in (s.get("jobs") or []):
            line += "\n🦀 🌤 아침 날씨는 Rust 가 (/날씨 · /컨디션 명령은 Python)"
        if "ktr_brief" in (s.get("jobs") or []):
            line += "\n🦀 📏 장 시작 KTR 브리핑은 Rust 가 (/ktr 명령은 Python)"
        if "double_pattern" in (s.get("jobs") or []):
            line += "\n🦀 📉 더블탑 · 더블바텀 확인 · 알림 · 차트는 Rust 가 (/쌍봉 명령은 Python)"
        if "forecast" in (s.get("jobs") or []):
            line += "\n🦀 🔮 오늘 장 예측 계산 · 채점 · 아침 메시지는 Rust 가 (/예측 명령 · 버튼은 Python)"
        if "regime" in (s.get("jobs") or []):
            line += "\n🦀 🧭 장 성격 신호 · 1시간 뒤 브리핑은 Rust 가 (과거 통계 · /장성격 · 상태판은 Python)"
        if "zones" in (s.get("jobs") or []):
            line += "\n🦀 📍 매물대 지지 · 저항 도착 · 익절 자리 알림은 Rust 가 (/매물대 명령 · 트뷰 웹훅 · 진입 메모는 Python)"
        if "edge_table" in (s.get("jobs") or []):
            line += "\n🦀 📊 우위표 (더캔이지추격깨) 봉 마감 알림은 Rust 가 (/우위표 명령 · 검증 · 진입 경고는 Python)"
        if "scenario" in (s.get("jobs") or []):
            line += "\n🦀 🧭 아침 시나리오 카드는 Rust 가 (/시나리오 명령 · 웹 화면은 Python)"
        if "journal" in (s.get("jobs") or []):
            line += "\n🦀 📒 자동 매매일지 (묶음이 끝나면 그림 + 규칙 점검) 는 Rust 가 (/일지 명령 · 웹 일지 탭 · 카페 글은 Python)"
        if "trade_balance" in (s.get("jobs") or []):
            line += "\n🦀 💰 거래별 청산 직전 잔고 채우기 (10분마다) 는 Rust 가 (웹이 빈 거래를 보면 Python 이 바로 한 번 더)"
        if "reason_remind" in (s.get("jobs") or []):
            line += "\n🦀 🏷 근거 알림 (정한 시각에 근거 없는 거래 목록) 은 Rust 가 (/근거 명령은 Python)"
        if "live" in (s.get("jobs") or []):
            line += "\n🦀 📊 실시간 현황 메시지 고치기는 Rust 가 (10분마다 Python 도 만들어 그림자로 맞춰 봄)"
        if "guidelines" in (s.get("jobs") or []):
            line += "\n🦀 📌 트레이딩 지침 주기 확인 (SL 없음 · 지표 전 보유 · 증거금 · 평가손실 · 무작위 지침) 은 Rust 가 (진입 때 지침은 Python)"
        if "addon" in (s.get("jobs") or []):
            line += "\n🦀 ➕ 추가 리밋 정리 (첫 진입 청산 → 취소 · SL 따라가기) 는 Rust 가 (리밋 걸기 · 버튼은 Python)"
        if "economic" in (s.get("jobs") or []):
            line += "\n🦀 📅 경제지표 일정 받기 (einfomax 10분 · FF 1시간) · 발표 전 알림은 Rust 가 (지표일 잠금이 이 일정을 봄)"
        if "syminfo" in (s.get("jobs") or []):
            line += "\n🦀 📐 종목 1랏 증거금 · 1포인트 손익 저장 (6시간마다) 은 Rust 가"
        if "market_watch" in (s.get("jobs") or []):
            line += "\n🦀 📅 휴장 · 조기 종료 · 시세 멈춤 · MT5 끊김 알림은 Rust 가 (브로커 휴장 공지 받기 · EA 거래 시간 받기는 Python)"
        if s.get("chart_font") is not None:
            line += ("\n🦀 🖼 차트 그림 (원웨이 · 쌍봉 · 복리) 은 Rust 가 - 맑은 고딕" if s.get("chart_font")
                     else "\n🖼 차트 그림: Rust 가 글꼴(맑은 고딕)을 못 찾아 Python 이 그림")
        if "urgent" in (s.get("jobs") or []):
            line += f"\n🦀 🔔 알림 보내기 (돌파 · 출금 · 지갑 · 되돌림) · 🔁 긴급 다시 알림은 Rust 가 - 보낸 알림 {s.get('notify_sent') or 0}개"
        if "equity" in (s.get("jobs") or []):
            line += "\n🦀 📈 평가금 1분 기록 · 입출금 확인은 Rust 가 (Python 은 DB 에서 읽기만)"
        if "telegram_poll" in (s.get("jobs") or []):
            line += f"\n🦀 💬 봇 메시지는 Rust 가 받음 · Rust 가 직접 답한 명령 {s.get('tg_handled') or 0}번 (/노트 · /도움말 · /기부 · /되돌림 · /중요도 · /알림방 · /자동손절 · /물타기 · /손절없음 · /트레일 · /목표 · /체결차트 · /장기 · /쌍봉 · /역방향 · /원화 · /백업 · /근거방 · /매물대방 · /일지방 · /흐름방 · /증거금 · /비중 · /손실률 · /컨디션 · /sim · /봉 · /묶기 · /표시 · /현황방 · /update - 보기·바꾸기 + 버튼 원화 · 중요도 · 알림방 · 도움말 · 현황 표시 · 업데이트) · 나머지는 Python"
    else:
        line = f"🦀 Rust 서버 꺼짐 · {s.get('why', '')}"
    try:
        from services import rust_procs
        pl = await asyncio.to_thread(rust_procs.status_line)
        if pl:
            line += "\n" + pl
    except Exception:
        pass
    sh = shadow_line()
    if sh:
        line += "\n" + sh
    wl = watch_line()
    if wl:
        line += "\n" + wl
    ll = live_line()
    if ll:
        line += "\n" + ll
    try:
        from services.settings_service import RS_SAVE
        if RS_SAVE["rust"] or RS_SAVE["python"] or RS_SAVE["diff"]:
            line += (f"\n⚙️ 설정 저장: Rust {RS_SAVE['rust']}번 · Python {RS_SAVE['python']}번"
                     + (" · Python 과 달라 지금은 Python 이 저장 (logs\\rust_settings.log)" if RS_SAVE["off"] else ""))
    except Exception:
        pass
    fl = front_line()
    if fl:
        line += "\n" + fl
        if s.get("lock_fallbacks"):
            line += f" · Python 이 다시 켜지는 동안 EA 잠금 확인에 Rust 가 대신 답한 수 {s['lock_fallbacks']}번"
        if s.get("lock_direct") or s.get("lock_direct_off"):
            line += (f"\n🔒 EA 잠금 확인을 Rust 가 직접 답함: {s.get('lock_direct', 0)}번"
                     + (" · ⚠️ Python 과 달라 지금은 Python 이 답함 (서버를 다시 켤 때까지)" if s.get("lock_direct_off") else ""))
        ac = s.get("access") or {}
        if ac.get("same") or ac.get("diff"):
            line += (f"\n🛡 바깥 접속 검사 그림자 (Rust 판단 ↔ Python): 같음 {ac.get('same', 0)} · 다름 {ac.get('diff', 0)}"
                     + (" - logs\\rust_access_shadow.log" if ac.get("diff") else "")
                     + (f" · Rust 가 막음 {ac.get('blocked')}번" if ac.get("blocked") else ""))
        ts = s.get("trades_shadow") or {}
        if ts.get("same") or ts.get("diff"):
            line += (f"\n🧾 체결 보고 그림자 (Rust 가 미리 계산한 거래 기록 ↔ Python 이 저장한 것): 같음 {ts.get('same', 0)} · 다름 {ts.get('diff', 0)}"
                     + (" - logs\\rust_trades_shadow.log" if ts.get("diff") else ""))
    if FIRST["rust"] or FIRST["python"]:
        line += f"\n🦀 Rust 먼저 (웹 주소 {len(_jobs['routes'])}개): Rust 가 {FIRST['rust']}번 답함 · Python 이 {FIRST['python']}번 대신 답함"
    try:
        from services import lock_shadow
        sl = lock_shadow.status_line()
        if sl:
            line += "\n" + sl
    except Exception:
        pass
    m = native.rs()
    line += f"\n🦀 Rust 계산 모듈 {'v' + str(native.STATUS.get('version')) if m else '없음'}"
    return line


def chart(kind: str, data: dict) -> bytes | None:
    """🖼 Rust 가 차트 그림 (rust/server/src/chart.rs) - 못 그리면 None → 부른 쪽이 matplotlib 으로 (동기 · 스레드에서)"""
    if not available():
        return None
    try:
        import httpx
        r = httpx.post(f"{BASE}/rs/chart/{kind}", json=data, timeout=20)
        if r.status_code == 200 and r.content[:4] == b"\x89PNG":
            return r.content
    except Exception:
        pass
    return None
