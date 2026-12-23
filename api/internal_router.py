"""🔒 이 PC 안에서만 쓰는 주소 - 🦀 Rust 서버가 Python 서버에게 부탁할 때 (5단계부터)

  POST /internal/notify {"kind", "text"}  텔레그램 알림 보내기 - 중요도(/중요도) · 알림방(/알림방) 규칙은 Python 이 그대로
    지금은 kind="retrace" (↩️ 1시간봉 되돌림 - rust/server/src/retrace.rs) 만 받음

  이 PC 에서 직접 온 요청만 (리버스 프록시 · 밖에서 온 건 로그인했어도 403)
"""
import asyncio

from fastapi import APIRouter, HTTPException, Request
from pydantic import BaseModel

router = APIRouter(tags=["internal"])

KINDS = {"retrace"}


class NotifyIn(BaseModel):
    kind: str
    text: str


@router.post("/internal/notify")
async def notify(body: NotifyIn, request: Request):
    from services import access_service
    if not access_service.is_local(request.scope):
        raise HTTPException(403, "이 PC 안에서만 쓸 수 있어요")
    if body.kind not in KINDS:
        raise HTTPException(422, f"모르는 알림: {body.kind}")
    if not body.text.strip() or len(body.text) > 4000:
        raise HTTPException(422, "알림 글이 비었거나 너무 길어요")
    if body.kind == "retrace":
        from services import retrace
        await asyncio.to_thread(retrace._tg, body.text)
    return {"ok": True}
