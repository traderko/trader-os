//! 🔮 오늘 장 예측 계산 · 채점 · 아침 메시지 (services/forecast.py check_once 와 같은 계산 · 같은 파일 · 같은 글)
//!   5분마다: 종목마다 MT5 일봉(약 6년) → 통계(하루 한 번) · 오늘 자동 예측 · 끝난 날 채점 → data/forecast.json
//!   설정 forecast.enabled 면 거래일마다 한 번 아침 메시지 (내 예측 버튼 - 누르면 Python)
//!   /예측 명령 · 버튼 · 웹 '오늘 장 예측' 저장은 Python · data/rust_forecast.off 가 있으면 안 함

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const HIST: i64 = 1500;
const MIN_N: i64 = 30;
const TREND: f64 = 0.6;
const LOOP_SEC: u64 = 300;

#[derive(Clone)]
struct D {
    t: i64,
    k: String,
    day: i64,          // 날짜의 일 수 (1970-01-01 = 0)
    o: f64,
    h: f64,
    l: f64,
    c: f64,
    future: bool,
}

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn ymd(day: i64) -> String {
    let (y, m, d) = crate::lock::civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

fn wd(day: i64) -> i64 {
    crate::lock::weekday(day)
}

fn rng(b: &D) -> f64 {
    b.h - b.l
}

fn psum(xs: impl IntoIterator<Item = f64>) -> f64 {
    let mut s = 0.0;
    for x in xs {
        s += x;
    }
    s
}

fn py_round2(x: f64) -> f64 {
    format!("{:.2}", x).parse().unwrap_or(x)
}

struct Out {
    big: bool,
    trend: bool,
    up: bool,
    r: Option<f64>,
    body: f64,
}

fn outcome(b: &D, atr: f64) -> Out {
    let r0 = rng(b);
    let r = if r0 != 0.0 { r0 } else { 1e-12 };
    Out { big: r >= atr, trend: (b.c - b.o).abs() / r >= TREND, up: b.c > b.o, r: if atr != 0.0 { Some(r / atr) } else { None }, body: (b.c - b.o).abs() / r }
}

fn features(ds: &[D], i: usize) -> Option<(Vec<String>, f64)> {
    if i < 41 {
        return None;
    }
    let atr = psum(ds[i - 20..i].iter().map(rng)) / 20.0;
    if atr == 0.0 {
        return None;
    }
    let (p, pp) = (&ds[i - 1], &ds[i - 2]);
    let r1 = rng(p) / atr;
    let mut out = vec![if r1 < 0.7 { "r1:narrow" } else if r1 >= 1.5 { "r1:wide" } else { "r1:norm" }.to_string()];
    if rng(p) <= ds[i - 7..i].iter().map(rng).fold(f64::INFINITY, f64::min) {
        out.push("nr7".into());
    }
    if p.h <= pp.h && p.l >= pp.l {
        out.push("inside".into());
    }
    if rng(p) != 0.0 && (p.c - p.o).abs() / rng(p) >= TREND {
        out.push("t1".into());
    }
    let wk = |day: i64| day - wd(day);
    let this_w = wk(ds[i].day);
    let prev: Vec<&D> = ds[i.saturating_sub(15)..i].iter().filter(|b| wk(b.day) < this_w).collect();
    if let Some(last) = prev.last() {
        let lw = wk(last.day);
        let pw: Vec<&&D> = prev.iter().filter(|b| wk(b.day) == lw).collect();
        let hi = pw.iter().map(|b| b.h).fold(f64::NEG_INFINITY, f64::max);
        let lo = pw.iter().map(|b| b.l).fold(f64::INFINITY, f64::min);
        out.push(if p.c > hi { "w:above" } else if p.c < lo { "w:below" } else { "w:in" }.into());
    }
    let wtd: Vec<&D> = ds[i.saturating_sub(6)..i].iter().filter(|b| wk(b.day) == this_w).collect();
    let mut weeks: Vec<(i64, Vec<&D>)> = vec![];
    for b in &ds[i.saturating_sub(45)..i] {
        let k = wk(b.day);
        match weeks.iter_mut().find(|x| x.0 == k) {
            Some(x) => x.1.push(b),
            None => weeks.push((k, vec![b])),
        }
    }
    let wr: Vec<f64> = weeks.iter().filter(|(k, v)| *k < this_w && v.len() >= 4)
        .map(|(_, v)| v.iter().map(|x| x.h).fold(f64::NEG_INFINITY, f64::max) - v.iter().map(|x| x.l).fold(f64::INFINITY, f64::min)).collect();
    if !wtd.is_empty() && !wr.is_empty() {
        let span = wtd.iter().map(|b| b.h).fold(f64::NEG_INFINITY, f64::max) - wtd.iter().map(|b| b.l).fold(f64::INFINITY, f64::min);
        if span >= psum(wr.iter().copied()) / wr.len() as f64 {
            out.push("wk:used".into());
        }
    }
    let ma = psum(ds[i - 20..i].iter().map(|b| b.c)) / 20.0;
    out.push(if p.c > ma { "ma:above" } else { "ma:below" }.into());
    out.push(format!("dow:{}", wd(ds[i].day)));
    Some((out, atr))
}

#[derive(Clone, Default)]
struct Cnt {
    n: i64,
    big: i64,
    trend: i64,
    up: i64,
}

impl Cnt {
    fn json(&self) -> Value {
        json!({"n": self.n, "big": self.big, "trend": self.trend, "up": self.up})
    }
    fn p(&self, k: &str) -> f64 {
        if self.n == 0 {
            return 0.0;
        }
        (match k { "big" => self.big, "trend" => self.trend, _ => self.up }) as f64 / self.n as f64
    }
    fn from(v: &Value) -> Option<Cnt> {
        let g = |k: &str| -> Option<i64> {
            match v.get(k) {
                Some(Value::Number(n)) => n.as_i64(),
                Some(Value::Bool(b)) => Some(*b as i64),
                None => Some(0),
                _ => None,
            }
        };
        Some(Cnt { n: g("n")?, big: g("big")?, trend: g("trend")?, up: g("up")? })
    }
}

struct Stats {
    base: Cnt,
    cond: Vec<(String, Cnt)>,
}

impl Stats {
    fn json(&self) -> Value {
        let mut m = Map::new();
        for (k, c) in &self.cond {
            m.insert(k.clone(), c.json());
        }
        json!({"base": self.base.json(), "cond": m})
    }
    fn from(v: &Value) -> Option<Stats> {
        let mut cond = vec![];
        for (k, c) in v.get("cond")?.as_object()? {
            cond.push((k.clone(), Cnt::from(c)?));
        }
        Some(Stats { base: Cnt::from(v.get("base")?)?, cond })
    }
    fn get(&self, k: &str) -> Option<&Cnt> {
        self.cond.iter().find(|x| x.0 == k).map(|x| &x.1)
    }
}

fn build_stats(ds: &[D], upto: usize) -> Stats {
    let mut st = Stats { base: Cnt::default(), cond: vec![] };
    for i in 41..upto {
        let Some((fs, atr)) = features(ds, i) else { continue };
        let o = outcome(&ds[i], atr);
        let add = |c: &mut Cnt| {
            c.n += 1;
            c.big += o.big as i64;
            c.trend += o.trend as i64;
            c.up += o.up as i64;
        };
        add(&mut st.base);
        for k in fs {
            match st.cond.iter_mut().find(|x| x.0 == k) {
                Some(x) => add(&mut x.1),
                None => {
                    let mut c = Cnt::default();
                    add(&mut c);
                    st.cond.push((k, c));
                }
            }
        }
    }
    st
}

struct Pred {
    vals: [(f64, f64); 3],       // big · trend · up (값, 평소)
    conds: Vec<Value>,
    size: &'static str,
    shape: &'static str,
    dir: &'static str,
}

fn predict(st: &Stats, fs: &[String]) -> Pred {
    let keys = ["big", "trend", "up"];
    let mut vals = [(0.0, 0.0); 3];
    for (ki, key) in keys.iter().enumerate() {
        let bp = st.base.p(key);
        let lifts: Vec<f64> = fs.iter().filter_map(|k| st.get(k)).filter(|c| c.n >= MIN_N).map(|c| c.p(key) - bp).collect();
        let v = bp + if lifts.is_empty() { 0.0 } else { psum(lifts.iter().copied()) / lifts.len() as f64 };
        vals[ki] = (v.clamp(0.0, 1.0), bp);
    }
    let mut conds = vec![];
    for k in fs {
        if let Some(c) = st.get(k).filter(|c| c.n >= MIN_N) {
            conds.push(json!({"k": k, "n": c.n, "big": crate::fx::py_round(c.p("big") * 100.0), "trend": crate::fx::py_round(c.p("trend") * 100.0),
                              "up": crate::fx::py_round(c.p("up") * 100.0)}));
        }
    }
    let gap = 0.08;
    let (b, t, u) = (vals[0], vals[1], vals[2]);
    let size = if b.0 >= b.1 + gap { "big" } else if b.0 <= b.1 - gap { "small" } else { "mid" };
    let shape = if t.0 >= t.1 + gap { "trend" } else if t.0 <= t.1 - gap { "box" } else { "mid" };
    let dir = if u.0 >= 0.58 { "up" } else if u.0 <= 0.42 { "down" } else { "none" };
    Pred { vals, conds, size, shape, dir }
}

fn backtest(ds: &[D], days: usize) -> Value {
    let mut res = [(0i64, 0i64); 3];
    let mut st: Option<Stats> = None;
    let mut made: i64 = -999;
    let start = 300.max(ds.len().saturating_sub(days));
    for i in start..ds.len() {
        if i as i64 - made >= 20 || st.is_none() {
            st = Some(build_stats(ds, i));
            made = i as i64;
        }
        let Some((fs, atr)) = features(ds, i) else { continue };
        let pr = predict(st.as_ref().unwrap(), &fs);
        let o = outcome(&ds[i], atr);
        if pr.size != "mid" {
            res[0].0 += 1;
            res[0].1 += ((pr.size == "big") == o.big) as i64;
        }
        if pr.shape != "mid" {
            res[1].0 += 1;
            res[1].1 += ((pr.shape == "trend") == o.trend) as i64;
        }
        if pr.dir != "none" {
            res[2].0 += 1;
            res[2].1 += ((pr.dir == "up") == o.up) as i64;
        }
    }
    json!({"size": {"n": res[0].0, "ok": res[0].1}, "shape": {"n": res[1].0, "ok": res[1].1}, "dir": {"n": res[2].0, "ok": res[2].1}})
}

fn score(pred: &Value, o: &Out) -> Value {
    let s = pred.get("size").and_then(|v| v.as_str());
    let sh = pred.get("shape").and_then(|v| v.as_str());
    let d = pred.get("dir").and_then(|v| v.as_str());
    let f = |v: Option<&str>, none: &str, yes: &str, ob: bool| -> Value {
        match v {
            None => Value::Null,
            Some(x) if x == none => Value::Null,
            Some(x) => json!((x == yes) == ob),
        }
    };
    json!({"size": f(s, "mid", "big", o.big), "shape": f(sh, "mid", "trend", o.trend), "dir": f(d, "none", "up", o.up)})
}

// ── 데이터 ──
fn iso_utc(t: f64) -> String {
    crate::sess::iso_utc(t)
}

async fn daily(data: &Path, http: &reqwest::Client, group: &str) -> Option<Vec<D>> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let aid: i64 = c.query_row("SELECT id FROM accounts WHERE lock_enabled = 1 ORDER BY id LIMIT 1", [], |r| r.get(0)).ok()?;
    let now = now_s();
    let url = format!("http://127.0.0.1:{}/rates", crate::WORKER_PORT_BASE + aid);
    let r = tokio::time::timeout(std::time::Duration::from_secs(30), http.get(url).query(&[
        ("symbol", group.to_string()), ("timeframe", "D1".into()), ("from_ts", iso_utc(now - (HIST * 2 * 86400) as f64)),
        ("to_ts", iso_utc(now + 86400.0)), ("count", HIST.to_string())]).send()).await.ok()?.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let rows: Value = r.json().await.ok()?;
    let mut ds = vec![];
    for x in rows.as_array()? {
        if !crate::pyfmt::truthy(x.get("open")) {
            continue;
        }
        let num = |k: &str| -> Option<f64> { match x.get(k)? { Value::Number(n) => n.as_f64(), Value::String(s) => s.trim().parse().ok(), _ => None } };
        let t = num("time")? as i64;
        let day = (t + 12 * 3600).div_euclid(86400);
        if wd(day) >= 5 {
            continue;
        }
        ds.push(D { t, k: ymd(day), day, o: num("open")?, h: num("high")?, l: num("low")?, c: num("close")?, future: false });
    }
    ds.sort_by_key(|b| b.t);
    Some(ds)
}

fn today_index(ds: &[D], now: f64) -> usize {
    match ds.last() {
        Some(b) if (b.t + 86400) as f64 > now => ds.len() - 1,
        _ => ds.len(),
    }
}

/// refresh(group, d) - d 를 고침 · Err = 이 종목은 건너뜀 (Python 도 오류로 건너뜀)
async fn refresh(data: &Path, http: &reqwest::Client, group: &str, d: &mut Map<String, Value>) -> Result<(), String> {
    let ds = daily(data, http, group).await.ok_or("일봉 못 받음")?;
    if ds.len() < 120 {
        return Err(format!("일봉이 {}개뿐", ds.len()));
    }
    if !d.get("stats").map(|v| v.is_object()).unwrap_or(false) {
        if d.contains_key("stats") {
            return Err("stats 모양".into());
        }
        d.insert("stats".into(), json!({}));
    }
    let now = now_s();
    let mut gst = match d["stats"].get(group) {
        Some(v) if crate::pyfmt::truthy(Some(v)) => v.as_object().ok_or("gst")?.clone(),
        _ => Map::new(),
    };
    let at = match gst.get("at") { None | Some(Value::Null) => 0.0, Some(v) => v.as_f64().ok_or("at")? };
    let ti = today_index(&ds, now);
    if now - at > 20.0 * 3600.0 {
        let st = build_stats(&ds, ti);
        let bt = backtest(&ds[..ti], 250);
        gst = Map::new();
        gst.insert("at".into(), json!(now));
        gst.insert("st".into(), st.json());
        gst.insert("bt".into(), bt);
        gst.insert("from".into(), json!(ds[0].k));
        gst.insert("days".into(), json!(ds.len()));
        d["stats"].as_object_mut().unwrap().insert(group.into(), Value::Object(gst.clone()));
    }
    let mut ds = ds;
    let i = ti;
    if i == ds.len() {
        let last = ds.last().unwrap().clone();
        let mut nd = last.day + 1;
        while wd(nd) >= 5 {
            nd += 1;
        }
        ds.push(D { t: last.t + 86400, k: ymd(nd), day: nd, o: last.c, h: last.c, l: last.c, c: last.c, future: true });
    }
    if !d.get("days").map(|v| v.is_object()).unwrap_or(false) {
        if d.contains_key("days") {
            return Err("days 모양".into());
        }
        d.insert("days".into(), json!({}));
    }
    if let Some((fs, atr)) = features(&ds, i) {
        let key = format!("{}|{group}", ds[i].k);
        let days = d.get_mut("days").unwrap().as_object_mut().unwrap();
        let row = days.entry(key).or_insert_with(|| json!({}));
        let row = row.as_object_mut().ok_or("row")?;
        if !row.contains_key("auto") {
            let st = Stats::from(gst.get("st").ok_or("st")?).ok_or("st 모양")?;
            let pr = predict(&st, &fs);
            let r100 = |x: f64| crate::fx::py_round(x * 100.0);
            row.insert("auto".into(), json!({"size": pr.size, "shape": pr.shape, "dir": pr.dir,
                "p": {"big": r100(pr.vals[0].0), "trend": r100(pr.vals[1].0), "up": r100(pr.vals[2].0)},
                "base": {"big": r100(pr.vals[0].1), "trend": r100(pr.vals[1].1), "up": r100(pr.vals[2].1)},
                "conds": pr.conds, "atr": atr, "t": now}));
        }
    }
    // 끝난 날 채점
    let mut by: Vec<(String, usize)> = vec![];
    for (j, b) in ds.iter().enumerate() {
        if b.future {
            continue;
        }
        match by.iter_mut().find(|x| x.0 == b.k) {
            Some(x) => x.1 = j,
            None => by.push((b.k.clone(), j)),
        }
    }
    let days = d.get_mut("days").unwrap().as_object_mut().unwrap();
    for (key, row) in days.iter_mut() {
        let Some((k, g)) = key.split_once('|') else { return Err("key".into()) };
        let Some(row) = row.as_object_mut() else { return Err("row".into()) };
        if g != group || row.contains_key("actual") {
            continue;
        }
        let Some(&(_, j)) = by.iter().find(|x| x.0 == k) else { continue };
        let b = &ds[j];
        if (b.t + 86400) as f64 > now {
            continue;
        }
        let atr = match row.get("auto") {
            None => None,
            Some(Value::Object(a)) => match a.get("atr") { None | Some(Value::Null) => None, Some(v) => Some(v.as_f64().ok_or("atr")?) },
            Some(_) => return Err("auto 모양".into()),
        }.filter(|x| *x != 0.0).or_else(|| features(&ds, j).map(|f| f.1));
        let Some(atr) = atr.filter(|x| *x != 0.0) else { continue };
        let o = outcome(b, atr);
        row.insert("actual".into(), json!({"big": o.big, "trend": o.trend, "up": o.up, "r": o.r, "body": o.body, "range": py_round2(rng(b))}));
        for who in ["auto", "mine"] {
            if crate::pyfmt::truthy(row.get(who)) {
                let sc = score(&row[who], &o);
                row.get_mut(who).unwrap().as_object_mut().ok_or("who")?.insert("score".into(), sc);
            }
        }
    }
    Ok(())
}

fn load(data: &Path) -> Option<Map<String, Value>> {
    match std::fs::read(data.join("forecast.json")) {
        Err(_) => Some(json!({"days": {}, "stats": {}}).as_object().unwrap().clone()),
        Ok(b) => match serde_json::from_slice::<Value>(&b) {
            Ok(Value::Object(m)) => Some(m),
            Ok(_) => None,
            Err(_) => {
                // NaN 등 Python 만 읽는 모양이면 건드리지 않음 · 깨진 파일은 Python 도 빈 것으로 봄
                let s = String::from_utf8_lossy(&b);
                if s.contains("NaN") || s.contains("Infinity") { None } else { Some(json!({"days": {}, "stats": {}}).as_object().unwrap().clone()) }
            }
        },
    }
}

fn save(data: &Path, d: &mut Map<String, Value>) {
    if let Some(Value::Object(days)) = d.get_mut("days") {
        let mut keys: Vec<String> = days.keys().cloned().collect();
        keys.sort();
        if keys.len() > 1000 {
            for k in &keys[..keys.len() - 1000] {
                days.shift_remove(k);
            }
        }
    }
    let tmp = data.join("forecast.json.tmp");
    if let Ok(s) = serde_json::to_string(&Value::Object(d.clone())) {
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, data.join("forecast.json"));
        }
    }
}

struct Cfg {
    enabled: bool,
    groups: Vec<String>,
}

fn cfg(st: &Value) -> Option<Cfg> {
    let raw = match st.get("forecast") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => v.as_object()?.clone(),
        _ => Map::new(),
    };
    let groups = match raw.get("groups") {
        Some(Value::Array(a)) => a.iter().map(crate::settings::py_str).collect(),
        _ => vec!["nasdaq".into(), "gold".into()],
    };
    Some(Cfg { enabled: raw.get("enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(false), groups })
}

// ── 글 (forecast.text · markup) ──
fn kr(map: &str, k: &str) -> String {
    let v: Value = serde_json::from_str(map).unwrap();
    v.get(k).and_then(|x| x.as_str()).map(String::from).unwrap_or_else(|| k.to_string())
}
const SIZE_KR: &str = r#"{"big": "큰 장", "mid": "보통", "small": "작은 장"}"#;
const SHAPE_KR: &str = r#"{"trend": "추세일", "mid": "보통", "box": "박스일"}"#;
const DIR_KR: &str = r#"{"up": "상승", "down": "하락", "none": "모름"}"#;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

fn pct(a: &Value) -> String {
    let (ok, n) = (a[0].as_i64().unwrap_or(0), a[1].as_i64().unwrap_or(0));
    if n != 0 { format!("{}% ({ok}/{n})", crate::fx::py_round(ok as f64 / n as f64 * 100.0)) } else { "-".into() }
}

fn text(v: &Map<String, Value>) -> Option<String> {
    let mut l = vec!["🔮 <b>오늘 장 예측</b> (일봉 · 주봉)".to_string()];
    for (_, x) in v {
        let a = &x["auto"];
        l.push(format!("\n<b>{}</b> {}", esc(&crate::settings::py_str(&x["label"])), x["day"].as_str().unwrap_or("")));
        if !crate::pyfmt::truthy(Some(a)) {
            l.push("· 아직 예측 없음".into());
            continue;
        }
        let s = |k: &str| a[k].as_str().map(String::from);
        let (sz, sh, dr) = (s("size")?, s("shape")?, s("dir")?);
        if !a["p"].is_object() || !a["base"].is_object() {
            return None;                               // Python 은 여기서 KeyError
        }
        l.push(format!("🤖 <b>{} · {} · 방향 {}</b>", kr(SIZE_KR, &sz), kr(SHAPE_KR, &sh), if dr != "none" { kr(DIR_KR, &dr) } else { "우세 없음".into() }));
        let n = |o: &str, k: &str| -> String { crate::settings::py_str(&a[o][k]) };
        l.push(format!("   큰 장 {}% (평소 {}%) · 추세일 {}% (평소 {}%) · 상승 {}%", n("p", "big"), n("base", "big"), n("p", "trend"), n("base", "trend"), n("p", "up")));
        for c in a["conds"].as_array().cloned().unwrap_or_default().iter().take(5) {
            let k = c["k"].as_str().unwrap_or("");
            let cond: Value = serde_json::from_str(crate::views::COND_KR_PUB).unwrap();
            let name = cond.get(k).and_then(|x| x.as_str()).unwrap_or(k).to_string();
            l.push(format!("   - {}: 큰 장 {}% · 추세일 {}% (n={})", esc(&name), crate::settings::py_str(&c["big"]), crate::settings::py_str(&c["trend"]), crate::settings::py_str(&c["n"])));
        }
        let m = &x["mine"];
        if crate::pyfmt::truthy(Some(m)) {
            let ms = |k: &str| m[k].as_str().map(String::from);
            let note = match m.get("note") { Some(Value::String(t)) if !t.is_empty() => format!(" - {}", esc(t)), Some(v) if crate::pyfmt::truthy(Some(v)) => return None, _ => String::new() };
            l.push(format!("✍️ 내 예측: <b>{} · {} · {}</b>{note}", kr(SIZE_KR, &ms("size")?), kr(SHAPE_KR, &ms("shape")?), kr(DIR_KR, &ms("dir")?)));
        }
        let bt = &x["bt"];
        if crate::pyfmt::truthy(Some(bt)) {
            let p2 = |k: &str| pct(&json!([bt[k]["ok"], bt[k]["n"]]));
            l.push(format!("📏 최근 250일 자동 예측 적중 (그날 전 데이터로만): 크기 {} · 모양 {} · 방향 {}", p2("size"), p2("shape"), p2("dir")));
        }
        let t = &x["tally"];
        let any = ["auto", "mine"].iter().any(|w| ["size", "shape", "dir"].iter().any(|k| t[w][k][1].as_i64().unwrap_or(0) != 0));
        if any {
            l.push(format!("🏁 실제 채점 누적 - 🤖 크기 {} · 모양 {} · 방향 {}", pct(&t["auto"]["size"]), pct(&t["auto"]["shape"]), pct(&t["auto"]["dir"])));
            l.push(format!("                 ✍️ 크기 {} · 모양 {} · 방향 {}", pct(&t["mine"]["size"]), pct(&t["mine"]["shape"]), pct(&t["mine"]["dir"])));
        }
    }
    l.push("\n<i>큰 장 = 오늘 폭이 지난 20일 평균 폭 이상 · 추세일 = 몸통이 폭의 60% 이상. 방향은 대개 반반이에요.</i>".into());
    l.push("<i>아래 버튼으로 내 예측을 넣으세요 (장 끝나면 같이 채점)</i>".into());
    Some(l.join("\n"))
}

fn markup(st: &Value, groups: &[String]) -> Value {
    let mut rows = vec![];
    for g in groups {
        let lab = crate::views::glabel_pub(st, g).map(|v| crate::settings::py_str(&v)).unwrap_or_else(|| g.clone());
        rows.push(json!([{"text": format!("{lab} 큰"), "callback_data": format!("fc:{g}:size:big")}, {"text": "보통", "callback_data": format!("fc:{g}:size:mid")},
                         {"text": "작은", "callback_data": format!("fc:{g}:size:small")}]));
        rows.push(json!([{"text": format!("{lab} 추세"), "callback_data": format!("fc:{g}:shape:trend")}, {"text": "박스", "callback_data": format!("fc:{g}:shape:box")},
                         {"text": "▲", "callback_data": format!("fc:{g}:dir:up")}, {"text": "▼", "callback_data": format!("fc:{g}:dir:down")}]));
    }
    json!({"inline_keyboard": rows})
}

/// 텔레그램 /예측 (인자 없이) - 새로 매기고 저장한 뒤 오늘 예측 글 · 버튼 (forecast.cmd 의 보기). 하나라도 실패하면 None → Python
pub async fn cmd_view(data: &Path, http: &reqwest::Client) -> Option<(String, Value)> {
    let st = crate::settings::get(data).ok()?;
    let c = cfg(&st)?;
    let mut d = load(data)?;
    for g in &c.groups {
        if let Err(e) = refresh(data, http, g, &mut d).await {
            eprintln!("[rs forecast] /예측 {g}: {e} - Python 에게");
            return None;
        }
    }
    save(data, &mut d);
    let Some(v) = crate::views::forecast_view(data, &st, &Value::Object(d.clone()), &c.groups) else { eprintln!("[rs forecast] /예측 보기 못 만듦 - Python 에게"); return None };
    let t = text(&v)? + "\n\n<i>/예측 나스닥 큰 추세 상승 [메모] · /예측 기록 · /예측 켜기 · 끄기 (아침 메시지)</i>";
    Some((t, markup(&st, &c.groups)))
}

pub async fn check_once(data: &Path, http: &reqwest::Client, py: &str) {
    let nc = crate::notify::Ctx { data, http, py };
    let Some((st, token, main)) = crate::notify::tg(&nc) else { return };
    let Some(c) = cfg(&st) else { return };
    let Some(mut d) = load(data) else { return };
    for g in &c.groups {
        if let Err(e) = refresh(data, http, g, &mut d).await {
            eprintln!("[rs forecast] {g} 건너뜀: {e}");
        }
    }
    save(data, &mut d);
    if !c.enabled {
        return;
    }
    let Some(v) = crate::views::forecast_view(data, &st, &Value::Object(d.clone()), &c.groups) else { return };
    let day = v.values().filter_map(|x| x["day"].as_str()).max().unwrap_or("").to_string();
    let sent = d.get("sent").and_then(|x| x.as_str()).unwrap_or("");
    let all_auto = v.values().all(|x| crate::pyfmt::truthy(x.get("auto")));
    if !day.is_empty() && sent != day && all_auto {
        d.insert("sent".into(), json!(day));
        save(data, &mut d);
        let Some(t) = text(&v) else { return };
        let Some(lv) = crate::notify::level_of(&st, Some("forecast")) else { return };
        let t = match lv.as_str() {
            "urgent" => {
                let (first, rest) = match t.split_once('\n') { Some((a, b)) => (a, Some(b)), None => (t.as_str(), None) };
                format!("<b>🔴🔴🔴 긴급 🔴🔴🔴</b>\n{first}\n━━━━━━━━━━━━━━{}", rest.map(|r| format!("\n{r}")).unwrap_or_default())
            }
            "high" => format!("🟠 <b>중요</b> · {t}"),
            "off" => return,
            _ => t,
        };
        if token.is_empty() || main.is_empty() {
            return;
        }
        let Some(cid) = crate::notify::rooms_to(&st, "forecast", &main) else { return };
        let mut body = json!({"chat_id": cid, "text": t, "parse_mode": "HTML", "reply_markup": markup(&st, &c.groups), "disable_web_page_preview": true});
        if lv == "quiet" {
            body["disable_notification"] = json!(true);
        }
        crate::notify::call(&nc, &token, "sendMessage", &body).await;
        eprintln!("[rs forecast] {day} 아침 예측 보냄");
    }
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_forecast.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_FC_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(90))).await;
    loop {
        check_once(&data, &http, &py).await;
        tokio::time::sleep(std::time::Duration::from_secs(LOOP_SEC)).await;
    }
}

/// 🔮 내 예측 저장 (services/forecast.py set_mine) → Ok(mine) · Err(Some(400 글)) · Err(None) = Python 에게
pub(crate) fn set_mine(data: &Path, group: &str, patch: &[(String, String)], note: Option<&str>) -> Result<Value, Option<String>> {
    let mut d = load(data).ok_or(None)?;
    let key = {
        let Some(Value::Object(days)) = d.get("days") else { return Err(None) };
        let mut ks: Vec<&String> = vec![];
        for (k, v) in days {
            if k.ends_with(&format!("|{group}")) {
                let Value::Object(row) = v else { return Err(None) };
                if row.contains_key("auto") {
                    ks.push(k);
                }
            }
        }
        ks.sort();
        match ks.last() { Some(k) => (*k).clone(), None => return Err(Some("오늘 예측이 아직 없어요 - 잠시 뒤 다시 해 보세요".into())) }
    };
    let Some(Value::Object(days)) = d.get_mut("days") else { return Err(None) };
    let Some(Value::Object(row)) = days.get_mut(&key) else { return Err(None) };
    if row.contains_key("actual") {
        return Err(Some("이미 끝난 날이라 바꿀 수 없어요".into()));
    }
    let m = row.entry("mine").or_insert_with(|| json!({"size": "mid", "shape": "mid", "dir": "none"}));
    let Value::Object(m) = m else { return Err(None) };
    for (k, v) in patch {
        m.insert(k.clone(), json!(v));
    }
    if let Some(n) = note {
        m.insert("note".into(), json!(n.chars().take(200).collect::<String>()));
    }
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    m.insert("t".into(), json!(t));
    let out = Value::Object(m.clone());
    save(data, &mut d);
    Ok(out)
}
