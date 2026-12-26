//! 📏 원웨이 장 알림 (services/oneway.py 의 알림 루프와 같음) - 1분마다 종목마다 지금 장의 한 방향 다리를 재서 단계 넘으면 알림
//!   KTR · 장 시작은 src/sess.rs · 평소 KTR (지난 20거래일 같은 장 시작 봉 평균)도 뒤에서 구함
//!   알림 · 차트 그림은 Python 에게 (/internal/push - 그림은 oneway.chart_png 그대로) · 상태 data/oneway.json 은 Rust 만 씀
//!   실시간 현황 '원웨이 진행 중' 줄도 여기서 · /원웨이 명령 (지난 날짜 등) 은 아직 Python

use crate::backup::py_float;
use crate::live::{fc, fsum};
use crate::pyfmt::{g, truthy};
use crate::sess::{self, Candle};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const TFS: [&str; 5] = ["2m", "5m", "10m", "1h", "2h"];
const AVG_DAYS: usize = 20;

fn tf_kr(tf: &str) -> &'static str {
    match tf { "2m" => "2분", "5m" => "5분", "10m" => "10분", "1h" => "1시간", "2h" => "2시간", _ => "" }
}

fn tf_idx(tf: &str) -> usize {
    TFS.iter().position(|x| *x == tf).unwrap_or(0)
}

#[derive(Clone)]
pub struct TfCfg {
    on: bool,
    levels: Vec<f64>,
    main: f64,
    retrace: f64,
}

pub struct Cfg {
    enabled: bool,
    chart: bool,
    groups: Vec<String>,
    tfs: Vec<(String, TfCfg)>,
}

fn base(tf: &str) -> TfCfg {
    if tf == "1h" || tf == "2h" {
        TfCfg { on: true, levels: vec![3.0, 4.0], main: 3.0, retrace: 1.0 }
    } else {
        TfCfg { on: tf != "2m", levels: vec![3.0, 5.0, 7.0], main: 5.0, retrace: 2.0 }
    }
}

fn pf(v: &Value) -> Option<f64> {
    match crate::pyfmt::float(v)? { Ok(x) => Some(x), Err(()) => None }
}

/// oneway._tf_cfg - 고칠 수 없는 값이 섞이면 기본
fn tf_cfg(tf: &str, raw: Option<&Value>) -> TfCfg {
    let b = base(tf);
    let Some(Value::Object(r)) = raw else { return b };
    let lv_src = r.get("levels").cloned().unwrap_or(json!(b.levels));
    let parse = || -> Option<TfCfg> {
        let arr = lv_src.as_array()?;
        let mut lv: Vec<f64> = vec![];
        for x in arr {
            let f = pf(x)?;
            if f > 0.0 && !lv.contains(&f) {
                lv.push(f);
            }
        }
        lv.sort_by(|a, b| a.partial_cmp(b).unwrap());
        lv.truncate(5);
        if lv.is_empty() {
            lv = b.levels.clone();
        }
        let retrace = match r.get("retrace") { Some(v) => pf(v)?, None => b.retrace }.max(0.3);
        let main = match r.get("main") { Some(v) => pf(v)?, None => b.main };
        let on = match r.get("on") { Some(v) => truthy(Some(v)), None => b.on };
        Some(TfCfg { on, levels: lv, main, retrace })
    };
    parse().unwrap_or(b)
}

pub fn cfg(st: &Value) -> Cfg {
    let raw = match st.get("oneway") { Some(Value::Object(o)) => Value::Object(o.clone()), _ => json!({}) };
    let b = |k: &str, d: bool| raw.get(k).map(|v| truthy(Some(v))).unwrap_or(d);
    let src: Vec<Value> = match raw.get("groups") { Some(Value::Array(a)) if !a.is_empty() => a.clone(), _ => vec![json!("gold"), json!("nasdaq")] };
    let mut groups: Vec<String> = src.iter().filter_map(|x| x.as_str()).filter(|k| crate::syms::is_group(st, k)).map(String::from).collect();
    if groups.is_empty() {
        groups = vec!["gold".into(), "nasdaq".into()];
    }
    let tfs = TFS.iter().map(|tf| (tf.to_string(), tf_cfg(tf, raw.get("tfs").and_then(|t| t.get(*tf))))).collect();
    Cfg { enabled: b("enabled", true), chart: b("chart", true), groups, tfs }
}

fn tcfg<'a>(c: &'a Cfg, tf: &str) -> &'a TfCfg {
    &c.tfs.iter().find(|x| x.0 == tf).unwrap().1
}

#[derive(Clone)]
struct Leg {
    start: f64,
    end: f64,
    pull: f64,
    t0: i64,
    t1: i64,
}

impl Leg {
    fn len(&self) -> f64 {
        (self.end - self.start).abs()
    }
}

/// oneway._legs_py
fn legs(cs: &[Candle], th: f64) -> Vec<(&'static str, Leg)> {
    let (mut up, mut dn): (Option<Leg>, Option<Leg>) = (None, None);
    for c in cs {
        let (h, l, t) = (c.h, c.l, c.t);
        if up.is_none() {
            up = Some(Leg { start: l, end: l, pull: 0.0, t0: t, t1: t });
            dn = Some(Leg { start: h, end: h, pull: 0.0, t0: t, t1: t });
        }
        let u = up.as_mut().unwrap();
        if l < u.start {
            *u = Leg { start: l, end: l, pull: 0.0, t0: t, t1: t };
        } else {
            if h > u.end {
                u.end = h;
                u.t1 = t;
                u.pull = 0.0;
            }
            u.pull = u.pull.max(u.end - l);
            if u.pull > th {
                *u = Leg { start: l, end: l, pull: 0.0, t0: t, t1: t };
            }
        }
        let d = dn.as_mut().unwrap();
        if h > d.start {
            *d = Leg { start: h, end: h, pull: 0.0, t0: t, t1: t };
        } else {
            if l < d.end {
                d.end = l;
                d.t1 = t;
                d.pull = 0.0;
            }
            d.pull = d.pull.max(h - d.end);
            if d.pull > th {
                *d = Leg { start: h, end: h, pull: 0.0, t0: t, t1: t };
            }
        }
    }
    let mut out = vec![];
    if let Some(u) = up {
        out.push(("up", u));
    }
    if let Some(d) = dn {
        out.push(("down", d));
    }
    out
}

struct TfM {
    ktr: f64,
    avg: Option<f64>,
    legs: Vec<(&'static str, Leg)>,
}

struct M {
    group: String,
    aid: i64,
    session: &'static str,
    opened: i64,
    tfs: Vec<(String, TfM)>,
    last_t: i64,
    lo: f64,
    hi: f64,
}

static KTR_CACHE: Mutex<Option<HashMap<(String, String, i64, String), f64>>> = Mutex::new(None);
static AVG_CACHE: Mutex<Option<HashMap<(String, String, i64, String), f64>>> = Mutex::new(None);
static AVG_BUSY: Mutex<Option<HashSet<(String, String, i64)>>> = Mutex::new(None);

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// 시험용 - 기억한 KTR 지우기
pub fn reset_ktr_cache() {
    *KTR_CACHE.lock().unwrap() = None;
    *AVG_CACHE.lock().unwrap() = None;
    *AVG_BUSY.lock().unwrap() = None;
}

/// 시험용 지금 시각 (0 = 진짜 시각) - /rs/debug/btn 의 now
pub static TEST_NOW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn btn_now() -> f64 {
    let v = f64::from_bits(TEST_NOW.load(Ordering::SeqCst));
    if v > 0.0 { v } else { now_s() }
}

pub(crate) async fn ktrs(http: &reqwest::Client, aid: i64, group: &str, sid: &str, opened: i64, now: f64) -> Vec<(String, f64)> {
    ktrs_x(http, aid, group, sid, opened, now, false).await.unwrap_or_default()
}

/// strict = 봉을 못 받으면 Err (Python _ktrs 는 그때 예외)
pub(crate) async fn ktrs_x(http: &reqwest::Client, aid: i64, group: &str, sid: &str, opened: i64, now: f64, strict: bool) -> Result<Vec<(String, f64)>, ()> {
    let mut out = vec![];
    for tf in TFS {
        let key = (group.to_string(), sid.to_string(), opened, tf.to_string());
        if let Some(k) = KTR_CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(&key) {
            out.push((tf.to_string(), *k));
            continue;
        }
        if now < (opened + sess::tf_min(tf) * 60) as f64 {
            continue;
        }
        let (s, e) = sess::window(opened, tf, now);
        let cs = match sess::candles(http, aid, group, tf, s, e).await {
            Ok(v) => v,
            Err(_) if strict => return Err(()),
            Err(_) => continue,
        };
        let Some(k) = sess::ktr_from(&cs, sid, opened, tf) else { continue };
        if k > 0.0 {
            KTR_CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, k);
            out.push((tf.to_string(), k));
        }
    }
    let old = now as i64 - 2 * 86400;
    KTR_CACHE.lock().unwrap().get_or_insert_with(HashMap::new).retain(|k, _| k.2 >= old);
    Ok(out)
}

fn past_opens(sid: &str, opened: i64, n: usize) -> Vec<i64> {
    let mut out = vec![];
    let mut t = opened - 60;
    for _ in 0..n * 2 {
        if out.len() >= n {
            break;
        }
        let Some(o) = sess::session_open(sid, t as f64) else { break };
        out.push(o);
        t = o - 60;
    }
    out
}

async fn avg_compute(http: reqwest::Client, aid: i64, group: String, sid: String, opened: i64) {
    let opens = past_opens(&sid, opened, AVG_DAYS);
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
    for tf in TFS {
        let span = (sess::tf_min(tf) * 60) as f64;
        let mut hs = vec![];
        for o in &opens {
            let (http, group, sid, sem, o) = (http.clone(), group.clone(), sid.clone(), sem.clone(), *o);
            hs.push(tokio::spawn(async move {
                let _p = sem.acquire().await.ok()?;
                let cs = sess::candles(&http, aid, &group, tf, o as f64 - span * 3.0, o as f64 + span * 2.0).await.ok()?;
                sess::ktr_from(&cs, &sid, o, tf)
            }));
        }
        let mut vals = vec![];
        for h in hs {
            if let Ok(Some(v)) = h.await {
                if v > 0.0 {
                    vals.push(v);
                }
            }
        }
        if vals.len() >= 5 {
            let a = fsum(vals.iter().copied()) / vals.len() as f64;
            AVG_CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert((group.clone(), sid.clone(), opened, tf.to_string()), a);
        }
    }
    AVG_BUSY.lock().unwrap().get_or_insert_with(HashSet::new).remove(&(group.clone(), sid.clone(), opened));
    let old = opened - 2 * 86400;
    AVG_CACHE.lock().unwrap().get_or_insert_with(HashMap::new).retain(|k, _| k.2 >= old);
}

fn avg_for(http: &reqwest::Client, aid: i64, group: &str, sid: &str, opened: i64) -> HashMap<String, f64> {
    let out: HashMap<String, f64> = {
        let g = AVG_CACHE.lock().unwrap();
        TFS.iter().filter_map(|tf| g.as_ref().and_then(|m| m.get(&(group.to_string(), sid.to_string(), opened, tf.to_string()))).map(|v| (tf.to_string(), *v))).collect()
    };
    let key0 = (group.to_string(), sid.to_string(), opened);
    if out.is_empty() && AVG_BUSY.lock().unwrap().get_or_insert_with(HashSet::new).insert(key0) {
        tokio::spawn(avg_compute(http.clone(), aid, group.to_string(), sid.to_string(), opened));
    }
    out
}

/// Err = 못 잼 (다음 계좌로) · Ok(None) = 잴 것 없음
async fn measure(http: &reqwest::Client, aid: i64, group: &str, now: f64, c: &Cfg) -> Result<Option<M>, String> {
    let sid = sess::current_session(now).ok_or("장")?;
    let opened = sess::session_open(sid, now).ok_or("장")?;
    let ks = ktrs(http, aid, group, sid, opened, now).await;
    if ks.is_empty() {
        return Ok(None);
    }
    let cs = sess::candles(http, aid, group, "2m", opened as f64, now + 120.0).await?;
    let cs: Vec<Candle> = cs.into_iter().filter(|x| x.t >= opened).collect();
    if cs.is_empty() {
        return Ok(None);
    }
    let avg = avg_for(http, aid, group, sid, opened);
    let tfs = ks.into_iter().map(|(tf, k)| {
        let r = tcfg(c, &tf).retrace;
        let l = legs(&cs, r * k);
        let a = avg.get(&tf).copied();
        (tf, TfM { ktr: k, avg: a, legs: l })
    }).collect();
    let lo = cs.iter().map(|x| x.l).fold(f64::INFINITY, f64::min);
    let hi = cs.iter().map(|x| x.h).fold(f64::NEG_INFINITY, f64::max);
    Ok(Some(M { group: group.into(), aid, session: sess::session_name(sid), opened, tfs, last_t: cs.last().unwrap().t, lo, hi }))
}

fn p2(v: f64) -> String {
    fc(v, 2, false)
}

fn start_word(r: f64) -> &'static str {
    if r > 1.3 { "큰 시작" } else if r < 0.7 { "작은 시작" } else { "보통" }
}

fn avg_note(k_today: f64, k_avg: f64, main: f64) -> &'static str {
    if k_today >= main && main > k_avg {
        "오늘 KTR 이 작게 잡혀 크게 나왔을 수 있음 (평소 기준으로는 원웨이 아래)"
    } else if k_avg >= main && main > k_today {
        "오늘 KTR 이 크게 잡힘 (지표 봉 등) - 평소 기준으로는 원웨이"
    } else {
        ""
    }
}

fn grade(x: f64, t: &TfCfg) -> &'static str {
    let mx = t.levels.iter().cloned().fold(f64::MIN, f64::max);
    if x >= t.main && !t.levels.is_empty() && x >= mx && mx > t.main { "강한 원웨이" } else if x >= t.main { "원웨이" } else { "조짐" }
}

fn label(st: &Value, group: &str) -> String {
    let dflt = [("gold", "🧈", "골드"), ("nasdaq", "🗽", "나스닥"), ("oil", "🛢️", "오일"), ("btc", "₿", "비트")];
    let custom = match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|g| g.is_object() && truthy(g.get("key")) && truthy(g.get("names"))) => Some(a.clone()),
        _ => None,
    };
    let (icon, lb) = match custom {
        Some(a) => match a.iter().find(|g| g["key"].as_str() == Some(group)) {
            Some(g) => (g.get("icon").and_then(|x| x.as_str()).unwrap_or("").to_string(), g.get("label").and_then(|x| x.as_str()).map(String::from).unwrap_or(group.to_string())),
            None => (String::new(), group.to_string()),
        },
        None => match dflt.iter().find(|x| x.0 == group) {
            Some((_, i, l)) => (i.to_string(), l.to_string()),
            None => (String::new(), group.to_string()),
        },
    };
    format!("{icon} {lb}").trim().to_string()
}

fn side(p: &Value) -> usize {
    let t = match &p["type"] { Value::String(s) => s.to_lowercase(), Value::Null => "none".into(), v => v.to_string().to_lowercase() };
    if t == "0" || t == "buy" || t.starts_with('b') { 0 } else { 1 }
}

fn accounts(data: &Path) -> Vec<i64> {
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
    let Ok(mut q) = c.prepare("SELECT id FROM accounts WHERE lock_enabled = 1 ORDER BY id") else { return vec![] };
    q.query_map([], |r| r.get::<_, i64>(0)).map(|r| r.filter_map(|x| x.ok()).collect()).unwrap_or_default()
}

fn num(p: &Value, k: &str) -> f64 {
    match p.get(k) { Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0), _ => 0.0 }
}

async fn counter_positions(data: &Path, http: &reqwest::Client, st: &Value, group: &str, d: &str) -> String {
    let want = if d == "up" { 1 } else { 0 };
    let (mut n, mut lots, mut pnl) = (0usize, vec![], vec![]);
    for aid in accounts(data) {
        let url = format!("http://127.0.0.1:{}/positions-all", crate::WORKER_PORT_BASE + aid);
        let rows = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let r = http.get(&url).send().await.ok()?;
            if !r.status().is_success() {
                return None;
            }
            r.json::<Value>().await.ok()
        }).await.ok().flatten();
        for p in rows.and_then(|v| v.as_array().cloned()).unwrap_or_default() {
            crate::syms::remember(st, p["symbol"].as_str().unwrap_or(""));     // Python worker_get 처럼 브로커 종목 이름 기억
            let gk = crate::syms::group_of(st, p["symbol"].as_str().unwrap_or(""));
            if gk.as_deref() == Some(group) && side(&p) == want {
                n += 1;
                lots.push(num(&p, "volume"));
                pnl.push(num(&p, "profit") + num(&p, "swap"));
            }
        }
    }
    if n == 0 {
        return String::new();
    }
    // Python 은 += 로 더함 (sum 아님)
    let l = lots.iter().fold(0.0, |a, b| a + b);
    let pl = pnl.iter().fold(0.0, |a, b| a + b);
    format!("⚠️ 역방향 {} {n}개 {}랏 보유 중 ({})", if want == 1 { "매도" } else { "매수" }, g(l), fc(pl, 2, true))
}

/// 실시간 현황 '원웨이 진행 중' 재료 - group → (at, session, dirs{up/down: [(tf, k, main, leg, stop, ktr, avg)]})
#[derive(Clone)]
struct Hit {
    tf: String,
    k: f64,
    main: f64,
    leg: Leg,
    stop: f64,
    ktr: f64,
    avg: Option<f64>,
}

struct Act {
    at: f64,
    session: &'static str,
    up: Vec<Hit>,
    down: Vec<Hit>,
}

static ACTIVE: Mutex<Option<Vec<(String, Act)>>> = Mutex::new(None);

fn act_set(group: &str, a: Option<Act>) {
    let mut g = ACTIVE.lock().unwrap();
    let v = g.get_or_insert_with(Vec::new);
    match a {
        Some(a) => match v.iter_mut().find(|x| x.0 == group) {
            Some(x) => x.1 = a,
            None => v.push((group.to_string(), a)),
        },
        None => v.retain(|x| x.0 != group),
    }
}

fn kst_hm(t: i64) -> String {
    let r = (t + 9 * 3600).rem_euclid(86400);
    format!("{:02}:{:02}", r / 3600, r % 3600 / 60)
}

/// oneway.live_lines
pub fn live_lines(st: &Value, positions: &[Value]) -> Vec<String> {
    let guard = ACTIVE.lock().unwrap();
    let Some(v) = guard.as_ref() else { return vec![] };
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;");
    let mut out = vec![];
    for (group, a) in v {
        if now_s() - a.at > 300.0 {
            continue;
        }
        for (d, hs) in [("up", &a.up), ("down", &a.down)] {
            if hs.is_empty() {
                continue;
            }
            let grade = if hs.iter().any(|h| h.main <= h.k) { "원웨이" } else { "조짐" };
            let (arrow, word) = if d == "up" { ("▲", "상승") } else { ("▼", "하락") };
            let name = crate::syms::display_name(st, group);
            let mut line = format!("{arrow} {} <b>{word} {grade}</b> · {} KTR · {}", esc(&name),
                                   hs.iter().map(|h| format!("{} {:.1}", tf_kr(&h.tf), h.k)).collect::<Vec<_>>().join(" · "), a.session);
            let mut big = &hs[0];
            for h in hs.iter() {
                if tf_idx(&h.tf) > tf_idx(&big.tf) {
                    big = h;
                }
            }
            let leg = &big.leg;
            line += &format!("\n   {} ({}) → {} · {} {} 멈춤", p2(leg.start), kst_hm(leg.t0), p2(leg.end), p2(big.stop), if d == "up" { "아래면" } else { "위면" });
            if let Some(avg) = big.avg.filter(|x| *x != 0.0) {
                let ks: Vec<String> = hs.iter().filter_map(|h| h.avg.filter(|x| *x != 0.0).map(|a| format!("{} {:.1}", tf_kr(&h.tf), h.leg.len() / a))).collect();
                let r = big.ktr / avg;
                line += &format!("\n   평소 기준 {} KTR · 시작 {:.1}배 ({})", ks.join(" · "), r, start_word(r));
                let note = avg_note(big.k, leg.len() / avg, big.main);
                if !note.is_empty() {
                    line += &format!("\n   <i>{note}</i>");
                }
            }
            if !positions.is_empty() {
                let want = if d == "up" { 1 } else { 0 };
                let ps: Vec<&Value> = positions.iter().filter(|p| crate::syms::group_of(st, p["symbol"].as_str().unwrap_or("")).as_deref() == Some(group.as_str()) && side(p) == want).collect();
                if !ps.is_empty() {
                    let pnl = fsum(ps.iter().map(|p| num(p, "profit") + num(p, "swap")));
                    line += &format!("\n      ⚠️ <b>역방향 {} {}개 {}랏</b> ({})", if want == 1 { "매도" } else { "매수" }, ps.len(), g(fsum(ps.iter().map(|p| num(p, "volume")))), fc(pnl, 2, true));
                }
            }
            out.push(line);
        }
    }
    out
}

fn state_path(data: &Path) -> PathBuf {
    data.join("oneway.json")
}

fn load(data: &Path) -> Map<String, Value> {
    std::fs::read(state_path(data)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

fn save(data: &Path, st: &mut Map<String, Value>) {
    let cut = now_s() - 3.0 * 86400.0;
    st.retain(|_, v| v.get("at").and_then(|x| x.as_f64()).unwrap_or(0.0) >= cut);
    let tmp = data.join("oneway.json.rs.tmp");
    if std::fs::write(&tmp, serde_json::to_vec(st).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, state_path(data));
    }
}

fn settings(data: &Path) -> Value {
    std::fs::read(data.join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null)
}

fn all_line(m: &M, d: &str) -> String {
    let parts: Vec<String> = TFS.iter().filter_map(|tf| {
        let x = &m.tfs.iter().find(|y| y.0 == *tf)?.1;
        let l = &x.legs.iter().find(|y| y.0 == d)?.1;
        Some(format!("{} {:.1}", tf_kr(tf), l.len() / x.ktr))
    }).collect();
    parts.join(" · ") + " KTR"
}

fn kst_iso(t: i64) -> String {
    crate::lock::kst_iso(t * 1_000_000)
}

/// 차트 그림 재료 (Python oneway.chart_png 가 그림)
async fn chart_args(http: &reqwest::Client, st: &Value, m: &M, tf: &str, d: &str, leg: &Leg, ktr: f64, retrace: f64, grade: &str, now: f64) -> Option<Value> {
    let ctf = match tf { "2m" => "2m", "5m" => "5m", _ => "10m" };
    let sec = (sess::tf_min(ctf) * 60) as f64;
    let t0 = (leg.t0.min(m.opened)) as f64 - 20.0 * sec;
    let cs = tokio::time::timeout(std::time::Duration::from_secs(20), sess::candles(http, m.aid, &m.group, ctf, t0, now + 120.0)).await.ok()?.ok()?;
    Some(json!({"kind": "oneway", "label": label(st, &m.group), "tf": ctf, "cs": cs.iter().map(|c| c.json()).collect::<Vec<_>>(), "d": d,
                "leg": {"start": leg.start, "end": leg.end, "t0": leg.t0, "t1": leg.t1}, "ktr": ktr, "retrace": retrace, "grade": grade}))
}

async fn notify(data: &Path, http: &reqwest::Client, py: &str, title: &str, body: &str, chart: Option<Value>) {
    // 🖼 그림도 Rust 가 (src/chart.rs) → 🔔 바로 보냄 · 글꼴이 없거나 못 그리면 예전처럼 Python 에게
    let png = match &chart { Some(c) if !data.join("rust_chart.off").exists() => { let c2 = c.clone(); tokio::task::spawn_blocking(move || crate::chart::oneway_png(&c2)).await.ok().flatten() } _ => None };
    if chart.is_none() || png.is_some() {
        let nc = crate::notify::Ctx { data, http, py };
        if crate::notify::push_photo(&nc, title, body, &json!({"type": "oneway"}), None, png.as_deref()).await {
            return;
        }
    }
    let mut b = json!({"title": title, "body": body, "type": "oneway"});
    if let Some(c) = chart {
        b["chart"] = c;
    }
    let _ = crate::notify::push_json(&http, &py, &b, 60).await;
}

pub async fn check_once(data: &Path, http: &reqwest::Client, py: &str) {
    let st = settings(data);
    let c = cfg(&st);
    if !c.enabled {
        *ACTIVE.lock().unwrap() = Some(vec![]);
        return;
    }
    let now = now_s();
    let ids = accounts(data);
    let mut state = load(data);
    let mut changed = false;
    for group in &c.groups {
        let mut m = None;
        for aid in &ids {
            match tokio::time::timeout(std::time::Duration::from_secs(30), measure(http, *aid, group, now, &c)).await {
                Ok(Ok(x)) => {
                    m = x;
                    break;
                }
                _ => continue,
            }
        }
        let Some(m) = m.filter(|m| now - (m.last_t as f64) <= 30.0 * 60.0) else {
            act_set(group, None);
            continue;
        };
        let (mut up, mut down) = (vec![], vec![]);
        for (tf, x) in &m.tfs {
            let t = tcfg(&c, tf);
            if !t.on {
                continue;
            }
            for (d, leg) in &x.legs {
                let k = leg.len() / x.ktr;
                let mn = t.levels.iter().cloned().fold(f64::MAX, f64::min);
                if !t.levels.is_empty() && k >= mn {
                    let stop = if *d == "up" { leg.end - t.retrace * x.ktr } else { leg.end + t.retrace * x.ktr };
                    let h = Hit { tf: tf.clone(), k, main: t.main, leg: leg.clone(), stop, ktr: x.ktr, avg: x.avg };
                    if *d == "up" { up.push(h) } else { down.push(h) }
                }
            }
        }
        if !up.is_empty() || !down.is_empty() {
            act_set(group, Some(Act { at: now_s(), session: m.session, up, down }));
        } else {
            act_set(group, None);
        }
        let skey = format!("{group}|{}", kst_iso(m.opened));
        if !state.contains_key(&skey) {
            state.insert(skey.clone(), json!({"at": now_s(), "legs": {}}));
        }
        let mut hits: Vec<(&str, Vec<(String, f64, TfCfg, Leg, f64)>)> = vec![("up", vec![]), ("down", vec![])];
        let mut live_keys: HashSet<String> = HashSet::new();
        {
            let rec = state.get_mut(&skey).unwrap();
            if !rec.get("legs").map(|l| l.is_object()).unwrap_or(false) {
                rec["legs"] = json!({});
            }
            let rl = rec["legs"].as_object_mut().unwrap();
            for (tf, x) in &m.tfs {
                let t = tcfg(&c, tf);
                for (d, leg) in &x.legs {
                    let lkey = format!("{tf}|{d}|{}|{}", leg.t0, py_float(leg.start));
                    live_keys.insert(lkey.clone());
                    let k = leg.len() / x.ktr;
                    let has = rl.contains_key(&lkey);
                    if has {
                        let info = rl.get_mut(&lkey).unwrap().as_object_mut().unwrap();
                        let mx = info.get("max").and_then(|v| v.as_f64()).unwrap_or(0.0).max(k);
                        info.insert("max".into(), json!(mx));
                        for (kk, vv) in [("start", json!(leg.start)), ("end", json!(leg.end)), ("t0", json!(leg.t0)), ("t1", json!(leg.t1)), ("ktr", json!(x.ktr))] {
                            info.insert(kk.into(), vv);
                        }
                    }
                    if !t.on {
                        continue;
                    }
                    let sent = if has { rl[&lkey].get("lv").and_then(|v| v.as_f64()).unwrap_or(0.0) } else { 0.0 };
                    let hit: Vec<f64> = t.levels.iter().cloned().filter(|lv| k >= *lv && *lv > sent).collect();
                    if !hit.is_empty() {
                        let mut info = if has { rl[&lkey].as_object().cloned().unwrap() } else { Map::new() };
                        for (kk, vv) in [("lv", json!(hit.iter().cloned().fold(f64::MIN, f64::max))), ("max", json!(k)), ("d", json!(d)), ("tf", json!(tf)), ("main", json!(t.main)),
                                         ("start", json!(leg.start)), ("end", json!(leg.end)), ("t0", json!(leg.t0)), ("t1", json!(leg.t1)), ("ktr", json!(x.ktr))] {
                            info.insert(kk.into(), vv);
                        }
                        rl.insert(lkey.clone(), Value::Object(info));
                        hits.iter_mut().find(|h| h.0 == *d).unwrap().1.push((tf.clone(), k, t.clone(), leg.clone(), x.ktr));
                        changed = true;
                    }
                }
            }
        }
        for (d, hs) in &hits {
            if hs.is_empty() {
                continue;
            }
            let (arrow, word) = if *d == "up" { ("🚀", "상승") } else { ("🔻", "하락") };
            let mut top = &hs[0];
            for h in hs.iter() {
                if (h.1 >= h.2.main, tf_idx(&h.0)) > (top.1 >= top.2.main, tf_idx(&top.0)) {
                    top = h;
                }
            }
            let mut title = format!("{arrow} {} {word} {} KTR", label(&st, group), hs.iter().map(|h| format!("{} {:.1}", tf_kr(&h.0), h.1)).collect::<Vec<_>>().join(" · "));
            title += &format!(" ({})", grade(top.1, &top.2));
            let (leg, ktr) = (&top.3, top.4);
            let stop = if *d == "up" { leg.end - top.2.retrace * ktr } else { leg.end + top.2.retrace * ktr };
            let mut body = format!("{} · {} KTR {}\n{} → {} ({} 움직임 · 되돌림 {:.1} / 허용 {} KTR)\n{} {} 오면 멈춤\n전체: {}",
                                   m.session, tf_kr(&top.0), p2(ktr), p2(leg.start), p2(leg.end), fc(leg.len(), 2, false), leg.pull / ktr, g(top.2.retrace),
                                   p2(stop), if *d == "up" { "아래로" } else { "위로" }, all_line(&m, d));
            if let Some(avg) = m.tfs.iter().find(|x| x.0 == top.0).and_then(|x| x.1.avg).filter(|a| *a != 0.0) {
                let r = ktr / avg;
                body += &format!("\n평소 KTR {} → 오늘 {:.1}배 ({}) · 평소 기준 {:.1} KTR", p2(avg), r, start_word(r), leg.len() / avg);
                let note = avg_note(top.1, leg.len() / avg, top.2.main);
                if !note.is_empty() {
                    body += &format!("\n{note}");
                }
            }
            let warn = counter_positions(data, http, &st, group, d).await;
            if !warn.is_empty() {
                body += &format!("\n{warn}");
            }
            let chart = if c.chart { chart_args(http, &st, &m, &top.0, d, leg, ktr, top.2.retrace, grade(top.1, &top.2), now).await } else { None };
            notify(data, http, py, &title, &body, chart).await;
        }
        // 주 단계 이상 갔던 다리가 꺾였으면 멈춤 알림 한 번 (같은 방향은 가장 큰 시간봉 하나만)
        let mut ended: Vec<(String, Map<String, Value>)> = vec![];
        {
            let rl = state.get_mut(&skey).unwrap()["legs"].as_object_mut().unwrap();
            for (lkey, info) in rl.iter_mut() {
                let Some(o) = info.as_object_mut() else { continue };
                let lv = o.get("lv").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let main = o.get("main").and_then(|v| v.as_f64()).unwrap_or(99.0);
                if !live_keys.contains(lkey) && !o.get("ended").map(|v| truthy(Some(v))).unwrap_or(false) && lv >= main {
                    o.insert("ended".into(), json!(true));
                    changed = true;
                    let d = o.get("d").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let tfo = |x: &Map<String, Value>| tf_idx(x.get("tf").and_then(|v| v.as_str()).unwrap_or("2m"));
                    match ended.iter_mut().find(|e| e.0 == d) {
                        Some(e) => if tfo(o) > tfo(&e.1) { e.1 = o.clone() },
                        None => ended.push((d, o.clone())),
                    }
                }
            }
        }
        for (d, info) in ended {
            let tf = info.get("tf").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let t = c.tfs.iter().find(|x| x.0 == tf).map(|x| x.1.clone()).unwrap_or(TfCfg { on: true, levels: vec![3.0, 5.0, 7.0], main: 5.0, retrace: 2.0 });
            let fnum = |k: &str| info.get(k).and_then(|v| v.as_f64());
            let mut chart = None;
            if c.chart && info.get("start").map(|v| !v.is_null()).unwrap_or(false) && fnum("ktr").map(|k| k != 0.0).unwrap_or(false) {
                let t0 = fnum("t0").unwrap_or(0.0) as i64;
                let lg = Leg { start: fnum("start").unwrap_or(0.0), end: fnum("end").unwrap_or(0.0), pull: 0.0, t0, t1: fnum("t1").map(|x| x as i64).unwrap_or(t0) };
                let ctf = if tf.is_empty() { "10m".to_string() } else { tf.clone() };
                chart = chart_args(http, &st, &m, &ctf, &d, &lg, fnum("ktr").unwrap(), t.retrace, "멈춤", now).await;
            }
            notify(data, http, py, &format!("⏸ {} 원웨이 {} 멈춤", label(&st, group), if d == "up" { "상승" } else { "하락" }),
                   &format!("{} · {} 최대 {:.1} KTR 간 뒤 {} KTR 넘게 되돌림", m.session, tf_kr(&tf), fnum("max").unwrap_or(0.0), g(t.retrace)), chart).await;
        }
    }
    if changed {
        save(data, &mut state);
    }
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_oneway.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_OW_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(45))).await;
    loop {
        check_once(&data, &http, &py).await;
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    }
}

// ══ /원웨이 지난 날짜 (oneway.day_report · parse_day · _day_markup) ══
fn ny_off(ts: i64) -> i64 {
    if crate::views::us_dst_pub(ts) { -4 * 3600 } else { -5 * 3600 }
}

fn ny_to_utc(day: i64, h: i64, m: i64) -> i64 {
    let local = day * 86400 + h * 3600 + m * 60;
    if crate::views::us_dst_pub(local + 4 * 3600) { local + 4 * 3600 } else { local + 5 * 3600 }
}

/// loss_limit.trading_day - 뉴욕 시각 + 6시간의 날짜
pub(crate) fn trading_day(now: f64) -> i64 {
    let t = now.floor() as i64;
    (t + ny_off(t) + 6 * 3600).div_euclid(86400)
}

fn valid_day(y: i64, m: i64, d: i64) -> Option<i64> {
    if !(1..=9999).contains(&y) || !(1..=12).contains(&m) || d < 1 {
        return None;
    }
    let day = crate::lock::days_from_civil(y, m, d);
    if crate::lock::civil_from_days(day) == (y, m, d) { Some(day) } else { None }
}

/// oneway.parse_day → Some(Some(날짜)) · Some(None) = 못 읽음 · None = 아라비아 숫자 아닌 숫자 (Python 에게)
pub(crate) fn parse_day(word: &str, now: f64) -> Option<Option<i64>> {
    let w = word.trim_matches(crate::tgset::py_space).to_lowercase();
    if w.chars().any(|c| !c.is_ascii() && c.is_numeric()) {
        return None;
    }
    let today = trading_day(now);
    if w == "오늘" || w == "today" {
        return Some(Some(today));
    }
    if w == "어제" || w == "yesterday" {
        let mut d = today - 1;
        while crate::lock::weekday(d) >= 5 {
            d -= 1;
        }
        return Some(Some(d));
    }
    let n = |s: &str| s.parse::<i64>().unwrap_or(-1);
    let r1 = regex::Regex::new(r"^([0-9]{4})[-./]([0-9]{1,2})[-./]([0-9]{1,2})$").ok()?;
    if let Some(m) = r1.captures(&w) {
        return Some(valid_day(n(&m[1]), n(&m[2]), n(&m[3])));
    }
    let r2 = regex::Regex::new(r"^([0-9]{1,2})[-./]([0-9]{1,2})$").ok()?;
    let r3 = regex::Regex::new(r"^([0-9]{2})([0-9]{2})$").ok()?;
    if let Some(m) = r2.captures(&w).or_else(|| r3.captures(&w)) {
        let (ty, _, _) = crate::lock::civil_from_days(today);
        let (mo, da) = (n(&m[1]), n(&m[2]));
        let Some(d) = valid_day(ty, mo, da) else { return Some(None) };
        return Some(if d <= today { Some(d) } else { valid_day(ty - 1, mo, da) });
    }
    Some(None)
}

#[derive(Clone, Copy)]
struct ML {
    start: f64,
    end: f64,
    pull: f64,
    t0: i64,
    t1: i64,
    len: f64,
}

/// oneway.max_legs → (가장 긴 상승, 가장 긴 하락)
fn max_legs(cs: &[Candle], th: f64) -> (Option<ML>, Option<ML>) {
    let (mut bu, mut bd): (Option<ML>, Option<ML>) = (None, None);
    let (mut up, mut dn): (Option<ML>, Option<ML>) = (None, None);
    for c in cs {
        let (h, l, t) = (c.h, c.l, c.t);
        if up.is_none() {
            up = Some(ML { start: l, end: l, pull: 0.0, t0: t, t1: t, len: 0.0 });
            dn = Some(ML { start: h, end: h, pull: 0.0, t0: t, t1: t, len: 0.0 });
        }
        let u = up.as_mut().unwrap();
        if l < u.start {
            *u = ML { start: l, end: l, pull: 0.0, t0: t, t1: t, len: u.len };
        } else {
            if h > u.end {
                u.end = h;
                u.t1 = t;
                u.pull = 0.0;
                if bu.map(|b| u.end - u.start > b.len).unwrap_or(true) {
                    bu = Some(ML { len: u.end - u.start, ..*u });
                }
            }
            u.pull = u.pull.max(u.end - l);
            if u.pull > th {
                *u = ML { start: l, end: l, pull: 0.0, t0: t, t1: t, len: u.len };
            }
        }
        let d = dn.as_mut().unwrap();
        if h > d.start {
            *d = ML { start: h, end: h, pull: 0.0, t0: t, t1: t, len: d.len };
        } else {
            if l < d.end {
                d.end = l;
                d.t1 = t;
                d.pull = 0.0;
                if bd.map(|b| d.start - d.end > b.len).unwrap_or(true) {
                    bd = Some(ML { len: d.start - d.end, ..*d });
                }
            }
            d.pull = d.pull.max(h - d.end);
            if d.pull > th {
                *d = ML { start: h, end: h, pull: 0.0, t0: t, t1: t, len: d.len };
            }
        }
    }
    (bu, bd)
}

fn day_md(d: i64) -> String {
    let (_, m, dd) = crate::lock::civil_from_days(d);
    format!("{m}/{dd}")
}

fn iso_day(d: i64) -> String {
    let (y, m, dd) = crate::lock::civil_from_days(d);
    format!("{y:04}-{m:02}-{dd:02}")
}

/// oneway._day_markup
pub(crate) fn day_markup(day: i64, groups: &[String], now: f64) -> Value {
    let (mut prev, mut nxt) = (day - 1, day + 1);
    while crate::lock::weekday(prev) >= 5 {
        prev -= 1;
    }
    while crate::lock::weekday(nxt) >= 5 {
        nxt += 1;
    }
    let g = groups.join(",");
    let cd = |d: i64| { let s = format!("ow:d:{}:{g}", iso_day(d)); s.chars().take(64).collect::<String>() };
    let mut row = vec![json!({"text": format!("◀ {}", day_md(prev)), "callback_data": cd(prev)})];
    if iso_day(nxt) <= iso_day(trading_day(now)) {
        row.push(json!({"text": format!("{} ▶", day_md(nxt)), "callback_data": cd(nxt)}));
    }
    json!({"inline_keyboard": [row]})
}

/// oneway.day_report - 봉을 못 받으면 None (Python 이 오류 글까지 그대로)
pub(crate) async fn day_report(data: &Path, http: &reqwest::Client, st: &Value, day: i64, groups: Option<&[String]>, brief: bool, now: f64) -> Option<String> {
    let c = cfg(st);
    let groups: Vec<String> = match groups { Some(g) if !g.is_empty() => g.to_vec(), _ => c.groups.clone() };
    let wd = ["월", "화", "수", "목", "금", "토", "일"][crate::lock::weekday(day) as usize];
    let mut l = vec![format!("📏 <b>원웨이 확인</b> · {}({wd}) 거래일", day_md(day)),
                     "<i>장마다 그 장 KTR로, 되돌림 허용을 넘지 않고 간 가장 긴 다리 · 🔥 = 원웨이 기준 이상</i>".to_string()];
    if crate::lock::weekday(day) >= 5 {
        l.push(String::new());
        l.push("주말이라 장이 없습니다.".into());
        return Some(l.join("\n"));
    }
    let end = ny_to_utc(day, 18, 0);
    let rf = (end - 1) as f64;
    let mut sess_l: Vec<(&str, i64, i64)> = vec![];
    let opens: Vec<(&str, i64)> = ["asia", "euro", "us"].iter().map(|s| Some((*s, sess::session_open(s, rf)?))).collect::<Option<Vec<_>>>()?;
    for (i, (sid, o)) in opens.iter().enumerate() {
        sess_l.push((sid, *o, if i + 1 < opens.len() { opens[i + 1].1 } else { end }));
    }
    if sess_l[0].1 as f64 > now {
        l.push(String::new());
        l.push("아직 오지 않은 날입니다.".into());
        return Some(l.join("\n"));
    }
    let ids = accounts(data);
    if brief {
        l = vec![];
        sess_l.retain(|x| x.2 as f64 <= now);
        if sess_l.is_empty() {
            return Some(String::new());
        }
    }
    let omin = sess_l.iter().map(|x| x.1).min()? as f64;
    let omax = sess_l.iter().map(|x| x.1).max()? as f64;
    for group in &groups {
        if !brief {
            l.push(String::new());
            l.push(format!("<b>{}</b>", crate::et::esc(&label(st, group))));
        }
        let mut aid: Option<i64> = None;
        let mut failed = false;
        let mut ktr: Vec<(&str, Vec<(&str, f64)>)> = sess_l.iter().map(|x| (x.0, vec![])).collect();
        for tf in TFS {
            let mut got = false;
            let cand: Vec<i64> = match aid { Some(a) => vec![a], None => ids.clone() };
            for a in cand {
                let span = (sess::tf_min(tf) * 60) as f64;
                let (s0, e0) = (omin - 3.0 * 86400.0 - span * 3.0, now.min(omax + span * 3.0));
                let Some(cs) = tokio::time::timeout(std::time::Duration::from_secs(30), sess::candles(http, a, group, tf, s0, e0)).await.ok().and_then(|r| r.ok()) else {
                    failed = true;                 // Python: 오류 글을 기억하고 다음 계좌로
                    continue;
                };
                aid = Some(a);
                got = true;
                for (sid, o, _) in &sess_l {
                    if let Some(k) = sess::ktr_from(&cs, sid, *o, tf) {
                        ktr.iter_mut().find(|x| x.0 == *sid).unwrap().1.push((tf, k));
                    }
                }
                break;
            }
            if !got && aid.is_none() {
                break;
            }
        }
        let Some(aid) = aid else {
            if !brief {
                if failed {
                    return None;                   // 오류 글은 Python 이 그대로
                }
                l.push("MT5 연결 안 됨".into());
            }
            continue;
        };
        let Some(path) = tokio::time::timeout(std::time::Duration::from_secs(30),
                                        sess::candles(http, aid, group, "2m", sess_l[0].1 as f64, now.min(sess_l[sess_l.len() - 1].2 as f64))).await.ok().and_then(|r| r.ok()) else {
            if !brief {
                return None;
            }
            continue;
        };
        for (sid, o, e) in &sess_l {
            let cs: Vec<Candle> = path.iter().filter(|x| *o <= x.t && x.t < *e).cloned().collect();
            let name = sess::session_name(sid);
            if cs.is_empty() {
                l.push(format!("· {name}: 봉 없음{}", if *o as f64 > now { " (아직 안 열림)" } else { "" }));
                continue;
            }
            let width = cs.iter().map(|x| x.h).fold(f64::NEG_INFINITY, f64::max) - cs.iter().map(|x| x.l).fold(f64::INFINITY, f64::min);
            let kt = &ktr.iter().find(|x| x.0 == *sid).unwrap().1;
            let kof = |tf: &str| kt.iter().find(|x| x.0 == tf).map(|x| x.1).filter(|k| *k != 0.0);
            let (mut rows, mut hu, mut hd): (Vec<String>, Vec<String>, Vec<String>) = (vec![], vec![], vec![]);
            for tf in TFS {
                let Some(k) = kof(tf) else { continue };
                let t = tcfg(&c, tf);
                let (bu, bd) = max_legs(&cs, t.retrace * k);
                let mut parts = vec![];
                for (d, b) in [("up", bu), ("down", bd)] {
                    let Some(b) = b else { continue };
                    let x = b.len / k;
                    if x >= t.main && t.on {
                        if d == "up" { &mut hu } else { &mut hd }.push(format!("{} {x:.1}", tf_kr(tf)));
                    }
                    parts.push(format!("{}{x:.1}", if x >= t.main { "🔥" } else if d == "up" { "↗" } else { "↘" }));
                }
                rows.push(format!("   {} {}: {}", tf_kr(tf), p2(k), parts.join("  ")));
            }
            let mut verdict = vec![];
            if !hu.is_empty() {
                verdict.push(format!("원웨이 상승 ({})", hu.join(" · ")));
            }
            if !hd.is_empty() {
                verdict.push(format!("원웨이 하락 ({})", hd.join(" · ")));
            }
            l.push(format!("· <b>{name}</b> {}~{} · 폭 {} → {}", kst_hm(*o), kst_hm(*e), p2(width), if verdict.is_empty() { "원웨이 아님".to_string() } else { verdict.join(" / ") }));
            for (d, hits) in [("up", &hu), ("down", &hd)] {
                if hits.is_empty() {
                    continue;
                }
                let tf0 = TFS.iter().rev().find(|tf| kof(tf).is_some() && hits.iter().any(|h| h.starts_with(&format!("{} ", tf_kr(tf)))))?;
                let (bu, bd) = max_legs(&cs, tcfg(&c, tf0).retrace * kof(tf0)?);
                let b = if d == "up" { bu } else { bd }?;
                l.push(format!("   {} {}~{} {} → {}", if d == "up" { "↗" } else { "↘" }, kst_hm(b.t0), kst_hm(b.t1), p2(b.start), p2(b.end)));
            }
            if !brief {
                l.extend(rows);
            }
        }
    }
    Some(crate::rp::cut(&l.join("\n")))
}

fn status_markup(c: &Cfg) -> Value {
    json!({"inline_keyboard": [
        TFS.iter().map(|tf| json!({"text": format!("{}{}", if tcfg(c, tf).on { "✅ " } else { "▫️ " }, tf_kr(tf)), "callback_data": format!("ow:tf:{tf}")})).collect::<Vec<_>>(),
        [json!({"text": if c.enabled { "🔕 알림 끄기" } else { "🔔 알림 켜기" }, "callback_data": format!("ow:on:{}", if c.enabled { "0" } else { "1" })}),
         json!({"text": "🔄 새로고침", "callback_data": "ow:r"})],
    ]})
}

/// oneway.status_text + 버튼 (재지 못하면 None → Python)
pub(crate) async fn status_view(data: &Path, http: &reqwest::Client, now: f64) -> Option<(String, Value)> {
    let st = settings(data);
    let c = cfg(&st);
    let mut l = vec![format!("📏 <b>원웨이</b> · 알림 {} · 되돌림 허용 넘으면 새로 셈", if c.enabled { "켜짐" } else { "꺼짐" })];
    for tf in TFS {
        let t = tcfg(&c, tf);
        l.push(format!("{} {}: 단계 {} (원웨이 {}) · 되돌림 {}", if t.on { "✅" } else { "▫️" }, tf_kr(tf), t.levels.iter().map(|x| g(*x)).collect::<Vec<_>>().join(" · "), g(t.main), g(t.retrace)));
    }
    let ids = accounts(data);
    for group in &c.groups {
        let mut m: Option<M> = None;
        for aid in &ids {
            match tokio::time::timeout(std::time::Duration::from_secs(30), measure(http, *aid, group, now, &c)).await {
                Ok(Ok(x)) => {
                    m = x;
                    break;
                }
                _ => return None,                  // 오류 글은 Python 이 그대로
            }
        }
        l.push(String::new());
        let lab = crate::et::esc(&label(&st, group));
        let Some(m) = m else {
            l.push(format!("{lab}: KTR을 아직 못 구함 (장 시작 직후이거나 MT5 연결 안 됨)"));
            continue;
        };
        l.push(format!("<b>{lab}</b> · {} · 장 폭 {}", m.session, p2(m.hi - m.lo)));
        l.push("   <i>숫자 = 오늘 KTR 배수 (괄호 = 평소 KTR 배수) · 평소 = 지난 20거래일 같은 장 시작 봉 평균</i>".into());
        for tf in TFS {
            let Some((_, x)) = m.tfs.iter().find(|y| y.0 == tf) else {
                l.push(format!("   {}: 장 시작 봉이 아직 안 끝남", tf_kr(tf)));
                continue;
            };
            let t = tcfg(&c, tf);
            let avg = x.avg.filter(|a| *a != 0.0);
            let mut parts = vec![];
            for d in ["up", "down"] {
                if let Some((_, leg)) = x.legs.iter().find(|y| y.0 == d) {
                    let k = leg.len() / x.ktr;
                    parts.push(format!("{}{k:.1}{}", if k >= t.main { "🔥" } else if d == "up" { "↗" } else { "↘" },
                                       avg.map(|a| format!("({:.1})", leg.len() / a)).unwrap_or_default()));
                }
            }
            let head = match avg {
                Some(a) => {
                    let r = x.ktr / a;
                    let w = start_word(r);
                    format!("   {} KTR {} · 평소 {} {r:.1}배{}", tf_kr(tf), p2(x.ktr), p2(a), if w != "보통" { format!(" {w}") } else { String::new() })
                }
                None => format!("   {} KTR {} · 평소 계산 중", tf_kr(tf), p2(x.ktr)),
            };
            l.push(format!("{head}: {}", parts.join("  ")));
        }
        let gs = vec![group.clone()];
        let done = tokio::time::timeout(std::time::Duration::from_secs(40), day_report(data, http, &st, trading_day(now), Some(&gs), true, now)).await.ok().flatten().unwrap_or_default();
        if !done.is_empty() {
            l.push("   <i>오늘 지난 장</i>".into());
            for x in done.lines() {
                l.push(format!("   {x}"));
            }
        }
    }
    l.push(String::new());
    l.push(format!("<i>다리 계산: 🦀 Rust (traderos_server {})</i>", env!("CARGO_PKG_VERSION")));
    l.push(String::new());
    l.push("<i>위 버튼: 시간봉별 알림 켜기/끄기\n지난 날: /원웨이 11/5 (또는 어제 · /원웨이 11/5 gold)\n바꾸기: /원웨이 1h 단계 3 4 · /원웨이 1h 원웨이 3 · /원웨이 5m 되돌림 2 · /원웨이 종목 gold nasdaq</i>".into());
    Some((crate::rp::cut(&l.join("\n")), status_markup(&c)))
}

/// 텔레그램 /원웨이 [날짜 [종목]] - 보기만 (설정 바꾸기는 None → Python)
pub async fn cmd_view(data: &Path, http: &reqwest::Client, arg: &str, now: f64) -> Option<Vec<(String, Option<Value>)>> {
    let a = arg.replace(',', " ");
    let mut words: Vec<&str> = a.split(crate::tgset::py_space).filter(|x| !x.is_empty()).collect();
    let mut day = match words.first() { Some(w) => parse_day(w, now)?, None => None };
    if !words.is_empty() && (words[0] == "날짜" || words[0] == "day") && words.len() > 1 {
        day = parse_day(words[1], now)?;
        words.remove(0);
    }
    if let Some(day) = day {
        let st = settings(data);
        let groups: Vec<String> = words[1..].iter().filter(|w| crate::syms::is_group(&st, w)).map(|w| w.to_string()).collect();
        let (_, mo, dd) = crate::lock::civil_from_days(day);
        let text = day_report(data, http, &st, day, if groups.is_empty() { None } else { Some(&groups) }, false, now).await?;
        return Some(vec![(format!("⏳ {mo}/{dd} 시세를 불러오는 중…"), None), (text, Some(day_markup(day, &groups, now)))]);
    }
    if !words.is_empty() {
        // 설정 바꾸기 (oneway.cmd 뒷부분 · save_cfg)
        let mut tf: Option<String> = None;
        let w0l = words[0].to_lowercase();
        if TFS.contains(&w0l.as_str()) {
            tf = Some(w0l);
            words.remove(0);
        }
        let (k, vals): (&str, Vec<&str>) = if words.is_empty() { ("", vec![]) } else { (words[0], words[1..].to_vec()) };
        let fl = |v: &str| v.trim().parse::<f64>().map_err(|_| format!("could not convert string to float: '{v}'"));
        let save = |patch: Value| -> Result<(), String> {
            let p = match &tf { Some(t) => json!({"oneway": {"tfs": {t.as_str(): patch}}}), None => json!({"oneway": patch}) };
            crate::settings::update(data, &p, false, None).map(|_| ()).map_err(|e| match e { crate::settings::E::Bad(m) => m, _ => "저장 실패".into() })
        };
        let r: Result<(), String> = (|| {
            match k {
                "단계" | "levels" if !vals.is_empty() && tf.is_some() => {
                    let mut lv: Vec<f64> = vals.iter().map(|v| fl(v)).collect::<Result<_, _>>()?;
                    lv.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    lv.dedup();
                    save(json!({"levels": lv}))
                }
                "원웨이" | "주단계" | "main" if !vals.is_empty() && tf.is_some() => save(json!({"main": fl(vals[0])?})),
                "되돌림" | "retrace" if !vals.is_empty() && tf.is_some() => save(json!({"retrace": fl(vals[0])?.max(0.3)})),
                "차트" | "chart" if tf.is_none() => {
                    if let Some(v) = vals.first() {
                        if ["끄기", "off", "켜기", "on"].contains(v) {
                            save(json!({"chart": (["켜기", "on"].contains(v))}))?;
                        }
                    }
                    Err("__chart".into())
                }
                "켜기" | "on" => save(if tf.is_some() { json!({"on": true}) } else { json!({"enabled": true}) }),
                "끄기" | "off" => save(if tf.is_some() { json!({"on": false}) } else { json!({"enabled": false}) }),
                "종목" | "groups" if !vals.is_empty() => {
                    let st = settings(data);
                    let ok: Vec<&str> = vals.iter().copied().filter(|v| crate::syms::is_group(&st, v)).collect();
                    if ok.is_empty() {
                        return Err(format!("종목 key: {}", crate::syms::groups(&st).iter().map(|g| g.0.clone()).collect::<Vec<_>>().join(", ")));
                    }
                    save(json!({"groups": ok}))
                }
                _ => Err(format!("예) /원웨이 1h 단계 3 4 · /원웨이 5m 되돌림 2 (시간봉: {})", TFS.join(" "))),
            }
        })();
        match r {
            Err(e) if e == "__chart" => {
                let on = cfg(&settings(data)).chart;
                return Some(vec![(format!("🖼 원웨이 알림 차트: <b>{}</b>\n원웨이 · 조짐 알림에 차트(시작선 · KTR 계단 · 멈춤선)를 붙여요.\n<i>/원웨이 차트 끄기 · /원웨이 차트 켜기</i>", if on { "켜짐" } else { "꺼짐" }), None)]);
            }
            Err(e) => return Some(vec![(format!("설정을 못 바꿨습니다: {}", e.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")), None)]),
            Ok(()) => {}
        }
    }
    let (t, kb) = status_view(data, http, now).await?;
    Some(vec![(t, Some(kb))])
}

/// ow:tf:<시간봉> · ow:on:<0|1> 버튼 (oneway.button 의 바꾸는 쪽) → 답 · 그다음 화면은 button(.., "ow:r")
pub fn toggle(data: &Path, d: &str) -> Option<String> {
    let parts: Vec<&str> = d.split(':').collect();
    if parts.len() >= 3 && parts[1] == "tf" && TFS.contains(&parts[2]) {
        let c = cfg(&settings(data));
        let on = !tcfg(&c, parts[2]).on;
        crate::settings::update(data, &json!({"oneway": {"tfs": {parts[2]: {"on": on}}}}), false, None).ok()?;
        return Some(format!("{} {}", tf_kr(parts[2]), if on { "켬" } else { "끔" }));
    }
    if parts.len() >= 3 && parts[1] == "on" {
        let on = parts[2] == "1";
        crate::settings::update(data, &json!({"oneway": {"enabled": on}}), false, None).ok()?;
        return Some(if on { "알림 켬" } else { "알림 끔" }.into());
    }
    None
}

/// ow:d:날짜:종목 · ow:r 버튼 (바꾸는 ow:tf · ow:on 은 None → Python)
pub async fn button(data: &Path, http: &reqwest::Client, d: &str, now: f64) -> Option<(String, Value)> {
    let parts: Vec<&str> = d.split(':').collect();
    if parts.len() >= 3 && parts[1] == "d" {
        let p: Vec<&str> = parts[2].split('-').collect();
        if p.len() != 3 || p[0].len() != 4 || p[1].len() != 2 || p[2].len() != 2 || !parts[2].chars().all(|c| c.is_ascii_digit() || c == '-') {
            return None;                              // 잘못된 날짜 답은 Python
        }
        let day = valid_day(p[0].parse().ok()?, p[1].parse().ok()?, p[2].parse().ok()?)?;
        let st = settings(data);
        let groups: Vec<String> = if parts.len() > 3 { parts[3].split(',').filter(|g| !g.is_empty()).map(String::from).collect() } else { vec![] };
        let text = day_report(data, http, &st, day, if groups.is_empty() { None } else { Some(&groups) }, false, now).await?;
        return Some((text, day_markup(day, &groups, now)));
    }
    if parts.len() >= 3 && (parts[1] == "tf" && TFS.contains(&parts[2]) || parts[1] == "on") {
        return None;
    }
    status_view(data, http, now).await
}
