//! ➕ 첫 진입 추가 리밋 정리 (services/addon.py loop · on_close 와 같은 일) - 20초마다 + 청산 뒤
//!   첫 진입 포지션이 다 없어졌으면 리밋 취소 · SL 따라가기(addon_sl_follow): 첫 진입 SL 을 리밋에도, SL 이 리밋 안쪽이면 취소
//!   청산 뒤 정리는 Python 이 3초 조용해지길 기다렸다가 /rs/addon/sweep 으로 넘김 · 리밋을 거는 일(체결 때 · 버튼)은 Python 그대로 · data/rust_addon.off 가 있으면 안 함

use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const ADDON_LO: i64 = 71_800_000;
const ADDON_HI: i64 = 71_899_999;

static BUSY: Mutex<Option<HashSet<i64>>> = Mutex::new(None);

fn magic_of(v: Option<&Value>) -> Option<i64> {
    match v {
        None | Some(Value::Null) => Some(0),
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        Some(Value::Bool(b)) => Some(*b as i64),
        Some(Value::String(s)) => if s.is_empty() { Some(0) } else { s.trim().parse().ok() },
        _ => None,
    }
}

fn is_addon(v: Option<&Value>) -> bool {
    magic_of(v).map(|m| (ADDON_LO..=ADDON_HI).contains(&m)).unwrap_or(false)
}

fn is_grid(v: Option<&Value>) -> bool {
    magic_of(v).map(|m| (71_700_000..71_800_000).contains(&m)).unwrap_or(false)
}

fn manual(p: &Value) -> bool {
    !is_grid(p.get("magic")) && !is_addon(p.get("magic"))
}

/// addon._side
fn side(v: Option<&Value>) -> &'static str {
    let s = match v { Some(Value::String(s)) => s.to_lowercase(), Some(v) => crate::settings::py_str(v).to_lowercase(), None => "none".into() };
    if s.starts_with('b') || s == "0" { "buy" } else { "sell" }
}

fn f(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::Bool(b)) => *b as i64 as f64,
        _ => 0.0,
    }
}

fn fmt(v: f64, d: Option<&Value>) -> String {
    let d = match d { Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.as_i64().unwrap_or(2), Some(Value::Bool(b)) => *b as i64, _ => 2 };
    crate::live::fc(v, d.max(0) as usize, false)
}

/// 포지션들의 SL - 다르면 랏이 가장 많이 걸린 값, 없으면 0 (같으면 먼저 나온 값)
fn common_sl(ps: &[&Value]) -> f64 {
    let mut order: Vec<f64> = vec![];
    let mut w: Vec<f64> = vec![];
    for p in ps {
        let sl = f(p.get("sl"));
        if sl == 0.0 {
            continue;
        }
        match order.iter().position(|x| *x == sl) {
            Some(i) => w[i] += f(p.get("volume")),
            None => {
                order.push(sl);
                w.push(f(p.get("volume")));
            }
        }
    }
    let mut best: Option<usize> = None;
    for i in 0..order.len() {
        if best.map(|b| w[i] > w[b]).unwrap_or(true) {
            best = Some(i);
        }
    }
    best.map(|i| order[i]).unwrap_or(0.0)
}

async fn wpost(http: &reqwest::Client, aid: i64, path: &str, body: &Value) -> Result<Value, String> {
    let url = format!("http://127.0.0.1:{}{path}", crate::WORKER_PORT_BASE + aid);
    let r = http.post(&url).json(body).timeout(std::time::Duration::from_secs(30)).send().await.map_err(|e| e.to_string())?;
    let ok = r.status().is_success();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    if ok { Ok(v) } else { Err(v.get("detail").map(crate::settings::py_str).unwrap_or_else(|| v.to_string())) }
}

async fn sweep_once(data: &Path, http: &reqwest::Client, py: &str, aid: i64) {
    let Some(addons) = crate::gd::wget(http, aid, "/grid/addons", 30).await else { return };
    let addons = addons.as_array().cloned().unwrap_or_default();
    if addons.is_empty() {
        return;
    }
    let Some(pos) = crate::gd::wget(http, aid, "/positions-all", 30).await else { return };
    let positions = pos.as_array().cloned().unwrap_or_default();
    let Ok(st) = crate::settings::get(data) else { return };
    let gcfg = st.get("grid").cloned().filter(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(json!({}));
    let follow = gcfg.get("addon_sl_follow").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true);
    let mut done: Vec<String> = vec![];
    for o in &addons {
        let osym = o.get("symbol").map(crate::settings::py_str).unwrap_or_default();
        let oside = o.get("side").map(crate::settings::py_str).unwrap_or_default();
        let base: Vec<&Value> = positions.iter().filter(|p| p.get("symbol").map(crate::settings::py_str).unwrap_or_default() == osym && side(p.get("type")) == oside && manual(p)).collect();
        let d = o.get("digits");
        let price = f(o.get("price"));
        let what = format!("{osym} {} {}lot @{}", oside.to_uppercase(), crate::pyfmt::g(f(o.get("volume"))), fmt(price, d));
        let mut reason = String::new();
        if base.is_empty() {
            reason = "첫 진입 포지션을 다 청산해서".into();
        } else if follow {
            let sl = common_sl(&base);
            let sell = oside == "sell";
            if sl != 0.0 && (if sell { sl <= price } else { sl >= price }) {
                reason = format!("첫 진입 SL({})이 리밋 가격 안쪽으로 와서 (닿기 전에 손절됨)", fmt(sl, d));
            } else if sl != 0.0 && (sl - f(o.get("sl"))).abs() > 1e-9 {
                match wpost(http, aid, "/grid/addon-sl", &json!({"ticket": o.get("ticket"), "sl": sl})).await {
                    Ok(_) => println!("[addon] #{} SL {} → {}", o.get("ticket").map(crate::settings::py_str).unwrap_or_default(), o.get("sl").map(crate::settings::py_str).unwrap_or("None".into()), sl),
                    Err(e) => println!("[addon] #{} SL 따라가기 실패: {e}", o.get("ticket").map(crate::settings::py_str).unwrap_or_default()),
                }
            }
        }
        if !reason.is_empty() {
            match wpost(http, aid, "/grid/addon-cancel", &json!({"ticket": o.get("ticket")})).await {
                Ok(r) => {
                    if crate::pyfmt::truthy(r.get("cancelled")) {
                        done.push(format!("• {what} - {reason}"));
                    }
                }
                Err(e) => println!("[addon] #{} 취소 실패: {e}", o.get("ticket").map(crate::settings::py_str).unwrap_or_default()),
            }
        }
    }
    if !done.is_empty() {
        let title = format!("🗑 추가 리밋 취소{}", if done.len() > 1 { format!(" {}개", done.len()) } else { String::new() });
        let body = done.iter().take(30).cloned().collect::<Vec<_>>().join("\n")
            + &(if done.len() > 30 { format!("\n… 외 {}개", done.len() - 30) } else { String::new() }) + "\n취소했습니다.";
        let nc = crate::notify::Ctx { data, http, py };
        crate::notify::push(&nc, &title, &body, &json!({"type": "addon"}), None).await;
    }
}

/// 계좌 하나 정리 - 이미 정리 중이면 넘김
pub async fn sweep(data: &Path, http: &reqwest::Client, py: &str, aid: i64) {
    {
        let mut g = BUSY.lock().unwrap();
        let s = g.get_or_insert_with(HashSet::new);
        if !s.insert(aid) {
            return;
        }
    }
    let _ = tokio::time::timeout(std::time::Duration::from_secs(30), sweep_once(data, http, py, aid)).await;
    BUSY.lock().unwrap().get_or_insert_with(HashSet::new).remove(&aid);
}

fn account_ids(data: &Path) -> Vec<i64> {
    let Ok(c) = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
    let _ = c.busy_timeout(std::time::Duration::from_secs(10));
    let Ok(mut q) = c.prepare("SELECT id FROM accounts WHERE lock_enabled = 1") else { return vec![] };
    q.query_map([], |r| r.get::<_, i64>(0)).map(|r| r.filter_map(|x| x.ok()).collect()).unwrap_or_default()
}

pub async fn tick(data: &Path, http: &reqwest::Client, py: &str) {
    for aid in account_ids(data) {
        sweep(data, http, py, aid).await;
    }
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_addon.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    let wait: u64 = std::env::var("TRADEROS_ADDON_WAIT").ok().and_then(|s| s.parse().ok()).unwrap_or(40);
    tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
    loop {
        if crate::notify::ALERT_FP_OK.load(Ordering::SeqCst) {
            tick(&data, &http, &py).await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
    }
}
