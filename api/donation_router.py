"""기부 기록 (웹 '📅 손익' 탭 아래 🤝 기부) - 저장 · 텔레그램 /기부 는 services/donation.py

  GET    /donations            목록 (최근 것부터) + 합계 (이번 달 · 올해 · 전체, 돈 단위마다)
  POST   /donations            {at, amount, cur, memo} 추가
  PUT    /donations/{id}       고치기
  DELETE /donations/{id}       지우기
"""
from __future__ import annotations

from fastapi import APIRouter, HTTPException
from pydantic import BaseModel, Field

from services import donation

router = APIRouter(prefix="/donations", tags=["donations"])


class DonationIn(BaseModel):
    at: str = Field(..., description="한국 시각 YYYY-MM-DDTHH:MM")
    amount: float = Field(..., gt=0)
    cur: str = "KRW"
    memo: str = ""


@router.get("")
async def list_donations():
    rows = donation.rows_sorted()
    return {"rows": rows, "now": donation.now_str(), "total": donation.totals(rows), "count": len(rows)}


@router.post("")
async def add_donation(body: DonationIn):
    try:
        return donation.add(body.at, body.amount, body.cur, body.memo)
    except ValueError as e:
        raise HTTPException(400, str(e))


@router.put("/{did}")
async def edit_donation(did: str, body: DonationIn):
    try:
        r = donation.edit(did, body.at, body.amount, body.cur, body.memo)
    except ValueError as e:
        raise HTTPException(400, str(e))
    if r is None:
        raise HTTPException(404, "그 기록이 없어요")
    return r


@router.delete("/{did}")
async def delete_donation(did: str):
    if not donation.delete(did):
        raise HTTPException(404, "그 기록이 없어요")
    return {"deleted": did}
