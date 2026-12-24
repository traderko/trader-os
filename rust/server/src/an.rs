//! 📊 거래 분석 (services/analysis.py analyze · api/analysis_router.py get_analysis 와 같게) - 웹 '분석' 탭
//!   1분봉은 날짜(UTC)별로 data/analysis.db 에 (Python 과 같은 표) · 종목 정보 · KTR · 청산 이유도 같은 표
//!   6초 안에 안 끝나면 {"pending": true, "progress"} - 웹이 다시 물음 · 끝난 결과는 10분 기억
//!   MT5 에 못 붙는 등 Python 이 안내 글을 쓰는 경우는 None → Python 이 처음부터
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const MAX_DAYS: usize = 120;
const TFS: [&str; 5] = ["2m", "5m", "10m", "1h", "2h"];
const USAGE_BUCKETS: [(i64, Option<i64>); 6] = [(0, Some(5)), (5, Some(10)), (10, Some(20)), (20, Some(30)), (30, Some(50)), (50, None)];
const WAIT_SEC: u64 = 6;              // Python 은 15초지만 Python 이 Rust 를 8초만 기다림 - 그 안에 pending 으로
const KEEP_SEC: f64 = 600.0;

fn fsum(xs: impl IntoIterator<Item = f64>) -> f64 {
    crate::live::fsum(xs)
}

fn r(x: f64, n: usize) -> f64 {
    crate::settings::py_round(x, n)
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

#[derive(Clone)]
struct T {
    id: i64,
    ticket: Option<i64>,
    symbol: String,
    position: Value,
    volume: Option<f64>,
    price_open: f64,
    price_close: Option<f64>,
    profit: Option<f64>,
    commission: Option<f64>,
    open_us: i64,
    close_us: i64,
    balance_before: Option<f64>,
    close_reason: Option<String>,
}

impl T {
    fn open_ts(&self) -> i64 {
        self.open_us.div_euclid(1_000_000)
    }
    fn close_ts(&self) -> i64 {
        self.close_us.div_euclid(1_000_000)
    }
    /// (profit or 0) + (commission or 0) 가 int 0 인지 (둘 다 없음 · 0)
    fn net_int(&self) -> bool {
        self.profit.unwrap_or(0.0) == 0.0 && self.commission.unwrap_or(0.0) == 0.0
    }
    fn side_b(&self) -> bool {
        crate::settings::py_str(&self.position).to_uppercase().starts_with('B')
    }
}

pub(crate) fn iso_us(us: i64) -> String {
    let s = us.div_euclid(1_000_000);
    let f = us.rem_euclid(1_000_000);
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let x = s.rem_euclid(86400);
    let base = format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", x / 3600, x % 3600 / 60, x % 60);
    if f != 0 { format!("{base}.{f:06}+00:00") } else { format!("{base}+00:00") }
}

fn day_key(ts: i64) -> String {
    let (y, m, d) = crate::lock::civil_from_days(ts.div_euclid(86400));
    format!("{y:04}-{m:02}-{d:02}")
}

fn sql_dt(ts: i64) -> String {
    let (y, m, d) = crate::lock::civil_from_days(ts.div_euclid(86400));
    let x = ts.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.000000", x / 3600, x % 3600 / 60, x % 60)
}

pub(crate) fn db_us(s: &str) -> Option<i64> {
    Some(crate::lock::parse_kst(s)? + 9 * 3_600_000_000)
}

fn adb(data: &Path) -> Option<rusqlite::Connection> {
    let c = rusqlite::Connection::open(data.join("analysis.db")).ok()?;
    let _ = c.busy_timeout(std::time::Duration::from_secs(10));
    for q in ["CREATE TABLE IF NOT EXISTS bars (symbol TEXT, t INTEGER, h REAL, l REAL, c REAL, PRIMARY KEY (symbol, t))",
              "CREATE TABLE IF NOT EXISTS days (symbol TEXT, day TEXT, tf TEXT, PRIMARY KEY (symbol, day))",
              "CREATE TABLE IF NOT EXISTS ktr (symbol TEXT, tf TEXT, open_ts INTEGER, ktr REAL, PRIMARY KEY (symbol, tf, open_ts))",
              "CREATE TABLE IF NOT EXISTS syminfo (account_id INTEGER, symbol TEXT, pv REAL, margin REAL, ref REAL, at REAL, PRIMARY KEY (account_id, symbol))",
              "CREATE TABLE IF NOT EXISTS reasons (account_id INTEGER, ticket INTEGER, reason TEXT, PRIMARY KEY (account_id, ticket))"] {
        c.execute(q, []).ok()?;
    }
    Some(c)
}

fn sv_f(v: rusqlite::types::Value) -> Result<Option<f64>, ()> {
    use rusqlite::types::Value as V;
    match v { V::Null => Ok(None), V::Integer(i) => Ok(Some(i as f64)), V::Real(f) => Ok(Some(f)), _ => Err(()) }
}

/// analysis_router._run 의 거래 (진입 시각 기준 · 청산된 것)
fn load_trades(data: &Path, aid: i64, from_ts: i64, to_ts: i64) -> Option<Vec<T>> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let mut q = c.prepare("SELECT id, ticket, symbol, position, volume, price_open, price_close, profit, open_time, close_time, commission, balance_before, close_reason \
                           FROM trades WHERE account_id = ? AND open_time >= ? AND open_time < ? AND close_time IS NOT NULL ORDER BY open_time").ok()?;
    let rows = q.query_map(rusqlite::params![aid, sql_dt(from_ts), sql_dt(to_ts)], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?,
            r.get::<_, rusqlite::types::Value>(4)?, r.get::<_, rusqlite::types::Value>(5)?, r.get::<_, rusqlite::types::Value>(6)?,
            r.get::<_, rusqlite::types::Value>(7)?, r.get::<_, Option<String>>(8)?, r.get::<_, Option<String>>(9)?,
            r.get::<_, rusqlite::types::Value>(10)?, r.get::<_, rusqlite::types::Value>(11)?, r.get::<_, Option<String>>(12)?))
    }).ok()?;
    let mut out = vec![];
    for x in rows {
        let (id, ticket, sym, pos, vol, po, pc, profit, ot, ct, com, bal, cr) = x.ok()?;
        let (Some(ot), Some(ct)) = (ot, ct) else { continue };
        let po = sv_f(po).ok()?;
        let Some(po) = po.filter(|p| *p != 0.0) else { continue };
        out.push(T { id, ticket, symbol: sym?, position: pos.map(Value::String).unwrap_or(Value::Null), volume: sv_f(vol).ok()?, price_open: po,
                     price_close: sv_f(pc).ok()?, profit: sv_f(profit).ok()?, commission: sv_f(com).ok()?, open_us: db_us(&ot)?, close_us: db_us(&ct)?,
                     balance_before: sv_f(bal).ok()?, close_reason: cr });
    }
    Some(out)
}

fn pct(vals: &[f64], p: f64) -> Option<f64> {
    let mut v: Vec<f64> = vals.to_vec();
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let i = (v.len() - 1) as f64 * p / 100.0;
    let lo = i.trunc() as usize;
    let hi = (lo + 1).min(v.len() - 1);
    Some(v[lo] + (v[hi] - v[lo]) * (i - lo as f64))
}

fn mx(v: &[f64]) -> Option<f64> {
    v.iter().copied().fold(None, |a: Option<f64>, x| Some(match a { Some(a) if a >= x => a, _ => x }))
}

fn summary(rows: &[&Map<String, Value>], key: &str) -> Value {
    let vals: Vec<f64> = rows.iter().filter_map(|r| r.get(key).and_then(|v| v.as_f64())).collect();
    json!({"n": vals.len(), "p50": pct(&vals, 50.0), "p75": pct(&vals, 75.0), "p90": pct(&vals, 90.0), "max": mx(&vals)})
}

fn excursion_fast(buy: bool, po: f64, h: &[f64], l: &[f64]) -> Option<(f64, f64, f64)> {
    if h.is_empty() {
        return None;
    }
    let first_max = |xs: &[f64]| -> (f64, usize) { let mut bi = 0; for (i, x) in xs.iter().enumerate() { if *x > xs[bi] { bi = i; } } (xs[bi], bi) };
    let first_min = |xs: &[f64]| -> (f64, usize) { let mut bi = 0; for (i, x) in xs.iter().enumerate() { if *x < xs[bi] { bi = i; } } (xs[bi], bi) };
    let (mfe, mae, pre) = if buy {
        let (hi, i) = first_max(h);
        let mfe = hi - po;
        let mae = po - first_min(l).0;
        (mfe, mae, if i > 0 && mfe > 0.0 { po - first_min(&l[..i]).0 } else { 0.0 })
    } else {
        let (lo, i) = first_min(l);
        let mfe = po - lo;
        let mae = first_max(h).0 - po;
        (mfe, mae, if i > 0 && mfe > 0.0 { first_max(&h[..i]).0 - po } else { 0.0 })
    };
    let z = |x: f64| if x >= 0.0 { x } else { 0.0 };
    Some((z(mae), z(mfe), z(pre)))
}

/// 워커 GET - Err(true) = 연결 안 됨 · 503 · 404 (Python 은 그 종목을 못 받은 것으로) · Err(false) = 그 밖 (빈 것으로)
async fn wget(http: &reqwest::Client, aid: i64, path: &str, q: &[(&str, String)], secs: u64) -> Result<Value, bool> {
    let url = format!("http://127.0.0.1:{}{}", crate::WORKER_PORT_BASE + aid, path);
    let r = http.get(url).query(q).timeout(std::time::Duration::from_secs(secs)).send().await.map_err(|e| e.is_connect())?;
    let st = r.status().as_u16();
    if st == 503 || st == 404 {
        return Err(true);
    }
    if st != 200 {
        return Err(false);
    }
    r.json().await.map_err(|_| false)
}

type Prog = Arc<Mutex<String>>;

fn set(p: &Prog, s: String) {
    *p.lock().unwrap() = s;
}

/// analysis._ensure_days - None = MT5 에 못 붙음 (Python 은 안내 글을 씀 → 이 분석은 Python 에게)
async fn ensure_days(data: &Path, http: &reqwest::Client, aid: i64, sym: &str, days: &[String], now: f64, p: &Prog) -> Option<BTreeMap<String, String>> {
    let today = day_key(now.floor() as i64);
    let have: HashMap<String, String> = {
        let c = adb(data)?;
        let mut q = c.prepare("SELECT day, tf FROM days WHERE symbol=?").ok()?;
        let v = q.query_map([sym], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default()))).ok()?.filter_map(|x| x.ok()).collect();
        v
    };
    let mut out = BTreeMap::new();
    let mut todo = vec![];
    for d in days {
        match have.get(d) {
            Some(tf) if *d != today => {
                out.insert(d.clone(), tf.clone());
            }
            _ => todo.push(d.clone()),
        }
    }
    let n = todo.len().min(MAX_DAYS);
    for (i, d) in todo.iter().take(MAX_DAYS).enumerate() {
        set(p, format!("{sym} 1분봉 받는 중 {}/{n}일", i + 1));
        let (y, m, dd) = (d[..4].parse().ok()?, d[5..7].parse().ok()?, d[8..].parse().ok()?);
        let start = crate::lock::days_from_civil(y, m, dd) * 86400;
        let (mut got, mut tf_used): (Vec<(i64, f64, f64, f64)>, &str) = (vec![], "");
        for tf in ["M1", "M5"] {
            let q = [("symbol", sym.to_string()), ("timeframe", tf.to_string()), ("from_ts", crate::sess::iso_utc(start as f64)), ("to_ts", crate::sess::iso_utc((start + 86400) as f64))];
            let rows = match wget(http, aid, "/rates", &q, 40).await {
                Ok(v) => v,
                Err(true) => return None,
                Err(false) => Value::Array(vec![]),
            };
            let a = rows.as_array().cloned().unwrap_or_default();
            if !a.is_empty() {
                let mut v = vec![];
                for r0 in &a {
                    let f = |k: &str| r0.get(k).and_then(|x| x.as_f64());
                    v.push((f("time")?.trunc() as i64, f("high")?, f("low")?, f("close")?));
                }
                got = v;
                tf_used = tf;
                break;
            }
        }
        let mut c = adb(data)?;
        let tx = c.transaction().ok()?;
        for (t, h, l, cl) in &got {
            tx.execute("INSERT OR REPLACE INTO bars VALUES (?,?,?,?,?)", rusqlite::params![sym, t, h, l, cl]).ok()?;
        }
        tx.execute("INSERT OR REPLACE INTO days VALUES (?,?,?)", rusqlite::params![sym, d, tf_used]).ok()?;
        tx.commit().ok()?;
        out.insert(d.clone(), tf_used.to_string());
    }
    Some(out)
}

fn bars(data: &Path, sym: &str, t0: i64, t1: i64) -> Option<Vec<(i64, f64, f64, f64)>> {
    let c = adb(data)?;
    let mut q = c.prepare("SELECT t, h, l, c FROM bars WHERE symbol=? AND t>=? AND t<=? ORDER BY t").ok()?;
    let v = q.query_map(rusqlite::params![sym, t0, t1], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?, r.get::<_, f64>(2)?, r.get::<_, f64>(3)?))).ok()?
        .collect::<rusqlite::Result<Vec<_>>>().ok()?;
    Some(v)
}

#[derive(Clone, Copy)]
struct Info {
    pv: f64,
    margin: f64,
    rf: f64,
}

/// analysis._sym_info - 하루 안에 받은 값이 있으면 그것 · 아니면 워커 /calc
async fn sym_info(data: &Path, http: &reqwest::Client, aid: i64, sym: &str, price: f64, now: f64) -> Option<Info> {
    {
        let c = adb(data)?;
        let row: Option<(f64, f64, f64, f64)> = c.query_row("SELECT pv, margin, ref, at FROM syminfo WHERE account_id=? AND symbol=?", rusqlite::params![aid, sym],
                                                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).ok();
        if let Some((pv, m, rf, at)) = row {
            if now - at < 86400.0 {
                return Some(Info { pv, margin: m, rf });
            }
        }
    }
    let pf = crate::backup::py_float;
    let q = [("symbol", sym.to_string()), ("side", "BUY".to_string()), ("volume", "1".to_string()), ("price_open", pf(price)), ("price_close", pf(price + 1.0))];
    let r = wget(http, aid, "/calc", &q, 20).await.ok()?;
    let f = |k: &str| match r.get(k) { Some(Value::Number(n)) => n.as_f64(), _ => None };
    let info = Info { pv: f("profit")?, margin: f("margin")?, rf: price };
    if !(info.pv > 0.0 && info.margin > 0.0) {
        return None;
    }
    let c = adb(data)?;
    let _ = c.execute("INSERT OR REPLACE INTO syminfo VALUES (?,?,?,?,?,?)", rusqlite::params![aid, sym, info.pv, info.margin, info.rf, now]);
    Some(info)
}

/// analysis._ktr - 그 장 KTR (저장해 둔 것 · 없으면 MT5) · Err = Python 이 (애매)
async fn ktr(data: &Path, http: &reqwest::Client, aid: i64, sym: &str, tf: &str, at: f64, now: f64) -> Option<f64> {
    let sid = crate::sess::current_session(at)?;
    let opened = crate::sess::session_open(sid, at)?;
    {
        let c = adb(data)?;
        let v: Option<Option<f64>> = c.query_row("SELECT ktr FROM ktr WHERE symbol=? AND tf=? AND open_ts=?", rusqlite::params![sym, tf, opened], |r| r.get(0)).ok();
        if let Some(v) = v {
            return v.filter(|x| *x != 0.0);
        }
    }
    let (s, e) = crate::sess::window(opened, tf, now);
    let cs = crate::sess::candles(http, aid, sym, tf, s, e).await.ok()?;
    let v = crate::sess::ktr_from(&cs, sid, opened, tf);
    let old = now - opened as f64 > 26.0 * 3600.0;
    let good = v.filter(|x| *x > 0.0);
    if good.is_some() || old {
        if let Some(c) = adb(data) {
            let _ = c.execute("INSERT OR REPLACE INTO ktr VALUES (?,?,?,?)", rusqlite::params![sym, tf, opened, good.unwrap_or(0.0)]);
        }
    }
    good
}

/// analysis.episodes (거래 dict 대신 T + 청산 이유)
fn episodes(ts0: &[(T, Option<String>)], bars_of: &HashMap<String, BTreeMap<i64, (f64, f64, f64)>>, info_of: &HashMap<String, Option<Info>>) -> Vec<Value> {
    let mut ts: Vec<&(T, Option<String>)> = ts0.iter().collect();
    ts.sort_by_key(|x| x.0.open_ts());
    let mut groups: Vec<Vec<&(T, Option<String>)>> = vec![];
    let mut cur: Vec<&(T, Option<String>)> = vec![];
    let mut end = 0i64;
    for t in ts {
        if !cur.is_empty() && t.0.open_ts() > end {
            groups.push(std::mem::take(&mut cur));
        }
        if cur.is_empty() {
            end = t.0.close_ts();
        }
        end = end.max(t.0.close_ts());
        cur.push(t);
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    let net = |t: &T| t.profit.unwrap_or(0.0) + t.commission.unwrap_or(0.0);
    let mut keys_of: HashMap<String, Vec<i64>> = HashMap::new();
    let mut out = vec![];
    for g in groups {
        let first_close = g.iter().fold(None::<&&(T, Option<String>)>, |a, x| match a { Some(a) if a.0.close_ts() <= x.0.close_ts() => Some(a), _ => Some(x) }).unwrap();
        let bal0 = first_close.0.balance_before;
        let start = g.iter().map(|t| t.0.open_ts()).min().unwrap();
        let endt = g.iter().map(|t| t.0.close_ts()).max().unwrap();
        let syms: BTreeSet<String> = g.iter().map(|t| t.0.symbol.clone()).collect();
        let mut e = json!({"start": start, "end": endt, "n": g.len(), "trade_ids": g.iter().map(|t| t.0.id).collect::<Vec<_>>(), "symbols": syms,
                           "net": if g.iter().all(|t| t.0.net_int()) { json!(0) } else { json!(r(fsum(g.iter().map(|t| net(&t.0))), 2)) }, "balance": bal0,
                           "stopout": g.iter().any(|t| t.1.as_deref() == Some("stopout")),
                           "max_usage": null, "max_margin": null, "min_equity": null, "dd_pct": null, "max_lots": null});
        let Some(bal0v) = bal0.filter(|b| *b != 0.0) else { out.push(e); continue };
        if g.iter().any(|t| info_of.get(&t.0.symbol).map(|x| x.is_none()).unwrap_or(true)) {
            out.push(e);
            continue;
        }
        let (m0, m1) = (start.div_euclid(60) * 60, endt.div_euclid(60) * 60);
        if (m1 - m0).div_euclid(60) > 60 * 24 * 14 {
            out.push(e);
            continue;
        }
        let mut adds: BTreeMap<i64, Vec<&T>> = BTreeMap::new();
        let mut rems: BTreeMap<i64, Vec<&T>> = BTreeMap::new();
        for t in &g {
            let ma = m0.max(((t.0.open_ts() - 60).div_euclid(60) + 1) * 60);
            let mr = ((t.0.close_ts() - 1).div_euclid(60) + 1) * 60;
            if mr <= ma {
                continue;
            }
            adds.entry(ma).or_default().push(&t.0);
            rems.entry(mr).or_default().push(&t.0);
        }
        let mut agg: Vec<(String, [f64; 7])> = vec![];
        let mut closes: Vec<(i64, f64)> = g.iter().map(|t| (t.0.close_ts(), net(&t.0))).collect();
        closes.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.partial_cmp(&b.1).unwrap()));
        let mut last_bar: HashMap<String, (f64, f64, f64)> = HashMap::new();
        let (mut bal, mut ci, mut n_open) = (bal0v, 0usize, 0i64);
        let (mut mx_u, mut mx_m, mut mx_l) = (0.0f64, 0.0f64, 0.0f64);
        let mut mn_eq: Option<f64> = None;
        let mut steps: BTreeSet<i64> = adds.keys().chain(rems.keys()).copied().collect();
        steps.insert(m0);
        for sym in &syms {
            let ks = keys_of.entry(sym.clone()).or_insert_with(|| bars_of.get(sym).map(|b| b.keys().copied().collect()).unwrap_or_default());
            let a = ks.partition_point(|x| *x < m0);
            let b = ks.partition_point(|x| *x <= m1);
            steps.extend(ks[a..b].iter().copied());
        }
        let mxf = |a: f64, b: f64| if b > a { b } else { a };
        for m in steps.into_iter().filter(|x| m0 <= *x && *x <= m1) {
            while ci < closes.len() && closes[ci].0 <= m {
                bal += closes[ci].1;
                ci += 1;
            }
            let mut ev: Vec<(&T, f64)> = rems.get(&m).map(|v| v.iter().map(|t| (*t, -1.0)).collect()).unwrap_or_default();
            ev.extend(adds.get(&m).map(|v| v.iter().map(|t| (*t, 1.0)).collect::<Vec<_>>()).unwrap_or_default());
            for (t, sgn) in ev {
                let inf = info_of[&t.symbol].unwrap();
                let idx = match agg.iter().position(|x| x.0 == t.symbol) { Some(i) => i, None => { agg.push((t.symbol.clone(), [0.0; 7])); agg.len() - 1 } };
                let a = &mut agg[idx].1;
                let vol = t.volume.unwrap_or(0.0);
                let k = inf.pv * vol * sgn;
                if t.side_b() {
                    a[0] += k; a[1] += k * t.price_open; a[5] += k; a[6] += k * t.price_open;
                } else {
                    a[2] += k; a[3] += k * t.price_open; a[5] -= k; a[6] -= k * t.price_open;
                }
                a[4] += vol * sgn;
                n_open += sgn as i64;
            }
            if n_open <= 0 {
                continue;
            }
            let (mut fl_worst, mut fl_close, mut margin, mut lots) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
            let mut ok = true;
            for (sym, a) in &agg {
                if a[4].abs() < 1e-9 {
                    continue;
                }
                let b = bars_of.get(sym).and_then(|x| x.get(&m)).copied().or_else(|| last_bar.get(sym).copied());
                let Some(b) = b else { ok = false; break };
                last_bar.insert(sym.clone(), b);
                let (h, l, c) = b;
                fl_worst += (a[0] * l - a[1]) + (a[3] - a[2] * h);
                fl_close += a[5] * c - a[6];
                let inf = info_of[sym].unwrap();
                margin += inf.margin * (c / inf.rf) * a[4];
                lots += a[4];
            }
            if !ok {
                continue;
            }
            let (eq_c, eq_w) = (bal + fl_close, bal + fl_worst);
            if eq_c > 0.0 {
                mx_u = mxf(mx_u, margin / eq_c * 100.0);
            }
            mx_m = mxf(mx_m, margin);
            mx_l = mxf(mx_l, lots);
            mn_eq = Some(match mn_eq { None => eq_w, Some(x) => if eq_w < x { eq_w } else { x } });
        }
        if let Some(mn) = mn_eq {
            e["max_usage"] = json!(r(mx_u, 2));
            e["max_margin"] = json!(r(mx_m, 2));
            e["max_lots"] = json!(r(mx_l, 2));
            e["min_equity"] = json!(r(mn, 2));
            e["dd_pct"] = json!(r(mxf(0.0, (bal0v - mn) / bal0v * 100.0), 2));
        }
        out.push(e);
    }
    out
}

fn usage_table(eps: &[Value]) -> Vec<Value> {
    USAGE_BUCKETS.iter().map(|(lo, hi)| {
        let es: Vec<&Value> = eps.iter().filter(|e| e["max_usage"].as_f64().map(|u| u >= *lo as f64 && hi.map(|h| u < h as f64).unwrap_or(true)).unwrap_or(false)).collect();
        let dds: Vec<f64> = es.iter().filter_map(|e| e["dd_pct"].as_f64()).collect();
        json!({"lo": lo, "hi": hi, "n": es.len(), "dd_p50": pct(&dds, 50.0), "dd_max": mx(&dds),
               "dd20": dds.iter().filter(|x| **x >= 20.0).count(), "dd50": dds.iter().filter(|x| **x >= 50.0).count(),
               "stopout": es.iter().filter(|e| e["stopout"] == true).count(), "losses": es.iter().filter(|e| e["net"].as_f64().unwrap_or(0.0) < 0.0).count(),
               "net": if es.iter().all(|e| e["net"].is_i64()) { json!(es.iter().filter_map(|e| e["net"].as_i64()).sum::<i64>()) } else { json!(r(fsum(es.iter().map(|e| e["net"].as_f64().unwrap_or(0.0))), 2)) }})
    }).collect()
}

/// analysis.analyze - None = Python 이 (MT5 에 못 붙음 등)
async fn analyze(data: PathBuf, http: reqwest::Client, aid: i64, from_ts: i64, to_ts: i64, tf: String, now: f64, p: Prog) -> Option<Value> {
    set(&p, "거래 불러오는 중".into());
    let mut tm: Vec<(&str, f64)> = vec![];
    let mut mark = std::time::Instant::now();
    let mut lap = |name: &'static str, tm: &mut Vec<(&str, f64)>| {
        let d = mark.elapsed().as_secs_f64();
        mark = std::time::Instant::now();
        match tm.iter_mut().find(|x| x.0 == name) { Some(x) => x.1 += d, None => tm.push((name, d)) }
    };
    let d2 = data.clone();
    let rows = tokio::task::spawn_blocking(move || load_trades(&d2, aid, from_ts, to_ts)).await.ok()??;
    let tf = if TFS.contains(&tf.as_str()) { tf } else { "5m".to_string() };
    let mut notes: Vec<String> = vec![];
    let mut days_of: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut sym_order: Vec<String> = vec![];
    for t in &rows {
        let mut d = t.open_ts().div_euclid(86400) * 86400;
        if !sym_order.contains(&t.symbol) {
            sym_order.push(t.symbol.clone());
        }
        while (d as i128) * 1_000_000 <= t.close_us as i128 {
            days_of.entry(t.symbol.clone()).or_default().insert(day_key(d));
            d += 86400;
        }
    }
    let mut prec: HashMap<(String, String), String> = HashMap::new();
    for sym in &sym_order {
        let Some(days) = days_of.get(sym) else { continue };
        let ds: Vec<String> = days.iter().cloned().collect();
        let got = ensure_days(&data, &http, aid, sym, &ds, now, &p).await?;
        for (d, tfu) in got {
            prec.insert((sym.clone(), d), tfu);
        }
        if ds.len() > MAX_DAYS {
            notes.push(format!("{sym}: 날짜가 많아 {MAX_DAYS}일만 먼저 받았어요. 다시 열면 이어서 받아요."));
        }
    }
    lap("bars", &mut tm);
    // 종목 정보
    let syms: BTreeSet<String> = rows.iter().map(|t| t.symbol.clone()).collect();
    let mut by_close: Vec<&T> = rows.iter().collect();
    by_close.sort_by(|a, b| b.close_us.cmp(&a.close_us));
    let mut info_of: HashMap<String, Option<Info>> = HashMap::new();
    for sym in &syms {
        let rf = by_close.iter().find(|t| &t.symbol == sym).map(|t| match t.price_close { Some(c) if c != 0.0 => c, _ => t.price_open });
        let inf = match rf { Some(x) if x != 0.0 => sym_info(&data, &http, aid, sym, x, now).await, _ => None };
        if inf.is_none() {
            return None;                               // Python: 안내 글 · mt5_ok=False - 그대로 Python 이
        }
        info_of.insert(sym.clone(), inf);
    }
    lap("sym", &mut tm);
    // KTR
    set(&p, "거래마다 역행 · 순행 재는 중 (KTR 받는 중)".into());
    let mut sess_first: Vec<((String, i64), f64)> = vec![];
    let mut key_of: HashMap<i64, (String, i64)> = HashMap::new();
    for t in &rows {
        let at = t.open_us as f64 / 1e6;
        let Some(sid) = crate::sess::current_session(at) else { continue };
        let Some(op) = crate::sess::session_open(sid, at) else { continue };
        let k = (t.symbol.clone(), op);
        key_of.insert(t.id, k.clone());
        if !sess_first.iter().any(|x| x.0 == k) {
            sess_first.push((k, at));
        }
    }
    let mut got_k: HashMap<(String, i64), Option<f64>> = HashMap::new();
    for (k, at) in &sess_first {
        got_k.insert(k.clone(), ktr(&data, &http, aid, &k.0, &tf, *at, now).await);
    }
    lap("ktr", &mut tm);
    // 역행 · 순행
    let mut arr: HashMap<String, (Vec<i64>, Vec<f64>, Vec<f64>)> = HashMap::new();
    for sym in &syms {
        let t0 = rows.iter().filter(|t| &t.symbol == sym).map(|t| t.open_ts()).min()?.div_euclid(60) * 60 - 300;
        let t1 = rows.iter().filter(|t| &t.symbol == sym).map(|t| t.close_ts()).max()?;
        let b = bars(&data, sym, t0, t1)?;
        arr.insert(sym.clone(), (b.iter().map(|x| x.0).collect(), b.iter().map(|x| x.1).collect(), b.iter().map(|x| x.2).collect()));
    }
    let mut out_trades: Vec<Map<String, Value>> = vec![];
    for t in &rows {
        let (o, c) = (t.open_ts(), t.close_ts());
        let (tt, hh, ll) = &arr[&t.symbol];
        let pk = prec.get(&(t.symbol.clone(), day_key(o))).cloned();
        let span = if pk.as_deref() == Some("M5") { 300 } else { 60 };
        let i = tt.partition_point(|x| *x <= o - span);
        let j = tt.partition_point(|x| *x <= c);
        let ex = if i < j { excursion_fast(t.side_b(), t.price_open, &hh[i..j], &ll[i..j]) } else { None };
        let k = key_of.get(&t.id).and_then(|k| got_k.get(k).copied().flatten());
        let net = if t.net_int() { json!(0) } else { json!(r(t.profit.unwrap_or(0.0) + t.commission.unwrap_or(0.0), 2)) };
        let mut m = Map::new();
        let vals: Vec<(&str, Value)> = vec![("id", json!(t.id)), ("ticket", json!(t.ticket)), ("symbol", json!(t.symbol)), ("side", t.position.clone()), ("volume", json!(t.volume)),
            ("open_time", json!(iso_us(t.open_us))), ("close_time", json!(iso_us(t.close_us))), ("price_open", json!(t.price_open)), ("price_close", json!(t.price_close)),
            ("net", net), ("precision", match pk.as_deref() { Some(x) if !x.is_empty() => json!(x), _ => Value::Null }), ("ktr", json!(k.map(|x| r(x, 5)))),
            ("mae", Value::Null), ("mfe", Value::Null), ("mae_pre", Value::Null), ("mae_k", Value::Null), ("mfe_k", Value::Null), ("mae_pre_k", Value::Null),
            ("move", Value::Null), ("move_k", Value::Null)];
        for (kk, v) in vals {
            m.insert(kk.into(), v);
        }
        if let Some((mae, mfe, pre)) = ex {
            let d = if t.side_b() { 1.0 } else { -1.0 };
            let mv = t.price_close.filter(|x| *x != 0.0).map(|pc| (pc - t.price_open) * d);
            m.insert("mae".into(), json!(r(mae, 5)));
            m.insert("mfe".into(), json!(r(mfe, 5)));
            m.insert("mae_pre".into(), json!(r(pre, 5)));
            m.insert("move".into(), json!(mv.map(|x| r(x, 5))));
            if let Some(kt) = k {
                m.insert("mae_k".into(), json!(r(mae / kt, 2)));
                m.insert("mfe_k".into(), json!(r(mfe / kt, 2)));
                m.insert("mae_pre_k".into(), json!(r(pre / kt, 2)));
                m.insert("move_k".into(), json!(mv.map(|x| r(x / kt, 2))));
            }
            if let Some(inf) = info_of.get(&t.symbol).copied().flatten() {
                let usd = r(mae * inf.pv * t.volume.unwrap_or(0.0), 2);
                m.insert("mae_usd".into(), json!(usd));
                m.insert("mae_bal_pct".into(), match t.balance_before { Some(b) if b != 0.0 => json!(r(usd / b * 100.0, 2)), _ => Value::Null });
            }
        }
        out_trades.push(m);
    }
    let netf = |m: &Map<String, Value>| m["net"].as_f64().unwrap_or(0.0);
    let wins: Vec<&Map<String, Value>> = out_trades.iter().filter(|m| netf(m) > 0.0).collect();
    let loss: Vec<&Map<String, Value>> = out_trades.iter().filter(|m| netf(m) <= 0.0).collect();
    let summ = json!({
        "n": out_trades.len(), "n_measured": out_trades.iter().filter(|m| !m["mae"].is_null()).count(),
        "n_ktr": out_trades.iter().filter(|m| !m["mae_k"].is_null()).count(),
        "win": {"n": wins.len(), "mae_k": summary(&wins, "mae_k"), "mfe_k": summary(&wins, "mfe_k"), "mae_pre_k": summary(&wins, "mae_pre_k"), "move_k": summary(&wins, "move_k")},
        "loss": {"n": loss.len(), "mae_k": summary(&loss, "mae_k"), "mfe_k": summary(&loss, "mfe_k"), "move_k": summary(&loss, "move_k"),
                 "gave_back_1k": loss.iter().filter(|m| m["mfe_k"].as_f64().unwrap_or(0.0) >= 1.0).count()},
        "win_mae_bal_pct": summary(&wins, "mae_bal_pct"), "loss_mae_bal_pct": summary(&loss, "mae_bal_pct"),
        "m5_days": prec.values().filter(|v| *v == "M5").count(), "no_bar_days": prec.values().filter(|v| v.is_empty()).count(),
    });
    lap("mae", &mut tm);
    // 증거금 사용률
    set(&p, "증거금 사용률 계산 중".into());
    let mut reasons: HashMap<i64, String> = {
        let c = adb(&data)?;
        let mut q = c.prepare("SELECT ticket, reason FROM reasons WHERE account_id=?").ok()?;
        let v = q.query_map([aid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default()))).ok()?.filter_map(|x| x.ok()).collect();
        v
    };
    let need: Vec<&T> = rows.iter().filter(|t| t.close_reason.as_deref().unwrap_or("").is_empty() && !reasons.contains_key(&t.ticket.unwrap_or(0))).collect();
    if !need.is_empty() {
        let f0 = need.iter().map(|t| t.open_us).min()? - 3_600_000_000;
        let f1 = need.iter().map(|t| t.close_us).max()? + 3_600_000_000;
        let q = [("from_ts", iso_us(f0)), ("to_ts", iso_us(f1))];
        if let Ok(v) = wget(&http, aid, "/close-reasons", &q, 40).await {
            let mut got: HashMap<i64, String> = HashMap::new();
            let mut fine = true;
            if let Some(o) = v.as_object() {
                for (k, x) in o {
                    let Ok(kk) = k.trim().parse::<i64>() else { fine = false; break };
                    let Some(s) = x.as_str() else { return None };        // 글이 아닌 이유 - Python 이
                    got.insert(kk, s.to_string());
                }
            } else if !v.is_null() {
                fine = false;
            }
            if fine {
                if let Some(mut c) = adb(&data) {
                    if let Ok(tx) = c.transaction() {
                        for t in &need {
                            let tk = t.ticket.unwrap_or(0);
                            if now - t.close_us as f64 / 1e6 > 86400.0 || got.contains_key(&tk) {
                                let _ = tx.execute("INSERT OR REPLACE INTO reasons VALUES (?,?,?)", rusqlite::params![aid, tk, got.get(&tk).cloned().unwrap_or_default()]);
                            }
                        }
                        let _ = tx.commit();
                    }
                }
                reasons.extend(got);
            }
        }
    }
    lap("stopout", &mut tm);
    let mut bars_of: HashMap<String, BTreeMap<i64, (f64, f64, f64)>> = HashMap::new();
    for sym in days_of.keys() {
        if info_of.get(sym).copied().flatten().is_none() {
            continue;
        }
        let t0 = rows.iter().filter(|t| &t.symbol == sym).map(|t| t.open_ts()).min()?.div_euclid(60) * 60 - 300;
        let t1 = rows.iter().filter(|t| &t.symbol == sym).map(|t| t.close_ts()).max()?;
        let m5: BTreeSet<i64> = prec.iter().filter(|((s, _), v)| s == sym && *v == "M5").filter_map(|((_, d), _)| {
            let (y, m, dd) = (d[..4].parse().ok()?, d[5..7].parse().ok()?, d[8..].parse().ok()?);
            Some(crate::lock::days_from_civil(y, m, dd))
        }).collect();
        let mut bm = BTreeMap::new();
        for (t, h, l, c) in bars(&data, sym, t0, t1)? {
            if !m5.is_empty() && m5.contains(&t.div_euclid(86400)) {
                for k in 0..5 {
                    bm.insert(t + k * 60, (h, l, c));
                }
            } else {
                bm.insert(t, (h, l, c));
            }
        }
        bars_of.insert(sym.clone(), bm);
    }
    let ts: Vec<(T, Option<String>)> = rows.iter().map(|t| {
        let cr = match t.close_reason.as_deref() { Some(x) if !x.is_empty() => Some(x.to_string()), _ => reasons.get(&t.ticket.unwrap_or(0)).filter(|x| !x.is_empty()).cloned() };
        (t.clone(), cr)
    }).collect();
    let eps = episodes(&ts, &bars_of, &info_of);
    lap("usage", &mut tm);
    let missing = eps.iter().filter(|e| !crate::pyfmt::truthy(e.get("balance"))).count();
    if missing > 0 {
        notes.push(format!("청산 직전 잔고가 아직 없는 구간 {missing}개는 사용률을 못 구했어요 (서버가 채우는 중이면 잠시 뒤 다시)."));
    }
    let ut = usage_table(&eps);
    let has = eps.iter().any(|e| !e["max_usage"].is_null());
    Some(json!({"tf": tf, "timings": Map::from_iter(tm.iter().map(|(k, v)| (k.to_string(), json!(r(*v, 2))))), "mt5_ok": true, "summary": summ, "trades": out_trades, "episodes": eps, "usage_table": ut, "notes": notes, "has_usage": has}))
}

struct Job {
    prog: Prog,
    res: Arc<Mutex<Option<Option<Value>>>>,
    done_at: Arc<Mutex<Option<f64>>>,
}

static JOBS: Mutex<Option<HashMap<String, Job>>> = Mutex::new(None);

/// analysis_router 의 _jobs · _ex_jobs - 6초 기다려 보고 안 끝나면 {pending, progress} · 끝난 결과는 10분 기억
///   None 으로 끝난 것(Python 에게 넘김)은 다시 · refresh 면 끝난 것도 다시
async fn job<F, Fut>(key: String, refresh: bool, make: F) -> Option<Value>
where
    F: FnOnce(Prog) -> Fut,
    Fut: std::future::Future<Output = Option<Value>> + Send + 'static,
{
    let (prog, res) = {
        let mut g = JOBS.lock().unwrap();
        let m = g.get_or_insert_with(HashMap::new);
        let t = now_s();
        m.retain(|_, j| j.done_at.lock().unwrap().map(|d| t - d <= KEEP_SEC).unwrap_or(true));
        let reuse = match m.get(&key) {
            Some(j) => match j.res.lock().unwrap().clone() {
                Some(None) => false,
                Some(Some(_)) => !refresh,
                None => true,
            },
            None => false,
        };
        if !reuse {
            let j = Job { prog: Arc::new(Mutex::new("시작".into())), res: Arc::new(Mutex::new(None)), done_at: Arc::new(Mutex::new(None)) };
            let (r2, d2) = (j.res.clone(), j.done_at.clone());
            let fut = make(j.prog.clone());
            tokio::spawn(async move {
                let v = fut.await;
                *r2.lock().unwrap() = Some(v);
                *d2.lock().unwrap() = Some(now_s());
            });
            m.insert(key.clone(), j);
        }
        let j = &m[&key];
        (j.prog.clone(), j.res.clone())
    };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(WAIT_SEC);
    loop {
        if let Some(v) = res.lock().unwrap().clone() {
            return v;
        }
        if std::time::Instant::now() >= until {
            let p = prog.lock().unwrap().clone();
            return Some(json!({"pending": true, "progress": p}));
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// 웹 GET /analysis/{번호} - 결과 또는 pending · None = Python 이
pub async fn get(data: &Path, http: &reqwest::Client, aid: i64, from_ts: i64, to_ts: i64, tf: &str, refresh: bool, now: f64) -> Option<Value> {
    let (d, h, t) = (data.to_path_buf(), http.clone(), tf.to_string());
    job(format!("a|{aid}|{from_ts}|{to_ts}|{tf}"), refresh, move |p| analyze(d, h, aid, from_ts, to_ts, t, now, p)).await
}

// ── TV 코드용: 거래(묶음)마다 들고 있던 동안 최대 평가이익 · 최대 평가손실 (analysis.leg_excursions) ──

#[derive(Debug, Clone)]
pub struct Leg {
    sym: String,
    buy: bool,
    po: f64,
    o: i64,
    c: i64,
    v: f64,
}

/// analysis_router.post_excursions 의 body 읽기 - Err = Python 과 똑같이 못 읽는 모양 (Python 에게)
pub fn parse_rows(body: &Value) -> Result<Vec<Vec<Leg>>, ()> {
    let falsy = |v: &Value| match v {
        Value::Null => true,
        Value::Bool(b) => !b,
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
    };
    let o = body.as_object().ok_or(())?;
    let rows = match o.get("rows") {
        Some(v) if !falsy(v) => v.as_array().ok_or(())?.clone(),
        _ => vec![],
    };
    // float() · int() - Ok(None) = TypeError (그 다리는 빼고) · Err = 글자 등 (Python 에게)
    let fl = |v: &Value| -> Result<Option<f64>, ()> {
        match v {
            Value::Number(n) => n.as_f64().map(Some).ok_or(()),
            Value::Bool(b) => Ok(Some(*b as i64 as f64)),
            Value::String(_) => Err(()),
            _ => Ok(None),
        }
    };
    let it = |v: &Value| -> Result<Option<i64>, ()> {
        match v {
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    return Ok(Some(i));
                }
                if n.is_u64() {
                    return Err(());
                }
                let f = n.as_f64().ok_or(())?.trunc();
                if f.abs() < 9.0e15 { Ok(Some(f as i64)) } else { Err(()) }
            }
            Value::Bool(b) => Ok(Some(*b as i64)),
            Value::String(_) => Err(()),
            _ => Ok(None),
        }
    };
    let mut out = vec![];
    for r0 in rows.iter().take(20000) {
        let legs_v = if falsy(r0) { vec![] } else { r0.as_array().ok_or(())?.clone() };
        let mut legs = vec![];
        for lg in legs_v.iter().take(200) {
            let a = lg.as_array().ok_or(())?;
            if a.is_empty() {
                continue;
            }
            let Some(sym) = a[0].as_str() else { return Err(()) };
            if a.len() < 2 {
                continue;
            }
            let Some(sd) = a[1].as_str() else { return Err(()) };
            let buy = sd.to_lowercase().starts_with('b');
            if a.len() < 3 { continue; }
            let Some(po) = fl(&a[2])? else { continue };
            if a.len() < 4 { continue; }
            let Some(o) = it(&a[3])? else { continue };
            if a.len() < 5 { continue; }
            let Some(c) = it(&a[4])? else { continue };
            if a.len() < 6 { continue; }
            let Some(v) = fl(&a[5])? else { continue };
            legs.push(Leg { sym: sym.to_string(), buy, po, o, c, v });
        }
        out.push(legs);
    }
    Ok(out)
}

fn g6(v: f64) -> f64 {
    crate::pyfmt::g(v).parse().unwrap_or(v)
}

/// analysis.leg_excursions - None = Python 이 (MT5 에 못 붙음 등)
async fn leg_excursions(data: PathBuf, http: reqwest::Client, aid: i64, rows: Vec<Vec<Leg>>, now: f64, p: Prog) -> Option<Value> {
    let legs_all: Vec<&Leg> = rows.iter().flatten().collect();
    let mut notes: Vec<String> = vec![];
    let mut order: Vec<String> = vec![];
    let mut days_of: HashMap<String, BTreeSet<String>> = HashMap::new();
    for lg in &legs_all {
        let mut d = lg.o.div_euclid(86400) * 86400;
        while d <= lg.c {
            if !days_of.contains_key(&lg.sym) {
                order.push(lg.sym.clone());
            }
            days_of.entry(lg.sym.clone()).or_default().insert(day_key(d));
            d += 86400;
        }
    }
    let mut prec: HashMap<(String, String), String> = HashMap::new();
    for sym in &order {
        let ds: Vec<String> = days_of[sym].iter().cloned().collect();
        let got = ensure_days(&data, &http, aid, sym, &ds, now, &p).await?;
        for (d, tfu) in got {
            prec.insert((sym.clone(), d), tfu);
        }
        if ds.len() > MAX_DAYS {
            notes.push(format!("{sym}: 날짜가 많아 {MAX_DAYS}일만 먼저 받았어요. 한 번 더 만들면 이어서 받아요."));
        }
    }
    if !order.is_empty() {
        let c = adb(&data)?;
        for sym in &order {
            let mut q = c.prepare("SELECT day, tf FROM days WHERE symbol=?").ok()?;
            let v: Vec<(String, String)> = q.query_map([sym], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default()))).ok()?.filter_map(|x| x.ok()).collect();
            for (d, tfu) in v {
                prec.entry((sym.clone(), d)).or_insert(tfu);
            }
        }
    }
    let mut pv: Vec<(String, f64)> = vec![];
    let mut mf: Vec<(String, f64)> = vec![];
    for sym in &order {
        let rf = legs_all.iter().rev().find(|lg| &lg.sym == sym).map(|lg| lg.po);
        let mut inf = match rf { Some(x) if x != 0.0 => sym_info(&data, &http, aid, sym, x, now).await, _ => None };
        if inf.is_none() {
            let c = adb(&data)?;
            inf = c.query_row("SELECT pv, margin, ref FROM syminfo WHERE account_id=? AND symbol=?", rusqlite::params![aid, sym],
                              |r| Ok(Info { pv: r.get(0)?, margin: r.get(1)?, rf: r.get(2)? })).ok();
        }
        if let Some(i) = inf {
            if i.margin != 0.0 && i.rf != 0.0 {
                mf.push((sym.clone(), i.margin / i.rf));
            }
        }
        match inf {
            Some(i) if i.pv != 0.0 => pv.push((sym.clone(), i.pv)),
            _ => notes.push(format!("{sym}: 1랏 1포인트 손익을 MT5 에서 받지 못해 최대 이익 · 손실을 빼고 만들었어요.")),
        }
    }
    set(&p, "거래마다 최대 이익 · 손실 재는 중".into());
    let mut arr: HashMap<String, (Vec<i64>, Vec<f64>, Vec<f64>, Vec<i64>)> = HashMap::new();
    for sym in &order {
        let ls: Vec<&&Leg> = legs_all.iter().filter(|lg| &lg.sym == sym).collect();
        let t0 = ls.iter().map(|lg| lg.o).min()?.div_euclid(60) * 60 - 300;
        let t1 = ls.iter().map(|lg| lg.c).max()?;
        let b = bars(&data, sym, t0, t1)?;
        let s: Vec<i64> = b.iter().map(|x| if prec.get(&(sym.clone(), day_key(x.0))).map(|v| v == "M5").unwrap_or(false) { 300 } else { 60 }).collect();
        arr.insert(sym.clone(), (b.iter().map(|x| x.0).collect(), b.iter().map(|x| x.1).collect(), b.iter().map(|x| x.2).collect(), s));
    }
    let mut out: Vec<Value> = vec![];
    for legs in &rows {
        let syms: BTreeSet<&str> = legs.iter().map(|l| l.sym.as_str()).collect();
        if syms.len() != 1 || legs.is_empty() {
            out.push(Value::Null);
            continue;
        }
        let sym = &legs[0].sym;
        let Some(pvs) = pv.iter().find(|x| &x.0 == sym).map(|x| x.1) else { out.push(Value::Null); continue };
        let Some((tt, hh, ll, ss)) = arr.get(sym) else { out.push(Value::Null); continue };
        let w0 = legs.iter().map(|l| l.o).min().unwrap();
        let w1 = legs.iter().map(|l| l.c).max().unwrap();
        let i = tt.partition_point(|x| *x <= w0 - 300);
        let j = tt.partition_point(|x| *x <= w1);
        let (mut best, mut worst): (Option<f64>, Option<f64>) = (None, None);
        for k in i..j.max(i) {
            let (t0, t1) = (tt[k], tt[k] + ss[k]);
            if t1 <= w0 {
                continue;
            }
            let (mut b, mut w, mut held) = (0.0f64, 0.0f64, false);
            for lg in legs {
                if lg.o < t1 && lg.c >= t0 {
                    held = true;
                    let v = lg.v * pvs;
                    if lg.buy {
                        b += (hh[k] - lg.po) * v;
                        w += (ll[k] - lg.po) * v;
                    } else {
                        b += (lg.po - ll[k]) * v;
                        w += (lg.po - hh[k]) * v;
                    }
                }
            }
            if held {
                best = Some(match best { Some(x) if !(b > x) => x, _ => b });
                worst = Some(match worst { Some(x) if !(w < x) => x, _ => w });
            }
        }
        match (best, worst) {
            (Some(b), Some(w)) => {
                let b = if 0.0 > b { 0.0 } else { b };
                let w = if 0.0 < w { 0.0 } else { w };
                out.push(json!([r(b, 2), r(w, 2)]));
            }
            _ => out.push(Value::Null),
        }
    }
    if out.iter().any(|x| x.is_null()) && notes.is_empty() {
        notes.push("일부 거래는 그 시간 1분봉이 없어 최대 이익 · 손실을 빼고 만들었어요.".into());
    }
    let mfm: Map<String, Value> = mf.iter().map(|(k, v)| (k.clone(), json!(g6(*v)))).collect();
    let pvm: Map<String, Value> = pv.iter().map(|(k, v)| (k.clone(), json!(g6(*v)))).collect();
    Some(json!({"rows": out, "notes": notes, "mt5_ok": true, "mf": mfm, "pv": pvm}))
}

/// 웹 POST /analysis/{번호}/excursions - 결과 또는 pending · None = Python 이
pub async fn excursions(data: &Path, http: &reqwest::Client, aid: i64, rows: Vec<Vec<Leg>>, now: f64) -> Option<Value> {
    let key = format!("x|{aid}|{:?}", rows);
    let (d, h) = (data.to_path_buf(), http.clone());
    job(key, false, move |p| leg_excursions(d, h, aid, rows, now, p)).await
}
