"""물타기 차단 - 같은 종목 · 같은 방향 포지션이 평가손실 중일 때 직접 한 새 진입을 바로 청산

지난 한 달 거래 분석: 한 묶음에 10번 넘게 들어간 날이 묶음의 절반에서 잔고 30% 넘게 잃었고 (1~9번은 6~21%),
그 진입의 46% 가 이미 지고 있는 포지션에 같은 방향으로 더 넣은 것 (물타기). 한 달 손실 거의 전부가 여기서 나옴.

동작 (계좌별 워커 trade_lock_worker.py 가 1초마다 확인)
  - 새로 생긴 포지션(직접 한 진입 = magic 0, 웹 ⚡ 시장가 포함)마다:
      같은 종목 · 같은 방향으로 먼저 들고 있던 포지션들의 평균가보다 지금 가격이 스프레드보다 더 불리하면 = 물타기
      → 그 새 포지션만 바로 시장가 청산 (먼저 든 포지션은 그대로) + 텔레그램 알림
  - 이익 중일 때 더 들어가는 것(불타기)은 그대로 둠 · 구간매매 주문(magic 71700000~)은 미리 정한 계획이라 빼고 봄
  - 켤 때 · 워커가 시작할 때 이미 있던 포지션은 건드리지 않음
  - 청산 주문 매직 990096 → 거래 기록 청산 이유 '🚫 물타기 차단' · 연속 손절 · 양방향 손절 잠금 셈에서는 뺌

기본: 꺼짐 (켜는 사람만). 설정 settings "no_avg" {enabled}
텔레그램: /물타기 (/noavg) 켜기 · 끄기
"""
from __future__ import annotations

NOAVG_MAGIC = 990096
DEFAULTS = {"enabled": False}


def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("no_avg") or {}
    return {"enabled": bool(raw.get("enabled", DEFAULTS["enabled"]))}


def save_cfg(patch: dict) -> dict:
    from services.settings_service import get_settings, update_settings
    cur = dict(get_settings().get("no_avg") or {})
    cur.update(patch)
    update_settings({"no_avg": cur})
    return cfg()


def _t(p) -> int:
    return int(getattr(p, "time_msc", 0) or int(getattr(p, "time", 0) or 0) * 1000)


def find(pos: list, new: set[int], ticks: dict) -> list[dict]:
    """물타기 진입 찾기 - pos: MT5 포지션 목록 · new: 이번에 처음 본 티켓 · ticks: {종목: (bid, ask)}
    [{ticket, symbol, side, vol, n, avg, cur, behind, pl}]  behind = 평균가보다 불리한 거리 (가격)"""
    out = []
    for p in pos:
        if p.ticket not in new or int(getattr(p, "magic", 0) or 0) != 0:
            continue
        tk = ticks.get(p.symbol)
        if not tk:
            continue
        bid, ask = tk
        old = [q for q in pos if q.symbol == p.symbol and q.type == p.type and q.ticket != p.ticket and _t(q) < _t(p)]
        if not old:
            continue
        vol = sum(q.volume for q in old)
        if vol <= 0:
            continue
        avg = sum(q.price_open * q.volume for q in old) / vol
        buy = p.type == 0
        cur = bid if buy else ask                       # 지금 닫으면 받는 가격
        behind = (avg - cur) if buy else (cur - avg)    # +면 손실 쪽
        if behind > (ask - bid) + 1e-12:                # 스프레드만큼은 진입하자마자 생기니 그보다 더 밀렸을 때만
            out.append({"ticket": p.ticket, "symbol": p.symbol, "side": "BUY" if buy else "SELL", "vol": p.volume,
                        "n": len(old), "avg": avg, "cur": cur, "behind": behind,
                        "pl": sum(float(q.profit) + float(getattr(q, "swap", 0) or 0) for q in old)})
    return out


def text(number: str, h: dict, digits: int = 2, failed: str | None = None) -> tuple[str, str]:
    side = "매수" if h["side"] == "BUY" else "매도"
    title = f"🚫 물타기 차단 · {h['symbol']}"
    if failed:
        body = (f"계좌 {number}: {side} {h['vol']:g}lot 이 물타기라 청산하려 했는데 실패했어요 ({failed}) - MT5 에서 직접 확인하세요")
    else:
        body = (f"계좌 {number}: {side} {h['vol']:g}lot 진입을 바로 청산했어요.\n"
                f"먼저 든 {h['n']}개가 평균가 {h['avg']:.{digits}f} 보다 {h['behind']:.{digits}f} 밀려 있어요 (평가 {h['pl']:+,.2f}$).\n"
                "지고 있을 때 더 넣지 않기 - 이익 중일 때 더 들어가는 건 괜찮아요. (끄기: /물타기 끄기)")
    return title, body


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    w = (arg or "").split()
    if w and w[0] in ("켜기", "켜", "on"):
        save_cfg({"enabled": True})
    elif w and w[0] in ("끄기", "꺼", "off"):
        save_cfg({"enabled": False})
    c = cfg()
    await live._send(client, token, cid,
                     f"🚫 <b>물타기 차단 {'켜짐' if c['enabled'] else '꺼짐'}</b>\n"
                     "같은 종목 · 같은 방향 포지션이 손실 중일 때(평균가보다 스프레드 넘게 밀림) 새로 들어가면 "
                     "그 진입만 바로 청산해요. 먼저 든 포지션은 그대로.\n"
                     "· 이익 중일 때 더 들어가는 것(불타기)은 괜찮아요\n"
                     "· 구간매매 주문은 미리 정한 계획이라 막지 않아요\n"
                     "· 막힐 때마다 스프레드만큼 작은 손실이 생겨요\n\n"
                     "<i>바꾸기: /물타기 켜기 · /물타기 끄기</i>")
