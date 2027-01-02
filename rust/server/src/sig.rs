//! 📡 신호 성적표 - MT5 로 계산한 원비 · 수축원비 · 더블비 · 장기이평 · 20이평 닿음을 모아 두고
//! 닿은 자리에서 들어갔다면 1R · 2R 에 먼저 닿았나, 손절(-1R) 에 먼저 닿았나 채점 (금액 없음 · R 만)
//!   1R = 그 시간봉 ATR(14) 의 절반 · 닿은 5분봉 다음 5분봉부터 48시간까지 · 한 5분봉 안에서 둘 다 닿으면 손절로 (보수적)
//!   data/signals.json - [{id, g, tf, k, dir, y, r, tb, wall, src, res}] · res = null(채점 중) 또는 {r1, r2, stop, end}

use serde_json::{json, Value};
use std::path::Path;
use std::sync::Mutex;

use crate::zn::Bar;

static LOCK: Mutex<()> = Mutex::new(());
const FILE: &str = "signals.json";
const HORIZON: i64 = 48 * 3600;
const KEEP_DAYS: f64 = 120.0;

pub const TFS: [(&str, i64, &str); 5] = [("1h", 3600, "1시간"), ("2h", 7200, "2시간"), ("3h", 10800, "3시간"), ("4h", 14400, "4시간"), ("8h", 28800, "8시간")];

/// 신호 이름 (yjk 가 쓰는 말 그대로)
pub fn name(k: &str) -> &'static str {
    match k {
        "w0" => "수축원비 ▲", "w1" => "수축원비 ▼",
        "w2" => "기본더블비 ▲", "w3" => "기본더블비 ▼",
        "w4" => "두 밴드 하단 찌름 ▲", "w5" => "두 밴드 상단 찌름 ▼",
        "w6" => "원비 ▲", "w7" => "원비 ▼",
        "lu" => "장기이평(120) 지지 ▲", "ld" => "장기이평(120) 저항 ▼",
        "tu" => "20이평 지지 ▲", "td" => "20이평 저항 ▼",
        _ => "?",
    }
}

pub fn dir_of(k: &str) -> i64 {
    match k {
        "w0" | "w2" | "w4" | "w6" | "lu" | "tu" => 1,
        _ => -1,
    }
}

fn load(data: &Path) -> Vec<Value> {
    match std::fs::read(data.join(FILE)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        Some(Value::Array(a)) => a,
        _ => vec![],
    }
}

fn save(data: &Path, v: &[Value]) {
    let p = data.join(FILE);
    let tmp = data.join("signals.json.tmp");
    if let Ok(b) = serde_json::to_vec(v) {
        if std::fs::write(&tmp, b).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

/// 신호 하나 (live · back) - 같은 id 가 있으면 안 넣음
pub struct Sig<'a> {
    pub g: &'a str,
    pub tf: &'a str,
    pub k: &'a str,
    pub y: f64,      // 닿은 자리 = 들어간 가격
    pub r: f64,      // 1R (가격 폭)
    pub tb: i64,     // 닿은 5분봉 시각 (MT5 봉 시각)
    pub htf_t: i64,  // 그 시간봉 시작 시각 (MT5) - 한 시간봉에 한 번
    pub wall: f64,   // 실제 시각 (UTC 초)
    pub src: &'a str,
}

fn sig_json(s: &Sig) -> Value {
    json!({"id": format!("{}:{}:{}:{}", s.g, s.tf, s.htf_t, s.k), "g": s.g, "tf": s.tf, "k": s.k, "dir": dir_of(s.k), "y": s.y, "r": s.r,
           "tb": s.tb, "wall": s.wall, "src": s.src, "res": Value::Null})
}

pub fn record(data: &Path, s: &Sig) {
    if !(s.r > 0.0) || !s.y.is_finite() {
        return;
    }
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut v = load(data);
    let j = sig_json(s);
    if v.iter().any(|x| x["id"] == j["id"]) {
        return;
    }
    v.push(j);
    save(data, &v);
}

fn record_many(data: &Path, ss: Vec<Value>) -> usize {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut v = load(data);
    let have: std::collections::HashSet<String> = v.iter().filter_map(|x| x["id"].as_str().map(String::from)).collect();
    let mut n = 0;
    for j in ss {
        if let Some(id) = j["id"].as_str() {
            if !have.contains(id) {
                v.push(j);
                n += 1;
            }
        }
    }
    v.sort_by(|a, b| a["wall"].as_f64().unwrap_or(0.0).partial_cmp(&b["wall"].as_f64().unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal));
    save(data, &v);
    n
}

/// 채점 - bars = 닿은 5분봉 뒤의 5분봉들 (시각 순) · done = 48시간이 다 찼는지
pub fn judge(dir: i64, y: f64, r: f64, bars: &[&Bar], done: bool) -> Option<Value> {
    let (mut r1, mut r2, mut stop) = (false, false, false);
    let mut end = false;
    for b in bars {
        let (fav, adv) = if dir > 0 { (b.h - y, y - b.l) } else { (y - b.l, b.h - y) };
        if adv >= r {
            stop = true;
            end = true;
            break;
        }
        if fav >= 2.0 * r {
            r1 = true;
            r2 = true;
            end = true;
            break;
        }
        if fav >= r {
            r1 = true;
        }
    }
    if !end && !done {
        return None;
    }
    Some(json!({"r1": r1, "r2": r2, "stop": stop && !r1, "stop_after1": stop && r1, "end": if end { "hit" } else { "time" }}))
}

/// 채점 안 된 신호 채점 (5분마다)
pub async fn score_once(data: &Path, http: &reqwest::Client) -> usize {
    let Some(aid) = crate::zn::first_account(data) else { return 0 };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let pend: Vec<Value> = {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        load(data).into_iter().filter(|x| x["res"].is_null() && now - x["wall"].as_f64().unwrap_or(now) > 300.0).collect()
    };
    if pend.is_empty() {
        return 0;
    }
    let mut out: Vec<(String, Value)> = vec![];
    let mut groups: Vec<String> = pend.iter().filter_map(|x| x["g"].as_str().map(String::from)).collect();
    groups.sort();
    groups.dedup();
    for g in groups {
        let mine: Vec<&Value> = pend.iter().filter(|x| x["g"].as_str() == Some(&g)).collect();
        let start = mine.iter().filter_map(|x| x["wall"].as_f64()).fold(f64::INFINITY, f64::min) - 3600.0;
        let end = (mine.iter().filter_map(|x| x["wall"].as_f64()).fold(0.0, f64::max) + HORIZON as f64 + 3600.0).min(now);
        // 한 번에 너무 길면 나눠 받음 (10일씩)
        let mut bars: Vec<Bar> = vec![];
        let mut a = start;
        while a < end {
            let b = (a + 10.0 * 86400.0).min(end);
            match tokio::time::timeout(std::time::Duration::from_secs(30), crate::zn::candles_pub(http, aid, &g, "5m", a, b)).await {
                Ok(Ok(mut x)) => bars.append(&mut x),
                _ => return out.len(),
            }
            a = b;
        }
        bars.sort_by_key(|b| b.t);
        bars.dedup_by_key(|b| b.t);
        let last_t = bars.last().map(|b| b.t).unwrap_or(0);
        for x in mine {
            let (Some(id), Some(tb), Some(y), Some(r), Some(dir), Some(wall)) = (x["id"].as_str(), x["tb"].as_i64(), x["y"].as_f64(), x["r"].as_f64(), x["dir"].as_i64(), x["wall"].as_f64()) else { continue };
            let after: Vec<&Bar> = bars.iter().filter(|b| b.t > tb && b.t <= tb + HORIZON).collect();
            let done = now - wall > HORIZON as f64 + 600.0 || last_t >= tb + HORIZON;
            if let Some(res) = judge(dir, y, r, &after, done) {
                out.push((id.to_string(), res));
            }
        }
    }
    if !out.is_empty() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut v = load(data);
        let m: std::collections::HashMap<String, Value> = out.iter().cloned().collect();
        for x in v.iter_mut() {
            if let Some(res) = x["id"].as_str().and_then(|id| m.get(id)) {
                x["res"] = res.clone();
            }
        }
        // 오래된 것 정리
        let keep_from = now - KEEP_DAYS * 86400.0;
        v.retain(|x| x["wall"].as_f64().unwrap_or(now) >= keep_from);
        save(data, &v);
    }
    out.len()
}

// ── 지난 봉으로 채우기 (백필) - MT5 5분봉으로 '닿으면 바로' 를 다시 돌림 ──

fn agg(bs: &[&Bar]) -> Option<Bar> {
    let f = bs.first()?;
    let l = bs.last()?;
    Some(Bar { t: f.t, o: f.o, c: l.c, h: bs.iter().map(|b| b.h).fold(f64::NEG_INFINITY, f64::max), l: bs.iter().map(|b| b.l).fold(f64::INFINITY, f64::min), v: bs.iter().map(|b| b.v).sum() })
}

async fn bars_range(http: &reqwest::Client, aid: i64, g: &str, tf: &str, start: f64, end: f64, step_days: f64) -> Option<Vec<Bar>> {
    let mut out: Vec<Bar> = vec![];
    let mut a = start;
    while a < end {
        let b = (a + step_days * 86400.0).min(end);
        let mut x = tokio::time::timeout(std::time::Duration::from_secs(40), crate::zn::candles_pub(http, aid, g, tf, a, b)).await.ok()?.ok()?;
        out.append(&mut x);
        a = b;
    }
    out.sort_by_key(|b| b.t);
    out.dedup_by_key(|b| b.t);
    Some(out.into_iter().filter(|b| b.o.is_some() && b.c.is_some()).collect())
}

/// days 일치 신호를 다시 계산해 넣음 - 넣은 개수
pub async fn backfill(data: &Path, http: &reqwest::Client, days: i64) -> Result<usize, String> {
    let aid = crate::zn::first_account(data).ok_or("계좌 없음")?;
    let groups = crate::zn::groups_pub(data);
    if groups.is_empty() {
        return Err("매물대 종목 없음".into());
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let from = now - days as f64 * 86400.0;
    let mut total = 0;
    for g in &groups {
        let m5 = bars_range(http, aid, g, "5m", from, now, 7.0).await.ok_or("5분봉을 못 받음")?;
        if m5.len() < 50 {
            continue;
        }
        // 워커 /rates 는 봉 시각을 실제 UTC 로 돌려줌 → 어긋남 없음
        let off = 0.0;
        let mut found: Vec<Value> = vec![];
        for (tf, sec, _) in TFS {
            let htf = bars_range(http, aid, g, tf, from - (200 * sec) as f64 - 8.0 * 86400.0, now, 60.0).await.ok_or("시간봉을 못 받음")?;
            if htf.len() < 40 {
                continue;
            }
            found.extend(detect(g, tf, sec, &m5, &htf, off));
        }
        total += record_many(data, found);
    }
    Ok(total)
}

/// 백필 계산 (봉만 가지고) - 시간봉 한 봉에 한 가지 한 번
fn detect(g: &str, tf: &str, sec: i64, m5: &[Bar], htf: &[Bar], off: f64) -> Vec<Value> {
    let mut found: Vec<Value> = vec![];
    let mut seen: std::collections::HashSet<String> = Default::default();
    let mut hi = 0usize;        // htf 에서 지금 5분봉이 들어 있는 봉
    let mut cur: Vec<&Bar> = vec![];
    let mut cur_t = i64::MIN;
    for b5 in m5 {
        while hi + 1 < htf.len() && htf[hi + 1].t <= b5.t {
            hi += 1;
        }
        if htf[hi].t > b5.t || b5.t >= htf[hi].t + sec {
            continue;                              // 시간봉 빈틈 (주말 등)
        }
        if htf[hi].t != cur_t {
            cur_t = htf[hi].t;
            cur.clear();
        }
        let prev_c = cur.last().and_then(|x| x.c).or(b5.o).unwrap_or(0.0);
        cur.push(b5);
        let Some(part) = agg(&cur) else { continue };
        let lo_i = hi.saturating_sub(170);
        let mut series: Vec<Bar> = htf[lo_i..hi].to_vec();
        series.push(part);
        let Some(w) = crate::zn::wb_now_pub(&series) else { continue };
        let atr = w.tol / 0.05;
        let r = atr * 0.5;
        let mut hits: Vec<(String, f64)> = vec![];
        for (ev, _, _, _, y) in crate::zn::wb_events_pub(&w, b5.h, b5.l) {
            hits.push((format!("w{ev}"), y));
        }
        if let Some(ma) = w.ma120 {
            if b5.l <= ma + w.tol && b5.h >= ma - w.tol {
                hits.push((if w.open >= ma { "lu" } else { "ld" }.into(), ma));
            }
        }
        let cl: Vec<f64> = series.iter().filter_map(|x| x.c).collect();
        if cl.len() >= 20 {
            let ma20 = cl[cl.len() - 20..].iter().sum::<f64>() / 20.0;
            if b5.l <= ma20 && ma20 <= b5.h {
                hits.push((if prev_c < ma20 { "td" } else { "tu" }.into(), ma20));
            }
        }
        for (k, y) in hits {
            let key = format!("{cur_t}:{k}");
            if !seen.insert(key) {
                continue;
            }
            found.push(sig_json(&Sig { g, tf, k: &k, y, r, tb: b5.t, htf_t: cur_t, wall: b5.t as f64 - off, src: "back" }));
        }
    }
    found
}

/// 알림에 붙이는 한 줄 - 이 신호(종목 · 시간봉 · 종류)의 지난 90일 성적
// ── 🔗 겹친 신호 - 같은 종목 · 같은 방향 · 다른 시간봉 신호가 30분 안에 (매물대 신호만: 원비 · 수축원비 · 더블비 · 찌름 · 장기이평 · 20이평 익절 자리는 뺌) ──
pub const CONF_SEC: f64 = 1800.0;

fn conf_kind(k: &str) -> bool {
    k.starts_with('w') || k == "lu" || k == "ld"
}

/// 겹친 신호인 기록 번호들
fn conf_set(v: &[Value]) -> std::collections::HashSet<usize> {
    let mut ix: Vec<(f64, usize)> = v.iter().enumerate()
        .filter(|(_, x)| x["k"].as_str().map(conf_kind).unwrap_or(false))
        .map(|(i, x)| (x["wall"].as_f64().unwrap_or(0.0), i)).collect();
    ix.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = std::collections::HashSet::new();
    for a in 0..ix.len() {
        let (wa, ia) = ix[a];
        for &(wb, ib) in ix[a + 1..].iter() {
            if wb - wa > CONF_SEC {
                break;
            }
            let (x, y) = (&v[ia], &v[ib]);
            if x["g"] == y["g"] && x["dir"] == y["dir"] && x["tf"] != y["tf"] {
                out.insert(ia);
                out.insert(ib);
            }
        }
    }
    out
}

/// 알림에 붙일 줄 - 지금 이 신호와 30분 안에 같은 방향 다른 시간봉 신호가 있으면
pub fn conf_line(data: &Path, g: &str, tf: &str, k: &str, wall: f64) -> Option<String> {
    if !conf_kind(k) {
        return None;
    }
    let dir = dir_of(k);
    let v = {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        load(data)
    };
    let mut tfs: Vec<usize> = v.iter().filter(|x| {
        x["g"].as_str() == Some(g) && x["dir"].as_i64() == Some(dir) && x["tf"].as_str() != Some(tf)
            && x["k"].as_str().map(conf_kind).unwrap_or(false) && (x["wall"].as_f64().unwrap_or(0.0) - wall).abs() <= CONF_SEC
    }).filter_map(|x| x["tf"].as_str().and_then(|t| TFS.iter().position(|y| y.0 == t))).collect();
    if tfs.is_empty() {
        return None;
    }
    if let Some(i) = TFS.iter().position(|y| y.0 == tf) {
        tfs.push(i);
    }
    tfs.sort();
    tfs.dedup();
    let names: Vec<&str> = tfs.iter().map(|i| TFS[*i].2).collect();
    // 이 종목 지난 90일 - 겹친 신호 vs 혼자인 신호 평균 R
    let cs = conf_set(&v);
    let (mut a, mut b) = ([0i64; 3], [0i64; 3]);
    for (i, x) in v.iter().enumerate() {
        if x["g"].as_str() != Some(g) || x["res"].is_null() || !x["k"].as_str().map(conf_kind).unwrap_or(false) || wall - x["wall"].as_f64().unwrap_or(0.0) > 90.0 * 86400.0 {
            continue;
        }
        let e = if cs.contains(&i) { &mut a } else { &mut b };
        e[0] += 1;
        if x["res"]["r2"].as_bool() == Some(true) { e[1] += 1 }
        if x["res"]["stop"].as_bool() == Some(true) || x["res"]["stop_after1"].as_bool() == Some(true) { e[2] += 1 }
    }
    let ex = |e: [i64; 3]| if e[0] > 0 { (2.0 * e[1] as f64 - e[2] as f64) / e[0] as f64 } else { 0.0 };
    let sg = |x: f64| format!("{}{:.2}R", if x >= 0.0 { "+" } else { "" }, x);
    let tail = if a[0] >= 5 { format!(" · 이 종목 겹친 신호 90일 {}번 평균 {} (혼자일 때 {})", a[0], sg(ex(a)), sg(ex(b))) } else { String::new() };
    Some(format!("🔗 <b>겹침</b> {} 같은 방향 (30분 안){tail}", names.join(" · ")))
}

// ── ⚠️ 성적 나쁜 신호 - 지난 90일 20번 이상 · 평균 R 마이너스 ──
pub const BAD_N: i64 = 20;

/// 나쁜 신호 알림을 어떻게: "mark"(⚠️ 표시만 · 기본) · "quiet"(⚠️ + 소리 없이) · "skip"(안 보냄 · 기록은 함)
pub fn bad_mode(data: &Path) -> String {
    std::fs::read(data.join("sig_bad.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v["mode"].as_str().map(String::from)).filter(|m| ["mark", "quiet", "skip"].contains(&m.as_str())).unwrap_or_else(|| "mark".into())
}

pub fn set_bad_mode(data: &Path, m: &str) {
    let _ = std::fs::write(data.join("sig_bad.json"), json!({"mode": m}).to_string());
}

/// 90일 (종목, 시간봉, 신호) → (횟수, 1R, 평균 R)
fn tally90(v: &[Value], now: f64) -> std::collections::HashMap<(String, String, String), (i64, i64, f64)> {
    let mut m: std::collections::HashMap<(String, String, String), [i64; 4]> = Default::default();
    for x in v {
        if x["res"].is_null() || now - x["wall"].as_f64().unwrap_or(0.0) > 90.0 * 86400.0 {
            continue;
        }
        let (Some(g), Some(tf), Some(k)) = (x["g"].as_str(), x["tf"].as_str(), x["k"].as_str()) else { continue };
        let e = m.entry((g.into(), tf.into(), k.into())).or_insert([0; 4]);
        e[0] += 1;
        if x["res"]["r1"].as_bool() == Some(true) { e[1] += 1 }
        if x["res"]["r2"].as_bool() == Some(true) { e[2] += 1 }
        if x["res"]["stop"].as_bool() == Some(true) || x["res"]["stop_after1"].as_bool() == Some(true) { e[3] += 1 }
    }
    m.into_iter().map(|(key, c)| (key, (c[0], c[1], (2.0 * c[2] as f64 - c[3] as f64) / c[0] as f64))).collect()
}

fn is_bad_t(t: (i64, i64, f64)) -> bool {
    t.0 >= BAD_N && t.2 < 0.0
}

/// 이 신호가 성적 나쁜 신호인가 (90일 20번 이상 · 평균 R < 0)
pub fn is_bad(data: &Path, g: &str, tf: &str, k: &str) -> bool {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let v = {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        load(data)
    };
    tally90(&v, now).get(&(g.to_string(), tf.to_string(), k.to_string())).map(|t| is_bad_t(*t)).unwrap_or(false)
}

pub fn brief(data: &Path, g: &str, tf: &str, k: &str) -> Option<String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let v = {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        load(data)
    };
    let (mut n, mut r1, mut r2, mut st) = (0i64, 0i64, 0i64, 0i64);
    for x in &v {
        if x["g"].as_str() != Some(g) || x["tf"].as_str() != Some(tf) || x["k"].as_str() != Some(k) || x["res"].is_null() {
            continue;
        }
        if now - x["wall"].as_f64().unwrap_or(0.0) > 90.0 * 86400.0 {
            continue;
        }
        n += 1;
        if x["res"]["r1"].as_bool() == Some(true) { r1 += 1 }
        if x["res"]["r2"].as_bool() == Some(true) { r2 += 1 }
        if x["res"]["stop"].as_bool() == Some(true) || x["res"]["stop_after1"].as_bool() == Some(true) { st += 1 }
    }
    if n == 0 {
        return None;
    }
    let exp = (2.0 * r2 as f64 - st as f64) / n as f64;
    if is_bad_t((n, r1, exp)) {
        return Some(format!("⚠️ <b>성적 나쁜 신호</b> · 지난 90일 {n}번 · 1R {}% · 평균 {:.2}R", r1 * 100 / n, exp));
    }
    let head = format!("📊 이 신호 지난 90일 {n}번 · 1R {}% · 평균 {}{:.2}R", r1 * 100 / n, if exp >= 0.0 { "+" } else { "" }, exp);
    Some(if n < 5 { format!("{head} <i>(표본 적음)</i>") } else { head })
}

// ── 성적표 ──

pub fn stats(data: &Path, days: f64, group: Option<&str>, src: Option<&str>) -> Value {
    stats_f(data, days, group, src, None, None, None)
}

/// 시간대 (한국 시각) - 아시아 08~16시 · 유럽 16~22시 · 미장 22~08시
pub fn sess_of(t: f64) -> &'static str {
    let h = (t as i64 + 9 * 3600).rem_euclid(86400) / 3600;
    if (8..16).contains(&h) { "asia" } else if (16..22).contains(&h) { "europe" } else { "us" }
}

/// 성적표 + 거르기: sess = asia · europe · us · ev = near(지표 발표 ±1시간) · far(그 밖)
pub fn stats_f(data: &Path, days: f64, group: Option<&str>, src: Option<&str>, sess: Option<&str>, ev: Option<&str>, conf: Option<&str>) -> Value {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let v = {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        load(data)
    };
    let from = now - days * 86400.0;
    let evs: Vec<i64> = if ev.is_some() { crate::ktrbrief::ev_times(data, from - 7200.0, now + 7200.0) } else { vec![] };
    let near = |w: f64| evs.iter().any(|t| (w - *t as f64).abs() <= 3600.0);
    let cs = if conf.is_some() { conf_set(&v) } else { Default::default() };
    let idx: std::collections::HashMap<*const Value, usize> = if conf.is_some() { v.iter().enumerate().map(|(i, x)| (x as *const Value, i)).collect() } else { Default::default() };
    let keep = |x: &Value| -> bool {
        let w = x["wall"].as_f64().unwrap_or(0.0);
        if let Some(c) = conf {
            let kk = x["k"].as_str().map(conf_kind).unwrap_or(false);
            let on = idx.get(&(x as *const Value)).map(|i| cs.contains(i)).unwrap_or(false);
            if !kk || (c == "multi") != on { return false }
        }
        if let Some(s) = sess { if sess_of(w) != s { return false } }
        match ev { Some("near") => near(w), Some("far") => !near(w), _ => true }
    };
    // (k, tf) → [n, r1, r2, stop(1R 전), pending, stop(1R 뒤)]
    let mut m: std::collections::BTreeMap<(String, usize), [i64; 6]> = Default::default();
    let tf_i = |tf: &str| TFS.iter().position(|x| x.0 == tf).unwrap_or(9);
    let mut first = f64::INFINITY;
    for x in &v {
        let wall = x["wall"].as_f64().unwrap_or(0.0);
        if wall < from {
            continue;
        }
        if let Some(g) = group {
            if x["g"].as_str() != Some(g) {
                continue;
            }
        }
        if let Some(s) = src {
            if x["src"].as_str() != Some(s) {
                continue;
            }
        }
        if !keep(x) {
            continue;
        }
        first = first.min(wall);
        let (Some(k), Some(tf)) = (x["k"].as_str(), x["tf"].as_str()) else { continue };
        let e = m.entry((k.to_string(), tf_i(tf))).or_insert([0; 6]);
        if x["res"].is_null() {
            e[4] += 1;
            continue;
        }
        e[0] += 1;
        if x["res"]["r1"].as_bool() == Some(true) { e[1] += 1 }
        if x["res"]["r2"].as_bool() == Some(true) { e[2] += 1 }
        if x["res"]["stop"].as_bool() == Some(true) { e[3] += 1 }
        if x["res"]["stop_after1"].as_bool() == Some(true) { e[5] += 1 }
    }
    // 내 매매 - 신호 뒤 20분 안에 같은 종목 · 같은 방향으로 들어간 묶음 (한 묶음이 여러 시간봉 신호에 같이 셀 수 있음)
    let mine = crate::jn::my_sessions(data, from.max(first) - 86400.0, now);
    let mut my: std::collections::HashMap<(String, usize), (i64, i64, f64, std::collections::HashSet<String>)> = Default::default();
    for x in &v {
        let wall = x["wall"].as_f64().unwrap_or(0.0);
        if wall < from { continue }
        if let Some(g) = group { if x["g"].as_str() != Some(g) { continue } }
        if let Some(s) = src { if x["src"].as_str() != Some(s) { continue } }
        if !keep(x) { continue }
        let (Some(k), Some(tf), Some(g), Some(dir)) = (x["k"].as_str(), x["tf"].as_str(), x["g"].as_str(), x["dir"].as_i64()) else { continue };
        for (mg, t0, md, r) in &mine {
            if mg == g && *md == dir && *t0 >= wall - 60.0 && *t0 <= wall + 1200.0 {
                let e = my.entry((k.to_string(), tf_i(tf))).or_insert((0, 0, 0.0, Default::default()));
                let sk = format!("{mg}:{t0}");
                if e.3.insert(sk) {
                    e.0 += 1;
                    if *r > 0.0 { e.1 += 1 }
                    e.2 += r;
                }
            }
        }
    }
    let t90 = group.map(|_| tally90(&v, now)).unwrap_or_default();
    let order = ["w0", "w1", "w6", "w7", "w2", "w3", "w4", "w5", "lu", "ld", "tu", "td"];
    let mut rows: Vec<Value> = m.iter().map(|((k, ti), c)| {
        let me = my.get(&(k.clone(), *ti));
        let tfk = TFS.get(*ti).map(|x| x.0).unwrap_or("?");
        let bad = group.and_then(|g| t90.get(&(g.to_string(), tfk.to_string(), k.clone()))).map(|t| is_bad_t(*t)).unwrap_or(false);
        json!({
        "bad": bad,
        "my_n": me.map(|x| x.0).unwrap_or(0), "my_win": me.map(|x| x.1).unwrap_or(0), "my_r": me.map(|x| (x.2 * 100.0).round() / 100.0).unwrap_or(0.0),
        "k": k, "name": name(k), "tf": TFS.get(*ti).map(|x| x.0).unwrap_or("?"), "tfname": TFS.get(*ti).map(|x| x.2).unwrap_or("?"),
        "n": c[0], "r1": c[1], "r2": c[2], "stop": c[3], "pending": c[4],
        "stop1": c[5],
        // 2R 목표 · -1R 손절로만 했다면 한 번에 평균 몇 R (시간 끝 = 0R)
        "exp": if c[0] > 0 { (2.0 * c[2] as f64 - (c[3] + c[5]) as f64) / c[0] as f64 } else { 0.0 },
    })}).collect();
    rows.sort_by_key(|r| (order.iter().position(|o| Some(*o) == r["k"].as_str()).unwrap_or(99), TFS.iter().position(|x| Some(x.0) == r["tf"].as_str()).unwrap_or(9)));
    let mut gs: Vec<String> = v.iter().filter_map(|x| x["g"].as_str().map(String::from)).collect();
    gs.sort();
    gs.dedup();
    json!({"rows": rows, "groups": gs, "since": if first.is_finite() { Value::from(first) } else { Value::Null }, "total": v.len(),
           "ev_n": evs.len(), "bad_mode": bad_mode(data), "bad_n": BAD_N, "rule": "1R = 그 시간봉 ATR(14) 의 절반 · 닿은 자리에서 들어갔다고 보고 다음 5분봉부터 48시간 · 한 봉에서 둘 다 닿으면 손절로"})
}

// ── 📊 주간 신호 리포트 - 토요일 아침 8시 (한국) 뒤 한 번 · 지난 7일 · 금액 없이 R 만 · 📈 흐름방 (우위표와 같은 중요도) ──
fn kst_parts(t: f64) -> (i64, i64, i64, i64) {
    let x = t as i64 + 9 * 3600;
    let days = x.div_euclid(86400);
    let (_, m, d) = crate::lock::civil_from_days(days);
    ((days + 4).rem_euclid(7), x.rem_euclid(86400) / 3600, m as i64, d as i64)   // (요일 0=일, 시, 월, 일)
}

fn weekly_text(data: &Path, st: &Value, now: f64) -> Option<String> {
    let groups: Vec<String> = stats(data, 7.0, None, None)["groups"].as_array()?.iter().filter_map(|x| x.as_str().map(String::from)).collect();
    let lab = |g: &str| -> String {
        st.get("symbols").and_then(|v| v.as_array()).and_then(|a| a.iter().find(|x| x["key"].as_str() == Some(g)))
            .and_then(|x| x.get("label")).map(crate::settings::py_str)
            .unwrap_or_else(|| match g { "gold" => "골드", "nasdaq" => "나스닥", "oil" => "오일", "btc" => "비트", x => x }.to_string())
    };
    let mut rows: Vec<(String, Value)> = vec![];
    for g in &groups {
        for r in stats(data, 7.0, Some(g), None)["rows"].as_array().cloned().unwrap_or_default() {
            rows.push((g.clone(), r));
        }
    }
    let n_all: i64 = rows.iter().map(|x| x.1["n"].as_i64().unwrap_or(0)).sum();
    if n_all == 0 {
        return None;
    }
    let exp_all = rows.iter().map(|x| x.1["exp"].as_f64().unwrap_or(0.0) * x.1["n"].as_f64().unwrap_or(0.0)).sum::<f64>() / n_all as f64;
    let (_, _, m1, d1) = kst_parts(now - 7.0 * 86400.0);
    let (_, _, m2, d2) = kst_parts(now - 86400.0);
    let sg = |x: f64| format!("{}{:.2}R", if x >= 0.0 { "+" } else { "" }, x);
    let line = |g: &str, r: &Value| format!("• {} {} {} {}번 · 1R {}% · {}", lab(g), r["tfname"].as_str().unwrap_or(""), r["name"].as_str().unwrap_or(""),
        r["n"], r["r1"].as_i64().unwrap_or(0) * 100 / r["n"].as_i64().unwrap_or(1).max(1), sg(r["exp"].as_f64().unwrap_or(0.0)));
    let mut ok: Vec<&(String, Value)> = rows.iter().filter(|x| x.1["n"].as_i64().unwrap_or(0) >= 3).collect();
    ok.sort_by(|a, b| b.1["exp"].as_f64().unwrap_or(0.0).partial_cmp(&a.1["exp"].as_f64().unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = vec![format!("📊 <b>주간 신호 리포트</b> · {m1:02}/{d1:02}~{m2:02}/{d2:02}"),
                       format!("MT5 로 잡은 닿음 {n_all}번 · 다 들어갔다면 평균 {}", sg(exp_all))];
    let top: Vec<String> = ok.iter().filter(|x| x.1["exp"].as_f64().unwrap_or(0.0) > 0.0).take(5).map(|x| line(&x.0, &x.1)).collect();
    let bot: Vec<String> = ok.iter().rev().filter(|x| x.1["exp"].as_f64().unwrap_or(0.0) < 0.0).take(5).map(|x| line(&x.0, &x.1)).collect();
    if !top.is_empty() {
        out.push(format!("\n👍 <b>잘 된 신호</b> (3번 이상)\n{}", top.join("\n")));
    }
    if !bot.is_empty() {
        out.push(format!("\n👎 <b>안 된 신호</b>\n{}", bot.join("\n")));
    }
    let mine: Vec<String> = rows.iter().filter(|x| x.1["my_n"].as_i64().unwrap_or(0) > 0).map(|(g, r)| format!("• {} {} {} {}번 {}승 · {}", lab(g), r["tfname"].as_str().unwrap_or(""),
        r["name"].as_str().unwrap_or(""), r["my_n"], r["my_win"], sg(r["my_r"].as_f64().unwrap_or(0.0)).replace("R", "R 합"))).collect();
    out.push(if mine.is_empty() { "\n🧑 <b>내 매매</b>: 신호 뒤 20분 안에 같은 방향으로 들어간 매매 없음".into() } else { format!("\n🧑 <b>내 매매</b> (신호 뒤 20분 안 · 같은 방향)\n{}", mine.join("\n")) });
    out.push("<i>닿은 자리에서 들어갔다고 보고 1R = 그 시간봉 ATR 절반 · 2R 익절 / -1R 손절로 셈 · 일주일은 표본이 작아서 참고만 - 자세히는 웹 📊 통계 탭</i>".into());
    Some(out.join("\n"))
}

async fn weekly_once(data: &Path, http: &reqwest::Client, py: &str, now: f64) {
    if data.join("rust_sig_weekly.off").exists() {
        return;
    }
    let (dow, h, m, d) = kst_parts(now);
    if dow != 6 || h < 8 {
        return;
    }
    let key = format!("{m:02}-{d:02}");
    let p = data.join("sig_weekly.json");
    let last = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| v["last"].as_str().map(String::from));
    if last.as_deref() == Some(key.as_str()) {
        return;
    }
    let Ok(st) = crate::settings::get(data) else { return };
    let _ = std::fs::write(&p, json!({"last": key}).to_string());
    let Some(body) = weekly_text(data, &st, now) else { return };
    let nc = crate::notify::Ctx { data, http, py };
    let title = "📊 주간 신호 리포트".to_string();
    let b = body.splitn(2, '\n').nth(1).unwrap_or("").to_string();
    if !crate::notify::push(&nc, &title, &b, &json!({"type": "edge_table"}), None).await {
        let _ = crate::notify::push_json(http, py, &json!({"title": title, "body": b, "type": "edge_table"}), 30).await;
    }
    log(data, "주간 신호 리포트 보냄");
}

/// 5분마다 채점 · 처음 켤 때 기록이 없으면 30일 백필 · 토요일 아침 주간 리포트
pub async fn run(data: std::path::PathBuf, http: reqwest::Client, py: String) {
    tokio::time::sleep(std::time::Duration::from_secs(90)).await;
    if data.join("rust_signals.off").exists() {
        return;
    }
    // 처음 백필(v0.18.357)이 장 닫힌 날 마지막 봉과 지금의 차이를 시간대로 잘못 보고 실제 시각을 어긋나게 적음 → 지난 봉 기록은 봉 시각 그대로 (워커가 UTC 로 줌)
    {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut v = load(&data);
        let mut n = 0;
        for x in v.iter_mut() {
            if x["src"] == "back" {
                if let (Some(tb), Some(w)) = (x["tb"].as_i64(), x["wall"].as_f64()) {
                    if (tb as f64 - w).abs() >= 1.0 {
                        x["wall"] = json!(tb as f64);
                        n += 1;
                    }
                }
            }
        }
        if n > 0 {
            save(&data, &v);
            drop(_g);
            log(&data, &format!("지난 봉 기록 시각 고침 {n}개"));
        }
    }
    if !data.join(FILE).exists() {
        match backfill(&data, &http, 30).await {
            Ok(n) => log(&data, &format!("처음 백필 30일 - {n}개")),
            Err(e) => log(&data, &format!("처음 백필 실패 - {e}")),
        }
    }
    loop {
        let n = score_once(&data, &http).await;
        if n > 0 {
            log(&data, &format!("채점 {n}개"));
        }
        weekly_once(&data, &http, &py, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)).await;
        tokio::time::sleep(std::time::Duration::from_secs(300)).await;
    }
}

pub fn log(data: &Path, msg: &str) {
    use std::io::Write;
    let t = chrono_like_now();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(data.parent().unwrap_or(data).join("logs").join("signals.log")) {
        let _ = writeln!(f, "[{t}] {msg}");
    }
}

fn chrono_like_now() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) + 9 * 3600;
    let (d, r) = (s.div_euclid(86400), s.rem_euclid(86400));
    // 1970-01-01 부터 날짜
    let (mut y, mut dd) = (1970i64, d);
    loop {
        let yl = if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 { 366 } else { 365 };
        if dd < yl { break }
        dd -= yl;
        y += 1;
    }
    let ml = [31, if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut mo = 0;
    while dd >= ml[mo] {
        dd -= ml[mo];
        mo += 1;
    }
    format!("{y:04}-{:02}-{:02} {:02}:{:02}:{:02}", mo + 1, dd + 1, r / 3600, r % 3600 / 60, r % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn b(t: i64, h: f64, l: f64) -> Bar { Bar { t, h, l, o: Some(l), c: Some(h), v: 1 } }
    #[test]
    fn judge_cases() {
        let x = [b(1, 101.5, 99.5), b(2, 102.1, 100.5)];
        let v: Vec<&Bar> = x.iter().collect();
        let r = judge(1, 100.0, 1.0, &v, false).unwrap();
        assert_eq!(r["r2"], true);
        let x = [b(1, 100.5, 98.9)];
        let v: Vec<&Bar> = x.iter().collect();
        assert_eq!(judge(1, 100.0, 1.0, &v, false).unwrap()["stop"], true);
        let x = [b(1, 100.5, 99.5)];
        let v: Vec<&Bar> = x.iter().collect();
        assert!(judge(1, 100.0, 1.0, &v, false).is_none());
        assert_eq!(judge(-1, 100.0, 1.0, &v, true).unwrap()["end"], "time");
        // 매도: 1R 닿고 나중에 손절
        let x = [b(1, 100.2, 98.9), b(2, 101.2, 99.5)];
        let v: Vec<&Bar> = x.iter().collect();
        let r = judge(-1, 100.0, 1.0, &v, false).unwrap();
        assert_eq!(r["r1"], true);
        assert_eq!(r["stop"], false);
        assert_eq!(r["stop_after1"], true);
    }

    #[test]
    fn detect_runs() {
        // 5분봉 60일 - 사인파 + 잡음 · 1시간봉은 5분봉을 모아서
        let mut m5 = vec![];
        for i in 0..(60 * 288i64) {
            let p = 2000.0 + ((i as f64) / 97.0).sin() * 30.0 + ((i as f64) / 7.0).sin() * 3.0;
            m5.push(Bar { t: 1_700_000_000 - 1_700_000_000 % 3600 + i * 300, o: Some(p - 0.5), h: p + 2.0, l: p - 2.0, c: Some(p + 0.5), v: 1 });
        }
        let mut htf: Vec<Bar> = vec![];
        for ch in m5.chunks(12) {
            let v: Vec<&Bar> = ch.iter().collect();
            htf.push(agg(&v).unwrap());
        }
        let f = detect("gold", "1h", 3600, &m5[m5.len() - 30 * 288..], &htf, 7200.0);
        assert!(!f.is_empty());
        // 한 시간봉에 같은 신호 한 번
        let mut ids: Vec<&str> = f.iter().filter_map(|x| x["id"].as_str()).collect();
        let n = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(n, ids.len());
        assert!(f.iter().all(|x| x["r"].as_f64().unwrap() > 0.0));
        let ks: std::collections::HashSet<&str> = f.iter().filter_map(|x| x["k"].as_str()).collect();
        eprintln!("kinds {:?} n={}", ks, f.len());
    }
}
