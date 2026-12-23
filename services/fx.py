# services/fx.py
#
# 원화 표시 - 손익 · 금액을 달러 옆에 원화(≈₩)로 같이 보여줌 (웹 · 텔레그램)
#   켜고 끄기: 설정 display.krw (텔레그램 /원화 켜기|끄기 · 웹 손익 칸의 ₩ 버튼 · 관리 화면)
#   환율: open.er-api.com (USD→KRW, 하루 몇 번 갱신) → 안 되면 업비트 USDT 원화 시세. 30분마다 새로 받음
#   환율을 아직 못 받았으면 원화 표시는 그냥 빠짐 (달러만)
#   🦀 Rust 서버가 환율을 받고 있으면 (/rs/health jobs 에 "fx") 그 값(/rs/fx)을 1분마다 가져와 씀 - 두 쪽 환율이 같게
#      Rust 가 꺼지면 다시 직접 받음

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


def bal_on() -> bool:
    """잔고 · 평가금에도 원화 (display.krw_balance)"""
    return bool((get_settings().get("display") or {}).get("krw_balance", False))


def sltp_on() -> bool:
    """예상 SL · TP 손익에도 원화 (display.krw_sltp · 기본 켜짐 - 손익 원화가 켜져 있을 때만)"""
    return on() and bool((get_settings().get("display") or {}).get("krw_sltp", True))


def rate() -> float | None:
    return _rate


def info() -> dict:
    return {"krw": on(), "krw_balance": bal_on(), "krw_sltp": sltp_on(), "rate": _rate, "source": _src, "ts": int(_ts) or None}


def won(v: float, sign: bool = True) -> str:
    """달러 → '+₩17,300' (환율이 없으면 '')"""
    if _rate is None or v is None:
        return ""
    w = round(v * _rate)
    s = ("-" if w < 0 else "+" if w > 0 and sign else "")
    return f"{s}₩{abs(w):,}"


def suffix(v: float, sign: bool = True) -> str:
    """원화 표시가 켜져 있으면 ' (≈+₩17,300)', 꺼져 있거나 환율이 없으면 ''"""
    if not on() or _rate is None or v is None or round(v * _rate) == 0:     # 0원은 안 붙임
        return ""
    return f" (≈{won(v, sign)})"


def sltp_suffix(v: float) -> str:
    """예상 SL · TP (닿으면) 손익 원화 - /원화 켜기 + /원화 sltp 켜기 일 때만"""
    if not sltp_on() or _rate is None or v is None or round(v * _rate) == 0:
        return ""
    return f" (≈{won(v)})"


def bal_suffix(v: float) -> str:
    """잔고 · 평가금 원화 ' (≈₩1,723,000)' - /원화 잔고 켜기 일 때만"""
    if not bal_on() or _rate is None or v is None:
        return ""
    return f" (≈{won(v, sign=False)})"


async def _from_rust() -> bool:
    """Rust 서버가 받은 환율을 가져옴 - 가져왔으면 True"""
    global _rate, _src, _ts
    try:
        from services import rust_server
        if not await rust_server.handles("fx"):
            return False
        from services.worker_client import shared_client
        j = (await shared_client().get(rust_server.BASE + "/rs/fx", timeout=3)).json()
        v = j.get("rate")
        if isinstance(v, (int, float)) and not isinstance(v, bool) and 500 < v < 5000:
            _rate, _src, _ts = float(v), str(j.get("source") or ""), float(j.get("ts") or time.time())
            return True
    except Exception as e:
        print(f"[fx] Rust 환율 못 받음: {e}")
    return False


async def refresh() -> None:
    global _rate, _src, _ts
    if await _from_rust():
        return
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
        try:
            from services import rust_server
            rs = await rust_server.handles("fx")
        except Exception:
            rs = False
        await asyncio.sleep(60 if rs else REFRESH_SEC if _rate else 120)


def set_on(v: bool) -> None:
    update_settings({"display": {"krw": bool(v)}})


def set_bal(v: bool) -> None:
    update_settings({"display": {"krw_balance": bool(v)}})


def set_sltp(v: bool) -> None:
    update_settings({"display": {"krw_sltp": bool(v)}})


def save_display(p: dict) -> None:
    """🦀 Rust 가 /원화 켜기 · 끄기를 읽은 뒤 저장 부탁 (api/internal_router.py /internal/save)"""
    update_settings({"display": {k: bool(v) for k, v in p.items() if k in ("krw", "krw_balance", "krw_sltp")}})


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    """/원화 · /원화 켜기 · /원화 끄기 · /원화 잔고 켜기 · /원화 잔고 끄기"""
    a = arg.strip().split()
    tgt = set_on
    if a[:1] in (["잔고"], ["평가금"], ["balance"]):
        tgt, a = set_bal, a[1:]
    elif a[:1] and a[0].lower() in ("sltp", "sl", "tp", "예상", "sl/tp", "sl·tp"):
        tgt, a = set_sltp, a[1:]
    if a[:1] in (["켜기"], ["켜"], ["on"]):
        tgt(True)
    elif a[:1] in (["끄기"], ["꺼"], ["off"]):
        tgt(False)
    if _rate is None:
        await refresh()
    r = f"1달러 = {_rate:,.1f}원 ({'업비트 USDT' if _src == 'upbit-usdt' else '환율 API'} · 30분마다 갱신)" if _rate else "환율을 아직 못 받았습니다"
    sl_raw = bool((get_settings().get("display") or {}).get("krw_sltp", True))
    text = (f"💱 원화 표시 · 손익 <b>{'켜짐' if on() else '꺼짐'}</b> · 예상 SL·TP <b>{'켜짐' if sl_raw else '꺼짐'}</b>"
            f" · 잔고 <b>{'켜짐' if bal_on() else '꺼짐'}</b>\n{r}\n"
            + (f"예: 손익 +$12.40{suffix(12.40)}\n" if on() and _rate else "")
            + (f"예: 평가금 1,234.50{bal_suffix(1234.5)}\n" if bal_on() and _rate else "")
            + (f"예: SL 닿으면 -$12.30{sltp_suffix(-12.3)}\n" if sltp_on() and _rate else "")
            + "\n<i>/원화 켜기 · 끄기 - 손익 · 금액 옆에 원화\n/원화 sltp 켜기 · 끄기 - 예상 SL · TP(닿으면) 손익에도 (손익 원화가 켜져 있을 때)"
              "\n/원화 잔고 켜기 · 끄기 - 잔고 · 평가금 옆에도 원화 (웹 · 텔레그램)</i>")
    kb = {"inline_keyboard": [[{"text": "손익 ₩ 끄기" if on() else "손익 ₩ 켜기", "callback_data": f"fx:{0 if on() else 1}"},
                               {"text": "잔고 ₩ 끄기" if bal_on() else "잔고 ₩ 켜기", "callback_data": f"fx:b{0 if bal_on() else 1}"}],
                              [{"text": "예상 SL·TP ₩ 끄기" if sl_raw else "예상 SL·TP ₩ 켜기", "callback_data": f"fx:s{0 if sl_raw else 1}"}]]}
    await live._send(client, token, cid, text, reply_markup=kb)
