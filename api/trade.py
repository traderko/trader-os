from datetime import datetime, timedelta, timezone
import json
from typing import List
from zoneinfo import ZoneInfo
from fastapi import APIRouter, Depends, HTTPException
from db.models.account import Account
from db.models.broker import Broker
from db.models.trade import Trade
from db.models.trade_tag_map import TradeTagMap
from db.session import get_db
from services import fx
from services.account import get_account_or_default
from services.fcm_service import FCMService, get_fcm_service
from mt5.mt5Client import Mt5Client
from schemas.trade import TradeCreate
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.orm import selectinload
from sqlalchemy import func, select
from db.upsert import upsert_insert as insert
from services.worker_client import worker_get
from util.parser import parse_dt

router = APIRouter(prefix="/trades")

LOCK_CLOSE_MAGIC = 990099
LOSS_LIMIT_MAGIC = 990098   # services/loss_limit.py - 일일 손실 한도 청산
NOSL_MAGIC = 990097         # services/nosl_guard.py - 손절 없는 포지션 자동청산
NOAVG_MAGIC = 990096        # services/no_avg.py - 물타기 차단
BATCH_SIZE = 1000  # 11 columns * 1000 = 11000 params, 여유있게 안전

def _iso(dt):
    return dt.isoformat() if dt else None


def _trade_json(t: Trade) -> dict:
    """거래 하나를 JSON으로.
    ORM 객체를 그대로 돌려주면 계좌의 암호화된 비밀번호까지 나가고, 태그도 이름 없이
    연결 정보(tag_id)만 나가서 직접 만든다. 앱(Trade.fromJson)이 읽는 필드 이름은 그대로 유지."""
    acc = t.account
    return {
        "id": t.id, "ticket": t.ticket, "symbol": t.symbol, "position": t.position, "magic": t.magic, "group_id": t.group_id,
        "sl": getattr(t, "sl", None), "tp": getattr(t, "tp", None), "close_reason": getattr(t, "close_reason", None),
        "balance_before": getattr(t, "balance_before", None), "loss_aversion": getattr(t, "loss_aversion", None),
        "volume": t.volume, "price_open": t.price_open, "price_close": t.price_close,
        "profit": t.profit, "commission": t.commission,
        "open_time": _iso(t.open_time), "close_time": _iso(t.close_time),
        "account_id": t.account_id,
        "account": None if acc is None else {
            "id": acc.id, "account_number": acc.account_number, "broker_id": acc.broker_id,
            "broker": None if acc.broker is None else {"id": acc.broker.id, "name": acc.broker.name, "server": acc.broker.server},
        },
        "note": None if t.note is None else {
            "time_frame": t.note.time_frame, "entry_reason": t.note.entry_reason,
            "exit_reason": t.note.exit_reason, "loss_reason": t.note.loss_reason, "memo": t.note.memo,
        },
        "images": [{"id": i.id, "file_path": i.file_path} for i in (t.images or [])],
        "tags": [{"id": m.tag.id, "name": m.tag.name, "type": getattr(m.tag.type, "value", m.tag.type),
                  **({"auto": True} if getattr(m, "auto", None) else {})}
                 for m in (t.tags or []) if m.tag is not None],
    }


# 같은 체결이 두 번 들어오는 경우(tradeLock EA와 예전 api EA를 같이 붙였을 때, EA 재전송 등)를
# 한 번만 처리하기 위한 최근 체결 목록. 두 번 처리하면 수수료가 두 번 더해지고 알림도 두 번 간다.
_recent_deals: dict[tuple, float] = {}
_RECENT_DEAL_SEC = 3600


def _already_seen(data: TradeCreate) -> bool:
    import time as _t
    now = _t.time()
    for k, ts in list(_recent_deals.items()):
        if now - ts > _RECENT_DEAL_SEC:
            del _recent_deals[k]
    # deal 번호가 없으면(예전 api EA) 체결 내용으로 구분
    key = ("deal", data.account_number, data.deal) if data.deal else \
          ("raw", data.account_number, data.ticket, data.entry_type, data.time, round(data.price, 5), round(data.volume, 2))
    raw_key = ("raw", data.account_number, data.ticket, data.entry_type, data.time, round(data.price, 5), round(data.volume, 2))
    return key in _recent_deals or raw_key in _recent_deals


def _mark_seen(data: TradeCreate) -> None:
    """처리에 성공한 뒤에만 기록 - 실패한 요청은 EA가 다시 보내면 다시 처리되게"""
    import time as _t
    now = _t.time()
    raw_key = ("raw", data.account_number, data.ticket, data.entry_type, data.time, round(data.price, 5), round(data.volume, 2))
    _recent_deals[raw_key] = now
    if data.deal:
        _recent_deals[("deal", data.account_number, data.deal)] = now


@router.post("")
async def create_trade(
    data: TradeCreate, 
    db: AsyncSession = Depends(get_db),
    fcm: FCMService = Depends(get_fcm_service)
):
    if _already_seen(data):
        return {"ok": True, "duplicate": True}

    broker_result = await db.execute(
        select(Broker).where(Broker.server == data.broker_server)
    )

    broker = broker_result.scalar_one_or_none()

    if broker is None:
        raise ValueError(f"broker not found. server = {data.broker_server}")

    account_result = await db.execute(
        select(Account).where(
            Account.account_number == str(data.account_number) and
            Account.broker_id == broker.id
        )
    )

    account = account_result.scalar_one_or_none()

    if account is None:
        raise ValueError(f"account not found. account_number = {data.account_number}, broker_id = {broker.id}")

    trade_result = await db.execute(
        select(Trade)
        .where(Trade.ticket == data.ticket)
    )
    trade = trade_result.scalar_one_or_none()

    broker_time = datetime.fromtimestamp(data.time, tz=timezone.utc)
    offset = Mt5Client._get_broker_offset(broker_time)
    utc_time = broker_time - timedelta(hours=offset)
    kst_time = utc_time.astimezone(ZoneInfo(Mt5Client.KOREA_TIMEZONE_STR))

    if data.entry_type == "OPEN":
        if trade is None:
            trade = Trade(
                ticket = data.ticket,
                symbol = data.symbol,
                position = data.position,
                volume = data.volume,
                price_open = data.price,
                open_time = kst_time,
                commission = data.commission,
                account_id = account.id,
                magic = data.magic or None,
            )
            db.add(trade)
        elif data.magic and not trade.magic:
            trade.magic = data.magic

    elif data.entry_type == "CLOSE":
        if trade:
            trade.price_close = data.price
            trade.profit = data.profit
            trade.close_time = kst_time
            trade.commission += data.commission 
        else:
            trade = Trade(
                ticket = data.ticket,
                symbol = data.symbol,
                position = data.position,
                volume = data.volume,
                profit = data.profit,
                price_close = data.price,
                close_time = kst_time,
                commission = data.commission,
                account_id = account.id
            )
            db.add(trade)

    await db.commit()
    _mark_seen(data)
    return await _after(db, account, trade, data, kst_time, fcm)


def _kst_of(data: TradeCreate) -> datetime:
    broker_time = datetime.fromtimestamp(data.time, tz=timezone.utc)
    offset = Mt5Client._get_broker_offset(broker_time)
    utc_time = broker_time - timedelta(hours=offset)
    return utc_time.astimezone(ZoneInfo(Mt5Client.KOREA_TIMEZONE_STR))


async def _after(db: AsyncSession, account, trade, data: TradeCreate, kst_time: datetime, fcm: FCMService,
                 done: list | None = None) -> dict:
    """기록한 뒤에 하는 일 (손실 직후 재진입 · 강제청산 사유 · 알림 · 지침 · 근거 추정 · 추가 리밋 · 청산 정보)
    Python 이 받았을 때도, 🦀 Rust 가 받아 저장했을 때도 (POST /internal/trade-after)
    done: Rust 가 이미 한 일 - "close_info" (청산 정보 · 청산 직전 잔고 - rust/server/src/tshadow.rs) · "notify" (체결 알림 - src/tn.rs) · "reentry" (손실 직후 재진입 알림) · "forced" (잠금 강제청산 알림) · "guide" (진입 때 트레이딩 지침) · "guess" (진입 근거 추정) · "addon" (첫 진입 추가 리밋)"""
    done = done or []
    if data.entry_type == "OPEN" and "reentry" not in done:        # 🦀 "reentry" = Rust 가 이미 봄 (tshadow.rs)
        # 비슷한 가격 반복 진입(뇌동매매 경고)은 지침 'same_price' 로 옮김 (services/guidelines.py)
        #   - 예전: 체결마다 바로 보내서 0.5랏씩 나눠 들어가면 체결마다 옴 → 나눠 진입은 한 번으로 묶고, 반복 방지 시간 적용

        last_closed_result = await db.execute(
            select(Trade)
            .where(
                Trade.account_id == account.id,
                Trade.symbol == data.symbol,
                Trade.close_time != None
            )
            .order_by(Trade.close_time.desc())
            .limit(1)
        )

        last_closed = last_closed_result.scalar_one_or_none()

        from services import guidelines
        if (
            not guidelines.rule("revenge") and      # 지침 '손절 직후 재진입'이 켜져 있으면 그쪽에서 자세히 알림
            last_closed and
            last_closed.profit < 0 and
            (kst_time - last_closed.close_time).total_seconds() < 180
        ):
            fcm.send(
                "감정매매 주의",
                f"{data.symbol} 손실 직후 빠른 재진입 감지",
                json.dumps({
                    "type": "loss_reentry"
                })
            )

    # 잠금 중에 진입해서 tradeLock EA가 강제청산한 체결 (EA가 청산 주문에 붙이는 매직넘버로 구분)
    forced = data.entry_type == "CLOSE" and getattr(data, "magic", 0) == LOCK_CLOSE_MAGIC
    lock_why = ""
    if forced and "forced" not in done:
        try:
            from services import trade_lock_service as lock_svc
            st = await lock_svc.get_lock_state(db, account.id)
            r = st.get("reason") or ""
            if r.startswith("session_window"):
                lock_why = "·".join((st.get("session") or {}).get("names") or []) + " 집중 구간"
            else:
                lock_why = {"restricted_window": "정기 재확인", "consec_loss": "연속 손절", "manual": "수동 잠금"}.get(
                    next((k for k in ("restricted_window", "consec_loss", "manual") if r.startswith(k)), ""), r)
        except Exception:
            pass


    # 트레이딩 지침 (복수매매·과매매·비중 급증·아시아장·첫 진입) - 뒤에서 확인 (services/guidelines.py)
    if data.entry_type == "OPEN":
        import asyncio
        from services import guidelines
        if "guide" not in done:               # 🦀 "guide" = Rust 가 지침을 봄 (rust/server/src/gd.rs on_open)
            gt = asyncio.create_task(guidelines.on_open(account.id, account.account_number, data.symbol, data.position,
                                                        data.volume, kst_time))
            _bg.add(gt)
            gt.add_done_callback(_bg.discard)
        try:                                  # 진입 근거 추정 - 차트를 보고 근거 태그를 '추정'으로 붙여 둠 (services/tag_guess.py · 🦀 "guess" = Rust 가 함)
            from services import tag_guess
            if "guess" not in done:
                tag_guess.on_open(account.id, trade.id, data.symbol, data.position, data.price, getattr(data, "magic", 0))
        except Exception as e:
            print(f"[tag_guess] {e}")
        if not forced and "addon" not in done:   # 첫 진입 추가 리밋 (services/addon.py · 🦀 "addon" = Rust 가 함) - 나눠 들어가는 게 끝나길 기다렸다가 확인
            try:
                from services import addon
                addon.on_open(account.id, account.account_number, data.symbol, data.position, getattr(data, "magic", 0))
            except Exception as e:
                print(f"[addon] {e}")
    elif data.entry_type == "CLOSE":
        try:
            from services import addon
            if "addon_close" not in done:         # 🦀 "addon_close" = Rust 가 3초 뒤 정리함 (rust/server/src/tshadow.rs)
                addon.on_close(account.id)        # 첫 진입을 다 청산했으면 걸어 둔 리밋 정리
        except Exception as e:
            print(f"[addon] {e}")
        # 청산 직전 SL/TP·청산 이유를 거래 기록에 (워커가 기억해 둔 값) - 청산 알림이 이걸 기다렸다가 씀
        #   🦀 Rust 가 받아 저장했으면 Rust 가 먼저 해 두고 부름 (done 에 "close_info")
        if "close_info" not in done:
            import asyncio
            ct = asyncio.create_task(_save_close_info(account.id, trade.id, data.ticket, getattr(data, "magic", 0), kst_time))
            _close_tasks[trade.id] = ct
            _bg.add(ct)
            ct.add_done_callback(_bg.discard)

    payload = {
        'trade_id': trade.id
    }

    if forced and "forced" in done:
        pass   # 🦀 Rust 가 강제청산 알림을 모아 보냄 (rust/server/src/tn.rs forced_add)
    elif forced:
        # 청산 체결의 방향은 반대(BUY 포지션을 닫으면 SELL 체결)라서 진입 방향은 기록된 거래에서 가져옴
        side = trade.position if trade.position and trade.price_open is not None else ("BUY" if data.position == "SELL" else "SELL")
        net = (data.profit or 0) + (data.commission or 0)
        # 잠금 중 여러 번 들어가면 강제청산도 여러 번 → 알림은 잠깐 모아서 한 번 (긴급 다시 알림도 한 개만)
        _forced_add(account.id, fcm, {"symbol": data.symbol, "side": side, "volume": float(data.volume or 0),
                                      "net": net, "why": lock_why}, payload)
    elif data.entry_type == "CLOSE" and getattr(data, "magic", 0) == LOSS_LIMIT_MAGIC:
        pass   # 일일 손실 한도로 한꺼번에 청산한 것 - 워커가 요약 알림을 따로 보냄
    elif "notify" in done:
        pass   # 🦀 Rust 가 체결 알림을 보냄 (rust/server/src/tn.rs) - 근거방 · 체결 차트는 Rust 가 /internal/reason-chart 로 부름
    else:
        # 알림 문구에 워커 조회(같은 종목 포지션)가 들어가서, EA 응답을 늦추지 않게 뒤에서 보냄
        import asyncio
        task = asyncio.create_task(_notify_trade(account.id, account.account_number, trade.id, data, kst_time, fcm, payload))
        _bg.add(task)
        task.add_done_callback(_bg.discard)

    return {"ok": True}


_bg: set = set()
_close_tasks: dict = {}

# 잠금 중 진입 → 강제청산 알림 모으기: 첫 건 뒤 FORCED_WAIT 초 동안 (계속 오면 최대 FORCED_MAX 초) 모아 한 번에
FORCED_WAIT, FORCED_MAX = 15, 60
_forced: dict = {}                  # 계좌 id → {"items": [...], "first": 시각, "last": 시각, "task": 작업}


def _forced_add(aid: int, fcm: FCMService, item: dict, payload: dict) -> None:
    import asyncio
    import time
    now = time.time()
    b = _forced.get(aid)
    if b is None:
        b = _forced[aid] = {"items": [], "first": now, "last": now, "payload": payload}
        t = asyncio.create_task(_forced_flush(aid, fcm))
        _bg.add(t)
        t.add_done_callback(_bg.discard)
    b["items"].append(item)
    b["last"] = now


async def _forced_flush(aid: int, fcm: FCMService) -> None:
    import asyncio
    import time
    while True:
        await asyncio.sleep(1)
        b = _forced.get(aid)
        if b is None:
            return
        now = time.time()
        if now - b["last"] >= FORCED_WAIT or now - b["first"] >= FORCED_MAX:
            break
    b = _forced.pop(aid)
    items = b["items"]
    n = len(items)
    total = sum(x["net"] for x in items)
    groups: dict = {}
    for x in items:
        g = groups.setdefault((x["symbol"], x["side"]), [0, 0.0, 0.0])
        g[0] += 1
        g[1] += x["volume"]
        g[2] += x["net"]
    lines = [f"{sym} {side} {vol:g}lot" + (f" ({cnt}건)" if cnt > 1 else "") + f" · 손익 {net:+,.2f}{fx.suffix(net)}"
             for (sym, side), (cnt, vol, net) in groups.items()]
    whys = []
    for x in items:
        if x["why"] and x["why"] not in whys:
            whys.append(x["why"])
    title = "🔒 잠금 중 진입 → 강제청산" + (f" {n}건" if n > 1 else "")
    body = ("\n".join(lines) + (f"\n합계 손익 {total:+,.2f}{fx.suffix(total)}" if len(groups) > 1 else "")
            + (f"\n잠금 사유: {' · '.join(whys)}" if whys else "")
            + "\n거래 잠금 상태에서 들어간 포지션이라 tradeLock EA가 바로 청산했습니다."
            + ("\n잠금 중에는 진입할 때마다 바로 청산돼요. 잠금이 풀린 뒤 들어가세요." if n > 1 else ""))
    sym0 = items[0]["symbol"]
    fcm.send(title, body, json.dumps({"type": "trade_lock_forced_close", "symbol": sym0, "count": n, **b["payload"]}))             # 거래 id → 청산 정보 저장 중인 작업 (알림이 기다림)

# 청산 이유 → 알림·웹에 쓰는 말
CLOSE_REASON_KR = {"sl": "🛑 SL에 걸림", "tp": "🎯 TP에 걸림", "manual": "✋ 직접 청산", "auto": "🤖 자동 청산",
                   "stopout": "💥 증거금 강제청산", "lock": "🔒 잠금 강제청산", "loss_limit": "🧯 일일 손실 한도 청산",
                   "nosl": "🧯 손절 없음 자동청산", "noavg": "🚫 물타기 차단"}


async def _save_close_info(account_id: int, trade_id: int, ticket: int, magic: int, close_at: datetime | None = None) -> None:
    """워커에게 이 포지션의 마지막 SL/TP 와 청산 이유를 물어서 거래 기록에 남김 (청산 알림이 이걸 기다림),
    그다음 청산 직전 잔고를 물어서 따로 저장 (거래가 많은 계좌는 오래 걸려서 알림은 기다리지 않음)"""
    import asyncio
    from db.session import AsyncSessionLocal
    from services.worker_client import worker_get
    info = {}
    try:
        info = await asyncio.wait_for(worker_get(account_id, "/close-info", {"position": ticket}), 6)
    except Exception as e:
        print(f"[trade] #{ticket} 청산 정보 못 받음: {getattr(e, 'detail', e)}")
    reason = info.get("reason")
    if magic == LOCK_CLOSE_MAGIC:
        reason = "lock"
    elif magic == LOSS_LIMIT_MAGIC:
        reason = "loss_limit"
    elif magic == NOSL_MAGIC:
        reason = "nosl"
    elif magic == NOAVG_MAGIC:
        reason = "noavg"
    try:
        async with AsyncSessionLocal() as db:
            t = await db.get(Trade, trade_id)
            if t is not None:
                if info.get("sl"):
                    t.sl = info["sl"]
                if info.get("tp"):
                    t.tp = info["tp"]
                if reason:
                    t.close_reason = reason
                await db.commit()
    except Exception as e:
        print(f"[trade] #{ticket} 청산 정보 저장 실패: {e}")
    finally:
        _close_tasks.pop(trade_id, None)
    if close_at is None:
        return
    try:                                     # 청산 1초 전까지의 잔고 (같은 순간 나눠 청산된 것도 모두 빼고, 스왑 포함)
        r = await asyncio.wait_for(worker_get(account_id, "/balance-at", {
            "before_time": (close_at - timedelta(seconds=1)).isoformat()}, timeout=120), 125)
        bal = float(r["balance"]) if r and r.get("balance") and r["balance"] > 0 else None
        if bal:
            async with AsyncSessionLocal() as db:
                t = await db.get(Trade, trade_id)
                if t is not None:
                    t.balance_before = round(bal, 2)
                    await db.commit()
    except Exception as e:
        print(f"[trade] #{ticket} 청산 직전 잔고 못 받음: {getattr(e, 'detail', None) or e or type(e).__name__}")


def _close_line(t) -> str:
    """청산 알림 한 줄: 🎯 TP에 걸림 · SL 27,950.00 · TP 27,800.00"""
    if t is None:
        return ""
    parts = []
    if t.close_reason:
        parts.append(CLOSE_REASON_KR.get(t.close_reason, t.close_reason))
    if t.sl or t.tp:
        parts.append(f"SL {_price(t.sl) if t.sl else '없음'} · TP {_price(t.tp) if t.tp else '없음'}")
    return " · ".join(parts)


_batches: dict[tuple, dict] = {}    # (계좌, 종목, 진입/청산, 방향) → 묶는 중인 체결들
# 최근 체결 알림 기록 - /묶기 (/batch) 로 '왜 안 묶였나' 확인용: (서버 도착 시각, 체결 시각(KST), 종목, 진입/청산, 몇 건으로 보냈나)
_arrivals: list[dict] = []


_req_log: list[tuple] = []      # POST /trades 처리 (시작, 끝, 상태) - main.py 미들웨어가 적음
_lag_log: list[tuple] = []      # 서버(이벤트 루프)가 멈췄던 때 (시각, 몇 초) - main.py 감시 작업이 적음


def batch_log() -> list[dict]:
    return list(_arrivals)


def note_request(start: float, end: float, status: int) -> None:
    _req_log.append((start, end, status))
    del _req_log[:-80]


def note_lag(at: float, sec: float) -> None:
    _lag_log.append((at, sec))
    del _lag_log[:-80]


_stall_samples: list[tuple] = []   # 서버가 멈춘 동안 무엇을 하고 있었나 (시각, [파일:줄 함수 …]) - main.py 감시 스레드


def note_stall(at: float, frames: list[str]) -> None:
    _stall_samples.append((at, frames))
    del _stall_samples[:-60]


async def _notify_trade(account_id: int, account_number: str, trade_id: int, data: TradeCreate,
                        kst_time: datetime, fcm: FCMService, payload: dict) -> None:
    """체결 알림. 같은 종목·방향으로 몇 초 안에 나눠 체결되면 하나로 묶고(trade_batch_sec),
    아래에 랏 배수 시뮬레이션('N배였다면')을 붙인다(trade_sim, trade_sim_mult). 설정: 관리 화면 텔레그램 탭"""
    import asyncio
    import time as _t
    from db.session import AsyncSessionLocal
    from services.settings_service import telegram_cfg
    cfg = telegram_cfg()
    items = [(trade_id, data, kst_time)]
    wait = cfg.get("trade_batch_sec", 0)
    rec = {"arrive": _t.time(), "deal": kst_time.timestamp() if kst_time else None, "symbol": data.symbol,
           "kind": data.entry_type, "side": data.position, "vol": data.volume, "sent": None}
    _arrivals.append(rec)
    del _arrivals[:-40]
    if wait > 0:
        key = (account_id, data.symbol, data.entry_type, data.position)
        b = _batches.get(key)
        if b is not None:                 # 이미 모으는 중 - 거기에 넣고 끝 (먼저 온 쪽이 보냄)
            b["items"].append((trade_id, data, kst_time))
            b["last"] = _t.time()
            return
        _batches[key] = b = {"items": items, "last": _t.time()}
        start = _t.time()
        while _t.time() - b["last"] < wait and _t.time() - start < wait * 3:
            await asyncio.sleep(0.3)
        items = _batches.pop(key)["items"]
    rec["sent"] = len(items)                  # 이 알림이 몇 건을 묶었나 (나머지는 이 알림에 들어감)
    if data.entry_type == "CLOSE":            # 청산 직전 SL/TP·청산 이유가 저장될 때까지 (길어야 몇 초)
        for tid, _, _ in items:
            t = _close_tasks.get(tid)
            if t is not None:
                try:
                    await asyncio.wait_for(asyncio.shield(t), 7)
                except Exception:
                    pass
    try:
        async with AsyncSessionLocal() as db:
            if len(items) == 1:
                trade = await db.get(Trade, trade_id)
                title, body, buttons = await _trade_message(db, account_id, account_number, trade, data, kst_time)
                if getattr(trade, "close_reason", None) == "stopout":
                    payload = {**payload, "type": "trade_stopout"}      # 알림 중요도 - 증거금 부족 강제청산
            else:
                title, body, buttons = await _group_message(db, account_id, account_number, items)
            if cfg.get("trade_sim", True) and cfg.get("trade_sim_mult"):
                sim = await _mult_lines(db, account_id, items, cfg["trade_sim_mult"])
                if sim:
                    body += "\n\n" + "\n".join(sim)
                    # 한 번에 끌 수 있게 - 다시 켜기: /sim 켜기 (services/telegram_live.py)
                    buttons = (buttons or []) + [[{"text": "🙈 배수 시뮬레이션 끄기", "callback_data": "simoff"}]]
    except Exception as e:
        print(f"[trade] 알림 문구 만들기 실패: {e}")
        title, body, buttons = f"[{data.entry_type}] {data.symbol}", f"{data.position} {data.volume:g}lot 📍{data.price}", None
    notes: list[str] = []                     # 📝 근거방에 같이 보낼 자동 판단 (services/reason_room.py)
    if data.entry_type == "OPEN":             # 그날 흐름과 반대로 들어가면 맨 위에 ⚠️ (services/countertrend.py)
        try:
            from services import countertrend
            from services.grid import kind_of
            if kind_of(data.magic) is None:   # 구간매매 주문은 계획된 것이라 빼고
                vol = sum(d.volume for _, d, _ in items)
                avg = sum(d.price * d.volume for _, d, _ in items) / vol if vol else data.price
                w = await asyncio.wait_for(countertrend.check(account_id, data.symbol, data.position, avg, kst_time), 5)
                if w:
                    title, body = "⚠️ " + title, w + "\n\n" + body
                    notes.append(w)
        except Exception as e:
            print(f"[trade] 역방향 판단 실패: {e}")
        try:                                  # 진입 위치 - 매물대의 어디인지 · 매물대 너머 손절이면 ATR 몇 배 (services/zones.py)
            from services import zones
            from services.grid import kind_of
            if kind_of(data.magic) is None:
                vol = sum(d.volume for _, d, _ in items)
                avg = sum(d.price * d.volume for _, d, _ in items) / vol if vol else data.price
                sym_pos = await _symbol_positions(account_id, data.symbol)
                cs = next((p.get("contract_size") for p in sym_pos if p.get("contract_size")), None)
                try:                          # 비중 1% 규칙 - 이번 진입이 기준의 몇 배인지 (services/size_rule.py)
                    from services import size_rule
                    sz = await size_rule.entry_note(account_id, data.symbol, data.position, vol or data.volume, sym_pos)
                    if sz:
                        notes.append(sz)
                        body = body + "\n\n" + sz
                except Exception as e:
                    print(f"[trade] 비중 판단 실패: {e}")
                try:                          # 목 · 금 주간 저점 근처 숏 경고 (services/week_low.py)
                    from services import week_low
                    wl = await week_low.entry_note(account_id, data.symbol, data.position, avg)
                    if wl:
                        notes.append(wl)
                        body = wl + "\n\n" + body
                        if not title.startswith("⚠️"):
                            title = "⚠️ " + title
                except Exception as e:
                    print(f"[trade] 주간 저점 판단 실패: {e}")
                try:                          # 우위표 반대 진입 경고 (services/edge_check.py)
                    from services import edge_check
                    ew = await edge_check.entry_note(account_id, data.symbol, data.position)
                    if ew:
                        notes.append(ew)
                        body = ew + "\n\n" + body
                        if not title.startswith("⚠️"):
                            title = "⚠️ " + title
                except Exception as e:
                    print(f"[trade] 우위표 반대 판단 실패: {e}")
                try:                          # 피해야 할 구간 - 미장 고저 실패 · 2 · 4시간 기본비 반대 · 1시간 120이평 앞 · 1시간 수축 (services/avoid_zone.py)
                    from services import avoid_zone
                    az = await avoid_zone.entry_note(account_id, data.symbol, data.position, avg)
                    if az:
                        notes.append(az)
                        body = az + "\n\n" + body
                        if not title.startswith("⚠️"):
                            title = "⚠️ " + title
                except Exception as e:
                    print(f"[trade] 피할 구간 판단 실패: {e}")
                note = await asyncio.wait_for(zones.entry_note(account_id, data.symbol, data.position, avg, vol or data.volume, cs), 8)
                if note:
                    body = body + "\n\n" + note
                    notes.append(note)
        except Exception as e:
            print(f"[trade] 진입 위치 판단 실패: {e}")
    if "type" not in payload:                 # 알림 중요도 (services/alert_level.py) - 진입 · 청산
        payload = {**payload, "type": "trade_close" if data.entry_type == "CLOSE" else "trade_open"}
    fcm.send(title, body, json.dumps(payload), buttons=buttons)
    try:                                      # 📝 근거방 (services/reason_room.py) + 📈 체결 차트 (services/trade_chart.py) · 구간매매 주문은 빼고
        from services.grid import kind_of
        if kind_of(data.magic) is None:
            asyncio.create_task(_post_reason_chart(account_id, data, items, kst_time, title, body, buttons, notes))
    except Exception as e:
        print(f"[trade] 근거방 · 체결 차트 실패: {e}")


async def _post_reason_chart(account_id: int, data, items: list, kst_time, title, body, buttons, notes) -> None:
    """근거방이 있으면 근거 글 + 차트 그림 한 장 (한 메시지) · 없으면 차트만 체결 알림 방으로"""
    from services import reason_room, trade_chart
    ctx = None
    try:
        if trade_chart.cfg().get("on"):
            ctx = await _chart_ctx(account_id, data, items, kst_time)
    except Exception as e:
        print(f"[trade] 체결 차트 준비 실패: {e}")
    try:
        if reason_room.chat():
            await reason_room.post_trade(data.entry_type == "OPEN", title, body, buttons, notes,
                                         list(dict.fromkeys(tid for tid, _, _ in items)), chart=ctx)
        elif ctx:
            await trade_chart.post(ctx)
    except Exception as e:
        print(f"[trade] 근거방 실패: {e}")


async def _chart_ctx(account_id: int, data, items: list, kst_time) -> dict:
    from db.session import AsyncSessionLocal
    if True:
        import time as _tt
        vol = sum(d.volume for _, d, _ in items) or 0
        avg = sum(d.price * d.volume for _, d, _ in items) / vol if vol else data.price
        t_ev = kst_time.timestamp() if kst_time else _tt.time()
        ctx = {"aid": account_id, "symbol": data.symbol, "side": data.position, "entry": [t_ev, avg]}
        if data.entry_type == "CLOSE":
            ids = list(dict.fromkeys(tid for tid, _, _ in items))
            async with AsyncSessionLocal() as db:
                trs = [t for t in [await db.get(Trade, i) for i in ids] if t is not None]
            ins = [t for t in trs if t.price_open and t.open_time]
            if ins:
                v = sum((t.volume or 0) for t in ins) or len(ins)
                p_in = sum(t.price_open * ((t.volume or 0) or 1) for t in ins) / (v if any(t.volume for t in ins) else len(ins))
                t_in = min(t.open_time for t in ins)
                t_in = (t_in if t_in.tzinfo else t_in.replace(tzinfo=timezone.utc)).timestamp()
                ctx["entry"] = [t_in, p_in]
                ctx["side"] = ins[0].position or data.position
            ctx["exit"] = [t_ev, avg]
            ctx["sl"] = next((t.sl for t in trs if t.sl), None)
            ctx["tp"] = next((t.tp for t in trs if t.tp), None)
        return ctx


async def _group_message(db: AsyncSession, account_id: int, account_number: str, items: list) -> tuple[str, str, list | None]:
    """나눠 체결된 여러 건을 알림 하나로. 버튼·오늘 누적 등은 마지막 건의 알림에서 가져옴"""
    last_id, last_data, last_time = items[-1]
    last_trade = await db.get(Trade, last_id)
    _, last_body, buttons = await _trade_message(db, account_id, account_number, last_trade, last_data, last_time)
    # 근거 버튼은 묶인 거래 전부에 저장되게
    kind = "o" if last_data.entry_type == "OPEN" else "c"
    group_row = (_close_tag_row if kind == "c" else lambda ids: _tag_button("o", ids))(list(dict.fromkeys(tid for tid, _, _ in items)))
    buttons = [r for r in (buttons or []) if not (r and str(r[0].get("callback_data", "")).startswith("tg:"))] + ([group_row] if group_row else [])
    buttons = buttons or None
    trades = [(await db.get(Trade, tid), d, t) for tid, d, t in items]
    n, symbol = len(items), last_data.symbol
    from services.grid import kind_of, MODE_KR
    kinds = {kind_of(d.magic or (t.magic if t is not None else None)) for t, d, _ in trades}
    gtag = f"🧱 {MODE_KR[next(iter(kinds))]} · " if len(kinds) == 1 and None not in kinds else ""
    vol = sum(d.volume for _, d, _ in trades)
    when = last_time.strftime("%H:%M")
    keep = [l for l in last_body.split("\n")[1:] if not l.startswith("손익 ")]

    if last_data.entry_type == "OPEN":
        prices = [d.price for _, d, _ in trades]
        avg = sum(d.price * d.volume for _, d, _ in trades) / vol
        title = f"{gtag}🟢 진입 · {symbol} {last_data.position} {vol:g}lot ({n}건)"
        rng = f" ({_price(min(prices))}~{_price(max(prices))})" if max(prices) != min(prices) else ""
        return title, "\n".join([f"평균가 {_price(avg)}{rng} · {when} · 계좌 {account_number}"] + keep), buttons

    side = next((tr.position for tr, _, _ in trades if tr and tr.price_open is not None),
                "BUY" if last_data.position == "SELL" else "SELL")
    profit = sum(d.profit or 0 for _, d, _ in trades)
    fee = sum((tr.commission if tr and tr.commission is not None else d.commission) or 0 for tr, d, _ in trades)
    net = profit + fee
    nets = [(d.profit or 0) + ((tr.commission if tr and tr.commission is not None else d.commission) or 0) for tr, d, _ in trades]
    wins, losses = sum(1 for x in nets if x > 0), sum(1 for x in nets if x < 0)
    icon, word = ("✅", "익절") if net > 0 else ("🔴", "손절") if net < 0 else ("⚪", "본전")
    mix = f" · 익절 {wins} 손절 {losses}" if wins and losses else ""
    title = f"{gtag}{icon} {word} · {symbol} {side} {vol:g}lot ({n}건{mix})  {net:+,.2f}{await _close_pct(account_id, net, max((tr.balance_before or 0 for tr, _, _ in trades if tr is not None), default=0))}{fx.suffix(net)}"
    opened = [(tr, d, t) for tr, d, t in trades if tr and tr.price_open is not None]
    lines = []
    if opened:
        ov = sum(d.volume for _, d, _ in opened)
        ao = sum(tr.price_open * d.volume for tr, d, _ in opened) / ov
        ac = sum(d.price * d.volume for _, d, _ in opened) / ov
        move = (ac - ao) if side == "BUY" else (ao - ac)
        holds = [(t - tr.open_time).total_seconds() for tr, _, t in opened if tr.open_time]
        hold = ""
        if holds:
            a, b = _hold(min(holds)), _hold(max(holds))
            hold = f" · 보유 {a}" if a == b else f" · 보유 {a}~{b}"
        lines.append(f"평균 {_price(ao)} → {_price(ac)} ({move:+,.2f}pt){hold}")
    # 청산 이유 (여러 가지면 개수) · 모두 같은 SL/TP 면 그 값
    from collections import Counter
    rs = Counter(tr.close_reason for tr, _, _ in trades if tr is not None and tr.close_reason)
    if rs:
        parts = [CLOSE_REASON_KR.get(k, k) + (f" {v}건" if len(rs) > 1 or v != n else "") for k, v in rs.most_common()]
        sls = {tr.sl for tr, _, _ in trades if tr is not None}
        tps = {tr.tp for tr, _, _ in trades if tr is not None}
        if len(sls) == 1 and len(tps) == 1 and (next(iter(sls)) or next(iter(tps))):
            s1, t1 = next(iter(sls)), next(iter(tps))
            parts.append(f"SL {_price(s1) if s1 else '없음'} · TP {_price(t1) if t1 else '없음'}")
        lines.append(" · ".join(parts))
    lines.append(f"손익 {profit:+,.2f}{fx.suffix(profit)} · 수수료 {fee:+,.2f} · {when} · 계좌 {account_number}")
    reason_heads = tuple(CLOSE_REASON_KR.values()) + ("SL ",)
    return title, "\n".join(lines + [l for l in keep if not l.startswith(("청산가", "평균") + reason_heads)
                                       and "→" not in l]), buttons


async def _mult_lines(db: AsyncSession, account_id: int, items: list, mults: list[float]) -> list[str]:
    """랏 배수 시뮬레이션 - '이 체결을 N배 랏으로 했다면'
    청산: 손익·수수료·잔고 대비 %·필요 증거금·오늘 누적(오늘 거래 전부 N배였다면)
    진입: 필요 증거금·여유 증거금, SL 이 있으면 닿을 때 손익"""
    import asyncio
    rows = [(await db.get(Trade, tid), d, t) for tid, d, t in items]
    d0, t0 = items[-1][1], items[-1][2]
    symbol, vol = d0.symbol, sum(d.volume for _, d, _ in rows)
    try:
        info = await asyncio.wait_for(worker_get(account_id, "/account-info"), 3)
    except Exception:
        info = {}
    bal, free = info.get("balance"), info.get("margin_free")

    async def margin(side: str, lots: float, price: float):
        try:
            c = await asyncio.wait_for(worker_get(account_id, "/calc", {
                "symbol": symbol, "side": side, "volume": lots, "price_open": price}), 3)
            return c.get("margin")
        except Exception:
            return None

    out = []
    if d0.entry_type == "CLOSE":
        side = next((tr.position for tr, _, _ in rows if tr and tr.price_open is not None),
                    "BUY" if d0.position == "SELL" else "SELL")
        profit = sum(d.profit or 0 for _, d, _ in rows)
        fee = sum((tr.commission if tr and tr.commission is not None else d.commission) or 0 for tr, d, _ in rows)
        net = profit + fee
        opened = [(tr, d) for tr, d, _ in rows if tr and tr.price_open is not None]
        ao = (sum(tr.price_open * d.volume for tr, d in opened) / sum(d.volume for _, d in opened)) if opened else d0.price
        base = (bal - net) if bal else None              # 이 청산 전 잔고
        today = None
        try:
            from services.loss_limit import day_start
            r = (await db.execute(select(Trade.profit, Trade.commission).where(
                Trade.account_id == account_id, Trade.close_time != None, Trade.close_time >= day_start(t0)))).all()
            today = sum((p or 0) + (c or 0) for p, c in r)
        except Exception:
            pass
        for k in mults:
            lots = vol * k
            m = await margin(side, lots, ao)
            pct = f" (잔고 {net * k / base * 100:+.2f}%)" if base else ""
            out.append(f"🧪 {k:g}배였다면 {lots:g}lot: {net * k:+,.2f}{pct}")
            sub = [f"손익 {profit * k:+,.2f}{fx.suffix(profit * k)} · 수수료 {fee * k:+,.2f}"]
            if m is not None:
                sub.append(f"필요 증거금 {m:,.2f}" + (" ⚠ 지금 여유 증거금보다 큼" if free is not None and m > free + (m / k) else ""))
            if today is not None:
                sub.append(f"오늘 누적 {today * k:+,.2f}{fx.suffix(today * k)}")
            out.append("   " + " · ".join(sub))
    else:
        side = d0.position
        avg = sum(d.price * d.volume for _, d, _ in rows) / vol
        try:
            ps = await asyncio.wait_for(worker_get(account_id, "/positions-all"), 3)
        except Exception:
            ps = []
        tickets = {d.ticket for _, d, _ in rows}
        mine = [p for p in ps if p.get("ticket") in tickets]
        for k in mults:
            lots = vol * k
            m = await margin(side, lots, avg)
            line = f"🧪 {k:g}배였다면 {lots:g}lot"
            if m is not None:
                line += f": 필요 증거금 {m:,.2f}" + (f" · 여유 {free:,.2f}" if free is not None else "")
                if free is not None and m > free + m / k:
                    line += " ⚠ 증거금 부족"
            w = [p for p in mine if p.get("sl")]
            if w:
                d = 1 if side == "BUY" else -1
                v = sum((p["sl"] - p["price_open"]) * d * p["volume"] * (p.get("contract_size") or 1) for p in w) * k
                line += f"\n   SL 닿으면 {v:+,.2f}{fx.sltp_suffix(v)}" + (f" (잔고 {v / bal * 100:+.2f}%)" if bal else "")
            out.append(line)
    return out


# ── 진입·청산 알림 문구 ──────────────────────────────────────────
def _num(v: float, d: int = 2) -> str:
    return f"{v:,.{d}f}"


def _price(v: float | None) -> str:
    if v is None:
        return "-"
    return _num(v, 2 if abs(v) >= 100 else 5 if abs(v) < 10 else 3)


def _hold(sec: float) -> str:
    sec = max(0, int(sec))
    d, rem = divmod(sec, 86400)
    h, rem = divmod(rem, 3600)
    m = rem // 60
    if d:
        return f"{d}일 {h}시간"
    if h:
        return f"{h}시간 {m}분"
    return f"{m}분" if m else f"{sec}초"


async def _symbol_positions(account_id: int, symbol: str) -> list[dict]:
    """같은 종목 지금 포지션 (워커에 물어봄 - 안 되면 빈 목록)"""
    import asyncio
    try:
        rows = await asyncio.wait_for(worker_get(account_id, "/positions-all"), 2)
        return [p for p in rows if p.get("symbol") == symbol]
    except Exception:
        return []


def _side_summary(positions: list[dict]) -> str:
    out = []
    for t, label in ((0, "BUY"), (1, "SELL")):
        side = [p for p in positions if p.get("type") == t]
        if side:
            vol = sum(p["volume"] for p in side)
            avg = sum(p["price_open"] * p["volume"] for p in side) / vol if vol else 0
            cur = side[0].get("price_current") or 0
            pts = ""
            if cur and avg:                  # 평단에서 지금가까지 이익 방향(+)/손실 방향(-) 포인트
                pts = f" {((cur - avg) if t == 0 else (avg - cur)):+,.2f}pt"
            out.append(f"{label} {vol:g}lot 📍{_price(avg)}{pts} ({len(side)}개)")
    return " · ".join(out)


async def _trade_message(db: AsyncSession, account_id: int, account_number: str, trade: Trade, data: TradeCreate,
                         kst_time: datetime) -> tuple[str, str, list | None]:
    """
    진입:  🟢 진입 · XAUUSD+ BUY 0.5lot
           가격 4,010.25 · 22:15
           SL 3,990.00 · TP 4,050.00
           같은 종목 보유: BUY 1.5lot @4,005.10 (3개)
    청산:  ✅ 익절 · XAUUSD+ BUY 0.5lot  +512.50 (+1.25%)   ← 청산 직전 잔고 대비
           4,000.00 → 4,010.25 (+10.25) · 보유 45분
           손익 +516.00 · 수수료 -3.50
           오늘 누적 +1,230.00 (5건 · 승 4)
    """
    acc_line = f"계좌 {account_number}"
    when = kst_time.strftime("%H:%M")
    from services.grid import kind_of, MODE_KR
    gk = kind_of(data.magic or (trade.magic if trade is not None else None))
    tag = f"🧱 {MODE_KR[gk]} · " if gk else ""          # 구간매매로 넣은 주문 (직접 거래와 구분)

    if data.entry_type == "OPEN":
        title = f"{tag}🟢 진입 · {data.symbol} {data.position} {data.volume:g}lot"
        lines = [f"가격 {_price(data.price)} · {when} · {acc_line}"]
        positions = await _symbol_positions(account_id, data.symbol)
        me = next((p for p in positions if p.get("ticket") == data.ticket), None)
        if me and (me.get("sl") or me.get("tp")):
            # 예상 손익 (닿으면) - 계약 크기를 알 때만. 원화는 /원화 sltp 설정
            cs = me.get("contract_size")
            d = 1 if data.position == "BUY" else -1
            def _at(px):
                if not (px and cs and me.get("price_open")):
                    return ""
                v = (px - me["price_open"]) * d * (me.get("volume") or data.volume) * cs
                return f" ({v:+,.2f}{fx.sltp_suffix(v)})"
            lines.append(f"SL {_price(me.get('sl')) + _at(me.get('sl')) if me.get('sl') else '없음'}"
                         f" · TP {_price(me.get('tp')) + _at(me.get('tp')) if me.get('tp') else '없음'}")
        elif me:
            lines.append("SL 없음")
        others = [p for p in positions if p.get("ticket") != data.ticket]
        if others:
            lines.append("같은 종목 보유: " + _side_summary(positions))
        # 텔레그램 버튼 - 이 포지션의 SL/TP (services/telegram_live.py 가 처리)
        #   callback_data: pos:<sl|tp|be>:<o=이 포지션|a=같은 종목·방향 전체>:<계좌id>:<티켓>
        key = f"{account_id}:{data.ticket}"
        buttons = [[{"text": "🛑 SL", "callback_data": f"pos:sl:o:{key}"},
                    {"text": "🎯 TP", "callback_data": f"pos:tp:o:{key}"},
                    {"text": "⚖️ 본전 SL", "callback_data": f"pos:be:o:{key}"}]]
        same = [p for p in positions if p.get("type") == (me or {}).get("type", 0 if data.position == "BUY" else 1)]
        # 먼저 들어간 같은 방향 포지션에 SL/TP 가 있는데 새로 들어간 쪽이 다르면 [같은 SL/TP 걸기]
        try:
            from services.sltp import ref_levels
            rsl, rtp, nsl, ntp = ref_levels(same, data.ticket)
            if nsl or ntp:
                what = " · ".join(x for x in ((f"SL {_price(rsl)}" if nsl else ""), (f"TP {_price(rtp)}" if ntp else "")) if x)
                buttons.insert(0, [{"text": f"📋 같은 {what} 걸기", "callback_data": f"pos:same:{key}"}])
        except Exception as e:
            print(f"[trade] 같은 SL/TP 버튼 실패: {e}")
        if len(same) > 1:
            row = [{"text": f"🛑 SL 전체 {len(same)}개", "callback_data": f"pos:sl:a:{key}"},
                   {"text": f"🎯 TP 전체", "callback_data": f"pos:tp:a:{key}"},
                   {"text": "⚖️ 평단 SL", "callback_data": f"pos:be:a:{key}"}]
            # 같은 종목 · 방향 포지션끼리 SL/TP 가 제각각이면 [📋 맞추기] (실시간 현황과 같은 버튼 - 어느 값으로 맞출지 고름)
            try:
                from services.sltp import ref_levels
                _, _, msl, mtp = ref_levels(same, 10 ** 18)
                if msl or mtp:
                    row.append({"text": "📋 맞추기", "callback_data": f"pos:sameall:{account_id}:{data.ticket}"})
            except Exception as e:
                print(f"[trade] 맞추기 버튼 실패: {e}")
            buttons.append(row)
        try:                                              # ⚡ 자주 쓰는 진입 근거 - 한 번 누르면 저장 (services/telegram_tags.py)
            from services.telegram_tags import quick_rows
            buttons += await quick_rows(db, [trade.id] if trade is not None else [])
        except Exception as e:
            print(f"[trade] 빠른 근거 버튼 실패: {e}")
        tag_row = _tag_button("o", [trade.id] if trade is not None else [])
        if tag_row:
            buttons.append(tag_row)
        return title, "\n".join(lines), buttons

    # CLOSE - 진입 방향·가격은 기록된 거래에서 (청산 체결의 방향은 반대라서)
    side = trade.position if trade.price_open is not None else ("BUY" if data.position == "SELL" else "SELL")
    fee = trade.commission if trade.commission is not None else data.commission   # 진입+청산 수수료 합
    net = (data.profit or 0) + (fee or 0)
    icon, word = ("✅", "익절") if net > 0 else ("🔴", "손절") if net < 0 else ("⚪", "본전")
    title = f"{tag}{icon} {word} · {data.symbol} {side} {data.volume:g}lot  {net:+,.2f}{await _close_pct(account_id, net, getattr(trade, 'balance_before', None))}{fx.suffix(net)}"
    lines = []
    if trade.price_open is not None:
        move = (data.price - trade.price_open) if side == "BUY" else (trade.price_open - data.price)
        hold = f" · 보유 {_hold((kst_time - trade.open_time).total_seconds())}" if trade.open_time else ""
        lines.append(f"{_price(trade.price_open)} → {_price(data.price)} ({move:+,.2f}pt){hold}")
    else:
        lines.append(f"청산가 {_price(data.price)}")
    cl = _close_line(trade)
    if cl:
        lines.append(cl)
    lines.append(f"손익 {data.profit:+,.2f}{fx.suffix(data.profit)} · 수수료 {fee:+,.2f} · {when} · {acc_line}")

    # 오늘(거래일 06:00부터) 누적
    try:
        from services.loss_limit import day_start
        start = day_start(kst_time)
        rows = (await db.execute(
            select(Trade.profit, Trade.commission).where(
                Trade.account_id == account_id, Trade.close_time != None, Trade.close_time >= start)
        )).all()
        if rows:
            total = sum((r.profit or 0) + (r.commission or 0) for r in rows)
            wins = sum(1 for r in rows if (r.profit or 0) + (r.commission or 0) > 0)
            lines.append(f"오늘 누적 {total:+,.2f}{fx.suffix(total)} ({len(rows)}건 · 승 {wins})")
    except Exception:
        pass

    remain = await _symbol_positions(account_id, data.symbol)
    if remain:
        lines.append("남은 포지션: " + _side_summary(remain))
    tag_row = _close_tag_row([trade.id] if trade is not None else [])
    return title, "\n".join(lines), ([tag_row] if tag_row else None)


async def _close_pct(account_id: int, net: float, base: float | None = None) -> str:
    """청산 알림 손익 옆 % - 청산 직전 잔고 대비. base: 거래 기록에 저장된 청산 직전 잔고,
    없으면 지금 잔고 - 이번 손익. 잔고를 못 읽으면 빈 문자열"""
    import asyncio
    if not (base and base > 0):
        try:
            info = await asyncio.wait_for(worker_get(account_id, "/account-info"), 3)
            base = float(info.get("balance") or 0) - net
        except Exception:
            return ""
    return f" ({net / base * 100:+.2f}%)" if base > 0 else ""


def _close_tag_row(ids: list[int]) -> list[dict] | None:
    """청산 알림 버튼 한 줄: [🏷 청산 근거] [🏷 진입 근거] - 청산할 때 진입 근거도 같이 남길 수 있게"""
    row = (_tag_button("c", ids) or []) + (_tag_button("o", ids) or [])
    return row or None


def _tag_button(kind: str, ids: list[int]) -> list[dict] | None:
    """체결 알림의 [🏷 진입/청산 근거] 버튼 (services/telegram_tags.py)"""
    try:
        from services.telegram_tags import button
        return button(kind, ids)
    except Exception:
        return None

@router.get("/annual")
async def get_annual_trades(
    year: int,
    is_all: bool,
    account_number: int,
    db: AsyncSession = Depends(get_db)
):
    if not is_all:
        account = await get_account_or_default(db, account_number)

        if account is None:
            raise ValueError(f"account not found. account_number = {account_number}")

    kst = ZoneInfo(Mt5Client.KOREA_TIMEZONE_STR)

    start = datetime(year, 1, 1, tzinfo=kst)
    end = datetime(year + 1, 1, 1, tzinfo=kst)

    chain = (
        select(Trade)
        .options(selectinload(Trade.note))
        .options(selectinload(Trade.images))
        .options(selectinload(Trade.tags).selectinload(TradeTagMap.tag))
        .options(
            selectinload(Trade.account).selectinload(Account.broker)  # ← 중첩
        )
        .where(
            Trade.open_time >= start,
            Trade.open_time < end
        )
    )

    if not is_all:
        chain = chain.where(
            Trade.account_id == account.id
        )

    chain = chain.order_by(
        Trade.open_time
    )

    result = await db.execute(chain)

    return [_trade_json(t) for t in result.scalars().all()]

@router.get("")
async def get_trades(
    year: int,
    month: int,
    account_number: int,
    db: AsyncSession = Depends(get_db)
):
    account = await get_account_or_default(db, account_number)

    if account is None:
        raise ValueError(f"account not found. account_number = {account_number}")

    kst = ZoneInfo(Mt5Client.KOREA_TIMEZONE_STR)

    start = datetime(year, month, 1, tzinfo=kst)

    if month == 12:
        end = datetime(year + 1, 1, 1, tzinfo=kst)
    else:
        end = datetime(year, month + 1, 1, tzinfo=kst)

    result = await db.execute(
        select(Trade)
        .options(selectinload(Trade.note))
        .options(selectinload(Trade.images))
        .options(selectinload(Trade.tags).selectinload(TradeTagMap.tag))
        .options(
            selectinload(Trade.account).selectinload(Account.broker)  # ← 중첩
        )
        .where(
            Trade.open_time >= start,
            Trade.open_time < end,
            Trade.account_id == account.id
        )
        .order_by(
            Trade.open_time
        )
    )

    return [_trade_json(t) for t in result.scalars().all()]

def _collect_changed_since(before: dict, trades: list[dict]):
    """모으기로 새로 들어왔거나 청산 시각 · 손익 · 수수료가 바뀐 청산 거래 중 가장 이른 청산 시각 (없으면 None)"""
    def same(a, b):
        return (a is None and b is None) or (a is not None and b is not None and abs(a - b) < 0.005)
    out = None
    for t in trades:
        ct = t.get("close_time")
        if ct is None:
            continue
        old = before.get(t["ticket"])
        if old is not None and old[0] is not None and same(old[1], t.get("profit")) and same(old[2], t.get("commission")):
            continue
        times = [x for x in (ct, old[0] if old else None) if x is not None]
        try:
            m = min(times)
        except TypeError:                         # 시간대 있는 것 · 없는 것이 섞이면 새 값만
            m = ct
        if out is None or m < out:
            out = m
    return out


@router.get("/collect")
async def collect(
    account_number: int,
    start_year: int = 2025,
    start_month: int = 1,
    start_day: int = 1,
    end_year: int = 2027,
    end_month: int = 1,
    end_day: int = 1,
    db: AsyncSession = Depends(get_db)
):
    account = await get_account_or_default(db, account_number)
    if not account:
        return {"error": "account not found"}
 
    # 실제 MT5 조회(mt5.history_deals_get)는 워커가 담당 - 여기선 결과만 받아서 DB에 upsert
    raw_trades = await worker_get(account.id, "/collect", {
        "start_year": start_year, "start_month": start_month, "start_day": start_day,
        "end_year": end_year, "end_month": end_month, "end_day": end_day,
    })
 
    if not raw_trades:
        return {"trades": [], "total": 0, "inserted": 0, "updated": 0}

    trades: List[Trade] = []

    for t in raw_trades:
        trades.append({
            "ticket": t["ticket"],
            "symbol": t["symbol"],
            "position": t["position"],
            "volume": t["volume"],
            "price_open": t["price_open"],
            "price_close": t["price_close"],
            "profit": t["profit"],
            "open_time": parse_dt(t["open_time"]),
            "close_time": parse_dt(t["close_time"]),
            "commission": t["commission"],
            "account_id": t["account_id"],
            "magic": t.get("magic") or None,
        })

    inserted = 0
    updated = 0
    # 모으기 전 상태 (티켓 → 청산 시각 · 손익 · 수수료) - 뭐가 새로 들어오거나 바뀌었는지 보려고
    _before = {r.ticket: (r.close_time, r.profit, r.commission) for r in (await db.execute(
        select(Trade.ticket, Trade.close_time, Trade.profit, Trade.commission).where(Trade.account_id == account.id))).all()}

    for i in range(0, len(trades), BATCH_SIZE):
        batch = trades[i:i + BATCH_SIZE]

        # 신규/갱신 개수 계산용: 이 배치 중 이미 DB에 있는 티켓
        # (예전엔 PostgreSQL 전용 xmax로 셌는데, SQLite에서도 되도록 바꿈)
        tickets = [t["ticket"] for t in batch]
        existing = set((await db.execute(select(Trade.ticket).where(Trade.ticket.in_(tickets)))).scalars().all())
        batch_new = sum(1 for t in tickets if t not in existing)
        inserted += batch_new
        updated += len(batch) - batch_new

        stmt = insert(Trade).values(batch)
        stmt = stmt.on_conflict_do_update(
            index_elements=["ticket"],
            set_={
                "volume": stmt.excluded.volume,
                "price_open": stmt.excluded.price_open,
                "price_close": stmt.excluded.price_close,
                "profit": stmt.excluded.profit,
                "open_time": stmt.excluded.open_time,
                "close_time": stmt.excluded.close_time,
                "commission": stmt.excluded.commission,
                "account_id": stmt.excluded.account_id,
                "magic": func.coalesce(stmt.excluded.magic, Trade.magic),
            }
        )

        await db.execute(stmt)

    await db.commit()

    # 청산 직전 잔고 다시 맞추기 (services/trade_balance.py) - 빠져 있던 거래가 들어오거나 손익이 바뀌면
    # 그 뒤 거래들의 잔고는 그 손익 없이 계산된 값이라 틀림 → 가장 이른 그 거래부터 비우고 뒤에서 다시 채움
    try:
        changed = _collect_changed_since(_before, trades)
        if changed is not None:
            from sqlalchemy import update
            await db.execute(update(Trade).where(Trade.account_id == account.id, Trade.close_time != None,
                                                 Trade.close_time >= changed).values(balance_before=None))
            await db.commit()
        from services import trade_balance
        trade_balance.kick(account.id, force=True)
    except Exception as e:
        print(f"[trade] 모으기 뒤 청산 직전 잔고 다시 맞추기 실패: {e}")

    return {
        "trades": trades,
        "total": inserted + updated,
        "inserted": inserted,
        "updated": updated,
    }
 
@router.get("/balance-before")
async def get_balance_before(
    year: int,
    month: int,
    account_number: int,
    db: AsyncSession = Depends(get_db)
):
    """이 달(진입 기준) 청산된 거래마다 청산 직전 잔고 - 웹 거래내역의 손익 % (잔고 대비)
    {"balances": {거래 id: 잔고}, "source": "stored" | "mt5" | "equity" | null}
      stored : 거래 기록에 저장된 값 (청산 때 저장 · 서버가 10분마다 미리 채움 - services/trade_balance.py)
      빈 게 있으면 trade_balance.kick 으로 뒤에서 채우기 시작하고 바로 돌려줌 ("pending": true → 웹이 잠시 뒤 다시 물어봄)
      그동안은 1분 평가금 기록에서 구한 잔고로 (저장 안 함)"""
    import asyncio
    account = await get_account_or_default(db, account_number)
    if account is None:
        raise HTTPException(404, f"account not found: {account_number}")
    kst = ZoneInfo(Mt5Client.KOREA_TIMEZONE_STR)
    start = datetime(year, month, 1, tzinfo=kst)
    end = datetime(year + 1, 1, 1, tzinfo=kst) if month == 12 else datetime(year, month + 1, 1, tzinfo=kst)
    rows = (await db.execute(
        select(Trade.id, Trade.open_time, Trade.close_time, Trade.profit, Trade.commission, Trade.balance_before)
        .where(Trade.account_id == account.id, Trade.close_time != None, Trade.close_time >= start)
        .order_by(Trade.close_time, Trade.ticket)
    )).all()
    want = {r.id for r in rows if r.open_time is not None and start <= r.open_time < end}
    if not want:
        return {"balances": {}, "source": None}
    stored = {r.id: r.balance_before for r in rows if r.id in want and r.balance_before}
    if len(stored) == len(want):
        return {"balances": stored, "source": "stored"}
    # 빈 게 있으면 뒤에서 채우기 시작 (기다리지 않음 - 거래가 많은 계좌는 MT5 가 오래 걸림). 웹이 잠시 뒤 다시 물어봄
    from services import trade_balance
    pending = trade_balance.kick(account.id)
    out: dict[int, float] = {}
    try:                                          # MT5 가 없으면 1분 평가금 기록에서 (저장은 안 함)
        from services import equity_log
        for r in rows:
            if r.id in want and r.id not in stored:
                b = equity_log.balance_before(account.id, int(r.close_time.timestamp()))
                if b:
                    out[r.id] = round(b, 2)
    except Exception as e:
        print(f"[trade] 청산 직전 잔고 (평가금 기록) 실패: {e}")
    return {"balances": {**out, **stored}, "source": "equity" if out else ("stored" if stored else None), "pending": pending}


@router.get("/{trade_id}")
async def get_trades(
    trade_id: int,
    db: AsyncSession = Depends(get_db)
):
    result = await db.execute(
        select(Trade)
        .options(selectinload(Trade.note))
        .options(selectinload(Trade.images))
        .options(selectinload(Trade.tags).selectinload(TradeTagMap.tag))
        .options(
            selectinload(Trade.account).
            selectinload(Account.broker)  # ← 중첩
        )
        .where(
            Trade.id == trade_id
        )
    )

    trade = result.scalar_one_or_none()
    if trade is None:
        raise HTTPException(404, f"trade not found: {trade_id}")
    return _trade_json(trade)
