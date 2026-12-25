from contextlib import asynccontextmanager
import os
import asyncio
import time
from datetime import datetime, timedelta
import shutil
import sys
import subprocess
from dotenv import load_dotenv
from fastapi.responses import PlainTextResponse, RedirectResponse
from starlette.exceptions import HTTPException as StarletteHTTPException
from fastapi.staticfiles import StaticFiles
from sqlalchemy.orm import selectinload
from db.models import *
from datetime import datetime
from fastapi import Depends, FastAPI, HTTPException
from api import admin_app, admin_router
from api import account_router, grid_router, mt5_gateway_router, rates, trade, trade_group, trade_image, trade_lock_phrase_router, trade_lock_router, trade_note, trade_tag
import importlib
from db import init_db
from db.models.account import Account
from db.models.trade import Trade
from services.account import get_account_or_default
from services.economic_event_service import EconomicEventService
from services.fcm_service import FCMService, get_fcm_service
from mt5.mt5Client import Mt5Client
from fastapi.middleware.cors import CORSMiddleware
from db.base import Base
from db.session import AsyncSessionLocal, engine, get_db
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy import select
from apscheduler.schedulers.background import BackgroundScheduler
from services.worker_client import worker_port_for
from util.generate_terminal_configs import GenerateTerminalConfig
from services import ea_installer
import httpx

load_dotenv()

origins = [
    "http://localhost",
    "https://localhost",
    "http://localhost:5173",  # 개발 중인 프론트엔드
    "http://127.0.0.1:5173",
    "http://localhost:52040", # Local Web
    "http://127.0.0.1:52040",
]

scheduler = BackgroundScheduler(timezone=Mt5Client.KOREA_TIMEZONE_STR)

fcm_service = get_fcm_service()

WATCHDOG_INTERVAL_SEC = 10
from util.paths import TERMINAL_BASE_DIR, SOURCE_MT5_INSTALL_DIR   # .env 로 바꿀 수 있음

LOG_DIR = os.path.join(os.path.dirname(__file__), "logs")
os.makedirs(LOG_DIR, exist_ok=True)
 
# 개발중 특정 계좌 워커를 IDE에서 직접 디버깅하고 싶을 때:
#   환경변수 SKIP_WORKER_SPAWN=1,3  ← 이 계좌들은 main.py가 자동 스폰 안 함
#   그 계좌는 터미널에서 직접 실행:
#   python -m app.trade_lock_worker --account-id 1 --port 9001 --terminal-path "..."
#   (IDE 디버거로 그 명령어를 실행하면 브레이크포인트도 정상 동작함)
_SKIP_WORKER_IDS = {
    int(x) for x in os.environ.get("SKIP_WORKER_SPAWN", "").split(",") if x.strip()
}
 
_terminal_procs: dict[int, subprocess.Popen] = {}
_worker_procs: dict[int, subprocess.Popen] = {}
_account_configs: dict[int, dict] = {}  # account_id -> {terminal_path, worker_port, ...}

# 개인용 텔레그램 채널 중계 (services/telegram_relay.py 가 있을 때만 - 공개판에는 없음)
if not __debug__:
    try:
        import services.telegram_relay  # noqa: F401  (import 하면 바로 동작)
    except ModuleNotFoundError:
        pass
 
def _terminal_path_for(account_number: str) -> str:
    return rf"{TERMINAL_BASE_DIR}\{account_number}\terminal64.exe"
 
async def _load_accounts() -> dict[int, dict]:
    """lock_enabled=True인 계좌만 골라서, 경로/포트는 규칙대로 계산해 채움."""
    async with AsyncSessionLocal() as db:
        result = await db.execute(select(Account).where(Account.lock_enabled.is_(True)))
        accounts = result.scalars().all()
 
    return {
        acc.id: {
            "terminal_path": _terminal_path_for(acc.account_number),
            "worker_port": worker_port_for(acc.id),
        }
        for acc in accounts
    }

def _ensure_terminal_installed(terminal_path: str):
    """터미널 exe가 없으면(계좌 최초 세팅) 기본 설치본을 통째로 복사해서 포터블 인스턴스를 만든다."""
    if os.path.exists(terminal_path):
        return

    target_dir = os.path.dirname(terminal_path)
    if not os.path.exists(SOURCE_MT5_INSTALL_DIR):
        raise FileNotFoundError(
            f"기본 설치본을 찾을 수 없음: {SOURCE_MT5_INSTALL_DIR} "
            f"(MT5가 이 경로에 설치돼 있는지 확인 필요)"
        )

    print(f"[lifespan] {terminal_path} 없음 - {SOURCE_MT5_INSTALL_DIR}에서 복사 시작 (파일 많아서 시간 걸릴 수 있음)")
    os.makedirs(target_dir, exist_ok=True)
    shutil.copytree(SOURCE_MT5_INSTALL_DIR, target_dir, dirs_exist_ok=True)
    print(f"[lifespan] 복사 완료 -> {target_dir}")
 
def _spawn_terminal(account_id: int, cfg: dict) -> subprocess.Popen:
    terminal_path = cfg["terminal_path"]

    _ensure_terminal_installed(terminal_path)

    if __debug__:
        args = ''
    else:
        args = '' #'/portable'

    config_ini = os.path.join(os.path.dirname(terminal_path), "config.ini")
    proc = subprocess.Popen(
        [
            terminal_path, 
            f"{args} /config:{config_ini}"
        ]
    )
    print(f"[lifespan] account={account_id} MT5 터미널 실행 (pid={proc.pid})")
    return proc
 
 
def _launch_terminal_with_ea(account_id: int, cfg: dict):
    """EA(tradeLock 등)와 브로커 서버 목록을 이 터미널의 데이터 폴더에 깔고 터미널을 띄운다. (블로킹 - 스레드에서 호출)
    처음 띄우는 터미널은 데이터 폴더가 아직 없으므로: 띄움 → 폴더 생길 때까지 대기 → 종료 → 복사 → 다시 띄움
    (시작 EA는 터미널이 켜질 때만 붙고, 서버 목록은 꺼져 있을 때 바꿔야 해서 재시작이 필요)"""
    terminal_dir = os.path.dirname(cfg["terminal_path"])

    def prepare(data_dir: str, running: bool = False) -> None:
        ea_installer.build_if_changed(terminal_dir, data_dir)   # mt5_ea/*.mq5 가 바뀌었으면 먼저 컴파일
        changed = ea_installer.install(data_dir, terminal_dir)  # 떠 있는 MT5는 바뀐 .ex5를 알아서 다시 불러옴
        if changed:
            print(f"[ea] account={account_id} EA/프리셋 설치: {changed}")
        if running:
            return   # 아래 작업은 터미널이 꺼져 있어야 의미가 있음 (종료할 때 MT5가 덮어씀)
        donor = ea_installer.ensure_servers(data_dir, terminal_dir)
        if donor:
            print(f"[ea] account={account_id} 브로커 서버 목록 복사: {donor}")
        src = ea_installer.ensure_webrequest(data_dir)     # EA가 서버에 물어볼 수 있게 WebRequest 허용 목록
        if src:
            print(f"[ea] account={account_id} WebRequest 허용 목록 복사: {src}")
        removed = ea_installer.remove_ea_charts(data_dir, terminal_dir)   # 시작 차트와 겹치지 않게 지난번 EA 차트 정리
        if removed:
            print(f"[ea] account={account_id} 이전 EA 차트 {len(removed)}개 정리")
        try:                                              # 거래 시간 알림 EA (주문 기능 없음) - 실패해도 MT5는 그대로 띄움
            added = ea_installer.ensure_session_chart(data_dir, terminal_dir)
            if added:
                print(f"[ea] account={account_id} SessionReporter EA 차트 추가: {added}")
        except Exception as e:
            print(f"[ea] account={account_id} SessionReporter EA 차트 추가 실패 (무시): {e}")

    data_dir = ea_installer.find_data_dir(terminal_dir)

    # 이미 떠 있으면 다시 실행하지 않음 - 다시 실행하면 MT5가 EA 차트를 하나 더 연다
    running = ea_installer.find_running(cfg["terminal_path"])
    if running is not None and data_dir and not ea_installer.webrequest_ready(data_dir) \
            and ea_installer.has_webrequest_donor(data_dir):
        # WebRequest 허용 목록이 비어 있으면 EA가 서버에 잠금 상태를 물어볼 수 없다.
        # 목록은 MT5가 꺼져 있을 때만 바꿀 수 있어서 한 번 정상 종료 → 목록 복사 → 다시 실행.
        # (포지션은 브로커 서버에 있으므로 터미널을 껐다 켜도 그대로)
        print(f"[ea] account={account_id} WebRequest 허용 목록이 비어 있어 MT5를 재시작합니다 (pid={running.pid})")
        if ea_installer.close_terminal(running):
            running = None
    if running is not None:
        if data_dir:
            prepare(data_dir, running=True)
        print(f"[lifespan] account={account_id} MT5 터미널이 이미 실행 중 (pid={running.pid}) - 그대로 사용")
        return ea_installer.RunningTerminal(running)

    if data_dir:
        prepare(data_dir)
        return _spawn_terminal(account_id, cfg)

    proc = _spawn_terminal(account_id, cfg)
    data_dir = ea_installer.wait_data_dir(terminal_dir, timeout=90)
    if not data_dir:
        print(f"[ea] account={account_id} 데이터 폴더를 찾지 못해 EA를 설치하지 못했습니다. 차트에 직접 붙여 주세요.")
        return proc

    print(f"[ea] account={account_id} 첫 실행 - EA·서버 목록 설치를 위해 터미널 재시작")
    time.sleep(5)          # 첫 실행 초기화(MQL5 폴더 채우기·컴파일)가 끝나도록 잠깐 대기
    proc.terminate()
    try:
        proc.wait(timeout=15)
    except subprocess.TimeoutExpired:
        proc.kill()
    prepare(data_dir)      # 꺼진 상태에서 복사해야 MT5가 덮어쓰지 않음
    return _spawn_terminal(account_id, cfg)



# 🖥 data/rust_mt5.on 이면 터미널 켜기 · 끄기 · config.ini 를 Rust 가 (services/rust_mt5.py · rust/server/src/mt5run.rs)
async def _gen_configs() -> None:
    from services import rust_mt5
    if await asyncio.to_thread(rust_mt5.generate):
        return
    await GenerateTerminalConfig.main()


def _launch_terminal(account_id: int, cfg: dict):
    from services import rust_mt5
    t = rust_mt5.launch(account_id, cfg["terminal_path"])
    return t if t is not None else _launch_terminal_with_ea(account_id, cfg)


def _restart_terminal(account_id: int, cfg: dict):
    from services import rust_mt5
    t = rust_mt5.restart(account_id, cfg["terminal_path"])
    return t if t is not None else _restart_terminal_blocking(account_id, cfg)

WORKER_SCRIPT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "trade_lock_worker.py")

# 워커 출력은 메인 서버가 파이프로 받아 logs\worker_<id>_stdout.log 에 씀 - 크기 제한·정리는 util/log_files.py
from util import log_files


def _spawn_worker(account_id: int, cfg: dict) -> subprocess.Popen:
    # 🧭 지킴이(Rust)로 켰으면 워커도 지킴이가 켜고 지켜봄 - Python 이 다시 켜져도 워커는 그대로 (services/rust_procs.py)
    from services import rust_procs
    p = rust_procs.spawn_worker(account_id, [sys.executable, WORKER_SCRIPT, "--account-id", str(account_id),
                                             "--port", str(cfg["worker_port"]), "--terminal-path", cfg["terminal_path"]])
    if p is not None:
        return p
    # 크래시 트레이스백 등 워커가 print 한 것 전부. 파일이 커지면 .prev.log 로 넘기고 새로 씀 (서버가 켜진 동안에도)
    log_path = os.path.join(LOG_DIR, f"worker_{account_id}_stdout.log")
    log = log_files.get(log_path)
    log.write(f"\n===== worker start {account_id} =====\n".encode("utf-8"))

    # 한글이 깨지지 않게 UTF-8, 바로바로 보이게 버퍼 없이
    env = dict(os.environ, PYTHONIOENCODING="utf-8", PYTHONUNBUFFERED="1")
    proc = subprocess.Popen(
        [
            sys.executable, WORKER_SCRIPT,
            "--account-id", str(account_id),
            "--port", str(cfg["worker_port"]),
            "--terminal-path", cfg["terminal_path"],
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,  # 에러도 같은 파일에 (트레이스백 포함)
        env=env,
    )
    log_files.pipe_to(proc.stdout, log_path)
    print(f"[lifespan] account={account_id} 워커 시작 (pid={proc.pid}, port={cfg['worker_port']}, log={log_path})")
    return proc
 
 
def _tail_log(account_id: int, n_lines: int = 20) -> str:
    """워커가 죽었을 때 원인 파악용으로 로그 마지막 부분을 바로 보여줌."""
    log_path = os.path.join(LOG_DIR, f"worker_{account_id}_stdout.log")
    if not os.path.exists(log_path):
        return "(로그 파일 없음)"
    with open(log_path, "r", encoding="utf-8", errors="replace") as f:
        lines = f.readlines()
    return "".join(lines[-n_lines:])
 
 
async def _watchdog_loop():
    next_log_cleanup = 0.0
    while True:
        await asyncio.sleep(WATCHDOG_INTERVAL_SEC)
        if time.time() >= next_log_cleanup:       # 서버 시작 직후 한 번, 그 뒤 하루마다
            next_log_cleanup = time.time() + 86400
            if not os.getenv("TRADEROS_SUPERVISOR"):   # 🦀 지킴이가 켰으면 로그 정리는 지킴이가 (rust/server/src/sv.rs)
                await asyncio.to_thread(log_files.cleanup, LOG_DIR)
        if _rust_acct():
            continue                              # 🧭 워커는 지킴이가 지켜봄 (죽으면 지킴이가 다시 켬)
        for account_id, proc in list(_worker_procs.items()):
            if proc.poll() is not None:
                if account_id not in _account_configs:
                    continue   # 관리 화면에서 멈춘 계좌
                print(f"[watchdog] account={account_id} 워커 죽음 감지 (exitcode={proc.returncode})")
                print(f"[watchdog] 마지막 로그:\n{_tail_log(account_id)}")
                print(f"[watchdog] account={account_id} 재시작")
                _worker_procs[account_id] = _spawn_worker(account_id, _account_configs[account_id])
 
 
# ── 🧭 Rust 가 MT5 · 워커를 켬 (rust/server/src/acct.rs) - data/rust_acct.on · 지킴이 · rust_mt5.on 일 때 ──
def _rust_acct() -> bool:
    from services import rust_mt5, rust_procs
    from services.settings_service import DATA_DIR
    return os.path.exists(os.path.join(DATA_DIR, "rust_acct.on")) and rust_procs.on() and rust_mt5.on()


async def _rust_acct_run(account_id: int, action: str) -> None:
    """Rust 에게 부탁하고 끝날 때까지 기다림 (MT5 설치본 복사 · 로그인 대기 포함). 실패면 RuntimeError (관리 화면에 그대로)"""
    from services import rust_procs, rust_server
    async with httpx.AsyncClient() as c:
        r = await c.post(f"{rust_server.BASE}/rs/acct/run", json={"account_id": account_id, "action": action}, timeout=900)
    if r.status_code != 200:
        try:
            msg = r.json().get("detail") or r.text
        except ValueError:
            msg = r.text
        raise RuntimeError(msg)
    if action == "stop":
        _account_configs.pop(account_id, None)
        mt5_gateway_router.WORKER_PORTS.pop(account_id, None)
        _worker_procs.pop(account_id, None)
    else:
        cfg = (await _load_accounts()).get(account_id)
        if cfg is not None:
            _account_configs[account_id] = cfg
            mt5_gateway_router.WORKER_PORTS[account_id] = cfg["worker_port"]
            if account_id not in _SKIP_WORKER_IDS:
                _worker_procs[account_id] = rust_procs.WorkerProc(account_id, ((r.json().get("r") or {}).get("pid")))


# ── 관리 화면에서 계좌를 추가하거나 잠금을 켜고 끌 때 (서버 재시작 없이) ──
_runtime_lock = asyncio.Lock()   # 동시에 여러 계좌를 켜고 끌 때 설정 파일 생성이 겹치지 않게


async def start_account_runtime(account_id: int) -> None:
    """설정 파일(config.ini) 생성 → MT5 터미널 실행 → 로그인 대기 → 워커 실행."""
    if _rust_acct():
        return await _rust_acct_run(account_id, "start")
    async with _runtime_lock:
        proc = _worker_procs.get(account_id)
        if proc is not None and proc.poll() is None:
            return  # 이미 실행 중

        await _gen_configs()   # lock_enabled 계좌들의 config.ini / .set 다시 생성
        cfg = (await _load_accounts()).get(account_id)
        if cfg is None:
            raise RuntimeError(f"account_id={account_id}: 잠금이 꺼져 있거나 없는 계좌입니다.")

        _account_configs[account_id] = cfg
        mt5_gateway_router.WORKER_PORTS[account_id] = cfg["worker_port"]

        term = _terminal_procs.get(account_id)
        if term is None or term.poll() is not None:
            # 처음 추가한 계좌는 MT5 설치본 복사가 오래 걸릴 수 있어서 스레드에서
            _terminal_procs[account_id] = await asyncio.to_thread(_launch_terminal, account_id, cfg)
            await asyncio.sleep(5)   # 터미널 로그인 대기 (기동 때와 같은 값)

        if account_id in _SKIP_WORKER_IDS:
            print(f"[runtime] account={account_id} 워커 자동 스폰 스킵 (수동 실행 대상)")
            return
        _worker_procs[account_id] = _spawn_worker(account_id, cfg)


async def stop_account_runtime(account_id: int) -> None:
    """워커만 멈춤. MT5 터미널은 직접 거래에 쓰고 있을 수 있어서 그대로 둔다."""
    if _rust_acct():
        return await _rust_acct_run(account_id, "stop")
    async with _runtime_lock:
        _account_configs.pop(account_id, None)          # watchdog이 다시 띄우지 않게 먼저 제거
        mt5_gateway_router.WORKER_PORTS.pop(account_id, None)
        proc = _worker_procs.pop(account_id, None)
        if proc is None or proc.poll() is not None:
            return
        print(f"[runtime] account={account_id} 워커 종료 (pid={proc.pid})")
        proc.terminate()
        try:
            await asyncio.to_thread(proc.wait, 5)
        except subprocess.TimeoutExpired:
            proc.kill()


def _restart_terminal_blocking(account_id: int, cfg: dict):
    """떠 있는 MT5를 정상 종료(창 닫기)한 뒤 EA를 다시 깔고 새로 띄운다. (블로킹 - 스레드에서 호출)
    포지션은 브로커 서버에 있으므로 터미널을 껐다 켜도 그대로다."""
    running = ea_installer.find_running(cfg["terminal_path"])
    if running is not None:
        print(f"[runtime] account={account_id} MT5 종료 중 (pid={running.pid})")
        if not ea_installer.close_terminal(running):
            raise RuntimeError("MT5가 꺼지지 않습니다. 작업 관리자에서 terminal64.exe 를 직접 끈 뒤 다시 해 보세요.")
        time.sleep(2)   # 종료 직후 바로 띄우면 이전 프로세스가 파일을 잡고 있을 수 있음
    return _launch_terminal_with_ea(account_id, cfg)


async def restart_terminal_runtime(account_id: int) -> None:
    """관리 화면 [MT5 재시작] - 워커 멈춤 → MT5 껐다 켜기(EA 다시 설치) → 워커 다시 실행.
    MT5가 멈췄거나, 실수로 껐거나, EA가 차트에서 빠졌을 때 서버를 재시작하지 않고 복구."""
    if _rust_acct():
        return await _rust_acct_run(account_id, "restart_terminal")
    async with _runtime_lock:
        await _gen_configs()   # config.ini 를 최신 설정으로 (시작 차트 종목 등)
        cfg = (await _load_accounts()).get(account_id)
        if cfg is None:
            raise RuntimeError("MT5 실행이 꺼진 계좌입니다. 계좌 탭에서 MT5 실행을 먼저 켜세요.")

        # 워커가 MT5에 붙어 있으므로 먼저 멈춤 (watchdog이 그 사이 다시 띄우지 않게 목록에서 뺌)
        _account_configs.pop(account_id, None)
        proc = _worker_procs.pop(account_id, None)
        if proc is not None and proc.poll() is None:
            print(f"[runtime] account={account_id} MT5 재시작 - 워커 종료 (pid={proc.pid})")
            proc.terminate()
            try:
                await asyncio.to_thread(proc.wait, 5)
            except subprocess.TimeoutExpired:
                proc.kill()

        _terminal_procs.pop(account_id, None)
        _terminal_procs[account_id] = await asyncio.to_thread(_restart_terminal, account_id, cfg)
        await asyncio.sleep(5)   # 터미널 로그인 대기 (기동 때와 같은 값)

        _account_configs[account_id] = cfg
        mt5_gateway_router.WORKER_PORTS[account_id] = cfg["worker_port"]
        if account_id in _SKIP_WORKER_IDS:
            print(f"[runtime] account={account_id} 워커 자동 스폰 스킵 (수동 실행 대상)")
            return
        _worker_procs[account_id] = _spawn_worker(account_id, cfg)
        print(f"[runtime] account={account_id} MT5 재시작 완료")


@asynccontextmanager
async def lifespan(app: FastAPI):
    # DB 구조를 최신으로 (처음 설치면 만들고, 업데이트면 새 마이그레이션 적용 - db/migrate.py)
    from db import migrate as db_migrate
    try:
        await asyncio.to_thread(db_migrate.run)
    except Exception as e:
        print(f"[db] ⚠️ DB 구조 업데이트(마이그레이션) 실패 - 서버를 멈춥니다: {e}")
        raise
    await init_db.init_db()

    # 확인 문구 기본값 (종류별로 처음 한 번만 - 이미 있는 문구는 건드리지 않음)
    from services.phrase_defaults import seed_default_phrases
    async with AsyncSessionLocal() as db:
        added = await seed_default_phrases(db)
    if any(added.values()):
        print(f"[lifespan] 기본 확인 문구 추가: {added}")

    fcm_service = get_fcm_service()

    economic_event_service = EconomicEventService(
        scheduler,
        fcm_service
    )

    scheduler.start()

    scheduler.add_job(
        economic_event_service.check,
        trigger = "interval",
        minutes = 10,  # 10분마다 새 이벤트 체크
        next_run_time = datetime.now(Mt5Client.KOREA_TIMEZONE),  # 기동 직후 1회 바로 (지표일 잠금이 10분 비지 않게)
    )

    # 지표일 판단용 두 번째 출처 (Forex Factory). 요청 제한이 있어 1시간 간격.
    scheduler.add_job(
        economic_event_service.check_forexfactory,
        trigger = "interval",
        hours = 1,
        next_run_time = datetime.now(Mt5Client.KOREA_TIMEZONE),
    )

    rust_acct = _rust_acct()
    if not rust_acct:
        await _gen_configs()


    # 1) DB에서 터미널 정보가 세팅된 계좌 목록 조회
    _account_configs.update(await _load_accounts())
 
    # 게이트웨이 라우터가 account_id -> port 매핑을 알아야 포워딩 가능
    mt5_gateway_router.WORKER_PORTS.update(
        {aid: cfg["worker_port"] for aid, cfg in _account_configs.items()}
    )
 
    if rust_acct:
        # 🧭 MT5 · 워커는 Rust 서버가 켜고(rust/server/src/acct.rs boot) 지킴이가 지켜봄 - 여기서는 상태만 봄
        from services import rust_procs
        print("[lifespan] 🧭 MT5 · 워커는 Rust 가 켬 (data/rust_acct.on)")
        for account_id in _account_configs:
            if account_id not in _SKIP_WORKER_IDS:
                _worker_procs[account_id] = rust_procs.WorkerProc(account_id, None)
    else:
        # 2) 터미널 실행
        for account_id, cfg in _account_configs.items():
            _terminal_procs[account_id] = await asyncio.to_thread(_launch_terminal, account_id, cfg)

        # 3) 터미널 로그인 시간 대기 후 워커 스폰 (SKIP_WORKER_SPAWN 대상은 제외)
        await asyncio.sleep(5)
        for account_id, cfg in _account_configs.items():
            if account_id in _SKIP_WORKER_IDS:
                print(f"[lifespan] account={account_id} 워커 자동 스폰 스킵 (수동 실행 대상)")
                continue
            _worker_procs[account_id] = _spawn_worker(account_id, cfg)
 
    watchdog_task = asyncio.create_task(_watchdog_loop())
    lag_task = asyncio.create_task(_loop_lag_watch())     # 서버가 멈추는 순간 기록 (텔레그램 /묶기)

    # 4) 웹 관리 화면 (http://127.0.0.1:8100/) - 워커 목록·로그 폴더를 넘겨줌
    #    _worker_procs는 같은 dict 객체라 watchdog이 워커를 재시작해도 화면에 그대로 반영됨
    admin_router.RUNTIME.update(
        worker_procs=_worker_procs, log_dir=LOG_DIR,
        # 관리 화면의 "앱" 탭 - 플러터 웹 빌드가 있을 때만 (메인 서버 포트는 .env TRADEROS_PORT, 기본 8000)
        web_app={"port": int(os.getenv("TRADEROS_PORT", "8000")), "path": APP_PATH + "/"},
        start_account=start_account_runtime, stop_account=stop_account_runtime,
        restart_terminal=restart_terminal_runtime,
        terminal_dir_for=lambda number: os.path.dirname(_terminal_path_for(number)),
    )
    admin_server, admin_task = admin_app.start_admin_server()

    # 5) 텔레그램 실시간 현황 (고정 메시지를 계속 고쳐 씀 + 봇 버튼·/start 처리)
    from services.telegram_live import live as telegram_live
    telegram_live_task = asyncio.create_task(telegram_live.run())

    # 6) 새 버전 확인 (배포판만 - release.json 이 있을 때, services/updater.py)
    from services import updater
    update_task = asyncio.create_task(updater.loop())

    # 7) 트레이딩 지침 - SL 없는 포지션, 지표·장 시작 전 보유 (services/guidelines.py)
    from services import guidelines
    guideline_task = asyncio.create_task(guidelines.loop())
    # 첫 진입 추가 리밋 - 첫 진입이 없어지면 취소, SL 따라가기 (services/addon.py)
    from services import addon
    addon_task = asyncio.create_task(addon.loop())
    # 8) 근거 알림 - 근거 태그 안 단 거래를 정해진 시각·주기로 텔레그램에 (services/telegram_tags.py, 기본 꺼짐)
    from services import telegram_tags
    reason_task = asyncio.create_task(telegram_tags.remind_loop())
    # 9) 평가금 1분 기록 - 평가금 기준 최대 낙폭 (services/equity_log.py, data/equity.db)
    from services import equity_log
    equity_task = asyncio.create_task(equity_log.loop())
    # 10) 거래별 청산 직전 잔고 미리 채우기 - 웹 거래내역 손익 % (services/trade_balance.py)
    from services import trade_balance
    balance_task = asyncio.create_task(trade_balance.loop())
    # 11) 휴장 · 조기 종료 · 시세 멈춤 알림 (services/market_watch.py)
    from services import market_watch
    market_task = asyncio.create_task(market_watch.loop())
    # 12) 장 시작 KTR 브리핑 (services/ktr_brief.py - 나스닥 · 금, 시간봉 5개, 평소 대비)
    from services import ktr_brief
    ktr_brief_task = asyncio.create_task(ktr_brief.loop())
    # 12-1) 장 성격 (services/regime.py - 신호 · 장 시작 1시간 뒤 브리핑 · 과거 통계는 하루 한 번)
    from services import regime
    regime_task = asyncio.create_task(regime.loop())
    # 12-2) 오늘 장 예측 (services/forecast.py - 일봉 · 주봉, 자동 + 내 예측 채점)
    from services import forecast
    forecast_task = asyncio.create_task(forecast.loop())
    # 12-2) 더캔이지추격깨 우위표 (services/edge_table.py - 1시간 · 2시간봉이 마감할 때마다, 기본 꺼짐)
    from services import edge_table
    edge_table_task = asyncio.create_task(edge_table.loop())
    # 12-3) 1시간봉 되돌림 (services/retrace.py - 방금 끝난 1시간봉을 몇 % 되돌렸나, 레벨 닿으면 알림)
    from services import retrace
    retrace_task = asyncio.create_task(retrace.loop())
    # 12-4) 더블탑 · 더블바텀 (services/double_pattern.py - 봉 마감마다 꺾임 · 넥라인 확정 알림)
    from services import double_pattern
    double_task = asyncio.create_task(double_pattern.loop())
    # 12-5) 3분 · 5분 120이평 터치 알림 (services/ma_touch.py - 지킬님 3분 장기이평 매매)
    from services import ma_touch
    ma_touch_task = asyncio.create_task(ma_touch.loop())
    # 12-6) 🦀 Rust 서버 (native/traderos_server.exe · 127.0.0.1:8200 · 웹 /rs/… - services/rust_server.py)
    from services import rust_server
    try:
        await asyncio.to_thread(rust_server.start)
    except Exception as e:
        print(f"[rust] 시작 실패: {e}")
    rust_task = asyncio.create_task(rust_server.watch())
    front_task = asyncio.create_task(rust_server.front_guard(app))   # 🚪 Rust 정문이 안 열리면 Python 이 8000 을 대신
    # 13) 종목별 1랏 증거금 · 1포인트 손익 저장 - MT5 를 꺼도 TV 코드 증거금 · 분석에 씀 (services/analysis.py)
    from services import analysis as _analysis
    syminfo_task = asyncio.create_task(_analysis.syminfo_loop())
    # 14) 아침 날씨 · 컨디션 체크 (services/weather_brief.py - 일교차 · 갑자기 추워짐 경고)
    from services import weather_brief
    weather_task = asyncio.create_task(weather_brief.loop())
    # 14-1) 아침 시나리오 카드 (services/scenario.py - 주봉 ~ 1시간봉 · 가까운 매물대, 평일 08:30)
    from services import scenario as _scenario
    scenario_task = asyncio.create_task(_scenario.loop())
    # 15) 매물대 도착 알림 (services/zones.py)
    from services import zones
    zones_task = asyncio.create_task(zones.loop())
    # 15-1) 매일 자동 백업 (services/backup.py - 07:30 거래 DB · 설정 · 기록을 압축해 텔레그램으로)
    from services import backup as _backup
    backup_task = asyncio.create_task(_backup.loop())
    # 16) 원화 표시용 환율 (services/fx.py - 30분마다)
    from services import fx
    fx_task = asyncio.create_task(fx.loop())
    # 17) 매매일지 자동 차트 - 거래 묶음이 끝나면 텔레그램으로 (services/journal.py)
    from services import journal
    journal_task = asyncio.create_task(journal.loop())
 
    yield
 
    # ── shutdown ──
    telegram_live_task.cancel()
    update_task.cancel()
    guideline_task.cancel()
    addon_task.cancel()
    reason_task.cancel()
    equity_task.cancel()
    balance_task.cancel()
    market_task.cancel()
    ktr_brief_task.cancel()
    regime_task.cancel()
    forecast_task.cancel()
    edge_table_task.cancel()
    retrace_task.cancel()
    double_task.cancel()
    syminfo_task.cancel()
    weather_task.cancel()
    scenario_task.cancel()
    ma_touch_task.cancel()
    rust_task.cancel()
    front_task.cancel()
    try:
        rust_server.stop()
    except Exception:
        pass
    zones_task.cancel()
    backup_task.cancel()
    fx_task.cancel()
    journal_task.cancel()
    await admin_app.stop_admin_server(admin_server, admin_task)
    watchdog_task.cancel()
    lag_task.cancel()
    
    try:
        await watchdog_task
    except asyncio.CancelledError:
        pass
 
    if _rust_acct():
        return                                    # 🧭 워커는 Rust · 지킴이 몫 - Python 이 꺼져도 그대로 (잠금이 끊기지 않게)
    for account_id, proc in _worker_procs.items():
        print(f"[lifespan] account={account_id} 워커 종료 요청 (pid={proc.pid})")
        proc.terminate()
    for account_id, proc in _worker_procs.items():
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            print(f"[lifespan] account={account_id} 워커 강제 종료 (kill)")
            proc.kill()
 
app = FastAPI(root_path="/trading-api", lifespan=lifespan)


_watch_tasks: set = set()


class _RustFirst:
    """🦀 Rust 먼저 · Python 보조 - Rust 서버가 '내가 받는다'고 한 주소(/rs/health 의 routes)는 Rust 에게 먼저 넘김
    Rust 가 성공(2xx)하면 그 답을 그대로, 실패(꺼짐 · 시간 초과 · 오류 · 4xx 포함 모든 그 밖)하면 Python 이 원래대로 답함
    주문 주소(/rs/health 의 once)는 다름: Rust 의 답(오류 포함)을 그대로 - Python 은 Rust 가 409 이거나 연결이 안 될 때만
    로그인 검사(_AccessGuard)는 이 바깥에서 먼저 끝남 · 주소는 그대로라 웹 · 앱은 바뀔 것 없음 (답 머리에 x-served-by: rust)"""

    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        if scope["type"] != "http" or scope.get("method") not in ("GET", "PUT", "POST", "DELETE"):
            return await self.app(scope, receive, send)
        path = scope.get("path", "")
        root = scope.get("root_path") or ""
        if root and path.startswith(root):
            path = path[len(root):]
        try:
            from services import rust_server
            hit = await rust_server.route_for(scope["method"], path)
            shadow = None if hit or scope["method"] != "GET" else await rust_server.shadow_for("GET", path)
        except Exception:
            hit, shadow = False, None
        if shadow:                                 # 🌒 그림자: Python 이 답하고, 답을 모아 두었다가 Rust 답과 맞춰 봄
            got = {"status": 0, "json": False, "body": b""}

            async def keep(msg):
                if msg["type"] == "http.response.start":
                    got["status"] = msg["status"]
                    got["json"] = any(k.lower() == b"content-type" and b"json" in v for k, v in msg.get("headers", []))
                elif msg["type"] == "http.response.body" and got["status"] == 200 and got["json"] and len(got["body"]) < 5_000_000:
                    got["body"] += msg.get("body", b"")
                await send(msg)
            await self.app(scope, receive, keep)
            if got["status"] == 200 and got["json"] and got["body"]:
                try:
                    rust_server.shadow_check(shadow, path, scope.get("query_string", b"").decode("latin-1"), got["body"])
                except Exception:
                    pass
            return
        if not hit:
            return await self.app(scope, receive, send)
        body = b""
        if scope["method"] in ("PUT", "POST", "DELETE"):
            more = True
            while more:
                m = await receive()
                body += m.get("body", b"")
                more = m.get("more_body", False)
        r = None
        # 🧱 주문 주소(once): Rust 가 받으면 끝까지 Rust 답 - 실패해도 Python 이 다시 하지 않음 (주문이 두 번 들어가지 않게)
        #   Python 이 하는 경우는 Rust 가 409(아무것도 안 했음)일 때와 Rust 에 닿지도 못했을 때(연결 안 됨)뿐
        try:
            once = await rust_server.once_for(scope["method"], path)
        except Exception:
            once = False
        try:
            import httpx as _hx
            from services.worker_client import shared_client
            qs = scope.get("query_string", b"").decode("latin-1")
            r = await shared_client().request(scope["method"], f"{rust_server.BASE}/rs{path}" + (f"?{qs}" if qs else ""),
                                              content=body if scope["method"] in ("PUT", "POST") else None,
                                              headers={"Content-Type": next((v.decode("latin-1") for k, v in scope.get("headers", []) if k.lower() == b"content-type" and v.lower().startswith(b"multipart/")), "application/json")}
                                              if scope["method"] in ("PUT", "POST") else None,     # 사진 올리기(multipart)는 원래 모양 그대로
                                              timeout=60 if once else 8)
            if once:
                if r.status_code == 409:
                    r = None
            elif not (200 <= r.status_code < 300):
                r = None
        except Exception as e:
            r = None
            if once and not isinstance(e, _hx.ConnectError):
                import json as _json
                msg = _json.dumps({"detail": "주문 서버(Rust) 답이 없어요. 주문이 들어갔는지 MT5 에서 먼저 확인하세요."}, ensure_ascii=False).encode()
                await send({"type": "http.response.start", "status": 504,
                            "headers": [(b"content-type", b"application/json"), (b"content-length", str(len(msg)).encode()), (b"x-served-by", b"rust")]})
                await send({"type": "http.response.body", "body": msg})
                return
        if r is not None:
            rust_server.FIRST["rust"] += 1
            await send({"type": "http.response.start", "status": r.status_code,
                        "headers": [(b"content-type", r.headers.get("content-type", "application/json").encode()),
                                    (b"content-length", str(len(r.content)).encode()), (b"x-served-by", b"rust")]
                                   + ([(b"cache-control", r.headers["cache-control"].encode())] if r.headers.get("cache-control") else [])})
            await send({"type": "http.response.body", "body": r.content})
            # 👀 그림자에서 넘어온 주소 - 답은 이미 보냈고, 뒤에서 Python 답과 맞춰 봄 (30초에 한 번)
            if scope["method"] == "GET" and r.status_code == 200:
                try:
                    w = await rust_server.watch_for("GET", path)
                    if w and rust_server.watch_due(w):
                        t = asyncio.create_task(rust_server.watch_check(self.app, scope, w, path, qs, r.content))
                        _watch_tasks.add(t)
                        t.add_done_callback(_watch_tasks.discard)
                except Exception:
                    pass
            return
        rust_server.FIRST["python"] += 1
        sent = False

        async def replay():
            nonlocal sent
            if not sent:
                sent = True
                return {"type": "http.request", "body": body, "more_body": False}
            return await receive()
        return await self.app(scope, replay if scope["method"] in ("PUT", "POST", "DELETE") else receive, send)


app.add_middleware(_RustFirst)   # 맨 먼저 추가 = 가장 안쪽 (로그인 검사 · CORS 다음)


@app.middleware("http")
async def _time_trade_reports(request, call_next):
    """EA 의 체결 보고(POST /trades) 처리 시간 기록 - EA 는 5초 안에 답이 없으면 실패로 보고 3초마다 하나씩 다시 보냄
    → 처리가 느리면 체결이 몇 초씩 늦게 도착 (텔레그램 /묶기 에서 보임 · services/telegram_batch.py)"""
    if request.method != "POST" or not request.url.path.endswith("/trades"):
        return await call_next(request)
    import time as _t
    from api.trade import note_request
    t0 = _t.time()
    status = 500
    try:
        resp = await call_next(request)
        status = resp.status_code
        return resp
    finally:
        note_request(t0, _t.time(), status)


@app.middleware("http")
async def _time_slow_api(request, call_next):
    """느린 요청 기록 - 0.3초 넘게 걸린 API 를 logs/slow_api.log 에 (시각 · 걸린 시간 · 방법 · 경로 · 상태)
    어디가 느린지 재서 Rust · numpy 로 바꿀 곳을 고르려고 (2MB 넘으면 앞을 버림)"""
    import time as _t
    t0 = _t.perf_counter()
    status = 500
    try:
        resp = await call_next(request)
        status = resp.status_code
        return resp
    finally:
        ms = (_t.perf_counter() - t0) * 1000
        if ms >= 300:
            try:
                path = os.path.join(LOG_DIR, "slow_api.log")
                if os.path.exists(path) and os.path.getsize(path) > 2_000_000:
                    with open(path, "rb") as fh:
                        fh.seek(-1_000_000, 2)
                        keep = fh.read()
                    with open(path, "wb") as fh:
                        fh.write(keep)
                import re as _re                                    # 비밀값(token · key · secret …)은 가림
                q = _re.sub(r"(?i)((?:token|key|secret|password|pw|sig)[^=&]*=)[^&]*", r"\1***", request.url.query)
                with open(path, "a", encoding="utf-8") as fh:
                    fh.write(f"{datetime.now():%Y-%m-%d %H:%M:%S}\t{ms:.0f}\t{request.method}\t{request.url.path}"
                             f"{'?' + q[:120] if q else ''}\t{status}\n")
            except Exception:
                pass


_loop_beat = {"t": 0.0, "tid": None}


def _stall_sampler():
    """별도 스레드: 이벤트 루프가 1초 넘게 멈추면 그 순간 루프가 실행 중인 코드(파일:줄)를 적어 둠
    → /묶기 '멈춘 곳' 에 가장 많이 나온 곳이 범인 (services/telegram_batch.py)"""
    import sys as _sys
    import time as _t
    import traceback
    from api.trade import note_stall
    here = os.path.dirname(os.path.abspath(__file__))
    sampled_at = 0.0
    while True:
        _t.sleep(0.5)
        beat, tid = _loop_beat["t"], _loop_beat["tid"]
        if not beat or tid is None:
            continue
        stale = _t.monotonic() - beat
        if stale < 1.0 or beat == sampled_at:
            continue
        sampled_at = beat                                   # 멈춤 한 번에 한 번만
        frame = _sys._current_frames().get(tid)
        if frame is None:
            continue
        stack = traceback.extract_stack(frame)
        ours = [f"{os.path.relpath(f.filename, here)}:{f.lineno} {f.name}" for f in stack
                if f.filename.startswith(here) and "site-packages" not in f.filename and "venv" not in f.filename]
        last = stack[-1]
        deepest = f"{os.path.basename(last.filename)}:{last.lineno} {last.name}"
        note_stall(_t.time(), ours[-4:] + ([f"→ {deepest}"] if not last.filename.startswith(here) else []))


async def _loop_lag_watch():
    """서버가 잠깐씩 멈추는지 (다른 작업이 이벤트 루프를 붙잡음) - 0.5초 넘게 늦으면 기록 (/묶기 에서 보임)"""
    import threading
    import time as _t
    from api.trade import note_lag
    _loop_beat["tid"] = threading.get_ident()
    threading.Thread(target=_stall_sampler, daemon=True, name="stall-sampler").start()
    while True:
        t0 = _t.monotonic()
        _loop_beat["t"] = t0
        await asyncio.sleep(0.25)
        lag = _t.monotonic() - t0 - 0.25
        if lag > 0.5:
            note_lag(_t.time(), lag)

app.add_middleware(
    CORSMiddleware,
    allow_origins=origins,  # 허용할 도메인
    allow_credentials=True,
    allow_methods=["*"],    # 모든 HTTP 메소드 허용
    allow_headers=["*"],    # 모든 헤더 허용
)

@app.get("/debug-check")
def debug_check():
    return {"debug_mode": __debug__}

app.include_router(trade_lock_router.router)
app.include_router(trade_lock_phrase_router.router)
app.include_router(mt5_gateway_router.router)

app.include_router(trade.router)
app.include_router(trade_note.router)
app.include_router(trade_image.router)
app.include_router(trade_tag.router)
app.include_router(trade_group.router)
app.include_router(account_router.router)
app.include_router(grid_router.router)
from api import analysis_router as _analysis_router  # 거래 분석 (웹 '분석' 탭) - MAE·MFE · 증거금 사용률
app.include_router(_analysis_router.router)
from api import market_router as _market_router      # 거래 시간 (SessionReporter EA → 휴장 · 조기 종료 알림)
app.include_router(_market_router.router)
app.include_router(rates.router)
from api import fx_router as _fx_router           # 원화 표시 켜기 · 환율 (GET/PUT /fx)
app.include_router(_fx_router.router)
from api import hook_router as _hook_router      # 폰 알림 받기 (토스뱅크 잔액) - /hook/bank
app.include_router(_hook_router.router)
from api import guide_router as _guide_router    # 가이드 (docs/guide) - 웹 📖 도움말 · 텔레그램 /도움말
app.include_router(_guide_router.router)
from api import journal_router as _journal_router  # 매매일지 자동 차트 (웹 '일지' 탭 · 텔레그램 /일지)
app.include_router(_journal_router.router)
from api import live_router as _live_router        # 실시간 차트 (웹 '⚡ 실시간' 탭)
app.include_router(_live_router.router)
from api import donation_router as _donation_router  # 기부 기록 (웹 '📅 손익' 탭 아래 🤝 기부)
app.include_router(_donation_router.router)
from api import notes_router as _notes_router  # 📘 나의 노트 (웹 '📘 노트' 탭 · 텔레그램 /노트)
app.include_router(_notes_router.router)
from api import backtest_router as _backtest_router  # 🧪 백테스트 결과 (웹 '🔬 분석' 탭 · data/backtest)
app.include_router(_backtest_router.router)
from api import rs_router as _rs_router  # 🦀 /rs/… → Rust 서버 (services/rust_server.py)
app.include_router(_rs_router.router)
from api import internal_router as _internal_router  # 🔒 /internal/notify - Rust 서버가 알림을 부탁 (이 PC 안에서만)
app.include_router(_internal_router.router)


# 개인용 기능 (파일이 있을 때만 - 공개판에는 없음)
#   trade_report: MT5 리포트 HTML 모으기 / signal_edge_sheet: 전략 기록표 / trade_ktr: 분할 주문
#   server: Vultr 서버 요금 조회 / test: 시험용
for _name in ("trade_report", "signal_edge_sheet", "trade_ktr", "server", "test"):
    try:
        app.include_router(importlib.import_module(f"api.{_name}").router)
    except ModuleNotFoundError as _e:
        if _e.name != f"api.{_name}":
            raise


# 이번 주 경제지표 (웹 화면 '지표' 탭) - 관리 화면 대시보드와 같은 내용 (⭐ 주요 지표, 지표일 잠금 구간)
@app.get("/events/week")
async def events_week(db: AsyncSession = Depends(get_db)):
    return await admin_router.week_events(db)


# 종목 묶음 (웹 화면 종목 버튼용 - services/symbols.py)
@app.get("/symbols")
def list_symbols():
    from services import symbols
    return symbols.groups()


# ── 웹 앱 (플러터 웹 빌드) ─────────────────────────────────────────
# 앱과 같은 화면을 브라우저에서: http://<이 PC 주소>:8000/trader-os/
# (Tailscale 주소로 폰·다른 PC에서도 접속 가능)
# 빌드: trader-os 폴더에서  flutter build web --release --base-href /trader-os/
# 빌드 결과 폴더를 순서대로 찾는다:
#   1) 환경변수 TRADEROS_WEB_DIR
#   2) 이 서버 폴더의 web_app\ (배포판에 빌드 결과를 넣어 줄 때)
#   3) 옆 폴더 ..\trader-os\build\web (개발 PC·배포 서버의 기본 배치)
WEB_APP_PATH = "/trader-os"


def _find_web_app_dir() -> str | None:
    here = os.path.dirname(os.path.abspath(__file__))
    for d in (os.getenv("TRADEROS_WEB_DIR"),
              os.path.join(here, "web_app"),
              os.path.join(os.path.dirname(here), "trader-os", "build", "web")):
        if d and os.path.isfile(os.path.join(d, "index.html")):
            return d
    return None


class _WebAppMiddleware:
    """/trader-os/… 요청을 플러터 빌드 폴더에서 바로 내려준다.
    (app.mount 를 쓰지 않는 이유: 이 앱은 root_path="/trading-api" 라서
     마운트된 정적 파일 경로 계산이 어긋나 404가 난다)"""

    def __init__(self, app, directory: str, prefix: str):
        self.app = app
        self.prefix = prefix
        self.static = StaticFiles(directory=directory, html=True)

    async def __call__(self, scope, receive, send):
        path = scope.get("path", "") if scope["type"] == "http" else ""
        if path == self.prefix:
            return await RedirectResponse(self.prefix + "/")(scope, receive, send)
        if path.startswith(self.prefix + "/"):
            sub = dict(scope, root_path="", path=path[len(self.prefix):])
            snd = send
            if sub["path"].endswith("/") or sub["path"].endswith(".html"):
                async def snd(msg):          # 화면(html)은 늘 새로 받게 - 배포한 뒤 예전 화면이 남지 않게
                    if msg.get("type") == "http.response.start":
                        msg["headers"] = [h for h in msg.get("headers", []) if h[0].lower() != b"cache-control"] + [(b"cache-control", b"no-cache")]
                    await send(msg)
            try:
                return await self.static(sub, receive, snd)
            except StarletteHTTPException as e:   # 없는 파일 → 404 (그냥 두면 500)
                return await PlainTextResponse(e.detail, status_code=e.status_code)(scope, receive, send)
        return await self.app(scope, receive, send)


# ── 웹 화면 (플러터 대신 새로 만든 웹 - 폰에서 Tailscale로 보는 용도) ──
# http://<이 PC 주소>:8000/app/   파일: 이 서버 폴더의 web_ui\
APP_PATH = "/app"
_app_dir = os.path.join(os.path.dirname(os.path.abspath(__file__)), "web_ui")
if os.path.isfile(os.path.join(_app_dir, "index.html")):
    app.add_middleware(_WebAppMiddleware, directory=_app_dir, prefix=APP_PATH)
    print(f"[web] 웹 화면: {APP_PATH}/")

# 매매 기록에 첨부한 스크린샷 (api/trade_image.py 가 uploads\trade_<id>\ 에 저장)
# 라이브는 nginx가 내려주고, 내 PC 서버에서는 여기서 내려준다.
_uploads_dir = os.path.abspath("uploads")
os.makedirs(_uploads_dir, exist_ok=True)
app.add_middleware(_WebAppMiddleware, directory=_uploads_dir, prefix="/uploads")

_web_dir = _find_web_app_dir()
if _web_dir:
    app.add_middleware(_WebAppMiddleware, directory=_web_dir, prefix=WEB_APP_PATH)
    print(f"[web] 웹 앱: {WEB_APP_PATH}/  ({_web_dir})")
else:
    print("[web] 웹 앱 빌드를 찾지 못했습니다 - trader-os 폴더에서 "
          "flutter build web --release --base-href /trader-os/ 를 실행하면 /trader-os/ 로 열 수 있습니다.")


# ── 바깥 접속 제한 (관리 화면 '접속' 탭: open / tailscale / public) ──
# 이 PC 안에서 온 요청(MT5 EA·워커·관리 화면)은 항상 통과. 자세한 규칙은 services/access_service.py
from fastapi import Request
from fastapi.responses import JSONResponse
from pydantic import BaseModel as _BaseModel
from services import access_service as access


class _AccessGuard:
    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        if scope["type"] == "http":
            ok, code, why = access.decide(scope)
            if not ok:
                return await JSONResponse({"detail": why, "login": code == 401}, status_code=code)(scope, receive, send)
        return await self.app(scope, receive, send)


class _LoginIn(_BaseModel):
    password: str


@app.get("/auth/status")
async def auth_status(request: Request):
    cfg = access.access_cfg()
    return {"mode": cfg["mode"], "need_login": cfg["mode"] == "public",
            "logged_in": access.is_local(request.scope) or access.check_session(access.session_from_scope(request.scope))}


@app.post("/auth/login")
async def auth_login(body: _LoginIn, request: Request):
    cfg = access.access_cfg()
    if cfg["mode"] != "public":
        return {"ok": True}
    ip = access.client_ip(request.scope)
    wait = access.login_blocked(ip)
    if wait:
        raise HTTPException(429, f"비밀번호를 여러 번 틀렸습니다. {wait // 60 + 1}분 뒤에 다시 시도하세요.")
    if not cfg["password_hash"] or not access.verify_password(body.password, cfg["password_hash"]):
        access.login_failed(ip)
        await asyncio.sleep(1)   # 대입 공격을 느리게
        raise HTTPException(401, "비밀번호가 틀렸습니다.")
    access.login_ok(ip)
    res = JSONResponse({"ok": True})
    https = request.headers.get("x-forwarded-proto", request.url.scheme) == "https"
    res.set_cookie(access.COOKIE, access.make_session(cfg["session_days"]), max_age=cfg["session_days"] * 86400,
                   httponly=True, samesite="strict", secure=https, path="/")
    return res


@app.post("/auth/logout")
async def auth_logout():
    res = JSONResponse({"ok": True})
    res.delete_cookie(access.COOKIE, path="/")
    return res


app.add_middleware(_AccessGuard)   # 마지막에 추가 = 가장 바깥에서 먼저 검사 (웹 화면·사진·API 모두)


# ── 관리 화면을 :8000/admin/ 으로도 (8100 포트를 안 쳐도 되게) ──
# 관리 앱(api/admin_app.py)을 그대로 붙인다. 접속 제한은 위 _AccessGuard 대신 관리 화면 규칙(services/admin_remote.py):
#   '관리 화면 원격 접속'이 켜져 있을 때만, 같은 네트워크·Tailscale 에서, 관리자 비밀번호로.
#   이 경로는 리버스 프록시를 거칠 수 있어 이 PC에서 열어도 비밀번호를 묻는다.
ADMIN_PATH = "/admin"


class _AdminMount:
    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        if scope["type"] == "http":
            path = access.normalize_path(scope.get("path", ""))
            if path == ADMIN_PATH:
                return await RedirectResponse(scope.get("path", "") + "/")(scope, receive, send)
            if path.startswith(ADMIN_PATH + "/"):
                sub = path[len(ADMIN_PATH):]
                sub_scope = dict(scope, root_path="", path=sub, raw_path=sub.encode("utf-8"), traderos_via="main")
                return await admin_app.admin_app(sub_scope, receive, send)
        return await self.app(scope, receive, send)


app.add_middleware(_AdminMount)   # _AccessGuard 보다 바깥 - /admin 은 관리 화면 규칙으로만 검사

