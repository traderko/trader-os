# services/updater.py
#
# 자동 업데이트 - GitHub Releases 에서 새 버전을 확인하고, 받아서 설치 준비까지.
#
#   release.json (배포 zip 안에만 있음 - .github/workflows/release.yml 이 만들어 넣음)
#       {"version": "0.1.2", "repo": "owner/name"}
#     → 이 파일이 없으면 (git 으로 받은 개발 폴더, 개인 서버) 업데이트 기능을 쓰지 않는다.
#
#   1) 확인: 서버 시작 때와 2분마다(자동 업데이트를 끄면 6시간마다) GitHub API(releases/latest) 조회
#      - 끔(기본): 텔레그램으로 [업데이트] 버튼 알림 한 번
#      - 자동 업데이트 켬 (텔레그램 /update 에서 켜기 · 끄기): 새 버전이 보이면 바로 2) 를 함 (시작 · 완료 알림)
#      - data/update/update.now 파일(안에 목표 버전, 예: 0.18.78)이 생기면 (배포한 쪽이 서버 data 폴더에 넣음)
#        그 버전 설치 파일이 준비되는 대로 바로 2)
#        - 30초마다 확인 · 설치 파일이 아직 없으면 1분마다 다시 (20분까지) · 자동 업데이트 설정과 상관없이
#   2) 적용: 자동 / update.now / 관리 화면 · 텔레그램 [업데이트] → zip 을 data/update/ 에 받아 풀고, 표시 파일(apply.flag)을 만든 뒤 서버를 끈다
#   3) start.bat 이 서버가 꺼진 걸 보고 util/apply_update.py 로 파일을 바꾸고(data·uploads·venv·.env 는 그대로)
#      패키지를 맞춘 다음 서버를 다시 켠다. DB 구조 변경은 서버가 켜질 때 자동 (db/migrate.py)
#
# 자동 업데이트를 끄면 사용자가 버튼을 눌렀을 때만 한다 (매매 중에 서버가 갑자기 재시작되지 않게).

import asyncio
import hashlib
import json
import os
import shutil
import signal
import threading
import time
import zipfile

import httpx

BASE_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RELEASE_FILE = os.path.join(BASE_DIR, "release.json")
UPDATE_DIR = os.path.join(BASE_DIR, "data", "update")
STATE_FILE = os.path.join(UPDATE_DIR, "state.json")
FLAG_FILE = os.path.join(UPDATE_DIR, "apply.flag")
NOW_FILE = os.path.join(UPDATE_DIR, "update.now")       # 이 파일이 생기면 지금 바로 업데이트 (배포 직후)
NOW_WAIT_SEC = 20 * 60
NEW_DIR = os.path.join(UPDATE_DIR, "new")
CHECK_EVERY_SEC = 6 * 3600
AUTO_EVERY_SEC = 120          # 자동 업데이트일 때 확인 간격 (GitHub 익명 한도 시간당 60번 안쪽)
AUTO_MAX_FAIL = 2             # 같은 버전 자동 업데이트가 이만큼 실패하면 버튼 알림으로
GITHUB_API = os.getenv("TRADEROS_UPDATE_API", "https://api.github.com")   # 시험할 때만 바꿈

status: dict = {"checking": False, "downloading": False, "error": None, "progress": None}
RUST_FLAG = os.path.join(BASE_DIR, "data", "rust_update.on")      # 🦀 있으면 확인 · 받기 · 적용은 Rust (rust/server/src/rupdate.rs)
RUST_STATUS = os.path.join(UPDATE_DIR, "rust_status.json")


def rust_on() -> bool:
    return os.path.exists(RUST_FLAG)


def _status() -> dict:
    """지금 상태 - Rust 가 맡으면 Rust 가 쓴 data/update/rust_status.json"""
    if rust_on():
        try:
            with open(RUST_STATUS, encoding="utf-8") as f:
                rs = json.load(f)
            return {k: rs.get(k, status[k]) for k in status}
        except (OSError, ValueError):
            pass
    return dict(status)
_lock = threading.Lock()


# 업데이트 받을 곳 바꾸기 (관리 화면 업데이트 탭) - private 저장소로 옮길 때: 저장소 + 읽기 전용 토큰
#   data/update/source.json {"repo": "owner/name", "token": "github_pat_…"} - 설정 파일(settings.json)과 따로 둠 (설정 화면 API 에 안 나가게)
#   토큰이 있으면 GitHub API 를 로그인해서 부르고, 설치 zip 은 API 자산 주소로 받음 (private 은 browser_download_url 이 안 열림)
SOURCE_FILE = os.path.join(UPDATE_DIR, "source.json")


def source() -> dict:
    try:
        with open(SOURCE_FILE, encoding="utf-8") as f:
            d = json.load(f)
        return {"repo": str(d.get("repo") or "").strip(), "token": str(d.get("token") or "").strip()}
    except (OSError, ValueError):
        return {"repo": "", "token": os.getenv("TRADEROS_GITHUB_TOKEN", "").strip()}


def set_source(repo: str | None = None, token: str | None = None) -> dict:
    """repo · token 중 준 것만 바꿈 (빈 글자 = 지움). 토큰은 돌려주지 않음"""
    cur = source()
    if repo is not None:
        repo = repo.strip().strip("/")
        if repo.startswith("https://github.com/"):
            repo = repo[len("https://github.com/"):]
        repo = repo.removesuffix(".git")
        if repo and (repo.count("/") != 1 or " " in repo):
            raise ValueError("저장소는 owner/이름 형식으로 적어 주세요 (예: traderko/trader-os-private)")
        cur["repo"] = repo
    if token is not None:
        cur["token"] = token.strip()
    os.makedirs(UPDATE_DIR, exist_ok=True)
    tmp = SOURCE_FILE + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(cur, f)
    os.replace(tmp, SOURCE_FILE)
    return source_public()


def source_public() -> dict:
    s = source()
    return {"repo": s["repo"], "has_token": bool(s["token"])}


def _hdr(accept: str = "application/vnd.github+json") -> dict:
    h = {"Accept": accept, "User-Agent": "TraderOS-updater"}
    tok = source()["token"]
    if tok:
        h["Authorization"] = f"Bearer {tok}"
    return h


def release_info() -> dict | None:
    try:
        with open(RELEASE_FILE, encoding="utf-8") as f:
            info = json.load(f)
        if info.get("version") and info.get("repo"):
            src = source()["repo"]
            if src:
                info = {**info, "repo": src}
            return info
    except (OSError, ValueError):
        pass
    return None


def _git_commit() -> str | None:
    """git 으로 받은 폴더면 지금 커밋 (앞 7자리) - 관리 화면 버전 표시용"""
    git = os.path.join(BASE_DIR, ".git")
    try:
        head = open(os.path.join(git, "HEAD"), encoding="utf-8").read().strip()
        if not head.startswith("ref:"):
            return head[:7]
        ref = head[4:].strip()
        p = os.path.join(git, *ref.split("/"))
        if os.path.isfile(p):
            return open(p, encoding="utf-8").read().strip()[:7]
        with open(os.path.join(git, "packed-refs"), encoding="utf-8") as f:
            for line in f:
                if line.strip().endswith(" " + ref):
                    return line.split()[0][:7]
    except OSError:
        pass
    return None


def version_label() -> dict:
    """관리 화면 위쪽에 보여줄 버전. 배포판: release.json 버전 / git 폴더: 커밋"""
    info = release_info()
    if info:
        return {"version": info["version"], "label": f"v{info['version']}", "release": True}
    c = _git_commit()
    return {"version": None, "label": f"개발판 {c}" if c else "개발판", "release": False}


def _ver(v: str) -> tuple:
    v = (v or "").strip().lstrip("vV")
    out = []
    for part in v.split("."):
        num = "".join(ch for ch in part if ch.isdigit())
        out.append(int(num) if num else 0)
    return tuple(out + [0] * (3 - len(out)))


def _read_state() -> dict:
    try:
        with open(STATE_FILE, encoding="utf-8") as f:
            return json.load(f)
    except (OSError, ValueError):
        return {}


def _write_state(st: dict) -> None:
    os.makedirs(UPDATE_DIR, exist_ok=True)
    tmp = STATE_FILE + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(st, f, ensure_ascii=False)
    os.replace(tmp, STATE_FILE)


def auto_on() -> bool:
    """자동 업데이트 (기본 끔 - 다른 사람 서버가 장중에 갑자기 재시작되지 않게) - data/update/state.json 의 auto"""
    return bool(_read_state().get("auto", False))


def set_auto(on: bool) -> None:
    st = _read_state()
    st["auto"] = bool(on)
    _write_state(st)


def summary() -> dict:
    """관리 화면에 보여줄 상태"""
    info = release_info()
    st = _read_state()
    latest = st.get("latest") or {}
    current = info["version"] if info else None
    return {
        "enabled": info is not None,
        "current": current,
        "repo": info["repo"] if info else None,
        "latest": latest or None,
        "notes_all": all_notes_text(latest, current) if latest else "",
        "available": bool(info and latest.get("version") and _ver(latest["version"]) > _ver(current)),
        "checked_at": st.get("checked_at"),
        "pending_restart": os.path.exists(FLAG_FILE),
        "auto": bool(st.get("auto", False)),
        **_status(),
    }


async def check(notify: bool = True) -> dict:
    """GitHub 에서 최신 릴리스를 확인"""
    info = release_info()
    if info is None:
        return summary()
    status.update(checking=True, error=None)
    try:
        async with httpx.AsyncClient(timeout=20, follow_redirects=True) as c:
            r = await c.get(f"{GITHUB_API}/repos/{info['repo']}/releases/latest", headers=_hdr())
        if r.status_code == 404:
            raise RuntimeError(f"{info['repo']} 에 릴리스가 없거나 볼 수 없습니다"
                               + ("" if source()["token"] else " (private 저장소면 업데이트 탭에서 토큰을 넣어 주세요)") + ".")
        if r.status_code == 401:
            raise RuntimeError("GitHub 토큰이 맞지 않거나 만료됐습니다 - 업데이트 탭에서 다시 넣어 주세요.")
        r.raise_for_status()
        rel = r.json()
        asset = next((a for a in rel.get("assets") or []
                      if a.get("name", "").lower().startswith("traderos") and a["name"].lower().endswith(".zip")), None)
        latest = {
            "version": (rel.get("tag_name") or "").lstrip("vV"),
            "name": rel.get("name") or rel.get("tag_name"),
            "notes": (rel.get("body") or "")[:4000],
            "url": rel.get("html_url"),
            "published_at": rel.get("published_at"),
            "asset_url": asset.get("browser_download_url") if asset else None,
            "asset_api": asset.get("url") if asset else None,           # 토큰으로 받을 때 (private 저장소)
            "asset_size": asset.get("size") if asset else None,
            "asset_digest": asset.get("digest") if asset else None,   # "sha256:..." (GitHub 가 알려주면)
        }
        newer = _ver(latest["version"]) > _ver(info["version"])
        # 지금 버전 다음부터 최신까지 모든 릴리스의 노트 (여러 버전을 건너뛰어도 바뀐 점을 다 보이게) - 새 버전일 때만
        latest["between"] = await _between(info["repo"], info["version"], latest) if newer else []
        st = _read_state()
        st.update(latest=latest, checked_at=time.time())
        fails = (st.get("auto_fail") or {}).get(latest["version"], 0)
        if (notify and newer and st.get("auto", False) and latest.get("asset_url") and fails < AUTO_MAX_FAIL
                and not status.get("downloading") and not os.path.exists(FLAG_FILE)):
            _write_state(st)
            try:
                apply_in_background("자동 업데이트")
            except RuntimeError as e:
                print(f"[update] 자동 업데이트 못 함: {e}")
            return summary()
        if notify and newer and st.get("notified") != latest["version"] and (not st.get("auto", False) or fails >= AUTO_MAX_FAIL):
            st["notified"] = latest["version"]
            try:
                from services.telegram_service import TelegramService
                title, body, buttons = offer_message(info["version"], latest)
                TelegramService().send(title, body, buttons)
            except Exception:
                pass
        _write_state(st)
    except Exception as e:
        status["error"] = f"업데이트 확인 실패: {e}"
    finally:
        status["checking"] = False
    return summary()


DEFAULT_REPO = "traderko/trader-os"       # 배포 zip 이 아닌 개발 폴더에서도 다운로드 수를 볼 수 있게
_dl_cache: dict = {"at": 0.0, "data": None}


async def downloads(force: bool = False) -> dict:
    """GitHub 릴리스별 다운로드 횟수 (배포 zip 자산의 download_count 합). 10분 캐시 - GitHub API 는 비로그인 시간당 60번 제한
    {"repo", "releases": [{version, name, published_at, url, downloads, assets:[{name, downloads}]}], "total", "at"}"""
    if not force and _dl_cache["data"] and time.time() - _dl_cache["at"] < 600:
        return _dl_cache["data"]
    info = release_info()
    repo = info["repo"] if info else DEFAULT_REPO
    rels: list[dict] = []
    async with httpx.AsyncClient(timeout=20, follow_redirects=True) as c:
        for page in (1, 2, 3):
            r = await c.get(f"{GITHUB_API}/repos/{repo}/releases", params={"per_page": 100, "page": page},
                            headers=_hdr())
            r.raise_for_status()
            rows = r.json()
            for rel in rows:
                if rel.get("draft"):
                    continue
                assets = [{"name": a.get("name"), "downloads": a.get("download_count") or 0} for a in rel.get("assets") or []]
                rels.append({"version": (rel.get("tag_name") or "").lstrip("vV"), "name": rel.get("name") or rel.get("tag_name"),
                             "published_at": rel.get("published_at"), "url": rel.get("html_url"),
                             "prerelease": bool(rel.get("prerelease")),
                             "downloads": sum(a["downloads"] for a in assets), "assets": assets})
            if len(rows) < 100:
                break
    rels.sort(key=lambda x: _ver(x["version"]), reverse=True)
    data = {"repo": repo, "releases": rels, "total": sum(x["downloads"] for x in rels),
            "current": info["version"] if info else None, "at": time.time()}
    _dl_cache.update(at=time.time(), data=data)
    return data


async def _between(repo: str, current: str, latest: dict) -> list[dict]:
    """current < 버전 <= latest 인 릴리스들 (오래된 것부터) [{version, name, notes, published_at, url}]"""
    out: list[dict] = []
    try:
        async with httpx.AsyncClient(timeout=20, follow_redirects=True) as c:
            for page in (1, 2, 3):
                r = await c.get(f"{GITHUB_API}/repos/{repo}/releases", params={"per_page": 50, "page": page},
                                headers=_hdr())
                r.raise_for_status()
                rows = r.json()
                for rel in rows:
                    if rel.get("draft") or rel.get("prerelease"):
                        continue
                    v = (rel.get("tag_name") or "").lstrip("vV")
                    if _ver(current) < _ver(v) <= _ver(latest["version"]):
                        out.append({"version": v, "name": rel.get("name") or rel.get("tag_name"),
                                    "notes": (rel.get("body") or "")[:4000], "published_at": rel.get("published_at"),
                                    "url": rel.get("html_url")})
                # 목록은 최신순 - 지금 버전보다 오래된 게 나오면 더 볼 필요 없음
                if len(rows) < 50 or any(_ver((x.get("tag_name") or "").lstrip("vV")) <= _ver(current) for x in rows):
                    break
    except Exception as e:
        print(f"[update] 릴리스 목록 실패 (최신 노트만 보여줌): {e}")
    if not any(x["version"] == latest["version"] for x in out):
        out.append({k: latest.get(k) for k in ("version", "name", "notes", "published_at", "url")})
    return sorted(out, key=lambda x: _ver(x["version"]))


def all_notes_text(latest: dict, current: str | None = None) -> str:
    """관리 화면 '바뀐 점' - 버전별로 (최신이 위)"""
    rows = latest.get("between") or [latest]
    if current:
        rows = [x for x in rows if _ver(x["version"]) > _ver(current)]
    parts = []
    for x in sorted(rows, key=lambda x: _ver(x["version"]), reverse=True):
        head = f"■ {x['version']}" + (f"  ({(x.get('published_at') or '')[:10]})" if x.get("published_at") else "")
        parts.append(head + "\n" + (x.get("notes") or "(노트 없음)").strip())
    return "\n\n".join(parts)


def _plain_notes(notes: str, limit: int = 1500) -> str:
    """릴리스 노트(마크다운)를 텔레그램용 일반 글로"""
    lines = []
    for ln in (notes or "").replace("\r", "").split("\n"):
        t = ln.strip()
        if not t or t.startswith("<!--"):
            continue
        t = t.lstrip("#").strip() if t.startswith("#") else t
        if t.startswith(("- ", "* ")):
            t = "• " + t[2:]
        t = t.replace("**", "").replace("__", "").replace("`", "")
        lines.append(t)
    out = "\n".join(lines)
    if len(out) > limit:
        out = out[:limit].rsplit("\n", 1)[0] + "\n…(더 보기는 아래 '변경 내용' 버튼)"
    return out


def offer_message(current: str, latest: dict) -> tuple[str, str, list]:
    """새 버전 알림 (제목, 본문, 버튼) - 텔레그램 [업데이트] 버튼 포함"""
    body = [f"현재 {current} → 새 버전 {latest['version']}"]
    if latest.get("name") and latest["name"].lstrip("vV") != latest["version"]:
        body.append(latest["name"])
    if latest.get("published_at"):
        body.append(f"공개: {latest['published_at'][:10]}")
    rows = [x for x in (latest.get("between") or [latest]) if _ver(x["version"]) > _ver(current)]
    rows = sorted(rows, key=lambda x: _ver(x["version"]), reverse=True)     # 최신이 위
    if len(rows) > 1:
        body += ["", f"📝 바뀐 점 ({current} 다음부터 {len(rows)}개 버전)"]
    elif rows:
        body += ["", "📝 릴리스 노트"]
    budget, shown = 2800, 0
    for x in rows:
        notes = _plain_notes(x.get("notes") or "", limit=max(300, budget // max(1, len(rows))))
        block = (f"▶ {x['version']}" + (f" ({x['published_at'][:10]})" if x.get("published_at") else "")
                 + ("\n" + notes if notes else ""))
        if budget - len(block) < 0 and shown:
            body.append(f"… 그 전 {len(rows) - shown}개 버전은 관리 화면 '업데이트' 탭에서")
            break
        body += [block, ""]
        budget -= len(block)
        shown += 1
    while body and body[-1] == "":
        body.pop()
    body += ["", "업데이트하면 서버가 1~2분 꺼졌다 켜집니다 (그동안 잠금 감시도 멈춤).",
             "설정·DB·사진은 그대로 남습니다."]
    row = [{"text": "⬆️ 업데이트", "callback_data": f"upd:ask:{latest['version']}"}]
    if latest.get("url"):
        row.append({"text": "📄 변경 내용", "url": latest["url"]})
    return f"⬆️ TraderOS 새 버전 {latest['version']}", "\n".join(body), [row, [auto_button()]]


def auto_button() -> dict:
    """텔레그램 자동 업데이트 켜기 · 끄기 버튼"""
    return ({"text": "⏸ 자동 업데이트 끄기", "callback_data": "upd:auto:off"} if auto_on()
            else {"text": "▶️ 자동 업데이트 켜기", "callback_data": "upd:auto:on"})


def _notify(title: str, body: str, buttons: list | None = None, wait: bool = False) -> None:
    try:
        from services.telegram_service import TelegramService
        t = TelegramService()
        if wait:
            t.send_now(title, body, buttons)      # 서버가 곧 꺼질 때 - 보내고 나서 끄도록
        else:
            t.send(title, body, buttons)
    except Exception:
        pass


def _report_after_restart() -> None:
    """업데이트로 다시 켜졌으면 결과를 텔레그램으로 알림"""
    st = _read_state()
    job = st.pop("applying", None)
    if not job:
        return
    _write_state(st)
    info = release_info() or {}
    now = info.get("version")
    if now and _ver(now) >= _ver(job.get("to") or ""):
        _notify("✅ TraderOS 업데이트 완료", f"{job.get('from')} → {now}\n서버가 다시 켜졌습니다.")
    else:
        fl = st.get("auto_fail") or {}                     # 바꿨는데 버전이 그대로면 자동으로 계속 다시 하지 않게
        fl[job.get("to") or "?"] = fl.get(job.get("to") or "?", 0) + 1
        st["auto_fail"] = fl
        _write_state(st)
        _notify("⚠️ TraderOS 업데이트 확인 필요",
                f"{job.get('from')} → {job.get('to')} 업데이트 후 버전이 {now} 입니다.\n"
                f"start.bat 창의 [update] 메시지를 확인하거나, 관리 화면 '업데이트' 탭에서 다시 시도하세요.")


async def loop() -> None:
    """서버 시작 때, 그 뒤로 2분마다 (자동 업데이트를 끄면 6시간마다) 확인"""
    if release_info() is None:
        return
    await asyncio.sleep(10)
    _report_after_restart()
    await asyncio.sleep(20)    # 서버가 다 켜진 뒤에
    last = now_last = 0.0
    while True:
        if rust_on():                       # 🦀 Rust 가 확인 · update.now · 받기를 맡음
            await asyncio.sleep(30)
            continue
        try:
            if os.path.exists(NOW_FILE) and time.time() - now_last >= 60:
                now_last = time.time()
                await _update_now()
        except Exception as e:
            print(f"[update] update.now 처리 실패: {e}")
        if time.time() - last >= (AUTO_EVERY_SEC if auto_on() else CHECK_EVERY_SEC):
            last = time.time()
            await check()
        await asyncio.sleep(30)


async def _update_now() -> None:
    """update.now - 새 버전 설치 파일이 보이면 바로 업데이트. 아직이면 다음에 다시 (20분 넘으면 포기)"""
    age = time.time() - os.path.getmtime(NOW_FILE)
    if status.get("downloading") or os.path.exists(FLAG_FILE):
        return
    s = await check(notify=False)
    if s["available"] and (s["latest"] or {}).get("asset_url"):
        os.remove(NOW_FILE)
        try:
            apply_in_background("배포 직후")
        except RuntimeError as e:
            print(f"[update] update.now: {e}")
        return
    try:
        target = open(NOW_FILE, encoding="utf-8").read().strip().lstrip("vV")    # 파일 안에 목표 버전 (예: 0.18.78)
    except OSError:
        target = ""
    done = (_ver(s["current"]) >= _ver(target)) if target[:1].isdigit() else (age > 600 and not s.get("error"))
    if not s["available"] and done:
        os.remove(NOW_FILE)                               # 이미 그 버전 (또는 목표 없이 10분 동안 새 버전 없음)
        print(f"[update] update.now: 이미 최신 버전 {s['current']}")
        return
    if age > NOW_WAIT_SEC:
        os.remove(NOW_FILE)
        _notify("⚠️ 바로 업데이트 못 함", f"20분 동안 새 버전 설치 파일이 보이지 않았습니다 (지금 {s['current']}).\n"
                "/update 로 확인해 주세요." + (f"\n{s['error']}" if s.get("error") else ""))


def _download_and_extract(latest: dict) -> None:
    url = latest.get("asset_url")
    if not url:
        raise RuntimeError("이 릴리스에 설치 파일(zip)이 없습니다.")
    headers = {"User-Agent": "TraderOS-updater"}
    if source()["token"] and latest.get("asset_api"):          # private: API 자산 주소 + 토큰 (옮겨 가는 저장 서버로는 토큰을 안 보냄 - httpx)
        url, headers = latest["asset_api"], _hdr("application/octet-stream")
    if os.path.exists(NEW_DIR):
        shutil.rmtree(NEW_DIR)
    os.makedirs(NEW_DIR, exist_ok=True)
    zpath = os.path.join(UPDATE_DIR, f"TraderOS-{latest['version']}.zip")
    h = hashlib.sha256()
    done = 0
    with httpx.stream("GET", url, timeout=120, follow_redirects=True, headers=headers) as r:
        r.raise_for_status()
        total = int(r.headers.get("content-length") or latest.get("asset_size") or 0)
        with open(zpath, "wb") as f:
            for chunk in r.iter_bytes(65536):
                f.write(chunk)
                h.update(chunk)
                done += len(chunk)
                if total:
                    status["progress"] = round(done / total * 100)
    digest = latest.get("asset_digest") or ""
    if digest.startswith("sha256:") and digest[7:].lower() != h.hexdigest():
        os.remove(zpath)
        raise RuntimeError("받은 파일이 손상됐습니다 (해시 불일치). 다시 시도하세요.")

    with zipfile.ZipFile(zpath) as z:
        root = os.path.realpath(NEW_DIR)
        for m in z.infolist():
            target = os.path.realpath(os.path.join(NEW_DIR, m.filename))
            if not target.startswith(root + os.sep) and target != root:
                raise RuntimeError(f"zip 안의 경로가 이상합니다: {m.filename}")
        z.extractall(NEW_DIR)
    os.remove(zpath)

    # zip 은 TraderOS/ 폴더 하나로 감싸져 있음
    inner = os.path.join(NEW_DIR, "TraderOS")
    src = inner if os.path.isdir(inner) else NEW_DIR
    for must in ("main.py", "release.json"):
        if not os.path.isfile(os.path.join(src, must)):
            raise RuntimeError(f"받은 파일에 {must} 가 없습니다. 릴리스 파일을 확인하세요.")
    new_info = json.load(open(os.path.join(src, "release.json"), encoding="utf-8"))
    with open(FLAG_FILE, "w", encoding="utf-8") as f:
        json.dump({"source": src, "version": new_info.get("version"), "at": time.time()}, f)


def _shutdown_server() -> None:
    """서버를 정상 종료 (워커 정리 포함). start.bat 이 apply.flag 를 보고 업데이트 후 다시 켬"""
    time.sleep(1.5)            # 응답이 먼저 나가게
    try:
        signal.raise_signal(signal.SIGINT)     # Ctrl+C 와 같음 → uvicorn 이 정상 종료 (워커도 정리)
    except Exception as e:
        print(f"[update] 정상 종료 신호 실패: {e}")
    # 20초 안에 안 꺼지면 워커를 직접 끄고 프로세스를 끝냄
    time.sleep(20)
    print("[update] 서버가 꺼지지 않아 강제로 끕니다")
    try:
        from api.admin_router import RUNTIME
        for p in list((RUNTIME.get("worker_procs") or {}).values()):
            try:
                p.terminate()
            except Exception:
                pass
    except Exception:
        pass
    os._exit(0)


def apply_in_background(source: str = "관리 화면") -> dict:
    """[업데이트] 버튼 (관리 화면·텔레그램) - 뒤에서 받아서 풀고 서버를 끔"""
    if rust_on():                           # 🦀 Rust 가 받고 풀고 Python 에게 꺼져 달라고 함
        try:
            from services import rust_server
            r = httpx.post(rust_server.BASE + "/rs/update/apply", json={"source": source}, timeout=5)
            if r.status_code == 200:
                return summary()
            if r.status_code == 400:
                raise RuntimeError((r.json() or {}).get("detail") or "업데이트를 시작하지 못했습니다.")
        except RuntimeError:
            raise
        except Exception as e:
            print(f"[update] Rust 에게 못 맡김 - Python 이 직접: {e}")
    s = summary()
    if not s["enabled"]:
        raise RuntimeError("이 설치본은 자동 업데이트를 쓰지 않습니다 (git 으로 받은 폴더 등).")
    if not s["available"]:
        raise RuntimeError("이미 최신 버전입니다.")
    if not _lock.acquire(blocking=False):
        raise RuntimeError("이미 업데이트 중입니다.")

    def job():
        try:
            status.update(downloading=True, error=None, progress=0)
            _notify("⬇️ 업데이트 받는 중", f"{s['current']} → {s['latest']['version']} ({source}에서 시작)")
            _download_and_extract(s["latest"])
            status.update(downloading=False, progress=100)
            st = _read_state()
            st["applying"] = {"from": s["current"], "to": s["latest"]["version"], "at": time.time()}
            _write_state(st)
            print(f"[update] {s['current']} → {s['latest']['version']} 준비 완료 - 서버를 껐다가 업데이트 후 다시 켭니다")
            _notify("🔄 서버를 다시 켭니다", "새 버전으로 바꾸는 중입니다. 1~2분 뒤 완료 메시지가 옵니다.\n"
                    "(10분이 지나도 안 오면 PC의 start.bat 창을 확인하세요)", wait=True)
            _shutdown_server()
        except Exception as e:
            status.update(downloading=False, error=f"업데이트 실패: {e}")
            print(f"[update] 실패: {e}")
            if source == "자동 업데이트":
                st = _read_state()
                fl = st.get("auto_fail") or {}
                fl[s["latest"]["version"]] = fl.get(s["latest"]["version"], 0) + 1
                st["auto_fail"] = fl
                _write_state(st)
            _notify("❌ 업데이트 실패", f"{e}\n서버는 그대로 켜져 있습니다."
                    + ("\n(자동 업데이트를 한 번 더 해 보고, 또 실패하면 [업데이트] 버튼 알림을 보냅니다)" if source == "자동 업데이트" else ""))
        finally:
            _lock.release()

    threading.Thread(target=job, daemon=True).start()
    return summary()
