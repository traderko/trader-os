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

// ══ 체결 때 첫 진입 추가 리밋 걸기 · 물어보기 버튼 (services/addon.py on_open · _evaluate · _place · button 그대로) ══
//   Rust 가 체결을 기록했을 때 (src/tshadow.rs) - Python 은 "addon" 이 done 에 있으면 안 함
//   주문을 거는 일이라 data/rust_addon_open.on 이 있을 때만 (없으면 Python 그대로)
//   ad:p · ad:k · ad:n 버튼은 Rust 가 만든 제안만 (모르는 번호 · ad:c 취소는 Python)

const TFS: [&str; 4] = ["2m", "5m", "10m", "1h"];

fn tf_kr(tf: &str) -> &'static str {
    match tf { "2m" => "2분", "5m" => "5분", "10m" => "10분", "1h" => "1시간", _ => "" }
}

#[derive(Clone)]
struct Prop {
    aid: i64,
    accnum: String,
    symbol: String,
    side: String,
    lots: f64,
    each: f64,
    lot_mode: String,
    avg: f64,
    sl: f64,
    digits: Value,
    mult: f64,
    ktrs: Vec<(String, Result<(f64, String), String>)>,
    src: String,
    n: usize,
    at: f64,
    now: f64,
    count: i64,
}

static TIMERS: Mutex<Option<std::collections::HashMap<(i64, String, String), u64>>> = Mutex::new(None);
static PROPS: Mutex<Option<std::collections::HashMap<String, Prop>>> = Mutex::new(None);
static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn rnd(n: u64) -> u64 {
    use sha2::Digest;
    let s = format!("{}|{}|{}", now_s(), SEQ.fetch_add(1, Ordering::Relaxed), std::process::id());
    let h = sha2::Sha256::digest(s.as_bytes());
    u64::from_le_bytes(h[..8].try_into().unwrap()) % n
}

fn gcfg(st: &Value) -> Value {
    st.get("grid").cloned().filter(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(json!({}))
}

fn truthy_or(c: &Value, k: &str, d: bool) -> bool {
    c.get(k).map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(d)
}

fn sstr(c: &Value, k: &str, d: &str) -> String {
    match c.get(k) { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::settings::py_str(v), _ => d.to_string() }
}

/// 이 진입을 Rust 가 맡을 수 있나 (정리를 Rust 가 하고 · 잠금 설정을 받아 뒀고 · MT5 KTR · 알림이 메인방으로 갈 때)
pub(crate) fn can_open(data: &Path) -> bool {
    if !(RUNNING.load(Ordering::SeqCst) && crate::notify::ALERT_FP_OK.load(Ordering::SeqCst)) || !data.join("rust_addon_open.on").exists() {
        return false;
    }
    let Ok(st) = crate::settings::get(data) else { return false };
    if sstr(&gcfg(&st), "addon_src", "mt5") == "oanda" || lock_cfg().is_none() {
        return false;
    }
    matches!(crate::notify::chat_for_kind_pub(&st, Some("addon")), Some(None))
}

fn lock_cfg() -> Option<(Value, Vec<String>)> {
    let g = crate::front::LOCK_CFG.lock().ok()?;
    let (c, h, at) = g.as_ref()?;
    if at.elapsed().as_secs() > 600 { None } else { Some((c.clone(), h.clone())) }
}

/// on_open - 마지막 체결 뒤 '나눠 진입 묶기' + 5초 조용하면 확인
pub(crate) fn on_open(data: PathBuf, http: reqwest::Client, py: String, aid: i64, num: String, symbol: String, side_s: String, magic: i64) {
    let Ok(st) = crate::settings::get(&data) else { return };
    let c = gcfg(&st);
    if !(truthy_or(&c, "addon_auto", false) || truthy_or(&c, "addon_ask", true)) {
        return;
    }
    if (71_700_000..=71_899_999).contains(&magic) {
        return;
    }
    let sd = side(Some(&json!(side_s))).to_string();
    let key = (aid, symbol.clone(), sd.clone());
    let gen = SEQ.fetch_add(1, Ordering::Relaxed);
    TIMERS.lock().unwrap().get_or_insert_with(Default::default).insert(key.clone(), gen);
    let gap = entry_gap(&st);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs_f64((gap + 5) as f64)).await;
        if TIMERS.lock().unwrap().as_ref().and_then(|m| m.get(&key)).copied() != Some(gen) {
            return;                                   // 그 사이 또 들어옴 - 새 확인이 이어받음
        }
        if evaluate(&data, &http, &py, aid, &num, &symbol, &sd).await.is_none() {
            eprintln!("[rs addon] 첫 진입 확인 실패");
        }
    });
}

fn entry_gap(st: &Value) -> i64 {
    match st.get("guidelines").and_then(|g| g.get("entry_gap_sec")) {
        Some(v) if crate::pyfmt::truthy(Some(v)) => crate::pyfmt::int(v).and_then(|x| x.ok()).unwrap_or(60),
        _ => 60,
    }
}

fn psym(p: &Value) -> String {
    p.get("symbol").map(crate::settings::py_str).unwrap_or_default()
}

/// _fill_size - 체결 한 번 크기 (가장 많이 나온 것, 같으면 마지막 체결 쪽)
fn fill_size(ps: &[&Value]) -> f64 {
    let mut by_t: Vec<&Value> = ps.to_vec();
    by_t.sort_by(|a, b| f(a.get("time")).partial_cmp(&f(b.get("time"))).unwrap_or(std::cmp::Ordering::Equal));
    let mut cnt: Vec<(f64, i64)> = vec![];
    for p in &by_t {
        let v = f(p.get("volume"));
        match cnt.iter_mut().find(|x| x.0 == v) { Some(x) => x.1 += 1, None => cnt.push((v, 1)) }
    }
    let top = cnt.iter().map(|x| x.1).max().unwrap_or(0);
    let last: Vec<f64> = cnt.iter().filter(|x| x.1 == top).map(|x| x.0).collect();
    let mut rev = by_t.clone();
    rev.reverse();
    rev.iter().map(|p| f(p.get("volume"))).find(|v| last.contains(v)).unwrap_or(0.0)
}

/// grid.compute_ktr (mt5) → (KTR, 장 이름) 또는 오류 글
async fn ktr_of(http: &reqwest::Client, aid: i64, symbol: &str, tf: &str, now: f64) -> Result<(f64, String), String> {
    let sid = crate::sess::current_session(now).ok_or("장을 모름")?;
    let opened = crate::sess::session_open(sid, now).ok_or("장을 모름")?;
    let (s, e) = crate::sess::window(opened, tf, now);
    let cs = crate::sess::candles(http, aid, symbol, tf, s, e).await.map_err(|e| {
        let m = if e.contains("error sending request") || e.contains("connect") { format!("워커(account_id={aid})에 연결할 수 없습니다.") } else { e };
        format!("MT5 봉을 받지 못했습니다: {m}")
    })?;
    match crate::sess::ktr_from(&cs, sid, opened, tf) {
        Some(k) => Ok((k, crate::sess::session_name(sid).to_string())),
        None => {
            if sid == "asia" && (0..cs.len()).rev().find(|&i| cs[i].t <= opened && opened < cs[i].t + crate::sess::tf_min(tf) * 60).or_else(|| cs.iter().position(|c| c.t >= opened)) == Some(0) {
                return Err("아시아장 직전 봉을 찾지 못했습니다.".into());
            }
            let o = opened + 9 * 3600;
            let (_, mo, d) = crate::lock::civil_from_days(o.div_euclid(86400));
            let r = o.rem_euclid(86400);
            Err(format!("{} 시작({mo:02}/{d:02} {:02}:{:02}) 봉을 아직 찾지 못했습니다.", crate::sess::session_name(sid), r / 3600, r % 3600 / 60))
        }
    }
}

fn kget<'a>(p: &'a Prop, tf: &str) -> Option<&'a Result<(f64, String), String>> {
    p.ktrs.iter().find(|x| x.0 == tf).map(|x| &x.1)
}

fn digits_i(d: &Value) -> Option<i64> {
    match d { Value::Number(n) if n.is_i64() || n.is_u64() => n.as_i64(), Value::Bool(b) => Some(*b as i64), _ => None }
}

/// _levels - [(번째, 가격, 못 거는 이유)]
fn levels(p: &Prop, tf: &str) -> Vec<(i64, f64, String)> {
    let Some(Ok((k, _))) = kget(p, tf) else { return vec![] };
    let d = digits_i(&p.digits).unwrap_or(5);
    let step = p.mult * k * if p.side == "sell" { 1.0 } else { -1.0 };
    (1..=p.count).map(|i| {
        let price = crate::settings::py_round(p.avg + step * i as f64, d.max(0) as usize);
        (i, price, invalid(p, price))
    }).collect()
}

fn invalid(p: &Prop, price: f64) -> String {
    let sell = p.side == "sell";
    let now = if p.now != 0.0 { p.now } else { p.avg };
    if if sell { price <= now } else { price >= now } {
        return "이미 지나감".into();
    }
    if p.sl != 0.0 && (if sell { p.sl <= price } else { p.sl >= price }) {
        return "SL 너머".into();
    }
    String::new()
}

fn g(x: f64) -> String {
    crate::pyfmt::g(x)
}

fn table(p: &Prop) -> String {
    let d = Some(&p.digits);
    let sess = p.ktrs.iter().find_map(|x| match &x.1 { Ok((_, s)) if !s.is_empty() => Some(s.clone()), _ => None }).unwrap_or_default();
    let mut lines = vec![
        format!("계좌 {} · {} {} {}lot{}", p.accnum, p.symbol, p.side.to_uppercase(), g(p.lots), if p.n > 1 { format!(" ({}번 나눠)", p.n) } else { String::new() }),
        format!("평균 {}{}", fmt(p.avg, d), if p.sl != 0.0 { format!(" · SL {}", fmt(p.sl, d)) } else { " · SL 없음".into() }),
        format!("\n{}로 {}KTR 마다 {}lot 리밋 {}개{} · KTR ({sess} · {})", if p.side == "sell" { "위" } else { "아래" }, g(p.mult), g(p.each), p.count,
                if p.lot_mode == "fill" && p.n > 1 { " (체결 한 번 크기)" } else { "" }, if p.src == "oanda" { "OANDA" } else { "MT5" }),
    ];
    for tf in TFS {
        let name = format!("{:>4}", tf_kr(tf));
        match kget(p, tf) {
            Some(Ok((k, _))) => {
                let lv = levels(p, tf);
                let ok = lv.iter().filter(|x| x.2.is_empty()).count();
                let bad: Vec<&String> = lv.iter().filter(|x| !x.2.is_empty()).map(|x| &x.2).collect();
                let mut l = format!("{name}  {} → {}", fmt(*k, d), lv.iter().map(|x| fmt(x.1, d)).collect::<Vec<_>>().join(" / "));
                if !bad.is_empty() {
                    l += &format!("  ✕ {}개 {}", bad.len(), bad[0]);
                }
                if !bad.is_empty() && ok == 0 {
                    l += " (못 걸음)";
                }
                lines.push(l);
            }
            Some(Err(e)) => lines.push(format!("{name}  - ({e})")),
            None => lines.push(format!("{name}  - (?)")),
        }
    }
    lines.push("\n시간봉을 누르면 그 가격들에 겁니다 (✕ 는 빼고). 첫 진입을 다 청산하면 리밋은 저절로 취소됩니다.".into());
    lines.join("\n")
}

fn buttons(key: &str, p: &Prop) -> Value {
    let d = Some(&p.digits);
    let (mut row, mut rows): (Vec<Value>, Vec<Value>) = (vec![], vec![]);
    for tf in TFS {
        let lv: Vec<_> = levels(p, tf).into_iter().filter(|x| x.2.is_empty()).collect();
        if let Some(first) = lv.first() {
            row.push(json!({"text": format!("{} {}{}", tf_kr(tf), fmt(first.1, d), if lv.len() > 1 { format!(" ×{}", lv.len()) } else { String::new() }),
                            "callback_data": format!("ad:p:{key}:{tf}")}));
            if row.len() == 2 {
                rows.push(Value::Array(std::mem::take(&mut row)));
            }
        }
    }
    if !row.is_empty() {
        rows.push(Value::Array(row));
    }
    rows.push(Value::Array((1..=5).map(|i| json!({"text": format!("{}N{i}", if p.count == i { "✓" } else { "" }), "callback_data": format!("ad:k:{key}:{i}")})).collect()));
    rows.push(json!([{"text": "안 걸기", "callback_data": format!("ad:n:{key}")}]));
    Value::Array(rows)
}

async fn send(data: &Path, http: &reqwest::Client, py: &str, title: &str, body: &str, buttons: Option<Value>) {
    let nc = crate::notify::Ctx { data, http, py };
    if !crate::notify::push(&nc, title, body, &json!({"type": "addon"}), buttons.as_ref()).await {
        let _ = http.post(format!("{py}/internal/push")).json(&json!({"title": title, "body": body, "type": "addon", "buttons": buttons}))
            .timeout(std::time::Duration::from_secs(30)).send().await;
    }
}

/// _locked - 잠겨 있으면 이유 ('' = 안 잠김)
async fn locked(data: &Path, aid: i64) -> String {
    let d = data.to_path_buf();
    let r = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let (cfg, hl) = lock_cfg().ok_or("잠금 설정을 못 받음")?;
        let c = rusqlite::Connection::open(d.join("traderos.db")).map_err(|e| e.to_string())?;
        c.busy_timeout(std::time::Duration::from_secs(5)).map_err(|e| e.to_string())?;
        crate::lk::ensure_row(&c, aid).map_err(|e| e.to_string())?;
        crate::lock::state(&crate::lock::Sqlite(&c), aid, (now_s() * 1e6) as i64, &cfg, &hl)
    }).await.map_err(|e| e.to_string()).and_then(|x| x);
    match r {
        Ok(st) => {
            if !crate::pyfmt::truthy(st.get("locked")) {
                return String::new();
            }
            let r = st.get("reason").map(crate::settings::py_str).unwrap_or_default();
            for (k, v) in [("session_window", "집중 구간"), ("restricted_window", "정기 재확인"), ("consec_loss", "연속 손절"), ("manual", "수동/손실 한도 잠금")] {
                if r.starts_with(k) {
                    return v.into();
                }
            }
            if r.is_empty() { "잠금".into() } else { r }
        }
        Err(e) => format!("잠금 상태를 확인하지 못함 ({})", e.chars().take(60).collect::<String>()),
    }
}

async fn wget_list(http: &reqwest::Client, aid: i64, path: &str) -> Option<Vec<Value>> {
    crate::gd::wget(http, aid, path, 10).await.and_then(|v| v.as_array().cloned())
}

/// _evaluate
async fn evaluate(data: &Path, http: &reqwest::Client, py: &str, aid: i64, accnum: &str, symbol: &str, sd: &str) -> Option<()> {
    let st = crate::settings::get(data).ok()?;
    let c = gcfg(&st);
    let positions = wget_list(http, aid, "/positions-all").await?;
    let same: Vec<&Value> = positions.iter().filter(|p| psym(p) == symbol && side(p.get("type")) == sd).collect();
    let base: Vec<&Value> = same.iter().copied().filter(|p| manual(p)).collect();
    if base.is_empty() || same.iter().any(|p| is_addon(p.get("magic"))) {
        return Some(());
    }
    let mut times: Vec<i64> = base.iter().map(|p| f(p.get("time")).trunc() as i64).collect();
    times.sort();
    let gap = entry_gap(&st);
    if times.windows(2).any(|w| w[1] - w[0] > gap) {
        return Some(());
    }
    let addons = wget_list(http, aid, "/grid/addons").await?;
    if addons.iter().any(|o| psym(o) == symbol && o.get("side").map(crate::settings::py_str).unwrap_or_default() == sd) {
        return Some(());
    }
    let lots = crate::settings::py_round(crate::live::fsum(base.iter().map(|p| f(p.get("volume")))), 8);
    let lot_mode = c.get("addon_lot").map(crate::settings::py_str).unwrap_or_else(|| "fill".into());
    let each = if lot_mode == "fill" { fill_size(&base) } else { lots };
    let avg = crate::live::fsum(base.iter().map(|p| f(p.get("price_open")) * f(p.get("volume")))) / lots;
    let digits = base[0].get("digits").cloned().unwrap_or(Value::Null);
    let sl = if truthy_or(&c, "addon_sl_follow", true) { common_sl(&base) } else { 0.0 };
    let pc = f(base[0].get("price_current"));
    let now = if pc != 0.0 { pc } else { avg };
    let mult = match c.get("addon_mult") { Some(v) if crate::pyfmt::truthy(Some(v)) => match crate::pyfmt::float(v) { Some(Ok(x)) => x, _ => return None }, _ => 1.0 };
    let src = sstr(&c, "addon_src", "mt5");
    let t = now_s();
    let mut ktrs = vec![];
    for tf in TFS {
        let r = ktr_of(http, aid, symbol, tf, t).await.map_err(|e| e.chars().take(80).collect::<String>());
        ktrs.push((tf.to_string(), r));
    }
    let count = match c.get("addon_n") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::pyfmt::int(v)?.ok()?, _ => 1 }.clamp(1, 10);
    let prop = Prop { aid, accnum: accnum.into(), symbol: symbol.into(), side: sd.into(), lots, each, lot_mode, avg, sl, digits: digits.clone(), mult, ktrs, src, n: base.len(), at: now_s(), now, count };
    let d = Some(&digits);
    let head = format!("계좌 {accnum} · {symbol} {} {}lot{} · 평균 {}{}", sd.to_uppercase(), g(lots), if base.len() > 1 { format!(" ({}번 나눠)", base.len()) } else { String::new() },
                       fmt(avg, d), if sl != 0.0 { format!(" · SL {}", fmt(sl, d)) } else { " · SL 없음".into() });
    let why = locked(data, aid).await;
    if !why.is_empty() {
        send(data, http, py, "🔒 추가 리밋 안 걸었음", &format!("{head}\n지금 거래 잠금 중입니다 ({why}). 잠금 중에 건 리밋이 체결되면 EA 가 바로 강제청산해서 걸지 않았습니다."), None).await;
        return Some(());
    }
    if truthy_or(&c, "addon_auto", false) {
        let tf = sstr(&c, "addon_tf", "10m");
        if !TFS.contains(&tf.as_str()) {
            return None;
        }
        match kget(&prop, &tf) {
            Some(Ok(_)) => {}
            other => {
                let e = match other { Some(Err(e)) => e.clone(), _ => "?".into() };
                send(data, http, py, "⚠️ 추가 리밋 못 걸었음", &format!("{head}\n{}봉 KTR 을 못 구했습니다: {e}", tf_kr(&tf)), None).await;
                return Some(());
            }
        }
        let lv = levels(&prop, &tf);
        if !lv.iter().any(|x| x.2.is_empty()) {
            send(data, http, py, "⚠️ 추가 리밋 안 걸었음", &format!("{head}\n{}봉 {}KTR → {}: {}", tf_kr(&tf), g(mult), fmt(lv[0].1, d), lv[0].2), None).await;
            return Some(());
        }
        place_and_tell(data, http, py, &prop, &tf, "➕ 추가 리밋 걸었음 (자동)").await;
        return Some(());
    }
    let key = format!("{:06x}", rnd(1 << 24));
    let text = table(&prop);
    let kb = buttons(&key, &prop);
    {
        let mut gp = PROPS.lock().unwrap();
        let m = gp.get_or_insert_with(Default::default);
        m.insert(key.clone(), prop);
        let nw = now_s();
        m.retain(|_, v| nw - v.at <= 6.0 * 3600.0);
    }
    send(data, http, py, "➕ 첫 진입 추가 리밋?", &text, Some(kb)).await;
    Some(())
}

struct Placed {
    magic: i64,
    placed: Vec<Value>,
    failed: Vec<String>,
    sl: f64,
    digits: Value,
}

/// worker_post 오류 = 워커 답 글 그대로
async fn wpost_raw(http: &reqwest::Client, aid: i64, path: &str, body: &Value) -> Result<Value, String> {
    let url = format!("http://127.0.0.1:{}{path}", crate::WORKER_PORT_BASE + aid);
    let r = http.post(&url).json(body).timeout(std::time::Duration::from_secs(10)).send().await.map_err(|e| {
        if e.is_connect() { format!("워커(account_id={aid})에 연결할 수 없습니다.") } else { String::new() }
    })?;
    if !r.status().is_success() {
        return Err(r.text().await.unwrap_or_default());
    }
    r.json().await.map_err(|e| e.to_string())
}

/// _place
async fn place(data: &Path, http: &reqwest::Client, prop: &Prop, tf: &str) -> Result<Placed, String> {
    let why = locked(data, prop.aid).await;
    if !why.is_empty() {
        return Err(format!("지금 거래 잠금 중입니다 ({why}). 잠금이 풀린 뒤 다시 누르세요."));
    }
    let positions = wget_list(http, prop.aid, "/positions-all").await.ok_or("포지션을 받지 못했습니다.")?;
    let base: Vec<&Value> = positions.iter().filter(|p| psym(p) == prop.symbol && side(p.get("type")) == prop.side && manual(p)).collect();
    if base.is_empty() {
        return Err("첫 진입 포지션이 이미 없습니다.".into());
    }
    let addons = wget_list(http, prop.aid, "/grid/addons").await.ok_or("리밋 목록을 받지 못했습니다.")?;
    if addons.iter().any(|o| psym(o) == prop.symbol && o.get("side").map(crate::settings::py_str).unwrap_or_default() == prop.side) {
        return Err("이미 추가 리밋이 걸려 있습니다.".into());
    }
    let st = crate::settings::get(data).unwrap_or(Value::Null);
    let mut p = prop.clone();
    p.sl = if truthy_or(&gcfg(&st), "addon_sl_follow", true) { common_sl(&base) } else { 0.0 };
    let pc = f(base[0].get("price_current"));
    if pc != 0.0 {
        p.now = pc;
    }
    let magic = ADDON_LO + rnd(100_000) as i64;
    let (mut placed, mut failed) = (vec![], vec![]);
    for (i, price, why) in levels(&p, tf) {
        if !why.is_empty() {
            failed.push(format!("{i}번째 {}: {why}", fmt(price, Some(&p.digits))));
            continue;
        }
        let body = json!({"symbol": p.symbol, "side": p.side, "price": price, "lot": p.each, "sl": p.sl, "magic": magic, "comment": format!("TOS addon {} {i}", tf_kr(tf))});
        match wpost_raw(http, p.aid, "/grid/addon", &body).await {
            Ok(r) => placed.push(r),
            Err(e) => failed.push(format!("{i}번째 {}: {}", fmt(price, Some(&p.digits)), e.chars().take(80).collect::<String>())),
        }
    }
    if placed.is_empty() {
        return Err(format!("하나도 못 걸었습니다 - {}", failed.join("; ")));
    }
    let digits = placed[0].get("digits").cloned().unwrap_or(p.digits.clone());
    Ok(Placed { magic, placed, failed, sl: p.sl, digits })
}

fn placed_text(prop: &Prop, tf: &str, r: &Placed) -> String {
    let d = Some(&r.digits);
    let k = match kget(prop, tf) { Some(Ok((k, _))) => *k, _ => 0.0 };
    format!("계좌 {} · {} {} {}lot 리밋 {}개 @{}\n{}봉 KTR {} × {} 간격 · 첫 진입 평균 {}{}{}\n첫 진입을 다 청산하면 저절로 취소됩니다.",
            prop.accnum, prop.symbol, prop.side.to_uppercase(), g(f(r.placed[0].get("lot"))), r.placed.len(),
            r.placed.iter().map(|x| fmt(f(x.get("price")), d)).collect::<Vec<_>>().join(" / "),
            tf_kr(tf), fmt(k, d), g(prop.mult), fmt(prop.avg, d),
            if r.sl != 0.0 { format!(" · SL {}", fmt(r.sl, d)) } else { " · SL 없음".into() },
            if r.failed.is_empty() { String::new() } else { format!("\n못 건 것: {}", r.failed.join("; ")) })
}

async fn place_and_tell(data: &Path, http: &reqwest::Client, py: &str, prop: &Prop, tf: &str, title: &str) {
    match place(data, http, prop, tf).await {
        Err(e) => {
            let m: String = e.chars().take(200).collect();
            send(data, http, py, "⚠️ 추가 리밋 실패", &format!("계좌 {} · {} {}\n{m}", prop.accnum, prop.symbol, prop.side.to_uppercase()), None).await;
        }
        Ok(r) => {
            let kb = json!([[{"text": "❌ 리밋 취소", "callback_data": format!("ad:c:{}:{}", prop.aid, r.magic)}]]);
            send(data, http, py, title, &placed_text(prop, tf, &r), Some(kb)).await;
        }
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// 텔레그램 버튼 ad:p · ad:k · ad:n (Rust 가 만든 제안만) - None 이면 Python 이
pub(crate) async fn button(data: &Path, http: &reqwest::Client, py: &str, d: &str, cid: &str, mid: &Value) -> Option<String> {
    let parts: Vec<&str> = d.split(':').collect();
    let act = *parts.get(1)?;
    if !["p", "k", "n"].contains(&act) {
        return None;
    }
    let key = parts.get(2)?.to_string();
    let prop = PROPS.lock().unwrap().as_ref().and_then(|m| m.get(&key).cloned())?;
    let nc = crate::notify::Ctx { data, http, py };
    let (_, token, _) = crate::notify::tg(&nc)?;
    match act {
        "n" => {
            PROPS.lock().unwrap().as_mut().map(|m| m.remove(&key));
            crate::notify::call(&nc, &token, "editMessageReplyMarkup", &json!({"chat_id": cid, "message_id": mid, "reply_markup": {"inline_keyboard": []}})).await;
            Some("안 걸었습니다".into())
        }
        "k" => {
            let n: i64 = parts.get(3)?.trim().parse().ok()?;
            let mut p = prop;
            p.count = n.clamp(1, 10);
            PROPS.lock().unwrap().as_mut().map(|m| m.insert(key.clone(), p.clone()));
            crate::notify::call(&nc, &token, "editMessageText", &json!({"chat_id": cid, "message_id": mid, "text": format!("➕ 첫 진입 추가 리밋?\n{}", table(&p)),
                                                                          "reply_markup": {"inline_keyboard": buttons(&key, &p)}})).await;
            Some(format!("N = {}", p.count))
        }
        _ => {
            let tf = parts.get(3)?.to_string();
            if levels(&prop, &tf).is_empty() {
                return Some("그 시간봉 KTR 이 없습니다".into());
            }
            match place(data, http, &prop, &tf).await {
                Err(e) => Some(format!("실패: {e}").chars().take(190).collect()),
                Ok(r) => {
                    PROPS.lock().unwrap().as_mut().map(|m| m.remove(&key));
                    crate::notify::call(&nc, &token, "editMessageText", &json!({"chat_id": cid, "message_id": mid, "parse_mode": "HTML",
                        "text": format!("✅ <b>추가 리밋 걸었음</b>\n{}", esc(&placed_text(&prop, &tf, &r))),
                        "reply_markup": {"inline_keyboard": [[{"text": "❌ 리밋 취소", "callback_data": format!("ad:c:{}:{}", prop.aid, r.magic)}]]}})).await;
                    Some("걸었습니다".into())
                }
            }
        }
    }
}

pub(crate) async fn eval_pub(data: &Path, http: &reqwest::Client, py: &str, aid: i64, num: &str, symbol: &str, sd: &str) {
    let _ = evaluate(data, http, py, aid, num, symbol, sd).await;
}

pub(crate) fn prop_keys() -> Vec<String> {
    PROPS.lock().unwrap().as_ref().map(|m| m.keys().cloned().collect()).unwrap_or_default()
}
