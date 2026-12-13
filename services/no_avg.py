"""물타기 차단 - 같은 종목 · 같은 방향 포지션이 손실 중일 때 직접 한 새 진입을 막음 (세부 기준은 설정)

지난 한 달 거래 분석: 한 묶음에 10번 넘게 들어간 날이 묶음의 절반에서 잔고 30% 넘게 잃었고 (1~9번은 6~21%),
그 진입의 46% 가 이미 지고 있는 포지션에 같은 방향으로 더 넣은 것 (물타기). 한 달 손실 거의 전부가 여기서 나옴.

동작 (계좌별 워커 trade_lock_worker.py 가 1초마다 확인 - 직접 한 진입 = magic 0, 웹 ⚡ 시장가 포함)
  물타기 = 같은 종목 · 같은 방향으로 먼저 든 포지션들의 평균가보다 지금 가격이 스프레드보다 더 불리 (기본)
           + 켠 손실 기준 (포인트 · 잔고 % · KTR 배수) 을 '모두' 또는 '하나라도' 넘음
  허용 횟수   : 한 묶음(같은 종목 · 같은 방향 포지션이 남아 있는 동안)에서 물타기 N번까지는 그냥 둠 (알림만)
  최대 합계 랏 : 손실과 상관없이 같은 방향 합계가 비중 1% 기준 랏의 N배를 넘는 진입 (골드 · 나스닥 · 오일)
  종목별 켜기 : 꺼 둔 종목은 안 봄
  막는 방식   : close 바로 청산 / warn 경고만 / lock 청산 + 그 종목 N분 동안 새 진입 모두 청산
  - 이익 중일 때 더 들어가는 것(불타기) · 구간매매 주문(magic 71700000~) 은 손실 기준으로는 막지 않음
  - 켤 때 · 워커가 시작할 때 이미 있던 포지션은 건드리지 않음
  - 청산 주문 매직 990096 → 거래 기록 청산 이유 '🚫 물타기 차단' · 연속 손절 · 양방향 손절 잠금 셈에서는 뺌

기본: 꺼짐 (켜는 사람만). 설정 settings "no_avg" (아래 DEFAULTS)
텔레그램 /물타기 (/noavg) · 관리 화면 잠금 규칙 탭 '물타기 차단'
"""
from __future__ import annotations

NOAVG_MAGIC = 990096
MODES = {"close": "바로 청산", "warn": "경고만", "lock": "청산 + 종목 잠금"}
KTR_TFS = ("2m", "5m", "10m", "1h", "2h")
DEFAULTS = {
    "enabled": False,
    "mode": "close", "lock_min": 30,
    "allow_n": 0,
    "combine": "any",                                       # any 하나라도 · all 모두
    "pts_on": False, "pts": {"nasdaq": 20.0, "gold": 3.0, "oil": 0.3, "btc": 300.0},
    "pct_on": False, "pct": 1.0,
    "ktr_on": False, "ktr": 0.5, "ktr_tf": "5m",
    "max_on": False, "max_x": 5.0,
    "groups": {},                                           # {종목 key: False} = 그 종목은 안 봄 (없으면 켜짐)
}


def _num(v, lo: float, hi: float, d: float) -> float:
    try:
        x = float(v)
    except (TypeError, ValueError):
        return d
    return min(hi, max(lo, x))


def _norm(raw: dict) -> dict:
    D = DEFAULTS
    out = {
        "enabled": bool(raw.get("enabled", D["enabled"])),
        "mode": raw.get("mode") if raw.get("mode") in MODES else D["mode"],
        "lock_min": int(_num(raw.get("lock_min"), 1, 1440, D["lock_min"])),
        "allow_n": int(_num(raw.get("allow_n"), 0, 20, D["allow_n"])),
        "combine": "all" if raw.get("combine") == "all" else "any",
        "pts_on": bool(raw.get("pts_on", False)),
        "pts": {},
        "pct_on": bool(raw.get("pct_on", False)),
        "pct": _num(raw.get("pct"), 0.01, 100, D["pct"]),
        "ktr_on": bool(raw.get("ktr_on", False)),
        "ktr": _num(raw.get("ktr"), 0.01, 20, D["ktr"]),
        "ktr_tf": raw.get("ktr_tf") if raw.get("ktr_tf") in KTR_TFS else D["ktr_tf"],
        "max_on": bool(raw.get("max_on", False)),
        "max_x": _num(raw.get("max_x"), 0.1, 1000, D["max_x"]),
        "groups": {},
    }
    pts = dict(D["pts"])
    if isinstance(raw.get("pts"), dict):
        pts.update(raw["pts"])
    for k, v in pts.items():
        out["pts"][str(k)] = _num(v, 0, 1e7, 0)
    if isinstance(raw.get("groups"), dict):
        out["groups"] = {str(k): bool(v) for k, v in raw["groups"].items()}
    return out


def cfg() -> dict:
    from services.settings_service import get_settings
    return _norm(get_settings().get("no_avg") or {})


def save_cfg(patch: dict) -> dict:
    """patch 를 합쳐 정리한 뒤 저장 (pts · groups 는 종목별로 합침)"""
    from services.settings_service import update_settings
    cur = cfg()
    for k, v in (patch or {}).items():
        if k in ("pts", "groups") and isinstance(v, dict):
            cur[k] = {**cur[k], **v}
        elif k in DEFAULTS:
            cur[k] = v
    update_settings({"no_avg": _norm(cur)})
    return cfg()


def group_list() -> list[dict]:
    """[{key, label}] - 관리 화면 · 텔레그램에 보일 종목"""
    from services import symbols
    return [{"key": g["key"], "label": g.get("label") or g["key"]} for g in symbols.groups()]


def label(key: str | None) -> str:
    return next((g["label"] for g in group_list() if g["key"] == key), key or "기타")


# ── 판단 (MT5 없이 - 워커가 모은 값으로) ──
def _t(p) -> int:
    return int(getattr(p, "time_msc", 0) or int(getattr(p, "time", 0) or 0) * 1000)


def decide(pos: list, new: set[int], ticks: dict, ctx: dict, c: dict, st: dict, now: float) -> list[dict]:
    """새 포지션마다 할 일.
    pos: MT5 포지션 · new: 처음 본 티켓 · ticks {종목: (bid, ask)}
    ctx: {"balance": 잔고, "size_pct": 비중 기준 %, 종목: {"group", "digits", "cs"(계약 크기), "ktr"(없으면 None)}}
    st : {"allowed": {"종목|0/1": 허용한 횟수}, "lock": {종목: 잠금 끝 ts}} - 여기서 바꿈
    → [{ticket, symbol, side, vol, kind: avg|max|locked|allowed, act: close|warn|note, ...}]"""
    from services.size_rule import MIN_LOT, STEP
    out: list[dict] = []
    allowed, locks = st.setdefault("allowed", {}), st.setdefault("lock", {})
    live_keys = {f"{p.symbol}|{p.type}" for p in pos}
    for k in [k for k in allowed if k not in live_keys]:          # 묶음이 다 닫히면 허용 횟수 다시 0
        allowed.pop(k, None)
    for k in [k for k, u in locks.items() if u <= now]:
        locks.pop(k, None)
    bal = float(ctx.get("balance") or 0)
    for p in sorted((p for p in pos if p.ticket in new), key=_t):
        if int(getattr(p, "magic", 0) or 0) != 0:
            continue
        sym = p.symbol
        info = ctx.get(sym) or {}
        g = info.get("group")
        if g and c["groups"].get(g) is False:
            continue
        buy = p.type == 0
        base = {"ticket": p.ticket, "symbol": sym, "group": g, "side": "BUY" if buy else "SELL", "vol": float(p.volume),
                "digits": int(info.get("digits") or 2)}
        if sym in locks:                                            # 잠금 중 - 방향 상관없이
            out.append({**base, "kind": "locked", "act": "close", "until": locks[sym]})
            continue
        old = [q for q in pos if q.symbol == sym and q.type == p.type and q.ticket != p.ticket and _t(q) < _t(p)]
        hit = None
        # 1) 최대 합계 랏 (손실과 상관없이)
        if c["max_on"] and g in STEP and info.get("cs") and bal > 0:
            unit = bal * float(ctx.get("size_pct") or 1.0) / 100 / (STEP[g] * float(info["cs"]))
            ueff = max(unit, MIN_LOT.get(g, 0.01))
            total = sum(float(q.volume) for q in old) + float(p.volume)
            if total > c["max_x"] * ueff + 1e-9:
                hit = {"kind": "max", "total": total, "unit": ueff, "x": total / ueff}
        # 2) 물타기 (손실 중 추가)
        if hit is None and old and ticks.get(sym):
            bid, ask = ticks[sym]
            vol = sum(float(q.volume) for q in old)
            avg = sum(float(q.price_open) * float(q.volume) for q in old) / vol
            cur = bid if buy else ask
            behind = (avg - cur) if buy else (cur - avg)
            pl = sum(float(q.profit) + float(getattr(q, "swap", 0) or 0) for q in old)
            if behind > (ask - bid) + 1e-12:                        # 스프레드보다 더 밀림 (기본)
                checks = []                                         # (이름, 넘었는지)
                ptv = c["pts"].get(g or "", 0) if c["pts_on"] else 0
                if ptv > 0:
                    checks.append((f"{ptv:g}포인트", behind >= ptv))
                if c["pct_on"] and bal > 0:
                    checks.append((f"잔고 {c['pct']:g}%", -pl >= bal * c["pct"] / 100))
                if c["ktr_on"] and info.get("ktr"):
                    checks.append((f"KTR {c['ktr']:g}배", behind >= c["ktr"] * float(info["ktr"])))
                ok = (not checks) or (all(x for _, x in checks) if c["combine"] == "all" else any(x for _, x in checks))
                if ok:
                    hit = {"kind": "avg", "n": len(old), "avg": avg, "cur": cur, "behind": behind, "pl": pl,
                           "why": [n for n, x in checks if x], "ktr": info.get("ktr")}
        if hit is None:
            continue
        if hit["kind"] == "avg" and c["allow_n"] > 0:
            k = f"{sym}|{p.type}"
            if allowed.get(k, 0) < c["allow_n"]:
                allowed[k] = allowed.get(k, 0) + 1
                out.append({**base, **hit, "kind": "allowed", "act": "note", "used": allowed[k], "allow_n": c["allow_n"]})
                continue
        row = {**base, **hit, "act": "warn" if c["mode"] == "warn" else "close"}
        if c["mode"] == "lock":
            locks[sym] = now + c["lock_min"] * 60
            row["until"] = locks[sym]
        out.append(row)
    return out


def text(number: str, h: dict, c: dict, failed: str | None = None) -> tuple[str, str]:
    from datetime import datetime
    from zoneinfo import ZoneInfo
    dg = h.get("digits", 2)
    side = "매수" if h["side"] == "BUY" else "매도"
    lab = label(h.get("group")) if h.get("group") else h["symbol"]
    head = f"계좌 {number}: {lab} {side} {h['vol']:g}lot"
    until = (" · " + datetime.fromtimestamp(h["until"], ZoneInfo("Asia/Seoul")).strftime("%H:%M")
             + "까지 이 종목 새 진입은 바로 청산") if h.get("until") else ""
    if h["kind"] == "avg":
        why = (f"먼저 든 {h['n']}개가 평균가 {h['avg']:,.{dg}f} 보다 {h['behind']:,.{dg}f} 밀려 있어요 (평가 {h['pl']:+,.2f}$"
               + (f" · KTR {h['ktr']:,.{dg}f}" if h.get("ktr") else "") + ")"
               + (f"\n넘은 기준: {' · '.join(h['why'])}" if h.get("why") else ""))
    elif h["kind"] == "max":
        why = f"같은 방향 합계 {h['total']:g}lot = 비중 기준 {h['unit']:.3g}lot 의 {h['x']:.1f}배 (한도 {c['max_x']:g}배)"
    elif h["kind"] == "locked":
        why = "물타기 잠금 중이라 이 종목 새 진입은 바로 청산해요" + until
        until = ""
    else:
        why = (f"먼저 든 {h['n']}개가 평균가보다 {h['behind']:,.{dg}f} 밀린 채 더 들어갔어요 (평가 {h['pl']:+,.2f}$)\n"
               f"이번 묶음 물타기 {h['used']}/{h['allow_n']}번 허용 - 다음 물타기는 막아요")
    if failed:
        return f"🚫 물타기 차단 · {lab}", f"{head} 을 청산하려 했는데 실패했어요 ({failed}) - MT5 에서 직접 확인하세요\n{why}"
    if h["kind"] == "allowed":
        return f"⚠️ 물타기 허용 · {lab}", f"{head}\n{why}"
    if h["act"] == "warn":
        return f"⚠️ 물타기 경고 · {lab}", f"{head} - 지고 있는 쪽에 더 들어갔어요.\n{why}\n지고 있을 때 더 넣지 않기."
    return (f"🚫 물타기 차단 · {lab}",
            f"{head} 진입을 바로 청산했어요.\n{why}{until}\n지고 있을 때 더 넣지 않기 - 이익 중일 때 더 들어가는 건 괜찮아요.")


def summary(c: dict) -> str:
    """지금 설정 한눈에 (텔레그램)"""
    crit = []
    if c["pts_on"]:
        crit.append("포인트 " + " · ".join(f"{g['label']} {c['pts'].get(g['key'], 0):g}" for g in group_list()
                                         if c["pts"].get(g["key"], 0) > 0))
    if c["pct_on"]:
        crit.append(f"평가손실 잔고 {c['pct']:g}%")
    if c["ktr_on"]:
        crit.append(f"KTR({c['ktr_tf']}) {c['ktr']:g}배")
    off = [g["label"] for g in group_list() if c["groups"].get(g["key"]) is False]
    return "\n".join([
        f"방식: <b>{MODES[c['mode']]}</b>" + (f" ({c['lock_min']}분)" if c["mode"] == "lock" else ""),
        "손실 기준: 평균가보다 스프레드 넘게 밀림" + (
            f" + {' / '.join(crit)} 중 {'모두' if c['combine'] == 'all' else '하나라도'} 넘을 때" if crit else ""),
        f"허용 횟수: 묶음마다 {c['allow_n']}번" if c["allow_n"] else "허용 횟수: 0번 (첫 물타기부터)",
        f"최대 합계 랏: 비중 기준의 {c['max_x']:g}배" if c["max_on"] else "최대 합계 랏: 안 씀",
        "보는 종목: " + ("전부" if not off else "전부, 빼고 " + " · ".join(off)),
    ])


HELP = ("<i>바꾸기: /물타기 켜기 · 끄기\n"
        "/물타기 방식 청산 | 경고 | 잠금 30\n"
        "/물타기 허용 1 (묶음마다 N번까지 허용, 0 = 바로 막기)\n"
        "/물타기 포인트 나스닥 20 · /물타기 포인트 끄기\n"
        "/물타기 잔고 1 · /물타기 잔고 끄기\n"
        "/물타기 ktr 0.5 5m · /물타기 ktr 끄기\n"
        "/물타기 조건 모두 | 하나\n"
        "/물타기 합계 5 · /물타기 합계 끄기\n"
        "/물타기 종목 골드 끄기 | 켜기</i>")


def _group_key(word: str) -> str | None:
    w = (word or "").strip().lower()
    for g in group_list():
        if w in (g["key"].lower(), g["label"].lower()):
            return g["key"]
    return None


def parse(arg: str) -> tuple[dict | None, str | None]:
    """텔레그램 인자 → (설정 patch, 잘못된 경우 설명)"""
    w = (arg or "").split()
    if not w:
        return None, None
    a, rest = w[0].lower(), w[1:]
    off = bool(rest) and rest[-1] in ("끄기", "꺼", "off")
    try:
        if a in ("켜기", "켜", "on"):
            return {"enabled": True}, None
        if a in ("끄기", "꺼", "off"):
            return {"enabled": False}, None
        if a in ("방식", "mode"):
            m = {"청산": "close", "close": "close", "경고": "warn", "warn": "warn", "잠금": "lock", "lock": "lock"}.get(
                rest[0] if rest else "")
            if not m:
                return None, "방식은 청산 · 경고 · 잠금 중 하나예요"
            return ({"mode": m, "lock_min": int(rest[1])} if m == "lock" and len(rest) > 1 else {"mode": m}), None
        if a in ("허용", "allow"):
            return {"allow_n": int(rest[0])}, None
        if a in ("조건", "combine"):
            return {"combine": "all" if rest and rest[0] in ("모두", "all") else "any"}, None
        if a in ("포인트", "pts", "point"):
            if off and len(rest) == 1:
                return {"pts_on": False}, None
            g = _group_key(rest[0]) if rest else None
            if not g or len(rest) < 2:
                return None, "예: /물타기 포인트 나스닥 20"
            return {"pts_on": True, "pts": {g: float(rest[1])}}, None
        if a in ("잔고", "pct", "%"):
            return ({"pct_on": False} if off else {"pct_on": True, "pct": float(rest[0].rstrip("%"))}), None
        if a == "ktr":
            if off:
                return {"ktr_on": False}, None
            p = {"ktr_on": True, "ktr": float(rest[0])}
            if len(rest) > 1:
                p["ktr_tf"] = rest[1]
            return p, None
        if a in ("합계", "max"):
            return ({"max_on": False} if off else {"max_on": True, "max_x": float(rest[0])}), None
        if a in ("종목", "group"):
            g = _group_key(rest[0]) if rest else None
            if not g or len(rest) < 2:
                return None, "예: /물타기 종목 골드 끄기"
            return {"groups": {g: not off}}, None
    except (ValueError, IndexError):
        return None, "숫자를 확인해 주세요"
    return None, "모르는 설정이에요"


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    patch, err = parse(arg)
    if patch:
        save_cfg(patch)
    c = cfg()
    await live._send(client, token, cid,
                     (f"⚠️ {err}\n\n" if err else "")
                     + f"🚫 <b>물타기 차단 {'켜짐' if c['enabled'] else '꺼짐'}</b>\n"
                     + summary(c) + "\n\n"
                     "· 이익 중일 때 더 들어가는 것(불타기) · 구간매매 주문은 손실 기준으로 막지 않아요\n"
                     "· 막힐 때마다 스프레드만큼 작은 손실이 생겨요\n\n" + HELP)
