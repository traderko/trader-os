"""🦀 Python 서버 없이 켠 때(data/rust_nopy.on) - Rust 가 아직 못 하는 텔레그램 명령 · 버튼 하나를 처리하고 끝남

Rust(rust/server/src/tg.rs oneshot)가 `python -m services.tg_oneshot` 으로 띄우고 텔레그램 update 하나(JSON)를 stdin 으로 줌.
예전 Python 봇(services/telegram_live.py handle_update)과 같은 코드로 답하고, 뒤에서 시작한 일(시나리오 등)이 끝날 때까지 기다렸다가 끝남.
성공하면 exit 0 · 처리 중 오류면 exit 1 (Rust 가 '처리할 수 없어요' 를 대신 보냄)
"""
from __future__ import annotations

import asyncio
import json
import sys

WAIT_SEC = 110


async def _main() -> int:
    inp = json.loads(sys.stdin.buffer.read().decode("utf-8"))
    u = inp.get("update", inp) if isinstance(inp, dict) and "update" in inp else inp
    pend = inp.get("pending") if isinstance(inp, dict) else None
    import importlib
    import pkgutil
    import httpx
    import db.models as _m
    for x in pkgutil.iter_modules(_m.__path__):          # 모델을 다 불러 둠 (관계 이름을 찾게 - main.py 가 하던 것)
        importlib.import_module(f"db.models.{x.name}")
    from services.telegram_live import TelegramLive, telegram_cfg
    token = telegram_cfg().get("bot_token") or ""
    if not token:
        return 1
    tl = TelegramLive()
    tl.rust_poll = True                      # 봇 메시지는 Rust 가 받음 - 이 프로세스는 받지 않음
    for k, v in (pend or {}).items():         # Python 이 물어 둔 것 (Rust 가 들고 있던 것) - 답을 이어 받음
        tl.pending.quiet_set(str(k), v)
    async with httpx.AsyncClient() as client:
        tl._client = client
        try:
            await tl.handle_update(client, token, u)
        except Exception as e:
            print(f"[tg-oneshot] 처리 오류: {e}", file=sys.stderr)
            return 1
        me = asyncio.current_task()
        rest = [t for t in asyncio.all_tasks() if t is not me and not t.done()]
        if rest:
            await asyncio.wait(rest, timeout=WAIT_SEC)
    return 0


if __name__ == "__main__":
    sys.exit(asyncio.run(_main()))
