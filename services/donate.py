"""기부 몫 - 출금한 돈의 % (기본 10%) 를 기부 몫으로 쌓아 둠 (출금 규칙에서 켜고 끔 · 기본 꺼짐)

  - 계좌에 새 출금이 잡히면(출금 실패로 되돌아온 건 빼고) '🤲 오늘 기부 몫' 알림 + 기록
  - /기부 : 오늘 · 이번 달 기부 몫, 한 것 · 남은 것
    /기부 했음 : 남은 기부 몫을 모두 '했음' 으로
    /기부 켜기 · 끄기 · /기부 비율 10
  - 기준이 출금(통장에 들어온 돈)이라, 계좌 안 수익이 다시 사라져도 기부 몫은 그대로 (없는 돈에서 기부하지 않게)
  - 기록: data/donate.json {"items": [{ts, account, wd, pct, due, done}]}
"""
from __future__ import annotations

import html
import json
import os
import time
from datetime import datetime

from services.loss_limit import KST


def cfg() -> dict:
    from services.settings_service import get_settings
    pn = get_settings().get("pnl") or {}
    return {"enabled": bool(pn.get("donate_enabled", False)), "pct": float(pn.get("donate_pct", 10) or 10)}


def _path() -> str:
    from services.settings_service import DATA_DIR
    return os.path.join(DATA_DIR, "donate.json")


def _load() -> dict:
    try:
        with open(_path(), encoding="utf-8") as f:
            d = json.load(f)
            return d if isinstance(d, dict) else {"items": []}
    except (OSError, ValueError):
        return {"items": []}


def _save(d: dict) -> None:
    p = _path()
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p + ".tmp", "w", encoding="utf-8") as f:
        json.dump(d, f, ensure_ascii=False, indent=1)
    os.replace(p + ".tmp", p)


def _won(v: float) -> str:
    try:
        from services import fx
        r = fx.rate()
        return f" (≈₩{round(v * r):,})" if r else ""
    except Exception:
        return ""


def add(account: str, wd: float, ts: float) -> dict | None:
    """새 출금 → 기부 몫 기록 (켜져 있을 때만)"""
    c = cfg()
    if not c["enabled"] or wd <= 0:
        return None
    it = {"ts": int(ts), "account": account, "wd": round(wd, 2), "pct": c["pct"], "due": round(wd * c["pct"] / 100, 2), "done": False}
    d = _load()
    d.setdefault("items", []).append(it)
    d["items"] = d["items"][-2000:]
    _save(d)
    return it


def message(it: dict) -> str:
    when = datetime.fromtimestamp(it["ts"], KST)
    pend = sum(x["due"] for x in _load().get("items", []) if not x.get("done"))
    return (f"🤲 오늘 기부 몫 · 출금 ${it['wd']:,.2f} ({it['account']} · {when:%m/%d %H:%M})의 {it['pct']:g}%\n"
            f"<b>${it['due']:,.2f}</b>{_won(it['due'])}"
            + (f"\n아직 안 한 기부 몫 합계 ${pend:,.2f}{_won(pend)}" if pend > it["due"] + 0.005 else "")
            + "\n<i>기부했으면 /기부 했음</i>")


def summary() -> str:
    c = cfg()
    items = _load().get("items", [])
    now = datetime.now(KST)
    def _sum(f):
        xs = [x for x in items if f(datetime.fromtimestamp(x["ts"], KST))]
        return sum(x["due"] for x in xs), sum(x["due"] for x in xs if x.get("done")), len(xs)
    td, tdone, tn = _sum(lambda t: t.date() == now.date())
    md, mdone, mn = _sum(lambda t: (t.year, t.month) == (now.year, now.month))
    pend = sum(x["due"] for x in items if not x.get("done"))
    days = len({datetime.fromtimestamp(x["ts"], KST).date() for x in items if x.get("done")
                and (datetime.fromtimestamp(x["ts"], KST).year, datetime.fromtimestamp(x["ts"], KST).month) == (now.year, now.month)})
    return (f"🤲 <b>기부 몫 {'켜짐' if c['enabled'] else '꺼짐'}</b> · 출금한 돈의 {c['pct']:g}%\n"
            f"오늘 ${td:,.2f}{_won(td)} (출금 {tn}번 · 한 것 ${tdone:,.2f})\n"
            f"이번 달 ${md:,.2f}{_won(md)} (한 것 ${mdone:,.2f} · {days}일)\n"
            f"아직 안 한 것 <b>${pend:,.2f}</b>{_won(pend)}\n\n"
            "<i>/기부 했음 · /기부 켜기 · 끄기 · /기부 비율 10\n출금 규칙(관리 화면 텔레그램 탭)에서도 켜고 끔</i>")


def mark_done() -> float:
    d = _load()
    amt = 0.0
    for x in d.get("items", []):
        if not x.get("done"):
            x["done"] = True
            x["done_at"] = int(time.time())
            amt += x["due"]
    _save(d)
    return amt


async def cmd(live, client, token, cid: str, arg: str = "") -> None:
    from services.settings_service import update_settings
    a = (arg or "").replace("%", " ").split()
    head = ""
    if a[:1] in (["했음"], ["했어"], ["완료"], ["done"]):
        amt = mark_done()
        head = (f"🙏 기부 ${amt:,.2f}{_won(amt)} 했음으로 기록했습니다.\n\n" if amt > 0 else "남은 기부 몫이 없습니다.\n\n")
    elif a[:1] in (["켜기"], ["on"]):
        update_settings({"pnl": {"donate_enabled": True}})
    elif a[:1] in (["끄기"], ["off"]):
        update_settings({"pnl": {"donate_enabled": False}})
    elif a[:1] in (["비율"], ["pct"]) and len(a) > 1:
        try:
            v = float(a[1])
            if 0 < v <= 100:
                update_settings({"pnl": {"donate_pct": v}})
        except ValueError:
            pass
    await live._send(client, token, cid, head + summary())
