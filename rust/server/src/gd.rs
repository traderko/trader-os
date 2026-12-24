//! 📌 트레이딩 지침 주기 확인 (services/guidelines.py loop 와 같은 일) - 20초마다
//!   no_sl(손절 없는 포지션) · event_hold(지표·장 시작 전 보유) · margin_use(증거금 사용률) · float_loss(평가손실) · random_items(무작위 지침)
//!   진입 때 비중 경고(margin_use entry)도 같은 기록을 쓰도록 Python 이 /rs/guide/margin-entry 로 넘김 (두 번 오지 않게)
//!   no_sl 기록은 data/guidelines_state.json (Python 과 같은 파일) · data/rust_guide.off 가 있으면 안 함

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const MARGIN_HYST: f64 = 1.0;
const US: i64 = 1_000_000;
const KST: i64 = 9 * 3600 * US;
const MARKET_OPENS: [(&str, &str, i64, i64); 3] = [("asia_open", "아시아장 시작", 1, 0), ("euro_open", "유로장 시작", 10, 0), ("us_open", "미국장 개장", 16, 30)];

#[derive(Default)]
struct St {
    sent: HashMap<(String, i64, String), f64>,
    first_seen: HashMap<(i64, i64), f64>,
    sl_sent: HashMap<(i64, i64), f64>,
    loaded: bool,
    hold_count: HashMap<(i64, String), i64>,
    rand_at: Option<i64>,
    rand_sig: Option<String>,
    bag: Vec<String>,
    bag_sig: Vec<(String, i64)>,
    margin_lvl: HashMap<i64, (f64, f64)>,
    float_lvl: HashMap<i64, (f64, f64)>,
}

static ST: Mutex<Option<St>> = Mutex::new(None);
static TICK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn with<R>(f: impl FnOnce(&mut St) -> R) -> R {
    let mut g = ST.lock().unwrap();
    f(g.get_or_insert_with(St::default))
}

pub fn reset() {
    *ST.lock().unwrap() = None;
    *RNG.lock().unwrap() = None;
}

// ── 무작위 (테스트 때는 정해 둔 수를 차례로) ──
static RNG: Mutex<Option<(u64, Vec<f64>)>> = Mutex::new(None);

pub fn script(v: Vec<f64>) {
    *RNG.lock().unwrap() = Some((0, v));
}

fn random() -> f64 {
    let mut g = RNG.lock().unwrap();
    if let Some((i, v)) = g.as_mut() {
        if !v.is_empty() {
            let x = v[(*i as usize) % v.len()];
            *i += 1;
            return x;
        }
    }
    // xorshift (시각으로 씨앗)
    static S: Mutex<u64> = Mutex::new(0);
    let mut s = S.lock().unwrap();
    if *s == 0 {
        *s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(88172645463325252) | 1;
    }
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    (*s >> 11) as f64 / (1u64 << 53) as f64
}

fn uniform(a: f64, b: f64) -> f64 {
    a + (b - a) * random()
}

/// random.sample(items, len) - 하나마다 수 하나를 뽑아 그 순서로 (테스트 하네스의 Python 쪽과 같은 방식)
fn sample(items: &[String]) -> Vec<String> {
    let mut k: Vec<(f64, usize)> = items.iter().enumerate().map(|(i, _)| (random(), i)).collect();
    k.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    k.into_iter().map(|(_, i)| items[i].clone()).collect()
}

// ── 시각 (UTC 마이크로초) ──
fn us_of(t: f64) -> i64 {
    let f = t.floor();
    f as i64 * US + ((t - f) * 1e6).round_ties_even() as i64
}

/// timedelta(minutes=x)
fn td_min(x: f64) -> i64 {
    let ip = x.trunc();
    ip as i64 * 60 * US + ((x - ip) * 60e6).round_ties_even() as i64
}

fn boff_s(utc_s: i64) -> i64 {
    crate::lock::broker_off(utc_s * US) / US
}

fn kparts(us: i64) -> (i64, i64, i64, i64, i64, i64, i64) {
    let k = us + KST;
    let day = k.div_euclid(86400 * US);
    let (y, m, d) = crate::lock::civil_from_days(day);
    let r = k.rem_euclid(86400 * US);
    (y, m, d, r / (3600 * US), r / (60 * US) % 60, r / US % 60, r % US)
}

/// KST aware isoformat
fn kiso(us: i64) -> String {
    let (y, m, d, h, mi, s, f) = kparts(us);
    let frac = if f != 0 { format!(".{f:06}") } else { String::new() };
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}{frac}+09:00")
}

/// SQLAlchemy 가 sqlite 에 묶는 모양 (UTC naive)
fn sql_dt(us: i64) -> String {
    let day = us.div_euclid(86400 * US);
    let (y, m, d) = crate::lock::civil_from_days(day);
    let r = us.rem_euclid(86400 * US);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{:06}", r / (3600 * US), r / (60 * US) % 60, r / US % 60, r % US)
}

/// 지금 이후 가장 가까운 장 시작 (브로커 시간 hh:mm, 브로커 날짜 평일)
fn open_after(now: i64, hh: i64, mm: i64) -> i64 {
    let ns = now.div_euclid(US);
    let b = now + boff_s(ns) * US;
    let bd = b.div_euclid(86400 * US);
    for i in 0..9 {
        let day = bd + i;
        if crate::lock::weekday(day) >= 5 {
            continue;
        }
        let w = day * 86400 + hh * 3600 + mm * 60;
        let t = (w - boff_s(w)) * US;
        if t > now {
            return t;
        }
    }
    now + 7 * 86400 * US
}

fn bst_day(day: i64) -> bool {
    let (y, _, _) = crate::lock::civil_from_days(day);
    crate::lock::last_sunday(y, 3) <= day && day < crate::lock::last_sunday(y, 10)
}

/// services/market_time.euro_open_after
fn euro_open_after(now: i64) -> i64 {
    let nf = now.div_euclid(US);
    let (y, _, _) = crate::lock::civil_from_days(nf.div_euclid(86400));
    let on = crate::lock::last_sunday(y, 3) * 86400 + 3600 <= nf && nf < crate::lock::last_sunday(y, 10) * 86400 + 3600;
    let ld = (nf + if on { 3600 } else { 0 }).div_euclid(86400);
    for i in 0..9 {
        let day = ld + i;
        if crate::lock::weekday(day) >= 5 {
            continue;
        }
        let t = (day * 86400 + if bst_day(day) { 7 * 3600 } else { 8 * 3600 }) * US;
        if t > now {
            return t;
        }
    }
    now + 7 * 86400 * US
}

// ── 설정 ──
fn cfg(st: &Value) -> Value {
    match st.get("guidelines") { Some(v) if crate::pyfmt::truthy(Some(v)) => v.clone(), _ => json!({}) }
}

fn rule(st: &Value, key: &str) -> Option<Value> {
    let c = cfg(st);
    if !c.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true) {
        return None;
    }
    let r = c.get("rules").and_then(|x| x.get(key)).cloned()?;
    if crate::pyfmt::truthy(Some(&r)) && crate::pyfmt::truthy(r.get("enabled")) { Some(r) } else { None }
}

fn f64v(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::Bool(b)) => *b as i64 as f64,
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn num(v: &Value, k: &str) -> f64 {
    f64v(v.get(k))
}

/// int(r.get(k, dflt) or 0)
fn int_or(r: &Value, k: &str, dflt: i64) -> Option<i64> {
    match r.get(k) {
        None => Some(dflt),
        Some(v) if !crate::pyfmt::truthy(Some(v)) => Some(0),
        Some(v) => crate::pyfmt::int(v).and_then(|x| x.ok()),
    }
}

/// int(r.get(k, dflt)) - 없으면 dflt (or 0 없이)
fn int_plain(r: &Value, k: &str, dflt: i64) -> Option<i64> {
    match r.get(k) {
        None => Some(dflt),
        Some(v) => crate::pyfmt::int(v).and_then(|x| x.ok()),
    }
}

fn levels(r: &Value) -> Option<Vec<f64>> {
    let mut v = vec![];
    if let Some(a) = r.get("levels") {
        if crate::pyfmt::truthy(Some(a)) {
            for x in a.as_array()? {
                v.push(match crate::pyfmt::float(x) { Some(Ok(f)) => f, _ => return None });
            }
        }
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    Some(v)
}

fn g(x: f64) -> String {
    crate::pyfmt::g(x)
}

fn fc(v: f64, d: usize) -> String {
    crate::live::fc(v, d, false)
}

// ── 보내기 ──
async fn send(nc: &crate::notify::Ctx<'_>, text: &str, context: &str, title: &str, rule_key: Option<&str>) {
    let body = text.trim().to_string() + &(if !context.trim().is_empty() { format!("\n\n{}", context.trim()) } else { String::new() });
    let mut p = json!({"type": "guideline"});
    if let Some(k) = rule_key {
        p["rule"] = json!(k);
    }
    crate::notify::push(nc, title, &body, &p, None).await;
}

fn cooldown_ok(key: (String, i64, String), cd: f64, now: f64) -> bool {
    with(|s| {
        if now - s.sent.get(&key).copied().unwrap_or(0.0) < cd {
            return false;
        }
        s.sent.insert(key, now);
        true
    })
}

async fn fire(nc: &crate::notify::Ctx<'_>, st: &Value, key: &str, aid: i64, detail: &str, context: &str, cd: f64, title: Option<&str>, now: f64) -> bool {
    let Some(r) = rule(st, key) else { return false };
    if !cooldown_ok((key.to_string(), aid, detail.to_string()), cd, now) {
        return false;
    }
    let text = r.get("text").filter(|v| crate::pyfmt::truthy(Some(v))).map(crate::settings::py_str).unwrap_or_default();
    send(nc, &text, context, title.unwrap_or("📌 트레이딩 지침"), Some(key)).await;
    println!("[guideline] {key} 계좌{aid} {detail}");
    true
}

// ── 상태 파일 (no_sl) ──
fn state_path(data: &Path) -> PathBuf {
    data.join("guidelines_state.json")
}

fn load_state(data: &Path) {
    let need = with(|s| !s.loaded);
    if !need {
        return;
    }
    let mut m = HashMap::new();
    match std::fs::read(state_path(data)) {
        Ok(b) => match serde_json::from_slice::<Value>(&b) {
            Ok(d) => {
                if let Some(o) = d.get("no_sl").and_then(|x| x.as_object()) {
                    for (k, v) in o {
                        if let Some((a, t)) = k.split_once(':') {
                            if let (Ok(a), Ok(t), Some(v)) = (a.trim().parse::<i64>(), t.trim().parse::<i64>(), v.as_f64()) {
                                m.insert((a, t), v);
                            }
                        }
                    }
                }
            }
            Err(e) => println!("[guideline] 상태 파일 읽기 실패 (무시): {e}"),
        },
        Err(_) => {}
    }
    with(|s| {
        s.loaded = true;
        for (k, v) in m {
            s.sl_sent.insert(k, v);
        }
    });
}

fn save_state(data: &Path) {
    let m: serde_json::Map<String, Value> = with(|s| s.sl_sent.iter().map(|((a, t), v)| (format!("{a}:{t}"), json!(v))).collect());
    let p = state_path(data);
    let tmp = data.join("guidelines_state.json.tmp");
    let _ = std::fs::create_dir_all(data);
    if std::fs::write(&tmp, json!({"no_sl": m}).to_string()).is_ok() {
        if let Err(e) = std::fs::rename(&tmp, &p) {
            println!("[guideline] 상태 파일 저장 실패 (무시): {e}");
        }
    }
}

// ── 계좌 · 워커 ──
fn accounts(data: &Path) -> Vec<(i64, String)> {
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
    let _ = c.busy_timeout(std::time::Duration::from_secs(10));
    let Ok(mut q) = c.prepare("SELECT id, account_number FROM accounts WHERE lock_enabled = 1") else { return vec![] };
    q.query_map([], |r| {
        let n: rusqlite::types::Value = r.get(1)?;
        Ok((r.get::<_, i64>(0)?, match n { rusqlite::types::Value::Integer(i) => i.to_string(), rusqlite::types::Value::Text(t) => t, rusqlite::types::Value::Real(f) => f.to_string(), _ => "None".into() }))
    }).map(|r| r.filter_map(|x| x.ok()).collect()).unwrap_or_default()
}

pub(crate) async fn wget(http: &reqwest::Client, aid: i64, path: &str, secs: u64) -> Option<Value> {
    let url = format!("http://127.0.0.1:{}{path}", crate::WORKER_PORT_BASE + aid);
    tokio::time::timeout(std::time::Duration::from_secs(secs), async {
        let r = http.get(&url).send().await.ok()?;
        if !r.status().is_success() {
            return None;
        }
        r.json::<Value>().await.ok()
    }).await.ok().flatten()
}

/// 지표 (UTC 마이크로초, 이름) - event_time 순 · 같은 시각은 하나 (Python 처럼 표를 읽게 - 색인만 읽으면 같은 시각의 순서가 달라짐)
fn events(data: &Path, st: &Value, now: i64, horizon: i64) -> Vec<(i64, String)> {
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
    let _ = c.busy_timeout(std::time::Duration::from_secs(10));
    let Ok(mut q) = c.prepare("SELECT event_time, event_name, currency, impact FROM economic_events WHERE event_time > ? AND event_time <= ? ORDER BY event_time") else { return vec![] };
    let rows: Vec<(String, String)> = q.query_map(rusqlite::params![sql_dt(now), sql_dt(horizon)], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map(|r| r.filter_map(|x| x.ok()).collect()).unwrap_or_default();
    let words: Vec<String> = st.get("events").and_then(|e| e.get("highlight")).and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|w| w.as_str()).filter(|w| !w.trim().is_empty()).map(|w| w.to_lowercase()).collect()).unwrap_or_default();
    let mut seen = HashSet::new();
    let mut out = vec![];
    for (t, name) in rows {
        let Some(k) = crate::lock::parse_kst(&t) else { continue };
        let u = k + KST;
        if !seen.insert(u) {
            continue;
        }
        let n = name.replace("[FF] ", "");
        let low = n.to_lowercase();
        let star = if words.iter().any(|w| low.contains(w.as_str())) { format!("⭐ {n}") } else { n };
        out.push((u, star));
    }
    out
}

fn ago(sec: f64) -> String {
    let m0 = (sec / 60.0).floor() as i64;
    let m = if m0 == 0 { 1 } else { m0 };
    if m < 60 { format!("{m}분") } else if m < 1440 { format!("{}시간 {}분", m / 60, m % 60) } else { format!("{}일 {}시간", m / 1440, m % 1440 / 60) }
}

fn side_of(p: &Value) -> &'static str {
    if p.get("type").map(|t| t.as_i64() == Some(0) || t.as_f64() == Some(0.0)).unwrap_or(false) { "BUY" } else { "SELL" }
}

fn sym(p: &Value) -> String {
    p.get("symbol").map(crate::settings::py_str).unwrap_or_default()
}

/// MT5 포지션 진입 시각 (UTC 초)
fn opened_at(p: &Value, fallback: f64, now: f64) -> f64 {
    if let Some(t) = p.get("time").filter(|v| crate::pyfmt::truthy(Some(v))) {
        if let Some(Ok(t)) = crate::pyfmt::float(t) {
            let ts = t - boff_s(now.floor() as i64) as f64;
            let d = now - ts;
            if (0.0..=90.0 * 86400.0).contains(&d) {
                return ts.min(fallback);
            }
        }
    }
    fallback
}

// ── 강제청산까지 (services/risk.py) ──
fn liquidation(info: &Value, positions: &[Value]) -> Vec<(String, &'static str, f64, f64, f64, f64, f64, i64)> {
    let (eq, used) = (num(info, "equity"), num(info, "margin"));
    if used <= 0.0 || eq <= 0.0 {
        return vec![];
    }
    let so = num(info, "margin_so_so");
    let room = if num(info, "margin_so_mode").trunc() as i64 == 1 { eq - so } else { let so = if so != 0.0 { so } else { 50.0 }; eq - used * so / 100.0 };
    let mut order: Vec<String> = vec![];
    let mut by: HashMap<String, (f64, f64, f64, i64)> = HashMap::new();
    for p in positions {
        let cs = num(p, "contract_size");
        if cs == 0.0 {
            continue;
        }
        let s = sym(p);
        if !by.contains_key(&s) {
            let now = { let c = num(p, "price_current"); if c != 0.0 { c } else { num(p, "price_open") } };
            let dg = match p.get("digits") { Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.as_i64().unwrap_or(2), Some(Value::Bool(b)) => *b as i64, _ => 2 };
            by.insert(s.clone(), (0.0, 0.0, now, dg));
            order.push(s.clone());
        }
        let d = by.get_mut(&s).unwrap();
        let sign = if side_of(p) == "BUY" { 1.0 } else { -1.0 };
        d.0 += sign * num(p, "volume") * cs;
        d.1 += sign * num(p, "volume");
    }
    let mut out = vec![];
    for s in &order {
        let (pp, lots, now, dg) = by[s];
        if pp.abs() < 1e-12 || now == 0.0 {
            continue;
        }
        let pts = room.max(0.0) / pp.abs();
        let long = pp > 0.0;
        let price = if long { now - pts } else { now + pts };
        out.push((s.clone(), if long { "BUY" } else { "SELL" }, lots.abs(), pp.abs(), pts, pts / now * 100.0, price, dg));
    }
    out.sort_by(|a, b| b.3.partial_cmp(&a.3).unwrap_or(std::cmp::Ordering::Equal));
    out
}

fn liq_line(x: &(String, &'static str, f64, f64, f64, f64, f64, i64)) -> String {
    let d = x.7.max(0) as usize;
    let arrow = if x.1 == "BUY" { "🔻" } else { "🔺" };
    let pd = if x.4 >= 10.0 { d.min(1) } else { d };
    format!("{} {} {}lot · {arrow}{}pt({:.1}%) 가면 강제청산 ({})", x.0, x.1, g(x.2), fc(x.4, pd), x.5, fc(x.6, d))
}

async fn ktr_txt(data: &Path, http: &reqwest::Client, st: &Value, aid: i64, symbol: &str, points: f64, now: f64) -> String {
    let Some(gk) = crate::syms::group_of(st, symbol) else { return String::new() };
    let Some(sid) = crate::sess::current_session(now) else { return String::new() };
    let Some(opened) = crate::sess::session_open(sid, now) else { return String::new() };
    match tokio::time::timeout(std::time::Duration::from_secs(8), crate::ktrbrief::ktr_on(data, http, aid, &gk, sid, opened, "10m", now)).await {
        Ok(Ok(Some(k))) if k != 0.0 => format!(" · 10분 KTR {:.1}개", points / k),
        _ => String::new(),
    }
}

/// 증거금 사용률 단계 (entry 가 있으면 진입 때 '비중 경고')
pub(crate) async fn check_margin(nc: &crate::notify::Ctx<'_>, st: &Value, aid: i64, acc: &str, r: &Value, entry: Option<&str>, now: f64) {
    let Some(info) = wget(nc.http, aid, "/account-info", 5).await else { return };
    let (eq, used) = (num(&info, "equity"), num(&info, "margin"));
    if eq <= 0.0 {
        return;
    }
    let util = used / eq * 100.0;
    let Some(lv) = levels(r) else { return };
    let cur = lv.iter().copied().filter(|x| util >= *x).fold(None::<f64>, |m, x| Some(m.map_or(x, |m| m.max(x)))).unwrap_or(0.0);
    let Some(rep) = int_or(r, "repeat", 0) else { return };
    let rep_sec = (rep * 60) as f64;
    let go = with(|s| {
        let (mut told, last) = s.margin_lvl.get(&aid).copied().unwrap_or((0.0, 0.0));
        if cur < told && util < told - MARGIN_HYST {
            told = cur;
            s.margin_lvl.insert(aid, (told, last));
        }
        if cur == 0.0 {
            return false;
        }
        if cur > told || (cur == told && rep_sec != 0.0 && now - last >= rep_sec - 5.0) {
            s.margin_lvl.insert(aid, (cur, now));
            return true;
        }
        false
    });
    if !go {
        return;
    }
    let top = Some(&cur) == lv.last();
    let nxt = lv.iter().copied().find(|x| *x > cur);
    let mut level = format!("증거금 {:.1}% ({}% 넘음{})", util, g(cur), if top { " · 마지막 단계".to_string() } else { format!(" · 다음 경고 {}%", nxt.map(g).unwrap_or_else(|| "None".into())) });
    if let Some(pos) = wget(nc.http, aid, "/positions-all", 5).await {
        if let Some(pa) = pos.as_array() {
            let mut liq = vec![];
            for x in liquidation(&info, pa).iter().take(3) {
                liq.push(format!("🧯 {}{}", liq_line(x), ktr_txt(nc.data, nc.http, st, aid, &x.0, x.4, now).await));
            }
            if !liq.is_empty() {
                level += &("\n".to_string() + &liq.join("\n"));
            }
        }
    }
    let head = match entry { Some(e) => format!("{acc} · 이번 진입 {e} 으로\n{level}\n"), None => format!("{acc} · {level}\n") };
    let ml = if crate::pyfmt::truthy(info.get("margin_level")) { format!(" · 마진 레벨 {}%", fc(num(&info, "margin_level"), 0)) } else { String::new() };
    let ctx = format!("{head}평가금 {} · 사용 증거금 {} · 여유 {}{ml}", fc(eq, 2), fc(used, 2), fc(num(&info, "margin_free"), 2));
    let kind = if entry.is_some() { "비중 경고" } else { "증거금 경고" };
    let title = if top { format!("🚨 {kind}") } else { format!("⚠️ {kind}") };
    fire(nc, st, "margin_use", aid, &g(cur), &ctx, 0.0, Some(&title), now).await;
}

async fn check_float(nc: &crate::notify::Ctx<'_>, st: &Value, aid: i64, acc: &str, r: &Value, positions: &[Value], now: f64) {
    let Some(info) = wget(nc.http, aid, "/account-info", 5).await else { return };
    let (bal, eq) = (num(&info, "balance"), num(&info, "equity"));
    if bal <= 0.0 {
        return;
    }
    let fl = eq - bal;
    let loss = (-fl / bal * 100.0).max(0.0);
    let Some(lv) = levels(r) else { return };
    if lv.is_empty() {
        return;
    }
    let cur = lv.iter().copied().filter(|x| loss >= *x).fold(None::<f64>, |m, x| Some(m.map_or(x, |m| m.max(x)))).unwrap_or(0.0);
    let Some(rep) = int_or(r, "repeat", 0) else { return };
    let rep_sec = (rep * 60) as f64;
    let go = with(|s| {
        let (mut told, last) = s.float_lvl.get(&aid).copied().unwrap_or((0.0, 0.0));
        if cur < told && loss < told - MARGIN_HYST {
            told = cur;
            s.float_lvl.insert(aid, (told, last));
        }
        if cur == 0.0 {
            return false;
        }
        if cur > told || (cur == told && rep_sec != 0.0 && now - last >= rep_sec - 5.0) {
            s.float_lvl.insert(aid, (cur, now));
            return true;
        }
        false
    });
    if !go {
        return;
    }
    let top = Some(&cur) == lv.last();
    let nxt = lv.iter().copied().find(|x| *x > cur);
    let mut order: Vec<(String, &str)> = vec![];
    let mut by: HashMap<(String, &str), Vec<&Value>> = HashMap::new();
    for p in positions {
        let k = (sym(p), side_of(p));
        if !by.contains_key(&k) {
            order.push(k.clone());
        }
        by.entry(k).or_default().push(p);
    }
    let pl_of = |ps: &[&Value]| crate::live::fsum(ps.iter().map(|p| num(p, "profit") + num(p, "swap")));
    let mut items: Vec<((String, &str), f64)> = order.iter().map(|k| (k.clone(), pl_of(&by[k]))).collect();
    items.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut rows = vec![];
    for ((s, side), pl) in &items {
        let ps = &by[&(s.clone(), *side)];
        let vol = crate::live::fsum(ps.iter().map(|p| num(p, "volume")));
        let has = |p: &&Value| crate::pyfmt::truthy(p.get("sl"));
        let slt = if ps.iter().all(has) { "" } else if !ps.iter().any(has) { " · SL 없음" } else { " · SL 없는 것 있음" };
        rows.push(format!("· {s} {side} {}lot{} · {}{slt}", g(vol), if ps.len() > 1 { format!(" ({}개)", ps.len()) } else { String::new() }, crate::live::fc(*pl, 2, true)));
    }
    let ctx = format!("{acc} · 평가손실 {} (잔고의 {:.1}% · {}% 넘음{}\n잔고 {} · 평가금 {}\n{}\n(청산은 하지 않습니다 · 설정 /손실률)",
        crate::live::fc(fl, 2, true), loss, g(cur), if top { " · 마지막 단계)".to_string() } else { format!(" · 다음 경고 {}%)", nxt.map(g).unwrap_or_else(|| "None".into())) },
        fc(bal, 2), fc(eq, 2), rows.iter().take(8).cloned().collect::<Vec<_>>().join("\n"));
    let title = if top { "🚨 평가손실 경고" } else { "📉 평가손실 경고" };
    fire(nc, st, "float_loss", aid, &g(cur), &ctx, 0.0, Some(title), now).await;
}

async fn check_positions(nc: &crate::notify::Ctx<'_>, st: &Value, now_f: f64) {
    let now = us_of(now_f);
    let accs = accounts(nc.data);
    let mut upcoming: Vec<(i64, String)> = vec![];
    let r_ev = rule(st, "event_hold");
    if let Some(r) = &r_ev {
        let Some(m) = r.get("minutes").and_then(|v| v.as_f64()) else { return };
        let horizon = now + td_min(m);
        upcoming.extend(events(nc.data, st, now, horizon));
        for (key, name, hh, mm) in MARKET_OPENS {
            if r.get(key).map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true) {
                let at = if key == "euro_open" { euro_open_after(now) } else { open_after(now, hh, mm) };
                if at <= horizon {
                    upcoming.push((at, name.to_string()));
                }
            }
        }
    }
    let (r_sl, r_mg, r_fl) = (rule(st, "no_sl"), rule(st, "margin_use"), rule(st, "float_loss"));
    let mut alive: HashSet<(i64, i64)> = HashSet::new();
    let mut checked: HashSet<i64> = HashSet::new();
    for (aid, num_) in &accs {
        let aid = *aid;
        let Some(pv) = wget(nc.http, aid, "/positions-all", 5).await else { continue };
        let positions: Vec<Value> = pv.as_array().cloned().unwrap_or_default();
        checked.insert(aid);
        let acc = format!("계좌 {num_}");
        if let Some(r) = &r_mg {
            check_margin(nc, st, aid, &acc, r, None, now_f).await;
        }
        if let Some(r) = &r_fl {
            check_float(nc, st, aid, &acc, r, &positions, now_f).await;
        }
        if let Some(r) = &r_sl {
            load_state(nc.data);
            let Some(rep) = int_or(r, "repeat", 0) else { continue };
            let rep_sec = (rep * 60) as f64;
            let secs = f64v(r.get("seconds"));
            let now_ts = now_f;
            let mut due: Vec<(Value, f64)> = vec![];
            let mut soon: Vec<(Value, f64)> = vec![];
            let mut dirty = false;
            for p in &positions {
                let tk = p.get("ticket").and_then(|t| t.as_i64()).unwrap_or(0);
                let k = (aid, tk);
                alive.insert(k);
                let fb = with(|s| *s.first_seen.entry(k).or_insert(now_ts));
                let first = opened_at(p, fb, now_ts);
                if crate::pyfmt::truthy(p.get("sl")) {
                    if with(|s| s.sl_sent.remove(&k)).is_some() {
                        dirty = true;
                    }
                    continue;
                }
                if now_ts - first < secs {
                    continue;
                }
                let last = with(|s| s.sl_sent.get(&k).copied());
                match last {
                    None => due.push((p.clone(), first)),
                    Some(l) if rep_sec != 0.0 && now_ts - l >= rep_sec - 5.0 => due.push((p.clone(), first)),
                    Some(l) if rep_sec != 0.0 && now_ts - l >= rep_sec / 2.0 => soon.push((p.clone(), first)),
                    _ => {}
                }
            }
            if !due.is_empty() && !soon.is_empty() {
                due.extend(soon);
                due.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            }
            if !due.is_empty() {
                let mins = |f: f64| ago(now_ts - f);
                let mut ctx = if due.len() == 1 {
                    let (p, f) = &due[0];
                    format!("{acc} · {} {} {}lot 진입 {}째 손절(SL) 없음", sym(p), side_of(p), g(num(p, "volume")), mins(*f))
                } else {
                    let mut order: Vec<(String, &str)> = vec![];
                    let mut by: HashMap<(String, &str), Vec<(&Value, f64)>> = HashMap::new();
                    for (p, f) in &due {
                        let k = (sym(p), side_of(p));
                        if !by.contains_key(&k) {
                            order.push(k.clone());
                        }
                        by.entry(k).or_default().push((p, *f));
                    }
                    let mut ks = order.clone();
                    ks.sort_by_key(|k| -(by[k].len() as i64));
                    let mut rows = vec![];
                    for k in &ks {
                        let ps = &by[k];
                        let fs: Vec<f64> = ps.iter().map(|x| x.1).collect();
                        let mx = fs.iter().copied().fold(f64::MIN, f64::max);
                        let mn = fs.iter().copied().fold(f64::MAX, f64::min);
                        let (new, old) = (mins(mx), mins(mn));
                        let when = if new == old { old } else { format!("{new} ~ {old}") };
                        rows.push(format!("· {} {} {}lot{} · 진입 {when}째", k.0, k.1, g(crate::live::fsum(ps.iter().map(|x| num(x.0, "volume")))),
                            if ps.len() > 1 { format!(" ({}개)", ps.len()) } else { String::new() }));
                    }
                    format!("{acc} · 손절(SL) 없는 포지션 {}개\n{}{}", due.len(), rows.iter().take(10).cloned().collect::<Vec<_>>().join("\n"),
                        if rows.len() > 10 { format!("\n· 외 {}종목", rows.len() - 10) } else { String::new() })
                };
                ctx += &format!("\n({})", if rep_sec != 0.0 { format!("SL을 걸 때까지 {}분마다 다시 알림", rep) } else { "같은 포지션은 다시 알리지 않음".into() });
                if fire(nc, st, "no_sl", aid, "batch", &ctx, 0.0, None, now_f).await {
                    with(|s| {
                        for (p, _) in &due {
                            s.sl_sent.insert((aid, p.get("ticket").and_then(|t| t.as_i64()).unwrap_or(0)), now_ts);
                        }
                    });
                    dirty = true;
                }
            }
            if dirty {
                save_state(nc.data);
            }
        }
        if !upcoming.is_empty() && !positions.is_empty() {
            let r = r_ev.clone().unwrap_or(Value::Null);
            for (at, name) in &upcoming {
                let mins = ((((at - now) as f64) / 1e6 / 60.0).round_ties_even() as i64).max(1);
                let mut ss: Vec<String> = positions.iter().map(sym).collect();
                ss.sort();
                ss.dedup();
                let Some(rep) = int_or(&r, "repeat", 10) else { continue };
                let iso = kiso(*at);
                let dkey = format!("{name}|{iso}");
                let n = with(|s| s.hold_count.get(&(aid, dkey.clone())).copied().unwrap_or(0));
                let (_, _, _, h, mi, _, _) = kparts(*at);
                let ctx = format!("{acc} · {h:02}:{mi:02} {name} ({mins}분 뒤) · 보유 중: {} {}개{}", ss.join(", "), positions.len(),
                    if n != 0 { format!("\n⏰ 아직 정리 안 됨 ({}번째 알림)", n + 1) } else { String::new() });
                let cd = if rep != 0 { (rep * 60 - 5) as f64 } else { 86400.0 };
                if fire(nc, st, "event_hold", aid, &dkey, &ctx, cd, None, now_f).await {
                    with(|s| s.hold_count.insert((aid, dkey.clone()), n + 1));
                }
            }
        }
    }
    let cut = kiso(now - 3600 * US);
    with(|s| s.hold_count.retain(|k, _| k.1.split_once('|').map(|x| x.1 >= cut.as_str()).unwrap_or(true)));
    if r_sl.is_some() {
        let gone = with(|s| {
            let gone: Vec<(i64, i64)> = s.sl_sent.keys().filter(|k| checked.contains(&k.0) && !alive.contains(k)).copied().collect();
            s.first_seen.retain(|k, _| !(checked.contains(&k.0) && !alive.contains(k)));
            for k in &gone {
                s.sl_sent.remove(k);
            }
            !gone.is_empty()
        });
        if gone {
            save_state(nc.data);
        }
    }
}

// ── 무작위 지침 ──
fn hm(v: &Value) -> Option<i64> {
    let s = crate::settings::py_str(v);
    let mut it = s.split(':');
    let h = it.next()?.trim().parse::<i64>().ok()?;
    let m = it.next()?.trim().parse::<i64>().ok()?;
    Some(h * 60 + m)
}

fn in_window(t: i64, r: &Value) -> Option<bool> {
    let s = hm(r.get("start").unwrap_or(&json!("08:00")))?;
    let e = hm(r.get("end").unwrap_or(&json!("23:00")))?;
    let (_, _, _, h, mi, _, _) = kparts(t);
    let m = h * 60 + mi;
    let kday = (t + KST).div_euclid(86400 * US);
    let (inside, day) = if s == e { (true, kday) } else if s < e { (s <= m && m < e, kday) } else { (m >= s || m < e, if m < e { kday - 1 } else { kday }) };
    let wd = r.get("weekdays");
    let ok_wd = if !crate::pyfmt::truthy(wd) { true } else {
        let w = crate::lock::weekday(day);
        wd.and_then(|x| x.as_array()).map(|a| a.iter().any(|x| x.as_i64() == Some(w) || x.as_f64() == Some(w as f64))).unwrap_or(false)
    };
    Some(inside && ok_wd)
}

fn next_slot(after: i64, r: &Value) -> Option<i64> {
    let lo = int_plain(r, "gap_min", 60)?;
    let hi = int_plain(r, "gap_max", 180)?;
    let t = after + td_min(uniform(lo as f64, lo.max(hi) as f64));
    if in_window(t, r)? {
        return Some(t);
    }
    for i in 1..8 * 24 * 4 {
        let c = t + 15 * i * 60 * US;
        if in_window(c, r)? {
            return Some(c + td_min(uniform(0.0, lo.min(30) as f64)));
        }
    }
    Some(t)
}

fn item_weight(st: &Value, text: &str) -> i64 {
    match cfg(st).get("item_weights").filter(|v| crate::pyfmt::truthy(Some(v))).and_then(|w| w.get(text)) {
        None => 1,
        Some(v) => match crate::pyfmt::int(v) { Some(Ok(i)) => i.clamp(1, 5), _ => 1 },
    }
}

fn cycle(st: &Value, items: &[String]) -> Vec<String> {
    let order = sample(items);
    let mut w: HashMap<String, i64> = HashMap::new();
    let mut uniq: Vec<String> = vec![];
    for x in &order {
        if !w.contains_key(x) {
            uniq.push(x.clone());
        }
        w.insert(x.clone(), item_weight(st, x));
    }
    let total: i64 = uniq.iter().map(|x| w[x]).sum();
    let mut cur: HashMap<String, f64> = HashMap::new();
    for x in &order {
        cur.insert(x.clone(), random());
    }
    let mut seq = vec![];
    for _ in 0..total {
        for x in &order {
            *cur.get_mut(x).unwrap() += w[x] as f64;
        }
        let mut pick = &order[0];
        for x in &order {
            if cur[x] > cur[pick] {
                pick = x;
            }
        }
        let pick = pick.clone();
        *cur.get_mut(&pick).unwrap() -= total as f64;
        seq.push(pick);
    }
    seq
}

pub(crate) fn pick_items(st: &Value, n: i64) -> Vec<String> {
    let items: Vec<String> = cfg(st).get("items").and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str()).filter(|x| !x.trim().is_empty()).map(String::from).collect()).unwrap_or_default();
    let sig: Vec<(String, i64)> = items.iter().map(|x| (x.clone(), item_weight(st, x))).collect();
    with(|s| {
        if sig != s.bag_sig {
            s.bag = vec![];
            s.bag_sig = sig;
        }
    });
    let mut out: Vec<String> = vec![];
    let n = n.min(items.len() as i64).max(0) as usize;
    let mut tries = 0;
    while out.len() < n && tries < 1000 {
        tries += 1;
        let empty = with(|s| s.bag.is_empty());
        if empty {
            let c = cycle(st, &items);
            with(|s| s.bag = c);
        }
        let x = with(|s| if s.bag.is_empty() { None } else { Some(s.bag.remove(0)) });
        let Some(x) = x else { break };
        if out.contains(&x) {
            with(|s| s.bag.push(x));
            continue;
        }
        out.push(x);
    }
    out
}

async fn tick_random(nc: &crate::notify::Ctx<'_>, st: &Value, now_f: f64) {
    let Some(r) = rule(st, "random_items") else {
        with(|s| {
            s.rand_at = None;
            s.rand_sig = None;
        });
        return;
    };
    let now = us_of(now_f);
    let sig = ["gap_min", "gap_max", "start", "end", "weekdays"].iter().map(|k| r.get(*k).map(|v| v.to_string()).unwrap_or_else(|| "None".into())).collect::<Vec<_>>().join("|");
    let (at, old) = with(|s| (s.rand_at, s.rand_sig.clone()));
    if at.is_none() || old.as_deref() != Some(sig.as_str()) {
        let Some(t) = next_slot(now, &r) else { return };
        with(|s| {
            s.rand_at = Some(t);
            s.rand_sig = Some(sig);
        });
        let (_, m, d, h, mi, _, _) = kparts(t);
        println!("[guideline] 무작위 지침 다음: {m:02}-{d:02} {h:02}:{mi:02}");
        return;
    }
    if now < at.unwrap() {
        return;
    }
    let Some(inw) = in_window(now, &r) else { return };
    if inw {
        let Some(cnt) = int_plain(&r, "count", 1) else { return };
        let pick = pick_items(st, cnt);
        if !pick.is_empty() {
            let text = pick.iter().map(|x| format!("□ {x}")).collect::<Vec<_>>().join("\n");
            send(nc, &text, "", "📌 트레이딩 지침", None).await;
            println!("[guideline] random_items {}개", pick.len());
        }
    }
    if let Some(t) = next_slot(now, &r) {
        with(|s| s.rand_at = Some(t));
    }
}

pub async fn tick(data: &Path, http: &reqwest::Client, py: &str, now: f64) {
    let _g = TICK.lock().await;
    let Ok(st) = crate::settings::get(data) else { return };
    let nc = crate::notify::Ctx { data, http, py };
    let c = cfg(&st);
    if c.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true)
        && ["no_sl", "event_hold", "margin_use", "float_loss"].iter().any(|k| rule(&st, k).is_some())
    {
        check_positions(&nc, &st, now).await;
    }
    tick_random(&nc, &st, now).await;
}

/// 진입 때 비중 경고 (services/guidelines.py on_open 에서)
pub async fn margin_entry(data: &Path, http: &reqwest::Client, py: &str, aid: i64, acc: &str, entry: &str, now: f64) {
    let Ok(st) = crate::settings::get(data) else { return };
    let Some(r) = rule(&st, "margin_use") else { return };
    let nc = crate::notify::Ctx { data, http, py };
    check_margin(&nc, &st, aid, acc, &r, Some(entry), now).await;
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_guide.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    let wait: u64 = std::env::var("TRADEROS_GUIDE_WAIT").ok().and_then(|s| s.parse().ok()).unwrap_or(30);
    tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
    loop {
        if crate::notify::ALERT_FP_OK.load(Ordering::SeqCst) {
            tick(&data, &http, &py, now_s()).await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
    }
}

// ══ 진입 체결 직후 (services/guidelines.py on_open · _on_open 그대로) ══════════════════════
//   revenge · overtrade · same_price · size_jump · loss_aversion · margin_use(진입) · asia_counter · first_entry
//   Rust 가 체결을 기록했을 때 (src/tshadow.rs) - Python 은 "guide" 가 done 에 있으면 안 함

static OPEN_SENT: Mutex<Option<HashMap<(String, i64, String), f64>>> = Mutex::new(None);

pub fn reset_open() {
    *OPEN_SENT.lock().unwrap() = None;
}

/// _cooldown_ok (진입 쪽 규칙만 - 주기 확인과 겹치는 열쇠 없음)
fn open_cd_ok(key: (String, i64, String), cd: f64) -> bool {
    let now = now_s();
    let mut g = OPEN_SENT.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if now - m.get(&key).copied().unwrap_or(0.0) < cd {
        return false;
    }
    m.insert(key, now);
    true
}

fn default_cd(st: &Value) -> Option<f64> {
    Some((int_plain(&cfg(st), "cooldown_min", 30)? * 60) as f64)
}

/// fire(key, aid, detail, context, text=None, title=None, buttons=None)
async fn ofire(nc: &crate::notify::Ctx<'_>, st: &Value, key: &str, aid: i64, detail: &str, context: &str, text: Option<&str>, title: Option<&str>, buttons: Option<Value>) -> Option<bool> {
    let Some(r) = rule(st, key) else { return Some(false) };
    if !open_cd_ok((key.to_string(), aid, detail.to_string()), default_cd(st)?) {
        return Some(false);
    }
    let t = match text { Some(t) => t.to_string(), None => r.get("text").filter(|v| crate::pyfmt::truthy(Some(v))).map(crate::settings::py_str).unwrap_or_default() };
    let body = t.trim().to_string() + &(if !context.trim().is_empty() { format!("\n\n{}", context.trim()) } else { String::new() });
    let title = title.unwrap_or("📌 트레이딩 지침");
    if !crate::notify::push(nc, title, &body, &json!({"type": "guideline", "rule": key}), buttons.as_ref()).await {
        let _ = nc.http.post(format!("{}/internal/push", nc.py)).json(&json!({"title": title, "body": body, "type": "guideline", "rule": key, "buttons": buttons}))
            .timeout(std::time::Duration::from_secs(30)).send().await;
    }
    println!("[guideline] {key} 계좌{aid} {detail}");
    Some(true)
}

/// r[k] (없으면 KeyError → 진입 확인 전체 실패) - 숫자로
fn req(r: &Value, k: &str) -> Option<f64> {
    match r.get(k)? {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(*b as i64 as f64),
        _ => None,
    }
}

/// str(값) - 정수면 30 · 실수면 30.0
fn pys(r: &Value, k: &str) -> String {
    match r.get(k) { Some(Value::Number(n)) if n.is_f64() => crate::backup::py_float(n.as_f64().unwrap_or(0.0)), Some(v) => crate::settings::py_str(v), None => String::new() }
}

/// 한 번의 진입 [처음, 마지막, 종목, 방향, 랏, 체결 수, 평균 가격]
#[derive(Clone, Debug)]
pub(crate) struct Grp {
    t0: i64,
    t1: i64,
    sym: Option<String>,
    pos: Option<String>,
    v: f64,
    n: i64,
    px: Option<f64>,
}

fn entry_groups(rows: &[(i64, Option<String>, Option<String>, Option<f64>, Option<f64>)], gap: i64) -> Vec<Grp> {
    let mut rs = rows.to_vec();
    rs.sort_by_key(|r| r.0);
    let mut out: Vec<Grp> = vec![];
    let mut open_g: HashMap<(Option<String>, Option<String>), usize> = HashMap::new();
    for (t, sym, pos, v, px) in rs {
        let v = v.unwrap_or(0.0);
        let k = (sym.clone(), pos.clone());
        if let Some(&i) = open_g.get(&k) {
            let g = &mut out[i];
            if t - g.t1 <= gap * US {
                g.t1 = t;
                if let (Some(p), Some(gp)) = (px.filter(|x| *x != 0.0), g.px) {
                    if g.v + v > 0.0 {
                        g.px = Some((gp * g.v + p * v) / (g.v + v));
                    }
                }
                g.v += v;
                g.n += 1;
                continue;
            }
        }
        out.push(Grp { t0: t, t1: t, sym, pos, v, n: 1, px });
        open_g.insert(k, out.len() - 1);
    }
    out
}

/// close_groups - (시각, 종목, 방향, 랏, 손익)
struct Cg {
    t: i64,
    sym: Option<String>,
    pos: Option<String>,
    net: f64,
}

fn close_groups(rows: &[(i64, Option<String>, Option<String>, f64, f64)], gap: i64) -> Vec<Cg> {
    let mut rs: Vec<_> = rows.to_vec();
    rs.sort_by_key(|r| r.0);
    let mut out: Vec<Cg> = vec![];
    let mut open_g: HashMap<(Option<String>, Option<String>), usize> = HashMap::new();
    for (t, sym, pos, _vol, net) in rs {
        let k = (sym.clone(), pos.clone());
        if let Some(&i) = open_g.get(&k) {
            if t - out[i].t <= gap * US {
                out[i].t = t;
                out[i].net += net;
                continue;
            }
        }
        out.push(Cg { t, sym, pos, net });
        open_g.insert(k, out.len() - 1);
    }
    let mut idx: Vec<usize> = (0..out.len()).collect();
    idx.sort_by_key(|&i| out[i].t);
    let mut o2 = vec![];
    let mut slots: Vec<Option<Cg>> = out.into_iter().map(Some).collect();
    for i in idx {
        o2.push(slots[i].take().unwrap());
    }
    o2
}

/// statistics.median
fn median(xs: &[f64]) -> Option<f64> {
    if xs.is_empty() {
        return None;
    }
    let mut v = xs.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = v.len();
    Some(if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 })
}

/// xs[-k:] (k = 0 이면 전부)
fn tail(xs: &[f64], k: i64) -> Vec<f64> {
    let n = xs.len() as i64;
    let start = if k > 0 { (n - k).max(0) } else if k == 0 { 0 } else { (-k).min(n) };
    xs[start as usize..].to_vec()
}

struct Held {
    symbol: String,
    side: &'static str,
    volume: f64,
    price_open: f64,
    net: f64,
}

fn pf(v: Option<&Value>) -> f64 {
    match v { Some(x) if crate::pyfmt::truthy(Some(x)) => match crate::pyfmt::float(x) { Some(Ok(f)) => f, _ => 0.0 }, _ => 0.0 }
}

fn la_signals(r: &Value, this: &Grp, closes: &[Cg], day_pnl: f64, held: &[Held], usual: Option<f64>) -> Vec<(i64, String)> {
    let mut sig = vec![];
    let (sym, side, vol, px) = (this.sym.clone().unwrap_or_default(), this.pos.clone().unwrap_or_default(), this.v, this.px);
    let same: Vec<&Held> = held.iter().filter(|p| p.symbol == sym && p.side == side).collect();
    if let Some(px) = px.filter(|x| *x != 0.0) {
        if !same.is_empty() {
            let tv = crate::live::fsum(same.iter().map(|p| p.volume));
            let avg = if tv > 0.0 { crate::live::fsum(same.iter().map(|p| p.price_open * p.volume)) / tv } else { 0.0 };
            let loss = crate::live::fsum(same.iter().map(|p| p.net));
            let worse = avg != 0.0 && if side == "BUY" { px < avg } else { px > avg };
            if loss < 0.0 && worse {
                sig.push((2, format!("물타기 - 이미 {} 지고 있는 {sym} {side} 에 더 불리한 가격({} ← 평균 {})으로 추가 진입", crate::live::fc(loss, 2, true), fc(px, 2), fc(avg, 2))));
            }
        }
    }
    let floating = crate::live::fsum(held.iter().filter(|p| p.net < 0.0).map(|p| p.net));
    if floating < 0.0 {
        let n = held.iter().filter(|p| p.net < 0.0).count();
        sig.push((1, format!("평가손실 중인 포지션 {n}개({})를 들고 있는 채로 진입", crate::live::fc(floating, 2, true))));
    }
    let mut after_loss = false;
    if let Some(last) = closes.last() {
        if last.net < 0.0 {
            let mins = (((this.t0 - last.t) as f64) / 1e6 / 60.0).max(0.0);
            let lim = r.get("minutes").map(|v| f64v(Some(v))).unwrap_or(30.0);
            if mins <= lim {
                after_loss = true;
                sig.push((1, format!("{} {} 손실 청산 {}분 만에 진입", last.sym.clone().unwrap_or_default(), crate::live::fc(last.net, 2, true), (mins.round_ties_even() as i64).max(1))));
                if last.sym.as_deref() == Some(sym.as_str()) && last.pos.as_deref() == Some(side.as_str()) {
                    sig.push((1, "손실 본 그 방향 그대로 재진입 (본전 생각)".into()));
                }
            }
        }
    }
    if day_pnl < 0.0 {
        sig.push((1, format!("오늘 실현손익 {}", crate::live::fc(day_pnl, 2, true))));
    }
    let streak = closes.iter().rev().take_while(|c| c.net < 0.0).count();
    if (streak as f64) >= r.get("streak").map(|v| f64v(Some(v))).unwrap_or(3.0) {
        sig.push((1, format!("최근 {streak}번 연속 손실 청산")));
    }
    if let Some(u) = usual.filter(|u| *u > 0.0) {
        if (after_loss || day_pnl < 0.0) && vol >= u * r.get("ratio").map(|v| f64v(Some(v))).unwrap_or(1.5) {
            sig.push((1, format!("손실 뒤 비중 키움 - 평소 {}lot → 이번 {}lot ({:.1}배)", g(u), g(vol), vol / u)));
        }
    }
    sig
}

fn open_db(data: &Path) -> Option<rusqlite::Connection> {
    let c = rusqlite::Connection::open(data.join("traderos.db")).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(5)).ok()?;
    Some(c)
}

fn db_us_of(s: Option<String>) -> Option<i64> {
    s.as_deref().and_then(crate::an::db_us)
}

/// 이 진입에 Rust 가 지침을 볼 수 있나 (주기 확인을 Rust 가 맡고 있을 때 · 지표일 이름이 필요하면 잠금 설정을 받아 뒀을 때)
pub(crate) fn can_open(data: &Path) -> bool {
    if !(RUNNING.load(Ordering::SeqCst) && crate::notify::ALERT_FP_OK.load(Ordering::SeqCst)) || data.join("rust_guide_open.off").exists() {
        return false;
    }
    let Ok(st) = crate::settings::get(data) else { return false };
    if let Some(r) = rule(&st, "asia_counter") {
        if crate::pyfmt::truthy(r.get("event_days")) && highlight().is_none() {
            return false;
        }
    }
    true
}

fn highlight() -> Option<Vec<String>> {
    let g = crate::front::LOCK_CFG.lock().ok()?;
    let (_, h, at) = g.as_ref()?;
    if at.elapsed().as_secs() > 600 { None } else { Some(h.clone()) }
}

/// on_open - 실패해도 체결 기록에는 영향 없음 (kst = 체결 시각 us)
pub(crate) async fn on_open(data: PathBuf, http: reqwest::Client, py: String, aid: i64, num: String, symbol: String, side: String, volume: f64, now: i64) {
    let Ok(st) = crate::settings::get(&data) else { return };
    if !cfg(&st).get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true) {
        return;
    }
    if open_inner(&data, &http, &py, &st, aid, &num, &symbol, &side, volume, now).await.is_none() {
        eprintln!("[rs guideline] 진입 확인 실패");
    }
}

#[allow(clippy::too_many_arguments)]
async fn open_inner(data: &Path, http: &reqwest::Client, py: &str, st: &Value, aid: i64, num: &str, symbol: &str, side: &str, volume: f64, now: i64) -> Option<()> {
    let nc = crate::notify::Ctx { data, http, py };
    let acc = format!("계좌 {num}");
    let gap = match cfg(st).get("entry_gap_sec") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::pyfmt::int(v)?.ok()?, _ => 60 };
    // revenge
    if let Some(r) = rule(st, "revenge") {
        let d = data.to_path_buf();
        let last = tokio::task::spawn_blocking(move || -> Option<Option<(Option<String>, f64, i64)>> {
            let c = open_db(&d)?;
            let row = c.query_row("SELECT symbol, profit, commission, close_time FROM trades WHERE account_id = ? AND close_time IS NOT NULL AND close_time <= ? ORDER BY close_time DESC LIMIT 1",
                                  rusqlite::params![aid, sql_dt(now)], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<f64>>(1)?, r.get::<_, Option<f64>>(2)?, r.get::<_, Option<String>>(3)?)));
            match row {
                Ok((s, p, cm, ct)) => Some(db_us_of(ct).map(|t| (s, p.unwrap_or(0.0) + cm.unwrap_or(0.0), t))),
                Err(rusqlite::Error::QueryReturnedNoRows) => Some(None),
                Err(_) => None,
            }
        }).await.ok()??;
        if let Some((lsym, net, ct)) = last {
            let mins = (now - ct) as f64 / 1e6 / 60.0;
            if net < 0.0 && mins <= req(&r, "minutes")? {
                ofire(&nc, st, "revenge", aid, "", &format!("{acc} · {} {} 손실 청산 {}분 만에 {symbol} {side} 진입", lsym.unwrap_or_else(|| "None".into()),
                                                          crate::live::fc(net, 2, true), (mins.round_ties_even() as i64).max(1)), None, None, None).await?;
            }
        }
    }
    // 최근 체결들 → 한 번의 진입 단위
    let d = data.to_path_buf();
    let rows = tokio::task::spawn_blocking(move || -> Option<Vec<(i64, Option<String>, Option<String>, Option<f64>, Option<f64>)>> {
        let c = open_db(&d)?;
        let mut q = c.prepare("SELECT open_time, symbol, position, volume, price_open FROM trades WHERE account_id = ? AND open_time IS NOT NULL AND open_time <= ? AND open_time > ? ORDER BY open_time").ok()?;
        let it = q.query_map(rusqlite::params![aid, sql_dt(now), sql_dt(now - 90 * 86400 * US)], |r| Ok((r.get::<_, Option<String>>(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).ok()?;
        let mut out = vec![];
        for x in it {
            let (t, s, p, v, px) = x.ok()?;
            out.push((db_us_of(t)?, s, p, v, px));
        }
        Some(out)
    }).await.ok()??;
    let groups = entry_groups(&rows, gap);
    let mine: Vec<&Grp> = groups.iter().filter(|g| g.sym.as_deref() == Some(symbol)).collect();
    let this = mine.last().copied();
    // overtrade
    if let Some(r) = rule(st, "overtrade") {
        let since = now - td_min(req(&r, "minutes")?);
        let recent: Vec<&Grp> = groups.iter().filter(|g| g.t1 > since).collect();
        if recent.len() as f64 >= req(&r, "count")? {
            let extra = if recent.iter().any(|g| g.n > 1) { format!(" (체결 {}건)", recent.iter().map(|g| g.n).sum::<i64>()) } else { String::new() };
            ofire(&nc, st, "overtrade", aid, "", &format!("{acc} · 최근 {}분 동안 진입 {}번{extra}", pys(&r, "minutes"), recent.len()), None, None, None).await?;
        }
    }
    // same_price
    if let (Some(r), Some(t)) = (rule(st, "same_price"), this) {
        if let Some(tp) = t.px.filter(|x| *x != 0.0) {
            let since = now - td_min(req(&r, "minutes")?);
            let pct = req(&r, "pct")?;
            let near: Vec<&Grp> = mine[..mine.len() - 1].iter().copied()
                .filter(|g| g.pos == t.pos && g.t1 > since && g.px.map(|x| x != 0.0).unwrap_or(false) && (g.px.unwrap() - tp).abs() / tp * 100.0 <= pct).collect();
            if (near.len() + 1) as f64 >= req(&r, "count")? {
                let mut ps: Vec<String> = near[near.len().saturating_sub(4)..].iter().map(|g| fc(g.px.unwrap(), 2)).collect();
                ps.push(fc(tp, 2));
                ofire(&nc, st, "same_price", aid, &format!("{symbol}|{}", t.pos.clone().unwrap_or_else(|| "None".into())),
                      &format!("{acc} · {symbol} {side} 최근 {}분 동안 비슷한 가격(±{}%)에서 {}번째 진입\n가격: {}", pys(&r, "minutes"), g(pct), near.len() + 1, ps.join(" → ")),
                      None, Some("⚠️ 뇌동매매 경고"), None).await?;
            }
        }
    }
    let past_v: Vec<f64> = if mine.is_empty() { vec![] } else { mine[..mine.len() - 1].iter().map(|g| g.v).collect() };
    // size_jump
    if let (Some(r), Some(t)) = (rule(st, "size_jump"), this) {
        if mine.len() >= 6 {
            let lb = req(&r, "lookback")?;
            let usual = median(&tail(&past_v, lb as i64))?;
            if usual > 0.0 && t.v >= usual * req(&r, "ratio")? {
                ofire(&nc, st, "size_jump", aid, symbol, &format!("{acc} · {symbol} 평소 {}lot → 이번 {}lot ({:.1}배{}", g(usual), g(t.v), t.v / usual,
                                                                   if t.n > 1 { format!(" · {}번 나눠 진입)", t.n) } else { ")".into() }), None, None, None).await?;
            }
        }
    }
    // loss_aversion (실패해도 나머지는 계속)
    if let (Some(r), Some(t)) = (rule(st, "loss_aversion"), this) {
        let _ = loss_aversion(&nc, st, &r, aid, &acc, symbol, side, t, &past_v, mine.len(), gap, now).await;
    }
    // margin_use - 이번 진입으로 단계를 넘었으면 '비중 경고'
    if let Some(r) = rule(st, "margin_use") {
        let what = match this {
            Some(t) => format!("{symbol} {side} {}lot{}", g(t.v), if t.n > 1 { format!(" ({}번 나눠)", t.n) } else { String::new() }),
            None => format!("{symbol} {side} {}lot", g(volume)),
        };
        check_margin(&nc, st, aid, &acc, &r, Some(&what), now_s()).await;
    }
    // asia_counter
    if let Some(r) = rule(st, "asia_counter") {
        let sess = st["lock"]["sessions"].as_array().and_then(|a| a.iter().find(|x| x.get("id").and_then(|v| v.as_str()) == Some("asia")).cloned());
        let (smin, emin) = match &sess { Some(s) => (req(s, "start_min")?, req(s, "end_min")?), None => (60.0, 600.0) };
        let wall = now + crate::lock::broker_off(now);
        let day = wall.div_euclid(86400 * US);
        let minute = (wall.rem_euclid(86400 * US) / (60 * US)) as f64;
        if smin <= minute && minute < emin {
            let mut why = vec![];
            let wd = crate::lock::weekday(day);
            if r.get("weekdays").and_then(|v| v.as_array()).map(|a| a.iter().any(|x| x.as_f64() == Some(wd as f64))).unwrap_or(false) {
                why.push(format!("{}요일", ["월", "화", "수", "목", "금", "토", "일"][wd as usize]));
            }
            if crate::pyfmt::truthy(r.get("event_days")) {
                let hl = highlight()?;
                let d = data.to_path_buf();
                let ev = tokio::task::spawn_blocking(move || -> Option<Vec<String>> {
                    let c = open_db(&d)?;
                    Some(crate::lock::event_names_on_pub(&crate::lock::Sqlite(&c), day, &hl))
                }).await.ok()??;
                if !ev.is_empty() {
                    why.push(format!("지표: {}{}", ev.iter().take(2).cloned().collect::<Vec<_>>().join(", "), if ev.len() > 2 { " 외" } else { "" }));
                }
            }
            if !why.is_empty() {
                ofire(&nc, st, "asia_counter", aid, "", &format!("{acc} · 아시아장 {symbol} {side} 진입 ({})", why.join(" · ")), None, None, None).await?;
            }
        }
    }
    // first_entry - 거래일 첫 진입
    if let Some(r) = rule(st, "first_entry") {
        let start = crate::withdraw::day_start(now as f64 / 1e6) * US;
        let d = data.to_path_buf();
        let n: i64 = tokio::task::spawn_blocking(move || -> Option<i64> {
            let c = open_db(&d)?;
            c.query_row("SELECT count(*) FROM trades WHERE account_id = ? AND open_time >= ? AND open_time <= ?", rusqlite::params![aid, sql_dt(start), sql_dt(now)], |r| r.get(0)).ok()
        }).await.ok()??;
        if n <= 1 {
            let mut text = r.get("text").filter(|v| crate::pyfmt::truthy(Some(v))).map(crate::settings::py_str).unwrap_or_default().trim().to_string();
            if text.is_empty() {
                let k = int_plain(&r, "count", 2)?;
                text = pick_items(st, k).iter().map(|x| format!("□ {x}")).collect::<Vec<_>>().join("\n");
            }
            if !text.is_empty() {
                let (y, m, dd, ..) = kparts(start);
                ofire(&nc, st, "first_entry", aid, &format!("{y:04}-{m:02}-{dd:02}"), &format!("{acc} · 오늘 첫 진입 ({symbol} {side})"), Some(&text), None, None).await?;
            }
        }
    }
    Some(())
}

#[allow(clippy::too_many_arguments)]
async fn loss_aversion(nc: &crate::notify::Ctx<'_>, st: &Value, r: &Value, aid: i64, acc: &str, symbol: &str, side: &str, t: &Grp, past_v: &[f64], n_mine: usize, gap: i64, now: i64) -> Option<()> {
    let (d, t1) = (nc.data.to_path_buf(), t.t1);
    let d0 = crate::withdraw::day_start(now as f64 / 1e6) * US;
    let crows = tokio::task::spawn_blocking(move || -> Option<Vec<(i64, Option<String>, Option<String>, f64, f64)>> {
        let c = open_db(&d)?;
        let mut q = c.prepare("SELECT close_time, symbol, position, volume, profit, commission FROM trades WHERE account_id = ? AND close_time IS NOT NULL AND close_time <= ? AND close_time > ? ORDER BY close_time").ok()?;
        let it = q.query_map(rusqlite::params![aid, sql_dt(t1), sql_dt(now - 3 * 86400 * US)], |r| Ok((r.get::<_, Option<String>>(0)?, r.get(1)?, r.get(2)?, r.get::<_, Option<f64>>(3)?, r.get::<_, Option<f64>>(4)?, r.get::<_, Option<f64>>(5)?))).ok()?;
        let mut out = vec![];
        for x in it {
            let (ct, s, p, v, pr, cm) = x.ok()?;
            out.push((db_us_of(ct)?, s, p, v.unwrap_or(0.0), pr.unwrap_or(0.0) + cm.unwrap_or(0.0)));
        }
        Some(out)
    }).await.ok()??;
    let closes = close_groups(&crows, gap);
    let day_pnl = crate::live::fsum(crows.iter().filter(|c| c.0 >= d0).map(|c| c.4));
    let usual = if n_mine >= 5 {
        let lb = match r.get("lookback") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::pyfmt::int(v)?.ok()?, _ => 20 };
        Some(median(&tail(past_v, lb))?)
    } else { None };
    let mut held = vec![];
    let t0 = t.t0 as f64 / 1e6 - 5.0;
    if let Ok(Some(ps)) = tokio::time::timeout(std::time::Duration::from_secs(5), wget(nc.http, aid, "/positions-all", 5)).await {
        let wall = now_s();
        let off = boff_s(wall as i64) as f64;
        for p in ps.as_array().cloned().unwrap_or_default() {
            let ps_ = if p.get("type").and_then(|x| x.as_f64()) == Some(0.0) { "BUY" } else { "SELL" };
            let Some(sym) = p.get("symbol").map(crate::settings::py_str) else { break };
            let opened = match p.get("time") {
                Some(x) if crate::pyfmt::truthy(Some(x)) => {
                    let ts = pf(Some(x)) - off;
                    if (0.0..=90.0 * 86400.0).contains(&(wall - ts)) { ts.min(wall) } else { wall }
                }
                _ => wall,
            };
            if sym == symbol && ps_ == side && opened >= t0 {
                continue;
            }
            held.push(Held { symbol: sym, side: ps_, volume: pf(p.get("volume")), price_open: pf(p.get("price_open")), net: pf(p.get("profit")) + pf(p.get("swap")) });
        }
    }
    let sig = la_signals(r, t, &closes, day_pnl, &held, usual);
    let score: i64 = sig.iter().map(|s| s.0).sum();
    if score < int_plain(r, "min_score", 2)? {
        return Some(());
    }
    let body = sig.iter().map(|s| format!("✓ {}", s.1)).collect::<Vec<_>>().join("\n");
    let (d, sy, sd, ta) = (nc.data.to_path_buf(), symbol.to_string(), side.to_string(), t.t0);
    let ids: Vec<i64> = tokio::task::spawn_blocking(move || -> Option<Vec<i64>> {
        let c = open_db(&d)?;
        let mut q = c.prepare("SELECT id FROM trades WHERE account_id = ? AND symbol = ? AND position = ? AND open_time >= ? AND open_time <= ?").ok()?;
        let v = q.query_map(rusqlite::params![aid, sy, sd, sql_dt(ta), sql_dt(now)], |r| r.get(0)).ok()?.filter_map(|x| x.ok()).collect();
        Some(v)
    }).await.ok()??;
    let tok = crate::rr::ids_token(&ids).filter(|s| !s.is_empty());
    let btn = tok.as_ref().map(|k| json!([[{"text": "예 (잃기 싫어서)", "callback_data": format!("la:{k}:y")}, {"text": "아니오 (계획대로)", "callback_data": format!("la:{k}:n")}]]));
    let ctx = format!("{acc} · {symbol} {side} {}lot 진입 - 손실회피 신호 {score}점\n{body}{}", g(t.v), if tok.is_some() { "\n\n지금 진입, 잃기 싫어서 들어간 건가요?" } else { "" });
    let ok = ofire(nc, st, "loss_aversion", aid, &format!("{symbol}|{}", t.pos.clone().unwrap_or_else(|| "None".into())), &ctx, None, Some("🧠 손실회피 체크"), btn).await?;
    if ok && !ids.is_empty() {
        let d = nc.data.to_path_buf();
        tokio::task::spawn_blocking(move || -> Option<()> {
            let c = open_db(&d)?;
            let q = format!("UPDATE trades SET loss_aversion = 'ask' WHERE id IN ({}) AND loss_aversion IS NULL", vec!["?"; ids.len()].join(", "));
            c.execute(&q, rusqlite::params_from_iter(ids.iter())).ok()?;
            Some(())
        }).await.ok()?;
    }
    Some(())
}
