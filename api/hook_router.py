# api/hook_router.py
#
# 폰 알림 받기 - 안드로이드 MacroDroid 가 토스 앱 알림을 그대로 보내면 토스뱅크 잔고(은행 '직접 입력' 칸)를 갱신
#   POST /hook/bank?token=…&name=토스뱅크   본문: 알림 제목 + 내용 (그냥 글자)
#   POST /hook/tv?token=…                    트레이딩뷰 웹훅 - 매물대 지표 alert() (services/zones.py tv_hook) · token = /매물대 웹훅 에 보이는 값
#   token: 관리 화면 '지갑' 탭에 보이는 값 (settings "banks.hook_token") - 틀리면 403
#   /hook/ 은 '비밀번호 로그인(public)' 방식에서도 쿠키 없이 들어오게 열어 둠 (대신 token 으로 막음)
#
# 토스 알림 모양 (2026-11 실제 화면 기준)
#   토스뱅크 체크카드 : "6,000원 결제 | (주)공차코리아 잔액 2,664,301원"  ← 잔액이 있으면 그 값으로 맞춤
#                       "3,900원 결제 | 메가커피(송정점)"                  ← 잔액 없으면 빼기
#                       "100원 캐시백"                                     ← 더하기
#   입출금            : "40,000원 출금 | 내 토스뱅크 통장 → 고예준"         ← 빼기
#                       "116,036원 입금 | PAYOUT → 내 토스뱅크 통장"        ← 더하기
#   토스페이          : "13,900원 결제 완료 토스뱅크 · 맥도날드 …"          ← 토스뱅크에서 나간 것만 빼기
#   그 밖(소비 분석 · 현금영수증 · 복권 …)은 넘김
#   더하기·빼기는 오차가 쌓일 수 있어서, '잔액'이 찍힌 알림이 오면 그 값으로 다시 맞춤
#   같은 금액이 2분 안에 또 오면(카드·토스페이 알림이 겹치는 경우) 한 번만 셈
#
# 카카오뱅크 알림 모양 (2026-12 실제 화면 기준) - name 에 '카카오' 가 들어 있으면 이 방식으로 읽음
#   제목 "입금 1원" · 내용 "보낸사람 → 입출금통장(0930)"   ← 입금 더하기 (출금은 빼기)
#   알림에 '잔액' 이 안 찍혀서 더하기·빼기만 함 → 오차가 쌓이면 관리 화면 / 텔레그램 /잔고 은행 카카오뱅크 금액 으로 다시 맞춤
#   acct=0930 을 붙이면 내용에 (0930) 이 있는 알림만 셈 (계좌가 여러 개일 때)
import asyncio
import hmac
import re
import time

from fastapi import APIRouter, HTTPException, Request

router = APIRouter()

_N = r"([0-9][0-9,]*)\s*원"
_BAL = re.compile(r"잔액\s*[:：]?\s*" + _N)
_RULES = [  # (정규식, 부호, 이름) - 위에서부터 처음 맞는 것 하나
    (re.compile(_N + r"\s*(?:결제\s*)?취소"), +1, "결제 취소"),
    (re.compile(_N + r"\s*캐시백"), +1, "캐시백"),
    (re.compile(_N + r"\s*입금"), +1, "입금"),
    (re.compile(_N + r"\s*출금(?!\s*안내)"), -1, "출금"),
    (re.compile(_N + r"\s*결제\s*완료"), -1, "토스페이 결제"),     # 토스뱅크에서 나간 것만 (아래에서 확인)
    (re.compile(_N + r"\s*결제(?!\s*(?:완료|취소|예정|일))"), -1, "카드 결제"),
]
_recent: list[tuple[float, int, float]] = []          # (시각, 부호, 금액) - 겹치는 알림 거르기
DUP_SEC = 120


def parse_toss(text: str) -> tuple[str, float, str] | None:
    """('set', 잔액, 이유) | ('add', ±금액, 이유) | None"""
    t = " ".join(text.split())
    m = _BAL.findall(t)
    if m:
        return "set", float(m[-1].replace(",", "")), "잔액"
    for rx, sign, why in _RULES:
        mm = rx.search(t)
        if not mm:
            continue
        if why == "토스페이 결제" and "토스뱅크" not in t:
            return None                                # 다른 카드·계좌로 낸 토스페이 결제
        return "add", sign * float(mm.group(1).replace(",", "")), why
    return None


_KK = re.compile(r"(?<![가-힣])(입금|출금)\s*" + _N)


def parse_kakao(text: str, acct: str = "") -> tuple[str, float, str] | None:
    """카카오뱅크 알림 → ('add', ±금액, 이유) | None  (잔액이 안 찍혀서 'set' 은 없음)"""
    t = " ".join(text.split())
    if acct and f"({acct})" not in t:
        return None                                    # 다른 계좌 알림
    mm = _KK.search(t)
    if not mm:
        return None
    sign = 1 if mm.group(1) == "입금" else -1
    return "add", sign * float(mm.group(2).replace(",", "")), mm.group(1)


@router.post("/hook/bank")
async def hook_bank(request: Request, token: str = "", name: str = "토스뱅크", acct: str = ""):
    from services import banks
    good = banks.hook_token()
    if not token or not hmac.compare_digest(token, good):
        raise HTTPException(403, "token 이 맞지 않습니다")
    body = (await request.body()).decode("utf-8", "replace")[:2000]
    name = (name or "토스뱅크").strip()[:20]
    kakao = "카카오" in name
    p = parse_kakao(body, acct.strip()) if kakao else parse_toss(body)
    if not p:
        return {"ok": False, "reason": "잔고와 관계없는 알림이라 넘김"}
    kind, v, why = p
    cur = next((m for m in banks.cfg()["manual"] if m["name"] == name), None)
    if kind == "set":
        amount = v
        t = " ".join(body.split())                     # 같은 결제의 토스페이 알림이 뒤따라와도 또 빼지 않게
        for rx, sign, _ in _RULES:
            mm = rx.search(t)
            if mm:
                _recent.append((time.time(), sign, float(mm.group(1).replace(",", ""))))
                break
    else:
        if not kakao:                                  # 카카오뱅크는 알림이 겹치지 않아 같은 금액도 그대로 셈 (1원씩 두 번 등)
            now = time.time()
            _recent[:] = [x for x in _recent if now - x[0] < DUP_SEC]
            sign = 1 if v > 0 else -1
            if any(s == sign and abs(a - abs(v)) < 0.5 for _, s, a in _recent):
                return {"ok": False, "reason": f"{why} {abs(v):,.0f}원 - 2분 안에 같은 금액 알림이 이미 있어 한 번만 셈"}
            _recent.append((now, sign, abs(v)))
        if cur is None:
            return {"ok": False, "reason": f"'{name}' 잔액을 아직 모름 - 관리 화면에 한 번 넣거나 '잔액'이 찍힌 알림을 기다림"}
        amount = cur["amount"] + v
    banks.set_manual_one(name, amount, via="알림")
    try:
        from services import wallets
        wallets._cache.clear()
    except Exception:
        pass
    return {"ok": True, "name": name, "amount": amount, "why": why, "change": None if kind == "set" else v}


@router.post("/hook/tv")
async def tv_webhook(request: Request, token: str = ""):
    """트레이딩뷰 웹훅 - 매물대 지표(zones_box.pine) alert() 를 텔레그램으로 (익절 자리 알림도)"""
    from services import zones
    secret = zones.tv_secret(create=False)
    if not secret or not hmac.compare_digest(token.encode(), secret.encode()):
        raise HTTPException(403, "token 이 맞지 않습니다")
    raw = (await request.body()).decode("utf-8", "replace")[:4000]
    # 바로 "받았어요" 하고 차트 그리기 · 텔레그램 · 포지션 확인은 뒤에서 - 트뷰는 웹훅 답을 몇 초 넘게 안 기다림 (늦으면 실패 · 다시 보냄)
    t = asyncio.create_task(_tv_bg(zones, raw))
    _TV_TASKS.add(t)
    t.add_done_callback(_TV_TASKS.discard)
    return {"ok": True, "queued": True}


_TV_TASKS: set = set()


async def _tv_bg(zones, raw: str) -> None:
    try:
        await zones.tv_hook(raw)
    except Exception as e:
        print(f"[hook/tv] 처리 실패: {e}")
