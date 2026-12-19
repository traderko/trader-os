"""🧪 백테스트 결과 (웹 '🔬 분석' 탭 → 🧪 백테스트) - data/backtest/<이름>.json

  결과 파일은 서버 데이터 폴더에만 둠 (저장소 · 공개판에 없음 - Claude 가 계산해서 넣어 줌)
  GET /backtest          [{key, title, n}]   목록
  GET /backtest/{key}    파일 그대로 {title, rule, period, note, sym:{종목 이름:[묶음, 시간봉]}, trades:[…]}
    trades 한 줄: s 종목 · t 진입(KST) · d 방향 · e 첫 진입가 · f 체결 가격들 · a 평단 · k 청산(익절 · 손절 · 5일 정리)
                  x 청산가 · xt 청산 시각 · h 보유(시간) · u 손익(칸) · g 그때 걸린 조건 · o 두 조건에 걸렸나(1/0)
"""
from __future__ import annotations

import json
import os
import re

from fastapi import APIRouter, HTTPException

router = APIRouter(prefix="/backtest", tags=["backtest"])


def _dir() -> str:
    from db.session import DATA_DIR
    return os.path.join(DATA_DIR, "backtest")


@router.get("")
async def list_backtests():
    out = []
    d = _dir()
    if os.path.isdir(d):
        for name in sorted(os.listdir(d)):
            if not name.endswith(".json"):
                continue
            try:
                with open(os.path.join(d, name), encoding="utf-8") as f:
                    j = json.load(f)
                out.append({"key": name[:-5], "title": j.get("title") or name[:-5], "n": len(j.get("trades") or [])})
            except Exception as e:
                print(f"[backtest] {name} 읽기 실패: {e}")
    return out


@router.get("/{key}")
async def get_backtest(key: str):
    if not re.fullmatch(r"[a-z0-9_-]{1,40}", key):
        raise HTTPException(400, "이름이 잘못됐어요")
    p = os.path.join(_dir(), key + ".json")
    if not os.path.exists(p):
        raise HTTPException(404, "그 백테스트 결과가 없어요")
    with open(p, encoding="utf-8") as f:
        return json.load(f)
