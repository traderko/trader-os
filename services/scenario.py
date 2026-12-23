"""🧭 아침 시나리오 카드 (지킬님 '시나리오 매매') - 텔레그램 /시나리오 (/scenario) · 매일 아침 · 웹 실시간 차트 아래 '시나리오'

주봉 → 일봉 → 8시간 → 4시간 → 2시간 → 1시간 차례로 (마감한 봉 기준)
  - 20 / 120 이평: 정배열 · 역배열 (±0.5) · 최근 15봉 안 골크 · 데크 (±1)
  - 골크(데크) 뒤 첫 120이평 터치 (최근 3봉 안, 크로스 뒤 처음 닿음 · ATR × 0.25 여유) = 강한 자리 (±2)
  - 더블비 (수축원비 · 돌파 · 기본 · 변곡 - 우위표와 같은 판정 services/edge_table.double_bb)
  - 20,2 볼린저 폭이 직전 120봉 중 아래 20% = 수축 (원비 · 큰 움직임 전)
  봉마다 점수 = 첫 터치 × 2 + 크로스 + 더블비 + 배열 × 0.5 → 1 이상 ▲ · -1 이하 ▼ · 그 사이 -
  전체 = 주 1 · 일 2 · 8h 1.5 · 4h 1.5 · 2h 1 · 1h 1 가중합 → ±2 이상이면 '매수 · 매도 우위', 아니면 '엇갈림'
매물대 (services/zones.py 와 같은 것 + 직전 미장 고저)
  - 박스 · 횡보 · AM · BOB · 전일 · 저번주 고저 · 장 시가박스 · 1시간 120이평 · 직전 미장(뉴욕 09:30~16:00) 고저
  - 지금 가격 위 · 아래 가장 가까운 것과 거리 (칸 = 골드 10 · 나스닥 100포인트)
  - 둘 다 2칸 넘게 멀면 '기다리기' (지킬님: 매물대까지 멀면 매수도 매도도 패스)
2시간 120이평 돌파 (지킬님: 1시간 장기를 뚫으면 2시간, 2시간 장기를 뚫으면 4시간에서 기본비를 맞음)
  - 최근 12봉(24시간) 안에 2시간 종가가 120이평을 뚫었고 아직 4시간 반대 기본비가 없으면 '할 일'에 한 줄
  - 저장된 1분봉 8/26~12/18: 2시간 돌파 뒤 24시간 안 4시간 반대 기본비 골드 33% · 나스닥 42% (아무 때나 10% · 6%)
    그때까지 더 간 폭 중앙 1.3~1.6칸. 1시간 돌파 → 2시간은 32% · 31% (아무 때나 20% · 25%)라 약해서 안 넣음
요일 (지킬님: 월화는 짧게, 수요일부터 길게) - 골드 하루 폭 중앙 월 7.6 · 화 7.9칸 / 수 10.4 · 목 8.9 · 금 10.3칸
  (몸통/폭 0.44 vs 0.48~0.53) → 골드 월 · 화에 한 줄. 나스닥은 요일 차이가 없어서 안 넣음 (16~18일씩이라 참고만)
※ 내 거래 3개월(9~12월) 확인: 손절 쪽 매물대까지 거리만으로는 평균 R 차이가 꾸준하지 않았음 (골드만 2칸 넘게 먼 진입에서 큰 손실 비율 25% vs 15%)
  → 진입을 막지 않고 아침에 볼 카드로만

설정 settings "scenario" {enabled(기본 켜짐), hour 8, minute 30, groups(비면 우위표 종목), sent(보낸 날)}
텔레그램 /시나리오 · /시나리오 골드 · /시나리오 끄기 · 켜기 · 시간 08:30 · 피할구간 끄기 · 켜기 (진입 알림 체크 - services/avoid_zone.py)
"""
from __future__ import annotations

import asyncio
import html
import time
from datetime import datetime, timedelta
from zoneinfo import ZoneInfo

KST = ZoneInfo("Asia/Seoul")
TFS = [("1w", "W1", 7 * 86400, "주봉", 1.0), ("1d", "D1", 86400, "일봉", 2.0), ("8h", "H8", 8 * 3600, "8시간", 1.5),
       ("4h", "H4", 4 * 3600, "4시간", 1.5), ("2h", "H2", 2 * 3600, "2시간", 1.0), ("1h", "H1", 3600, "1시간", 1.0)]
COUNT = 170
CROSS_N, TOUCH_N, TOUCH_K = 15, 3, 0.25
SQ_HIST, SQ_PCT = 120, 0.2
KAN = {"gold": 10.0, "nasdaq": 100.0}
FAR_KAN = 2.0
LEAN = 2.0
DEFAULTS = {"enabled": True, "hour": 8, "minute": 30, "groups": []}
LOOP_SEC = 60
_cache: dict = {}


# ══ 설정 ═══════════════════════════════════════════════════════════
def cfg() -> dict:
    from services.settings_service import get_settings
    raw = get_settings().get("scenario") or {}
    c = {**DEFAULTS, **{k: v for k, v in raw.items() if k in ("enabled", "hour", "minute", "groups", "sent")}}
    try:
        c["hour"], c["minute"] = max(0, min(23, int(c["hour"]))), max(0, min(59, int(c["minute"])))
    except (TypeError, ValueError):
        c["hour"], c["minute"] = DEFAULTS["hour"], DEFAULTS["minute"]
    c["enabled"] = bool(c["enabled"])
    return c


def save_cfg(patch: dict) -> dict:
    from services.settings_service import update_settings
    c = cfg()
    c.update(patch)
    update_settings({"scenario": c})
    return cfg()


def groups() -> list[str]:
    from services import edge_table as E
    return cfg()["groups"] or E.cfg()["groups"]


# ══ 계산 (봉 리스트만 받음 - 테스트 가능) ══════════════════════════════
def _atr(cs: list[dict], n: int = 14) -> float | None:
    if len(cs) < n + 1:
        return None
    trs = [max(b["h"], a["c"]) - min(b["l"], a["c"]) for a, b in zip(cs[-n - 1:], cs[-n:])]
    return sum(trs) / n


def tf_row(cs: list[dict]) -> dict:
    """마감한 봉들 → {v(-1,0,1), score, tags:[짧은 말], txt}"""
    from services.edge_table import _ma_series, double_bb
    if len(cs) < 30:
        return {"v": 0, "score": 0.0, "tags": ["봉 모자람"], "txt": "봉이 모자라요"}
    cl = [b["c"] for b in cs]
    m20, m120 = _ma_series(cl, 20), _ma_series(cl, 120)
    n = len(cs) - 1
    tags, score, why = [], 0.0, []
    align = 0
    if m120[n] is not None:
        align = 1 if m20[n] > m120[n] else -1 if m20[n] < m120[n] else 0
        tags.append("정배열" if align > 0 else "역배열" if align < 0 else "이평 겹침")
        score += 0.5 * align
        # 최근 크로스
        cross_i, cross_s = None, 0
        for i in range(n, 0, -1):
            if m120[i - 1] is None:
                break
            a, b = m20[i - 1] - m120[i - 1], m20[i] - m120[i]
            if a <= 0 < b or a >= 0 > b:
                cross_i, cross_s = i, (1 if b > 0 else -1)
                break
        if cross_i is not None and n - cross_i < CROSS_N:
            tags.append(f"{'골크' if cross_s > 0 else '데크'} {n - cross_i}봉 전" if n > cross_i else ("골크" if cross_s > 0 else "데크") + " 방금")
            score += cross_s
        # 크로스 뒤 첫 120이평 터치
        atr = _atr(cs)
        if cross_i is not None and atr and cross_s == align:
            first = None
            for i in range(cross_i + 1, n + 1):
                hit = cs[i]["l"] <= m120[i] + TOUCH_K * atr if cross_s > 0 else cs[i]["h"] >= m120[i] - TOUCH_K * atr
                if hit:
                    first = i
                    break
            if first is not None and n - first < TOUCH_N:
                tags.append(f"⭐ {'골크' if cross_s > 0 else '데크'} 뒤 첫 120이평")
                score += 2 * cross_s
                why.append(f"{'골크' if cross_s > 0 else '데크'} 뒤 처음 120이평에 닿음")
    d = double_bb(cs)
    if d["v"]:
        nm = d["txt"].split(" - ")[0].replace("⭐ ", "")
        tags.append(("▲ " if d["v"] > 0 else "▼ ") + nm)
        score += d["v"]
        why.append(d["txt"])
    # 20,2 폭 수축
    from services.edge_table import _bb
    ws = []
    for j in range(max(20, len(cl) - SQ_HIST - 1), len(cl) + 1):
        b = _bb(cl[:j], 20, 2.0)
        if b:
            ws.append(b[1] - b[2])
    if len(ws) > 30:
        w = ws[-1]
        pct = sum(1 for x in ws[:-1] if x < w) / (len(ws) - 1)
        if pct <= SQ_PCT:
            tags.append("밴드 수축")
    v = 1 if score >= 1 else -1 if score <= -1 else 0
    return {"v": v, "score": round(score, 2), "tags": tags, "txt": " · ".join(why) or d["txt"]}


def zones_near(price: float, cands: list[tuple[str, float, float]], kan: float) -> dict:
    """[(이름, lo, hi)] → 위 · 아래 가장 가까운 것 · 안에 있는 것 (거리는 포인트 · 칸)"""
    inside = [z for z in cands if z[1] <= price <= z[2]]
    up = [z for z in cands if z[1] > price]
    dn = [z for z in cands if z[2] < price]
    out = {"inside": None, "up": None, "down": None}
    if inside:
        z = min(inside, key=lambda z: z[2] - z[1])
        out["inside"] = {"name": z[0], "lo": z[1], "hi": z[2]}
    if up:
        z = min(up, key=lambda z: z[1])
        same = sorted({x[0] for x in up if abs(x[1] - z[1]) <= kan * 0.2})
        out["up"] = {"name": " · ".join(same), "lo": z[1], "hi": z[2], "pt": z[1] - price, "kan": (z[1] - price) / kan}
    if dn:
        z = max(dn, key=lambda z: z[2])
        same = sorted({x[0] for x in dn if abs(x[2] - z[2]) <= kan * 0.2})
        out["down"] = {"name": " · ".join(same), "lo": z[1], "hi": z[2], "pt": price - z[2], "kan": (price - z[2]) / kan}
    return out


def verdict(rows: list[dict]) -> dict:
    tot = sum(r["w"] * r["v"] for r in rows)
    side = 1 if tot >= LEAN else -1 if tot <= -LEAN else 0
    big = [r for r in rows if r["tf"] in ("1w", "1d", "8h", "4h")]
    buy = [r["label"] for r in big if r["v"] > 0]
    sell = [r["label"] for r in big if r["v"] < 0]
    return {"side": side, "score": round(tot, 1), "buy": buy, "sell": sell,
            "txt": "매수 우위" if side > 0 else "매도 우위" if side < 0 else "엇갈림"}


def plan(v: dict, near: dict, kan: float, group: str) -> list[str]:
    """오늘 할 일 몇 줄"""
    L = []
    side = v["side"]
    if side:
        other = "매도" if side > 0 else "매수"
        L.append(f"큰 봉은 <b>{v['txt']}</b> - {other}는 매물대가 아주 가까워 손절이 짧을 때만, 작게")
    else:
        L.append("큰 봉이 엇갈려요 - 매물대 끝자락에서 손절 짧게 잡을 수 있을 때만")
    up, dn, ins = near.get("up"), near.get("down"), near.get("inside")
    far = FAR_KAN * kan
    if ins:
        L.append(f"지금 <b>{html.escape(ins['name'])}</b> 안 - 끝자락까지 기다렸다가, 이탈하면 바로 손절")
    elif (not up or up["pt"] > far) and (not dn or dn["pt"] > far):
        L.append(f"위 · 아래 매물대가 다 {FAR_KAN:.0f}칸({far:,.0f}포인트) 넘게 멀어요 → <b>기다리기</b> (지킬님: 멀면 매수도 매도도 패스)")
    else:
        if side > 0 and dn:
            L.append(f"매수 자리 = 아래 {html.escape(dn['name'])} 근처 (쌍비 · 장기이평 · 캔들이 겹칠 때) · 그 아래로 이탈하면 손절")
        elif side < 0 and up:
            L.append(f"매도 자리 = 위 {html.escape(up['name'])} 근처 (쌍비 · 장기이평 · 캔들이 겹칠 때) · 그 위로 돌파하면 손절")
        else:
            near1 = min([z for z in (up, dn) if z], key=lambda z: z["pt"])
            L.append(f"가장 가까운 매물대 {html.escape(near1['name'])} 에서 반응을 보고")
    L.append("손절은 매물대 너머 짧게 · 하루 목표 채우기 전엔 익절 짧게 · 시나리오에 없는 자리는 안 들어가기")
    return L


def break_note(h2: list[dict], h4: list[dict], kan: float) -> str | None:
    """2시간 종가가 최근 12봉 안에 120이평을 뚫었고 그 뒤 4시간 반대 기본비가 아직 없으면 한 줄"""
    from services.edge_table import bb_kind
    if len(h2) < 135 or len(h4) < 30:
        return None
    cl = [b["c"] for b in h2]
    ma = lambda i: sum(cl[i - 119:i + 1]) / 120          # noqa: E731
    for i in range(len(h2) - 1, len(h2) - 13, -1):
        d = 1 if cl[i - 1] <= ma(i - 1) and cl[i] > ma(i) else -1 if cl[i - 1] >= ma(i - 1) and cl[i] < ma(i) else 0
        if not d:
            continue
        if (cl[-1] - ma(len(cl) - 1)) * d < 0:              # 다시 돌아옴
            return None
        t0 = h2[i]["t"]
        for j in range(len(h4) - 1, 24, -1):
            if h4[j]["t"] < t0:
                break
            if bb_kind(h4[max(0, j - 150):j + 1])["basic"] == -d:
                return None
        hrs = (len(h2) - 1 - i) * 2
        return (f"2시간 120이평 {'위로' if d > 0 else '아래로'} 돌파 ({f'{hrs}시간 전' if hrs else '방금'}) → 4시간 "
                f"{'매도' if d > 0 else '매수'} 기본비가 나오기 쉬운 자리 · {'매수' if d > 0 else '매도'} 포지션은 거기서 정리 "
                f"(내 데이터: 24시간 안 33~42% · 평소 6~10%)")
    return None


# ══ 데이터 ═══════════════════════════════════════════════════════════
async def build(aid: int, group: str, fresh: bool = False) -> dict:
    """웹 /live/{계좌}/scenario 와 텔레그램이 같이 씀 - 5분 동안 같은 결과"""
    from services import checklist7 as K, zones as Z, loss_cause as LC
    now = time.time()
    hit = _cache.get((aid, group))
    if hit and not fresh and now - hit[0] < 300:
        return hit[1]
    rows, bars = [], {}
    for tf, name, sec, label, w in TFS:
        try:
            cs = [x for x in await K._rates(aid, group, name, COUNT) if x["t"] + sec <= now]
            bars[tf] = cs
            r = tf_row(cs)
        except Exception as e:
            r = {"v": 0, "score": 0.0, "tags": ["못 받음"], "txt": str(getattr(e, "detail", e))[:80]}
        rows.append({"tf": tf, "label": label, "w": w, **r})
    v = verdict(rows)
    m5 = await K._rates(aid, group, "M5", 700)
    price = m5[-1]["c"] if m5 else None
    cands: list[tuple[str, float, float]] = []
    z: dict = {}
    try:
        z = await Z.compute(aid, group)
        cands += Z._entry_zones(z)
        for nm, p in z.get("levels") or []:
            if p:
                cands.append((nm, p, p))
        if z.get("ma"):
            cands.append(("1시간 120이평", z["ma"], z["ma"]))
    except Exception as e:
        print(f"[scenario] 매물대 못 구함: {getattr(e, 'detail', e)}")
    for nm, hi, lo in LC._levels([x for x in m5 if x["t"] + 300 <= now], now):
        if nm == "미장" and hi and lo:
            cands += [("직전 미장 고가", hi, hi), ("직전 미장 저가", lo, lo)]
    kan = KAN.get(group) or z.get("atr") or 1.0
    near = zones_near(price, cands, kan) if price else {}
    out = {"group": group, "at": now, "price": price, "rows": rows, "verdict": v, "near": near, "kan": kan,
           "plan": plan(v, near, kan, group)}
    try:
        bn = break_note(bars.get("2h") or [], bars.get("4h") or [], kan)
        if bn:
            out["plan"].insert(1, bn)
    except Exception as e:
        print(f"[scenario] 돌파 체크 실패: {e}")
    if group == "gold" and datetime.now(KST).weekday() in (0, 1):
        out["plan"].insert(1, "월 · 화는 짧게 끊어 가기 (지킬님 · 내 데이터도 골드 월화 하루 폭이 수~금보다 작음)")
    _cache[(aid, group)] = (now, out)
    return out


def _fmt(p: float, group: str) -> str:
    return f"{p:,.2f}" if group in ("gold", "oil") else f"{p:,.0f}"


def text(label: str, r: dict) -> str:
    g = r["group"]
    ic = lambda v: "🟢" if v > 0 else "🔴" if v < 0 else "⚪"        # noqa: E731
    v = r["verdict"]
    L = [f"🧭 <b>{html.escape(label)} 오늘 시나리오</b>" + (f" · 지금 {_fmt(r['price'], g)}" if r.get("price") else "")]
    for x in r["rows"]:
        L.append(f"{ic(x['v'])} <b>{x['label']}</b> {html.escape(' · '.join(x['tags']) or '-')}")
    L.append(f"\n→ <b>{v['txt']}</b> (점수 {v['score']:+.1f})"
             + (f" · 매수 근거 {', '.join(v['buy'])}" if v["buy"] else "") + (f" · 매도 근거 {', '.join(v['sell'])}" if v["sell"] else ""))
    n = r.get("near") or {}
    zl = []
    if n.get("inside"):
        zl.append(f"지금 안: {html.escape(n['inside']['name'])} {_fmt(n['inside']['lo'], g)}~{_fmt(n['inside']['hi'], g)}")
    for k, nm in (("up", "위"), ("down", "아래")):
        z = n.get(k)
        if z:
            rng = _fmt(z["lo"], g) if z["lo"] == z["hi"] else f"{_fmt(z['lo'], g)}~{_fmt(z['hi'], g)}"
            zl.append(f"{nm}: {html.escape(z['name'])} {rng} ({z['pt']:,.{2 if g == 'gold' else 0}f}포인트 · {z['kan']:.1f}칸)")
    if zl:
        L.append("\n📍 <b>가까운 매물대</b>\n" + "\n".join(zl))
    L.append("\n📝 <b>오늘 할 일</b>\n" + "\n".join("• " + x for x in r["plan"]))
    return "\n".join(L)


async def _all_text(gs: list[str] | None = None) -> str | None:
    from services import edge_table as E, symbols
    aid = await E._aid()
    if aid is None:
        return None
    parts = []
    for g in gs or groups():
        gi = symbols.group_by_key(g) or {}
        try:
            parts.append(text(gi.get("label") or g, await build(aid, g, fresh=True)))
        except Exception as e:
            parts.append(f"🧭 {html.escape(gi.get('label') or g)}: 못 만들었어요 ({html.escape(str(getattr(e, 'detail', e))[:120])})")
    c = cfg()
    parts.append(f"<i>마감한 봉 기준 · ⭐ = 강한 자리 · 칸 = 골드 10 · 나스닥 100포인트 · "
                 f"아침 카드 {'매일 %02d:%02d' % (c['hour'], c['minute']) if c['enabled'] else '꺼짐'} (/시나리오 끄기 · 켜기 · 시간 08:30)</i>")
    return "\n\n".join(parts)


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    """/시나리오 [종목] · 끄기 · 켜기 · 시간 08:30"""
    from services import edge_table as E
    w = (arg or "").split()
    if w and w[0] in ("끄기", "off"):
        save_cfg({"enabled": False})
        await live._send(client, token, cid, "🧭 아침 시나리오 카드를 껐어요 (/시나리오 로 언제든 볼 수 있어요)")
        return
    if w and w[0] in ("켜기", "on"):
        c = save_cfg({"enabled": True})
        await live._send(client, token, cid, f"🧭 아침 시나리오 카드 켜짐 · 매일 {c['hour']:02d}:{c['minute']:02d}")
        return
    if w and w[0] in ("시간", "time") and len(w) > 1:
        try:
            hh, mm = (w[1].replace("시", ":").rstrip("분").split(":") + ["0"])[:2]
            c = save_cfg({"hour": int(hh), "minute": int(mm or 0), "enabled": True})
            await live._send(client, token, cid, f"🧭 아침 시나리오 카드 매일 {c['hour']:02d}:{c['minute']:02d}")
        except ValueError:
            await live._send(client, token, cid, "예: /시나리오 시간 08:30")
        return
    if w and w[0] in ("피할구간", "avoid"):
        from services import avoid_zone as AZ
        if len(w) > 1 and w[1] in ("끄기", "off", "켜기", "on"):
            AZ.save_cfg({"enabled": w[1] in ("켜기", "on")})
        on = AZ.cfg()["enabled"]
        await live._send(client, token, cid, f"⚠️ 진입 알림 '피해야 할 구간' 체크 {'켜짐' if on else '꺼짐'} · /시나리오 피할구간 {'끄기' if on else '켜기'}")
        return
    gs = [g for g in (E._gkey(x) for x in w) if g] or None
    await live._send(client, token, cid, "🧭 주봉부터 1시간봉까지 보고 있어요…")
    t = await _all_text(gs)
    if t is None:
        await live._send(client, token, cid, "잠금을 켠 계좌가 없어 시세를 못 받아요")
        return
    from services.tg_text import cut
    await live._send(client, token, cid, cut(t))


async def loop() -> None:
    from services import alert_level
    from services.ktr_brief import _tg
    await asyncio.sleep(70)
    while True:
        try:
            from services import rust_server
            if await rust_server.handles("scenario"):        # 🦀 Rust 가 하고 있으면 쉼 (rust/server/src/sc.rs)
                await asyncio.sleep(LOOP_SEC)
                continue
            c = cfg()
            now = datetime.now(KST)
            today = now.date().isoformat()
            due = now.replace(hour=c["hour"], minute=c["minute"], second=0, microsecond=0)
            if c["enabled"] and c.get("sent") != today and now.weekday() < 5 and due <= now < due + timedelta(hours=2):
                t = await _all_text()
                if t:
                    lv, t = alert_level.decorate_html("scenario", t)
                    if lv != "off":                              # 🚫 끔 (/중요도)
                        await asyncio.to_thread(_tg, "sendMessage", chat=__import__("services.rooms", fromlist=["to"]).to("scenario", None),
                                                text=t, parse_mode="HTML", disable_web_page_preview=True,
                                                **({"disable_notification": True} if lv == "quiet" else {}))
                save_cfg({"sent": today})
        except Exception as e:
            print(f"[scenario] 아침 카드 실패: {e}")
        await asyncio.sleep(LOOP_SEC)
