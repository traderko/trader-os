"""🦀 Python 서버 없이 켠 때(data/rust_nopy.on) - Rust 가 아직 못 하는 웹 · 관리 화면 요청 하나를 예전 코드(FastAPI)로 처리하고 끝남

Rust(rust/server/src/pyhttp.rs)가 `python -m services.http_oneshot <결과 파일>` 으로 띄우고 요청 하나(JSON)를 stdin 으로 줌:
  {"app": "main" | "admin", "method", "path", "query", "headers": [[k, v]...], "body": base64}
서버를 띄우지 않고(lifespan 없음) 앱에 그 요청만 넣어 답을 받아 결과 파일에 JSON 으로 씀: {"status", "headers", "body": base64}
요청은 예전처럼 Rust 가 넘겨준 모양 그대로 (이 PC 127.0.0.1 에서 · 접속 검사는 Rust 정문 · 관리 앱 규칙이 먼저 함)
"""
from __future__ import annotations

import asyncio
import base64
import json
import sys

WAIT_SEC = 100


async def _main(out_path: str) -> int:
    inp = json.loads(sys.stdin.buffer.read().decode("utf-8"))
    import importlib
    import pkgutil
    import httpx
    import db.models as _m
    for x in pkgutil.iter_modules(_m.__path__):          # 모델을 다 불러 둠 (관계 이름을 찾게)
        importlib.import_module(f"db.models.{x.name}")
    if inp.get("app") == "admin":
        from api.admin_app import admin_app as app
    else:
        import main
        app = main.app
    tr = httpx.ASGITransport(app=app, client=("127.0.0.1", 50000))
    url = "http://127.0.0.1" + inp["path"] + (("?" + inp["query"]) if inp.get("query") else "")
    hs = [(k, v) for k, v in inp.get("headers") or [] if k.lower() not in ("host", "content-length", "connection", "transfer-encoding")]
    async with httpx.AsyncClient(transport=tr, timeout=WAIT_SEC) as c:
        r = await c.request(inp["method"], url, headers=hs, content=base64.b64decode(inp.get("body") or ""))
        body = r.content
        me = asyncio.current_task()
        rest = [t for t in asyncio.all_tasks() if t is not me and not t.done()]
        if rest:                                          # 답 뒤에 시작한 일 (알림 등) 이 끝날 때까지
            await asyncio.wait(rest, timeout=WAIT_SEC)
    res = {"status": r.status_code, "headers": [[k, v] for k, v in r.headers.multi_items() if k.lower() not in ("content-length", "transfer-encoding", "connection")],
           "body": base64.b64encode(body).decode()}
    with open(out_path, "w", encoding="utf-8") as f:
        json.dump(res, f)
    return 0


if __name__ == "__main__":
    sys.exit(asyncio.run(_main(sys.argv[1])))
