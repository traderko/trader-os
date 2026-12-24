# services/telegram_live.py
#
# 텔레그램 "실시간 현황" - 봇 대화방 맨 위에 고정한 메시지 하나를 몇 초마다 고쳐 쓴다.
# (안드로이드 앱의 고정 알림 대신. 고쳐 쓸 때는 알림이 울리지 않음)
#
#   TraderOS 실시간 · 20:31
#   12345678  거래 가능 · 52분 뒤 재확인
#   평가금 10,385.60 · 손익 +385.00
#   증거금 8.9%  ▰▰▱▱▱▱▱▱▱▱  여유 · 강제청산 200%
#   🧈 XAUUSD+  BUY 0.40 @4,466.27  +383.80
#      SL시 -200.20 (3/3) · TP시 +245.00 (1/3)
#   전체 SL·TP시 (종목·방향이 2개 이상일 때)
#      SL 모두 닿으면 -350.00 (-3.4%) → 잔고 9,650.00   (종목 줄 SL · TP 에도 → 잔고)
#
# 같이 하는 일 (봇에게 온 메시지를 2초마다 확인 - getUpdates, 서버가 밖으로만 요청하므로 공유기·Tailscale 설정 불필요):
#   - [🔄 새로고침] 버튼 → 바로 갱신
#   - /start, /id → 이 대화의 chat id를 답장 (관리 화면에 넣을 값)
#   - [🔓 잠금 풀기] 버튼 · /unlock → 웹·EA와 같은 규칙으로 해제: 사유에 맞는 문구를 보여주고,
#     그 문구를 띄어쓰기까지 똑같이 직접 쳐서 답장하면 풀림 (5분 안에, 너무 빨리 오면 붙여넣기로 보고 거절)
#     관리 화면에 등록한 chat id 대화에서만 받음 - 봇을 찾은 다른 사람은 못 풂. 수동 잠금은 여기서도 못 풂
#   - 진입 알림의 [🛑 SL] [🎯 TP] [⚖️ 본전 SL] 버튼 · /pos → 포지션 SL/TP 설정 (가격을 답장으로 입력, 0 이면 해제)
#   - 관리 화면 [chat id 찾기] → 최근 봇에게 말을 건 대화 목록(recent_chats)
#
# 설정: 관리 화면 텔레그램 탭 (data/settings.json 의 telegram.live_enabled / live_interval_sec)
# 상태: data/telegram_live.json (고정 메시지 번호, getUpdates offset) - 서버를 재시작해도 같은 메시지를 이어서 고침

import asyncio
import math
import html
import json
import os
import random
import time
from datetime import datetime

import httpx
from sqlalchemy import select

from db.models.account import Account
from db.models.trade_lock_phrase import TradeLockPhrase
from db.session import AsyncSessionLocal
from services import trade_lock_service as lock_svc
from services.settings_service import telegram_cfg, update_settings
from services.worker_client import worker_get
from services import symbols

STATE_PATH = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "data", "telegram_live.json")
API = "https://api.telegram.org/bot{token}/{method}"
POLL_SEC = 2
LONG_POLL_SEC = 20     # getUpdates 롱 폴링 (이 안에 버튼·메시지가 오면 바로 받음)
FORCE_EDIT_SEC = 60          # 내용이 같아도 이 간격으로는 시각을 갱신
UNLOCK_TTL = 300             # 잠금 풀기 문구를 보여준 뒤 답장을 기다리는 시간(초)
TYPE_SEC_PER_CHAR = 0.15     # 이보다 빨리 온 답장은 붙여넣기로 보고 거절 (한글 직접 입력은 보통 글자당 0.2초 이상)

_REASON = {"restricted_window": "정기 재확인", "consec_loss": "연속 손절", "manual": "수동 잠금"}
_MANUAL_KR = {"loss_limit": "일일 손실 한도 잠금", "margin": "증거금 잠금", "whipsaw": "양방향 손절 잠금"}

recent_chats: list[dict] = []      # 관리 화면 [chat id 찾기] 용
_bg_tasks: set = set()
# 대화방별로 마지막에 올라온 메시지 번호 - "맨 아래 유지" 방식에서 현황이 위로 밀렸는지 판단
latest_message: dict[str, int] = {}


def command_error_text(e: Exception) -> str:
    """명령 처리 실패 답장 - MT5 워커가 꺼졌거나 다시 켜지는 중이면 그렇게 알려 줌"""
    import html as _h
    detail = str(getattr(e, "detail", "") or e or type(e).__name__)
    code = getattr(e, "status_code", None)
    name = type(e).__name__
    if code == 503 or "워커" in detail or "MT5 연결" in detail or name in (
            "ConnectError", "ConnectTimeout", "ReadTimeout", "TimeoutError", "RemoteProtocolError", "ReadError"):
        return ("⚠️ <b>MT5가 꺼져 있거나 다시 켜지는 중이에요</b>\n"
                f"<i>{_h.escape(detail[:150])}</i>\n1~2분 뒤 다시 보내 주세요. (서버 업데이트 · MT5 재시작 직후면 보통 금방 돌아와요)")
    return f"⚠️ 명령을 처리하지 못했어요: <i>{_h.escape(detail[:200])}</i>"


def note_message(chat_id, message_id) -> None:
    """이 대화방에 새 메시지가 올라왔다고 알림 (알림 전송·사용자 메시지 등에서 호출)"""
    try:
        k, m = str(chat_id), int(message_id)
    except (TypeError, ValueError):
        return
    if m > latest_message.get(k, 0):
        latest_message[k] = m
# 관리 화면에 보여줄 봇 연결 상태
status: dict = {"has_token": False, "last_poll_ok": None, "error": None, "bot": None}


def _sym_info(symbol: str):
    """(아이콘, 1랏 1포인트 가치 예비값) - 종목 묶음은 services/symbols.py"""
    g = symbols.group_of(symbol)
    return (g.get("icon") or "•", g.get("point")) if g else ("•", None)


def _point_value(p: dict) -> float:
    """1랏이 가격 1 움직일 때 손익 (계약 크기, 없으면 종목 묶음 기본값)"""
    return p.get("contract_size") or _sym_info(p.get("symbol", ""))[1] or 1


def _proj(p: dict, price: float) -> float:
    """이 포지션이 price 에 닿으면 손익 (수수료·스왑 제외)"""
    d = 1 if p.get("type") == 0 else -1
    return (price - p["price_open"]) * d * p["volume"] * _point_value(p)


def _parse_amount(t: str) -> tuple[float, bool] | None:
    """'-200' '+100' '$-200' '-$200' '-2%' → (값, %인지). 가격(부호 없는 숫자)이면 None"""
    t = (t or "").strip().replace(",", "").replace(" ", "").replace("$", "")
    if not t or t[0] not in "+-":
        return None
    pct = t.endswith("%")
    try:
        v = float(t.rstrip("%"))
    except ValueError:
        return None
    return (v, pct) if v else None


async def _fee_rate(aid: int, symbol: str) -> float:
    """이 계좌·종목 최근 청산 50건의 랏당 평균 수수료 (기록이 없으면 0) - services/simulate.py 와 같은 방식"""
    try:
        from db.models.trade import Trade
        async with AsyncSessionLocal() as db:
            rows = (await db.execute(
                select(Trade.commission, Trade.volume).where(
                    Trade.account_id == aid, Trade.symbol == symbol, Trade.close_time != None)
                .order_by(Trade.close_time.desc()).limit(50))).all()
        lots = sum(v or 0 for _, v in rows)
        return (sum(c or 0 for c, _ in rows) / lots) if lots else 0.0
    except Exception:
        return 0.0


async def _balance(aid: int) -> float | None:
    try:
        info = await asyncio.wait_for(worker_get(aid, "/account-info"), 5)
        return float(info.get("balance") or 0) or None
    except Exception:
        return None


def _pct(v: float, bal: float | None) -> str:
    return f" (잔고 {v / bal * 100:+.2f}%)" if bal else ""


def _f(v: float, d: int = 2) -> str:
    return f"{v:,.{d}f}"


def _s(v: float) -> str:
    return ("+" if v > 0 else "") + _f(v)


def _money(v: float, sltp: bool = False) -> str:
    """손익: +$12.40 / -$7.03 (이모지는 기기마다 색이 달라서 글자로)
    sltp=True = 예상 SL · TP(닿으면) 손익 - 원화는 /원화 sltp 설정을 따름"""
    from services import fx
    return ("-" if v < 0 else "+" if v > 0 else "") + "$" + _f(abs(v)) + (fx.sltp_suffix(v) if sltp else fx.suffix(v))


def _sw(v: float) -> str:
    """예상 SL · TP 손익 (부호 숫자 + 원화)"""
    from services import fx
    return _s(v) + fx.sltp_suffix(v)


class _Pending(dict):
    """'입력 기다리는 중' 목록 - 넣고 뺄 때 Rust 에게도 알림 (rust/server/src/tgp.rs).
    Rust 가 넣은 것("rs": True)도 같은 모양이라 Rust 가 꺼져 있으면 Python 이 이어 받음. quiet_* = Rust 가 알려 준 것 (되돌려 알리지 않음)"""

    def _tell(self, k, v) -> None:
        try:
            from services import rust_server
            rust_server.tg_pending(k, v)
        except Exception:
            pass

    def __setitem__(self, k, v) -> None:
        super().__setitem__(k, v)
        self._tell(k, v)

    def __delitem__(self, k) -> None:
        super().__delitem__(k)
        self._tell(k, None)

    def pop(self, k, *a):
        had = k in self
        r = super().pop(k, *a)
        if had:
            self._tell(k, None)
        return r

    def clear(self) -> None:
        ks = list(self)
        super().clear()
        for k in ks:
            self._tell(k, None)

    def quiet_set(self, k, v) -> None:
        super().__setitem__(k, v)

    def quiet_pop(self, k) -> None:
        super().pop(k, None)


def _hm(sec: int) -> str:
    sec = max(0, int(sec))
    h, m = divmod(sec // 60, 60)
    return f"{h}시간 {m}분" if h else f"{m}분"


def _margin_line(util: float, info: dict) -> str:
    """증거금 사용률(사용 증거금 ÷ 평가금) 강조 줄 - 굵은 % · 막대 · 단계 · 강제청산 되는 사용률
    단계: 10% 아래 여유 · 30% 아래 주의 · 30% 이상 ⚠️ 위험
      (레버리지 500배면 10% = 실제 50배 · 골드 약 $80 반대로 가면 청산, 30% = 150배 · 약 $24 - 하루 변동보다 작음)
    막대: 한 칸 5% (6칸 = 30% 부터 위험)"""
    so = float(info.get("margin_so_so") or 0) or 50.0
    so_util = 100 * 100 / so if int(info.get("margin_so_mode") or 0) == 0 and so > 0 else None   # 마진레벨 so% = 사용률 100/so×100%
    n = max(0, min(10, round(util / 5)))
    bar = "▰" * n + "▱" * (10 - n)
    grade = ("여유" if util < 10 else "<b>주의</b> · 10% 넘음" if util < 30
             else "⚠️ <b>위험</b> · 조금만 반대로 가도 청산")
    tail = f" · 강제청산 {so_util:.0f}%" if so_util and util > 0 else ""
    return f"증거금 <b>{util:.1f}%</b>  {bar}  {grade}{tail}"


def _lock_line(s: dict | None) -> str:
    if not s:
        return "⚠️ 잠금 상태 확인 실패"
    reason = s.get("reason") or ""
    if reason.startswith("session_window"):
        names = (s.get("session") or {}).get("names") or []
        why = ("·".join(names) + " " if names else "") + "집중 구간"
    else:
        why = next((v for k, v in _REASON.items() if reason.startswith(k)), reason)
    d = s.get("daily_loss") or {}
    daily = f" · 오늘 {-d.get('pct', 0):+.1f}%" if d.get("enabled") else ""   # 일일 손실 한도를 켠 경우
    if reason == "off" and not s.get("locked"):
        return f"자동 잠금 꺼짐 (관리 화면 · 잠금 규칙){daily}"
    if reason == "weekend" and not s.get("locked"):
        return f"주말 · 잠금 쉼 ({_hm(s.get('remaining_sec', 0))} 뒤 다시){daily}"
    if s.get("locked"):
        if reason == "manual":
            if s.get("manual_kind") == "margin":
                return f"<b>증거금 잠금</b> · 사용률이 내려가면 풀림 (추가 진입은 바로 청산){daily}"
            what = {"loss_limit": "손실 한도 잠금", "whipsaw": "양방향 손절 잠금"}.get(s.get("manual_kind"), "수동 잠금")
            return f"<b>{what}</b> · {_hm(s.get('remaining_sec', 0))} 뒤 해제{daily}"
        return f"<b>잠김</b> · {html.escape(why)}{daily}"
    return f"거래 가능 · {_hm(s.get('remaining_sec', 0))} 뒤 재확인{daily}"


# 실시간 현황에 넣을 것 - 켜고 끄기 (/표시 또는 현황 아래 [⚙️ 표시] 버튼). 잠금 줄은 항상 보임
LIVE_PARTS = [
    ("oneway", "원웨이"), ("bob", "돌파캔들(BOB)"), ("ea", "EA 경고"), ("equity", "평가금·손익"), ("margin", "증거금"),
    ("withdraw", "출금 가능"), ("liq", "강제청산까지"), ("positions", "포지션"),
    ("split", "구간매매·직접 나눠 보기"), ("sltp", "SL·TP시 예상 손익"), ("buttons", "SL·TP 버튼"),
]


def live_show() -> dict:
    from services.settings_service import get_settings
    saved = get_settings().get("live_show") or {}
    return {k: bool(saved.get(k, True)) for k, _ in LIVE_PARTS}


def _pct(v: float, base: float) -> str:
    """잔고 대비 % (손익 옆에 붙임)"""
    return f" ({v / base * 100:+.1f}%)" if base and base > 0 else ""


def _positions_block(positions: list[dict], show: dict | None = None, bal: float = 0) -> list[str]:
    """bal: 잔고 - 손익 옆에 잔고 대비 % """
    show = show or {}
    if not positions:
        return ["포지션 없음"]
    by_sym: dict[str, list[dict]] = {}
    for p in positions:
        by_sym.setdefault(p["symbol"], []).append(p)
    out = []
    for sym, ps in sorted(by_sym.items()):
        icon, pv = _sym_info(sym)
        pv = next((p.get("contract_size") for p in ps if p.get("contract_size")), None) or pv   # MT5가 알려준 계약 크기 우선
        profit = sum(p["profit"] + (p.get("swap") or 0) for p in ps)
        sides = []
        for t, label in ((0, "BUY"), (1, "SELL")):
            side = [p for p in ps if p["type"] == t]
            if side:
                vol = sum(p["volume"] for p in side)
                avg = sum(p["price_open"] * p["volume"] for p in side) / vol if vol else 0
                cur = side[0].get("price_current") or 0
                pts = ""
                if cur and avg:                  # 평단에서 지금가까지 이익 방향(+)/손실 방향(-) 포인트
                    dg = side[0].get("digits") if isinstance(side[0].get("digits"), int) else 2
                    pts = f" ({((cur - avg) if t == 0 else (avg - cur)):+,.{min(dg, 2)}f}pt)"
                sides.append(f"{label} {vol:g}lot @ {_f(avg)}{pts}")
        if out:
            out.append("")                       # 종목 사이 한 줄 띄움
        out.append(f"<b>{html.escape(sym)}</b>  <b>{_money(profit)}</b>{_pct(profit, bal)}")
        out += [f"   {x}" for x in sides]
        # 구간매매로 넣은 포지션은 따로 (직접 거래와 구분)
        from services.grid import kind_of, MODE_KR
        grids: dict[int, list] = {}
        for p in ps:
            if kind_of(p.get("magic")):
                grids.setdefault(p["magic"], []).append(p)
        if grids and show.get("split", True):
            mine = [p for p in ps if not kind_of(p.get("magic"))]
            for mg, gp in grids.items():
                gpl = sum(p["profit"] + (p.get("swap") or 0) for p in gp)
                out.append(f"   구간매매 {MODE_KR[kind_of(mg)]} {len(gp)}개 {_f(sum(p['volume'] for p in gp))}lot  {_money(gpl)}")
            if mine:
                out.append(f"   직접 {len(mine)}개 {_f(sum(p['volume'] for p in mine))}lot  {_money(sum(p['profit'] + (p.get('swap') or 0) for p in mine))}")
        if pv is not None and show.get("sltp", True):
            # SL·TP 가격 · 평단에서 몇 포인트 · 지금가에서 몇 포인트 · 닿으면 손익 (방향별, 이익 쪽 +)
            both = len({p["type"] for p in ps}) > 1
            for t, side_label in ((0, "BUY"), (1, "SELL")):
                side = [p for p in ps if p["type"] == t]
                if not side:
                    continue
                dg = side[0].get("digits") if isinstance(side[0].get("digits"), int) else 2
                nd = min(dg, 2)
                sg = 1 if t == 0 else -1
                vol = sum(p["volume"] for p in side)
                avg = sum(p["price_open"] * p["volume"] for p in side) / vol if vol else 0
                cur = side[0].get("price_current") or 0
                for key, name in (("sl", "SL"), ("tp", "TP")):
                    w = [p for p in side if p.get(key)]
                    if not w:
                        continue
                    wv = sum(p["volume"] for p in w)
                    lv = sum(p[key] * p["volume"] for p in w) / wv          # 값이 제각각이면 랏 가중 평균
                    same = len({round(p[key], 6) for p in w}) == 1
                    total = sum((p[key] - p["price_open"]) * sg * p["volume"] * pv for p in w)
                    pts = f"평단 {(lv - avg) * sg:+,.{nd}f}pt"
                    if cur:
                        pts += f" · 지금 {(lv - cur) * sg:+,.{nd}f}pt"
                    cnt = f" ({len(w)}/{len(side)})" if len(w) != len(side) else ""
                    after = f" → 잔고 {_f(bal + total)}" if bal > 0 else ""     # 닿으면 예상 잔고 (다른 포지션은 그대로라고 보고)
                    out.append(f"   {side_label + ' ' if both else ''}{name} {'' if same else '평균 '}{_f(lv)} ({pts}) → {_s(total)}{_pct(total, bal)}{after}{cnt}")
    return out


def _sltp_total_lines(positions: list[dict], bal: float = 0) -> list[str]:
    """계좌 전체 - SL 이 모두 닿으면 · TP 가 모두 닿으면 손익 합계 (잔고 대비 %, 그때 잔고)
    종목·방향 묶음이 2개 이상일 때만 (하나면 위 종목 줄과 같음). 스왑은 빼고 계산 (종목 줄과 같게)"""
    groups, tot, cnt, miss, unknown = set(), {"sl": 0.0, "tp": 0.0}, {"sl": 0, "tp": 0}, {"sl": 0, "tp": 0}, 0
    for p in positions:
        _, pv = _sym_info(p["symbol"])
        pv = p.get("contract_size") or pv
        if pv is None:
            unknown += 1
            continue
        sg = 1 if p["type"] == 0 else -1
        for k in ("sl", "tp"):
            if p.get(k):
                tot[k] += (p[k] - p["price_open"]) * sg * p["volume"] * pv
                cnt[k] += 1
                groups.add((p["symbol"], p["type"]))
            else:
                miss[k] += 1
    if len(groups) < 2 or not (cnt["sl"] or cnt["tp"]):
        return []
    parts = []
    for k, name in (("sl", "SL"), ("tp", "TP")):
        if cnt[k]:
            after = f" → 잔고 {_f(bal + tot[k])}" if bal > 0 else ""
            parts.append(f"   {name} 모두 닿으면 <b>{_sw(tot[k])}</b>{_pct(tot[k], bal)}{after}")
    out = ["", "<b>전체 SL·TP시</b>"] + parts
    notes = []
    if cnt["sl"] and miss["sl"]:
        notes.append(f"SL 없는 포지션 {miss['sl']}개는 빠짐 (손실 한도 없음)")
    elif not cnt["sl"]:
        notes.append("SL 걸린 포지션 없음")
    if cnt["tp"] and miss["tp"]:
        notes.append(f"TP 없는 {miss['tp']}개 빠짐")
    if unknown:
        notes.append(f"계산 못 한 {unknown}개")
    if notes:
        out.append(("   ⚠️ " if miss["sl"] else "   ") + " · ".join(notes))
    return out


class TelegramLive:
    def __init__(self):
        self.state = self._load()
        self.last_text = None
        self.last_edit = 0.0
        self.force = asyncio.Event()
        self.seen: dict[str, int] = {}   # 봇별로 이미 처리한 마지막 update_id
        self.locked: list[tuple[int, str]] = []   # 문구로 풀 수 있는 잠금 계좌 (id, 계좌번호) - 버튼용
        self.pos_groups: list[tuple] = []         # (계좌id, 계좌번호, 종목, 방향 0/1, 대표 티켓, 개수, SL/TP 제각각) - SL/TP 버튼용
        self.pending: dict[str, dict] = _Pending()   # 대화방별 '문구 입력 기다리는 중' (🦀 Rust 와 나눠 가짐 - rust/server/src/tgp.rs)
        self.wd_cache: dict[int, tuple[float, str]] = {}   # 계좌별 출금 가능 줄 (1분마다 새로 계산)
        # 🦀 Rust 가 봇 메시지를 받는 중이면 True - Python 은 getUpdates 를 쉬고, Rust 가 넘겨준 것만 처리 (inject)
        self.rust_poll = False
        self._polling = False
        self._client: httpx.AsyncClient | None = None
        self._inject_lock = asyncio.Lock()

    async def _withdraw_line(self, a) -> str:
        """오늘 출금 가능 (웹 손익 탭 출금 카드와 같은 계산) - 잔고 기록을 여러 번 읽어서 1분에 한 번만,
        그것도 뒤에서 따로 구함 (실시간 현황이 그걸 기다리느라 늦어지지 않게). 지금은 직전 값을 보여 줌"""
        now = time.time()
        hit = self.wd_cache.get(a.id)
        if not hit or now - hit[0] >= 60:
            self.wd_cache[a.id] = (now, hit[1] if hit else "")      # 1분 동안 다시 시작하지 않게 먼저 표시
            asyncio.create_task(self._withdraw_refresh(a))
        return self.wd_cache[a.id][1]

    async def _withdraw_refresh(self, a) -> None:
        text = (self.wd_cache.get(a.id) or (0, ""))[1]
        try:
            from api.account_router import get_withdraw_rule
            async with AsyncSessionLocal() as db:
                r = await asyncio.wait_for(get_withdraw_rule(int(a.account_number), db), 10)
            if r.get("available", True):
                base = "재입금 뒤 순수익" if r.get("reset") else "오늘 순수익"
                from services import fx
                text = (f"출금 가능 <b>{_f(r['withdrawable'])}</b>{fx.suffix(r['withdrawable'], sign=False)}"
                        f" · {base} {_s(r['net_profit'])}{fx.suffix(r['net_profit'])}의 {r['pct']:g}%"
                        + (f" − 출금 {_f(r['withdrawal_total'])}" if r.get("withdrawal_total") else ""))
                if r.get("over"):
                    text += f"\n⚠️ 오늘 규칙보다 <b>{_f(r['over'])}</b> 더 출금"
            else:
                text = ""
        except Exception:
            pass                                  # MT5 끊김 등 - 직전 값 유지 (없으면 줄 안 보임)
        old = self.wd_cache.get(a.id)
        self.wd_cache[a.id] = (old[0] if old else time.time(), text)
        if not old or old[1] != text:
            self.force.set()                      # 값이 바뀌었으면 실시간 현황 바로 다시 그림

    # ── 상태 파일 ──
    def _load(self) -> dict:
        try:
            return json.load(open(STATE_PATH, encoding="utf-8"))
        except (OSError, ValueError):
            return {}

    def _save(self) -> None:
        try:
            os.makedirs(os.path.dirname(STATE_PATH), exist_ok=True)
            tmp = STATE_PATH + ".tmp"
            json.dump(self.state, open(tmp, "w", encoding="utf-8"))
            os.replace(tmp, STATE_PATH)
        except OSError:
            pass

    # ── 텔레그램 API ──
    async def _call(self, client: httpx.AsyncClient, token: str, method: str, _timeout: float = 15, **params) -> dict:
        try:
            r = await client.post(API.format(token=token, method=method), json=params, timeout=_timeout)
            return r.json()
        except Exception as e:
            return {"ok": False, "description": str(e).replace(token, "***")}

    # ── 현황 만들기 ──
    async def build_text(self) -> str:
        async with AsyncSessionLocal() as db:
            accounts = (await db.execute(
                select(Account).where(Account.lock_enabled.is_(True)).order_by(Account.id)
            )).scalars().all()
            locks = {}
            for a in accounts:
                try:
                    locks[a.id] = await lock_svc.get_lock_state(db, a.id)
                except Exception:
                    locks[a.id] = None

        show = live_show()
        recs: dict[int, dict] = {}            # 🦀 Rust 그림자용 재료 (services/rust_server.py live_check)
        order: list[int] = []

        async def one(a: Account) -> list[str]:
            from services.account import acc_name
            rec = recs[a.id] = {"id": a.id, "number": a.account_number, "name": acc_name(a), "lock": locks.get(a.id),
                                "ea": None, "info": None, "positions": [], "withdraw": None}
            lines = [f"<b>{html.escape(acc_name(a))}</b>  {_lock_line(locks.get(a.id))}"]
            try:                               # EA 가 예전 버전이면 한 줄 (서버를 다시 켜면 새로 컴파일·설치)
                if not show["ea"]:
                    raise LookupError("숨김")
                from services import ea_status
                vi = ea_status.version_info(a.id)
                if vi.get("dup"):
                    lines.append(f"⚠️ EA 가 두 개 돌고 있음 (새 v{html.escape(vi['latest'])} + 예전 것) · 다른 차트나 다른 PC 의 MT5 에서 예전 EA 를 빼세요")
                    rec["ea"] = lines[-1]
                elif vi["outdated"]:
                    lines.append(f"⚠️ EA {'v' + html.escape(vi['version']) if vi['version'] else '예전 버전'} → 최신 v{html.escape(vi['latest'])}"
                                 " · <b>MT5를 재시작하세요</b> (아래 🔁 MT5 버튼)")
                    rec["ea"] = lines[-1]
            except Exception:
                pass
            try:
                info, positions = await asyncio.gather(
                    asyncio.wait_for(worker_get(a.id, "/account-info"), 5),
                    asyncio.wait_for(worker_get(a.id, "/positions-all"), 5),
                )
            except Exception:
                lines.append("MT5 연결 안 됨 (워커가 꺼져 있거나 시작 중)")
                return lines
            rec["info"], rec["positions"] = info, positions
            eq, margin = info.get("equity") or 0, info.get("margin") or 0
            util = (margin / eq * 100) if eq > 0 else 0
            bal = info.get("balance") or 0
            if show["equity"]:              # 손익 옆 % = 잔고 대비 · 사용 증거금 대비
                pl = info.get("profit") or 0
                pc = []
                if bal > 0:
                    pc.append(f"잔고 {pl / bal * 100:+.1f}%")
                if margin > 0 and pl:
                    pc.append(f"증거금 {pl / margin * 100:+.0f}%")
                from services import fx         # 원화 표시: 손익은 /원화, 평가금은 /원화 잔고 로 따로 켬
                lines.append(f"평가금 {_f(eq)}{fx.bal_suffix(eq)} · 손익 <b>{_s(pl)}</b>{fx.suffix(pl)}" + (f" ({' · '.join(pc)})" if pc else ""))
            if show["margin"]:
                lines.append(_margin_line(util, info))
            wd = await self._withdraw_line(a) if show["withdraw"] else ""
            rec["withdraw"] = wd or None
            if wd:
                lines.append(wd)
            try:                               # 강제청산까지 몇 포인트 (차트에서 바로 보게)
                if not show["liq"]:
                    raise LookupError("숨김")
                from services.risk import liquidation, liq_line
                liq = liquidation(info, positions)[:3]
                if liq:
                    lines += ["", "<b>강제청산까지</b>"]
                    for x in liq:
                        t = liq_line(x).replace(" 가면 강제청산 (", " → ").replace("🔻", "▼").replace("🔺", "▲")
                        lines.append("   " + html.escape(t[:-1] if t.endswith(")") else t))
            except Exception:
                pass
            if show["positions"]:
                lines.append("")
                lines += _positions_block(positions, show, bal)
                if show.get("sltp", True):
                    lines += _sltp_total_lines(positions, bal)     # 계좌 전체 SL·TP시 손익 합계
            allpos.extend(positions)
            # 종목·방향 묶음마다 SL/TP 버튼 (/pos 안 쓰고 바로) - 대표 티켓 + 'a'(같은 종목·방향 전체)
            seen: dict[tuple, list] = {}
            for p in positions:
                seen.setdefault((p["symbol"], p["type"]), []).append(p)
            from services.sltp import ref_levels
            for (sym, typ), ps in sorted(seen.items()):
                # SL/TP 가 포지션마다 다르거나 빠진 게 있으면 [📋 맞추기] (가장 많이 걸린 SL/TP 로 전부)
                _, _, nsl, ntp = ref_levels(ps, 10 ** 18) if len(ps) > 1 else (0, 0, [], [])
                groups.append((a.id, a.account_number, sym, typ, ps[0]["ticket"], len(ps), bool(nsl or ntp)))
            order.append(a.id)
            return lines

        self.locked = [(a.id, a.account_number) for a in accounts
                       if (locks.get(a.id) or {}).get("locked") and locks[a.id].get("reason") != "manual"]
        groups: list[tuple] = []
        allpos: list[dict] = []
        blocks = await asyncio.gather(*(one(a) for a in accounts)) if accounts else []
        self.pos_groups = groups if show["buttons"] else []
        SEP = "\n━━━━━━━━━━━━━━\n"
        body = SEP.join("\n".join(b) for b in blocks) or "잠금을 켠 계좌가 없습니다."
        ow, bob = [], []
        try:                                   # 원웨이 진행 중이면 맨 위에 (알림이 다른 알림에 묻혀도 여기서 보이게)
            from services import oneway
            ow = oneway.live_lines(allpos) if show["oneway"] else []
            if ow:
                body = "<b>원웨이 진행 중</b>\n" + "\n".join(ow) + "\n" + SEP + body
        except Exception:
            pass
        try:                                   # 돌파캔들(BOB) - 종목·시간봉마다 지금 방향 (반대 포지션이면 ⚠️) · 맨 위에
            from services import breakout
            bob = breakout.live_lines() if show["bob"] else []
            if bob:
                body = "<b>돌파캔들(BOB)</b>\n" + "\n".join(bob) + "\n" + SEP + body
        except Exception:
            pass
        now = datetime.now().strftime('%H:%M:%S')
        try:
            from services import fx
            from services.settings_service import get_settings
            st = get_settings()
            self._live_inp = {"now": now, "show": show, "accounts": [recs[a.id] for a in accounts if a.id in recs],
                              "oneway": ow or [], "bob": bob or [], "group_order": order,
                              "fx": {"rate": fx.rate(), "krw": fx.on(), "krw_balance": fx.bal_on(),
                                     "krw_sltp": bool((st.get("display") or {}).get("krw_sltp", True))},
                              "settings": {"symbols": st.get("symbols"), "telegram": {"live_grid_button": telegram_cfg().get("live_grid_button", False)}}}
        except Exception:
            self._live_inp = None
        return f"<b>TraderOS 실시간</b> · {now}\n\n{body}"

    # ── 고정 메시지 갱신 ──
    async def update(self, client: httpx.AsyncClient, token: str, chat_id: str, force: bool = False,
                     position: str = "top") -> None:
        """position
          top    : 메시지 하나를 맨 위에 고정해 두고 계속 고쳐 씀 (기존 방식)
          bottom : 다른 메시지가 올라와 현황이 위로 밀리면, 예전 현황을 지우고 맨 아래에 새로 보냄.
                   고정은 하지 않음 (고정할 때마다 '메시지를 고정했습니다' 줄이 쌓이므로)"""
        old_cid, old_mid = str(self.state.get("chat_id") or ""), self.state.get("message_id")
        if old_mid and old_cid and old_cid != str(chat_id):       # 현황방을 정하거나 끈 경우 - 예전 방의 현황은 고정 풀고 지움
            await self._call(client, token, "unpinChatMessage", chat_id=old_cid, message_id=old_mid)
            await self._call(client, token, "deleteMessage", chat_id=old_cid, message_id=old_mid)
            self.state.update(chat_id=str(chat_id), message_id=None, pinned=False)
            self._save()
        text = rs_markup = None
        try:                                   # 🦀 그림자에서 충분히 같았으면 Rust 가 재료를 모아 글 · 버튼을 만듦 (10분에 한 번은 Python 이 직접)
            from services import rust_server
            if rust_server.live_ready() and time.time() - getattr(self, "_py_built_at", 0) < 600:
                r = await rust_server.live_build()
                if r:
                    text, rs_markup = r["text"], r["markup"]
                    self.locked = [(int(x[0]), x[1]) for x in r.get("locked") or []]
        except Exception:
            text = rs_markup = None
        if text is None:
            text = await self.build_text()
            self._py_built_at = time.time()
            self._shadow_live(text)
        core = text.split("\n", 1)[1] if "\n" in text else text      # 시각 줄을 뺀 내용
        mid = self.state.get("message_id") if self.state.get("chat_id") == chat_id else None
        # 방식을 바꿨으면 내용이 그대로여도 고정 상태부터 맞춤
        if mid and position == "top" and not self.state.get("pinned", True):   # 예전 상태 파일엔 pinned가 없음 = 고정돼 있음
            await self._pin(client, token, chat_id, mid)          # 맨 아래 → 위쪽 고정으로 바꾼 경우
        if mid and position == "bottom" and self.state.get("pinned", True):
            await self._call(client, token, "unpinChatMessage", chat_id=chat_id, message_id=mid)
            self.state["pinned"] = False
            self._save()

        pushed_up = position == "bottom" and mid and latest_message.get(chat_id, 0) > mid
        if not force and not pushed_up and core == self.last_text and time.time() - self.last_edit < FORCE_EDIT_SEC:
            return
        markup = rs_markup or self._markup()

        if pushed_up:
            # 밀려난 예전 현황은 지움 (48시간 지난 메시지는 못 지우는데, 그럴 땐 그냥 둠)
            await self._call(client, token, "deleteMessage", chat_id=chat_id, message_id=mid)
            mid = None
        if mid:
            r = await self._call(client, token, "editMessageText", chat_id=chat_id, message_id=mid, text=text,
                                 parse_mode="HTML", disable_web_page_preview=True, reply_markup=markup)
            desc = (r.get("description") or "").lower()
            if r.get("ok") or "not modified" in desc:
                self.last_text, self.last_edit = core, time.time()
                return
            if "too many requests" in desc:
                return
            print(f"[telegram-live] 메시지 고치기 실패 - 새로 보냅니다: {r.get('description')}")

        r = await self._call(client, token, "sendMessage", chat_id=chat_id, text=text, parse_mode="HTML",
                             disable_web_page_preview=True, disable_notification=True, reply_markup=markup)
        if not r.get("ok"):
            print(f"[telegram-live] 보내기 실패: {r.get('description')}")
            return
        mid = r["result"]["message_id"]
        latest_message[str(chat_id)] = mid          # 방금 보낸 현황이 맨 아래
        self.state.update(chat_id=chat_id, message_id=mid, pinned=False, msg_at=time.time())   # msg_at: Rust 와 주고받을 때 더 최근 것 (data/rust_live.json)
        self._save()
        self.last_text, self.last_edit = core, time.time()
        if position == "top":
            await self._pin(client, token, chat_id, mid)
        # bottom 은 고정하지 않음 - 고정하면 '고정했습니다' 안내 줄이 현황 아래에 생겨 맨 아래가 아니게 됨

    def _adopt_rust_live(self) -> None:
        """Rust 가 고치던 실시간 현황 메시지 번호 (data/rust_live.json) 가 더 최근이면 그것으로"""
        try:
            rs = json.load(open(os.path.join(os.path.dirname(STATE_PATH), "rust_live.json"), encoding="utf-8"))
        except (OSError, ValueError):
            return
        if isinstance(rs, dict) and (rs.get("msg_at") or 0) > (self.state.get("msg_at") or 0):
            for k in ("chat_id", "message_id", "pinned", "msg_at"):
                if k in rs:
                    self.state[k] = rs[k]
            self.last_text = None
            self._save()

    def _shadow_live(self, text: str) -> None:
        """🦀 1분에 한 번 - 같은 재료로 Rust 가 만든 글 · 버튼이 Python 것과 같은지 (services/rust_server.py live_check)"""
        inp = getattr(self, "_live_inp", None)
        if not inp or time.time() - getattr(self, "_live_shadow_at", 0) < 60:
            return
        self._live_shadow_at = time.time()
        try:
            from services import rust_server
            if not rust_server.available():
                return
            t = asyncio.create_task(rust_server.live_check(inp, text, self._markup()))
            _bg_tasks.add(t)
            t.add_done_callback(_bg_tasks.discard)
        except Exception:
            pass

    def _markup(self) -> dict:
        rows = [[{"text": f"🔓 {num} 잠금 풀기", "callback_data": f"unlock:{aid}"}] for aid, num in self.locked]
        many_acc = len({g[0] for g in self.pos_groups}) > 1
        for aid, num, sym, typ, ticket, n, mixed in self.pos_groups[:6]:
            key = f"a:{aid}:{ticket}"                 # 같은 종목·방향 전체에 적용
            who = (f"{str(num)[-4:]} " if many_acc else "") + f"{sym} {'BUY' if typ == 0 else 'SELL'}" + (f" {n}개" if n > 1 else "")
            row = [{"text": f"🛑 SL · {who}"[:40], "callback_data": f"pos:sl:{key}"},
                   {"text": "🎯 TP", "callback_data": f"pos:tp:{key}"},
                   {"text": "⚖️ 본절", "callback_data": f"pos:be:{key}"}]
            if mixed:                                  # SL/TP 가 제각각 - 가장 많이 걸린 값으로 전부 맞추기
                row.append({"text": "📋 맞추기", "callback_data": f"pos:sameall:{aid}:{ticket}"})
            rows.append(row)
        last = [{"text": "🔄 새로고침", "callback_data": "live:refresh"}]
        if telegram_cfg().get("live_grid_button", False):       # 관리 화면에서 켤 수 있음 (기본 숨김)
            last.append({"text": "🧱 구간매매", "callback_data": "gw:new"})
        last.append({"text": "🔁 MT5", "callback_data": "mt5:ask"})
        last.append({"text": "⚙️ 표시", "callback_data": "lv:menu"})
        last.append({"text": "🔒", "callback_data": "lk:menu"})      # 스스로 잠그기 (services/self_lock.py)
        rows.append(last)
        return {"inline_keyboard": rows}

    # ── 실시간 현황 표시 항목 켜고 끄기 (/표시) ──
    def _show_menu(self) -> tuple[str, dict]:
        sh = live_show()
        kb, row = [], []
        for k, label in LIVE_PARTS:
            row.append({"text": ("✅ " if sh[k] else "▫️ ") + label, "callback_data": f"lv:t:{k}"})
            if len(row) == 2:
                kb.append(row)
                row = []
        if row:
            kb.append(row)
        kb.append([{"text": "모두 켜기", "callback_data": "lv:all:1"}, {"text": "모두 끄기", "callback_data": "lv:all:0"}])
        pos = telegram_cfg()["live_position"]                     # 현황 위치 - 맨 위 고정 / 맨 아래 유지
        kb.append([{"text": ("✅ " if pos == "top" else "") + "📌 맨 위 고정", "callback_data": "lv:pos:top"},
                   {"text": ("✅ " if pos == "bottom" else "") + "⬇️ 맨 아래 유지", "callback_data": "lv:pos:bottom"}])
        return ("⚙️ <b>실시간 현황에 보일 것</b>\n누르면 켜고 끕니다. 현황에 바로 반영됩니다. (잠금 줄은 항상 보임)\n"
                "<b>위치</b> 📌 맨 위 고정: 대화방 위에 고정 · ⬇️ 맨 아래 유지: 다른 메시지가 오면 현황을 맨 아래로 다시 보냄"), {"inline_keyboard": kb}

    async def show_button(self, client, token, cid: str, data: str, message_id) -> str:
        from services.settings_service import get_settings, update_settings
        if data == "lv:menu":
            text, kb = self._show_menu()
            await self._send(client, token, cid, text, reply_markup=kb)
            return ""
        cur = dict(get_settings().get("live_show") or {})
        if data.startswith("lv:t:"):
            k = data[5:]
            if k not in dict(LIVE_PARTS):
                return "잘못된 버튼"
            cur[k] = not live_show()[k]
            ans = f"{dict(LIVE_PARTS)[k]} {'켬' if cur[k] else '끔'}"
        elif data.startswith("lv:all:"):
            on = data.endswith(":1")
            cur = {k: on for k, _ in LIVE_PARTS}
            ans = "모두 켬" if on else "모두 끔"
        elif data.startswith("lv:pos:"):                          # 위치 바꾸기 - 다음 갱신 때 고정 / 맨 아래로 옮김
            pos = "bottom" if data.endswith("bottom") else "top"
            update_settings({"telegram": {"live_position": pos}})
            cur = None
            ans = "📌 맨 위 고정" if pos == "top" else "⬇️ 맨 아래 유지"
        else:
            return ""
        if cur is not None:
            update_settings({"live_show": cur})
        text, kb = self._show_menu()
        if message_id:
            await self._call(client, token, "editMessageText", chat_id=cid, message_id=message_id,
                             text=text, parse_mode="HTML", reply_markup=kb)
        self.force.set()
        return ans

    async def _send(self, client, token, chat_id, text: str, **extra) -> dict:
        r = await self._call(client, token, "sendMessage", chat_id=chat_id, text=text, parse_mode="HTML",
                             disable_web_page_preview=True, **extra)
        if r.get("ok"):
            note_message(chat_id, r["result"]["message_id"])
        else:
            print(f"[telegram-live] 보내기 실패: {r.get('description')}")
        return r

    # ── 잠금 풀기 ──
    async def start_unlock(self, client, token, chat_id: str, account_id: int | None) -> None:
        """사유에 맞는 문구를 하나 골라 보여주고 답장을 기다림 (account_id 없으면 잠긴 계좌를 고르게 함)"""
        async with AsyncSessionLocal() as db:
            if account_id is None:
                accs = (await db.execute(select(Account).where(Account.lock_enabled.is_(True)).order_by(Account.id))).scalars().all()
                cands = []
                for a in accs:
                    st = await lock_svc.get_lock_state(db, a.id)
                    if st.get("locked"):
                        cands.append((a, st))
                if not cands:
                    await self._send(client, token, chat_id, "🔓 잠긴 계좌가 없습니다.")
                    return
                if len(cands) > 1:
                    kb = [[{"text": f"🔓 {(a.label + ' · ') if a.label else ''}{a.account_number}", "callback_data": f"unlock:{a.id}"}] for a, _ in cands]
                    await self._send(client, token, chat_id, "어느 계좌의 잠금을 풀까요?", reply_markup={"inline_keyboard": kb})
                    return
                acc, st = cands[0]
            else:
                acc = await db.get(Account, account_id)
                if acc is None:
                    await self._send(client, token, chat_id, "계좌를 찾을 수 없습니다.")
                    return
                st = await lock_svc.get_lock_state(db, acc.id)
            num = html.escape(acc.account_number)
            if not st.get("locked"):
                await self._send(client, token, chat_id, f"🔓 {num} 은(는) 지금 잠겨 있지 않습니다.")
                return
            if st.get("reason") == "manual":
                await self._send(client, token, chat_id,
                                 f"🔒 {num} 은(는) {_MANUAL_KR.get(st.get('manual_kind'), '수동 잠금')}입니다. "
                                 f"문구로 풀 수 없고 {_hm(st.get('remaining_sec', 0))} 뒤에 풀립니다.")
                return
            types = st.get("phrase_types") or [st.get("phrase_type")]
            rows = (await db.execute(select(TradeLockPhrase.phrase, TradeLockPhrase.weight).where(
                TradeLockPhrase.is_active == True, TradeLockPhrase.phrase_type.in_(types)))).all()
        if not rows:
            await self._send(client, token, chat_id, "이 잠금에 쓸 문구가 없습니다. 관리 화면 확인 문구 탭에서 먼저 추가하세요.")
            return
        from services.phrase_pick import pick as _pick_phrase
        phrase = _pick_phrase(rows)                      # 중요도(★)가 높을수록 자주
        why = _lock_line(st).replace("<b>잠김</b> · ", "")
        r = await self._send(
            client, token, chat_id,
            f"🔒 <b>{num}</b> · {why} 잠금\n\n"
            f"아래 문구를 띄어쓰기까지 똑같이 <b>직접 입력</b>해서 보내세요. (5분 안에, 복사·붙여넣기 말고)\n\n"
            f"<blockquote>{html.escape(phrase)}</blockquote>\n그만두려면 /cancel",
            reply_markup={"force_reply": True, "input_field_placeholder": "문구를 직접 입력"},
        )
        if r.get("ok"):
            self.pending[chat_id] = {"account_id": acc.id, "account_number": acc.account_number,
                                     "phrase": phrase, "at": time.time()}

    async def try_unlock(self, client, token, chat_id: str, text: str, sent_at: int) -> None:
        p = self.pending.get(chat_id)
        if time.time() - p["at"] > UNLOCK_TTL:
            self.pending.pop(chat_id, None)
            await self._send(client, token, chat_id, "⏱ 5분이 지났습니다. 다시 [🔓 잠금 풀기] 를 누르거나 /unlock 을 보내세요.")
            return
        need = max(2, int(len(p["phrase"]) * TYPE_SEC_PER_CHAR))
        if sent_at - int(p["at"]) < need:
            await self._send(client, token, chat_id, "너무 빨리 왔습니다. 붙여넣기 말고 직접 입력해서 다시 보내세요.")
            p["at"] = time.time()          # 기다리는 시간을 새로 시작
            return
        try:
            async with AsyncSessionLocal() as db:
                res = await lock_svc.confirm_unlock(db, p["account_id"], p["account_number"], text.strip())
        except lock_svc.PhraseMismatchError:
            await self._send(client, token, chat_id, "❌ 문구가 다릅니다. 띄어쓰기까지 똑같이 다시 입력하세요. (그만두려면 /cancel)")
            return
        except lock_svc.ManualLockActiveError:
            self.pending.pop(chat_id, None)
            await self._send(client, token, chat_id, "수동 잠금은 문구로 풀 수 없습니다. 설정한 시간이 지나야 풀립니다.")
            return
        except Exception as e:
            # 해제는 저장된 뒤 알림 보내기에서 실패했을 수도 있음 - 상태를 다시 봄
            print(f"[telegram-live] 잠금 해제 중 오류: {e}")
            res = None
            async with AsyncSessionLocal() as db:
                if not (await lock_svc.get_lock_state(db, p["account_id"])).get("locked"):
                    res = {"status": "unlocked"}
            if res is None:
                await self._send(client, token, chat_id, "⚠️ 잠금 해제 중 오류가 났습니다. 잠시 뒤 다시 해보세요.")
                return
        self.pending.pop(chat_id, None)
        if res.get("status") == "not_needed":
            await self._send(client, token, chat_id, "🔓 이미 풀려 있습니다.")
        # 해제되면 '거래 잠금 해제됨' 알림이 따로 옴 (웹·EA에서 풀 때와 같음)
        self.force.set()

    # ── 포지션 SL/TP (진입 알림 버튼, /pos) ──
    async def _targets(self, aid: int, ticket: int, scope: str) -> tuple[dict | None, list[dict]]:
        """(기준 포지션, 바꿀 포지션들). scope o=그 포지션만, a=같은 종목·방향 전체"""
        try:
            rows = await asyncio.wait_for(worker_get(aid, "/positions-all"), 5)
        except Exception:
            return None, []
        me = next((p for p in rows if p.get("ticket") == ticket), None)
        if me is None:
            return None, []
        if scope == "a":
            return me, [p for p in rows if p["symbol"] == me["symbol"] and p["type"] == me["type"]]
        return me, [me]

    @staticmethod
    def _fmt_price(v, digits) -> str:
        if not v:
            return "없음"
        d = digits if isinstance(digits, int) else (2 if abs(v) >= 100 else 5)
        return f"{v:,.{d}f}"

    def _describe(self, me: dict, targets: list[dict]) -> str:
        side = "BUY" if me["type"] == 0 else "SELL"
        vol = sum(p["volume"] for p in targets)
        avg = sum(p["price_open"] * p["volume"] for p in targets) / vol if vol else me["price_open"]
        d = me.get("digits")
        what = f"#{me['ticket']}" if len(targets) == 1 else f"{len(targets)}개"
        return f"{html.escape(me['symbol'])} {side} {vol:g}lot 📍{self._fmt_price(avg, d)} ({what})"

    async def pos_button(self, client, token, chat_id: str, data: str) -> str:
        """pos:<sl|tp|be>:<o|a>:<계좌id>:<티켓> 버튼. 콜백 답(짧은 글) 을 돌려줌
        pos:set:<sl|tp>:<o|a>:<계좌id>:<티켓>:<가격> - 금액으로 계산한 가격 확인 후 [✅ 이 가격으로] 버튼"""
        if data.startswith("pos:same:") or data.startswith("pos:sameall:"):
            # pos:same     진입 알림 [📋 같은 SL/TP 걸기] - 먼저 들어간 포지션의 SL/TP 를 새 포지션에도
            # pos:sameall  실시간 메시지 [📋 맞추기] - 같은 종목·방향 포지션 전부를 가장 많이 걸린 SL/TP 로
            try:
                _, kind, aid, ticket = data.split(":")
                aid, ticket = int(aid), int(ticket)
            except ValueError:
                return "잘못된 버튼"
            me, targets = await self._targets(aid, ticket, "a")
            if me is None:
                await self._send(client, token, chat_id, "이 포지션은 이미 청산됐거나 MT5에 연결되지 않았습니다.")
                return "포지션 없음"
            from services.sltp import ref_levels, level_options
            if kind == "sameall":
                opts = {f: level_options(targets, f) for f in ("sl", "tp")}
                if any(len(o) > 1 for o in opts.values()):      # 값이 두 개 이상 - 어느 값으로 맞출지 고르게
                    await self._send_level_choice(client, token, chat_id, aid, me, targets, opts)
                    return "어느 값으로 맞출지 고르세요"
            rsl, rtp, nsl, ntp = ref_levels(targets, 10 ** 18 if kind == "sameall" else ticket)
            if not (nsl or ntp):
                return "이미 같은 SL/TP 입니다" if (rsl or rtp) else "먼저 들어간 포지션에 SL/TP 가 없습니다"

            async def run():
                if nsl:
                    await self._apply_level(client, token, chat_id, aid, "sl", rsl, nsl, me, whole=targets)
                if ntp:
                    await self._apply_level(client, token, chat_id, aid, "tp", rtp, ntp, me, whole=targets)
            self._bg(run())
            return "같은 SL/TP 거는 중"
        if data.startswith("pos:pick:"):
            # pos:pick:<sl|tp|both>:<계좌id>:<티켓>[:<가격>]  [📋 맞추기] 에서 고른 값으로 같은 종목·방향 전부
            #   both = 둘 다 '가장 최근에 고친 값' 으로
            try:
                parts = data.split(":")
                field, aid, ticket = parts[2], int(parts[3]), int(parts[4])
                price = float(parts[5]) if len(parts) > 5 else None
            except (ValueError, IndexError):
                return "잘못된 버튼"
            me, targets = await self._targets(aid, ticket, "a")
            if me is None:
                await self._send(client, token, chat_id, "이 포지션은 이미 청산됐거나 MT5에 연결되지 않았습니다.")
                return "포지션 없음"
            from services.sltp import level_options
            jobs = []
            for f in (("sl", "tp") if field == "both" else (field,)):
                v = price if field != "both" else next((o["value"] for o in level_options(targets, f)), 0)
                need = [p for p in targets if v and abs(float(p.get(f) or 0) - v) > 1e-9]
                if need:
                    jobs.append((f, v, need))
            if not jobs:
                return "이미 다 같은 값입니다"

            async def run_pick():
                for f, v, need in jobs:
                    await self._apply_level(client, token, chat_id, aid, f, v, need, me, whole=targets)
            self._bg(run_pick())
            return "맞추는 중"
        if data.startswith("pos:set:"):
            try:
                _, _, field, scope, aid, ticket, price = data.split(":")
                aid, ticket, price = int(aid), int(ticket), float(price)
            except ValueError:
                return "잘못된 버튼"
            me, targets = await self._targets(aid, ticket, scope)
            if me is None:
                await self._send(client, token, chat_id, "이 포지션은 이미 청산됐거나 MT5에 연결되지 않았습니다.")
                return "포지션 없음"
            self._bg(self._apply_level(client, token, chat_id, aid, field, price, targets, me))
            return ("SL" if field == "sl" else "TP") + " 설정 중"
        try:
            _, field, scope, aid, ticket = data.split(":")
            aid, ticket = int(aid), int(ticket)
        except ValueError:
            return "잘못된 버튼"
        me, targets = await self._targets(aid, ticket, scope)
        if me is None:
            await self._send(client, token, chat_id, "이 포지션은 이미 청산됐거나 MT5에 연결되지 않았습니다.")
            return "포지션 없음"
        if field == "be":
            vol = sum(p["volume"] for p in targets)
            avg = sum(p["price_open"] * p["volume"] for p in targets) / vol
            price = avg
            try:                                    # 본절 = 수수료 · 스왑까지 넣어 닿아도 순손익 0 이 되는 가격 (평단에서 이익 쪽으로 조금)
                at, _, _ = await self._at_price(aid, me, targets)
                base, slope = at(avg), at(avg + 1) - at(avg)
                if slope:
                    price = avg - base / slope
            except Exception as e:
                print(f"[telegram_live] 본절(수수료 포함) 계산 실패 - 평단으로: {e}")
            if isinstance(me.get("digits"), int):
                step = 10 ** -me["digits"]
                buy = me["type"] == 0               # 반올림이 손실 쪽으로 가지 않게 (매수는 올림 · 매도는 내림)
                price = (math.ceil(price / step - 1e-9) if buy else math.floor(price / step + 1e-9)) * step
                price = round(price, me["digits"])
            self._bg(self._apply_level(client, token, chat_id, aid, "sl", price, targets, me))
            return "본절 SL (수수료 포함) 설정 중"
        cur = targets[0].get(field) if len(targets) == 1 else None
        label = "SL(손절)" if field == "sl" else "TP(익절)"
        name = label.split('(')[0]
        dg = me.get("digits")
        # 지금 손익 · 지금 걸린 SL/TP 에 닿으면 손익 (수수료 · 스왑 포함)
        pnl_lines = []
        try:
            at, now, bal = await self._at_price(aid, me, targets)
            pnl_lines.append(f"지금 손익 <b>{_money(now)}</b>{_pct(now, bal)}")
            from services.sltp import level_options
            for f in (("sl", "tp") if field == "sl" else ("tp", "sl")):
                o = level_options(targets, f)
                nm = "SL" if f == "sl" else "TP"
                if len(o) == 1 and all(p.get(f) for p in targets):
                    v = at(o[0]["value"])
                    pnl_lines.append(f"지금 {nm} {self._fmt_price(o[0]['value'], dg)} → 닿으면 <b>{_money(v, sltp=True)}</b>{_pct(v, bal)}")
                elif o:                                     # 포지션마다 다름 - 값마다 '전부 그 값이면' 손익
                    pnl_lines.append(f"지금 {nm} 값이 {len(o)}가지" + (" (빠진 것 있음)" if any(not p.get(f) for p in targets) else "")
                                     + " · 전부 그 값이면: " + " · ".join(f"{self._fmt_price(x['value'], dg)} → {_money(at(x['value']), sltp=True)}" for x in o[:3]))
                else:
                    pnl_lines.append(f"지금 {nm} 없음")
        except Exception as e:
            print(f"[telegram_live] SL/TP 손익 계산 실패: {e}")
        r = await self._send(
            client, token, chat_id,
            f"{self._describe(me, targets)}\n{label} 가격을 보내세요.\n"
            f"현재가 {self._fmt_price(me.get('price_current'), dg)}"
            + (f" · 지금 {name} {self._fmt_price(cur, dg)}" if len(targets) == 1 and not pnl_lines else "")
            + ("\n" + "\n".join(pnl_lines) if pnl_lines else "")
            + "\n금액도 됩니다: <code>-200</code> 손실 200 자리 · <code>+100</code> 수익 100 자리 · <code>-2%</code> 잔고의 2%"
            + "\n0 을 보내면 해제 · 그만두려면 /cancel",
            reply_markup={"force_reply": True, "input_field_placeholder": "예: 3990.5 또는 -200"},
        )
        if r.get("ok"):
            self.pending[chat_id] = {"type": "pos", "field": field, "aid": aid, "ticket": ticket, "scope": scope,
                                     "at": time.time()}
        return "가격을 입력하세요"

    async def try_pos(self, client, token, chat_id: str, text: str) -> None:
        p = self.pending.get(chat_id)
        if time.time() - p["at"] > UNLOCK_TTL:
            self.pending.pop(chat_id, None)
            await self._send(client, token, chat_id, "⏱ 5분이 지났습니다. 버튼을 다시 눌러 주세요.")
            return
        t = text.strip().replace(",", "")
        if t in ("없음", "해제"):
            t = "0"
        amt = _parse_amount(t)
        if amt is not None:
            me, targets = await self._targets(p["aid"], p["ticket"], p["scope"])
            self.pending.pop(chat_id, None)
            if me is None:
                await self._send(client, token, chat_id, "이 포지션은 이미 청산됐거나 MT5에 연결되지 않았습니다.")
                return
            await self._send_amount_level(client, token, chat_id, p["aid"], me, targets, amt, p["field"], p["scope"])
            return
        try:
            price = float(t)
        except ValueError:
            await self._send(client, token, chat_id, "가격이나 금액으로 보내 주세요. (예: 3990.5 · -200 · +100 · -2%, 해제는 0 · 그만두려면 /cancel)")
            return
        me, targets = await self._targets(p["aid"], p["ticket"], p["scope"])
        self.pending.pop(chat_id, None)
        if me is None:
            await self._send(client, token, chat_id, "이 포지션은 이미 청산됐거나 MT5에 연결되지 않았습니다.")
            return
        self._bg(self._apply_level(client, token, chat_id, p["aid"], p["field"], price, targets, me))

    async def _level_for(self, aid: int, targets: list[dict], amount: float) -> dict:
        """같은 종목·방향 포지션들이 '수수료·스왑 포함' amount 손익이 되는 가격.
        손익이 amount 보다 나빠지지 않는 쪽으로 반올림 (손실 -200 → -199.9, 수익 +100 → +100.1)"""
        me = targets[0]
        d = 1 if me["type"] == 0 else -1
        vol = sum(p["volume"] for p in targets)
        avg = sum(p["price_open"] * p["volume"] for p in targets) / vol
        swap = sum(p.get("swap") or 0 for p in targets)
        fee = -abs(await _fee_rate(aid, me["symbol"])) * vol            # 청산까지 합친 랏당 평균 수수료 (최근 기록)
        pv = _point_value(me)
        need = amount - swap - fee                                       # 가격 손익으로 만들어야 하는 금액
        price = avg + d * need / (vol * pv)
        try:                                                             # 환율이 낀 종목은 MT5 계산으로 한 번 보정
            r = await asyncio.wait_for(worker_get(aid, "/calc", {"symbol": me["symbol"], "side": "BUY" if d > 0 else "SELL",
                                                                 "volume": vol, "price_open": avg, "price_close": price}), 5)
            move = (price - avg) * d * vol
            if r.get("profit") is not None and abs(move) > 1e-9 and abs(r["profit"]) > 1e-9:
                pv = r["profit"] / move
                price = avg + d * need / (vol * pv)
        except Exception:
            pass
        dg = me.get("digits") if isinstance(me.get("digits"), int) else 2
        step = 10 ** -dg
        import math
        price = (math.ceil(price / step - 1e-9) if d > 0 else math.floor(price / step + 1e-9)) * step
        price = round(price, dg)
        at = (price - avg) * d * vol * pv + swap + fee
        cur = me.get("price_current") or 0
        now = sum(p.get("profit") or 0 for p in targets) + swap + fee
        return {"price": price, "at": at, "now": now, "cur": cur, "d": d, "digits": dg, "fee": fee, "swap": swap,
                "sl_ok": bool(cur) and (price - cur) * d < 0, "tp_ok": bool(cur) and (price - cur) * d > 0}

    async def _send_amount_level(self, client, token, chat_id, aid: int, me: dict, targets: list[dict],
                                 amt: tuple, field: str | None, scope: str) -> None:
        """금액 → 가격 미리보기 + [✅ 이 가격으로 SL/TP]. field 가 None 이면(/calc) 걸 수 있는 쪽 버튼만"""
        value, is_pct = amt
        bal = await _balance(aid)
        if is_pct:
            if not bal:
                await self._send(client, token, chat_id, "잔고를 읽지 못해 %로 계산할 수 없습니다. 금액으로 보내 주세요.")
                return
            value = bal * value / 100
        L = await self._level_for(aid, targets, value)
        dg = L["digits"]
        dist = abs(L["price"] - L["cur"]) if L["cur"] else None
        arrow = "🔺" if L["price"] > L["cur"] else "🔻"
        lines = [self._describe(me, targets) + f" · 지금 {self._fmt_price(L['cur'], dg)} ({_money(L['now'])})",
                 f"{'손실' if value < 0 else '수익'} {_money(value)}{' (잔고 ' + format(amt[0], 'g') + '%)' if is_pct else ''}"
                 f" → <b>{self._fmt_price(L['price'], dg)}</b>" + (f" (지금가에서 {arrow}{dist:,.{dg}f})" if dist is not None else ""),
                 f"여기서 청산되면 <b>{_money(L['at'], sltp=True)}</b>{_pct(L['at'], bal)} · 수수료 {_money(L['fee'])}·스왑 {_money(L['swap'])} 포함"]
        key = f"{scope}:{aid}:{me['ticket']}:{L['price']:.{dg}f}"
        btns = []
        if field == "sl":
            if L["sl_ok"]:
                btns.append({"text": "✅ 이 가격으로 SL", "callback_data": f"pos:set:sl:{key}"})
            else:
                lines.append(f"⚠️ 지금 손익({_money(L['now'])})보다 좋은 자리라 SL로는 못 겁니다. (SL은 지금가보다 불리한 쪽)")
                if L["tp_ok"]:
                    btns.append({"text": "🎯 TP로 걸기", "callback_data": f"pos:set:tp:{key}"})
        elif field == "tp":
            if L["tp_ok"]:
                btns.append({"text": "✅ 이 가격으로 TP", "callback_data": f"pos:set:tp:{key}"})
            else:
                lines.append(f"⚠️ 지금 손익({_money(L['now'])})보다 나쁜 자리라 TP로는 못 겁니다. (TP는 지금가보다 유리한 쪽)")
                if L["sl_ok"]:
                    btns.append({"text": "🛑 SL로 걸기", "callback_data": f"pos:set:sl:{key}"})
        else:
            if L["sl_ok"]:
                btns.append({"text": "🛑 이 가격으로 SL", "callback_data": f"pos:set:sl:{key}"})
            if L["tp_ok"]:
                btns.append({"text": "🎯 이 가격으로 TP", "callback_data": f"pos:set:tp:{key}"})
        extra = {"reply_markup": {"inline_keyboard": [btns]}} if btns else {}
        await self._send(client, token, chat_id, "\n".join(lines), **extra)

    def _bg(self, coro) -> None:
        """오래 걸리는 일(포지션 수십 개 SL/TP)은 뒤에서 - 그동안 다른 버튼·명령도 바로 받게"""
        tasks = self.__dict__.setdefault("_bg_tasks", set())
        t = asyncio.create_task(coro)
        tasks.add(t)
        t.add_done_callback(tasks.discard)

    async def _send_level_choice(self, client, token, chat_id, aid, me, targets, opts) -> None:
        """SL/TP 가 서로 다를 때 - 값마다 버튼 (최근에 고친 값이 맨 앞)"""
        d = me.get("digits")
        lines = [f"📋 <b>맞추기</b> · {self._describe(me, targets)}", "어느 값으로 전부 맞출까요?"]
        try:
            at, now, bal = await self._at_price(aid, me, targets)
            lines.append(f"지금 손익 {_money(now)}{_pct(now, bal)} · 아래는 전부 그 값으로 맞췄을 때 닿으면 손익 (수수료 · 스왑 포함)")
        except Exception:
            at, bal = None, None
        rows, recent_any = [], False
        for f in ("sl", "tp"):
            o = opts[f]
            name = "SL" if f == "sl" else "TP"
            if not o:
                lines.append(f"{name}: 없음")
                continue
            if len(o) == 1:
                left = sum(1 for p in targets if not p.get(f))
                lines.append(f"{name}: {self._fmt_price(o[0]['value'], d)} 하나" + (f" (빠진 {left}개는 이 값으로)" if left else "")
                             + (f" → {_money(at(o[0]['value']), sltp=True)}{_pct(at(o[0]['value']), bal)}" if at else ""))
                continue
            lines.append(f"{name}: 값이 {len(o)}가지")
            if at:
                for x in o[:4]:
                    v = at(x["value"])
                    lines.append(f"  · {name} {self._fmt_price(x['value'], d)} ({x['count']}개) → <b>{_money(v, sltp=True)}</b>{_pct(v, bal)}")
            row = []
            for i, x in enumerate(o[:4]):
                recent = i == 0 and x["changed"] > 0
                recent_any |= recent
                row.append({"text": f"{name} {self._fmt_price(x['value'], d)} · {x['count']}개" + (" · 최근" if recent else "")
                                    + (f" → {_money(at(x['value']), sltp=True)}" if at else ""),
                            "callback_data": f"pos:pick:{f}:{aid}:{me['ticket']}:{x['value']!r}"})
            rows += [[b] for b in row]
        if recent_any:
            both = all(len(opts[f]) > 1 for f in ("sl", "tp"))
            first = next((opts[f][0]["value"] for f in ("sl", "tp") if len(opts[f]) > 1 and opts[f][0]["changed"] > 0), None)
            rows.insert(0, [{"text": "⚡ 최근 고친 값으로 맞추기" + (" (SL·TP 둘 다)" if both else "")
                                     + (f" → {_money(at(first), sltp=True)}" if at and first and not both else ""),
                             "callback_data": f"pos:pick:both:{aid}:{me['ticket']}"}])
        if not recent_any:
            lines.append("<i>어느 값을 최근에 고쳤는지 모릅니다 (서버가 켜진 뒤 바뀐 게 없음). 맞출 값을 직접 고르세요</i>")
        await self._send(client, token, chat_id, "\n".join(lines), reply_markup={"inline_keyboard": rows})

    async def _at_price(self, aid: int, me: dict, targets: list[dict]) -> tuple:
        """가격 → 그 가격에 닿으면 손익 (수수료 · 스왑 포함) 을 계산하는 함수, 지금 손익, 잔고"""
        fee = -abs(await _fee_rate(aid, me["symbol"])) * sum(p["volume"] for p in targets)
        swap = sum(p.get("swap") or 0 for p in targets)
        now = sum(p.get("profit") or 0 for p in targets) + swap + fee
        return (lambda price: sum(_proj(p, price) for p in targets) + swap + fee), now, await _balance(aid)

    async def _apply_level(self, client, token, chat_id, aid, field, price, targets, me, whole: list | None = None) -> None:
        """targets 에 SL/TP 를 걸고 결과 + 닿으면 손익. whole = [📋 맞추기] 처럼 일부만 고칠 때 손익을 낼 같은 종목 · 방향 전체"""
        cur = me.get("price_current") or 0
        buy = me["type"] == 0
        label = "SL" if field == "sl" else "TP"
        # 방향이 맞는지 먼저 확인 (BUY 의 SL 은 현재가 아래, TP 는 위 / SELL 은 반대)
        if price and cur:
            below = price < cur
            ok = (below if field == "sl" else not below) if buy else (not below if field == "sl" else below)
            if not ok:
                where = ("아래" if field == "sl" else "위") if buy else ("위" if field == "sl" else "아래")
                await self._send(client, token, chat_id,
                                 f"❌ {'BUY' if buy else 'SELL'} 포지션의 {label}은(는) 현재가({self._fmt_price(cur, me.get('digits'))})보다 {where}여야 합니다.")
                return
        from services.sltp import apply_sltp, CHUNK
        tickets = [p["ticket"] for p in targets]
        prog = {"mid": None}
        if len(tickets) > CHUNK:           # 많으면 나눠 보내면서 진행 상황을 한 메시지에 고쳐 씀
            r = await self._send(client, token, chat_id, f"⏳ {label} 적용 중… 0/{len(tickets)}")
            prog["mid"] = ((r or {}).get("result") or {}).get("message_id")

        async def progress(done, total):
            if prog["mid"] and done < total:
                await self._call(client, token, "editMessageText", chat_id=chat_id, message_id=prog["mid"],
                                 text=f"⏳ {label} 적용 중… {done}/{total}")
        try:
            res = await apply_sltp(aid, field, tickets, price, progress)
        except Exception as e:
            await self._send(client, token, chat_id, f"⚠️ {label} 설정 실패: {html.escape(str(e) or type(e).__name__)[:200]}")
            return
        finally:
            if prog["mid"]:
                await self._call(client, token, "deleteMessage", chat_id=chat_id, message_id=prog["mid"])
        okn, failed = len(res.get("success") or []), res.get("failed") or []
        what = "해제" if not price else self._fmt_price(price, me.get("digits"))
        msg = f"{'✅' if not failed else '⚠️'} {self._describe(me, targets)}\n{label} {what} · {okn}/{len(targets)}개 적용"
        if price:
            base = whole if whole and len(whole) > len(targets) else targets
            if base is not targets:
                msg += f" (이제 같은 종목 · 방향 {len(base)}개 전부 이 값)"
            fee = -abs(await _fee_rate(aid, me["symbol"])) * sum(p["volume"] for p in base)
            swap = sum(p.get("swap") or 0 for p in base)
            t = sum(_proj(p, price) for p in base) + swap + fee
            now = sum(p.get("profit") or 0 for p in base) + swap + fee
            msg += (f"\n닿으면{' (' + str(len(base)) + '개 전체)' if base is not targets else ''} <b>{_money(t, sltp=True)}</b>"
                    f"{_pct(t, await _balance(aid))} · 지금 {_money(now)} 대비 {_s(t - now)} (수수료·스왑 포함)")
        if failed:
            reasons = {f.get("reason", "") for f in failed}
            msg += "\n실패: " + html.escape(", ".join(sorted(reasons))[:200])
            if any("10016" in r for r in reasons):
                msg += "\n(가격이 현재가에 너무 가깝거나 방향이 맞지 않습니다)"
        await self._send(client, token, chat_id, msg)
        self.force.set()     # 실시간 현황의 SL/TP 예상 손익도 바로 갱신

    # ── /calc : SL·TP 예상 손익 ──
    CALC_HELP = ("<b>/calc 사용법</b>\n"
                 "• <code>/calc 2640</code> - 지금 포지션이 2640 에 닿으면 손익 (가격이 비슷한 종목 자동)\n"
                 "• <code>/calc 골드 2640</code> - 종목을 정해서\n"
                 "• <code>/calc buy 2650 sl 2640 tp 2670 0.1</code> - 새로 들어갈 때 예상 손익·손익비\n"
                 "  (sl 대신 <code>risk 100</code> 또는 <code>risk 1%</code> 를 넣으면 맞는 랏을 계산)\n"
                 "• <code>/calc -200</code> · <code>/calc 나스닥 +100</code> · <code>/calc -2%</code> - 지금 포지션이 이 손익(수수료·스왑 포함)이 되는 가격 + [SL/TP 걸기] 버튼")

    async def calc(self, client, token, chat_id: str, args: str) -> None:
        parts = args.replace(",", "").split()
        if not parts:
            await self._send(client, token, chat_id, self.CALC_HELP)
            return
        if parts[0].lower() in ("buy", "sell", "b", "s", "매수", "매도", "롱", "숏", "long", "short"):
            await self._calc_new(client, token, chat_id, parts)
            return
        amt = _parse_amount(parts[-1])
        if amt is not None:
            await self._calc_amount(client, token, chat_id, " ".join(parts[:-1]).strip().lower(), amt)
            return
        try:
            price = float(parts[-1])
        except ValueError:
            await self._send(client, token, chat_id, self.CALC_HELP)
            return
        want = " ".join(parts[:-1]).strip().lower()

        async with AsyncSessionLocal() as db:
            accounts = (await db.execute(select(Account).where(Account.lock_enabled == True))).scalars().all()
        lines = []
        for a in accounts:
            try:
                rows = await asyncio.wait_for(worker_get(a.id, "/positions-all"), 5)
            except Exception:
                continue
            by_sym: dict[str, list] = {}
            for p in rows:
                g = symbols.group_of(p["symbol"]) or {}
                if want:
                    names = [g.get("key", ""), g.get("label", ""), p["symbol"]] + list(g.get("names") or [])
                    if not any(want in str(x).lower() for x in names if x):
                        continue
                elif not p.get("price_current") or abs(price - p["price_current"]) / p["price_current"] > 0.25:
                    continue                 # 종목을 안 정했으면 가격이 비슷한 종목만
                by_sym.setdefault(p["symbol"], []).append(p)
            if not by_sym:
                continue
            bal = await _balance(a.id)
            for sym, ps in by_sym.items():
                d = ps[0].get("digits")
                t = sum(_proj(p, price) for p in ps)
                now = sum((p.get("profit") or 0) + (p.get("swap") or 0) for p in ps)
                sides = []
                for typ, name in ((0, "BUY"), (1, "SELL")):
                    sp = [p for p in ps if p["type"] == typ]
                    if sp:
                        vol = sum(p["volume"] for p in sp)
                        avg = sum(p["price_open"] * p["volume"] for p in sp) / vol
                        sides.append(f"{name} {vol:g}lot 평단 {self._fmt_price(avg, d)}")
                lines.append(f"<b>{html.escape(sym)}</b> · 계좌 {html.escape(str(a.account_number))} · 지금 {self._fmt_price(ps[0].get('price_current'), d)}\n"
                             f"{' / '.join(sides)}\n"
                             f"{self._fmt_price(price, d)} 닿으면 <b>{_sw(t)}</b>{_pct(t, bal)} · 지금 대비 {_s(t - now)}")
        if not lines:
            await self._send(client, token, chat_id,
                             f"{self._fmt_price(price, None)} 근처 가격의 보유 포지션이 없습니다."
                             + (" (종목 이름을 확인하세요)" if want else " 종목을 정하려면 예: <code>/calc 골드 2640</code>"))
            return
        await self._send(client, token, chat_id, "🧮 <b>예상 손익</b> (수수료·스왑 제외)\n\n" + "\n\n".join(lines))

    async def _calc_amount(self, client, token, chat_id: str, want: str, amt: tuple) -> None:
        """/calc -200 [종목] - 보유 포지션(계좌·종목·방향별)이 이 손익이 되는 가격"""
        async with AsyncSessionLocal() as db:
            accounts = (await db.execute(select(Account).where(Account.lock_enabled == True))).scalars().all()
        sent = 0
        for a in accounts:
            try:
                rows = await asyncio.wait_for(worker_get(a.id, "/positions-all"), 5)
            except Exception:
                continue
            groups: dict[tuple, list] = {}
            for p in rows:
                if want:
                    g = symbols.group_of(p["symbol"]) or {}
                    names = [g.get("key", ""), g.get("label", ""), p["symbol"]] + list(g.get("names") or [])
                    if not any(want in str(x).lower() for x in names if x):
                        continue
                groups.setdefault((p["symbol"], p["type"]), []).append(p)
            for ps in groups.values():
                await self._send_amount_level(client, token, chat_id, a.id, ps[0], ps, amt, None, "a")
                sent += 1
        if not sent:
            await self._send(client, token, chat_id, "보유 포지션이 없습니다." + (" (종목 이름을 확인하세요)" if want else ""))

    async def _calc_new(self, client, token, chat_id: str, parts: list[str]) -> None:
        """/calc buy 2650 sl 2640 tp 2670 0.1 [골드]  ·  sl 대신 risk 100 / risk 1%"""
        side = 1 if parts[0].lower() in ("buy", "b", "매수", "롱", "long") else -1
        vals: dict = {}
        rest = parts[1:]
        try:
            entry = float(rest[0]); rest = rest[1:]
        except (ValueError, IndexError):
            await self._send(client, token, chat_id, self.CALC_HELP)
            return
        want = ""
        i = 0
        while i < len(rest):
            k = rest[i].lower()
            if k in ("sl", "tp", "risk", "rr", "lot") and i + 1 < len(rest):
                vals[k] = rest[i + 1]; i += 2; continue
            try:
                vals.setdefault("lot", str(float(k)))
            except ValueError:
                want = k
            i += 1
        num = lambda k: float(vals[k].rstrip("%")) if k in vals else None
        try:
            sl, tp, lot, rr = num("sl"), num("tp"), num("lot"), num("rr")
            risk = num("risk")
        except ValueError:
            await self._send(client, token, chat_id, self.CALC_HELP)
            return
        # 종목: 정했으면 그 묶음, 아니면 진입가가 비슷한 보유 종목, 그것도 없으면 골드
        g = None
        if want:
            g = next((x for x in symbols.groups() if want in (x["key"], x.get("label", "").lower()) or any(want in n.lower() for n in x["names"])), None)
        pv, bal, sym_name = None, None, (g or {}).get("label")
        async with AsyncSessionLocal() as db:
            accounts = (await db.execute(select(Account).where(Account.lock_enabled == True))).scalars().all()
        for a in accounts:
            try:
                rows = await asyncio.wait_for(worker_get(a.id, "/positions-all"), 5)
            except Exception:
                continue
            for p in rows:
                pg = symbols.group_of(p["symbol"])
                if (g and pg and pg["key"] == g["key"]) or (not g and p.get("price_current") and abs(entry - p["price_current"]) / p["price_current"] < 0.25):
                    pv, sym_name = _point_value(p), p["symbol"]
                    break
            if bal is None:
                bal = await _balance(a.id)
            if pv:
                break
        if not pv:
            g = g or symbols.group_by_key("gold")
            pv, sym_name = (g or {}).get("point") or 1, (g or {}).get("label", "?")
        if risk is not None and vals.get("risk", "").endswith("%"):
            risk = bal * risk / 100 if bal else None
        out = [f"🧮 <b>{'BUY' if side > 0 else 'SELL'} {html.escape(str(sym_name))} @ {entry:g}</b> (1랏 1포인트 = {pv:g})"]
        if sl is not None and risk and not lot:
            lot = int(risk / (abs(entry - sl) * pv) * 100) / 100 if entry != sl else None
            if lot:
                out.append(f"손실 {_f(risk)} 맞추는 랏: <b>{lot:.2f}</b>")
        if sl is None and risk and lot:
            sl = entry - side * risk / (lot * pv)
            out.append(f"손실 {_f(risk)} 되는 SL: <b>{sl:,.2f}</b>")
        if sl is not None and lot:
            v = (sl - entry) * side * lot * pv
            out.append(f"SL {sl:,.2f} 닿으면 <b>{_sw(v)}</b>{_pct(v, bal)}")
        if tp is None and rr and sl is not None:
            tp = entry + side * rr * abs(entry - sl)
            out.append(f"손익비 1:{rr:g} TP: <b>{tp:,.2f}</b>")
        if tp is not None and lot:
            v = (tp - entry) * side * lot * pv
            out.append(f"TP {tp:,.2f} 닿으면 <b>{_sw(v)}</b>{_pct(v, bal)}")
        if sl is not None and tp is not None and sl != entry:
            out.append(f"손익비 <b>1 : {abs(tp - entry) / abs(entry - sl):.2f}</b>")
        if len(out) == 1:
            out.append("랏과 SL(또는 risk)을 넣어 주세요.\n" + self.CALC_HELP)
        await self._send(client, token, chat_id, "\n".join(out))

    # ── /sim : 청산 시뮬레이션 (청산 알림과 같은 모양) ──
    SIM_HELP = ("<b>/sim 사용법</b> - 이 가격에 청산하면 오는 알림을 미리 봅니다\n"
                "• <code>/sim sell 30673 30589 0.2</code> - 방향 진입가 청산가 랏\n"
                "• <code>/sim buy 2650 2670 0.5 골드</code> - 종목을 정해서 (안 정하면 가격이 비슷한 보유 종목, 없으면 골드)\n"
                "증거금·여유 증거금·최대 랏도 같이 보여 줍니다.\n\n"
                "<b>체결 알림 아래 'N배였다면' 줄</b>\n"
                "• <code>/sim 끄기</code> · <code>/sim 켜기</code> - 끄고 켜기 (알림의 [🙈 배수 시뮬레이션 끄기] 버튼도 같음)\n"
                "• <code>/sim 배수 5 10</code> - 몇 배로 볼지")

    async def sim(self, client, token, chat_id: str, args: str) -> None:
        from services.simulate import simulate
        parts = args.replace(",", "").split()
        # 체결 알림 아래 'N배였다면' 줄 켜고 끄기
        if parts and parts[0] in ("끄기", "꺼", "off", "켜기", "켜", "on", "배수"):
            if parts[0] == "배수":
                try:
                    mult = [float(x.rstrip("배x")) for x in parts[1:]]
                    mult = [int(x) if x == int(x) else x for x in mult if 0 < x <= 1000]
                except ValueError:
                    mult = []
                if not mult:
                    await self._send(client, token, chat_id, "예: <code>/sim 배수 5 10</code>")
                    return
                try:
                    update_settings({"telegram": {"trade_sim": True, "trade_sim_mult": mult}})
                except ValueError as e:
                    await self._send(client, token, chat_id, f"⚠️ {html.escape(str(e))}")
                    return
            else:
                update_settings({"telegram": {"trade_sim": parts[0] in ("켜기", "켜", "on")}})
            cfg = telegram_cfg()
            await self._send(client, token, chat_id, (
                f"🧪 체결 알림 아래 배수 시뮬레이션: <b>켜짐</b> ({', '.join(f'{m:g}배' for m in cfg['trade_sim_mult'])})"
                if cfg["trade_sim"] else "🙈 체결 알림 아래 배수 시뮬레이션: <b>꺼짐</b> (다시 켜기: /sim 켜기)"))
            return
        if len(parts) < 4 or parts[0].lower() not in ("buy", "sell", "b", "s", "매수", "매도", "롱", "숏", "long", "short"):
            await self._send(client, token, chat_id, self.SIM_HELP)
            return
        side = "BUY" if parts[0].lower() in ("buy", "b", "매수", "롱", "long") else "SELL"
        try:
            entry, close, lot = float(parts[1]), float(parts[2]), float(parts[3])
        except ValueError:
            await self._send(client, token, chat_id, self.SIM_HELP)
            return
        want = " ".join(parts[4:]).strip().lower()
        async with AsyncSessionLocal() as db:
            accounts = (await db.execute(select(Account).where(Account.lock_enabled == True)
                                         .order_by(Account.is_default.desc(), Account.id))).scalars().all()
            if not accounts:
                await self._send(client, token, chat_id, "MT5 가 켜진 계좌가 없습니다.")
                return
            acc = accounts[0]
            # 종목: 정했으면 그 묶음 key, 아니면 진입가가 비슷한 보유 종목, 없으면 골드
            symbol = None
            if want:
                g = next((x for x in symbols.groups() if want in (x["key"], x.get("label", "").lower())
                          or any(want in n.lower() for n in x["names"])), None)
                symbol = g["key"] if g else want.upper()
            else:
                try:
                    rows = await asyncio.wait_for(worker_get(acc.id, "/positions-all"), 5)
                except Exception:
                    rows = []
                near = next((p for p in rows if p.get("price_current") and abs(entry - p["price_current"]) / p["price_current"] < 0.25), None)
                symbol = near["symbol"] if near else "gold"
            try:
                r = await simulate(db, acc, symbol, side, lot, entry, close)
            except Exception as e:
                await self._send(client, token, chat_id, f"⚠️ 시뮬레이션 실패: {html.escape(str(getattr(e, 'detail', e)))[:200]}")
                return
        body = "\n".join(html.escape(x) for x in r["lines"])
        extra = "\n".join(html.escape(x) for x in r["extra"])
        await self._send(client, token, chat_id,
                         f"🧪 <i>시뮬레이션</i>\n<b>{html.escape(r['title'])}</b>\n{body}"
                         + (f"\n\n{extra}" if extra else "")
                         + f"\n<i>수수료는 최근 평균(랏당 {r['fee_per_lot']:+,.2f}) 추정 · 스왑·스프레드 제외</i>")

    async def show_positions(self, client, token, chat_id: str) -> None:
        """/pos - 종목·방향별로 SL/TP 버튼"""
        async with AsyncSessionLocal() as db:
            accs = (await db.execute(select(Account).where(Account.lock_enabled.is_(True)).order_by(Account.id))).scalars().all()
        sent = False
        for a in accs:
            try:
                rows = await asyncio.wait_for(worker_get(a.id, "/positions-all"), 5)
            except Exception:
                continue
            groups: dict[tuple, list] = {}
            for p in rows:
                groups.setdefault((p["symbol"], p["type"]), []).append(p)
            for (sym, typ), ps in sorted(groups.items()):
                me = ps[0]
                key = f"{a.id}:{me['ticket']}"
                sl = {p.get("sl") for p in ps}
                tp = {p.get("tp") for p in ps}
                d = me.get("digits")
                info = (f"<b>{html.escape(a.account_number)}</b>  {self._describe(me, ps)}\n"
                        f"SL {self._fmt_price(sl.pop(), d) if len(sl) == 1 else '제각각'} · "
                        f"TP {self._fmt_price(tp.pop(), d) if len(tp) == 1 else '제각각'}")
                await self._send(client, token, chat_id, info, reply_markup={"inline_keyboard": [[
                    {"text": "🛑 SL", "callback_data": f"pos:sl:a:{key}"},
                    {"text": "🎯 TP", "callback_data": f"pos:tp:a:{key}"},
                    {"text": "⚖️ 평단 SL", "callback_data": f"pos:be:a:{key}"}]]})
                sent = True
        if not sent:
            await self._send(client, token, chat_id, "열린 포지션이 없습니다.")

    async def _pin(self, client, token, chat_id, mid) -> None:
        p = await self._call(client, token, "pinChatMessage", chat_id=chat_id, message_id=mid, disable_notification=True)
        if p.get("ok"):
            self.state["pinned"] = True
            self._save()
            # 고정 안내 줄('봇이 메시지를 고정했습니다')은 현황보다 나중 메시지지만, 위쪽 고정 방식에선 상관없음
        else:
            print(f"[telegram-live] 메시지 고정 실패: {p.get('description')}")

    # ── 업데이트 (services/updater.py) ──
    async def show_update(self, client, token, chat_id: str) -> None:
        """/update - 새 버전 확인 후 [업데이트] 버튼"""
        from services import updater
        s = await updater.check(notify=False)
        if not s["enabled"]:
            await self._send(client, token, chat_id, "이 설치본은 자동 업데이트를 쓰지 않습니다. (git 으로 받은 폴더 등)")
            return
        if s.get("error"):
            await self._send(client, token, chat_id, html.escape(s["error"]))
            return
        auto = "켜짐 - 새 버전이 나오면 2분 안에 알아서 업데이트" if s.get("auto", False) else "꺼짐 - 알림의 [업데이트] 버튼으로"
        try:
            from services import rust_server                # 🦀 Rust 서버 · 계산 모듈 상태
            rs_line = "\n" + html.escape(await rust_server.status_line())
        except Exception:
            rs_line = ""
        if not s["available"]:
            await self._send(client, token, chat_id, f"✅ 최신 버전입니다 ({html.escape(str(s['current']))})\n자동 업데이트: {auto}{rs_line}",
                             reply_markup={"inline_keyboard": [[updater.auto_button()]]})
            return
        title, body, buttons = updater.offer_message(s["current"], s["latest"])
        await self._send(client, token, chat_id, f"<b>{html.escape(title)}</b>\n{html.escape(body)}",
                         reply_markup={"inline_keyboard": buttons})

    async def update_button(self, client, token, chat_id: str, data: str, message_id) -> str:
        """upd:ask:<버전> → 한 번 더 확인 / upd:go:<버전> → 시작 / upd:no → 취소. 콜백 답(짧은 글)을 돌려줌"""
        from services import updater
        parts = data.split(":")
        action = parts[1] if len(parts) > 1 else ""
        if action == "auto":
            on = (parts[2] if len(parts) > 2 else "") == "on"
            updater.set_auto(on)
            await self._send(client, token, chat_id,
                             "▶️ 자동 업데이트를 켰습니다. 새 버전이 나오면 2분 안에 받아서 서버를 다시 켭니다 (1~2분 동안 잠금 감시가 멈춤)."
                             if on else "⏸ 자동 업데이트를 껐습니다. 새 버전이 나오면 [업데이트] 버튼 알림만 보냅니다.",
                             reply_markup={"inline_keyboard": [[updater.auto_button()]]})
            return "켰습니다" if on else "껐습니다"
        if action == "no":
            if message_id:
                await self._call(client, token, "editMessageText", chat_id=chat_id, message_id=message_id,
                                 text="업데이트를 취소했습니다.")
            return "취소했습니다"
        s = updater.summary()
        if not s["enabled"]:
            return "이 설치본은 자동 업데이트를 쓰지 않습니다"
        if s["downloading"] or s["pending_restart"]:
            return "이미 업데이트 중입니다"
        if not s["available"]:
            return f"이미 최신 버전입니다 ({s['current']})"
        latest = s["latest"]["version"]
        if action == "ask" or (action == "go" and (parts[2] if len(parts) > 2 else "") != latest):
            await self._send(client, token, chat_id,
                             f"<b>{html.escape(str(s['current']))} → {html.escape(latest)} 업데이트할까요?</b>\n"
                             "• 서버가 1~2분 꺼졌다 켜집니다. 그동안 <b>잠금 감시·강제 청산·손실 한도가 멈춥니다</b>.\n"
                             "• 열린 포지션이 있으면 SL이 걸려 있는지 먼저 확인하세요.\n"
                             "• 설정·DB·사진은 그대로 남습니다.",
                             reply_markup={"inline_keyboard": [[
                                 {"text": "✅ 지금 업데이트", "callback_data": f"upd:go:{latest}"},
                                 {"text": "취소", "callback_data": "upd:no"}]]})
            return "확인 메시지를 보냈습니다"
        try:
            updater.apply_in_background("텔레그램")
        except RuntimeError as e:
            return str(e)[:190]
        if message_id:      # 두 번 누르지 않게 버튼을 없앰
            await self._call(client, token, "editMessageText", chat_id=chat_id, message_id=message_id,
                             text=f"⬆️ {s['current']} → {latest} 업데이트를 시작했습니다.")
        return "업데이트를 시작합니다"

    # ── 봇에게 온 메시지·버튼 ──
    async def poll(self, client: httpx.AsyncClient, token: str, confirm: bool) -> None:
        """봇에게 온 메시지 확인.
        confirm=False (chat id를 아직 안 정했을 때): 텔레그램 쪽에서 '읽음 처리'를 하지 않는다.
          → 브라우저로 getUpdates 주소를 열어 chat id를 찾는 예전 방식도 그대로 쓸 수 있음.
        읽은 위치(offset)는 봇마다 따로 저장 - 봇을 바꾸면 번호가 달라서 새 봇 메시지를 못 보는 일 방지."""
        key = token.split(":", 1)[0]
        offsets = self.state.setdefault("offsets", {})
        seen = self.seen.get(key, offsets.get(key, 0) - 1)
        params = {"timeout": 0, "allowed_updates": ["message", "callback_query"]}
        if confirm:
            params["offset"] = max(offsets.get(key, 0), seen + 1)
            params["timeout"] = LONG_POLL_SEC     # 롱 폴링: 버튼·메시지가 오면 텔레그램이 바로 돌려줌 (2초 기다림 없음)
        r = await self._call(client, token, "getUpdates", _timeout=params["timeout"] + 10, **params)
        if not r.get("ok"):
            desc = r.get("description") or "알 수 없는 오류"
            if "webhook" in desc.lower():
                # 이 봇에 웹훅이 걸려 있으면 getUpdates를 못 씀 → 웹훅을 지움 (이 봇은 TraderOS 전용이어야 함)
                d = await self._call(client, token, "deleteWebhook")
                desc = "웹훅이 걸려 있어 지웠습니다" if d.get("ok") else f"웹훅 해제 실패: {d.get('description')}"
            elif r.get("error_code") == 401 or "unauthorized" in desc.lower():
                desc = "봇 토큰이 잘못됐습니다"
            elif r.get("error_code") == 409:
                desc = "같은 봇을 다른 프로그램(다른 서버 등)도 쓰고 있습니다 - 봇은 서버 하나에서만 쓰세요"
            if desc != status["error"]:
                print(f"[telegram-live] 봇 메시지 확인 실패: {desc}")
            status["error"] = desc
            return
        status["last_poll_ok"], status["error"] = time.time(), None
        changed = False
        for u in r.get("result", []):
            if u["update_id"] <= seen:
                continue   # 읽음 처리 안 하는 동안 다시 받은 것 - 이미 처리함
            seen = u["update_id"]
            if confirm:
                offsets[key] = seen + 1
                changed = True
            await self.handle_update(client, token, u)
        self.seen[key] = seen
        if changed:
            self.state.pop("offset", None)   # 예전 형식 (봇 구분 없는 offset)
            self._save()

    # ── 🦀 Rust 가 봇 메시지를 받을 때 (api/internal_router.py /internal/tg-takeover · /internal/tg-update) ──
    async def rust_takeover(self) -> dict | None:
        """Rust 가 '이제 내가 받을게' - Python 은 지금 하던 getUpdates 가 끝나길 기다렸다가 쉼.
        돌려줌: {token, offset} (Rust 가 이어서 받을 위치). 봇이 아직 안 정해졌으면 None"""
        cfg = telegram_cfg()
        token, chat_id = cfg["bot_token"], cfg["chat_id"]
        if not (token and chat_id):
            return None
        first = not self.rust_poll
        try:                                      # Rust 가 '받는 중' 표시를 이미 켠 뒤 부름 → 기억해 둔 상태를 새로 묻게
            from services import rust_server
            rust_server._jobs["at"] = 0
        except Exception:
            pass
        self.rust_poll = True
        for _ in range(70):                       # 롱 폴링(최대 20초 + 여유)이 끝나길
            if not self._polling:
                break
            await asyncio.sleep(0.5)
        if first:
            print("[telegram-live] 🦀 Rust 가 봇 메시지를 받음 - Python 은 넘겨받은 것만 처리")
        key = token.split(":", 1)[0]
        off = max(self.state.get("offsets", {}).get(key, 0), self.seen.get(key, -1) + 1)
        try:
            from services import alert_level
            fp = alert_level.fingerprint()
        except Exception:
            fp = ""
        return {"token": token, "offset": off, "chat_id": str(chat_id), "alert_fp": fp}

    async def inject(self, u: dict, handled: bool = False, sent: list | None = None) -> dict:
        """Rust 가 받은 메시지 · 버튼 하나 - 이미 처리한 번호면 건너뜀 (Rust 가 다시 보내도 한 번만)
        handled=True: Rust 가 이미 답함 (텔레그램 2단계 - src/tgcmd.rs) → Python 은 기록만 (마지막 메시지 · 최근 대화방)"""
        cfg = telegram_cfg()
        token = cfg["bot_token"]
        if not token or not isinstance(u, dict) or not isinstance(u.get("update_id"), int):
            return {"ok": False}
        async with self._inject_lock:            # 받은 순서대로 하나씩 (Python 이 직접 받을 때와 같게)
            key = token.split(":", 1)[0]
            offsets = self.state.setdefault("offsets", {})
            seen = self.seen.get(key, offsets.get(key, 0) - 1)
            if u["update_id"] <= seen:
                return {"ok": True, "dup": True}
            self.seen[key] = u["update_id"]
            offsets[key] = u["update_id"] + 1
            self.state.pop("offset", None)
            self._save()
            status["last_poll_ok"], status["error"] = time.time(), None
            if handled:
                self._note_only(u, sent or [])
                return {"ok": True, "handled": True}
            client = self._client or httpx.AsyncClient()
            try:
                await self.handle_update(client, token, u)
            except Exception as e:
                print(f"[telegram-live] 🦀 넘겨받은 메시지 처리 오류: {e}")
        return {"ok": True}

    def _note_only(self, u: dict, sent: list) -> None:
        """Rust 가 답한 메시지 - handle_update 맨 앞의 기록만 똑같이 (고정 현황을 아래로 내릴지 · 관리 화면 최근 대화방)"""
        msg = u.get("message")
        if msg and msg.get("chat"):
            chat = msg["chat"]
            if not msg.get("pinned_message"):
                note_message(chat["id"], msg.get("message_id"))
            name = chat.get("title") or " ".join(x for x in (chat.get("first_name"), chat.get("last_name")) if x) or chat.get("username") or ""
            recent_chats[:] = [c for c in recent_chats if c["chat_id"] != str(chat["id"])][-4:]
            recent_chats.append({"chat_id": str(chat["id"]), "name": name, "at": time.time()})
        for x in sent:
            try:
                note_message(x[0], x[1])
            except (TypeError, IndexError):
                pass

    async def handle_update(self, client: httpx.AsyncClient, token: str, u: dict) -> None:
        """봇에게 온 메시지 · 버튼 하나 처리 - poll() 과 🦀 Rust 가 넘겨준 것(inject) 이 같이 씀"""
        msg = u.get("message")
        try:
            if msg and msg.get("chat"):
                chat = msg["chat"]
                if not msg.get("pinned_message"):          # 고정 안내 줄은 무시
                    note_message(chat["id"], msg.get("message_id"))
                name = chat.get("title") or " ".join(x for x in (chat.get("first_name"), chat.get("last_name")) if x) or chat.get("username") or ""
                recent_chats[:] = [c for c in recent_chats if c["chat_id"] != str(chat["id"])][-4:]
                recent_chats.append({"chat_id": str(chat["id"]), "name": name, "at": time.time()})
                raw = (msg.get("text") or "").strip()
                text = raw.lower()
                cid = str(chat["id"])
                from services import rooms as _rooms
                mine = _rooms.trusted(cid)                     # 메인 + 내가 정한 알림 전용 방 (근거 · 매물대 · 일지 · 현황 · 흐름) - 명령 · 버튼 다 됨
                in_room = in_jr = False
                _w = raw.split()
                _ask_help = (mine and len(_w) >= 2 and _w[0].startswith("/") and _w[1].lower() in ("도움말", "help")
                             and _w[0].lower().split("@")[0] not in ("/도움말", "/help"))
                _help_done = False
                if _ask_help:                                # '/증거금 도움말' - 그 기능 가이드 (services/telegram_help.py)
                    from services import telegram_help
                    _help_done = await telegram_help.for_command(self, client, token, cid, _w[0].split("@")[0])
                if _help_done:
                    pass
                elif mine and (text.startswith("/묶기") or text.startswith("/batch")):
                    from services import telegram_batch     # 나눠 체결 알림 묶기 시간 · 최근 체결 기록
                    await telegram_batch.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/노트") or text.startswith("/notes")):
                    from services import notes                # 📘 나의 노트 (data/notes.md)
                    await notes.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/시나리오") or text.startswith("/scenario")):
                    from services import scenario             # 🧭 오늘 시나리오 (주봉 ~ 1시간봉 · 매물대)
                    asyncio.get_running_loop().create_task(
                        scenario.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else ""))
                elif mine and (text.startswith("/수렴") or text.startswith("/squeeze")):
                    from services import bb_squeeze           # 4·8시간봉 볼린저 수렴 뒤 원래 추세 검증
                    asyncio.get_running_loop().create_task(
                        bb_squeeze.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else ""))
                elif mine and (text.startswith("/손절원인") or text.startswith("/losscause")):
                    from services import loss_cause           # 손절 원인 ①~④ (지킬님 4가지)
                    asyncio.get_running_loop().create_task(
                        loss_cause.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else ""))
                elif mine and (text.startswith("/목표") or text.startswith("/target")):
                    from services import profit_lock          # 오늘 목표 이익 잠금
                    await profit_lock.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/트레일") or text.startswith("/trail")):
                    from services import trail_sl             # 이익 중 자동 스탑 (본절 이동 · 트레일링)
                    await trail_sl.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/자동손절") or text.startswith("/autosl")):
                    from services import auto_sl              # 자동 손절 켜기 · 끄기 · 배수 · 최대 %
                    await auto_sl.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/예측") or text.startswith("/forecast")):
                    from services import forecast           # 오늘 장 예측 (일봉 · 주봉) · 내 예측
                    await forecast.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/장성격") or text.startswith("/regime")):
                    from services import regime             # 장 성격 · 내 판단 · 알림 설정
                    await regime.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/점검표") or text.startswith("/checklist")):
                    from services import checklist7         # 단타 점검표 (5분봉 · 1시간봉 · 일봉)
                    await checklist7.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/우위표") or text.startswith("/edge")):
                    from services import edge_table          # 더캔이지추격깨 우위표
                    await edge_table.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/백업") or text.startswith("/backup")):
                    from services import backup             # 지금 백업 · 매일 자동 백업 켜기 · 끄기
                    await backup.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/기부") or text.startswith("/donate")):
                    from services import donation            # 기부 기록 넣기 · 목록 · 지우기 + 기부 몫 (했음 · 켜기 · 비율 → services/donate.py)
                    await donation.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/베스트") or text.startswith("/best")):
                    from datetime import timedelta as _td
                    from services import journal as _jr          # 🏆 잘한 · 잘못한 묶음 (지난 며칠 · 기본 30)
                    _w = raw.split()[1:]                             # /베스트 [일수] [개수] - 예: /베스트 90 10 · /베스트 10개 · /베스트 90일
                    _n, _k, _plain, _m = 30, 5, [], False
                    for _x in _w:
                        if _x in ("금액", "돈", "$", "money"):    # /베스트 90 10 금액 → 수익금 순
                            _m = True
                        elif _x.endswith("개") and _x[:-1].isdigit():
                            _k = int(_x[:-1])
                        elif _x.endswith("일") and _x[:-1].isdigit():
                            _n = int(_x[:-1])
                        elif _x.isdigit():
                            _plain.append(int(_x))
                    if _plain:
                        _n = _plain[0]
                    if len(_plain) > 1:
                        _k = _plain[1]
                    _n = max(1, min(_jr.RANK_MAX_DAYS, _n))
                    _k = max(1, min(20, _k))
                    _to = _jr.trading_day()
                    await self._send(client, token, cid, __import__("services.tg_text", fromlist=["cut"]).cut(_jr.rank_text(await _jr.ranked(_to - _td(days=_n - 1), _to, None, _k, money=_m), _k)))
                elif mine and (text.startswith("/장기") or text.startswith("/matouch")):
                    from services import ma_touch            # 3분 · 5분 120이평 터치 알림 설정
                    await ma_touch.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/쌍봉") or text.startswith("/double")):
                    from services import double_pattern      # 더블탑 · 더블바텀 알림 설정
                    await double_pattern.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/되돌림") or text.startswith("/retrace")):
                    from services import retrace             # 1시간봉 되돌림 · 알림 설정
                    await retrace.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/물타기") or text.startswith("/noavg")):
                    from services import no_avg             # 물타기 차단 켜기 · 끄기
                    await no_avg.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/손절없음") or text.startswith("/nosl")):
                    from services import nosl_guard         # 손절 없는 포지션 자동청산 켜기 · 끄기 · %
                    await nosl_guard.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/체결차트") or text.startswith("/tradechart")):
                    from services import trade_chart            # 진입 · 청산 뒤 차트 그림 (5분 · 1시간)
                    await trade_chart.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/알림방") or text.startswith("/alertroom")):
                    from services import rooms              # 알림마다 보낼 방 고르기 · 내 방 만들기
                    await rooms.cmd_route(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/중요도") or text.startswith("/alerts")):
                    from services import alert_level        # 알림 중요도 🔴 긴급 · 🟠 중요 · ⚪ 보통 · 🔕 조용
                    await alert_level.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/도움말") or text.startswith("/help")):
                    from services import telegram_help      # 가이드 목차 · 문서 (docs/guide)
                    await telegram_help.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and text.startswith("/unlock"):
                    await self.start_unlock(client, token, cid, None)
                elif mine and text.startswith("/update"):
                    await self.show_update(client, token, cid)
                elif mine and text.startswith("/sim"):
                    await self.sim(client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and text.startswith("/calc"):
                    await self.calc(client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/복리") or text.startswith("/compound")):
                    from services import compound                # 💹 복리 계산기 (웹 분석 탭 💹 복리 와 같은 계산)
                    await compound.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/구간120") or text.startswith("/ma120")):
                    from services import telegram_grid          # 🧱 120이평 구간 (3분 장기이평)
                    await telegram_grid.cmd_ma120(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and text.startswith("/grids"):
                    from services import telegram_grid
                    await telegram_grid.cmd_grids(self, client, token, cid)
                elif mine and text.startswith("/grid"):
                    from services import telegram_grid
                    await telegram_grid.cmd_grid(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and text.startswith("/ktr"):
                    from services import telegram_grid
                    _a = raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else ""
                    if any(w in _a for w in ("최근", "7일", "일주일", "브리핑", "brief", "recent")):
                        from services import ktr_brief      # 최근 7거래일 KTR · 장 시작 브리핑 켜기·끄기
                        await ktr_brief.cmd(self, client, token, cid, _a)
                    else:
                        await telegram_grid.cmd_ktr(self, client, token, cid, _a)
                elif mine and (text.startswith("/매물대방") or text.startswith("/zoneroom") or text.startswith("/트뷰방") or text.startswith("/tvroom")):
                    from services import rooms                # 📍 매물대 알림만 받는 방 (서버 계산 · 트뷰 웹훅)
                    await rooms.cmd(self, client, token, cid, "tv", raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/매물대") or text.startswith("/zones")):
                    from services import zones              # 매물대 표시 · 도착 알림
                    await zones.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif (mine or in_jr) and (text.startswith("/일지") or text.startswith("/journal")) and not (text.startswith("/일지방") or text.startswith("/journalroom")):
                    from services import journal              # 매매일지 자동 차트 (5분 · 1시간 + 표 + 규칙 점검)
                    asyncio.get_running_loop().create_task(
                        journal.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else ""))
                elif mine and (text.startswith("/비중") or text.startswith("/size")):
                    from services import size_rule            # 비중 1% 규칙 (진입 알림에 기준의 몇 배인지)
                    await size_rule.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/원화") or text.startswith("/krw")):
                    from services import fx                 # 원화 표시 켜고 끄기
                    await fx.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/역방향") or text.startswith("/countertrend")):
                    from services import countertrend       # 역방향 진입 경고 켜고 끄기 · 기준
                    await countertrend.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/날씨") or text.startswith("/weather")):
                    from services import weather_brief      # 아침 날씨 · 동네 · 알림 시각
                    await weather_brief.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/컨디션") or text.startswith("/condition")):
                    from services import weather_brief      # 컨디션 기록 · 컨디션별 손익
                    await weather_brief.cmd_condition(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/손실률") or text.startswith("/lossrate")):
                    from services import float_loss
                    await float_loss.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/증거금") or text.startswith("/margin")):
                    from services import margin_alert       # 증거금 사용률 알림 켜기·끄기 · 단계
                    await margin_alert.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/봉") or text.startswith("/bars")):
                    from services import bar_export          # 과거 봉 zip 으로 받기 (연구용)
                    await bar_export.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/현황방") or text.startswith("/liveroom")):
                    from services import rooms                # 📊 실시간 현황만 있는 방
                    await rooms.cmd(self, client, token, cid, "live", raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                    self.force.set()
                elif mine and (text.startswith("/흐름방") or text.startswith("/flowroom")):
                    from services import rooms                # 📈 장 흐름 알림 방 (원웨이 · 장 성격 · 우위표 …)
                    await rooms.cmd(self, client, token, cid, "flow", raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/일지방") or text.startswith("/journalroom")):
                    from services import rooms                # 📒 매매일지 그림만 받는 방
                    await rooms.cmd(self, client, token, cid, "journal", raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/근거방") or text.startswith("/reasonroom")):
                    from services import reason_room          # 📝 진입 · 청산 근거만 받는 대화방
                    await reason_room.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif (mine or in_room) and (text.startswith("/근거") or text.startswith("/reasons")):
                    from services import telegram_tags
                    await telegram_tags.cmd_reasons(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/지표") or text.startswith("/events")):
                    from services import telegram_events
                    await telegram_events.cmd_events(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/문구") or text.startswith("/phrases")):
                    from services import telegram_phrases
                    await telegram_phrases.cmd_phrases(self, client, token, cid)
                elif mine and (text.startswith("/돌파") or text.lower().startswith("/bob") or text.startswith("/breakout")):
                    from services import breakout
                    await breakout.cmd(self, client, token, cid)
                elif mine and (text.startswith("/잔고") or text.startswith("/wallet")):
                    from services import wallets
                    await wallets.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/출금") or text.startswith("/withdraw")):
                    from services import withdraw_notice
                    await withdraw_notice.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/서버") or text.startswith("/server")):
                    from services import telegram_server
                    await telegram_server.cmd(self, client, token, cid)
                elif mine and (text.startswith("/무작위") or text.startswith("/random")):
                    from services import telegram_guides
                    await telegram_guides.cmd_random(self, client, token, cid)
                elif mine and (text.startswith("/지침") or text.startswith("/guide")):
                    from services import telegram_guides       # 목록 · 중요도 · 추가 · 고치기 · 지우기 · 규칙
                    await telegram_guides.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/계좌") or text.startswith("/accounts")):
                    from services import telegram_accounts
                    await telegram_accounts.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/잠금") or text.startswith("/lock")):
                    from services import self_lock
                    await self_lock.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/표시") or text.startswith("/show")):
                    _a = raw.split(None, 1)[1].strip() if len(raw.split(None, 1)) > 1 else ""
                    if _a in ("위", "위로", "고정", "top"):          # /표시 위 · /표시 아래 - 현황 위치
                        await self.show_button(client, token, cid, "lv:pos:top", None)
                        await self._send(client, token, cid, "📌 실시간 현황을 <b>맨 위에 고정</b>합니다.")
                    elif _a in ("아래", "아래로", "bottom"):
                        await self.show_button(client, token, cid, "lv:pos:bottom", None)
                        await self._send(client, token, cid, "⬇️ 실시간 현황을 <b>맨 아래</b>로 유지합니다 (다른 메시지가 오면 다시 맨 아래로).")
                    else:
                        await self.show_button(client, token, cid, "lv:menu", None)
                elif mine and (text.startswith("/원웨이") or text.startswith("/oneway")):
                    from services import oneway
                    await oneway.cmd(self, client, token, cid, raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/손익") or text.startswith("/pnl")):
                    from services import telegram_report
                    await telegram_report.cmd(self, client, token, cid, "p", raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and (text.startswith("/통계") or text.startswith("/stats")):
                    from services import telegram_report
                    await telegram_report.cmd(self, client, token, cid, "s", raw.split(None, 1)[1] if len(raw.split(None, 1)) > 1 else "")
                elif mine and text.startswith("/pos"):
                    await self.show_positions(client, token, cid)
                elif mine and text.startswith("/cancel"):
                    p = self.pending.pop(cid, None)
                    if p:
                        await self._send(client, token, cid, {"pos": "SL/TP 설정을 그만뒀습니다.", "grid": "직접 입력을 그만뒀습니다. 설정 메시지의 버튼은 그대로 쓸 수 있습니다.",
                                          "tag": "입력을 그만뒀습니다. 근거 메시지의 버튼은 그대로 쓸 수 있습니다.",
                                          "phr": "문구 입력을 그만뒀습니다."}
                                         .get(p.get("type"), "잠금 풀기를 그만뒀습니다."))
                elif in_room and raw and not raw.startswith("/") and (self.pending.get(cid) or {}).get("type") == "tag":
                    from services import telegram_tags
                    await telegram_tags.text_input(self, client, token, cid, raw)
                elif in_room and (text.startswith("/cancel") or text.startswith("/취소")):
                    if self.pending.pop(cid, None):
                        await self._send(client, token, cid, "입력을 그만뒀습니다. 근거 메시지의 버튼은 그대로 쓸 수 있습니다.")
                elif mine and raw and not raw.startswith("/") and cid in self.pending:
                    if self.pending[cid].get("type") == "pos":
                        await self.try_pos(client, token, cid, raw)
                    elif self.pending[cid].get("type") == "grid":
                        from services import telegram_grid
                        await telegram_grid.wiz_text(self, client, token, cid, raw)
                    elif self.pending[cid].get("type") == "tag":
                        from services import telegram_tags
                        await telegram_tags.text_input(self, client, token, cid, raw)
                    elif self.pending[cid].get("type") == "phr":
                        from services import telegram_phrases
                        await telegram_phrases.text_input(self, client, token, cid, raw)
                    else:
                        await self.try_unlock(client, token, cid, raw, int(msg.get("date") or time.time()))
                elif text.startswith("/start") or text.startswith("/id"):
                    a = await self._call(client, token, "sendMessage", chat_id=chat["id"],
                                         text=f"이 대화의 chat id: {chat['id']}\n관리 화면 텔레그램 탭의 chat id 칸에 넣으세요.")
                    if a.get("ok"):
                        note_message(chat["id"], a["result"]["message_id"])
                    if not a.get("ok"):
                        print(f"[telegram-live] /start 답장 실패: {a.get('description')}")
                    else:
                        print(f"[telegram-live] /start 받음 - chat id {chat['id']} ({name})")
        except Exception as e:                 # 명령 처리 중 오류 - 아무 반응 없이 끝나지 않게 이유를 답장
            print(f"[telegram-live] 명령 처리 실패: {e!r}")
            try:
                ch = (msg or {}).get("chat") or {}
                if ch.get("id") is not None and __import__("services.rooms", fromlist=["trusted"]).trusted(str(ch["id"])):
                    await self._send(client, token, str(ch["id"]), command_error_text(e))
            except Exception:
                pass
        cb = u.get("callback_query")
        if cb:
            data = cb.get("data") or ""
            cid = str(((cb.get("message") or {}).get("chat") or {}).get("id", ""))
            answer = ""
            if data == "live:refresh":
                self.force.set()
                answer = "갱신합니다"
            elif data.startswith("lv:"):           # 실시간 현황 표시 항목
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    try:
                        answer = await self.show_button(client, token, cid, data, (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("unlock:"):
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 잠금을 풀 수 있습니다"
                else:
                    answer = "문구를 보냈습니다"
            elif data.startswith("pos:"):
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    answer = await self.pos_button(client, token, cid, data)
            elif data.startswith("m120:"):        # 120이평 터치 알림의 [🧱 이대로 구간 주문] → 미리보기 (services/telegram_grid.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import telegram_grid
                    try:
                        answer = await telegram_grid.ma120_button(self, client, token, cid, data)
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("grid:") or data.startswith("ktr:") or data.startswith("gw:"):
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import telegram_grid
                    try:
                        fn = telegram_grid.wiz_button if data.startswith("gw:") else telegram_grid.button
                        answer = await fn(self, client, token, cid, data, (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("nsl:"):         # 손절 없는 포지션 자동청산 [✋ 버티기] [🗡 지금 청산] (services/nosl_guard.py)
                from services import alert_level, nosl_guard
                if cid not in alert_level.chats():
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    answer = await nosl_guard.button(self, client, token, cid, data)
            elif data == "simoff":                # 체결 알림 아래 'N배였다면' 줄 끄기 (다시 켜기: /sim 켜기)
                from services import alert_level
                if cid not in alert_level.chats():
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    update_settings({"telegram": {"trade_sim": False}})
                    answer = "🙈 배수 시뮬레이션을 껐어요 - 다시 켜려면 /sim 켜기"
                    m = cb.get("message") or {}
                    rows = [r for r in ((m.get("reply_markup") or {}).get("inline_keyboard") or [])
                            if not any(b.get("callback_data") == "simoff" for b in r)]
                    await self._call(client, token, "editMessageReplyMarkup", chat_id=cid, message_id=m.get("message_id"),
                                     reply_markup={"inline_keyboard": rows})
            elif data.startswith("ua:"):          # 🔴 긴급 알림 [✅ 확인] - 다시 알림 멈춤 (services/alert_level.py)
                from services import alert_level
                if cid not in alert_level.chats():
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    alert_level.ack(data[3:])
                    answer = "✅ 확인했어요 - 다시 알림을 멈춥니다"
                    m = cb.get("message") or {}
                    rows = [r for r in ((m.get("reply_markup") or {}).get("inline_keyboard") or [])
                            if not any(str(b.get("callback_data", "")).startswith("ua:") for b in r)]
                    await self._call(client, token, "editMessageReplyMarkup", chat_id=cid, message_id=m.get("message_id"),
                                     reply_markup={"inline_keyboard": rows})
            elif data.startswith("al:"):          # /중요도 알림마다 중요도 바꾸기 (services/alert_level.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import alert_level
                    try:
                        answer = await alert_level.button(self, client, token, cid, data, (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("tc:"):          # 📈 체결 차트 시간봉 바꾸기 (services/trade_chart.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import trade_chart
                    try:
                        answer = await trade_chart.button(cid, data, (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("ar:"):          # /알림방 알림마다 방 바꾸기 (services/rooms.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import rooms
                    try:
                        answer = await rooms.button(self, client, token, cid, data, (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("hp:"):          # /도움말 가이드 문서 버튼 (services/telegram_help.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import telegram_help
                    try:
                        answer = await telegram_help.button(self, client, token, cid, data, (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("wx:") or data.startswith("cond:"):   # 날씨 동네 고르기 · 컨디션 기록 (services/weather_brief.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import weather_brief
                    try:
                        answer = await weather_brief.button(self, client, token, cid, data, cb.get("message") or {})
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("ktr7:"):        # 최근 7거래일 KTR (services/ktr_brief.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import ktr_brief
                    try:
                        answer = await ktr_brief.button(self, client, token, cid, data, (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("la:"):          # 손실회피 체크 예·아니오 (services/la_answer.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import la_answer
                    try:
                        answer = await la_answer.button(self, client, token, cid, data, cb.get("message") or {})
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("tg:"):          # 체결 알림의 진입·청산 근거 (services/telegram_tags.py) - 메인방 · 📝 근거방
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import telegram_tags
                    try:
                        answer = await telegram_tags.button_pressed(self, client, token, cid, data,
                                                                    (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("ev:"):          # /지표 새로고침·주요만 (services/telegram_events.py)
                from services import telegram_events
                try:
                    answer = await telegram_events.button(self, client, token, cid, data,
                                                          (cb.get("message") or {}).get("message_id"))
                except Exception as e:
                    answer = f"실패: {e}"[:190]
            elif data.startswith("ph:"):          # /문구 확인 문구 관리 (services/telegram_phrases.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import telegram_phrases
                    try:
                        answer = await telegram_phrases.button(self, client, token, cid, data,
                                                               (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("gd:"):          # /지침 중요도 (services/telegram_guides.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import telegram_guides
                    try:
                        answer = await telegram_guides.button(self, client, token, cid, data,
                                                              (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("fx:"):          # /원화 켜기 · 끄기 버튼 (services/fx.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import fx
                    if data.startswith("fx:s"):
                        fx.set_sltp(data == "fx:s1")
                        answer = "예상 SL·TP 원화를 켰습니다" if data == "fx:s1" else "예상 SL·TP 원화를 껐습니다"
                    elif data.startswith("fx:b"):
                        fx.set_bal(data == "fx:b1")
                        answer = "잔고 원화 표시를 켰습니다" if data == "fx:b1" else "잔고 원화 표시를 껐습니다"
                    else:
                        fx.set_on(data == "fx:1")
                        answer = "원화 표시를 켰습니다" if data == "fx:1" else "원화 표시를 껐습니다"
            elif data.startswith("ac:"):          # /계좌 기본 계좌 바꾸기 (services/telegram_accounts.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import telegram_accounts
                    try:
                        answer = await telegram_accounts.button(self, client, token, cid, data,
                                                                (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("lk:"):          # 스스로 잠그기 (services/self_lock.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import self_lock
                    try:
                        answer = await self_lock.button(self, client, token, cid, data,
                                                        (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("bo:"):          # /BOB 시간봉·기준·켜기 버튼 (services/breakout.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import breakout
                    try:
                        answer = await breakout.button(self, client, token, cid, data,
                                                       (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("ow:"):          # /원웨이 시간봉·켜기 버튼 (services/oneway.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import oneway
                    try:
                        answer = await oneway.button(self, client, token, cid, data,
                                                     (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("rp:"):          # /손익 · /통계 기간 버튼 (services/telegram_report.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import telegram_report
                    try:
                        answer = await telegram_report.button(self, client, token, cid, data,
                                                              (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("mt5:"):         # MT5 재시작 (services/telegram_mt5.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import telegram_mt5
                    try:
                        answer = await telegram_mt5.button(self, client, token, cid, data,
                                                           (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("ad:"):          # 첫 진입 추가 리밋 (services/addon.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import addon
                    try:
                        answer = await addon.button(self, client, token, cid, data,
                                                    (cb.get("message") or {}).get("message_id"))
                    except Exception as e:
                        answer = f"실패: {e}"[:190]
            elif data.startswith("fc:"):           # 오늘 장 예측 - 내 예측 버튼 (services/forecast.py)
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import forecast
                    answer = await forecast.button(data)
            elif data.startswith("jr:"):           # /일지 나쁜순 번호 버튼 → 그 묶음 그림 (services/journal.py) - 메인 · 📒 일지방
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    from services import journal
                    asyncio.get_running_loop().create_task(journal.send_key(self, client, token, cid, data[3:]))
                    answer = "📒 그림 보내는 중… (처음이면 조금 걸려요)"
            elif data.startswith("upd:"):
                if not __import__("services.rooms", fromlist=["trusted"]).trusted(cid):   # 메인 · 알림 전용 방 (services/rooms.py)
                    answer = "등록된 대화에서만 쓸 수 있습니다"
                else:
                    answer = await self.update_button(client, token, cid, data,
                                                      (cb.get("message") or {}).get("message_id"))
            await self._call(client, token, "answerCallbackQuery", callback_query_id=cb["id"], text=answer)
            if data.startswith("unlock:") and answer == "문구를 보냈습니다":
                try:
                    await self.start_unlock(client, token, cid, int(data.split(":", 1)[1]))
                except ValueError:
                    pass

    async def run(self) -> None:
        """봇 메시지·버튼 확인과 실시간 고정 메시지 갱신을 따로 돌림.
        (예전엔 한 줄로 돌아서, 실시간 메시지를 만드는 몇 초 동안 - 특히 청산 직후 - 누른 버튼이 늦게 처리됐음)"""
        print("[telegram-live] 시작")
        async with httpx.AsyncClient() as client:
            self._client = client
            live_task = asyncio.create_task(self._live_loop(client))
            from services import oneway                 # 원웨이 장 알림 (services/oneway.py)
            oneway_task = asyncio.create_task(oneway.loop())
            from services import withdraw_notice         # 출금 알림 (services/withdraw_notice.py)
            wd_task = asyncio.create_task(withdraw_notice.loop(self, client))
            from services import alert_level             # 🔴 긴급 알림 다시 보내기 (확인 누를 때까지)
            ua_task = asyncio.create_task(alert_level.loop(self, client))
            from services import wallets                 # 바이낸스 · 개인 지갑 입금 알림 (services/wallets.py)
            wallet_task = asyncio.create_task(wallets.loop(self, client))
            from services import breakout                # 돌파캔들(BOB) · 반대 포지션 알림 (services/breakout.py)
            bo_task = asyncio.create_task(breakout.loop())
            try:
                await self._poll_loop(client)
            finally:
                live_task.cancel()
                oneway_task.cancel()
                wd_task.cancel()
                ua_task.cancel()
                wallet_task.cancel()
                bo_task.cancel()

    async def _poll_loop(self, client: httpx.AsyncClient) -> None:
        while True:
            if self.rust_poll:                    # 🦀 Rust 가 받는 중 - 쉼 (Rust 가 멈추면 15초 안에 다시 Python 이 받음)
                try:
                    from services import rust_server
                    alive = await rust_server.handles("telegram_poll")
                except Exception:
                    alive = False
                if alive:
                    await asyncio.sleep(2)
                    continue
                self.rust_poll = False
                print("[telegram-live] 🦀 Rust 가 봇 메시지를 안 받음 → Python 이 다시 받음")
            wait = POLL_SEC
            try:
                cfg = telegram_cfg()
                token, chat_id = cfg["bot_token"], cfg["chat_id"]
                status["has_token"] = bool(token)
                if not token:
                    await asyncio.sleep(5)
                    continue
                if status["bot"] is None:
                    me = await self._call(client, token, "getMe")
                    if me.get("ok"):
                        status["bot"] = "@" + (me["result"].get("username") or "")
                        print(f"[telegram-live] 봇 {status['bot']} 연결됨 - 봇에게 /start 를 보내면 chat id를 알려줍니다")
                        await self._call(client, token, "setMyCommands", commands=[
                            {"command": "unlock", "description": "거래 잠금 풀기 (문구 직접 입력)"},   # 자주 쓰는 것부터 (메뉴에서 위에 보임)
                            {"command": "pos", "description": "포지션 SL/TP 설정"},
                            {"command": "pnl", "description": "손익 - 오늘·주·월 (/손익 어제)"},
                            {"command": "lock", "description": "스스로 잠그기 - 정한 시간 동안 문구로도 못 풂 (/잠금 90)"},
                            {"command": "calc", "description": "SL·TP 예상 손익 계산"},
                            {"command": "ktr", "description": "KTR 표 (장 × 시간봉) · /ktr 최근 (7거래일) · /ktr 브리핑"},
                            {"command": "grid", "description": "구간매매 - 버튼으로 하나씩 설정 (또는 한 줄로)"},
                            {"command": "grids", "description": "진행 중인 구간매매·청산"},
                            {"command": "lossrate", "description": "평가손실 경고 - 잔고의 몇 % 손실에서 알릴지 (/손실률 5 10 20)"},
                            {"command": "margin", "description": "증거금 사용률 알림 · 잠금 (/margin 알림 10 20 30 · /margin 잠금 20)"},
                            {"command": "withdraw", "description": "출금 가능액 · 출금 알림 (/출금 알림 30 · /출금 큰수익 20)"},
                            {"command": "wallet", "description": "바이낸스 · 개인 지갑 잔고 (/잔고 · /잔고 추가 네트워크 주소 이름)"},
                            {"command": "events", "description": "이번 주 지표 발표·지표일 잠금 (/지표)"},
                            {"command": "holiday", "description": "휴장 · 조기 종료 - 앞으로 3일 (/휴장)"},
                            {"command": "condition", "description": "오늘 컨디션 기록 · 컨디션별 손익 (/컨디션)"},
                            {"command": "weather", "description": "오늘 날씨 · 동네 · 아침 알림 (/날씨 서울 강남구)"},
                            {"command": "stats", "description": "매매 통계 - 승률·PF·종목·장별 (/통계)"},
                            {"command": "bob", "description": "돌파캔들(BOB) 알림 - 반대 포지션 경고 · 시간봉 켜기·끄기"},
                            {"command": "oneway", "description": "원웨이 장 - 지금 몇 KTR 갔는지·알림 설정 (/원웨이)"},
                            {"command": "show", "description": "실시간 현황에 보일 것 · 위치 (/표시 · /표시 위 · /표시 아래)"},
                            {"command": "help", "description": "가이드 - 기능마다 쓰는 법 · 알림 예시 (/도움말 · /증거금 도움말)"},
                            {"command": "alerts", "description": "알림 중요도 - 🔴 긴급 · 🟠 중요 · ⚪ 보통 · 🔕 조용 (/중요도)"},
                            {"command": "zones", "description": "매물대 표시 · 도착 알림 (/매물대 골드)"},
                            {"command": "countertrend", "description": "역방향 진입 경고 켜기·끄기·기준 (/역방향)"},
                            {"command": "krw", "description": "손익 원화 표시 켜기·끄기 (/원화)"},
                            {"command": "nosl", "description": "손절 없는 포지션 자동청산 (/손절없음 켜기 · 10 · 대기 60)"},
                            {"command": "noavg", "description": "물타기 차단 - 손실 중 같은 방향 추가 진입은 바로 청산 (/물타기 켜기 · 끄기)"},
                            {"command": "forecast", "description": "오늘 장 예측 (일봉 · 주봉) + 내 예측 · 채점 비교 (/예측 나스닥 큰 추세)"},
                            {"command": "checklist", "description": "단타 점검표 - 일봉캔들 · 이평선 · 추세선 · 캔들 · 볼린저 (/점검표 골드)"},
                            {"command": "edge", "description": "더캔이지추격깨 우위표 - 1시간·2시간봉 마감마다 (/우위표 켜기 · 골드 2h · 강할때만)"},
                            {"command": "retrace", "description": "1시간봉 되돌림 - 방금 끝난 1시간봉을 몇 % 되돌렸나 (/되돌림 알림 50 100 · 큰봉만)"},
                            {"command": "best", "description": "잘한 거래 · 잘못한 거래 - /베스트 [일수] [개수] 예: /베스트 90 10 (R 순)"},
                            {"command": "matouch", "description": "🎯 3분 · 5분 120이평 터치 알림 - /장기 켜기 · 끄기 · 골드 3분 · 다가옴 0.3"},
                            {"command": "double", "description": "더블탑 · 더블바텀 알림 - /쌍봉 켜기 · 끄기 · 시간봉 5m 10m 1h 2h · 기준 0.3"},
                            {"command": "backup", "description": "백업 - 거래 DB · 설정 · 기록을 압축해 지금 받기 (매일 07:30 자동 · /백업 끄기)"},
                            {"command": "donate", "description": "기부 - 기록 넣기 /기부 30000 메모 · 기부 몫 /기부 했음 · 켜기 · 비율"},
                            {"command": "regime", "description": "장 성격 - 추세 · 횡보 · 응축 + 과거 통계, 내 판단 넣기 (/장성격 나스닥 횡보)"},
                            {"command": "notes", "description": "📘 나의 노트 - 나에게 해당되는 이야기 모음 (/노트 · /노트 지킬 · /노트 추가 내용)"},
                            {"command": "zoneroom", "description": "📍 매물대방 - 매물대 도착 · 익절 자리 알림만 받는 대화방 (/매물대방 -100… · 끄기)"},
                            {"command": "liveroom", "description": "📊 현황방 - 실시간 현황만 있는 대화방 (/현황방 -100… · 끄기)"},
                            {"command": "flowroom", "description": "📈 흐름방 - 원웨이 · 장 성격 · 우위표 등 장 흐름 알림 방 (/흐름방 -100… · 끄기)"},
                            {"command": "compound", "description": "💹 복리 계산기 (/복리 1000 2% 252 · 월 · 추가 100 · 인출 50% · 변동 1.2%)"},
                            {"command": "ma120", "description": "🧱 120이평 구간 - 3분 장기이평 구간 주문 (/구간120 골드 매수 · 랏 바꾸기)"},
                            {"command": "tradechart", "description": "📈 체결 차트 - 진입 · 청산 뒤 5분 · 1시간 그림 (/체결차트 5분 1시간 · 끄기)"},
                            {"command": "alertroom", "description": "📮 알림방 - 알림마다 보낼 방 고르기 · 내 방 만들기 (/알림방)"},
                            {"command": "journalroom", "description": "📒 일지방 - 매매일지 그림만 받는 대화방 (/일지방 -100… · 끄기)"},
                            {"command": "reasonroom", "description": "📝 근거방 - 진입 · 청산 근거만 받는 대화방 (/근거방 -100… · 끄기)"},
                            {"command": "scenario", "description": "🧭 오늘 시나리오 - 주봉~1시간봉 우위 · 가까운 매물대 (/시나리오 끄기 · 시간 08:30)"},
                            {"command": "squeeze", "description": "4·8시간봉 볼린저 수렴 뒤 원래 추세로 갔나 검증 (/수렴 730)"},
                            {"command": "losscause", "description": "손절 원인 - 기본더블비 반대 · 120이평 반대 · 돌파봉 무시 · 고저 깬 뒤 역매매 (/손절원인 30)"},
                            {"command": "target", "description": "오늘 목표 이익 잠금 - +3R 이면 다음 거래일까지 새 진입 막기 (/목표 켜기 · /목표 3)"},
                            {"command": "trail", "description": "이익 중 자동 스탑 - +1R 이면 본절, 그 뒤 ATR 거리로 따라감 (/트레일 켜기)"},
                            {"command": "autosl", "description": "SL 없이 진입하면 자동으로 SL 걸기 (/자동손절 켜기 · 묶음 10 · 배수 1.5)"},
                            {"command": "size", "description": "비중 1% 규칙 - 진입이 기준의 몇 배인지 (/비중)"},
                            {"command": "journal", "description": "매매일지 차트 - 5분 · 1시간 + 표 + 규칙 점검 (/일지 · /일지 12-10 · /일지 나쁜순)"},
                            {"command": "batch", "description": "나눠 체결 알림 묶기 시간 · 왜 따로 왔는지 (/묶기 10)"},
                            {"command": "reasons", "description": "근거 없는 거래 모아 보기 (/근거 3일)"},
                            {"command": "accounts", "description": "계좌 목록 · 기본 계좌(★) 바꾸기 (/계좌)"},
                            {"command": "guide", "description": "지침 목록 · 중요도 · 추가 · 고치기 · 지우기 · 규칙 (/지침)"},
                            {"command": "random", "description": "지침 하나 무작위로 보기 (/무작위)"},
                            {"command": "phrases", "description": "잠금 풀기 확인 문구 보기·추가·수정 (/문구)"},
                            {"command": "bars", "description": "과거 봉 파일로 받기 (/bars 90 · /bars 90 gold · /bars 400 1분)"},
                            {"command": "sim", "description": "청산 시뮬레이션 (알림 미리보기)"},
                            {"command": "server", "description": "서버 PC 사양 · 상태 (CPU · 램 · 저장공간 · IP) (/서버)"},
                            {"command": "update", "description": "새 버전 확인·업데이트"},
                            {"command": "cancel", "description": "잠금 풀기 그만두기"},
                            {"command": "id", "description": "이 대화의 chat id 보기"},
                        ])
                self._polling = True
                try:
                    if not self.rust_poll:
                        await self.poll(client, token, confirm=bool(chat_id))
                finally:
                    self._polling = False
                if chat_id and not status["error"]:
                    wait = 0                  # 롱 폴링이 이미 기다렸음 - 바로 다음 확인
            except asyncio.CancelledError:
                raise
            except Exception as e:
                print(f"[telegram-live] 오류: {e}")
            if wait:
                await asyncio.sleep(wait)

    async def _live_loop(self, client: httpx.AsyncClient) -> None:
        """실시간 고정 메시지 - live_interval_sec 마다, 또는 force 가 켜지면 바로"""
        next_update = 0.0
        rs_live = False
        while True:
            try:
                from services import rust_server
                if await rust_server.handles("live"):            # 🦀 Rust 가 고치는 중 (rust/server/src/lvl.rs) - 바로 갱신 신호만 넘김
                    rs_live = True
                    if self.force.is_set():
                        self.force.clear()
                        await rust_server.live_force()
                    if time.time() - getattr(self, "_py_built_at", 0) >= 600:     # 10분마다 Python 도 만들어 그림자로 맞춰 봄 (보내지는 않음)
                        self._shadow_live(await self.build_text())
                        self._py_built_at = time.time()
                    try:
                        await asyncio.wait_for(self.force.wait(), 1)
                    except asyncio.TimeoutError:
                        pass
                    continue
                if rs_live:                                        # Rust 가 멈춤 - Rust 가 쓰던 메시지 번호를 넘겨받음
                    rs_live = False
                    self._adopt_rust_live()
                cfg = telegram_cfg()
                token, chat_id = cfg["bot_token"], cfg["chat_id"]
                from services import rooms                       # 📊 현황방이 있으면 실시간 현황은 그 방에만 (services/rooms.py)
                chat_id = rooms.chat("live") or chat_id
                if token and chat_id and cfg["live_enabled"]:
                    forced = self.force.is_set()
                    if forced or time.time() >= next_update:
                        self.force.clear()
                        await self.update(client, token, chat_id, force=forced, position=cfg["live_position"])
                        next_update = time.time() + cfg["live_interval_sec"]
                else:
                    self.force.clear()
            except asyncio.CancelledError:
                raise
            except Exception as e:
                print(f"[telegram-live] 실시간 메시지 오류: {e}")
            try:
                await asyncio.wait_for(self.force.wait(), 1)
            except asyncio.TimeoutError:
                pass


live = TelegramLive()
