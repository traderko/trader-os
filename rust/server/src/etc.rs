//! 🔬 /우위표 검증 [일수] · ⚠️ /우위표 경고 설정 (services/edge_check.py cmd · run · render · warn_cmd 를 옮김)
//!   지난 N일(기본 365) 1시간 · 2시간봉마다 그때 우위표 7칸을 다시 매겨 4시간 뒤 가격과 비교 · 내 거래와도 비교 → data/edge_check.json
use crate::et::{Cfg, C};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

const NAMES: [&str; 7] = ["더블비", "캔들", "이평", "지지저항", "추세", "이격도", "깨"];
const BB_NAMES: [&str; 5] = ["수축원비", "돌파더블비", "기본더블비", "변곡더블비", "예전 더 판정"];
const R_MIN_BAL: f64 = 50.0;
const WARMUP: usize = 130;
const WIN: usize = 200;
const H_FWD: i64 = 4;
static RUNNING: AtomicBool = AtomicBool::new(false);

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn sgn(x: f64) -> i64 {
    if x > 0.0 { 1 } else if x < 0.0 { -1 } else { 0 }
}

fn tf_kr(t: &str) -> &'static str {
    if t == "2h" { "2시간" } else { "1시간" }
}

// ── ⚠️ 경고 설정 (warn_cfg · save_warn · warn_cmd) ──
fn warn_cfg(st: &Value) -> (bool, i64, Vec<String>) {
    let raw = st.get("edge_warn").cloned().unwrap_or(json!({}));
    let mn = match raw.get("min") { None => 4, Some(v) => crate::pyfmt::int(v).and_then(|x| x.ok()).unwrap_or(4) }.clamp(1, 7);
    let gs = match raw.get("groups") { Some(Value::Array(a)) => a.iter().map(crate::settings::py_str).collect(), _ => vec!["nasdaq".to_string()] };
    (crate::pyfmt::truthy(raw.get("enabled")), mn, gs)
}

pub fn warn_cmd(data: &Path, w: &[String]) -> String {
    let st = crate::settings::get(data).unwrap_or(Value::Null);
    let mut head = String::new();
    let save = |p: Value| { let _ = crate::settings::update(data, &json!({"edge_warn": p}), false, None); };
    match w.first().map(|x| x.as_str()) {
        Some("켜기") | Some("on") => save(json!({"enabled": true})),
        Some("끄기") | Some("off") => save(json!({"enabled": false})),
        Some("기준") | Some("min") if w.len() > 1 && !w[1].trim_start_matches(['+', '-']).is_empty() && w[1].trim_start_matches(['+', '-']).chars().all(|c| c.is_ascii_digit()) => {
            if let Ok(v) = w[1].parse::<i64>() {
                save(json!({"min": v.abs()}));
            }
        }
        Some("종목") | Some("groups") => {
            let gs: Vec<String> = w[1..].iter().filter_map(|x| crate::tgx::gkey(&st, x)).collect();
            if gs.is_empty() {
                head = "종목 이름을 못 찾았어요 (예: /우위표 경고 종목 나스닥 골드)\n".into();
            } else {
                save(json!({"groups": gs}));
            }
        }
        _ => {}
    }
    let st = crate::settings::get(data).unwrap_or(Value::Null);
    let (on, mn, gs) = warn_cfg(&st);
    let c = crate::et::cfg(&st);
    format!("{head}⚠️ <b>우위표 반대 진입 경고 {}</b> · 합계 ±{mn} 이상이 반대일 때 · {} · {}봉 표\n<i>/우위표 경고 켜기 · 끄기 · 기준 4 · 종목 나스닥 골드\n종목마다 근거가 다를 수 있어요 - /우위표 검증 의 '내 거래' 줄에서 반대 · 강함이 같은 방향보다 나쁜 종목만 켜세요</i>",
            if on { "켜짐" } else { "꺼짐" }, if gs.is_empty() { "종목 없음".to_string() } else { gs.join(", ") }, tf_kr(&c.tf))
}

// ── 계산 ──
struct RowT {
    end: i64,
    v: Vec<i64>,
    fw: Option<f64>,
    di: f64,
    bb: [i64; 5],
}

fn atr(cs: &[C]) -> Option<f64> {
    let n = 14usize;
    if cs.len() < 2 {
        return None;
    }
    let s = cs.len().saturating_sub(n + 1);
    let prev = &cs[s..cs.len() - 1];
    let cur = &cs[(s + 1).min(cs.len())..];
    let trs: Vec<f64> = prev.iter().zip(cur.iter()).take(n).map(|(p, x)| x.h.max(p.c) - x.l.min(p.c)).collect();
    if trs.is_empty() { None } else { Some(trs.iter().sum::<f64>() / trs.len() as f64) }
}

fn table_rows(cs: &[C], h1: &[C], sec: i64, c: &Cfg) -> Vec<RowT> {
    let h1t: Vec<i64> = h1.iter().map(|b| b.t).collect();
    let mut out = vec![];
    for i in WARMUP..cs.len() {
        let win = &cs[(i + 1).saturating_sub(WIN)..=i];
        let x = cs[i];
        let tclose = x.t + sec;
        let j = h1t.partition_point(|t| *t <= tclose - 3600);
        let rows = crate::et::evaluate_pub(win, &h1[j.saturating_sub(60)..j], c);
        let Some(a) = atr(win).filter(|a| *a != 0.0) else { continue };
        let tt = tclose + H_FWD * 3600 - 3600;
        let k = h1t.partition_point(|t| *t < tt);
        let fw = if k < h1.len() && h1t[k] == tt { Some((h1[k].c - x.c) / a) } else { None };
        let last14 = &win[win.len().saturating_sub(14)..];
        let m = last14.iter().map(|b| b.c).sum::<f64>() / 14.0;
        out.push(RowT { end: tclose, v: rows.iter().map(|r| r.v).collect(), fw, di: 100.0 * (x.c - m) / m, bb: crate::et::bb_kind5(win, c.ma_fast as usize, &c.ma_type) });
    }
    out
}

/// (신호 수, 평균(흐름 뺌), 맞힌 비율)
fn edge(rows: &[RowT], all: &[RowT], sig: &dyn Fn(&RowT) -> i64) -> (usize, f64, f64) {
    let _ = all;
    let allf: Vec<f64> = rows.iter().filter_map(|r| r.fw).collect();
    if allf.is_empty() {
        return (0, 0.0, 0.0);
    }
    let drift = allf.iter().sum::<f64>() / allf.len() as f64;
    let (mut xs, mut hit) = (vec![], 0usize);
    for r in rows {
        let s = sig(r);
        if let (true, Some(fw)) = (s != 0, r.fw) {
            xs.push(s as f64 * (fw - drift));
            if s as f64 * fw > 0.0 {
                hit += 1;
            }
        }
    }
    let n = xs.len();
    (n, if n > 0 { xs.iter().sum::<f64>() / n as f64 } else { 0.0 }, if n > 0 { hit as f64 / n as f64 } else { 0.0 })
}

fn factor_report(rows: &[RowT], strong: i64) -> Value {
    let k = (rows.len() as f64 * 0.6) as usize;
    let e = |rs: &[RowT], f: &dyn Fn(&RowT) -> i64| { let x = edge(rs, rows, f); json!([x.0, x.1, x.2]) };
    let tot = |r: &RowT| sgn(r.v.iter().sum::<i64>() as f64);
    let mut fs = vec![];
    for i in 0..NAMES.len() {
        let f = move |r: &RowT| sgn(*r.v.get(i).unwrap_or(&0) as f64);
        fs.push(json!({"name": NAMES[i], "all": e(rows, &f), "early": e(&rows[..k], &f), "late": e(&rows[k..], &f)}));
    }
    let rev = |r: &RowT| if r.di >= 1.0 { -1 } else if r.di <= -1.0 { 1 } else if r.di >= 0.5 { 1 } else if r.di <= -0.5 { -1 } else { 0 };
    let trd = |r: &RowT| if r.di >= 0.5 { 1 } else if r.di <= -0.5 { -1 } else { 0 };
    let sqb = |r: &RowT| if r.bb[0].abs() == 2 { sgn(r.bb[0] as f64) } else { 0 };
    let mut bbs = vec![];
    for i in 0..BB_NAMES.len() {
        let f = move |r: &RowT| sgn(r.bb[i] as f64);
        bbs.push(json!({"name": BB_NAMES[i], "all": e(rows, &f), "early": e(&rows[..k], &f), "late": e(&rows[k..], &f)}));
    }
    json!({"n": rows.len(), "factors": fs, "total": e(rows, &tot),
           "strong": e(rows, &|r: &RowT| { let s: i64 = r.v.iter().sum(); if s.abs() >= strong { sgn(s as f64) } else { 0 } }),
           "di_rev": e(rows, &rev), "di_trend": e(rows, &trd), "sq_body": e(rows, &sqb), "bb": bbs})
}

/// trades: (진입 시각, 방향 ±1, 손익, 그때 잔고)
fn trade_report(rows: &[RowT], trades: &[(i64, i64, f64, Option<f64>)], strong: i64) -> Value {
    let ends: Vec<i64> = rows.iter().map(|r| r.end).collect();
    let keys = ["same_strong", "same", "zero", "opp", "opp_strong"];
    let mut b: std::collections::HashMap<&str, (Vec<f64>, [i64; 2])> = keys.iter().map(|k| (*k, (vec![], [0, 0]))).collect();
    for (open, side, net, bal) in trades {
        let i = ends.partition_point(|e| *e <= *open) as i64 - 1;
        if i < 0 || open - ends[i as usize] > 3 * 3600 {
            continue;
        }
        let s = rows[i as usize].v.iter().sum::<i64>() * side;
        let ks: Vec<&str> = if s >= strong { vec!["same_strong", "same"] } else if s > 0 { vec!["same"] } else if s == 0 { vec!["zero"] } else if s <= -strong { vec!["opp_strong", "opp"] } else { vec!["opp"] };
        let r = bal.filter(|x| *x >= R_MIN_BAL).map(|x| net / (x * 0.01));
        for kk in ks {
            let e = b.get_mut(kk).unwrap();
            if let Some(r) = r {
                e.0.push(r);
            }
            if *net != 0.0 {
                e.1[if *net > 0.0 { 0 } else { 1 }] += 1;
            }
        }
    }
    let mut o = serde_json::Map::new();
    for k in keys {
        let (v, w) = &b[k];
        o.insert(k.into(), json!({"n": v.len(), "avg": if v.is_empty() { Value::Null } else { json!(v.iter().sum::<f64>() / v.len() as f64) }, "win": w}));
    }
    Value::Object(o)
}

fn pct(x: &Value) -> String {
    format!("{:.0}%", x.as_f64().unwrap_or(0.0) * 100.0)
}

fn render(res: &Value, days: i64, strong: i64) -> String {
    let mut l = vec![format!("🔬 <b>우위표 검증</b> · 지난 {days}일 · {H_FWD}시간 뒤 가격 기준 (같은 기간 평균 흐름을 빼고 봄)"), String::new()];
    let trade_tf = res["trade_tf"].as_str().unwrap_or("1h").to_string();
    for (key, r) in res["groups"].as_object().cloned().unwrap_or_default() {
        if let Some(e) = r.get("error").and_then(|x| x.as_str()) {
            l.push(format!("<b>{}</b>: {}", esc(&key), esc(e)));
            continue;
        }
        for (tf, fr) in r["tf"].as_object().cloned().unwrap_or_default() {
            let (n, hit) = (fr["total"][0].as_u64().unwrap_or(0), &fr["total"][2]);
            let (ns, ms, hs) = (fr["strong"][0].as_u64().unwrap_or(0), fr["strong"][1].as_f64().unwrap_or(0.0), &fr["strong"][2]);
            l.push(format!("<b>{} · {}봉</b> {}개", esc(r["label"].as_str().unwrap_or("")), tf_kr(&tf), fr["n"]));
            l.push(format!("  합계 방향 맞힌 비율 <b>{}</b> ({n}번) · 강할 때(±{strong}) {} ({ns}번) · 평균 {:+.2}ATR", pct(hit), pct(hs), ms));
            let mk = |f: &Value| { let (e, la) = (f["early"][1].as_f64().unwrap_or(0.0), f["late"][1].as_f64().unwrap_or(0.0));
                if e > 0.0 && la > 0.0 { "꾸준 ✅" } else if e < 0.0 && la < 0.0 { "꾸준히 반대 ❌" } else { "들쭉날쭉" } };
            l.push(format!("  칸: {}", fr["factors"].as_array().cloned().unwrap_or_default().iter().map(|f| format!("{} {} {}", f["name"].as_str().unwrap_or(""), pct(&f["all"][2]), mk(f))).collect::<Vec<_>>().join(" · ")));
            if let Some(bb) = fr["bb"].as_array().filter(|a| !a.is_empty()) {
                l.push(format!("  더블비 나눠 보기: {} · 수축원비 몸통만 {} ({}번)", bb.iter().map(|f| format!("{} {} ({}번) {}", f["name"].as_str().unwrap_or(""), pct(&f["all"][2]), f["all"][0], mk(f))).collect::<Vec<_>>().join(" · "),
                               pct(&fr["sq_body"][2]), fr["sq_body"][0]));
            }
            l.push(format!("  이격도 과열 역방향(지금) {} vs 순방향 {}", pct(&fr["di_rev"][2]), pct(&fr["di_trend"][2])));
        }
        if let Some(tr) = r.get("trades").filter(|t| t.is_object()) {
            let f = |k: &str| match tr[k]["avg"].as_f64() { Some(a) => format!("{a:+.2}R ({}건)", tr[k]["n"]), None => "-".into() };
            l.push(format!("  내 거래 (진입 직전 {}봉 표와 비교): 같은 방향 · 강함 {} · 같은 방향 {} · 중립 {} · 반대 {} · <b>반대 · 강함 {}</b>", tf_kr(&trade_tf),
                           f("same_strong"), f("same"), f("zero"), f("opp"), f("opp_strong")));
        }
        l.push(String::new());
    }
    l.push("<i>맞힌 비율 50% 근처 = 방향 예측력 없음 · '꾸준' = 앞 60% 기간과 뒤 40% 기간 모두 맞는 쪽".into());
    l.push("매물대 보조 판정은 빼고 계산 · 나눠 들어간 거래는 한 건씩 셈 (숫자가 실제보다 강하게 보일 수 있음)</i>".into());
    l.join("\n")
}

fn trades_of(data: &Path, st: &Value, group: &str) -> Vec<(i64, i64, f64, Option<f64>)> {
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
    let Ok(mut q) = c.prepare("SELECT symbol, position, CAST(strftime('%s', open_time) AS INTEGER), profit, commission, balance_before FROM trades WHERE close_time IS NOT NULL AND open_time IS NOT NULL") else { return vec![] };
    let rows = q.query_map([], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<i64>>(2)?, r.get::<_, Option<f64>>(3)?, r.get::<_, Option<f64>>(4)?, r.get::<_, Option<f64>>(5)?)));
    let Ok(rows) = rows else { return vec![] };
    rows.filter_map(|x| x.ok()).filter_map(|(sym, pos, ot, pf, cm, bal)| {
        if crate::syms::group_of(st, sym.as_deref().unwrap_or("")).as_deref() != Some(group) {
            return None;
        }
        let p = pos.unwrap_or_default().to_lowercase();
        Some((ot?, if p.starts_with('b') || p.starts_with('0') { 1 } else { -1 }, pf.unwrap_or(0.0) + cm.unwrap_or(0.0), bal))
    }).collect()
}

async fn run(data: &Path, http: &reqwest::Client, days: i64, now: f64) -> Result<Value, String> {
    let st = crate::settings::get(data).map_err(|_| "설정을 못 읽었어요".to_string())?;
    let c = crate::et::cfg(&st);
    let cn = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| e.to_string())?;
    let aid: i64 = cn.query_row("SELECT id FROM accounts WHERE lock_enabled = 1 ORDER BY id LIMIT 1", [], |r| r.get(0)).map_err(|_| "잠금을 켠 계좌가 없어 시세를 못 받아요".to_string())?;
    drop(cn);
    let from = now - days as f64 * 86400.0;
    let mut groups = serde_json::Map::new();
    for g in &c.groups {
        let r: Result<Value, String> = async {
            let get = |tf: &'static str, sec: i64| async move {
                let cs = tokio::time::timeout(std::time::Duration::from_secs(120), crate::zn::candles(http, aid, g, tf, from, now)).await.map_err(|_| "봉 받기 시간 초과".to_string())??;
                Ok::<Vec<C>, String>(crate::et::clean_pub(&cs, sec, now))
            };
            let h1 = get("1h", 3600).await?;
            if h1.len() < WARMUP + 50 {
                return Err(format!("1시간봉이 {}개뿐이에요 (MT5 과거 봉)", h1.len()));
            }
            let h2 = get("2h", 7200).await?;
            let mut tfs = serde_json::Map::new();
            let mut trade_rows: Option<Vec<RowT>> = None;
            for (tf, cs, sec) in [("1h", h1.clone(), 3600i64), ("2h", h2, 7200)] {
                if cs.len() < WARMUP + 50 {
                    continue;
                }
                let (h1c, c2) = (h1.clone(), c.clone());
                let rows = tokio::task::spawn_blocking(move || table_rows(&cs, &h1c, sec, &c2)).await.map_err(|e| e.to_string())?;
                tfs.insert(tf.into(), factor_report(&rows, c.strong));
                if tf == c.tf {
                    trade_rows = Some(rows);
                }
            }
            let mut r = json!({"label": crate::zn::label(&st, g), "tf": tfs});
            if let Some(rows) = trade_rows {
                r["trades"] = trade_report(&rows, &trades_of(data, &st, g), 4);
            }
            Ok(r)
        }.await;
        groups.insert(g.clone(), r.unwrap_or_else(|e| json!({"error": e.chars().take(200).collect::<String>()})));
    }
    let res = json!({"days": days, "groups": groups, "trade_tf": c.tf});
    let _ = std::fs::write(data.join("edge_check.json"), serde_json::to_string(&res).unwrap_or_default());
    Ok(res)
}

/// /우위표 검증 [일수] → 보낼 글들
pub async fn cmd(data: &Path, http: &reqwest::Client, arg: &str, now: f64) -> Vec<String> {
    let mut days = 365;
    for x in arg.split_whitespace() {
        let x = x.trim_end_matches('일');
        if !x.is_empty() && x.chars().all(|c| c.is_ascii_digit()) {
            days = x.parse::<i64>().unwrap_or(365).clamp(60, 730);
        }
    }
    if RUNNING.swap(true, Ordering::SeqCst) {
        return vec!["이미 검증 중이에요 - 끝나면 보내 드려요".into()];
    }
    let t0 = std::time::Instant::now();
    let r = run(data, http, days, now).await;
    RUNNING.store(false, Ordering::SeqCst);
    let first = format!("🔬 지난 {days}일 우위표를 다시 매겨 보고 있어요 (1~3분)…");
    match r {
        Ok(res) => {
            let strong = crate::et::cfg(&crate::settings::get(data).unwrap_or(Value::Null)).strong;
            vec![first, crate::rp::cut(&format!("{}\n<i>{:.0}초 걸림</i>", render(&res, days, strong), t0.elapsed().as_secs_f64()))]
        }
        Err(e) => vec![first, format!("검증 실패: {}", esc(&e.chars().take(200).collect::<String>()))],
    }
}
