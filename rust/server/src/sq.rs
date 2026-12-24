//! 상위봉 볼린저 수렴 검증 (services/bb_squeeze.py 와 같게) - 텔레그램 /수렴 [일수] · /squeeze
use serde_json::{json, Map, Value};
use std::path::Path;

const TFS: [(&str, &str, i64, &str); 2] = [("4h", "H4", 4 * 3600, "4시간"), ("8h", "H8", 8 * 3600, "8시간")];
const BB_N: usize = 20;
const BB_K: f64 = 2.0;
const HIST: usize = 120;
const NARROW: f64 = 0.2;
const FLAT_N: usize = 5;
const FLAT_K: f64 = 0.5;
const TREND_N: usize = 30;
const TREND_K: f64 = 3.0;
const STRONG_K: f64 = 5.0;
const WAIT: usize = 40;
const FWD: usize = 6;
const START: usize = HIST + BB_N + TREND_N + FLAT_N;

#[derive(Clone, Copy)]
#[allow(dead_code)]
struct B {
    t: i64,
    o: f64,
    h: f64,
    l: f64,
    c: f64,
}

#[derive(Clone, Copy)]
struct Band {
    m: f64,
    up: f64,
    lo: f64,
    w: f64,
}

fn fsum(xs: impl IntoIterator<Item = f64>) -> f64 {
    crate::live::fsum(xs)
}

fn bands(cs: &[B]) -> Vec<Option<Band>> {
    let mut out = vec![None; cs.len()];
    for i in BB_N.saturating_sub(1)..cs.len() {
        if i + 1 < BB_N {
            continue;
        }
        let xs: Vec<f64> = cs[i + 1 - BB_N..=i].iter().map(|b| b.c).collect();
        let m = fsum(xs.iter().copied()) / BB_N as f64;
        let sd = (fsum(xs.iter().map(|x| crate::pyfmt::pypow(x - m, 2.0))) / BB_N as f64).sqrt();
        out[i] = Some(Band { m, up: m + BB_K * sd, lo: m - BB_K * sd, w: if m != 0.0 { 2.0 * BB_K * sd / m } else { 0.0 } });
    }
    out
}

fn atrs(cs: &[B]) -> Vec<Option<f64>> {
    let n = 14;
    if cs.is_empty() {
        return vec![];
    }
    let mut tr = vec![cs[0].h - cs[0].l];
    for w in cs.windows(2) {
        let (a, b) = (w[0], w[1]);
        let x = [b.h - b.l, (b.h - a.c).abs(), (b.l - a.c).abs()];
        tr.push(x.iter().copied().fold(None, |m: Option<f64>, v| Some(match m { Some(m) if m >= v => m, _ => v })).unwrap());
    }
    (0..cs.len()).map(|i| if i < n { None } else { Some(fsum(tr[i + 1 - n..=i].iter().copied()) / n as f64) }).collect()
}

struct St {
    pct: f64,
    narrow: bool,
    flat: bool,
    trend: f64,
    dir: i64,
}

fn state_at(bb: &[Option<Band>], at: &[Option<f64>], i: usize) -> Option<St> {
    if i < START {
        return None;
    }
    let b = bb[i]?;
    let a = at[i].filter(|v| *v != 0.0)?;
    let w = b.w;
    let hist: Vec<f64> = (i - HIST..i).filter_map(|k| bb[k].map(|x| x.w)).collect();
    let pct = if hist.is_empty() { 1.0 } else { hist.iter().filter(|x| **x < w).count() as f64 / hist.len() as f64 };
    let flat = (b.m - bb[i - FLAT_N]?.m).abs() <= FLAT_K * a;
    let tr = (bb[i - FLAT_N]?.m - bb[i - FLAT_N - TREND_N]?.m) / a;
    Some(St { pct, narrow: pct <= NARROW, flat, trend: tr, dir: if tr >= TREND_K { 1 } else if tr <= -TREND_K { -1 } else { 0 } })
}

#[derive(Clone)]
struct Ep {
    t: i64,
    dir: i64,
    trend: f64,
    brk: i64,
    wait: Option<usize>,
    fw: Option<f64>,
    open: bool,
}

fn episodes(cs: &[B]) -> Vec<Ep> {
    let (bb, at) = (bands(cs), atrs(cs));
    let (mut out, mut i, n) = (vec![], START, cs.len());
    while i < n {
        let s = match state_at(&bb, &at, i) {
            Some(s) if s.narrow && s.flat => s,
            _ => {
                i += 1;
                continue;
            }
        };
        let (mut brk, mut j) = (0i64, None::<usize>);
        for k in i + 1..n.min(i + WAIT + 1) {
            let Some(b) = bb[k] else { continue };
            if cs[k].c > b.up {
                brk = 1;
                j = Some(k);
                break;
            }
            if cs[k].c < b.lo {
                brk = -1;
                j = Some(k);
                break;
            }
        }
        let mut fw = None;
        if let Some(j) = j {
            if j + FWD < n {
                if let Some(a) = at[j].filter(|v| *v != 0.0) {
                    fw = Some(brk as f64 * (cs[j + FWD].c - cs[j].c) / a);
                }
            }
        }
        out.push(Ep { t: cs[i].t, dir: s.dir, trend: crate::settings::py_round(s.trend, 2), brk, wait: j.map(|j| j - i), fw, open: j.is_none() && i + WAIT >= n });
        i = match j { Some(j) => j + 1, None => i + WAIT + 1 };
    }
    out
}

fn rate(eps: &[&Ep]) -> (usize, f64) {
    let xs: Vec<&&Ep> = eps.iter().filter(|e| e.dir != 0 && e.brk != 0).collect();
    if xs.is_empty() {
        return (0, 0.0);
    }
    (xs.len(), xs.iter().filter(|e| e.brk == e.dir).count() as f64 / xs.len() as f64)
}

struct Rep {
    all: usize,
    no_trend: usize,
    no_break: usize,
    n: usize,
    hit: f64,
    ci: f64,
    strong: (usize, f64),
    early: (usize, f64),
    late: (usize, f64),
    up: (usize, f64),
    down: (usize, f64),
    fw_with: (usize, Option<f64>),
    fw_against: (usize, Option<f64>),
    wait: Option<f64>,
    trend: usize,
}

fn avg(xs: &[f64]) -> Option<f64> {
    if xs.is_empty() { None } else { Some(fsum(xs.iter().copied()) / xs.len() as f64) }
}

fn report(eps: &[Ep]) -> Rep {
    let done: Vec<&Ep> = eps.iter().filter(|e| !e.open).collect();
    let tr: Vec<&Ep> = done.iter().filter(|e| e.dir != 0).copied().collect();
    let strong: Vec<&Ep> = tr.iter().filter(|e| e.trend.abs() >= STRONG_K).copied().collect();
    let k = (tr.len() as f64 * 0.6) as usize;
    let (n, hit) = rate(&tr);
    let fw_with: Vec<f64> = tr.iter().filter(|e| e.brk != 0 && e.brk == e.dir).filter_map(|e| e.fw).collect();
    let fw_against: Vec<f64> = tr.iter().filter(|e| e.brk != 0 && e.brk != e.dir).filter_map(|e| e.fw).collect();
    let ups: Vec<&Ep> = tr.iter().filter(|e| e.dir > 0).copied().collect();
    let downs: Vec<&Ep> = tr.iter().filter(|e| e.dir < 0).copied().collect();
    let waits: Vec<f64> = tr.iter().filter_map(|e| e.wait.filter(|w| *w != 0)).map(|w| w as f64).collect();
    Rep {
        all: done.len(), trend: tr.len(), no_trend: done.len() - tr.len(), no_break: tr.iter().filter(|e| e.brk == 0).count(),
        n, hit, ci: if n > 0 { 1.96 * (hit * (1.0 - hit) / n as f64).sqrt() } else { 0.0 },
        strong: rate(&strong), early: rate(&tr[..k]), late: rate(&tr[k..]), up: rate(&ups), down: rate(&downs),
        fw_with: (fw_with.len(), avg(&fw_with)), fw_against: (fw_against.len(), avg(&fw_against)), wait: avg(&waits),
    }
}

fn arrow(d: i64) -> &'static str {
    if d > 0 { "▲" } else if d < 0 { "▼" } else { "-" }
}

enum TfRes {
    Err(String),
    Ok { bars: usize, rep: Rep, eps: Vec<Ep>, now: Option<St> },
}

fn label(st: &Value, g: &str) -> Option<String> {
    let groups = match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|x| x.is_object() && crate::pyfmt::truthy(x.get("key")) && crate::pyfmt::truthy(x.get("names"))) => a.clone(),
        _ => vec![json!({"key": "gold", "label": "골드", "icon": "🧈"}), json!({"key": "nasdaq", "label": "나스닥", "icon": "🗽"}),
                  json!({"key": "oil", "label": "오일", "icon": "🛢️"}), json!({"key": "btc", "label": "비트", "icon": "₿"})],
    };
    let x = groups.into_iter().find(|x| x["key"].as_str() == Some(g)).unwrap_or(json!({}));
    let s = |v: Option<&Value>, d: &str| -> Option<String> {
        match v { None => Some(d.to_string()), Some(Value::String(s)) => Some(s.clone()), _ => None }
    };
    Some(format!("{} {}", s(x.get("icon"), "")?, s(x.get("label"), g)?).trim().to_string())
}

async fn bars(http: &reqwest::Client, aid: i64, group: &str, name: &str, sec: i64, start: f64, now: f64) -> Option<Vec<B>> {
    let url = format!("http://127.0.0.1:{}/rates", crate::WORKER_PORT_BASE + aid);
    let r = http.get(url).query(&[("symbol", group), ("timeframe", name), ("from_ts", &crate::sess::iso_utc(start)), ("to_ts", &crate::sess::iso_utc(now))])
        .timeout(std::time::Duration::from_secs(120)).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let rows: Value = r.json().await.ok()?;
    let mut out = vec![];
    for x in rows.as_array()? {
        if !crate::pyfmt::truthy(x.get("close")) {
            continue;
        }
        let f = |k: &str| x.get(k).and_then(|v| v.as_f64());
        out.push(B { t: f("time")?.trunc() as i64, o: f("open")?, h: f("high")?, l: f("low")?, c: f("close")? });
    }
    let mut out: Vec<B> = out.into_iter().filter(|b| ((b.t + sec) as f64) <= now).collect();
    out.sort_by_key(|b| b.t);
    Some(out)
}

fn pct0(x: f64) -> String {
    format!("{:.0}", x * 100.0)
}

fn render(days: i64, groups: &[(String, String, Vec<TfRes>)]) -> String {
    let mut l = vec![format!("🔬 <b>상위봉 볼린저 수렴 검증</b> · 지난 {days}일 · 4시간 · 8시간봉"),
                     "추세 뒤 20 볼린저가 좁아지고 평평해졌다가 밴드 밖으로 마감할 때, <b>원래 추세 방향</b>이었나".into(), String::new()];
    for (_, lab, tfs) in groups {
        l.push(format!("<b>{}</b>", crate::et::esc(lab)));
        let mut ns: Vec<(&str, &St)> = vec![];
        for ((_, _, _, kr), x) in TFS.iter().zip(tfs.iter()) {
            match x {
                TfRes::Err(e) => l.push(format!("  {kr}봉: {}", crate::et::esc(e))),
                TfRes::Ok { bars, rep: p, now, .. } => {
                    if let Some(s) = now {
                        ns.push((kr, s));
                    }
                    if p.n == 0 {
                        l.push(format!("  {kr}봉 {bars}개: 추세 뒤 수렴이 끝난 경우가 없어요 (수렴 {}번)", p.all));
                        continue;
                    }
                    let mark = if p.early.1 > 0.5 && p.late.1 > 0.5 { "✅ 꾸준" } else if p.early.1 < 0.5 && p.late.1 < 0.5 { "❌ 꾸준히 반대" } else { "들쭉날쭉" };
                    let low = if p.n < 30 { " · <i>표본이 적어 판단 보류</i>" } else { "" };
                    l.push(format!("  <b>{kr}봉</b> 원래 추세 방향 돌파 <b>{}%</b> ({}번 · ±{}%) · {mark}{low}", pct0(p.hit), p.n, pct0(p.ci)));
                    l.push(format!("    강한 추세(±{STRONG_K:.0} ATR) 뒤 {}% ({}번) · 상승 뒤 {}% ({}) · 하락 뒤 {}% ({}) · 앞 60% {}% · 뒤 40% {}%",
                                   pct0(p.strong.1), p.strong.0, pct0(p.up.1), p.up.0, pct0(p.down.1), p.down.0, pct0(p.early.1), pct0(p.late.1)));
                    let f = |v: (usize, Option<f64>)| match v.1 { Some(a) => format!("{a:+.2} ATR ({}번)", v.0), None => "-".into() };
                    l.push(format!("    돌파 뒤 {FWD}봉 흐름: 추세 방향 돌파 {} · 반대 방향 돌파 {}{}", f(p.fw_with), f(p.fw_against),
                                   match p.wait { Some(w) if w != 0.0 => format!(" · 수렴 뒤 돌파까지 평균 {w:.0}봉"), _ => String::new() }));
                    l.push(format!("    <i>수렴 {}번 중 추세 없음 {} · {WAIT}봉 안에 돌파 없음 {}</i>", p.all, p.no_trend, p.no_break));
                }
            }
        }
        if !ns.is_empty() {
            let parts: Vec<String> = ns.iter().map(|(kr, s)| {
                let stt = if s.narrow && s.flat { "수렴 중" } else if s.narrow { "좁음" } else if s.flat { "평평" } else { "수렴 아님" };
                format!("{kr} {stt} · 직전 추세 {} ({:+.1} ATR)", arrow(s.dir), s.trend)
            }).collect();
            l.push(format!("  지금: {}", parts.join(" | ")));
        }
        l.push(String::new());
    }
    l.push(format!("<i>좁음 = 폭이 직전 {HIST}봉 중 아래 {:.0}% · 평평 = 중심선이 {FLAT_N}봉 동안 ATR × {FLAT_K} 안 · 추세 = 중심선이 그 전 {TREND_N}봉 동안 ±{TREND_K:.0} ATR 이상", NARROW * 100.0));
    l.push("50% 근처 = 우위 없음 · ± = 95% 범위 (표본이 적으면 넓음) · 4시간봉 기준은 MT5 브로커 시각</i>".into());
    l.join("\n")
}

fn st_json(s: &St, t: i64) -> Value {
    json!({"pct": s.pct, "narrow": s.narrow, "flat": s.flat, "trend": s.trend, "dir": s.dir, "t": t})
}

fn save(data: &Path, now: f64, days: i64, groups: &[(String, String, Vec<TfRes>)], last_t: &[(String, &str, i64)]) {
    let mut gm = Map::new();
    for (g, lab, tfs) in groups {
        let (mut tm, mut nm) = (Map::new(), Map::new());
        for ((tf, _, _, _), x) in TFS.iter().zip(tfs.iter()) {
            match x {
                TfRes::Err(e) => {
                    tm.insert(tf.to_string(), json!({"error": e}));
                }
                TfRes::Ok { bars, rep: p, eps, now: ns } => {
                    let ep: Vec<Value> = eps[eps.len().saturating_sub(200)..].iter().map(|e| {
                        let mut v = json!({"t": e.t, "dir": e.dir, "trend": e.trend, "brk": e.brk, "wait": e.wait, "fw": e.fw});
                        if e.open {
                            v["open"] = json!(true);
                        }
                        v
                    }).collect();
                    let r = |x: (usize, f64)| json!([x.0, x.1]);
                    tm.insert(tf.to_string(), json!({"bars": bars, "eps": ep, "rep": {
                        "all": p.all, "trend": p.trend, "no_trend": p.no_trend, "no_break": p.no_break, "n": p.n, "hit": p.hit, "ci": p.ci,
                        "strong": r(p.strong), "early": r(p.early), "late": r(p.late), "up": r(p.up), "down": r(p.down),
                        "fw_with": [p.fw_with.0, p.fw_with.1], "fw_against": [p.fw_against.0, p.fw_against.1], "wait": p.wait}}));
                    let t = last_t.iter().find(|x| &x.0 == g && x.1 == *tf).map(|x| x.2).unwrap_or(0);
                    nm.insert(tf.to_string(), ns.as_ref().map(|s| st_json(s, t)).unwrap_or(Value::Null));
                }
            }
        }
        gm.insert(g.clone(), json!({"label": lab, "tf": tm, "now": nm}));
    }
    let res = json!({"at": crate::sess::iso_utc(now), "days": days, "groups": gm});
    let _ = std::fs::write(data.join("squeeze_check.json"), res.to_string());
}

/// /수렴 [일수] → 보낼 글들 (시세를 못 받으면 None → Python)
pub async fn cmd(data: &Path, http: &reqwest::Client, arg: &str, aid: Option<i64>, now: f64) -> Option<Vec<String>> {
    if arg.chars().any(|c| !c.is_ascii() && c.is_numeric()) {
        return None;
    }
    let mut days: i64 = 730;
    for x in arg.split(crate::tgset::py_space).filter(|x| !x.is_empty()) {
        let x = x.trim_end_matches('일');
        if !x.is_empty() && x.chars().all(|c| c.is_ascii_digit()) {
            let t = x.trim_start_matches('0');
            let v = if t.len() > 15 { 100000 } else { t.parse::<i64>().unwrap_or(0) };
            days = v.clamp(180, 1095);
        }
    }
    let mut out = vec![format!("🔬 지난 {days}일 4시간 · 8시간봉 볼린저 수렴을 찾아보고 있어요 (1분 안팎)…")];
    let Some(aid) = aid else {
        out.push("검증 실패: 잠금을 켠 계좌가 없어 시세를 못 받아요".into());
        return Some(out);
    };
    let t0 = std::time::Instant::now();
    let st = crate::settings::get(data).ok()?;
    let mut gl: Vec<String> = vec![];
    for g in crate::et::cfg(&st).groups {
        if !gl.contains(&g) {
            gl.push(g);
        }
    }
    let mut groups: Vec<(String, String, Vec<TfRes>)> = vec![];
    let mut last_t: Vec<(String, &str, i64)> = vec![];
    for g in gl {
        let lab = label(&st, &g)?;
        let mut tfs = vec![];
        for (tf, name, sec, kr) in TFS {
            let cs = bars(http, aid, &g, name, sec, now - days as f64 * 86400.0, now).await?;
            if cs.len() < START + 50 {
                tfs.push(TfRes::Err(format!("{kr}봉이 {}개뿐이에요 (MT5 과거 봉)", cs.len())));
                continue;
            }
            let eps = episodes(&cs);
            let rep = report(&eps);
            let (bb, at) = (bands(&cs), atrs(&cs));
            let ns = state_at(&bb, &at, cs.len() - 1);
            last_t.push((g.clone(), tf, cs[cs.len() - 1].t));
            tfs.push(TfRes::Ok { bars: cs.len(), rep, eps, now: ns });
        }
        groups.push((g, lab, tfs));
    }
    save(data, now, days, &groups, &last_t);
    let el = t0.elapsed().as_secs_f64();
    out.push(crate::rp::cut(&format!("{}\n<i>{el:.0}초 걸림</i>", render(days, &groups))));
    Some(out)
}
