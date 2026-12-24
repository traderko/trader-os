//! 📉📈 더블탑 · 더블바텀 알림 (services/double_pattern.py check_once 와 같은 규칙 · 같은 글 · 같은 차트)
//!   20초마다: 1시간 · 2시간봉 (설정 double_pattern) 이 새로 마감하면 봉을 받아 찾음
//!   두 번째 고점에서 꺾임 (turn) · 넥라인 아래로 마감 (neck) → 차트 사진 (src/chart.rs double_png) + 글
//!   보낸 것: data/double_pattern.json "sent" (3일) · /쌍봉 명령은 Python · data/rust_double.off 가 있으면 안 함

use crate::sess;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const PV: usize = 3;
const DEPTH: f64 = 1.0;
const GAP_MIN: usize = 5;
const GAP_MAX: usize = 60;
const RECENT_TURN: usize = 3;
const RECENT_NECK: usize = 30;
const TURN_DROP: f64 = 0.3;
const LOOP_SEC: u64 = 20;
static DONE: Mutex<Option<HashMap<(String, String), i64>>> = Mutex::new(None);

fn tf_sec(tf: &str) -> Option<i64> {
    match tf { "5m" => Some(300), "10m" => Some(600), "1h" => Some(3600), "2h" => Some(7200), _ => None }
}

fn tf_kr(tf: &str) -> &'static str {
    match tf { "5m" => "5분", "10m" => "10분", "1h" => "1시간", _ => "2시간" }
}

fn span(tf: &str) -> i64 {
    match tf { "5m" => 2 * 86400, "10m" => 3 * 86400, "1h" => 15 * 86400, _ => 30 * 86400 }
}

#[derive(Clone, Copy)]
pub struct B {
    pub t: i64,
    pub o: f64,
    pub h: f64,
    pub l: f64,
    pub c: f64,
}

struct Cfg {
    enabled: bool,
    groups: Vec<String>,
    tfs: Vec<String>,
    tol: f64,
    stage: String,
}

fn cfg(st: &Value) -> Option<Cfg> {
    let raw = match st.get("double_pattern") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => v.as_object()?.clone(),
        _ => Map::new(),
    };
    let mut c = Cfg { enabled: raw.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true),
                      groups: vec!["gold".into(), "nasdaq".into()], tfs: vec!["1h".into(), "2h".into()], tol: 0.3, stage: "both".into() };
    if let Some(Value::Array(a)) = raw.get("groups") {
        if !a.is_empty() {
            c.groups = a.iter().map(crate::settings::py_str).take(6).collect();
        }
    }
    if let Some(Value::Array(a)) = raw.get("tfs") {
        c.tfs = a.iter().filter_map(|x| x.as_str()).filter(|x| tf_sec(x).is_some()).map(String::from).collect();
    }
    match raw.get("tol") {
        None => {}
        Some(Value::Number(n)) => c.tol = n.as_f64()?.clamp(0.05, 2.0),
        Some(Value::Bool(b)) => c.tol = (*b as i64 as f64).clamp(0.05, 2.0),
        Some(Value::String(s)) => {
            let u = s.trim();
            if u.chars().all(|ch| ch.is_ascii_digit() || ch == '.' || ch == '-' || ch == '+') && !u.is_empty() {
                if let Ok(v) = u.parse::<f64>() {
                    c.tol = v.clamp(0.05, 2.0);
                }
            } else if !u.is_empty() {
                return None;
            }
        }
        _ => {}
    }
    if let Some(Value::String(s)) = raw.get("stage") {
        if s == "both" || s == "turn" || s == "neck" {
            c.stage = s.clone();
        }
    }
    Some(c)
}

// ── 찾기 (double_pattern.find) ──
fn atr(cs: &[B], n: usize) -> Option<f64> {
    let k = cs.len().min(n);
    if k == 0 || cs.len() < 2 {
        return None;
    }
    let a = &cs[cs.len().saturating_sub(n + 1)..];
    let b = &cs[cs.len() - k..];
    let mut trs = vec![];
    for (p, x) in a.iter().zip(b.iter()) {
        trs.push(x.h.max(p.c) - x.l.min(p.c));
    }
    if trs.is_empty() {
        return None;
    }
    let mut s = 0.0;
    for t in &trs {
        s += t;
    }
    Some(s / trs.len() as f64)
}

fn pivots(cs: &[B], hi: &dyn Fn(&B) -> f64, lo: &dyn Fn(&B) -> f64, top: bool) -> Vec<usize> {
    let mut out = vec![];
    if cs.len() < 2 * PV + 1 {
        return out;
    }
    for i in PV..cs.len() - PV {
        if top {
            let l = cs[i - PV..i].iter().map(|x| x.h).fold(f64::NEG_INFINITY, f64::max);
            let r = cs[i + 1..i + PV + 1].iter().map(|x| x.h).fold(f64::NEG_INFINITY, f64::max);
            if cs[i].h >= l && cs[i].h > r {
                out.push(i);
            }
        } else {
            let l = cs[i - PV..i].iter().map(|x| x.l).fold(f64::INFINITY, f64::min);
            let r = cs[i + 1..i + PV + 1].iter().map(|x| x.l).fold(f64::INFINITY, f64::min);
            if cs[i].l <= l && cs[i].l < r {
                out.push(i);
            }
        }
    }
    let _ = (hi, lo);
    out
}

pub fn find(cs: &[B], tol: f64) -> Vec<Value> {
    let mut out = vec![];
    if cs.len() < 40 {
        return out;
    }
    let Some(a) = atr(cs, 14).filter(|a| *a != 0.0) else { return out };
    let n = cs.len() - 1;
    let (x, prev) = (cs[n], cs[n - 1]);
    for top in [true, false] {
        let s = if top { 1.0 } else { -1.0 };
        let hi = |b: &B| if top { b.h } else { -b.l };
        let lo = |b: &B| if top { b.l } else { -b.h };
        let mut found: Option<(usize, f64, usize, f64, usize, f64)> = None;
        let piv = pivots(&cs[..n + 1 - PV], &hi, &lo, top);
        'outer: for &i1 in piv.iter().rev() {
            if n - i1 > GAP_MAX + RECENT_NECK {
                break;
            }
            let p1 = hi(&cs[i1]);
            let mut j2 = n;
            while j2 + 1 > i1 + GAP_MIN {
                if j2 - i1 > GAP_MAX {
                    break;
                }
                let p2 = hi(&cs[j2]);
                let skip = (p2 - p1).abs() > tol * a || (j2 + 1..=n).any(|k| hi(&cs[k]) > p2);
                if !skip {
                    let mut jn = i1 + 1;
                    for j in i1 + 1..j2 {
                        if lo(&cs[j]) < lo(&cs[jn]) {
                            jn = j;
                        }
                    }
                    let neck = lo(&cs[jn]);
                    let mx = (i1 + 1..j2).map(|j| hi(&cs[j])).fold(f64::NEG_INFINITY, f64::max);
                    if !(p1 - neck < DEPTH * a || mx > p1 + tol * a) {
                        found = Some((i1, p1, j2, p2, jn, neck));
                        break 'outer;
                    }
                }
                if j2 == 0 {
                    break;
                }
                j2 -= 1;
            }
        }
        let Some((i1, p1, j2, p2, jn, neck)) = found else { continue };
        let ev = json!({"kind": if top { "top" } else { "bottom" }, "p1": s * p1, "t1": cs[i1].t, "p2": s * p2, "t2": cs[j2].t,
                        "neck": s * neck, "tn": cs[jn].t, "atr": a, "target": s * (neck - (p1.max(p2) - neck))});
        let cl = |b: &B| s * b.c;
        let op = |b: &B| s * b.o;
        if n - j2 < RECENT_TURN && cl(&x) < op(&x) && cl(&x) < p2 - TURN_DROP * a && j2 < n {
            let mut e = ev.clone();
            e["stage"] = json!("turn");
            out.push(e);
        }
        if n - j2 <= RECENT_NECK && cl(&x) < neck && neck <= cl(&prev) {
            let mut e = ev.clone();
            e["stage"] = json!("neck");
            out.push(e);
        }
    }
    out
}

// ── 글 ──
fn f(v: f64) -> String {
    if v.abs() >= 1000.0 { crate::live::fc(v, 1, false) } else { crate::live::fc(v, 2, false) }
}

fn hm(t: i64) -> String {
    let x = t + 9 * 3600;
    let (_, m, d) = crate::lock::civil_from_days(x.div_euclid(86400));
    let r = x.rem_euclid(86400);
    format!("{m:02}/{d:02} {:02}:{:02}", r / 3600, r % 3600 / 60)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// ktr_now.get(g, tf) - analysis.db 에 저장된 최근 4일 안 KTR
pub(crate) fn ktr_now(data: &Path, g: &str, tf: &str, now: f64) -> Option<f64> {
    let p = data.join("analysis.db");
    if !p.exists() {
        return None;
    }
    let c = rusqlite::Connection::open_with_flags(&p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let t = now as i64;
    c.query_row("SELECT ktr FROM ktr WHERE symbol=? AND tf=? AND ktr>0 AND open_ts<=? AND open_ts>=? ORDER BY open_ts DESC LIMIT 1",
                rusqlite::params![format!("group:{g}"), tf, t, t - 4 * 86400], |r| r.get::<_, Option<f64>>(0)).ok().flatten().filter(|x| *x != 0.0)
}

pub fn text(label: &str, tf: &str, ev: &Value, price: Option<f64>, ktr: Option<f64>) -> String {
    let top = ev["kind"] == "top";
    let g = |k: &str| ev[k].as_f64().unwrap_or(0.0);
    let gi = |k: &str| ev[k].as_i64().unwrap_or(0);
    let name = if top { "더블탑" } else { "더블바텀" };
    let (first, second) = if top { ("1차 고점", "2차 고점") } else { ("1차 저점", "2차 저점") };
    let stage_turn = ev["stage"] == "turn";
    let head = format!("{} <b>{} {}봉 {name}</b> · {}", if top { "📉" } else { "📈" }, esc(label), tf_kr(tf),
                       if stage_turn { format!("두 번째 {}", if top { "고점에서 꺾임" } else { "저점에서 반등" }) } else { format!("넥라인 {}로 마감 (확정)", if top { "아래" } else { "위" }) });
    let d = (g("p2") - g("p1")).abs();
    let kx = ktr.map(|k| format!(" · KTR {:.2}배", d / k)).unwrap_or_default();
    let mut lines = vec![
        head,
        format!("{first} {} ({}) · {second} {} ({}) · 차이 {:.2}ATR{kx}", f(g("p1")), hm(gi("t1")), f(g("p2")), hm(gi("t2")), d / g("atr")),
        format!("넥라인 {} ({}){}", f(g("neck")), hm(gi("tn")), price.map(|p| format!(" · 지금 {}", f(p))).unwrap_or_default()),
    ];
    if stage_turn {
        lines.push(format!("<i>아직 확정 전 - 넥라인 {} 을 {} 마감해야 확정이에요</i>", f(g("neck")), if top { "깨고" } else { "넘고" }));
    } else {
        lines.push(format!("높이만큼 목표 {} · <i>{} {} 을 다시 {} 무효</i>", f(g("target")), if top { "2차 고점" } else { "2차 저점" }, f(g("p2")), if top { "넘으면" } else { "깨면" }));
    }
    lines.join("\n")
}

fn label(st: &Value, g: &str) -> String {
    let groups = match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|x| x.is_object() && crate::pyfmt::truthy(x.get("key")) && crate::pyfmt::truthy(x.get("names"))) => a.clone(),
        _ => vec![
            json!({"key": "gold", "label": "골드", "icon": "🧈"}), json!({"key": "nasdaq", "label": "나스닥", "icon": "🗽"}),
            json!({"key": "oil", "label": "오일", "icon": "🛢️"}), json!({"key": "btc", "label": "비트", "icon": "₿"}),
        ],
    };
    let x = groups.into_iter().find(|x| x["key"].as_str() == Some(g)).unwrap_or(json!({}));
    let icon = x.get("icon").map(crate::settings::py_str).unwrap_or_default();
    let lab = x.get("label").map(crate::settings::py_str).unwrap_or_else(|| g.to_string());
    format!("{icon} {lab}").trim().to_string()
}

fn first_lock_account(data: &Path) -> Option<i64> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    c.query_row("SELECT id FROM accounts WHERE lock_enabled = 1 ORDER BY id LIMIT 1", [], |r| r.get::<_, i64>(0)).ok()
}

fn load(data: &Path) -> Map<String, Value> {
    std::fs::read(data.join("double_pattern.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

fn save(data: &Path, st: &Map<String, Value>) {
    let tmp = data.join("double_pattern.json.tmp");
    if let Ok(s) = serde_json::to_string(st) {
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, data.join("double_pattern.json"));
        }
    }
}

async fn send(c: &crate::notify::Ctx<'_>, st: &Value, token: &str, main: &str, text: &str, png: Option<Vec<u8>>) {
    let Some(lv) = crate::notify::level_of(st, Some("double_pattern")) else { return };
    let text = match lv.as_str() {
        "urgent" => {
            let (first, rest) = match text.split_once('\n') { Some((a, b)) => (a, Some(b)), None => (text, None) };
            format!("<b>🔴🔴🔴 긴급 🔴🔴🔴</b>\n{first}\n━━━━━━━━━━━━━━{}", rest.map(|r| format!("\n{r}")).unwrap_or_default())
        }
        "high" => format!("🟠 <b>중요</b> · {text}"),
        "off" => return,
        _ => text.to_string(),
    };
    let Some(cid) = crate::notify::rooms_to(st, "double_pattern", main) else { return };
    let quiet = lv == "quiet";
    if let Some(png) = png {
        if text.chars().count() <= 1000 {
            let mut form = reqwest::multipart::Form::new().text("chat_id", cid.clone()).text("caption", text.clone()).text("parse_mode", "HTML");
            if quiet {
                form = form.text("disable_notification", "true");
            }
            if let Ok(part) = reqwest::multipart::Part::bytes(png).file_name("double.png").mime_str("image/png") {
                form = form.part("photo", part);
                let base = std::env::var("TRADEROS_TG_API").unwrap_or_else(|_| "https://api.telegram.org".into());
                if let Ok(r) = c.http.post(format!("{base}/bot{token}/sendPhoto")).multipart(form).timeout(std::time::Duration::from_secs(30)).send().await {
                    if r.status().is_success() && r.json::<Value>().await.ok().map(|v| v["ok"] == json!(true)).unwrap_or(false) {
                        return;
                    }
                }
                eprintln!("[rs double] 사진 보내기 실패 - 글로");
            }
        }
    }
    let mut body = json!({"chat_id": cid, "text": text, "parse_mode": "HTML", "disable_web_page_preview": true});
    if quiet {
        body["disable_notification"] = json!(true);
    }
    crate::notify::call(c, token, "sendMessage", &body).await;
}

pub async fn check_once(data: &Path, http: &reqwest::Client, py: &str, now: f64) -> usize {
    let nc = crate::notify::Ctx { data, http, py };
    let Some((st, token, main)) = crate::notify::tg(&nc) else { return 0 };
    let Some(c) = cfg(&st) else { return 0 };
    if !c.enabled || c.tfs.is_empty() {
        return 0;
    }
    let ts = now;
    let mut aid: Option<i64> = None;
    let mut state = load(data);
    let mut sent = match state.get("sent") { Some(Value::Object(m)) => m.clone(), _ => Map::new() };
    let mut n_sent = 0;
    for g in &c.groups {
        for tf in &c.tfs {
            let sec = tf_sec(tf).unwrap();
            let closed = (ts / sec as f64).floor() as i64 * sec - sec;
            let done = DONE.lock().unwrap().as_ref().and_then(|m| m.get(&(g.clone(), tf.clone())).copied()).unwrap_or(0);
            if done >= closed || ts - ((closed + sec) as f64) < 5.0 {
                continue;
            }
            if aid.is_none() {
                aid = first_lock_account(data);
                if aid.is_none() {
                    return 0;
                }
            }
            let Ok(Ok(raw)) = tokio::time::timeout(std::time::Duration::from_secs(20),
                sess::candles(http, aid.unwrap(), g, tf, ts - span(tf) as f64, ts)).await else { continue };
            let cs: Vec<B> = raw.iter().filter_map(|x| Some(B { t: x.t, o: x.o?, h: x.h, l: x.l, c: x.c? })).filter(|b| ((b.t + sec) as f64) <= ts).collect();
            if cs.is_empty() {
                continue;
            }
            let last = cs.last().unwrap().t;
            DONE.lock().unwrap().get_or_insert_with(HashMap::new).insert((g.clone(), tf.clone()), if last >= closed { last } else { closed });
            if ts - ((last + sec) as f64) > (sec.max(600)) as f64 {
                continue;
            }
            for ev in find(&cs, c.tol) {
                if c.stage != "both" && ev["stage"].as_str() != Some(c.stage.as_str()) {
                    continue;
                }
                let key = format!("{g}:{tf}:{}:{}:{}:{}", ev["kind"].as_str().unwrap_or(""), ev["t1"], ev["t2"], ev["stage"].as_str().unwrap_or(""));
                if sent.contains_key(&key) {
                    continue;
                }
                sent.insert(key, json!(ts as i64));
                let lb = label(&st, g);
                let csj: Vec<Value> = cs.iter().map(|b| json!({"t": b.t, "o": b.o, "h": b.h, "l": b.l, "c": b.c})).collect();
                let png = crate::chart::double_png(&lb, tf, &ev, &json!(csj));
                let t = text(&lb, tf, &ev, Some(cs.last().unwrap().c), ktr_now(data, g, tf, ts));
                if !token.is_empty() && !main.is_empty() {
                    send(&nc, &st, &token, &main, &t, png).await;
                }
                n_sent += 1;
            }
        }
    }
    let keep: Map<String, Value> = sent.into_iter().filter(|(_, v)| v.as_f64().map(|x| ts - x < 3.0 * 86400.0).unwrap_or(false)).collect();
    state.insert("sent".into(), Value::Object(keep));
    save(data, &state);
    n_sent
}

pub fn reset() {
    *DONE.lock().unwrap() = None;
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_double.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_DOUBLE_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(30))).await;
    loop {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        check_once(&data, &http, &py, now).await;
        tokio::time::sleep(std::time::Duration::from_secs(LOOP_SEC)).await;
    }
}
