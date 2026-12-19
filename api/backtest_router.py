"""🧪 백테스트 결과 (웹 '🔬 분석' 탭 → 🧪 백테스트) - data/backtest/<이름>.json

  결과 파일은 서버 데이터 폴더에만 둠 (저장소 · 공개판에 없음 - Claude 가 계산해서 넣어 줌)
  GET /backtest          [{key, title, n}]   목록
  GET /backtest/{key}/tags                     내가 붙인 태그 {"tags": {거래 id: [태그…]}, "names": [만든 태그 이름…]}
  PUT /backtest/{key}/tags {id, tags:[…]}      그 거래의 내 태그 바꾸기 (거래 id = "종목|진입 시각") - data/backtest/<이름>.tags.json
  GET /backtest/{key}    파일 그대로 {title, rule, period, note, sym:{종목 이름:[묶음, 시간봉]}, trades:[…]}
    trades 한 줄: s 종목 · t 진입(KST) · d 방향 · e 첫 진입가 · f 체결 가격들 · a 평단 · k 청산(익절 · 손절 · 5일 정리)
                  x 청산가 · xt 청산 시각 · h 보유(시간) · u 손익(칸) · g 그때 걸린 조건 · o 두 조건에 걸렸나(1/0)
"""
from __future__ import annotations

import json
import os
import re

from fastapi import APIRouter, HTTPException
from pydantic import BaseModel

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
            if not name.endswith(".json") or name.endswith(".tags.json"):
                continue
            try:
                with open(os.path.join(d, name), encoding="utf-8") as f:
                    j = json.load(f)
                out.append({"key": name[:-5], "title": j.get("title") or name[:-5], "n": len(j.get("trades") or [])})
            except Exception as e:
                print(f"[backtest] {name} 읽기 실패: {e}")
    return out


def _key(key: str) -> str:
    if not re.fullmatch(r"[a-z0-9_-]{1,40}", key):
        raise HTTPException(400, "이름이 잘못됐어요")
    return key


def _tags_path(key: str) -> str:
    return os.path.join(_dir(), _key(key) + ".tags.json")


def _tags_load(key: str) -> dict:
    try:
        with open(_tags_path(key), encoding="utf-8") as f:
            d = json.load(f)
        return {"tags": d.get("tags") or {}, "names": d.get("names") or []}
    except Exception:
        return {"tags": {}, "names": []}


class TagsIn(BaseModel):
    id: str
    tags: list[str]


@router.get("/{key}/tags")
async def get_tags(key: str):
    return _tags_load(key)


@router.put("/{key}/tags")
async def put_tags(key: str, body: TagsIn):
    d = _tags_load(key)
    tags = list(dict.fromkeys(t.strip()[:30] for t in body.tags if t and t.strip()))[:20]
    if tags:
        d["tags"][body.id[:60]] = tags
    else:
        d["tags"].pop(body.id[:60], None)
    for t in tags:                                   # 처음 쓰는 이름은 목록에 (다른 거래에서 고를 수 있게)
        if t not in d["names"]:
            d["names"].append(t)
    os.makedirs(_dir(), exist_ok=True)
    tmp = _tags_path(key) + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(d, f, ensure_ascii=False)
    os.replace(tmp, _tags_path(key))
    return d


@router.get("/{key}")
async def get_backtest(key: str):
    _key(key)
    p = os.path.join(_dir(), key + ".json")
    if not os.path.exists(p):
        raise HTTPException(404, "그 백테스트 결과가 없어요")
    with open(p, encoding="utf-8") as f:
        return json.load(f)
