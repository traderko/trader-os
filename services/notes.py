"""📘 나의 노트 - 대화 · 공부에서 나온 '나에게 해당되는 이야기'를 모아 두는 곳 (웹 '📘 노트' 탭 · 텔레그램 /노트)

  저장: data/notes.md (마크다운 - '## 제목' 은 묶음, '- ' 은 한 줄 · ![설명](img:이름) = 사진, data/notes_img) · 개인 내용이라 저장소에는 안 올라감
  텔레그램: /노트 (/notes) 전체 · /노트 3 = 3번째 묶음만 · /노트 추가 내용 = 맨 아래 '## 메모' 에 한 줄 더하기
  웹: 읽기 + ✏️ 고치기 (전체를 글로 고침)
노트는 두 권 (웹 탭 위 버튼으로 바꿈)
  me     = data/notes.md         📘 내 노트
  jikill = data/notes_jikill.md  🎓 지킬님 (카페 글 정리) - /노트 지킬 · /노트 지킬 3
  mudda  = data/notes_mudda.md   📗 무따기 (직선님 기본 강의 정리) - /노트 무따기 · /노트 무따기 2
  pro    = data/notes_mudda_pro.md 📙 무따기 프로 (직선님 프로 강의 정리) - /노트 프로 · /노트 프로 2
  처음 한 번: notes_jikill.md 가 없으면 notes.md 의 '## 지킬님…' 묶음을 옮겨 담음 (notes.md 에서는 빠짐)
"""
from __future__ import annotations

import html
import os
import re
from datetime import datetime
from zoneinfo import ZoneInfo

from services.settings_service import DATA_DIR

PATH = os.path.join(DATA_DIR, "notes.md")
BOOKS = {"me": ("notes.md", "📘 내 노트"), "mudda": ("notes_mudda.md", "📗 무따기"), "pro": ("notes_mudda_pro.md", "📙 무따기 프로"),
         "jikill": ("notes_jikill.md", "🎓 지킬님")}   # 버튼 · 목록 순서
KST = ZoneInfo("Asia/Seoul")
DEFAULT = ("## 나의 원칙\n- (여기에 지키고 싶은 원칙을 적어요)\n\n"
           "## 메모\n- 텔레그램 /노트 추가 내용 · 웹 ✏️ 고치기 로 더할 수 있어요\n")
MAX = 200_000


DEFAULT_JIKILL = "## 지킬님\n- (카페 글에서 가져갈 것)\n"
DEFAULT_MUDDA = "## 무따기\n- (강의에서 가져갈 것)\n"
DEFAULT_PRO = "## 무따기 프로\n- (강의에서 가져갈 것)\n"


def path(book: str = "me") -> str:
    return os.path.join(DATA_DIR, BOOKS.get(book, BOOKS["me"])[0])


def _write(p: str, text: str) -> None:
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p + ".tmp", "w", encoding="utf-8") as f:
        f.write(text)
    os.replace(p + ".tmp", p)


def split_jikill(text: str) -> tuple[str, str]:
    """(지킬님 묶음 뺀 내 노트, 지킬님 묶음만) - '## 지킬님' 으로 시작하는 묶음"""
    mine, jk, cur = [], [], None
    for line in text.split("\n"):
        if line.startswith("## "):
            cur = jk if line[3:].strip().startswith("지킬님") else mine
        (cur if cur is not None else mine).append(line)
    j = "\n".join(jk).strip("\n")
    return "\n".join(mine).rstrip("\n") + "\n", (j + "\n") if j else ""


def _migrate() -> None:
    pj = path("jikill")
    if os.path.exists(pj) or not os.path.exists(PATH):
        return
    try:
        with open(PATH, encoding="utf-8") as f:
            text = f.read()
    except OSError:
        return
    mine, jk = split_jikill(text.replace("\r\n", "\n"))
    if not jk:
        return
    _write(pj, jk)                    # 먼저 지킬님 노트를 만든 뒤
    _write(PATH, mine)                # 내 노트에서 뺌


def load(book: str = "me") -> str:
    _migrate()
    try:
        with open(path(book), encoding="utf-8") as f:
            return f.read()
    except OSError:
        return {"jikill": DEFAULT_JIKILL, "mudda": DEFAULT_MUDDA, "pro": DEFAULT_PRO}.get(book, DEFAULT)


def save(text: str, book: str = "me") -> str:
    text = (text or "").replace("\r\n", "\n")[:MAX]
    _migrate()
    _write(path(book), text)
    return text


def info(book: str = "me") -> dict:
    text = load(book)
    try:
        t = os.path.getmtime(path(book))
        at = datetime.fromtimestamp(t, KST).strftime("%Y-%m-%d %H:%M")
    except OSError:
        at = None
    return {"text": text, "updated": at, "book": book if book in BOOKS else "me"}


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
    L = [f"{BOOKS[book][1][:1]} <b>{BOOKS[book][1][2:]}</b>"]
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
    L.append("\n<i>/노트 3 = 3번 묶음만 · /노트 무따기 · /노트 프로 · /노트 지킬 = 다른 노트 · /노트 추가 내용 = 메모에 한 줄 · 웹 📘 노트 탭에서 고치기</i>")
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
    w0 = a.split()[0] if a.split() else ""
    if w0 in ("지킬", "지킬님", "jikill"):
        book, a = "jikill", " ".join(a.split()[1:])
    elif w0 in ("프로", "무따기프로", "pro"):
        book, a = "pro", " ".join(a.split()[1:])
    elif w0 in ("무따기", "mudda"):
        book, a = "mudda", " ".join(a.split()[1:])
        if a.split() and a.split()[0] in ("프로", "pro"):         # /노트 무따기 프로
            book, a = "pro", " ".join(a.split()[1:])
    sec = sections(load(book))
    only = int(a) if a.isdigit() else None
    text = _tg(sec, only, book)
    if len(text) <= 3900:
        await live._send(client, token, cid, text)
        return
    for i in range(1, len(sec) + 1):                         # 길면 묶음마다 따로
        await live._send(client, token, cid, cut(_tg(sec, i, book), 3900))
