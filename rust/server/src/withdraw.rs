//! 💸 출금 알림 (services/withdraw_notice.py 의 정기 알림 · 큰 수익 알림) + 출금 가능액 계산 (api/account_router.get_withdraw_rule)
//!   장 바뀌기 '알림 시각'(기본 30분) 전 · 출금이 잡히면 확인 · 오늘 실현 수익이 단계를 넘으면 큰 수익 알림
//!   상태 data/withdraw_notice.json 은 Rust 가 맡은 동안 Rust 만 씀 · 보내기는 Python 중요도 규칙 그대로 (/internal/send-html)
//!   /출금 보기 (cmd) 도 여기 · 새 입금 알림 · 기부 몫 (equity 기록이 잡은 것) · /출금 설정 바꾸기는 그대로 Python

use crate::live::{fc, fsum};
use crate::pyfmt::{g, truthy};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const CHECK_SEC: f64 = 120.0;
const BIG_RECHECK_SEC: f64 = 300.0;
const WD_LINE: &str = "💵 <i>출금해서 통장에 들어와야 진짜 내 돈입니다. 계좌에 있는 수익은 아직 시장 돈이에요.</i>";
const WD_DONE_LINE: &str = "💵 <i>이제 진짜 내 돈이 됐습니다. 통장에 들어온 돈만 내 돈이에요.</i>";

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn boff(t: i64) -> i64 {
    crate::lock::broker_off(t * 1_000_000) / 1_000_000
}

/// 거래일 (뉴욕 18:00 에 바뀜) - 날짜 번호
pub(crate) fn trading_day(now: f64) -> i64 {
    let n = now.floor() as i64;
    (n + boff(n) - 3600).div_euclid(86400)
}

/// 그 날짜 뉴욕 18:00 (유닉스 초)
pub(crate) fn ny18(day: i64) -> i64 {
    let guess = day * 86400 + 22 * 3600;
    day * 86400 + 18 * 3600 - (boff(guess) - 7 * 3600)
}

pub(crate) fn day_start(now: f64) -> i64 {
    ny18(trading_day(now) - 1)
}

pub(crate) fn next_day_start(now: f64) -> i64 {
    ny18(trading_day(now))
}

fn kst_iso(t: i64) -> String {
    crate::lock::kst_iso(t * 1_000_000)
}

fn kst_hm(t: i64) -> String {
    let r = (t + 9 * 3600).rem_euclid(86400);
    format!("{:02}:{:02}", r / 3600, r % 3600 / 60)
}

fn r2(v: f64) -> f64 {
    format!("{:.2}", v).parse().unwrap_or(v)
}

fn num(v: &Value) -> f64 {
    match v { Value::Number(n) => n.as_f64().unwrap_or(0.0), Value::String(s) => s.trim().parse().unwrap_or(0.0), _ => 0.0 }
}

fn day_iso(day: i64) -> String {
    let (y, m, d) = crate::lock::civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

fn db_str(t: i64) -> String {
    let (y, m, d) = crate::lock::civil_from_days(t.div_euclid(86400));
    let r = t.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.000000", r / 3600, r % 3600 / 60, r % 60)
}

enum WErr {
    NoWorker,
    Other,
}

async fn wget(http: &reqwest::Client, aid: i64, path: &str, q: &[(&str, String)]) -> Result<Value, WErr> {
    let url = format!("http://127.0.0.1:{}{path}", crate::WORKER_PORT_BASE + aid);
    let r = match http.get(url).query(q).send().await {
        Ok(r) => r,
        Err(e) if e.is_connect() => return Err(WErr::NoWorker),
        Err(_) => return Err(WErr::Other),
    };
    if r.status().as_u16() == 503 {
        return Err(WErr::NoWorker);
    }
    if !r.status().is_success() {
        return Err(WErr::Other);
    }
    r.json().await.map_err(|_| WErr::Other)
}

fn parse_t(v: &Value) -> Option<f64> {
    crate::equity::parse_time_pub(v)
}

/// api/account_router.get_withdraw_rule (계좌 id) - None 이면 계산 못 함 (Python 이 오류를 낸 경우)
pub async fn rule(data: &Path, http: &reqwest::Client, aid: i64) -> Option<Value> {
    let st = settings(data);
    let pct = match st.get("pnl").and_then(|p| p.get("withdraw_pct")) { None => 50.0, Some(v) => crate::pyfmt::float(v)?.ok()? };
    let now = now_s();
    let (day, start, end) = (day_iso(trading_day(now)), day_start(now), next_day_start(now));
    let mut source = "mt5";
    let live: Result<Value, WErr> = async {
        let b0 = wget(http, aid, "/balance-at", &[("before_time", kst_iso(start))]).await?;
        let b1 = wget(http, aid, "/balance-at", &[("before_time", kst_iso(end))]).await?;
        let flows = wget(http, aid, "/balances", &[("start_time", kst_iso(start - 7 * 86400)), ("end_time", kst_iso(end))]).await?;
        let deps = flows["deposits"].as_array().cloned().ok_or(WErr::Other)?;
        let wds_all = flows["withdrawals"].as_array().cloned().ok_or(WErr::Other)?;
        let (kd, kw, canceled) = crate::report::drop_failed(&deps, &wds_all);
        // 오늘 스톱아웃 청산 시각들
        let dbp = data.join("traderos.db");
        let (s1, e1) = (db_str(start), db_str(end));
        let so: Vec<f64> = tokio::task::spawn_blocking(move || -> Option<Vec<f64>> {
            let c = rusqlite::Connection::open_with_flags(&dbp, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
            let mut q = c.prepare("SELECT close_time FROM trades WHERE account_id = ? AND close_reason = 'stopout' AND close_time >= ? AND close_time < ?").ok()?;
            let rows: Vec<Option<String>> = q.query_map(rusqlite::params![aid, s1, e1], |r| r.get(0)).ok()?.filter_map(|x| x.ok()).collect();
            Some(rows.into_iter().flatten().filter_map(|t| parse_t(&Value::String(t.replace(' ', "T") + "+00:00"))).collect())
        }).await.ok().flatten().ok_or(WErr::Other)?;
        let mut calc_from = start as f64;
        let mut reset = Value::Null;
        let mut today_deps: Vec<(&Value, f64)> = kd.iter().filter_map(|d| parse_t(&d["time"]).filter(|t| (start as f64) <= *t && *t < end as f64).map(|t| (d, t))).collect();
        today_deps.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
        let b0v = num(&b0["balance"]);
        for (d, t) in today_deps {
            let before = num(&wget(http, aid, "/balance-at", &[("before_time", kst_iso(t.floor() as i64 - 1) )]).await?["balance"]);
            if so.iter().any(|x| *x <= t) || before < (0.1 * b0v).max(1.0) {
                calc_from = t;
                reset = json!({"time": kst_iso(t.floor() as i64), "amount": d["amount"], "balance_before": before});
            }
        }
        let today = |f: &Value| parse_t(&f["time"]).map(|t| calc_from <= t && t < end as f64).unwrap_or(false);
        let dt = fsum(deps.iter().filter(|d| today(d)).map(|d| num(&d["amount"])));
        let rwt = fsum(wds_all.iter().filter(|w| today(w)).map(|w| num(&w["amount"]).abs()));
        let wt = fsum(kw.iter().filter(|w| today(w)).map(|w| num(&w["amount"]).abs()));
        let ct = fsum(canceled.iter().filter(|c| today(&c["withdrawal"]) || today(&c["refund"])).map(|c| num(&c["amount"])));
        let sb = if reset.is_null() { b0v } else { num(&reset["balance_before"]) };
        let bal = num(&b1["balance"]);
        let mut d = json!({"day": day, "start_balance": sb, "balance": bal, "reset": reset, "deposit_total": dt,
                           "raw_withdrawal_total": rwt, "withdrawal_total": wt, "canceled_total": ct});
        d["net_profit"] = json!(bal - sb - dt + rwt);
        crate::report::save_cache(data, aid, "withdraw-day", &d);
        Ok(d)
    }.await;
    let data_v = match live {
        Ok(d) => d,
        Err(WErr::Other) => return None,
        Err(WErr::NoWorker) => {
            let cached: Option<Value> = std::fs::read(data.join("report_cache").join(aid.to_string()).join("withdraw-day.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
            match cached {
                Some(c) if c["day"].as_str() == Some(day.as_str()) => {
                    source = "cache";
                    c
                }
                _ => {
                    let dbp = data.join("traderos.db");
                    let (s1, e1) = (db_str(start), db_str(end));
                    let rows: Vec<(f64, f64)> = tokio::task::spawn_blocking(move || -> Option<Vec<(f64, f64)>> {
                        let c = rusqlite::Connection::open_with_flags(&dbp, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
                        let mut q = c.prepare("SELECT profit, commission FROM trades WHERE account_id = ? AND close_time IS NOT NULL AND close_time >= ? AND close_time < ?").ok()?;
                        let v = q.query_map(rusqlite::params![aid, s1, e1], |r| Ok((r.get::<_, Option<f64>>(0)?.unwrap_or(0.0), r.get::<_, Option<f64>>(1)?.unwrap_or(0.0)))).ok()?.filter_map(|x| x.ok()).collect();
                        Some(v)
                    }).await.ok().flatten()?;
                    source = "trades";
                    json!({"day": day, "balance": null, "start_balance": null, "deposit_total": 0, "withdrawal_total": 0,
                           "net_profit": fsum(rows.iter().map(|(p, c)| p - c.abs()))})
                }
            }
        }
    };
    let net = num(&data_v["net_profit"]);
    let wd = num(&data_v["withdrawal_total"]);
    let allowed = net.max(0.0) * pct / 100.0;
    let mut withdrawable = (allowed - wd).max(0.0);
    if !data_v["balance"].is_null() {
        withdrawable = withdrawable.min(num(&data_v["balance"]).max(0.0));
    }
    let o = |k: &str| if data_v[k].is_null() { Value::Null } else { json!(r2(num(&data_v[k]))) };
    Some(json!({
        "pct": pct, "available": true, "source": source, "cached_at": data_v.get("cached_at").cloned().unwrap_or(Value::Null),
        "day": day, "reset_at": kst_iso(end),
        "start_balance": o("start_balance"), "balance": o("balance"),
        "deposit_total": r2(num(&data_v["deposit_total"])), "withdrawal_total": r2(wd),
        "raw_withdrawal_total": r2(if data_v.get("raw_withdrawal_total").is_some() { num(&data_v["raw_withdrawal_total"]) } else { wd }),
        "net_profit": r2(net), "allowed": r2(allowed), "withdrawable": r2(withdrawable),
        "canceled_total": r2(num(&data_v["canceled_total"])), "over": r2((wd - allowed).max(0.0)),
        "reset": data_v.get("reset").cloned().unwrap_or(Value::Null),
    }))
}

// ── 알림 ──

struct Cfg {
    enabled: bool,
    lead_min: i64,
    links: Vec<(&'static str, &'static str, String)>,
    big_enabled: bool,
    big_pct: f64,
}

fn cfg(st: &Value) -> Cfg {
    let raw = match st.get("withdraw_notice") { Some(Value::Object(o)) => Value::Object(o.clone()), _ => json!({}) };
    let lead = match raw.get("lead_min") { None => 30, Some(v) => match crate::pyfmt::int(v) { Some(Ok(x)) => x.clamp(10, 300), _ => 30 } };
    let mut links = vec![("infinox", "인피녹스", "https://myaccount.infinox.com/ko/funds/withdraw".to_string()), ("hantec", "한텍", "https://portal-mu.hmarkets.com/#walletbal".to_string())];
    if let Some(Value::Object(l)) = raw.get("links") {
        for (k, u) in l {
            if let (Some(x), Some(u)) = (links.iter_mut().find(|x| x.0 == k), u.as_str()) {
                if u.starts_with("https://") {
                    x.2 = u.to_string();
                }
            }
        }
    }
    let big = match raw.get("big_pct") { None => 20.0, Some(v) => match crate::pyfmt::float(v) { Some(Ok(x)) => x.clamp(5.0, 500.0), _ => 20.0 } };
    let b = |k: &str| raw.get(k).map(|v| truthy(Some(v))).unwrap_or(true);
    Cfg { enabled: b("enabled"), lead_min: lead, links, big_enabled: b("big_enabled"), big_pct: big }
}

fn settings(data: &Path) -> Value {
    std::fs::read(data.join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null)
}

static BROKER: Mutex<Option<HashMap<i64, String>>> = Mutex::new(None);

async fn broker_of(http: &reqwest::Client, aid: i64) -> String {
    if let Some(b) = BROKER.lock().unwrap().as_ref().and_then(|m| m.get(&aid)) {
        return b.clone();
    }
    let url = format!("http://127.0.0.1:{}/account-info", crate::WORKER_PORT_BASE + aid);
    let info = tokio::time::timeout(std::time::Duration::from_secs(5), async { http.get(&url).send().await.ok()?.json::<Value>().await.ok() }).await.ok().flatten();
    let Some(info) = info else { return String::new() };
    let s = |k: &str| match &info[k] { Value::String(x) => x.clone(), Value::Null => String::new(), v if !truthy(Some(v)) => String::new(), v => v.to_string() };
    let name = format!("{} {}", s("company"), s("server")).to_lowercase();
    let b = if name.contains("infinox") || name.contains("ix capital") { "infinox" } else if name.contains("hantec") { "hantec" } else { "" };
    BROKER.lock().unwrap().get_or_insert_with(HashMap::new).insert(aid, b.to_string());
    b.to_string()
}

fn fx_suffix(st: &Value, v: f64, sign: bool) -> String {
    let fx = crate::live::Fx { rate: crate::fx::rate().map(|x| x.0).filter(|r| *r != 0.0), krw: truthy(st["display"].get("krw")), bal: false, sltp_raw: true };
    fx.suffix(v, sign)
}

async fn message(st: &Value, http: &reqwest::Client, c: &Cfg, aid: i64, num_: &str, r: &Value, head: &str) -> (String, Value) {
    let b = broker_of(http, aid).await;
    let link = c.links.iter().find(|x| x.0 == b);
    let base = if truthy(r.get("reset")) { "재입금 뒤 순수익" } else { "오늘 순수익" };
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;");
    let wv = num(&r["withdrawable"]);
    let wt = num(&r["withdrawal_total"]);
    let mut lines = vec![
        format!("{head} · <b>{}</b>{}", esc(num_), link.map(|l| format!(" ({})", l.1)).unwrap_or_default()),
        format!("<b>{}</b>{}  ({base} {}의 {}%{})", fc(wv, 2, false), fx_suffix(st, wv, false), fc(num(&r["net_profit"]), 2, true), g(num(&r["pct"])),
                if truthy(r.get("withdrawal_total")) { format!(" − 출금 {}", fc(wt, 2, false)) } else { String::new() }),
    ];
    if truthy(r.get("over")) {
        lines.push(format!("⚠️ 오늘 규칙보다 {} 더 출금했습니다", fc(num(&r["over"]), 2, false)));
    }
    lines.push(format!("<i>{} 전에 출금해야 오늘 몫으로 계산됩니다 (그 뒤면 다음 거래일 몫에서 빠짐)</i>", kst_hm(next_day_start(now_s()))));
    lines.push(WD_LINE.into());
    let mut row = vec![];
    if wv > 0.0 {
        row.push(json!({"text": "📋 금액 복사", "copy_text": {"text": format!("{:.2}", wv)}}));
    }
    if let Some(l) = link {
        row.push(json!({"text": format!("💸 {} 출금 페이지", l.1), "url": l.2}));
    }
    let kb = if row.is_empty() { json!({}) } else { json!({"inline_keyboard": [row]}) };
    (lines.join("\n"), kb)
}

async fn send(data: &Path, http: &reqwest::Client, py: &str, kind: &str, text: &str, markup: Value) {
    let nc = crate::notify::Ctx { data, http, py };
    if crate::notify::html(&nc, Some(kind), text, &markup).await {
        return;
    }
    if !crate::nopy() { let _ = http.post(format!("{py}/internal/send-html")).json(&json!({"kind": kind, "text": text, "markup": markup})).timeout(std::time::Duration::from_secs(30)).send().await; }
}

fn accounts(data: &Path) -> Vec<(i64, String)> {
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
    let Ok(mut q) = c.prepare("SELECT id, account_number FROM accounts WHERE lock_enabled = 1 ORDER BY id") else { return vec![] };
    q.query_map([], |r| {
        let n: rusqlite::types::Value = r.get(1)?;
        Ok((r.get::<_, i64>(0)?, match n { rusqlite::types::Value::Integer(i) => i.to_string(), rusqlite::types::Value::Text(t) => t, _ => String::new() }))
    }).map(|r| r.filter_map(|x| x.ok()).collect()).unwrap_or_default()
}

fn base_of(r: &Value) -> f64 {
    num(&r["start_balance"]) + num(&r["deposit_total"])
}

async fn big_profit(data: &Path, http: &reqwest::Client, py: &str, st: &Value, c: &Cfg, aid: i64, num_: &str, rec: &mut Map<String, Value>) -> bool {
    let f = |rec: &Map<String, Value>, k: &str| rec.get(k).map(num).unwrap_or(0.0);
    if rec.get("start").map(|v| v.is_null()).unwrap_or(true) {
        if now_s() - f(rec, "big_checked") < 60.0 {
            return false;
        }
        rec.insert("big_checked".into(), json!(now_s()));
        let Some(r) = rule(data, http, aid).await.filter(|r| truthy(r.get("available"))) else { return true };
        if base_of(&r) == 0.0 {
            return true;
        }
        rec.insert("start".into(), json!(base_of(&r)));
        return true;
    }
    let url = format!("http://127.0.0.1:{}/account-info", crate::WORKER_PORT_BASE + aid);
    let info = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let r = http.get(&url).send().await.ok()?;
        if !r.status().is_success() { return None; }
        r.json::<Value>().await.ok()
    }).await.ok().flatten();
    let Some(info) = info else { return false };
    let (start, step) = (f(rec, "start"), c.big_pct);
    if start <= 0.0 {
        return false;
    }
    let k = ((num(&info["balance"]) - start) / start * 100.0).div_euclid(step) as i64;
    if k < 1 || (k as f64) <= f(rec, "big") || now_s() - f(rec, "big_checked") < BIG_RECHECK_SEC {
        return false;
    }
    rec.insert("big_checked".into(), json!(now_s()));
    let Some(r) = rule(data, http, aid).await.filter(|r| truthy(r.get("available"))) else { return true };
    let b = base_of(&r);
    let base = if b != 0.0 { b } else { start };
    rec.insert("start".into(), json!(base));
    let real = if base > 0.0 { num(&r["net_profit"]) / base * 100.0 } else { 0.0 };
    let k2 = real.div_euclid(step) as i64;
    if k2 >= 1 && (k2 as f64) > f(rec, "big") {
        rec.insert("big".into(), json!(k2));
        let dep = num(&r["deposit_total"]);
        let bt = if dep > 0.0 { format!("시작 잔고 {} + 오늘 입금 {}", fc(num(&r["start_balance"]), 2, false), fc(dep, 2, false)) } else { format!("시작 잔고 {}", fc(base, 2, false)) };
        let (text, kb) = message(st, http, c, aid, num_, &r, &format!("🎉 오늘 실현 수익 {:+.0}% ({bt}) · 출금 가능", real)).await;
        send(data, http, py, "withdraw_big", &text, kb).await;
    }
    true
}

fn state_path(data: &Path) -> PathBuf {
    data.join("withdraw_notice.json")
}

pub async fn check_once(data: &Path, http: &reqwest::Client, py: &str) {
    let st = settings(data);
    let c = cfg(&st);
    if !(c.enabled || c.big_enabled) {
        return;
    }
    let now = now_s();
    let td = trading_day(now);
    if crate::lock::weekday(td) >= 5 {
        return;
    }
    let day = day_iso(td);
    let lead = (c.lead_min * 60) as f64;
    let end = next_day_start(now);
    let refp = (end - 1) as f64;
    let bounds = [("euro", "유로장 시작", crate::sess::session_open("euro", refp)), ("us", "미장 시작", crate::sess::session_open("us", refp)), ("end", "거래일 끝", Some(end))];
    let due: Vec<(&str, &str, i64)> = bounds.iter().filter_map(|(k, n, t)| t.map(|t| (*k, *n, t))).filter(|(_, _, t)| (*t as f64) - lead <= now && now < *t as f64).collect();
    let mut state: Map<String, Value> = std::fs::read(state_path(data)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let mut changed = false;
    for (aid, num_) in accounts(data) {
        let key = aid.to_string();
        let mut rec = state.get(&key).and_then(|v| v.as_object().cloned()).unwrap_or_default();
        if rec.get("day").and_then(|v| v.as_str()) != Some(day.as_str()) {
            rec = json!({"day": day, "sent": [], "last": null, "wd": null, "checked": 0}).as_object().cloned().unwrap();
            changed = true;
        }
        if c.big_enabled && big_profit(data, http, py, &st, &c, aid, &num_, &mut rec).await {
            changed = true;
        }
        if c.enabled {
            let sent: Vec<String> = rec.get("sent").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            let todo: Vec<&(&str, &str, i64)> = due.iter().filter(|(k, _, _)| !sent.iter().any(|s| s == k)).collect();
            if let Some((_, name, t)) = todo.last() {
                match rule(data, http, aid).await.filter(|r| truthy(r.get("available"))) {
                    None => {}
                    Some(r) => {
                        let mut s2 = sent.clone();
                        for (k, _, _) in &todo {
                            if !s2.iter().any(|x| x == k) {
                                s2.push(k.to_string());
                            }
                        }
                        rec.insert("sent".into(), json!(s2));
                        if rec.get("wd").map(|v| v.is_null()).unwrap_or(true) {
                            rec.insert("wd".into(), json!(num(&r["withdrawal_total"])));
                        }
                        changed = true;
                        let amt = r2(num(&r["withdrawable"]));
                        if amt > 0.0 && rec.get("last").and_then(|v| v.as_f64()) != Some(amt) {
                            rec.insert("last".into(), json!(amt));
                            let mins = (((*t as f64) - now) / 60.0).round().max(1.0) as i64;
                            let (text, kb) = message(&st, http, &c, aid, &num_, &r, &format!("💸 {name} {mins}분 전 · 출금 가능")).await;
                            send(data, http, py, "withdraw", &text, kb).await;
                        }
                    }
                }
            } else if !rec.get("wd").map(|v| v.is_null()).unwrap_or(true) && now - rec.get("checked").map(num).unwrap_or(0.0) >= CHECK_SEC {
                rec.insert("checked".into(), json!(now_s()));
                changed = true;
                if let Some(r) = rule(data, http, aid).await.filter(|r| truthy(r.get("available"))) {
                    let wd = num(&r["withdrawal_total"]);
                    if wd > rec.get("wd").map(num).unwrap_or(0.0) + 0.005 {
                        rec.insert("wd".into(), json!(wd));
                        rec.insert("last".into(), json!(r2(num(&r["withdrawable"]))));
                        let esc = num_.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
                        let text = format!("✅ 출금 확인됨 · <b>{esc}</b>\n오늘 출금 {} · 남은 출금 가능 <b>{}</b>{}\n{WD_DONE_LINE}", fc(wd, 2, false), fc(num(&r["withdrawable"]), 2, false),
                                           if truthy(r.get("over")) { format!("\n⚠️ 오늘 규칙보다 {} 더 출금했습니다", fc(num(&r["over"]), 2, false)) } else { String::new() });
                        send(data, http, py, "withdraw", &text, json!({})).await;
                    }
                }
            }
        }
        state.insert(key, Value::Object(rec));
    }
    if changed {
        let tmp = data.join("withdraw_notice.json.rs.tmp");
        if std::fs::write(&tmp, serde_json::to_vec(&state).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&tmp, state_path(data));
        }
    }
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_withdraw.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_WD_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(60))).await;
    loop {
        check_once(&data, &http, &py).await;
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    }
}

/// 텔레그램 /출금 (/withdraw) 보기 - 지금 출금 가능액 · 알림 설정 보기 (services/withdraw_notice.cmd)
///   설정을 바꾸는 말(알림 30 · 끄기 · 켜기 · 큰수익 30 …)은 None → Python
pub async fn cmd(data: &Path, http: &reqwest::Client, arg: &str) -> Option<Vec<(String, Option<Value>)>> {
    let words: Vec<String> = arg.replace('%', " ").split(crate::tgset::py_space).filter(|x| !x.is_empty()).map(String::from).collect();
    let numlike = |v: &str| !v.is_empty() && v.chars().all(|c| c.is_numeric() || c == '.');
    let st = settings(data);
    let onoff = |v: &str| ["끄기", "off", "켜기", "on"].contains(&v);
    let w0 = words.first().map(|s| s.as_str()).unwrap_or("");
    let v = words.get(1).map(|s| s.as_str()).unwrap_or("");
    if w0 == "큰수익" || w0 == "big" {
        if onoff(v) || numlike(v) {
            return None;
        }
        return Some(vec![(big_view(&st), None)]);
    }
    if w0 == "알림" || w0 == "notice" {
        if onoff(v) || numlike(v) {
            return None;
        }
        return Some(vec![(notice_view(&st)?, None)]);
    }
    let accs = accounts(data);
    if accs.is_empty() {
        return Some(vec![("잠금을 켠 계좌가 없습니다.".into(), None)]);
    }
    let c = cfg(&st);
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;");
    let mut out = vec![];
    for (aid, num_) in accs {
        // Python 은 int(계좌 번호) 로 다시 찾음 - 숫자가 아니면 계산 실패
        let t = num_.trim_matches(crate::tgset::py_space);
        let digits = t.strip_prefix(['+', '-']).unwrap_or(t);
        let r = if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
            None
        } else {
            tokio::time::timeout(std::time::Duration::from_secs(20), rule(data, http, aid)).await.ok().flatten()
        };
        let Some(r) = r else {
            out.push((format!("{}: 출금 가능액을 구하지 못했습니다 (MT5 연결 확인)", esc(&num_)), None));
            continue;
        };
        let (t, kb) = message(&st, http, &c, aid, &num_, &r, "💸 지금 출금 가능").await;
        out.push((t, if kb.as_object().map(|o| o.is_empty()).unwrap_or(true) { None } else { Some(kb) }));
    }
    Some(out)
}

fn kk(b: bool) -> &'static str {
    if b { "켜짐" } else { "꺼짐" }
}

/// /출금 큰수익 보기 글
pub fn big_view(st: &Value) -> String {
    let c = cfg(st);
    format!("🎉 큰 수익 출금 알림 {} · 오늘 실현 수익이 (시작 잔고 + 오늘 입금) 의 {}% · {}% · {}% … 넘을 때마다\n\
             <i>바꾸기: /출금 큰수익 30 · /출금 큰수익 끄기 · /출금 큰수익 켜기</i>",
            kk(c.big_enabled), g(c.big_pct), g(c.big_pct * 2.0), g(c.big_pct * 3.0))
}

/// /출금 알림 보기 글
pub fn notice_view(st: &Value) -> Option<String> {
    let c = cfg(st);
    let end = next_day_start(now_s());
    let refp = (end - 1) as f64;
    let bounds = [("유로장 시작", crate::sess::session_open("euro", refp)?), ("미장 시작", crate::sess::session_open("us", refp)?), ("거래일 끝", end)];
    let when: Vec<String> = bounds.iter().map(|(n, t)| format!("{n} {}", kst_hm(t - c.lead_min * 60))).collect();
    Some(format!("💸 출금 알림 {} · 장 바뀌기 {}분 전\n{}\n🎉 큰 수익 알림 {} · {}% 마다\n\
                  <i>바꾸기: /출금 알림 20 · /출금 알림 끄기 · /출금 알림 켜기 · /출금 큰수익 30 · /출금 큰수익 끄기</i>",
                 kk(c.enabled), c.lead_min, when.join(" · "), kk(c.big_enabled), g(c.big_pct)))
}

/// /출금 큰수익 · 알림 을 바꾸는 말 → (설정 조각, 큰수익인지) · 아니면 None (withdraw_notice.cmd 와 같게)
pub fn change_patch(arg: &str) -> Option<(Value, bool)> {
    let words: Vec<String> = arg.replace('%', " ").split(crate::tgset::py_space).filter(|x| !x.is_empty()).map(String::from).collect();
    let w0 = words.first().map(|s| s.as_str()).unwrap_or("");
    let v = words.get(1).map(|s| s.as_str()).unwrap_or("");
    let digits = |x: &str| !x.is_empty() && x.chars().all(|c| c.is_ascii_digit());
    if w0 == "큰수익" || w0 == "big" {
        return match v {
            "끄기" | "off" => Some((json!({"big_enabled": false}), true)),
            "켜기" | "on" => Some((json!({"big_enabled": true}), true)),
            _ if digits(&v.replacen('.', "", 1)) => {
                let f: f64 = v.parse().ok()?;
                f.is_finite().then(|| (json!({"big_pct": f, "big_enabled": true}), true))
            }
            _ => None,
        };
    }
    if w0 == "알림" || w0 == "notice" {
        return match v {
            "끄기" | "off" => Some((json!({"enabled": false}), false)),
            "켜기" | "on" => Some((json!({"enabled": true}), false)),
            _ if digits(v) => Some((json!({"lead_min": v.parse::<i64>().ok()?, "enabled": true}), false)),
            _ => None,
        };
    }
    None
}
