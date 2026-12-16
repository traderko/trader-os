"""기부 기록 (웹 '📅 손익' 탭 아래 🤝 기부)

며칠 몇 시에 얼마를 기부했는지 적어 두는 곳. 거래 · 잔고 · 손익과는 섞지 않음 (따로 보관).
  data/donations.json  [{id, at: "2026-12-17T01:30" (한국 시각), amount, cur: "KRW" | "USD", memo}]

  GET    /donations            목록 (최근 것부터) + 합계 (이번 달 · 올해 · 전체, 돈 단위마다)
  POST   /donations            {at, amount, cur, memo} 추가
  PUT    /donations/{id}       고치기
  DELETE /donations/{id}       지우기
"""
from __future__ import annotations

import json
import os
import threading
import uuid
from datetime import datetime, timedelta, timezone

from fastapi import APIRouter, HTTPException
from pydantic import BaseModel, Field

router = APIRouter(prefix="/donations", tags=["donations"])

KST = timezone(timedelta(hours=9))
CURS = ("KRW", "USD")
_lock = threading.Lock()


class DonationIn(BaseModel):
    at: str = Field(..., description="한국 시각 YYYY-MM-DDTHH:MM")
    amount: float = Field(..., gt=0)
    cur: str = "KRW"
    memo: str = ""


def _path() -> str:
    from db.session import DATA_DIR
    return os.path.join(DATA_DIR, "donations.json")


def _load() -> list[dict]:
    try:
        with open(_path(), encoding="utf-8") as fp:
            d = json.load(fp)
        return d if isinstance(d, list) else []
    except (OSError, ValueError):
        return []


def _save(rows: list[dict]) -> None:
    p = _path()
    os.makedirs(os.path.dirname(p), exist_ok=True)
    tmp = p + ".tmp"
    with open(tmp, "w", encoding="utf-8") as fp:
        json.dump(rows, fp, ensure_ascii=False, indent=1)
    os.replace(tmp, p)


def _clean(b: DonationIn) -> dict:
    at = (b.at or "").strip()[:16]
    try:
        datetime.strptime(at, "%Y-%m-%dT%H:%M")
    except ValueError:
        raise HTTPException(400, "날짜 · 시각을 확인해 주세요 (예: 2026-12-17 01:30)")
    cur = (b.cur or "KRW").upper()
    if cur not in CURS:
        raise HTTPException(400, "돈 단위는 원(KRW) 또는 달러(USD)")
    amt = round(float(b.amount), 0 if cur == "KRW" else 2)
    if amt <= 0:
        raise HTTPException(400, "금액은 0보다 커야 해요")
    return {"at": at, "amount": amt, "cur": cur, "memo": (b.memo or "").strip()[:200]}


def _sum(rows: list[dict], prefix: str = "") -> dict:
    out: dict[str, float] = {}
    for r in rows:
        if r["at"].startswith(prefix):
            out[r["cur"]] = round(out.get(r["cur"], 0) + r["amount"], 2)
    return out


@router.get("")
async def list_donations():
    rows = sorted(_load(), key=lambda r: r.get("at", ""), reverse=True)
    now = datetime.now(KST)
    return {
        "rows": rows,
        "now": now.strftime("%Y-%m-%dT%H:%M"),
        "total": {
            "month": _sum(rows, now.strftime("%Y-%m")),
            "year": _sum(rows, now.strftime("%Y")),
            "all": _sum(rows),
        },
        "count": len(rows),
    }


@router.post("")
async def add_donation(body: DonationIn):
    row = {"id": uuid.uuid4().hex[:12], **_clean(body)}
    with _lock:
        rows = _load()
        rows.append(row)
        _save(rows)
    return row


@router.put("/{did}")
async def edit_donation(did: str, body: DonationIn):
    c = _clean(body)
    with _lock:
        rows = _load()
        for r in rows:
            if r.get("id") == did:
                r.update(c)
                _save(rows)
                return r
    raise HTTPException(404, "그 기록이 없어요")


@router.delete("/{did}")
async def delete_donation(did: str):
    with _lock:
        rows = _load()
        left = [r for r in rows if r.get("id") != did]
        if len(left) == len(rows):
            raise HTTPException(404, "그 기록이 없어요")
        _save(left)
    return {"deleted": did}
