//! 📊 텔레그램 실시간 현황 메시지 고치기 (services/telegram_live.py _live_loop · update 와 같은 일)
//!   live_interval_sec 마다 (또는 /rs/live/force 로 바로) 글 · 버튼을 만들어 (src/live.rs build) 고정 메시지를 고침
//!   top: 맨 위 고정 메시지를 계속 고침 · bottom: 다른 메시지에 밀려 올라가면 지우고 맨 아래 새로
//!   메시지 번호는 data/rust_live.json (Python 은 data/telegram_live.json) - 넘겨받을 때 더 최근 것(msg_at)을 씀
//!   data/rust_live.off 가 있으면 안 함

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
pub static FORCE: tokio::sync::Notify = tokio::sync::Notify::const_new();
static FORCED: AtomicBool = AtomicBool::new(false);
const FORCE_EDIT_SEC: f64 = 60.0;

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn force() {
    FORCED.store(true, Ordering::SeqCst);
    FORCE.notify_one();
}

struct St {
    state: Map<String, Value>,
    last_text: Option<String>,
    last_edit: f64,
}

static ST: Mutex<Option<St>> = Mutex::new(None);

fn read_obj(p: &Path) -> Map<String, Value> {
    match std::fs::read(p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

/// 처음 한 번: Rust 파일과 Python 파일 중 더 최근에 메시지를 바꾼 쪽
fn load(data: &Path) -> Map<String, Value> {
    let mine = read_obj(&data.join("rust_live.json"));
    let py = read_obj(&data.join("telegram_live.json"));
    let at = |m: &Map<String, Value>| m.get("msg_at").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let src = if mine.is_empty() || at(&py) > at(&mine) { &py } else { &mine };
    let mut out = Map::new();
    for k in ["chat_id", "message_id", "pinned", "msg_at"] {
        if let Some(v) = src.get(k) {
            out.insert(k.into(), v.clone());
        }
    }
    out
}

fn save(data: &Path, st: &Map<String, Value>) {
    let tmp = data.join("rust_live.json.tmp");
    if let Ok(s) = serde_json::to_string(st) {
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, data.join("rust_live.json"));
        }
    }
}

async fn call(http: &reqwest::Client, token: &str, method: &str, body: Value) -> Value {
    match http.post(format!("{}/bot{token}/{method}", crate::notify::tg_base())).json(&body).timeout(std::time::Duration::from_secs(15)).send().await {
        Ok(r) => r.json::<Value>().await.unwrap_or(json!({"ok": false, "description": "응답을 못 읽음"})),
        Err(e) => json!({"ok": false, "description": e.to_string().replace(token, "***")}),
    }
}

async fn latest(http: &reqwest::Client, py: &str, chat: &str) -> i64 {
    let local = crate::tg::latest_local(chat);           // Rust 가 보거나 보낸 것
    if crate::nopy() {
        return local;
    }
    let Ok(r) = http.get(format!("{py}/internal/latest-message")).query(&[("chat_id", chat)]).timeout(std::time::Duration::from_secs(3)).send().await else { return local };
    r.json::<Value>().await.ok().and_then(|v| v["message_id"].as_i64()).unwrap_or(0).max(local)
}

fn sget(f: impl FnOnce(&mut St) -> Value) -> Value {
    let mut g = ST.lock().unwrap();
    f(g.as_mut().unwrap())
}

async fn pin(data: &Path, http: &reqwest::Client, token: &str, chat: &str, mid: i64) {
    let p = call(http, token, "pinChatMessage", json!({"chat_id": chat, "message_id": mid, "disable_notification": true})).await;
    if crate::pyfmt::truthy(p.get("ok")) {
        let st = { let mut g = ST.lock().unwrap(); let s = g.as_mut().unwrap(); s.state.insert("pinned".into(), json!(true)); s.state.clone() };
        save(data, &st);
    } else {
        eprintln!("[rs live] 메시지 고정 실패: {}", p["description"]);
    }
}

/// telegram_live.update
pub async fn update(data: &Path, http: &reqwest::Client, py: &str, token: &str, chat: &str, force: bool, position: &str) {
    let (old_cid, old_mid) = {
        let g = ST.lock().unwrap();
        let s = &g.as_ref().unwrap().state;
        (match s.get("chat_id") { Some(Value::Null) | None => String::new(), Some(v) => crate::settings::py_str(v) }, s.get("message_id").and_then(|v| v.as_i64()))
    };
    if let Some(om) = old_mid {
        if !old_cid.is_empty() && old_cid != chat {
            call(http, token, "unpinChatMessage", json!({"chat_id": old_cid, "message_id": om})).await;
            call(http, token, "deleteMessage", json!({"chat_id": old_cid, "message_id": om})).await;
            let st = { let mut g = ST.lock().unwrap(); let s = g.as_mut().unwrap();
                       s.state.insert("chat_id".into(), json!(chat)); s.state.insert("message_id".into(), Value::Null); s.state.insert("pinned".into(), json!(false)); s.state.clone() };
            save(data, &st);
        }
    }
    let built = match crate::live::build(data, http, py).await {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[rs live] 글을 못 만듦: {e}");
            return;
        }
    };
    let text = built["text"].as_str().unwrap_or("").to_string();
    let markup = built["markup"].clone();
    let core = match text.split_once('\n') { Some((_, r)) => r.to_string(), None => text.clone() };
    let (mut mid, pinned) = {
        let g = ST.lock().unwrap();
        let s = &g.as_ref().unwrap().state;
        let same = s.get("chat_id").map(crate::settings::py_str).as_deref() == Some(chat);
        (if same { s.get("message_id").and_then(|v| v.as_i64()) } else { None }, s.get("pinned").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true))
    };
    if let Some(m) = mid {
        if position == "top" && !pinned {
            pin(data, http, token, chat, m).await;
        }
        if position == "bottom" && pinned {
            call(http, token, "unpinChatMessage", json!({"chat_id": chat, "message_id": m})).await;
            let st = { let mut g = ST.lock().unwrap(); let s = g.as_mut().unwrap(); s.state.insert("pinned".into(), json!(false)); s.state.clone() };
            save(data, &st);
        }
    }
    let pushed_up = match mid { Some(m) if position == "bottom" => latest(http, py, chat).await > m, _ => false };
    let (last_text, last_edit) = { let g = ST.lock().unwrap(); let s = g.as_ref().unwrap(); (s.last_text.clone(), s.last_edit) };
    if !force && !pushed_up && last_text.as_deref() == Some(core.as_str()) && now_s() - last_edit < FORCE_EDIT_SEC {
        return;
    }
    if pushed_up {
        call(http, token, "deleteMessage", json!({"chat_id": chat, "message_id": mid})).await;
        mid = None;
    }
    if let Some(m) = mid {
        let r = call(http, token, "editMessageText", json!({"chat_id": chat, "message_id": m, "text": text, "parse_mode": "HTML", "disable_web_page_preview": true, "reply_markup": markup})).await;
        let desc = r["description"].as_str().unwrap_or("").to_lowercase();
        if crate::pyfmt::truthy(r.get("ok")) || desc.contains("not modified") {
            sget(|s| { s.last_text = Some(core.clone()); s.last_edit = now_s(); Value::Null });
            return;
        }
        if desc.contains("too many requests") {
            return;
        }
        eprintln!("[rs live] 메시지 고치기 실패 - 새로 보냅니다: {}", r["description"]);
    }
    let r = call(http, token, "sendMessage", json!({"chat_id": chat, "text": text, "parse_mode": "HTML", "disable_web_page_preview": true, "disable_notification": true, "reply_markup": markup})).await;
    if !crate::pyfmt::truthy(r.get("ok")) {
        eprintln!("[rs live] 보내기 실패: {}", r["description"]);
        return;
    }
    let Some(m) = r["result"]["message_id"].as_i64() else { return };
    crate::tg::note_message(&chat.to_string(), m);
    if !crate::nopy() { let _ = http.post(format!("{py}/internal/note-message")).json(&json!({"chat_id": chat, "message_id": m})).timeout(std::time::Duration::from_secs(5)).send().await; }
    let st = {
        let mut g = ST.lock().unwrap();
        let s = g.as_mut().unwrap();
        s.state.insert("chat_id".into(), json!(chat));
        s.state.insert("message_id".into(), json!(m));
        s.state.insert("pinned".into(), json!(false));
        s.state.insert("msg_at".into(), json!(now_s()));
        s.last_text = Some(core);
        s.last_edit = now_s();
        s.state.clone()
    };
    save(data, &st);
    if position == "top" {
        pin(data, http, token, chat, m).await;
    }
}

struct Cfg {
    token: String,
    chat: String,
    enabled: bool,
    interval: f64,
    position: &'static str,
}

fn cfg(data: &Path, http: &reqwest::Client, py: &str) -> Option<Cfg> {
    let nc = crate::notify::Ctx { data, http, py };
    let (st, token, main) = crate::notify::tg(&nc)?;
    let t = &st["telegram"];
    let room = st.get("rooms").and_then(|r| r.get("live")).map(|v| match v { Value::Null => String::new(), v => crate::settings::py_str(v).trim().to_string() }).unwrap_or_default();
    let interval = match t.get("live_interval_sec") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => match crate::pyfmt::int(v) { Some(Ok(i)) => i as f64, _ => return None },
        _ => 10.0,
    };
    Some(Cfg {
        token,
        chat: if room.is_empty() { main } else { room },
        enabled: t.get("live_enabled").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true),
        interval,
        position: if t.get("live_position").and_then(|v| v.as_str()) == Some("bottom") { "bottom" } else { "top" },
    })
}

pub fn reset(data: &Path) {
    *ST.lock().unwrap() = Some(St { state: load(data), last_text: None, last_edit: 0.0 });
}

/// 시험용: 한 번 (force 면 바로)
pub async fn tick(data: &Path, http: &reqwest::Client, py: &str, force: bool) {
    if ST.lock().unwrap().is_none() {
        reset(data);
    }
    if let Some(c) = cfg(data, http, py) {
        if !c.token.is_empty() && !c.chat.is_empty() && c.enabled {
            update(data, http, py, &c.token, &c.chat, force, c.position).await;
        }
    }
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_live.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_LIVE_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(15))).await;
    reset(&data);
    let mut next = 0.0;
    let mut was = false;
    loop {
        let on = crate::notify::ALERT_FP_OK.load(Ordering::SeqCst);
        if on && !was {
            // Python 이 하던 것을 넘겨받음 - Python 은 15초 동안 기억한 상태로 한두 번 더 고칠 수 있어서 20초 기다렸다가 메시지 번호를 다시 읽음
            tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            reset(&data);
        }
        was = on;
        if on {
            match cfg(&data, &http, &py) {
                Some(c) if !c.token.is_empty() && !c.chat.is_empty() && c.enabled => {
                    let forced = FORCED.swap(false, Ordering::SeqCst);
                    if forced || now_s() >= next {
                        update(&data, &http, &py, &c.token, &c.chat, forced, c.position).await;
                        next = now_s() + c.interval;
                    }
                }
                _ => {
                    FORCED.store(false, Ordering::SeqCst);
                }
            }
        }
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), FORCE.notified()).await;
    }
}
