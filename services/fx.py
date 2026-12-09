# services/fx.py
#
# 원화 표시 - 손익 · 금액을 달러 옆에 원화(≈₩)로 같이 보여줌 (웹 · 텔레그램)
#   켜고 끄기: 설정 display.krw (텔레그램 /원화 켜기|끄기 · 웹 손익 칸의 ₩ 버튼 · 관리 화면)
#   환율: open.er-api.com (USD→KRW, 하루 몇 번 갱신) → 안 되면 업비트 USDT 원화 시세. 30분마다 새로 받음
#   환율을 아직 못 받았으면 원화 표시는 그냥 빠짐 (달러만)

import asyncio
import time

import httpx

from services.settings_service import get_settings, update_settings

REFRESH_SEC = 30 * 60
_rate: float | None = None
_src = ""
_ts = 0.0


def on() -> bool:
    return bool((get_settings().get("display") or {}).get("krw", False))


def rate() -> float | None:
    return _rate


def info() -> dict:
    return {"krw": on(), "rate": _rate, "source": _src, "ts": int(_ts) or None}


def won(v: float, sign: bool = True) -> str:
    """달러 → '+₩17,300' (환율이 없으면 '')"""
    if _rate is None or v is None:
        return ""
    w = round(v * _rate)
    s = ("-" if w < 0 else "+" if w > 0 and sign else "")
    return f"{s}₩{abs(w):,}"


def suffix(v: float, sign: bool = True) -> str:
    """원화 표시가 켜져 있으면 ' (≈+₩17,300)', 꺼져 있거나 환율이 없으면 ''"""
    if not on() or _rate is None or v is None:
        return ""
    return f" (≈{won(v, sign)})"


async def refresh() -> None:
    global _rate, _src, _ts
    async with httpx.AsyncClient(timeout=10) as c:
        try:
            r = await c.get("https://open.er-api.com/v6/latest/USD")
            v = float(r.json()["rates"]["KRW"])
            if 500 < v < 5000:
                _rate, _src, _ts = v, "er-api", time.time()
                return
        except Exception as e:
            print(f"[fx] er-api 실패: {e}")
        try:
            r = await c.get("https://api.upbit.com/v1/ticker", params={"markets": "KRW-USDT"})
            v = float(r.json()[0]["trade_price"])
            if 500 < v < 5000:
                _rate, _src, _ts = v, "upbit-usdt", time.time()
        except Exception as e:
            print(f"[fx] 업비트 실패: {e}")


async def loop() -> None:
    while True:
        try:
            await refresh()
        except Exception as e:
            print(f"[fx] 환율 받기 실패: {e}")
        await asyncio.sleep(REFRESH_SEC if _rate else 120)


def set_on(v: bool) -> None:
    update_settings({"display": {"krw": bool(v)}})


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    """/원화 · /원화 켜기 · /원화 끄기"""
    a = arg.strip()
    if a in ("켜기", "켜", "on"):
        set_on(True)
    elif a in ("끄기", "꺼", "off"):
        set_on(False)
    if _rate is None:
        await refresh()
    r = f"1달러 = {_rate:,.1f}원 ({'업비트 USDT' if _src == 'upbit-usdt' else '환율 API'} · 30분마다 갱신)" if _rate else "환율을 아직 못 받았습니다"
    text = (f"💱 원화 표시 <b>{'켜짐' if on() else '꺼짐'}</b>\n{r}\n"
            + (f"예: +$12.40{suffix(12.40)}\n" if on() and _rate else "")
            + "\n<i>/원화 켜기 · /원화 끄기 - 손익 · 금액 옆에 원화(≈₩)를 같이 보여줌 (웹 · 텔레그램)</i>")
    kb = {"inline_keyboard": [[{"text": "₩ 끄기" if on() else "₩ 켜기", "callback_data": f"fx:{0 if on() else 1}"}]]}
    await live._send(client, token, cid, text, reply_markup=kb)
