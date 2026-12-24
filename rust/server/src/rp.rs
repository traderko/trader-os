//! 📅 텔레그램 /손익 (/pnl) · /통계 (/stats) · 버튼 rp:<p|s>:<기간>:<계좌> (services/telegram_report.py 와 같은 글)
//!   하루 = 거래일 (뉴욕 18:00 에 바뀜) · 순손익 = 손익 + 수수료 · 계좌: 잠금을 켠 계좌 (없으면 보관 안 한 계좌)
//!   조금이라도 애매하면 None → Python 이 원래대로

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

const US: i64 = 1_000_000;
const KST: i64 = 9 * 3600;
const WEEK: [&str; 7] = ["월", "화", "수", "목", "금", "토", "일"];
const PERIODS: [(&str, &str); 6] = [("d0", "오늘"), ("d1", "어제"), ("w0", "이번 주"), ("w1", "지난주"), ("m0", "이번 달"), ("m1", "지난달")];
const R_MIN_BAL: f64 = 50.0;

fn reason_kr(r: &str) -> Option<&'static str> {
    Some(match r { "sl" => "SL", "tp" => "TP", "manual" => "직접", "auto" => "자동", "stopout" => "강제", "lock" => "잠금", "loss_limit" => "손실한도", _ => return None })
}

fn pname(c: &str) -> &'static str {
    PERIODS.iter().find(|x| x.0 == c).map(|x| x.1).unwrap_or("")
}

fn boff(t: i64) -> i64 {
    crate::lock::broker_off(t * US) / US
}

/// 거래일 (날짜 번호) - 뉴욕 + 6시간의 날짜
fn tday(t: i64) -> i64 {
    (t + boff(t) - 7 * 3600 + 6 * 3600).div_euclid(86400)
}

/// 그 날짜 뉴욕 18:00 (유닉스 초)
fn ny18(day: i64) -> i64 {
    let guess = day * 86400 + 22 * 3600;
    day * 86400 + 18 * 3600 - (boff(guess) - 7 * 3600)
}

fn period_range(code: &str, now: i64) -> (i64, i64) {
    let today = tday(now);
    let wd = crate::lock::weekday;
    match code {
        "d1" => {
            let mut d = today - 1;
            if wd(d) >= 5 {
                d -= wd(d) - 4;
            }
            (d, d)
        }
        "w0" | "w1" => {
            let mon = today - wd(today) - if code == "w1" { 7 } else { 0 };
            (mon, mon + 6)
        }
        "m0" | "m1" => {
            let (y, m, _) = crate::lock::civil_from_days(today);
            let (y, m) = if code == "m1" { if m == 1 { (y - 1, 12) } else { (y, m - 1) } } else { (y, m) };
            let first = crate::lock::days_from_civil(y, m, 1);
            let nxt = if m == 12 { crate::lock::days_from_civil(y + 1, 1, 1) } else { crate::lock::days_from_civil(y, m + 1, 1) };
            (first, nxt - 1)
        }
        _ => (today, today),
    }
}

fn sql_dt(t: i64) -> String {
    let (y, m, d) = crate::lock::civil_from_days(t.div_euclid(86400));
    let r = t.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.000000", r / 3600, r % 3600 / 60, r % 60)
}

fn fc(v: f64, d: usize) -> String {
    crate::live::fc(v, d, false)
}

fn s2(v: f64) -> String {
    format!("{}{}", if v > 0.0 { "+" } else { "" }, fc(v, 2))
}

fn dot(v: f64) -> &'static str {
    if v > 0.0 { "🟢" } else if v < 0.0 { "🔴" } else { "⚪" }
}

fn dur(sec: f64) -> String {
    let s = sec.trunc() as i64;
    if s < 3600 {
        format!("{}분", s.div_euclid(60))
    } else if s < 86400 {
        format!("{}시간 {}분", s / 3600, s % 3600 / 60)
    } else {
        format!("{}일 {}시간", s / 86400, s % 86400 / 3600)
    }
}

fn sp(v: f64, d: usize) -> String {
    let t = format!("{:.*}", d, v);
    if t.starts_with('-') { t } else { format!("+{t}") }
}

fn esc(s: &str) -> String {
    crate::et::esc(s)
}

fn fsum(xs: impl IntoIterator<Item = f64>) -> f64 {
    crate::live::fsum(xs)
}

#[derive(Clone)]
struct T {
    id: i64,
    aid: i64,
    sym: String,
    pos: String,
    vol: Option<f64>,
    profit: Option<f64>,
    fee: Option<f64>,
    open: Option<i64>,
    close: i64,
    close_f: f64,
    open_f: Option<f64>,
    reason: String,
    bal: Option<f64>,
}

impl T {
    fn net(&self) -> f64 {
        self.profit.unwrap_or(0.0) + self.fee.unwrap_or(0.0)
    }
    fn r(&self) -> Option<f64> {
        match self.bal { Some(b) if b != 0.0 && b >= R_MIN_BAL => Some(self.net() / (b * 0.01)), _ => None }
    }
}

struct B {
    n: usize,
    net: f64,
    profit: f64,
    fee: f64,
    wins: usize,
    losses: usize,
    wr: f64,
    pf: Option<f64>,
    aw: f64,
    al: f64,
    rr: Option<f64>,
    exp: f64,
    lots: f64,
    mdd: f64,
    streak: i64,
    best: f64,
    worst: f64,
}

fn basic(ts: &[&T]) -> B {
    let nets: Vec<f64> = ts.iter().map(|t| t.net()).collect();
    let wins: Vec<f64> = nets.iter().copied().filter(|v| *v > 0.0).collect();
    let losses: Vec<f64> = nets.iter().copied().filter(|v| *v < 0.0).collect();
    let (gw, gl) = (fsum(wins.iter().copied()), -fsum(losses.iter().copied()));
    let (mut peak, mut run, mut mdd) = (0.0f64, 0.0f64, 0.0f64);
    let (mut streak, mut ms) = (0i64, 0i64);
    for v in &nets {
        run += v;
        peak = peak.max(run);
        mdd = mdd.max(peak - run);
        streak = if *v < 0.0 { streak + 1 } else { 0 };
        ms = ms.max(streak);
    }
    let aw = if wins.is_empty() { 0.0 } else { gw / wins.len() as f64 };
    let al = if losses.is_empty() { 0.0 } else { gl / losses.len() as f64 };
    let n = ts.len();
    let net = fsum(nets.iter().copied());
    B {
        n, net, profit: fsum(ts.iter().map(|t| t.profit.unwrap_or(0.0))), fee: fsum(ts.iter().map(|t| t.fee.unwrap_or(0.0))),
        wins: wins.len(), losses: losses.len(), wr: if n > 0 { wins.len() as f64 / n as f64 * 100.0 } else { 0.0 },
        pf: if gl != 0.0 { Some(gw / gl) } else { None }, aw, al, rr: if al != 0.0 { Some(aw / al) } else { None },
        exp: if n > 0 { net / n as f64 } else { 0.0 }, lots: fsum(ts.iter().map(|t| t.vol.unwrap_or(0.0))), mdd, streak: ms,
        best: nets.iter().copied().fold(None::<f64>, |m, x| Some(m.map_or(x, |m| if x > m { x } else { m }))).unwrap_or(0.0),
        worst: nets.iter().copied().fold(None::<f64>, |m, x| Some(m.map_or(x, |m| if x < m { x } else { m }))).unwrap_or(0.0),
    }
}

struct Ctx {
    st: Value,
    accs: Vec<(i64, String)>,
    ts: Vec<T>,
    d0: i64,
    d1: i64,
    start: i64,
    end: i64,
}

fn parse_t(s: &str) -> Option<(i64, f64)> {
    let us = crate::lock::parse_kst(s)? + KST * US;
    Some((us.div_euclid(US), us as f64 / 1e6))
}

fn load(data: &Path, code: &str, acc: i64, now: i64) -> Option<Ctx> {
    let st = crate::settings::get(data).ok()?;
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(10)).ok()?;
    let q = |sql: &str| -> Option<Vec<(i64, Option<String>)>> {
        let mut q = c.prepare(sql).ok()?;
        let v = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<rusqlite::Result<_>>().ok()?;
        Some(v)
    };
    let mut accs = q("SELECT id, account_number FROM accounts WHERE lock_enabled = 1 ORDER BY id")?;
    if accs.is_empty() {
        accs = q("SELECT id, account_number FROM accounts WHERE archived = 0 ORDER BY id")?;
    }
    if accs.iter().any(|a| a.1.is_none()) {
        return None;
    }
    let accs: Vec<(i64, String)> = accs.into_iter().map(|(i, n)| (i, n.unwrap())).collect();
    let (d0, d1) = period_range(code, now);
    let (start, end) = (ny18(d0 - 1), ny18(d1));
    let mut ids: Vec<i64> = accs.iter().filter(|a| acc == 0 || a.0 == acc).map(|a| a.0).collect();
    if ids.is_empty() {
        ids = accs.iter().map(|a| a.0).collect();
    }
    let list = if ids.is_empty() { "(NULL)".to_string() } else { format!("({})", ids.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",")) };
    let mut tq = c.prepare(&format!("SELECT id, account_id, symbol, position, volume, profit, commission, open_time, close_time, close_reason, balance_before \
        FROM trades WHERE account_id IN {list} AND close_time IS NOT NULL AND close_time >= ? AND close_time < ? ORDER BY close_time")).ok()?;
    type Row = (i64, Option<i64>, Option<String>, Option<String>, Option<f64>, Option<f64>, Option<f64>, Option<String>, String, Option<String>, Option<f64>);
    let rows: Vec<Row> = match tq.query_map(rusqlite::params![sql_dt(start), sql_dt(end)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?)))
        .and_then(|x| x.collect::<rusqlite::Result<_>>()) { Ok(v) => v, Err(e) => { eprintln!("[rs report] 거래 읽기 실패: {e} - Python 에게"); return None } };
    let mut ts = vec![];
    for (id, aid, sym, pos, vol, profit, fee, ot, ct, reason, bal) in rows {
        let (close, close_f) = parse_t(&ct)?;
        let (open, open_f) = match ot { Some(o) => { let (a, b) = parse_t(&o)?; (Some(a), Some(b)) } None => (None, None) };
        ts.push(T { id, aid: aid?, sym: sym?, pos: pos.unwrap_or_default(), vol, profit, fee, open, close, close_f, open_f, reason: reason.unwrap_or_default(), bal });
    }
    Some(Ctx { st, accs, ts, d0, d1, start, end })
}

fn sym_label(st: &Value, sym: &str) -> String {
    match crate::syms::group_of(st, sym) { Some(k) => crate::zn::label(st, &k), None => sym.to_string() }
}

fn title(code: &str, d0: i64, d1: i64) -> String {
    let (_, m0, dd0) = crate::lock::civil_from_days(d0);
    if d0 == d1 {
        return format!("{} {m0}/{dd0}({})", pname(code), WEEK[crate::lock::weekday(d0) as usize]);
    }
    let (_, m1, dd1) = crate::lock::civil_from_days(d1);
    format!("{} {m0}/{dd0}~{m1}/{dd1}", pname(code))
}

fn acc_name(accs: &[(i64, String)], acc: i64) -> String {
    if acc == 0 {
        return if accs.len() > 1 { "전체 계좌".into() } else { accs.first().map(|a| a.1.clone()).unwrap_or_default() };
    }
    accs.iter().find(|a| a.0 == acc).map(|a| a.1.clone()).unwrap_or_else(|| acc.to_string())
}

fn markup(view: &str, code: &str, acc: i64, accs: &[(i64, String)]) -> Value {
    let mut kb: Vec<Value> = vec![];
    let mut row = vec![];
    for (c, name) in PERIODS {
        row.push(json!({"text": format!("{}{name}", if c == code { "• " } else { "" }), "callback_data": format!("rp:{view}:{c}:{acc}")}));
        if row.len() == 3 {
            kb.push(Value::Array(std::mem::take(&mut row)));
        }
    }
    if accs.len() > 1 {
        let mut r = vec![json!({"text": format!("{}전체", if acc == 0 { "• " } else { "" }), "callback_data": format!("rp:{view}:{code}:0")})];
        for a in accs.iter().take(4) {
            let ch: Vec<char> = a.1.chars().collect();
            let tail: String = ch[ch.len().saturating_sub(4)..].iter().collect();
            r.push(json!({"text": format!("{}{tail}", if acc == a.0 { "• " } else { "" }), "callback_data": format!("rp:{view}:{code}:{}", a.0)}));
        }
        kb.push(Value::Array(r));
    }
    let other = if view == "p" { ("s", "📊 통계") } else { ("p", "📅 손익") };
    kb.push(json!([{"text": "🔄 새로고침", "callback_data": format!("rp:{view}:{code}:{acc}")}, {"text": other.1, "callback_data": format!("rp:{}:{code}:{acc}", other.0)}]));
    json!({"inline_keyboard": kb})
}

/// tg_text.cut (4000자 · 서식 태그 닫기)
pub(crate) fn cut(text: &str) -> String {
    cut_n(text, 4000)
}

#[allow(non_snake_case)]
pub(crate) fn cut_n(text: &str, limit: usize) -> String {
    let LIMIT = limit;
    let more = "\n… (길어서 여기까지)";
    let ch: Vec<char> = text.chars().collect();
    if ch.len() <= LIMIT {
        return text.to_string();
    }
    let room = LIMIT - more.chars().count() - 40;
    let mut head: Vec<char> = ch[..room].to_vec();
    let hs: String = head.iter().collect();
    if let Some(b) = hs.rfind('\n') {
        let nl = hs[..b].chars().count();
        if nl > room / 2 {
            head.truncate(nl);
        }
    }
    let hs: String = head.iter().collect();
    if let Some(b) = hs.rfind('&') {
        if !hs[b..].contains(';') {
            head.truncate(hs[..b].chars().count());
        }
    }
    let hs: String = head.iter().collect();
    if let Some(b) = hs.rfind('<') {
        if !hs[b..].contains('>') {
            head.truncate(hs[..b].chars().count());
        }
    }
    let hs: String = head.iter().collect();
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"(?i)<(/?)(b|i|u|s|code|pre|a)(?:\s[^>]*)?>").unwrap());
    let mut stack: Vec<String> = vec![];
    for m in re.captures_iter(&hs) {
        let name = m[2].to_lowercase();
        if !m[1].is_empty() {
            if stack.contains(&name) {
                while let Some(x) = stack.pop() {
                    if x == name {
                        break;
                    }
                }
            }
        } else {
            stack.push(name);
        }
    }
    let close: String = stack.iter().rev().map(|t| format!("</{t}>")).collect();
    hs + &close + more
}

fn fx_suffix(st: &Value, v: f64) -> String {
    crate::live::Fx { rate: crate::fx::rate().map(|x| x.0), krw: crate::pyfmt::truthy(st["display"].get("krw")), bal: false, sltp_raw: false }.suffix(v, true)
}

async fn withdraw_lines(data: &Path, http: &reqwest::Client, accs: &[&(i64, String)]) -> Vec<String> {
    let mut out = vec![];
    for a in accs {
        if a.1.trim().parse::<i64>().is_err() {
            continue;
        }
        let Some(r) = crate::withdraw::rule(data, http, a.0).await else { continue };
        let f = |k: &str| r.get(k).and_then(|x| x.as_f64());
        let (Some(w), Some(np), Some(pct)) = (f("withdrawable"), f("net_profit"), f("pct")) else { continue };
        let reset = match r.get("reset") {
            Some(x) if crate::pyfmt::truthy(Some(x)) => {
                let Some(t) = x.get("time").and_then(|t| t.as_str()).filter(|t| t.ends_with("+09:00")).and_then(crate::lock::parse_kst) else { continue };
                let k = t / US + KST;
                format!("{:02}:{:02} 재입금 뒤 순수익", k.rem_euclid(86400) / 3600, k.rem_euclid(3600) / 60)
            }
            _ => "오늘 순수익".into(),
        };
        let mut line = format!("💸 출금 가능 <b>{}</b> ({reset} {}의 {}%", fc(w, 2), s2(np), crate::pyfmt::g(pct));
        if crate::pyfmt::truthy(r.get("withdrawal_total")) {
            line += &format!(" - 출금 {}", fc(f("withdrawal_total").unwrap_or(0.0), 2));
        }
        line += ")";
        if crate::pyfmt::truthy(r.get("over")) {
            line += &format!(" ⚠️ {} 초과 출금", fc(f("over").unwrap_or(0.0), 2));
        }
        if accs.len() > 1 {
            line = format!("{} {line}", esc(&a.1));
        }
        out.push(line);
    }
    out
}

fn side_kr(p: &str) -> &'static str {
    let l = p.to_lowercase();
    if l == "buy" || l == "0" { "매수" } else { "매도" }
}

fn hm(t: i64) -> String {
    let k = t + KST;
    format!("{:02}:{:02}", k.rem_euclid(86400) / 3600, k.rem_euclid(3600) / 60)
}

fn mdhm(t: i64) -> String {
    let k = t + KST;
    let (_, m, d) = crate::lock::civil_from_days(k.div_euclid(86400));
    format!("{m:02}/{d:02} {}", hm(t))
}

/// 넣은 순서를 지키는 묶기
fn group_by<'a>(ts: &'a [T], f: impl Fn(&T) -> String) -> Vec<(String, Vec<&'a T>)> {
    let mut out: Vec<(String, Vec<&T>)> = vec![];
    let mut idx: HashMap<String, usize> = HashMap::new();
    for t in ts {
        let k = f(t);
        match idx.get(&k) {
            Some(i) => out[*i].1.push(t),
            None => {
                idx.insert(k.clone(), out.len());
                out.push((k, vec![t]));
            }
        }
    }
    out
}

async fn pnl(data: &Path, http: &reqwest::Client, code: &str, acc: i64, now: i64) -> Option<(String, Value)> {
    let c = load(data, code, acc, now)?;
    let all: Vec<&T> = c.ts.iter().collect();
    let b = basic(&all);
    let mut l = vec![format!("📅 <b>손익</b> · {} · {}", title(code, c.d0, c.d1), esc(&acc_name(&c.accs, acc))), String::new()];
    if c.ts.is_empty() {
        l.push("청산된 거래가 없습니다.".into());
    } else {
        l.push(format!("{} 순손익 <b>{}</b>{}  (손익 {} · 수수료 {})", dot(b.net), s2(b.net), fx_suffix(&c.st, b.net), s2(b.profit), fc(b.fee, 2)));
        l.push(format!("거래 {}건 · 승 {} 패 {} · 승률 {:.0}% · {:.2}랏", b.n, b.wins, b.losses, b.wr, b.lots));
        let pf = match b.pf { None if b.wins > 0 => "∞".into(), None => "-".into(), Some(p) => format!("{p:.2}") };
        l.push(format!("PF {pf} · 평균 이익 {} · 평균 손실 {}", if b.wins > 0 { fc(b.aw, 2) } else { "-".into() }, if b.losses > 0 { format!("-{}", fc(b.al, 2)) } else { "-".into() }));
    }
    if code == "d0" {
        let shown: Vec<&(i64, String)> = c.accs.iter().filter(|a| acc == 0 || a.0 == acc).collect();
        let wl = if shown.is_empty() { vec![] } else { withdraw_lines(data, http, &shown).await };
        if !wl.is_empty() {
            l.push(String::new());
            l.extend(wl);
        }
    }
    if !c.ts.is_empty() {
        let mut aids: Vec<i64> = c.ts.iter().map(|t| t.aid).collect();
        aids.sort();
        aids.dedup();
        if acc == 0 && aids.len() > 1 {
            l.push(String::new());
            l.push("<b>계좌별</b>".into());
            for aid in aids {
                let g: Vec<&T> = c.ts.iter().filter(|t| t.aid == aid).collect();
                let bb = basic(&g);
                let num = c.accs.iter().find(|a| a.0 == aid).map(|a| a.1.clone()).unwrap_or_else(|| aid.to_string());
                l.push(format!("{} {}  {} · {}건 {:.0}%", dot(bb.net), esc(&num), s2(bb.net), bb.n, bb.wr));
            }
        }
        let mut by = group_by(&c.ts, |t| sym_label(&c.st, &t.sym));
        by.sort_by(|a, b| { let f = |g: &Vec<&T>| -fsum(g.iter().map(|t| t.net())).abs(); f(&a.1).partial_cmp(&f(&b.1)).unwrap_or(std::cmp::Ordering::Equal) });
        l.push(String::new());
        l.push("<b>종목별</b>".into());
        for (k, g) in &by {
            let bb = basic(g);
            l.push(format!("{} {}  {} · {}건 {:.0}%", dot(bb.net), esc(k), s2(bb.net), bb.n, bb.wr));
        }
        if c.d0 != c.d1 {
            let days = group_by(&c.ts, |t| tday(t.close).to_string());
            l.push(String::new());
            l.push("<b>일별</b>".into());
            let mut ks: Vec<&(String, Vec<&T>)> = days.iter().collect();
            ks.sort_by(|a, b| b.0.parse::<i64>().unwrap_or(0).cmp(&a.0.parse::<i64>().unwrap_or(0)));
            for (d, g) in ks {
                let d: i64 = d.parse().ok()?;
                let bb = basic(g);
                let (_, m, dd) = crate::lock::civil_from_days(d);
                l.push(format!("{} {m:02}.{dd:02}({})  {} · {}건", dot(bb.net), WEEK[crate::lock::weekday(d) as usize], s2(bb.net), bb.n));
            }
            let wd: Vec<f64> = days.iter().map(|(_, g)| basic(g).net).collect();
            let mx = wd.iter().copied().fold(f64::MIN, f64::max);
            let mn = wd.iter().copied().fold(f64::MAX, f64::min);
            l.push(format!("이긴 날 {} · 진 날 {} · 최고 {} · 최저 {}", wd.iter().filter(|v| **v > 0.0).count(), wd.iter().filter(|v| **v < 0.0).count(), s2(mx), s2(mn)));
        } else {
            l.push(String::new());
            l.push("<b>거래</b>".into());
            for t in c.ts.iter().rev().take(15) {
                let why = reason_kr(&t.reason).map(|w| format!(" · {w}")).unwrap_or_default();
                l.push(format!("{} {} {} {} {}랏  {}{why}", dot(t.net()), hm(t.close), esc(&sym_label(&c.st, &t.sym)), side_kr(&t.pos), crate::pyfmt::g(t.vol.unwrap_or(0.0)), s2(t.net())));
            }
            if c.ts.len() > 15 {
                l.push(format!("… 외 {}건 (웹 거래내역에서 전체)", c.ts.len() - 15));
            }
        }
    }
    Some((cut(&l.join("\n")), markup("p", code, acc, &c.accs)))
}

fn rtxt(g: &[&T]) -> String {
    let rs: Vec<f64> = g.iter().filter_map(|t| t.r()).collect();
    if rs.is_empty() { String::new() } else { format!(" · <b>{}R</b> 평균 {}R", sp(fsum(rs.iter().copied()), 1), sp(fsum(rs.iter().copied()) / rs.len() as f64, 2)) }
}

fn bucket_lines(groups: &[(String, Vec<&T>)], order: Option<Vec<String>>) -> Vec<String> {
    let keys: Vec<String> = match order {
        Some(o) => o,
        None => {
            let mut k: Vec<(String, f64)> = groups.iter().map(|(k, g)| (k.clone(), -basic(g).net)).collect();
            k.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            k.into_iter().map(|x| x.0).collect()
        }
    };
    let mut out = vec![];
    for k in keys {
        let Some((_, g)) = groups.iter().find(|x| x.0 == k) else { continue };
        let b = basic(g);
        let rs: Vec<f64> = g.iter().filter_map(|t| t.r()).collect();
        let d = if rs.is_empty() { b.net } else { fsum(rs.iter().copied()) };
        out.push(format!("{} {}  {}건 {:.0}%{} · {}", dot(d), esc(&k), b.n, b.wr, rtxt(g), s2(b.net)));
    }
    out
}

fn entry_tags(data: &Path, ids: &[i64]) -> Option<HashMap<i64, Vec<String>>> {
    let mut out: HashMap<i64, Vec<String>> = HashMap::new();
    if ids.is_empty() {
        return Some(out);
    }
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let list = ids.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",");
    let mut q = c.prepare(&format!("SELECT trade_tag_map.trade_id, trade_tags.name, trade_tag_map.auto FROM trade_tag_map JOIN trade_tags ON trade_tags.id = trade_tag_map.tag_id \
                                    WHERE trade_tag_map.trade_id IN ({list}) AND trade_tags.type = 'entry'")).ok()?;
    let rows: Vec<(i64, Option<String>, Option<i64>)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?.collect::<rusqlite::Result<_>>().ok()?;
    for (tid, name, auto) in rows {
        out.entry(tid).or_default().push(name? + if auto.unwrap_or(0) != 0 { "❔" } else { "" });
    }
    Some(out)
}

fn session_of(st: &Value, t: &T) -> Option<String> {
    let o = t.open?;
    let w = o + boff(o);
    let m = w.rem_euclid(86400) / 60;
    for s in st["lock"]["sessions"].as_array().cloned().unwrap_or_default() {
        let a = s.get("start_min").and_then(|x| x.as_i64()).unwrap_or(0);
        let b = s.get("end_min").and_then(|x| x.as_i64()).unwrap_or(0);
        if if a <= b { a <= m && m < b } else { m >= a || m < b } {
            return Some(match s.get("name") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::settings::py_str(v), _ => crate::settings::py_str(s.get("id")?) });
        }
    }
    let kh = (o + KST).rem_euclid(86400) / 3600;
    Some((if (16..21).contains(&kh) { "유럽장 시간" } else if kh >= 21 || kh < 6 { "미국장 시간" } else { "그 밖" }).into())
}

fn hold_bucket(t: &T) -> String {
    let Some(o) = t.open_f else { return "?".into() };
    let s = t.close_f - o;
    (if s < 300.0 { "5분 미만" } else if s < 1800.0 { "5~30분" } else if s < 7200.0 { "30분~2시간" } else if s < 86400.0 { "2시간~1일" } else { "1일 이상" }).into()
}

fn stats(data: &Path, code: &str, acc: i64, now: i64) -> Option<(String, Value)> {
    let c = load(data, code, acc, now)?;
    let all: Vec<&T> = c.ts.iter().collect();
    let b = basic(&all);
    let mut l = vec![format!("📊 <b>통계</b> · {} · {}", title(code, c.d0, c.d1), esc(&acc_name(&c.accs, acc))), String::new()];
    if c.ts.is_empty() {
        l.push("청산된 거래가 없습니다.".into());
        return Some((l.join("\n"), markup("s", code, acc, &c.accs)));
    }
    if c.ts.iter().any(|t| t.open.is_none()) {
        return None;                                   // Python 은 장 나누기에서 오류
    }
    let pf = b.pf.map(|p| format!("{p:.2}")).unwrap_or("∞".into());
    let rr = b.rr.map(|p| format!("{p:.2}")).unwrap_or("-".into());
    l.push(format!("{} 순손익 <b>{}</b>{} · {}건 · 승률 {:.0}%", dot(b.net), s2(b.net), fx_suffix(&c.st, b.net), b.n, b.wr));
    l.push(format!("PF {pf} · 손익비 {rr}"));
    l.push(format!("평균 이익 {} · 평균 손실 -{}", fc(b.aw, 2), fc(b.al, 2)));
    l.push(format!("기대값 {}/건{}", s2(b.exp), if b.lots != 0.0 { format!(" · {}/0.01랏", s2(b.net / b.lots * 0.01)) } else { String::new() }));
    l.push(format!("최대 연패 {}번 · 최대 낙폭 -{}", b.streak, fc(b.mdd, 2)));
    l.push(format!("최고 {} · 최악 {}", s2(b.best), s2(b.worst)));
    let rs: Vec<f64> = c.ts.iter().filter_map(|t| t.r()).collect();
    if !rs.is_empty() {
        l.insert(3, format!("R 합계 <b>{}R</b> · 기대값 <b>{}R</b>/건{} <i>1R = 직전 잔고의 1%</i>", sp(fsum(rs.iter().copied()), 1), sp(fsum(rs.iter().copied()) / rs.len() as f64, 2),
                            if rs.len() < c.ts.len() { format!(" ({}건은 R 에서 뺌 - 잔고 ${} 미만 · 기록 없음)", c.ts.len() - rs.len(), crate::pyfmt::g(R_MIN_BAL)) } else { String::new() }));
    }
    for a in &c.accs {
        if acc != 0 && a.0 != acc {
            continue;
        }
        let Some(r) = crate::equity_dd(data, a.0, c.start, c.end) else { continue };
        if r.is_null() {
            continue;
        }
        let who = if acc != 0 || c.accs.len() == 1 { String::new() } else { format!("{} ", a.1) };
        let pct = r.get("pct").and_then(|x| x.as_f64()).filter(|x| *x != 0.0).map(|p| format!(" ({:.1}%)", p * 100.0)).unwrap_or_default();
        let mut line = format!("{who}평가금 기준 최대 낙폭 -{}{pct}", fc(r["amount"].as_f64()?, 2));
        let fm = r["float_min"].as_f64()?;
        if fm < 0.0 {
            let fp = r.get("float_min_pct").and_then(|x| x.as_f64()).map(|p| format!(" {:.1}%", p * 100.0)).unwrap_or_default();
            line += &format!(" · 최대 평가손 -{}{fp} ({})", fc(-fm, 2), mdhm(r["float_min_at"].as_i64()?));
        }
        let since = r["since"].as_i64()?;
        if since > c.start + 3600 {
            line += &format!(" · {} 기록부터", mdhm(since));
        }
        l.push(line);
    }
    let holds: Vec<f64> = c.ts.iter().filter_map(|t| t.open_f.map(|o| t.close_f - o)).collect();
    let hw: Vec<f64> = c.ts.iter().filter(|t| t.net() > 0.0).filter_map(|t| t.open_f.map(|o| t.close_f - o)).collect();
    let hl: Vec<f64> = c.ts.iter().filter(|t| t.net() < 0.0).filter_map(|t| t.open_f.map(|o| t.close_f - o)).collect();
    if !holds.is_empty() {
        let avg = |v: &[f64]| fsum(v.iter().copied()) / v.len() as f64;
        l.push(format!("평균 보유 {}{}{}", dur(avg(&holds)), if hw.is_empty() { " (".into() } else { format!(" (이익 {}", dur(avg(&hw))) },
                       if hl.is_empty() { ")".into() } else { format!(" · 손실 {})", dur(avg(&hl))) }));
    }
    let st = &c.st;
    l.push(String::new());
    l.push("<b>종목별</b>".into());
    l.extend(bucket_lines(&group_by(&c.ts, |t| sym_label(st, &t.sym)), None));
    let tags = entry_tags(data, &c.ts.iter().map(|t| t.id).collect::<Vec<_>>())?;
    let mut g: Vec<(String, Vec<&T>)> = vec![];
    for t in &c.ts {
        let names = tags.get(&t.id).cloned().filter(|v| !v.is_empty()).unwrap_or_else(|| vec!["근거 없음".into()]);
        for n in names {
            match g.iter_mut().find(|x| x.0 == n) {
                Some(x) => x.1.push(t),
                None => g.push((n, vec![t])),
            }
        }
    }
    let mut keys: Vec<(bool, f64, String)> = g.iter().map(|(k, v)| (k == "근거 없음", -fsum(v.iter().filter_map(|t| t.r())), k.clone())).collect();
    keys.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)));
    l.push(String::new());
    l.push("<b>진입 근거별</b> <i>(❔ 추정)</i>".into());
    l.extend(bucket_lines(&g, Some(keys.into_iter().take(10).map(|x| x.2).collect())));
    l.push(String::new());
    l.push("<b>방향</b>".into());
    l.extend(bucket_lines(&group_by(&c.ts, |t| side_kr(&t.pos).into()), None));
    let mut sess = vec![];
    for t in &c.ts {
        sess.push(session_of(st, t)?);
    }
    let sess_of = |t: &T| sess[c.ts.iter().position(|x| std::ptr::eq(x, t)).unwrap()].clone();
    l.push(String::new());
    l.push("<b>장 (진입 시각)</b>".into());
    l.extend(bucket_lines(&group_by(&c.ts, sess_of), None));
    if c.d0 != c.d1 {
        l.push(String::new());
        l.push("<b>요일</b>".into());
        l.extend(bucket_lines(&group_by(&c.ts, |t| WEEK[crate::lock::weekday(tday(t.close)) as usize].into()), Some(WEEK.iter().map(|x| x.to_string()).collect())));
    }
    l.push(String::new());
    l.push("<b>보유 시간</b>".into());
    l.extend(bucket_lines(&group_by(&c.ts, hold_bucket), Some(["5분 미만", "5~30분", "30분~2시간", "2시간~1일", "1일 이상", "?"].iter().map(|x| x.to_string()).collect())));
    let reasons = group_by(&c.ts, |t| reason_kr(&t.reason).unwrap_or("기록 없음").into());
    if reasons.len() > 1 || !reasons.iter().any(|x| x.0 == "기록 없음") {
        l.push(String::new());
        l.push("<b>청산 이유</b>".into());
        l.extend(bucket_lines(&reasons, None));
    }
    Some((cut(&l.join("\n")), markup("s", code, acc, &c.accs)))
}

/// telegram_report._parse_arg
fn parse_arg(arg: &str) -> String {
    let a: String = arg.split(crate::tgset::py_space).collect::<String>().to_lowercase();
    (match a.as_str() {
        "오늘" | "today" => "d0", "어제" | "yesterday" => "d1", "주" | "이번주" | "week" => "w0", "지난주" | "lastweek" => "w1",
        "월" | "달" | "이번달" | "month" => "m0", "지난달" | "lastmonth" => "m1", _ => "",
    }).into()
}

pub async fn view(data: &Path, http: &reqwest::Client, view: &str, code: &str, acc: i64, now: i64) -> Option<(String, Value)> {
    if view == "p" { pnl(data, http, code, acc, now).await } else { stats(data, code, acc, now) }
}

/// /손익 · /통계 명령
pub async fn cmd(data: &Path, http: &reqwest::Client, view_: &str, arg: &str, now: i64) -> Option<(String, Value)> {
    let p = parse_arg(arg);
    let code = if !p.is_empty() { p } else if view_ == "p" { "d0".into() } else { "m0".into() };
    view(data, http, view_, &code, 0, now).await
}

/// rp: 버튼 → (view, code, acc)
pub fn parse_btn(d: &str) -> (String, String, i64) {
    let parts: Vec<&str> = d.split(':').collect();
    let v = if parts.len() > 1 && (parts[1] == "p" || parts[1] == "s") { parts[1] } else { "p" };
    let c = if parts.len() > 2 && PERIODS.iter().any(|x| x.0 == parts[2]) { parts[2] } else { "d0" };
    let acc = if parts.len() > 3 { parts[3].trim().parse::<i64>().unwrap_or(0) } else { 0 };
    (v.into(), c.into(), acc)
}
