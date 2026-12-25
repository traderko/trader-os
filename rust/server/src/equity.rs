//! 📈 평가금 1분 기록 (services/equity_log.py 와 같음) - data/equity.db
//!   계좌마다 10초에 한 번 워커에게 /account-info → 그 분의 값에 합침 (마지막 · 최저 · 최고 평가금 · 증거금)
//!   분이 바뀌면 그 분을 저장 · 지금 분도 10초마다 덮어 써 둠 (Python 이 DB 에서 바로 최신 값을 읽게)
//!   잔고가 바뀌면 입출금 내역(/balances)을 확인해 flows 에 적고, 새 입금 · 출금은 Python 에게 알림 (출금 알림 · 기부 몫)
//!   돌고 있으면 /rs/health 의 jobs 에 "equity" → Python 은 직접 읽거나 쓰지 않음

use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const POLL_SEC: f64 = 10.0;
const DEPOSIT_ALERT_SEC: f64 = 6.0 * 3600.0;
const KST: i64 = 9 * 3600;

#[derive(Clone)]
struct Cur {
    ts: i64,
    bal: f64,
    eq: f64,
    lo: f64,
    hi: f64,
    margin: f64,
}

#[derive(Default)]
struct St {
    cur: HashMap<i64, Cur>,
    last_obs: HashMap<i64, f64>,
    last_bal: HashMap<i64, f64>,
    fail_until: HashMap<i64, f64>,
    flow_check: HashSet<i64>,
    dirty: Vec<(i64, Cur)>,       // 저장할 분
}

static ST: Mutex<Option<St>> = Mutex::new(None);

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn with<R>(f: impl FnOnce(&mut St) -> R) -> R {
    let mut g = ST.lock().unwrap();
    f(g.get_or_insert_with(St::default))
}

fn fnum(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(*b as i64 as f64),
        _ => None,
    }
}

/// worker /account-info 결과를 볼 때마다 (Python observe 와 같음)
pub fn observe(aid: i64, info: &Value) {
    if !RUNNING.load(Ordering::SeqCst) {
        return;
    }
    let (Some(bal), Some(eq)) = (fnum(info.get("balance")), fnum(info.get("equity"))) else { return };
    let margin = match info.get("margin") { Some(v) if crate::pyfmt::truthy(Some(v)) => fnum(Some(v)).unwrap_or(0.0), _ => 0.0 };
    let now = now_s();
    let ts = (now / 60.0).floor() as i64 * 60;
    with(|s| {
        s.last_obs.insert(aid, now);
        if let Some(b) = s.cur.get(&aid).cloned() {
            if b.ts != ts {
                s.dirty.push((aid, b));
                s.cur.remove(&aid);
            }
        }
        match s.cur.get_mut(&aid) {
            Some(b) => {
                b.bal = bal;
                b.eq = eq;
                b.lo = b.lo.min(eq);
                b.hi = b.hi.max(eq);
                b.margin = margin;
            }
            None => {
                s.cur.insert(aid, Cur { ts, bal, eq, lo: eq, hi: eq, margin });
            }
        }
    });
}

fn r4(x: f64) -> f64 {
    format!("{:.4}", x).parse().unwrap_or(x)
}

fn pct(eq: f64, bal: f64) -> Option<f64> {
    (bal > 0.0).then(|| r4((eq - bal) / bal * 100.0))
}

fn mpct(eq: f64, bal: f64, m: f64) -> Option<f64> {
    (m > 0.0).then(|| r4((eq - bal) / m * 100.0))
}

fn open(data: &Path) -> rusqlite::Result<Connection> {
    let c = Connection::open(data.join("equity.db"))?;
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    c.pragma_update(None, "journal_mode", "WAL")?;
    c.execute("CREATE TABLE IF NOT EXISTS equity (
        account_id INTEGER, ts INTEGER, balance REAL, equity REAL, equity_min REAL, equity_max REAL, margin REAL,
        PRIMARY KEY (account_id, ts))", [])?;
    c.execute("CREATE TABLE IF NOT EXISTS flows (
        account_id INTEGER, ticket INTEGER, ts INTEGER, amount REAL, PRIMARY KEY (account_id, ticket))", [])?;
    let cols: Vec<String> = c.prepare("PRAGMA table_info(equity)")?.query_map([], |r| r.get::<_, String>(1))?.collect::<Result<_, _>>()?;
    if !cols.iter().any(|x| x == "pct") {
        for k in ["pct", "pct_min", "pct_max"] {
            c.execute(&format!("ALTER TABLE equity ADD COLUMN {k} REAL"), [])?;
        }
        c.execute("UPDATE equity SET
            pct = ROUND((equity - balance) / balance * 100, 4),
            pct_min = ROUND((COALESCE(equity_min, equity) - balance) / balance * 100, 4),
            pct_max = ROUND((COALESCE(equity_max, equity) - balance) / balance * 100, 4)
            WHERE balance > 0", [])?;
    }
    if !cols.iter().any(|x| x == "mpct") {
        for k in ["mpct", "mpct_min", "mpct_max"] {
            c.execute(&format!("ALTER TABLE equity ADD COLUMN {k} REAL"), [])?;
        }
        c.execute("UPDATE equity SET
            mpct = ROUND((equity - balance) / margin * 100, 4),
            mpct_min = ROUND((COALESCE(equity_min, equity) - balance) / margin * 100, 4),
            mpct_max = ROUND((COALESCE(equity_max, equity) - balance) / margin * 100, 4)
            WHERE margin > 0", [])?;
    }
    Ok(c)
}

fn write(c: &Connection, aid: i64, b: &Cur) -> rusqlite::Result<()> {
    c.execute("INSERT OR REPLACE INTO equity
        (account_id, ts, balance, equity, equity_min, equity_max, margin, pct, pct_min, pct_max, mpct, mpct_min, mpct_max)
        VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)",
        rusqlite::params![aid, b.ts, b.bal, b.eq, b.lo, b.hi, b.margin, pct(b.eq, b.bal), pct(b.lo, b.bal), pct(b.hi, b.bal),
                          mpct(b.eq, b.bal, b.margin), mpct(b.lo, b.bal, b.margin), mpct(b.hi, b.bal, b.margin)])?;
    Ok(())
}

/// 끝난 분 저장 + 잔고가 바뀌었으면 입출금 확인 표시 · 지금 분도 덮어 써 둠
fn flush(data: &Path) {
    let (done, live) = with(|s| {
        let now_min = (now_s() / 60.0).floor() as i64 * 60;
        let old: Vec<i64> = s.cur.iter().filter(|(_, b)| b.ts < now_min).map(|(a, _)| *a).collect();
        for a in old {
            let b = s.cur.remove(&a).unwrap();
            s.dirty.push((a, b));
        }
        let done = std::mem::take(&mut s.dirty);
        for (a, b) in &done {
            if let Some(prev) = s.last_bal.get(a) {
                if (prev - b.bal).abs() > 1e-6 {
                    s.flow_check.insert(*a);
                }
            }
            s.last_bal.insert(*a, b.bal);
        }
        let live: Vec<(i64, Cur)> = s.cur.iter().map(|(a, b)| (*a, b.clone())).collect();
        (done, live)
    });
    if done.is_empty() && live.is_empty() {
        return;
    }
    match open(data) {
        Ok(c) => {
            for (a, b) in done.iter().chain(live.iter()) {
                if let Err(e) = write(&c, *a, b) {
                    eprintln!("[rs equity] 저장 실패: {e}");
                }
            }
        }
        Err(e) => eprintln!("[rs equity] DB 못 엶: {e}"),
    }
}

pub fn parse_time_pub(v: &Value) -> Option<f64> {
    parse_time(v)
}

/// Python datetime.fromisoformat (+ 'Z') → 유닉스 초 · 시간대가 없으면 한국 시간
fn parse_time(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => {
            let x = n.as_f64()?;
            Some(if x > 1e11 { x / 1000.0 } else { x })
        }
        Value::String(s) => {
            let s = s.trim().replace('Z', "+00:00");
            let (dt, off) = match s.rfind(['+', '-']).filter(|i| *i > 10) {
                Some(i) => (&s[..i], Some(&s[i..])),
                None => (s.as_str(), None),
            };
            let (d, t) = dt.split_once(['T', ' ']).unwrap_or((dt, "00:00:00"));
            let dp: Vec<i64> = d.split('-').map(|x| x.parse().ok()).collect::<Option<_>>()?;
            if dp.len() != 3 {
                return None;
            }
            let (hms, frac) = t.split_once('.').unwrap_or((t, ""));
            let tp: Vec<i64> = hms.split(':').map(|x| x.parse().ok()).collect::<Option<_>>()?;
            let (h, mi, se) = (tp[0], *tp.get(1).unwrap_or(&0), *tp.get(2).unwrap_or(&0));
            let fr: f64 = if frac.is_empty() { 0.0 } else { format!("0.{frac}").parse().ok()? };
            let days = crate::lock::days_from_civil(dp[0], dp[1], dp[2]);
            let local = days as f64 * 86400.0 + (h * 3600 + mi * 60 + se) as f64 + fr;
            let off_s = match off {
                None => KST,
                Some(o) => {
                    let sign = if o.starts_with('-') { -1 } else { 1 };
                    let (oh, om) = o[1..].split_once(':').unwrap_or((&o[1..], "0"));
                    sign * (oh.parse::<i64>().ok()? * 3600 + om.parse::<i64>().ok()? * 60)
                }
            };
            Some(local - off_s as f64)
        }
        _ => None,
    }
}

/// api/account_router.py _drop_failed_withdrawals - 출금했다가 같은 금액으로 되돌려 받은 것 (둘 다 뺌)
fn drop_failed(deps: &[Value], wds: &[Value]) -> (Vec<Value>, Vec<Value>) {
    let amt = |v: &Value| fnum(v.get("amount")).unwrap_or(0.0);
    let mut ds: Vec<(usize, &Value)> = deps.iter().enumerate().collect();
    ds.sort_by(|a, b| {
        let (x, y) = (parse_time(&a.1["time"]).unwrap_or(f64::MAX), parse_time(&b.1["time"]).unwrap_or(f64::MAX));
        x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut ws: Vec<&Value> = wds.iter().collect();
    ws.sort_by(|a, b| {
        let (x, y) = (parse_time(&a["time"]).unwrap_or(f64::MIN), parse_time(&b["time"]).unwrap_or(f64::MIN));
        x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut used: HashSet<usize> = HashSet::new();
    let mut keep_w = vec![];
    for w in ws {
        let (wt, wa) = (parse_time(&w["time"]), amt(w).abs());
        let mut hit = None;
        for (i, d) in &ds {
            if used.contains(i) || (amt(d).abs() - wa).abs() > 0.01 {
                continue;
            }
            if let (Some(wt), Some(dt)) = (wt, parse_time(&d["time"])) {
                if !(wt <= dt && dt <= wt + 7.0 * 86400.0) {
                    continue;
                }
            }
            hit = Some(*i);
            break;
        }
        match hit {
            Some(i) => { used.insert(i); }
            None => keep_w.push(w.clone()),
        }
    }
    let keep_d = deps.iter().enumerate().filter(|(i, _)| !used.contains(i)).map(|(_, d)| d.clone()).collect();
    (keep_d, keep_w)
}

fn kst_iso(t: f64) -> String {
    let s = t.floor() as i64 + KST;
    let us = ((t - t.floor()) * 1e6).round() as i64;
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    let base = format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", r / 3600, r % 3600 / 60, r % 60);
    if us > 0 && us < 1_000_000 { format!("{base}.{us:06}") } else { base }
}

async fn check_flows(data: &Path, http: &reqwest::Client, py: &str, aid: i64) -> Option<()> {
    let now = now_s();
    let url = format!("http://127.0.0.1:{}/balances", crate::WORKER_PORT_BASE + aid);
    let r: Value = tokio::time::timeout(std::time::Duration::from_secs(15),
        http.get(url).query(&[("start_time", kst_iso(now - 3.0 * 86400.0)), ("end_time", kst_iso(now + 3600.0))]).send()).await.ok()?.ok()?
        .error_for_status().ok()?.json().await.ok()?;
    let deps = r["deposits"].as_array().cloned().unwrap_or_default();
    let wds = r["withdrawals"].as_array().cloned().unwrap_or_default();
    let mut rows: Vec<(i64, f64, f64)> = vec![];    // ticket, ts, amount
    for f in deps.iter().chain(wds.iter()) {
        let t = parse_time(&match &f["time"] { Value::String(s) => Value::String(s.clone()), Value::Null => continue, v => Value::String(v.to_string()) });
        let tk = match &f["ticket"] { Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|x| x.trunc() as i64)), Value::String(s) => s.trim().parse().ok(), _ => None };
        let am = fnum(f.get("amount"));
        if let (Some(t), Some(tk), Some(am)) = (t, tk, am) {
            rows.push((tk, t.trunc(), am));
        }
    }
    if rows.is_empty() {
        return Some(());
    }
    let dp = data.to_path_buf();
    let rows2 = rows.clone();
    let had: HashSet<i64> = tokio::task::spawn_blocking(move || -> Option<HashSet<i64>> {
        let c = open(&dp).ok()?;
        let had: HashSet<i64> = c.prepare("SELECT ticket FROM flows WHERE account_id = ?").ok()?
            .query_map([aid], |r| r.get::<_, i64>(0)).ok()?.collect::<Result<_, _>>().ok()?;
        for (tk, ts, am) in &rows2 {
            c.execute("INSERT OR IGNORE INTO flows VALUES (?,?,?,?)", rusqlite::params![aid, tk, *ts as i64, am]).ok()?;
        }
        Some(had)
    }).await.ok()??;
    let (kd, kw) = drop_failed(&deps, &wds);
    let tset = |xs: &[Value]| -> HashSet<i64> { xs.iter().filter_map(|x| match &x["ticket"] { Value::Number(n) => n.as_i64(), Value::String(s) => s.trim().parse().ok(), _ => None }).collect() };
    let (real, real_wd) = (tset(&kd), tset(&kw));
    let (mut nd, mut nw) = (vec![], vec![]);
    for (tk, ts, am) in rows {
        let fresh = !had.contains(&tk) && !had.is_empty() && now - ts <= DEPOSIT_ALERT_SEC;
        if am > 0.0 && real.contains(&tk) && fresh {
            nd.push(json!([aid, am, ts as i64]));
        }
        if am < 0.0 && real_wd.contains(&tk) && fresh {
            nw.push(json!([aid, -am, ts as i64]));
        }
    }
    if !nd.is_empty() || !nw.is_empty() {
        let sent = !crate::nopy() && matches!(http.post(format!("{py}/internal/equity-events")).json(&json!({"deposits": nd, "withdrawals": nw})).send().await, Ok(r) if r.status().is_success());
        if !sent {
            flows_local(data, http, py, &nd, &nw).await;      // 🦀 Python 이 없으면 Rust 가 (withdraw_notice.deposits_once)
        }
    }
    Some(())
}

fn kst_mdhm(ts: i64) -> String {
    let x = ts + 9 * 3600;
    let (_, m, d) = crate::lock::civil_from_days(x.div_euclid(86400));
    let r = x.rem_euclid(86400);
    format!("{m:02}/{d:02} {:02}:{:02}", r / 3600, r % 3600 / 60)
}

fn acc_num(data: &Path, aid: i64) -> Option<String> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    c.query_row("SELECT account_number FROM accounts WHERE id = ?", [aid], |r| r.get::<_, String>(0)).ok()
}

/// services/withdraw_notice.py deposits_once - 새 출금 → 기부 몫 (services/donate.py add · message) · 새 입금 → 입금 확인 알림
pub(crate) async fn flows_local(data: &Path, http: &reqwest::Client, py: &str, nd: &[Value], nw: &[Value]) {
    let nc = crate::notify::Ctx { data, http, py };
    let st = crate::settings::get(data).unwrap_or(Value::Null);
    let rate = crate::fx::rate().map(|x| x.0);
    let won = |v: f64| match rate { Some(r) if r != 0.0 => format!(" (≈₩{})", crate::live::fc(crate::fx::py_round(v * r) as f64, 0, false)), _ => String::new() };
    let r2 = |x: f64| (x * 100.0).round() / 100.0;
    for w in nw {
        let (aid, amount, ts) = (w[0].as_i64().unwrap_or(0), w[1].as_f64().unwrap_or(0.0), w[2].as_i64().unwrap_or(0));
        let pn = st.get("pnl").cloned().unwrap_or(Value::Null);
        let enabled = crate::pyfmt::truthy(pn.get("donate_enabled"));
        let pct = match pn.get("donate_pct").filter(|v| crate::pyfmt::truthy(Some(v))).and_then(|v| crate::pyfmt::float(v)) { Some(Ok(x)) if x != 0.0 => x, _ => 10.0 };
        if !enabled || amount <= 0.0 {
            continue;
        }
        let account = acc_num(data, aid).unwrap_or_else(|| aid.to_string());
        let it = json!({"ts": ts, "account": account, "wd": r2(amount), "pct": pct, "due": r2(amount * pct / 100.0), "done": false});
        let p = data.join("donate.json");
        let mut d: Value = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice(&b).ok()).filter(|v: &Value| v.is_object()).unwrap_or(json!({"items": []}));
        if !d["items"].is_array() {
            d["items"] = json!([]);
        }
        let mut items = d["items"].as_array().cloned().unwrap_or_default();
        items.push(it.clone());
        let n = items.len();
        d["items"] = Value::Array(items.into_iter().skip(n.saturating_sub(2000)).collect());
        let tmp = data.join("donate.json.tmp");
        if std::fs::write(&tmp, serde_json::to_string_pretty(&d).unwrap_or_default()).is_err() || std::fs::rename(&tmp, &p).is_err() {
            continue;
        }
        let pend: f64 = d["items"].as_array().map(|a| a.iter().filter(|x| !crate::pyfmt::truthy(x.get("done"))).filter_map(|x| x["due"].as_f64()).sum()).unwrap_or(0.0);
        let due = it["due"].as_f64().unwrap_or(0.0);
        let mut t = format!("🤲 오늘 기부 몫 · 출금 ${} ({} · {})의 {}%\n<b>${}</b>{}", crate::live::fc(it["wd"].as_f64().unwrap_or(0.0), 2, false),
                            it["account"].as_str().unwrap_or(""), kst_mdhm(ts), crate::pyfmt::g(pct), crate::live::fc(due, 2, false), won(due));
        if pend > due + 0.005 {
            t += &format!("\n아직 안 한 기부 몫 합계 ${}{}", crate::live::fc(pend, 2, false), won(pend));
        }
        t += "\n<i>기부했으면 /기부 했음</i>";
        crate::notify::html(&nc, Some("donate"), &t, &json!({})).await;
    }
    let fx = crate::live::Fx { rate, krw: crate::pyfmt::truthy(st["display"].get("krw")), bal: false, sltp_raw: false };
    for w in nd {
        let (aid, amount, ts) = (w[0].as_i64().unwrap_or(0), w[1].as_f64().unwrap_or(0.0), w[2].as_i64().unwrap_or(0));
        let name = acc_num(data, aid).map(|s| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")).unwrap_or_else(|| aid.to_string());
        let t = format!("📥 입금 확인 · <b>{name}</b>\n<b>+{}</b>{}  ({})\n🧾 <i>입금한 돈은 이제 내 돈이 아닙니다. 계좌의 증거금은 내 돈이 아니에요.\n내 돈은 출금해서 통장에 들어온 돈뿐입니다.</i>",
                        crate::live::fc(amount, 2, false), fx.suffix(amount, true), kst_mdhm(ts));
        crate::notify::html(&nc, Some("deposit"), &t, &json!({})).await;
    }
}

fn account_ids(data: &Path) -> Vec<i64> {
    let Ok(c) = Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
    let Ok(mut q) = c.prepare("SELECT id FROM accounts WHERE archived = 0 ORDER BY id") else { return vec![] };
    q.query_map([], |r| r.get::<_, i64>(0)).map(|r| r.filter_map(|x| x.ok()).collect()).unwrap_or_default()
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_equity.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(15)).await;
    loop {
        let now = now_s();
        let d2 = data.clone();
        let ids = tokio::task::spawn_blocking(move || account_ids(&d2)).await.unwrap_or_default();
        for aid in ids {
            let (due, ok) = with(|s| (now - s.last_obs.get(&aid).copied().unwrap_or(0.0) >= POLL_SEC - 1.0, now >= s.fail_until.get(&aid).copied().unwrap_or(0.0)));
            if due && ok {
                let url = format!("http://127.0.0.1:{}/account-info", crate::WORKER_PORT_BASE + aid);
                let got = tokio::time::timeout(std::time::Duration::from_secs(8), async {
                    let r = http.get(&url).send().await.ok()?;
                    if !r.status().is_success() {
                        return None;
                    }
                    r.json::<Value>().await.ok()
                }).await.ok().flatten();
                match got {
                    Some(v) => observe(aid, &v),
                    None => with(|s| { s.fail_until.insert(aid, now + 60.0); }),
                }
            }
        }
        let d2 = data.clone();
        let _ = tokio::task::spawn_blocking(move || flush(&d2)).await;
        let checks: Vec<i64> = with(|s| s.flow_check.iter().copied().collect());
        for aid in checks {
            if check_flows(&data, &http, &py, aid).await.is_some() {
                with(|s| { s.flow_check.remove(&aid); });
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(POLL_SEC as u64)).await;
    }
}

/// 맞춰 보기용 - {deposits, withdrawals} → 남는 입금 · 출금 (Python _drop_failed_withdrawals 와 같은지) + 각 시각
pub fn debug(v: &Value) -> Value {
    let d = v["deposits"].as_array().cloned().unwrap_or_default();
    let w = v["withdrawals"].as_array().cloned().unwrap_or_default();
    let (kd, kw) = drop_failed(&d, &w);
    let times: Vec<Value> = d.iter().chain(w.iter()).map(|x| parse_time(&x["time"]).map(|t| json!(t)).unwrap_or(Value::Null)).collect();
    json!({"deposits": kd, "withdrawals": kw, "times": times})
}
