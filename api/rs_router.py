"""🦀 /rs/… → Rust 서버(127.0.0.1:8200)로 넘겨주기 (services/rust_server.py)

  웹이 /rs/backtest 처럼 부르면 여기서 로그인 확인을 거친 뒤 Rust 서버에 그대로 묻고 답을 돌려줌
  Rust 서버가 꺼져 있으면 503 - 웹은 그때 원래 Python 주소로 다시 부름
"""
from fastapi import APIRouter, HTTPException, Request
from fastapi.responses import Response

router = APIRouter(tags=["rust"])


@router.get("/rs/{path:path}")
async def to_rust(path: str, request: Request):
    from services import rust_server
    from services.worker_client import shared_client
    try:
        r = await shared_client().get(f"{rust_server.BASE}/rs/{path}", params=dict(request.query_params), timeout=15)
    except Exception:
        raise HTTPException(503, "Rust 서버가 꺼져 있어요")
    return Response(content=r.content, status_code=r.status_code,
                    media_type=r.headers.get("content-type", "application/json"))
