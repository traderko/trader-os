//! 💬 텔레그램 봇 메시지 받기 - Rust 가 getUpdates 를 하고, 받은 것은 Python 에게 넘김 (텔레그램 1단계)
//!
//!   1. POST /internal/tg-takeover → Python 이 하던 getUpdates 를 멈추고 {token, offset} 을 줌
//!   2. Rust 가 getUpdates (롱 폴링 20초) → 메시지 · 버튼마다 POST /internal/tg-update 로 Python 에게 (Python 의 원래 처리 그대로)
//!      Python 이 받았다고 하면 그 다음 번호부터 (못 받으면 다시 보냄 - Python 이 같은 번호는 한 번만 처리)
//!   3. Rust 가 멈추면 /rs/health 의 jobs 에서 "telegram_poll" 이 빠짐 → Python 이 15초 안에 다시 직접 받음
//!   앞으로 명령을 하나씩 Rust 가 직접 처리하게 옮김 (지금은 전부 Python 에게)
//!   토큰은 로그에 남기지 않음

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use serde_json::{json, Value};

pub static ACTIVE: AtomicBool = AtomicBool::new(false);
pub static LAST_OK: AtomicI64 = AtomicI64::new(0);
/// Rust 가 직접 처리한 명령 수 (/rs/health)
pub static HANDLED: AtomicI64 = AtomicI64::new(0);
static SELF_SAID: AtomicBool = AtomicBool::new(false);
/// 관리 화면 [chat id 찾기] - 최근 봇에게 말을 건 대화 5개 (telegram_live.recent_chats)
/// Python telegram_live 가 아는 명령 (모르는 명령은 Python 도 답이 없음 - 그대로 조용히)
const PY_CMDS: &[&str] = &["/accounts", "/alertroom", "/alerts", "/autosl", "/backup", "/bars", "/batch", "/best", "/bob", "/breakout", "/calc", "/cancel", "/checklist", "/compound", "/condition", "/countertrend", "/donate", "/double", "/edge", "/events", "/flowroom", "/forecast", "/grid", "/grids", "/guide", "/help", "/journal", "/journalroom", "/krw", "/ktr", "/liveroom", "/lock", "/losscause", "/lossrate", "/ma120", "/margin", "/matouch", "/noavg", "/nosl", "/notes", "/oneway", "/phrases", "/pnl", "/pos", "/random", "/reasonroom", "/reasons", "/regime", "/retrace", "/scenario", "/server", "/show", "/sim", "/size", "/squeeze", "/stats", "/target", "/tradechart", "/trail", "/tvroom", "/unlock", "/update", "/wallet", "/weather", "/withdraw", "/zoneroom", "/zones", "/계좌", "/구간120", "/근거", "/근거방", "/기부", "/날씨", "/노트", "/도움말", "/돌파", "/되돌림", "/매물대", "/매물대방", "/목표", "/무작위", "/묶기", "/문구", "/물타기", "/백업", "/베스트", "/복리", "/봉", "/비중", "/서버", "/손실률", "/손익", "/손절없음", "/손절원인", "/수렴", "/시나리오", "/쌍봉", "/알림방", "/역방향", "/예측", "/우위표", "/원웨이", "/원화", "/일지", "/일지방", "/자동손절", "/잔고", "/잠금", "/장기", "/장성격", "/점검표", "/중요도", "/증거금", "/지침", "/지표", "/체결차트", "/출금", "/컨디션", "/통계", "/트레일", "/트뷰방", "/표시", "/현황방", "/흐름방"];

static RECENT: std::sync::Mutex<Vec<Value>> = std::sync::Mutex::new(Vec::new());
/// telegram_live.status - {has_token, last_poll_ok, error, bot}
static STATUS: std::sync::Mutex<Option<Value>> = std::sync::Mutex::new(None);

fn now_f() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// 최근 대화 (새것이 앞 - admin-runtime-state 의 reversed(recent_chats))
pub fn recent() -> Vec<Value> {
    RECENT.lock().unwrap().iter().rev().cloned().collect()
}

pub fn status() -> Value {
    STATUS.lock().unwrap().clone().unwrap_or_else(|| json!({"has_token": false, "last_poll_ok": null, "error": null, "bot": null}))
}

fn set_status(k: &str, v: Value) {
    let mut g = STATUS.lock().unwrap();
    let st = g.get_or_insert_with(|| json!({"has_token": false, "last_poll_ok": null, "error": null, "bot": null}));
    st[k] = v;
}

/// 대화방마다 마지막 메시지 번호 (telegram_live.latest_message) - 실시간 현황 '맨 아래 유지'용
static LATEST: std::sync::Mutex<Option<std::collections::HashMap<String, i64>>> = std::sync::Mutex::new(None);

pub fn note_message(chat: &str, mid: i64) {
    let mut g = LATEST.lock().unwrap();
    let m = g.get_or_insert_with(Default::default);
    let e = m.entry(chat.to_string()).or_insert(0);
    if mid > *e {
        *e = mid;
    }
}

pub fn latest_local(chat: &str) -> i64 {
    LATEST.lock().unwrap().as_ref().and_then(|m| m.get(chat).copied()).unwrap_or(0)
}

fn note_recent(u: &Value) {
    if let Some(msg) = u.get("message") {
        if msg.get("pinned_message").is_none() {
            if let (Some(c), Some(mid)) = (msg.get("chat").and_then(|c| c.get("id")), msg.get("message_id").and_then(|m| m.as_i64())) {
                let cs = match c { Value::String(x) => x.clone(), v => v.to_string() };
                note_message(&cs, mid);
            }
        }
    }
    let Some(chat) = u.get("message").and_then(|m| m.get("chat")) else { return };
    let id = match chat.get("id") { Some(Value::String(x)) => x.clone(), Some(v @ Value::Number(_)) => v.to_string(), _ => return };
    let s = |k: &str| chat.get(k).and_then(|x| x.as_str()).filter(|x| !x.is_empty()).map(String::from);
    let name = s("title").or_else(|| { let p: Vec<String> = [s("first_name"), s("last_name")].into_iter().flatten().collect(); (!p.is_empty()).then(|| p.join(" ")) }).or_else(|| s("username")).unwrap_or_default();
    let mut g = RECENT.lock().unwrap();
    g.retain(|c| c["chat_id"].as_str() != Some(id.as_str()));
    let n = g.len();
    if n > 4 {
        g.drain(..n - 4);
    }
    g.push(json!({"chat_id": id, "name": name, "at": now_f()}));
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// /rs/health 에 "telegram_poll" 을 넣을지 - 켜져 있고 90초 안에 텔레그램 · 넘겨받기가 됐을 때
pub fn healthy() -> bool {
    ACTIVE.load(Ordering::SeqCst) && now() - LAST_OK.load(Ordering::SeqCst) < 90
}

fn mask(e: &str, token: &str) -> String {
    if token.is_empty() { e.to_string() } else { e.replace(token, "***") }
}

async fn takeover(http: &reqwest::Client, py: &str) -> Option<(String, i64, String, String)> {
    if crate::nopy() {
        return None;                                   // Python 없이 켬 - self_takeover 가 함
    }
    let r = http.post(format!("{py}/internal/tg-takeover")).timeout(Duration::from_secs(60)).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let v: Value = r.json().await.ok()?;
    Some((v.get("token")?.as_str()?.to_string(), v.get("offset")?.as_i64()?, v.get("chat_id").and_then(|c| c.as_str()).unwrap_or("").to_string(),
          v.get("alert_fp").and_then(|c| c.as_str()).unwrap_or("").to_string()))
}

/// Python 없이 받기 시작 (data/rust_tg_self.on) - 토큰 · 대화방은 settings.json (없으면 .env) · 받을 위치는 저장해 둔 번호
fn self_takeover(data: &std::path::Path) -> Option<(String, i64, String, String)> {
    if !data.join("rust_tg_self.on").exists() {
        return None;
    }
    let st = crate::settings::get(data).ok()?;
    let root = data.parent().unwrap_or(data).to_path_buf();
    let env = |k: &str| std::env::var(k).ok().filter(|x| !x.is_empty()).unwrap_or_else(|| crate::wallets::env_or_dotenv(&root, k));
    let token = match st["telegram"].get("bot_token") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::settings::py_str(v), _ => env("TELEGRAM_BOT_TOKEN") }.trim().to_string();
    let chat = match st["telegram"].get("chat_id") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::settings::py_str(v), _ => env("TELEGRAM_CHAT_ID") }.trim().to_string();
    if token.is_empty() || chat.is_empty() {
        return None;
    }
    let key = token.split(':').next().unwrap_or("").to_string();
    let rd = |p: std::path::PathBuf| -> i64 { std::fs::read(p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| v["offsets"][key.as_str()].as_i64()).unwrap_or(0) };
    let off = rd(data.join("telegram_live.json")).max(rd(data.join("tg_rust_offset.json")));
    Some((token, off, chat, crate::alerts::fingerprint()))
}

/// 받은 위치 저장 (Python 없이 다시 켜져도 이어서)
fn save_offset(data: &std::path::Path, token: &str, off: i64) {
    let key = token.split(':').next().unwrap_or("");
    let v = json!({"offsets": {key: off}});
    let tmp = data.join("tg_rust_offset.json.tmp");
    if std::fs::write(&tmp, v.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, data.join("tg_rust_offset.json"));
    }
}

/// 보내기 (Python live._send 와 같게: HTML · 링크 미리보기 끔) → 보낸 메시지 번호
pub(crate) async fn send(tg: &reqwest::Client, base: &str, token: &str, chat: &str, text: &str, kb: Option<Value>) -> Option<i64> {
    let mut body = json!({"chat_id": chat, "text": text, "parse_mode": "HTML", "disable_web_page_preview": true});
    if let Some(kb) = kb {
        body["reply_markup"] = kb;
    }
    let r = tg.post(format!("{base}/bot{token}/sendMessage"))
        .json(&body)
        .send().await.ok()?;
    let v: Value = r.json().await.ok()?;
    if v.get("ok") != Some(&Value::Bool(true)) {
        eprintln!("[rs tg] 보내기 실패: {}", mask(v.get("description").and_then(|d| d.as_str()).unwrap_or(""), token));
        return None;
    }
    let m = v.get("result")?.get("message_id")?.as_i64()?;
    note_message(chat, m);
    Some(m)
}

pub async fn run(http: reqwest::Client, py: String, data: std::path::PathBuf) {
    tokio::time::sleep(Duration::from_secs(std::env::var("TRADEROS_TG_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(20))).await;   // Python 서버가 먼저 다 켜지도록
    let tg = reqwest::Client::builder().timeout(Duration::from_secs(40)).build().expect("tg client");
    let mut token = String::new();
    let mut main_chat = String::new();
    let mut alert_ok = false;       // Python 알림 목록과 Rust 목록이 같으면 /중요도 를 Rust 가
    let mut offset: i64 = 0;
    let mut last_take: i64 = 0;
    let mut fails = 0u32;
    let mut self_mode = false;
    loop {
        // 텔레그램에 계속 못 닿으면 (5번 연속) 10분 동안 Python 에게 돌려줌 - 왔다 갔다 하며 메시지가 늦어지지 않게
        if fails >= 5 {
            eprintln!("[rs tg] 텔레그램에 계속 못 닿음 → 10분 동안 Python 이 받음");
            ACTIVE.store(false, Ordering::SeqCst);
            token.clear();
            fails = 0;
            tokio::time::sleep(Duration::from_secs(600)).await;
            continue;
        }
        // 1분마다 다시 넘겨받기 (토큰이 바뀌었거나 Python 이 다시 받기 시작했을 수도)
        if token.is_empty() || now() - last_take > 60 {
            ACTIVE.store(true, Ordering::SeqCst);
            LAST_OK.store(now(), Ordering::SeqCst);
            let mut got = takeover(&http, &py).await;
            self_mode = false;
            if got.is_none() {
                got = self_takeover(&data);            // 🦀 Python 이 대답이 없으면 Rust 가 직접 (data/rust_tg_self.on)
                self_mode = got.is_some();
                if self_mode && !SELF_SAID.swap(true, Ordering::SeqCst) {
                    println!("[rs tg] 💬 Python 없이 봇 메시지를 Rust 가 직접 받음");
                }
            }
            match got {
                Some((t, off, chat, fp)) => {
                    main_chat = chat;
                    alert_ok = fp == crate::alerts::fingerprint();
                    crate::notify::ALERT_FP_OK.store(alert_ok, Ordering::SeqCst);   // 🔔 알림 보내기도 Rust 가 (같은 목록일 때만)
                    if t != token {
                        println!("[rs tg] 💬 봇 메시지를 Rust 가 받음 (offset {off})");
                    }
                    if t != token {
                        set_status("bot", Value::Null);
                        if let Ok(r) = tg.get(format!("{}/bot{t}/getMe", std::env::var("TRADEROS_TG_API").unwrap_or_else(|_| "https://api.telegram.org".into()))).timeout(Duration::from_secs(10)).send().await {
                            if let Ok(me) = r.json::<Value>().await {
                                if me["ok"].as_bool() == Some(true) {
                                    set_status("bot", json!(format!("@{}", me["result"]["username"].as_str().unwrap_or(""))));
                                }
                            }
                        }
                    }
                    set_status("has_token", json!(!t.is_empty()));
                    token = t;
                    offset = offset.max(off);
                    let b = std::env::var("TRADEROS_TG_API").unwrap_or_else(|_| "https://api.telegram.org".into());
                    *crate::backup::CREDS.lock().unwrap() = Some((token.clone(), main_chat.clone(), b));   // 💾 매일 백업 보낼 곳
                    last_take = now();
                }
                None => {
                    ACTIVE.store(false, Ordering::SeqCst);
                    token.clear();
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    continue;
                }
            }
        }
        let base = std::env::var("TRADEROS_TG_API").unwrap_or_else(|_| "https://api.telegram.org".into());   // 시험용으로만 바꿈
        let url = format!("{base}/bot{token}/getUpdates");
        let body = json!({"offset": offset, "timeout": 20, "allowed_updates": ["message", "callback_query"]});
        let res = tg.post(&url).json(&body).send().await;
        let v: Value = match res {
            Ok(r) => match r.json().await {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("[rs tg] 답을 못 읽음: {}", mask(&e.to_string(), &token));
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    continue;
                }
            },
            Err(e) => {
                fails += 1;
                if fails <= 3 || fails % 50 == 0 {
                    eprintln!("[rs tg] 텔레그램 연결 실패 ({fails}번째): {}", mask(&e.to_string(), &token));
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            }
        };
        if v.get("ok") != Some(&Value::Bool(true)) {
            let d = v.get("description").and_then(|x| x.as_str()).unwrap_or("");
            set_status("error", json!(mask(d, &token)));
            fails += 1;
            if fails <= 3 || fails % 50 == 0 {
                eprintln!("[rs tg] getUpdates 실패: {}", mask(d, &token));
            }
            if v.get("error_code").and_then(|x| x.as_i64()) == Some(401) {
                token.clear();              // 토큰이 바뀐 듯 - 다시 넘겨받기
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
            continue;
        }
        fails = 0;
        LAST_OK.store(now(), Ordering::SeqCst);
        set_status("last_poll_ok", json!(now_f()));
        set_status("error", Value::Null);
        for u in v.get("result").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
            let Some(id) = u.get("update_id").and_then(|x| x.as_i64()) else { continue };
            note_recent(&u);
            // 💬 메인 + 정해 둔 알림 전용 방(rooms.trusted)에서 온 글 · 명령은 메인처럼 (Python telegram_live 의 'mine')
            //   예: 근거 알림을 알림방으로 받으면 [➕ 새 근거] · [✏️ 메모] 뒤 이름도 그 방에서 보냄
            let mc: String = match u.get("message").and_then(|m| m.get("chat")).and_then(|c| c.get("id")).map(|x| match x { Value::String(s) => s.clone(), v => v.to_string() }) {
                Some(c) if !main_chat.is_empty() && c != main_chat && crate::tgtag::trusted(&data, &main_chat, &c) => c,
                _ => main_chat.clone(),
            };
            // Rust 가 직접 처리하는 명령 (src/tgcmd.rs) - 보낸 뒤 Python 에게는 '처리했음' 으로 알림 (Python 은 기록만)
            let mut body = json!({"update": u});
            // 버튼 (src/tgbtn.rs) - 메인 대화방 것만
            if let Some(cb) = u.get("callback_query").filter(|_| !main_chat.is_empty()) {
                let d = cb.get("data").and_then(|x| x.as_str()).unwrap_or("");
                let cid = cb.get("message").and_then(|m| m.get("chat")).and_then(|c| c.get("id")).map(|x| match x { Value::String(s) => s.clone(), v => v.to_string() }).unwrap_or_default();
                let mid = cb.get("message").and_then(|m| m.get("message_id")).cloned().unwrap_or(Value::Null);
                let mut ad_done = false;
                if crate::tgtag::trusted(&data, &main_chat, &cid) && d.starts_with("ad:") && alert_ok {
                    // ➕ 첫 진입 추가 리밋 버튼 (src/ad.rs) - Rust 가 만든 제안만 (모르면 Python)
                    if let Some(ans) = crate::ad::button(&data, &http, &py, d, &cid, &mid).await {
                        let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
                            .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": ans})).send().await;
                        body["handled"] = json!(true);
                        body["sent"] = json!([]);
                        HANDLED.fetch_add(1, Ordering::SeqCst);
                        ad_done = true;
                    }
                }
                if crate::tgtag::trusted(&data, &main_chat, &cid) && !ad_done && d.starts_with("mt5:") {
                    // 🔁 MT5 재시작 버튼 (src/tgmt5.rs)
                    if let Some(ans) = crate::tgmt5::button(&data, &http, &tg, &base, &token, &cid, &mid, d).await {
                        let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
                            .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": ans})).send().await;
                        body["handled"] = json!(true);
                        body["sent"] = json!([]);
                        HANDLED.fetch_add(1, Ordering::SeqCst);
                        ad_done = true;
                    }
                }
                if crate::tgtag::trusted(&data, &main_chat, &cid) && !ad_done {
                    if let Some(b) = crate::tgbtn::handle(&data, &http, &py, d, alert_ok).await {
                        if let Some((t, kb)) = b.edit {
                            let mut eb = json!({"chat_id": cid, "message_id": mid, "text": t, "parse_mode": "HTML", "reply_markup": kb});
                            if b.help {
                                eb["disable_web_page_preview"] = json!(true);
                            }
                            let r: Option<Value> = match tg.post(format!("{base}/bot{token}/editMessageText")).json(&eb).send().await {
                                Ok(r) => r.json().await.ok(),
                                Err(_) => None,
                            };
                            let ok = r.as_ref().and_then(|v| v.get("ok")).and_then(|x| x.as_bool()).unwrap_or(false);
                            let nm = r.as_ref().map(|v| v.get("description").map(|d| d.to_string()).unwrap_or_default().contains("not modified")).unwrap_or(false);
                            if b.help && !ok && !nm {
                                send(&tg, &base, &token, &cid, &t, Some(kb.clone())).await;
                            }
                        }
                        if let Some((t, kb)) = b.send {
                            send(&tg, &base, &token, &cid, &t, kb).await;
                        }
                        if d == "simoff" {
                            // 체결 알림에서 [🙈 배수 시뮬레이션 끄기] 줄만 빼기
                            let rows: Vec<Value> = cb.get("message").and_then(|m| m.get("reply_markup")).and_then(|r| r.get("inline_keyboard")).and_then(|k| k.as_array()).cloned().unwrap_or_default()
                                .into_iter().filter(|r| !r.as_array().map(|bs| bs.iter().any(|b| b.get("callback_data").and_then(|x| x.as_str()) == Some("simoff"))).unwrap_or(false)).collect();
                            let _ = tg.post(format!("{base}/bot{token}/editMessageReplyMarkup"))
                                .json(&json!({"chat_id": cid, "message_id": mid, "reply_markup": {"inline_keyboard": rows}})).send().await;
                        }
                        let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
                            .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": b.answer})).send().await;
                        body["handled"] = json!(true);
                        body["sent"] = json!([]);
                        HANDLED.fetch_add(1, Ordering::SeqCst);
                    }
                }
            }
            // 🌤 날씨 동네 고르기 · 컨디션 기록 버튼 (src/weather.rs button) - 등록된 대화에서만
            if body.get("handled").is_none() && !main_chat.is_empty() {
                if let Some(cb) = u.get("callback_query") {
                    let d = cb.get("data").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    if d.starts_with("wx:") || d.starts_with("cond:") {
                        let msg = cb.get("message").cloned().unwrap_or(Value::Null);
                        let cid = msg.get("chat").and_then(|c| c.get("id")).map(|x| match x { Value::String(s) => s.clone(), v => v.to_string() }).unwrap_or_default();
                        let ans = if !crate::tgtag::trusted(&data, &main_chat, &cid) { Some("등록된 대화에서만 쓸 수 있습니다".to_string()) } else {
                            crate::weather::button(&data, &http, &tg, &base, &token, &cid, &d, &msg).await
                        };
                        if let Some(ans) = ans {
                            let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
                                .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": ans})).send().await;
                            body["handled"] = json!(true);
                            body["sent"] = json!([]);
                            HANDLED.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                }
            }
            // 📈 체결 차트 시간봉 버튼 (src/rc.rs button) - 등록된 대화에서만 · data/rust_tc.off 면 Python
            if body.get("handled").is_none() && !main_chat.is_empty() && !data.join("rust_tc.off").exists() {
                if let Some(cb) = u.get("callback_query") {
                    let d = cb.get("data").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    if d.starts_with("tc:") {
                        let cid = cb.get("message").and_then(|m| m.get("chat")).and_then(|c| c.get("id")).map(|x| match x { Value::String(s) => s.clone(), v => v.to_string() }).unwrap_or_default();
                        let mid = cb.get("message").and_then(|m| m.get("message_id")).and_then(|x| x.as_i64()).unwrap_or(0);
                        let ans = if !crate::tgtag::trusted(&data, &main_chat, &cid) { "등록된 대화에서만 쓸 수 있습니다".to_string() } else {
                            crate::rc::button(&data, &http, &py, &token, &base, &cid, &d, mid).await
                        };
                        let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
                            .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": ans})).send().await;
                        body["handled"] = json!(true);
                        body["sent"] = json!([]);
                        HANDLED.fetch_add(1, Ordering::SeqCst);
                    }
                }
            }
            // 💬 입력 기다리는 중 (src/tgp.rs) - /unlock · /cancel · 문구 답 · [🔓] 버튼
            if body.get("handled").is_none() && !main_chat.is_empty() && alert_ok && !data.join("rust_tg_pending.off").exists() {
                let pt = crate::tgp::Tg { data: &data, http: &http, py: &py, tg: &tg, base: &base, token: &token };
                let mut did = false;
                if let Some(cb) = u.get("callback_query") {
                    let d = cb.get("data").and_then(|x| x.as_str()).unwrap_or("");
                    let cid = cb.get("message").and_then(|m| m.get("chat")).and_then(|c| c.get("id")).map(|x| match x { Value::String(s) => s.clone(), v => v.to_string() }).unwrap_or_default();
                    if crate::tgtag::trusted(&data, &main_chat, &cid) && d.starts_with("pos:") && crate::tpos::enabled(&data) {
                        // 🛑🎯 포지션 SL/TP 버튼 (src/tpos.rs)
                        let st = crate::settings::get(&data).unwrap_or(Value::Null);
                        let pc = crate::tpos::Ctx { data: &data, http: &http, py: &py, tg: &tg, base: &base, token: &token, st: &st };
                        let ans = crate::tpos::button(&pc, &cid, d).await;
                        let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
                            .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": ans})).send().await;
                        did = true;
                    }
                    if !did && crate::tgtag::trusted(&data, &main_chat, &cid) && d.starts_with("gw:") && crate::tgrid::enabled(&data) {
                        // 🧱 구간매매 단계별 설정 (src/tgrid.rs wiz_button) - Rust 가 모르는 설정이면 Python
                        let st = crate::settings::get(&data).unwrap_or(Value::Null);
                        let gc = crate::tgrid::Ctx { data: &data, http: &http, py: &py, tg: &tg, base: &base, token: &token, st: &st };
                        let mid = cb.get("message").and_then(|m| m.get("message_id")).cloned().unwrap_or(Value::Null);
                        if let Some(ans) = crate::tgrid::wiz_button(&gc, &cid, d, &mid).await {
                            let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
                                .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": ans})).send().await;
                            did = true;
                        }
                    }
                    if !did && crate::tgtag::trusted(&data, &main_chat, &cid) && d.starts_with("m120:") && crate::tgrid::enabled(&data) {
                        // 🧱 120이평 터치 알림의 [이대로 구간 주문] → 미리보기 (src/tgrid.rs ma120_button)
                        let st = crate::settings::get(&data).unwrap_or(Value::Null);
                        let gc = crate::tgrid::Ctx { data: &data, http: &http, py: &py, tg: &tg, base: &base, token: &token, st: &st };
                        if let Some(ans) = crate::tgrid::ma120_button(&gc, &cid, d).await {
                            let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
                                .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": ans})).send().await;
                            did = true;
                        }
                    }
                    if !did && d.starts_with("ktr7:") && !data.join("rust_ktr_cmd.off").exists() {
                        // 📅 최근 7거래일 KTR 버튼 (src/ktrbrief.rs cmd) - 등록된 대화에서만
                        let mid = cb.get("message").and_then(|m| m.get("message_id")).cloned();
                        let ans = if !crate::tgtag::trusted(&data, &main_chat, &cid) { Some("등록된 대화에서만 쓸 수 있습니다") } else {
                            let p: Vec<&str> = d.split(':').collect();
                            let args = format!("{} {}", p.get(1).copied().unwrap_or(""), p.get(2).copied().unwrap_or(""));
                            crate::ktrbrief::cmd(&data, &http, &tg, &base, &token, &cid, &args, mid).await.then_some("최근 KTR")
                        };
                        if let Some(ans) = ans {
                            let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
                                .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": ans})).send().await;
                            did = true;
                        }
                    }
                    if !did && crate::tgtag::trusted(&data, &main_chat, &cid) && (d.starts_with("grid:") || d.starts_with("ktr:")) && crate::tgrid::enabled(&data) {
                        // 🧱 구간매매 버튼 (src/tgrid.rs) - Rust 가 모르는 미리보기 번호 · OANDA 표는 Python
                        let st = crate::settings::get(&data).unwrap_or(Value::Null);
                        let gc = crate::tgrid::Ctx { data: &data, http: &http, py: &py, tg: &tg, base: &base, token: &token, st: &st };
                        let mid = cb.get("message").and_then(|m| m.get("message_id")).cloned().unwrap_or(Value::Null);
                        if let Some(ans) = crate::tgrid::button(&gc, &cid, d, &mid).await {
                            let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
                                .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": ans})).send().await;
                            did = true;
                        }
                    }
                    if !did && crate::tgtag::trusted(&data, &main_chat, &cid)
                        && ["ua:", "la:", "nsl:", "ac:", "al:t", "fc:", "jr:", "ow:tf:", "ow:on:", "ad:"].iter().any(|x| d.starts_with(x)) {
                        // ✅ 긴급 확인 · 손실회피 · 손절없음 · /계좌 · 예측 · 일지 · 원웨이 · 추가 리밋 취소 (src/tgmore.rs)
                        let tc = crate::tgtag::Ctx { data: &data, http: &http, py: &py, tg: &tg, base: &base, token: &token };
                        let msg = cb.get("message").cloned().unwrap_or(Value::Null);
                        if let Some(ans) = crate::tgmore::button(&tc, &cid, d, &msg).await {
                            let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
                                .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": ans})).send().await;
                            did = true;
                        }
                    }
                    if !did && crate::tgtag::trusted(&data, &main_chat, &cid) && d.starts_with("gd:") {
                        // 📌 /지침 ★ · 규칙 · 간격 · 개수 · 추가 · 수정 · 삭제 (src/tgguidew.rs)
                        let tc = crate::tgtag::Ctx { data: &data, http: &http, py: &py, tg: &tg, base: &base, token: &token };
                        let mid = cb.get("message").and_then(|m| m.get("message_id")).cloned().unwrap_or(Value::Null);
                        if let Some(ans) = crate::tgguidew::button(&tc, &cid, d, &mid).await {
                            let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
                                .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": ans})).send().await;
                            did = true;
                        }
                    }
                    if !did && crate::tgtag::trusted(&data, &main_chat, &cid) && d.starts_with("ph:") && crate::tgphr::on(&data) {
                        // 📝 /문구 추가 · 수정 · 지우기 · ★ (src/tgphr.rs) - 꺼진 채 (data/rust_phrase.on)
                        let tc = crate::tgtag::Ctx { data: &data, http: &http, py: &py, tg: &tg, base: &base, token: &token };
                        let mid = cb.get("message").and_then(|m| m.get("message_id")).cloned().unwrap_or(Value::Null);
                        if let Some(ans) = crate::tgphr::button(&tc, &cid, d, &mid).await {
                            let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
                                .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": ans})).send().await;
                            did = true;
                        }
                    }
                    if !did && d.starts_with("tg:") && crate::tgtag::enabled(&data) && crate::tgtag::trusted(&data, &main_chat, &cid) {
                        // 🏷 체결 알림의 진입 · 청산 근거 (src/tgtag.rs) - 메인방 · 알림 전용 방
                        let tc = crate::tgtag::Ctx { data: &data, http: &http, py: &py, tg: &tg, base: &base, token: &token };
                        let mid = cb.get("message").and_then(|m| m.get("message_id")).cloned().unwrap_or(Value::Null);
                        if let Some(ans) = crate::tgtag::button(&tc, &cid, d, &mid).await {
                            let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
                                .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": ans})).send().await;
                            did = true;
                        }
                    }
                    if !did && crate::tgtag::trusted(&data, &main_chat, &cid) && crate::tgp::ready() {
                        if let Some(Ok(aid)) = d.strip_prefix("unlock:").map(|x| x.parse::<i64>()) {
                            let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
                                .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": "문구를 보냈습니다"})).send().await;
                            if !crate::tgp::start_unlock(&pt, &cid, Some(aid)).await {
                                crate::tg::send(&tg, &base, &token, &cid, "⚠️ 잠금 상태를 확인하지 못했습니다. 잠시 뒤 다시 눌러 주세요.", None).await;
                            }
                            did = true;
                        }
                    }
                } else if let Some((cid, raw, date)) = crate::tgp::message_of(&u, &mc) {
                    let low = raw.to_lowercase();
                    let hw: Vec<&str> = low.split_whitespace().collect();
                    let help_page = if hw.len() >= 2 && hw[0].starts_with('/') && ["도움말", "help"].contains(&hw[1]) && !["/도움말", "/help"].contains(&hw[0].split('@').next().unwrap_or("")) {
                        crate::help::page_for_command(hw[0].split('@').next().unwrap_or("").trim_start_matches('/'))
                    } else { None };
                    if let Some(n) = help_page {
                        // '/증거금 도움말' - 그 기능 가이드 (명령마다 먼저)
                        let (t, kb) = crate::help::view(&n);
                        crate::tg::send(&tg, &base, &token, &cid, &t, Some(kb)).await;
                        did = true;
                    } else if low.starts_with("/unlock") {
                        did = crate::tgp::start_unlock(&pt, &cid, None).await;
                    } else if low.starts_with("/ktr") && {
                        let arg = match raw.find(crate::tgset::py_space) { Some(i) => raw[i..].trim_start_matches(crate::tgset::py_space).to_string(), None => String::new() };
                        ["최근", "7일", "일주일", "브리핑", "brief", "recent"].iter().any(|w| arg.contains(w))
                    } {
                        // 📅 /ktr 최근 · /ktr 브리핑 (src/ktrbrief.rs cmd)
                        let arg = match raw.find(crate::tgset::py_space) { Some(i) => raw[i..].trim_start_matches(crate::tgset::py_space).to_string(), None => String::new() };
                        did = crate::ktrbrief::cmd(&data, &http, &tg, &base, &token, &cid, &arg, None).await;
                    } else if (low.starts_with("/grid") || low.starts_with("/ktr")) && crate::tgrid::enabled(&data) {
                        // 🧱 구간매매 (src/tgrid.rs) - 단계별 설정 · OANDA · ATR · 최근 7일 KTR 은 Python
                        let st = crate::settings::get(&data).unwrap_or(Value::Null);
                        let gc = crate::tgrid::Ctx { data: &data, http: &http, py: &py, tg: &tg, base: &base, token: &token, st: &st };
                        let arg = match raw.find(crate::tgset::py_space) { Some(i) => raw[i..].trim_start_matches(crate::tgset::py_space).to_string(), None => String::new() };
                        if low.starts_with("/grids") {
                            crate::tgrid::cmd_grids(&gc, &cid).await;
                            did = true;
                        } else if low.starts_with("/grid") {
                            did = if crate::tgcmd::py_strip_pub(&arg).is_empty() { crate::tgrid::wiz_start(&gc, &cid).await } else { crate::tgrid::cmd_grid(&gc, &cid, &arg).await };
                        } else if !["최근", "7일", "일주일", "브리핑", "brief", "recent"].iter().any(|w| arg.contains(w)) {
                            did = crate::tgrid::ktr_table(&gc, &cid, &arg, None).await;
                        }
                    } else if (low.starts_with("/구간120") || low.starts_with("/ma120")) && crate::tgrid::enabled(&data) {
                        // 🧱 120이평 구간 (src/tgrid.rs cmd_ma120) - 기본값 바꾸기는 Python
                        let st = crate::settings::get(&data).unwrap_or(Value::Null);
                        let gc = crate::tgrid::Ctx { data: &data, http: &http, py: &py, tg: &tg, base: &base, token: &token, st: &st };
                        let arg = match raw.find(crate::tgset::py_space) { Some(i) => raw[i..].trim_start_matches(crate::tgset::py_space).to_string(), None => String::new() };
                        did = crate::tgrid::cmd_ma120(&gc, &cid, &arg).await;
                    } else if low.starts_with("/pos") && crate::tpos::enabled(&data) {
                        let st = crate::settings::get(&data).unwrap_or(Value::Null);
                        let pc = crate::tpos::Ctx { data: &data, http: &http, py: &py, tg: &tg, base: &base, token: &token, st: &st };
                        crate::tpos::show(&pc, &cid).await;
                        did = true;
                    } else if (low.starts_with("/잔고") || low.starts_with("/wallet")) && !data.join("rust_wallet_cmd.off").exists() {
                        // 💰 /잔고 보기 · 목록 (src/wallets.rs cmd) - 설정 바꾸기 · CODEF 새로 부르기는 Python
                        let arg = match raw.find(crate::tgset::py_space) { Some(i) => raw[i..].trim_start_matches(crate::tgset::py_space).to_string(), None => String::new() };
                        did = crate::wallets::cmd(&data, &http, &py, &tg, &base, &token, &cid, &arg).await;
                    } else if (low.starts_with("/노트") || low.starts_with("/notes")) && !data.join("rust_notes_cmd.off").exists() {
                        // 📘 /노트 · /노트 추가 · 긴 노트는 묶음마다 (src/tgcmd.rs notes_cmd)
                        let arg = match raw.find(crate::tgset::py_space) { Some(i) => raw[i..].trim_start_matches(crate::tgset::py_space).to_string(), None => String::new() };
                        let d2 = data.clone();
                        if let Ok(Some(ts)) = tokio::task::spawn_blocking(move || crate::tgcmd::notes_cmd(&d2, &arg)).await {
                            for t in ts {
                                crate::tg::send(&tg, &base, &token, &cid, &t, None).await;
                            }
                            did = true;
                        }
                    } else if (low.starts_with("/비중") || low.starts_with("/size")) && !data.join("rust_size_cmd.off").exists() {
                        // ⚖️ /비중 (src/en.rs cmd_size)
                        let arg = match raw.find(crate::tgset::py_space) { Some(i) => raw[i..].trim_start_matches(crate::tgset::py_space).to_string(), None => String::new() };
                        let d2 = data.clone();
                        if let Ok(Some(t)) = tokio::task::spawn_blocking(move || crate::en::cmd_size(&d2, &arg)).await {
                            crate::tg::send(&tg, &base, &token, &cid, &t, None).await;
                            did = true;
                        }
                    } else if low.starts_with("/calc") {
                        // 🧮 /calc (src/tpos.rs calc) - 예상 손익 · 새 진입 계산 · 금액 → 가격
                        let st = crate::settings::get(&data).unwrap_or(Value::Null);
                        let pc = crate::tpos::Ctx { data: &data, http: &http, py: &py, tg: &tg, base: &base, token: &token, st: &st };
                        let arg = match raw.find(crate::tgset::py_space) { Some(i) => raw[i..].trim_start_matches(crate::tgset::py_space).to_string(), None => String::new() };
                        did = crate::tpos::calc(&pc, &cid, &arg).await;
                    } else if (low.starts_with("/서버") || low.starts_with("/server")) && !data.join("rust_server_cmd.off").exists() {
                        // 🖥 /서버 (src/srvinfo.rs) - 못 읽으면 Python (services/telegram_server.py)
                        if let Some(t) = crate::srvinfo::text(&data, &http).await {
                            crate::tg::send(&tg, &base, &token, &cid, &t, None).await;
                            did = true;
                        }
                    } else if low.starts_with("/cancel") || low.starts_with("/취소") {
                        did = crate::tgp::cancel(&pt, &cid).await;
                    } else {
                        did = crate::tgp::on_text(&pt, &cid, &raw, date).await;
                    }
                }
                if did {
                    body["handled"] = json!(true);
                    body["sent"] = json!([]);
                    HANDLED.fetch_add(1, Ordering::SeqCst);
                }
            }
            if body.get("handled").is_none() && !main_chat.is_empty() {
                let mut hit = crate::tgcmd::decide(&data, &u, &mc, alert_ok);
                if hit.is_none() {
                    // 설정 바꾸기 명령 (src/tgset.rs) - 저장은 Python 에게 부탁
                    if let Some((cid, text, arg)) = crate::tgcmd::command(&u, &mc) {
                        let ctx = crate::tgset::Ctx { data: &data, http: &http, py: &py, tg: &tg, base: &base, token: &token, chat: &cid };
                        if let Some((t, kb)) = crate::tgset::handle(&ctx, &text, &arg, alert_ok).await {
                            hit = Some((cid, t, kb));
                        }
                    }
                }
                if hit.is_none() {
                    if let Some((cid, "retrace")) = crate::tgcmd::wants_live(&u, &mc) {
                        if let Some(t) = crate::retrace::view(data.clone(), http.clone()).await {
                            hit = Some((cid, t, None));
                        }
                    }
                }
                if hit.is_none() {
                    // 📦 /봉 · /bars - 과거 봉 zip (src/bars.rs) - 뒤에서 모아 파일로
                    if let Some((cid, text, arg)) = crate::tgcmd::command(&u, &mc) {
                        if (text.starts_with("/봉") || text.starts_with("/bars")) && !crate::bars::off(&data) {
                            if let Some(t) = crate::bars::cmd(&data, &http, &tg, &base, &token, &cid, &arg).await {
                                hit = Some((cid, t, None));
                            }
                        }
                    }
                }
                if hit.is_none() && body.get("handled").is_none() && crate::nopy() {
                    // 🧵 시세를 물어 계산하는 명령 (보기 · 사진) 은 뒤에서 - 오래 걸려도(/수렴 1분 · /매물대 · /일지 그림) 그동안 다른 명령 · 버튼이 멈추지 않게
                    if let Some((cid, text, arg)) = crate::tgcmd::command(&u, &mc) {
                        if !(text.starts_with("/start") || text.starts_with("/id")) {
                            body["handled"] = json!(true);
                            body["sent"] = json!([]);
                            HANDLED.fetch_add(1, Ordering::SeqCst);
                            let (d2, h2, tg2, b2, t2, u2, mc2) = (data.clone(), http.clone(), tg.clone(), base.clone(), token.clone(), u.clone(), mc.clone());
                            tokio::spawn(async move { bg_view(d2, h2, tg2, b2, t2, u2, mc2, cid, text, arg).await });
                        }
                    }
                }
                if hit.is_none() && body.get("handled").is_none() {
                    // 시세를 물어 계산하는 보기 명령 (src/tgx.rs) - 여러 메시지
                    if let Some((cid, text, arg)) = crate::tgcmd::command(&u, &mc) {
                        if let Some(msgs) = crate::tgx::handle(&data, &http, &text, &arg, None).await {
                            let mut sent = vec![];
                            for (t, kb) in msgs {
                                // 복사 버튼이 안 되는 앱이면 버튼 없이 다시 (withdraw_notice.cmd 와 같게)
                                let copy = kb.as_ref().map(|k| k.to_string().contains("\"copy_text\"")).unwrap_or(false);
                                let mut m = send(&tg, &base, &token, &cid, &t, kb).await;
                                if m.is_none() && copy {
                                    m = send(&tg, &base, &token, &cid, &t, None).await;
                                }
                                if let Some(m) = m {
                                    sent.push(json!([cid, m]));
                                }
                            }
                            body["handled"] = json!(true);
                            body["sent"] = json!(sent);
                            HANDLED.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                }
                if hit.is_none() && body.get("handled").is_none() {
                    // 사진이 들어가는 명령 (src/tgx.rs handle_media) - 글은 HTML, 사진은 설명 글자 그대로 (Python 과 같게)
                    if let Some((cid, text, arg)) = crate::tgcmd::command(&u, &mc) {
                        if let Some(msgs) = crate::tgx::handle_media(&data, &http, &text, &arg, None).await {
                            let mut sent = vec![];
                            for (t, png, kind) in msgs {
                                match png {
                                    None => {
                                        if let Some(m) = send(&tg, &base, &token, &cid, &t, None).await {
                                            sent.push(json!([cid, m]));
                                        }
                                    }
                                    Some(p) => {
                                        let name = if kind == "chart" { "chart.png" } else { "journal.png" };
                                        if let Ok(part) = reqwest::multipart::Part::bytes(p).file_name(name).mime_str("image/png") {
                                            let mut form = reqwest::multipart::Form::new().text("chat_id", cid.clone()).text("caption", t);
                                            if kind == "chart" {
                                                form = form.text("disable_notification", "true").text("reply_markup", "{\"inline_keyboard\": []}");
                                            }
                                            let form = form.part("photo", part);
                                            let _ = tg.post(format!("{base}/bot{token}/sendPhoto")).multipart(form).timeout(Duration::from_secs(60)).send().await;
                                        }
                                    }
                                }
                            }
                            body["handled"] = json!(true);
                            body["sent"] = json!(sent);
                            HANDLED.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                }
                if let Some((cid, text, kb)) = hit {
                    let sent = send(&tg, &base, &token, &cid, &text, kb).await;
                    body["handled"] = json!(true);
                    body["sent"] = json!(sent.map(|m| vec![json!([cid, m])]).unwrap_or_default());
                    HANDLED.fetch_add(1, Ordering::SeqCst);
                }
            }
            // 🆔 /start · /id - 어느 대화방이든 chat id 알려 주기 (telegram_live 맨 끝 분기와 같게)
            if body.get("handled").is_none() && !data.join("rust_tg_id.off").exists() {
                if let Some((cid, t)) = start_id(&u) {
                    let sent = send(&tg, &base, &token, &cid, &t, None).await;
                    if sent.is_some() {
                        println!("[telegram-live] /start 받음 - chat id {cid}");
                    }
                    body["handled"] = json!(true);
                    body["sent"] = json!(sent.map(|m| vec![json!([cid, m])]).unwrap_or_default());
                    HANDLED.fetch_add(1, Ordering::SeqCst);
                }
            }
            let mut ok = if crate::nopy() { false } else { match http.post(format!("{py}/internal/tg-update")).json(&body).timeout(Duration::from_secs(if self_mode { 20 } else { 180 })).send().await {
                Ok(r) => r.status().is_success(),
                Err(_) => false,
            } };
            if !ok && self_mode && body.get("handled").is_none() && crate::nopy() && oneshot_wanted(&u, &mc) && !data.join("rust_oneshot.off").exists() {
                // 🐍 Rust 가 아직 못 하는 명령 · 버튼 - Python 을 한 번만 띄워 예전 코드로 처리 (services/tg_oneshot.py) · 뒤에서
                let (d2, u2, tg2, b2, t2) = (data.clone(), u.clone(), tg.clone(), base.clone(), token.clone());
                tokio::spawn(async move { oneshot_run(&d2, &u2, &tg2, &b2, &t2).await });
                ok = true;
            }
            if !ok && self_mode {
                // Python 이 없음 - 멈추지 않고 넘어감. Rust 가 못 한 명령이면 그렇다고 알려 줌
                if body.get("handled").is_none() {
                    if let Some(msg) = u.get("message") {
                        let t = msg.get("text").and_then(|x| x.as_str()).unwrap_or("");
                        let cid = msg.get("chat").and_then(|c| c.get("id")).map(|x| match x { Value::String(s) => s.clone(), v => v.to_string() }).unwrap_or_default();
                        if t.starts_with('/') && cid == mc && PY_CMDS.iter().any(|c| t.to_lowercase().starts_with(c)) {
                            let cmd = t.split_whitespace().next().unwrap_or("").split('@').next().unwrap_or("").to_string();
                            if crate::nopy() && crate::front::MISSING.lock().map(|mut m| m.insert(format!("TG {cmd}"))).unwrap_or(false) {
                                println!("[rs tg] 🐍 Python 없이는 아직 안 되는 명령: {cmd}");
                            }
                            let _ = send(&tg, &base, &token, &cid, "⚠️ 지금은 이 명령을 처리할 수 없어요 (서버 일부가 꺼져 있어요). 잠시 뒤 다시 해 주세요.", None).await;
                        }
                    }
                    // 버튼 - 아무도 답하지 않으면 텔레그램이 계속 '불러오는 중' → 그렇다고 답하고 기록 (🐍)
                    if let Some(cb) = u.get("callback_query") {
                        let d = cb.get("data").and_then(|x| x.as_str()).unwrap_or("");
                        let pre = d.split(':').next().unwrap_or("").to_string();
                        if crate::nopy() && crate::front::MISSING.lock().map(|mut m| m.insert(format!("BTN {pre}: {d}"))).unwrap_or(false) {
                            println!("[rs tg] 🐍 Python 없이는 아직 안 되는 버튼: {d}");
                        }
                        let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
                            .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": "⚠️ 이 버튼은 지금 처리할 수 없어요 (아직 Rust 로 옮기지 않았어요)"})).send().await;
                    }
                }
                ok = true;
            }
            if !ok {
                eprintln!("[rs tg] Python 에게 넘기기 실패 (update {id}) - 잠시 뒤 다시");
                tokio::time::sleep(Duration::from_secs(3)).await;
                break;                      // offset 을 안 올려서 다음에 같은 것부터 다시
            }
            offset = id + 1;
            save_offset(&data, &token, offset);
            LAST_OK.store(now(), Ordering::SeqCst);
        }
    }
}

/// /start · /id 이면 (방, 글) - '/id 도움말' 은 Python (도움말) · 고정 안내 줄 제외
fn start_id(u: &Value) -> Option<(String, String)> {
    let msg = u.get("message")?;
    if msg.get("pinned_message").is_some() {
        return None;
    }
    let cid = match msg.get("chat")?.get("id")? {
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    let raw = crate::tgcmd::py_strip_pub(msg.get("text")?.as_str()?);
    let low = raw.to_lowercase();
    if !(low.starts_with("/start") || low.starts_with("/id")) {
        return None;
    }
    let w: Vec<&str> = raw.split(crate::tgset::py_space).filter(|x| !x.is_empty()).collect();
    if w.len() >= 2 {
        return None;                                       // 도움말 등 - Python
    }
    Some((cid.clone(), format!("이 대화의 chat id: {cid}\n관리 화면 텔레그램 탭의 chat id 칸에 넣으세요.")))
}

/// telegram_live.command_error_text - 명령 처리 실패 답장 (빈 글 = 연결 · 시간 초과)
pub(crate) fn command_error_text(detail: &str) -> String {
    let h = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;");
    if detail.is_empty() || detail.starts_with("503:") || detail.contains("워커") || detail.contains("MT5 연결") {
        let d: String = detail.chars().take(150).collect();
        return format!("⚠️ <b>MT5가 꺼져 있거나 다시 켜지는 중이에요</b>\n<i>{}</i>\n1~2분 뒤 다시 보내 주세요. (서버 업데이트 · MT5 재시작 직후면 보통 금방 돌아와요)", h(&d));
    }
    let d: String = detail.chars().take(200).collect();
    format!("⚠️ 명령을 처리하지 못했어요: <i>{}</i>", h(&d))
}


/// Python 한 번 실행으로 넘길 것 - 아는 명령(PY_CMDS) · 버튼
fn oneshot_wanted(u: &Value, _main_chat: &str) -> bool {
    if u.get("callback_query").is_some() {
        return true;
    }
    let t = u.get("message").and_then(|m| m.get("text")).and_then(|x| x.as_str()).unwrap_or("");
    if py_pending(u).is_some() {
        return true;                                  // Python 이 물어 둔 것의 답 (문구 · 숫자 입력)
    }
    t.starts_with('/') && PY_CMDS.iter().any(|c| t.to_lowercase().starts_with(c)) && !t.to_lowercase().starts_with("/cancel")
}

/// 이 대화에 Python 이 넣은 '입력 기다리는 중' (Rust 것이 아닌) → (방, 내용)
fn py_pending(u: &Value) -> Option<(String, Value)> {
    let m = u.get("message")?;
    m.get("text")?;
    let cid = m.get("chat").and_then(|c| c.get("id")).map(|x| match x { Value::String(s) => s.clone(), v => v.to_string() })?;
    let p = crate::tgp::get(&cid)?;
    if crate::pyfmt::truthy(p.get("rs")) {
        return None;
    }
    Some((cid, p))
}

fn what_of(u: &Value) -> String {
    if let Some(d) = u.get("callback_query").and_then(|c| c.get("data")).and_then(|x| x.as_str()) {
        return format!("버튼 {d}");
    }
    let t = u.get("message").and_then(|m| m.get("text")).and_then(|x| x.as_str()).unwrap_or("");
    t.split_whitespace().take(3).collect::<Vec<_>>().join(" ").chars().take(60).collect()
}

/// 🧵 보기 · 사진 명령을 뒤에서 (Python 없이 켰을 때) - 못 하면 예전처럼 Python 한 번 실행 · 그것도 안 되면 '처리할 수 없어요'
#[allow(clippy::too_many_arguments)]
async fn bg_view(data: std::path::PathBuf, http: reqwest::Client, tg: reqwest::Client, base: String, token: String, u: Value, mc: String, cid: String, text: String, arg: String) {
    static GATE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);   // 한꺼번에 3개까지
    let _permit = GATE.acquire().await;
    // /수렴 은 1분쯤 걸려서 '보고 있어요' 를 먼저 (Python 과 같게)
    let early = text.starts_with("/수렴") || text.starts_with("/squeeze");
    if early {
        send(&tg, &base, &token, &cid, "🔬 4시간 · 8시간봉 볼린저 수렴을 찾아보고 있어요 (1분 안팎)…", None).await;
    }
    if let Some(msgs) = crate::tgx::handle(&data, &http, &text, &arg, None).await {
        for (t, kb) in msgs {
            if early && t.starts_with("🔬 지난 ") {
                continue;
            }
            // 복사 버튼이 안 되는 앱이면 버튼 없이 다시 (withdraw_notice.cmd 와 같게)
            let copy = kb.as_ref().map(|k| k.to_string().contains("\"copy_text\"")).unwrap_or(false);
            let m = send(&tg, &base, &token, &cid, &t, kb).await;
            if m.is_none() && copy {
                send(&tg, &base, &token, &cid, &t, None).await;
            }
        }
        return;
    }
    if let Some(msgs) = crate::tgx::handle_media(&data, &http, &text, &arg, None).await {
        for (t, png, kind) in msgs {
            match png {
                None => {
                    send(&tg, &base, &token, &cid, &t, None).await;
                }
                Some(p) => {
                    let name = if kind == "chart" { "chart.png" } else { "journal.png" };
                    if let Ok(part) = reqwest::multipart::Part::bytes(p).file_name(name).mime_str("image/png") {
                        let mut form = reqwest::multipart::Form::new().text("chat_id", cid.clone()).text("caption", t);
                        if kind == "chart" {
                            form = form.text("disable_notification", "true").text("reply_markup", "{\"inline_keyboard\": []}");
                        }
                        let form = form.part("photo", part);
                        let _ = tg.post(format!("{base}/bot{token}/sendPhoto")).multipart(form).timeout(Duration::from_secs(60)).send().await;
                    }
                }
            }
        }
        return;
    }
    if early {
        send(&tg, &base, &token, &cid, "⚠️ 수렴 검증을 못 했어요 - MT5 봉을 받지 못했어요 (MT5 가 켜져 있어야 해요)", None).await;
        return;
    }
    // 명령(/…)도 아니고 기다리던 입력도 아닌 그냥 글 - 할 일이 없음 (MT5 가 꺼져 있다고 엉뚱하게 답하지 않게)
    if !text.starts_with('/') && !oneshot_wanted(&u, &mc) {
        return;
    }
    // 시세가 필요한 명령인데 MT5 워커가 꺼져 있으면 - Python 을 띄워도 같은 오류라 Rust 가 바로 알려 줌
    if !worker_up(&data).await {
        send(&tg, &base, &token, &cid, "⚠️ MT5 워커가 답하지 않아요 - 시세를 받을 수 없어요.\nMT5 · 워커가 켜져 있는지 확인하고 잠시 뒤 다시 해 주세요. (/서버 · 관리 화면 계좌 탭)", None).await;
        return;
    }
    if oneshot_wanted(&u, &mc) && !data.join("rust_oneshot.off").exists() {
        drop(_permit);
        oneshot_run(&data, &u, &tg, &base, &token).await;
        return;
    }
    let t = text.to_lowercase();
    if PY_CMDS.iter().any(|c| t.starts_with(c)) {
        let cmd = text.split_whitespace().next().unwrap_or("").split('@').next().unwrap_or("").to_string();
        if crate::front::MISSING.lock().map(|mut m| m.insert(format!("TG {cmd}"))).unwrap_or(false) {
            println!("[rs tg] 🐍 Python 없이는 아직 안 되는 명령: {cmd}");
        }
        send(&tg, &base, &token, &cid, "⚠️ 지금은 이 명령을 처리할 수 없어요 (서버 일부가 꺼져 있어요). 잠시 뒤 다시 해 주세요.", None).await;
    }
}

/// 잠금을 켠 계좌의 워커가 받고 있나 (포트 9000 + 계좌 id 에 붙어 봄 · 1초)
async fn worker_up(data: &std::path::Path) -> bool {
    let Some(Some(aid)) = crate::tgx::lock_aid(data) else { return false };
    let addr = format!("127.0.0.1:{}", crate::WORKER_PORT_BASE + aid);
    matches!(tokio::time::timeout(Duration::from_secs(1), tokio::net::TcpStream::connect(addr)).await, Ok(Ok(_)))
}

/// python -m services.tg_oneshot (update 를 stdin 으로) - 실패하면 '처리할 수 없어요'
async fn oneshot_run(data: &std::path::Path, u: &Value, tg: &reqwest::Client, base: &str, token: &str) {
    static GATE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);   // 한꺼번에 2개까지 (나머지는 차례로)
    let _permit = GATE.acquire().await;
    let what = what_of(u);
    let Some(py) = crate::acct::python() else {
        oneshot_fail(u, tg, base, token, &what, "Python 위치를 모름").await;
        return;
    };
    let mut input = json!({"update": u});
    if let Some((cid, p)) = py_pending(u) {
        input["pending"] = json!({cid: p});
    }
    let body = serde_json::to_vec(&input).unwrap_or_default();
    let t0 = std::time::Instant::now();
    let _ = data;
    let r = tokio::task::spawn_blocking(move || -> Result<(bool, String), String> {
        use std::io::Write;
        let mut cmd = std::process::Command::new(&py);
        cmd.args(["-m", "services.tg_oneshot"]).env("PYTHONIOENCODING", "utf-8").env("PYTHONUTF8", "1")
            .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);       // CREATE_NO_WINDOW
        }
        let mut ch = cmd.spawn().map_err(|e| e.to_string())?;
        if let Some(mut si) = ch.stdin.take() {
            let _ = si.write_all(&body);
        }
        let start = std::time::Instant::now();
        loop {
            match ch.try_wait() {
                Ok(Some(st)) => {
                    let mut err = String::new();
                    if let Some(mut e) = ch.stderr.take() {
                        use std::io::Read;
                        let _ = e.read_to_string(&mut err);
                    }
                    return Ok((st.success(), err));
                }
                Ok(None) if start.elapsed().as_secs() > 150 => {
                    let _ = ch.kill();
                    let _ = ch.wait();
                    return Err("150초 안에 끝나지 않음".into());
                }
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(200)),
                Err(e) => return Err(e.to_string()),
            }
        }
    }).await;
    let secs = t0.elapsed().as_secs_f64();
    match r {
        Ok(Ok((true, _))) => println!("[rs tg] 🐍 Python 한 번 실행으로 처리: {what} ({secs:.1}초)"),
        Ok(Ok((false, err))) => {
            let last: String = err.lines().filter(|l| !l.trim().is_empty() && !l.to_lowercase().contains("token")).last().unwrap_or("").chars().take(200).collect();
            oneshot_fail(u, tg, base, token, &what, &format!("오류로 끝남 {last}")).await;
        }
        Ok(Err(e)) => oneshot_fail(u, tg, base, token, &what, &e).await,
        Err(_) => oneshot_fail(u, tg, base, token, &what, "실행 실패").await,
    }
}

async fn oneshot_fail(u: &Value, tg: &reqwest::Client, base: &str, token: &str, what: &str, why: &str) {
    println!("[rs tg] 🐍 Python 한 번 실행 실패: {what} - {why}");
    if let Some(cb) = u.get("callback_query") {
        let _ = tg.post(format!("{base}/bot{token}/answerCallbackQuery"))
            .json(&json!({"callback_query_id": cb.get("id").cloned().unwrap_or(Value::Null), "text": "⚠️ 이 버튼은 지금 처리할 수 없어요. 잠시 뒤 다시 눌러 주세요"})).send().await;
    } else if let Some(msg) = u.get("message") {
        let cid = msg.get("chat").and_then(|c| c.get("id")).map(|x| match x { Value::String(s) => s.clone(), v => v.to_string() }).unwrap_or_default();
        let _ = send(tg, base, token, &cid, "⚠️ 지금은 이 명령을 처리할 수 없어요. 잠시 뒤 다시 해 주세요.", None).await;
    }
}
