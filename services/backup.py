"""매일 자동 백업 - 거래 DB · 설정 · 기록 파일을 압축해서 텔레그램으로 보내 둠 (서버가 망가져도 기록이 남게)

언제: 매일 한국 07:30 (거래일이 바뀐 뒤) 한 번 · 텔레그램 /백업 으로 바로
무엇 (zip 하나):
  - traderos.db        거래 · 근거 · 계좌 (sqlite 백업 API 로 쓰는 중에도 깨지지 않게 복사)
  - equity.db          잔고 · 평가금 기록 (최대 낙폭 계산)
  - data/*.json        설정 · 기부 · 기부 몫 · 매물대 · 화면 설정 등 (data 바로 아래 파일) · data/*.md (📘 나의 노트)
  - data/loss_limit/   일일 손실 한도 기록
  - json 안의 토큰 · 비밀번호 · 키처럼 보이는 값은 *** 로 가림 (settings.json 봇 토큰 등 - 되살릴 때 관리 화면에서 다시 넣기)
빼는 것: secret.key (MT5 비밀번호 암호화 키) · data/update/ (저장소 토큰) · analysis.db (1분봉 - 다시 받을 수 있음) · 일지 그림
  → DB 안 MT5 비밀번호는 암호화돼 있어 키 없이는 못 풂 (안전). 되살린 뒤 계좌 비밀번호는 다시 넣어야 함
Rust 서버가 봇을 받고 있으면 Rust 가 만들고 보냄 (rust/server/src/backup.rs · 같은 내용) - 아니면 여기서
서버에도 data/backup/ 에 최근 3개를 남김. 텔레그램 봇이 보낼 수 있는 파일은 50MB 까지 - 넘으면 서버에만 두고 알림
설정 settings "backup" {enabled(기본 켜짐), hour(7), minute(30)}
되살리기: 서버를 끄고 zip 안 파일을 data 폴더에 덮어쓴 뒤 켜기 (docs/guide/backup.md)
"""
from __future__ import annotations

import asyncio
import glob
import json
import os
import re
import sqlite3
import time
import zipfile
from datetime import datetime, timedelta
from zoneinfo import ZoneInfo

KST = ZoneInfo("Asia/Seoul")
KEEP = 3
TG_MAX = 49 * 1024 * 1024
SECRET_KEY = re.compile(r"(token|secret|password|passwd|api_?key|private|webhook)", re.I)
SKIP_JSON = {"secret.key"}
DBS = ("traderos.db", "equity.db")      # 거래 · 근거 · 계좌 / 잔고 · 평가금 기록 (낙폭 계산)

_running = False


def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("backup") or {}
    try:
        h, m = int(raw.get("hour", 7)) % 24, int(raw.get("minute", 30)) % 60
    except (TypeError, ValueError):
        h, m = 7, 30
    return {"enabled": bool(raw.get("enabled", True)), "hour": h, "minute": m}


def _dir() -> str:
    from db.session import DATA_DIR
    return DATA_DIR


def _redact(v):
    if isinstance(v, dict):
        return {k: ("***" if SECRET_KEY.search(str(k)) and v[k] not in (None, "", [], {}) and not isinstance(v[k], (dict, list, bool))
                    else _redact(x)) for k, x in v.items()}
    if isinstance(v, list):
        return [_redact(x) for x in v]
    return v


def build() -> tuple[str, dict]:
    """zip 을 data/backup/ 에 만들고 (경로, {files, bytes}) - 동기 (스레드에서 부름)"""
    d = _dir()
    out_dir = os.path.join(d, "backup")
    os.makedirs(out_dir, exist_ok=True)
    stamp = datetime.now(KST).strftime("%Y%m%d_%H%M")
    path = os.path.join(out_dir, f"traderos_backup_{stamp}.zip")
    tmp_db = os.path.join(out_dir, f".db_{stamp}.tmp")
    n = 0
    try:
        with zipfile.ZipFile(path + ".part", "w", zipfile.ZIP_DEFLATED, compresslevel=6) as z:
            for dbn in DBS:
                src = os.path.join(d, dbn)
                if not os.path.exists(src):
                    continue
                if os.path.exists(tmp_db):
                    os.remove(tmp_db)
                a = sqlite3.connect(src)
                b = sqlite3.connect(tmp_db)
                try:
                    a.backup(b)
                finally:
                    b.close()
                    a.close()
                z.write(tmp_db, dbn)
                n += 1
            for f in sorted(glob.glob(os.path.join(d, "*.json"))):
                name = os.path.basename(f)
                if name in SKIP_JSON:
                    continue
                try:                                        # 토큰 · 비밀번호처럼 보이는 값은 가림 (settings.json 의 봇 토큰, 웹훅 비밀값 등)
                    with open(f, encoding="utf-8") as fp:
                        z.writestr(name, json.dumps(_redact(json.load(fp)), ensure_ascii=False, indent=1))
                except (OSError, ValueError):
                    z.write(f, name)
                n += 1
            for f in sorted(glob.glob(os.path.join(d, "*.md"))):    # 📘 나의 노트 (notes.md)
                z.write(f, os.path.basename(f))
                n += 1
            for f in sorted(glob.glob(os.path.join(d, "notes_img", "*"))):   # 노트 사진
                if os.path.isfile(f):
                    z.write(f, "notes_img/" + os.path.basename(f))
                    n += 1
            for f in sorted(glob.glob(os.path.join(d, "loss_limit", "*"))):
                if os.path.isfile(f):
                    z.write(f, "loss_limit/" + os.path.basename(f))
                    n += 1
            z.writestr("README.txt", "TraderOS 백업 - 되살리기: 서버를 끄고 이 파일들을 data 폴더에 덮어쓴 뒤 켜기.\n"
                                     "settings.json 의 *** 값(토큰 · 비밀번호)과 MT5 계좌 비밀번호는 관리 화면에서 다시 넣어 주세요.\n")
        os.replace(path + ".part", path)
    finally:
        for x in (tmp_db, path + ".part"):
            if os.path.exists(x):
                os.remove(x)
    olds = sorted(glob.glob(os.path.join(out_dir, "traderos_backup_*.zip")))
    for f in olds[:-KEEP]:
        try:
            os.remove(f)
        except OSError:
            pass
    return path, {"files": n, "bytes": os.path.getsize(path)}


async def run(reason: str = "매일") -> str:
    """백업 만들고 텔레그램으로 보내기 - 결과 한 줄"""
    global _running
    if _running:
        return "이미 백업 중이에요"
    _running = True
    try:
        path, info = await asyncio.to_thread(build)
        mb = info["bytes"] / 1024 / 1024
        from services.settings_service import telegram_cfg
        tc = telegram_cfg()
        if not (tc["bot_token"] and tc["chat_id"]):
            return f"백업 {mb:.1f}MB 를 서버(data/backup)에만 만들었어요 - 텔레그램 설정이 없어요"
        import httpx
        from services.telegram_live import API
        if info["bytes"] > TG_MAX:
            msg = f"⚠️ 백업이 {mb:.0f}MB 라 텔레그램(50MB까지)으로 못 보냈어요. 서버 data/backup 에만 있어요."
            async with httpx.AsyncClient() as c:
                await c.post(API.format(token=tc["bot_token"], method="sendMessage"), data={"chat_id": tc["chat_id"], "text": msg}, timeout=30)
            return msg
        cap = (f"💾 TraderOS 백업 ({reason}) · {datetime.now(KST):%m/%d %H:%M} · 파일 {info['files']}개 · {mb:.1f}MB\n"
               "토큰 · 비밀번호는 빼고 저장 · 되살리기는 /도움말 백업")
        with open(path, "rb") as fp:
            data = fp.read()
        async with httpx.AsyncClient() as c:
            r = await c.post(API.format(token=tc["bot_token"], method="sendDocument"),
                             data={"chat_id": tc["chat_id"], "caption": cap, "disable_notification": "true"},
                             files={"document": (os.path.basename(path), data, "application/zip")}, timeout=300)
        j = r.json()
        return "보냈어요" if j.get("ok") else f"보내기 실패: {j.get('description')}"
    finally:
        _running = False


def _next_at(now: datetime, c: dict) -> datetime:
    t = now.replace(hour=c["hour"], minute=c["minute"], second=0, microsecond=0)
    return t if t > now else t + timedelta(days=1)


async def loop() -> None:
    await asyncio.sleep(60)
    while True:
        try:
            c = cfg()
            now = datetime.now(KST)
            wait = (_next_at(now, c) - now).total_seconds()
            await asyncio.sleep(min(wait, 3600))
            if wait > 3600:
                continue
            if cfg()["enabled"]:
                from services import rust_server
                if await rust_server.handles("backup"):      # 🦀 Rust 가 맡고 있으면 Rust 가 보냄 (두 번 안 가게)
                    print("[backup] 🦀 Rust 서버가 백업")
                else:
                    res = await run("매일")
                    print(f"[backup] {res}")
            await asyncio.sleep(90)
        except asyncio.CancelledError:
            raise
        except Exception as e:
            print(f"[backup] 실패: {e}")
            await asyncio.sleep(600)


def save_cfg(p: dict) -> None:
    """🦀 Rust 가 /백업 켜기 · 끄기를 읽은 뒤 저장 부탁 (api/internal_router.py /internal/save)"""
    from services.settings_service import get_settings, update_settings
    cur = dict(get_settings().get("backup") or {})
    cur.update({k: bool(v) for k, v in p.items() if k == "enabled"})
    update_settings({"backup": cur})


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    from services.settings_service import get_settings, update_settings
    w = (arg or "").split()
    if w and w[0] in ("켜기", "on", "끄기", "off"):
        cur = dict(get_settings().get("backup") or {})
        cur["enabled"] = w[0] in ("켜기", "on")
        update_settings({"backup": cur})
        c = cfg()
        await live._send(client, token, cid, f"💾 매일 자동 백업 {'켜짐' if c['enabled'] else '꺼짐'} · 매일 {c['hour']:02d}:{c['minute']:02d}")
        return
    await live._send(client, token, cid, "💾 백업을 만들고 있어요…")
    res = await run("지금")
    if res != "보냈어요":
        await live._send(client, token, cid, res)
