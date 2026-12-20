# api/journal_router.py
#
# 매매일지 자동 차트 (웹 '일지' 탭) - 그리기는 services/journal.py
#   GET /journal?day=2026-12-10&account_number=…   그날(한국 07:00 기준) 거래 묶음 목록 (그림 없이 - 빠름)
#   GET /journal/png/{key}?redraw=1&money=1         묶음 그림 PNG (money=1: 금액 그림 - 웹 일지 '💵 금액 보기' · 없으면 R 그림, 카페 글은 언제나 R) - 아직 없으면 그리기 시작하고 {"pending": true} (202)
#                                                   redraw=1: 저장된 그림을 지우고 다시 그림 (웹 '다시 그리기')
#                                                   웹이 몇 초 뒤 다시 물어봄 (nginx 60초 제한에 안 걸리게)
#   GET /journal/chart/{key}?tf=5m                  조작 가능한 차트(웹 Lightweight Charts)용 봉 · 거래 · 가격선 (1m · 5m · 1h)
#   GET /journal/post?start=2026-12-07&end=2026-12-11[&accounts=1,2]   카페 글 틀 (accounts = 여러 계좌를 한 글로, 시간 순) (services/cafe_post.py) - 제목 · 날짜별 사진 자리 · 일일 결과(승패 · R)
#   GET /journal/note/{key}                         사진 밑 설명 - 아직이면 그리기 시작하고 {"pending": true} (202)
#   GET /journal/post/analysis?start=…&end=…        <AI 분석> - 묶음 규칙 점검을 모아서 (그림을 다 그린 뒤)
#   GET /journal/rank?days=30&account_number=…&n=10&money=0   🏆 잘한 · 잘못한 묶음 (R 순 · money=1 이면 금액 순)
#   그린 그림은 data/journal/ 에 저장 - 다음부터 바로

from datetime import date

from fastapi import APIRouter, Depends, HTTPException
from fastapi.responses import FileResponse, JSONResponse
from sqlalchemy.ext.asyncio import AsyncSession

from db.session import get_db
from services import cafe_post, journal
from services.account import get_account_or_default

router = APIRouter(prefix="/journal", tags=["journal"])


@router.get("/rank")
async def rank(days: int = 30, account_number: int | None = None, n: int = 10, money: bool = False, db: AsyncSession = Depends(get_db)):
    from datetime import timedelta
    acc = await get_account_or_default(db, account_number) if account_number else None
    to = journal.trading_day()
    days = max(1, min(journal.RANK_MAX_DAYS, days))
    return await journal.ranked(to - timedelta(days=days - 1), to, acc.id if acc else None, max(1, min(30, n)), money)


@router.get("")
async def day_list(day: str | None = None, account_number: int | None = None, money: bool = False, db: AsyncSession = Depends(get_db)):
    try:
        d = date.fromisoformat(day) if day else journal.trading_day()
    except ValueError:
        raise HTTPException(400, "날짜는 2026-12-10 처럼")
    acc = await get_account_or_default(db, account_number) if account_number else None
    return {"day": d.isoformat(), "today": journal.trading_day().isoformat(),
            "sessions": await journal.list_day(d, acc.id if acc else None, money)}


@router.get("/png/{key}")
async def png(key: str, redraw: bool = False, money: bool = False):
    st = journal.png_status(key, redraw, money)
    if st.get("error"):
        raise HTTPException(404, st["error"])
    if st.get("pending"):
        return JSONResponse({"pending": True}, status_code=202)
    return FileResponse(st["path"], media_type="image/png", headers={"Cache-Control": "private, max-age=86400"})


@router.get("/chart/{key}")
async def chart(key: str, tf: str = "5m", money: bool = False):
    try:
        return await journal.chart_data(key, tf, money)
    except ValueError as e:
        raise HTTPException(404, str(e))
    except Exception as e:                       # 그 밖의 실패도 500 대신 읽을 수 있는 말로
        raise HTTPException(503, f"차트를 못 만들었어요: {e}")


def _range(start: str, end: str) -> tuple[date, date]:
    try:
        return date.fromisoformat(start), date.fromisoformat(end)
    except ValueError:
        raise HTTPException(400, "날짜는 2026-12-07 처럼")


async def _aids(db, account_number, accounts):
    """account_number 하나 또는 accounts=1234,5678 (여러 계좌를 한 글로 - 시간 순)"""
    if accounts:
        nums = [int(x) for x in accounts.split(",") if x.strip().isdigit()]
        if nums:
            return [(await get_account_or_default(db, n)).id for n in nums]
    acc = await get_account_or_default(db, account_number) if account_number else None
    return acc.id if acc else None


@router.get("/post")
async def post(start: str, end: str, account_number: int | None = None, accounts: str | None = None, db: AsyncSession = Depends(get_db)):
    a, b = _range(start, end)
    aid = await _aids(db, account_number, accounts)
    try:
        return await cafe_post.post(a, b, aid)
    except ValueError as e:
        raise HTTPException(400, str(e))


@router.get("/post/analysis")
async def post_analysis(start: str, end: str, account_number: int | None = None, accounts: str | None = None, db: AsyncSession = Depends(get_db)):
    a, b = _range(start, end)
    aid = await _aids(db, account_number, accounts)
    try:
        return await cafe_post.analysis(a, b, aid)
    except ValueError as e:
        raise HTTPException(400, str(e))


@router.get("/note/{key}")
async def note(key: str):
    st = cafe_post.note(key)
    if st.get("error"):
        raise HTTPException(404, st["error"])
    if st.get("pending"):
        return JSONResponse({"pending": True}, status_code=202)
    return st
