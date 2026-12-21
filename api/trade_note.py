# app/api/trade_note.py

from fastapi import APIRouter, Depends, HTTPException
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy import select
from pydantic import BaseModel

from db.session import get_db
from db.models.trade_note import TradeNote
from schemas.trade_note import TradeNoteUpdate

router = APIRouter(prefix="/trade-notes")

@router.put("")
async def upsert_note(data: TradeNoteUpdate, db: AsyncSession = Depends(get_db)):
    result = await db.execute(
        select(TradeNote).where(TradeNote.trade_id == data.trade_id)
    )
    note = result.scalar_one_or_none()

    if note:
        for key, value in data.model_dump(exclude_unset=True).items():
            setattr(note, key, value)
    else:
        note = TradeNote(**data.model_dump())

        db.add(note)

    await db.commit()
    await db.refresh(note)

    return note


# 📋 다른 거래에서 복사 (services/reason_copy.py)
#   GET  /trade-notes/sources?kind=o|c&exclude=12,13&limit=20   근거가 적힌 최근 거래 (kind 없으면 진입 · 청산 둘 다)
#   POST /trade-notes/copy {src_id, dst_ids, kind}               바로 저장 (웹 거래 상세는 화면에만 채우고 [저장] 때 저장)
@router.get("/sources")
async def note_sources(kind: str | None = None, exclude: str = "", limit: int = 20, db: AsyncSession = Depends(get_db)):
    from services import reason_copy
    ex = [int(x) for x in exclude.split(",") if x.strip().isdigit()]
    return await reason_copy.sources(db, kind if kind in ("o", "c") else None, ex, max(1, min(limit, 50)))


class CopyIn(BaseModel):
    src_id: int
    dst_ids: list[int]
    kind: str | None = None


@router.post("/copy")
async def note_copy(data: CopyIn, db: AsyncSession = Depends(get_db)):
    from services import reason_copy
    if not data.dst_ids:
        raise HTTPException(400, "받을 거래가 없어요")
    return await reason_copy.copy(db, data.kind if data.kind in ("o", "c") else None, data.src_id, data.dst_ids)
