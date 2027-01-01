//! 🎯 3분 · 5분 120이평 터치 알림 (services/ma_touch.py 와 같은 규칙 · 같은 글)
//!   15초마다: 골드 3분봉 · 나스닥 5분봉 (설정 ma_touch) - 정배열이면 120이평 = 매수 자리, 역배열이면 매도 자리
//!   ① 다가옴 (0.3칸 안) ② 터치 · 한 번 닿으면 0.5칸 넘게 벌어졌다 다시 올 때만 또
//!   ⚠️ 피해야 할 구간 (services/avoid_zone.py check) · 1시간 같은 방향만 · 새벽 2~8시 쉼
//!   /장기 명령 · 설정은 Python (services/ma_touch.py cmd) - 이 파일은 확인 · 알림만
//!   data/rust_ma_touch.off 가 있으면 안 함 (Python 이 계속)

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const REARM: f64 = 0.5;
const RECENT_X: i64 = 15;
const LOOP_SEC: u64 = 15;
const NBARS: i64 = 300;

static SENT: Mutex<Option<HashMap<(String, i64, &'static str), i64>>> = Mutex::new(None);
static AVOID: Mutex<Option<HashMap<(i64, String), (f64, Bars4)>>> = Mutex::new(None);

#[derive(Clone, Debug)]
pub struct Bar {
    pub t: i64,
    pub o: f64,
    pub h: f64,
    pub l: f64,
    pub c: f64,
}

#[derive(Clone)]
struct Bars4 {
    m5: Vec<Bar>,
    h1: Vec<Bar>,
    h2: Vec<Bar>,
    h4: Vec<Bar>,
}

fn kan(g: &str) -> Option<f64> {
    match g {
        "gold" => Some(10.0),
        "nasdaq" => Some(100.0),
        _ => None,
    }
}

fn tf_sec(tf: &str) -> Option<i64> {
    match tf {
        "M3" => Some(180),
        "M5" => Some(300),
        _ => None,
    }
}

fn tf_kr(tf: &str) -> &'static str {
    if tf == "M3" { "3분" } else { "5분" }
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

// ── 설정 (cfg) ──
#[derive(Clone, Debug)]
pub struct Cfg {
    enabled: bool,
    groups: Vec<String>,
    tf: Vec<(String, String)>,
    near: f64,
    stage: String,
    h1: bool,
    night: bool,
}

fn truthy(v: Option<&Value>) -> bool {
    crate::pyfmt::truthy(v)
}

/// None = 애매함 (Python 이 str() · float() 하는 모양) → 이번엔 쉼
pub fn cfg(st: &Value) -> Option<Cfg> {
    let raw = match st.get("ma_touch") {
        None => json!({}),
        Some(v) if !truthy(Some(v)) => json!({}),
        Some(v @ Value::Object(_)) => v.clone(),
        _ => return None,
    };
    let mut c = Cfg {
        enabled: raw.get("enabled").map(|v| truthy(Some(v))).unwrap_or(true),
        groups: vec!["gold".into(), "nasdaq".into()],
        tf: vec![("gold".into(), "M3".into()), ("nasdaq".into(), "M5".into())],
        near: 0.3,
        stage: "both".into(),
        h1: raw.get("h1").map(|v| truthy(Some(v))).unwrap_or(true),
        night: raw.get("night").map(|v| truthy(Some(v))).unwrap_or(true),
    };
    if let Some(Value::Array(a)) = raw.get("groups") {
        if !a.is_empty() {
            let mut g = vec![];
            for x in a {
                g.push(crate::settings::py_str(x));
            }
            g.truncate(6);
            c.groups = g;
        }
    }
    if let Some(Value::Object(m)) = raw.get("tf") {
        for (k, v) in m {
            if let Some(s) = v.as_str() {
                if tf_sec(s).is_some() {
                    match c.tf.iter_mut().find(|x| &x.0 == k) {
                        Some(x) => x.1 = s.to_string(),
                        None => c.tf.push((k.clone(), s.to_string())),
                    }
                }
            }
        }
    }
    match raw.get("near") {
        None => {}
        Some(Value::Number(n)) => c.near = n.as_f64()?.clamp(0.0, 2.0),
        Some(Value::Bool(b)) => c.near = (*b as i64 as f64).clamp(0.0, 2.0),
        Some(Value::Null) | Some(Value::Array(_)) | Some(Value::Object(_)) => {}
        Some(Value::String(t)) => {
            // float("0.5") - 단순한 숫자만 (그 밖은 Python 도 그대로 0.3 이거나 애매 → 0.3)
            let u = t.trim();
            if !u.is_empty() && u.chars().all(|ch| ch.is_ascii_digit() || ch == '.' || ch == '-' || ch == '+') {
                match u.parse::<f64>() {
                    Ok(v) => c.near = v.clamp(0.0, 2.0),
                    Err(_) => {}
                }
            } else if !u.is_empty() {
                return None;
            }
        }
    }
    if let Some(Value::String(s)) = raw.get("stage") {
        if s == "near" || s == "touch" || s == "both" {
            c.stage = s.clone();
        }
    }
    Some(c)
}

// ── 계산 (ma_touch.state · judge · h1_dir) ──
fn sma(xs: &[f64], n: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; xs.len()];
    let mut s = 0.0;
    for (i, x) in xs.iter().enumerate() {
        s += x;
        if i >= n {
            s -= xs[i - n];
        }
        if i + 1 >= n {
            out[i] = Some(s / n as f64);
        }
    }
    out
}

#[derive(Clone, Debug)]
pub struct State {
    al: i64,
    ma: f64,
    armed: bool,
    arm_t: i64,
    cross_ago: Option<i64>,
    touches: i64,
}

pub fn state(closed: &[Bar], kan: f64) -> Option<State> {
    if closed.len() < 122 {
        return None;
    }
    let cl: Vec<f64> = closed.iter().map(|b| b.c).collect();
    let (m20, m120) = (sma(&cl, 20), sma(&cl, 120));
    let mut armed = [true, true];                   // [매수(1), 매도(-1)]
    let mut arm_t = [closed[0].t, closed[0].t];
    let ix = |al: i64| if al > 0 { 0 } else { 1 };
    let mut touches = 0;
    let (mut last_al, mut cross_i): (Option<i64>, Option<usize>) = (None, None);
    for i in 120..closed.len() {
        let p = i - 1;
        let Some(m120p) = m120[p] else { continue };
        let al = if m20[p]? > m120p { 1 } else { -1 };
        if let Some(l) = last_al {
            if al != l {
                cross_i = Some(p);
                touches = 0;
            }
        }
        last_al = Some(al);
        let (b, ma) = (&closed[i], m120p);
        if (b.c - ma) * al as f64 > kan * REARM && !armed[ix(al)] {
            armed[ix(al)] = true;
            arm_t[ix(al)] = b.t;
        }
        let hit = if al > 0 { b.l <= ma } else { b.h >= ma };
        if hit {
            if armed[ix(al)] {
                touches += 1;
            }
            armed[ix(al)] = false;
        }
    }
    let n = closed.len() - 1;
    let al = if m20[n]? > m120[n]? { 1 } else { -1 };
    if let Some(l) = last_al {
        if al != l {
            cross_i = Some(n);
            touches = 0;
        }
    }
    Some(State { al, ma: m120[n]?, armed: armed[ix(al)], arm_t: arm_t[ix(al)], cross_ago: cross_i.map(|c| (n - c) as i64), touches })
}

pub fn judge(st: &State, cur: &Bar, kan: f64, near: f64) -> Option<&'static str> {
    if !st.armed {
        return None;
    }
    let (al, ma) = (st.al, st.ma);
    if if al > 0 { cur.l <= ma } else { cur.h >= ma } {
        return Some("touch");
    }
    let gap = if al > 0 { cur.l - ma } else { ma - cur.h };
    if near > 0.0 && 0.0 < gap && gap <= near * kan {
        return Some("near");
    }
    None
}

/// Python sum() - 3.12 부터 오차 보정 (Neumaier) 하며 더함
fn pysum(xs: &[f64]) -> f64 {
    crate::live::fsum(xs.iter().copied())
}

pub fn h1_dir(h1: &[Bar]) -> Option<i64> {
    let cl: Vec<f64> = h1.iter().map(|b| b.c).collect();
    if cl.len() < 120 {
        return None;
    }
    let a = pysum(&cl[cl.len() - 20..]) / 20.0;
    let b = pysum(&cl[cl.len() - 120..]) / 120.0;
    Some(if a > b { 1 } else { -1 })
}

fn f2(v: f64) -> String {
    crate::live::fc(v, 2, false)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

pub fn text(label: &str, tf: &str, kind: &str, st: &State, price: f64, h1: Option<i64>, az: Option<&str>) -> String {
    let side = if st.al > 0 { "매수" } else { "매도" };
    let head = if kind == "touch" { "🎯" } else { "👀" };
    let what = if kind == "touch" { "120이평 터치" } else { "120이평 0.3칸 앞" };
    let mut l = vec![
        format!("{head} <b>{} {} {what} - {side} 자리</b>", esc(label), tf_kr(tf)),
        format!("지금 {} · {} 120이평 {} ({})", f2(price), tf_kr(tf), f2(st.ma), if st.al > 0 { "정배열 · 골크" } else { "역배열 · 데크" }),
    ];
    if let Some(ca) = st.cross_ago {
        let nth = st.touches + 1;
        l.push(format!("{} {ca}봉 전 · 그 뒤 <b>{nth}번째</b> 터치{}", if st.al > 0 { "골크" } else { "데크" }, if nth == 1 { " (첫 터치 = 기본 자리)" } else { "" }));
        if ca <= RECENT_X {
            l.push(format!("↔ 방금 {} - {} 포지션이 있으면 여기서 정리하는 자리", if st.al > 0 { "골크" } else { "데크" }, if st.al > 0 { "매도" } else { "매수" }));
        }
    }
    if let Some(h) = h1 {
        l.push(format!("1시간 {} - {}", if h > 0 { "정배열" } else { "역배열" }, if h == st.al { "같은 방향" } else { "반대 (역매매 · 짧게)" }));
    }
    if let Some(a) = az {
        l.push(esc(a));
    }
    l.push("<i>틀리면 손절 · 생각 많이 하지 말고 기계적으로</i>".into());
    l.join("\n")
}

// ── ⚠️ 피해야 할 구간 (services/avoid_zone.py check) ──
fn ny_off(utc: i64) -> i64 {
    if crate::views::us_dst_pub(utc) { -4 } else { -5 }
}

/// 뉴욕 날짜 (그 날 0시의 일 수) 의 hh:mm → UTC epoch
fn ny_at(day: i64, hh: i64, mm: i64) -> i64 {
    let local = day * 86400 + hh * 3600 + mm * 60;
    let guess = local + 4 * 3600;                   // 여름 시각이면
    if crate::views::us_dst_pub(guess) { guess } else { local + 5 * 3600 }
}

fn us_session(m5: &[Bar], t: f64) -> Option<(f64, f64)> {
    let ts: Vec<i64> = m5.iter().map(|b| b.t).collect();
    let ti = t.floor() as i64;
    let local_day = (ti + ny_off(ti) * 3600).div_euclid(86400);
    for back in 0..6 {
        let d = local_day - back;
        let s = ny_at(d, 9, 30);
        let e = ny_at(d, 16, 0);
        if e as f64 > t {
            continue;
        }
        let a = ts.partition_point(|x| *x < s);
        let b = ts.partition_point(|x| *x < e);
        if b >= a + 12 {
            let w = &m5[a..b];
            let hi = w.iter().map(|x| x.h).fold(f64::NEG_INFINITY, f64::max);
            let lo = w.iter().map(|x| x.l).fold(f64::INFINITY, f64::min);
            return Some((hi, lo));
        }
    }
    None
}

fn pstdev(w: &[f64]) -> f64 {
    // statistics.pstdev 와 비트까지 같게 (정확한 분수 계산 - src/et.rs)
    crate::et::pstdev(w)
}

fn bb(xs: &[f64], n: usize, k: f64) -> Option<(f64, f64)> {
    if xs.len() < n {
        return None;
    }
    let w = &xs[xs.len() - n..];
    let m = pysum(w) / n as f64;
    let sd = pstdev(w);
    Some((m + k * sd, m - k * sd))
}

/// edge_table.bb_kind(cs)["basic"]
fn basic(cs: &[Bar]) -> Option<i64> {
    let x = cs.last()?;
    let cl: Vec<f64> = cs.iter().map(|y| y.c).collect();
    let op: Vec<f64> = cs.iter().map(|y| y.o).collect();
    let (u20, l20) = bb(&cl, 20, 2.0)?;
    let (u4, l4) = bb(&op, 4, 4.0)?;
    // _ma_series SMA: s = sum(xs[:n]) · s += xs[i] - xs[i-n]
    let n = 20;
    let mut ms: Vec<Option<f64>> = vec![None; cl.len()];
    if cl.len() >= n {
        let mut s = pysum(&cl[..n]);
        ms[n - 1] = Some(s / n as f64);
        for i in n..cl.len() {
            s += cl[i] - cl[i - n];
            ms[i] = Some(s / n as f64);
        }
    }
    let len = ms.len();
    let slope = if len >= 4 {
        match (ms[len - 1], ms[len - 4]) {
            (Some(a), Some(b)) => (a - b).partial_cmp(&0.0).map(|o| o as i64).unwrap_or(0),
            _ => 0,
        }
    } else {
        0
    };
    Some(if slope > 0 && x.l < l20.max(l4) { 1 } else if slope < 0 && x.h > u20.min(u4) { -1 } else { 0 })
}

struct Flag {
    ok: bool,
    txt: String,
}

fn avoid_check(side: i64, price: f64, t: f64, kan: f64, b: &Bars4) -> Option<Vec<Flag>> {
    let mut out = vec![];
    let us = us_session(&b.m5, t);
    let rec: Vec<&Bar> = b.m5.iter().filter(|x| x.t as f64 >= t - 4.0 * 3600.0).collect();
    if let (Some((hi, lo)), false) = (us, rec.is_empty()) {
        if side > 0 && rec.iter().map(|x| x.h).fold(f64::NEG_INFINITY, f64::max) >= hi - 0.3 * kan && price < hi {
            out.push(Flag { ok: true, txt: format!("직전 미장 고점 {} 시험 후 실패 - 매수는 위험", f2(hi)) });
        }
        if side < 0 && rec.iter().map(|x| x.l).fold(f64::INFINITY, f64::min) <= lo + 0.3 * kan && price > lo {
            out.push(Flag { ok: false, txt: format!("직전 미장 저점 {} 시험 후 실패 - 매도는 위험", f2(lo)) });
        }
    }
    for (nm, cs, ok) in [("2시간", &b.h2, true), ("4시간", &b.h4, false)] {
        let len = cs.len() as i64;
        for j in [len - 1, len - 2] {
            if j >= 25 {
                let from = (j - 150).max(0) as usize;
                if basic(&cs[from..=j as usize])? == -side {
                    out.push(Flag { ok, txt: format!("{nm}봉 {} 기본비 (반대 방향)", if side > 0 { "매도" } else { "매수" }) });
                    break;
                }
            }
        }
    }
    let cl: Vec<f64> = b.h1.iter().map(|x| x.c).collect();
    if cl.len() >= 120 {
        let ma = pysum(&cl[cl.len() - 120..]) / 120.0;
        let d = (ma - price) * side as f64;
        if 0.0 <= d && d <= 1.2 * kan {
            out.push(Flag { ok: false, txt: format!("1시간 120이평 {} 이 {}포인트 앞 - 닿기 전에 정리", f2(ma), crate::live::fc((ma - price).abs(), 1, false)) });
        }
    }
    if cl.len() >= 141 {
        let mut ws = vec![];
        for i in cl.len() - 121..cl.len() {
            let xs = &cl[i - 19..=i];
            let m = pysum(xs) / 20.0;
            let v: Vec<f64> = xs.iter().map(|x| crate::pyfmt::pypow(x - m, 2.0)).collect();
            ws.push(4.0 * (pysum(&v) / 20.0).sqrt());
        }
        let last = *ws.last()?;
        let below = ws[..ws.len() - 1].iter().filter(|x| **x < last).count() as f64;
        if below / (ws.len() - 1) as f64 <= 0.2 {
            out.push(Flag { ok: false, txt: "1시간봉 볼린저 수축 - 어느 쪽으로 터질지 모름".into() });
        }
    }
    // 고영향 지표 앞뒤 1시간 (지표 일정 - ktrbrief 가 30초마다 채움)
    if let Some(t2) = crate::ktrbrief::ev_flag(t) {
        out.push(Flag { ok: false, txt: t2 });
    }
    Some(out)
}

fn avoid_text(flags: &[Flag]) -> Option<String> {
    if flags.is_empty() {
        return None;
    }
    let n_ok = flags.iter().filter(|f| f.ok).count();
    let mut l = vec![format!("⚠️ 피해야 할 구간 {}개 걸림 (체크리스트)", flags.len())];
    for f in flags {
        l.push(format!("{}{}", if f.ok { "✔ " } else { "• " }, f.txt));
    }
    l.push(format!("하나만 있어도 안 들어가는 자리예요{} · 들어갔다면 손절 짧게", if n_ok > 0 { " · ✔ = 내 기록으로 걸렀을 때 나아진 것" } else { "" }));
    Some(l.join("\n"))
}

// ── 데이터 ──
fn iso_utc(t: f64) -> String {
    let s = t.floor() as i64;
    let us = ((t - t.floor()) * 1e6).round() as i64;
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    let base = format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", r / 3600, r % 3600 / 60, r % 60);
    if us > 0 && us < 1_000_000 { format!("{base}.{us:06}+00:00") } else { format!("{base}+00:00") }
}

/// checklist7._rates - 최근 하루 안 봉 count 개 (시간 순)
async fn rates(http: &reqwest::Client, aid: i64, group: &str, tf: &str, count: i64) -> Option<Vec<Bar>> {
    let now = now_s();
    let url = format!("http://127.0.0.1:{}/rates", crate::WORKER_PORT_BASE + aid);
    let r = tokio::time::timeout(std::time::Duration::from_secs(20),
        http.get(url).query(&[("symbol", group), ("timeframe", tf), ("count", &count.to_string()),
                              ("from_ts", &iso_utc(now - 86400.0)), ("to_ts", &iso_utc(now + 60.0))]).send()).await.ok()?.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let rows: Value = r.json().await.ok()?;
    let mut out = vec![];
    for x in rows.as_array()? {
        let num = |k: &str| -> Option<f64> {
            match x.get(k) {
                None | Some(Value::Null) => Some(0.0),
                Some(v) => v.as_f64(),
            }
        };
        let c = num("close")?;
        let o = num("open")?;
        out.push(Bar { t: x.get("time")?.as_f64()? as i64, o: if o != 0.0 { o } else { c }, h: x.get("high")?.as_f64()?, l: x.get("low")?.as_f64()?, c });
    }
    out.sort_by_key(|b| b.t);
    Some(out)
}

async fn avoid_bars(http: &reqwest::Client, aid: i64, group: &str, now: f64) -> Option<Bars4> {
    if let Some((t, b)) = AVOID.lock().unwrap().as_ref().and_then(|m| m.get(&(aid, group.to_string())).cloned()) {
        if now - t < 60.0 {
            return Some(b);
        }
    }
    let mut got = vec![];
    for (tf, n, sec) in [("M5", 450, 300), ("H1", 200, 3600), ("H2", 200, 7200), ("H4", 200, 14400)] {
        let v = rates(http, aid, group, tf, n).await?;
        got.push(v.into_iter().filter(|b| (b.t + sec) as f64 <= now).collect::<Vec<_>>());
    }
    let b = Bars4 { h4: got.pop()?, h2: got.pop()?, h1: got.pop()?, m5: got.pop()? };
    AVOID.lock().unwrap().get_or_insert_with(HashMap::new).insert((aid, group.to_string()), (now, b.clone()));
    Some(b)
}

fn first_lock_account(data: &Path) -> Option<i64> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    c.query_row("SELECT id FROM accounts WHERE lock_enabled = 1 ORDER BY id LIMIT 1", [], |r| r.get::<_, i64>(0)).ok()
}

/// zones._label - "🧈 골드"
fn label(st: &Value, g: &str) -> String {
    let groups = match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|x| x.is_object() && truthy(x.get("key")) && truthy(x.get("names"))) => a.clone(),
        _ => vec![
            json!({"key": "gold", "label": "골드", "icon": "🧈"}), json!({"key": "nasdaq", "label": "나스닥", "icon": "🗽"}),
            json!({"key": "oil", "label": "오일", "icon": "🛢️"}), json!({"key": "btc", "label": "비트", "icon": "₿"}),
        ],
    };
    let x = groups.into_iter().find(|x| x["key"].as_str() == Some(g)).unwrap_or(json!({}));
    let s = |v: &Value| crate::settings::py_str(v);
    let icon = x.get("icon").map(s).unwrap_or_default();
    let lab = x.get("label").map(s).unwrap_or_else(|| g.to_string());
    format!("{icon} {lab}").trim().to_string()
}

/// grid.ma120_cfg → 🧱 이대로 구간 주문 버튼
fn grid_button(st: &Value, g: &str, al: i64, ma: f64) -> Option<Value> {
    let (step, mut n, mut lot) = match g {
        "gold" => (10.0, json!(6), Value::Null),
        "nasdaq" => (100.0, json!(5), Value::Null),
        _ => return None,
    };
    let _ = step;
    if let Some(Value::Object(m)) = st.get("ma120_grid").and_then(|v| v.get(g)) {
        if let Some(v) = m.get("n") {
            n = v.clone();
        }
        if let Some(v) = m.get("lot") {
            lot = v.clone();
        }
    }
    let lot_t = if g == "nasdaq" && lot.as_f64().map(|x| x < crate::gp::NAS_MIN_LOT).unwrap_or(true) {
        crate::pyfmt::g(crate::gp::NAS_MIN_LOT)
    } else if truthy(Some(&lot)) { crate::pyfmt::g(lot.as_f64()?) } else { "최소".into() };
    let n_t = crate::settings::py_str(&n);
    let side = if al > 0 { "매수" } else { "매도" };
    Some(json!([[{"text": format!("🧱 이대로 구간 {side} ({lot_t}랏 × {n_t}개)"),
                  "callback_data": format!("m120:{g}:{}:{:.2}", if al > 0 { "buy" } else { "sell" }, ma)}]]))
}

fn kst_hour(t: f64) -> i64 {
    ((t as i64 + 9 * 3600).rem_euclid(86400)) / 3600
}

pub async fn check_once(data: &Path, http: &reqwest::Client, py: &str) -> usize {
    check_at(data, http, py, now_s()).await
}

/// 시험용 (TRADEROS_DEBUG) - 기억한 것 지우기
pub fn reset() {
    *SENT.lock().unwrap() = None;
    *AVOID.lock().unwrap() = None;
}

pub async fn check_at(data: &Path, http: &reqwest::Client, py: &str, now: f64) -> usize {
    let Ok(st) = crate::settings::get(data) else { return 0 };
    let Some(c) = cfg(&st) else { return 0 };
    if !c.enabled || crate::zn::source(data) == "tv" {
        return 0;                                      // /매물대 알림원 트뷰 - 트뷰 장기이평 알림이 대신 옴
    }
    if c.night && (2..8).contains(&kst_hour(now)) {
        return 0;
    }
    let Some(aid) = first_lock_account(data) else { return 0 };
    let mut n = 0;
    for g in &c.groups {
        let tf = c.tf.iter().find(|x| &x.0 == g).map(|x| x.1.clone()).unwrap_or_else(|| "M5".into());
        let (Some(sec), Some(kan)) = (tf_sec(&tf), kan(g)) else { continue };
        let Some(bars) = rates(http, aid, g, &tf, NBARS).await else { continue };
        if bars.len() < 125 {
            continue;
        }
        let cur = bars.last().unwrap().clone();
        if ((cur.t + sec) as f64) <= now || now - cur.t as f64 > (2 * sec) as f64 {
            continue;
        }
        let closed: Vec<Bar> = bars.iter().filter(|b| ((b.t + sec) as f64) <= now).cloned().collect();
        let Some(s) = state(&closed, kan) else { continue };
        let Some(kind) = judge(&s, &cur, kan, c.near) else { continue };
        if c.stage != "both" && kind != c.stage {
            continue;
        }
        {
            let sent = SENT.lock().unwrap();
            let m = sent.as_ref();
            if m.and_then(|m| m.get(&(g.clone(), s.al, kind))) == Some(&s.arm_t) {
                continue;
            }
            if kind == "near" && m.and_then(|m| m.get(&(g.clone(), s.al, "touch"))) == Some(&s.arm_t) {
                continue;
            }
        }
        let (mut az, mut h1) = (None, None);
        if let Ok(Some(b)) = tokio::time::timeout(std::time::Duration::from_secs(15), avoid_bars(http, aid, g, now)).await {
            h1 = h1_dir(&b.h1);
            if let Some(flags) = avoid_check(s.al, cur.c, now, kan, &b) {
                az = avoid_text(&flags);
            }
        }
        SENT.lock().unwrap().get_or_insert_with(HashMap::new).insert((g.clone(), s.al, kind), s.arm_t);
        if c.h1 && h1.is_some() && h1 != Some(s.al) {
            continue;
        }
        let btn = grid_button(&st, g, s.al, s.ma);
        let msg = text(&label(&st, g), &tf, kind, &s, cur.c, h1, az.as_deref());
        let nc = crate::notify::Ctx { data, http, py };
        let markup = match &btn { Some(b) => json!({"inline_keyboard": b}), None => json!({}) };
        if !crate::notify::html(&nc, Some("ma_touch"), &msg, &markup).await {
            if !crate::nopy() { let _ = http.post(format!("{py}/internal/send-html")).json(&json!({"kind": "ma_touch", "text": msg, "markup": markup})).send().await; }
        }
        n += 1;
    }
    n
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_ma_touch.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_MA_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(40))).await;
    loop {
        check_once(&data, &http, &py).await;
        tokio::time::sleep(std::time::Duration::from_secs(LOOP_SEC)).await;
    }
}

#[cfg(test)]
pub mod testing {
    pub use super::{h1_dir, judge, state, text, Bar};
}

/// 진입 알림의 '피해야 할 구간' (services/avoid_zone.py entry_note 의 계산 - 설정 · 종목 확인은 부르는 쪽 src/en.rs)
pub(crate) async fn avoid_note(http: &reqwest::Client, aid: i64, group: &str, buy: bool, price: f64, now: f64) -> Option<String> {
    let b = tokio::time::timeout(std::time::Duration::from_secs(8), avoid_bars(http, aid, group, now)).await.ok()??;
    let kan = match group { "gold" => 10.0, "nasdaq" => 100.0, _ => 1.0 };
    avoid_text(&avoid_check(if buy { 1 } else { -1 }, price, now, kan, &b)?)
}
