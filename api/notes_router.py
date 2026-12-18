"""📘 나의 노트 (웹 '📘 노트' 탭) - services/notes.py

  GET /notes        {text, updated}
  PUT /notes        {text} 전체 바꾸기
"""
from __future__ import annotations

from fastapi import APIRouter
from pydantic import BaseModel

from services import notes

router = APIRouter(prefix="/notes", tags=["notes"])


class NotesIn(BaseModel):
    text: str


@router.get("")
async def get_notes():
    return notes.info()


@router.put("")
async def put_notes(body: NotesIn):
    notes.save(body.text)
    return notes.info()
