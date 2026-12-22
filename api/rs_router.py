"""🦀 /rs/… → Rust 서버(127.0.0.1:8200)로 넘겨주기 (services/rust_server.py)

  웹이 /rs/backtest 처럼 부르면 여기서 로그인 확인을 거친 뒤 Rust 서버에 그대로 묻고 답을 돌려줌
  GET · PUT (PUT 은 보낸 내용도 그대로 - 4단계 근거 이름 바꾸기부터)
  Rust 서버가 꺼져 있으면 503 "Rust 서버가 꺼져 있어요" - 웹은 그때만 원래 Python 주소로 다시 부름
"""
from fastapi import APIRouter, HTTPException, Request
from fastapi.responses import Response

router = APIRouter(tags=["rust"])


@router.api_route("/rs/{path:path}", methods=["GET", "PUT"])
async def to_rust(path: str, request: Request):
    from services import rust_server
    from services.worker_client import shared_client
    body = await request.body() if request.method == "PUT" else None
    try:
        r = await shared_client().request(request.method, f"{rust_server.BASE}/rs/{path}", params=dict(request.query_params),
                                          content=body, headers={"Content-Type": "application/json"} if body is not None else None,
                                          timeout=15)
    except Exception:
        raise HTTPException(503, "Rust 서버가 꺼져 있어요")
    return Response(content=r.content, status_code=r.status_code,
                    media_type=r.headers.get("content-type", "application/json"))
