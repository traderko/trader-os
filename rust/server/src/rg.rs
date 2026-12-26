//! 🧭 장 성격 알림 (services/regime.py check_once 와 같은 계산 · 같은 글)
//!   1분마다 (설정 regime.enabled · mode 가 상태판만이 아니면): 지금 장 · 5분 · 10분 · 1시간 끝난 봉으로 성격 (추세 · 횡보 · 확대 · 응축 · 혼조)
//!   신호: 성격이 바뀌면 (20분에 한 번까지) · 브리핑: 장 시작 1시간 뒤 (5분봉 12~18봉) 한 번
//!   과거 통계(data/regime_stats.json)는 지금처럼 Python 이 하루 한 번 만듦 · /장성격 · 웹 상태판은 Python
//!   data/rust_regime.off 가 있으면 안 함

use crate::sess;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const TFS: [&str; 3] = ["5m", "10m", "1h"];
const ONEWAY_K: f64 = 3.0;
const LOOP_SEC: u64 = 60;
const SIG_GAP: f64 = 20.0 * 60.0;
static LAST: Mutex<Option<HashMap<(String, String), (String, f64)>>> = Mutex::new(None);
static BRIEF_DONE: Mutex<Option<HashSet<(String, String)>>> = Mutex::new(None);

fn tf_kr(tf: &str) -> &'static str {
    match tf { "5m" => "5분", "10m" => "10분", _ => "1시간" }
}

fn look(tf: &str) -> usize {
    match tf { "5m" => 12, "10m" => 9, _ => 6 }
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

#[derive(Clone, Copy)]
struct Sens {
    er: f64,
    net: f64,
    pb: f64,
    hold: i64,
    confirm: i64,
}

fn sens_of(name: &str, custom: Sens) -> Sens {
    match name {
        "fast" => Sens { er: 0.40, net: 1.2, pb: 1.0, hold: 1, confirm: 1 },
        "acc" => Sens { er: 0.60, net: 2.5, pb: 0.6, hold: 3, confirm: 3 },
        "custom" => custom,
        _ => Sens { er: 0.50, net: 1.8, pb: 0.8, hold: 2, confirm: 2 },
    }
}

fn sens_kr(name: &str) -> &'static str {
    match name { "fast" => "빠르게", "acc" => "정확하게", "custom" => "직접 설정", _ => "균형" }
}

struct Cfg {
    enabled: bool,
    mode: String,
    groups: Vec<String>,
    tfs: Vec<String>,
    sens: String,
    custom: Sens,
}

fn cfg(st: &Value) -> Option<Cfg> {
    let raw = match st.get("regime") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => v.as_object()?.clone(),
        _ => Map::new(),
    };
    let mut c = Cfg { enabled: raw.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(false), mode: "both".into(),
                      groups: vec!["nasdaq".into(), "gold".into()], tfs: vec!["10m".into(), "1h".into()], sens: "bal".into(),
                      custom: Sens { er: 0.5, net: 1.8, pb: 0.8, hold: 2, confirm: 2 } };
    if let Some(Value::Array(a)) = raw.get("groups") {
        c.groups = a.iter().map(crate::settings::py_str).collect();
    }
    if let Some(Value::Array(a)) = raw.get("tfs") {
        c.tfs = a.iter().filter_map(|x| x.as_str()).filter(|x| TFS.contains(x)).map(String::from).collect();
    }
    if let Some(Value::String(s)) = raw.get("sens") {
        if ["fast", "bal", "acc", "custom"].contains(&s.as_str()) {
            c.sens = s.clone();
        }
    }
    if let Some(Value::String(s)) = raw.get("mode") {
        if ["board", "signal", "brief", "both"].contains(&s.as_str()) {
            c.mode = s.clone();
        }
    }
    let cu = match raw.get("custom") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => v.as_object()?.clone(),
        _ => Map::new(),
    };
    let f = |k: &str| -> Option<Option<f64>> {
        match cu.get(k) {
            None => Some(None),
            Some(Value::Number(n)) => Some(n.as_f64()),
            Some(Value::Bool(b)) => Some(Some(*b as i64 as f64)),
            Some(Value::String(_)) => None,            // float("...") - 애매하면 이번엔 쉼
            Some(_) => Some(None),                     // TypeError → 그대로
        }
    };
    if let Some(v) = f("er")? { c.custom.er = v.clamp(0.05, 1.0); }
    if let Some(v) = f("net")? { c.custom.net = v.clamp(0.2, 20.0); }
    if let Some(v) = f("pb")? { c.custom.pb = v.clamp(0.1, 10.0); }
    if let Some(v) = f("hold")? { c.custom.hold = (v.trunc() as i64).clamp(0, 20); }
    if let Some(v) = f("confirm")? { c.custom.confirm = (v.trunc() as i64).clamp(1, 10); }
    Some(c)
}

// ── 계산 ──
#[derive(Clone, Copy)]
struct C {
    t: i64,
    h: f64,
    l: f64,
    c: f64,
    o: Option<f64>,
}

#[derive(Clone, Copy)]
struct M {
    er: f64,
    net: f64,
    pb: f64,
    hold_up: i64,
    hold_dn: i64,
    inside: bool,
    bbr: f64,
    from_open: f64,
}

/// Python 3.12+ sum() (Neumaier 보정 합)
fn psum(xs: impl IntoIterator<Item = f64>) -> f64 {
    crate::live::fsum(xs)
}

fn bbw(cl: &[f64], i: usize) -> Option<f64> {
    if i < 19 {
        return None;
    }
    let w = &cl[i - 19..=i];
    let m = psum(w.iter().copied()) / 20.0;
    if m == 0.0 {
        return None;
    }
    let sd = crate::pyfmt::pypow(psum(w.iter().map(|x| crate::pyfmt::pypow(x - m, 2.0))) / 20.0, 0.5);
    Some(4.0 * sd / m)
}

fn median(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = s.len();
    if n % 2 == 1 { s[n / 2] } else { (s[n / 2 - 1] + s[n / 2]) / 2.0 }
}

fn metrics(cs: &[C], i: usize, tf: &str, k: f64, bx: Option<(f64, f64)>, s_open: Option<f64>) -> Option<M> {
    let cl: Vec<f64> = cs.iter().map(|x| x.c).collect();
    metrics_cl(cs, &cl, i, tf, k, bx, s_open)
}

/// metrics - 종가 목록을 미리 만들어 둔 것 (과거 통계에서 봉마다 다시 만들지 않게)
fn metrics_cl(cs: &[C], cl: &[f64], i: usize, tf: &str, k: f64, bx: Option<(f64, f64)>, s_open: Option<f64>) -> Option<M> {
    let n = look(tf);
    if i < n || !(k > 0.0) {
        return None;
    }
    let net = cl[i] - cl[i - n];
    let p0 = psum((i - n + 1..=i).map(|j| (cl[j] - cl[j - 1]).abs()));
    let path = if p0 != 0.0 { p0 } else { 1e-12 };
    let er = net.abs() / path;
    let up = net >= 0.0;
    let win = &cs[i - n + 1..=i];
    let pb = (if up { win.iter().map(|x| x.h).fold(f64::NEG_INFINITY, f64::max) - cl[i] } else { cl[i] - win.iter().map(|x| x.l).fold(f64::INFINITY, f64::min) }) / k;
    let (mut hold_up, mut hold_dn, mut inside) = (0, 0, true);
    if let Some((lo, hi)) = bx {
        let stop = (i as i64 - n as i64).max(-1);
        let mut j = i as i64;
        while j > stop {
            if cl[j as usize] > hi + 0.25 * k { hold_up += 1; } else { break; }
            j -= 1;
        }
        let mut j = i as i64;
        while j > stop {
            if cl[j as usize] < lo - 0.25 * k { hold_dn += 1; } else { break; }
            j -= 1;
        }
        inside = win.iter().all(|x| lo - k <= x.l && x.h <= hi + k);
    }
    let from = 19.max(i as i64 - 99) as usize;
    let bw: Vec<f64> = (from..=i).filter_map(|j| bbw(&cl, j)).filter(|x| *x != 0.0).collect();
    let bbr = if bw.len() >= 20 && median(&bw) != 0.0 { bw.last().unwrap() / median(&bw) } else { 1.0 };
    let from_open = match s_open { Some(s) if s != 0.0 => (cl[i] - s) / k, _ => 0.0 };
    Some(M { er, net: net / k, pb, hold_up, hold_dn, inside, bbr, from_open })
}

fn classify(m: Option<&M>, p: Sens) -> &'static str {
    let Some(m) = m else { return "mixed" };
    for (d, sgn, hold) in [("up", 1.0, m.hold_up), ("down", -1.0, m.hold_dn)] {
        if sgn * m.net >= p.net && m.er >= p.er && m.pb <= p.pb && (hold >= p.hold || sgn * m.net >= p.net + 1.0) {
            return d;
        }
    }
    if m.bbr >= 1.6 && m.er < p.er {
        return "vol";
    }
    if m.er < 0.3 && m.bbr < 1.2 && m.inside {
        return "range";
    }
    if m.bbr < 0.7 {
        return "quiet";
    }
    "mixed"
}

struct Row {
    t: i64,
    raw: &'static str,
    state: &'static str,
    since: Option<i64>,
    m: Option<M>,
}

fn run_states(cs: &[C], tf: &str, k: f64, bx: Option<(f64, f64)>, so: Option<f64>, p: Sens, start: usize) -> Vec<Row> {
    let cl: Vec<f64> = cs.iter().map(|x| x.c).collect();
    let mut out = vec![];
    let (mut state, mut cand, mut cnt): (&'static str, Option<&'static str>, i64) = ("mixed", None, 0);
    let mut since: Option<i64> = None;
    for i in start..cs.len() {
        let m = metrics_cl(cs, &cl, i, tf, k, bx, so);
        let raw = classify(m.as_ref(), p);
        if raw == state {
            cand = None;
            cnt = 0;
        } else if Some(raw) == cand {
            cnt += 1;
        } else {
            cand = Some(raw);
            cnt = 1;
        }
        if let Some(cd) = cand {
            if cnt >= p.confirm {
                state = cd;
                since = Some(cs[i].t);
                cand = None;
                cnt = 0;
            }
        }
        out.push(Row { t: cs[i].t, raw, state, since, m });
    }
    out
}

fn state_name(st: &str) -> (&'static str, &'static str) {
    match st {
        "up" => ("↗", "상승 추세"), "down" => ("↘", "하락 추세"), "vol" => ("⚡", "변동성 확대"),
        "range" => ("↔", "횡보"), "quiet" => ("💤", "응축"), _ => ("·", "혼조"),
    }
}

fn describe(st: &str, m: Option<&M>) -> (String, String) {
    let (icon, mut name) = (state_name(st).0, state_name(st).1.to_string());
    if (st == "up" || st == "down") && m.is_some() {
        let stage = if m.unwrap().from_open.abs() < ONEWAY_K { "초입" } else { "진행 중" };
        name = format!("{name} {stage}");
    }
    let Some(m) = m else { return (format!("{icon} {name}"), "봉이 아직 모자라요".into()) };
    let mut why = vec![format!("효율 {:.2}", m.er), format!("순이동 {:+.1}K", m.net), format!("되돌림 {:.1}K", m.pb), format!("BB 폭 ×{:.1}", m.bbr),
                       format!("장 시작가 대비 {:+.1}K", m.from_open)];
    if m.hold_up != 0 {
        why.push(format!("시가박스 위 {}봉", m.hold_up));
    } else if m.hold_dn != 0 {
        why.push(format!("시가박스 아래 {}봉", m.hold_dn));
    }
    (format!("{icon} {name}"), why.join(" · "))
}

struct TfRes {
    raw: Option<&'static str>,
    since: Option<i64>,
    t: Option<i64>,
    k: Option<f64>,
    state: Option<&'static str>,
    name: String,
    why: String,
    m: Option<M>,
    elapsed: Option<i64>,
}

struct GRes {
    sid: &'static str,
    opened: String,
    session: &'static str,
    tfs: Vec<(String, TfRes)>,
}

fn kst_iso(t: i64) -> String {
    let x = t + 9 * 3600;
    let (y, m, d) = crate::lock::civil_from_days(x.div_euclid(86400));
    let r = x.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}+09:00", r / 3600, r % 3600 / 60, r % 60)
}

async fn measure(http: &reqwest::Client, aid: i64, group: &str, p: Sens, now: f64) -> Option<GRes> {
    measure_x(http, aid, group, p, now, false).await.ok()?
}

/// strict = 봉을 못 받으면 Err (Python 은 예외 → 오류 글)
async fn measure_x(http: &reqwest::Client, aid: i64, group: &str, p: Sens, now: f64, strict: bool) -> Result<Option<GRes>, ()> {
    let Some(sid) = sess::current_session(now) else { return Ok(None) };
    let Some(opened) = sess::session_open(sid, now) else { return Ok(None) };
    let ks = crate::ow::ktrs_x(http, aid, group, sid, opened, now, strict).await?;
    let mut out = GRes { sid, opened: kst_iso(opened), session: sess::session_name(sid), tfs: vec![] };
    for tf in TFS {
        let Some(k) = ks.iter().find(|x| x.0 == tf).map(|x| x.1).filter(|x| *x != 0.0) else {
            out.tfs.push((tf.into(), TfRes { raw: None, since: None, t: None, k: None, state: None, name: "장 시작 봉 대기".into(), why: "이 장의 KTR 이 아직 안 정해졌어요".into(), m: None, elapsed: None }));
            continue;
        };
        let sec = sess::tf_min(tf) * 60;
        let raw = match sess::candles(http, aid, group, tf, (opened - sec * 130) as f64, now).await {
            Ok(v) => v,
            Err(_) if strict => return Err(()),
            Err(e) => {
                out.tfs.push((tf.into(), TfRes { raw: None, since: None, t: None, k: None, state: None, name: "봉 못 받음".into(), why: format!("MT5 봉을 받지 못했습니다: {e}"), m: None, elapsed: None }));
                continue;
            }
        };
        let cs: Vec<C> = raw.iter().filter(|x| x.c.is_some() && ((x.t + sec) as f64) <= now).map(|x| C { t: x.t, h: x.h, l: x.l, c: x.c.unwrap(), o: x.o }).collect();
        let i0 = (0..cs.len()).rev().find(|&i| cs[i].t <= opened && opened < cs[i].t + sec).or_else(|| cs.iter().position(|x| x.t >= opened));
        let Some(i0) = i0 else {
            out.tfs.push((tf.into(), TfRes { raw: None, since: None, t: None, k: None, state: None, name: "봉 대기".into(), why: "장 시작 봉이 아직 없어요".into(), m: None, elapsed: None }));
            continue;
        };
        let used: Vec<&C> = if sid == "asia" && i0 > 0 { cs[i0 - 1..=i0].iter().collect() } else { vec![&cs[i0]] };
        let bx = (used.iter().map(|x| x.l).fold(f64::INFINITY, f64::min), used.iter().map(|x| x.h).fold(f64::NEG_INFINITY, f64::max));
        let so = if i0 > 0 { Some(cs[i0 - 1].c) } else { Some(cs[i0].o.filter(|x| *x != 0.0).unwrap_or(cs[i0].c)) };
        let tr = run_states(&cs, tf, k, Some(bx), so, p, i0);
        let last = tr.last();
        let st = last.map(|r| r.state).unwrap_or("mixed");
        let (name, why) = describe(st, last.and_then(|r| r.m.as_ref()));
        out.tfs.push((tf.into(), TfRes { raw: last.map(|r| r.raw), since: last.and_then(|r| r.since), t: last.map(|r| r.t), k: Some(k), state: Some(st), name, why, m: last.and_then(|r| r.m), elapsed: Some(cs.len() as i64 - 1 - i0 as i64) }));
    }
    Ok(Some(out))
}

fn load_json(p: &Path) -> Value {
    std::fs::read(p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).unwrap_or(Value::Null)
}

fn r100(x: f64) -> i64 {
    crate::fx::py_round(x * 100.0)
}

fn pyv(v: &Value) -> String {
    match v {
        Value::Number(n) if n.is_f64() => crate::backup::py_float(n.as_f64().unwrap()),
        _ => crate::settings::py_str(v),
    }
}

/// stat_line - 그 성격이 과거에 어땠는지
fn stat_line(st: &Value, g: &str, tf: &str, sens: &str, state: Option<&str>) -> Option<String> {
    let Some(state) = state else { return Some(String::new()) };
    let a = &st["sig"][format!("{g}|{tf}|{sens}|{state}")];
    if !crate::pyfmt::truthy(Some(a)) || !crate::pyfmt::truthy(a.get("n")) {
        return Some(String::new());
    }
    let n = pyv(&a["n"]);
    let rng = match a.get("rng_med") { Some(v) if !v.is_null() => format!(" · 남은 장 폭 {}K", pyv(v)), _ => String::new() };
    let ok = a["ok"].as_f64();
    let bad = a["bad"].as_f64();
    if state == "up" || state == "down" {
        let (ok, bad) = (ok?, bad?);
        let k = ok + bad;
        return Some(format!("과거 {n}번: 그 방향 1K 먼저 {}% · 반대 1K 먼저 {}%{rng}", if k != 0.0 { r100(ok / k) } else { 0 }, if k != 0.0 { r100(bad / k) } else { 0 }));
    }
    if state == "range" {
        let (ok, bad) = (ok?, bad?);
        let k = ok + bad;
        return Some(format!("과거 {n}번: 다음 {}봉 ±1.5K 안 {}%{rng}", look(tf), if k != 0.0 { r100(ok / k) } else { 0 }));
    }
    Some(match a.get("rng_med") { Some(v) if !v.is_null() => format!("과거 {n}번: 남은 장 폭 {}K", pyv(v)), _ => String::new() })
}

fn brief_keys(m: &M) -> [&'static str; 3] {
    let er = if m.er >= 0.5 { "er:hi" } else if m.er >= 0.3 { "er:mid" } else { "er:lo" };
    let fo = m.from_open.abs();
    let fo = if fo >= 3.0 { "fo:3+" } else if fo >= 2.0 { "fo:2" } else if fo >= 1.0 { "fo:1" } else { "fo:0" };
    let bb = if m.bbr < 0.8 { "bb:sq" } else if m.bbr >= 1.8 { "bb:wide" } else { "bb:mid" };
    [er, fo, bb]
}

fn brief_kr(k: &str) -> &'static str {
    match k {
        "er:hi" => "한쪽으로 깔끔하게 (효율 0.5 이상)", "er:mid" => "조금 한쪽 (효율 0.3~0.5)", "er:lo" => "지그재그 (효율 0.3 미만)",
        "fo:3+" => "장 시작가에서 3K 넘게", "fo:2" => "장 시작가에서 2~3K", "fo:1" => "장 시작가에서 1~2K", "fo:0" => "장 시작가 근처 (1K 안)",
        "bb:sq" => "BB 폭 응축", "bb:mid" => "BB 폭 보통", _ => "BB 폭 이미 확대",
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

pub(crate) fn glabel(st: &Value, g: &str) -> String {
    crate::views::glabel_pub(st, g).map(|v| crate::settings::py_str(&v)).unwrap_or_else(|| g.to_string())
}

fn brief_text(stg: &Value, g: &str, r: &GRes, stats: &Value) -> Option<String> {
    let m = r.tfs.iter().find(|x| x.0 == "5m").and_then(|x| x.1.m);
    let mut l = vec![format!("🧭 <b>{} {} 1시간 뒤 장 성격</b>", esc(&glabel(stg, g)), r.session)];
    for tf in TFS {
        let name = r.tfs.iter().find(|x| x.0 == tf).map(|x| x.1.name.clone()).unwrap_or_else(|| "-".into());
        l.push(format!("· {}: <b>{}</b>", tf_kr(tf), esc(&name)));
    }
    if let Some(m) = m {
        l.push(String::new());
        l.push("<b>과거 이런 1시간 뒤엔</b> (남은 장 폭 중간값 · 4K 이상 간 비율 · 지금 방향으로 장 끝까지 평균)".into());
        for key in brief_keys(&m) {
            let b = &stats["brief"][format!("{g}|{key}")];
            if crate::pyfmt::truthy(Some(b)) && b["n"].as_f64()? >= 8.0 {
                l.push(format!("· {}: {}K · {}% · {:+.2}K (n={})", brief_kr(key), pyv(&b["rng_med"]), pyv(&b["big"]), b["cont"].as_f64()?, pyv(&b["n"])));
            }
        }
    }
    l.push("\n<i>방향 예측이 아니라 장의 모습이에요 - /장성격</i>".into());
    Some(l.join("\n"))
}

fn manual_name(s: &str) -> String {
    match s {
        "up" => "↗ 상승 추세", "down" => "↘ 하락 추세", "range" => "↔ 횡보", "vol" => "⚡ 변동성 확대", "quiet" => "💤 응축", "none" => "판단 지우기",
        o => return o.to_string(),
    }.to_string()
}

async fn send(nc: &crate::notify::Ctx<'_>, st: &Value, token: &str, main: &str, text: &str) {
    let Some(lv) = crate::notify::level_of(st, Some("regime")) else { return };
    let text = match lv.as_str() {
        "urgent" => {
            let (first, rest) = match text.split_once('\n') { Some((a, b)) => (a, Some(b)), None => (text, None) };
            format!("<b>🔴🔴🔴 긴급 🔴🔴🔴</b>\n{first}\n━━━━━━━━━━━━━━{}", rest.map(|r| format!("\n{r}")).unwrap_or_default())
        }
        "high" => format!("🟠 <b>중요</b> · {text}"),
        "off" => return,
        _ => text.to_string(),
    };
    if token.is_empty() || main.is_empty() {
        return;
    }
    let Some(cid) = crate::notify::rooms_to(st, "regime", main) else { return };
    let mut body = json!({"chat_id": cid, "text": text, "parse_mode": "HTML", "disable_web_page_preview": true});
    if lv == "quiet" {
        body["disable_notification"] = json!(true);
    }
    crate::notify::call(nc, token, "sendMessage", &body).await;
}

fn first_lock_account(data: &Path) -> Option<i64> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    c.query_row("SELECT id FROM accounts WHERE lock_enabled = 1 ORDER BY id LIMIT 1", [], |r| r.get::<_, i64>(0)).ok()
}

const MODES: [(&str, &str); 4] = [("board", "상태판만 (알림 없음)"), ("signal", "신호 알림"), ("brief", "장 시작 1시간 뒤 브리핑"), ("both", "신호 + 브리핑")];
const HELP: &str = "<i>/장성격 나스닥 횡보 [메모] - 내 판단 넣기 (상승 · 하락 · 횡보 · 확대 · 응축 · 지우기)\n/장성격 켜기 · 끄기 - 알림\n/장성격 방식 상태판 | 신호 | 브리핑 | 둘다\n/장성격 민감도 빠르게 | 균형 | 정확하게 | 직접\n/장성격 직접 효율 0.5 순이동 1.8 되돌림 0.8 박스 2 확인 2\n/장성격 시간봉 5m 10m 1h (알림 볼 시간봉)\n/장성격 기록 - 내 판단 기록</i>";

/// 텔레그램 /장성격 (인자 없이) - 상태판 (regime.cmd 의 보기) · 시세 못 받으면 None → Python
pub async fn cmd_view(data: &Path, http: &reqwest::Client, now: f64) -> Option<String> {
    let st = crate::settings::get(data).ok()?;
    let c = cfg(&st)?;
    let mode = MODES.iter().find(|x| x.0 == c.mode).map(|x| x.1).unwrap_or("");
    let mut l = vec![format!("🧭 <b>장 성격</b> · 알림 {} · {mode} · 민감도 {}", if c.enabled { "켜짐" } else { "꺼짐" }, sens_kr(&c.sens))];
    let groups = if c.groups.is_empty() { vec!["nasdaq".to_string(), "gold".to_string()] } else { c.groups.clone() };
    match first_lock_account(data) {
        None => l.push("⚠️ 잠금을 켠 계좌가 없어 시세를 못 받아요".into()),
        Some(aid) => {
            let p = sens_of(&c.sens, c.custom);
            let stats = match load_json(&data.join("regime_stats.json")) { v @ Value::Object(_) => v, _ => json!({}) };
            let man = match load_json(&data.join("regime_manual.json")) { Value::Object(m) => m.get("current").cloned().unwrap_or(json!({})), _ => json!({}) };
            for g in &groups {
                let r = tokio::time::timeout(std::time::Duration::from_secs(25), measure(http, aid, g, p, now)).await.ok()??;
                l.push(format!("\n<b>{}</b> {}", esc(&glabel(&st, g)), esc(r.session)));
                for tf in TFS {
                    let x = r.tfs.iter().find(|y| y.0 == tf).map(|y| &y.1)?;
                    let stat = stat_line(&stats, g, tf, &c.sens, x.state)?;
                    l.push(format!("· {}: <b>{}</b>{}", tf_kr(tf), esc(&x.name), if stat.is_empty() { String::new() } else { format!("\n   {}", esc(&stat)) }));
                }
                let m = &man[g.as_str()];
                if crate::pyfmt::truthy(Some(m)) {
                    let t = m.get("t")?.as_f64()?.floor() as i64 + 9 * 3600;
                    let (_, mo, d) = crate::lock::civil_from_days(t.div_euclid(86400));
                    let r_ = t.rem_euclid(86400);
                    let note = match m.get("note") { Some(Value::String(n)) if !n.is_empty() => format!(" - {}", esc(n)), Some(v) if crate::pyfmt::truthy(Some(v)) => return None, _ => String::new() };
                    l.push(format!("✍️ 내 판단: {} ({mo:02}/{d:02} {:02}:{:02}){note}", esc(&manual_name(&crate::settings::py_str(&m["state"]))), r_ / 3600, r_ % 3600 / 60));
                }
            }
        }
    }
    l.push(format!("\n{HELP}"));
    Some(l.join("\n"))
}

pub fn reset() {
    *LAST.lock().unwrap() = None;
    *BRIEF_DONE.lock().unwrap() = None;
}

pub async fn check_once(data: &Path, http: &reqwest::Client, py: &str, now: f64, wall: f64) {
    let nc = crate::notify::Ctx { data, http, py };
    let Some((st, token, main)) = crate::notify::tg(&nc) else { return };
    let Some(c) = cfg(&st) else { return };
    if !c.enabled || c.mode == "board" {
        return;
    }
    let p = sens_of(&c.sens, c.custom);
    let groups = if c.groups.is_empty() { vec!["nasdaq".to_string(), "gold".to_string()] } else { c.groups.clone() };
    let Some(aid) = first_lock_account(data) else { return };
    let stats = match load_json(&data.join("regime_stats.json")) { v @ Value::Object(_) => v, _ => json!({}) };
    let man = match load_json(&data.join("regime_manual.json")) { Value::Object(m) => m.get("current").cloned().unwrap_or(json!({})), _ => json!({}) };
    for g in &groups {
        let Ok(Some(r)) = tokio::time::timeout(std::time::Duration::from_secs(25), measure(http, aid, g, p, now)).await else { continue };
        if c.mode == "signal" || c.mode == "both" {
            for tf in &c.tfs {
                let Some(x) = r.tfs.iter().find(|y| &y.0 == tf).map(|y| &y.1) else { continue };
                let Some(s_) = x.state.filter(|s| *s != "mixed") else { continue };
                let key = (g.clone(), tf.clone());
                let old = LAST.lock().unwrap().get_or_insert_with(HashMap::new).get(&key).cloned();
                let Some(old) = old else {
                    LAST.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, (s_.to_string(), wall));
                    continue;
                };
                if old.0 == s_ || wall - old.1 < SIG_GAP {
                    if old.0 != s_ {
                        LAST.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, (s_.to_string(), old.1));
                    }
                    continue;
                }
                LAST.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, (s_.to_string(), wall));
                let Some(stat) = stat_line(&stats, g, tf, &c.sens, Some(s_)) else { continue };
                let m = &man[g.as_str()];
                let man_line = if crate::pyfmt::truthy(Some(m)) {
                    format!("\n✍️ 내 판단: {}", esc(&manual_name(&crate::settings::py_str(&m["state"]))))
                } else { String::new() };
                let text = format!("🧭 <b>{} {}: {}</b>\n{}{}{}\n<i>민감도 {} · 방향 예측이 아니라 지금까지의 모습이에요</i>",
                    esc(&glabel(&st, g)), tf_kr(tf), esc(&x.name), esc(&x.why),
                    if stat.is_empty() { String::new() } else { format!("\n📊 {}", esc(&stat)) }, man_line, sens_kr(&c.sens));
                send(&nc, &st, &token, &main, &text).await;
            }
        }
        if c.mode == "brief" || c.mode == "both" {
            let el = r.tfs.iter().find(|y| y.0 == "5m").and_then(|y| y.1.elapsed).unwrap_or(0);
            let key = (g.clone(), r.opened.clone());
            let done = BRIEF_DONE.lock().unwrap().get_or_insert_with(HashSet::new).contains(&key);
            if !done && el >= 12 {
                BRIEF_DONE.lock().unwrap().get_or_insert_with(HashSet::new).insert(key);
                if el <= 18 {
                    if let Some(t) = brief_text(&st, g, &r, &stats) {
                        send(&nc, &st, &token, &main, &t).await;
                    }
                }
            }
        }
    }
    let old = kst_iso(now as i64 - 2 * 86400);
    BRIEF_DONE.lock().unwrap().get_or_insert_with(HashSet::new).retain(|k| k.1.as_str() >= old.as_str());
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_regime.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_RG_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(60))).await;
    loop {
        let n = now_s();
        check_once(&data, &http, &py, n, n).await;
        tokio::time::sleep(std::time::Duration::from_secs(LOOP_SEC)).await;
    }
}

fn m_json(m: &M) -> Value {
    json!({"er": m.er, "net": m.net, "pb": m.pb, "hold_up": m.hold_up, "hold_dn": m.hold_dn, "inside": m.inside, "bbr": m.bbr, "from_open": m.from_open})
}

/// 웹 GET /live/regime (regime.board) - 봉을 못 받으면 None → Python
pub async fn board(data: &Path, http: &reqwest::Client, now: f64) -> Option<Value> {
    let st = crate::settings::get(data).ok()?;
    let c = cfg(&st)?;
    let cu = c.custom;
    let cj = json!({"enabled": c.enabled, "mode": c.mode, "groups": c.groups, "tfs": c.tfs, "sens": c.sens,
                    "custom": {"er": cu.er, "net": cu.net, "pb": cu.pb, "hold": cu.hold, "confirm": cu.confirm}});
    let mut res = json!({"cfg": cj, "modes": Map::from_iter(MODES.iter().map(|(k, v)| (k.to_string(), json!(v)))),
                         "sens_list": {"fast": "빠르게", "bal": "균형", "acc": "정확하게", "custom": "직접 설정"},
                         "states": {"up": ["↗", "상승 추세"], "down": ["↘", "하락 추세"], "vol": ["⚡", "변동성 확대"], "range": ["↔", "횡보"], "quiet": ["💤", "응축"], "mixed": ["·", "혼조"]},
                         "tf_kr": {"5m": "5분", "10m": "10분", "1h": "1시간"}, "groups": {}});
    let groups = if c.groups.is_empty() { vec!["nasdaq".to_string(), "gold".to_string()] } else { c.groups.clone() };
    let Some(aid) = first_lock_account(data) else {
        res["error"] = json!("잠금을 켠 계좌가 없어 시세를 못 받아요");
        return Some(res);
    };
    let p = sens_of(&c.sens, c.custom);
    let stats = match load_json(&data.join("regime_stats.json")) { v @ Value::Object(_) => v, _ => json!({}) };
    let man = match load_json(&data.join("regime_manual.json")) { Value::Object(m) => m.get("current").cloned().unwrap_or(json!({})), _ => json!({}) };
    let mut gm = Map::new();
    for g in &groups {
        let lab = rg_label(&st, g);
        let r = match tokio::time::timeout(std::time::Duration::from_secs(25), measure_x(http, aid, g, p, now, true)).await {
            Ok(Ok(Some(r))) => r,
            _ => {   // Python 은 그 종목만 {error, tfs: {}} (board 의 except)
                gm.insert(g.clone(), json!({"label": lab, "error": "시세를 받지 못했어요", "tfs": {}, "manual": man.get(g.as_str()).cloned().unwrap_or(Value::Null)}));
                continue;
            }
        };
        let mut tm = Map::new();
        for (tf, x) in &r.tfs {
            let mut v = match x.state {
                None => json!({"state": null, "name": x.name, "why": x.why}),
                Some(s) => json!({"state": s, "raw": x.raw, "since": x.since, "t": x.t, "name": x.name, "why": x.why, "K": x.k,
                                  "m": x.m.as_ref().map(m_json), "elapsed": x.elapsed}),
            };
            v["stat"] = json!(stat_line(&stats, g, tf, &c.sens, x.state)?);
            tm.insert(tf.clone(), v);
        }
        let mg = man.get(g.as_str()).cloned().unwrap_or(Value::Null);
        gm.insert(g.clone(), json!({"label": lab, "sid": r.sid, "session": r.session, "opened": r.opened, "tfs": tm, "manual": mg}));
    }
    res["groups"] = Value::Object(gm);
    Some(res)
}

// ── 🧭 웹 설정 · 내 판단 (live_router regime_cfg · regime_manual) ──

/// regime.cfg() 모양 그대로
pub fn cfg_json(st: &Value) -> Option<Value> {
    if let Some(Value::Object(r)) = st.get("regime") {
        if ["sens", "mode"].iter().any(|k| matches!(r.get(*k), Some(Value::Array(_)) | Some(Value::Object(_)))) {
            return None;                                   // Python 은 TypeError (unhashable)
        }
    }
    let c = cfg(st)?;
    let cu = c.custom;
    Some(json!({"enabled": c.enabled, "mode": c.mode, "groups": c.groups, "tfs": c.tfs, "sens": c.sens,
                "custom": {"er": cu.er, "net": cu.net, "pb": cu.pb, "hold": cu.hold, "confirm": cu.confirm}}))
}

const CFG_KEYS: [&str; 6] = ["enabled", "mode", "groups", "tfs", "sens", "custom"];

/// PUT /live/regime/cfg - None = Python 에게 (아무것도 안 바꿈)
pub fn save_cfg(data: &Path, body: &Value) -> Option<Value> {
    let b = match body { Value::Object(m) => m.clone(), v if !crate::pyfmt::truthy(Some(v)) => Map::new(), _ => return None };
    let st = crate::settings::get(data).ok()?;
    let mut cur = cfg_json(&st)?;
    let mut dirty = false;
    for (k, v) in b.iter().filter(|(k, _)| CFG_KEYS.contains(&k.as_str())) {
        if k == "custom" && v.is_object() {
            let mut m = cur["custom"].as_object()?.clone();
            for (a, x) in v.as_object()? {
                m.insert(a.clone(), x.clone());
            }
            cur["custom"] = Value::Object(m);
            dirty = true;
        } else {
            cur[k.as_str()] = v.clone();
        }
    }
    crate::settings::update(data, &json!({"regime": cur}), false, None).ok()?;
    if dirty {
        let _ = std::fs::write(data.join("regime_stats.dirty"), "");   // 과거 통계 다시 (Python stats_loop 가 봄)
    }
    cfg_json(&crate::settings::get(data).ok()?)
}

pub enum Manual {
    Ok(Value),
    Bad,        // 400 "종목 · 판단을 확인하세요"
    Py,
}

const MANUAL_STATES: [&str; 6] = ["up", "down", "range", "vol", "quiet", "none"];

/// PUT /live/regime/manual {group, state, note}
pub async fn manual_put(data: &Path, http: &reqwest::Client, body: &Value, now: f64) -> Manual {
    let Value::Object(b) = body else { return Manual::Py };
    let s = |k: &str| -> Option<String> { match b.get(k) { Some(v) if crate::pyfmt::truthy(Some(v)) => match v { Value::String(x) => Some(x.clone()), Value::Number(_) | Value::Bool(_) => Some(crate::settings::py_str(v)), _ => None }, _ => Some(String::new()) } };
    let (Some(g), Some(stt), Some(note)) = (s("group"), s("state"), s("note")) else { return Manual::Py };
    if !MANUAL_STATES.contains(&stt.as_str()) || g.is_empty() {
        return Manual::Bad;
    }
    let Ok(st) = crate::settings::get(data) else { return Manual::Py };
    let Some(c) = cfg(&st) else { return Manual::Py };
    if cfg_json(&st).is_none() {
        return Manual::Py;
    }
    // 그 순간 자동 판단 (나중에 비교)
    let mut auto = Map::new();
    if let Some(aid) = first_lock_account(data) {
        let p = sens_of(&c.sens, c.custom);
        match tokio::time::timeout(std::time::Duration::from_secs(25), measure_x(http, aid, &g, p, now, true)).await {
            Ok(Ok(Some(r))) => for (tf, x) in &r.tfs {
                auto.insert(tf.clone(), match x.state { Some(s) => json!(s), None => Value::Null });
            },
            _ => {}                                    // 자동 판단을 못 재도 내 판단은 저장 (Python board 도 빈 tfs)
        }
    }
    let auto_s = crate::py_dumps(&Value::Object(auto));
    let path = data.join("regime_manual.json");
    let _g = MAN_LOCK.lock().await;
    let mut d = match std::fs::read(&path) {
        Err(_) => json!({"current": {}, "log": []}),
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) { Ok(v @ Value::Object(_)) => v, Ok(_) => return Manual::Py, Err(_) => json!({"current": {}, "log": []}) },
    };
    let dm = d.as_object_mut().unwrap();
    dm.entry("current").or_insert(json!({}));
    dm.entry("log").or_insert(json!([]));
    if !dm["current"].is_object() || !dm["log"].is_array() {
        return Manual::Py;
    }
    let note: String = note.chars().take(200).collect();
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    if stt == "none" {
        dm["current"].as_object_mut().unwrap().shift_remove(&g);
    } else {
        dm["current"][g.as_str()] = json!({"state": stt, "note": note, "t": t, "auto": auto_s});
    }
    let log = dm["log"].as_array_mut().unwrap();
    log.push(json!({"group": g, "state": stt, "note": note, "t": t, "auto": auto_s}));
    let n = log.len();
    if n > 500 {
        log.drain(..n - 500);
    }
    let tmp = data.join("regime_manual.json.tmp");
    if std::fs::write(&tmp, crate::py_dumps(&d)).is_err() || std::fs::rename(&tmp, &path).is_err() {
        return Manual::Py;
    }
    Manual::Ok(d["current"].get(g.as_str()).cloned().unwrap_or(json!({})))
}

/// 종목 이름 (_glabel)
fn rg_label(st: &Value, g: &str) -> Value {
    match &st.get("symbols") {
            _ => {
                let custom = match st.get("symbols") {
                    Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|x| x.is_object() && crate::pyfmt::truthy(x.get("key")) && crate::pyfmt::truthy(x.get("names"))) => Some(a.clone()),
                    _ => None,
                };
                match custom {
                    Some(a) => match a.iter().find(|x| x["key"].as_str() == Some(g)) { Some(x) => x.get("label").cloned().unwrap_or(json!(g)), None => json!(g) },
                    None => json!(match g { "gold" => "골드", "nasdaq" => "나스닥", "oil" => "오일", "btc" => "비트", o => o }),
                }
            }
        }
}

static MAN_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 🦀 Python 서버 없이 켰을 때 (main.rs nopy) - services/regime.py stats_loop 와 같음:
/// 켜고 2분 뒤부터 10분마다, regime_stats.dirty 가 있거나 하루가 지났으면 `python -m services.regime` 을 따로 돌림
pub async fn stats_loop(data: PathBuf) {
    tokio::time::sleep(std::time::Duration::from_secs(120)).await;
    let mut dirty = false;
    loop {
        let flag = data.join("regime_stats.dirty");
        if flag.exists() {
            dirty = true;
            let _ = std::fs::remove_file(&flag);
        }
        let at = load_json(&data.join("regime_stats.json")).get("at").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        if dirty || now - at > 24.0 * 3600.0 {
            dirty = false;
            if !data.join("rust_regime_stats.off").exists() {
                // 🦀 Rust 가 직접 (stats_compute) - 끄면 예전처럼 python -m services.regime
                let t0 = std::time::Instant::now();
                let d = data.clone();
                let ok = tokio::task::spawn_blocking(move || stats_write(&d)).await.unwrap_or(false);
                println!("[regime] 과거 통계 다시 구함 (Rust · {} · {}초)", if ok { "끝" } else { "실패" }, t0.elapsed().as_secs());
                tokio::time::sleep(std::time::Duration::from_secs(600)).await;
                continue;
            }
            match crate::acct::python() {
                Some(py) => {
                    let t0 = std::time::Instant::now();
                    let r = tokio::task::spawn_blocking(move || {
                        let mut c = std::process::Command::new(py);
                        c.args(["-m", "services.regime"]).stdin(std::process::Stdio::null());
                        #[cfg(windows)]
                        {
                            use std::os::windows::process::CommandExt;
                            c.creation_flags(0x0000_4000);      // 낮은 우선순위 (BELOW_NORMAL) - 서버 응답이 느려지지 않게
                        }
                        c.status()
                    }).await;
                    match r {
                        Ok(Ok(st)) => println!("[regime] 과거 통계 다시 구함 (끝 코드 {:?} · {}초)", st.code(), t0.elapsed().as_secs()),
                        Ok(Err(e)) => println!("[regime] 과거 통계 실패: {e}"),
                        Err(e) => println!("[regime] 과거 통계 실패: {e}"),
                    }
                }
                None => println!("[regime] 과거 통계 - Python 위치를 몰라 건너뜀"),
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(600)).await;
    }
}

// ══ 과거 통계 (services/regime.py stats_compute · stats_write) - data/analysis.db 1분봉으로 ══════════════════

fn r1(x: f64) -> f64 {
    format!("{x:.1}").parse().unwrap_or(x)
}

fn r2(x: f64) -> f64 {
    format!("{x:.2}").parse().unwrap_or(x)
}

fn agg(raw: &[(i64, f64, f64, f64)], mins: i64) -> Vec<C> {
    let sec = mins * 60;
    let mut out: std::collections::BTreeMap<i64, C> = std::collections::BTreeMap::new();
    for &(t, h, l, c) in raw {
        let k = t.div_euclid(sec) * sec;
        match out.get_mut(&k) {
            None => { out.insert(k, C { t: k, h, l, c, o: None }); }
            Some(b) => {
                if h > b.h { b.h = h; }
                if l < b.l { b.l = l; }
                b.c = c;
            }
        }
    }
    out.into_values().collect()
}

/// stats_compute - 성격이 바뀐 순간마다 그 뒤 어떻게 됐는지 · 장 시작 1시간 뒤 모습별
pub fn stats_compute(data: &Path) -> Option<Value> {
    let st = crate::settings::get(data).ok()?;
    let con = rusqlite::Connection::open(data.join("analysis.db")).ok()?;
    con.busy_timeout(std::time::Duration::from_secs(30)).ok()?;
    let syms: Vec<String> = {
        let mut q = con.prepare("SELECT symbol, COUNT(*) n FROM bars GROUP BY symbol HAVING n > 20000").ok()?;
        let v = q.query_map([], |r| r.get::<_, String>(0)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
        v
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let (mut sig, mut brief) = (Map::new(), Map::new());
    let default_custom = sens_of("bal", Sens { er: 0.5, net: 1.8, pb: 0.8, hold: 2, confirm: 2 });
    for sym in syms {
        let Some(g) = crate::syms::group_of(&st, &sym) else { continue };
        let raw: Vec<(i64, f64, f64, f64)> = {
            let mut q = con.prepare("SELECT t, h, l, c FROM bars WHERE symbol=? ORDER BY t").ok()?;
            let v = q.query_map([&sym], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?, r.get::<_, f64>(2)?, r.get::<_, f64>(3)?))).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
            v
        };
        for (tf, mins) in [("5m", 5i64), ("10m", 10), ("1h", 60)] {
            let cs = agg(&raw, mins);
            let cl: Vec<f64> = cs.iter().map(|x| x.c).collect();
            let idx: HashMap<i64, usize> = cs.iter().enumerate().map(|(i, c)| (c.t, i)).collect();
            let sec = mins * 60;
            let mut ks: Vec<(i64, f64)> = {
                let mut q = con.prepare("SELECT open_ts, ktr FROM ktr WHERE symbol=? AND tf=? AND ktr>0").ok()?;
                let v = q.query_map(rusqlite::params![format!("group:{g}"), tf], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
                v
            };
            ks.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)));
            let lk = look(tf);
            // 장마다 (i0, i1, K) - 맞는 장만
            let mut sess: Vec<(usize, usize, f64)> = vec![];
            for (j, &(ot, k)) in ks.iter().enumerate() {
                let end = (if j + 1 < ks.len() { ks[j + 1].0 } else { ot + 8 * 3600 }).min(ot + 12 * 3600);
                let ob = ot.div_euclid(sec) * sec;
                let Some(&i0) = idx.get(&ob) else { continue };
                if i0 < 120 {
                    continue;
                }
                let mut i1 = i0;
                while i1 + 1 < cs.len() && cs[i1 + 1].t < end {
                    i1 += 1;
                }
                sess.push((i0, i1, k));
            }
            for sens in ["fast", "bal", "acc", "custom"] {
                let p = sens_of(sens, default_custom);
                let mut acc: Vec<(&'static str, i64, i64, i64, Vec<f64>)> = vec![];
                for &(i0, i1, k) in &sess {
                    let bx = Some((cs[i0].l, cs[i0].h));
                    let so = Some(cs[i0 - 1].c);
                    let sub = &cs[..=i1];
                    // run(cs[:i1+1], …, start=i0)
                    let (mut state, mut cand, mut cnt): (&'static str, Option<&'static str>, i64) = ("mixed", None, 0);
                    let mut prev = "mixed";
                    for i in i0..sub.len() {
                        let m = metrics_cl(sub, &cl[..=i1], i, tf, k, bx, so);
                        let rawst = classify(m.as_ref(), p);
                        if rawst == state {
                            cand = None;
                            cnt = 0;
                        } else if Some(rawst) == cand {
                            cnt += 1;
                        } else {
                            cand = Some(rawst);
                            cnt = 1;
                        }
                        if let Some(cd) = cand {
                            if cnt >= p.confirm {
                                state = cd;
                                cand = None;
                                cnt = 0;
                            }
                        }
                        let stt = state;
                        if stt != prev && m.is_some() {
                            let e = cs[i].c;
                            let pos = match acc.iter().position(|a| a.0 == stt) { Some(x) => x, None => { acc.push((stt, 0, 0, 0, vec![])); acc.len() - 1 } };
                            let a = &mut acc[pos];
                            a.1 += 1;
                            let fut = &cs[(i + 1).min(i1 + 1)..i1 + 1];
                            if !fut.is_empty() {
                                let hi = fut.iter().map(|b| b.h).fold(f64::NEG_INFINITY, f64::max);
                                let lo = fut.iter().map(|b| b.l).fold(f64::INFINITY, f64::min);
                                a.4.push((hi - lo) / k);
                            }
                            if stt == "up" || stt == "down" {
                                let sg = if stt == "up" { 1.0 } else { -1.0 };
                                let w = &cs[(i + 1).min(cs.len())..(i + 1 + 3 * lk).min(cs.len())];
                                for b in w {
                                    let fav = if sg > 0.0 { b.h - e } else { e - b.l };
                                    let adv = if sg > 0.0 { e - b.l } else { b.h - e };
                                    if adv >= k {
                                        a.3 += 1;
                                        break;
                                    }
                                    if fav >= k {
                                        a.2 += 1;
                                        break;
                                    }
                                }
                            } else if stt == "range" {
                                let fw = &cs[(i + 1).min(cs.len())..(i + 1 + lk).min(cs.len())];
                                if !fw.is_empty() {
                                    if fw.iter().all(|b| (b.h - e).abs() < 1.5 * k && (e - b.l).abs() < 1.5 * k) {
                                        a.2 += 1;
                                    } else {
                                        a.3 += 1;
                                    }
                                }
                            }
                        }
                        prev = stt;
                    }
                }
                for (stt, n, ok, bad, mut rg) in acc {
                    rg.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    let med = if rg.is_empty() { Value::Null } else { json!(r1(rg[rg.len() / 2])) };
                    sig.insert(format!("{g}|{tf}|{sens}|{stt}"), json!({"n": n, "ok": ok, "bad": bad, "rng_med": med}));
                }
            }
            if tf != "5m" {
                continue;
            }
            // 장 시작 1시간 뒤 모습별
            let mut buckets: Vec<(&'static str, i64, Vec<f64>, f64, i64)> = vec![];
            for &(i0, i1, k) in &sess {
                let i = i0 + 12;
                if (i1 as i64) - (i as i64) < 6 {
                    continue;
                }
                let Some(m) = metrics_cl(&cs, &cl, i, "5m", k, Some((cs[i0].l, cs[i0].h)), Some(cs[i0 - 1].c)) else { continue };
                let fut = &cs[i + 1..i1 + 1];
                let hi = fut.iter().map(|b| b.h).fold(f64::NEG_INFINITY, f64::max);
                let lo = fut.iter().map(|b| b.l).fold(f64::INFINITY, f64::min);
                let rng = (hi - lo) / k;
                let sg = if m.from_open >= 0.0 { 1.0 } else { -1.0 };
                let cont = (cs[i1].c - cs[i].c) * sg / k;
                for key in brief_keys(&m) {
                    let pos = match buckets.iter().position(|b| b.0 == key) { Some(x) => x, None => { buckets.push((key, 0, vec![], 0.0, 0)); buckets.len() - 1 } };
                    let b = &mut buckets[pos];
                    b.1 += 1;
                    b.2.push(rng);
                    b.3 += cont;
                    b.4 += (rng >= 4.0) as i64;
                }
            }
            for (key, n, mut rg, cont, big) in buckets {
                rg.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                brief.insert(format!("{g}|{key}"), json!({"n": n, "rng_med": r1(rg[rg.len() / 2]), "cont": r2(cont / n as f64),
                                                          "big": crate::fx::py_round(big as f64 / n as f64 * 100.0)}));
            }
        }
    }
    Some(json!({"at": now, "sig": sig, "brief": brief}))
}

/// stats_write - data/regime_stats.json
pub fn stats_write(data: &Path) -> bool {
    let Some(v) = stats_compute(data) else { return false };
    let tmp = data.join("regime_stats.json.tmp");
    std::fs::write(&tmp, crate::py_dumps(&v)).is_ok() && std::fs::rename(&tmp, data.join("regime_stats.json")).is_ok()
}
