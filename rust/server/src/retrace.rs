//! ↩️ 1시간봉 되돌림 알림 - services/retrace.py 의 check_once 를 Rust 가 (5단계 - 처음 스스로 도는 일)
//!
//! 20초마다: 잠금을 켠 첫 계좌의 MT5 워커에게 1시간봉 · 2분봉을 받아 → 방금 끝난 1시간봉을 몇 % 되돌렸나 계산
//!   → 알림 레벨(기본 50 · 100)을 처음 넘으면 Python 서버의 /internal/notify 로 보냄 (중요도 · 알림방 · 텔레그램은 Python 이)
//! 계산 · 글은 Python 과 한 글자까지 같게 (compute · text_of)
//! Rust 가 이 일을 하는 동안 Python 은 계산만 하고 안 보냄 (services/rust_server.py handles("retrace") - 두 번 안 가게)
//! 설정: data/settings.json "retrace" (Python 과 같은 기본값) · 과거 통계: data/retrace_stats.json (Python 이 하루 한 번 만듦)

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

pub const LEVELS: [f64; 6] = [25.0, 33.3, 50.0, 66.7, 75.0, 100.0];
const AVG_N: usize = 20;
pub static RUNNING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug)]
pub struct Bar {
    pub t: i64,
    pub o: Option<f64>,
    pub h: f64,
    pub l: f64,
    pub c: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct Cfg {
    pub enabled: bool,
    pub groups: Vec<String>,
    pub alert_levels: Vec<f64>,
    pub big_only: bool,
    pub min_ratio: f64,
}

/// 33 → 33.3, 66 · 67 → 66.7 처럼 가까운 레벨로 (Python _lv)
fn lv_of(v: &Value) -> Option<f64> {
    let x = v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))?;
    let best = LEVELS.iter().cloned().min_by(|a, b| (a - x).abs().partial_cmp(&(b - x).abs()).unwrap())?;
    if (best - x).abs() <= 1.5 { Some(best) } else { None }
}

pub fn settings(data: &Path) -> Value {
    std::fs::read(data.join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null)
}

/// Python retrace.cfg() 와 같은 규칙
pub fn cfg(st: &Value) -> Cfg {
    let raw = st.get("retrace").cloned().unwrap_or(Value::Null);
    let mut c = Cfg { enabled: true, groups: vec!["nasdaq".into(), "gold".into()], alert_levels: vec![50.0, 100.0], big_only: true, min_ratio: 1.0 };
    if let Some(b) = raw.get("enabled") { c.enabled = truthy(b); }
    if let Some(b) = raw.get("big_only") { c.big_only = truthy(b); }
    if let Some(Value::Array(g)) = raw.get("groups") {
        if !g.is_empty() {
            c.groups = g.iter().take(6).map(|x| x.as_str().map(|s| s.to_string()).unwrap_or_else(|| x.to_string())).collect();
        }
    }
    if let Some(Value::Array(a)) = raw.get("alert_levels") {
        let mut v: Vec<f64> = a.iter().filter_map(lv_of).collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v.dedup();
        c.alert_levels = v;
    }
    if let Some(m) = raw.get("min_ratio").and_then(|x| x.as_f64().or_else(|| x.as_str().and_then(|s| s.parse().ok()))) {
        c.min_ratio = m.clamp(0.1, 5.0);
    }
    c
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Null => false,
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// 종목 묶음 이름 (services/symbols.py - settings.json "symbols" 가 있으면 그걸)
pub fn label(st: &Value, group: &str) -> String {
    let defaults = json!([
        {"key": "gold", "label": "골드", "icon": "🧈"}, {"key": "nasdaq", "label": "나스닥", "icon": "🗽"},
        {"key": "oil", "label": "오일", "icon": "🛢️"}, {"key": "btc", "label": "비트", "icon": "₿"}]);
    let custom = st.get("symbols").filter(|v| v.as_array().map(|a| !a.is_empty() && a.iter().all(|g| g.get("key").map(truthy).unwrap_or(false) && g.get("names").map(truthy).unwrap_or(false))).unwrap_or(false));
    let list = custom.unwrap_or(&defaults);
    match list.as_array().and_then(|a| a.iter().find(|g| g.get("key").and_then(|k| k.as_str()) == Some(group))) {
        Some(g) => format!("{} {}", g.get("icon").and_then(|x| x.as_str()).unwrap_or(""), g.get("label").and_then(|x| x.as_str()).unwrap_or(group)).trim().to_string(),
        None => group.to_string(),
    }
}

#[derive(Clone, Debug)]
pub struct Level {
    pub pct: f64,
    pub price: f64,
    pub hit: bool,
}

#[derive(Clone, Debug)]
pub struct R {
    pub avg: f64,
    pub bar: Bar,
    pub down: bool,
    pub range: f64,
    pub ratio: f64,
    pub big: bool,
    pub price: f64,
    pub now_pct: f64,
    pub max_pct: f64,
    pub close_pct: f64,
    pub beyond: bool,
    pub levels: Vec<Level>,
}

fn round5(x: f64) -> f64 {
    // Python round(x, 5) 과 같게 - 10 진수 문자열로 반올림 (짝수 반올림)
    format!("{x:.5}").parse().unwrap_or(x)
}

/// Python retrace.compute 와 같은 계산
pub fn compute(cs: &[Bar], now_ts: f64, price: Option<f64>, min_ratio: f64) -> Option<R> {
    let ok = |x: &Option<f64>| matches!(x, Some(v) if *v != 0.0);
    let closed: Vec<&Bar> = cs.iter().filter(|x| (x.t + 3600) as f64 <= now_ts && ok(&x.o) && ok(&x.c)).collect();
    let b = (*closed.last()?).clone();
    let (h, l, o, c) = (b.h, b.l, b.o.unwrap(), b.c.unwrap());
    let r = h - l;
    if r <= 0.0 {
        return None;
    }
    let down = c < o || (c == o && c - l < h - c);
    let after: Vec<&Bar> = cs.iter().filter(|x| x.t >= b.t + 3600).collect();
    let price = price.unwrap_or_else(|| match after.last() {
        Some(x) if ok(&x.c) => x.c.unwrap(),
        _ => c,
    });
    let hi = after.iter().map(|x| x.h).fold(price, f64::max);
    let lo = after.iter().map(|x| x.l).fold(price, f64::min);
    let pct = |p: f64| if down { (p - l) / r * 100.0 } else { (h - p) / r * 100.0 };
    let now_pct = pct(price);
    let max_pct = if down { pct(hi) } else { pct(lo) };
    let beyond = if down { lo < l } else { hi > h };
    let n = closed.len();
    let prev: Vec<f64> = closed[n.saturating_sub(AVG_N + 1)..n - 1].iter().map(|x| x.h - x.l).collect();
    let avg = if prev.is_empty() { r } else { crate::et::mean_exact(&prev) };
    let levels = LEVELS.iter().map(|&lv| Level { pct: lv, price: round5(if down { l + r * lv / 100.0 } else { h - r * lv / 100.0 }), hit: max_pct >= lv }).collect();
    Some(R { avg, bar: b, down, range: r, ratio: if avg != 0.0 { r / avg } else { 1.0 }, big: r >= avg * min_ratio, price, now_pct, max_pct, close_pct: pct(c), beyond, levels })
}

/// 천 단위 쉼표 (Python f"{v:,.{d}f}")
pub(crate) fn comma(v: f64, d: usize) -> String {
    let s = format!("{:.*}", d, v.abs());
    let (int, frac) = match s.find('.') { Some(i) => (&s[..i], &s[i..]), None => (&s[..], "") };
    let mut out = String::new();
    for (i, ch) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    format!("{}{out}{frac}", if v < 0.0 && s.trim_start_matches(['0', '.']).len() > 0 { "-" } else { "" })
}

/// Python _f
pub fn f(v: f64) -> String {
    if v.abs() >= 1000.0 { comma(v, 1) } else { comma(v, 2) }
}

/// Python _lvtxt (f"{lv:g}%")
pub fn lvtxt(lv: f64) -> String {
    let s = format!("{lv}");
    format!("{}%", s.strip_suffix(".0").unwrap_or(&s))
}

/// Python str(float) - 통계 파일 키 ("50.0", "33.3")
fn pykey(lv: f64) -> String {
    let s = format!("{lv}");
    if s.contains('.') { s } else { format!("{s}.0") }
}

fn hm(ts: i64) -> String {
    let k = (ts + 9 * 3600).rem_euclid(86_400);
    format!("{:02}:{:02}", k / 3600, k % 3600 / 60)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Python text_of - stats = 그 묶음 통계 (big/all 중 맞는 것) {"50.0": 비율}
pub fn text_of(r: &R, label: &str, stats: &Value, head: &str) -> String {
    let b = &r.bar;
    let arrow = if r.down { format!("{} → {}", f(b.h), f(b.l)) } else { format!("{} → {}", f(b.l), f(b.h)) };
    let mut lines = vec![
        if head.is_empty() { format!("↩️ <b>{}</b> 1시간봉 되돌림", esc(label)) } else { head.to_string() },
        format!("{} 봉 {} {} (범위 {} · 평소의 {:.1}배)", hm(b.t), if r.down { "하락" } else { "상승" }, arrow, f(r.range), r.ratio),
        format!("지금 {} · 되돌림 <b>{:.0}%</b> (최대 {:.0}%)", f(r.price), r.now_pct, r.max_pct) + if r.beyond { " · 되돌리기 전에 봉 끝을 더 넘어감" } else { "" },
    ];
    let hit: Vec<&Level> = r.levels.iter().filter(|x| x.hit).collect();
    if !hit.is_empty() {
        lines.push(format!("닿은 레벨: {}", hit.iter().map(|x| lvtxt(x.pct)).collect::<Vec<_>>().join(" · ")));
    }
    if let Some(nxt) = r.levels.iter().find(|x| !x.hit) {
        let p = stats.get(pykey(nxt.pct)).and_then(|v| v.as_f64());
        let mut line = format!("다음 {} = {}", lvtxt(nxt.pct), f(nxt.price));
        if let Some(p) = p {
            line += &format!(" · 과거 {}봉이 1시간 안에 여기까지 온 비율 {:.0}%", if r.big { "큰 " } else { "" }, p);
        }
        lines.push(line);
    }
    lines.join("\n")
}

/// 알림 머리 (Python check_once)
pub fn head(label: &str, top: f64) -> String {
    format!("↩️ <b>{}</b> 1시간봉 ", esc(label)) + &if top >= 100.0 { "<b>다 되돌림 (100%)</b>".to_string() } else { format!("되돌림 <b>{}</b> 도달", lvtxt(top)) }
}

// ── 돌리기 ──

pub struct Job {
    pub data: PathBuf,
    pub http: reqwest::Client,
    pub py: String,                        // Python 서버 주소 (알림 보내기)
    sent: HashMap<String, HashSet<i64>>,   // "묶음|기준 봉 시각" → 이미 알린 (또는 넘어 있던) 레벨 ×10
    started: bool,
    stats_at: f64,
    stats: Value,
}

fn iso(ts: i64) -> String {
    crate::utc_iso(ts).replace('Z', "+00:00")
}

fn now_ts() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

impl Job {
    pub fn new(data: PathBuf, http: reqwest::Client, py: String) -> Self {
        Job { data, http, py, sent: HashMap::new(), started: false, stats_at: 0.0, stats: Value::Null }
    }

    async fn account_id(&self) -> Option<i64> {
        let path = self.data.join("traderos.db");
        tokio::task::spawn_blocking(move || {
            let c = rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
            c.query_row("SELECT id FROM accounts WHERE lock_enabled = 1 ORDER BY id LIMIT 1", [], |r| r.get::<_, i64>(0)).ok()
        })
        .await
        .ok()
        .flatten()
    }

    async fn rates(&self, aid: i64, group: &str, tf: &str, from: i64, to: i64) -> Result<Vec<Bar>, String> {
        let url = format!("http://127.0.0.1:{}/rates", crate::WORKER_PORT_BASE + aid);
        let res = self.http.get(&url).query(&[("symbol", group), ("timeframe", tf), ("from_ts", &iso(from)), ("to_ts", &iso(to))])
            .timeout(Duration::from_secs(30)).send().await.map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("워커 {}", res.status()));
        }
        let rows: Value = res.json().await.map_err(|e| e.to_string())?;
        let nz = |v: Option<&Value>| v.and_then(|x| x.as_f64()).filter(|x| *x != 0.0);
        let mut out: Vec<Bar> = rows.as_array().map(|a| a.iter().map(|r| Bar {
            t: r.get("time").and_then(|x| x.as_f64()).unwrap_or(0.0) as i64,
            h: r.get("high").and_then(|x| x.as_f64()).unwrap_or(0.0),
            l: r.get("low").and_then(|x| x.as_f64()).unwrap_or(0.0),
            c: nz(r.get("close")),
            o: nz(r.get("open")),
        }).collect()).unwrap_or_default();
        out.sort_by_key(|b| b.t);
        Ok(out)
    }

    fn stats_for(&mut self, group: &str, big: bool) -> Value {
        let now = now_ts();
        if now - self.stats_at >= 300.0 {
            self.stats_at = now;
            self.stats = std::fs::read(self.data.join("retrace_stats.json")).ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .and_then(|d| d.get("groups").cloned()).unwrap_or(Value::Null);
        }
        self.stats.get(group).and_then(|g| g.get(if big { "big" } else { "all" })).cloned().unwrap_or(Value::Null)
    }

    async fn notify(&self, text: &str) {
        let nc = crate::notify::Ctx { data: &self.data, http: &self.http, py: &self.py };
        if crate::notify::simple_html(&nc, "retrace", text).await {      // 🔔 Rust 가 바로 (못 하면 예전처럼 Python)
            return;
        }
        if crate::nopy() {
            eprintln!("[rs retrace] 알림 보내기 실패 (텔레그램)");
            return;
        }
        let r = self.http.post(format!("{}/internal/notify", self.py)).json(&json!({"kind": "retrace", "text": text}))
            .timeout(Duration::from_secs(20)).send().await;
        match r {
            Ok(x) if x.status().is_success() => {}
            Ok(x) => eprintln!("[rs retrace] 알림 보내기 실패: {}", x.status()),
            Err(e) => eprintln!("[rs retrace] 알림 보내기 실패: {e}"),
        }
    }

    /// Python check_once 와 같은 일
    pub async fn check_once(&mut self) {
        let st = settings(&self.data);
        let c = cfg(&st);
        if !c.enabled || c.alert_levels.is_empty() {
            return;
        }
        let Some(aid) = self.account_id().await else { return };
        let now = now_ts();
        let nowi = now as i64;
        for g in &c.groups {
            let cs = match self.rates(aid, g, "H1", nowi - 40 * 3600, nowi).await {
                Ok(v) => v,
                Err(e) => { eprintln!("[rs retrace] {g} 실패: MT5 봉을 받지 못했습니다: {e}"); continue; }
            };
            let price = match self.rates(aid, g, "M2", nowi - 30 * 60, nowi).await {
                Ok(v) => v.last().filter(|b| now - (b.t as f64) <= 30.0 * 60.0).and_then(|b| b.c),
                Err(_) => None,
            };
            let Some(r) = compute(&cs, now, price, c.min_ratio) else { continue };
            let key = format!("{g}|{}", r.bar.t);
            let started = self.started;
            let done = self.sent.entry(key).or_insert_with(|| {
                // 새 기준 봉: 그 봉 종가가 이미 넘은 레벨 · (켠 직후 첫 확인이면) 이미 닿아 있던 레벨은 알리지 않고 기억만
                c.alert_levels.iter().filter(|&&lv| r.close_pct >= lv || (!started && r.max_pct >= lv)).map(|lv| (lv * 10.0).round() as i64).collect()
            });
            let new: Vec<f64> = c.alert_levels.iter().cloned().filter(|lv| r.max_pct >= *lv && !done.contains(&((lv * 10.0).round() as i64))).collect();
            for lv in &new {
                done.insert((lv * 10.0).round() as i64);
            }
            if new.is_empty() || (c.big_only && !r.big) {
                continue;
            }
            let top = new.iter().cloned().fold(f64::MIN, f64::max);
            let lab = label(&st, g);
            let stats = self.stats_for(g, r.big);
            let text = text_of(&r, &lab, &stats, &head(&lab, top)) + "\n<i>/되돌림</i>";
            self.notify(&text).await;
            println!("[rs retrace] {g} {} 봉 {} 알림", hm(r.bar.t), lvtxt(top));
        }
        self.started = true;
        let old = now as i64 - 6 * 3600;
        self.sent.retain(|k, _| k.split('|').nth(1).and_then(|t| t.parse::<i64>().ok()).map(|t| t >= old).unwrap_or(false));
    }
}

/// 60초 기다렸다가 20초마다 (Python loop 와 같은 간격) - 통계 만들기는 Python 이 계속 함
pub async fn run(job: Job) {
    let job = Arc::new(tokio::sync::Mutex::new(job));
    tokio::time::sleep(Duration::from_secs(60)).await;
    loop {
        {
            let mut j = job.lock().await;
            j.check_once().await;
        }
        // 첫 확인을 마친 뒤에야 "내가 맡음" - 그 전(켜진 직후 1분)에는 Python 이 계속 보냄 (그 사이 알림이 안 빠지게)
        RUNNING.store(true, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(20)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt() {
        assert_eq!(f(27848.38), "27,848.4");
        assert_eq!(f(3650.0), "3,650.0");
        assert_eq!(f(999.994), "999.99");
        assert_eq!(f(12.5), "12.50");
        assert_eq!(lvtxt(50.0), "50%");
        assert_eq!(lvtxt(33.3), "33.3%");
        assert_eq!(pykey(50.0), "50.0");
        assert_eq!(pykey(66.7), "66.7");
        assert_eq!(hm(0), "09:00");
    }

    #[test]
    fn levels() {
        assert_eq!(lv_of(&json!(33)), Some(33.3));
        assert_eq!(lv_of(&json!(67)), Some(66.7));
        assert_eq!(lv_of(&json!("100")), Some(100.0));
        assert_eq!(lv_of(&json!(40)), None);
    }
}

// ── 💬 텔레그램 /되돌림 (보기만) - services/retrace.py cmd 의 인자 없는 경우와 같은 글 ──
const HELP: &str = "<i>/되돌림 - 지금 상태 (방금 끝난 1시간봉을 얼마나 되돌렸나)\n/되돌림 켜기 · 끄기 - 알림\n/되돌림 알림 50 100 - 알릴 레벨 (25 33 50 66 75 100)\n/되돌림 큰봉만 · 모든봉 - 평소보다 큰 봉만 알릴지</i>";

/// 보낼 글 · 하나라도 애매하면(계좌 없음 · 봉을 못 받음 · 마감 봉 없음) None → Python 이 (오류 글까지 같게)
pub async fn view(data: PathBuf, http: reqwest::Client) -> Option<String> {
    let mut job = Job::new(data, http, String::new());
    let st = settings(&job.data);
    let c = cfg(&st);
    let aid = job.account_id().await?;
    let now = now_ts();
    let nowi = now as i64;
    let mut parts = Vec::new();
    for g in &c.groups {
        let cs = job.rates(aid, g, "H1", nowi - 40 * 3600, nowi).await.ok()?;
        // Python zones._price: 2분봉 마지막 종가 (30분 넘게 오래됐으면 없음) - 실패하면 없음
        let price = match job.rates(aid, g, "M2", nowi - 30 * 60, nowi).await {
            Ok(v) => v.last().filter(|b| now - (b.t as f64) <= 30.0 * 60.0).and_then(|b| b.c),
            Err(_) => None,
        };
        let r = compute(&cs, now, price, c.min_ratio)?;
        let lab = label(&st, g);
        let stats = job.stats_for(g, r.big);
        parts.push(text_of(&r, &lab, &stats, ""));
    }
    let lv: Vec<String> = c.alert_levels.iter().map(|x| lvtxt(*x)).collect();
    let status = format!(
        "⏰ 알림 <b>{}</b> · 레벨 {} · {} · {}",
        if c.enabled { "켜짐" } else { "꺼짐" },
        if lv.is_empty() { "없음".to_string() } else { lv.join(" · ") },
        if c.big_only { "큰 봉만" } else { "모든 봉" },
        c.groups.join(", ")
    );
    Some(format!("{}\n\n{}\n{}", parts.join("\n\n"), status, HELP))
}

/// 웹 GET /live/retrace?group= (api/live_router.retrace_get · retrace.measure) - Err((상태, 글)) · 409 = Python 이
pub async fn web(data: PathBuf, http: reqwest::Client, group: &str, now: f64) -> Result<Value, (u16, String)> {
    let mut job = Job::new(data, http, String::new());
    let st = settings(&job.data);
    let c = cfg(&st);
    let Some(aid) = job.account_id().await else { return Err((404, "잠금을 켠 계좌가 없습니다".into())) };
    let nowi = now as i64;
    let cs = job.rates(aid, group, "H1", nowi - 40 * 3600, nowi).await.map_err(|_| (409, String::new()))?;
    let price = match job.rates(aid, group, "M2", nowi - 30 * 60, nowi).await {
        Ok(v) => v.last().filter(|b| now - (b.t as f64) <= 30.0 * 60.0).and_then(|b| b.c),
        Err(_) => None,
    };
    let ok = |x: &Option<f64>| matches!(x, Some(v) if *v != 0.0);
    if !cs.iter().any(|x| (x.t + 3600) as f64 <= now && ok(&x.o) && ok(&x.c)) {
        return Err((404, "마감한 1시간봉이 없어요".into()));
    }
    let Some(r) = compute(&cs, now, price, c.min_ratio) else { return Err((404, "기준 봉 범위가 0이에요".into())) };
    let stats = match job.stats_for(group, r.big) {
        v if truthy(&v) => v,
        _ => json!({}),
    };
    let b = &r.bar;
    Ok(json!({"bar": {"t": b.t, "o": b.o, "h": b.h, "l": b.l, "c": b.c}, "dir": if r.down { "down" } else { "up" }, "range": r.range, "avg": r.avg,
              "ratio": r.ratio, "big": r.big, "price": r.price, "now_pct": r.now_pct, "max_pct": r.max_pct, "close_pct": r.close_pct, "beyond": r.beyond,
              "levels": r.levels.iter().map(|l| json!({"pct": l.pct, "price": l.price, "hit": l.hit})).collect::<Vec<_>>(), "end_t": b.t + 3600,
              "group": group, "label": label(&st, group), "stats": stats}))
}
