# services/cafe_post.py
#
# 카페 글 만들기 (웹 '일지' 탭 → ✍ 카페 글) - 기간을 정하면 이 틀로:
#
#   26년 12월 7일 - 11일 나스닥, 골드 거래
#   ---------------------------------------
#   <26년 12월 7일 (월) - 나스닥>   사진 · 설명 · 사진 · 설명 …   (그날 거래 묶음마다 - services/journal.py 그림)
#   …  (종목마다 날짜 순서)
#   ---------------------------------------
#   <일일 결과>     날마다 종목별 승패 · R (1R = 그 거래 직전 잔고의 1%) · 이긴 날 / 진 날 - 금액 · 수익률은 안 씀 (journal.show_money)
#                   (settings "journal": {"show_money": true} 면 예전 <일일 수익률> - 손익 금액 · 잔고 대비 %)
#   ---------------------------------------
#   <AI 분석>       묶음마다 규칙 점검(비중 1% · 묶음 손실 10% · 방향 바꾸기 · 복수 진입 · 매물대 위치)을 모아 자동으로 씀
#   ---------------------------------------
#   감사합니다.
#
# 그림과 묶음 요약(JSON)은 journal._make 가 data/journal/ 에 저장 - 여기서는 읽기만

from __future__ import annotations

import json
import os
from datetime import date, datetime, timedelta

from services import journal

SEP = "-" * 39
WD = "월화수목금토일"
ORDER = ["nasdaq", "gold", "oil", "btc"]
MAX_DAYS = 31


def _gorder(g: str) -> tuple[int, str]:
    return (ORDER.index(g) if g in ORDER else len(ORDER), g)


def _days(start: date, end: date) -> list[date]:
    return [start + timedelta(days=i) for i in range((end - start).days + 1)]


def _title(start: date, end: date, labels: list[str]) -> str:
    a = f"{start:%y}년 {start.month}월 {start.day}일"
    if start == end:
        b = ""
    elif (start.year, start.month) == (end.year, end.month):
        b = f" - {end.day}일"
    elif start.year == end.year:
        b = f" - {end.month}월 {end.day}일"
    else:
        b = f" - {end:%y}년 {end.month}월 {end.day}일"
    return f"{a}{b} {', '.join(labels)} 거래"


def _head(d: date, label: str) -> str:
    return f"<{d:%y}년 {d.month}월 {d.day}일 ({WD[d.weekday()]}) - {label}>"


def _money(v: float) -> str:
    return f"{v:+,.2f}$"


async def _collect(start: date, end: date, aid: int | None) -> dict:
    """날마다 {(계좌, 종목): 거래들}"""
    out = {}
    for d in _days(start, end):
        f, t = journal.day_range(d)
        out[d] = await journal._trades(f, t, aid)
    return out


def _check(start: date, end: date) -> None:
    if end < start:
        raise ValueError("끝 날짜가 시작 날짜보다 앞이에요")
    if (end - start).days + 1 > MAX_DAYS:
        raise ValueError(f"기간은 {MAX_DAYS}일까지")


def _r(t: dict) -> float:
    """거래 하나의 R - 1R = 그 거래 직전 잔고의 1%"""
    return journal.r_of(t["pnl"], t.get("bal") or 0) or 0.0


def _daily_r(data: dict, groups: list[str]) -> str:
    """<일일 결과> 본문 - 승패 · R 만"""
    lines, tr, dw, dl, tw, tl = [], 0.0, 0, 0, 0, 0
    for d, by in data.items():
        if not by:
            continue
        per: dict[str, list] = {}
        for (a, g), ts in by.items():
            p = per.setdefault(g, [0, 0, 0.0])
            p[0] += sum(1 for t in ts if t["pnl"] > 0)
            p[1] += sum(1 for t in ts if t["pnl"] < 0)
            p[2] += sum(_r(t) for t in ts)
        r = sum(p[2] for p in per.values())
        w, l = sum(p[0] for p in per.values()), sum(p[1] for p in per.values())
        tr, tw, tl = tr + r, tw + w, tl + l
        dw += r > 0
        dl += r < 0
        parts = " · ".join(f"{journal.LABEL.get(g, g)} {per[g][0]}승 {per[g][1]}패 {per[g][2]:+.1f}R" for g in groups if g in per)
        lines.append(f"{d.month}/{d.day} ({WD[d.weekday()]})  {parts}  →  {r:+.1f}R")
    if not lines:
        return "거래 없음"
    rate = f" (승률 {tw / (tw + tl) * 100:.0f}%)" if tw + tl else ""
    lines += ["", f"합계 {tw}승 {tl}패{rate} · {tr:+.1f}R · 이긴 날 {dw} · 진 날 {dl}", "(1R = 잔고의 1% · 규칙의 비중 1%)"]
    return "\n".join(lines)


def _daily(data: dict, groups: list[str]) -> str:
    """<일일 수익률> 본문 (금액 모드)"""
    lines, tot, win, lose = [], 0.0, 0, 0
    for d, by in data.items():
        if not by:
            continue
        per: dict[str, float] = {}
        bal0: dict[int, float] = {}
        for (a, g), ts in by.items():
            per[g] = per.get(g, 0.0) + sum(t["pnl"] for t in ts)
            first = min(ts, key=lambda t: t["close"])
            if first.get("bal") and (a not in bal0 or first["close"] < bal0[a][1]):
                bal0[a] = (first["bal"], first["close"])
        s = sum(per.values())
        bal = sum(b for b, _ in bal0.values())
        tot += s
        win += s > 0
        lose += s < 0
        parts = " · ".join(f"{journal.LABEL.get(g, g)} {_money(per[g])}" for g in groups if g in per)
        pct = f" ({s / bal * 100:+.2f}%)" if bal > 0 else ""
        lines.append(f"{d.month}/{d.day} ({WD[d.weekday()]})  {parts}  →  {_money(s)}{pct}")
    if not lines:
        return "거래 없음"
    lines += ["", f"합계 {_money(tot)} · 이긴 날 {win} · 진 날 {lose}"]
    return "\n".join(lines)


async def post(start: date, end: date, aid: int | None = None) -> dict:
    """글 틀 - blocks: text {s} · img {key, name} · note {key} · analysis"""
    _check(start, end)
    data = await _collect(start, end, aid)
    groups = sorted({g for by in data.values() for (_, g) in by}, key=_gorder)
    if not groups:
        raise ValueError("이 기간에 청산한 거래가 없어요")
    labels = [journal.LABEL.get(g, g) for g in groups]
    B: list[dict] = [{"t": "text", "s": _title(start, end, labels)}, {"t": "text", "s": SEP}]
    keys = []
    for g in groups:
        for d, by in data.items():
            ss = sorted((s for (a, gg), ts in sorted(by.items()) if gg == g for s in journal.sessions(ts)),
                        key=lambda s: min(t["open"] for t in s))
            if not ss and d.weekday() >= 5:
                continue                                   # 주말에 거래가 없으면 빼기
            B.append({"t": "text", "s": _head(d, journal.LABEL.get(g, g))})
            if not ss:
                B.append({"t": "text", "s": "거래 없음"})
            for s in ss:
                a = next(a for (a, gg), ts in by.items() if gg == g and s[0] in ts)
                k = journal.sess_key(d, a, g, s)
                t0 = datetime.fromtimestamp(min(t["open"] for t in s), journal.KST)
                keys.append(k)
                B.append({"t": "img", "key": k, "name": f"{len(keys):02d}_{d:%m%d}_{journal.LABEL.get(g, g)}_{t0:%H%M}.png"})
                B.append({"t": "note", "key": k})
        B.append({"t": "text", "s": SEP})
    money = journal.show_money()
    B += [{"t": "text", "s": "<일일 수익률>" if money else "<일일 결과>"},
          {"t": "text", "s": _daily(data, groups) if money else _daily_r(data, groups)}, {"t": "text", "s": SEP},
          {"t": "text", "s": "<AI 분석>"}, {"t": "analysis"}, {"t": "text", "s": SEP}, {"t": "text", "s": "감사합니다."}]
    return {"start": start.isoformat(), "end": end.isoformat(), "groups": groups, "keys": keys, "blocks": B}


def _load(key: str) -> dict | None:
    try:
        with open(journal.info_path(key), encoding="utf-8") as fp:
            return json.load(fp)
    except (FileNotFoundError, ValueError):
        return None


def note_text(info: dict) -> str:
    t = lambda x: datetime.fromtimestamp(x, journal.KST).strftime("%H:%M")   # noqa: E731
    bal = info.get("bal") or 0
    rows = info.get("rows") or []
    wl = f" · {sum(1 for r in rows if r['pnl'] > 0)}승 {sum(1 for r in rows if r['pnl'] < 0)}패" if rows else ""
    out = [f"{t(info['t0'])}~{t(info['t1'])} · {info['n']}건{wl} · {journal.pnl_txt(info['pnl'], bal)}"]
    out += (info.get("lines") or [])[1:]                  # 첫 줄(건수 · 손익)은 위와 같음
    if info.get("good"):
        out.append(f"👍 잘한 것: {info['good']}")
    if info.get("bad"):
        out.append(f"✋ 고칠 것: {info['bad']}")
    return "\n".join(out)


def note(key: str) -> dict:
    """묶음 설명 - {text} · 아직이면 그리기 시작하고 {pending} · 실패 {error}"""
    info = _load(key)
    if info:
        return {"text": note_text(info)}
    # 예전에 그린 그림(요약 JSON 이 없음)은 다시 그려서 요약을 만듦
    redraw = os.path.exists(journal._png_path(key)) and not (journal._jobs.get(key) and not journal._jobs[key].done())
    st = journal.png_status(key, redraw)
    if st.get("error"):
        return {"error": st["error"]}
    info = _load(key)
    return {"text": note_text(info)} if info else {"pending": True}


async def analysis(start: date, end: date, aid: int | None = None) -> dict:
    """<AI 분석> - 묶음 요약을 모아 규칙 기준으로"""
    p = await post(start, end, aid)
    infos = [(k, _load(k)) for k in p["keys"]]
    missing = sum(1 for _, i in infos if not i)
    infos = [(k, i) for k, i in infos if i]
    if not infos:
        return {"text": "(그림을 다 그린 뒤에 만들어져요)", "missing": missing}
    money = journal.show_money()
    # 금액 모드가 아니면 손익을 R 로 (1R = 그 묶음 첫 거래 직전 잔고의 1%) - 아래 계산은 그대로, 단위만 바뀜
    rs = [dict(r, pnl=r["pnl"] if money else (journal.r_of(r["pnl"], i.get("bal") or 0) or 0.0)) for _, i in infos for r in i.get("rows") or []]
    _v = (lambda i: i["pnl"]) if money else (lambda i: journal.r_of(i["pnl"], i.get("bal") or 0) or 0.0)   # noqa: E731
    _u = _money if money else (lambda v: f"{v:+.2f}R")                                                      # noqa: E731
    pnl = sum(_v(i) for _, i in infos)
    wins = [r["pnl"] for r in rs if r["pnl"] > 0]
    losses = [r["pnl"] for r in rs if r["pnl"] < 0]
    aw = sum(wins) / len(wins) if wins else 0.0
    al = sum(losses) / len(losses) if losses else 0.0
    over = sum(1 for r in rs if r["over"])
    maxx = max((i.get("maxx") or 0 for _, i in infos), default=0)
    worst_k, worst = max(infos, key=lambda ki: ki[1].get("dd") or 0)
    dd = worst.get("dd") or 0
    dd10 = sum(1 for _, i in infos if (i.get("dd") or 0) > 10)
    flips = sum(i.get("flips") or 0 for _, i in infos)
    rev = sum(i.get("revenge") or 0 for _, i in infos)
    spots: dict[str, int] = {}
    for _, i in infos:
        for k, v in (i.get("spots") or {}).items():
            spots[k] = spots.get(k, 0) + v
    day_of = lambda k: f"{int(k[4:6])}/{int(k[6:8])}"     # noqa: E731

    L = [f"묶음 {len(infos)}개 · 거래 {sum(i['n'] for _, i in infos)}건 ({len(rs)}줄) · {len(wins)}승 {len(losses)}패 · "
         + ("손익 " if money else "결과 ") + _u(pnl)]
    if rs:
        rr = f" · 손익비 {aw / -al:.2f}" if al else ""
        L.append(f"· 줄 기준 승률 {len(wins) / len(rs) * 100:.0f}% · 평균 이익 {_u(aw)} / 평균 손실 {_u(al)}{rr}")
    L.append(f"· 비중: 1% 기준의 {journal.WARN_X:g}배 넘긴 진입 {over}줄 / {len(rs)}줄 · 가장 큰 진입 {maxx:.1f}배")
    L.append(f"· 묶음 손실 최대 {dd:.1f}% ({day_of(worst_k)} {journal.LABEL.get(worst['group'], worst['group'])})"
             + f" · 10% 넘긴 묶음 {dd10}개")
    L.append(f"· 반대 방향 연속 진입 {flips}번 · 손절 5분 안 재진입 {rev}번")
    if spots and set(spots) != {"?"}:
        L.append("· 매물대 위치: " + " · ".join(f"{k} {v}" for k, v in sorted(spots.items(), key=lambda kv: -kv[1]) if k != "?"))
    by: dict[str, list[dict]] = {}
    for _, i in infos:
        by.setdefault(i["group"], []).append(i)
    if len(by) > 1:
        parts = []
        for g in sorted(by, key=_gorder):
            grs = [r for i in by[g] for r in i.get("rows") or []]
            w = sum(1 for r in grs if r["pnl"] > 0)
            parts.append(f"{journal.LABEL.get(g, g)} {_u(sum(_v(i) for i in by[g]))} (승률 {w / len(grs) * 100:.0f}%)" if grs else "")
        L.append("· 종목별: " + " · ".join(p for p in parts if p))

    # 잘한 점: 비중을 지킨 이익 중 가장 큰 것
    goods = [(k, i) for k, i in infos if i.get("good")]
    if goods:
        k, i = max(goods, key=lambda ki: max((r["pnl"] for r in ki[1]["rows"] if r["pnl"] > 0 and not r["over"]), default=0))
        L += ["", f"👍 잘한 점: {day_of(k)} {journal.LABEL.get(i['group'], i['group'])} {i['good']}"]
    # 다음에 하나만 (가장 큰 문제부터)
    edge, mid = spots.get("끝자락", 0), spots.get("중간", 0) + spots.get("불리", 0)
    unit = next((i.get("unit") for _, i in sorted(infos, key=lambda ki: -ki[1]["t1"]) if i.get("unit")), 0)
    if dd10:
        nxt = f"묶음 손실이 잔고의 10%를 넘은 적이 {dd10}번 - 10%에 닿으면 그 묶음은 끝"
    elif rs and over / len(rs) > 0.3:
        nxt = f"진입의 {over / len(rs) * 100:.0f}%가 1% 기준을 넘었어요 - 한 번에 {unit:.2f}lot 정도로" if unit else \
              f"진입의 {over / len(rs) * 100:.0f}%가 1% 기준을 넘었어요 - 랏 줄이기"
    elif al and -al > aw * 1.2:
        nxt = "평균 손실이 평균 이익보다 커요 - 틀린 범위(매물대 밖)를 정해 두고 거기서 바로 정리"
    elif flips >= 3 * len(infos):
        nxt = f"방향을 자주 바꿨어요 ({flips}번) - 익절은 해도 반대 진입은 쉬기"
    elif rev >= 2 * len(infos):
        nxt = f"손절 뒤 5분 안에 다시 들어간 게 {rev}번 - 손절하면 한 번 쉬기"
    elif mid > edge:
        nxt = "매물대 중간 · 불리한 쪽 진입이 끝자락보다 많았어요 - 끝자락까지 기다리기"
    else:
        nxt = "규칙을 잘 지켰어요 - 이대로"
    L.append(f"✋ 다음에 하나만: {nxt}")
    if missing:
        L.append(f"(아직 안 그린 묶음 {missing}개는 빠짐)")
    return {"text": "\n".join(L), "missing": missing}
