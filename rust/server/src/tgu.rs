//! 🏷 진입 근거 추정 (services/tag_guess.py 그대로) - 진입하면 그때 차트를 보고 근거 태그를 '추정'(trade_tag_map.auto = 1)으로 조용히 붙여 둠
//!   Rust 가 체결을 기록했을 때 (src/tshadow.rs) - Python 은 "guess" 가 done 에 있으면 안 함 · data/rust_guess.off 면 Python

use crate::live::fsum;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const WINDOW: f64 = 90.0;

struct Rec {
    at: f64,
    ids: Vec<i64>,
    tags: Option<Vec<String>>,
}

static RECENT: Mutex<Option<HashMap<(i64, String, String), Rec>>> = Mutex::new(None);

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub(crate) fn enabled(data: &Path) -> bool {
    !data.join("rust_guess.off").exists()
}

#[derive(Clone, Copy)]
struct B {
    t: i64,
    o: f64,
    h: f64,
    l: f64,
    c: f64,
}

/// on_open - 같은 종목 · 방향으로 90초 안에 나눠 들어간 건 같은 근거
pub(crate) fn on_open(data: PathBuf, http: reqwest::Client, aid: i64, trade_id: i64, symbol: String, side: String, price: f64, magic: i64) {
    if magic != 0 && (71_700_000..=71_799_999).contains(&magic) {
        return;
    }
    let key = (aid, symbol.clone(), side.to_uppercase().chars().next().map(String::from).unwrap_or_default());
    let now = now_s();
    let mut g = RECENT.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if let Some(r) = m.get_mut(&key) {
        if now - r.at < WINDOW {
            if !r.ids.contains(&trade_id) {
                r.ids.push(trade_id);
            }
            if let Some(tags) = r.tags.clone() {
                tokio::task::spawn_blocking(move || apply(&data, &[trade_id], &tags));
            }
            return;
        }
    }
    m.insert(key.clone(), Rec { at: now, ids: vec![trade_id], tags: None });
    m.retain(|_, v| now - v.at <= WINDOW * 3.0);
    drop(g);
    let buy = key.2 == "B";
    tokio::spawn(async move {
        let names = guess(&data, &http, aid, &symbol, buy, price).await;
        let ids = {
            let mut g = RECENT.lock().unwrap();
            match g.as_mut().and_then(|m| m.get_mut(&key)) {
                Some(r) => {
                    r.tags = Some(names.clone());
                    r.ids.clone()
                }
                None => vec![trade_id],
            }
        };
        if !names.is_empty() {
            let d = data.clone();
            let _ = tokio::task::spawn_blocking(move || apply(&d, &ids, &names)).await;
        }
    });
}

async fn bars(http: &reqwest::Client, aid: i64, symbol: &str, tf: &str, n: usize) -> Vec<B> {
    let mins = crate::sess::tf_min(tf);
    let end = now_s() + (mins * 60) as f64;
    let start = end - (mins * 60 * (n as i64 * 2 + 60)) as f64;
    let url = format!("http://127.0.0.1:{}/rates", crate::WORKER_PORT_BASE + aid);
    let q = [("symbol", symbol.to_string()), ("timeframe", crate::sess::tf_code(tf).to_string()), ("from_ts", crate::sess::iso_utc(start)), ("to_ts", crate::sess::iso_utc(end))];
    let Ok(Ok(r)) = tokio::time::timeout(std::time::Duration::from_secs(15), http.get(url).query(&q).send()).await else { return vec![] };
    if !r.status().is_success() {
        return vec![];
    }
    let Ok(Value::Array(rows)) = r.json::<Value>().await else { return vec![] };
    let f = |x: &Value, k: &str| -> Option<f64> { match crate::pyfmt::float(x.get(k)?) { Some(Ok(v)) => Some(v), _ => None } };
    let mut out = vec![];
    for x in &rows {
        let t = match x.get("time").and_then(crate::pyfmt::int) { Some(Ok(t)) => t, _ => return vec![] };
        let (Some(o), Some(h), Some(l), Some(c)) = (f(x, "open"), f(x, "high"), f(x, "low"), f(x, "close")) else { return vec![] };
        out.push(B { t, o, h, l, c });
    }
    let k = out.len().saturating_sub(n);
    out[k..].to_vec()
}

/// (마감된 봉들, 진입한 봉)
fn split(bars: &[B], mins: i64) -> (Vec<B>, Option<B>) {
    let now = now_s();
    let closed: Vec<B> = bars.iter().copied().filter(|b| ((b.t + mins * 60) as f64) <= now).collect();
    let cur = bars.last().copied().filter(|b| ((b.t + mins * 60) as f64) > now);
    (closed, cur)
}

fn ma(vals: &[f64], n: usize) -> Option<f64> {
    if vals.len() >= n { Some(fsum(vals[vals.len() - n..].iter().copied()) / n as f64) } else { None }
}

/// breakout._bb → (아래, 가운데, 위)
fn bb(vals: &[f64], n: usize, k: f64) -> Option<[f64; 3]> {
    if vals.len() < n {
        return None;
    }
    let w = &vals[vals.len() - n..];
    let m = fsum(w.iter().copied()) / n as f64;
    let sd = (fsum(w.iter().map(|x| crate::pyfmt::pypow(x - m, 2.0))) / n as f64).sqrt();
    Some([m - k * sd, m, m + k * sd])
}

fn bob_dir(bars: &[B]) -> Option<&'static str> {
    if bars.len() < 20 {
        return None;
    }
    let b20 = bb(&bars.iter().map(|b| b.c).collect::<Vec<_>>(), 20, 2.0)?;
    let b4 = bb(&bars.iter().map(|b| b.o).collect::<Vec<_>>(), 4, 4.0)?;
    let px = bars.last()?.c;
    if px > b20[2] && px > b4[2] { Some("up") } else if px < b20[0] && px < b4[0] { Some("down") } else { None }
}

fn double_touch(closed: &[B], cur: Option<B>, buy: bool) -> bool {
    if closed.len() < 24 {
        return false;
    }
    let closes: Vec<f64> = closed.iter().map(|b| b.c).collect();
    let (Some(m_now), Some(m_old)) = (ma(&closes, 20), ma(&closes[..closes.len() - 3], 20)) else { return false };
    let Some(b20) = bb(&closes, 20, 2.0) else { return false };
    let mut opens: Vec<f64> = closed.iter().map(|b| b.o).collect();
    if let Some(c) = cur {
        opens.push(c.o);
    }
    let Some(b4) = bb(&opens, 4, 4.0) else { return false };
    let mut last = vec![closed[closed.len() - 1]];
    if let Some(c) = cur {
        last.push(c);
    }
    if buy {
        m_now > m_old && last.iter().map(|b| b.l).fold(f64::INFINITY, f64::min) <= b20[0].max(b4[0])
    } else {
        m_now < m_old && last.iter().map(|b| b.h).fold(f64::NEG_INFINITY, f64::max) >= b20[2].min(b4[2])
    }
}

fn hammer(b: &B, buy: bool) -> bool {
    let rng = b.h - b.l;
    if rng <= 0.0 {
        return false;
    }
    let body = (b.c - b.o).abs().max(rng * 0.02);
    let (lower, upper) = (b.o.min(b.c) - b.l, b.h - b.o.max(b.c));
    if buy { lower >= body * 2.0 && upper <= body } else { upper >= body * 2.0 && lower <= body }
}

async fn guess(data: &Path, http: &reqwest::Client, aid: i64, symbol: &str, buy: bool, price: f64) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut sp: HashMap<&str, (Vec<B>, Option<B>)> = HashMap::new();
    for (tf, n) in [("2m", 30), ("5m", 40), ("10m", 40), ("1h", 130), ("2h", 40)] {
        let b = bars(http, aid, symbol, tf, n).await;
        sp.insert(tf, split(&b, crate::sess::tf_min(tf)));
    }
    // BOB
    for (tf, name) in [("5m", "5분BOB"), ("2m", "2분BOB")] {
        let closed = &sp[tf].0;
        if let Some(d) = if closed.is_empty() { None } else { bob_dir(closed) } {
            if (d == "up") == buy {
                out.push(name.into());
            }
        }
    }
    // 기본더블비
    if ["10m", "1h", "2h"].iter().any(|tf| double_touch(&sp[tf].0, sp[tf].1, buy)) {
        out.push("기본더블비".into());
    } else if double_touch(&sp["5m"].0, sp["5m"].1, buy) {
        out.push("5분기본더블비".into());
    }
    // 시가박스돌파 - 지금 장 첫 1시간봉
    let now = now_s();
    if let Some(opened) = crate::sess::current_session(now).and_then(|s| crate::sess::session_open(s, now)) {
        let bx = sp["1h"].0.iter().find(|b| b.t <= opened && opened < b.t + 3600);
        let c10 = &sp["10m"].0;
        let c10 = &c10[c10.len().saturating_sub(6)..];
        if let Some(bx) = bx {
            if !c10.is_empty() {
                let line = if buy { bx.h } else { bx.l };
                let crossed = c10.iter().any(|b| if buy { b.h > line } else { b.l < line });
                if crossed && (if buy { price > line } else { price < line }) {
                    out.push("시가박스돌파".into());
                }
            }
        }
    }
    // 이평 지지 · 저항
    for (tf, n, name) in [("2h", 20, "2시간20이평"), ("1h", 120, "1시간장기이평")] {
        let cl: Vec<f64> = sp[tf].0.iter().map(|b| b.c).collect();
        if let Some(m) = ma(&cl, n).filter(|m| *m != 0.0) {
            if (price - m).abs() / m <= 0.001 && (if buy { price >= m } else { price <= m }) {
                out.push(name.into());
            }
        }
    }
    // 시간봉음봉도지
    if let Some(b) = sp["1h"].0.last() {
        let rng = b.h - b.l;
        if rng > 0.0 && b.c < b.o && (b.o - b.c) / rng <= 0.3 {
            out.push("시간봉음봉도지".into());
        }
    }
    // 망치형
    if ["5m", "10m", "1h", "2h"].iter().any(|tf| sp[tf].0.last().map(|b| hammer(b, buy)).unwrap_or(false)) {
        out.push("망치형".into());
    }
    // 추세 · 조정 - BOB 방향 (data/bob_state.json)
    let st = crate::settings::get(data).unwrap_or(Value::Null);
    let key = crate::syms::group_of(&st, symbol).unwrap_or_else(|| symbol.to_string());
    let bs: Value = std::fs::read(data.join("bob_state.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    let dir = |tf: &str| -> Option<String> {
        let e = bs.get(format!("{key}|{tf}"))?;
        if !crate::pyfmt::truthy(Some(e)) {
            return None;
        }
        e.get("dir").filter(|v| !v.is_null()).map(crate::settings::py_str)
    };
    let want = if buy { "up" } else { "down" };
    if dir("1h").as_deref() == Some(want) && dir("2h").as_deref() == Some(want) {
        let d10 = dir("10m").filter(|s| !s.is_empty());
        out.push(if d10.map(|d| d != want).unwrap_or(false) { "조정거래" } else { "추세매매" }.into());
    }
    // 돌파 · 돌파실패 - 10분봉 20개
    let c10 = &sp["10m"].0;
    if c10.len() >= 26 {
        let n = c10.len();
        let rf = &c10[n - 26..n - 6];
        let hi = rf.iter().map(|b| b.h).fold(f64::NEG_INFINITY, f64::max);
        let lo = rf.iter().map(|b| b.l).fold(f64::INFINITY, f64::min);
        let recent = &c10[n - 6..];
        let prev20 = &c10[n - 20..];
        let brk = if buy { price > prev20.iter().map(|b| b.h).fold(f64::NEG_INFINITY, f64::max) } else { price < prev20.iter().map(|b| b.l).fold(f64::INFINITY, f64::min) };
        if brk {
            out.push("돌파거래".into());
        } else if !buy && recent.iter().any(|b| b.h > hi) && recent[5].c < hi {
            out.push("돌파실패".into());
        } else if buy && recent.iter().any(|b| b.l < lo) && recent[5].c > lo {
            out.push("돌파실패".into());
        }
    }
    out
}

/// _apply - 직접 단 근거가 있는 거래는 건드리지 않음
fn apply(data: &Path, ids: &[i64], names: &[String]) -> Option<()> {
    if ids.is_empty() || names.is_empty() {
        return Some(());
    }
    let c = rusqlite::Connection::open(data.join("traderos.db")).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(5)).ok()?;
    let q = format!("SELECT id, name FROM trade_tags WHERE name IN ({}) AND type = 'entry'", vec!["?"; names.len()].join(", "));
    let mut s = c.prepare(&q).ok()?;
    let tags: Vec<(i64, String)> = s.query_map(rusqlite::params_from_iter(names.iter()), |r| Ok((r.get(0)?, r.get(1)?))).ok()?.filter_map(|x| x.ok()).collect();
    if tags.is_empty() {
        return Some(());
    }
    let q = format!("SELECT trade_tag_map.trade_id, trade_tag_map.tag_id, trade_tag_map.auto, trade_tags.type FROM trade_tag_map JOIN trade_tags ON trade_tags.id = trade_tag_map.tag_id \
                     WHERE trade_tag_map.trade_id IN ({})", vec!["?"; ids.len()].join(", "));
    let mut s = c.prepare(&q).ok()?;
    let rows: Vec<(i64, i64, Option<i64>, Option<String>)> = s.query_map(rusqlite::params_from_iter(ids.iter()), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).ok()?.filter_map(|x| x.ok()).collect();
    let mut sorted: Vec<i64> = ids.to_vec();
    sorted.sort();
    sorted.dedup();
    let tx = c.unchecked_transaction().ok()?;
    for i in &sorted {
        if rows.iter().any(|r| r.0 == *i && r.3.as_deref() == Some("entry") && r.2.unwrap_or(0) == 0) {
            continue;
        }
        for (tid, _) in &tags {
            if !rows.iter().any(|r| r.0 == *i && r.1 == *tid) {
                tx.execute("INSERT INTO trade_tag_map (trade_id, tag_id, auto) VALUES (?, ?, 1)", rusqlite::params![i, tid]).ok()?;
            }
        }
    }
    tx.commit().ok()?;
    println!("[tag_guess] 거래 {sorted:?} 추정 근거: {}", tags.iter().map(|t| t.1.clone()).collect::<Vec<_>>().join(", "));
    Some(())
}

/// 시험 - guess 만
pub(crate) async fn guess_pub(data: &Path, http: &reqwest::Client, aid: i64, symbol: &str, buy: bool, price: f64) -> Vec<String> {
    guess(data, http, aid, symbol, buy, price).await
}

pub(crate) fn apply_pub(data: &Path, ids: &[i64], names: &[String]) {
    let _ = apply(data, ids, names);
}
