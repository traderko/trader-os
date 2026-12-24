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
