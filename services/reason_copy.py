# services/reason_copy.py
#
# 다른 거래의 진입 근거 · 청산 이유 복사 (텔레그램 🏷 근거 화면 [📋 다른 거래에서 복사] · 웹 거래 상세 [📋 다른 거래에서 복사])
#   근거 = 태그 (trade_tag_map, 직접 고른 것만 - 차트로 추정한 ❔ 는 뺌) + 글 칸 (trade_notes)
#   kind  o = 진입 (진입 태그 · 진입 근거 글)   c = 청산 (청산 · 손실 태그 · 청산 이유 · 손실 이유 글)   None = 둘 다
#   copy() 는 받는 거래의 그 종류 태그를 보내는 거래 것으로 바꾸고, 글은 보내는 거래에 글이 있을 때만 덮어씀

from sqlalchemy import and_, delete, or_, select

TYPES = {"o": ["entry"], "c": ["exit", "loss"]}
FIELDS = {"o": ["entry_reason"], "c": ["exit_reason", "loss_reason"]}


def _kinds(kind):
    return [kind] if kind in TYPES else ["o", "c"]


async def sources(db, kind: str | None, exclude: list[int], limit: int = 8) -> list[dict]:
    """근거가 적힌 최근 거래 (진입 시각 최신 순) - 같은 근거가 연달아 붙은 거래(분할 진입 등)는 하나만"""
    from db.models.trade import Trade
    from db.models.trade_note import TradeNote
    from db.models.trade_tag import TagType, TradeTag
    from db.models.trade_tag_map import TradeTagMap
    ks = _kinds(kind)
    types = [x for k in ks for x in TYPES[k]]
    fields = [f for k in ks for f in FIELDS[k]]
    tagged = (select(TradeTagMap.trade_id).join(TradeTag, TradeTag.id == TradeTagMap.tag_id)
              .where(TradeTag.type.in_([TagType(x) for x in types]), TradeTagMap.auto.is_(None)))
    noted = select(TradeNote.trade_id).where(or_(*[and_(getattr(TradeNote, f).isnot(None), getattr(TradeNote, f) != "") for f in fields]))
    q = select(Trade).where(or_(Trade.id.in_(tagged), Trade.id.in_(noted)))
    if exclude:
        q = q.where(Trade.id.notin_(exclude))
    trades = (await db.execute(q.order_by(Trade.open_time.desc()).limit(limit * 6))).scalars().all()
    if not trades:
        return []
    ids = [t.id for t in trades]
    maps = (await db.execute(select(TradeTagMap.trade_id, TradeTag.id, TradeTag.name, TradeTag.type)
                             .join(TradeTag, TradeTag.id == TradeTagMap.tag_id)
                             .where(TradeTagMap.trade_id.in_(ids), TradeTagMap.auto.is_(None)))).all()
    notes = {n.trade_id: n for n in (await db.execute(select(TradeNote).where(TradeNote.trade_id.in_(ids)))).scalars().all()}
    out, seen = [], set()
    for t in trades:
        tg = {x: [{"id": m[1], "name": m[2]} for m in maps if m[0] == t.id and m[3].value == x] for x in ("entry", "exit", "loss")}
        n = notes.get(t.id)
        tx = {f: (getattr(n, f, None) or "") if n else "" for f in ("entry_reason", "exit_reason", "loss_reason")}
        sig = (t.symbol, tuple((x, tuple(g["id"] for g in tg[x])) for x in types), tuple(tx[f] for f in fields))
        if sig in seen:
            continue
        seen.add(sig)
        out.append({"id": t.id, "symbol": t.symbol, "position": t.position,
                    "open_time": t.open_time.isoformat() if t.open_time else None,
                    "close_time": t.close_time.isoformat() if t.close_time else None,
                    "tags": tg, **tx})
        if len(out) >= limit:
            break
    return out


async def copy(db, kind: str | None, src_id: int, dst_ids: list[int]) -> dict:
    """src 의 근거를 dst 거래들에 - 그 종류 태그는 src 것으로 바꿈 · 글은 src 에 있을 때만 덮어씀"""
    from db.models.trade_note import TradeNote
    from db.models.trade_tag import TagType, TradeTag
    from db.models.trade_tag_map import TradeTagMap
    dst_ids = [i for i in dict.fromkeys(dst_ids) if i and i != src_id]
    if not dst_ids:
        return {"tags": [], "texts": 0}
    ks = _kinds(kind)
    types = [TagType(x) for k in ks for x in TYPES[k]]
    fields = [f for k in ks for f in FIELDS[k]]
    src_tags = (await db.execute(select(TradeTag.id, TradeTag.name).join(TradeTagMap, TradeTagMap.tag_id == TradeTag.id)
                                 .where(TradeTagMap.trade_id == src_id, TradeTagMap.auto.is_(None), TradeTag.type.in_(types)))).all()
    kind_tags = select(TradeTag.id).where(TradeTag.type.in_(types))
    await db.execute(delete(TradeTagMap).where(TradeTagMap.trade_id.in_(dst_ids), TradeTagMap.tag_id.in_(kind_tags)))
    for i in dst_ids:
        for tid, _ in src_tags:
            db.add(TradeTagMap(trade_id=i, tag_id=tid))
    src = (await db.execute(select(TradeNote).where(TradeNote.trade_id == src_id))).scalar_one_or_none()
    vals = {f: getattr(src, f) for f in fields if src is not None and (getattr(src, f) or "").strip()}
    if vals:
        have = {n.trade_id: n for n in (await db.execute(select(TradeNote).where(TradeNote.trade_id.in_(dst_ids)))).scalars().all()}
        for i in dst_ids:
            n = have.get(i)
            if n is None:
                n = TradeNote(trade_id=i)
                db.add(n)
            for f, v in vals.items():
                setattr(n, f, v)
    await db.commit()
    return {"tags": [name for _, name in src_tags], "texts": len(vals)}
