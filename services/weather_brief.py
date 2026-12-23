"""아침 날씨 · 컨디션 체크 (텔레그램)

── 1) 아침 날씨 ───────────────────────────────────────────────────────
  매일 정한 시각(기본 07:00)에 정한 동네의 오늘 최저 · 최고기온, 일교차, 어제와의 차이, 강수 확률을 보냄.
  일교차가 WARN_DIFF 도 이상이거나 최저기온이 어제보다 WARN_DROP 도 넘게 내려가면 ⚠ 감기 조심 줄을 붙임.
  날씨: Open-Meteo (무료 · 키 없음). 동네 찾기: OpenStreetMap Nominatim → 없으면 Open-Meteo 지명 검색.

── 2) 컨디션 체크 ─────────────────────────────────────────────────────
  아침 날씨 아래 [😀 좋음] [😐 보통] [🤒 안 좋음] 버튼 (cond:<g|n|b>:<날짜>).
  안 좋음 → 크기 줄이기 안내 + [🔒 오늘 끝까지] [🔒 2시간] 잠금 버튼 (services/self_lock.py 의 lk:ask - 한 번 더 확인)
  /컨디션 → 오늘 기록 버튼 + 지난 기록, 컨디션별 그날 청산 손익 합계 (모든 계좌, 한국 날짜 기준)

명령
  /날씨                 오늘 날씨 보기 (동네를 안 정했으면 사용법)
  /날씨 서울 강남구      동네 정하기 (여러 곳이 나오면 버튼으로 고름)
  /날씨 시간 7:30       아침 알림 시각
  /날씨 끄기 · 켜기      아침 알림 끄고 켜기
  /컨디션               컨디션 기록 · 컨디션별 손익

저장: data/weather.json {"enabled","place","lat","lon","hour","minute","sent":날짜,"cands":[...]}
      data/condition.json {"YYYY-MM-DD": "g"|"n"|"b"}
"""
from __future__ import annotations

import asyncio
import html
import json
import os
from datetime import date, datetime, timedelta
from zoneinfo import ZoneInfo

KST = ZoneInfo("Asia/Seoul")
WARN_DIFF = 10        # 일교차 이 도 이상이면 경고
WARN_DROP = 5         # 최저기온이 어제보다 이 도 넘게 내려가면 경고
LOOP_SEC = 30
UA = "TraderOS/1.0 (personal trading assistant)"
COND = {"g": "😀 좋음", "n": "😐 보통", "b": "🤒 안 좋음"}
DEFAULTS = {"enabled": True, "place": "", "lat": None, "lon": None, "hour": 7, "minute": 0}

# WMO 날씨 코드 → (이모지, 한글)
_WMO = [((0,), "☀️", "맑음"), ((1, 2), "🌤", "구름 조금"), ((3,), "☁️", "흐림"), ((45, 48), "🌫", "안개"),
        ((51, 53, 55, 56, 57), "🌦", "이슬비"), ((61, 63, 65, 66, 67, 80, 81, 82), "🌧", "비"),
        ((71, 73, 75, 77, 85, 86), "🌨", "눈"), ((95, 96, 99), "⛈", "뇌우")]


def _wmo(code) -> tuple[str, str]:
    for codes, e, t in _WMO:
        if code in codes:
            return e, t
    return "🌡", "날씨"


# ── 저장 ──
def _path(name: str) -> str:
    from db.session import DATA_DIR
    return os.path.join(DATA_DIR, name)


def _load(name: str) -> dict:
    try:
        with open(_path(name), encoding="utf-8") as f:
            return json.load(f)
    except (OSError, ValueError):
        return {}


def _save(name: str, d: dict) -> None:
    p = _path(name)
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p + ".tmp", "w", encoding="utf-8") as f:
        json.dump(d, f, ensure_ascii=False)
    os.replace(p + ".tmp", p)


def cfg() -> dict:
    return {**DEFAULTS, **_load("weather.json")}


def save_cfg(patch: dict) -> dict:
    c = {**cfg(), **patch}
    _save("weather.json", c)
    return c


def conditions() -> dict:
    return _load("condition.json")


def set_condition(day: str, level: str) -> None:
    d = conditions()
    d[day] = level
    _save("condition.json", d)


# ── 동네 찾기 · 날씨 ──
async def geocode(q: str) -> list[dict]:
    """[{"name": 짧은 이름, "lat", "lon"}] 최대 5곳"""
    import httpx
    out: list[dict] = []
    async with httpx.AsyncClient(timeout=10, headers={"User-Agent": UA}) as c:
        try:
            r = await c.get("https://nominatim.openstreetmap.org/search",
                            params={"q": q, "format": "jsonv2", "limit": 5, "countrycodes": "kr", "accept-language": "ko"})
            for x in r.json():
                parts = [p.strip() for p in x.get("display_name", "").split(",") if p.strip() and p.strip() != "대한민국"
                         and not p.strip().isdigit()]
                name = " ".join(reversed(parts[:3])) or q
                out.append({"name": name, "lat": float(x["lat"]), "lon": float(x["lon"])})
        except Exception as e:
            print(f"[weather] Nominatim 실패: {e}")
        if not out:            # 지명 검색 (마지막 낱말로 찾고 앞 낱말이 시 · 도 이름에 있으면 앞으로)
            words = q.split()
            try:
                r = await c.get("https://geocoding-api.open-meteo.com/v1/search",
                                params={"name": words[-1], "count": 10, "language": "ko", "countryCode": "KR"})
                rows = r.json().get("results") or []
                if len(words) > 1:
                    rows.sort(key=lambda x: words[0][:2] not in (x.get("admin1") or "") + (x.get("admin2") or ""))
                for x in rows[:5]:
                    name = " ".join(p for p in (x.get("admin1"), x.get("admin2"), x.get("name")) if p and p not in ("대한민국",))
                    out.append({"name": name, "lat": x["latitude"], "lon": x["longitude"]})
            except Exception as e:
                print(f"[weather] Open-Meteo 지명 검색 실패: {e}")
    seen, uniq = set(), []
    for x in out:
        if x["name"] not in seen:
            seen.add(x["name"])
            uniq.append(x)
    return uniq


async def forecast(lat: float, lon: float) -> dict:
    import httpx
    async with httpx.AsyncClient(timeout=10, headers={"User-Agent": UA}) as c:
        r = await c.get("https://api.open-meteo.com/v1/forecast", params={
            "latitude": lat, "longitude": lon, "timezone": "Asia/Seoul", "past_days": 1, "forecast_days": 2,
            "daily": "temperature_2m_max,temperature_2m_min,precipitation_probability_max,weather_code",
            "current": "temperature_2m,apparent_temperature,weather_code"})
        r.raise_for_status()
        return r.json()


def _t(v) -> str:
    return "-" if v is None else f"{v:.0f}°"


def weather_text(place: str, d: dict, today: date) -> tuple[str, bool]:
    """(글, 감기 조심 경고가 있나)"""
    dl = d.get("daily") or {}
    days = dl.get("time") or []
    key = today.isoformat()
    i = days.index(key) if key in days else (1 if len(days) > 1 else 0)
    mx, mn = dl["temperature_2m_max"][i], dl["temperature_2m_min"][i]
    pmn = dl["temperature_2m_min"][i - 1] if i > 0 else None
    rain = (dl.get("precipitation_probability_max") or [None] * len(days))[i]
    e, txt = _wmo((dl.get("weather_code") or [None] * len(days))[i])
    cur = d.get("current") or {}
    diff = None if mx is None or mn is None else mx - mn
    out = [f"{e} <b>오늘 날씨</b> · {html.escape(place)}",
           f"{txt} · 최저 {_t(mn)} / 최고 {_t(mx)}" + (f" (일교차 {diff:.0f}°)" if diff is not None else "")]
    if pmn is not None and mn is not None and abs(mn - pmn) >= 1:
        out.append(f"최저기온이 어제보다 {abs(mn - pmn):.0f}° {'낮아요' if mn < pmn else '높아요'}")
    extra = []
    if rain is not None:
        extra.append(f"강수 확률 {rain:.0f}%")
    if cur.get("temperature_2m") is not None:
        extra.append(f"지금 {_t(cur['temperature_2m'])} (체감 {_t(cur.get('apparent_temperature'))})")
    if extra:
        out.append(" · ".join(extra))
    warn = []
    if diff is not None and diff >= WARN_DIFF:
        warn.append(f"일교차가 {diff:.0f}°로 커요")
    if pmn is not None and mn is not None and pmn - mn > WARN_DROP:
        warn.append("갑자기 추워졌어요")
    if warn:
        out.append(f"\n⚠ {' · '.join(warn)}. 감기 조심하고, 컨디션이 안 좋으면 크기를 줄이세요.")
    return "\n".join(out), bool(warn)


def cond_markup(day: str) -> dict:
    return {"inline_keyboard": [[{"text": v, "callback_data": f"cond:{k}:{day}"} for k, v in COND.items()]]}


async def _morning_text(c: dict, today: date) -> str:
    d = await forecast(c["lat"], c["lon"])
    text, _ = weather_text(c["place"], d, today)
    return text + "\n\n<b>오늘 컨디션은 어때요?</b>"


# ── 컨디션별 손익 ──
async def _pnl_by_day(days: list[str]) -> dict[str, float]:
    if not days:
        return {}
    from sqlalchemy import select
    from db.models.trade import Trade
    from db.session import AsyncSessionLocal
    start = datetime.fromisoformat(min(days)).replace(tzinfo=KST) - timedelta(days=1)
    out: dict[str, float] = {}
    async with AsyncSessionLocal() as db:
        rows = (await db.execute(select(Trade.close_time, Trade.profit, Trade.commission)
                                 .where(Trade.close_time != None, Trade.close_time >= start))).all()
    for t, p, cm in rows:
        t = t if t.tzinfo else t.replace(tzinfo=KST)
        k = t.astimezone(KST).date().isoformat()
        if k in days:
            out[k] = out.get(k, 0.0) + (p or 0.0) + (cm or 0.0)
    return out


async def condition_text() -> str:
    recs = conditions()
    today = datetime.now(KST).date().isoformat()
    out = [f"🩺 <b>컨디션</b> · 오늘: {COND.get(recs.get(today), '아직 기록 안 함')}"]
    if not recs:
        out.append("\n아직 기록이 없습니다. 아래 버튼이나 아침 날씨 알림의 버튼으로 기록하면, 쌓인 뒤 컨디션별 손익을 보여 줍니다.")
        return "\n".join(out)
    days = sorted(recs)[-60:]
    pnl = await _pnl_by_day(days)
    rows = []
    for k in ("g", "n", "b"):
        ds = [d for d in days if recs[d] == k]
        traded = [d for d in ds if d in pnl]
        if ds:
            tot = sum(pnl.get(d, 0.0) for d in ds)
            avg = tot / len(traded) if traded else 0.0
            rows.append(f"{COND[k]:<6} {len(ds):>3}일 · 손익 {tot:+,.0f} · 거래한 날 평균 {avg:+,.0f}")
    out.append("\n<b>컨디션별 그날 손익</b> (최근 60일 기록, 모든 계좌)\n<pre>" + html.escape("\n".join(rows)) + "</pre>")
    last = [f"{d[5:]} {COND[recs[d]]}" + (f" · {pnl[d]:+,.0f}" if d in pnl else "") for d in days[-7:]][::-1]
    out.append("<b>최근 기록</b>\n" + "\n".join(last))
    return "\n".join(out)


# ── 텔레그램 ──
HELP = ("<b>/날씨 사용법</b>\n"
        "• <code>/날씨</code> - 오늘 날씨\n"
        "• <code>/날씨 서울 강남구</code> - 동네 정하기 (시 · 구, 시 · 군 · 동 모두 됨)\n"
        "• <code>/날씨 시간 7:30</code> - 아침 알림 시각\n"
        "• <code>/날씨 끄기</code> · <code>/날씨 켜기</code> - 아침 알림 끄고 켜기\n"
        f"아침 알림에는 일교차({WARN_DIFF}° 이상) · 갑자기 추워짐 경고와 컨디션 체크 버튼이 붙습니다. 기록은 <code>/컨디션</code>")


async def cmd(live, client, token, cid: str, args: str) -> None:
    a = args.strip()
    c = cfg()
    if a in ("끄기", "꺼", "off", "켜기", "켜", "on"):
        c = save_cfg({"enabled": a in ("켜기", "켜", "on")})
        await live._send(client, token, cid, f"🌤 아침 날씨 알림: <b>{'켜짐' if c['enabled'] else '꺼짐'}</b>"
                         + (f" · 매일 {c['hour']:02d}:{c['minute']:02d}" if c["enabled"] else ""))
        return
    if a.startswith("시간"):
        v = a[2:].strip().replace("시", ":").replace("분", "").replace(" ", "")
        try:
            h, m = (v.split(":") + ["0"])[:2]
            h, m = int(h), int(m or 0)
            assert 0 <= h <= 23 and 0 <= m <= 59
        except (ValueError, AssertionError):
            await live._send(client, token, cid, "예: <code>/날씨 시간 7:30</code>")
            return
        save_cfg({"hour": h, "minute": m})
        await live._send(client, token, cid, f"⏰ 아침 날씨 알림을 매일 <b>{h:02d}:{m:02d}</b>에 보냅니다.")
        return
    if a in ("도움말", "help", "?"):
        await live._send(client, token, cid, HELP)
        return
    if a:                                    # 동네 정하기
        found = await geocode(a)
        if not found:
            await live._send(client, token, cid, f"'{html.escape(a)}' 를 찾지 못했습니다. <code>/날씨 서울 강남구</code> 처럼 시 · 구로 넣어 보세요.")
            return
        if len(found) == 1:
            await _set_place(live, client, token, cid, found[0], None)
            return
        save_cfg({"cands": found})
        kb = {"inline_keyboard": [[{"text": x["name"], "callback_data": f"wx:pick:{i}"}] for i, x in enumerate(found)]}
        await live._send(client, token, cid, "📍 어느 곳인가요?", reply_markup=kb)
        return
    if c.get("lat") is None:
        await live._send(client, token, cid, "아직 동네를 정하지 않았습니다.\n\n" + HELP)
        return
    try:
        text, _ = weather_text(c["place"], await forecast(c["lat"], c["lon"]), datetime.now(KST).date())
    except Exception as e:
        await live._send(client, token, cid, f"⚠️ 날씨를 가져오지 못했습니다: {html.escape(str(e))[:150]}")
        return
    state = f"매일 {c['hour']:02d}:{c['minute']:02d}" if c["enabled"] else "꺼짐 (/날씨 켜기)"
    await live._send(client, token, cid, text + f"\n\n<i>아침 알림: {state} · 바꾸기 /날씨 도움말</i>")


async def _set_place(live, client, token, cid, x: dict, message_id) -> None:
    c = save_cfg({"place": x["name"], "lat": x["lat"], "lon": x["lon"], "cands": []})
    text = f"📍 날씨 동네: <b>{html.escape(x['name'])}</b>"
    try:
        w, _ = weather_text(c["place"], await forecast(c["lat"], c["lon"]), datetime.now(KST).date())
        text += "\n\n" + w
    except Exception:
        pass
    text += f"\n\n<i>아침 알림: {'매일 %02d:%02d' % (c['hour'], c['minute']) if c['enabled'] else '꺼짐 (/날씨 켜기)'}</i>"
    if message_id:
        await live._call(client, token, "editMessageText", chat_id=cid, message_id=message_id, text=text, parse_mode="HTML")
    else:
        await live._send(client, token, cid, text)


async def cmd_condition(live, client, token, cid: str, args: str) -> None:
    today = datetime.now(KST).date().isoformat()
    await live._send(client, token, cid, await condition_text(), reply_markup=cond_markup(today))


async def button(live, client, token, cid: str, data: str, message) -> str:
    """wx:pick:<i> · cond:<g|n|b>:<날짜>"""
    p = data.split(":")
    mid = (message or {}).get("message_id")
    if p[0] == "wx" and len(p) > 2 and p[1] == "pick":
        cands = cfg().get("cands") or []
        try:
            x = cands[int(p[2])]
        except (ValueError, IndexError):
            return "다시 /날씨 동네 로 찾아 주세요"
        await _set_place(live, client, token, cid, x, mid)
        return "정했습니다"
    if p[0] == "cond" and len(p) > 2 and p[1] in COND:
        day = p[2]
        set_condition(day, p[1])
        old = (message or {}).get("text") or ""      # 텔레그램이 돌려주는 text 는 꾸밈(굵게 등)이 빠진 글
        if mid and old.startswith("🩺"):           # /컨디션 메시지 - 새 기록으로 다시 그림
            await live._call(client, token, "editMessageText", chat_id=cid, message_id=mid,
                             text=await condition_text(), parse_mode="HTML", reply_markup=cond_markup(day))
        elif mid:                                  # 아침 날씨 - 버튼을 없애고 기록한 값을 붙임
            base = old.rsplit("\n\n🩺", 1)[0]
            await live._call(client, token, "editMessageText", chat_id=cid, message_id=mid,
                             text=html.escape(base) + f"\n\n🩺 {day[5:]} 컨디션: <b>{COND[p[1]]}</b>",
                             parse_mode="HTML", reply_markup={"inline_keyboard": []})
        if p[1] == "b":
            kb = {"inline_keyboard": [[{"text": "🔒 오늘 끝까지 잠그기", "callback_data": "lk:ask:day"},
                                       {"text": "🔒 2시간", "callback_data": "lk:ask:120"}]]}
            await live._send(client, token, cid,
                             "🤒 몸이 안 좋은 날은 판단력과 참을성이 먼저 떨어지고, 빨리 만회하고 싶은 마음이 커지기 쉬워요.\n"
                             "오늘은 쉬는 게 가장 좋은 매매예요. 하더라도 <b>크기는 절반 이하, 진입은 한 번만</b> 하세요.",
                             reply_markup=kb)
        return f"기록했어요: {COND[p[1]]}"
    return ""


# ── 아침 알림 ──
async def loop(live=None) -> None:
    from services import alert_level
    from services.ktr_brief import _tg
    await asyncio.sleep(50)
    while True:
        try:
            from services import rust_server
            if await rust_server.handles("weather"):          # 🦀 Rust 가 보내고 있으면 쉼 (rust/server/src/weather.rs)
                await asyncio.sleep(LOOP_SEC)
                continue
            c = cfg()
            now = datetime.now(KST)
            today = now.date().isoformat()
            due = now.replace(hour=c["hour"], minute=c["minute"], second=0, microsecond=0)
            if (c["enabled"] and c.get("lat") is not None and c.get("sent") != today
                    and due <= now < due + timedelta(hours=3)):
                text = await _morning_text(c, now.date())
                lv, text = alert_level.decorate_html("weather", text)
                if lv != "off":                                  # 🚫 끔 (/중요도)
                    await asyncio.to_thread(_tg, "sendMessage", text=text, parse_mode="HTML", reply_markup=cond_markup(today),
                                            disable_web_page_preview=True, **({"disable_notification": True} if lv == "quiet" else {}))
                save_cfg({"sent": today})
        except Exception as e:
            print(f"[weather] 아침 날씨 실패: {e}")
        await asyncio.sleep(LOOP_SEC)
