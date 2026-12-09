# api/fx_router.py
#
# GET /trading-api/fx        - 원화 표시 켜짐 여부 · 환율 {krw, rate, source, ts}
# PUT /trading-api/fx {krw}  - 원화 표시 켜기 · 끄기 (웹 ₩ 버튼)

from fastapi import APIRouter
from pydantic import BaseModel

from services import fx

router = APIRouter(tags=["fx"])


class FxIn(BaseModel):
    krw: bool | None = None
    krw_balance: bool | None = None
    krw_sltp: bool | None = None


@router.get("/fx")
async def get_fx():
    if fx.rate() is None:
        try:
            await fx.refresh()
        except Exception:
            pass
    return fx.info()


@router.put("/fx")
async def put_fx(body: FxIn):
    if body.krw is not None:
        fx.set_on(body.krw)
    if body.krw_balance is not None:
        fx.set_bal(body.krw_balance)
    if body.krw_sltp is not None:
        fx.set_sltp(body.krw_sltp)
    if (body.krw or body.krw_balance) and fx.rate() is None:
        await fx.refresh()
    return fx.info()
