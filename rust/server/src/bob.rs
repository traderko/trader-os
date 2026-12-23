//! 📈 돌파캔들(BOB) (services/breakout.py 와 같음) - 20초마다 보는 종목 × 켠 시간봉의 BOB 방향을 갱신 · 알림 · 실시간 현황 줄
//!   BOB = 봉 마감 종가가 BB(20,2) 종가 · BB(4,4) 시가 두 밴드를 모두 넘은 봉 · 반대 BOB 가 나올 때까지 그 방향 유지
//!   상태 data/bob_state.json (Rust 가 맡으면 Rust 만 씀) · 알림은 Python /internal/push (중요도 · 알림방 그대로)
//!   텔레그램 /돌파 · /bob 보기 · 종목 바꾸기 · bo: 버튼도 Rust (src/tgset.rs · src/tgbtn.rs)

use crate::live::fsum;
use crate::pyfmt::{g, truthy};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const LOOP_SEC: u64 = 20;
const LOOKBACK: usize = 40;
pub const TFS: [(&str, &str, i64, &str); 5] = [("2m", "M2", 2, "2분"), ("5m", "M5", 5, "5분"), ("10m", "M10", 10, "10분"), ("1h", "H1", 60, "1시간"), ("2h", "H2", 120, "2시간")];
const DEFAULT_ON: [bool; 5] = [false, false, true, true, true];
const UP: &str = "▲";
const DN: &str = "▼";

pub struct Cfg {
    pub enabled: bool,
    pub tfs: Vec<(String, bool)>,
    pub groups: Vec<String>,
    pub alert_all: bool,
}

pub fn cfg(st: &Value) -> Cfg {
    let raw = match st.get("breakout") { Some(Value::Object(o)) => Value::Object(o.clone()), _ => json!({}) };
    let mut tfs: Vec<(String, bool)> = TFS.iter().zip(DEFAULT_ON).map(|(t, d)| (t.0.to_string(), d)).collect();
    if let Some(Value::Object(o)) = raw.get("tfs") {
        for (k, v) in o {
            if let Some(x) = tfs.iter_mut().find(|x| x.0 == *k) {
                x.1 = truthy(Some(v));
            }
        }
    }
    let src: Vec<Value> = match raw.get("groups") { Some(Value::Array(a)) if !a.is_empty() => a.clone(), _ => vec![json!("gold"), json!("nasdaq")] };
    let groups = src.iter().filter_map(|x| x.as_str()).filter(|k| crate::syms::is_group(st, k)).map(String::from).collect();
    let b = |k: &str, d: bool| raw.get(k).map(|v| truthy(Some(v))).unwrap_or(d);
    Cfg { enabled: b("enabled", true), tfs, groups, alert_all: b("alert_all", false) }
}

fn tf_on(c: &Cfg, tf: &str) -> bool {
    c.tfs.iter().any(|x| x.0 == tf && x.1)
}

pub fn tf_kr(tf: &str) -> &'static str {
    TFS.iter().find(|x| x.0 == tf).map(|x| x.3).unwrap_or("")
}

#[derive(Clone)]
struct Bar {
    t: i64,
    o: f64,
    c: f64,
}

fn bb(vals: &[f64], n: usize, k: f64) -> Option<[f64; 3]> {
    if vals.len() < n {
        return None;
    }
    let w = &vals[vals.len() - n..];
    let m = fsum(w.iter().copied()) / n as f64;
    let sd = (fsum(w.iter().map(|x| crate::pyfmt::pypow(x - m, 2.0))) / n as f64).sqrt();
    Some([m - k * sd, m, m + k * sd])
}

fn bob_at(bars: &[Bar]) -> Option<Value> {
    if bars.len() < 20 {
        return None;
    }
    let b20 = bb(&bars.iter().map(|b| b.c).collect::<Vec<_>>(), 20, 2.0)?;
    let b4 = bb(&bars.iter().map(|b| b.o).collect::<Vec<_>>(), 4, 4.0)?;
    let px = bars.last()?.c;
    let d = if px > b20[2] && px > b4[2] { "up" } else if px < b20[0] && px < b4[0] { "down" } else { return None };
    Some(json!({"dir": d, "t": bars.last()?.t, "price": px, "bb20": b20.to_vec(), "bb4": b4.to_vec()}))
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn last_bob(bars: &[Bar], minutes: i64, since: i64) -> (Option<Value>, i64) {
    let now = now_s();
    let closed: Vec<Bar> = bars.iter().filter(|b| (b.t + minutes * 60) as f64 <= now).cloned().collect();
    if closed.is_empty() {
        return (None, 0);
    }
    let last_t = closed.last().unwrap().t;
    let n = closed.len() as i64;
    let stop = 18.max(n - LOOKBACK as i64 - 1);
    let mut i = n - 1;
    while i > stop {
        if closed[i as usize].t <= since {
            break;
        }
        if let Some(h) = bob_at(&closed[..=i as usize]) {
            return (Some(h), last_t);
        }
        i -= 1;
    }
    (None, last_t)
}

fn iso_utc(t: f64) -> String {
    let s = t.floor() as i64;
    let us = ((t - t.floor()) * 1e6).round() as i64;
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    let base = format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", r / 3600, r % 3600 / 60, r % 60);
    if us > 0 && us < 1_000_000 { format!("{base}.{us:06}+00:00") } else { format!("{base}+00:00") }
}

async fn bars(http: &reqwest::Client, aid: i64, key: &str, code: &str, minutes: i64) -> Option<Vec<Bar>> {
    let end = now_s() + (minutes * 60) as f64;
    let start = end - (minutes * 90 * 60) as f64;
    let url = format!("http://127.0.0.1:{}/rates", crate::WORKER_PORT_BASE + aid);
    let r = tokio::time::timeout(std::time::Duration::from_secs(10),
        http.get(url).query(&[("symbol", key), ("timeframe", code), ("from_ts", &iso_utc(start)), ("to_ts", &iso_utc(end))]).send()).await.ok()?.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let rows: Vec<Value> = r.json().await.ok()?;
    let f = |v: &Value| match v { Value::Number(n) => n.as_f64(), Value::String(s) => s.parse().ok(), _ => None };
    let mut out = vec![];
    for x in rows {
        out.push(Bar { t: f(&x["time"])?.trunc() as i64, o: f(&x["open"])?, c: f(&x["close"])? });
        f(&x["high"])?;
        f(&x["low"])?;
    }
    let k = LOOKBACK + 22;
    Some(if out.len() > k { out.split_off(out.len() - k) } else { out })
}

fn side(p: &Value) -> usize {
    let t = match &p["type"] { Value::String(s) => s.to_lowercase(), Value::Null => "none".into(), v => v.to_string().to_lowercase() };
    if t == "0" || t == "buy" || t.starts_with('b') { 0 } else { 1 }
}

fn held_txt(ps: &[Value]) -> String {
    let n = |p: &Value, k: &str| match p.get(k) { Some(Value::Number(x)) => x.as_f64().unwrap_or(0.0), _ => 0.0 };
    let lots = fsum(ps.iter().map(|p| n(p, "volume")));
    let pnl = fsum(ps.iter().map(|p| n(p, "profit") + n(p, "swap")));
    format!("{}개 {}랏 ({})", ps.len(), g(lots), crate::live::fc(pnl, 2, true))
}

fn when(t: i64) -> String {
    let k = t + 9 * 3600;
    let (_, m, d) = crate::lock::civil_from_days(k.div_euclid(86400));
    let today = (now_s() as i64 + 9 * 3600).div_euclid(86400);
    let r = k.rem_euclid(86400);
    if k.div_euclid(86400) == today { format!("{:02}:{:02}", r / 3600, r % 3600 / 60) } else { format!("{m:02}/{d:02} {:02}:{:02}", r / 3600, r % 3600 / 60) }
}

#[derive(Clone)]
pub struct Market {
    key: String,
    label: String,
    aid: i64,
    held: [Vec<Value>; 2],
    accs: Vec<String>,
    tfs: Vec<(String, Value)>,    // 켠 시간봉 → 상태 (없으면 Null)
}

struct View {
    at: f64,
    markets: Vec<Market>,
}

static VIEW: Mutex<Option<View>> = Mutex::new(None);

fn state_path(data: &Path) -> PathBuf {
    data.join("bob_state.json")
}

fn load(data: &Path) -> Map<String, Value> {
    // 늘 파일에서 (Rust 가 멈춘 동안 Python 이 썼을 수도) - 작은 파일
    std::fs::read(state_path(data)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

fn save(data: &Path, st: &Map<String, Value>) {
    let tmp = data.join("bob_state.json.rs.tmp");
    if std::fs::write(&tmp, serde_json::to_vec(st).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, state_path(data));
    }
}

fn settings(data: &Path) -> Value {
    std::fs::read(data.join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null)
}

fn accounts(data: &Path) -> Vec<(i64, String)> {
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
    let Ok(mut q) = c.prepare("SELECT id, account_number FROM accounts WHERE lock_enabled = 1 ORDER BY id") else { return vec![] };
    q.query_map([], |r| {
        let n: rusqlite::types::Value = r.get(1)?;
        Ok((r.get::<_, i64>(0)?, match n { rusqlite::types::Value::Integer(i) => i.to_string(), rusqlite::types::Value::Text(t) => t, _ => String::new() }))
    }).map(|r| r.filter_map(|x| x.ok()).collect()).unwrap_or_default()
}

/// 보는 종목 × 켠 시간봉 갱신 → (markets, 새 BOB [(market 번호, tf, 상태, 방금 마감, 바뀜)])
async fn scan(data: &Path, http: &reqwest::Client) -> (Vec<Market>, Vec<(usize, String, Value, bool)>) {
    let st = settings(data);
    let c = cfg(&st);
    let mut state = load(data);
    let mut markets: Vec<Market> = vec![];
    let mut aid0 = None;
    for (aid, num) in accounts(data) {
        let url = format!("http://127.0.0.1:{}/positions-all", crate::WORKER_PORT_BASE + aid);
        let pos = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let r = http.get(&url).send().await.ok()?;
            if !r.status().is_success() {
                return None;
            }
            r.json::<Value>().await.ok()
        }).await.ok().flatten();
        let Some(pos) = pos else { continue };
        aid0 = aid0.or(Some(aid));
        for p in pos.as_array().cloned().unwrap_or_default() {
            let sym = p["symbol"].as_str().unwrap_or("").to_string();
            crate::syms::remember(&st, &sym);
            let key = crate::syms::group_of(&st, &sym).unwrap_or(sym.clone());
            let i = match markets.iter().position(|m| m.key == key) {
                Some(i) => i,
                None => {
                    markets.push(Market { key: key.clone(), label: if sym.is_empty() { key.clone() } else { sym.clone() }, aid, held: [vec![], vec![]], accs: vec![], tfs: vec![] });
                    markets.len() - 1
                }
            };
            let s = side(&p);
            markets[i].held[s].push(p);
            if !markets[i].accs.contains(&num) {
                markets[i].accs.push(num.clone());
            }
        }
    }
    let Some(aid0) = aid0 else { return (vec![], vec![]) };
    for gk in &c.groups {
        if !markets.iter().any(|m| &m.key == gk) {
            markets.push(Market { key: gk.clone(), label: crate::syms::display_name(&st, gk), aid: aid0, held: [vec![], vec![]], accs: vec![], tfs: vec![] });
        }
    }
    let mut new = vec![];
    for (mi, m) in markets.iter_mut().enumerate() {
        for (tf, code, mins, _) in TFS {
            if !tf_on(&c, tf) {
                continue;
            }
            let k = format!("{}|{tf}", m.key);
            let prev = state.get(&k).cloned();
            let Some(bs) = bars(http, m.aid, &m.key, code, mins).await else {
                m.tfs.push((tf.to_string(), prev.unwrap_or(Value::Null)));
                continue;
            };
            let pt = prev.as_ref().and_then(|p| p["t"].as_i64()).unwrap_or(0);
            let (h, last_t) = last_bob(&bs, mins, pt);
            if let Some(h) = h {
                if prev.is_none() || h["t"].as_i64().unwrap_or(0) > pt {
                    state.insert(k.clone(), h.clone());
                    let fresh = h["t"].as_i64() == Some(last_t);
                    new.push((mi, tf.to_string(), h, fresh));
                }
            }
            m.tfs.push((tf.to_string(), state.get(&k).cloned().unwrap_or(Value::Null)));
        }
    }
    save(data, &state);
    (markets, new)
}

/// 포지션 든 종목 먼저 · 그다음 이름순 (Python sorted)
fn sorted(mut v: Vec<Market>) -> Vec<Market> {
    v.sort_by(|a, b| {
        let ha = a.held[0].is_empty() && a.held[1].is_empty();
        let hb = b.held[0].is_empty() && b.held[1].is_empty();
        (ha, &a.key).cmp(&(hb, &b.key))
    });
    v
}

fn market_line(m: &Market) -> Vec<String> {
    let mut parts = vec![];
    let mut warn: Vec<(String, bool)> = vec![];
    for (tf, _, _, kr) in TFS {
        let Some((_, s)) = m.tfs.iter().find(|x| x.0 == tf) else { continue };
        if s.is_null() {
            parts.push(format!("{kr} -"));
            continue;
        }
        let up = s["dir"] == "up";
        parts.push(format!("{kr} {}{}", if up { UP } else { DN }, when(s["t"].as_i64().unwrap_or(0))));
        if !m.held[if up { 1 } else { 0 }].is_empty() {
            warn.push((tf.to_string(), up));
        }
    }
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;");
    let mut out = vec![format!("{}  {}", esc(&m.label), parts.join(" · "))];
    for up in [true, false] {
        let tfs: Vec<&str> = warn.iter().filter(|(_, u)| *u == up).map(|(t, _)| tf_kr(t)).collect();
        if !tfs.is_empty() {
            let ps = &m.held[if up { 1 } else { 0 }];
            out.push(format!("      ⚠️ <b>{} BOB({}) 반대 {} {}</b>", if up { "상승" } else { "하락" }, tfs.join(" · "), if up { "매도" } else { "매수" }, held_txt(ps)));
        }
    }
    out
}

/// 실시간 현황 줄 (2분 넘게 못 갱신했으면 빈 것)
pub fn live_lines() -> Vec<String> {
    let g = VIEW.lock().unwrap();
    let Some(v) = g.as_ref() else { return vec![] };
    if now_s() - v.at > 120.0 {
        return vec![];
    }
    v.markets.iter().filter(|m| !m.tfs.is_empty()).flat_map(market_line).collect()
}

fn fmt2(v: f64) -> String {
    crate::live::fc(v, 2, false)
}

pub async fn check_once(data: &Path, http: &reqwest::Client, py: &str) {
    let st = settings(data);
    let c = cfg(&st);
    if !c.enabled || !c.tfs.iter().any(|x| x.1) {
        *VIEW.lock().unwrap() = Some(View { at: now_s(), markets: vec![] });
        return;
    }
    // scan 은 정렬 전 번호로 new 를 주므로, 정렬 전 목록을 따로 잡아 둠
    let (markets, new) = scan(data, http).await;
    *VIEW.lock().unwrap() = Some(View { at: now_s(), markets: sorted(markets.clone()) });
    let mut groups: Vec<((String, String), Vec<(Market, String, Value)>)> = vec![];
    for (mi, tf, h, fresh) in new {
        if !fresh {
            continue;
        }
        let m = &markets[mi];
        let d = h["dir"].as_str().unwrap_or("").to_string();
        let against = !m.held[if d == "up" { 1 } else { 0 }].is_empty();
        if against || c.alert_all {
            let key = (m.key.clone(), d);
            match groups.iter_mut().find(|x| x.0 == key) {
                Some(x) => x.1.push((m.clone(), tf, h)),
                None => groups.push((key, vec![(m.clone(), tf, h)])),
            }
        }
    }
    for ((_, d), mut rs) in groups {
        let m = rs[0].0.clone();
        let up = d == "up";
        let against = &m.held[if up { 1 } else { 0 }];
        rs.sort_by_key(|x| TFS.iter().position(|t| t.0 == x.1).unwrap_or(9));
        let tfs = rs.iter().map(|x| tf_kr(&x.1)).collect::<Vec<_>>().join(" · ");
        let title = if !against.is_empty() {
            format!("⚠️ {} {} 돌파캔들(BOB) ({tfs}) · 반대 {} 보유", m.label, if up { "상승" } else { "하락" }, if up { "매도" } else { "매수" })
        } else {
            format!("{} {} {} 돌파캔들(BOB) ({tfs})", if up { UP } else { DN }, m.label, if up { "상승" } else { "하락" })
        };
        let i = if up { 2 } else { 0 };
        let mut lines = vec![];
        if !against.is_empty() {
            let mut accs = m.accs.clone();
            accs.sort();
            lines.push(format!("{} · {} {}", accs.join(", "), if up { "매도" } else { "매수" }, held_txt(against)));
        }
        for (_, tf, h) in &rs {
            let f = |k: &str| h[k][i].as_f64().unwrap_or(0.0);
            lines.push(format!("{}: {} 봉 마감 종가 {} {} BB20/2 {} · BB4/4(시가) {}", tf_kr(tf), when(h["t"].as_i64().unwrap_or(0)),
                               fmt2(h["price"].as_f64().unwrap_or(0.0)), if up { ">" } else { "<" }, fmt2(f("bb20")), fmt2(f("bb4"))));
        }
        let nc = crate::notify::Ctx { data, http, py };
        if !crate::notify::push(&nc, &title, &lines.join("\n"), &json!({"type": "breakout"}), None).await {
            let _ = http.post(format!("{py}/internal/push")).json(&json!({"title": title, "body": lines.join("\n"), "type": "breakout"})).send().await;
        }
    }
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_bob.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_BOB_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(30))).await;   // 시험용으로만 바꿈
    loop {
        check_once(&data, &http, &py).await;
        tokio::time::sleep(std::time::Duration::from_secs(LOOP_SEC)).await;
    }
}

// ── 텔레그램 /돌파 · /bob ──
pub fn markup(c: &Cfg) -> Value {
    json!({"inline_keyboard": [
        TFS.iter().map(|(tf, _, _, kr)| json!({"text": format!("{}{kr}", if tf_on(c, tf) { "✅ " } else { "▫️ " }), "callback_data": format!("bo:tf:{tf}")})).collect::<Vec<_>>(),
        [{"text": format!("{}반대 포지션일 때만 알림", if !c.alert_all { "• " } else { "" }), "callback_data": "bo:all:0"},
         {"text": format!("{}모든 BOB 알림", if c.alert_all { "• " } else { "" }), "callback_data": "bo:all:1"}],
        [{"text": if c.enabled { "🔕 끄기" } else { "🔔 켜기" }, "callback_data": format!("bo:on:{}", if c.enabled { "0" } else { "1" })},
         {"text": "🔄 지금 보기", "callback_data": "bo:r"}],
    ]})
}

pub async fn status_text(data: &Path, http: &reqwest::Client) -> Option<String> {
    let st = settings(data);
    let c = cfg(&st);
    let on_tfs: Vec<&str> = TFS.iter().filter(|t| tf_on(&c, t.0)).map(|t| t.3).collect();
    let mut l = vec![
        format!("📈 <b>돌파캔들(BOB)</b> · {}", if c.enabled { "켜짐" } else { "꺼짐" }),
        "BOB = 봉 마감 종가가 BB(20,2) 종가 + BB(4,4) 시가 두 밴드를 모두 넘은 봉. 반대 방향 BOB 가 나올 때까지 그 방향 유지".to_string(),
        format!("시간봉: {} · 알림: {} · 보는 종목: 포지션 든 종목 + {}", if on_tfs.is_empty() { "없음".to_string() } else { on_tfs.join(" · ") },
                if c.alert_all { "모든 BOB" } else { "반대 포지션 보유 때만" }, c.groups.iter().map(|g| crate::syms::display_name(&st, g)).collect::<Vec<_>>().join(" · ")),
        String::new(),
    ];
    let (markets, _) = tokio::time::timeout(std::time::Duration::from_secs(60), scan(data, http)).await.ok()?;
    let markets = sorted(markets);
    *VIEW.lock().unwrap() = Some(View { at: now_s(), markets: markets.clone() });
    for m in &markets {
        l.extend(market_line(m));
        let (b, s) = (&m.held[0], &m.held[1]);
        if !b.is_empty() || !s.is_empty() {
            let xs: Vec<String> = [if b.is_empty() { String::new() } else { format!("매수 {}", held_txt(b)) }, if s.is_empty() { String::new() } else { format!("매도 {}", held_txt(s)) }]
                .into_iter().filter(|x| !x.is_empty()).collect();
            l.push(format!("      {}", xs.join(" · ")));
        }
    }
    if markets.is_empty() && l.len() == 4 {
        l.push("MT5 가 연결된 계좌가 없습니다.".into());
    }
    l.push(format!("\n<i>{UP} 상승 · {DN} 하락 · 옆 시각은 그 BOB 봉 · 종목 바꾸기: /bob 종목 gold nasdaq</i>"));
    let t = l.join("\n");
    if t.chars().count() > 4000 {
        return None;
    }
    Some(t)
}

pub fn view_cfg(data: &Path) -> Cfg {
    cfg(&settings(data))
}
