//! 📅 경제지표 일정 받기 (services/economic_event_service.py 와 같은 일) - 지표일 잠금이 이 일정을 봄
//!   einfomax 10분마다 (켜자마자 한 번) · Forex Factory 1시간마다 (data/ff_fetch.json - 55분 안에는 다시 안 받음 · 429 면 기다림)
//!   고영향 USD 만 DB economic_events 에 저장 (같은 이름 · 시각이면 고침) · einfomax 지표는 120·90·60·30·10분 전 알림
//!   계속 실패하면 텔레그램 경고 (einfomax 30분 · FF 3시간) · 평일인데 이번 주 지표가 0개면 하루 한 번 경고
//!   data/rust_econ.off 가 있으면 안 함 (Python 이 그대로)

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const US: i64 = 1_000_000;
const KST: i64 = 9 * 3600 * US;
const FF_MIN_INTERVAL: f64 = 55.0 * 60.0;

#[derive(Clone, Default)]
struct H {
    ok_at: Option<f64>,
    saved: i64,
    error: Option<String>,
    fail_since: Option<f64>,
    alerted: bool,
}

#[derive(Default)]
struct St {
    einfomax: H,
    ff: H,
    empty_day: Option<i64>,
    jobs: HashMap<String, (i64, String, String, i64)>,
}

static ST: Mutex<Option<St>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut St) -> R) -> R {
    let mut g = ST.lock().unwrap();
    f(g.get_or_insert_with(St::default))
}

pub fn reset() {
    *ST.lock().unwrap() = None;
}

fn hj(h: &H) -> Value {
    json!({"ok_at": h.ok_at, "saved": h.saved, "error": h.error, "fail_since": h.fail_since})
}

/// 관리 화면 대시보드 (api/admin_router.py /api/events 의 health)
pub fn jobs_dbg() -> Value {
    with(|s| {
        let mut v: Vec<Value> = s.jobs.iter().map(|(k, j)| json!([k, j.0, j.3])).collect();
        v.sort_by_key(|x| x[0].as_str().unwrap_or("").to_string());
        Value::Array(v)
    })
}

pub fn health() -> Value {
    with(|s| json!({"einfomax": hj(&s.einfomax), "ff": hj(&s.ff), "jobs": s.jobs.len()}))
}

fn src_kr(src: &str) -> &'static str {
    if src == "ff" { "Forex Factory(보조 출처)" } else { "einfomax(주 출처)" }
}

async fn tg(data: &Path, http: &reqwest::Client, py: &str, title: &str, body: &str) {
    let nc = crate::notify::Ctx { data, http, py };
    crate::notify::tg_plain(&nc, title, body).await;
}

async fn record(data: &Path, http: &reqwest::Client, py: &str, src: &str, ok: bool, saved: i64, error: Option<String>, now: f64) {
    enum Do { Recovered, Alert(i64, String), Nothing }
    let what = with(|s| {
        let h = if src == "ff" { &mut s.ff } else { &mut s.einfomax };
        if ok {
            let was = h.alerted;
            *h = H { ok_at: Some(now), saved, error: None, fail_since: None, alerted: false };
            return if was { Do::Recovered } else { Do::Nothing };
        }
        h.error = error.clone();
        h.fail_since = Some(h.fail_since.unwrap_or(now));
        let after = if src == "ff" { 3.0 * 3600.0 } else { 30.0 * 60.0 };
        if !h.alerted && now - h.fail_since.unwrap() >= after {
            h.alerted = true;
            return Do::Alert(((now - h.fail_since.unwrap()) / 60.0).floor() as i64, error.clone().unwrap_or_default());
        }
        Do::Nothing
    });
    if !ok {
        println!("[economic] {src} 지표 받기 실패: {}", error.clone().unwrap_or_default());
    }
    match what {
        Do::Recovered => tg(data, http, py, "✅ 경제지표 받기 복구", &format!("{} 에서 다시 지표를 받고 있습니다.", src_kr(src))).await,
        Do::Alert(mins, e) => tg(data, http, py, "⚠️ 경제지표를 받지 못하고 있습니다",
            &format!("{} - {mins}분째 실패\n{e}\n\n지표일 잠금(집중 구간 '지표일 포함')이 걸리지 않을 수 있습니다. 관리 화면 대시보드의 '이번 주 지표'를 확인하세요.", src_kr(src))).await,
        Do::Nothing => {}
    }
}

// ── 시각 ──
fn us_of(t: f64) -> i64 {
    let f = t.floor();
    f as i64 * US + ((t - f) * 1e6).round_ties_even() as i64
}

fn ymd(day: i64) -> String {
    let (y, m, d) = crate::lock::civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

/// SQLAlchemy 가 sqlite 에 묶는 모양 (UTC naive)
fn sql_dt(us: i64) -> String {
    let day = us.div_euclid(86400 * US);
    let r = us.rem_euclid(86400 * US);
    format!("{} {:02}:{:02}:{:02}.{:06}", ymd(day), r / (3600 * US), r / (60 * US) % 60, r / US % 60, r % US)
}

/// KST aware str() - "2026-12-24 22:30:00+09:00" (job id 용)
fn kstr(us: i64) -> String {
    let k = us + KST;
    let day = k.div_euclid(86400 * US);
    let r = k.rem_euclid(86400 * US);
    let f = r % US;
    format!("{} {:02}:{:02}:{:02}{}+09:00", ymd(day), r / (3600 * US), r / (60 * US) % 60, r / US % 60, if f != 0 { format!(".{f:06}") } else { String::new() })
}

/// ISO 시각 → (UTC 마이크로초, 적힌 벽시계, 시간대 있었나) · 시간대 없으면 로컬(KST) 로 봄
fn parse_iso(s: &str) -> Option<(i64, i64, bool)> {
    let s = s.trim().replace('Z', "+00:00");
    let (date, rest) = if s.len() > 10 { (&s[..10], &s[11..]) } else { (&s[..], "") };
    let mut dp = date.split('-');
    let (y, m, d): (i64, i64, i64) = (dp.next()?.parse().ok()?, dp.next()?.parse().ok()?, dp.next()?.parse().ok()?);
    let (time, off) = match rest.find(['+', '-']) { Some(i) => (&rest[..i], Some(&rest[i..])), None => (rest, None) };
    let (hms, frac) = time.split_once('.').unwrap_or((time, ""));
    let mut tp = hms.split(':');
    let h: i64 = tp.next().filter(|x| !x.is_empty()).map(|x| x.parse().ok()).unwrap_or(Some(0))?;
    let mi: i64 = tp.next().map(|x| x.parse().ok()).unwrap_or(Some(0))?;
    let se: i64 = tp.next().map(|x| x.parse().ok()).unwrap_or(Some(0))?;
    let mut f = frac.chars().take(6).collect::<String>();
    while !frac.is_empty() && f.len() < 6 {
        f.push('0');
    }
    let fu: i64 = if frac.is_empty() { 0 } else { f.parse().ok()? };
    let wall = crate::lock::days_from_civil(y, m, d) * 86400 * US + h * 3600 * US + mi * 60 * US + se * US + fu;
    match off {
        Some(o) => {
            let sign = if o.starts_with('-') { -1 } else { 1 };
            let o = &o[1..];
            let (oh, om) = o.split_once(':').unwrap_or((o.get(..2).unwrap_or("0"), o.get(2..4).unwrap_or("0")));
            let off_us = sign * (oh.parse::<i64>().ok()? * 3600 + om.parse::<i64>().unwrap_or(0) * 60) * US;
            Some((wall - off_us, wall, true))
        }
        None => Some((wall - KST, wall, false)),
    }
}

/// Python _broker_date(dt): (dt + 오프셋).date() - dt 의 벽시계에 더함 (오프셋은 실제 시각으로 · naive 는 UTC 로 봄)
fn broker_date(wall: i64, at: i64) -> String {
    ymd((wall + crate::lock::broker_off(at)).div_euclid(86400 * US))
}

fn db(data: &Path) -> Option<rusqlite::Connection> {
    let c = rusqlite::Connection::open(data.join("traderos.db")).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(20)).ok()?;
    Some(c)
}

/// (이름, 통화, 저장 시각, 거래일) 들 저장 - 같은 (이름, 시각)이면 고침
fn save(data: &Path, rows: &[(String, String, i64, String)]) -> Result<(), String> {
    let mut seen: Vec<(String, String)> = vec![];
    let mut keep: Vec<(String, String, String, String)> = vec![];
    for (n, c, t, bd) in rows {
        let k = (n.clone(), sql_dt(*t));
        let r = (n.clone(), c.clone(), sql_dt(*t), bd.clone());
        match seen.iter().position(|x| *x == k) {
            Some(i) => keep[i] = r,
            None => {
                seen.push(k);
                keep.push(r);
            }
        }
    }
    let mut c = db(data).ok_or("DB 열기 실패")?;
    let tx = c.transaction().map_err(|e| e.to_string())?;
    for (n, cur, t, bd) in &keep {
        tx.execute("INSERT INTO economic_events (event_name, currency, impact, event_time, broker_date) VALUES (?, ?, 3, ?, ?) \
                    ON CONFLICT (event_name, event_time) DO UPDATE SET currency = excluded.currency, impact = excluded.impact, broker_date = excluded.broker_date",
                   rusqlite::params![n, cur, t, bd]).map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

/// requests raise_for_status 글 ("HTTPError: 500 Server Error: Internal Server Error for url: ...")
fn http_err(r: &reqwest::Response) -> String {
    let c = r.status().as_u16();
    let kind = if c < 500 { "Client Error" } else { "Server Error" };
    format!("HTTPError: {c} {kind}: {} for url: {}", r.status().canonical_reason().unwrap_or(""), r.url())
}

fn url(var: &str, dflt: &str) -> String {
    std::env::var(var).ok().filter(|_| std::env::var("TRADEROS_DEBUG").ok().as_deref() == Some("1")).unwrap_or_else(|| dflt.to_string())
}

fn schedule(event: i64, name: &str, currency: &str, now: i64) {
    with(|s| {
        for mb in [120, 90, 60, 30, 10] {
            let t = event - mb * 60 * US;
            if t <= now {
                continue;
            }
            let id = format!("{}_{}_{mb}", name.replace(' ', "_"), kstr(event));
            s.jobs.entry(id).or_insert((t, name.to_string(), currency.to_string(), mb));
        }
    });
}

async fn einfomax(data: &Path, http: &reqwest::Client, now_f: f64) -> Result<i64, String> {
    let now = us_of(now_f);
    let k = now + KST;
    let start = ymd((k - 86400 * US).div_euclid(86400 * US));
    let end = ymd((k + 2 * 86400 * US).div_euclid(86400 * US));
    let r = http.post(url("TRADEROS_EINFOMAX_URL", "https://eco-calendar.einfomax.co.kr/eco/master2"))
        .header("User-Agent", "Mozilla/5.0").header("Referer", "https://eco-calendar.einfomax.co.kr/samsung_mobile.html")
        .json(&json!({"startDate": start, "endDate": end, "country": ["1"], "impact": ["3"], "company": "ss"}))
        .timeout(std::time::Duration::from_secs(60)).send().await.map_err(|e| format!("ConnectionError: {e}"))?;
    if r.status().is_client_error() || r.status().is_server_error() {
        return Err(http_err(&r));
    }
    let v: Value = r.json().await.map_err(|e| format!("JSONDecodeError: {e}"))?;
    let empty = vec![];
    let evs = match v.get("data") { Some(Value::Array(a)) => a, None => &empty, Some(_) => return Err("TypeError: data 가 목록이 아님".into()) };
    let mut rows = vec![];
    for e in evs {
        let three = e.get("impact").and_then(|x| x.as_f64()) == Some(3.0) && !matches!(e.get("impact"), Some(Value::Bool(_)));
        if !(three && e.get("currency").and_then(|x| x.as_str()) == Some("USD")) {
            continue;
        }
        let name = e.get("event_kor").filter(|x| crate::pyfmt::truthy(Some(x))).or_else(|| e.get("event")).map(|x| match x { Value::Null => "None".to_string(), x => crate::settings::py_str(x) }).unwrap_or_else(|| "None".into());
        let Some(ts) = e.get("event_timestamp").filter(|x| crate::pyfmt::truthy(Some(x))) else { continue };
        let ts = ts.as_str().ok_or("AttributeError: event_timestamp")?;
        let (utc, wall, tz) = parse_iso(ts).ok_or_else(|| format!("ValueError: Invalid isoformat string: '{ts}'"))?;
        schedule(utc, &name, "USD", now);
        let stored = if tz { utc } else { wall };
        rows.push((name, "USD".to_string(), stored, broker_date(wall, stored)));
    }
    if !rows.is_empty() {
        save(data, &rows)?;
    }
    Ok(rows.len() as i64)
}

fn ff_path(data: &Path) -> PathBuf {
    data.join("ff_fetch.json")
}

fn ff_state(data: &Path) -> serde_json::Map<String, Value> {
    std::fs::read(ff_path(data)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

fn ff_save(data: &Path, kw: &[(&str, Value)]) {
    let mut st = ff_state(data);
    for (k, v) in kw {
        st.insert(k.to_string(), v.clone());
    }
    let _ = std::fs::create_dir_all(data);
    let _ = std::fs::write(ff_path(data), Value::Object(st).to_string());
}

fn fnum(v: Option<&Value>) -> f64 {
    v.and_then(|x| x.as_f64()).unwrap_or(0.0)
}

/// None = 최근에 받았거나 요청 제한 대기 (실패 아님)
async fn ff(data: &Path, http: &reqwest::Client, now: f64) -> Result<Option<i64>, String> {
    let st = ff_state(data);
    if now - fnum(st.get("ok_at")) < FF_MIN_INTERVAL || now < fnum(st.get("retry_after")) {
        return Ok(None);
    }
    let r = http.get(url("TRADEROS_FF_URL", "https://nfs.faireconomy.media/ff_calendar_thisweek.json")).header("User-Agent", "Mozilla/5.0")
        .timeout(std::time::Duration::from_secs(15)).send().await.map_err(|e| format!("ConnectionError: {e}"))?;
    if r.status().as_u16() == 429 {
        let wait = r.headers().get("Retry-After").and_then(|h| h.to_str().ok()).and_then(|s| s.trim().parse::<i64>().ok()).unwrap_or(3600);
        let w = wait.max(600);
        ff_save(data, &[("retry_after", json!(now + w as f64))]);
        println!("[ff] Forex Factory 요청 제한(429) - {}분 뒤에 다시 받습니다. 저장된 일정은 그대로 씁니다.", w / 60);
        return Ok(None);
    }
    if r.status().is_client_error() || r.status().is_server_error() {
        return Err(http_err(&r));
    }
    ff_save(data, &[("ok_at", json!(now)), ("retry_after", json!(0))]);
    let v: Value = r.json().await.map_err(|e| format!("JSONDecodeError: {e}"))?;
    let mut rows = vec![];
    for e in v.as_array().ok_or("TypeError: 목록이 아님")? {
        if !(e.get("impact").and_then(|x| x.as_str()) == Some("High") && e.get("country").and_then(|x| x.as_str()) == Some("USD")) {
            continue;
        }
        let Some(d) = e.get("date").filter(|x| crate::pyfmt::truthy(Some(x))) else { continue };
        let d = d.as_str().ok_or("TypeError: date")?;
        let (utc, _, _) = parse_iso(d).ok_or_else(|| format!("ValueError: Invalid isoformat string: '{d}'"))?;
        let title = e.get("title").map(|x| crate::settings::py_str(x).trim().to_string()).unwrap_or_default();
        rows.push((format!("[FF] {title}"), "USD".to_string(), utc, broker_date(utc, utc)));
    }
    if !rows.is_empty() {
        save(data, &rows)?;
    }
    Ok(Some(rows.len() as i64))
}

async fn empty_week(data: &Path, http: &reqwest::Client, py: &str, now_f: f64) {
    let k = us_of(now_f) + KST;
    let day = k.div_euclid(86400 * US);
    let wd = crate::lock::weekday(day);
    let hour = k.rem_euclid(86400 * US) / (3600 * US);
    if wd > 4 || (wd == 0 && hour < 12) {
        return;
    }
    if with(|s| s.empty_day == Some(day)) {
        return;
    }
    let monday = day - wd;
    let n: i64 = match db(data).and_then(|c| c.query_row("SELECT count(*) FROM economic_events WHERE broker_date >= ? AND broker_date <= ?",
                                                   rusqlite::params![ymd(monday), ymd(monday + 4)], |r| r.get(0)).ok()) { Some(n) => n, None => return };
    if n == 0 {
        with(|s| s.empty_day = Some(day));
        tg(data, http, py, "⚠️ 이번 주 경제지표가 하나도 없습니다",
           "고영향 USD 지표가 이번 주에 0개로 저장돼 있습니다. 휴일 주간이 아니라면 지표 받기에 문제가 있는 것입니다.\n관리 화면 대시보드의 '이번 주 지표'를 확인하세요.").await;
    }
}

pub async fn check(data: &Path, http: &reqwest::Client, py: &str, now: f64) {
    match einfomax(data, http, now).await {
        Ok(n) => {
            record(data, http, py, "einfomax", true, n, None, now).await;
            empty_week(data, http, py, now).await;
        }
        Err(e) => record(data, http, py, "einfomax", false, 0, Some(e.chars().take(300).collect()), now).await,
    }
}

pub async fn check_ff(data: &Path, http: &reqwest::Client, py: &str, now: f64) {
    match ff(data, http, now).await {
        Ok(Some(n)) => record(data, http, py, "ff", true, n, None, now).await,
        Ok(None) => {}
        Err(e) => record(data, http, py, "ff", false, 0, Some(e.chars().take(300).collect()), now).await,
    }
}

/// 때가 된 지표 알림 보내기 (늦어도 60초 안이면)
pub async fn fire_due(data: &Path, http: &reqwest::Client, py: &str, now_f: f64) {
    let now = us_of(now_f);
    let due: Vec<(i64, String, String, i64)> = with(|s| {
        let ids: Vec<String> = s.jobs.iter().filter(|(_, v)| v.0 <= now).map(|(k, _)| k.clone()).collect();
        let mut out = vec![];
        for id in ids {
            if let Some(v) = s.jobs.remove(&id) {
                if now - v.0 <= 60 * US {
                    out.push(v);
                }
            }
        }
        out.sort_by_key(|v| (v.0, -v.3));
        out
    });
    if due.is_empty() {
        return;
    }
    let Ok(st) = crate::settings::get(data) else { return };
    let words: Vec<String> = st.get("events").and_then(|e| e.get("highlight")).and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|w| w.as_str()).filter(|w| !w.trim().is_empty()).map(|w| w.to_lowercase()).collect()).unwrap_or_default();
    let nc = crate::notify::Ctx { data, http, py };
    for (_, name, cur, mb) in due {
        let low = name.to_lowercase();
        let p = json!({"type": "event"});
        if words.iter().any(|w| low.contains(w.as_str())) {
            crate::notify::push(&nc, &format!("⭐ [{cur}] 주요 지표 발표 예정"), &format!("⭐ {} ({mb}분 전)", name.replace("[FF] ", "")), &p, None).await;
        } else {
            crate::notify::push(&nc, &format!("[{cur}] 경제지표 발표 예정"), &format!("{name} ({mb}분 전)"), &p, None).await;
        }
    }
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_econ.off").exists() {
        return;
    }
    let wait: u64 = std::env::var("TRADEROS_ECON_WAIT").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
    RUNNING.store(true, Ordering::SeqCst);
    let (mut next_e, mut next_f) = (0.0f64, 0.0f64);
    loop {
        if crate::notify::ALERT_FP_OK.load(Ordering::SeqCst) {
            let now = now_s();
            if now >= next_e {
                next_e = now + 600.0;
                check(&data, &http, &py, now).await;
            }
            if now >= next_f {
                next_f = now + 3600.0;
                check_ff(&data, &http, &py, now).await;
            }
            fire_due(&data, &http, &py, now_s()).await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}
