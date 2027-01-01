//! 📒 자동 매매일지 (services/journal.py _auto_once 와 같은 일) - 거래 묶음이 끝나면 (마지막 청산 1시간 뒤) 그림 + 규칙 점검을 텔레그램으로
//!   묶음 · 줄 · 규칙 점검 (review) · 그림 (journal._render 가 services/rsplot.py 로 적던 모양 목록을 여기서 바로 만들어 src/chart.rs 로)
//!   보낸 기록은 data/journal.json (Python 과 같은 파일) · 웹 일지 탭 · /일지 명령 · 카페 글은 그대로 Python
//!   data/rust_journal.off 가 있으면 안 함

use crate::zn::{Bar, R as ZR};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const GAP_SEC: f64 = 30.0 * 60.0;
const SPAN_SEC: f64 = 4.0 * 3600.0;
const END_SEC: f64 = 3600.0;
const ROW_SEC: f64 = 90.0;
const FLIP_SEC: f64 = 30.0 * 60.0;
const REVENGE_SEC: f64 = 5.0 * 60.0;
const MAX_ROWS: usize = 12;
const LOOP_SEC: u64 = 300;
const WARN_X: f64 = 1.5;
const R_MIN_BAL: f64 = 50.0;
const BG: &str = "#131722";
const FG: &str = "#D1D4DC";
const GRID: &str = "#2A2E39";
const GRID_IN: &str = "#1F2430";
const UP: &str = "#26A69A";
const DN: &str = "#EF5350";
const TL_RES: &str = "#F23645";
const TL_SUP: &str = "#26A69A";
const C_BOX: &str = "#7E8FD8";
const C_RANGE: &str = "#F0A030";
const C_LV: &str = "#C8B040";
const C_OB: &str = "#29B6F6";
const C_MA: &str = "#7CFC00";
const C_AM_R: &str = "#FF5252";
const C_AM_S: &str = "#26C281";
const C_BOB_U: &str = "#00E676";
const C_BOB_D: &str = "#FF4081";
const C_BULL: &str = "#00FF00";
const C_BEAR: &str = "#F23645";
const C_MA120: &str = "#FF9800";
const C_BB4: &str = "#B22833";
const C_BB20: &str = "#B8B8B8";
const OSC_RSI: &str = "#7E57C2";
const OSC_PLUS: &str = "#00E676";
const OSC_MINUS: &str = "#F23645";
const OSC_GRAY: &str = "#787B86";
const OSC_BAND: &str = "#9C27B0";
const FIG_W: f64 = 20.1;
const AX_L: f64 = 0.81;
const COL_W: f64 = 8.2;
const COL_GAP: f64 = 0.6;
const CH_H: f64 = 7.4;
const FIG_TOP: f64 = 0.9;
const ROW2_H: f64 = 3.6;
const RULES_H: f64 = 3.5;
const OSC_H: f64 = 1.4;
const OSC_GAP: f64 = 0.12;
const H1_MIN: i64 = 12;
const H1_MAX: i64 = 60;
const H1_BARS: i64 = 40;
const DPI: f64 = 100.0;

fn fsum(xs: impl IntoIterator<Item = f64>) -> f64 {
    crate::live::fsum(xs)
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn step_of(g: &str) -> Option<f64> {
    match g { "gold" => Some(10.0), "nasdaq" => Some(100.0), "oil" => Some(1.0), _ => None }
}

pub(crate) fn label_of(g: &str) -> String {
    match g { "gold" => "골드", "nasdaq" => "나스닥", "oil" => "오일", "btc" => "비트", o => o }.to_string()
}

/// KST 시각 글자 (strftime)
fn kst(t: f64, fmt: &str) -> String {
    let s = t.floor() as i64 + 9 * 3600;
    let (_, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    let (h, mi) = (r / 3600, r % 3600 / 60);
    match fmt {
        "%H:%M" => format!("{h:02}:{mi:02}"),
        "%m/%d" => format!("{m:02}/{d:02}"),
        "%m/%d %H:%M" => format!("{m:02}/{d:02} {h:02}:{mi:02}"),
        "%m/%d %H시" => format!("{m:02}/{d:02} {h:02}시"),
        _ => String::new(),
    }
}

fn kst_wd(t: f64) -> i64 {
    crate::lock::weekday((t.floor() as i64 + 9 * 3600).div_euclid(86400))
}

// ══ 거래 ══
#[derive(Clone, Debug)]
pub struct Tr {
    pub id: i64,
    pub ticket: i64,
    pub open: f64,
    pub close: f64,
    pub side: String,
    pub vol: f64,
    pub po: f64,
    pub pc: f64,
    pub pnl: f64,
    pub bal: f64,
}

fn db_ts(s: &str) -> Option<f64> {
    let us = crate::lock::parse_kst(s)? + 9 * 3_600_000_000;
    Some(us as f64 / 1e6)
}

fn sql_dt(t: f64) -> String {
    // datetime.fromtimestamp(t, UTC) - 소수 부분을 마이크로초로 (짝수 쪽 반올림)
    let mut s = t.floor() as i64;
    let mut f = py_round0((t - t.floor()) * 1e6) as i64;
    if f >= 1_000_000 {
        s += 1;
        f -= 1_000_000;
    }
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{f:06}", r / 3600, r % 3600 / 60, r % 60)
}

/// journal._trades - (계좌, 종목 묶음) → 거래들 (청산이 이 기간 안 · 보관한 계좌 빼고)
fn trades(data: &Path, st: &Value, f: f64, t: f64) -> Option<Vec<((i64, String), Vec<Tr>)>> {
    trades_for(data, st, f, t, None)
}

/// journal._trades(f, t, aid)
pub(crate) fn trades_for(data: &Path, st: &Value, f: f64, t: f64, aid: Option<i64>) -> Option<Vec<((i64, String), Vec<Tr>)>> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let mut q = c.prepare(&("SELECT trades.ticket, trades.symbol, trades.position, trades.volume, trades.price_open, trades.price_close, trades.profit, \
                           trades.open_time, trades.close_time, trades.commission, trades.balance_before, trades.account_id, trades.id \
                           FROM trades JOIN accounts ON accounts.id = trades.account_id \
                           WHERE accounts.archived = 0 AND trades.close_time >= ? AND trades.close_time < ?".to_string()
                           + &aid.map(|a| format!(" AND trades.account_id = {a}")).unwrap_or_default())).ok()?;
    let mut out: Vec<((i64, String), Vec<Tr>)> = vec![];
    let rows = q.query_map(rusqlite::params![sql_dt(f), sql_dt(t)], |r| {
        Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<f64>>(3)?,
            r.get::<_, Option<f64>>(4)?, r.get::<_, Option<f64>>(5)?, r.get::<_, Option<f64>>(6)?, r.get::<_, Option<String>>(7)?,
            r.get::<_, Option<String>>(8)?, r.get::<_, Option<f64>>(9)?, r.get::<_, Option<f64>>(10)?, r.get::<_, Option<i64>>(11)?, r.get::<_, i64>(12)?))
    }).ok()?;
    for x in rows {
        let (ticket, sym, pos, vol, po, pc, profit, ot, ct, com, bal, aid, id) = x.ok()?;
        let Some(g) = crate::syms::group_of(st, sym.as_deref().unwrap_or("")) else { continue };
        let (Some(ot), Some(ct)) = (ot, ct) else { continue };
        let tr = Tr { id, ticket: ticket.unwrap_or(0), open: db_ts(&ot)?, close: db_ts(&ct)?, side: pos.unwrap_or_default().to_uppercase(), vol: vol.unwrap_or(0.0),
                      po: po.unwrap_or(0.0), pc: pc.unwrap_or(0.0), pnl: profit.unwrap_or(0.0) + com.unwrap_or(0.0), bal: bal.unwrap_or(0.0) };
        let key = (aid.unwrap_or(0), g);
        match out.iter_mut().find(|e| e.0 == key) {
            Some(e) => e.1.push(tr),
            None => out.push((key, vec![tr])),
        }
    }
    Some(out)
}

pub fn sessions(trades: &[Tr]) -> Vec<Vec<Tr>> {
    let mut ts = trades.to_vec();
    ts.sort_by(|a, b| a.open.partial_cmp(&b.open).unwrap());
    let mut out: Vec<Vec<Tr>> = vec![];
    let mut last_close: Option<f64> = None;
    for t in ts {
        if let (Some(lc), Some(last)) = (last_close, out.last()) {
            if t.open - lc <= GAP_SEC && t.open - last[0].open <= SPAN_SEC {
                last_close = Some(lc.max(t.close));
                out.last_mut().unwrap().push(t);
                continue;
            }
        }
        last_close = Some(t.close);
        out.push(vec![t]);
    }
    out
}

#[derive(Clone, Debug)]
struct Row {
    side: String,
    open: f64,
    close: f64,
    vol: f64,
    po: f64,
    pc: f64,
    pnl: f64,
    n: i64,
    x: f64,
    over: bool,
}

fn rows(sess: &[Tr]) -> Vec<Row> {
    let mut ts = sess.to_vec();
    ts.sort_by(|a, b| a.open.partial_cmp(&b.open).unwrap().then(a.close.partial_cmp(&b.close).unwrap()));
    let mut out: Vec<Row> = vec![];
    for t in ts {
        let idx = (0..out.len()).rev().find(|&i| out[i].side == t.side && (out[i].open - t.open).abs() <= ROW_SEC && (out[i].close - t.close).abs() <= ROW_SEC);
        match idx {
            None => out.push(Row { side: t.side.clone(), open: t.open, close: t.close, vol: t.vol, po: t.po, pc: t.pc, pnl: t.pnl, n: 1, x: 0.0, over: false }),
            Some(i) => {
                let r = &mut out[i];
                let v = r.vol + t.vol;
                r.po = (r.po * r.vol + t.po * t.vol) / v;
                r.pc = (r.pc * r.vol + t.pc * t.vol) / v;
                r.vol = v;
                r.pnl += t.pnl;
                r.n += 1;
                r.close = r.close.max(t.close);
            }
        }
    }
    out
}

fn dir(side: &str) -> f64 {
    if side == "BUY" { 1.0 } else { -1.0 }
}

#[derive(Clone, Copy, Debug)]
struct B {
    t: i64,
    o: Option<f64>,
    h: f64,
    l: f64,
    c: Option<f64>,
}

fn excursion(r: &Row, m1: &[B]) -> (f64, f64) {
    let d = dir(&r.side);
    let a = crate::zn::floordiv_pub(r.open, 60.0) * 60.0;
    let hs: Vec<&B> = m1.iter().filter(|c| a <= c.t as f64 && c.t as f64 <= r.close).collect();
    if hs.is_empty() {
        return (0.0, 0.0);
    }
    let hi = hs.iter().map(|c| c.h).fold(f64::NEG_INFINITY, f64::max);
    let lo = hs.iter().map(|c| c.l).fold(f64::INFINITY, f64::min);
    let fav = if d > 0.0 { hi - r.po } else { r.po - lo };
    let adv = if d > 0.0 { r.po - lo } else { hi - r.po };
    (0.0f64.max(fav), 0.0f64.max(adv))
}

fn zone_spot(is_buy: bool, price: f64, z: Option<&ZR>) -> &'static str {
    let Some(z) = z else { return "?" };
    let zs = crate::zn::entry_zones(z);
    let inside: Vec<&(String, f64, f64)> = zs.iter().filter(|x| x.1 <= price && price <= x.2).collect();
    if inside.is_empty() {
        return "밖";
    }
    let mut b = inside[0];
    for x in &inside[1..] {
        if (is_buy && x.1 > b.1) || (!is_buy && x.2 < b.2) {
            b = x;
        }
    }
    let (lo, hi) = (b.1, b.2);
    let mut f = (price - lo) / (hi - lo);
    if !is_buy {
        f = 1.0 - f;
    }
    if f <= 1.0 / 3.0 { "끝자락" } else if f <= 2.0 / 3.0 { "중간" } else { "불리" }
}

pub(crate) fn sess_bal(sess: &[Tr]) -> f64 {
    let mut ts = sess.to_vec();
    ts.sort_by(|a, b| a.close.partial_cmp(&b.close).unwrap());
    ts.iter().find(|t| t.bal != 0.0).map(|t| t.bal).unwrap_or(0.0)
}

pub(crate) fn r_of(pnl: f64, bal: f64) -> Option<f64> {
    if bal != 0.0 && bal >= R_MIN_BAL { Some(pnl / (bal * 0.01)) } else { None }
}

fn pnl_txt(pnl: f64, bal: f64, money: bool) -> String {
    if money {
        return format!("{}${}", crate::live::fc(pnl, 2, true), if bal > 0.0 { format!(" ({:+.1}%)", pnl / bal * 100.0) } else { String::new() });
    }
    if let Some(r) = r_of(pnl, bal) {
        return format!("{:+.2}R", r);
    }
    let w = if pnl > 0.0 { "이익" } else if pnl < 0.0 { "손실" } else { "본전" };
    format!("{w}{}", if bal > 0.0 { " (잔고가 작아 R 생략)" } else { "" })
}

struct Review {
    lines: Vec<String>,
    bad: Option<String>,
    good: Option<String>,
    bal: f64,
    pnl: f64,
    unit: f64,
    dd: f64,
    flips: usize,
    revenge: usize,
    spots: Vec<(&'static str, i64)>,
    maxx: f64,
}

fn review(group: &str, sess: &[Tr], rs: &mut [Row], m1: &[B], cs: f64, z: Option<&ZR>, money: bool) -> Review {
    let bal = sess_bal(sess);
    let step = step_of(group);
    let unit = match step { Some(s) if bal > 0.0 && cs > 0.0 => bal * 0.01 / (s * cs), _ => 0.0 };
    let ml = if group == "nasdaq" { 0.1 } else { 0.01 };
    let ueff = if unit != 0.0 { unit.max(ml) } else { 0.0 };
    for r in rs.iter_mut() {
        r.x = if unit != 0.0 { r.vol / unit } else { 0.0 };
        r.over = ueff != 0.0 && r.vol > WARN_X * ueff + 1e-9;
    }
    let pnl = fsum(sess.iter().map(|t| t.pnl));
    let (mut dd, mut dd_t) = (0.0f64, None::<i64>);
    let t0 = sess.iter().map(|t| t.open).fold(f64::INFINITY, f64::min);
    let t1 = sess.iter().map(|t| t.close).fold(f64::NEG_INFINITY, f64::max);
    for c in m1 {
        let ct = c.t as f64;
        if !(t0 - 60.0 < ct && ct <= t1) {
            continue;
        }
        let end = ct + 60.0;
        let real = fsum(sess.iter().filter(|t| t.close <= ct).map(|t| t.pnl));
        let mut flo = 0.0;
        for t in sess {
            if t.open < end && t.close > ct {
                let worst = if t.side == "BUY" { c.l } else { c.h };
                flo += (worst - t.po) * dir(&t.side) * t.vol * cs;
            }
        }
        let v = real + flo;
        if v < dd {
            dd = v;
            dd_t = Some(c.t);
        }
    }
    let dd_pct = if bal > 0.0 { -dd / bal * 100.0 } else { 0.0 };
    let mut stack = 0.0f64;
    for t in sess {
        let s = fsum(sess.iter().filter(|u| u.side == t.side && u.open <= t.open && t.open < u.close).map(|u| u.vol));
        if s > stack {
            stack = s;
        }
    }
    let flips = rs.windows(2).filter(|w| w[0].side != w[1].side && w[1].open - w[0].open <= FLIP_SEC).count();
    let mut revenge = 0;
    for i in 0..rs.len() {
        if rs[..i].iter().any(|p| p.pnl < 0.0 && 0.0 <= rs[i].open - p.close && rs[i].open - p.close <= REVENGE_SEC) {
            revenge += 1;
        }
    }
    let mut spots: Vec<(&'static str, i64)> = vec![];
    for r in rs.iter() {
        let k = zone_spot(r.side == "BUY", r.po, z);
        match spots.iter_mut().find(|x| x.0 == k) {
            Some(x) => x.1 += 1,
            None => spots.push((k, 1)),
        }
    }
    let sp = |k: &str| spots.iter().find(|x| x.0 == k).map(|x| x.1).unwrap_or(0);
    let big = rs.iter().filter(|r| r.over).count();
    let maxx = rs.iter().map(|r| r.x).fold(None, |a: Option<f64>, x| Some(match a { Some(a) if a >= x => a, _ => x })).unwrap_or(0.0);
    let maxe = if ueff != 0.0 { rs.iter().map(|r| r.vol / ueff).fold(None, |a: Option<f64>, x| Some(match a { Some(a) if a >= x => a, _ => x })).unwrap_or(0.0) } else { 0.0 };
    let wins = rs.iter().filter(|r| r.pnl > 0.0).count();
    let loses = rs.iter().filter(|r| r.pnl < 0.0).count();
    let mut lines = vec![format!("거래 {}건 · {}줄 · {wins}승 {loses}패 · {}", sess.len(), rs.len(),
                                 if money { format!("손익 {}", pnl_txt(pnl, bal, true)) } else { format!("결과 {}", pnl_txt(pnl, bal, false)) })];
    if unit != 0.0 {
        lines.push(format!("비중 1% = {:.3}lot{} · 가장 큰 진입 {:.1}배 · 너무 큰 줄 {big}개", unit,
                           if money { format!(" (잔고 ${})", crate::live::fc(bal, 0, false)) } else { String::new() }, maxx));
        if unit < ml {
            lines.push(format!("잔고가 작아 최소 {}lot 도 {:.1}% - 최소 랏 기준으로 봄", crate::pyfmt::g(ml), ml / unit));
        }
        lines.push(format!("같은 방향 최대 동시 {}lot = 1%의 {:.1}배", crate::pyfmt::g(stack), stack / unit));
    }
    lines.push(format!("묶음 손실 최대 {:.1}% (한도 10%){}", dd_pct, match dd_t { Some(t) if t != 0 => format!(" · {}", kst(t as f64, "%H:%M")), _ => String::new() }));
    lines.push(format!("반대 방향 연속 진입 {flips}번 · 손절 5분 안 재진입 {revenge}번"));
    if z.is_some() {
        let mut s2 = spots.clone();
        s2.sort_by(|a, b| b.1.cmp(&a.1));
        lines.push(format!("매물대 위치: {}", s2.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(" · ")));
    }
    let bad = if dd_pct > 10.0 {
        Some(format!("묶음 손실이 잔고의 {:.0}%까지 갔어요 - 10%에서 끊었어야 해요", dd_pct))
    } else if ueff != 0.0 && maxe > 3.0 {
        Some(format!("비중이 기준의 {:.0}배인 진입이 있었어요 - 랏을 {:.2}로", maxe, ueff))
    } else if flips >= 3 {
        Some(format!("30분 안에 방향을 {flips}번 바꿨어요 - 익절은 해도 반대 진입은 쉬기"))
    } else if revenge >= 2 {
        Some(format!("손절하고 5분 안에 {revenge}번 다시 들어갔어요"))
    } else if sp("중간") + sp("불리") > sp("끝자락") {
        Some("매물대 중간 · 불리한 쪽 진입이 끝자락보다 많았어요".into())
    } else {
        None
    };
    let mut best: Option<usize> = None;
    for (i, r) in rs.iter().enumerate() {
        if r.pnl > 0.0 && !r.over && best.map(|b| r.pnl > rs[b].pnl).unwrap_or(true) {
            best = Some(i);
        }
    }
    let good = best.map(|bi| {
        let b = &rs[bi];
        let (fav, _) = excursion(b, m1);
        let p = pnl_txt(b.pnl, bal, money);
        let p = p.split(" (").next().unwrap_or("").to_string();
        format!("#{} {} {}lot → {p} ({:+.1}pt){}", bi + 1, b.side, crate::pyfmt::g(b.vol), (b.pc - b.po) * dir(&b.side),
                if fav != 0.0 && (b.pc - b.po).abs() >= 0.5 * fav { " · 비중을 지킨 채 길게 들고 감" } else { "" })
    });
    Review { lines, bad, good, bal, pnl, unit, dd: dd_pct, flips, revenge, spots, maxx }
}

// ══ 시가박스 · 가격선 ══
fn opening_boxes(c1h: &[B], t0: f64, t1: f64) -> Vec<(String, f64, f64, f64)> {
    let mut out = vec![];
    let mut seen: Vec<(&str, i64)> = vec![];
    for (sid, nm) in [("asia", "아시아"), ("euro", "유로"), ("us", "미장")] {
        let mut t = t1;
        for _ in 0..8 {
            let Some(op) = crate::sess::session_open(sid, t) else { break };
            let ot = op as f64;
            if ot < t0 - 86400.0 {
                break;
            }
            if let Some(c) = c1h.iter().find(|c| c.t as f64 <= ot && ot < (c.t + 3600) as f64) {
                if !seen.contains(&(sid, c.t)) {
                    seen.push((sid, c.t));
                    out.push((nm.to_string(), ot, c.h, c.l));
                }
            }
            t = (op - 60) as f64;
        }
    }
    out
}

fn merge_levels(levels: &[(String, f64)], tol: f64) -> Vec<(String, f64)> {
    let mut ls = levels.to_vec();
    ls.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
    let mut out: Vec<(String, Vec<f64>, f64)> = vec![];
    for (n, p) in ls {
        if let Some(last) = out.last_mut() {
            if p - last.2 <= tol {
                last.0 += &format!(" · {n}");
                last.1.push(p);
                continue;
            }
        }
        out.push((n, vec![p], p));
    }
    out.into_iter().map(|(n, ps, _)| { let k = ps.len() as f64; (n, fsum(ps) / k) }).collect()
}

// ══ 지표 ══
fn sma(ts: &[i64], vs: &[f64], n: usize) -> HashMap<i64, f64> {
    let mut out = HashMap::new();
    let mut s = 0.0;
    for i in 0..vs.len() {
        s += vs[i];
        if i >= n {
            s -= vs[i - n];
        }
        if i + 1 >= n {
            out.insert(ts[i], s / n as f64);
        }
    }
    out
}

fn bbands(ts: &[i64], vs: &[f64], n: usize, k: f64) -> (HashMap<i64, f64>, HashMap<i64, f64>) {
    let (mut up, mut dn) = (HashMap::new(), HashMap::new());
    if vs.len() + 1 > n {
        for i in n - 1..vs.len() {
            let w = &vs[i + 1 - n..=i];
            let m = fsum(w.iter().copied()) / n as f64;
            let sd = crate::pyfmt::pypow(fsum(w.iter().map(|x| crate::pyfmt::pypow(x - m, 2.0))) / n as f64, 0.5);
            up.insert(ts[i], m + k * sd);
            dn.insert(ts[i], m - k * sd);
        }
    }
    (up, dn)
}

struct Ind {
    ma20: HashMap<i64, f64>,
    ma120: HashMap<i64, f64>,
    bb20u: HashMap<i64, f64>,
    bb20l: HashMap<i64, f64>,
    bb4u: HashMap<i64, f64>,
    bb4l: HashMap<i64, f64>,
}

fn indicators(cs: &[B]) -> Option<Ind> {
    let ts: Vec<i64> = cs.iter().map(|c| c.t).collect();
    let cl: Option<Vec<f64>> = cs.iter().map(|c| c.c).collect();
    let cl = cl?;
    let mut op = vec![];
    for (i, c) in cs.iter().enumerate() {
        op.push(match c.o { Some(o) => o, None => if i > 0 { cs[i - 1].c? } else { c.c? } });
    }
    let (u20, d20) = bbands(&ts, &cl, 20, 2.0);
    let (u4, d4) = bbands(&ts, &op, 4, 4.0);
    Some(Ind { ma20: sma(&ts, &cl, 20), ma120: sma(&ts, &cl, 120), bb20u: u20, bb20l: d20, bb4u: u4, bb4l: d4 })
}

fn rma(src: &[Option<f64>], n: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; src.len()];
    let mut prev: Option<f64> = None;
    let mut win: Vec<f64> = vec![];
    for (i, v) in src.iter().enumerate() {
        match prev {
            None => {
                let Some(v) = v else {
                    win.clear();
                    continue;
                };
                win.push(*v);
                if win.len() > n {
                    win.remove(0);
                }
                if win.len() == n {
                    let p = fsum(win.iter().copied()) / n as f64;
                    prev = Some(p);
                    out[i] = prev;
                }
            }
            Some(p) => {
                let p2 = v.unwrap_or(0.0) / n as f64 + p * (1.0 - 1.0 / n as f64);
                prev = Some(p2);
                out[i] = prev;
            }
        }
    }
    out
}

#[derive(Clone, PartialEq)]
struct Tl {
    side: i64,
    i1: i64,
    p1: f64,
    i2: i64,
    p2: f64,
}

fn auto_trendlines(cs: &[B], upto: Option<usize>) -> Option<Vec<Tl>> {
    let n = match upto { None => cs.len(), Some(u) => cs.len().min(u + 1) };
    let (l, r, mx, brk) = (5usize, 5usize, 2usize, 0.15);
    let mut tr: Vec<Option<f64>> = vec![None];
    for i in 1..n {
        let pc = cs[i - 1].c?;
        tr.push(Some((cs[i].h - cs[i].l).max((cs[i].h - pc).abs()).max((cs[i].l - pc).abs())));
    }
    let atr = rma(&tr, 14);
    let mut out: Vec<Tl> = vec![];
    let (mut ph, mut pl): (Option<(i64, f64)>, Option<(i64, f64)>) = (None, None);
    let is_ph = |i: usize| (i - l..=i + r).filter(|k| *k != i).all(|k| if k < i { cs[k].h < cs[i].h } else { cs[k].h <= cs[i].h });
    let is_pl = |i: usize| (i - l..=i + r).filter(|k| *k != i).all(|k| if k < i { cs[k].l > cs[i].l } else { cs[k].l >= cs[i].l });
    fn add(out: &mut Vec<Tl>, side: i64, a: (i64, f64), b: (i64, f64), mx: usize) {
        out.push(Tl { side, i1: a.0, p1: a.1, i2: b.0, p2: b.1 });
        let same: Vec<usize> = (0..out.len()).filter(|&k| out[k].side == side).collect();
        if same.len() > mx {
            out.remove(same[0]);
        }
    }
    for j in l + r..n {
        let i = j - r;
        if is_ph(i) {
            let p = (i as i64, cs[i].h);
            if let Some(q) = ph {
                if p.1 < q.1 {
                    add(&mut out, 1, q, p, mx);
                }
            }
            ph = Some(p);
        }
        if is_pl(i) {
            let p = (i as i64, cs[i].l);
            if let Some(q) = pl {
                if p.1 > q.1 {
                    add(&mut out, -1, q, p, mx);
                }
            }
            pl = Some(p);
        }
        let gap = brk * atr[j].unwrap_or(0.0);
        let cj = cs[j].c?;
        for t in out.clone() {
            let y = t.p1 + (t.p2 - t.p1) * (j as i64 - t.i1) as f64 / (t.i2 - t.i1) as f64;
            if (t.side == 1 && cj > y + gap) || (t.side == -1 && cj < y - gap) {
                if let Some(k) = out.iter().position(|x| *x == t) {
                    out.remove(k);
                }
            }
        }
    }
    Some(out)
}

fn tl_window(full: &[B], win: &[B]) -> Option<Vec<Tl>> {
    if win.is_empty() {
        return Some(vec![]);
    }
    let mut idx = HashMap::new();
    for (i, c) in full.iter().enumerate() {
        idx.insert(c.t, i);
    }
    let (Some(&a), Some(&b)) = (idx.get(&win[0].t), idx.get(&win[win.len() - 1].t)) else { return Some(vec![]) };
    Some(auto_trendlines(full, Some(b))?.into_iter().map(|t| Tl { i1: t.i1 - a as i64, i2: t.i2 - a as i64, ..t }).collect())
}

struct Osc {
    rsi: HashMap<i64, f64>,
    di: HashMap<i64, f64>,
    bbu: HashMap<i64, f64>,
    bbl: HashMap<i64, f64>,
    bbm: HashMap<i64, f64>,
}

fn osc(cs: &[B]) -> Option<Osc> {
    let cl: Option<Vec<f64>> = cs.iter().map(|c| c.c).collect();
    let cl = cl?;
    let ts: Vec<i64> = cs.iter().map(|c| c.t).collect();
    let mut up = vec![None];
    let mut dn = vec![None];
    for i in 1..cl.len() {
        up.push(Some((cl[i] - cl[i - 1]).max(0.0)));
        dn.push(Some(-((cl[i] - cl[i - 1]).min(0.0))));
    }
    if cl.is_empty() {
        up.clear();
        dn.clear();
    }
    let (u, d) = (rma(&up, 14), rma(&dn, 14));
    let mut rsi = HashMap::new();
    for i in 0..cs.len() {
        let (Some(ui), Some(di)) = (u[i], d[i]) else { continue };
        rsi.insert(cs[i].t, if di == 0.0 { 100.0 } else if ui == 0.0 { 0.0 } else { 100.0 - 100.0 / (1.0 + ui / di) });
    }
    let sm = sma(&ts, &cl, 14);
    let mut dts = vec![];
    let mut dvs = vec![];
    for i in 0..cs.len() {
        if let Some(&m) = sm.get(&cs[i].t) {
            if m != 0.0 {
                dts.push(cs[i].t);
                dvs.push(100.0 * (cl[i] - m) / m);
            }
        }
    }
    let (bbu, bbl) = bbands(&dts, &dvs, 20, 2.0);
    let bbm = sma(&dts, &dvs, 20);
    let di: HashMap<i64, f64> = dts.iter().copied().zip(dvs.iter().copied()).collect();
    Some(Osc { rsi, di, bbu, bbl, bbm })
}

// ══ 그림 (services/rsplot.py 가 만들던 모양 목록) ══
fn dash_of(ls: &str) -> Value {
    match ls {
        "--" => json!("--"),
        "4,3" => json!([4.0, 3.0]),
        "4,4" => json!([4.0, 4.0]),
        "3,3" => json!([3.0, 3.0]),
        _ => Value::Null,
    }
}

struct Ax {
    px: (f64, f64, f64, f64),
    items: Vec<(f64, usize, Value)>,
    xlim: (f64, f64),
    ylim: (f64, f64),
    face: Option<String>,
    frame: String,
    off: bool,
    grid: Option<Value>,
    yside: &'static str,
    tick_color: String,
    tick_size: f64,
    xt: Option<Vec<f64>>,
    xl: Option<Vec<String>>,
    yt: Option<Vec<f64>>,
    title: Option<Value>,
    table: Option<Value>,
}

impl Ax {
    fn new(rect: [f64; 4], w: f64, h: f64) -> Ax {
        let [l, b, ww, hh] = rect;
        Ax { px: (l * w, (1.0 - b - hh) * h, ww * w, hh * h), items: vec![], xlim: (0.0, 1.0), ylim: (0.0, 1.0), face: None, frame: "#000000".into(), off: false,
             grid: None, yside: "left", tick_color: "#000000".into(), tick_size: 10.0, xt: None, xl: None, yt: None, title: None, table: None }
    }
    fn add(&mut self, z: f64, d: Value) {
        let n = self.items.len();
        self.items.push((z, n, d));
    }
    /// Rectangle 채움 (테두리 없음)
    fn rect_fill(&mut self, x: f64, y: f64, w: f64, h: f64, col: &str, alpha: f64, z: f64) {
        self.add(z, json!({"type": "rect", "x0": x, "x1": x + w, "lo": y.min(y + h), "hi": y.max(y + h), "color": col, "alpha": alpha}));
    }
    fn rect_edge(&mut self, x: f64, y: f64, w: f64, h: f64, col: &str, alpha: f64, lw: f64, ls: &str, z: f64) {
        self.add(z, json!({"type": "rect", "x0": x, "x1": x + w, "lo": y.min(y + h), "hi": y.max(y + h),
                           "edge": col, "edge_alpha": alpha, "edge_width": lw, "edge_dash": dash_of(ls)}));
    }
    #[allow(clippy::too_many_arguments)]
    fn plot(&mut self, pts: Vec<[f64; 2]>, col: &str, lw: f64, ls: &str, alpha: f64, z: f64, cap: &str) {
        self.add(z, json!({"type": "line", "pts": pts, "color": col, "alpha": alpha, "width": lw, "dash": dash_of(ls), "cap": cap}));
    }
    fn vline(&mut self, x: f64, lo: f64, hi: f64, col: &str, lw: f64) {
        self.add(2.0, json!({"type": "line", "pts": [[x, lo], [x, hi]], "color": col, "alpha": 1.0, "width": lw, "cap": "butt"}));
    }
    fn hline(&mut self, y: f64, col: &str, lw: f64, ls: &str, alpha: f64) {
        self.add(2.0, json!({"type": "hline", "y": y, "color": col, "alpha": alpha, "width": lw, "dash": dash_of(ls)}));
    }
    fn hspan(&mut self, lo: f64, hi: f64, col: &str, alpha: f64) {
        self.add(1.0, json!({"type": "hspan", "lo": lo, "hi": hi, "color": col, "alpha": alpha}));
    }
    fn fill(&mut self, xs: Vec<f64>, hi: Vec<f64>, lo: f64, col: &str, alpha: f64) {
        let lo_v = vec![lo; xs.len()];
        self.add(1.0, json!({"type": "fill", "xs": xs, "lo": lo_v, "hi": hi, "color": col, "alpha": alpha}));
    }
    fn marker(&mut self, x: f64, y: f64, shape: &str, s: f64, col: &str, edge: Option<(&str, f64)>, z: f64) {
        let mut d = json!({"type": "marker", "x": x, "y": y, "shape": shape, "r": s.sqrt() / 2.0 * DPI / 72.0, "color": col, "alpha": 1.0});
        if let Some((e, w)) = edge {
            d["edge"] = json!(e);
            d["edge_width"] = json!(w);
        }
        self.add(z, d);
    }
    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, typ: &str, x: f64, y: f64, s: &str, col: &str, size: f64, ha: &str, va: &str, z: f64, clip: bool, bbox: Option<(&str, f64, f64)>) {
        let mut d = json!({"type": typ, "x": x, "y": y, "s": s, "color": col, "alpha": 1.0, "size": size, "ha": ha, "va": va, "bold": false, "clip": clip});
        if let Some((fc, fa, pad)) = bbox {
            d["bg"] = json!(fc);
            d["bg_alpha"] = json!(fa);
            d["pad"] = json!(pad);
            d["pad_em"] = json!(true);
        }
        self.add(z, d);
    }
    fn yticks(&self) -> (Vec<f64>, Vec<String>) {
        let vals: Vec<f64> = match &self.yt {
            Some(v) => v.clone(),
            None => {
                let space = crate::zn::floordiv_pub(self.px.3 * 72.0 / DPI, self.tick_size * 2.0) as i64;
                max_n_ticks(1.max(space.min(9)), self.ylim.0, self.ylim.1)
            }
        };
        let (y0, y1) = self.ylim;
        let vals: Vec<f64> = vals.into_iter().filter(|v| y0 - 1e-9 <= *v && *v <= y1 + 1e-9).collect();
        let mut dec = 0i32;
        if vals.len() >= 2 {
            let step = vals.windows(2).map(|w| (w[1] - w[0]).abs()).fold(f64::INFINITY, f64::min);
            while dec < 6 {
                let p = step * 10f64.powi(dec);
                if (p - py_round0(p)).abs() > 1e-6 {
                    dec += 1;
                } else {
                    break;
                }
            }
        }
        let labels = vals.iter().map(|v| if dec > 0 { format!("{:.*}", dec as usize, v) } else { format!("{}", py_round0(*v) as i64) }).collect();
        (vals, labels)
    }
    fn spec(&self) -> Option<Value> {
        let mut items = self.items.clone();
        items.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.cmp(&b.1)));
        let mut d = json!({"rect": [self.px.0, self.px.1, self.px.2, self.px.3], "off": self.off, "xlim": [self.xlim.0, self.xlim.1],
                           "ylim": [self.ylim.0, self.ylim.1], "items": items.into_iter().map(|x| x.2).collect::<Vec<_>>()});
        if !self.off {
            let (yv, yl) = self.yticks();
            d["face"] = json!(self.face);
            d["frame"] = json!(self.frame);
            d["grid"] = self.grid.clone().unwrap_or(json!({}));
            d["yticks"] = json!({"at": yv, "labels": yl, "side": self.yside, "size": self.tick_size, "color": self.tick_color});
            d["xticks"] = json!({"at": self.xt.clone()?, "labels": self.xl.clone().unwrap_or_default(), "size": self.tick_size, "color": self.tick_color});
        }
        if let Some(t) = &self.title {
            d["title"] = t.clone();
        }
        Some(d)
    }
}

/// Python round(x) (짝수 쪽)
fn py_round0(x: f64) -> f64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 { 2.0 * (x / 2.0).round() } else { r }
}

/// Python divmod (실수)
fn pydivmod(x: f64, y: f64) -> (f64, f64) {
    let mut m = x % y;
    let mut div = (x - m) / y;
    if m != 0.0 {
        if (y < 0.0) != (m < 0.0) {
            m += y;
            div -= 1.0;
        }
    } else {
        m = 0.0f64.copysign(y);
    }
    let fd = if div != 0.0 {
        let mut f = div.floor();
        if div - f > 0.5 {
            f += 1.0;
        }
        f
    } else {
        0.0f64.copysign(x / y)
    };
    (fd, m)
}

/// matplotlib MaxNLocator(nbins, steps=[1, 2, 2.5, 5, 10]).tick_values(vmin, vmax)
fn max_n_ticks(nbins: i64, vmin0: f64, vmax0: f64) -> Vec<f64> {
    let (mut vmin, mut vmax) = (vmin0, vmax0);
    // nonsingular(expander=1e-13, tiny=1e-14)
    if !vmin.is_finite() || !vmax.is_finite() {
        vmin = -1e-13;
        vmax = 1e-13;
    } else {
        if vmax < vmin {
            std::mem::swap(&mut vmin, &mut vmax);
        }
        let mx = vmin.abs().max(vmax.abs());
        if mx < (1e6 / 1e-14) * f64::MIN_POSITIVE {
            vmin = -1e-13;
            vmax = 1e-13;
        } else if vmax - vmin <= mx * 1e-14 {
            if vmax == 0.0 && vmin == 0.0 {
                vmin = -1e-13;
                vmax = 1e-13;
            } else {
                vmin -= 1e-13 * vmin.abs();
                vmax += 1e-13 * vmax.abs();
            }
        }
    }
    let nb = nbins as f64;
    // scale_range
    let dv = (vmax - vmin).abs();
    let meanv = (vmax + vmin) / 2.0;
    let offset = if meanv.abs() / dv < 100.0 { 0.0 } else { 10f64.powf(crate::zn::floordiv_pub(meanv.abs().log10(), 1.0)).copysign(meanv) };
    let scale = 10f64.powf(crate::zn::floordiv_pub((dv / nb).log10(), 1.0));
    let (v0, v1) = (vmin - offset, vmax - offset);
    let base = [0.1 * 1.0, 0.1 * 2.0, 0.1 * 2.5, 0.1 * 5.0, 1.0, 2.0, 2.5, 5.0, 10.0, 10.0 * 2.0];
    let steps: Vec<f64> = base.iter().map(|s| s * scale).collect();
    let raw = (v1 - v0) / nb;
    let istep = steps.iter().position(|s| *s >= raw).unwrap_or(steps.len() - 1);
    let mut ticks = vec![];
    for k in (0..=istep).rev() {
        let step = steps[k];
        let best = crate::zn::floordiv_pub(v0, step) * step;
        let off_abs = offset.abs();
        let tol = if off_abs > 0.0 { 1e-10f64.max(10f64.powf((off_abs / step).log10() - 12.0)).min(0.4999) } else { 1e-10 };
        let close = |ms: f64, e: f64| (ms - e).abs() < tol;
        let le = |x: f64| { let (d, m) = pydivmod(x, step); if close(m / step, 1.0) { d + 1.0 } else { d } };
        let ge = |x: f64| { let (d, m) = pydivmod(x, step); if close(m / step, 0.0) { d } else { d + 1.0 } };
        let low = le(v0 - best);
        let high = ge(v1 - best);
        let cnt = (high + 1.0 - low).ceil().max(0.0) as i64;
        ticks = (0..cnt).map(|i| (low + i as f64) * step + best).collect::<Vec<f64>>();
        let nt = ticks.iter().filter(|t| **t <= v1 && **t >= v0).count();
        if nt >= 2 {
            break;
        }
    }
    ticks.into_iter().map(|t| t + offset).collect()
}

fn fmtp(p: f64, g: &str) -> String {
    if g == "gold" || g == "oil" { crate::live::fc(p, 2, false) } else { crate::live::fc(p, 1, false) }
}

#[allow(clippy::too_many_arguments)]
fn near_ext(lo: f64, hi: f64, z: Option<&ZR>, levels: &[(String, f64)], oboxes: &[(String, f64, f64, f64)], t_from: f64, ext: f64) -> (f64, f64) {
    let mut spans: Vec<(f64, f64)> = vec![];
    if let Some(z) = z {
        for q in &z.am {
            spans.push((q.lo, q.hi));
        }
        for b in &z.boxes {
            spans.push((b.lo, b.hi));
        }
    }
    for (_, ot, h, l) in oboxes {
        if *ot >= t_from {
            spans.push((*l, *h));
        }
    }
    for (_, p) in levels {
        spans.push((*p, *p));
    }
    let (mut lo, mut hi) = (lo, hi);
    let up: Vec<&(f64, f64)> = spans.iter().filter(|s| s.0 > hi && s.0 - hi <= ext).collect();
    let dn: Vec<&(f64, f64)> = spans.iter().filter(|s| s.1 < lo && lo - s.1 <= ext).collect();
    if !up.is_empty() {
        let mut m = up[0];
        for s in &up[1..] {
            if s.0 < m.0 {
                m = s;
            }
        }
        hi = m.1.min(hi + ext);
    }
    if !dn.is_empty() {
        let mut m = dn[0];
        for s in &dn[1..] {
            if s.1 > m.1 {
                m = s;
            }
        }
        lo = m.0.max(lo - ext);
    }
    (lo, hi)
}

#[allow(clippy::too_many_arguments)]
fn panel(ax: &mut Ax, cs: &[B], tf_sec: i64, z: Option<&ZR>, levels: &[(String, f64)], oboxes: &[(String, f64, f64, f64)], rs: &[Row], group: &str, title: &str,
         show_labels: bool, ob_from: f64, ind: &Ind, tl: &[Tl], near: bool) -> Option<()> {
    let n = cs.len();
    if n == 0 {
        // Python 은 여기서 matplotlib 으로 다시 그렸음 - 같은 '봉 없음' 칸을 Rust 로
        ax.text("atext", 0.5, 0.5, "봉 없음", FG, 10.0, "center", "baseline", 3.0, false, None);
        ax.face = Some(BG.into());
        ax.frame = GRID.into();
        ax.tick_color = FG.into();
        ax.xt = Some(vec![]);
        ax.xl = Some(vec![]);
        ax.yt = Some(vec![]);
        ax.title = Some(json!({"text": title, "color": FG, "size": 14, "bold": false}));
        return Some(());
    }
    let nf = n as f64;
    let ts: Vec<i64> = cs.iter().map(|c| c.t).collect();
    let xi = |t: f64| -> f64 {
        let i = ts.partition_point(|x| (*x as f64) <= t) as i64 - 1;
        if i < 0 {
            return -0.5;
        }
        i as f64 + 1.0f64.min((t - ts[i as usize] as f64) / tf_sec as f64) - 0.5
    };
    let mut lo = cs.iter().map(|c| c.l).fold(f64::INFINITY, f64::min);
    let mut hi = cs.iter().map(|c| c.h).fold(f64::NEG_INFINITY, f64::max);
    for r in rs {
        lo = lo.min(r.po).min(r.pc);
        hi = hi.max(r.po).max(r.pc);
    }
    let m120: Vec<f64> = cs.iter().filter_map(|c| ind.ma120.get(&c.t).copied()).collect();
    let base = hi - lo;
    if !m120.is_empty() {
        let ext = base * if near { 0.2 } else { 0.5 };
        let mn = m120.iter().copied().fold(f64::INFINITY, f64::min);
        let mx = m120.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let (l2, h2) = (lo.min(mn).max(lo - ext), hi.max(mx).min(hi + ext));
        lo = l2;
        hi = h2;
    }
    if near {
        let (l2, h2) = near_ext(lo, hi, z, levels, oboxes, ob_from, base * 0.3);
        lo = l2;
        hi = h2;
    }
    let pad = { let p = (hi - lo) * 0.06; if p != 0.0 { p } else { 1.0 } };
    let (y0, y1) = (lo - pad, hi + pad);
    let mut used: Vec<f64> = vec![];
    let gap = (y1 - y0) * 0.035;
    let bb = Some((BG, 0.75, 0.15));
    let tag = |ax: &mut Ax, used: &mut Vec<f64>, y: f64, text: &str, col: &str| {
        let y = (y.max(y0 + gap * 0.5)).min(y1 - gap * 0.5);
        if used.iter().any(|u| (y - u).abs() < gap) {
            return;
        }
        used.push(y);
        ax.text("text", nf - 1.2, y, text, col, 11.0, "right", "center", 7.0, true, bb);
    };
    let boxf = |ax: &mut Ax, a: f64, b: f64, lo_: f64, hi_: f64, col: &str, alpha: f64, dash: bool, news: bool| {
        ax.rect_fill(a, lo_, b - a, hi_ - lo_, col, if news { alpha / 3.0 } else { alpha }, 1.0);
        ax.rect_edge(a, lo_, b - a, hi_ - lo_, col, 0.9, 1.0, if dash || news { "4,3" } else { "-" }, 1.0);
        let m = (lo_ + hi_) / 2.0;
        ax.plot(vec![[a, m], [b, m]], col, 0.9, "-", 0.4, 1.0, "square");
    };
    for (nm, ot, h, l) in oboxes {
        let (ot, h, l) = (*ot, *h, *l);
        if ot < ob_from || ot > (ts[n - 1] + tf_sec) as f64 || ot + 86400.0 < ts[0] as f64 || h < y0 || l > y1 {
            continue;
        }
        let (a, b) = ((-0.5f64).max(xi(ot)), (nf - 0.5).min(xi(ot + 86400.0)));
        let co = match nm.as_str() { "아시아" => "#FFD54F", "유로" => "#29B6F6", "미장" => "#CE93D8", _ => C_OB };
        boxf(ax, a, b, l, h, co, 0.10, true, false);
        ax.text("text", a + 0.3, h.min(y1), &format!("{nm} 시가박스"), co, 11.0, "left", "top", 7.0, true, bb);
    }
    if let Some(z) = z {
        for (k, zs) in [("AM", &z.am), ("BOB", &z.bob)] {
            for q in zs.iter() {
                if q.hi < y0 || q.lo > y1 {
                    continue;
                }
                let a = (-0.5f64).max(xi(q.t as f64));
                let (col, nm) = if k == "AM" { if q.side == 1 { (C_AM_R, "AM 저항") } else { (C_AM_S, "AM 지지") } } else if q.side == 1 { (C_BOB_U, "BOB ▲") } else { (C_BOB_D, "BOB ▼") };
                boxf(ax, a, nf - 0.5, q.lo, q.hi, col, 0.20, false, q.news);
                tag(ax, &mut used, (q.hi + q.lo) / 2.0, &format!("{nm}{} {}", if q.news { " 뉴스" } else { "" }, kst(q.t as f64, "%m/%d %H시")), col);
            }
        }
        for b in &z.boxes {
            if b.hi < y0 || b.lo > y1 {
                continue;
            }
            let a = (-0.5f64).max(xi(b.t0 as f64));
            let col = if b.range { C_RANGE } else { C_BOX };
            boxf(ax, a, nf - 0.5, b.lo, b.hi, col, if b.range { 0.05 } else { 0.20 }, b.range, false);
            if b.range {
                tag(ax, &mut used, b.hi, "횡보 위끝", col);
                tag(ax, &mut used, b.lo, "횡보 아래끝", col);
            } else {
                tag(ax, &mut used, (b.hi + b.lo) / 2.0, "매물대", col);
            }
        }
    }
    for (i, c) in cs.iter().enumerate() {
        let o = match c.o { Some(o) => o, None => if i > 0 { cs[i - 1].c? } else { c.c? } };
        let cl = c.c.unwrap_or(o);
        let col = if cl >= o { C_BULL } else { C_BEAR };
        ax.vline(i as f64, c.l, c.h, col, 0.8);
        let (x, y, w, h) = (i as f64 - 0.35, o.min(cl), 0.7, (cl - o).abs().max((y1 - y0) * 0.0015));
        ax.add(1.0, json!({"type": "rect", "x0": x, "x1": x + w, "lo": y.min(y + h), "hi": y.max(y + h), "color": col, "alpha": 1.0,
                           "edge": col, "edge_alpha": 1.0, "edge_width": 0.4, "edge_dash": Value::Null}));
    }
    for (m, col, lw) in [(&ind.bb20u, C_BB20, 0.9), (&ind.bb20l, C_BB20, 0.9), (&ind.bb4u, C_BB4, 0.9), (&ind.bb4l, C_BB4, 0.9), (&ind.ma120, C_MA120, 1.6), (&ind.ma20, C_MA, 1.6)] {
        let pts: Vec<[f64; 2]> = cs.iter().enumerate().filter_map(|(i, c)| m.get(&c.t).map(|v| [i as f64, *v])).collect();
        if !pts.is_empty() {
            ax.plot(pts, col, lw, "-", 1.0, 2.0, "square");
        }
    }
    for (nm, p) in levels {
        if y0 <= *p && *p <= y1 {
            ax.hline(*p, C_LV, 0.9, "3,3", 1.0);
            if show_labels {
                ax.text("text", nf - 0.5, *p, &format!(" {nm} {}", fmtp(*p, group)), C_LV, 12.0, "left", "center", 3.0, false, None);
            }
        }
    }
    for (k, r) in rs.iter().enumerate() {
        let (xa, xb) = (xi(r.open), xi(r.close));
        if xb < -0.5 || xa > nf - 0.5 {
            continue;
        }
        let win = r.pnl >= 0.0;
        ax.plot(vec![[xa, r.po], [xb, r.pc]], if win { UP } else { DN }, 1.2, "--", 0.9, 2.0, "square");
        ax.marker(xa, r.po, if r.side == "BUY" { "^" } else { "v" }, if r.n == 1 { 170.0 } else { 240.0 }, if r.side == "BUY" { "#4CAF50" } else { "#FF5252" },
                  Some(("#FFFFFF", 0.6)), 5.0);
        ax.marker(xb, r.pc, "o", 55.0, "#FFFFFF", None, 5.0);
        if !show_labels {
            ax.text("text", xa, r.po, &format!(" #{}", k + 1), "#FFFFFF", 12.0, "left", if r.side == "BUY" { "bottom" } else { "top" }, 6.0, false, None);
        }
    }
    for t in tl {
        let k = (t.p2 - t.p1) / (t.i2 - t.i1) as f64;
        let xe = nf - 0.5;
        ax.plot(vec![[t.i1 as f64, t.p1], [xe, t.p1 + k * (xe - t.i1 as f64)]], if t.side == 1 { TL_RES } else { TL_SUP }, 2.0, "-", 0.95, 4.0, "round");
    }
    ax.xlim = (-0.5, nf - 0.5);
    ax.ylim = (y0, y1);
    ax.face = Some(BG.into());
    ax.grid = Some(json!({"color": GRID_IN, "width": 0.6, "axis": "both"}));
    ax.tick_color = FG.into();
    ax.tick_size = 11.0;
    ax.frame = GRID.into();
    ax.yside = "left";
    let step = 1.max(n / if tf_sec < 3600 { 8 } else { 5 });
    let ticks: Vec<usize> = (0..n).step_by(step).collect();
    let fmt = if tf_sec < 3600 { "%H:%M" } else { "%m/%d %H시" };
    ax.xt = Some(ticks.iter().map(|i| *i as f64).collect());
    ax.xl = Some(ticks.iter().map(|i| kst(ts[*i] as f64, fmt)).collect());
    ax.title = Some(json!({"text": title, "color": FG, "size": 14, "bold": false}));
    Some(())
}

fn osc_panel(ax: &mut Ax, cs: &[B], o: &Osc, kind: &str, last: bool) {
    let n = cs.len();
    let nf = n as f64;
    ax.face = Some(BG.into());
    ax.frame = GRID.into();
    ax.tick_color = FG.into();
    ax.tick_size = 10.0;
    ax.grid = Some(json!({"color": GRID_IN, "width": 0.5, "axis": "x"}));
    ax.yside = "right";
    ax.xlim = (-0.5, nf - 0.5);
    let src = if kind == "rsi" { &o.rsi } else { &o.di };
    let v: Vec<Option<f64>> = cs.iter().map(|c| src.get(&c.t).copied()).collect();
    let xs: Vec<usize> = (0..n).filter(|i| v[*i].is_some()).collect();
    let xsf: Vec<f64> = xs.iter().map(|i| *i as f64).collect();
    let nm;
    let (y0, y1);
    if kind == "rsi" {
        let (ob, os_) = (70.0, 30.0);
        let ys: Vec<f64> = if xs.is_empty() { vec![50.0] } else { xs.iter().map(|i| v[*i].unwrap()).collect() };
        let mn = ys.iter().copied().fold(f64::INFINITY, f64::min);
        let mx = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        y0 = 25.0f64.min(mn - 3.0);
        y1 = 75.0f64.max(mx + 3.0);
        ax.hspan(os_, ob, OSC_BAND, 0.10);
        if !xs.is_empty() {
            ax.fill(xsf.clone(), xs.iter().map(|i| v[*i].unwrap().max(ob)).collect(), ob, OSC_MINUS, 0.45);
            ax.fill(xsf.clone(), xs.iter().map(|i| v[*i].unwrap().min(os_)).collect(), os_, OSC_PLUS, 0.45);
        }
        for (lv, al) in [(ob, 1.0), (50.0, 0.5), (os_, 1.0)] {
            ax.hline(lv, OSC_GRAY, 0.8, "4,4", al);
        }
        if !xs.is_empty() {
            ax.plot(xs.iter().map(|i| [*i as f64, v[*i].unwrap()]).collect(), OSC_RSI, 1.3, "-", 1.0, 2.0, "square");
        }
        ax.yt = Some(vec![30.0, 50.0, 70.0]);
        nm = "RSI 14";
    } else {
        let ys: Vec<f64> = if xs.is_empty() { vec![0.0] } else { xs.iter().map(|i| v[*i].unwrap()).collect() };
        let bu: Vec<Option<f64>> = cs.iter().map(|c| o.bbu.get(&c.t).copied()).collect();
        let bl: Vec<Option<f64>> = cs.iter().map(|c| o.bbl.get(&c.t).copied()).collect();
        let bm: Vec<Option<f64>> = cs.iter().map(|c| o.bbm.get(&c.t).copied()).collect();
        let mut allv = ys.clone();
        allv.extend(bu.iter().chain(bl.iter()).flatten());
        let mn = allv.iter().copied().fold(f64::INFINITY, f64::min);
        let mx = allv.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        y0 = (-1.3f64).min(mn * 1.08);
        y1 = 1.3f64.max(mx * 1.08);
        ax.hspan(-1.0, 1.0, OSC_BAND, 0.10);
        if !xs.is_empty() {
            ax.fill(xsf.clone(), xs.iter().map(|i| v[*i].unwrap().max(1.0)).collect(), 1.0, OSC_MINUS, 0.45);
            ax.fill(xsf.clone(), xs.iter().map(|i| v[*i].unwrap().min(-1.0)).collect(), -1.0, OSC_PLUS, 0.45);
        }
        for (lv, ls, al) in [(1.0, "-", 1.0), (0.5, "4,4", 1.0), (0.0, "4,4", 0.5), (-0.5, "4,4", 1.0), (-1.0, "-", 1.0)] {
            ax.hline(lv, OSC_GRAY, 0.8, ls, al);
        }
        for (arr, al) in [(&bu, 0.9), (&bl, 0.9), (&bm, 0.25)] {
            let pts: Vec<[f64; 2]> = (0..n).filter_map(|i| arr[i].map(|y| [i as f64, y])).collect();
            if !pts.is_empty() {
                ax.plot(pts, "#FFFFFF", 0.8, "-", al, 2.0, "square");
            }
        }
        for w in xs.windows(2) {
            let (a, b) = (w[0], w[1]);
            if b != a + 1 {
                continue;
            }
            let (va, vb) = (v[a].unwrap(), v[b].unwrap());
            ax.plot(vec![[a as f64, va], [b as f64, vb]], if vb >= 0.0 { OSC_PLUS } else { OSC_MINUS }, 1.8, "-", 1.0, 2.0, "round");
        }
        ax.yt = Some(vec![-1.0, 0.0, 1.0]);
        nm = "DI 14";
    }
    ax.ylim = (y0, y1);
    if let Some(&li) = xs.last() {
        let lv = v[li].unwrap();
        let col = if kind == "rsi" { OSC_RSI } else if lv >= 0.0 { OSC_PLUS } else { OSC_MINUS };
        let mut d = json!({"type": "ytext", "x": 1.0, "y": lv, "s": format!(" {:.2} ", lv), "color": "#FFFFFF", "alpha": 1.0, "size": 10.0, "ha": "left", "va": "center",
                           "bold": false, "clip": false});
        d["bg"] = json!(col);
        d["bg_alpha"] = json!(1.0);
        d["pad"] = json!(0.2);
        d["pad_em"] = json!(true);
        ax.add(3.0, d);
    }
    ax.text("atext", 0.005, 0.95, nm, "#8A8F9C", 11.0, "left", "top", 3.0, false, None);
    let step = 1.max(n / 5);
    let ticks: Vec<usize> = (0..n).step_by(step).collect();
    ax.xt = Some(ticks.iter().map(|i| *i as f64).collect());
    ax.xl = Some(if last { ticks.iter().map(|i| kst(cs[*i].t as f64, "%m/%d %H시")).collect() } else { vec![] });
}

fn layout() -> (f64, HashMap<&'static str, [f64; 4]>) {
    let y2 = FIG_TOP + CH_H + 0.75;
    let y3 = y2 + ROW2_H + 0.25;
    let fig_h = y3 + RULES_H + 0.25;
    let xr = AX_L + COL_W + COL_GAP;
    let spec = [("a5", (AX_L, FIG_TOP, COL_W, CH_H)), ("a1", (xr, FIG_TOP, COL_W, CH_H)), ("rsi", (xr, y2, COL_W, OSC_H)),
                ("di", (xr, y2 + OSC_H + OSC_GAP, COL_W, OSC_H)), ("tb", (AX_L, y2, COL_W, ROW2_H)), ("rl", (AX_L, y3, 2.0 * COL_W + COL_GAP, RULES_H))];
    let mut m = HashMap::new();
    for (k, (x, y, w, h)) in spec {
        m.insert(k, [x / FIG_W, 1.0 - (y + h) / fig_h, w / FIG_W, h / fig_h]);
    }
    (fig_h, m)
}

/// KST 날짜 (거래일 = 07:00 시작) 시작 시각
fn day_start(t: f64) -> f64 {
    let k = t.floor() as i64 + 9 * 3600 - 7 * 3600;
    let day = k.div_euclid(86400);
    (day * 86400 + 7 * 3600 - 9 * 3600) as f64
}

#[allow(clippy::too_many_arguments)]
fn render(group: &str, sess: &[Tr], rs: &[Row], c5: &[B], c1h: &[B], z: Option<&ZR>, levels: &[(String, f64)], oboxes: &[(String, f64, f64, f64)], rv: &Review,
          acc_label: &str, m1: &[B], money: bool) -> Option<Value> {
    let t0 = sess.iter().map(|t| t.open).fold(f64::INFINITY, f64::min);
    let t1 = sess.iter().map(|t| t.close).fold(f64::NEG_INFINITY, f64::max);
    let w5a: Vec<B> = c5.iter().filter(|c| t0 - 3.0 * 3600.0 <= c.t as f64 && c.t as f64 <= t1 + 5400.0).copied().collect();
    let w5 = w5a[w5a.len().saturating_sub(420)..].to_vec();
    let i0 = c1h.iter().position(|c| (c.t + 3600) as f64 > t0).unwrap_or(c1h.len()) as i64;
    let ds = day_start(t0);
    let i_ds = c1h.iter().position(|c| c.t as f64 >= ds).map(|x| x as i64).unwrap_or(i0);
    let mut a1_ = 0i64.max(i0 - H1_MAX).max((i_ds - 2).min(i0 - H1_MIN));
    let n_end = c1h.iter().filter(|c| c.t as f64 <= t1 + 8.0 * 3600.0).count() as i64;
    a1_ = 0i64.max(i0 - H1_MAX).max(a1_.min(n_end - H1_BARS));
    let w1: Vec<B> = if a1_ < n_end { c1h[a1_ as usize..n_end as usize].to_vec() } else { vec![] };
    let atr = z.and_then(|z| z.atr).filter(|a| *a != 0.0).unwrap_or(0.0);
    let lv = merge_levels(levels, if atr != 0.0 { 0.3 * atr } else { 0.0 });
    let (fig_h, r) = layout();
    let (w, h) = (py_round0(FIG_W * DPI), py_round0(fig_h * DPI));
    let mut a5 = Ax::new(r["a5"], w, h);
    let mut a1 = Ax::new(r["a1"], w, h);
    let mut ar1 = Ax::new(r["rsi"], w, h);
    let mut ad1 = Ax::new(r["di"], w, h);
    let lab = label_of(group);
    if panel(&mut a5, &w5, 300, z, &lv, oboxes, rs, group, &format!("{lab} · 5분"), false, 0.0, &indicators(c5)?, &tl_window(c5, &w5)?, false).is_none() { eprintln!("[rs journal] 5분 칸 못 그림 ({} 봉)", w5.len()); return None; }
    if panel(&mut a1, &w1, 3600, z, &lv, oboxes, rs, group, &format!("{lab} · 1시간"), true, t0 - 86400.0, &indicators(c1h)?, &tl_window(c1h, &w1)?, true).is_none() { eprintln!("[rs journal] 1시간 칸 못 그림 ({} 봉)", w1.len()); return None; }
    a1.xl = Some(vec![]);
    let o1 = osc(c1h)?;
    osc_panel(&mut ar1, &w1, &o1, "rsi", false);
    osc_panel(&mut ad1, &w1, &o1, "di", true);
    let pnl = rv.pnl;
    let wd = ["월", "화", "수", "목", "금", "토", "일"][kst_wd(t0) as usize];
    let title = format!("{acc_label} · {lab} · {}({wd}) {} ~ {} · {}건 · {}", kst(t0, "%m/%d"), kst(t0, "%H:%M"), kst(t1, "%H:%M"), sess.len(), pnl_txt(pnl, rv.bal, money));
    let sup = json!({"x": 0.02 * w, "y": (1.0 - (1.0 - 0.13 / fig_h)) * h, "s": title, "color": if pnl >= 0.0 { UP } else { DN }, "alpha": 1.0, "size": 16,
                     "ha": "left", "va": "top"});
    // 표
    let mut at = Ax::new(r["tb"], w, h);
    at.off = true;
    let r1 = r_of(1.0, rv.bal);
    let hdr: Vec<String> = ["#", "진입 → 청산", "방향 · 랏", if money { "손익 $" } else if r1.is_some() { "R" } else { "결과" }, "pt", "최대 이익", "최대 손실", "1% 대비"]
        .iter().map(|s| s.to_string()).collect();
    let rcell = |v: f64| -> String {
        if money {
            crate::live::fc(v, 2, true)
        } else if let Some(r1) = r1 {
            format!("{:+.2}", v * r1)
        } else if v > 0.0 { "이익".into() } else if v < 0.0 { "손실".into() } else { "본전".into() }
    };
    let mut show: Vec<Option<usize>> = (0..rs.len()).map(Some).collect();
    if show.len() > MAX_ROWS {
        let mut s2: Vec<Option<usize>> = show[..MAX_ROWS / 2].to_vec();
        s2.push(None);
        s2.extend(show[show.len() - (MAX_ROWS / 2 - 1)..].iter().cloned());
        show = s2;
    }
    let ex_src = if m1.is_empty() { c5 } else { m1 };
    let mut cells: Vec<Vec<String>> = vec![];
    let mut colors: Vec<Vec<&str>> = vec![];
    for it in show {
        let Some(k) = it else {
            cells.push(vec!["…".into(), format!("{}줄 생략", rs.len() - MAX_ROWS + 1), String::new(), String::new(), String::new(), String::new(), String::new(), String::new()]);
            colors.push(vec![FG; 8]);
            continue;
        };
        let r = &rs[k];
        let (fav, adv) = excursion(r, ex_src);
        let pt = (r.pc - r.po) * dir(&r.side);
        cells.push(vec![format!("#{}", k + 1), format!("{} → {}", kst(r.open, "%H:%M"), kst(r.close, "%H:%M")),
                        format!("{} {}{}", r.side, crate::pyfmt::g(r.vol), if r.n > 1 { format!(" ({}건)", r.n) } else { String::new() }), rcell(r.pnl),
                        format!("{:+.1}", pt), format!("+{:.1}", fav), format!("-{:.1}", adv), if r.x != 0.0 { format!("{:.1}배", r.x) } else { "-".into() }]);
        let c = if r.pnl >= 0.0 { UP } else { DN };
        colors.push(vec![FG, FG, if r.side == "BUY" { "#4CAF50" } else { "#FF5252" }, c, c, UP, DN, if r.over { DN } else { FG }]);
    }
    let widths = [0.05, 0.19, 0.16, 0.11, 0.1, 0.12, 0.12, 0.1];
    let mut trows = vec![hdr.iter().map(|s| json!({"s": s, "color": FG, "bg": "#1E222D"})).collect::<Vec<_>>()];
    for (i, row) in cells.iter().enumerate() {
        trows.push(row.iter().enumerate().map(|(j, s)| json!({"s": s, "color": colors[i][j], "bg": BG})).collect());
    }
    let (x, y, aw, ah) = at.px;
    let table = json!({"x": x + 0.02 * aw, "y": y + 0.02 * ah, "row_h": 10.0 / 72.0 * DPI * 1.2 * 1.4, "size": 12.0, "edge": GRID,
                       "col_w": widths.iter().map(|cw| cw * aw * 1.0).collect::<Vec<_>>(), "rows": trows});
    at.table = Some(table);
    // 규칙 점검
    let mut ar = Ax::new(r["rl"], w, h);
    ar.off = true;
    let txt = format!("규칙 점검\n{}", rv.lines.iter().map(|s| format!("· {s}")).collect::<Vec<_>>().join("\n"));
    let mut d = json!({"type": "text", "x": 0.0, "y": 1.0, "s": txt, "color": FG, "alpha": 1.0, "size": 13.0, "ha": "left", "va": "top", "bold": false, "clip": false});
    d["linespacing"] = json!(1.6);
    ar.add(3.0, d);
    let mut yy = 1.0 - (rv.lines.len() as f64 + 1.6) * 0.1;
    let wrap = w - (ar.px.0 + 0.0 * ar.px.2) - 4.0;
    if let Some(g) = &rv.good {
        let mut d = json!({"type": "text", "x": 0.0, "y": yy, "s": format!("잘한 것: {g}"), "color": UP, "alpha": 1.0, "size": 13.0, "ha": "left", "va": "top", "bold": false, "clip": false});
        d["wrap"] = json!(wrap);
        ar.add(3.0, d);
        yy -= 0.12;
    }
    if let Some(b) = &rv.bad {
        let mut d = json!({"type": "text", "x": 0.0, "y": yy, "s": format!("고칠 것: {b}"), "color": DN, "alpha": 1.0, "size": 13.0, "ha": "left", "va": "top", "bold": false, "clip": false});
        d["wrap"] = json!(wrap);
        ar.add(3.0, d);
    }
    let axes = [&a5, &a1, &ar1, &ad1, &at, &ar];
    let mut specs = vec![];
    for a in axes {
        specs.push(a.spec()?);
    }
    Some(json!({"fig": true, "w": w as i64, "h": h as i64, "dpi": DPI, "bg": BG, "axes": specs, "texts": [sup], "tables": [at.table.clone()]}))
}

// ══ 데이터 ══
fn to_b(bs: &[Bar]) -> Vec<B> {
    bs.iter().map(|b| B { t: b.t, o: b.o, h: b.h, l: b.l, c: b.c }).collect()
}

/// journal._lead - t_need 앞에 봉이 n 개 이상 있게 (모자라면 더 앞부터 다시)
async fn lead(http: &reqwest::Client, aid: i64, group: &str, tf: &str, end: f64, t_need: f64, sec: f64, back0: Option<f64>) -> Result<Vec<Bar>, String> {
    let n = 125;
    let mut back = back0.unwrap_or(n as f64 * sec * 1.3);
    let mut cs = vec![];
    for _ in 0..4 {
        cs = crate::zn::candles(http, aid, group, tf, t_need - back, end).await.map_err(|e| format!("MT5 봉을 받지 못했습니다: {e}"))?;
        if cs.iter().filter(|c| (c.t as f64) < t_need).count() >= n || back > 40.0 * 86400.0 {
            break;
        }
        back += if sec < 3600.0 { 3.0 * 86400.0 } else { 7.0 * 86400.0 };
    }
    Ok(cs)
}

/// journal._m1 - 1분봉 (+ analysis.db 에 마감한 봉 저장)
async fn m1(data: &Path, http: &reqwest::Client, st: &Value, aid: i64, group: &str, t0: f64, t1: f64, wall: f64) -> Option<Vec<B>> {
    let url = format!("http://127.0.0.1:{}/rates", crate::WORKER_PORT_BASE + aid);
    let r = http.get(url).query(&[("symbol", group), ("timeframe", "M1"), ("from_ts", &crate::sess::iso_utc(t0)), ("to_ts", &crate::sess::iso_utc(t1))])
        .timeout(std::time::Duration::from_secs(30)).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let rows: Value = r.json().await.ok()?;
    let fl = |v: &Value| match v { Value::Number(n) => n.as_f64(), Value::String(s) => s.trim().parse().ok(), _ => None };
    let mut out = vec![];
    for x in rows.as_array()? {
        out.push(B { t: fl(&x["time"])?.trunc() as i64, h: fl(&x["high"])?, l: fl(&x["low"])?, c: Some(fl(&x["close"])?), o: Some(fl(&x["open"])?) });
    }
    let name = crate::syms::display_name(st, group);
    let keep: Vec<&B> = out.iter().filter(|c| (c.t + 60) as f64 <= wall).collect();
    if !keep.is_empty() {
        if let Ok(mut c) = rusqlite::Connection::open(data.join("analysis.db")) {
            let _ = c.busy_timeout(std::time::Duration::from_secs(5));
            let _ = c.execute("CREATE TABLE IF NOT EXISTS bars (symbol TEXT, t INTEGER, h REAL, l REAL, c REAL, PRIMARY KEY (symbol, t))", []);
            if let Ok(tx) = c.transaction() {
                for b in &keep {
                    let _ = tx.execute("INSERT OR REPLACE INTO bars VALUES (?,?,?,?,?)", rusqlite::params![name, b.t, b.h, b.l, b.c]);
                }
                let _ = tx.commit();
            }
        }
    }
    Some(out)
}

fn acc_names(data: &Path, aid: i64) -> (String, String) {
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return (aid.to_string(), "계좌".into()) };
    let r = c.query_row("SELECT account_number, label FROM accounts WHERE id = ?", [aid], |r| {
        let n: rusqlite::types::Value = r.get(0)?;
        let n = match n { rusqlite::types::Value::Integer(i) => i.to_string(), rusqlite::types::Value::Text(t) => t, rusqlite::types::Value::Real(f) => crate::backup::py_float(f), _ => "None".into() };
        Ok((n, r.get::<_, Option<String>>(1)?))
    });
    match r {
        Ok((n, Some(l))) if !l.is_empty() => (format!("{l} · {n}"), l),
        Ok((n, _)) => (n, "계좌".into()),
        Err(_) => (aid.to_string(), "계좌".into()),
    }
}

fn point_of(st: &Value, g: &str) -> f64 {
    let custom = match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|x| x.is_object() && crate::pyfmt::truthy(x.get("key")) && crate::pyfmt::truthy(x.get("names"))) => Some(a.clone()),
        _ => None,
    };
    let p = match custom {
        Some(a) => a.iter().find(|x| x["key"].as_str() == Some(g)).and_then(|x| x.get("point").cloned()),
        None => Some(json!(match g { "gold" => 100, "nasdaq" => 1, "oil" => 100, "btc" => 1, _ => 0 })).filter(|_| ["gold", "nasdaq", "oil", "btc"].contains(&g)),
    };
    match p {
        Some(v) if crate::pyfmt::truthy(Some(&v)) => match crate::pyfmt::float(&v) { Some(Ok(f)) => f, _ => 1.0 },
        _ => 1.0,
    }
}

/// journal.build_session → (그림 PNG (못 그리면 None), 메시지)
pub async fn build_session(data: &Path, http: &reqwest::Client, st: &Value, aid: i64, group: &str, sess: &[Tr], wall: f64) -> Result<(Option<Vec<u8>>, String, Option<Value>), String> {
    let money = st.get("journal").map(|j| crate::pyfmt::truthy(j.get("show_money"))).unwrap_or(false);
    build_x(data, http, st, aid, group, sess, wall, money).await.map(|(a, b, c, _)| (a, b, c))
}

/// build_session (+ out) - 금액/R 을 고르고, 규칙 점검 요약(카페 글 설명 · 분석)도 돌려줌
async fn build_x(data: &Path, http: &reqwest::Client, st: &Value, aid: i64, group: &str, sess: &[Tr], wall: f64, money: bool) -> Result<(Option<Vec<u8>>, String, Option<Value>, Value), String> {
    let t0 = sess.iter().map(|t| t.open).fold(f64::INFINITY, f64::min);
    let t1 = sess.iter().map(|t| t.close).fold(f64::NEG_INFINITY, f64::max);
    let end = wall.min(t1 + 10.0 * 3600.0);
    let c5 = to_b(&lead(http, aid, group, "5m", end, t0 - 3.0 * 3600.0, 300.0, None).await?);
    let c1h_raw = lead(http, aid, group, "1h", end, t0 - 4.0 * 86400.0, 3600.0, Some(8.0 * 86400.0)).await?;
    let c1h = to_b(&c1h_raw);
    let mm = m1(data, http, st, aid, group, t0 - 120.0, t1 + 60.0, wall).await.unwrap_or_default();
    let mm = if mm.is_empty() { c5.clone() } else { mm };
    let days = crate::zn::zones_days(data);
    let z = match tokio::time::timeout(std::time::Duration::from_secs(90), crate::zn::compute_c(http, aid, group, t0, days, false, false)).await {
        Ok(Ok(z)) => Some(z),
        _ => None,
    };
    let h_before: Vec<Bar> = c1h_raw.iter().filter(|c| (c.t + 3600) as f64 <= t0).cloned().collect();
    let levels = if h_before.is_empty() { vec![] } else { crate::zn::key_levels(&h_before) };
    let oboxes = opening_boxes(&c1h, t0 - 4.0 * 86400.0, t1);
    let cs = point_of(st, group);
    let mut rs = rows(sess);
    let rv = review(group, sess, &mut rs, &mm, cs, z.as_ref(), money);
    let (name, label) = acc_names(data, aid);
    let spec = render(group, sess, &rs, &c5, &c1h, z.as_ref(), &levels, &oboxes, &rv, &label, &mm, money);
    let png = match &spec {
        Some(s) => { let s2 = s.clone(); tokio::task::spawn_blocking(move || crate::chart::spec_png(&s2)).await.ok().flatten() }
        None => None,
    };
    let lab = label_of(group);
    let mut msg = format!("📒 매매일지 · {name} · {lab} {}~{}\n{}", kst(t0, "%m/%d %H:%M"), kst(t1, "%H:%M"), rv.lines.iter().map(|s| format!("· {s}")).collect::<Vec<_>>().join("\n"));
    if let Some(g) = &rv.good {
        msg += &format!("\n👍 {g}");
    }
    if let Some(b) = &rv.bad {
        msg += &format!("\n✋ {b}");
    }
    let r2 = |x: f64| crate::settings::py_round(x, 2);
    let mut sp = Map::new();
    for (k, v) in &rv.spots {
        sp.insert(k.to_string(), json!(v));
    }
    let info = json!({
        "lines": rv.lines, "good": rv.good, "bad": rv.bad, "unit": rv.unit, "bal": rv.bal, "pnl": rv.pnl, "dd": rv.dd,
        "flips": rv.flips, "revenge": rv.revenge, "spots": sp, "maxx": rv.maxx,
        "group": group, "t0": t0, "t1": t1, "n": sess.len(),
        "rows": rs.iter().map(|r| json!({"side": r.side, "vol": r.vol, "pnl": r2(r.pnl), "x": r2(r.x), "over": r.over})).collect::<Vec<_>>(),
    });
    Ok((png, msg, spec, info))
}

// ══ 보내기 · 기록 ══
pub(crate) fn load(data: &Path) -> Map<String, Value> {
    let mut st = match std::fs::read(data.join("journal.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    if !st.contains_key("auto") {
        st.insert("auto".into(), json!(true));
    }
    if !st.contains_key("sent") {
        st.insert("sent".into(), json!({}));
    }
    st
}

pub(crate) fn save(data: &Path, st: &Map<String, Value>) {
    let tmp = data.join("journal.json.tmp");
    if let Ok(s) = serde_json::to_string(st) {
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, data.join("journal.json"));
        }
    }
}

async fn send(data: &Path, http: &reqwest::Client, py: &str, st: &Value, png: Option<Vec<u8>>, msg: &str) -> bool {
    let nc = crate::notify::Ctx { data, http, py };
    let Some((_, token, main)) = crate::notify::tg(&nc) else { return false };
    let room = st.get("rooms").and_then(|r| r.get("journal")).map(|v| match v { Value::Null => String::new(), v => crate::settings::py_str(v).trim().to_string() }).unwrap_or_default();
    let chat = if room.is_empty() { main } else { room };
    if token.is_empty() || chat.is_empty() {
        return false;
    }
    let cap: String = msg.chars().take(1000).collect();
    let Some(png) = png else {
        // 그림을 못 그렸으면 글만 (Python 은 matplotlib 으로 다시 그렸음)
        let _ = crate::notify::call(&nc, &token, "sendMessage", &json!({"chat_id": chat, "text": msg})).await;
        return true;
    };
    let Ok(part) = reqwest::multipart::Part::bytes(png).file_name("journal.png").mime_str("image/png") else { return false };
    let form = reqwest::multipart::Form::new().text("chat_id", chat).text("caption", cap).part("photo", part);
    match http.post(format!("{}/bot{token}/sendPhoto", crate::notify::tg_base())).multipart(form).timeout(std::time::Duration::from_secs(60)).send().await {
        Ok(r) => r.json::<Value>().await.ok().map(|v| crate::pyfmt::truthy(v.get("ok"))).unwrap_or(false),
        Err(_) => false,
    }
}

static STARTED: AtomicBool = AtomicBool::new(false);

pub fn reset() {
    STARTED.store(false, Ordering::SeqCst);
}

pub async fn check_once(data: &Path, http: &reqwest::Client, py: &str, now: f64) {
    let Ok(stg) = crate::settings::get(data) else { return };
    if !STARTED.swap(true, Ordering::SeqCst) {
        // 처음 켤 때 지난 묶음을 한꺼번에 보내지 않게 (journal.loop 시작)
        let mut st = load(data);
        if st.get("sent").and_then(|v| v.as_object()).map(|m| m.is_empty()).unwrap_or(true) {
            if let Some(tr) = trades(data, &stg, now - 36.0 * 3600.0, now) {
                let mut sent = Map::new();
                for ((aid, g), ts) in &tr {
                    for s in sessions(ts) {
                        sent.insert(format!("{aid}:{g}:{}", s.iter().map(|t| t.ticket).min().unwrap_or(0)), json!(now));
                    }
                }
                st.insert("sent".into(), Value::Object(sent));
                save(data, &st);
            }
        }
    }
    let mut st = load(data);
    if !crate::pyfmt::truthy(st.get("auto")) {
        return;
    }
    let Some(tr) = trades(data, &stg, now - 36.0 * 3600.0, now) else { return };
    for ((aid, g), ts) in &tr {
        for s in sessions(ts) {
            let last = s.iter().map(|t| t.close).fold(f64::NEG_INFINITY, f64::max);
            if now - last < END_SEC {
                continue;
            }
            let key = format!("{aid}:{g}:{}", s.iter().map(|t| t.ticket).min().unwrap_or(0));
            if st.get("sent").and_then(|m| m.get(&key)).is_some() {
                continue;
            }
            if let Some(Value::Object(m)) = st.get_mut("sent") {
                m.insert(key, json!(now));
            }
            save(data, &st);
            match build_session(data, http, &stg, *aid, g, &s, now).await {
                Ok((png, msg, _)) => {
                    if !send(data, http, py, &stg, png, &msg).await {
                        eprintln!("[rs journal] 보내기 실패");
                    }
                }
                Err(e) => eprintln!("[rs journal] 일지 그림 실패: {e}"),
            }
        }
    }
}

/// journal._parse_day → 거래일 (날짜 번호) · 못 읽으면 None
fn parse_day(a: &str, now: f64) -> Option<i64> {
    let td = ((now.floor() as i64) + 9 * 3600 - 7 * 3600).div_euclid(86400);
    if a.is_empty() || a == "오늘" || a == "today" {
        return Some(td);
    }
    if a == "어제" || a == "yesterday" {
        return Some(td - 1);
    }
    let a = a.replace('/', "-").replace('.', "-");
    let p: Vec<&str> = a.split('-').filter(|x| !x.is_empty()).collect();
    let int = |x: &str| -> Option<i64> { let t = x.trim(); if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit() || c == '+' || c == '-') { None } else { t.parse().ok() } };
    let valid = |y: i64, m: i64, d: i64| -> Option<i64> {
        if !(1..=12).contains(&m) || d < 1 || y < 1 || y > 9999 {
            return None;
        }
        let day = crate::lock::days_from_civil(y, m, d);
        let (yy, mm, dd) = crate::lock::civil_from_days(day);
        if (yy, mm, dd) == (y, m, d) { Some(day) } else { None }
    };
    let (ty, _, _) = crate::lock::civil_from_days(td);
    match p.len() {
        2 => {
            let (m, d) = (int(p[0])?, int(p[1])?);
            let x = valid(ty, m, d)?;
            if x <= td { Some(x) } else { valid(ty - 1, m, d) }
        }
        3 => {
            let y = int(p[0])?;
            valid(if y < 100 { y + 2000 } else { y }, int(p[1])?, int(p[2])?)
        }
        _ => None,
    }
}

/// 텔레그램 /일지 [오늘 · 어제 · 12-10] - (글, 사진) 들 · 다 그린 뒤 보냄 · 하나라도 못 그리면 None → Python (matplotlib)
pub async fn cmd_media(data: &Path, http: &reqwest::Client, arg: &str, now: f64) -> Option<Vec<(String, Option<Vec<u8>>, &'static str)>> {
    let a = arg.trim_matches(crate::tgset::py_space);
    let first = a.split(crate::tgset::py_space).find(|x| !x.is_empty()).unwrap_or("");
    if ["나쁜순", "나쁜", "최악", "순위", "worst"].contains(&first) || a.starts_with("자동") {
        return None;
    }
    if a.chars().any(|c| c.is_numeric() && !c.is_ascii_digit()) {
        return None;
    }
    let d = parse_day(a, now)?;
    let stg = crate::settings::get(data).ok()?;
    let f = (d * 86400 + 7 * 3600 - 9 * 3600) as f64;
    let mut tr = trades(data, &stg, f, f + 86400.0)?;
    let (_, m, dd) = crate::lock::civil_from_days(d);
    if tr.is_empty() {
        return Some(vec![(format!("📒 {m:02}/{dd:02} (한국 07:00 기준 하루) 에 청산한 거래가 없어요."), None, "")]);
    }
    tr.sort_by(|x, y| x.0.cmp(&y.0));
    let mut jobs = vec![];
    for ((aid, g), ts) in &tr {
        for s in sessions(ts) {
            jobs.push((*aid, g.clone(), s));
        }
    }
    let mut out = vec![(format!("📒 {m:02}/{dd:02} 매매일지 · 묶음 {}개 그리는 중…", jobs.len()), None, "")];
    for (aid, g, s) in &jobs {
        let (png, msg, _) = build_session(data, http, &stg, *aid, g, s, now).await.ok()?;
        out.push((msg.chars().take(1000).collect(), Some(png?), "journal"));
    }
    Some(out)
}

/// 시험용: 봉 → osc 값들
pub fn debug_osc(v: &Value) -> Value {
    let cs: Vec<B> = v.as_array().map(|a| a.iter().map(|x| B { t: x["t"].as_i64().unwrap_or(0), o: x["o"].as_f64(), h: x["h"].as_f64().unwrap_or(0.0), l: x["l"].as_f64().unwrap_or(0.0), c: x["c"].as_f64() }).collect()).unwrap_or_default();
    let Some(o) = osc(&cs) else { return Value::Null };
    let f = |m: &HashMap<i64, f64>| -> Value { let mut v: Vec<(i64, f64)> = m.iter().map(|(a, b)| (*a, *b)).collect(); v.sort_by_key(|x| x.0); json!(v) };
    json!({"rsi": f(&o.rsi), "di": f(&o.di), "bbu": f(&o.bbu), "bbl": f(&o.bbl), "bbm": f(&o.bbm)})
}

/// 시험용: 그 묶음의 (모양 목록, 메시지)
pub async fn debug_build(data: &Path, http: &reqwest::Client, aid: i64, group: &str, tickets: &[i64], f: f64, t: f64, wall: f64) -> Value {
    let Ok(stg) = crate::settings::get(data) else { return json!({"err": "settings"}) };
    let Some(tr) = trades(data, &stg, f, t) else { return json!({"err": "db"}) };
    let Some((_, ts)) = tr.into_iter().find(|((a, g), _)| *a == aid && g == group) else { return json!({"err": "none"}) };
    let sess: Vec<Tr> = ts.into_iter().filter(|x| tickets.contains(&x.ticket)).collect();
    match build_session(data, http, &stg, aid, group, &sess, wall).await {
        Ok((png, msg, spec)) => json!({"msg": msg, "spec": spec, "png": png.map(|p| p.len())}),
        Err(e) => json!({"err": e}),
    }
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_journal.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_JN_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(90))).await;
    loop {
        if crate::notify::ALERT_FP_OK.load(Ordering::SeqCst) && crate::chart::font_ok() {
            check_once(&data, &http, &py, now_s()).await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(LOOP_SEC)).await;
    }
}

// ══ /베스트 (journal.ranked · rank_text) · /일지 나쁜순 (journal.worst_cmd) ══
const RANK_MAX_DAYS: i64 = 366;
const WORST_TOP: usize = 10;
pub(crate) const WORST_WORDS: [&str; 5] = ["나쁜순", "나쁜", "최악", "순위", "worst"];

fn trading_day(now: f64) -> i64 {
    ((now.floor() as i64) + 9 * 3600 - 7 * 3600).div_euclid(86400)
}

pub(crate) fn day_range(d: i64) -> (f64, f64) {
    let a = (d * 86400 - 2 * 3600) as f64;
    (a, a + 86400.0)
}

fn iso_day(d: i64) -> String {
    let (y, m, dd) = crate::lock::civil_from_days(d);
    format!("{y:04}-{m:02}-{dd:02}")
}

pub(crate) fn sess_key(d: i64, aid: i64, g: &str, sess: &[Tr]) -> String {
    let mut tk: Vec<i64> = sess.iter().map(|t| t.ticket).collect();
    tk.sort();
    format!("{}_{aid}_{g}_{}_{}_{}", iso_day(d).replace('-', ""), tk[0], tk[tk.len() - 1], tk.len())
}

struct RItem {
    label: String,
    account_id: i64,
    group: String,
    t0: f64,
    t1: f64,
    n: usize,
    win: usize,
    loss: usize,
    side: &'static str,
    val: f64,
    ids: Vec<i64>,
    tags: Vec<String>,
    causes: Vec<(&'static str, String)>,
    day: i64,
    key: String,
    vol: f64,
    r: Option<f64>,
    pnl: Option<f64>,
    la: Option<String>,
}

fn sv_truthy(v: &rusqlite::types::Value) -> bool {
    use rusqlite::types::Value as V;
    match v { V::Null => false, V::Integer(i) => *i != 0, V::Real(f) => *f != 0.0, V::Text(t) => !t.is_empty(), V::Blob(b) => !b.is_empty() }
}

/// journal._rank_tags - 진입 근거 (내가 고른 것 + ❔ 추정) 최대 4개
fn rank_tags(data: &Path, items: &mut [&mut RItem]) -> Option<()> {
    let ids: Vec<i64> = items.iter().flat_map(|x| x.ids.clone()).collect();
    if ids.is_empty() {
        return Some(());
    }
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let qs = vec!["?"; ids.len()].join(", ");
    let sql = format!("SELECT trade_tag_map.trade_id, trade_tags.name, trade_tag_map.auto \nFROM trade_tag_map JOIN trade_tags ON trade_tags.id = trade_tag_map.tag_id \nWHERE trade_tag_map.trade_id IN ({qs}) AND trade_tags.type = ?");
    let mut ps: Vec<rusqlite::types::Value> = ids.iter().map(|i| rusqlite::types::Value::Integer(*i)).collect();
    ps.push(rusqlite::types::Value::Text("entry".into()));
    let mut q = c.prepare(&sql).ok()?;
    let rows = q.query_map(rusqlite::params_from_iter(ps.iter()), |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, rusqlite::types::Value>(2)?))).ok()?;
    let mut by: Vec<(i64, Vec<String>)> = vec![];
    for x in rows {
        let (tid, name, auto) = x.ok()?;
        let tid = tid?;
        let nm = name? + if sv_truthy(&auto) { "❔" } else { "" };
        match by.iter_mut().find(|e| e.0 == tid) {
            Some(e) => e.1.push(nm),
            None => by.push((tid, vec![nm])),
        }
    }
    let mut la: Vec<(i64, String)> = vec![];
    if let Ok(mut q2) = c.prepare(&format!("SELECT trades.id, trades.loss_aversion \nFROM trades \nWHERE trades.id IN ({qs})")) {
        if let Ok(rs) = q2.query_map(rusqlite::params_from_iter(ids.iter()), |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))) {
            for x in rs.flatten() {
                if let (i, Some(v)) = x {
                    la.push((i, v));
                }
            }
        }
    }
    for x in items.iter_mut() {
        for i in &x.ids {
            if let Some((_, v)) = la.iter().find(|y| y.0 == *i) {
                if !v.is_empty() && x.la.is_none() {
                    x.la = Some(v.clone());
                }
            }
        }
        let mut seen: Vec<String> = vec![];
        for i in &x.ids {
            if let Some(e) = by.iter().find(|e| e.0 == *i) {
                for nm in &e.1 {
                    if !seen.contains(nm) && !seen.iter().any(|s| s == nm.trim_end_matches('❔')) {
                        seen.push(nm.clone());
                    }
                }
            }
        }
        seen.truncate(4);
        x.tags = seen;
    }
    Some(())
}

struct Ranked {
    count: usize,
    skipped: usize,
    best: Vec<RItem>,
    worst: Vec<RItem>,
    pos_sum: f64,
    neg_sum: f64,
    d_from: i64,
}

/// journal.ranked (aid = 전부 · causes = 켬)
async fn ranked(data: &Path, http: &reqwest::Client, d_from: i64, d_to: i64, n: usize, money: bool, now: f64) -> Option<Ranked> {
    ranked_for(data, http, d_from, d_to, None, n, money, now).await
}

/// 기간 안 묶음 전부 (journal.ranked 앞부분) - (묶음, R 이 없어 뺀 수, 시작일)
fn collect_items(data: &Path, d_from: i64, d_to: i64, aid: Option<i64>, money: bool) -> Option<(Vec<RItem>, usize, i64)> {
    let st = crate::settings::get(data).ok()?;
    let d_from = if d_to - d_from > RANK_MAX_DAYS { d_to - RANK_MAX_DAYS } else { d_from };
    let mut items: Vec<RItem> = vec![];
    let mut skipped = 0;
    for d in d_from..=d_to {
        let (f, t) = day_range(d);
        for ((a, g), ts) in trades_for(data, &st, f, t, aid.filter(|x| *x != 0))? {
            for s_ in sessions(&ts) {
                let pnl = fsum(s_.iter().map(|x| x.pnl));
                let r = r_of(pnl, sess_bal(&s_));
                if r.is_none() && !money {
                    skipped += 1;
                    continue;
                }
                let vb = fsum(s_.iter().filter(|x| x.side.starts_with('B')).map(|x| x.vol));
                let vs = fsum(s_.iter().filter(|x| x.side.starts_with('S')).map(|x| x.vol));
                let val = if money { crate::settings::py_round(pnl, 2) } else { crate::settings::py_round(r?, 2) };
                items.push(RItem { label: label_of(&g), account_id: a, group: g.clone(), t0: s_.iter().map(|x| x.open).fold(f64::INFINITY, f64::min),
                                   t1: s_.iter().map(|x| x.close).fold(f64::NEG_INFINITY, f64::max), n: s_.len(),
                                   win: s_.iter().filter(|x| x.pnl > 0.0).count(), loss: s_.iter().filter(|x| x.pnl < 0.0).count(),
                                   side: if vb > vs { "매수" } else if vs > vb { "매도" } else { "양쪽" }, val,
                                   ids: s_.iter().filter(|x| x.id != 0).map(|x| x.id).collect(), tags: vec![], causes: vec![], day: d,
                                   key: sess_key(d, a, &g, &s_), vol: crate::settings::py_round(vb + vs, 2), r: r.map(|r| crate::settings::py_round(r, 2)),
                                   pnl: if money { Some(crate::settings::py_round(pnl, 2)) } else { None }, la: None });
            }
        }
    }
    Some((items, skipped, d_from))
}

/// 📡 신호 성적표 - 기간 안 내 매매 묶음 (종목, 진입 시각, 방향 +1 매수 · -1 매도, R)
pub(crate) fn my_sessions(data: &Path, from: f64, to: f64) -> Vec<(String, f64, i64, f64)> {
    let Some((items, _, _)) = collect_items(data, trading_day(from), trading_day(to), None, false) else { return vec![] };
    items.into_iter().filter_map(|x| {
        let d = match x.side { "매수" => 1, "매도" => -1, _ => return None };
        Some((x.group, x.t0, d, x.r?))
    }).collect()
}

async fn ranked_for(data: &Path, http: &reqwest::Client, d_from: i64, d_to: i64, aid: Option<i64>, n: usize, money: bool, now: f64) -> Option<Ranked> {
    let (mut items, skipped, d_from) = collect_items(data, d_from, d_to, aid, money)?;
    items.sort_by(|a, b| b.val.partial_cmp(&a.val).unwrap());
    let count = items.len();
    let pos_sum = crate::settings::py_round(fsum(items.iter().filter(|x| x.val > 0.0).map(|x| x.val)), 2);
    let neg_sum = crate::settings::py_round(fsum(items.iter().filter(|x| x.val < 0.0).map(|x| x.val)), 2);
    let nb = items.iter().filter(|x| x.val > 0.0).count().min(n);
    let nw = items.iter().filter(|x| x.val < 0.0).count().min(n);
    let mut best: Vec<RItem> = vec![];
    let mut worst: Vec<RItem> = vec![];
    let total = items.len();
    for (i, x) in items.into_iter().enumerate() {
        if x.val > 0.0 && best.len() < nb {
            best.push(x);
        } else if x.val < 0.0 && i + nw >= total {
            worst.push(x);
        }
    }
    worst.reverse();
    {
        let mut all: Vec<&mut RItem> = best.iter_mut().chain(worst.iter_mut()).collect();
        rank_tags(data, &mut all)?;
    }
    let mut cache = crate::lc::Cache::new();
    for x in worst.iter_mut() {
        x.causes = crate::lc::for_session(data, http, &mut cache, x.account_id, &x.group, x.side, x.t0, x.t1, now).await.ok()?;
    }
    Some(Ranked { count, skipped, best, worst, pos_sum, neg_sum, d_from })
}

/// journal.rank_text
async fn rank(data: &Path, http: &reqwest::Client, d_from: i64, d_to: i64, n: usize, money: bool, k: usize, now: f64) -> Option<String> {
    let Ranked { count, skipped, best, worst, pos_sum, neg_sum, d_from } = ranked(data, http, d_from, d_to, n, money, now).await?;
    let u = |v: f64| if money { format!("{}$", crate::live::fc(v, 2, true)) } else { format!("{v:+.2}R") };
    let line = |i: usize, x: &RItem| {
        let hold = ((x.t1 - x.t0) / 60.0).floor() as i64;
        let tags = if x.tags.is_empty() { " · 근거 없음".to_string() } else { format!(" · {}", x.tags.iter().map(|t| crate::et::esc(t)).collect::<Vec<_>>().join(", ")) };
        let cz: String = x.causes.iter().take(3).map(|c| format!("\n   🔍 {}", crate::et::esc(&c.1))).collect();
        format!("{i}. <b>{}</b> {} {} {} {}건 {}승 {}패 · {}시간 {}분{tags}{cz}", u(x.val), kst(x.t0, "%m/%d %H:%M"), crate::et::esc(&x.label), x.side,
                x.n, x.win, x.loss, hold.div_euclid(60), hold.rem_euclid(60))
    };
    let mut l = vec![format!("🏆 <b>잘한 거래 · 잘못한 거래</b> · {} ~ {} · 묶음 {count}개", &iso_day(d_from)[5..], &iso_day(d_to)[5..]), String::new(), "<b>👍 가장 잘한</b>".into()];
    let bl: Vec<String> = best.iter().take(k).enumerate().map(|(i, x)| line(i + 1, x)).collect();
    if bl.is_empty() { l.push("없음".into()) } else { l.extend(bl) }
    l.push(String::new());
    l.push("<b>👎 가장 잘못한</b>".into());
    let wl: Vec<String> = worst.iter().take(k).enumerate().map(|(i, x)| line(i + 1, x)).collect();
    if wl.is_empty() { l.push("없음".into()) } else { l.extend(wl) }
    if pos_sum != 0.0 && neg_sum != 0.0 {
        let bs = fsum(best.iter().take(k).map(|x| x.val));
        let ws = fsum(worst.iter().take(k).map(|x| x.val));
        l.push(String::new());
        l.push(format!("<i>위 {}개가 이익의 {:.0}% · 아래 {}개가 손실의 {:.0}%</i>", k.min(best.len()), bs / pos_sum * 100.0, k.min(worst.len()), ws / neg_sum * 100.0));
    }
    if skipped > 0 {
        l.push(format!("<i>잔고가 작아(${} 미만) R 이 없는 묶음 {skipped}개는 뺌</i>", crate::pyfmt::g(R_MIN_BAL)));
    }
    l.push("<i>/베스트 [일수] [개수] [금액] - 예: /베스트 90 10 · 끝에 금액을 붙이면 수익금 순 · 웹 일지 탭 🏆 에서 차트로 · 🔍 = 손절 원인 (/손절원인)</i>".into());
    Some(crate::rp::cut(&l.join("\n")))
}

/// 숫자 글자 → 정수 (아주 크면 넉넉히 큰 값 - 어차피 범위로 자름)
fn big_int(s: &str) -> i64 {
    let t = s.trim_start_matches('0');
    if t.len() > 15 { i64::MAX / 4 } else if t.is_empty() { 0 } else { t.parse().unwrap_or(i64::MAX / 4) }
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

/// 텔레그램 /베스트 [일수] [개수] [금액]
pub async fn best_cmd(data: &Path, http: &reqwest::Client, arg: &str, now: f64) -> Option<String> {
    if arg.chars().any(|c| !c.is_ascii() && c.is_numeric()) {
        return None;                                   // 아라비아 숫자 아닌 숫자 글자 - Python 이 그대로 처리 (오류 글)
    }
    let (mut n, mut k, mut plain, mut m) = (30i64, 5i64, vec![], false);
    for x in arg.split(crate::tgset::py_space).filter(|x| !x.is_empty()) {
        if ["금액", "돈", "$", "money"].contains(&x) {
            m = true;
        } else if let Some(h) = x.strip_suffix('개').filter(|h| all_digits(h)) {
            k = big_int(h);
        } else if let Some(h) = x.strip_suffix('일').filter(|h| all_digits(h)) {
            n = big_int(h);
        } else if all_digits(x) {
            plain.push(big_int(x));
        }
    }
    if let Some(p) = plain.first() {
        n = *p;
    }
    if plain.len() > 1 {
        k = plain[1];
    }
    let n = n.clamp(1, RANK_MAX_DAYS);
    let k = k.clamp(1, 20) as usize;
    let to = trading_day(now);
    rank(data, http, to - (n - 1), to, k, m, k, now).await
}

fn info_num(v: Option<&Value>) -> Option<f64> {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Some(0.0),
        Some(Value::Bool(true)) => Some(1.0),
        Some(Value::Number(x)) => x.as_f64(),
        _ => None,
    }
}

/// journal.badness → (점수, 이유들)
fn badness(group: &str, unit: f64, vols: &[f64], dd: f64, flips: i64, revenge: i64, pnl: f64, bal: f64) -> (f64, Vec<String>) {
    let ml = if group == "nasdaq" { 0.1 } else { 0.01 };
    let ueff = if unit != 0.0 { if ml > unit { ml } else { unit } } else { 0.0 };
    let maxe = if ueff != 0.0 { vols.iter().map(|v| v / ueff).fold(None, |a: Option<f64>, x| Some(match a { Some(a) if a >= x => a, _ => x })).unwrap_or(0.0) } else { 0.0 };
    let loss = if pnl < 0.0 && bal > 0.0 { -pnl / bal * 100.0 } else { 0.0 };
    let a20 = if dd > 10.0 { 20.0 } else { 0.0 };
    let ax = if maxe > WARN_X { ((maxe - WARN_X) * 4.0).min(30.0) } else { 0.0 };
    let sc = dd + a20 + ax + 4.0 * flips as f64 + 4.0 * revenge as f64 + loss;
    let mut why = vec![];
    if dd > 10.0 {
        why.push(format!("묶음 손실 최대 {dd:.0}% (한도 10%)"));
    } else if dd >= 3.0 {
        why.push(format!("묶음 손실 최대 {dd:.0}%"));
    }
    if maxe > WARN_X {
        why.push(format!("비중 기준의 {maxe:.1}배"));
    }
    if flips != 0 {
        why.push(format!("30분 안 반대 진입 {flips}번"));
    }
    if revenge != 0 {
        why.push(format!("손절 5분 안 재진입 {revenge}번"));
    }
    (sc, why)
}

/// /일지 나쁜순 [7일 · 30일 · 오늘 · 어제 · 12-10] → (보낼 글, 버튼) 들 · 못 하면 None → Python
pub async fn worst_cmd(data: &Path, http: &reqwest::Client, arg: &str, now: f64) -> Option<Vec<(String, Option<Value>)>> {
    let a = arg.trim_matches(crate::tgset::py_space);
    if a.chars().any(|c| !c.is_ascii() && (c.is_numeric() || c.is_whitespace())) {
        return None;
    }
    let st = crate::settings::get(data).ok()?;
    let money = st.get("journal").map(|j| crate::pyfmt::truthy(j.get("show_money"))).unwrap_or(false);
    let td = trading_day(now);
    let re = regex::Regex::new(r"^([0-9]+)[ \t\n\r\x0b\x0c]*일$").ok()?;
    let (d_from, d_to, span) = if a.is_empty() || re.is_match(a) {
        let n = re.captures(a).map(|c| big_int(&c[1])).unwrap_or(7).clamp(1, 60);
        (td - (n - 1), td, format!("최근 {n}일"))
    } else {
        match parse_day(a, now) {
            Some(d) => {
                let (_, m, dd) = crate::lock::civil_from_days(d);
                (d, d, format!("{m:02}/{dd:02}"))
            }
            None => return Some(vec![("예: <code>/일지 나쁜순</code> (최근 7일) · <code>/일지 나쁜순 30일</code> · <code>/일지 나쁜순 오늘</code> · <code>/일지 나쁜순 12-10</code>".into(), None)]),
        }
    };
    let mut out: Vec<(String, Option<Value>)> = vec![(format!("📒 {span} 묶음을 잘못된 순으로 고르는 중…"), None)];
    struct W { key: String, aid: i64, group: String, t0: f64, n: usize, pnl: f64, bal: f64, score: f64, why: Vec<String> }
    let mut items: Vec<W> = vec![];
    let sfx = if money { "" } else { ".r" };
    for d in d_from..=d_to {
        let (f, t) = day_range(d);
        let mut tr = trades_for(data, &st, f, t, None)?;
        tr.sort_by(|a, b| a.0.cmp(&b.0));
        for ((aid, g), ts) in tr {
            for s in sessions(&ts) {
                let key = sess_key(d, aid, &g, &s);
                let info: Option<Value> = std::fs::read(data.join("journal").join(format!("{key}{sfx}.json"))).ok().and_then(|b| serde_json::from_slice(&b).ok());
                let info = match info {
                    Some(v) if crate::pyfmt::truthy(Some(&v)) => {
                        if !v.is_object() {
                            continue;                  // Python: 점수 실패 - 그 묶음만 뺌
                        }
                        v
                    }
                    _ => {
                        let t0 = s.iter().map(|x| x.open).fold(f64::INFINITY, f64::min);
                        let t1 = s.iter().map(|x| x.close).fold(f64::NEG_INFINITY, f64::max);
                        let m1v = m1(data, http, &st, aid, &g, t0 - 120.0, t1 + 60.0, now).await.unwrap_or_default();
                        let mut rs = rows(&s);
                        let rv = review(&g, &s, &mut rs, &m1v, point_of(&st, &g), None, money);
                        json!({"unit": rv.unit, "bal": rv.bal, "pnl": rv.pnl, "dd": rv.dd, "flips": rv.flips, "revenge": rv.revenge,
                               "rows": rs.iter().map(|r| json!({"vol": r.vol})).collect::<Vec<_>>()})
                    }
                };
                let pnl = info_num(info.get("pnl"))?;
                let bal = info_num(info.get("bal"))?;
                let mut vols = vec![];
                match info.get("rows") {
                    None | Some(Value::Null) => {}
                    Some(Value::Array(a)) => {
                        for r in a {
                            vols.push(r.get("vol").and_then(|v| v.as_f64())?);
                        }
                    }
                    _ => return None,
                }
                let (sc, why) = badness(&g, info_num(info.get("unit"))?, &vols, info_num(info.get("dd"))?, info_num(info.get("flips"))?.trunc() as i64,
                                        info_num(info.get("revenge"))?.trunc() as i64, pnl, bal);
                items.push(W { key, aid, group: g.clone(), t0: s.iter().map(|x| x.open).fold(f64::INFINITY, f64::min), n: s.len(), pnl, bal, score: sc, why });
            }
        }
    }
    if items.is_empty() {
        out.push((format!("📒 {span} 에 청산한 거래가 없어요."), None));
        return Some(out);
    }
    items.sort_by(|a, b| (-a.score).partial_cmp(&-b.score).unwrap().then(a.pnl.partial_cmp(&b.pnl).unwrap()));
    let top = &items[..items.len().min(WORST_TOP)];
    let mut accs: Vec<i64> = items.iter().map(|x| x.aid).collect();
    accs.sort();
    accs.dedup();
    let names: HashMap<i64, String> = if accs.len() > 1 { accs.iter().map(|a| (*a, acc_names(data, *a).1)).collect() } else { HashMap::new() };
    let mut lines = vec![format!("📒 <b>잘못된 순 · {span}</b> · 묶음 {}개{}", items.len(), if items.len() > top.len() { format!(" 중 {}개", top.len()) } else { String::new() }), String::new()];
    for (i, x) in top.iter().enumerate() {
        let who = names.get(&x.aid).map(|n| format!("{n} · ")).unwrap_or_default();
        let wd = ["월", "화", "수", "목", "금", "토", "일"][kst_wd(x.t0) as usize];
        lines.push(format!("<b>{}.</b> {}({wd}) {} · {who}{} · {}건 · <b>{}</b>", i + 1, kst(x.t0, "%m/%d"), kst(x.t0, "%H:%M"), label_of(&x.group), x.n, pnl_txt(x.pnl, x.bal, money)));
        lines.push(format!("   ✋ {}", if x.why.is_empty() { "큰 문제 없음".to_string() } else { x.why.join(" · ") }));
    }
    lines.push(String::new());
    lines.push("<i>번호를 누르면 그 묶음 일지(그림)를 보내요 · 점수 = 묶음 손실 최대 % + 비중 초과 + 반대 진입 · 재진입 + 손실 %</i>".into());
    let btns: Vec<Value> = top.iter().enumerate().filter(|(_, x)| format!("jr:{}", x.key).len() <= 64).map(|(i, x)| json!({"text": (i + 1).to_string(), "callback_data": format!("jr:{}", x.key)})).collect();
    let kb: Vec<Value> = btns.chunks(5).map(|c| json!(c)).collect();
    out.push((lines.join("\n"), if kb.is_empty() { None } else { Some(json!({"inline_keyboard": kb})) }));
    Some(out)
}

/// 텔레그램 /손절원인 [일수] (loss_cause.cmd · report · report_text) → (안내, 결과)
pub async fn losscause_cmd(data: &Path, http: &reqwest::Client, arg: &str, now: f64) -> Option<Vec<String>> {
    if arg.chars().any(|c| !c.is_ascii() && c.is_numeric()) {
        return None;
    }
    let days = regex::Regex::new("[0-9]+").ok()?.find(arg).map(|m| big_int(m.as_str()).clamp(1, 366)).unwrap_or(30);
    let to = trading_day(now);
    let res = ranked(data, http, to - (days - 1), to, 100000, false, now).await?;
    const NAMES: [(&str, &str, &str); 4] = [("bb", "기본더블비 반대", "①"), ("ma", "120이평 반대", "②"), ("brk", "돌파봉 무시", "③"), ("lvl", "미장 · 전일 고저 깬 뒤 역매매", "④")];
    let icon = |k: &str| NAMES.iter().find(|x| x.0 == k).map(|x| x.2).unwrap_or("");
    let mut stat = [(0usize, 0.0f64); 4];
    let (mut none_n, mut none_r, mut total_r) = (0usize, 0.0f64, 0.0f64);
    for x in &res.worst {
        let r = x.val;
        total_r += r;
        let mut hit = false;
        for (i, nm) in NAMES.iter().enumerate() {
            if x.causes.iter().any(|c| c.0 == nm.0) {
                stat[i].0 += 1;
                stat[i].1 += r;
                hit = true;
            }
        }
        if !hit {
            none_n += 1;
            none_r += r;
        }
    }
    let loss_n = res.worst.len();
    let mut l = vec![format!("🔍 <b>손절 원인 · 최근 {days}일</b>"), format!("손실 묶음 {loss_n}개 · 합계 {:+.1}R", crate::settings::py_round(total_r, 2)), String::new()];
    if loss_n == 0 {
        l.push("손실 묶음이 없어요 👏".into());
    } else {
        for (i, (_, nm, ic)) in NAMES.iter().enumerate() {
            l.push(format!("{ic} {nm}: <b>{}묶음 ({:.0}%)</b> · {:+.1}R", stat[i].0, stat[i].0 as f64 / loss_n as f64 * 100.0, stat[i].1));
        }
        l.push(format!("· 해당 없음: {none_n}묶음 · {:+.1}R", crate::settings::py_round(none_r, 2)));
        l.push("\n<b>가장 크게 잃은 묶음</b>".into());
        for x in res.worst.iter().take(5) {
            let cz = if x.causes.is_empty() { "해당 없음".to_string() } else { x.causes.iter().map(|c| icon(c.0)).collect::<Vec<_>>().join(" · ") };
            l.push(format!("• {} {} {} {} {:+.1}R - {cz}", &iso_day(x.day)[5..], kst(x.t0, "%H:%M"), x.label, x.side, x.val));
            for c in x.causes.iter().take(2) {
                l.push(format!("   {} {}", icon(c.0), c.1));
            }
        }
        l.push("\n<i>한 묶음에 여러 원인이 겹칠 수 있어요 · 5분봉 기준 · /손절원인 90 = 90일</i>".into());
    }
    let _ = res.d_from;
    Some(vec![format!("🔍 최근 {days}일 손실 묶음을 5분봉으로 확인하는 중… (조금 걸려요)"), crate::rp::cut_n(&l.join("\n"), 3900)])
}

fn ritem_json(x: &RItem, causes: bool) -> Value {
    let mut v = json!({"key": x.key, "day": iso_day(x.day), "group": x.group, "label": x.label, "account_id": x.account_id, "t0": x.t0, "t1": x.t1,
                       "n": x.n, "win": x.win, "loss": x.loss, "side": x.side, "vol": x.vol, "r": x.r, "pnl": x.pnl, "tags": x.tags, "la": x.la});
    if causes {
        v["causes"] = json!(x.causes.iter().map(|(k, t)| json!({"k": k, "txt": t})).collect::<Vec<_>>());
    }
    v
}

/// 웹 GET /journal/rank (api/journal_router.rank) - aid = 계좌 id (None = 전부)
pub async fn rank_json(data: &Path, http: &reqwest::Client, days: i64, aid: Option<i64>, n: i64, money: bool, now: f64) -> Option<Value> {
    let to = trading_day(now);
    let days = days.clamp(1, RANK_MAX_DAYS);
    let n = n.clamp(1, 30) as usize;
    let d_from = to - (days - 1);
    let res = ranked_for(data, http, d_from, to, aid, n, money, now).await?;
    let wc = !res.worst.is_empty();
    let sum = |xs: &[RItem]| crate::settings::py_round(fsum(xs.iter().map(|x| x.val)), 2);
    Some(json!({"from": iso_day(res.d_from), "to": iso_day(to), "money": money, "count": res.count, "skipped": res.skipped,
                "best": res.best.iter().map(|x| ritem_json(x, false)).collect::<Vec<_>>(),
                "worst": res.worst.iter().map(|x| ritem_json(x, wc)).collect::<Vec<_>>(),
                "share": {"best_sum": sum(&res.best), "pos_sum": res.pos_sum, "worst_sum": sum(&res.worst), "neg_sum": res.neg_sum}}))
}

// ══ 📈 잘한 시기 · 못한 시기 - 날마다 R(금액 보기면 금액)을 더한 누적 곡선에서 크게 오른 구간 · 크게 내린 구간 ══
//   작은 흔들림은 무시 (지그재그: 누적 곡선의 높낮이 폭의 12% · 하루 크기 가운데값 중 큰 것 이상 되돌아와야 방향이 바뀜)
//   쓰는 곳: 웹 GET /journal/periods (일지 탭 📈 시기) · 텔레그램 /시기

pub(crate) struct Leg {
    pub good: bool,
    pub a: usize,           // 시작 (누적 점 번호 - 이 날 다음날부터)
    pub b: usize,           // 끝 (이 날까지)
    pub ongoing: bool,
}

/// 누적 곡선 c (c[0] = 0 = 첫날 전) → 오름 · 내림 구간
pub(crate) fn zigzag(c: &[f64], thr: f64) -> Vec<Leg> {
    let n = c.len();
    let mut out = vec![];
    if n < 2 || !(thr > 0.0) {
        return out;
    }
    let (mut last, mut dir, mut hi, mut lo) = (0usize, 0i8, 0usize, 0usize);
    for k in 1..n {
        if c[k] > c[hi] {
            hi = k;
        }
        if c[k] < c[lo] {
            lo = k;
        }
        match dir {
            0 => {
                let (up, dn) = (c[hi] - c[last], c[last] - c[lo]);
                if up >= thr && (dn < thr || hi < lo) {
                    dir = 1;
                } else if dn >= thr {
                    dir = -1;
                }
                // 처음 방향이 정해질 때 반대쪽 끝이 먼저 있었으면 그 구간부터
                if dir == 1 && lo > last && c[last] - c[lo] >= thr && lo < hi {
                    out.push(Leg { good: false, a: last, b: lo, ongoing: false });
                    last = lo;
                } else if dir == -1 && hi > last && c[hi] - c[last] >= thr && hi < lo {
                    out.push(Leg { good: true, a: last, b: hi, ongoing: false });
                    last = hi;
                }
            }
            1 => {
                if c[hi] - c[k] >= thr {
                    out.push(Leg { good: true, a: last, b: hi, ongoing: false });
                    last = hi;
                    dir = -1;
                    lo = k;
                }
            }
            _ => {
                if c[k] - c[lo] >= thr {
                    out.push(Leg { good: false, a: last, b: lo, ongoing: false });
                    last = lo;
                    dir = 1;
                    hi = k;
                }
            }
        }
    }
    // 마지막 - 지금 가는 방향의 끝까지 · 그 뒤 꼬리가 크면 진행 중으로
    let ext = match dir { 1 => hi, -1 => lo, _ => if (c[hi] - c[last]).abs() >= (c[last] - c[lo]).abs() { hi } else { lo } };
    if ext > last && (c[ext] - c[last]).abs() >= thr * 0.5 {
        out.push(Leg { good: c[ext] > c[last], a: last, b: ext, ongoing: ext == n - 1 });
        last = ext;
    }
    if n - 1 > last && (c[n - 1] - c[last]).abs() >= thr * 0.5 {
        out.push(Leg { good: c[n - 1] > c[last], a: last, b: n - 1, ongoing: true });
    }
    out
}

/// 한 덩어리(시기 하나 또는 잘한 시기 전부)의 모습
#[derive(Default)]
struct Agg {
    days: usize,
    groups: usize,
    trades: usize,
    win: usize,
    loss: usize,
    val: f64,
    vol: f64,
    vol_max: f64,
    buy: usize,
    sell: usize,
    hold_min: f64,
    hours: [usize; 3],                       // 아시아(07~16) · 유럽(16~22) · 미국(22~07) - 묶음 시작 시각 (한국 시간)
    tags: std::collections::BTreeMap<String, usize>,
}

impl Agg {
    fn add(&mut self, x: &RItem) {
        self.groups += 1;
        self.trades += x.n;
        self.win += x.win;
        self.loss += x.loss;
        self.val += x.val;
        self.vol += x.vol;
        self.vol_max = self.vol_max.max(x.vol);
        if x.side == "매수" { self.buy += 1 } else if x.side == "매도" { self.sell += 1 }
        self.hold_min += ((x.t1 - x.t0) / 60.0).max(0.0);
        let h = ((x.t0 as i64 + 9 * 3600).rem_euclid(86400) / 3600) as usize;
        self.hours[if (7..16).contains(&h) { 0 } else if (16..22).contains(&h) { 1 } else { 2 }] += 1;
        for t in &x.tags {
            *self.tags.entry(t.trim_end_matches('❔').to_string()).or_insert(0) += 1;
        }
    }
    fn json(&self, money: bool) -> Value {
        let r2 = |v: f64| crate::settings::py_round(v, 2);
        let per = |v: f64, d: usize| if d > 0 { r2(v / d as f64) } else { 0.0 };
        let mut tags: Vec<(&String, &usize)> = self.tags.iter().collect();
        tags.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        json!({"days": self.days, "groups": self.groups, "trades": self.trades, "win": self.win, "loss": self.loss,
               "val": r2(self.val), "money": money,
               "win_rate": if self.win + self.loss > 0 { r2(self.win as f64 / (self.win + self.loss) as f64 * 100.0) } else { 0.0 },
               "groups_per_day": per(self.groups as f64, self.days), "trades_per_group": per(self.trades as f64, self.groups),
               "val_per_day": per(self.val, self.days), "vol_avg": per(self.vol, self.groups), "vol_max": r2(self.vol_max),
               "buy": self.buy, "sell": self.sell, "hold_avg": per(self.hold_min, self.groups),
               "hours": {"asia": self.hours[0], "europe": self.hours[1], "us": self.hours[2]},
               "tags": tags.iter().take(6).map(|(t, c)| json!([t, c])).collect::<Vec<_>>()})
    }
}

/// 📈 잘한 시기 · 못한 시기 (웹 GET /journal/periods · 텔레그램 /시기)
pub fn periods_json(data: &Path, days: i64, aid: Option<i64>, money: bool, now: f64) -> Option<Value> {
    let to = trading_day(now);
    let days = days.clamp(7, RANK_MAX_DAYS);
    let (mut items, skipped, d_from) = collect_items(data, to - (days - 1), to, aid, money)?;
    {
        let mut all: Vec<&mut RItem> = items.iter_mut().collect();
        rank_tags(data, &mut all)?;
    }
    // 거래한 날만 (쉬는 날은 곡선에 넣지 않음)
    let mut by_day: std::collections::BTreeMap<i64, Vec<&RItem>> = std::collections::BTreeMap::new();
    for x in &items {
        by_day.entry(x.day).or_default().push(x);
    }
    let dlist: Vec<i64> = by_day.keys().copied().collect();
    let dv: Vec<f64> = dlist.iter().map(|d| fsum(by_day[d].iter().map(|x| x.val))).collect();
    let mut c = vec![0.0];
    for v in &dv {
        c.push(c.last().unwrap() + v);
    }
    let range = c.iter().cloned().fold(f64::NEG_INFINITY, f64::max) - c.iter().cloned().fold(f64::INFINITY, f64::min);
    let mut absd: Vec<f64> = dv.iter().map(|v| v.abs()).collect();
    absd.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let med = if absd.is_empty() { 0.0 } else { absd[absd.len() / 2] };
    let thr = (range * 0.12).max(med);
    let legs = zigzag(&c, thr);
    let r2 = |v: f64| crate::settings::py_round(v, 2);
    let (mut good, mut bad) = (Agg::default(), Agg::default());
    let mut periods = vec![];
    for g in &legs {
        let mut a = Agg::default();
        for k in g.a + 1..=g.b {
            a.days += 1;
            for x in &by_day[&dlist[k - 1]] {
                a.add(x);
            }
        }
        let tot = if g.good { &mut good } else { &mut bad };
        tot.days += a.days;
        for k in g.a + 1..=g.b {
            for x in &by_day[&dlist[k - 1]] {
                tot.add(x);
            }
        }
        let mut j = a.json(money);
        j["kind"] = json!(if g.good { "good" } else { "bad" });
        // 누적 점 a → b = 거래일 dlist[a] ~ dlist[b-1] (점 k = dlist[k-1] 이 끝난 뒤)
        j["from"] = json!(iso_day(dlist[g.a]));
        j["to"] = json!(iso_day(dlist[g.b - 1]));
        j["ongoing"] = json!(g.ongoing);
        // 차트로 볼 종목들 (묶음 많은 순) - 키 p_<시작일>_<끝일>_<계좌>_<종목>
        let mut sy: Vec<(i64, String, usize, f64)> = vec![];
        for k in g.a + 1..=g.b {
            for x in &by_day[&dlist[k - 1]] {
                match sy.iter_mut().find(|e| e.0 == x.account_id && e.1 == x.group) {
                    Some(e) => { e.2 += 1; e.3 += x.val; }
                    None => sy.push((x.account_id, x.group.clone(), 1, x.val)),
                }
            }
        }
        sy.sort_by(|a, b| b.2.cmp(&a.2).then(a.1.cmp(&b.1)).then(a.0.cmp(&b.0)));
        let many_acc = sy.iter().any(|e| e.0 != sy[0].0);
        let (fy, ty) = (iso_day(dlist[g.a]).replace('-', ""), iso_day(dlist[g.b - 1]).replace('-', ""));
        j["syms"] = Value::Array(sy.iter().map(|(a, gg, n, v)| json!({"key": format!("p_{fy}_{ty}_{a}_{gg}"),
            "label": if many_acc { format!("{} · {}", label_of(gg), acc_names(data, *a).1) } else { label_of(gg) }, "groups": n, "val": r2(*v)})).collect());
        periods.push(j);
    }
    let total_days = dlist.len();
    Some(json!({"from": iso_day(d_from), "to": iso_day(to), "money": money, "skipped": skipped, "thr": r2(thr),
                "trading_days": total_days,
                "days": dlist.iter().zip(dv.iter()).zip(c.iter().skip(1)).map(|((d, v), cc)| json!({"d": iso_day(*d), "v": r2(*v), "c": r2(*cc)})).collect::<Vec<_>>(),
                "periods": periods,
                "cmp": {"good": good.json(money), "bad": bad.json(money)}}))
}

/// 텔레그램 /시기 [일수] [금액] - 기본 90일
pub fn periods_cmd(data: &Path, arg: &str, now: f64) -> Option<String> {
    let (mut days, mut money) = (90i64, false);
    for x in arg.split(crate::tgset::py_space).filter(|x| !x.is_empty()) {
        if ["금액", "돈", "$", "money"].contains(&x) {
            money = true;
        } else if let Some(h) = x.strip_suffix('일').filter(|h| all_digits(h)).or(Some(x).filter(|h| all_digits(h))) {
            days = big_int(h);
        }
    }
    let v = periods_json(data, days, None, money, now)?;
    let u = |x: f64| if money { format!("{}$", crate::live::fc(x, 2, true)) } else { format!("{x:+.1}R") };
    let md = |d: &str| d.get(5..).unwrap_or(d).replace('-', "/");
    let f = |j: &Value, k: &str| j.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
    let ps = v["periods"].as_array().cloned().unwrap_or_default();
    let mut l = vec![format!("📈 <b>잘한 시기 · 못한 시기</b> · {} ~ {} · 거래한 날 {}일", md(v["from"].as_str()?), md(v["to"].as_str()?), v["trading_days"])];
    if ps.is_empty() {
        l.push(String::new());
        l.push("아직 시기를 나눌 만큼 거래가 쌓이지 않았어요. 기간을 늘려 보세요 (예: /시기 180)".into());
        return Some(l.join("\n"));
    }
    let tags = |j: &Value, k: usize| -> String {
        let t: Vec<String> = j["tags"].as_array().map(|a| a.iter().take(k).filter_map(|x| x[0].as_str().map(|s| crate::et::esc(s))).collect()).unwrap_or_default();
        if t.is_empty() { "근거 없음".into() } else { t.join(", ") }
    };
    for (good, title) in [(true, "👍 잘한 시기"), (false, "👎 못한 시기")] {
        let mut g: Vec<&Value> = ps.iter().filter(|p| (p["kind"] == "good") == good).collect();
        g.sort_by(|a, b| if good { f(b, "val").partial_cmp(&f(a, "val")) } else { f(a, "val").partial_cmp(&f(b, "val")) }.unwrap());
        l.push(String::new());
        l.push(format!("<b>{title}</b>"));
        if g.is_empty() {
            l.push("없음".into());
        }
        for (i, p) in g.iter().take(4).enumerate() {
            l.push(format!("{}. <b>{}</b> {} ~ {}{} · {}일 · 묶음 {}개 · 승률 {:.0}% · {}", i + 1, u(f(p, "val")), md(p["from"].as_str()?), md(p["to"].as_str()?),
                           if p["ongoing"] == true { " (지금)" } else { "" }, p["days"], p["groups"], f(p, "win_rate"), tags(p, 3)));
        }
    }
    let (gd, bd) = (&v["cmp"]["good"], &v["cmp"]["bad"]);
    if f(gd, "days") > 0.0 && f(bd, "days") > 0.0 {
        let pct = |j: &Value, k: &str| { let n = f(j, "groups"); if n > 0.0 { f(&j["hours"], k) / n * 100.0 } else { 0.0 } };
        let side = |j: &Value| { let (b, s) = (f(j, "buy"), f(j, "sell")); if b + s > 0.0 { format!("매수 {:.0}%", b / (b + s) * 100.0) } else { "-".into() } };
        l.push(String::new());
        l.push("<b>⚖️ 비교 (잘한 시기 · 못한 시기)</b>".into());
        l.push(format!("하루 묶음 수 · {:.1} · {:.1}", f(gd, "groups_per_day"), f(bd, "groups_per_day")));
        l.push(format!("묶음당 거래 수 · {:.1} · {:.1}", f(gd, "trades_per_group"), f(bd, "trades_per_group")));
        l.push(format!("승률 · {:.0}% · {:.0}%", f(gd, "win_rate"), f(bd, "win_rate")));
        l.push(format!("묶음 평균 랏 · {:.2} · {:.2} (최대 {:.2} · {:.2})", f(gd, "vol_avg"), f(bd, "vol_avg"), f(gd, "vol_max"), f(bd, "vol_max")));
        l.push(format!("묶음 평균 시간 · {:.0}분 · {:.0}분", f(gd, "hold_avg"), f(bd, "hold_avg")));
        l.push(format!("방향 · {} · {}", side(gd), side(bd)));
        l.push(format!("시간대 아시아/유럽/미국 · {:.0}/{:.0}/{:.0}% · {:.0}/{:.0}/{:.0}%", pct(gd, "asia"), pct(gd, "europe"), pct(gd, "us"), pct(bd, "asia"), pct(bd, "europe"), pct(bd, "us")));
        l.push(format!("많이 쓴 근거 · 잘한: {} · 못한: {}", tags(gd, 3), tags(bd, 3)));
    }
    if v["skipped"].as_u64().unwrap_or(0) > 0 {
        l.push(format!("<i>잔고가 작아(${} 미만) R 이 없는 묶음 {}개는 뺌</i>", crate::pyfmt::g(R_MIN_BAL), v["skipped"]));
    }
    l.push(String::new());
    l.push("<i>/시기 [일수] [금액] - 예: /시기 180 · 날마다 더한 누적에서 크게 오른 · 내린 구간 (작은 흔들림은 무시) · 웹 일지 탭 📈 시기에서 그래프로</i>".into());
    Some(crate::rp::cut(&l.join("\n")))
}

const STYLE: i64 = 10;      // journal.STYLE - 그림 모양 판 (그려 둔 그림 파일 이름에 들어감)

/// 웹 GET /journal (api/journal_router.day_list) - day = 거래일 (None = 오늘) · aid = 계좌 id (None = 전부)
pub fn day_list_json(data: &Path, day: Option<i64>, aid: Option<i64>, money: bool, now: f64) -> Option<Value> {
    let st = crate::settings::get(data).ok()?;
    let today = trading_day(now);
    let d = day.unwrap_or(today);
    let (f, t) = day_range(d);
    let mut tr = trades_for(data, &st, f, t, aid.filter(|x| *x != 0))?;
    tr.sort_by(|a, b| a.0.cmp(&b.0));
    let sfx = if money { "" } else { ".r" };
    let mut out: Vec<(f64, Value)> = vec![];
    for ((a, g), ts) in tr {
        for s in sessions(&ts) {
            let key = sess_key(d, a, &g, &s);
            let pnl = fsum(s.iter().map(|x| x.pnl));
            let t0 = s.iter().map(|x| x.open).fold(f64::INFINITY, f64::min);
            let ready = data.join("journal").join(format!("{key}.v{STYLE}{sfx}.png")).exists();
            out.push((t0, json!({"key": key, "account_id": a, "group": g, "label": label_of(&g), "t0": t0,
                                 "t1": s.iter().map(|x| x.close).fold(f64::NEG_INFINITY, f64::max), "n": s.len(), "rows": rows(&s).len(),
                                 "pnl": if money { Some(crate::settings::py_round(pnl, 2)) } else { None },
                                 "r": r_of(pnl, sess_bal(&s)).map(|v| crate::settings::py_round(v, 2)),
                                 "win": s.iter().filter(|x| x.pnl > 0.0).count(), "loss": s.iter().filter(|x| x.pnl < 0.0).count(), "ready": ready})));
        }
    }
    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    Some(json!({"day": iso_day(d), "today": iso_day(today), "sessions": out.into_iter().map(|x| x.1).collect::<Vec<_>>()}))
}

/// "2026-12-10" → 날짜 (그 밖의 모양은 None → Python)
pub fn parse_iso_day(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' || !s.chars().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit()) {
        return None;
    }
    let (y, m, d) = (s[..4].parse::<i64>().ok()?, s[5..7].parse::<i64>().ok()?, s[8..].parse::<i64>().ok()?);
    if !(1..=12).contains(&m) || d < 1 || y < 1 {
        return None;
    }
    let day = crate::lock::days_from_civil(y, m, d);
    if crate::lock::civil_from_days(day) == (y, m, d) { Some(day) } else { None }
}

/// 묶음 이름이 journal._png_status 의 모양인가 (\d{8}_\d+_[a-z]+_\d+_\d+_\d+)
pub fn key_ok(key: &str) -> bool {
    let p: Vec<&str> = key.split('_').collect();
    let dig = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    p.len() == 6 && p[0].len() == 8 && dig(p[0]) && dig(p[1]) && !p[2].is_empty() && p[2].chars().all(|c| c.is_ascii_lowercase())
        && dig(p[3]) && dig(p[4]) && dig(p[5])
}

/// 웹 GET /journal/png/{key} - 그려 둔 그림이 있으면 그 파일 (없으면 None → Python 이 그리기 시작)
pub fn png_ready(data: &Path, key: &str, money: bool) -> Option<Vec<u8>> {
    if !key_ok(key) {
        return None;
    }
    std::fs::read(data.join("journal").join(format!("{key}.v{STYLE}{}.png", if money { "" } else { ".r" }))).ok()
}

// ══ 웹 일지 그림 · 묶음 설명 (journal.png_status · cafe_post.note) - 없으면 Rust 가 뒤에서 그림 ══
static JOBS: std::sync::Mutex<Option<HashMap<String, Option<Result<(), String>>>>> = std::sync::Mutex::new(None);

fn sfx(money: bool) -> &'static str {
    if money { "" } else { ".r" }
}

fn png_path(data: &Path, key: &str, money: bool) -> std::path::PathBuf {
    data.join("journal").join(format!("{key}.v{STYLE}{}.png", sfx(money)))
}

/// 열쇠 → (계좌 id, 종목, 묶음) - journal._find
pub(crate) fn find_sess(data: &Path, st: &Value, key: &str) -> Option<(i64, String, Vec<Tr>)> {
    if !key_ok(key) {
        return None;
    }
    let p: Vec<&str> = key.split('_').collect();
    let (y, m, d): (i64, i64, i64) = (p[0][..4].parse().ok()?, p[0][4..6].parse().ok()?, p[0][6..8].parse().ok()?);
    let day = crate::lock::days_from_civil(y, m, d);
    let aid: i64 = p[1].parse().ok()?;
    let g = p[2].to_string();
    let (f, t) = day_range(day);
    let sess = trades_for(data, st, f, t, Some(aid))?.into_iter().filter(|((a, gg), _)| *a == aid && *gg == g)
        .flat_map(|(_, ts)| sessions(&ts)).find(|s| sess_key(day, aid, &g, s) == key)?;
    Some((aid, g, sess))
}

fn write_atomic(p: &Path, b: &[u8]) -> Result<(), String> {
    let tmp = p.with_extension(format!("{}.rs.tmp", p.extension().and_then(|e| e.to_str()).unwrap_or("")));
    std::fs::write(&tmp, b).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, p).map_err(|e| e.to_string())
}

/// journal._make - 그림 · 메시지 · 요약을 data/journal 에
async fn make(data: &Path, http: &reqwest::Client, key: &str, money: bool) -> Result<(), String> {
    let st = crate::settings::get(data).map_err(|_| "설정을 읽지 못했어요".to_string())?;
    let (aid, g, sess) = find_sess(data, &st, key).ok_or_else(|| "그 묶음을 찾지 못했어요 (거래가 바뀌었으면 목록을 새로 여세요)".to_string())?;
    let (png, msg, _, info) = build_x(data, http, &st, aid, &g, &sess, now_s(), money).await?;
    let png = png.ok_or_else(|| "그림을 못 만들었어요".to_string())?;
    let dir = data.join("journal");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    write_atomic(&png_path(data, key, money), &png)?;
    std::fs::write(dir.join(format!("{key}{}.txt", sfx(money))), msg).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(format!("{key}{}.json", sfx(money))), serde_json::to_string(&info).unwrap_or_default()).map_err(|e| e.to_string())
}

fn job_running(jk: &str) -> bool {
    JOBS.lock().ok().map(|g| matches!(g.as_ref().and_then(|m| m.get(jk)), Some(None))).unwrap_or(false)
}

/// journal.png_status - {ready, path} · {pending} · {error}
pub fn png_status(data: &Path, http: &reqwest::Client, key: &str, redraw: bool, money: bool) -> Value {
    if !key_ok(key) {
        return json!({"error": "잘못된 묶음 이름"});
    }
    let path = png_path(data, key, money);
    let jk = format!("{key}{}", sfx(money));
    let mut g = JOBS.lock().unwrap();
    let jobs = g.get_or_insert_with(HashMap::new);
    let running = matches!(jobs.get(&jk), Some(None));
    if redraw && !running {
        jobs.remove(&jk);
        let dir = data.join("journal");
        for p in [path.clone(), dir.join(format!("{jk}.txt")), dir.join(format!("{jk}.json"))] {
            let _ = std::fs::remove_file(p);
        }
    }
    if path.exists() {
        return json!({"ready": true, "path": path.to_string_lossy()});
    }
    match jobs.get(&jk).cloned() {
        Some(Some(r)) => {
            jobs.remove(&jk);
            return match r {
                Err(e) => json!({"error": e}),
                Ok(()) if path.exists() => json!({"ready": true, "path": path.to_string_lossy()}),
                Ok(()) => json!({"error": "그림을 못 만들었어요"}),
            };
        }
        Some(None) => {}
        None => {
            jobs.retain(|_, v| v.is_none());
            jobs.insert(jk.clone(), None);
            let (d, h, k) = (data.to_path_buf(), http.clone(), key.to_string());
            tokio::spawn(async move {
                let r = make(&d, &h, &k, money).await;
                if let Err(e) = &r {
                    println!("[journal] 그림 실패 {k}: {e}");
                }
                if let Ok(mut g) = JOBS.lock() {
                    g.get_or_insert_with(HashMap::new).insert(jk, Some(r));
                }
            });
        }
    }
    json!({"pending": true})
}

/// cafe_post.note - {text} · {pending} · {error}
pub fn note_web(data: &Path, http: &reqwest::Client, key: &str) -> Value {
    if let Some(v) = note_json(data, key) {
        return v;
    }
    let redraw = png_path(data, key, false).exists() && !job_running(&format!("{key}.r"));   // 예전 그림(요약 없음)은 다시 그려 요약을 만듦
    let st = png_status(data, http, key, redraw, false);
    if let Some(e) = st.get("error") {
        return json!({"error": e});
    }
    note_json(data, key).unwrap_or_else(|| json!({"pending": true}))
}

/// 웹 GET /journal/note/{key} (cafe_post.note) - 요약이 있으면 설명 글 (없으면 None → Python 이 그려서)
pub fn note_json(data: &Path, key: &str) -> Option<Value> {
    if !key_ok(key) {
        return None;
    }
    let info: Value = serde_json::from_slice(&std::fs::read(data.join("journal").join(format!("{key}.r.json"))).ok()?).ok()?;
    let o = info.as_object().filter(|o| !o.is_empty())?;
    let num = |v: Option<&Value>| -> Option<f64> { match v { Some(Value::Number(n)) => n.as_f64(), _ => None } };
    let t0 = num(o.get("t0"))?;
    let t1 = num(o.get("t1"))?;
    let n = match o.get("n") { Some(Value::Number(x)) if x.is_i64() => x.as_i64()?, _ => return None };
    let pnl = num(o.get("pnl"))?;
    let bal = match o.get("bal") { None | Some(Value::Null) => 0.0, v => num(v)? };
    let rows: Vec<f64> = match o.get("rows") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a.iter().map(|r| num(r.get("pnl"))).collect::<Option<Vec<_>>>()?,
        _ => return None,
    };
    let wl = if rows.is_empty() { String::new() } else { format!(" · {}승 {}패", rows.iter().filter(|p| **p > 0.0).count(), rows.iter().filter(|p| **p < 0.0).count()) };
    let mut out = vec![format!("{}~{} · {n}건{wl} · {}", kst(t0, "%H:%M"), kst(t1, "%H:%M"), pnl_txt(pnl, bal, false))];
    match o.get("lines") {
        None | Some(Value::Null) => {}
        Some(Value::Array(a)) => {
            for x in a.iter().skip(1) {
                out.push(x.as_str()?.to_string());
            }
        }
        _ => return None,
    }
    for (k, head) in [("good", "👍 잘한 것"), ("bad", "✋ 고칠 것")] {
        match o.get(k) {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) if s.is_empty() => {}
            Some(Value::String(s)) => out.push(format!("{head}: {s}")),
            _ => return None,
        }
    }
    Some(json!({"text": out.join("\n")}))
}

/// journal.zone_boxes (지금 · 기억 쓰기) - 매물대 · 횡보 · AM · BOB 상자
pub(crate) async fn zone_boxes_now(data: &Path, http: &reqwest::Client, aid: i64, g: &str, now: f64) -> Vec<Value> {
    let days = crate::zn::zones_days(data);
    let Ok(Ok(z)) = tokio::time::timeout(std::time::Duration::from_secs(90), crate::zn::compute(http, aid, g, now, days, false)).await else { return vec![] };
    boxes_of(&z)
}

/// journal.zone_boxes 의 상자 모양
fn boxes_of(z: &ZR) -> Vec<Value> {
    let mut boxes = vec![];
    for b in &z.boxes {
        boxes.push(json!({"t0": b.t0, "lo": b.lo, "hi": b.hi, "kind": if b.range { "range" } else { "box" }, "label": if b.range { "횡보" } else { "매물대" }}));
    }
    for (k, zs) in [("am", &z.am), ("bob", &z.bob)] {
        for q in zs.iter() {
            let up = q.side == 1;
            let kind = if k == "am" { if up { "am_r" } else { "am_s" } } else if up { "bob_u" } else { "bob_d" };
            let nm = if k == "am" { if up { "AM 저항" } else { "AM 지지" } } else if up { "BOB ▲" } else { "BOB ▼" };
            boxes.push(json!({"t0": q.t, "lo": q.lo, "hi": q.hi, "kind": kind, "news": q.news,
                              "label": format!("{nm}{} {}", if q.news { " 뉴스" } else { "" }, kst(q.t as f64, "%m/%d %H시"))}));
        }
    }
    boxes
}

/// journal.ob_boxes - 장마다 시가박스 (봉을 못 받으면 None)
pub(crate) async fn ob_boxes(http: &reqwest::Client, aid: i64, g: &str, t_from: f64, end: f64) -> Option<Vec<Value>> {
    let c1h = to_b(&crate::zn::candles(http, aid, g, "1h", t_from - 86400.0, end).await.ok()?);
    Some(opening_boxes(&c1h, t_from, end).into_iter().map(|(nm, ot, h, l)| {
        let color = match nm.as_str() { "아시아" => "#FFD54F", "유로" => "#29B6F6", "미장" => "#CE93D8", _ => C_OB };
        json!({"t0": ot as i64, "t1": (ot + 86400.0) as i64, "lo": l, "hi": h, "kind": "ob", "color": color, "label": format!("{nm} 시가박스")})
    }).collect())
}

/// 웹 GET /live/{계좌}/boxes (api/live_router.boxes) - 봉을 못 받으면 None → Python
pub async fn live_boxes(data: &Path, http: &reqwest::Client, aid: i64, g: &str, tf: &str, now: f64) -> Option<Value> {
    let mut out = zone_boxes_now(data, http, aid, g, now).await;
    let sec = crate::lsnap::TF.iter().find(|x| x.0 == tf).map(|x| x.2).unwrap_or(3600);
    out.extend(ob_boxes(http, aid, g, now - if sec < 3600 { 2.0 * 86400.0 } else { 86400.0 }, now).await?);
    let c1h = crate::zn::candles(http, aid, g, "1h", now - 12.0 * 86400.0, now).await.ok()?;
    let closed: Vec<crate::zn::Bar> = c1h.into_iter().filter(|c| ((c.t + 3600) as f64) <= now).collect();
    let lv: Vec<Value> = crate::zn::key_levels(&closed).into_iter().map(|(n, p)| json!({"name": n, "price": p})).collect();
    Some(json!({"group": g, "boxes": out, "levels": lv}))
}

/// journal._lead (1분봉 - _m1 로)
async fn lead_m1(data: &Path, http: &reqwest::Client, st: &Value, aid: i64, g: &str, end: f64, t_need: f64, now: f64) -> Option<Vec<B>> {
    let mut back = 125.0 * 60.0 * 1.3;
    let mut cs = vec![];
    for _ in 0..4 {
        cs = m1(data, http, st, aid, g, t_need - back, end, now).await?;
        if cs.iter().filter(|c| (c.t as f64) < t_need).count() >= 125 || back > 40.0 * 86400.0 {
            break;
        }
        back += 3.0 * 86400.0;
    }
    Some(cs)
}

/// 시기 차트 키 p_<시작일>_<끝일>_<계좌>_<종목> (날짜는 yyyymmdd) → (시작일, 끝일, 계좌, 종목)
pub fn period_key(key: &str) -> Option<(i64, i64, i64, String)> {
    let p: Vec<&str> = key.split('_').collect();
    if p.len() != 5 || p[0] != "p" || p[4].is_empty() || !p[4].chars().all(|c| c.is_ascii_lowercase()) {
        return None;
    }
    let day = |s: &str| if s.len() == 8 && all_digits(s) { parse_iso_day(&format!("{}-{}-{}", &s[..4], &s[4..6], &s[6..])) } else { None };
    let (a, b) = (day(p[1])?, day(p[2])?);
    let aid: i64 = if all_digits(p[3]) { p[3].parse().ok()? } else { return None };
    if b < a || b - a > RANK_MAX_DAYS {
        return None;
    }
    Some((a, b, aid, p[4].to_string()))
}

/// 시기 차트 봉 - 기간이 길면 굵은 봉으로 (1분봉은 1.5일 · 5분봉은 20일까지)
fn period_tf(tf: &str, span: f64) -> &'static str {
    let want = match tf { "1m" => 0, "5m" => 1, _ => 2 };
    let need = if span <= 1.5 * 86400.0 { 0 } else if span <= 20.0 * 86400.0 { 1 } else { 2 };
    ["1m", "5m", "1h"][want.max(need)]
}

/// 굵은 봉으로 최대 이익 · 최대 손실 (진입 봉 ~ 청산 봉)
fn excursion_tf(r: &Row, bars: &[B], sec: f64) -> (f64, f64) {
    let d = dir(&r.side);
    let hs: Vec<&B> = bars.iter().filter(|c| c.t as f64 + sec > r.open && c.t as f64 <= r.close).collect();
    if hs.is_empty() {
        return (0.0, 0.0);
    }
    let hi = hs.iter().map(|c| c.h).fold(f64::NEG_INFINITY, f64::max);
    let lo = hs.iter().map(|c| c.l).fold(f64::INFINITY, f64::min);
    let fav = if d > 0.0 { hi - r.po } else { r.po - lo };
    let adv = if d > 0.0 { r.po - lo } else { hi - r.po };
    (0.0f64.max(fav), 0.0f64.max(adv))
}

/// 📈 잘한 · 못한 시기 하나를 차트로 (GET /journal/chart/p_…) - 그 시기 그 종목의 거래 전부를 한 차트에
async fn period_chart(data: &Path, http: &reqwest::Client, key: &str, tf: &str, money: bool, now: f64) -> Result<Value, (u16, String)> {
    let Some((d0, d1, aid, g)) = period_key(key) else { return Err((404, "잘못된 요청".into())) };
    if !["1m", "5m", "1h"].contains(&tf) {
        return Err((404, "잘못된 요청".into()));
    }
    let st = crate::settings::get(data).map_err(|_| (500, "설정을 읽지 못했어요".to_string()))?;
    let mut sess_all: Vec<(i64, Vec<Tr>)> = vec![];
    for d in d0..=d1 {
        let (f, t) = day_range(d);
        let tr = trades_for(data, &st, f, t, Some(aid)).ok_or((500, "거래를 읽지 못했어요".to_string()))?;
        if let Some((_, ts)) = tr.into_iter().find(|x| x.0 == (aid, g.clone())) {
            for s_ in sessions(&ts) {
                sess_all.push((d, s_));
            }
        }
    }
    if sess_all.is_empty() {
        return Err((404, "이 시기에 그 종목 거래가 없어요 (거래가 바뀌었으면 목록을 새로 여세요)".into()));
    }
    let t0 = sess_all.iter().flat_map(|(_, s)| s.iter().map(|x| x.open)).fold(f64::INFINITY, f64::min);
    let t1 = sess_all.iter().flat_map(|(_, s)| s.iter().map(|x| x.close)).fold(f64::NEG_INFINITY, f64::max);
    let tf = period_tf(tf, t1 - t0);
    let sec = match tf { "1m" => 60.0, "5m" => 300.0, _ => 3600.0 };
    let pad = sec * 40.0;
    let end = now.min(t1 + pad);
    let fail = |e: String| (502, format!("MT5 봉을 받지 못했어요 - MT5 가 켜져 있는지 봐 주세요 ({})", e.chars().take(80).collect::<String>()));
    let cs: Vec<B> = if tf == "1m" {
        lead_m1(data, http, &st, aid, &g, end, t0 - pad, now).await.ok_or_else(|| fail("1분봉".into()))?
    } else {
        to_b(&lead(http, aid, &g, tf, end, t0 - pad, sec, None).await.map_err(fail)?)
    };
    let csz = point_of(&st, &g);
    let (mut out_rows, mut lines) = (vec![], vec![]);
    let (mut tot, mut tot_r, mut r_ok, mut wins, mut losses) = (0.0f64, 0.0f64, true, 0, 0);
    for (_, s_) in &sess_all {
        let mut rs = rows(s_);
        let rv = review(&g, s_, &mut rs, &[], csz, None, money);
        let mul = r_of(1.0, rv.bal);
        let pnl_s = fsum(s_.iter().map(|x| x.pnl));
        tot += pnl_s;
        match mul { Some(m) => tot_r += pnl_s * m, None => r_ok = false }
        let st0 = s_.iter().map(|x| x.open).fold(f64::INFINITY, f64::min);
        let w = rs.iter().filter(|r| r.pnl > 0.0).count();
        let l = rs.iter().filter(|r| r.pnl < 0.0).count();
        wins += w;
        losses += l;
        let first = out_rows.len() + 1;
        for r in rs.iter() {
            let (fav, adv) = if tf == "1m" { excursion(r, &cs) } else { excursion_tf(r, &cs, sec) };
            let pnl = crate::settings::py_round(r.pnl, 2);
            let pnl_v = if money { json!(pnl) } else { match mul { None => Value::Null, Some(x) => json!(crate::settings::py_round(pnl * x, 2)) } };
            out_rows.push(json!({"n": out_rows.len() + 1, "side": r.side, "vol": crate::settings::py_round(r.vol, 2), "cnt": r.n, "open": r.open.trunc() as i64, "close": r.close.trunc() as i64,
                                 "po": r.po, "pc": r.pc, "pnl": pnl_v, "pt": crate::settings::py_round((r.pc - r.po) * dir(&r.side), 2),
                                 "fav": crate::settings::py_round(fav, 2), "adv": crate::settings::py_round(adv, 2), "x": crate::settings::py_round(r.x, 1), "over": r.over}));
        }
        let nums = if out_rows.len() > first { format!("#{first}~#{}", out_rows.len()) } else { format!("#{first}") };
        let bad = rv.bad.filter(|b| !b.starts_with("묶음 손실"));
        lines.push(format!("{} {nums} · {}건 · {w}승 {l}패 · {}{}", kst(st0, "%m/%d %H:%M"), s_.len(), pnl_txt(pnl_s, rv.bal, money).split(" (").next().unwrap_or(""),
                           bad.map(|b| format!(" · 고칠 것: {b}")).unwrap_or_default()));
    }
    let sum = if money { format!("{}$", crate::live::fc(tot, 2, true)) } else if r_ok { format!("{:+.2}R", tot_r) } else { "R 생략 (잔고가 작은 묶음 있음)".into() };
    lines.insert(0, format!("이 시기 {} · 묶음 {}개 · 줄 {}개 · {wins}승 {losses}패 · 합계 {sum}", label_of(&g), sess_all.len(), out_rows.len()));
    let mut prev: Option<f64> = None;
    let mut candles = vec![];
    for c in &cs {
        let o = match c.o { Some(o) => Some(o), None => if prev.is_some() { prev } else { c.c } };
        candles.push(json!({"time": c.t, "open": o, "high": c.h, "low": c.l, "close": c.c}));
        prev = c.c;
    }
    let boxes = if tf == "1h" { vec![] } else { ob_boxes(http, aid, &g, t0 - 86400.0, end).await.unwrap_or_default() };
    Ok(json!({"group": g, "label": label_of(&g), "tf": tf, "digits": if g == "gold" || g == "oil" { 2 } else { 1 }, "boxes": boxes,
              "t0": t0.trunc() as i64, "t1": t1.trunc() as i64, "candles": candles, "trades": out_rows, "levels": [],
              "lines": lines, "good": Value::Null, "bad": Value::Null, "account": acc_names(data, aid).1, "bal": 0,
              "unit": if money { "$" } else { "R" }, "offline": false, "period": true}))
}

/// 웹 GET /journal/chart/{key}?tf=&money= (journal.chart_data) - Err((상태, 글)) · Ok(None) = Python 이 (봉을 못 받음)
pub async fn chart_json(data: &Path, http: &reqwest::Client, key: &str, tf: &str, money: bool, now: f64) -> Result<Option<Value>, (u16, String)> {
    if key.starts_with("p_") {
        return period_chart(data, http, key, tf, money, now).await.map(Some);
    }
    let Some((before, after, sec)) = (match tf { "1m" => Some((3.0 * 3600.0, 2.0 * 3600.0, 60.0)), "5m" => Some((14.0 * 3600.0, 8.0 * 3600.0, 300.0)), "1h" => Some((10.0 * 86400.0, 3.0 * 86400.0, 3600.0)), _ => None }) else {
        return Err((404, "잘못된 요청".into()));
    };
    if !key_ok(key) {
        return Err((404, "잘못된 요청".into()));
    }
    let Ok(st) = crate::settings::get(data) else { return Ok(None) };
    let p: Vec<&str> = key.split('_').collect();
    let ds = p[0];
    let (y, mo, d) = (ds[..4].parse::<i64>().unwrap_or(0), ds[4..6].parse::<i64>().unwrap_or(0), ds[6..].parse::<i64>().unwrap_or(0));
    if !(1..=12).contains(&mo) || d < 1 || y < 1 {
        return Ok(None);
    }
    let day = crate::lock::days_from_civil(y, mo, d);
    if crate::lock::civil_from_days(day) != (y, mo, d) {
        return Ok(None);                               // Python: 날짜 오류 (500)
    }
    let Ok(aid) = p[1].parse::<i64>() else { return Ok(None) };
    let g = p[2].to_string();
    let (f, t) = day_range(day);
    let Some(tr) = trades_for(data, &st, f, t, Some(aid).filter(|x| *x != 0)) else { return Ok(None) };
    let ts = tr.into_iter().find(|x| x.0 == (aid, g.clone())).map(|x| x.1).unwrap_or_default();
    let Some(sess) = sessions(&ts).into_iter().find(|s| sess_key(day, aid, &g, s) == key) else {
        return Err((404, "그 묶음을 찾지 못했어요 (거래가 바뀌었으면 목록을 새로 여세요)".into()));
    };
    let t0 = sess.iter().map(|x| x.open).fold(f64::INFINITY, f64::min);
    let t1 = sess.iter().map(|x| x.close).fold(f64::NEG_INFINITY, f64::max);
    let end = now.min(t1 + after);
    let cs: Vec<B> = if tf == "1m" {
        match lead_m1(data, http, &st, aid, &g, end, t0 - before, now).await { Some(v) => v, None => return Ok(None) }
    } else {
        match lead(http, aid, &g, tf, end, t0 - before, sec, None).await { Ok(v) => to_b(&v), Err(_) => return Ok(None) }
    };
    let mut mm: Vec<B> = if tf == "1m" { cs.clone() } else { vec![] };
    if mm.is_empty() {
        match m1(data, http, &st, aid, &g, t0 - 120.0, t1 + 60.0, now).await { Some(v) => mm = v, None => return Ok(None) }
    }
    let Ok(c1h) = crate::zn::candles(http, aid, &g, "1h", t0 - 12.0 * 86400.0, t0).await else { return Ok(None) };
    let h_before: Vec<Bar> = c1h.into_iter().filter(|c| ((c.t + 3600) as f64) <= t0).collect();
    let lv = if h_before.is_empty() { vec![] } else { crate::zn::key_levels(&h_before) };
    let csz = point_of(&st, &g);
    let mut rs = rows(&sess);
    let base: &[B] = if mm.is_empty() { &cs } else { &mm };
    let rv = review(&g, &sess, &mut rs, base, csz, None, money);
    let rvb = r_of(1.0, rv.bal);
    let mut out_rows = vec![];
    for (k, r) in rs.iter().enumerate() {
        let (fav, adv) = excursion(r, base);
        let pnl = crate::settings::py_round(r.pnl, 2);
        let pnl_v = if money { json!(pnl) } else { match rvb { None => Value::Null, Some(x) => json!(crate::settings::py_round(pnl * x, 2)) } };
        out_rows.push(json!({"n": k + 1, "side": r.side, "vol": crate::settings::py_round(r.vol, 2), "cnt": r.n, "open": r.open.trunc() as i64, "close": r.close.trunc() as i64,
                             "po": r.po, "pc": r.pc, "pnl": pnl_v, "pt": crate::settings::py_round((r.pc - r.po) * dir(&r.side), 2),
                             "fav": crate::settings::py_round(fav, 2), "adv": crate::settings::py_round(adv, 2), "x": crate::settings::py_round(r.x, 1), "over": r.over}));
    }
    let mut prev: Option<f64> = None;
    let mut candles = vec![];
    for c in &cs {
        let o = match c.o { Some(o) => Some(o), None => if prev.is_some() { prev } else { c.c } };
        candles.push(json!({"time": c.t, "open": o, "high": c.h, "low": c.l, "close": c.c}));
        prev = c.c;
    }
    let days = crate::zn::zones_days(data);
    let mut boxes = match tokio::time::timeout(std::time::Duration::from_secs(90), crate::zn::compute_c(http, aid, &g, t0, days, false, false)).await {
        Ok(Ok(z)) => boxes_of(&z),
        _ => vec![],
    };
    match ob_boxes(http, aid, &g, if tf == "1h" { t0 - 86400.0 } else { t0 - before }, end).await {
        Some(b) => boxes.extend(b),
        None => return Ok(None),
    }
    let bal = if rv.bal != 0.0 { json!(rv.bal) } else { json!(0) };
    Ok(Some(json!({"group": g, "label": label_of(&g), "tf": tf, "digits": if g == "gold" || g == "oil" { 2 } else { 1 }, "boxes": boxes,
                   "t0": t0.trunc() as i64, "t1": t1.trunc() as i64, "candles": candles, "trades": out_rows,
                   "levels": lv.into_iter().map(|(n, p)| json!({"name": n, "price": p})).collect::<Vec<_>>(),
                   "lines": rv.lines, "good": rv.good, "bad": rv.bad, "account": acc_names(data, aid).0, "bal": bal,
                   "unit": if money { "$" } else { "R" }, "offline": false})))
}

/// 📒 /일지 나쁜순 번호 버튼 jr:<key> → 그 묶음 그림 (journal.send_key) - 다시 그려서 이 대화로
pub async fn send_key(data: &Path, http: &reqwest::Client, tg: &reqwest::Client, base: &str, token: &str, cid: &str, key: &str) {
    let say = |t: String| async move { crate::tg::send(tg, base, token, cid, &t, None).await; };
    if !key_ok(key) {
        say("⚠️ 그림을 찾지 못했어요 (오래된 버튼)".into()).await;
        return;
    }
    let p: Vec<&str> = key.split('_').collect();
    let (y, m, d): (i64, i64, i64) = (p[0][..4].parse().unwrap_or(0), p[0][4..6].parse().unwrap_or(0), p[0][6..8].parse().unwrap_or(0));
    let day = crate::lock::days_from_civil(y, m, d);
    let aid: i64 = p[1].parse().unwrap_or(0);
    let g = p[2].to_string();
    let Ok(st) = crate::settings::get(data) else { return };
    let (f, t) = day_range(day);
    let found = trades_for(data, &st, f, t, Some(aid)).and_then(|tr| {
        tr.into_iter().filter(|((a, gg), _)| *a == aid && *gg == g).flat_map(|(_, ts)| sessions(&ts)).find(|s| sess_key(day, aid, &g, s) == key)
    });
    let Some(sess) = found else {
        say("⚠️ 그 묶음을 찾지 못했어요 (거래가 바뀌었을 수 있어요). /일지 나쁜순 으로 다시 해 주세요.".into()).await;
        return;
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    match build_session(data, http, &st, aid, &g, &sess, now).await {
        Ok((Some(png), msg, _)) => {
            let cap: String = msg.chars().take(1000).collect();
            let Ok(part) = reqwest::multipart::Part::bytes(png).file_name("journal.png").mime_str("image/png") else { return };
            let form = reqwest::multipart::Form::new().text("chat_id", cid.to_string()).text("caption", cap).part("photo", part);
            let ok = match tg.post(format!("{base}/bot{token}/sendPhoto")).multipart(form).timeout(std::time::Duration::from_secs(60)).send().await {
                Ok(r) => r.json::<Value>().await.ok().map(|v| crate::pyfmt::truthy(v.get("ok"))).unwrap_or(false),
                Err(_) => false,
            };
            if !ok {
                say("⚠️ 그림을 보내지 못했어요".into()).await;
            }
        }
        Ok((None, msg, _)) => say(msg).await,
        Err(e) => say(format!("⚠️ 그림을 그리지 못했어요: {}", e.chars().take(200).collect::<String>())).await,
    }
}

#[cfg(test)]
mod period_tests {
    use super::{period_key, period_tf, zigzag};

    #[test]
    fn pkey() {
        assert!(period_key("p_20261201_20261210_1_nasdaq").is_some());
        assert_eq!(period_key("p_20261201_20261210_2_gold").map(|x| (x.1 - x.0, x.2, x.3)), Some((9, 2, "gold".to_string())));
        assert!(period_key("p_20261210_20261201_1_nasdaq").is_none());
        assert!(period_key("p_20261301_20261310_1_nasdaq").is_none());
        assert!(period_key("p_20261201_20261210_x_nasdaq").is_none());
        assert!(period_key("p_20261201_20261210_1_Nas").is_none());
        assert!(period_key("20261201_1_nasdaq_1_2_3").is_none());
    }

    #[test]
    fn ptf() {
        assert_eq!(period_tf("1m", 3600.0), "1m");
        assert_eq!(period_tf("1m", 3.0 * 86400.0), "5m");
        assert_eq!(period_tf("5m", 30.0 * 86400.0), "1h");
        assert_eq!(period_tf("1h", 3600.0), "1h");
    }

    fn legs(c: &[f64], thr: f64) -> Vec<(bool, usize, usize, bool)> {
        zigzag(c, thr).iter().map(|l| (l.good, l.a, l.b, l.ongoing)).collect()
    }

    #[test]
    fn up_down_up() {
        // 0 → 15 오름 · 15 → 3 내림 · 3 → 20 오름 (지금도 오르는 중)
        let c = [0.0, 5.0, 10.0, 15.0, 8.0, 3.0, 6.0, 12.0, 20.0];
        assert_eq!(legs(&c, 6.0), vec![(true, 0, 3, false), (false, 3, 5, false), (true, 5, 8, true)]);
    }

    #[test]
    fn small_wiggles_ignored() {
        // 작은 흔들림(2)은 무시 - 크게 한 번 내림
        let c = [0.0, 1.0, -1.0, 0.5, -1.5, -10.0, -9.0, -12.0];
        assert_eq!(legs(&c, 5.0), vec![(false, 0, 7, true)]);
    }

    #[test]
    fn down_first_then_up() {
        let c = [0.0, -8.0, -4.0, 6.0, 4.0];
        assert_eq!(legs(&c, 5.0), vec![(false, 0, 1, false), (true, 1, 3, false)]);
    }

    #[test]
    fn empty_and_flat() {
        assert!(legs(&[0.0], 1.0).is_empty());
        assert!(legs(&[0.0, 0.0, 0.0], 1.0).is_empty());
    }
}
