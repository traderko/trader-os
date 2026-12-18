"""📘 나의 노트 (웹 '📘 노트' 탭) - services/notes.py

  GET /notes?book=me|mudda|pro|jikill        {text, updated, book}   (me = 내 노트 · jikill = 지킬님 노트)
  PUT /notes?book=me|mudda|pro|jikill        {text} 전체 바꾸기
  GET /notes/img/이름 · POST /notes/img (사진 올리기 → ![사진](img:이름))  - data/notes_img
"""
from __future__ import annotations

from fastapi import APIRouter
from pydantic import BaseModel

from services import notes

router = APIRouter(prefix="/notes", tags=["notes"])


class NotesIn(BaseModel):
    text: str


def _book(b: str) -> str:
    return b if b in notes.BOOKS else "me"


@router.get("")
async def get_notes(book: str = "me"):
    return notes.info(_book(book))


@router.put("")
async def put_notes(body: NotesIn, book: str = "me"):
    notes.save(body.text, _book(book))
    return notes.info(_book(book))


# ── 사진 (data/notes_img) - 노트 안에서 ![설명](img:이름.png) ──
import os
import re
import time as _time

from fastapi import File, HTTPException, UploadFile
from fastapi.responses import FileResponse

IMG_DIR = os.path.join(os.path.dirname(notes.PATH), "notes_img")
_NAME = re.compile(r"^[A-Za-z0-9_.-]{1,80}$")
_EXT = {".png", ".jpg", ".jpeg", ".webp", ".gif"}


@router.get("/img/{name}")
async def get_img(name: str):
    p = os.path.join(IMG_DIR, name)
    if not _NAME.match(name) or ".." in name or not os.path.isfile(p):
        raise HTTPException(404, "사진이 없어요")
    return FileResponse(p, headers={"Cache-Control": "private, max-age=86400"})


@router.post("/img")
async def upload_img(file: UploadFile = File(...)):
    ext = os.path.splitext(file.filename or "")[1].lower() or ".png"
    if ext not in _EXT:
        raise HTTPException(400, "사진(png · jpg · webp · gif)만 넣을 수 있어요")
    data = await file.read()
    if len(data) > 10 * 1024 * 1024:
        raise HTTPException(400, "10MB 넘는 사진은 못 넣어요")
    os.makedirs(IMG_DIR, exist_ok=True)
    name = f"n{int(_time.time() * 1000)}{ext}"
    with open(os.path.join(IMG_DIR, name), "wb") as f:
        f.write(data)
    return {"name": name, "md": f"![사진](img:{name})"}
