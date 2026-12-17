"""기부 기록 - 저장 · 합계 · 텔레그램 /기부

data/donations.json  [{id, at: "2026-12-17T01:30" (한국 시각), amount, cur: "KRW" | "USD", memo}]
웹 '📅 손익' 탭 아래 🤝 기부 (api/donation_router.py) 와 텔레그램 /기부 가 같은 파일을 씀.
거래 · 잔고 · 손익과는 섞지 않음.

텔레그램 /기부 - 기부 몫 (services/donate.py · 출금한 돈의 %) 와 한 명령
  /기부                              기부 몫 (켜 둔 경우) + 기부 기록 최근 10개 (번호) + 이번 달 · 올해 · 전체 합계
  /기부 했음 · 켜기 · 끄기 · 비율 10  기부 몫 (services/donate.py 가 처리)
  /기부 30000 굿네이버스             지금 시각으로 30,000원
  /기부 3만 / 3만원 / 30,000원        원 (만 · 천 단위 가능)
  /기부 $5 · 5$ · 5달러 · 5불         달러
  /기부 12/16 21:10 30000 메모       날짜 · 시각 지정 (12/16 · 12-16 · 2026-12-16 · 어제 · 오늘 / 21:10 · 21시 · 21시10분)
  /기부 지우기 2                     목록 2번 지우기
  날짜 없이 시각만 · 그 시각이 아직 안 왔으면 어제로 / 날짜만 · 시각 없으면 12:00 (오늘이면 지금)
"""
from __future__ import annotations

import html
import json
import os
import re
import threading
import uuid
from datetime import datetime, timedelta, timezone

KST = timezone(timedelta(hours=9))
CURS = ("KRW", "USD")
_lock = threading.Lock()

HELP = ("기록 넣기: <code>/기부 30000 굿네이버스</code> (지금 시각) · <code>/기부 12/16 21:10 3만원 메모</code> · <code>/기부 $5</code>\n"
        "지우기: <code>/기부 지우기 번호</code> · 웹 📅 손익 탭 아래 🤝 기부 에서 고치기도 돼요\n"
        "기부 몫(출금한 돈의 %): <code>/기부 했음</code> · <code>/기부 켜기</code> · <code>끄기</code> · <code>/기부 비율 10</code>")
DUE_WORDS = ("했음", "했어", "완료", "done", "켜기", "on", "끄기", "off", "비율", "pct")


def _path() -> str:
    from db.session import DATA_DIR
    return os.path.join(DATA_DIR, "donations.json")


def load() -> list[dict]:
    try:
        with open(_path(), encoding="utf-8") as fp:
            d = json.load(fp)
        return d if isinstance(d, list) else []
    except (OSError, ValueError):
        return []


def _save(rows: list[dict]) -> None:
    p = _path()
    os.makedirs(os.path.dirname(p), exist_ok=True)
    tmp = p + ".tmp"
    with open(tmp, "w", encoding="utf-8") as fp:
        json.dump(rows, fp, ensure_ascii=False, indent=1)
    os.replace(tmp, p)


def clean(at: str, amount, cur: str = "KRW", memo: str = "") -> dict:
    """확인 · 정리. 틀리면 ValueError(한국어 설명)"""
    at = (at or "").strip().replace(" ", "T")[:16]
    try:
        datetime.strptime(at, "%Y-%m-%dT%H:%M")
    except ValueError:
        raise ValueError("날짜 · 시각을 확인해 주세요 (예: 2026-12-17 01:30)")
    cur = (cur or "KRW").upper()
    if cur not in CURS:
        raise ValueError("돈 단위는 원(KRW) 또는 달러(USD)")
    try:
        amt = round(float(amount), 0 if cur == "KRW" else 2)
    except (TypeError, ValueError):
        raise ValueError("금액을 확인해 주세요")
    if amt <= 0:
        raise ValueError("금액은 0보다 커야 해요")
    return {"at": at, "amount": amt, "cur": cur, "memo": (memo or "").strip()[:200]}


def rows_sorted() -> list[dict]:
    return sorted(load(), key=lambda r: r.get("at", ""), reverse=True)


def add(at: str, amount, cur: str = "KRW", memo: str = "") -> dict:
    row = {"id": uuid.uuid4().hex[:12], **clean(at, amount, cur, memo)}
    with _lock:
        rows = load()
        rows.append(row)
        _save(rows)
    return row


def edit(did: str, at: str, amount, cur: str = "KRW", memo: str = "") -> dict | None:
    c = clean(at, amount, cur, memo)
    with _lock:
        rows = load()
        for r in rows:
            if r.get("id") == did:
                r.update(c)
                _save(rows)
                return r
    return None


def delete(did: str) -> bool:
    with _lock:
        rows = load()
        left = [r for r in rows if r.get("id") != did]
        if len(left) == len(rows):
            return False
        _save(left)
    return True


def now_str() -> str:
    return datetime.now(KST).strftime("%Y-%m-%dT%H:%M")


def sums(rows: list[dict], prefix: str = "") -> dict:
    out: dict[str, float] = {}
    for r in rows:
        if r["at"].startswith(prefix):
            out[r["cur"]] = round(out.get(r["cur"], 0) + r["amount"], 2)
    return out


def totals(rows: list[dict]) -> dict:
    now = datetime.now(KST)
    return {"month": sums(rows, now.strftime("%Y-%m")), "year": sums(rows, now.strftime("%Y")), "all": sums(rows)}


# ── 글자 ──
def fmt(v: float, cur: str) -> str:
    return f"${v:,.2f}" if cur == "USD" else f"{v:,.0f}원"


def sum_txt(o: dict) -> str:
    return " + ".join(fmt(o[c], c) for c in ("KRW", "USD") if c in o) or "0원"


def at_txt(at: str) -> str:
    d, t = at.split("T")
    y, m, dd = d.split("-")
    return f"{y}. {m}. {dd} {t}"


# ── 텔레그램 글 읽기 ──
_AMT = re.compile(r"^(\$)?([\d,]+(?:\.\d+)?)(만|천)?(원|\$|달러|불|usd|krw)?$", re.I)


def _amount(tok: str):
    """'30000' '3만' '3만원' '30,000원' '$5' '5$' '5달러' → (금액, 단위) · 아니면 None"""
    m = _AMT.match(tok.strip())
    if not m:
        return None
    pre, num, unit, cur = m.groups()
    try:
        v = float(num.replace(",", ""))
    except ValueError:
        return None
    if unit == "만":
        v *= 10000
    elif unit == "천":
        v *= 1000
    usd = bool(pre) or (cur or "").lower() in ("$", "달러", "불", "usd")
    return v, "USD" if usd else "KRW"


def _date(tok: str, now: datetime):
    t = tok.strip()
    if t in ("오늘", "today"):
        return now.date()
    if t in ("어제", "yesterday"):
        return (now - timedelta(days=1)).date()
    if t in ("그제", "그저께"):
        return (now - timedelta(days=2)).date()
    m = re.match(r"^(\d{4})[-/.](\d{1,2})[-/.](\d{1,2})\.?$", t)
    if m:
        y, mo, d = map(int, m.groups())
    else:
        m = re.match(r"^(\d{1,2})[/.-](\d{1,2})\.?$", t) or re.match(r"^(\d{1,2})월(\d{1,2})일$", t)
        if not m:
            return None
        mo, d = map(int, m.groups())
        y = now.year
        try:
            if datetime(y, mo, d).date() > now.date():      # 1/3 을 12월에 쓰면 → 올해 (미래면 작년)
                y -= 1
        except ValueError:
            return None
    try:
        return datetime(y, mo, d).date()
    except ValueError:
        return None


def _time(tok: str):
    t = tok.strip()
    m = re.match(r"^(\d{1,2}):(\d{2})$", t) or re.match(r"^(\d{1,2})시(?:(\d{1,2})분)?$", t)
    if not m:
        return None
    h, mi = int(m.group(1)), int(m.group(2) or 0)
    return (h, mi) if h < 24 and mi < 60 else None


def parse(arg: str, now: datetime | None = None) -> dict:
    """'12/16 21:10 3만원 굿네이버스' → {at, amount, cur, memo}. 틀리면 ValueError"""
    now = now or datetime.now(KST)
    w = arg.split()
    d = tm = amt = None
    i = 0
    while i < len(w) and amt is None:
        tok = w[i]
        if d is None and tm is None and (x := _date(tok, now)) is not None and not _amount(tok):
            d = x
        elif tm is None and (x := _time(tok)) is not None:
            tm = x
        elif (x := _amount(tok)) is not None:
            amt = x
        else:
            break
        i += 1
    if amt is None:
        raise ValueError("금액을 못 읽었어요")
    if d is None:
        d = now.date()
        if tm is not None and tm > (now.hour, now.minute):  # 시각만 썼는데 아직 안 온 시각 → 어젯밤 (새벽에 '23:30' 처럼)
            d = (now - timedelta(days=1)).date()
    if tm is None:
        tm = (now.hour, now.minute) if d == now.date() else (12, 0)
    at = f"{d.isoformat()}T{tm[0]:02d}:{tm[1]:02d}"
    return {"at": at, "amount": amt[0], "cur": amt[1], "memo": " ".join(w[i:])}


def _due_txt() -> str:
    """기부 몫 (켜 둔 경우만) - 아직 안 한 것"""
    try:
        from services import donate
        c = donate.cfg()
        if not c["enabled"]:
            return ""
        pend = sum(x["due"] for x in donate._load().get("items", []) if not x.get("done"))
        return (f"🤲 기부 몫 (출금의 {c['pct']:g}%) 아직 안 한 것 <b>${pend:,.2f}</b>{donate._won(pend)}"
                + (" · 했으면 <code>/기부 했음</code>" if pend > 0.005 else "") + "\n\n")
    except Exception as e:
        print(f"[donation] 기부 몫 읽기 실패: {e}")
        return ""


def board(head: str = "") -> str:
    rows = rows_sorted()
    t = totals(rows)
    lines = [head + _due_txt() + "🤝 <b>기부 기록</b>",
             f"이번 달 <b>{sum_txt(t['month'])}</b> · 올해 <b>{sum_txt(t['year'])}</b> · 전체 <b>{sum_txt(t['all'])}</b> ({len(rows)}번)"]
    if rows:
        lines.append("")
        for n, r in enumerate(rows[:10], 1):
            memo = f" · {html.escape(r['memo'])}" if r.get("memo") else ""
            lines.append(f"{n}. {at_txt(r['at'])} · <b>{fmt(r['amount'], r['cur'])}</b>{memo}")
        if len(rows) > 10:
            lines.append(f"… 나머지 {len(rows) - 10}개는 웹 📅 손익 탭 아래")
    else:
        lines.append("\n아직 기록이 없어요.")
    lines += ["", HELP]
    return "\n".join(lines)


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    arg = (arg or "").strip()
    w = arg.split()
    head = ""
    if w and w[0].rstrip("%") in DUE_WORDS:                 # 기부 몫 명령은 예전 그대로
        from services import donate
        await donate.cmd(live, client, token, cid, arg)
        return
    if w and w[0] in ("지우기", "삭제", "del", "delete"):
        rows = rows_sorted()[:10]
        try:
            n = int(w[1])
            if n < 1:
                raise IndexError
            r = rows[n - 1]
        except (IndexError, ValueError):
            await live._send(client, token, cid, "몇 번을 지울지 번호를 붙여 주세요 (예: <code>/기부 지우기 2</code>)\n\n" + board())
            return
        delete(r["id"])
        head = f"🗑 지웠어요: {at_txt(r['at'])} · {fmt(r['amount'], r['cur'])}\n\n"
    elif w:
        try:
            p = parse(arg)
            r = add(p["at"], p["amount"], p["cur"], p["memo"])
        except ValueError as e:
            await live._send(client, token, cid, f"⚠️ {html.escape(str(e))}\n\n{HELP}")
            return
        memo = f" · {html.escape(r['memo'])}" if r["memo"] else ""
        head = f"✅ 넣었어요: {at_txt(r['at'])} · <b>{fmt(r['amount'], r['cur'])}</b>{memo}\n\n"
    await live._send(client, token, cid, board(head))
