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
}

pub(crate) async fn ktrs(http: &reqwest::Client, aid: i64, group: &str, sid: &str, opened: i64, now: f64) -> Vec<(String, f64)> {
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
        let Ok(cs) = sess::candles(http, aid, group, tf, s, e).await else { continue };
        let Some(k) = sess::ktr_from(&cs, sid, opened, tf) else { continue };
        if k > 0.0 {
            KTR_CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, k);
            out.push((tf.to_string(), k));
        }
    }
    let old = now as i64 - 2 * 86400;
    KTR_CACHE.lock().unwrap().get_or_insert_with(HashMap::new).retain(|k, _| k.2 >= old);
    out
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
    Ok(Some(M { group: group.into(), aid, session: sess::session_name(sid), opened, tfs, last_t: cs.last().unwrap().t }))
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
    let _ = http.post(format!("{py}/internal/push")).json(&b).timeout(std::time::Duration::from_secs(60)).send().await;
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
