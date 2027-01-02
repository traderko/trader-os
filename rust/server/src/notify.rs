//! 🔔 알림 보내기 - services/alert_level.py · telegram_service.py · rooms.py 의 보내는 규칙을 옮김 (Rust 일들이 Python 을 거치지 않고 바로)
//!   중요도(🔴 긴급 · 🟠 중요 · ⚪ 보통 · 🔕 조용 · 🚫 끔) 꾸미기 · 알림방(/알림방) · 긴급 다시 알림 기록(data/urgent/<id>.json - 다시 보내기는 Python 그대로)
//!   글자 그대로(FCMService.send 처럼 제목 + 본문) · HTML(alert_level.send_html) · 되돌림 모양(retrace._tg) 셋
//!   앱 푸시(Firebase)가 설정돼 있으면 푸시만 Python 에게 (/internal/fcm) · 실시간 현황 '맨 아래 유지'를 위해 보낸 번호는 Python 에게 (/internal/note-message)
//!   조금이라도 애매하면 false → 부른 쪽이 예전처럼 Python 에게 부탁

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// Python 의 /중요도 목록과 Rust 목록이 같은지 (봇 넘겨받을 때 지문으로 확인 - src/tg.rs)
pub static ALERT_FP_OK: AtomicBool = AtomicBool::new(false);
pub static SENT: AtomicU64 = AtomicU64::new(0);

const URGENT_HEAD: &str = "🔴🔴🔴 긴급 🔴🔴🔴";
const LINE: &str = "━━━━━━━━━━━━━━";
const LEVELS: [&str; 5] = ["urgent", "high", "normal", "quiet", "off"];
const NO_REPEAT: [&str; 1] = ["nosl_guard"];

pub struct Ctx<'a> {
    pub data: &'a Path,
    pub http: &'a reqwest::Client,
    pub py: &'a str,
}

fn alias(k: &str) -> &str {
    match k {
        "tv_zone" => "zone",
        "tv_zone_tp" => "zone_tp",
        "trade_lock_consec_clear" | "trade_lock_whipsaw_end" => "trade_lock_unlocked",
        "addon" => "grid",
        "guideline" => "guide",
        o => o,
    }
}

/// alert_level.level_of
pub fn level_of(st: &Value, kind: Option<&str>) -> Option<String> {
    let Some(k) = kind.filter(|k| !k.is_empty()) else { return Some("normal".into()) };
    let k = alias(k);
    if let Some(t) = k.strip_prefix("__test_") {
        if LEVELS.contains(&t) {
            return Some(t.into());
        }
    }
    if crate::alerts::is_category(k) {
        let (_, _, lv) = crate::alerts::parts_pub(st)?;
        return Some(lv(k));
    }
    if k.starts_with("guide:") {
        let (_, _, lv) = crate::alerts::parts_pub(st)?;
        return Some(lv("guide"));
    }
    Some("normal".into())
}

fn s_of(v: Option<&Value>) -> Option<String> {
    // str(x or "").strip()
    match v {
        None | Some(Value::Null) => Some(String::new()),
        Some(x) if !crate::pyfmt::truthy(Some(x)) => Some(String::new()),
        Some(Value::String(s)) => Some(s.trim().to_string()),
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => Some(n.to_string()),
        _ => None,
    }
}

fn extras(st: &Value) -> Option<Vec<(String, String)>> {
    let mut out = vec![];
    let xs = match st.get("rooms_extra") {
        Some(Value::Array(a)) => a.clone(),
        None | Some(Value::Null) => vec![],
        Some(v) if !crate::pyfmt::truthy(Some(v)) => vec![],
        _ => return None,
    };
    for x in xs {
        let Value::Object(m) = &x else { continue };
        let key = match m.get("key") { Some(Value::String(s)) => s.clone(), None | Some(Value::Null) => String::new(), _ => return None };
        let name = match m.get("name") { Some(Value::String(s)) => s.trim().to_string(), None | Some(Value::Null) => String::new(), _ => return None };
        if key.starts_with('x') && !name.is_empty() {
            out.push((key, s_of(m.get("chat"))?));
        }
    }
    out.truncate(5);
    Some(out)
}

/// rooms.chat(name)
fn chat(st: &Value, name: &str) -> Option<String> {
    if name.starts_with('x') {
        return Some(extras(st)?.into_iter().find(|(k, _)| k == name).map(|x| x.1).unwrap_or_default());
    }
    if name == "reason" {
        let rr = st.get("reason_room").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({}));
        if !rr.is_object() {
            return None;
        }
        return s_of(rr.get("chat_id"));
    }
    let rooms = st.get("rooms").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({}));
    if !rooms.is_object() {
        return None;
    }
    s_of(rooms.get(name))
}

/// rooms.route_key - Some(None) = 메인
fn route_key(st: &Value, kind: &str) -> Option<Option<String>> {
    let mut ks = vec![kind.to_string()];
    let n = alias(kind);
    if n != kind {
        ks.push(n.to_string());
    }
    if kind == "regime_brief" {
        ks.push("regime".into());
    }
    if kind.starts_with("guide:") && !ks.iter().any(|k| k == "guide") {
        ks.push("guide".into());
    }
    let r = match st.get("room_route") {
        Some(Value::Object(m)) => m.clone(),
        _ => serde_json::Map::new(),
    };
    for k in &ks {
        if let Some(v) = r.get(k) {
            let v = match v { Value::String(s) => s.clone(), Value::Number(n) => n.to_string(), _ => return None };
            return Some(if v == "main" { None } else { Some(v) });
        }
    }
    for k in &ks {
        if let Some(room) = crate::alerts::kind_room_pub(k) {
            return Some(Some(room.into()));
        }
    }
    Some(None)
}

/// rooms.chat_for_kind - 정해진 방 chat (없으면 None = 메인)
fn chat_for_kind(st: &Value, kind: Option<&str>) -> Option<Option<String>> {
    let Some(k) = kind.filter(|k| !k.is_empty()) else { return Some(None) };
    match route_key(st, k)? {
        Some(n) => {
            let c = chat(st, &n)?;
            Some(if c.is_empty() { None } else { Some(c) })
        }
        None => Some(None),
    }
}

/// (봇 토큰, 메인 대화방) - telegram_cfg (비면 .env)
fn tg_cfg(data: &Path, st: &Value) -> Option<(String, String)> {
    let t = st.get("telegram")?;
    let root = data.parent().unwrap_or(data);
    // (t.get("bot_token") or os.getenv(...)).strip() - 값이 있으면 그 값(공백만이어도), 없으면 .env
    let pick = |k: &str, env: &str| -> Option<String> {
        match t.get(k) {
            Some(v) if crate::pyfmt::truthy(Some(v)) => match v { Value::String(s) => Some(s.trim().to_string()), Value::Number(n) if n.is_i64() => Some(n.to_string()), _ => None },
            _ => Some(crate::wallets::env_or_dotenv(root, env)),
        }
    };
    let tok = pick("bot_token", "TELEGRAM_BOT_TOKEN")?;
    let cid = pick("chat_id", "TELEGRAM_CHAT_ID")?;
    Some((tok, cid))
}

/// alert_level.chats - 메인 + 긴급방
fn urgent_chats(st: &Value, main: &str) -> Option<Vec<String>> {
    let (uc, _, _) = crate::alerts::parts_pub(st)?;
    let mut out = vec![];
    if !main.is_empty() {
        out.push(main.to_string());
    }
    if !uc.is_empty() && uc != main {
        out.push(uc);
    }
    Some(out)
}

fn now_f() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// 긴급 다시 알림 기록 (alert_level.register) - id
fn register(data: &Path, st: &Value, text: &str, parse_mode: Option<&str>, buttons: &Value) -> Option<String> {
    let (_, (rmin, _), _) = crate::alerts::parts_pub(st)?;
    let n = now_f();
    let mut b = [0u8; 6];
    let seed = (n * 1e9) as u128 ^ (std::process::id() as u128) << 64 ^ SENT.fetch_add(1, Ordering::SeqCst) as u128 * 0x9E3779B97F4A7C15;
    for (i, x) in b.iter_mut().enumerate() {
        *x = (seed >> (i * 8 + 3)) as u8 ^ (seed >> (i * 5 + 40)) as u8;
    }
    let id: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let rec = json!({"id": id, "text": text, "parse_mode": parse_mode, "buttons": if buttons.is_array() { buttons.clone() } else { json!([]) },
                     "at": n, "next": n + (rmin * 60) as f64, "count": 0});
    let dir = data.join("urgent");
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join(format!("{id}.json"));
    let tmp: PathBuf = dir.join(format!("{id}.json.tmp"));
    if std::fs::write(&tmp, serde_json::to_vec(&rec).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, &p);
    }
    Some(id)
}

fn ack_button(id: &str) -> Value {
    json!({"text": "✅ 확인 (다시 알림 멈춤)", "callback_data": format!("ua:{id}")})
}

/// 텔레그램 API 주소 (시험 때 TRADEROS_TG_API)
pub fn tg_base() -> String {
    base()
}

fn base() -> String {
    std::env::var("TRADEROS_TG_API").unwrap_or_else(|_| "https://api.telegram.org".into())
}

fn mask(e: &str, token: &str) -> String {
    if token.is_empty() { e.to_string() } else { e.replace(token, "***") }
}

/// sendMessage → (ok, message_id)
async fn send_msg(c: &Ctx<'_>, token: &str, body: &Value) -> (bool, Option<i64>) {
    let r = c.http.post(format!("{}/bot{token}/sendMessage", base())).json(body).timeout(Duration::from_secs(15)).send().await;
    match r {
        Ok(r) => match r.json::<Value>().await {
            Ok(v) if v.get("ok") == Some(&Value::Bool(true)) => (true, v["result"]["message_id"].as_i64()),
            Ok(v) => {
                eprintln!("[rs notify] 보내기 실패: {}", mask(v.get("description").and_then(|d| d.as_str()).unwrap_or(""), token));
                (false, None)
            }
            Err(_) => (false, None),
        },
        Err(e) => {
            eprintln!("[rs notify] 보내기 오류: {}", mask(&e.to_string(), token));
            (false, None)
        }
    }
}

async fn note(c: &Ctx<'_>, chat: &str, id: Option<i64>) {
    if let Some(id) = id {
        crate::tg::note_message(&chat.to_string(), id);
        if !crate::nopy() { let _ = c.http.post(format!("{}/internal/note-message", c.py)).json(&json!({"chat_id": chat, "message_id": id})).timeout(Duration::from_secs(5)).send().await; }
    }
}

fn settings(c: &Ctx<'_>) -> Option<Value> {
    crate::settings::get(c.data).ok()
}

/// 앱 푸시(Firebase)가 설정돼 있나 (services/fcm_service._firebase_key_path)
fn firebase_on(data: &Path) -> bool {
    let root = data.parent().unwrap_or(data);
    let env = crate::wallets::env_or_dotenv(root, "FIREBASE_CREDENTIALS");
    if !env.is_empty() {
        let p = Path::new(&env);
        return if p.is_absolute() { p.is_file() } else { root.join(p).is_file() };
    }
    std::fs::read_dir(root.join("secrets")).map(|d| d.filter_map(|e| e.ok()).any(|e| {
        let n = e.file_name().to_string_lossy().to_string();
        n.contains("firebase") && n.ends_with(".json") && e.path().is_file()
    })).unwrap_or(false)
}

fn usable() -> bool {
    ALERT_FP_OK.load(Ordering::SeqCst)
}

/// FCMService.send(title, body, payload, buttons) - 글자 그대로 (사진 없음). false = Python 에게
pub async fn push(c: &Ctx<'_>, title: &str, body: &str, payload: &Value, buttons: Option<&Value>) -> bool {
    push_photo(c, title, body, payload, buttons, None).await
}

/// 📝 근거방 · 체결 차트 (src/rc.rs) 에서 씀
pub(crate) fn room_chat(st: &Value, name: &str) -> Option<String> {
    chat(st, name)
}
pub(crate) fn chat_for_kind_pub(st: &Value, kind: Option<&str>) -> Option<Option<String>> {
    chat_for_kind(st, kind)
}
pub(crate) async fn send_photo_pub(c: &Ctx<'_>, token: &str, cid: &str, caption: &str, png: &[u8], buttons: &Value, quiet: bool) -> (bool, Option<i64>) {
    send_photo(c, token, cid, caption, png, buttons, quiet).await
}

/// sendPhoto (설명 1000자까지 - 넘거나 실패하면 false → 글로)
async fn send_photo(c: &Ctx<'_>, token: &str, cid: &str, caption: &str, png: &[u8], buttons: &Value, quiet: bool) -> (bool, Option<i64>) {
    if caption.chars().count() > 1000 {
        return (false, None);
    }
    let mut form = reqwest::multipart::Form::new().text("chat_id", cid.to_string()).text("caption", caption.to_string());
    if quiet {
        form = form.text("disable_notification", "true");
    }
    if crate::pyfmt::truthy(Some(buttons)) {
        form = form.text("reply_markup", json!({"inline_keyboard": buttons}).to_string());
    }
    let part = match reqwest::multipart::Part::bytes(png.to_vec()).file_name("chart.png").mime_str("image/png") { Ok(p) => p, Err(_) => return (false, None) };
    form = form.part("photo", part);
    match c.http.post(format!("{}/bot{token}/sendPhoto", base())).multipart(form).timeout(Duration::from_secs(30)).send().await {
        Ok(r) if r.status().is_success() => {
            let v: Value = r.json().await.unwrap_or(Value::Null);
            (true, v["result"]["message_id"].as_i64())
        }
        _ => (false, None),
    }
}

/// FCMService.send(title, body, payload, buttons, photo) - 사진은 텔레그램에만
pub async fn push_photo(c: &Ctx<'_>, title: &str, body: &str, payload: &Value, buttons: Option<&Value>, photo: Option<&[u8]>) -> bool {
    push_inner(c, title, body, payload, buttons, photo, true).await
}

/// TelegramService.send(title, body, kind=..) - 텔레그램만 (앱 푸시 없음)
/// TelegramService().send(title, body) - 종류 없이 (텔레그램만)
pub async fn tg_plain(c: &Ctx<'_>, title: &str, body: &str) -> bool {
    push_inner(c, title, body, &json!({}), None, None, false).await
}

/// TelegramService().send(title, body, buttons) - 종류 없이 · 버튼 (업데이트 알림)
pub async fn tg_buttons(c: &Ctx<'_>, title: &str, body: &str, buttons: &Value) -> bool {
    push_inner(c, title, body, &json!({}), Some(buttons), None, false).await
}

pub async fn tg_send(c: &Ctx<'_>, title: &str, body: &str, kind: &str) -> bool {
    push_inner(c, title, body, &json!({"type": kind}), None, None, false).await
}

async fn push_inner(c: &Ctx<'_>, title: &str, body: &str, payload: &Value, buttons: Option<&Value>, photo: Option<&[u8]>, fcm: bool) -> bool {
    if !usable() {
        return false;
    }
    let Some(st) = settings(c) else { return false };
    let kind: Option<String> = match payload.get("type") {
        Some(Value::String(t)) if t == "guideline" => Some(match payload.get("rule") {
            Some(Value::String(r)) if !r.is_empty() => format!("guide:{r}"),
            None | Some(Value::Null) | Some(Value::Bool(false)) => "guide".into(),
            Some(Value::String(_)) => "guide".into(),
            Some(_) => return false,
        }),
        Some(Value::String(t)) => Some(t.clone()),
        None | Some(Value::Null) => None,
        _ => return false,
    };
    let Some(lv) = level_of(&st, kind.as_deref()) else { return false };
    if lv == "off" {
        return true;
    }
    // ⚠️ 성적 나쁜 신호 '조용히' - 소리 없이 (보내는 방은 그대로)
    let lv = if payload.get("quiet").and_then(|v| v.as_bool()) == Some(true) { "quiet".to_string() } else { lv };
    let Some((token, main)) = tg_cfg(c.data, &st) else { return false };
    if !token.is_empty() && !main.is_empty() {
        let (t, b) = match lv.as_str() {
            "urgent" => (format!("{URGENT_HEAD}\n{title}\n{LINE}"), body.to_string()),
            "high" => (format!("🟠 중요 · {title}"), body.to_string()),
            _ => (title.to_string(), body.to_string()),
        };
        let Some(room) = chat_for_kind(&st, kind.as_deref()) else { return false };
        let mut chats: Vec<String> = vec![room.unwrap_or_else(|| main.clone())];
        let mut btns: Value = buttons.cloned().filter(|b| crate::pyfmt::truthy(Some(b))).unwrap_or(Value::Null);
        let text = if t.is_empty() { b.clone() } else { format!("{t}\n{b}") };
        if lv == "urgent" && !NO_REPEAT.contains(&alias(kind.as_deref().unwrap_or(""))) {
            let Some(id) = register(c.data, &st, &text, None, &if btns.is_null() { json!([]) } else { btns.clone() }) else { return false };
            let mut rows = vec![json!([ack_button(&id)])];
            if let Value::Array(a) = &btns {
                rows.extend(a.iter().cloned());
            }
            btns = Value::Array(rows);
        }
        if lv == "urgent" {
            let Some(u) = urgent_chats(&st, &main) else { return false };
            if !u.is_empty() {
                chats = u;
            } else {
                chats = vec![main.clone()];
            }
        }
        // 텔레그램은 따로 (FCM 이 느려도 먼저)
        for cid in chats {
            if let Some(png) = photo {
                let (ok, id) = send_photo(c, &token, &cid, &text, png, &btns, lv == "quiet").await;
                if ok {
                    if cid == main {
                        note(c, &cid, id).await;
                    }
                    continue;
                }
            }
            let mut body = json!({"chat_id": cid, "text": text, "disable_web_page_preview": true});
            if lv == "quiet" {
                body["disable_notification"] = json!(true);
            }
            if crate::pyfmt::truthy(Some(&btns)) {
                body["reply_markup"] = json!({"inline_keyboard": btns});
            }
            let (ok, id) = send_msg(c, &token, &body).await;
            if ok && cid == main {
                note(c, &cid, id).await;
            }
        }
    }
    if fcm && firebase_on(c.data) {
        // 📱 앱 푸시 - Rust 가 직접 (src/fcm.rs) · 보내기 전에 막히면 예전처럼 Python (/internal/fcm)
        match crate::fcm::send(c.data, c.http, title, body, &payload.to_string()).await {
            crate::fcm::Sent::Ok => {}
            crate::fcm::Sent::After(e) => eprintln!("[fcm] 앱 푸시 실패 (텔레그램은 보냄): {e}"),
            crate::fcm::Sent::Before(_) => {
                if !crate::nopy() { let _ = c.http.post(format!("{}/internal/fcm", c.py)).json(&json!({"title": title, "body": body, "payload": payload.to_string()})).timeout(Duration::from_secs(20)).send().await; }
            }
        }
    }
    SENT.fetch_add(1, Ordering::SeqCst);
    true
}

/// alert_level.send_html(kind, text, markup). false = Python 에게
pub async fn html(c: &Ctx<'_>, kind: Option<&str>, text: &str, markup: &Value) -> bool {
    if !usable() {
        return false;
    }
    let Some(st) = settings(c) else { return false };
    let Some((token, main)) = tg_cfg(c.data, &st) else { return false };
    if token.is_empty() || main.is_empty() {
        return true;
    }
    let kind = kind.filter(|k| !k.is_empty());
    let Some(lv) = level_of(&st, kind) else { return false };
    let text = match lv.as_str() {
        "urgent" => {
            let (first, rest) = match text.split_once('\n') { Some((a, b)) => (a, Some(b)), None => (text, None) };
            format!("<b>{URGENT_HEAD}</b>\n{first}\n{LINE}{}", rest.map(|r| format!("\n{r}")).unwrap_or_default())
        }
        "high" => format!("🟠 <b>중요</b> · {text}"),
        "off" => return true,
        _ => text.to_string(),
    };
    let mut rows: Vec<Value> = match markup.get("inline_keyboard") {
        Some(Value::Array(a)) => a.clone(),
        None | Some(Value::Null) => vec![],
        Some(v) if !crate::pyfmt::truthy(Some(v)) => vec![],
        _ => return false,
    };
    let Some(room) = chat_for_kind(&st, kind) else { return false };
    let mut targets = vec![room.unwrap_or_else(|| main.clone())];
    if lv == "urgent" {
        let Some(id) = register(c.data, &st, &text, Some("HTML"), &json!(rows)) else { return false };
        rows.insert(0, json!([ack_button(&id)]));
        let Some(u) = urgent_chats(&st, &main) else { return false };
        if !u.is_empty() {
            targets = u;
        }
    }
    for cid in targets {
        let mut body = json!({"chat_id": cid, "text": text, "parse_mode": "HTML", "disable_web_page_preview": true});
        if !rows.is_empty() {
            body["reply_markup"] = json!({"inline_keyboard": rows});
        }
        if lv == "quiet" {
            body["disable_notification"] = json!(true);
        }
        let (mut ok, mut id) = send_msg(c, &token, &body).await;
        if !ok && !rows.is_empty() {
            body.as_object_mut().map(|m| m.remove("reply_markup"));
            (ok, id) = send_msg(c, &token, &body).await;
        }
        if ok {
            note(c, &cid, id).await;
        }
    }
    SENT.fetch_add(1, Ordering::SeqCst);
    true
}

/// retrace._tg 모양 - 중요도 꾸미기 · 알림방(긴급이면 메인) · 다시 알림 없음. false = Python 에게
pub async fn simple_html(c: &Ctx<'_>, kind: &str, text: &str) -> bool {
    if !usable() {
        return false;
    }
    let Some(st) = settings(c) else { return false };
    let Some((token, main)) = tg_cfg(c.data, &st) else { return false };
    if token.is_empty() || main.is_empty() {
        return true;
    }
    let Some(lv) = level_of(&st, Some(kind)) else { return false };
    let text = match lv.as_str() {
        "urgent" => {
            let (first, rest) = match text.split_once('\n') { Some((a, b)) => (a, Some(b)), None => (text, None) };
            format!("<b>{URGENT_HEAD}</b>\n{first}\n{LINE}{}", rest.map(|r| format!("\n{r}")).unwrap_or_default())
        }
        "high" => format!("🟠 <b>중요</b> · {text}"),
        "off" => return true,
        _ => text.to_string(),
    };
    let Some(room) = chat_for_kind(&st, Some(kind)) else { return false };
    let cid = match room { Some(r) if lv != "urgent" => r, _ => main.clone() };
    let mut body = json!({"chat_id": cid, "text": text, "parse_mode": "HTML", "disable_web_page_preview": true});
    if lv == "quiet" {
        body["disable_notification"] = json!(true);
    }
    send_msg(c, &token, &body).await;
    SENT.fetch_add(1, Ordering::SeqCst);
    true
}

/// ktr_brief._tg 모양 - 중요도 꾸미기 · 메인 대화방만 (알림방 · 긴급방 없음) · 버튼 그대로
///   None = 설정이 애매 (Python 에게) · Some(()) = 보냈거나 끔이라 안 보냄
pub async fn main_html(c: &Ctx<'_>, kind: &str, text: &str, markup: &Value) -> Option<()> {
    let st = settings(c)?;
    let (token, main) = tg_cfg(c.data, &st)?;
    if token.is_empty() || main.is_empty() {
        return Some(());
    }
    let lv = level_of(&st, Some(kind))?;
    let text = match lv.as_str() {
        "urgent" => {
            let (first, rest) = match text.split_once('\n') { Some((a, b)) => (a, Some(b)), None => (text, None) };
            format!("<b>{URGENT_HEAD}</b>\n{first}\n{LINE}{}", rest.map(|r| format!("\n{r}")).unwrap_or_default())
        }
        "high" => format!("🟠 <b>중요</b> · {text}"),
        "off" => return Some(()),
        _ => text.to_string(),
    };
    let mut body = json!({"chat_id": main, "text": text, "parse_mode": "HTML", "reply_markup": markup, "disable_web_page_preview": true});
    if lv == "quiet" {
        body["disable_notification"] = json!(true);
    }
    send_msg(c, &token, &body).await;
    SENT.fetch_add(1, Ordering::SeqCst);
    Some(())
}

/// rooms.to(kind, main) - 정해진 방 (긴급으로 바꾼 알림은 main) · None = 애매
pub fn rooms_to(st: &Value, kind: &str, main: &str) -> Option<String> {
    let r = chat_for_kind(st, Some(kind))?;
    if let Some(r) = r {
        if level_of(st, Some(kind))? == "urgent" {
            return Some(main.to_string());
        }
        return Some(r);
    }
    Some(main.to_string())
}

/// (봇 토큰, 메인 대화방) - telegram_cfg
pub fn tg(c: &Ctx<'_>) -> Option<(Value, String, String)> {
    let st = settings(c)?;
    let (t, m) = tg_cfg(c.data, &st)?;
    Some((st, t, m))
}

/// 텔레그램 API 그대로 (ktr_brief._tg) - 답 JSON (못 받으면 None)
pub async fn call(c: &Ctx<'_>, token: &str, method: &str, body: &Value) -> Option<Value> {
    let r = c.http.post(format!("{}/bot{token}/{method}", base())).json(body).timeout(Duration::from_secs(10)).send().await;
    match r {
        Ok(r) => r.json::<Value>().await.ok(),
        Err(e) => {
            eprintln!("[rs notify] {method} 오류: {}", mask(&e.to_string(), token));
            None
        }
    }
}

pub static URGENT_RUNNING: AtomicBool = AtomicBool::new(false);
const KEEP_SEC: f64 = 2.0 * 3600.0;

/// 🔁 확인 안 된 긴급 알림 다시 보내기 (alert_level.loop) - 15초마다 · data/rust_urgent.off 면 안 함
pub async fn urgent_loop(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_urgent.off").exists() {
        return;
    }
    URGENT_RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(std::env::var("TRADEROS_UA_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(20))).await;
    loop {
        urgent_once(&data, &http, &py).await;
        tokio::time::sleep(Duration::from_secs(15)).await;
    }
}

pub async fn urgent_once(data: &Path, http: &reqwest::Client, py: &str) {
    let c = Ctx { data, http, py };
    let Some(st) = settings(&c) else { return };
    let Some((_, (rmin, rmax), _)) = crate::alerts::parts_pub(&st) else { return };
    let Some((token, main)) = tg_cfg(data, &st) else { return };
    let dir = data.join("urgent");
    let Ok(rd) = std::fs::read_dir(&dir) else { return };
    let now = now_f();
    for e in rd.filter_map(|e| e.ok()) {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Some(mut rec) = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { continue };
        if !rec.is_object() {
            continue;
        }
        let id = rec["id"].as_str().unwrap_or("").to_string();
        let at = rec["at"].as_f64().unwrap_or(now);
        let count = rec["count"].as_i64().unwrap_or(0);
        if now - at > KEEP_SEC || count >= rmax {
            if id.chars().all(|c| c.is_alphanumeric()) && !id.is_empty() {
                let _ = std::fs::remove_file(dir.join(format!("{id}.json")));     // 끝 - 더 안 보냄 (ack)
            }
            continue;
        }
        if now < rec["next"].as_f64().unwrap_or(0.0) || token.is_empty() {
            continue;
        }
        let count = count + 1;
        rec["count"] = json!(count);
        rec["next"] = json!(now + (rmin * 60) as f64);
        let fp = dir.join(format!("{id}.json"));
        if !fp.exists() {
            continue;                                   // 그사이 확인됨
        }
        let tmp = dir.join(format!("{id}.json.tmp"));
        if std::fs::write(&tmp, serde_json::to_vec(&rec).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&tmp, &fp);
        }
        let pm = rec["parse_mode"].as_str().map(|x| x.to_string());
        let head = format!("🔁 다시 알림 {count}/{rmax} · 확인 버튼을 눌러 주세요\n");
        let text = format!("{head}{}", rec["text"].as_str().unwrap_or(""));
        let mut kb = vec![json!([ack_button(&id)])];
        for r in rec["buttons"].as_array().cloned().unwrap_or_default() {
            let has_ua = r.as_array().map(|a| a.iter().any(|b| b["callback_data"].as_str().map(|x| x.starts_with("ua:")).unwrap_or(false))).unwrap_or(false);
            if !has_ua {
                kb.push(r);
            }
        }
        let Some(chats) = urgent_chats(&st, &main) else { continue };
        for cid in chats {
            let mut body = json!({"chat_id": cid, "text": text, "disable_web_page_preview": true, "reply_markup": {"inline_keyboard": kb}});
            if let Some(m) = &pm {
                body["parse_mode"] = json!(m);
            }
            send_msg(&c, &token, &body).await;
        }
    }
}

/// 🦀 /internal/push 대신 - Rust 가 먼저 보내고 (FCMService.send 와 같은 push), 못 하면 예전처럼 Python 에게.
/// 차트 그림(chart)이 있으면 그림은 Python 이 그리므로 Python 먼저 · Python 이 없으면 글만 Rust 가.
/// b = {"title", "body", "type", "rule"?, "buttons"?, "chart"?} (api/internal_router.py push 와 같음)
pub async fn push_json(http: &reqwest::Client, py: &str, b: &Value, secs: u64) -> bool {
    let title = b["title"].as_str().unwrap_or("");
    let body = b["body"].as_str().unwrap_or("");
    let kind = match &b["type"] { Value::String(s) => s.clone(), Value::Null => String::new(), v => v.to_string() };
    if title.is_empty() || kind.is_empty() || title.chars().count() + body.chars().count() > 4000 {
        return false;      // Python 도 422 (안 보냄)
    }
    let to_py = || async {
        !crate::nopy() && matches!(http.post(format!("{py}/internal/push")).json(b).timeout(Duration::from_secs(secs)).send().await, Ok(r) if r.status().is_success())
    };
    let chart = b.get("chart").map(|c| !c.is_null()).unwrap_or(false);
    if chart && to_py().await {
        return true;
    }
    if let Some(data) = crate::lockx::DATA.get() {
        let mut pl = json!({"type": kind});
        if let Some(r) = b.get("rule").filter(|r| crate::pyfmt::truthy(Some(r))) {
            pl["rule"] = json!(match r { Value::String(s) => s.clone(), v => v.to_string() });
        }
        let btn = b.get("buttons").filter(|x| !x.is_null());
        let c = Ctx { data, http, py };
        if push(&c, title, body, &pl, btn).await {
            return true;
        }
    }
    !chart && to_py().await
}
