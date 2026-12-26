"""📘 나의 노트 - 대화 · 공부에서 나온 '나에게 해당되는 이야기'를 모아 두는 곳 (웹 '📘 노트' 탭 · 텔레그램 /노트)

  저장: data/notes.md (마크다운 - '## 제목' 은 묶음, '- ' 은 한 줄 · ![설명](img:이름) = 사진, data/notes_img) · 개인 내용이라 저장소에는 안 올라감
  텔레그램: /노트 (/notes) 전체 · /노트 3 = 3번째 묶음만 · /노트 추가 내용 = 맨 아래 '## 메모' 에 한 줄 더하기
  웹: 읽기 + ✏️ 고치기 (전체를 글로 고침)
노트 묶음 (웹 탭 위 버튼으로 바꿈)
  me = data/notes.md 📘 내 노트 + data/notes_books.json 에 적은 묶음 (강의 · 글 정리 등 - 묶음 이름은 코드에 두지 않음)
  notes_books.json = [{"key":"abc","file":"notes_abc.md","icon":"📗","name":"보일 이름","words":["/노트 뒤에 칠 말", …],"default":"## 처음 글\n"}, …]
  (Rust src/tgcmd.rs books 와 같음)
"""
from __future__ import annotations

import html
import os
import re
from datetime import datetime
from zoneinfo import ZoneInfo

from services.settings_service import DATA_DIR

PATH = os.path.join(DATA_DIR, "notes.md")
KST = ZoneInfo("Asia/Seoul")
DEFAULT = ("## 나의 원칙\n- (여기에 지키고 싶은 원칙을 적어요)\n\n"
           "## 메모\n- 텔레그램 /노트 추가 내용 · 웹 ✏️ 고치기 로 더할 수 있어요\n")
MAX = 200_000


def books() -> list[dict]:
    """내 노트 + data/notes_books.json 묶음 [{key, file, icon, name, words, default}]"""
    out = [{"key": "me", "file": "notes.md", "icon": "📘", "name": "내 노트", "words": [], "default": DEFAULT}]
    try:
        import json
        with open(os.path.join(DATA_DIR, "notes_books.json"), encoding="utf-8") as f:
            arr = json.load(f)
    except (OSError, ValueError):
        return out
    if not isinstance(arr, list):
        return out
    for o in arr[:12]:
        if not isinstance(o, dict):
            continue
        key, file = str(o.get("key") or ""), str(o.get("file") or "")
        if not re.fullmatch(r"[A-Za-z0-9_]{1,20}", key) or key == "me" or any(b["key"] == key for b in out):
            continue
        if not (file.startswith("notes_") and file.endswith(".md")) or any(c in file for c in "/\\:") or ".." in file:
            continue
        name = str(o.get("name") or key)
        words = [str(w).strip() for w in (o.get("words") or []) if str(w).strip()]
        out.append({"key": key, "file": file, "icon": str(o.get("icon") or "📄"), "name": name, "words": words,
                    "default": str(o.get("default") or f"## {name}\n")})
    return out


def book_of(key: str | None) -> dict:
    bs = books()
    return next((b for b in bs if b["key"] == (key or "me")), bs[0])


def path(book: str = "me") -> str:
    return os.path.join(DATA_DIR, book_of(book)["file"])


def _write(p: str, text: str) -> None:
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p + ".tmp", "w", encoding="utf-8") as f:
        f.write(text)
    os.replace(p + ".tmp", p)


def load(book: str = "me") -> str:
    try:
        with open(path(book), encoding="utf-8") as f:
            return f.read()
    except OSError:
        return book_of(book)["default"]


def save(text: str, book: str = "me") -> str:
    text = (text or "").replace("\r\n", "\n")[:MAX]
    _write(path(book), text)
    return text


def info(book: str = "me") -> dict:
    text = load(book)
    try:
        t = os.path.getmtime(path(book))
        at = datetime.fromtimestamp(t, KST).strftime("%Y-%m-%d %H:%M")
    except OSError:
        at = None
    bs = books()
    return {"text": text, "updated": at, "book": book_of(book)["key"],
            "books": [{"key": b["key"], "icon": b["icon"], "name": b["name"]} for b in bs]}


def sections(text: str) -> list[tuple[str, list[str]]]:
    out: list[tuple[str, list[str]]] = []
    for line in text.split("\n"):
        if line.startswith("## "):
            out.append((line[3:].strip(), []))
        elif line.strip():
            if not out:
                out.append(("", []))
            out[-1][1].append(line)
    return out


def add_memo(line: str) -> str:
    text = load().rstrip("\n")
    stamp = datetime.now(KST).strftime("%m/%d")
    item = f"- {line.strip()} ({stamp})"
    last = text.rfind("\n## ")
    if text.startswith("## 메모") and last < 0 or (last >= 0 and text[last + 4:].split("\n", 1)[0].strip() == "메모"):
        text += "\n" + item          # 맨 아래 묶음이 메모 → 그 끝에
    else:
        text += "\n\n## 메모\n" + item
    return save(text + "\n")


def _tg(sec: list[tuple[str, list[str]]], only: int | None, book: str = "me") -> str:
    b = book_of(book)
    L = [f"{b['icon']} <b>{b['name']}</b>"]
    for i, (title, lines) in enumerate(sec, 1):
        if only and i != only:
            continue
        L.append(f"\n<b>{i}. {html.escape(title)}</b>" if title else "")
        for ln in lines:
            s = html.escape(re.sub(r"!\[([^\]]*)\]\(img:[^)]+\)", r"🖼 \1 (웹 노트에서)", ln.strip()))
            s = re.sub(r"\*\*(.+?)\*\*", r"<b>\1</b>", s)
            s = re.sub(r"==(.+?)==", r"<u>\1</u>", s)                       # 형광펜 → 밑줄 (텔레그램은 색이 없음)
            s = re.sub(r"\{(?:빨강|초록|파랑|주황|노랑|보라):(.+?)\}", r"<b>\1</b>", s)   # 색 글자 → 굵게
            L.append("• " + s[2:] if s.startswith("- ") else "  " + s)
    others = "".join(f" · /노트 {x['words'][0]}" for x in books() if x["key"] != "me" and x["words"])
    others = f"{others} = 다른 노트" if others else ""
    L.append(f"\n<i>/노트 3 = 3번 묶음만{others} · /노트 추가 내용 = 메모에 한 줄 · 웹 📘 노트 탭에서 고치기</i>")
    return "\n".join(L)


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    from services.tg_text import cut
    a = (arg or "").strip()
    if a.startswith("추가") or a.startswith("add"):
        body = a.split(None, 1)[1] if len(a.split(None, 1)) > 1 else ""
        if not body:
            await live._send(client, token, cid, "예: <code>/노트 추가 돌파봉 나오면 반대 포지션은 바로 정리</code>")
            return
        add_memo(body)
        await live._send(client, token, cid, f"📘 메모에 더했어요: {html.escape(body)}")
        return
    book = "me"
    w = a.split()
    best = None                                    # 가장 길게 맞는 묶음 이름 ('강의 프로' 가 '강의' 보다 먼저)
    for b in books():
        if b["key"] == "me":
            continue
        for word in b["words"]:
            ww = word.split()
            if ww and w[:len(ww)] == ww and (best is None or len(ww) > best[0]):
                best = (len(ww), b["key"])
    if best:
        book, a = best[1], " ".join(w[best[0]:])
    sec = sections(load(book))
    only = int(a) if a.isdigit() else None
    text = _tg(sec, only, book)
    if len(text) <= 3900:
        await live._send(client, token, cid, text)
        return
    for i in range(1, len(sec) + 1):                         # 길면 묶음마다 따로
        await live._send(client, token, cid, cut(_tg(sec, i, book), 3900))
