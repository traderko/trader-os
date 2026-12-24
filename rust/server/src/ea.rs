//! 🔌 EA 연결 기록 (services/ea_status.py 를 Rust 로) - data/rust_ea.on 이 있을 때만
//!   정문이 EA 잠금 확인(GET /lock/status)을 볼 때마다 적음 (Rust 가 답하든 Python 이 답하든)
//!   예전 EA 알림도 Rust 가 · Python 의 ea_status.state / version_info 는 /rs/ea/{id} 를 물어봄
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

const FRESH_SEC: f64 = 20.0;
const GRACE_SEC: f64 = 60.0;
const ACTIVE_SEC: f64 = 30.0;
const SETTLE_SEC: f64 = 15.0;

#[derive(Default)]
struct St {
    seen: HashMap<i64, f64>,
    ver: HashMap<i64, String>,
    src: HashMap<i64, HashMap<(String, String), f64>>,
    first: HashMap<i64, f64>,
    warned: HashMap<i64, f64>,
    bad_at: HashMap<i64, f64>,
}

static S: Mutex<Option<St>> = Mutex::new(None);

pub fn on(data: &Path) -> bool {
    data.join("rust_ea.on").exists()
}

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// mt5_ea/tradeLock.mq5 의 #define EA_VERSION "x.y.z"
pub fn latest_version(data: &Path) -> Option<String> {
    let root = data.parent().unwrap_or(data);
    let t = std::fs::read(root.join("mt5_ea").join("tradeLock.mq5")).ok()?;
    let t = String::from_utf8_lossy(&t);
    let re = regex::Regex::new(r#"#define\s+EA_VERSION\s+"([^"]+)""#).ok()?;
    re.captures(&t).map(|c| c[1].to_string())
}

fn active(st: &St, aid: i64, t: f64) -> Vec<((String, String), f64)> {
    st.src.get(&aid).map(|m| m.iter().filter(|(_, v)| t - **v <= ACTIVE_SEC).map(|(k, v)| (k.clone(), *v)).collect()).unwrap_or_default()
}

fn info_of(st: &St, aid: i64, latest: &Option<String>, t: f64) -> Value {
    let mut act = active(st, aid, t);
    let ver = st.ver.get(&aid).map(|v| json!(v)).unwrap_or(Value::Null);
    if !act.is_empty() {
        act.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let versions: Vec<&String> = act.iter().map(|x| &x.0 .0).collect();
        let old = latest.as_ref().map(|l| !l.is_empty() && versions.iter().any(|v| *v != l)).unwrap_or(false);
        let dup = old && latest.as_ref().map(|l| versions.iter().any(|v| *v == l)).unwrap_or(false);
        let srcs: Vec<Value> = act.iter().map(|((v, ip), _)| json!({"version": v, "ip": ip})).collect();
        return json!({"version": ver, "latest": latest, "outdated": old, "dup": dup, "sources": srcs});
    }
    let outdated = match (st.ver.get(&aid), latest) { (Some(v), Some(l)) if !l.is_empty() => v != l, _ => false };
    json!({"version": ver, "latest": latest, "outdated": outdated, "dup": false, "sources": []})
}

pub fn version_info(data: &Path, aid: i64) -> Value {
    let latest = latest_version(data);
    let g = S.lock().unwrap();
    let st = g.as_ref();
    match st { Some(st) => info_of(st, aid, &latest, now()), None => info_of(&St::default(), aid, &latest, now()) }
}

pub fn state(data: &Path, aid: i64, started: f64) -> Value {
    let t = now();
    let last = S.lock().unwrap().as_ref().and_then(|s| s.seen.get(&aid).copied());
    if let Some(l) = last {
        if t - l <= FRESH_SEC {
            let mut v = json!({"state": "ok", "ago_sec": (t - l) as i64});
            if let Value::Object(m) = version_info(data, aid) {
                for (k, x) in m {
                    v[k] = x;
                }
            }
            return v;
        }
    }
    let ago = last.map(|l| json!((t - l) as i64)).unwrap_or(Value::Null);
    json!({"state": if t - started < GRACE_SEC { "waiting" } else { "none" }, "ago_sec": ago})
}

/// ea_status.mark - 알릴 일이 있으면 (제목, 내용)
fn mark_inner(data: &Path, aid: i64, version: Option<&str>, notify: bool, ip: &str, num: &str) -> Option<(String, String)> {
    let t = now();
    let v: String = version.unwrap_or("").trim_matches(crate::tgset::py_space).chars().take(20).collect();
    let latest = latest_version(data);
    let mut g = S.lock().unwrap();
    let st = g.get_or_insert_with(St::default);
    st.seen.insert(aid, t);
    st.ver.insert(aid, v.clone());
    st.first.entry(aid).or_insert(t);
    st.src.entry(aid).or_default().insert((v, ip.to_string()), t);
    let info = info_of(st, aid, &latest, t);
    let outdated = info["outdated"].as_bool() == Some(true);
    if outdated {
        st.bad_at.insert(aid, t);
    } else if t - st.bad_at.get(&aid).copied().unwrap_or(0.0) > 600.0 {
        st.warned.remove(&aid);
    }
    if !(notify && outdated) || st.warned.contains_key(&aid) || t - st.first[&aid] < SETTLE_SEC {
        return None;
    }
    st.warned.insert(aid, t);
    let n = if num.is_empty() { aid.to_string() } else { num.to_string() };
    let lt = latest.unwrap_or_default();
    if info["dup"].as_bool() == Some(true) {
        let where_ = info["sources"].as_array().map(|a| a.iter().map(|x| {
            let vv = x["version"].as_str().unwrap_or("");
            let ip = x["ip"].as_str().unwrap_or("");
            format!("{} ← {}", if vv.is_empty() { "예전 것(버전 표시 없음)".to_string() } else { format!("v{vv}") }, if ip.is_empty() { "?" } else { ip })
        }).collect::<Vec<_>>().join(" · ")).unwrap_or_default();
        Some(("⚠️ 같은 계좌에서 EA 가 두 개 돌고 있습니다".into(),
              format!("계좌 {n}: 새 EA v{lt} 와 예전 EA 가 같이 서버에 물어보고 있습니다.\n{where_}\nMT5 를 재시작해도 이 알림이 오면, 다른 차트나 다른 PC 의 MT5 에 예전 tradeLock 이 붙어 있는 것입니다. 예전 EA 도 잠금 때 강제청산을 하니 그 차트에서 EA 를 빼 주세요 (IP 가 이 PC 와 같으면 같은 MT5 의 다른 차트).")))
    } else {
        let iv = info["version"].as_str().unwrap_or("");
        Some(("⚠️ EA 예전 버전 - MT5 재시작 필요".into(),
              format!("계좌 {n}: MT5 에서 tradeLock EA {} 가 돌고 있습니다.\n새 EA v{lt} 는 설치돼 있으니 MT5 를 재시작하면 바뀝니다 (관리 화면 계좌 탭 [MT5 재시작] 또는 MT5 를 직접 껐다 켜기).",
                      if iv.is_empty() { "(버전 표시 없는 예전 것)".to_string() } else { format!("v{iv}") })))
    }
}

/// 정문이 GET /lock/status 를 볼 때 (api/trade_lock_router.py lock_status 와 같은 조건)
pub async fn on_lock_status(data: &Path, http: &reqwest::Client, py: &str, num: &str, pq: &str, ua: &str) {
    if !on(data) {
        return;
    }
    let ea = crate::lockx::q_get_pub(pq, "ea");
    let src = crate::lockx::q_get_pub(pq, "src");
    let ua = ua.to_lowercase();
    let browser = ["mozilla", "dart", "okhttp", "cfnetwork"].iter().any(|x| ua.contains(x));
    if src.as_deref() == Some("web") || !(ea.as_deref().map(|x| !x.is_empty()).unwrap_or(false) || !browser) {
        return;
    }
    let (d, n) = (data.to_path_buf(), num.to_string());
    let Ok(Some((aid, le))) = tokio::task::spawn_blocking(move || -> Option<(i64, bool)> {
        let c = rusqlite::Connection::open_with_flags(d.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
        c.query_row("SELECT id, lock_enabled FROM accounts WHERE account_number = ?", [&n], |r| Ok((r.get(0)?, r.get::<_, Option<bool>>(1)?.unwrap_or(false)))).ok()
    }).await else { return };
    let Some((title, body)) = mark_inner(data, aid, ea.as_deref(), le, "127.0.0.1", num) else { return };
    let nc = crate::notify::Ctx { data, http, py };
    let kb = json!([[{"text": "🔁 MT5 재시작", "callback_data": format!("mt5:ask:{aid}")}]]);
    if !crate::notify::push(&nc, &title, &body, &json!({"type": "ea_outdated"}), Some(&kb)).await {
        let _ = http.post(format!("{py}/internal/push")).json(&json!({"title": title, "body": body, "type": "ea_outdated", "buttons": kb})).timeout(std::time::Duration::from_secs(30)).send().await;
    }
}
