# trade_lock_worker.py
#
# 계좌(터미널) 하나당 이 스크립트를 독립 프로세스로 하나씩 띄운다.
# main.py와 같은 폴더(프로젝트 루트)에 위치해야 db/ 등 import가 정상 동작함.
# 예: python trade_lock_worker.py --account-id 1 --port 9001 \
#         --terminal-path "C:\mt5\12345678\terminal64.exe"
#
# 이 프로세스가 해당 계좌의 MT5 연결을 독점 소유한다:
#   1) 백그라운드 asyncio 태스크: 락 조건(연속손절) 계속 감시해서 DB에 기록
#   2) 로컬 HTTP 엔드포인트: 메인 게이트웨이가 포워딩하는 포지션 조회/청산 요청 처리
#
# MT5 python 모듈 호출은 전부 동기(blocking)라, 이벤트 루프를 막지 않도록
# asyncio.to_thread()로 감싸서 실행한다.

import argparse
import asyncio
import json
import time
from datetime import datetime, timedelta, timezone
from zoneinfo import ZoneInfo
from contextlib import asynccontextmanager
from fastapi import FastAPI, HTTPException
import uvicorn
from sqlalchemy import select
from sqlalchemy.ext.asyncio import create_async_engine, AsyncSession
from sqlalchemy.orm import selectinload, sessionmaker

from api.worker import worker_account_router, worker_chart, worker_grid, worker_trade
import importlib
from db import init_db
from db.models.account import Account
from db.models.trade_lock import TradeLock
from db.session import AsyncSessionLocal
from mt5.mt5Client import Mt5Client
from services.fcm_service import FCMService, init_firebase
from services import ktr_now as KN
from services.settings_service import lock_cfg, lock_on
from services.trade_lock_service import current_checkin_block, get_session_window, weekend_end

KST = ZoneInfo("Asia/Seoul")
# 연속손절 기준(횟수, 기간)은 관리 화면 설정(lock_cfg)에서 매번 읽음
POLL_INTERVAL_SEC = 5

_mt5 = None
_account_id: int = None
_terminal_path: str = None
_fcm = FCMService()

def _count_consecutive_losses_sync(mt5) -> int:
    """락 감시 전용 - Mt5Client에 없는 로직이라 여기 그대로 둠.
    Mt5Client._get_broker_offset를 재사용해서 KST->브로커 서버시간 변환 적용
    (이전엔 시스템 로컬시간을 그대로 넘겨서 최대 7시간 시차 오차가 있었음)."""
    now_kst = datetime.now(KST)

    since_kst = now_kst - timedelta(hours=lock_cfg()["consec_loss_lookback_hours"])
 
    def _to_broker_time(kst_dt: datetime) -> datetime:
        utc_dt = kst_dt.astimezone(timezone.utc)
        offset = Mt5Client._get_broker_offset(utc_dt)
        return utc_dt + timedelta(hours=offset)
 
    since_broker = _to_broker_time(since_kst)
    to_broker = _to_broker_time(now_kst)
 
    deals = mt5.history_deals_get(since_broker, to_broker)

    if deals is None:
        return 0
    
    # 잠금 강제청산(EA, magic 990099)·일일 손실 한도 청산(990098)은 직접 한 매매가 아니라서 빼고 셈.
    # 빼지 않으면 잠금 중에 들어간 포지션을 EA가 이익으로 청산했을 때 연속 손절이 끊긴 것으로 보고
    # 잠금이 저절로 풀려 버림 (풀려고 하면 '잠긴 계좌가 없습니다')
    forced = (990099, 990098, 990096)            # 990096 = 물타기 차단 청산 (services/no_avg.py)
    closed = [d for d in deals if d.entry in (1, 2) and int(getattr(d, "magic", 0) or 0) not in forced]
    closed.sort(key=lambda d: d.time)
    consec = 0

    for d in reversed(closed):
        pnl = d.profit + d.swap + d.commission

        if pnl < 0:
            consec += 1
        else:
            break

    return consec
 
 
async def _lock_watch_loop(mt5, account_number: str):
    last_block_start = None
    last_session_start = None   # 집중 구간 진입 알림용 (구간이 바뀌면 키가 달라짐)
    first_loop = True           # 워커 (재)시작 직후엔 이미 진행 중인 구간을 다시 알리지 않음
 
    while True:
        session = None
        session_just_ended = False
        try:
            consec = await asyncio.to_thread(_count_consecutive_losses_sync, mt5)

            now = datetime.now(KST)
 
            async with AsyncSessionLocal() as db:
                result = await db.execute(select(TradeLock).where(TradeLock.account_id == _account_id))

                lock = result.scalar_one_or_none()
                
                if lock is None:
                    lock = TradeLock(account_id=_account_id)

                    db.add(lock)

                    await db.commit()
                    await db.refresh(lock)
 
                consec_on = lock_on("consec_loss_enabled")
                should_be_active = consec_on and consec >= lock_cfg()["consec_loss_threshold"]

                if lock.consec_loss_active != should_be_active:
                    lock.consec_loss_active = should_be_active

                    if should_be_active:
                        lock.consec_loss_since = now.replace(tzinfo=None)
                    else:
                        lock.consec_loss_since = None

                    await db.commit()

                    print(f"[{datetime.now()}] account={_account_id} consec_loss_active={should_be_active} (consec={consec})")
                    if not should_be_active and consec_on:
                        # 문구로 풀지 않았는데 저절로 풀린 경우 - 왜 풀렸는지 알려 줌 (이익 청산·기간 지남)
                        _fcm.send(
                            "거래 잠금 - 연속손절 잠금 풀림",
                            f"계좌 {account_number}: 최근 연속 손절이 {consec}번으로 줄어 연속손절 잠금이 풀렸습니다. "
                            f"(이익·본전 청산이 있었거나, 손절이 {lock_cfg()['consec_loss_lookback_hours']}시간 넘게 지남)",
                            '{"type":"trade_lock_consec_clear","account_number":"%s"}' % account_number,
                        )
 
                    if should_be_active:
                        _fcm.send(
                            "거래 잠금 - 연속손절 감지",
                            f"계좌 {account_number}: 최근 {consec}연속 손절로 거래가 잠겼습니다.",
                            '{"type":"trade_lock_consec_loss","account_number":"%s"}' % account_number,
                        )

                # 아시아장 집중 구간(목·금·지표일) 진입 알림
                weekend = weekend_end(now) is not None      # 주말(설정)에는 정기 재확인·집중 구간 알림을 보내지 않음
                session = None if weekend else await get_session_window(db, now)
                session_start = (session.start, session.key) if session else None

                if session is not None and session_start != last_session_start and not first_loop:
                    _fcm.send(
                        f"거래 잠금 - {session.title} 집중 구간",
                        f"계좌 {account_number}: {', '.join(session.causes)} {session.title}입니다 "
                        f"(~{session.end.strftime('%H:%M')}). 전용 문구를 입력하면 {session.unlock_minutes}분간 거래할 수 있습니다.",
                        '{"type":"trade_lock_session","account_number":"%s"}' % account_number,
                    )

                # 구간이 끝나면 정기 재확인으로 돌아가며 다시 잠김 (16:00/17:00은 2시간 블록 경계가 아닐 수 있어 따로 알림)
                session_just_ended = session is None and last_session_start is not None and not first_loop and not weekend
                if session_just_ended and lock_on("checkin_enabled"):
                    _fcm.send(
                        "거래 잠금 - 아시아장 집중 구간 종료",
                        f"계좌 {account_number}: 집중 구간이 끝났습니다. 정기 재확인 문구를 입력해야 거래할 수 있습니다.",
                        '{"type":"trade_lock_checkin_block","account_number":"%s"}' % account_number,
                    )

                last_session_start = session_start
                first_loop = False
 
            # 새 재확인 블록으로 넘어갔는지 감지 (00-07은 30분, 그 외는 2시간 단위)
            block_start, block_minutes = current_checkin_block(now)

            # 집중 구간 안에서는 2시간 블록이 바뀌어도 잠금 사유가 그대로라 알리지 않음
            if (last_block_start is not None and block_start != last_block_start and session is None and not session_just_ended
                    and not weekend and lock_on("checkin_enabled")):
                _fcm.send(
                    "거래 잠금 - 재확인 필요",
                    f"계좌 {account_number}: 새 재확인 구간에 진입해 거래가 잠겼습니다 ({block_minutes}분 단위).",
                    '{"type":"trade_lock_checkin_block","account_number":"%s"}' % account_number,
                )

            last_block_start = block_start
 
        except Exception as e:
            print(f"[lock_watch] account={_account_id} 오류: {e}")
 
        await asyncio.sleep(POLL_INTERVAL_SEC)
 

# ── 일일 손실 한도 (services/loss_limit.py) ──────────────────────────
LOSS_POLL_SEC = 2
LOSS_CONFIRM_SEC = 10   # 차단·청산은 이 시간 동안 계속 넘어 있어야 실행 (스프레드가 순간 튀어서 잘못 청산되지 않게)


def _day_flows_sync(mt5, since_kst: datetime) -> float:
    """거래일 시작 이후 입금 - 출금 (기준 평가금 보정용)"""
    def to_broker(kst_dt: datetime) -> datetime:
        utc_dt = kst_dt.astimezone(timezone.utc)
        return utc_dt + timedelta(hours=Mt5Client._get_broker_offset(utc_dt))
    deals = mt5.history_deals_get(to_broker(since_kst), to_broker(datetime.now(KST) + timedelta(minutes=5)))
    if not deals:
        return 0.0
    return sum(d.profit for d in deals if d.type == mt5.DEAL_TYPE_BALANCE)


def _close_all_sync(mt5) -> tuple[int, list[str]]:
    """모든 포지션 시장가 청산. (닫은 개수, 실패 설명 목록)"""
    from services.loss_limit import LOSS_LIMIT_MAGIC
    closed, failed = 0, []
    for p in mt5.positions_get() or []:
        tick = mt5.symbol_info_tick(p.symbol)
        if tick is None:
            failed.append(f"{p.symbol} #{p.ticket} 시세 없음")
            continue
        req = {
            "action": mt5.TRADE_ACTION_DEAL, "position": p.ticket, "symbol": p.symbol, "volume": p.volume,
            "type": mt5.ORDER_TYPE_SELL if p.type == 0 else mt5.ORDER_TYPE_BUY,
            "price": tick.bid if p.type == 0 else tick.ask, "deviation": 50,
            "magic": LOSS_LIMIT_MAGIC, "comment": "daily loss limit",
        }
        res = None
        # 브로커마다 받는 체결 방식이 달라서 차례로 시도 (10030 = 지원하지 않는 방식)
        for filling in (mt5.ORDER_FILLING_IOC, mt5.ORDER_FILLING_FOK, mt5.ORDER_FILLING_RETURN):
            res = mt5.order_send({**req, "type_filling": filling})
            if res is None or res.retcode != 10030:
                break
        if res is not None and res.retcode == mt5.TRADE_RETCODE_DONE:
            closed += 1
        else:
            failed.append(f"{p.symbol} #{p.ticket} ({getattr(res, 'retcode', None)} {getattr(res, 'comment', '') if res else mt5.last_error()})")
    return closed, failed


def _close_tickets_sync(mt5, tickets: list[int], magic: int, comment: str, skip_sl: bool = True) -> tuple[int, list[str]]:
    """정한 포지션만 시장가 청산 (skip_sl: SL 이 그새 걸린 것은 건너뜀). (닫은 개수, 실패 설명 목록)"""
    closed, failed = 0, []
    want = set(tickets)
    for p in mt5.positions_get() or []:
        if p.ticket not in want or (skip_sl and p.sl):
            continue
        tick = mt5.symbol_info_tick(p.symbol)
        if tick is None:
            failed.append(f"{p.symbol} #{p.ticket} 시세 없음")
            continue
        req = {
            "action": mt5.TRADE_ACTION_DEAL, "position": p.ticket, "symbol": p.symbol, "volume": p.volume,
            "type": mt5.ORDER_TYPE_SELL if p.type == 0 else mt5.ORDER_TYPE_BUY,
            "price": tick.bid if p.type == 0 else tick.ask, "deviation": 50, "magic": magic, "comment": comment,
        }
        res = None
        for filling in (mt5.ORDER_FILLING_IOC, mt5.ORDER_FILLING_FOK, mt5.ORDER_FILLING_RETURN):
            res = mt5.order_send({**req, "type_filling": filling})
            if res is None or res.retcode != 10030:
                break
        if res is not None and res.retcode == mt5.TRADE_RETCODE_DONE:
            closed += 1
        else:
            failed.append(f"{p.symbol} #{p.ticket} ({getattr(res, 'retcode', None)} {getattr(res, 'comment', '') if res else mt5.last_error()})")
    return closed, failed


def _cancel_pending_sync(mt5) -> tuple[int, list[str]]:
    """대기 주문(리밋·스탑 - 첫 진입 추가 리밋·구간매매 포함) 전부 취소. (취소한 개수, 실패 설명 목록)
    손실 한도로 막은 뒤 남은 리밋이 체결되면 새 포지션이 생기므로 (추가 리밋은 EA 강제청산 예외라 그대로 남음)"""
    done, failed = 0, []
    for o in mt5.orders_get() or []:
        res = mt5.order_send({"action": mt5.TRADE_ACTION_REMOVE, "order": o.ticket})
        if res is not None and res.retcode == mt5.TRADE_RETCODE_DONE:
            done += 1
        else:
            failed.append(f"{o.symbol} #{o.ticket} ({getattr(res, 'retcode', None)} {getattr(res, 'comment', '') if res else mt5.last_error()})")
    return done, failed


async def _sltp_watch_loop(mt5):
    """2초마다 열린 포지션의 SL/TP 를 기억 - 청산될 때 거래 기록에 남김 (api/worker/worker_account_router.py close-info)"""
    while True:
        try:
            await asyncio.to_thread(worker_account_router.sltp_snapshot, mt5)
        except Exception as e:
            print(f"[worker] SL/TP 기억 실패: {e}")
        await asyncio.sleep(2)


async def _loss_limit_loop(mt5, account_row):
    from services import loss_limit as LL
    from services import trade_lock_service as lock_svc
    import time as _time

    aid, number = account_row.id, account_row.account_number
    flows, flows_at, saved_at = 0.0, 0.0, 0.0
    close_tries = 0
    over_since: dict[int, float] = {}
    profit_since = 0.0                    # 목표 이익 이상이 된 시각 (10초 계속되면 잠금)
    while True:
        try:
            now = datetime.now(KST)
            c = LL.cfg()
            info = await asyncio.to_thread(mt5.account_info)
            if info is None:
                await asyncio.sleep(LOSS_POLL_SEC)
                continue
            st = LL.read_state(aid)
            day = LL.trading_day(now)
            if LL.take_reset(aid):
                # 관리 화면 '🔄 0%부터' - 지금 평가금을 새 기준으로, 단계 · 입출금 보정도 처음부터 (잠금은 관리 API 가 이미 풀었음)
                old = LL.read_state(aid)
                LL.log_event(aid, "reset", old if old.get("day") == day else {},
                             f"새 기준 {info.equity:,.2f}")
                st = {"day": day, "start_equity": info.equity, "start_time": now.isoformat(), "stage": 0, "reset_at": now.isoformat()}
                flows, flows_at, close_tries = 0.0, 0.0, 0
                over_since.clear()
                LL.write_state(aid, st)
                saved_at = _time.time()
                print(f"[loss_limit] {number} 0%부터 다시 - 기준 평가금 {info.equity:,.2f}")
                _fcm.send("🔄 일일 손실 0%부터", f"계좌 {number}: 지금 평가금 {info.equity:,.2f} 을 새 기준으로 오늘 손실을 처음부터 셉니다.",
                          '{"type":"daily_loss_reset","account_number":"%s"}' % number)
            elif st.get("day") != day:
                # 새 거래일 - 지금 평가금을 기준으로
                st = {"day": day, "start_equity": info.equity, "start_time": now.isoformat(), "stage": 0}
                flows, flows_at, close_tries = 0.0, 0.0, 0
                LL.write_state(aid, st)
                print(f"[loss_limit] {number} {day} 기준 평가금 {info.equity:,.2f}")

            if _time.time() - flows_at >= 60:
                flows = await asyncio.to_thread(_day_flows_sync, mt5, datetime.fromisoformat(st["start_time"]))
                flows_at = _time.time()

            base = st["start_equity"] + flows
            pct = (base - info.equity) / base * 100 if base > 0 else 0.0
            st.update(base=round(base, 2), equity=round(info.equity, 2), pct=round(pct, 2), flows=round(flows, 2))

            raw = LL.stage_for(pct, c) if c["enabled"] else 0
            prev = st.get("stage", 0)
            # 차단·청산 단계는 LOSS_CONFIRM_SEC 동안 계속 넘어 있을 때만 (경고는 바로)
            t = _time.time()
            for lv in (2, 3):
                if raw >= lv:
                    over_since.setdefault(lv, t)
                else:
                    over_since.pop(lv, None)
            level = max([min(raw, 1)] + [lv for lv, t0 in over_since.items() if t - t0 >= LOSS_CONFIRM_SEC])
            limits = " · ".join(f"{label} {c[k]}%" for k, label in (("warn", "경고"), ("block", "차단"), ("close", "청산")) if c[k])
            until = LL.next_day_start(now)

            # 오늘 목표 이익 잠금 (services/profit_lock.py) - 이익이 목표 R(시작 평가금의 %) 이상으로 10초 계속되면 다음 거래일까지 잠금 - 실패해도 손실 한도 확인은 계속
            try:
                from services import profit_lock as PL
                pc = PL.cfg()
                if pc["enabled"] and not st.get("profit_locked") and -pct >= pc["target_r"]:
                    profit_since = profit_since or t
                    if t - profit_since >= LOSS_CONFIRM_SEC:
                        st["profit_locked"] = True
                        LL.write_state(aid, st)
                        LL.log_event(aid, "profit_lock", st)
                        saved_at = _time.time()
                        async with AsyncSessionLocal() as db:
                            await lock_svc.set_loss_limit_lock(db, aid, until)
                        pend_txt = ""
                        try:
                            nc, nf = await asyncio.to_thread(_cancel_pending_sync, mt5)
                            if nc or nf:
                                pend_txt = f"\n대기 주문 {nc}개 취소" + (f" · 취소 실패 {len(nf)}개" if nf else "")
                        except Exception as e:
                            pend_txt = f"\n⚠️ 대기 주문 취소 오류: {e}"
                        npos = len(await asyncio.to_thread(lambda: mt5.positions_get() or []))
                        print(f"[profit_lock] {number} 목표 +{pc['target_r']:g}R 도달 ({-pct:+.1f}R) - {until:%m/%d %H:%M} 까지 잠금")
                        _fcm.send("🎯 오늘 목표 이익 달성 - 새 진입 잠금",
                                  f"계좌 {number}: 오늘 {-pct:+.1f}R (목표 +{pc['target_r']:g}R · 기준 {base:,.2f} → 지금 {info.equity:,.2f})\n"
                                  f"{until.strftime('%m/%d %H:%M')}까지 새로 들어가는 포지션은 바로 청산됩니다. (문구로 풀 수 없음)"
                                  + (f"\n들고 있는 포지션 {npos}개는 그대로예요 - 이익을 지키려면 SL 을 본절 위로 (/트레일)" if npos else "")
                                  + pend_txt + "\n\n잘한 날은 여기서 멈추는 게 이기는 거예요 👏",
                                  '{"type":"profit_lock","account_number":"%s"}' % number)
                else:
                    profit_since = 0.0
            except Exception as e:
                print(f"[profit_lock] account={aid} 오류: {e}")

            if level > prev:
                st["stage"] = level
                LL.write_state(aid, st)
                LL.log_event(aid, ("warn", "block", "close")[level - 1], st)
                saved_at = _time.time()
                pend_txt = ""
                if level >= 2:
                    async with AsyncSessionLocal() as db:
                        await lock_svc.set_loss_limit_lock(db, aid, until)
                    try:
                        nc, nf = await asyncio.to_thread(_cancel_pending_sync, mt5)
                        if nc or nf:
                            pend_txt = f"\n대기 주문 {nc}개 취소" + (f" · 취소 실패 {len(nf)}개: " + ", ".join(nf[:3]) if nf else "")
                            print(f"[loss_limit] {number} 대기 주문 취소 {nc}개, 실패 {len(nf)}개")
                    except Exception as e:
                        pend_txt = f"\n⚠️ 대기 주문 취소 오류: {e}"
                if level == 1:
                    try:
                        from services import guidelines
                        guide = guidelines.rule_text("loss_warn")
                    except Exception:
                        guide = None
                    _fcm.send("⚠️ 일일 손실 경고",
                              f"계좌 {number}: 오늘 손실 {pct:.1f}% (기준 {base:,.2f} → 지금 {info.equity:,.2f})\n한도: {limits}"
                              + (f"\n\n📌 {guide}" if guide else ""),
                              '{"type":"daily_loss_warn","account_number":"%s"}' % number)
                elif level == 2:
                    _fcm.send("⛔ 일일 손실 한도 - 새 진입 차단",
                              f"계좌 {number}: 오늘 손실 {pct:.1f}%\n{until.strftime('%m/%d %H:%M')}까지 새로 들어가는 포지션은 바로 청산됩니다. "
                              f"지금 포지션은 그대로 둡니다. (문구로 풀 수 없음)\n한도: {limits}{pend_txt}",
                              '{"type":"daily_loss_block","account_number":"%s"}' % number)

            if st.get("stage", 0) >= 3 and close_tries < 5 and await asyncio.to_thread(lambda: bool(mt5.positions_get() or mt5.orders_get())):
                close_tries += 1
                nc, nf = await asyncio.to_thread(_cancel_pending_sync, mt5)     # 먼저 대기 주문 - 청산하는 사이 체결되지 않게
                closed, failed = await asyncio.to_thread(_close_all_sync, mt5)
                failed = failed + [f"주문 취소 {x}" for x in nf]
                after = await asyncio.to_thread(mt5.account_info)
                eq = after.equity if after else info.equity
                msg = (f"계좌 {number}: 오늘 손실 {pct:.1f}%로 청산 한도를 넘어 포지션 {closed}개를 청산"
                       + (f", 대기 주문 {nc}개를 취소" if nc else "") + "했습니다.\n"
                       f"평가금 {eq:,.2f} · {until.strftime('%m/%d %H:%M')}까지 거래 잠금 (문구로 풀 수 없음)")
                if failed:
                    msg += f"\n청산 실패 {len(failed)}개 - 다시 시도합니다 ({close_tries}/5): " + ", ".join(failed[:5])
                print(f"[loss_limit] {msg}")
                if close_tries == 1 or not failed or close_tries == 5:
                    _fcm.send("🛑 일일 손실 한도 - 전부 청산", msg,
                              '{"type":"daily_loss_close","account_number":"%s"}' % number)

            if _time.time() - saved_at >= 10:     # 화면 표시용 손실률은 10초마다 저장
                LL.write_state(aid, st)
                saved_at = _time.time()
        except Exception as e:
            print(f"[loss_limit] account={aid} 오류: {e}")
        await asyncio.sleep(LOSS_POLL_SEC)


# ── 손절 없는 포지션 자동청산 (services/nosl_guard.py) ─────────────────
async def _nosl_guard_loop(mt5, account_row):
    """한 종목의 SL 없는 포지션 손실이 잔고의 N% 를 넘으면 🔴 알림 + 카운트다운 → 안 누르면 그 포지션만 청산"""
    from services import nosl_guard as NG
    import time as _time

    aid, number = account_row.id, account_row.account_number
    while True:
        try:
            c = NG.cfg()
            if not c["enabled"]:
                if NG.read_state(aid):
                    NG.write_state(aid, {})                     # 끄면 진행 중인 카운트다운도 없앰
                await asyncio.sleep(LOSS_POLL_SEC)
                continue
            info = await asyncio.to_thread(mt5.account_info)
            pos = await asyncio.to_thread(mt5.positions_get)
            if info is None or pos is None:
                await asyncio.sleep(LOSS_POLL_SEC)
                continue
            st = NG.read_state(aid)
            before = json.dumps(st, sort_keys=True, default=str)
            acts = NG.step_once(st, NG.groups(pos), float(info.balance), _time.time(), c)
            if json.dumps(st, sort_keys=True, default=str) != before:
                NG.write_state(aid, st)
            for a in acts:
                kind, sym = a[0], a[1]
                if kind == "ask":
                    title, body, _ = NG.ask_text(number, sym, a[2], a[3], c)
                    print(f"[nosl] {number} {sym} 손실 {a[2]:.1f}% - {c['countdown_sec']}초 카운트다운")
                    _fcm.send(title, body, '{"type":"nosl_guard","account_number":"%s"}' % number, buttons=NG.buttons(aid, sym))
                elif kind == "close":
                    n, failed = await asyncio.to_thread(_close_tickets_sync, mt5, a[3]["tickets"], NG.NOSL_MAGIC, "no-SL guard")
                    why = "🗡 지금 청산 버튼" if a[4] == "now" else f"{c['countdown_sec']}초 동안 응답 없음"
                    print(f"[nosl] {number} {sym} 청산 {n}개 ({why}) 실패 {failed}")
                    _fcm.send(f"🧯 손절 없는 포지션 청산 · {sym}",
                              f"계좌 {number}: {sym} SL 없는 포지션 {n}개 청산 · 손실 약 {a[2]:.1f}% ({why})"
                              + (f"\n⚠️ 청산 실패 {len(failed)}개: " + ", ".join(failed[:3]) + " - MT5 에서 직접 확인하세요" if failed else ""),
                              '{"type":"nosl_result","account_number":"%s"}' % number)
                elif kind == "keep":
                    _fcm.send(f"✋ {sym} 이번엔 버팁니다",
                              f"계좌 {number}: 손실이 {a[2]:g}% 에 닿으면 다시 묻습니다. 지금이라도 SL 을 걸어 두세요.",
                              '{"type":"nosl_result","account_number":"%s"}' % number)
                elif kind == "cancel":
                    _fcm.send(f"✅ {sym} 자동청산 취소",
                              f"계좌 {number}: " + (f"손실이 {a[2]:.1f}% 로 줄어 청산하지 않습니다." if a[2] else
                                                   "SL 없는 포지션이 없어져(청산 · SL 설정) 카운트다운을 멈춥니다."),
                              '{"type":"nosl_result","account_number":"%s"}' % number)
        except Exception as e:
            print(f"[nosl] account={aid} 오류: {e}")
        await asyncio.sleep(LOSS_POLL_SEC)


# ── 물타기 차단 (services/no_avg.py) ─────────────────────────────────
NOAVG_POLL_SEC = 1


_KTR_CACHE: dict = {}                                    # (종목, 시간봉) → (구한 시각, KTR)


def _ktr_sync(mt5, symbol: str, tf: str) -> float | None:
    """지금 장의 KTR (구간매매와 같은 계산) - 5분 동안 기억"""
    import time as _time
    from services import grid as G
    from api.worker.worker_chart import _TF_NAMES, _fetch_rates
    k = (symbol, tf)
    hit = _KTR_CACHE.get(k)
    if hit and _time.time() - hit[0] < 300:
        return hit[1]
    val = None
    try:
        now = datetime.now(KST)
        sid = G.current_session(now)
        opened = G.session_open(sid, now)
        start, end = G._window([opened], tf, now)
        rows = _fetch_rates(mt5, symbol, getattr(mt5, _TF_NAMES[G.TIMEFRAMES[tf][0]]),
                            start.astimezone(timezone.utc), end.astimezone(timezone.utc))
        cs = sorted(({"t": r["time"], "h": r["high"], "l": r["low"]} for r in rows), key=lambda c: c["t"])
        val = float(G._ktr_from(cs, sid, opened, tf, "mt5")["ktr"]) or None
    except Exception as e:
        print(f"[no-avg] {symbol} KTR 못 구함: {getattr(e, 'detail', e)}")
    _KTR_CACHE[k] = (_time.time(), val)
    return val


def _no_avg_once_sync(mt5, seen: set[int], st: dict, enabled: bool, now_ts: float) -> list[tuple[dict, str | None]]:
    """새 포지션을 보고 물타기 차단 - [(할 일 정보, 청산 실패 설명|None)]. 꺼져 있으면 본 것만 기억
    st: {"allowed", "lock"} (services/no_avg.decide) + {"pending": {티켓: 할 일}, "tries": {티켓: 횟수}} (청산 다시 시도)"""
    from services import no_avg as NA, symbols as SY, size_rule as SR
    pos = mt5.positions_get()
    if pos is None:
        return []
    live = {p.ticket for p in pos}
    seen &= live                                         # 닫힌 건 잊음
    pend, tries = st.setdefault("pending", {}), st.setdefault("tries", {})
    for t in [t for t in pend if t not in live]:
        pend.pop(t, None)
        tries.pop(t, None)
    new = live - seen - set(pend)
    if not enabled:
        seen |= live
        pend.clear()
        tries.clear()
        return []
    rows: list[dict] = list(pend.values())
    if new:
        c = NA.cfg()
        ctx: dict = {"size_pct": SR.cfg()["pct"]}
        info = mt5.account_info()
        ctx["balance"] = float(info.balance) if info is not None else 0.0
        ticks = {}
        for sym in {p.symbol for p in pos if p.ticket in new}:
            t = mt5.symbol_info_tick(sym)
            if t is not None:
                ticks[sym] = (float(t.bid), float(t.ask))
            si = mt5.symbol_info(sym)
            g = SY.group_of(sym)
            ctx[sym] = {"group": g["key"] if g else None, "digits": int(getattr(si, "digits", 2) or 2),
                        "cs": float(getattr(si, "trade_contract_size", 0) or 0) or None,
                        "ktr": _ktr_sync(mt5, sym, c["ktr_tf"]) if c["ktr_on"] else None}
        rows += NA.decide(list(pos), new, ticks, ctx, c, st, now_ts)
    seen |= new
    out = []
    for h in rows:
        if h["act"] != "close":
            out.append((h, None))
            continue
        n, failed = _close_tickets_sync(mt5, [h["ticket"]], NA.NOAVG_MAGIC, "no averaging down", skip_sl=False)
        if n:
            out.append((h, None))
            pend.pop(h["ticket"], None)
            tries.pop(h["ticket"], None)
        else:
            k = tries.get(h["ticket"], 0) + 1
            tries[h["ticket"]] = k
            if k < 3:
                pend[h["ticket"]] = h                    # 다음 확인 때 다시 (판단은 그대로)
            else:
                out.append((h, "; ".join(failed)[:150] or "알 수 없음"))
                pend.pop(h["ticket"], None)
                tries.pop(h["ticket"], None)
    return out


async def _no_avg_loop(mt5, account_row):
    """같은 종목 · 같은 방향이 손실 중일 때 직접 한 새 진입 막기 (켜 둔 사람만 - 세부 기준은 services/no_avg.py)"""
    from services import no_avg as NA
    import time as _time

    aid, number = account_row.id, account_row.account_number
    seen: set[int] = set()
    st: dict = {}
    first = True
    while True:
        try:
            on = NA.cfg()["enabled"] and not first      # 워커가 막 켜졌을 때 있던 포지션은 건드리지 않음
            res = await asyncio.to_thread(_no_avg_once_sync, mt5, seen, st, on, _time.time())
            first = False
            if res:
                c = NA.cfg()
                for h, failed in res:
                    title, body = NA.text(number, h, c, failed)
                    print(f"[no-avg] {number} {h['symbol']} {h['side']} {h['vol']} #{h['ticket']} {h['kind']} {h['act']}"
                          + (f" 실패 {failed}" if failed else ""))
                    _fcm.send(title, body, '{"type":"no_avg","account_number":"%s"}' % number)
        except Exception as e:
            print(f"[no-avg] account={aid} 오류: {e}")
        await asyncio.sleep(NOAVG_POLL_SEC)


# ── 자동 손절 (services/auto_sl.py) ─────────────────────────────────
def _auto_sl_once_sync(mt5, aid: int, number: str, c: dict, st: dict, now: float) -> list[tuple]:
    """SL 없는 포지션에 SL 걸기 (동기 - to_thread 로 부름). 알림 목록 [(제목, 내용)] 을 돌려줌"""
    from services import auto_sl as AS
    if c.get("mode") == "group":
        return _auto_sl_group_sync(mt5, aid, number, c, st, now)
    out = []
    info = mt5.account_info()
    pos = mt5.positions_get()
    if info is None or pos is None:
        return out
    live = {str(p.ticket) for p in pos}
    for k in [k for k in st if k not in live]:              # 닫힌 포지션 기록은 지움
        st.pop(k, None)
    atr_cache: dict[str, float | None] = {}

    def _lpu(p) -> float:
        """가격이 1 만큼 반대로 갈 때 이 포지션 손실 (계좌 통화)"""
        b = p.type == mt5.POSITION_TYPE_BUY
        o = float(p.price_open)
        pr = mt5.order_calc_profit(mt5.ORDER_TYPE_BUY if b else mt5.ORDER_TYPE_SELL, p.symbol, float(p.volume), o, o - 1 if b else o + 1)
        return abs(pr) if pr else 0.0

    # 같은 종목 · 같은 방향 묶음의 지금 위험 (SL 있는 포지션만) - 새 SL 은 남은 한도 안에서
    groups: dict[tuple, list] = {}
    if c.get("group_pct"):
        for p in pos:
            if p.sl:
                b = p.type == mt5.POSITION_TYPE_BUY
                groups.setdefault((p.symbol, b), []).append((b, float(p.price_open), float(p.sl), _lpu(p)))
    for p in sorted(pos, key=lambda x: x.time_msc if hasattr(x, "time_msc") else x.time):
        k = str(p.ticket)
        if p.sl:                                            # 이미 SL 있음 (직접 걸었거나 우리가 걸었음)
            if k in st:
                st[k]["done"] = True
            continue
        rec = st.setdefault(k, {"seen": now, "tries": 0, "next": 0, "done": False})
        if rec.get("done") or now - rec["seen"] < c["delay_sec"] or now < rec.get("next", 0) or rec["tries"] >= AS.MAX_TRIES:
            continue
        sym = p.symbol
        si = mt5.symbol_info(sym)
        if si is None:
            continue
        if sym not in atr_cache:
            atr_cache[sym] = AS.atr14(mt5.copy_rates_from_pos(sym, mt5.TIMEFRAME_H1, 1, 16))
        atr = atr_cache[sym]
        if not atr:
            continue
        is_buy = p.type == mt5.POSITION_TYPE_BUY
        # 가격이 ATR 만큼 반대로 갈 때 손실 → 1 당 손실
        o = float(p.price_open)
        pr = mt5.order_calc_profit(mt5.ORDER_TYPE_BUY if is_buy else mt5.ORDER_TYPE_SELL, sym, float(p.volume), o, o - atr if is_buy else o + atr)
        lpu = abs(pr) / atr if pr else 0.0
        gap = (getattr(si, "trade_stops_level", 0) or 0) * si.point + 2 * si.point
        other = AS.group_risk(groups.get((sym, is_buy), []))
        pl = AS.plan(is_buy, o, float(p.price_current), atr, lpu, float(info.balance), c, gap, other)
        side = "BUY" if is_buy else "SELL"
        head = f"{sym} {side} {p.volume:g}lot"
        if pl["sl"] is None:
            rec["done"] = True
            out.append((f"🛡 자동 손절 못 걸었음 · {sym}",
                        f"계좌 {number}: {head} 진입가 {o:.{si.digits}f} - 이미 자동 손절 거리({pl['dist']:.{si.digits}f})보다 더 손실 중이라 "
                        "걸면 바로 청산됩니다. 직접 SL 을 거세요. (/손절없음 이 켜져 있으면 손실 한도에서 청산)"))
            continue
        sl = round(pl["sl"], si.digits)
        res = mt5.order_send({"action": mt5.TRADE_ACTION_SLTP, "symbol": sym, "position": p.ticket, "sl": sl, "tp": p.tp})
        rec["tries"] += 1
        if res is not None and res.retcode == mt5.TRADE_RETCODE_DONE:
            rec["done"] = True
            loss = lpu * pl["dist"]
            pct = loss / info.balance * 100 if info.balance > 0 else 0
            body = (f"계좌 {number}: {head} 진입 {o:.{si.digits}f} → SL {sl:.{si.digits}f} "
                    f"(거리 {pl['dist']:.{si.digits}f} = ATR {atr:.{si.digits}f} 의 {pl['dist'] / atr:.1f}배{KN.x(pl['dist'], sym)} · 닿으면 약 -{loss:,.2f} · 잔고의 {pct:.1f}%)")
            if pl["capped"]:
                body += f"\n잔고 {c['max_pct']:g}% 한도 때문에 ATR × {c['atr_k']:g}{KN.x(c['atr_k'] * atr, sym)} 보다 좁혔어요."
            if c.get("group_pct"):
                groups.setdefault((sym, is_buy), []).append((is_buy, o, sl, lpu))
                tot = AS.group_risk(groups[(sym, is_buy)])
                body += (f"\n{sym} {side} 묶음 합계 위험 -{tot:,.2f} (잔고의 {tot / info.balance * 100:.1f}% · 한도 {c['group_pct']:g}%)"
                         if info.balance > 0 else "")
                if pl.get("over"):
                    body += ("\n🛑 합계 위험 한도를 넘었어요 - 이미 든 포지션들의 SL 만으로 한도가 거의 찼습니다. "
                             "더 들어가지 마세요. (SL 은 바로 털리지 않게 ATR × 0.25" + KN.x(0.25 * atr, sym) + " 에 걸었어요)")
                elif pl.get("grouped"):
                    body += f"\n합계 {c['group_pct']:g}% 한도 때문에 이 포지션 SL 을 좁혔어요."
            if pl["small"]:
                body += (f"\n⚠️ 랏이 너무 커요 - SL 이 ATR 의 {pl['dist'] / atr:.1f}배{KN.x(pl['dist'], sym)}밖에 안 돼서 잡음에 털리기 쉬워요. "
                         f"ATR × {c['atr_k']:g}{KN.x(c['atr_k'] * atr, sym)} 를 버티려면 {p.volume * pl['dist'] / (c['atr_k'] * atr):.2f}lot 이하가 맞아요.")
            out.append((f"🛡 자동 손절 걸었음 · {sym}", body))
        else:
            rec["next"] = now + AS.RETRY_SEC
            why = f"retcode {res.retcode}: {res.comment}" if res is not None else str(mt5.last_error())
            if rec["tries"] >= AS.MAX_TRIES:
                out.append((f"🛡 자동 손절 실패 · {sym}", f"계좌 {number}: {head} SL {sl} 를 {AS.MAX_TRIES}번 걸어 봤지만 실패 ({why}). 직접 SL 을 거세요."))
    return out


def _auto_sl_group_sync(mt5, aid: int, number: str, c: dict, st: dict, now: float) -> list[tuple]:
    """묶음 손절 - 같은 종목 · 같은 방향 묶음 전체에 손절 가격 하나 (닿으면 묶음 손실 = 잔고 합계 %)
    서버가 건 SL(mine)만 옮기고, 직접 건 SL 은 그대로 두고 그 위험을 먼저 뺌. 알림 목록 [(제목, 내용)]"""
    from services import auto_sl as AS
    out = []
    info = mt5.account_info()
    pos = mt5.positions_get()
    if info is None or pos is None or info.balance <= 0 or not c.get("group_pct"):
        return out
    g = st.setdefault("_g", {})
    mine, seen, warn, fail = (g.setdefault(k, {}) for k in ("mine", "seen", "warn", "fail"))
    live = {str(p.ticket) for p in pos}
    for d in (mine, seen, fail):
        for k in [k for k in d if k not in live]:
            d.pop(k, None)
    for k in [k for k in st if k != "_g"]:                  # 개별 모드 기록은 정리
        st.pop(k, None)
    budget_all = c["group_pct"] / 100 * float(info.balance)

    def _lpu(p) -> float:
        b = p.type == mt5.POSITION_TYPE_BUY
        o = float(p.price_open)
        pr = mt5.order_calc_profit(mt5.ORDER_TYPE_BUY if b else mt5.ORDER_TYPE_SELL, p.symbol, float(p.volume), o, o - 1 if b else o + 1)
        return abs(pr) if pr else 0.0

    groups: dict[tuple, list] = {}
    for p in pos:
        k = str(p.ticket)
        seen.setdefault(k, now)
        groups.setdefault((p.symbol, p.type == mt5.POSITION_TYPE_BUY), []).append(p)

    for (sym, is_buy), ps in groups.items():
        si = mt5.symbol_info(sym)
        if si is None:
            continue
        pt = si.point or 0.01
        side = "매수" if is_buy else "매도"
        gk = f"{sym}:{'B' if is_buy else 'S'}"
        managed, fixed_risk = [], 0.0
        for p in ps:
            k = str(p.ticket)
            ours = k in mine and p.sl and abs(float(p.sl) - mine[k]) <= 3 * pt
            if p.sl and not ours:                            # 직접 건 SL - 그대로, 그 위험만 셈
                mine.pop(k, None)
                fixed_risk += max(0.0, (float(p.price_open) - float(p.sl)) * (1 if is_buy else -1) * _lpu(p))
            else:
                managed.append(p)
        if not managed:
            continue
        if any(not p.sl and now - seen[str(p.ticket)] < c["delay_sec"] for p in managed):
            continue                                          # 방금 들어온 포지션 - 직접 SL 걸 시간을 줌
        budget = budget_all - fixed_risk
        vol = sum(float(p.volume) for p in ps)
        head = f"계좌 {number}: {sym} {side} {len(ps)}개 · {vol:g}lot"
        if budget <= 0:
            if now - warn.get(gk, 0) >= 600:
                warn[gk] = now
                out.append((f"🛑 묶음 손절 한도 다 씀 · {sym}",
                            f"{head}\n직접 건 SL 들의 위험(-{fixed_risk:,.2f})만으로 잔고의 {c['group_pct']:g}% 한도가 찼어요. "
                            "SL 없는 포지션에 걸 여유가 없습니다. 더 들어가지 마세요."))
            continue
        items = [(float(p.price_open), _lpu(p)) for p in managed]
        stop = AS.group_stop(is_buy, items, budget)
        now_px = float(managed[0].price_current)
        gap = (getattr(si, "trade_stops_level", 0) or 0) * pt + 2 * pt
        if stop is None or (is_buy and now_px - stop <= gap) or (not is_buy and stop - now_px <= gap):
            if now - warn.get(gk, 0) >= 600:                 # 10분에 한 번만
                warn[gk] = now
                cur = -sum((now_px - o) * (1 if is_buy else -1) * l for o, l in items) + fixed_risk
                out.append((f"🛑 묶음 손절 자리 지남 · {sym}",
                            f"{head}\n묶음 손실이 이미 잔고의 {cur / info.balance * 100:.1f}% (한도 {c['group_pct']:g}%) - "
                            "손절 가격을 지나서 걸 수 없어요. 직접 정리하세요. 더 들어가지 마세요."))
            continue
        stop = round(stop, si.digits)
        todo = [p for p in managed if not p.sl or abs(float(p.sl) - stop) > 3 * pt]
        if not todo:
            continue
        ok = bad = 0
        why = ""
        for p in todo:
            k = str(p.ticket)
            if fail.get(k, 0) >= AS.MAX_TRIES:
                bad += 1
                continue
            res = mt5.order_send({"action": mt5.TRADE_ACTION_SLTP, "symbol": sym, "position": p.ticket, "sl": stop, "tp": p.tp})
            if res is not None and res.retcode == mt5.TRADE_RETCODE_DONE:
                mine[k] = stop
                fail.pop(k, None)
                ok += 1
            else:
                fail[k] = fail.get(k, 0) + 1
                bad += 1
                why = f"retcode {res.retcode}: {res.comment}" if res is not None else str(mt5.last_error())
        if ok:
            room = abs(now_px - stop)
            step_loss = sum(l for _, l in items)              # 가격 1 당 묶음 손실
            body = (f"{head}\n손절 가격 {stop:.{si.digits}f} (묶음 전체에 같이)\n"
                    f"닿으면 묶음 손실 약 -{budget_all:,.2f} (잔고의 {c['group_pct']:g}%)\n"
                    f"지금 가격에서 {room:.{si.digits}f} 남음 · 1 움직일 때 -{step_loss:,.2f}")
            if fixed_risk > 0:
                body += f"\n직접 건 SL 위험 -{fixed_risk:,.2f} 을 먼저 뺐어요."
            if room <= 0.25 * max(max(abs(o - stop) for o, _ in items), pt * 10):
                body += "\n⚠️ 손절까지 얼마 안 남았어요 - 더 들어가면 손절이 더 가까워집니다."
            out.append((f"🛡 묶음 손절 · {sym} {side}", body))
        if bad and why and all(fail.get(str(p.ticket), 0) >= AS.MAX_TRIES for p in todo if str(p.ticket) not in mine):
            if now - warn.get(gk + ":f", 0) >= 600:
                warn[gk + ":f"] = now
                out.append((f"🛡 묶음 손절 실패 · {sym}", f"{head}\n손절 {stop} 를 {AS.MAX_TRIES}번 걸어 봤지만 실패 ({why}). 직접 SL 을 거세요."))
    return out


async def _auto_sl_loop(mt5, account_row):
    """SL 없이 진입하면 진입 직후 ATR × 배수 (잔고 % 한도) 거리에 SL 을 걸어 줌"""
    from services import auto_sl as AS
    import time as _time

    aid, number = account_row.id, account_row.account_number
    while True:
        try:
            c = AS.cfg()
            if c["enabled"]:
                st = AS.read_state(aid)
                before = json.dumps(st, sort_keys=True)
                msgs = await asyncio.to_thread(_auto_sl_once_sync, mt5, aid, number, c, st, _time.time())
                if json.dumps(st, sort_keys=True) != before:
                    AS.write_state(aid, st)
                for title, body in msgs:
                    print(f"[auto-sl] {number} {title}")
                    _fcm.send(title, body, '{"type":"auto_sl","account_number":"%s"}' % number)
        except Exception as e:
            print(f"[auto-sl] account={aid} 오류: {e}")
        await asyncio.sleep(LOSS_POLL_SEC)


# ── 이익 중 자동 스탑 - 본절 이동 + 트레일링 (services/trail_sl.py) ──────────
def _trail_once_sync(mt5, aid: int, number: str, c: dict, st: dict, now: float) -> list[tuple]:
    """모든 포지션: +1R 이면 SL 을 본절로, 그 뒤 최고(최저)가 - ATR × k 를 따라감 (이익 쪽으로만). 알림 [(제목, 내용)]"""
    from services import auto_sl as AS, trail_sl as TS
    out = []
    pos = mt5.positions_get()
    if pos is None:
        return out
    live = {str(p.ticket) for p in pos}
    for k in [k for k in st if k not in live]:              # 닫힌 포지션 기록은 지움
        st.pop(k, None)
    atr_cache: dict[str, float | None] = {}
    for p in pos:
        sym = p.symbol
        if str(getattr(p, "comment", "") or "").startswith("MA120"):   # 🧱 120이평 구간은 익절 · 손절이 정해져 있어서 트레일링 안 함
            continue
        if sym not in atr_cache:
            atr_cache[sym] = AS.atr14(mt5.copy_rates_from_pos(sym, mt5.TIMEFRAME_H1, 1, 16))
        atr = atr_cache[sym]
        si = mt5.symbol_info(sym)
        if not atr or si is None:
            continue
        is_buy = p.type == mt5.POSITION_TYPE_BUY
        o, cur, sl = float(p.price_open), float(p.price_current), float(p.sl or 0)
        k = str(p.ticket)
        rec = st.get(k)
        if rec is None:                                     # 처음 봄 - R 정하기 (손실 쪽 SL 거리 · 없으면 ATR × k)
            d = (o - sl) if is_buy else (sl - o)
            rec = st[k] = {"r": d if sl and d > 0 else atr * c["r_atr_k"], "best": None, "be": bool(sl and d <= 0)}
        gap = (getattr(si, "trade_stops_level", 0) or 0) * si.point + 2 * si.point
        if "com1" not in rec:                                # 수수료 (한 번만 읽음) - 이 브로커는 진입할 때 한 번 냄 (나갈 때는 없음)
            try:
                ds = mt5.history_deals_get(position=p.ticket) or []
                rec["com1"] = sum(abs(float(getattr(d, "commission", 0) or 0)) + abs(float(getattr(d, "fee", 0) or 0)) for d in ds)
            except Exception:
                rec["com1"] = 0.0
        be_off = 0.0
        cost = rec.get("com1", 0.0) + max(0.0, -float(getattr(p, "swap", 0) or 0))
        if cost > 0:                                        # 돈 → 가격 거리 (가격 1 움직일 때 이 포지션 손익)
            pr = mt5.order_calc_profit(mt5.ORDER_TYPE_BUY if is_buy else mt5.ORDER_TYPE_SELL, sym, float(p.volume), o, o + 1 if is_buy else o - 1)
            if pr and abs(pr) > 0:
                be_off = cost / abs(pr)
        new, kind = TS.step(is_buy, o, cur, sl, rec, atr, c, gap, be_off)
        if new is None:
            continue
        new = round(new, si.digits)
        if sl and abs(new - sl) < si.point:
            continue
        if rec.get("next", 0) > now:
            continue
        res = mt5.order_send({"action": mt5.TRADE_ACTION_SLTP, "symbol": sym, "position": p.ticket, "sl": new, "tp": p.tp})
        side = "BUY" if is_buy else "SELL"
        if res is not None and res.retcode == mt5.TRADE_RETCODE_DONE:
            was_be = rec.get("be")
            rec["be"], rec["next"] = True, 0
            lock = abs(new - o)
            fee_txt = f" · 수수료 · 스왑 {cost:,.2f} 포함" if cost > 0 else ""
            if not was_be:
                out.append((f"🎯 본절로 옮김 · {sym}",
                            f"계좌 {number}: {sym} {side} {p.volume:g}lot 이익 +{(cur - o) * (1 if is_buy else -1) / rec['r']:.1f}R "
                            f"→ SL {sl:.{si.digits}f} → {new:.{si.digits}f}"
                            + (f" (진입가 + {lock:.{si.digits}f}{fee_txt})" if lock >= si.point else " (본절)")
                            + (f"\n이제 가장 좋았던 가격에서 ATR × {c['trail_k']:g}{KN.x(c['trail_k'] * atr, sym)} 뒤를 따라갑니다" if c["trail_k"] > 0 else "")))
            elif c["notify_trail"]:
                out.append((f"🎯 SL 따라감 · {sym}", f"계좌 {number}: {sym} {side} SL → {new:.{si.digits}f} (진입가에서 {lock:.{si.digits}f} 확보)"))
            print(f"[trail] {number} {sym} #{p.ticket} {kind} SL {sl} → {new}")
        else:
            rec["next"] = now + 30                          # 실패하면 30초 뒤 다시
            why = f"retcode {res.retcode}: {res.comment}" if res is not None else str(mt5.last_error())
            print(f"[trail] {number} {sym} #{p.ticket} SL {new} 실패: {why}")
    return out


async def _trail_loop(mt5, account_row):
    """이익 중 자동 스탑 (본절 이동 · 트레일링) - 2초마다"""
    from services import trail_sl as TS
    import time as _time

    aid, number = account_row.id, account_row.account_number
    while True:
        try:
            c = TS.cfg()
            if c["enabled"]:
                st = TS.read_state(aid)
                before = json.dumps(st, sort_keys=True)
                msgs = await asyncio.to_thread(_trail_once_sync, mt5, aid, number, c, st, _time.time())
                if json.dumps(st, sort_keys=True) != before:
                    TS.write_state(aid, st)
                for title, body in msgs:
                    _fcm.send(title, body, '{"type":"trail_sl","account_number":"%s"}' % number)
        except Exception as e:
            print(f"[trail] account={aid} 오류: {e}")
        await asyncio.sleep(LOSS_POLL_SEC)


# ── 🧱 120이평 구간 익절 관리 (services/grid.py MA120) ────────────────────
#   2개 이상 체결 → 첫 포지션 TP 도 첫 진입가로 (리밋들은 처음부터 첫 진입가) · 포지션이 다 닫혔는데 리밋이 남으면 취소
def _ma120_once_sync(mt5, seen: dict) -> list[str]:
    out = []
    lo, hi = 71_700_000, 71_799_999
    pos = [p for p in (mt5.positions_get() or []) if lo <= p.magic <= hi and str(p.comment or "").startswith("MA120")]
    ords = [o for o in (mt5.orders_get() or []) if lo <= o.magic <= hi and str(o.comment or "").startswith("MA120")]
    by: dict[int, list] = {}
    for p in pos:
        by.setdefault(p.magic, []).append(p)
    orphan = seen.setdefault("_orphan", {})
    for magic, ps in by.items():
        orphan.pop(magic, None)
        if len(ps) < 2:
            continue
        first = min(ps, key=lambda p: (p.time_msc, p.ticket))
        e0 = first.price_open
        si = mt5.symbol_info(first.symbol)
        d = si.digits if si else 2
        for p in ps:
            if abs((p.tp or 0) - e0) > (si.point if si else 0.001) * 0.5:
                r = mt5.order_send({"action": mt5.TRADE_ACTION_SLTP, "symbol": p.symbol, "position": p.ticket,
                                    "sl": p.sl, "tp": round(e0, d)})
                ok = r is not None and r.retcode == mt5.TRADE_RETCODE_DONE
                out.append(f"{p.symbol} #{p.ticket} TP → 첫 진입가 {e0:.{d}f}" + ("" if ok else f" 실패 {getattr(r, 'retcode', '?')}"))
    now = time.time()
    for o in ords:                                            # 그 묶음 포지션이 다 닫힘 (익절 · 손절) → 남은 리밋 취소
        if o.magic in by:
            continue
        t0 = orphan.setdefault(o.magic, now)                  # 포지션 없이 리밋만 남은 게 5초 넘게 계속되면 (주문 넣는 중 · 순서 차이는 기다림)
        if now - t0 < 5:
            continue
        r = mt5.order_send({"action": mt5.TRADE_ACTION_REMOVE, "order": o.ticket})
        ok = r is not None and r.retcode == mt5.TRADE_RETCODE_DONE
        out.append(f"{o.symbol} 리밋 #{o.ticket} 취소" + ("" if ok else f" 실패 {getattr(r, 'retcode', '?')}"))
    live = {o.magic for o in ords}
    for k in [k for k in orphan if k not in live]:
        orphan.pop(k, None)
    return out


async def _ma120_loop(mt5, account_row):
    seen: dict = {}
    while True:
        try:
            for m in await asyncio.to_thread(_ma120_once_sync, mt5, seen):
                print(f"[ma120] {account_row.account_number} {m}")
        except Exception as e:
            print(f"[ma120] 오류: {e}")
        await asyncio.sleep(2)


# ── 증거금 사용률 잠금 (services/margin_lock.py) ──────────────────────
async def _margin_lock_loop(mt5, account_row):
    """사용률이 한도를 넘으면 추가 진입 막기(수동 잠금 칸) · 대기 주문 취소, 내려가면 이 잠금만 풂"""
    from services import margin_lock as ML
    import time as _time

    aid, number = account_row.id, account_row.account_number
    over_since = under_since = None
    last_hold = 0.0
    while True:
        try:
            c = ML.cfg()
            st = ML.read_state(aid)
            info = await asyncio.to_thread(mt5.account_info)
            if info is None:
                await asyncio.sleep(LOSS_POLL_SEC)
                continue
            util = info.margin / info.equity * 100 if info.equity > 0 else 0.0
            t = _time.time()
            if c["enabled"] and util >= c["pct"]:
                over_since = over_since or t
                under_since = None
            elif util < c["pct"] - ML.REARM_PP or not c["enabled"]:
                under_since = under_since or t
                over_since = None
            else:                                              # 한도 근처 (2%p 안) - 지금 상태 유지
                over_since = under_since = None

            if over_since and t - over_since >= ML.CONFIRM_SEC:
                first = not st.get("locked")
                if first or t - last_hold >= 60:                # 넘어 있는 동안 1분마다 잠금 시간을 늘림
                    async with AsyncSessionLocal() as db:
                        mine, until = await ML.hold(db, aid)
                    last_hold = t
                    if first and mine:
                        pend = ""
                        try:
                            nc, nf = await asyncio.to_thread(_cancel_pending_sync, mt5)
                            if nc or nf:
                                pend = f"\n대기 주문 {nc}개 취소" + (f" · 취소 실패 {len(nf)}개: " + ", ".join(nf[:3]) if nf else "")
                        except Exception as e:
                            pend = f"\n⚠️ 대기 주문 취소 오류: {e}"
                        print(f"[margin_lock] {number} 잠금 - 사용률 {util:.1f}% ≥ {c['pct']:g}%")
                        _fcm.send("🔒 증거금 사용률 잠금 - 추가 진입 차단",
                                  f"계좌 {number}: 증거금 사용률 {util:.0f}% (한도 {c['pct']:g}%)\n"
                                  f"지금 포지션은 그대로 둡니다. 새로 들어가는 포지션은 바로 청산됩니다.\n"
                                  f"사용률이 {c['pct'] - ML.REARM_PP:g}% 아래로 내려가면 저절로 풀립니다.{pend}",
                                  '{"type":"margin_lock","account_number":"%s"}' % number)
            elif under_since and t - under_since >= ML.CONFIRM_SEC and st.get("locked"):
                async with AsyncSessionLocal() as db:
                    done = await ML.release(db, aid)
                if not done:
                    ML.write_state(aid, {"locked": False})     # 다른 잠금으로 바뀌었음 - 기록만 정리
                print(f"[margin_lock] {number} 풀림 - 사용률 {util:.1f}%")
                _fcm.send("🔓 증거금 사용률 잠금 풀림",
                          f"계좌 {number}: 증거금 사용률 {util:.0f}% - 다시 진입할 수 있습니다." if c["enabled"]
                          else f"계좌 {number}: 증거금 잠금을 꺼서 풀었습니다.",
                          '{"type":"margin_unlock","account_number":"%s"}' % number)
        except Exception as e:
            print(f"[margin_lock] account={aid} 오류: {e}")
        await asyncio.sleep(LOSS_POLL_SEC)


# ── 양방향 손절 잠금 (services/whipsaw_lock.py) ─────────────────────
WHIPSAW_POLL_SEC = 5


def _recent_closes_sync(mt5, hours: int) -> list[tuple[float, str, float, str]]:
    """최근 hours 시간 안의 청산 [(실제 시각 epoch, 포지션 방향 'b'|'s', 손익, 종목)]
    잠금 강제청산(EA 990099) · 일일 손실 한도 청산(990098)은 직접 한 매매가 아니라서 뺌"""
    from services.trade_lock_service import broker_wallclock_to_kst
    now_kst = datetime.now(KST)

    def to_broker(kst_dt: datetime) -> datetime:
        utc_dt = kst_dt.astimezone(timezone.utc)
        return utc_dt + timedelta(hours=Mt5Client._get_broker_offset(utc_dt))

    deals = mt5.history_deals_get(to_broker(now_kst - timedelta(hours=hours)), to_broker(now_kst + timedelta(minutes=5)))
    out = []
    for d in deals or []:
        if d.entry not in (1, 2) or int(getattr(d, "magic", 0) or 0) in (990099, 990098, 990096):
            continue
        if d.type not in (0, 1):                      # 매수 · 매도 체결만 (입출금 등 제외)
            continue
        wall = datetime.fromtimestamp(d.time, timezone.utc).replace(tzinfo=None)
        t = broker_wallclock_to_kst(wall).timestamp()
        side = "b" if d.type == 1 else "s"            # 매도 체결로 닫힘 = 매수 포지션
        out.append((t, side, float(d.profit + d.swap + d.commission), d.symbol))
    return out


async def _whipsaw_loop(mt5, account_row):
    """매수 손절 뒤 매도 손절(또는 반대)이 나오면 정한 시간 동안 풀 수 없게 잠금. 시간이 지나면 정기 재확인 문구로"""
    from services import whipsaw_lock as WL
    import time as _time

    aid, number = account_row.id, account_row.account_number
    side_kr = {"b": "매수", "s": "매도"}
    while True:
        try:
            c = WL.cfg()
            st = WL.read_state(aid)
            now = datetime.now(KST)
            if st.get("locked") and datetime.fromisoformat(st["until"]) <= now:
                st["locked"] = False
                WL.write_state(aid, st)
                print(f"[whipsaw] {number} 잠금 시간 끝")
                async with AsyncSessionLocal() as db:
                    lk = await db.scalar(select(TradeLock).where(TradeLock.account_id == aid))
                still = lk is not None and lk.manual_lock_until is not None and lk.manual_lock_until.replace(tzinfo=KST) > now + timedelta(minutes=1)
                if not still:      # 그사이 더 긴 수동 · 손실 한도 잠금이 걸렸으면 조용히
                    _fcm.send("🔓 양방향 손절 잠금 끝",
                              f"계좌 {number}: 풀 수 없는 시간이 끝났습니다. 이제 확인 문구를 입력하면 거래할 수 있습니다.\n"
                              f"들어가기 전에 지금이 방향이 보이는 장인지 먼저 확인하세요.",
                              '{"type":"trade_lock_whipsaw_end","account_number":"%s"}' % number)
            if c["enabled"]:
                closes = await asyncio.to_thread(_recent_closes_sync, mt5, c["lookback_hours"])
                info = await asyncio.to_thread(mt5.account_info)
                min_loss = float(info.balance) * WL.MIN_LOSS_PCT / 100 if info is not None else 0.0
                hit = WL.detect(closes, c["lookback_hours"] * 3600, _time.time(), min_loss)
                if hit is not None:
                    a, b = hit
                    key = round(b["t"])
                    if st.get("key") != key:
                        until = datetime.fromtimestamp(b["t"], KST) + timedelta(minutes=c["minutes"])
                        st = {**st, "key": key}
                        if until > now:
                            async with AsyncSessionLocal() as db:
                                mine, real_until = await WL.lock(db, aid, until)
                            if mine:
                                st.update(locked=True, until=until.isoformat(), since=now.isoformat())
                            print(f"[whipsaw] {number} {side_kr[a['side']]} 손절 {a['pnl']:.2f} → {side_kr[b['side']]} 손절 {b['pnl']:.2f}"
                                  f" - {real_until:%H:%M}까지 잠금" + ("" if mine else " (이미 더 긴 잠금)"))
                            def line(e):
                                n = f" {e['n']}건" if e["n"] > 1 else ""
                                return f"{datetime.fromtimestamp(e['t'], KST):%H:%M} {side_kr[e['side']]}{n} {'·'.join(e['syms'])} {e['pnl']:+,.2f}"
                            _fcm.send("🔒 양방향 손절 잠금",
                                      f"계좌 {number}: 방향을 바꿔 연달아 손절했습니다.\n{line(a)}\n{line(b)}\n\n"
                                      f"방향이 계속 바뀌는 흔들리는 장일 수 있습니다. "
                                      + (f"{real_until:%H:%M}까지 {c['minutes']}분 동안 새로 들어가는 포지션은 바로 청산됩니다 (문구로 풀 수 없음). "
                                         if mine else f"이미 {real_until:%m/%d %H:%M}까지 잠겨 있습니다. ")
                                      + "그 뒤에는 확인 문구를 입력해야 거래할 수 있습니다.\n지금 포지션은 그대로 둡니다.",
                                      '{"type":"trade_lock_whipsaw","account_number":"%s"}' % number)
                        WL.write_state(aid, st)
        except Exception as e:
            print(f"[whipsaw] account={aid} 오류: {e}")
        await asyncio.sleep(WHIPSAW_POLL_SEC)


def _remember_chart_symbol(mt5, account_row) -> None:
    """MT5 시작 차트(tradeLock EA가 붙는 차트)에 쓸 종목을 이 계좌의 실제 종목 이름으로 기록.
    브로커마다 금 종목 이름이 달라서(XAUUSD / XAUUSD+ / GOLD) 없는 이름을 넣으면 차트가 안 열리고 EA도 안 붙는다.
    다음에 MT5를 띄울 때 util/generate_terminal_configs.py 가 읽어 씀 (data/chart_symbols.json)."""
    import json
    import os
    from services import symbols as sym_groups
    from util.generate_terminal_configs import GenerateTerminalConfig
    account_number = account_row.account_number
    all_syms = list(mt5.symbols_get() or [])
    names = [s.name for s in all_syms]
    if not names:
        return
    default = GenerateTerminalConfig._chart_symbol(account_row.broker)
    if default in names:
        pick = default            # 지금 쓰는 이름이 있으면 그대로 (바꾸면 예전 차트 정리 규칙이 어긋남)
    else:
        visible = [s.name for s in all_syms if getattr(s, "visible", False)]
        gold = [n for n in names if (sym_groups.group_of(n) or {}).get("key") == "gold"]
        pick = next((n for n in gold if n in visible), None) or (gold[0] if gold else (visible or names)[0])
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "data", "chart_symbols.json")
    try:
        data = json.load(open(path, encoding="utf-8"))
    except (OSError, ValueError):
        data = {}
    if data.get(str(account_number)) == pick:
        return
    data[str(account_number)] = pick
    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = path + f".{os.getpid()}.tmp"
    json.dump(data, open(tmp, "w", encoding="utf-8"), ensure_ascii=False, indent=2)
    os.replace(tmp, path)
    print(f"[worker] {account_number} 시작 차트 종목: {pick}")


@asynccontextmanager
async def lifespan(app: FastAPI):
    init_firebase()  # 이 워커 프로세스 안에서 최초 1회만 실행됨 (lru_cache)
    
    await init_db.init_db()

    import MetaTrader5 as mt5
    global _mt5
    _mt5 = mt5

    # config.ini(작업 스케줄러가 실행)가 이미 로그인/AutoTrading/EA부착을 끝내놓은
    # 상태라고 가정. login/password/server를 다시 넘기면 이미 인증된 세션에
    # 재인증을 강제로 트리거해서 재접속 충돌(retcode 10027류)이 날 수 있으므로
    # path만 사용해서 "이미 떠있는 터미널에 붙기"만 한다.
    ok = False

    for attempt in range(30):
        ok = await asyncio.to_thread(mt5.initialize, path=_terminal_path)

        if ok:
            break

        print(f"[worker] account={_account_id} 터미널 준비 대기중... ({attempt+1}/30)")

        await asyncio.sleep(2)

    if not ok:
        raise RuntimeError(f"MT5 연결 실패 (account_id={_account_id}): {mt5.last_error()}")

    print(f"[worker] account={_account_id} MT5 연결 성공")

    async with AsyncSessionLocal() as db:
        result = await db.execute(
            select(Account)
            .options(selectinload(Account.broker))
            .where(Account.id == _account_id)
        )

        account_row = result.scalar_one_or_none()

    if account_row is None:
        raise RuntimeError(f"DB에 account_id={_account_id} 계좌가 없습니다.")

    # app.state에 셋 다 넣어야 함 (mt5, mt5_client, account_row)
    app.state.mt5 = mt5
    app.state.mt5_client = Mt5Client()
    app.state.fcm = _fcm
    app.state.account_row = account_row

    try:
        _remember_chart_symbol(mt5, account_row)
    except Exception as e:
        print(f"[worker] account={_account_id} 시작 차트 종목 기록 실패: {e}")

    watch_task = asyncio.create_task(_lock_watch_loop(mt5, account_row.account_number))
    loss_task = asyncio.create_task(_loss_limit_loop(mt5, account_row))
    margin_task = asyncio.create_task(_margin_lock_loop(mt5, account_row))
    nosl_task = asyncio.create_task(_nosl_guard_loop(mt5, account_row))
    autosl_task = asyncio.create_task(_auto_sl_loop(mt5, account_row))
    trail_task = asyncio.create_task(_trail_loop(mt5, account_row))
    ma120_task = asyncio.create_task(_ma120_loop(mt5, account_row))
    whipsaw_task = asyncio.create_task(_whipsaw_loop(mt5, account_row))
    noavg_task = asyncio.create_task(_no_avg_loop(mt5, account_row))
    sltp_task = asyncio.create_task(_sltp_watch_loop(mt5))

    yield

    watch_task.cancel()
    loss_task.cancel()
    margin_task.cancel()
    nosl_task.cancel()
    autosl_task.cancel()
    trail_task.cancel()
    ma120_task.cancel()
    whipsaw_task.cancel()
    noavg_task.cancel()
    sltp_task.cancel()

    await asyncio.to_thread(mt5.shutdown)


app = FastAPI(lifespan=lifespan)

app.include_router(worker_account_router.router)
# 개인용 기능 (파일이 있을 때만 - 공개판에는 없음)
for _name in ("worker_trade_ktr", "worker_trade_report"):
    try:
        app.include_router(importlib.import_module(f"api.worker.{_name}").router)
    except ModuleNotFoundError as _e:
        if _e.name != f"api.worker.{_name}":
            raise
app.include_router(worker_trade.router)
app.include_router(worker_chart.router)
app.include_router(worker_grid.router)

@app.get("/positions")
async def get_positions():
    if _mt5 is None:
        raise HTTPException(503, "MT5 연결 안 됨")
    positions = await asyncio.to_thread(_mt5.positions_get)
    if positions is None:
        return []
    return [
        {
            "ticket": p.ticket, "symbol": p.symbol, "volume": p.volume,
            "type": p.type, "price_open": p.price_open,
            "sl": p.sl, "tp": p.tp, "profit": p.profit,
        }
        for p in positions
    ]


@app.post("/positions/{ticket}/close")
async def close_position(ticket: int):
    if _mt5 is None:
        raise HTTPException(503, "MT5 연결 안 됨")

    def _do_close():
        pos = _mt5.positions_get(ticket=ticket)
        if not pos:
            return None
        p = pos[0]
        order_type = _mt5.ORDER_TYPE_SELL if p.type == 0 else _mt5.ORDER_TYPE_BUY
        tick = _mt5.symbol_info_tick(p.symbol)
        price = tick.bid if p.type == 0 else tick.ask
        request = {
            "action": _mt5.TRADE_ACTION_DEAL, "position": ticket, "symbol": p.symbol,
            "volume": p.volume, "type": order_type, "price": price, "deviation": 30,
        }
        return _mt5.order_send(request)

    result = await asyncio.to_thread(_do_close)
    if result is None:
        raise HTTPException(404, "포지션 없음")
    if result.retcode != _mt5.TRADE_RETCODE_DONE:
        raise HTTPException(400, f"청산 실패: retcode={result.retcode}")
    return {"status": "closed", "ticket": ticket}


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--account-id", type=int, required=True)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--terminal-path", type=str, required=True)
    args = parser.parse_args()
    _account_id = args.account_id
    _terminal_path = args.terminal_path
    uvicorn.run(app, host="127.0.0.1", port=args.port)