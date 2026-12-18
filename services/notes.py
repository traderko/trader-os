"""📘 나의 노트 - 대화 · 공부에서 나온 '나에게 해당되는 이야기'를 모아 두는 곳 (웹 '📘 노트' 탭 · 텔레그램 /노트)

  저장: data/notes.md (마크다운 - '## 제목' 은 묶음, '- ' 은 한 줄 · ![설명](img:이름) = 사진, data/notes_img) · 개인 내용이라 저장소에는 안 올라감
  텔레그램: /노트 (/notes) 전체 · /노트 3 = 3번째 묶음만 · /노트 추가 내용 = 맨 아래 '## 메모' 에 한 줄 더하기
  웹: 읽기 + ✏️ 고치기 (전체를 글로 고침)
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


def load() -> str:
    try:
        with open(PATH, encoding="utf-8") as f:
            return f.read()
    except OSError:
        return DEFAULT


def save(text: str) -> str:
    text = (text or "").replace("\r\n", "\n")[:MAX]
    os.makedirs(os.path.dirname(PATH), exist_ok=True)
    with open(PATH + ".tmp", "w", encoding="utf-8") as f:
        f.write(text)
    os.replace(PATH + ".tmp", PATH)
    return text


def info() -> dict:
    try:
        t = os.path.getmtime(PATH)
        at = datetime.fromtimestamp(t, KST).strftime("%Y-%m-%d %H:%M")
    except OSError:
        at = None
    return {"text": load(), "updated": at}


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


def _tg(sec: list[tuple[str, list[str]]], only: int | None) -> str:
    L = ["📘 <b>나의 노트</b>"]
    for i, (title, lines) in enumerate(sec, 1):
        if only and i != only:
            continue
        L.append(f"\n<b>{i}. {html.escape(title)}</b>" if title else "")
        for ln in lines:
            s = html.escape(re.sub(r"!\[([^\]]*)\]\(img:[^)]+\)", r"🖼 \1 (웹 노트에서)", ln.strip()))
            s = re.sub(r"\*\*(.+?)\*\*", r"<b>\1</b>", s)
            L.append("• " + s[2:] if s.startswith("- ") else "  " + s)
    L.append("\n<i>/노트 3 = 3번 묶음만 · /노트 추가 내용 = 메모에 한 줄 · 웹 📘 노트 탭에서 고치기</i>")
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
    sec = sections(load())
    only = int(a) if a.isdigit() else None
    text = _tg(sec, only)
    if len(text) <= 3900:
        await live._send(client, token, cid, text)
        return
    for i in range(1, len(sec) + 1):                         # 길면 묶음마다 따로
        await live._send(client, token, cid, cut(_tg(sec, i), 3900))
