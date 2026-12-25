# db/boot.py
#
# 🦀 Python 서버 없이 켤 때 (data/rust_nopy.on) 지킴이가 Rust 서버를 켜기 전에 한 번 돌림.
# main.py lifespan 앞부분과 같은 일만 하고 끝남:
#   1) DB 구조를 최신으로 (db/migrate.py)
#   2) 모델에 있는 표 만들기 (init_db - 이미 있으면 그대로)
#   3) 확인 문구 기본값 (종류별로 처음 한 번만)
# 끝 코드 0 = 성공, 1 = 실패 (지킴이가 예전처럼 Python 서버를 켬)
#
#   python -m db.boot   (배포판에는 tools/ 폴더가 없어서 db/ 안에 둠)

import asyncio
import sys


async def _main() -> int:
    import db.models  # noqa: F401 - 모델을 불러와야 create_all 이 표를 앎 (db/models/__init__.py)
    from db import init_db, migrate
    try:
        await asyncio.to_thread(migrate.run)
    except Exception as e:
        print(f"[boot_db] ⚠️ DB 구조 업데이트(마이그레이션) 실패: {e}")
        return 1
    await init_db.init_db()
    from db.session import AsyncSessionLocal, engine
    from services.phrase_defaults import seed_default_phrases
    async with AsyncSessionLocal() as db:
        added = await seed_default_phrases(db)
    if any(added.values()):
        print(f"[boot_db] 기본 확인 문구 추가: {added}")
    await engine.dispose()
    print("[boot_db] 끝")
    return 0


if __name__ == "__main__":
    sys.exit(asyncio.run(_main()))
