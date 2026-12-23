# services/compound.py
#
# 💹 복리 계산기 - 텔레그램 /복리 (/compound) · 웹 분석 탭 [💹 복리] 와 같은 계산
#   주기(일 · 월 · 년)마다: 수익률 r (고정, 또는 변동성 반영이면 평균 r · 표준편차 vol 로 랜덤) → 잔고 × r
#   변동성 반영일 때 손절 기준: 한 주기 손실을 -손절% 에서 자름 (⛔) · 수익 인출: 이익 난 주기에 이익의 n% 를 뺌 (💸)
#   그다음 주기당 추가 입금
#   누적 손익 = (잔고 + 인출 합) - 납입원금 · 최대 낙폭 = 잔고 최고점 대비

import io
import random
import re

PER = {"일": 252, "월": 12, "년": 1}
HELP = ("💹 <b>복리 계산기</b>\n"
        "<code>/복리 1000 2% 252</code>  원금 $1000 · 주기당 2% · 252주기 (기본 주기 = 일)\n"
        "더 붙이기 (순서 상관없음):\n"
        "• <code>월</code> · <code>년</code>  주기 (기본 일)\n"
        "• <code>추가 100</code>  주기마다 추가 입금 $\n"
        "• <code>인출 50%</code>  이익 난 주기에 이익의 50% 인출\n"
        "• <code>변동 1.2%</code>  변동성 반영 (주기 수익률이 표준편차 1.2% 로 흔들림)\n"
        "• <code>손절 10%</code>  변동성 반영일 때 한 주기 손실을 -10% 에서 자름 (기본 10%)\n"
        "예: <code>/복리 1000 1.5% 60 월 추가 100 인출 30% 변동 3%</code>")


def simulate(p: dict, seed=None) -> dict:
    bal = float(p.get("principal", 1000))
    dep = float(p.get("deposit", 0))
    rate = float(p.get("rate", 2)) / 100
    vol = float(p.get("vol", 0)) / 100
    stop = float(p.get("stop", 10)) / 100
    wd = float(p.get("withdraw", 0)) / 100
    n = max(1, min(int(p.get("periods", 252)), 10000))
    rnd = random.Random(seed)
    paid, wsum, stops, peak, mdd = bal, 0.0, 0, bal, 0.0
    rows = []
    for i in range(1, n + 1):
        r = rnd.gauss(rate, vol) if vol > 0 else rate
        st = False
        if vol > 0 and stop > 0 and r < -stop:
            r, st = -stop, True
            stops += 1
        gain = bal * r
        bal += gain
        w = gain * wd if wd > 0 and gain > 0 else 0.0
        bal -= w
        wsum += w
        bal += dep
        paid += dep
        if bal <= 0:
            bal = 0.0
        peak = max(peak, bal)
        if peak > 0:
            mdd = min(mdd, (bal - peak) / peak)
        rows.append({"i": i, "gain": gain - w, "cum": bal + wsum - paid, "bal": bal, "stop": st, "w": w})
        if bal <= 0:
            break
    return {"paid": paid, "final": bal, "pnl": bal + wsum - paid, "stops": stops, "mdd": mdd, "withdrawn": wsum,
            "total": bal + wsum, "rows": rows, "p": p}


def parse(args: str) -> dict:
    s = (args or "").replace(",", "").replace("$", "")
    p = {"principal": 1000.0, "rate": 2.0, "periods": 252, "deposit": 0.0, "withdraw": 0.0, "vol": 0.0, "stop": 10.0, "per": "일"}
    keys = {"추가": "deposit", "입금": "deposit", "인출": "withdraw", "변동성": "vol", "변동": "vol", "손절": "stop",
            "원금": "principal", "시드": "principal", "기간": "periods", "수익률": "rate", "수익": "rate"}
    got = set()
    for k, f in keys.items():
        m = re.search(rf"{k}\s*(-?[\d.]+)\s*%?", s)
        if m and f not in got:
            p[f] = float(m.group(1))
            got.add(f)
            s = s[:m.start()] + " " + s[m.end():]
    for w in ("년", "월", "일"):
        if re.search(rf"(^|\s){w}(\s|$)", s):
            p["per"] = w
            s = re.sub(rf"(^|\s){w}(\s|$)", " ", s)
    pct = [float(x) for x in re.findall(r"(-?[\d.]+)\s*%", s)]
    s2 = re.sub(r"-?[\d.]+\s*%", " ", s)
    nums = [float(x) for x in re.findall(r"-?\d+(?:\.\d+)?", s2)]
    if pct and "rate" not in got:
        p["rate"] = pct[0]
    if nums and "principal" not in got:
        p["principal"] = nums.pop(0)
    if nums and "periods" not in got:
        p["periods"] = int(nums[0])
    elif "periods" not in got:
        p["periods"] = PER[p["per"]] if p["per"] != "년" else 10
    p["periods"] = max(1, min(int(p["periods"]), 10000))
    return p


UNIT = {"일": "일째", "월": "개월", "년": "년"}


def _m(v: float) -> str:
    a = f"${abs(v):,.2f}" if abs(v) < 1e15 else f"${abs(v):.3e}"
    return ("-" if v < 0 else "") + a


def _sg(v: float) -> str:
    return ("+" if v >= 0 else "") + _m(v)


def text(res: dict) -> str:
    p = res["p"]
    per = p.get("per", "일")
    vol = p.get("vol", 0) > 0
    head = (f"💹 <b>복리 계산</b> · 원금 {_m(p['principal'])} · {per}마다 {p['rate']:g}%"
            + (f" (변동성 {p['vol']:g}% · 손절 {p['stop']:g}%)" if vol else " (고정)")
            + f" · {len(res['rows'])}{UNIT[per].replace('째', '')}"
            + (f" · 추가 {_m(p['deposit'])}" if p.get("deposit") else "")
            + (f" · 이익의 {p['withdraw']:g}% 인출" if p.get("withdraw") else ""))
    lines = [head, "",
             f"총 납입원금  {_m(res['paid'])}",
             f"총 손익  {_sg(res['pnl'])}",
             f"<b>최종 자산  {_m(res['final'])}</b>  ({(res['final'] / res['paid'] - 1) * 100 if res['paid'] else 0:+,.1f}%)"]
    if vol:
        lines.append(f"손절 발생  {res['stops']}번")
    lines.append(f"최대 낙폭  {res['mdd'] * 100:.1f}%")
    if p.get("withdraw"):
        lines += [f"총 인출  {_m(res['withdrawn'])}", f"증거금 + 인출  {_m(res['total'])}"]
    rows = res["rows"]
    if rows:
        lines += ["", f"<b>{per}별</b> (구간 수익 · 계좌 자산)"]
        step = max(1, len(rows) // 10)
        pick = [r for r in rows if r["i"] % step == 0][:10]
        if pick[-1:] != rows[-1:]:
            pick.append(rows[-1])
        for r in pick:
            lines.append(f"{r['i']}{UNIT[per]}  {_sg(r['gain'])}  →  {_m(r['bal'])}"
                         + (" ⛔" if r["stop"] else "") + (" 💸" if r["w"] else ""))
    if vol:
        lines.append("\n변동성 반영은 랜덤이라 다시 보낼 때마다 결과가 달라요")
    return "\n".join(lines)


def png(res: dict) -> bytes:
    try:                                          # 🦀 Rust 가 먼저 그림 (rust/server/src/chart.rs) - 못 그리면 아래 matplotlib
        from services import rust_server
        p0 = res["p"]
        xs0 = [0] + [r["i"] for r in res["rows"]]
        got = rust_server.chart("compound", {"xs": xs0, "bal": [p0["principal"]] + [r["bal"] for r in res["rows"]],
                                             "paid": [p0["principal"] + p0.get("deposit", 0) * i for i in xs0], "per": p0.get("per", "일")})
        if got:
            return got
    except Exception:
        pass
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt
    try:
        from services.journal import _font       # 한글 글꼴 (일지 · 체결 차트와 같은 것)
        _font()
    except Exception:
        pass
    rows = res["rows"]
    p = res["p"]
    xs = [0] + [r["i"] for r in rows]
    bal = [p["principal"]] + [r["bal"] for r in rows]
    paid = [p["principal"] + p.get("deposit", 0) * i for i in xs]
    fig, ax = plt.subplots(figsize=(9, 5), dpi=110)
    fig.patch.set_facecolor("#141414")
    ax.set_facecolor("#141414")
    ax.plot(xs, paid, color="#9E9E9E", lw=2, label="납입원금")
    ax.plot(xs, bal, color="#00E676", lw=2.5, label="계좌 자산")
    for sp in ax.spines.values():
        sp.set_color("#444")
    ax.tick_params(colors="#DDD", labelsize=12)
    ax.grid(color="#2A2A2A")
    ax.set_title("계좌 성장", color="#EEE", fontsize=16)
    ax.set_xlabel(p.get("per", "일"), color="#DDD", fontsize=12)
    leg = ax.legend(fontsize=12, facecolor="#1E1E1E", edgecolor="#444")
    for t in leg.get_texts():
        t.set_color("#EEE")
    ax.yaxis.set_major_formatter(matplotlib.ticker.FuncFormatter(lambda v, _: f"${v:,.0f}"))
    buf = io.BytesIO()
    fig.tight_layout()
    fig.savefig(buf, format="png", facecolor=fig.get_facecolor())
    plt.close(fig)
    return buf.getvalue()


async def cmd(live, client, token, chat_id: str, args: str) -> None:
    import asyncio
    if (args or "").strip() in ("도움", "도움말", "help", "?"):
        await live._send(client, token, chat_id, HELP)
        return
    p = parse(args)
    res = simulate(p)
    msg = text(res) + ("" if (args or "").strip() else "\n\n" + HELP)
    await live._send(client, token, chat_id, msg)
    try:
        from services import trade_chart
        img = await asyncio.to_thread(png, res)
        await asyncio.to_thread(trade_chart._tg_photo, chat_id, img, "💹 계좌 성장 (회색 = 납입원금)", [])
    except Exception as e:
        print(f"[복리] 차트 실패: {e}")
