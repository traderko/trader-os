//! 🛠 관리 앱 (api/admin_router.py) - 8100 · :8000/admin 의 API 중 Rust 가 받는 것
//!   로그인 검사(services/admin_remote.check)는 Python(api/admin_app.py _AdminRustFirst)이 먼저 하고, 통과한 것만 /rs/admin/api/… 로 넘어옴
//!   Rust 가 2xx 가 아니면 Python 이 원래대로 답함

use axum::{extract::{Path as AxPath, Query, State}, http::StatusCode, response::{IntoResponse, Response}, Json};
use serde_json::{json, Value};
use std::collections::HashMap;

use crate::Shared;

fn no(code: StatusCode) -> Response {
    if code == StatusCode::CONFLICT && crate::nopy() {
        return (StatusCode::BAD_REQUEST, Json(json!({"detail": "보낸 값 · 설정 모양을 확인해 주세요 (처리할 수 없는 모양이에요)"}))).into_response();
    }
    (code, Json(json!({"detail": "Python 이"}))).into_response()
}

/// 지킴이 · 설정 · 워커가 답하지 않을 때 (Python 없이 켰을 때)
fn no_sv() -> Response {
    if crate::nopy() {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"detail": "지킴이 · 워커가 답하지 않아요 - 잠시 뒤 다시 해 주세요"}))).into_response();
    }
    no(StatusCode::CONFLICT)
}

/// 설정 파일을 못 읽음 (Python 없이 켰을 때)
fn no_set() -> Response {
    if crate::nopy() {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"detail": "설정 파일(settings.json)을 읽지 못했어요"}))).into_response();
    }
    no(StatusCode::CONFLICT)
}

fn log_dir(s: &Shared) -> std::path::PathBuf {
    s.data.parent().unwrap_or(&s.data).join("logs")
}

/// GET /api/logs - 로그 폴더의 .log [{name, size, modified}]
pub async fn logs(State(s): State<Shared>) -> Response {
    let d = log_dir(&s);
    let r = tokio::task::spawn_blocking(move || -> Option<Vec<Value>> {
        if !d.is_dir() {
            return Some(vec![]);
        }
        let mut names: Vec<String> = std::fs::read_dir(&d).ok()?.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
        names.sort();
        let mut out = vec![];
        for n in names {
            let p = d.join(&n);
            if !n.ends_with(".log") {
                continue;
            }
            let Ok(m) = std::fs::metadata(&p) else { continue };
            if !m.is_file() {
                continue;
            }
            let mt = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
            out.push(json!({"name": n, "size": m.len(), "modified": mt.trunc() as i64}));
        }
        Some(out)
    }).await.ok().flatten();
    match r {
        Some(v) => Json(Value::Array(v)).into_response(),
        None => no(StatusCode::CONFLICT),
    }
}

/// str.splitlines()
fn splitlines(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\r' => {
                if it.peek() == Some(&'\n') {
                    it.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            '\n' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}' => out.push(std::mem::take(&mut cur)),
            o => cur.push(o),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// GET /api/logs/{name}?lines=300 - 끝 400KB 의 마지막 줄들
pub async fn log_read(State(s): State<Shared>, AxPath(name): AxPath<String>, Query(q): Query<HashMap<String, String>>) -> Response {
    let lines: i64 = match q.get("lines") {
        None => 300,
        Some(x) => match x.trim().parse::<i64>() { Ok(v) => v, Err(_) => return no(StatusCode::CONFLICT) },
    };
    if name.contains('/') || name.contains('\\') || name.is_empty() || !name.ends_with(".log") {
        return if crate::nopy() { bad("잘못된 파일 이름") } else { no(StatusCode::CONFLICT) };
    }
    let p = log_dir(&s).join(&name);
    let r = tokio::task::spawn_blocking(move || -> Option<Vec<String>> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(&p).ok()?;
        if !f.metadata().ok()?.is_file() {
            return None;
        }
        let size = f.seek(SeekFrom::End(0)).ok()?;
        f.seek(SeekFrom::Start(size.saturating_sub(400_000))).ok()?;
        let mut b = vec![];
        f.read_to_end(&mut b).ok()?;
        Some(splitlines(&String::from_utf8_lossy(&b)))
    }).await.ok().flatten();
    let Some(all) = r else { return if crate::nopy() { (StatusCode::NOT_FOUND, Json(json!({"detail": "로그 파일이 없습니다."}))).into_response() } else { no(StatusCode::CONFLICT) } };
    let n = lines.clamp(10, 2000) as usize;
    let tail = all[all.len().saturating_sub(n)..].to_vec();
    Json(json!({"name": name, "lines": tail})).into_response()
}

/// GET /api/brokers
pub async fn brokers(State(s): State<Shared>) -> Response {
    let d = s.data.clone();
    let r = tokio::task::spawn_blocking(move || -> Option<Vec<Value>> {
        let c = rusqlite::Connection::open_with_flags(d.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        let _ = c.busy_timeout(std::time::Duration::from_secs(10));
        let mut q = c.prepare("SELECT id, name, server FROM brokers ORDER BY id").ok()?;
        let v = q.query_map([], |r| Ok(json!({"id": r.get::<_, i64>(0)?, "name": r.get::<_, Option<String>>(1)?, "server": r.get::<_, Option<String>>(2)?})))
            .ok()?.collect::<Result<Vec<_>, _>>().ok()?;
        Some(v)
    }).await.ok().flatten();
    match r {
        Some(v) => Json(Value::Array(v)).into_response(),
        None => no(StatusCode::CONFLICT),
    }
}

/// GET /api/phrases - 쓰는 문구 [{id, phrase, phrase_type, weight}]
pub async fn phrases(State(s): State<Shared>) -> Response {
    let d = s.data.clone();
    let r = tokio::task::spawn_blocking(move || -> Option<Vec<Value>> {
        let c = rusqlite::Connection::open_with_flags(d.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        let _ = c.busy_timeout(std::time::Duration::from_secs(10));
        let mut q = c.prepare("SELECT id, phrase, phrase_type, weight FROM trade_lock_phrases WHERE is_active = 1 ORDER BY id").ok()?;
        let v = q.query_map([], |r| {
            let w: Option<i64> = r.get(3)?;
            Ok(json!({"id": r.get::<_, i64>(0)?, "phrase": r.get::<_, Option<String>>(1)?, "phrase_type": r.get::<_, Option<String>>(2)?,
                      "weight": match w { Some(x) if x != 0 => x, _ => 1 }}))
        }).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
        Some(v)
    }).await.ok().flatten();
    match r {
        Some(v) => Json(Value::Array(v)).into_response(),
        None => no(StatusCode::CONFLICT),
    }
}

// ── 고정 목록 (Python 에서 그대로 꺼낸 것 - admin_consts.json) ──

static CONSTS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();

pub(crate) fn consts() -> &'static Value {
    CONSTS.get_or_init(|| serde_json::from_str(include_str!("admin_consts.json")).unwrap_or(Value::Null))
}

fn mask(t: &str) -> String {
    let c: Vec<char> = t.chars().collect();
    if c.is_empty() {
        return String::new();
    }
    if c.len() > 12 { format!("{}…{}", c[..6].iter().collect::<String>(), c[c.len() - 4..].iter().collect::<String>()) } else { "…".into() }
}

fn tget(m: &serde_json::Map<String, Value>, k: &str, d: Value) -> Value {
    m.get(k).cloned().unwrap_or(d)
}

/// GET /api/settings - 토큰 · 비밀번호는 빼고
pub async fn settings(State(s): State<Shared>) -> Response {
    let Ok(mut st) = crate::settings::get(&s.data) else { return no_set() };
    let Some(m) = st.as_object_mut() else { return no(StatusCode::CONFLICT) };
    let Some(Value::Object(tg)) = m.get("telegram").cloned() else { return no(StatusCode::CONFLICT) };
    let token = match tg.get("bot_token") { Some(Value::String(t)) => t.clone(), _ => return no(StatusCode::CONFLICT) };
    let root = s.data.parent().unwrap_or(&s.data).to_path_buf();
    let env_tok = !crate::wallets::env_or_dotenv(&root, "TELEGRAM_BOT_TOKEN").is_empty() || std::env::var("TELEGRAM_BOT_TOKEN").map(|x| !x.is_empty()).unwrap_or(false);
    m.insert("telegram".into(), json!({
        "bot_token_masked": mask(&token), "has_bot_token": !token.is_empty(), "chat_id": tg.get("chat_id").cloned().unwrap_or(Value::Null),
        "live_enabled": tget(&tg, "live_enabled", json!(true)), "live_interval_sec": tget(&tg, "live_interval_sec", json!(10)),
        "live_position": tget(&tg, "live_position", json!("top")), "live_grid_button": tget(&tg, "live_grid_button", json!(false)),
        "trade_sim": tget(&tg, "trade_sim", json!(true)), "trade_batch_sec": tget(&tg, "trade_batch_sec", json!(3)),
        "trade_sim_mult": tget(&tg, "trade_sim_mult", json!([10])), "env_fallback": token.is_empty() && env_tok,
    }));
    let oa = match m.get("oanda") { Some(Value::Object(o)) => o.clone(), Some(v) if crate::pyfmt::truthy(Some(v)) => return no(StatusCode::CONFLICT), _ => serde_json::Map::new() };
    let otok = match oa.get("token") { Some(Value::String(t)) => t.clone(), Some(v) if crate::pyfmt::truthy(Some(v)) => return no(StatusCode::CONFLICT), _ => String::new() };
    m.insert("oanda".into(), json!({"has_token": !otok.is_empty(), "token_masked": mask(&otok), "env": tget(&oa, "env", json!("practice"))}));
    m.shift_remove("admin_remote");
    if let Some(Value::Object(a)) = m.get_mut("access") {
        a.shift_remove("password_hash");
    }
    m.insert("weekday_names".into(), consts()["weekday_kr"].clone());
    Json(st).into_response()
}

/// GET /api/settings/defaults
pub async fn settings_defaults() -> Response {
    let d = crate::settings::defaults();
    let mut tg = d["telegram"].as_object().cloned().unwrap_or_default();
    tg.shift_remove("bot_token");
    tg.shift_remove("chat_id");
    Json(json!({"lock": d["lock"], "telegram": tg, "guidelines": d["guidelines"],
                "access": {"session_days": d["access"]["session_days"]}, "admin_remote": {"session_days": d["admin_remote"]["session_days"]},
                "events": d["events"], "grid": d["grid"]})).into_response()
}

/// GET /api/guidelines
pub async fn guidelines(State(s): State<Shared>) -> Response {
    let Ok(st) = crate::settings::get(&s.data) else { return no_set() };
    Json(json!({"settings": st["guidelines"], "rules": consts()["guide_rules"], "defaults": crate::settings::defaults()["guidelines"]})).into_response()
}

/// GET /api/phrases/defaults
pub async fn phrase_defaults() -> Response {
    Json(consts()["default_phrases"].clone()).into_response()
}

/// GET /api/no-avg
pub async fn no_avg(State(s): State<Shared>) -> Response {
    let Ok(st) = crate::settings::get(&s.data) else { return no_set() };
    let Some(raw) = crate::saves::raw_of(&st, "no_avg") else { return no(StatusCode::CONFLICT) };
    let Some(mut out) = crate::saves::no_avg_norm(&raw) else { return no(StatusCode::CONFLICT) };
    let gl: Vec<Value> = crate::syms::groups(&st).into_iter().map(|(k, _)| {
        let lb = crate::zn::group_info(&st, &k).get("label").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!(k));
        json!({"key": k, "label": lb})
    }).collect();
    out.insert("group_list".into(), Value::Array(gl));
    out.insert("modes".into(), consts()["no_avg_modes"].clone());
    out.insert("ktr_tfs".into(), consts()["no_avg_ktr_tfs"].clone());
    Json(Value::Object(out)).into_response()
}

fn py_int(v: &Value) -> Result<Option<i64>, ()> {
    match crate::pyfmt::int(v) { Some(Ok(i)) => Ok(Some(i)), Some(Err(())) => Ok(None), None => Err(()) }
}

/// GET /api/alerts - 알림 중요도 · 알림방
pub async fn alerts(State(s): State<Shared>) -> Response {
    let Ok(st) = crate::settings::get(&s.data) else { return no_set() };
    let Some(raw) = crate::saves::raw_of(&st, "alerts") else { return no(StatusCode::CONFLICT) };
    let k = consts();
    let urgent = match raw.get("urgent_chat_id") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::settings::py_str(v).trim().to_string(), _ => String::new() };
    let (mut rmin, mut rmax) = (3i64, 5i64);
    let rm = raw.get("repeat_min").cloned().unwrap_or(json!(3));
    match py_int(&rm) {
        Err(()) => return no(StatusCode::CONFLICT),
        Ok(None) => {}
        Ok(Some(a)) => {
            let mx = raw.get("repeat_max").cloned().unwrap_or(json!(5));
            match py_int(&mx) {
                Err(()) => return no(StatusCode::CONFLICT),
                Ok(None) => rmin = a.clamp(1, 60),
                Ok(Some(b)) => { rmin = a.clamp(1, 60); rmax = b.clamp(0, 20); }
            }
        }
    }
    let Some(levels) = crate::saves::alert_levels_cfg(&raw) else { return no(StatusCode::CONFLICT) };
    let Some(rt) = crate::saves::routes(&st) else { return no(StatusCode::CONFLICT) };
    let Some(xs) = crate::saves::extras(&st) else { return no(StatusCode::CONFLICT) };
    let cats: Vec<Value> = k["categories"].as_array().cloned().unwrap_or_default().into_iter().map(|c| {
        let kind = c[0].as_str().unwrap_or("").to_string();
        json!({"kind": kind, "label": c[1], "group": c[3], "default": k["default_level"].get(&kind).cloned().unwrap_or(c[2].clone()),
               "level": levels.get(&kind).cloned().unwrap_or(Value::Null), "room_default": k["kind_room"].get(&kind).cloned().unwrap_or(json!("main")),
               "room": rt.get(&kind).cloned().unwrap_or(json!(""))})
    }).collect();
    let chat = |name: &str| -> String {
        if name.starts_with('x') {
            return xs.iter().find(|x| x.0 == name).map(|x| x.2.clone()).unwrap_or_default();
        }
        let v = if name == "reason" { st.get("reason_room").and_then(|r| r.get("chat_id")) } else { st.get("rooms").and_then(|r| r.get(name)) };
        match v { Some(x) if crate::pyfmt::truthy(Some(x)) => crate::settings::py_str(x).trim().to_string(), _ => String::new() }
    };
    let rooms: Vec<Value> = k["room_names"].as_object().cloned().unwrap_or_default().into_iter()
        .map(|(key, lb)| json!({"key": key, "label": lb, "chat": chat(&key), "desc": k["room_desc"].get(&key).cloned().unwrap_or(json!(""))})).collect();
    let extra: Vec<Value> = xs.iter().map(|(a, b, c)| json!({"key": a, "name": b, "chat": c})).collect();
    Json(json!({"levels": k["alert_levels"], "level_kr": k["alert_level_kr"], "categories": cats, "rooms": rooms,
                "rooms_extra": extra, "rooms_extra_max": k["extra_max"], "urgent_chat_id": urgent, "repeat_min": rmin, "repeat_max": rmax})).into_response()
}

/// GET /api/events - 이번 주(브로커 거래일 월~일) 고영향 지표 + 그날 '지표일 포함' 집중 구간 · 지표 받기는 Rust 가 할 때만 (상태를 Rust 가 들고 있음)
pub async fn events(State(s): State<Shared>) -> Response {
    if !crate::ev::RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
        return no(StatusCode::CONFLICT);
    }
    let Ok(st) = crate::settings::get(&s.data) else { return no_set() };
    const US: i64 = 1_000_000;
    const DAY: i64 = 86_400 * US;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0);
    let wall = now + crate::lock::broker_off(now);
    let today = wall.div_euclid(DAY);
    let monday = today - crate::lock::weekday(today);
    let ymd = |d: i64| { let (y, m, dd) = crate::lock::civil_from_days(d); format!("{y:04}-{m:02}-{dd:02}") };
    let (from, to) = (ymd(monday), ymd(monday + 6));
    let d = s.data.clone();
    let rows = tokio::task::spawn_blocking(move || -> Option<Vec<(String, String, String)>> {
        let c = rusqlite::Connection::open_with_flags(d.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        let _ = c.busy_timeout(std::time::Duration::from_secs(10));
        let mut q = c.prepare("SELECT event_name, event_time, broker_date FROM economic_events WHERE broker_date >= ? AND broker_date <= ? ORDER BY event_time").ok()?;
        let v = q.query_map(rusqlite::params![from, to], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).ok()?
            .collect::<Result<Vec<_>, _>>().ok()?;
        Some(v)
    }).await.ok().flatten();
    let Some(rows) = rows else { return no(StatusCode::CONFLICT) };
    // 주요 지표 단어
    let words: Vec<String> = match st.get("events").and_then(|e| e.get("highlight")) {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => { let mut w = vec![]; for x in a { match x { Value::String(t) => if !t.trim().is_empty() { w.push(t.clone()) }, _ => return no(StatusCode::CONFLICT) } } w }
        Some(v) if !crate::pyfmt::truthy(Some(v)) => vec![],
        _ => return no(StatusCode::CONFLICT),
    };
    let is_key = |n: &str| { let l = n.to_lowercase(); words.iter().any(|w| l.contains(&w.to_lowercase())) };
    // 집중 구간 (enabled · event_days)
    let mut sessions: Vec<(Value, f64, f64, bool)> = vec![];
    for x in st["lock"]["sessions"].as_array().cloned().unwrap_or_default() {
        let (Some(en), Some(ed)) = (x.get("enabled"), x.get("event_days")) else { return no(StatusCode::CONFLICT) };
        if !(crate::pyfmt::truthy(Some(en)) && crate::pyfmt::truthy(Some(ed))) {
            continue;
        }
        let (Some(a), Some(b), Some(nm)) = (x.get("start_min").and_then(|v| v.as_f64()), x.get("end_min").and_then(|v| v.as_f64()), x.get("name")) else { return no(StatusCode::CONFLICT) };
        let only = x.get("event_key_only").map(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(true);
        sessions.push((nm.clone(), a, b, only));
    }
    // 지표 (같은 시각에 einfomax 이름이 있으면 [FF] 는 숨김)
    let mut parsed: Vec<(String, i64, String)> = vec![];
    for (n, t, bd) in rows {
        let Some(k) = crate::lock::parse_kst(&t) else { return no(StatusCode::CONFLICT) };
        parsed.push((n, k + 9 * 3600 * US, bd));
    }
    let main_times: std::collections::HashSet<i64> = parsed.iter().filter(|x| !x.0.starts_with("[FF]")).map(|x| x.1).collect();
    let mut days: std::collections::HashMap<String, Vec<Value>> = std::collections::HashMap::new();
    for (n, u, bd) in &parsed {
        if n.starts_with("[FF]") && main_times.contains(u) {
            continue;
        }
        days.entry(bd.clone()).or_default().push(json!({"name": n, "time": crate::lock::kst_iso(*u), "source": if n.starts_with("[FF]") { "ff" } else { "einfomax" }, "key": is_key(n)}));
    }
    let mut out = vec![];
    let mut total = 0;
    let mut key_total = 0;
    for i in 0..7 {
        let bd = monday + i;
        let key = ymd(bd);
        let evs = days.get(&key).cloned().unwrap_or_default();
        let mut locks = vec![];
        if !evs.is_empty() {
            let has_key = evs.iter().any(|e| e["key"].as_bool() == Some(true));
            for (nm, a, b, only) in &sessions {
                if *only && !has_key {
                    continue;
                }
                let base = bd * DAY;
                let st_ = crate::lock::from_wall_pub(base + (a * 60.0 * US as f64).round() as i64);
                let en_ = crate::lock::from_wall_pub(base + (b * 60.0 * US as f64).round() as i64);
                locks.push(json!({"name": nm, "start": crate::lock::kst_iso(st_), "end": crate::lock::kst_iso(en_)}));
            }
        }
        total += evs.len();
        key_total += evs.iter().filter(|e| e["key"].as_bool() == Some(true)).count();
        out.push(json!({"broker_date": key, "weekday": crate::lock::WEEKDAY_KR[i as usize], "today": bd == today, "events": evs, "locks": locks}));
    }
    let h = crate::ev::health();
    Json(json!({"days": out, "total": total, "highlight": words, "key_total": key_total,
                "event_sessions": sessions.iter().map(|x| x.0.clone()).collect::<Vec<_>>(),
                "health": {"einfomax": h["einfomax"], "ff": h["ff"]}})).into_response()
}

// ══ 쓰기 ════════════════════════════════════════════════════════════

fn bad(msg: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"detail": msg}))).into_response()
}

fn upd(s: &Shared, patch: &Value) -> Result<(), Response> {
    match crate::settings::update(&s.data, patch, false, None) {
        Ok(_) => Ok(()),
        Err(crate::settings::E::Bad(m)) => Err(bad(&m)),
        Err(_) => Err(no(StatusCode::CONFLICT)),
    }
}

fn obj(v: Option<&Value>) -> Result<serde_json::Map<String, Value>, ()> {
    match v {
        None | Some(Value::Null) => Ok(serde_json::Map::new()),
        Some(Value::Object(m)) => Ok(m.clone()),
        Some(x) if !crate::pyfmt::truthy(Some(x)) => Ok(serde_json::Map::new()),
        _ => Err(()),
    }
}

fn pick_keys(m: &serde_json::Map<String, Value>, keys: &[&str]) -> serde_json::Map<String, Value> {
    keys.iter().filter_map(|k| m.get(*k).map(|v| (k.to_string(), v.clone()))).collect()
}

/// PUT /api/settings
pub async fn settings_put(State(s): State<Shared>, Json(body): Json<Value>) -> Response {
    let Value::Object(b) = &body else { return no(StatusCode::CONFLICT) };
    let mut patch = serde_json::Map::new();
    if let Some(l) = b.get("lock") {
        if !l.is_object() {
            return bad("lock 형식이 잘못됐습니다.");
        }
        patch.insert("lock".into(), l.clone());
    }
    if b.contains_key("telegram") {
        let Ok(tg) = obj(b.get("telegram")) else { return no(StatusCode::CONFLICT) };
        let mut p = serde_json::Map::new();
        if crate::pyfmt::truthy(tg.get("bot_token")) {
            p.insert("bot_token".into(), tg["bot_token"].clone());
        }
        if crate::pyfmt::truthy(tg.get("clear_bot_token")) {
            p.insert("bot_token".into(), json!(""));
        }
        if let Some(c) = tg.get("chat_id") {
            p.insert("chat_id".into(), c.clone());
        }
        for (k, v) in pick_keys(&tg, &["live_enabled", "live_interval_sec", "live_position", "live_grid_button", "trade_sim", "trade_batch_sec", "trade_sim_mult", "reason_remind"]) {
            p.insert(k, v);
        }
        patch.insert("telegram".into(), Value::Object(p));
    }
    if b.contains_key("oanda") {
        let Ok(oa) = obj(b.get("oanda")) else { return no(StatusCode::CONFLICT) };
        let mut p = serde_json::Map::new();
        if crate::pyfmt::truthy(oa.get("token")) {
            let Value::String(t) = &oa["token"] else { return no(StatusCode::CONFLICT) };
            p.insert("token".into(), json!(t.trim_matches(crate::tgset::py_space)));
        }
        if crate::pyfmt::truthy(oa.get("clear_token")) {
            p.insert("token".into(), json!(""));
        }
        if let Some(e) = oa.get("env") {
            p.insert("env".into(), e.clone());
        }
        patch.insert("oanda".into(), Value::Object(p));
    }
    if b.contains_key("grid") {
        let Ok(g) = obj(b.get("grid")) else { return no(StatusCode::CONFLICT) };
        patch.insert("grid".into(), Value::Object(pick_keys(&g, &["min_gap_ktr", "ktr_stop_gap", "addon_auto", "addon_ask", "addon_tf", "addon_mult", "addon_n", "addon_lot", "addon_sl_follow", "addon_src"])));
    }
    if b.contains_key("pnl") {
        let Ok(g) = obj(b.get("pnl")) else { return no(StatusCode::CONFLICT) };
        patch.insert("pnl".into(), Value::Object(pick_keys(&g, &["withdraw_pct", "donate_enabled", "donate_pct"])));
    }
    if b.contains_key("display") {
        let Ok(g) = obj(b.get("display")) else { return no(StatusCode::CONFLICT) };
        let d: serde_json::Map<String, Value> = pick_keys(&g, &["krw", "krw_balance", "krw_sltp"]).into_iter().map(|(k, v)| (k, json!(crate::pyfmt::truthy(Some(&v))))).collect();
        patch.insert("display".into(), Value::Object(d));
    }
    if b.contains_key("events") {
        let Ok(g) = obj(b.get("events")) else { return no(StatusCode::CONFLICT) };
        if let Some(h) = g.get("highlight") {
            patch.insert("events".into(), json!({"highlight": h}));
        }
    }
    if let Err(r) = upd(&s, &Value::Object(patch)) {
        return r;
    }
    settings(State(s)).await
}

/// PUT /api/no-avg
pub async fn no_avg_put(State(s): State<Shared>, Json(body): Json<Value>) -> Response {
    let Ok(b) = obj(Some(&body)) else { return no(StatusCode::CONFLICT) };
    let keys = ["enabled", "mode", "lock_min", "allow_n", "combine", "pts_on", "pts", "pct_on", "pct", "ktr_on", "ktr", "ktr_tf", "max_on", "max_x", "groups"];
    let p = pick_keys(&b, &keys);
    match crate::saves::local(&s.data, &json!({"mod": "no_avg", "patch": p})) {
        crate::saves::Saved::Ok(_) => no_avg(State(s)).await,
        crate::saves::Saved::Bad(m) => bad(&m),
        crate::saves::Saved::Py => no(StatusCode::CONFLICT),
    }
}

// ── 지침 ↔ 정기 재확인 문구 ──

fn item_weight(st: &Value, text: &str) -> i64 {
    match st["guidelines"].get("item_weights").filter(|v| crate::pyfmt::truthy(Some(v))).and_then(|w| w.get(text)) {
        None => 1,
        Some(v) => match crate::pyfmt::int(v) { Some(Ok(i)) => i.clamp(1, 5), _ => 1 },
    }
}

/// guidelines.add_items_as_phrases - (added, skipped)
fn add_items_as_phrases(data: &std::path::Path, st: &Value, only: Option<&[String]>) -> Result<(i64, i64), ()> {
    let items: Vec<String> = match only {
        Some(o) => o.to_vec(),
        None => match st["guidelines"].get("items") { Some(Value::Array(a)) => a.iter().map(|x| x.as_str().map(String::from)).collect::<Option<_>>().ok_or(())?, None | Some(Value::Null) => vec![], Some(v) if !crate::pyfmt::truthy(Some(v)) => vec![], _ => return Err(()) },
    };
    let mut c = rusqlite::Connection::open(data.join("traderos.db")).map_err(|_| ())?;
    let _ = c.busy_timeout(std::time::Duration::from_secs(10));
    let tx = c.transaction().map_err(|_| ())?;
    let (mut added, mut skipped) = (0, 0);
    for text in items {
        let row: Option<(i64, bool)> = tx.query_row("SELECT id, is_active FROM trade_lock_phrases WHERE phrase = ?", [&text], |r| Ok((r.get(0)?, r.get::<_, Option<bool>>(1)?.unwrap_or(false)))).ok();
        let w = item_weight(st, &text);
        let wv: Option<i64> = if w > 1 { Some(w) } else { None };
        match row {
            None => {
                tx.execute("INSERT INTO trade_lock_phrases (phrase, phrase_type, is_active, weight, created_at) VALUES (?, 'checkin', 1, ?, CURRENT_TIMESTAMP)", rusqlite::params![text, wv]).map_err(|_| ())?;
                added += 1;
            }
            Some((id, false)) => {
                tx.execute("UPDATE trade_lock_phrases SET is_active = 1, phrase_type = 'checkin', weight = ? WHERE id = ?", rusqlite::params![wv, id]).map_err(|_| ())?;
                added += 1;
            }
            Some(_) => skipped += 1,
        }
    }
    tx.commit().map_err(|_| ())?;
    Ok((added, skipped))
}

/// PUT /api/guidelines
pub async fn guidelines_put(State(s): State<Shared>, Json(body): Json<Value>) -> Response {
    let Value::Object(b) = &body else { return no(StatusCode::CONFLICT) };
    let Ok(st0) = crate::settings::get(&s.data) else { return no_set() };
    let old: Vec<Value> = match st0["guidelines"].get("items") { Some(Value::Array(a)) => a.clone(), None | Some(Value::Null) => vec![], Some(v) if !crate::pyfmt::truthy(Some(v)) => vec![], _ => return no(StatusCode::CONFLICT) };
    if old.iter().any(|x| x.is_array() || x.is_object()) {
        return no(StatusCode::CONFLICT);
    }
    let mut patch = pick_keys(b, &["enabled", "cooldown_min", "entry_gap_sec", "items", "rules", "sync_phrases"]);
    if b.contains_key("item_weights") {
        let cur_w = match st0["guidelines"].get("item_weights") { Some(Value::Object(m)) => m.clone(), None | Some(Value::Null) => serde_json::Map::new(), Some(v) if !crate::pyfmt::truthy(Some(v)) => serde_json::Map::new(), _ => return no(StatusCode::CONFLICT) };
        let mut iw: serde_json::Map<String, Value> = cur_w.keys().map(|k| (k.clone(), json!(1))).collect();
        let Ok(nw) = obj(b.get("item_weights")) else { return no(StatusCode::CONFLICT) };
        for (k, v) in nw {
            iw.insert(k, v);
        }
        patch.insert("item_weights".into(), Value::Object(iw));
    }
    if let Err(r) = upd(&s, &json!({"guidelines": patch})) {
        return r;
    }
    let Ok(st) = crate::settings::get(&s.data) else { return no_set() };
    if crate::pyfmt::truthy(st["guidelines"].get("sync_phrases")) {
        let now: Vec<String> = st["guidelines"]["items"].as_array().cloned().unwrap_or_default().into_iter().filter_map(|x| x.as_str().map(String::from)).collect();
        let new: Vec<String> = now.into_iter().filter(|x| !old.contains(&json!(x))).collect();
        if !new.is_empty() {
            let (d, st2) = (s.data.clone(), st.clone());
            let _ = tokio::task::spawn_blocking(move || add_items_as_phrases(&d, &st2, Some(&new))).await;
        }
    }
    guidelines(State(s)).await
}

/// POST /api/guidelines/to-phrases
pub async fn guidelines_to_phrases(State(s): State<Shared>) -> Response {
    let Ok(st) = crate::settings::get(&s.data) else { return no_set() };
    let d = s.data.clone();
    match tokio::task::spawn_blocking(move || add_items_as_phrases(&d, &st, None)).await {
        Ok(Ok((a, k))) => Json(json!({"added": a, "skipped": k})).into_response(),
        _ => no(StatusCode::CONFLICT),
    }
}

fn rand_u64() -> u64 {
    let mut b = [0u8; 8];
    let _ = getrandom::getrandom(&mut b);
    u64::from_le_bytes(b)
}

/// random.sample(items, k)
fn sample(items: &[String], k: usize) -> Vec<String> {
    let mut v = items.to_vec();
    let mut out = vec![];
    for _ in 0..k.min(v.len()) {
        let i = (rand_u64() % v.len() as u64) as usize;
        out.push(v.remove(i));
    }
    out
}

async fn push(s: &Shared, title: &str, body: &str, payload: Value) -> bool {
    let py = crate::py_base();
    let nc = crate::notify::Ctx { data: &s.data, http: &s.http, py: &py };
    if crate::notify::push(&nc, title, body, &payload, None).await {
        return true;
    }
    // Rust 가 못 보내면 (앱 푸시만 설정 등) Python 의 FCMService.send 로
    let mut b = json!({"title": title, "body": body, "type": payload["type"]});
    if let Some(r) = payload.get("rule") {
        b["rule"] = r.clone();
    }
    crate::notify::push_json(&s.http, &py, &b, 30).await
}

/// POST /api/guidelines/test - 규칙 하나(또는 무작위 지침)를 미리 보내 봄
pub async fn guidelines_test(State(s): State<Shared>, body: Option<Json<Value>>) -> Response {
    let body = body.map(|b| b.0).unwrap_or(Value::Null);
    let Ok(st) = crate::settings::get(&s.data) else { return no_set() };
    let key = body.get("key").filter(|v| crate::pyfmt::truthy(Some(v))).cloned();
    let rules = st["guidelines"].get("rules").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({}));
    if !rules.is_object() {
        return no(StatusCode::CONFLICT);
    }
    let r = match &key { Some(Value::String(k)) => rules.get(k).cloned(), Some(_) => return no(StatusCode::CONFLICT), None => None };
    if r.as_ref().map(|x| !x.is_object() && !x.is_null()).unwrap_or(false) {
        return no(StatusCode::CONFLICT);
    }
    let items: Vec<String> = match st["guidelines"].get("items") {
        Some(Value::Array(a)) if !a.is_empty() => match a.iter().map(|x| x.as_str().map(String::from)).collect::<Option<Vec<_>>>() { Some(v) => v, None => return no(StatusCode::CONFLICT) },
        _ => vec!["(지침 목록이 비어 있습니다)".into()],
    };
    let cr = r.clone().filter(|x| crate::pyfmt::truthy(Some(x))).or_else(|| rules.get("random_items").cloned()).filter(|x| crate::pyfmt::truthy(Some(x))).unwrap_or(json!({}));
    if !cr.is_object() {
        return no(StatusCode::CONFLICT);
    }
    let n = match cr.get("count").cloned().unwrap_or(json!(1)) { v => match crate::pyfmt::int(&v) { Some(Ok(i)) => i.max(1), _ => 1 } };
    let text = match r.as_ref().and_then(|x| x.get("text")).filter(|v| crate::pyfmt::truthy(Some(v))) {
        Some(Value::String(t)) => t.clone(),
        Some(_) => return no(StatusCode::CONFLICT),
        None => sample(&items, n as usize).iter().map(|x| format!("□ {x}")).collect::<Vec<_>>().join("\n"),
    };
    let want = key.as_ref().and_then(|k| k.as_str()).unwrap_or("random_items");
    let label = consts()["guide_rules"].as_array().and_then(|a| a.iter().find(|x| x["key"].as_str() == Some(want))).and_then(|x| x["label"].as_str()).unwrap_or("지침").to_string();
    let bodyt = format!("{}\n\n(관리 화면에서 보낸 미리보기 · {label})", text.trim_matches(crate::tgset::py_space));
    if !push(&s, "📌 트레이딩 지침", &bodyt, json!({"type": "guideline"})).await && !crate::nopy() {
        return no(StatusCode::CONFLICT);                // Python 도 보내기 실패는 넘기고 ok
    }
    Json(json!({"ok": true})).into_response()
}

// ── 알림 중요도 · 알림방 ──

fn valid_chat(v: &str) -> bool {
    let v = v.trim();
    if v.is_empty() {
        return true;
    }
    let d = v.strip_prefix('-').unwrap_or(v);
    if d.chars().all(|c| c.is_ascii_digit()) && (5..=20).contains(&d.len()) {
        return true;
    }
    if let Some(u) = v.strip_prefix('@') {
        return (5..=32).contains(&u.len()) && u.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    }
    false
}

fn local_save(s: &Shared, body: Value) -> Result<(), Response> {
    match crate::saves::local(&s.data, &body) {
        crate::saves::Saved::Ok(_) => Ok(()),
        crate::saves::Saved::Bad(m) => Err(bad(&m)),
        crate::saves::Saved::Py => Err(no(StatusCode::CONFLICT)),
    }
}

/// PUT /api/alerts
pub async fn alerts_put(State(s): State<Shared>, Json(body): Json<Value>) -> Response {
    let Value::Object(b) = &body else { return no(StatusCode::CONFLICT) };
    let k = consts();
    let Ok(st) = crate::settings::get(&s.data) else { return no_set() };
    let pystr = |v: Option<&Value>| -> Option<String> { match v { Some(x) if crate::pyfmt::truthy(Some(x)) => match x { Value::Array(_) | Value::Object(_) => None, _ => Some(crate::settings::py_str(x)) }, _ => Some(String::new()) } };
    // 0. 잘못된 값이 하나라도 있으면 아무것도 안 바꾸고 Python 에게 (Python 은 앞부분을 저장한 뒤 400)
    if let Some(Value::Object(rm)) = b.get("rooms") {
        for (rk, rv) in rm {
            if k["room_names"].get(rk).is_some() && !pystr(Some(rv)).map(|v| valid_chat(&v)).unwrap_or(false) {
                return no(StatusCode::CONFLICT);
            }
        }
    }
    if let Some(Value::Array(xs_in)) = b.get("rooms_extra") {
        for x in xs_in.iter().take(k["extra_max"].as_u64().unwrap_or(5) as usize) {
            let Value::Object(x) = x else { continue };
            let (Some(name), Some(v)) = (pystr(x.get("name")), pystr(x.get("chat"))) else { return no(StatusCode::CONFLICT) };
            if !name.trim().is_empty() && !valid_chat(&v) {
                return no(StatusCode::CONFLICT);
            }
        }
    }
    for (kk, lo, hi) in [("repeat_min", 1, 60), ("repeat_max", 0, 20)] {
        if let Some(v) = b.get(kk) {
            match crate::pyfmt::int(v) {
                Some(Ok(i)) if (lo..=hi).contains(&i) => {}
                _ => return no(StatusCode::CONFLICT),
            }
        }
    }
    // 1. 정해진 방 chat id
    if let Some(Value::Object(rm)) = b.get("rooms") {
        for (rk, rv) in rm {
            let Some(v) = pystr(Some(rv)) else { return no(StatusCode::CONFLICT) };
            let v = v.trim().to_string();
            let Some(nm) = k["room_names"].get(rk) else { continue };
            if !valid_chat(&v) {
                return bad(&format!("{} chat id 모양이 아닙니다 (그룹이면 -100 으로 시작하는 숫자)", nm.as_str().unwrap_or("")));
            }
            let Ok(cur) = crate::settings::get(&s.data) else { return no_set() };
            let now = if rk == "reason" { cur.get("reason_room").and_then(|r| r.get("chat_id")) } else { cur.get("rooms").and_then(|r| r.get(rk)) };
            let now = match now { Some(x) if crate::pyfmt::truthy(Some(x)) => crate::settings::py_str(x).trim().to_string(), _ => String::new() };
            if v != now {
                if let Err(r) = local_save(&s, json!({"mod": "room_chat", "name": rk, "chat": v})) {
                    return r;
                }
            }
        }
    }
    // 2. 내가 만든 방
    if let Some(Value::Array(xs_in)) = b.get("rooms_extra") {
        let max = k["extra_max"].as_u64().unwrap_or(5) as usize;
        let mut xs: Vec<Value> = vec![];
        let mut used: Vec<String> = vec![];
        for x in xs_in.iter().take(max) {
            let Value::Object(x) = x else { continue };
            let (Some(name), Some(v)) = (pystr(x.get("name")), pystr(x.get("chat"))) else { return no(StatusCode::CONFLICT) };
            let name: String = name.trim().chars().take(20).collect();
            let v = v.trim().to_string();
            if name.is_empty() {
                continue;
            }
            if !valid_chat(&v) {
                return bad(&format!("'{name}' chat id 모양이 아닙니다 (그룹이면 -100 으로 시작하는 숫자)"));
            }
            let Some(mut key) = pystr(x.get("key")) else { return no(StatusCode::CONFLICT) };
            if !key.starts_with('x') || used.contains(&key) {
                let mut n = 1;
                while used.contains(&format!("x{n}")) || xs_in.iter().any(|y| y.is_object() && y.get("key").map(crate::settings::py_str) == Some(format!("x{n}"))) {
                    n += 1;
                }
                key = format!("x{n}");
            }
            used.push(key.clone());
            xs.push(json!({"key": key, "name": name, "chat": v}));
        }
        let Ok(cur) = crate::settings::get(&s.data) else { return no_set() };
        let Some(old) = crate::saves::extras(&cur) else { return no(StatusCode::CONFLICT) };
        let gone: Vec<String> = old.into_iter().map(|x| x.0).filter(|x| !used.contains(x)).collect();
        if let Err(r) = upd(&s, &json!({"rooms_extra": xs.into_iter().take(max).collect::<Vec<_>>()})) {
            return r;
        }
        if !gone.is_empty() {
            let Ok(cur) = crate::settings::get(&s.data) else { return no_set() };
            let Some(rt) = crate::saves::routes(&cur) else { return no(StatusCode::CONFLICT) };
            let p: serde_json::Map<String, Value> = rt.into_iter().filter(|(_, v)| v.as_str().map(|x| gone.iter().any(|g| g == x)).unwrap_or(false)).map(|(k, _)| (k, Value::Null)).collect();
            if let Err(r) = local_save(&s, json!({"mod": "room_route", "patch": p})) {
                return r;
            }
        }
    }
    // 3. 알림마다 보낼 방
    if let Some(Value::Object(rt)) = b.get("routes") {
        let cats: Vec<&str> = k["categories"].as_array().map(|a| a.iter().filter_map(|c| c[0].as_str()).collect()).unwrap_or_default();
        let mut p = serde_json::Map::new();
        for (rk, rv) in rt {
            if !cats.contains(&rk.as_str()) {
                continue;
            }
            let dflt = k["kind_room"].get(rk).cloned().unwrap_or(json!("main"));
            let empty = matches!(rv, Value::Null) || rv.as_str() == Some("") || *rv == dflt;
            p.insert(rk.clone(), if empty { Value::Null } else { rv.clone() });
        }
        if let Err(r) = local_save(&s, json!({"mod": "room_route", "patch": p})) {
            return r;
        }
    }
    // 4. 중요도 · 긴급방 · 다시 알림
    let mut patch = serde_json::Map::new();
    if let Some(Value::Object(lv)) = b.get("levels") {
        patch.insert("levels".into(), Value::Object(lv.clone()));
    }
    if b.contains_key("urgent_chat_id") {
        let Some(u) = pystr(b.get("urgent_chat_id")) else { return no(StatusCode::CONFLICT) };
        patch.insert("urgent_chat_id".into(), json!(u.trim()));
    }
    for (kk, lo, hi) in [("repeat_min", 1, 60), ("repeat_max", 0, 20)] {
        if let Some(v) = b.get(kk) {
            let i = match crate::pyfmt::int(v) { Some(Ok(i)) => i, Some(Err(())) => return bad(&format!("{kk} 는 숫자여야 합니다.")), None => return no(StatusCode::CONFLICT) };
            if !(lo..=hi).contains(&i) {
                return bad(&format!("{}는 {lo}~{hi} 사이여야 합니다.", if kk == "repeat_min" { "다시 알림 간격" } else { "다시 알림 횟수" }));
            }
            patch.insert(kk.into(), json!(i));
        }
    }
    let _ = st;
    if let Err(r) = local_save(&s, json!({"mod": "alerts", "patch": patch})) {
        return r;
    }
    alerts(State(s)).await
}

/// POST /api/alerts/test
pub async fn alerts_test(State(s): State<Shared>, body: Option<Json<Value>>) -> Response {
    let body = body.map(|b| b.0).unwrap_or(Value::Null);
    let lv = match body.get("level") { None => "urgent".to_string(), Some(Value::String(x)) => x.clone(), Some(Value::Array(_) | Value::Object(_)) => return no(StatusCode::CONFLICT), Some(_) => return bad("level") };
    let k = consts();
    let Some(kr) = k["alert_level_kr"].get(&lv).and_then(|v| v.as_str()) else { return bad("level") };
    let body_t = format!("이렇게 보입니다.{}", if lv == "urgent" { " [✅ 확인] 을 누르면 다시 알림이 멈춥니다." } else { "" });
    let py = crate::py_base();
    let nc = crate::notify::Ctx { data: &s.data, http: &s.http, py: &py };
    if !crate::notify::tg_send(&nc, &format!("알림 중요도 시험 · {kr}"), &body_t, &format!("__test_{lv}")).await {
        if !crate::nopy() {
            return no(StatusCode::CONFLICT);
        }
        println!("[admin] 알림 중요도 시험 - 텔레그램으로 못 보냄");   // Python 도 보내기 실패는 넘기고 ok
    }
    Json(json!({"ok": true})).into_response()
}


// ── 바깥 접속 · 관리 화면 원격 접속 (services/access_service.py · admin_remote.py) ──

/// 이 PC 의 IP 들 (Windows: PowerShell · 그 밖은 없음)
fn my_ips() -> Vec<String> {
    if !cfg!(windows) {
        return vec![];
    }
    let mut c = std::process::Command::new("powershell");
    c.args(["-NoProfile", "-NonInteractive", "-Command", "Get-NetIPAddress | ForEach-Object { $_.IPAddress }"]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    match c.output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).lines().map(|l| l.trim().split('%').next().unwrap_or("").to_string()).filter(|l| !l.is_empty()).collect(),
        Err(_) => vec![],
    }
}

fn in_net(ip: &str, nets: &[&str]) -> bool {
    let Ok(a) = ip.parse::<std::net::IpAddr>() else { return false };
    nets.iter().any(|n| {
        let (base, bits) = n.split_once('/').unwrap();
        let bits: u32 = bits.parse().unwrap();
        match (a, base.parse::<std::net::IpAddr>().unwrap()) {
            (std::net::IpAddr::V4(x), std::net::IpAddr::V4(y)) => bits == 0 || (u32::from(x) >> (32 - bits)) == (u32::from(y) >> (32 - bits)),
            (std::net::IpAddr::V6(x), std::net::IpAddr::V6(y)) => bits == 0 || (u128::from(x) >> (128 - bits)) == (u128::from(y) >> (128 - bits)),
            _ => false,
        }
    })
}

const TS_NETS: [&str; 2] = ["100.64.0.0/10", "fd7a:115c:a1e0::/48"];
const LAN_NETS: [&str; 5] = ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "fe80::/10", "fc00::/7"];

fn tailscale_ips() -> Vec<String> {
    let mut v: Vec<String> = my_ips().into_iter().filter(|ip| in_net(ip, &TS_NETS)).collect();
    v.sort();
    v.dedup();
    v.sort_by(|a, b| (a.contains(':'), a).cmp(&(b.contains(':'), b)));
    v
}

fn lan_ips() -> Vec<String> {
    let mut v: Vec<String> = my_ips().into_iter().filter(|ip| !ip.contains(':') && in_net(ip, &LAN_NETS)).collect();
    v.sort();
    v.dedup();
    v
}

fn env_port(s: &Shared, k: &str, d: i64) -> Result<i64, ()> {
    let root = s.data.parent().unwrap_or(&s.data).to_path_buf();
    let v = std::env::var(k).ok().filter(|x| !x.is_empty()).unwrap_or_else(|| crate::wallets::env_or_dotenv(&root, k));
    if v.is_empty() { Ok(d) } else { v.trim().parse::<i64>().map_err(|_| ()) }
}

/// cfg: (mode|enabled, password_hash, session_days)
fn sec_cfg(st: &Value, which: &str) -> Result<(Value, String, i64), ()> {
    let a = match st.get(which) { Some(Value::Object(m)) => m.clone(), None | Some(Value::Null) => serde_json::Map::new(), Some(v) if !crate::pyfmt::truthy(Some(v)) => serde_json::Map::new(), _ => return Err(()) };
    let first = if which == "access" {
        match a.get("mode") { Some(v) if crate::pyfmt::truthy(Some(v)) => v.clone(), _ => json!("open") }
    } else {
        json!(crate::pyfmt::truthy(a.get("enabled")))
    };
    let ph = match a.get("password_hash") { Some(Value::String(x)) => x.clone(), Some(v) if !crate::pyfmt::truthy(Some(v)) => String::new(), None => String::new(), _ => return Err(()) };
    let sd = match a.get("session_days") { Some(v) if crate::pyfmt::truthy(Some(v)) => match crate::pyfmt::int(v) { Some(Ok(i)) => i, _ => return Err(()) }, _ => if which == "access" { 30 } else { 7 } };
    Ok((first, ph, sd))
}

/// 관리 화면 상태를 Rust 가 직접 (data/rust_acct.on - 계좌 MT5 · 워커를 Rust 가 켤 때) - internal_router.admin_runtime_state 와 같은 모양
async fn runtime_local(s: &Shared) -> Option<Value> {
    let workers = crate::acct::workers(&s.http).await.unwrap_or_default();
    let (starting, errors) = crate::acct::state();
    let started = crate::acct::started_at();
    let s2 = s.clone();
    let ids: Vec<i64> = tokio::task::spawn_blocking(move || -> Option<Vec<i64>> {
        let c = db_open(&s2)?;
        let mut q = c.prepare("SELECT id FROM accounts").ok()?;
        let v = q.query_map([], |r| r.get(0)).ok()?.collect::<Result<Vec<i64>, _>>().ok()?;
        Some(v)
    }).await.ok().flatten()?;
    let mut all: std::collections::BTreeSet<String> = workers.keys().cloned().collect();
    all.extend(starting.iter().map(|x| x.to_string()));
    all.extend(errors.iter().map(|x| x.0.to_string()));
    all.extend(ids.iter().map(|x| x.to_string()));
    let ea: serde_json::Map<String, Value> = all.iter().filter_map(|k| k.parse::<i64>().ok().map(|i| (k.clone(), crate::ea::state(&s.data, i, started)))).collect();
    let st = crate::settings::get(&s.data).ok()?;
    let root = s.data.parent().unwrap_or(&s.data).to_path_buf();
    let tok = st["telegram"].get("bot_token").and_then(|v| v.as_str()).filter(|x| !x.trim().is_empty()).map(String::from)
        .unwrap_or_else(|| std::env::var("TELEGRAM_BOT_TOKEN").ok().filter(|x| !x.is_empty()).unwrap_or_else(|| crate::wallets::env_or_dotenv(&root, "TELEGRAM_BOT_TOKEN")));
    let chat = match st["telegram"].get("chat_id") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::settings::py_str(v), _ => std::env::var("TELEGRAM_CHAT_ID").ok().filter(|x| !x.is_empty()).unwrap_or_else(|| crate::wallets::env_or_dotenv(&root, "TELEGRAM_CHAT_ID")) };
    // 버전 (admin_router._version) - 배포판이면 release.json · 아니면 개발판
    let info = release_info(s)?;
    let mut version = match &info { Some(i) => json!({"version": i["version"], "label": format!("v{}", i["version"].as_str().unwrap_or("")), "release": true}), None => json!({"version": null, "label": "개발판", "release": false}) };
    let ust = match read_json(&s.data.join("update").join("state.json")) { Some(Value::Object(m)) => m, _ => serde_json::Map::new() };
    let lv = ust.get("latest").and_then(|l| l.get("version")).and_then(|v| v.as_str()).map(String::from);
    let available = match (&info, &lv) { (Some(i), Some(l)) => i["version"].as_str().map(|c| ver(l) > ver(c)).unwrap_or(false), _ => false };
    version["update_available"] = json!(available);
    version["latest"] = if available { json!(lv) } else { Value::Null };
    let mut us = json!({"checking": false, "downloading": false, "error": null, "progress": null});
    if s.data.join("rust_update.on").exists() {
        if let Some(Value::Object(rs)) = read_json(&s.data.join("update").join("rust_status.json")) {
            for k in ["checking", "downloading", "error", "progress"] {
                if let Some(v) = rs.get(k) {
                    us[k] = v.clone();
                }
            }
        }
    }
    let admin_port = std::env::var("ADMIN_PORT").ok().and_then(|x| x.parse::<i64>().ok()).unwrap_or(8100);
    let remote = crate::pyfmt::truthy(st.get("admin_remote").and_then(|a| a.get("enabled")));
    Some(json!({
        "running": Value::Object(workers), "starting": starting, "start_errors": errors.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<serde_json::Map<String, Value>>(),
        "started_at": started, "ea": ea,
        "web_app": {"port": env_port(s, "TRADEROS_PORT", 8000).ok()?, "path": "/app/"}, "telegram_enabled": !tok.trim().is_empty() && !chat.trim().is_empty(),
        "version": version, "update_status": us, "recent_chats": crate::tg::recent(), "tg_status": crate::tg::status(),
        "listening": if crate::adminport::on(&s.data) { if remote { "0.0.0.0" } else { "127.0.0.1" } } else { "127.0.0.1" }, "admin_port": admin_port,
        "can_start": true, "can_restart": true, "terminal_dir_for": true,
    }))
}

async fn runtime_state(s: &Shared) -> Option<Value> {
    if crate::acct::on(&s.data) {
        return runtime_local(s).await;
    }
    if crate::nopy() {
        return None;                                   // Python 없이 켬 - 물어볼 곳이 없음
    }
    let r = s.http.get(format!("{}/internal/admin-runtime-state", crate::py_base())).timeout(std::time::Duration::from_secs(5)).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    r.json().await.ok()
}

fn access_out(s: &Shared) -> Result<Value, ()> {
    let st = crate::settings::get(&s.data).map_err(|_| ())?;
    let (mode, ph, sd) = sec_cfg(&st, "access")?;
    Ok(json!({"mode": mode, "has_password": !ph.is_empty(), "session_days": sd, "tailscale_ips": tailscale_ips(), "port": env_port(s, "TRADEROS_PORT", 8000)?}))
}

/// GET /api/access
pub async fn access_get(State(s): State<Shared>) -> Response {
    let s2 = s.clone();
    match tokio::task::spawn_blocking(move || access_out(&s2)).await {
        Ok(Ok(v)) => Json(v).into_response(),
        _ => no(StatusCode::CONFLICT),
    }
}

async fn admin_remote_out(s: &Shared) -> Result<Value, ()> {
    let st = crate::settings::get(&s.data).map_err(|_| ())?;
    let (en, ph, sd) = sec_cfg(&st, "admin_remote")?;
    let rt = runtime_state(s).await.ok_or(())?;
    let mp = env_port(s, "TRADEROS_PORT", 8000)?;
    let (lan, ts) = tokio::task::spawn_blocking(|| (lan_ips(), tailscale_ips())).await.map_err(|_| ())?;
    Ok(json!({"enabled": en, "has_password": !ph.is_empty(), "session_days": sd, "listening": rt["listening"], "port": rt["admin_port"],
              "main_port": mp, "lan_ips": lan, "tailscale_ips": ts}))
}

/// GET /api/admin-remote
pub async fn admin_remote_get(State(s): State<Shared>) -> Response {
    match admin_remote_out(&s).await {
        Ok(v) => Json(v).into_response(),
        Err(()) => no(StatusCode::CONFLICT),
    }
}

/// pbkdf2-sha256 (Python hashlib.pbkdf2_hmac, 길이 32)
pub(crate) fn pbkdf2(pw: &[u8], salt: &[u8], rounds: u32) -> [u8; 32] {
    use hmac::{Hmac, Mac};
    type H = Hmac<sha2::Sha256>;
    let mut m = <H as Mac>::new_from_slice(pw).unwrap();
    m.update(salt);
    m.update(&1u32.to_be_bytes());
    let mut u: [u8; 32] = m.finalize().into_bytes().into();
    let mut t = u;
    for _ in 1..rounds {
        let mut m = <H as Mac>::new_from_slice(pw).unwrap();
        m.update(&u);
        u = m.finalize().into_bytes().into();
        for i in 0..32 {
            t[i] ^= u[i];
        }
    }
    t
}

fn hash_password(pw: &str) -> Option<String> {
    use base64::Engine;
    let mut salt = [0u8; 16];
    getrandom::getrandom(&mut salt).ok()?;
    let dk = pbkdf2(pw.as_bytes(), &salt, 200_000);
    let e = base64::engine::general_purpose::STANDARD;
    Some(format!("pbkdf2$200000${}${}", e.encode(salt), e.encode(dk)))
}

/// 로그인 키 바꾸기 (모든 로그인 풀림) - data/session.key · admin_session.key
fn rotate_key(s: &Shared, name: &str) -> bool {
    let mut k = [0u8; 32];
    if getrandom::getrandom(&mut k).is_err() {
        return false;
    }
    let p = s.data.join(name);
    let tmp = s.data.join(format!("{name}.tmp"));
    std::fs::write(&tmp, k).is_ok() && std::fs::rename(&tmp, &p).is_ok()
}

/// access · admin-remote 바꾸기 몸통 {first: mode|enabled, password, session_days, logout_all}
fn sec_put(s: &Shared, which: &str, body: &Value) -> Result<(), Response> {
    let Value::Object(b) = body else { return Err(no(StatusCode::CONFLICT)) };
    let (fk, keyfile, short_msg) = if which == "access" { ("mode", "session.key", "비밀번호는 8자 이상으로 정하세요.") } else { ("enabled", "admin_session.key", "관리자 비밀번호는 8자 이상으로 정하세요.") };
    // pydantic 모양 확인 (다르면 Python 이 422)
    let first = b.get(fk).cloned().unwrap_or(Value::Null);
    let ok_first = if which == "access" { first.is_null() || first.is_string() } else { first.is_null() || first.is_boolean() };
    let pw = b.get("password").cloned().unwrap_or(Value::Null);
    let sd = b.get("session_days").cloned().unwrap_or(Value::Null);
    let lo = b.get("logout_all").cloned().unwrap_or(json!(false));
    if !ok_first || !(pw.is_null() || pw.is_string()) || !(sd.is_null() || sd.is_i64()) || !lo.is_boolean() {
        return Err(no(StatusCode::CONFLICT));
    }
    if let Some(p) = pw.as_str().filter(|p| !p.is_empty()) {
        if p.chars().count() < 8 {
            return Err(bad(short_msg));
        }
        let h = hash_password(p).ok_or_else(|| no(StatusCode::CONFLICT))?;
        upd(s, &json!({ which: {"password_hash": h} }))?;
        if !rotate_key(s, keyfile) {
            return Err(no(StatusCode::CONFLICT));
        }
    }
    let mut patch = serde_json::Map::new();
    if !first.is_null() {
        patch.insert(fk.into(), first);
    }
    if !sd.is_null() {
        patch.insert("session_days".into(), sd);
    }
    if !patch.is_empty() {
        upd(s, &json!({ which: patch }))?;
    }
    if lo.as_bool() == Some(true) && !rotate_key(s, keyfile) {
        return Err(no(StatusCode::CONFLICT));
    }
    Ok(())
}

/// PUT /api/access
pub async fn access_put(State(s): State<Shared>, Json(body): Json<Value>) -> Response {
    let s2 = s.clone();
    match tokio::task::spawn_blocking(move || sec_put(&s2, "access", &body)).await {
        Ok(Ok(())) => access_get(State(s)).await,
        Ok(Err(r)) => r,
        Err(_) => no(StatusCode::CONFLICT),
    }
}

/// PUT /api/admin-remote - 바꾼 뒤 관리 서버를 다시 엶 (Python)
pub async fn admin_remote_put(State(s): State<Shared>, Json(body): Json<Value>) -> Response {
    if runtime_state(&s).await.is_none() {
        return no(StatusCode::CONFLICT);
    }
    let s2 = s.clone();
    match tokio::task::spawn_blocking(move || sec_put(&s2, "admin_remote", &body)).await {
        Ok(Ok(())) => {}
        Ok(Err(r)) => return r,
        Err(_) => return no(StatusCode::CONFLICT),
    }
    if !crate::nopy() { let _ = s.http.post(format!("{}/internal/admin-rebind", crate::py_base())).timeout(std::time::Duration::from_secs(5)).send().await; }
    let Ok(mut out) = admin_remote_out(&s).await else { return Json(json!({"ok": true})).into_response() };
    out["listening"] = if out["enabled"].as_bool() == Some(true) { json!("0.0.0.0") } else { json!("127.0.0.1") };
    Json(out).into_response()
}

// ══ 확인 문구 · 계좌 ═════════════════════════════════════════════════

fn db_open(s: &Shared) -> Option<rusqlite::Connection> {
    let c = rusqlite::Connection::open(s.data.join("traderos.db")).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(10)).ok()?;
    Some(c)
}

fn py_split_join(t: &str) -> String {
    t.split(crate::tgset::py_space).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ")
}

/// guidelines.add_texts_to_items - 지침 목록 끝에 (이미 있으면 건너뜀 · 100개까지)
pub(crate) fn add_texts_pub(s: &Shared, texts: &[(String, Option<i64>)]) -> Result<Value, ()> {
    add_texts_to_items(s, texts)
}

fn add_texts_to_items(s: &Shared, texts: &[(String, Option<i64>)]) -> Result<Value, ()> {
    add_texts_data(&s.data, texts)
}

/// guidelines.add_texts_to_items - 문구들을 지침 목록 끝에 (텔레그램 /문구 추가 때도 · src/tgphr.rs)
pub(crate) fn add_texts_data(data: &std::path::Path, texts: &[(String, Option<i64>)]) -> Result<Value, ()> {
    let st = crate::settings::get(data).map_err(|_| ())?;
    let mut items: Vec<Value> = match st["guidelines"].get("items") { Some(Value::Array(a)) => a.clone(), Some(v) if crate::pyfmt::truthy(Some(v)) => return Err(()), _ => vec![] };
    let mut new_w = serde_json::Map::new();
    let (mut added, mut skipped) = (0, 0);
    for (raw, w) in texts {
        let t = py_split_join(raw);
        if t.is_empty() || items.contains(&json!(t)) || items.len() >= 100 {
            skipped += 1;
            continue;
        }
        items.push(json!(t));
        if let Some(w) = w.filter(|w| *w > 1) {
            new_w.insert(t.clone(), json!(w));
        }
        added += 1;
    }
    if added > 0 {
        let mut g = json!({"items": items});
        if !new_w.is_empty() {
            g["item_weights"] = Value::Object(new_w);
        }
        crate::settings::update(data, &json!({"guidelines": g}), false, None).map_err(|_| ())?;
    }
    Ok(json!({"added": added, "skipped": skipped}))
}

/// PATCH /api/phrases/{id} {weight}
pub async fn phrase_weight(State(s): State<Shared>, AxPath(id): AxPath<i64>, Json(body): Json<Value>) -> Response {
    let Value::Object(b) = &body else { return no(StatusCode::CONFLICT) };
    let w = match b.get("weight") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => match crate::pyfmt::int(v) { Some(Ok(i)) => i.clamp(1, 5), Some(Err(())) => 1, None => return no(StatusCode::CONFLICT) },
        _ => 1,
    };
    let r = tokio::task::spawn_blocking(move || -> Option<bool> {
        let c = db_open(&s)?;
        let act: Option<bool> = c.query_row("SELECT is_active FROM trade_lock_phrases WHERE id = ?", [id], |r| r.get(0)).ok();
        if act != Some(true) {
            return Some(false);
        }
        let wv: Option<i64> = if w == 1 { None } else { Some(w) };
        c.execute("UPDATE trade_lock_phrases SET weight = ? WHERE id = ?", rusqlite::params![wv, id]).ok()?;
        Some(true)
    }).await;
    match r {
        Ok(Some(true)) => Json(json!({"id": id, "weight": w})).into_response(),
        _ => no(StatusCode::CONFLICT),
    }
}

/// POST /api/phrases {phrase, phrase_type}
pub async fn phrase_add(State(s): State<Shared>, Json(body): Json<Value>) -> Response {
    let Value::Object(b) = &body else { return no(StatusCode::CONFLICT) };
    let Some(Value::String(raw)) = b.get("phrase") else { return no(StatusCode::CONFLICT) };
    let ptype = match b.get("phrase_type") { None => "checkin".to_string(), Some(Value::String(t)) => t.clone(), _ => return no(StatusCode::CONFLICT) };
    let phrase = raw.trim_matches(crate::tgset::py_space).to_string();
    if phrase.is_empty() {
        return no(StatusCode::CONFLICT);
    }
    let Ok(st) = crate::settings::get(&s.data) else { return no_set() };
    if ptype == "session:event" {
    } else if let Some(sid) = ptype.strip_prefix("session:") {
        let Some(ss) = st["lock"]["sessions"].as_array() else { return no(StatusCode::CONFLICT) };
        if !ss.iter().any(|x| x.get("id").and_then(|v| v.as_str()) == Some(sid)) {
            return no(StatusCode::CONFLICT);
        }
    } else if !["checkin", "consec_loss", "session"].contains(&ptype.as_str()) {
        return no(StatusCode::CONFLICT);
    }
    let (s2, ph, pt) = (s.clone(), phrase.clone(), ptype.clone());
    let r = tokio::task::spawn_blocking(move || -> Option<Option<i64>> {
        let c = db_open(&s2)?;
        let ex: Option<(i64, bool, String)> = c.query_row("SELECT id, is_active, phrase_type FROM trade_lock_phrases WHERE phrase = ?", [&ph], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok();
        match ex {
            Some((_, true, t)) if t == pt => Some(None),
            Some((id, _, _)) => {
                c.execute("UPDATE trade_lock_phrases SET is_active = 1, phrase_type = ? WHERE id = ?", rusqlite::params![pt, id]).ok()?;
                Some(Some(id))
            }
            None => {
                c.execute("INSERT INTO trade_lock_phrases (phrase, phrase_type, is_active, created_at) VALUES (?, ?, 1, CURRENT_TIMESTAMP)", rusqlite::params![ph, pt]).ok()?;
                Some(Some(c.last_insert_rowid()))
            }
        }
    }).await;
    let id = match r { Ok(Some(Some(id))) => id, _ => return no(StatusCode::CONFLICT) };
    if ptype == "checkin" && crate::pyfmt::truthy(st["guidelines"].get("sync_phrases")) {
        let (s3, ph) = (s.clone(), phrase.clone());
        let _ = tokio::task::spawn_blocking(move || add_texts_to_items(&s3, &[(ph, None)])).await;
    }
    Json(json!({"id": id, "phrase": phrase, "phrase_type": ptype})).into_response()
}

/// POST /api/phrases/to-guidelines
pub async fn phrases_to_guidelines(State(s): State<Shared>) -> Response {
    let r = tokio::task::spawn_blocking(move || -> Option<Value> {
        let c = db_open(&s)?;
        let mut q = c.prepare("SELECT phrase, weight FROM trade_lock_phrases WHERE is_active = 1 AND phrase_type = 'checkin' ORDER BY id").ok()?;
        let rows: Vec<(String, Option<i64>)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<Result<_, _>>().ok()?;
        // {p: w} - 같은 문구가 없으니 그대로
        add_texts_to_items(&s, &rows).ok()
    }).await;
    match r {
        Ok(Some(v)) => Json(v).into_response(),
        _ => no(StatusCode::CONFLICT),
    }
}

/// POST /api/phrases/defaults {phrase_type, replace}
pub async fn phrase_defaults_put(State(s): State<Shared>, Json(body): Json<Value>) -> Response {
    let Value::Object(b) = &body else { return no(StatusCode::CONFLICT) };
    let Some(Value::String(pt)) = b.get("phrase_type") else { return no(StatusCode::CONFLICT) };
    let replace = match b.get("replace") { None => false, Some(Value::Bool(x)) => *x, _ => return no(StatusCode::CONFLICT) };
    let Some(defs) = consts()["default_phrases"].get(pt).and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>()) else { return no(StatusCode::CONFLICT) };
    let pt = pt.clone();
    let r = tokio::task::spawn_blocking(move || -> Option<(i64, i64)> {
        let mut c = db_open(&s)?;
        let tx = c.transaction().ok()?;
        let (mut removed, mut added) = (0, 0);
        if replace {
            let rows: Vec<(i64, String)> = {
                let mut q = tx.prepare("SELECT id, phrase FROM trade_lock_phrases WHERE phrase_type = ? AND is_active = 1").ok()?;
                let v = q.query_map([&pt], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<Result<_, _>>().ok()?;
                v
            };
            for (id, p) in rows {
                if !defs.contains(&p) {
                    tx.execute("UPDATE trade_lock_phrases SET is_active = 0 WHERE id = ?", [id]).ok()?;
                    removed += 1;
                }
            }
        }
        for text in &defs {
            let row: Option<(i64, bool, String)> = tx.query_row("SELECT id, is_active, phrase_type FROM trade_lock_phrases WHERE phrase = ?", [text], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok();
            match row {
                None => {
                    tx.execute("INSERT INTO trade_lock_phrases (phrase, phrase_type, is_active, created_at) VALUES (?, ?, 1, CURRENT_TIMESTAMP)", rusqlite::params![text, pt]).ok()?;
                    added += 1;
                }
                Some((id, act, t)) if !act || t != pt => {
                    if act && !replace {
                        continue;
                    }
                    tx.execute("UPDATE trade_lock_phrases SET is_active = 1, phrase_type = ? WHERE id = ?", rusqlite::params![pt, id]).ok()?;
                    added += 1;
                }
                _ => {}
            }
        }
        tx.commit().ok()?;
        Some((added, removed))
    }).await;
    match r {
        Ok(Some((a, rm))) => Json(json!({"added": a, "removed": rm})).into_response(),
        _ => no(StatusCode::CONFLICT),
    }
}

/// DELETE /api/phrases/{id} - 비활성화
pub async fn phrase_delete(State(s): State<Shared>, AxPath(id): AxPath<i64>) -> Response {
    let r = tokio::task::spawn_blocking(move || -> Option<usize> {
        let c = db_open(&s)?;
        c.execute("UPDATE trade_lock_phrases SET is_active = 0 WHERE id = ?", [id]).ok()
    }).await;
    match r {
        Ok(Some(n)) if n > 0 => Json(json!({"deleted": true})).into_response(),
        Ok(Some(_)) if crate::nopy() => (StatusCode::NOT_FOUND, Json(json!({"detail": "문구를 찾을 수 없습니다."}))).into_response(),
        _ => no(StatusCode::CONFLICT),
    }
}

// ── 계좌 ──

struct Acc {
    id: i64,
    number: Option<String>,
    pw: Option<String>,
    broker: Option<(String, Option<String>)>,
    is_default: bool,
    lock_enabled: bool,
    archived: bool,
    label: Option<String>,
}

fn load_acc(c: &rusqlite::Connection, id: i64) -> Option<Acc> {
    c.query_row("SELECT a.id, a.account_number, a.password_encrypted, a.is_default, a.lock_enabled, a.archived, a.label, b.id, b.name, b.server
                 FROM accounts a LEFT JOIN brokers b ON b.id = a.broker_id WHERE a.id = ?", [id], |r| {
        let bid: Option<i64> = r.get(7)?;
        Ok(Acc { id: r.get(0)?, number: r.get(1)?, pw: r.get(2)?, is_default: r.get(3)?, lock_enabled: r.get(4)?, archived: r.get::<_, Option<bool>>(5)?.unwrap_or(false), label: r.get(6)?,
                 broker: if bid.is_some() { Some((r.get::<_, Option<String>>(8)?.unwrap_or_default(), r.get(9)?)) } else { None } })
    }).ok()
}

/// mt5_login_state(번호, None) - 터미널 폴더 → 데이터 폴더 → common.ini 의 Login
fn login_state(s: &Shared, number: &Option<String>, rt: &Value) -> &'static str {
    if rt["terminal_dir_for"].as_bool() != Some(true) {
        return "unknown";
    }
    let n = number.clone().unwrap_or_else(|| "None".into());
    let td = format!("{}\\{}", crate::mt5::terminal_base(&s.data).to_string_lossy(), n);
    match crate::mt5::find_data_dir(std::path::Path::new(&td), &crate::mt5::terminal_root()) {
        None => "unknown",
        Some(d) => if crate::mt5::has_logged_in(&d) { "ok" } else { "needed" },
    }
}

fn acc_out(s: &Shared, a: &Acc, rt: &Value) -> Value {
    let pw_ok = a.pw.as_deref().filter(|x| !x.is_empty()).map(|t| crate::wallets::fernet_decrypt(&s.data, t).is_some()).unwrap_or(false);
    json!({"id": a.id, "account_number": a.number, "broker": a.broker.as_ref().map(|b| b.0.clone()), "server": a.broker.as_ref().and_then(|b| b.1.clone()),
           "is_default": a.is_default, "lock_enabled": a.lock_enabled, "archived": a.archived, "label": a.label,
           "has_password": a.pw.as_deref().map(|x| !x.is_empty()).unwrap_or(false), "password_ok": pw_ok, "mt5_login": login_state(s, &a.number, rt)})
}

async fn runtime(s: &Shared, aid: i64, action: &str) -> bool {
    if crate::acct::on(&s.data) {
        crate::acct::bg(&s.data, &s.http, aid, action);          // 🧭 Rust 가 직접 (src/acct.rs)
        return true;
    }
    if crate::nopy() {
        return false;
    }
    match s.http.post(format!("{}/internal/admin-runtime", crate::py_base())).json(&json!({"account_id": aid, "action": action})).timeout(std::time::Duration::from_secs(10)).send().await {
        Ok(r) => r.status().is_success(),
        Err(_) => false,
    }
}

fn opt_t<'a>(b: &'a serde_json::Map<String, Value>, k: &str, want: fn(&Value) -> bool) -> Result<Option<&'a Value>, ()> {
    match b.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) if want(v) => Ok(Some(v)),
        _ => Err(()),
    }
}

/// POST /api/accounts
pub async fn account_add(State(s): State<Shared>, Json(body): Json<Value>) -> Response {
    let Value::Object(b) = &body else { return no(StatusCode::CONFLICT) };
    let (Some(Value::String(num)), Some(Value::String(pw)), Some(Value::String(srv))) = (b.get("account_number"), b.get("password"), b.get("server")) else { return no(StatusCode::CONFLICT) };
    let lock_enabled = match b.get("lock_enabled") { None => true, Some(Value::Bool(x)) => *x, _ => return no(StatusCode::CONFLICT) };
    let want_default = match b.get("is_default") { None => false, Some(Value::Bool(x)) => *x, _ => return no(StatusCode::CONFLICT) };
    let number = num.trim_matches(crate::tgset::py_space).to_string();
    let server = srv.trim_matches(crate::tgset::py_space).to_string();
    if number.is_empty() || !number.chars().all(|c| c.is_ascii_digit()) || pw.is_empty() || server.is_empty() {
        return no(StatusCode::CONFLICT);
    }
    let Some(rt) = runtime_state(&s).await else { return no_sv() };
    let Some(enc) = crate::wallets::fernet_encrypt(&s.data, pw) else { return no(StatusCode::CONFLICT) };
    let s2 = s.clone();
    let r = tokio::task::spawn_blocking(move || -> Option<Option<Acc>> {
        let mut c = db_open(&s2)?;
        let tx = c.transaction().ok()?;
        if tx.query_row("SELECT 1 FROM accounts WHERE account_number = ?", [&number], |_| Ok(())).is_ok() {
            return Some(None);
        }
        let bid: i64 = match tx.query_row("SELECT id FROM brokers WHERE server = ?", [&server], |r| r.get(0)) {
            Ok(id) => id,
            Err(_) => {
                let base = match server.split('-').next() { Some(x) if !x.is_empty() => x.to_string(), _ => server.clone() };
                let (mut name, mut n) = (base.clone(), 2);
                while tx.query_row("SELECT 1 FROM brokers WHERE name = ?", [&name], |_| Ok(())).is_ok() {
                    name = format!("{base}{n}");
                    n += 1;
                }
                tx.execute("INSERT INTO brokers (name, server) VALUES (?, ?)", rusqlite::params![name, server]).ok()?;
                tx.last_insert_rowid()
            }
        };
        tx.execute("INSERT INTO accounts (account_number, password_encrypted, broker_id, lock_enabled, is_default, archived) VALUES (?, ?, ?, ?, 0, 0)",
                   rusqlite::params![number, enc, bid, lock_enabled]).ok()?;
        let id = tx.last_insert_rowid();
        let has_def: i64 = tx.query_row("SELECT COUNT(*) FROM accounts WHERE is_default = 1", [], |r| r.get(0)).ok()?;
        if want_default || has_def == 0 {
            tx.execute("UPDATE accounts SET is_default = 0 WHERE id != ?", [id]).ok()?;
            tx.execute("UPDATE accounts SET is_default = 1 WHERE id = ?", [id]).ok()?;
        }
        tx.commit().ok()?;
        Some(load_acc(&c, id))
    }).await;
    let a = match r { Ok(Some(Some(a))) => a, _ => return no(StatusCode::CONFLICT) };
    if a.lock_enabled {
        runtime(&s, a.id, "start").await;
    }
    Json(acc_out(&s, &a, &rt)).into_response()
}

/// PATCH /api/accounts/{id} {label, archived, lock_enabled, is_default, password}
pub async fn account_edit(State(s): State<Shared>, AxPath(id): AxPath<i64>, Json(body): Json<Value>) -> Response {
    let Value::Object(b) = &body else { return no(StatusCode::CONFLICT) };
    let ok = (|| -> Result<_, ()> {
        Ok((opt_t(b, "label", |v| v.is_string())?.and_then(|v| v.as_str()).map(String::from),
            opt_t(b, "archived", |v| v.is_boolean())?.and_then(|v| v.as_bool()),
            opt_t(b, "lock_enabled", |v| v.is_boolean())?.and_then(|v| v.as_bool()),
            opt_t(b, "is_default", |v| v.is_boolean())?.and_then(|v| v.as_bool()),
            opt_t(b, "password", |v| v.is_string())?.and_then(|v| v.as_str()).map(String::from)))
    })();
    let Ok((label, archived, mut lock_en, is_def, pw)) = ok else { return no(StatusCode::CONFLICT) };
    let Some(rt) = runtime_state(&s).await else { return no_sv() };
    let enc = match pw.as_deref().filter(|p| !p.is_empty()) {
        Some(p) => match crate::wallets::fernet_encrypt(&s.data, p) { Some(e) => Some(e), None => return no(StatusCode::CONFLICT) },
        None => None,
    };
    let s2 = s.clone();
    let r = tokio::task::spawn_blocking(move || -> Option<Option<(Acc, &'static str)>> {
        let mut c = db_open(&s2)?;
        let tx = c.transaction().ok()?;
        let Some(a) = load_acc(&tx, id) else { return Some(None) };
        let (mut arch, mut le) = (a.archived, a.lock_enabled);
        let mut todo = "";
        if let Some(l) = &label {
            let t: String = py_split_join(l).chars().take(20).collect();
            tx.execute("UPDATE accounts SET label = ? WHERE id = ?", rusqlite::params![if t.is_empty() { None } else { Some(t) }, id]).ok()?;
        }
        if archived == Some(true) && !a.archived {
            tx.execute("UPDATE accounts SET archived = 1 WHERE id = ?", [id]).ok()?;
            if a.lock_enabled {
                tx.execute("UPDATE accounts SET lock_enabled = 0 WHERE id = ?", [id]).ok()?;
                todo = "stop";
            }
            if a.is_default {
                tx.execute("UPDATE accounts SET is_default = 0 WHERE id = ?", [id]).ok()?;
                if let Ok(o) = tx.query_row::<i64, _, _>("SELECT id FROM accounts WHERE id != ? AND archived = 0 ORDER BY lock_enabled DESC, id LIMIT 1", [id], |r| r.get(0)) {
                    tx.execute("UPDATE accounts SET is_default = 1 WHERE id = ?", [o]).ok()?;
                }
            }
            tx.commit().ok()?;
            return Some(load_acc(&c, id).map(|x| (x, todo)));
        }
        if archived == Some(false) && a.archived {
            arch = false;
        }
        if arch && (is_def == Some(true) || lock_en == Some(true)) {
            return Some(None);                                    // 400 - 아무것도 안 바꿈 (Python 이)
        }
        if !arch && a.archived {
            tx.execute("UPDATE accounts SET archived = 0 WHERE id = ?", [id]).ok()?;
        }
        if let Some(e) = &enc {
            tx.execute("UPDATE accounts SET password_encrypted = ? WHERE id = ?", rusqlite::params![e, id]).ok()?;
        }
        if is_def == Some(true) {
            tx.execute("UPDATE accounts SET is_default = 0 WHERE id != ?", [id]).ok()?;
            tx.execute("UPDATE accounts SET is_default = 1 WHERE id = ?", [id]).ok()?;
            if !le && lock_en.is_none() {
                lock_en = Some(true);
            }
        }
        if let Some(x) = lock_en {
            if x != le {
                tx.execute("UPDATE accounts SET lock_enabled = ? WHERE id = ?", rusqlite::params![x, id]).ok()?;
                le = x;
                todo = if x { "start" } else { "stop" };
            }
        }
        let _ = le;
        tx.commit().ok()?;
        Some(load_acc(&c, id).map(|x| (x, todo)))
    }).await;
    let (a, todo) = match r { Ok(Some(Some(x))) => x, _ => return no(StatusCode::CONFLICT) };
    if !todo.is_empty() {
        runtime(&s, id, todo).await;
    }
    Json(acc_out(&s, &a, &rt)).into_response()
}

/// DELETE /api/accounts/{id} - 거래 기록이 없을 때만
pub async fn account_delete(State(s): State<Shared>, AxPath(id): AxPath<i64>) -> Response {
    if runtime_state(&s).await.is_none() {
        return no(StatusCode::CONFLICT);
    }
    let s2 = s.clone();
    let r = tokio::task::spawn_blocking(move || -> Option<bool> {
        let mut c = db_open(&s2)?;
        let tx = c.transaction().ok()?;
        let def: bool = match tx.query_row("SELECT is_default FROM accounts WHERE id = ?", [id], |r| r.get(0)) { Ok(d) => d, Err(_) => return Some(false) };
        let n: i64 = tx.query_row("SELECT COUNT(*) FROM trades WHERE account_id = ?", [id], |r| r.get(0)).ok()?;
        if n > 0 {
            return Some(false);
        }
        tx.execute("DELETE FROM trade_locks WHERE account_id = ?", [id]).ok()?;
        tx.execute("DELETE FROM accounts WHERE id = ?", [id]).ok()?;
        if def {
            if let Ok(o) = tx.query_row::<i64, _, _>("SELECT id FROM accounts WHERE archived = 0 ORDER BY id LIMIT 1", [], |r| r.get(0)) {
                tx.execute("UPDATE accounts SET is_default = 1 WHERE id = ?", [o]).ok()?;
            }
        }
        tx.commit().ok()?;
        Some(true)
    }).await;
    if !matches!(r, Ok(Some(true))) {
        return no(StatusCode::CONFLICT);
    }
    runtime(&s, id, "stop").await;
    Json(json!({"deleted": true})).into_response()
}

/// POST /api/accounts/{id}/restart-mt5
pub async fn account_restart(State(s): State<Shared>, AxPath(id): AxPath<i64>) -> Response {
    let Some(rt) = runtime_state(&s).await else { return no_sv() };
    if rt["can_restart"].as_bool() != Some(true) || rt["starting"].as_array().map(|a| a.contains(&json!(id))).unwrap_or(true) {
        return no(StatusCode::CONFLICT);
    }
    let s2 = s.clone();
    let le = tokio::task::spawn_blocking(move || db_open(&s2).and_then(|c| load_acc(&c, id)).map(|a| a.lock_enabled)).await.ok().flatten();
    if le != Some(true) {
        return no(StatusCode::CONFLICT);
    }
    if !runtime(&s, id, "restart_terminal").await {
        return no(StatusCode::CONFLICT);
    }
    Json(json!({"ok": true})).into_response()
}

// ── 잠금 풀기 · 손실 한도 (꺼진 채 - data/rust_admin_lock.on 이 있을 때만) ──

fn lock_on(s: &Shared) -> bool {
    s.data.join("rust_admin_lock.on").exists()
}

/// POST /api/accounts/{id}/unlock {phrase} - 확인 문구 (src/lk.rs 와 같은 판단)
pub async fn account_unlock(State(s): State<Shared>, AxPath(id): AxPath<i64>, Json(body): Json<Value>) -> Response {
    if !lock_on(&s) {
        return no(StatusCode::CONFLICT);
    }
    let Some(Value::String(ph)) = body.get("phrase") else { return no(StatusCode::CONFLICT) };
    let s2 = s.clone();
    let num = tokio::task::spawn_blocking(move || db_open(&s2).and_then(|c| load_acc(&c, id)).and_then(|a| a.number)).await.ok().flatten();
    let Some(n) = num.filter(|n| !n.is_empty() && n.len() < 18 && n.chars().all(|c| c.is_ascii_digit()) && !n.starts_with('0')) else { return no(StatusCode::CONFLICT) };
    let b = json!({"account_number": n.parse::<i64>().unwrap_or(0), "phrase": ph.trim_matches(crate::tgset::py_space)});
    match crate::lk::confirm(&s.data, &s.http, &crate::py_base(), &b).await {
        crate::lk::Out::Ok(v) => Json(v).into_response(),
        _ => no(StatusCode::CONFLICT),
    }
}

const US: i64 = 1_000_000;

fn now_us() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0)
}

/// 한국 시각 isoformat (+09:00) - timespec seconds 면 초까지
fn kst_iso_now(secs_only: bool) -> String {
    let us = now_us() + 9 * 3600 * US;
    let s = us.div_euclid(US);
    let f = us.rem_euclid(US);
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    let base = format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", r / 3600, r % 3600 / 60, r % 60);
    if secs_only || f == 0 { format!("{base}+09:00") } else { format!("{base}.{f:06}+09:00") }
}

/// loss_limit.trading_day · next_day_start (UTC 초)
fn trading_day(now_s: i64) -> (String, i64) {
    let ny = crate::lock_broker_off_s(now_s) - 7 * 3600;
    let t = now_s + ny + 6 * 3600;
    let days = t.div_euclid(86_400);
    let (y, m, d) = crate::lock::civil_from_days(days);
    let mut nxt = days * 86_400 + 18 * 3600 - ny;
    let ny2 = crate::lock_broker_off_s(nxt) - 7 * 3600;
    nxt = days * 86_400 + 18 * 3600 - ny2;
    (format!("{y:04}-{m:02}-{d:02}"), nxt)
}

fn ll_dir(s: &Shared) -> std::path::PathBuf {
    s.data.join("loss_limit")
}

fn ll_state(s: &Shared, aid: i64) -> Value {
    std::fs::read(ll_dir(s).join(format!("{aid}.json"))).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).filter(|v| v.is_object()).unwrap_or(json!({}))
}

fn ll_log(s: &Shared, aid: i64, kind: &str, st: &Value, note: &str) {
    let mut row = serde_json::Map::new();
    row.insert("t".into(), json!(kst_iso_now(true)));
    row.insert("kind".into(), json!(kind));
    for k in ["pct", "base", "equity"] {
        row.insert(k.into(), st.get(k).cloned().unwrap_or(Value::Null));
    }
    if !note.is_empty() {
        row.insert("note".into(), json!(note));
    }
    let _ = std::fs::create_dir_all(ll_dir(s));
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(ll_dir(s).join(format!("{aid}.events.jsonl"))) {
        let _ = f.write_all(format!("{}\n", py_dumps(&Value::Object(row))).as_bytes());
    }
}

/// "YYYY-MM-DD HH:MM:SS[.ffffff]" (한국 시각) → UTC 초
fn parse_kst_naive(t: &str) -> Option<f64> {
    let (d, tm) = t.split_once([' ', 'T'])?;
    let mut dp = d.split('-').map(|x| x.parse::<i64>());
    let (y, m, dd) = (dp.next()?.ok()?, dp.next()?.ok()?, dp.next()?.ok()?);
    let mut tp = tm.split(':');
    let (h, mi) = (tp.next()?.parse::<i64>().ok()?, tp.next()?.parse::<i64>().ok()?);
    let sec: f64 = tp.next().unwrap_or("0").parse().ok()?;
    Some((crate::lock::days_from_civil(y, m, dd) * 86400 + h * 3600 + mi * 60 - 9 * 3600) as f64 + sec)
}

/// trade_lock_service.release_loss_limit_lock - 풀었으면 true · None = 판단 못 함 (Python 이)
fn release_ll(s: &Shared, aid: i64) -> Option<bool> {
    let c = db_open(s)?;
    crate::lk::ensure_row(&c, aid).ok()?;
    let until: Option<String> = c.query_row("SELECT manual_lock_until FROM trade_locks WHERE account_id = ?", [aid], |r| r.get(0)).ok()?;
    let Some(u) = until else { return Some(false) };
    let u = parse_kst_naive(&u)?;
    let now = now_us() as f64 / 1e6;
    if u <= now {
        return Some(false);
    }
    let st = ll_state(s, aid);
    let (day, nxt) = trading_day(now as i64);
    let stage = match st.get("stage") { None => 0.0, Some(v) => v.as_f64()? };
    if st.get("day") != Some(&json!(day)) || (stage < 2.0 && !crate::pyfmt::truthy(st.get("profit_locked"))) {
        return Some(false);
    }
    if (u - nxt as f64).abs() >= 120.0 {
        return Some(false);
    }
    c.execute("UPDATE trade_locks SET manual_lock_until = NULL, manual_lock_since = NULL WHERE account_id = ?", [aid]).ok()?;
    Some(true)
}

fn acc_number(s: &Shared, id: i64) -> Option<String> {
    db_open(s).and_then(|c| load_acc(&c, id)).map(|a| a.number.unwrap_or_else(|| "None".into()))
}

/// POST /api/accounts/{id}/loss-limit-release
pub async fn loss_release(State(s): State<Shared>, AxPath(id): AxPath<i64>) -> Response {
    if !lock_on(&s) {
        return no(StatusCode::CONFLICT);
    }
    let s2 = s.clone();
    let r = tokio::task::spawn_blocking(move || -> Option<(String, bool)> {
        let n = acc_number(&s2, id)?;
        let ok = release_ll(&s2, id)?;
        if ok {
            ll_log(&s2, id, "release", &ll_state(&s2, id), "");
        }
        Some((n, ok))
    }).await;
    let n = match r {
        Ok(Some((n, true))) => n,
        Ok(Some((_, false))) if crate::nopy() => return bad("일일 손실 한도로 걸린 잠금이 아닙니다."),
        Ok(None) if crate::nopy() => return (StatusCode::NOT_FOUND, Json(json!({"detail": "계좌를 찾을 수 없습니다."}))).into_response(),
        _ => return no(StatusCode::CONFLICT),
    };
    println!("[loss_limit] {n} 관리 화면에서 손실 한도 잠금을 풀었습니다");
    let _ = push(&s, "🔓 일일 손실 한도 잠금 해제", &format!("계좌 {n}: 관리 화면에서 손실 한도 잠금을 풀었습니다."), json!({"type": "daily_loss_release"})).await;
    Json(json!({"status": "released"})).into_response()
}

/// POST /api/accounts/{id}/loss-limit-reset - 0%부터 다시 (워커가 data/loss_limit/<id>.reset 을 봄)
pub async fn loss_reset(State(s): State<Shared>, AxPath(id): AxPath<i64>) -> Response {
    if !lock_on(&s) {
        return no(StatusCode::CONFLICT);
    }
    let s2 = s.clone();
    let r = tokio::task::spawn_blocking(move || -> Option<(String, bool)> {
        let n = acc_number(&s2, id)?;
        let rel = release_ll(&s2, id)?;
        if rel {
            ll_log(&s2, id, "release", &ll_state(&s2, id), "0%부터 다시 하면서");
        }
        std::fs::create_dir_all(ll_dir(&s2)).ok()?;
        std::fs::write(ll_dir(&s2).join(format!("{id}.reset")), kst_iso_now(false)).ok()?;
        Some((n, rel))
    }).await;
    let Ok(Some((n, rel))) = r else { return no(StatusCode::CONFLICT) };
    println!("[loss_limit] {n} 관리 화면에서 0%부터 다시{}", if rel { " (손실 한도 잠금도 풂)" } else { "" });
    Json(json!({"status": "reset", "released": rel})).into_response()
}

// ── 텔레그램 대화 찾기 ──

/// GET /api/telegram/chats
pub async fn telegram_chats(State(s): State<Shared>) -> Response {
    let Some(rt) = runtime_state(&s).await else { return no_sv() };
    let mut chats: Vec<Value> = rt["recent_chats"].as_array().cloned().unwrap_or_default();
    let Ok(st) = crate::settings::get(&s.data) else { return no_set() };
    let root = s.data.parent().unwrap_or(&s.data).to_path_buf();
    let t = &st["telegram"]["bot_token"];
    let token = if crate::pyfmt::truthy(Some(t)) { crate::settings::py_str(t) } else { std::env::var("TELEGRAM_BOT_TOKEN").ok().unwrap_or_else(|| crate::wallets::env_or_dotenv(&root, "TELEGRAM_BOT_TOKEN")) };
    let token = token.trim_matches(crate::tgset::py_space).to_string();
    if !token.is_empty() {
        let got = async {
            let r = s.http.get(format!("https://api.telegram.org/bot{token}/getUpdates")).timeout(std::time::Duration::from_secs(10)).send().await.ok()?;
            r.json::<Value>().await.ok()
        }.await;
        if let Some(res) = got.as_ref().and_then(|j| j.get("result")).and_then(|v| v.as_array()) {
            for u in res.iter().rev() {
                let m = [u.get("message"), u.get("edited_message"), u.get("callback_query").and_then(|c| c.get("message"))].into_iter().flatten().find(|x| crate::pyfmt::truthy(Some(x)));
                let Some(m) = m else { continue };
                let Some(ch) = m.get("chat").filter(|c| crate::pyfmt::truthy(Some(c))) else { continue };
                let Some(id) = ch.get("id") else { continue };
                let cid = crate::settings::py_str(id);
                if chats.iter().any(|x| x["chat_id"].as_str() == Some(cid.as_str())) {
                    continue;
                }
                let sv = |k: &str| ch.get(k).filter(|v| crate::pyfmt::truthy(Some(v))).map(crate::settings::py_str);
                let name = sv("title").or_else(|| {
                    let n = [sv("first_name"), sv("last_name")].into_iter().flatten().collect::<Vec<_>>().join(" ");
                    (!n.is_empty()).then_some(n)
                }).or_else(|| sv("username")).unwrap_or_default();
                chats.push(json!({"chat_id": cid, "name": name, "at": m.get("date").cloned().unwrap_or(Value::Null)}));
            }
        }
    }
    Json(json!({"chats": chats, "status": rt["tg_status"]})).into_response()
}

/// GET /api/telegram/updates - getUpdates 로 보냄 (이 PC 에서만)
pub async fn telegram_updates(State(s): State<Shared>) -> Response {
    let Ok(st) = crate::settings::get(&s.data) else { return no_set() };
    let t = &st["telegram"]["bot_token"];
    let root = s.data.parent().unwrap_or(&s.data).to_path_buf();
    let token = if crate::pyfmt::truthy(Some(t)) { crate::settings::py_str(t) } else { std::env::var("TELEGRAM_BOT_TOKEN").ok().unwrap_or_else(|| crate::wallets::env_or_dotenv(&root, "TELEGRAM_BOT_TOKEN")) };
    let token = token.trim_matches(crate::tgset::py_space).to_string();
    if token.is_empty() {
        return no(StatusCode::CONFLICT);
    }
    (StatusCode::TEMPORARY_REDIRECT, [("location", format!("https://api.telegram.org/bot{token}/getUpdates"))]).into_response()
}

/// json.dumps(v, ensure_ascii=False) - ", " · ": " 사이
fn py_dumps(v: &Value) -> String {
    match v {
        Value::Array(a) => format!("[{}]", a.iter().map(py_dumps).collect::<Vec<_>>().join(", ")),
        Value::Object(m) => format!("{{{}}}", m.iter().map(|(k, x)| format!("{}: {}", serde_json::to_string(k).unwrap_or_default(), py_dumps(x))).collect::<Vec<_>>().join(", ")),
        Value::Number(n) if n.is_f64() => {
            let f = n.as_f64().unwrap_or(0.0);
            if f.fract() == 0.0 && f.abs() < 1e16 { format!("{f:.1}") } else { n.to_string() }
        }
        _ => serde_json::to_string(v).unwrap_or_default(),
    }
}

/// PUT /api/wallets - 바이낸스 키 · 손으로 적은 은행 잔고 · 지갑 목록 · 입금 알림 (CODEF 는 Python)
pub async fn wallets_put(State(s): State<Shared>, Json(body): Json<Value>) -> Response {
    let Value::Object(b) = body else { return no(StatusCode::CONFLICT) };
    let d = s.data.clone();
    let r = tokio::task::spawn_blocking(move || crate::wallets::admin_put(&d, &b)).await;
    let Ok(Some(c)) = r else { return no(StatusCode::CONFLICT) };
    if !crate::nopy() { let _ = s.http.post(format!("{}/internal/wallet-cache-clear", crate::py_base())).timeout(std::time::Duration::from_secs(5)).send().await; }
    Json(json!({"config": c})).into_response()
}

// ── 업데이트 탭 (services/updater.py summary · source) ──

fn root_dir(s: &Shared) -> std::path::PathBuf {
    s.data.parent().unwrap_or(&s.data).to_path_buf()
}

fn read_json(p: &std::path::Path) -> Option<Value> {
    std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

/// updater.source() - (repo, token)
fn up_source(s: &Shared) -> Option<(String, String)> {
    match read_json(&s.data.join("update").join("source.json")) {
        Some(Value::Object(d)) => {
            let g = |k: &str| -> Option<String> { match d.get(k) { Some(v) if crate::pyfmt::truthy(Some(v)) => match v { Value::String(x) => Some(x.trim_matches(crate::tgset::py_space).to_string()), _ => None }, _ => Some(String::new()) } };
            Some((g("repo")?, g("token")?))
        }
        Some(_) => None,
        None => {
            if s.data.join("update").join("source.json").exists() && std::fs::read(s.data.join("update").join("source.json")).is_ok() {
                // 깨진 파일 → Python 도 except → 빈 값 + 환경 변수
            }
            Some((String::new(), std::env::var("TRADEROS_GITHUB_TOKEN").unwrap_or_default().trim().to_string()))
        }
    }
}

/// updater.release_info()
fn release_info(s: &Shared) -> Option<Option<Value>> {
    let Some(Value::Object(mut info)) = read_json(&root_dir(s).join("release.json")) else { return Some(None) };
    if !crate::pyfmt::truthy(info.get("version")) || !crate::pyfmt::truthy(info.get("repo")) {
        return Some(None);
    }
    let (repo, _) = up_source(s)?;
    if !repo.is_empty() {
        info.insert("repo".into(), json!(repo));
    }
    Some(Some(Value::Object(info)))
}

fn ver(v: &str) -> Vec<i64> {
    let v = v.trim_matches(crate::tgset::py_space).trim_start_matches(['v', 'V']);
    let mut out: Vec<i64> = v.split('.').map(|p| { let n: String = p.chars().filter(|c| c.is_ascii_digit()).collect(); n.parse().unwrap_or(0) }).collect();
    while out.len() < 3 {
        out.push(0);
    }
    out
}

/// GET /api/update (check 없이)
pub async fn update_summary(State(s): State<Shared>, Query(q): Query<HashMap<String, String>>) -> Response {
    if !q.is_empty() {
        return no(StatusCode::CONFLICT);
    }
    let Some(rt) = runtime_state(&s).await else { return no_sv() };
    let Some(info) = release_info(&s) else { return no_sv() };
    let st = match read_json(&s.data.join("update").join("state.json")) { Some(Value::Object(m)) => m, _ => serde_json::Map::new() };
    let latest = st.get("latest").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({}));
    if !latest.is_object() {
        return no(StatusCode::CONFLICT);
    }
    let current = info.as_ref().map(|i| i["version"].clone());
    let cur_s = match &current { Some(Value::String(x)) => Some(x.clone()), None => None, _ => return no(StatusCode::CONFLICT) };
    let notes = if latest.as_object().map(|m| m.is_empty()).unwrap_or(true) { String::new() } else {
        let rows: Vec<Value> = match latest.get("between").filter(|v| crate::pyfmt::truthy(Some(v))) { Some(Value::Array(a)) => a.clone(), Some(_) => return no(StatusCode::CONFLICT), None => vec![latest.clone()] };
        let mut rows2 = vec![];
        for x in rows {
            let Some(v) = x.get("version").and_then(|v| v.as_str()) else { return no(StatusCode::CONFLICT) };
            if cur_s.as_deref().map(|c| ver(v) > ver(c)).unwrap_or(true) {
                rows2.push((ver(v), x.clone()));
            }
        }
        rows2.sort_by(|a, b| b.0.cmp(&a.0));
        let mut parts = vec![];
        for (_, x) in rows2 {
            let pa = x.get("published_at").filter(|v| crate::pyfmt::truthy(Some(v)));
            let head = format!("■ {}{}", x["version"].as_str().unwrap_or(""), match pa { Some(Value::String(p)) => format!("  ({})", p.chars().take(10).collect::<String>()), Some(_) => return no(StatusCode::CONFLICT), None => String::new() });
            let n = match x.get("notes").filter(|v| crate::pyfmt::truthy(Some(v))) { Some(Value::String(n)) => n.clone(), Some(_) => return no(StatusCode::CONFLICT), None => "(노트 없음)".into() };
            parts.push(format!("{head}\n{}", n.trim_matches(crate::tgset::py_space)));
        }
        parts.join("\n\n")
    };
    let lv = latest.get("version").filter(|v| crate::pyfmt::truthy(Some(v)));
    let available = match (&cur_s, lv) { (Some(c), Some(Value::String(l))) if info.is_some() => ver(l) > ver(c), (_, Some(Value::String(_))) | (_, None) => false, _ => return no(StatusCode::CONFLICT) };
    let mut out = json!({"enabled": info.is_some(), "current": current, "repo": info.as_ref().map(|i| i["repo"].clone()),
        "latest": if latest.as_object().map(|m| m.is_empty()).unwrap_or(true) { Value::Null } else { latest.clone() },
        "notes_all": notes, "available": available, "checked_at": st.get("checked_at").cloned().unwrap_or(Value::Null),
        "pending_restart": s.data.join("update").join("apply.flag").exists(), "auto": crate::pyfmt::truthy(st.get("auto"))});
    if let Some(Value::Object(us)) = rt.get("update_status") {
        for (k, v) in us {
            out[k] = v.clone();
        }
    } else {
        return no(StatusCode::CONFLICT);
    }
    Json(out).into_response()
}

fn source_out(s: &Shared) -> Option<Value> {
    let (repo, tok) = up_source(s)?;
    let using = release_info(s)?.map(|i| i["repo"].clone()).unwrap_or(Value::Null);
    Some(json!({"repo": repo, "has_token": !tok.is_empty(), "using": using}))
}

/// GET /api/update/source
pub async fn update_source_get(State(s): State<Shared>) -> Response {
    match source_out(&s) { Some(v) => Json(v).into_response(), None => no(StatusCode::CONFLICT) }
}

/// PUT /api/update/source {repo?, token?}
pub async fn update_source_put(State(s): State<Shared>, Json(body): Json<Value>) -> Response {
    let Value::Object(b) = &body else { return no(StatusCode::CONFLICT) };
    let Some((mut repo, mut tok)) = up_source(&s) else { return no(StatusCode::CONFLICT) };
    match b.get("repo") {
        None | Some(Value::Null) => {}
        Some(Value::String(r)) => {
            let mut r = r.trim_matches(crate::tgset::py_space).trim_matches('/').to_string();
            if let Some(x) = r.strip_prefix("https://github.com/") {
                r = x.to_string();
            }
            if let Some(x) = r.strip_suffix(".git") {
                r = x.to_string();
            }
            if !r.is_empty() && (r.matches('/').count() != 1 || r.contains(' ')) {
                return no(StatusCode::CONFLICT);
            }
            repo = r;
        }
        _ => return no(StatusCode::CONFLICT),
    }
    match b.get("token") {
        None | Some(Value::Null) => {}
        Some(Value::String(t)) => tok = t.trim_matches(crate::tgset::py_space).to_string(),
        _ => return no(StatusCode::CONFLICT),
    }
    let dir = s.data.join("update");
    let Some(txt) = crate::saves::dumps_ascii(&json!({"repo": repo, "token": tok})) else { return no(StatusCode::CONFLICT) };
    if std::fs::create_dir_all(&dir).is_err() || std::fs::write(dir.join("source.json.tmp"), txt).is_err() || std::fs::rename(dir.join("source.json.tmp"), dir.join("source.json")).is_err() {
        return no(StatusCode::CONFLICT);
    }
    let Some(out) = source_out(&s) else { return no(StatusCode::CONFLICT) };
    println!("[update] 업데이트 받을 곳: {} · 토큰 {}", if repo.is_empty() { "(설치 파일 기본)" } else { &repo }, if out["has_token"].as_bool() == Some(true) { "있음" } else { "없음" });
    Json(out).into_response()
}

// ── 상태 · 계좌 목록 (api/admin_router.py status · list_accounts) ──

async fn account_info(s: &Shared, aid: i64) -> Option<Value> {
    let r = s.http.get(format!("http://127.0.0.1:{}/account-info", crate::WORKER_PORT_BASE + aid)).timeout(std::time::Duration::from_secs(4)).send().await.ok()?;
    if r.status().as_u16() != 200 {
        return None;
    }
    r.json().await.ok()
}

fn running(rt: &Value, aid: i64) -> bool {
    rt["running"].get(aid.to_string()).and_then(|v| v.as_bool()) == Some(true)
}

fn login_with(s: &Shared, a: &Acc, info: &Option<Value>, rt: &Value) -> &'static str {
    if let Some(i) = info {
        let l = i.get("login").filter(|v| crate::pyfmt::truthy(Some(v))).map(crate::settings::py_str).unwrap_or_default();
        if l == a.number.clone().unwrap_or_else(|| "None".into()) {
            return "ok";
        }
    }
    login_state(s, &a.number, rt)
}

fn all_accounts(c: &rusqlite::Connection, only_active: bool) -> Option<Vec<Acc>> {
    let mut q = c.prepare(if only_active { "SELECT id FROM accounts WHERE archived = 0 ORDER BY id" } else { "SELECT id FROM accounts ORDER BY id" }).ok()?;
    let ids: Vec<i64> = q.query_map([], |r| r.get(0)).ok()?.collect::<Result<_, _>>().ok()?;
    ids.into_iter().map(|i| load_acc(c, i)).collect()
}

/// GET /api/accounts
pub async fn accounts_list(State(s): State<Shared>) -> Response {
    let Some(rt) = runtime_state(&s).await else { return no_sv() };
    let s2 = s.clone();
    let Ok(Some(accs)) = tokio::task::spawn_blocking(move || db_open(&s2).and_then(|c| all_accounts(&c, false))).await else { return no(StatusCode::CONFLICT) };
    let mut out = vec![];
    for a in &accs {
        let info = if a.lock_enabled && running(&rt, a.id) { account_info(&s, a.id).await } else { None };
        let mut o = acc_out(&s, a, &rt);
        o["mt5_login"] = json!(login_with(&s, a, &info, &rt));
        out.push(o);
    }
    Json(out).into_response()
}

/// GET /api/status - 잠금 상태 전체는 src/lockx.rs (Python 이 보낸 잠금 설정이 10분 안일 때만)
pub async fn status(State(s): State<Shared>) -> Response {
    let Some(rt) = runtime_state(&s).await else { return no_sv() };
    if crate::lockx::fresh_cfg().is_none() {
        return no(StatusCode::CONFLICT);
    }
    let s2 = s.clone();
    let Ok(Some(accs)) = tokio::task::spawn_blocking(move || db_open(&s2).and_then(|c| all_accounts(&c, true))).await else { return no(StatusCode::CONFLICT) };
    let starting: Vec<i64> = rt["starting"].as_array().map(|a| a.iter().filter_map(|x| x.as_i64()).collect()).unwrap_or_default();
    let mut items = vec![];
    for a in &accs {
        let mut worker = "off";
        if a.lock_enabled {
            worker = if running(&rt, a.id) { "running" } else { "stopped" };
            if starting.contains(&a.id) {
                worker = "starting";
            }
        }
        let info = if worker == "running" { account_info(&s, a.id).await } else { None };
        let lock = if a.lock_enabled {
            let (s3, aid) = (s.clone(), a.id);
            match tokio::task::spawn_blocking(move || db_open(&s3).and_then(|c| crate::lockx::full_state(&s3.data, &c, aid))).await {
                Ok(Some(v)) => v,
                _ => return no(StatusCode::CONFLICT),
            }
        } else { Value::Null };
        let k = a.id.to_string();
        let mt5 = info.as_ref().map(|i| { let g = |x: &str| i.get(x).cloned().unwrap_or(Value::Null); json!({"balance": g("balance"), "equity": g("equity"), "margin": g("margin"), "margin_free": g("margin_free"), "margin_level": g("margin_level"), "currency": g("currency")}) });
        items.push(json!({"id": a.id, "account_number": a.number, "label": a.label, "broker": a.broker.as_ref().map(|b| b.0.clone()),
            "is_default": a.is_default, "lock_enabled": a.lock_enabled, "worker": worker,
            "start_error": rt["start_errors"].get(&k).cloned().unwrap_or(Value::Null),
            "mt5_login": if a.lock_enabled { json!(login_with(&s, a, &info, &rt)) } else { Value::Null },
            "ea": if a.lock_enabled { rt["ea"].get(&k).cloned().unwrap_or(Value::Null) } else { Value::Null },
            "mt5": mt5.unwrap_or(Value::Null), "lock": lock}));
    }
    let started = rt["started_at"].as_f64().unwrap_or(0.0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    Json(json!({"now": kst_iso_now(false), "uptime_sec": (now - started) as i64, "web_app": rt["web_app"], "accounts": items,
        "telegram_enabled": rt["telegram_enabled"], "version": rt["version"]})).into_response()
}

/// symbols.groups() - settings.json 의 symbols 가 제대로면 그것, 아니면 기본 (None = 설정을 못 읽음)
pub(crate) fn symbol_groups(data: &std::path::Path) -> Option<Value> {
    let st = crate::settings::get(data).ok()?;
    if let Some(Value::Array(c)) = st.get("symbols") {
        if !c.is_empty() && c.iter().all(|g| g.is_object() && crate::pyfmt::truthy(g.get("key")) && crate::pyfmt::truthy(g.get("names"))) {
            return Some(Value::Array(c.clone()));
        }
    }
    Some(json!([
        {"key": "gold", "label": "골드", "icon": "🧈", "point": 100, "names": ["XAUUSD", "GOLD"]},
        {"key": "nasdaq", "label": "나스닥", "icon": "🗽", "point": 1, "names": ["NAS100", "US100", "USTEC", "USTECH", "NDX100", "NQ100"]},
        {"key": "oil", "label": "오일", "icon": "🛢️", "point": 100, "names": ["USOIL", "USOUSD", "XTIUSD", "WTI", "CRUDE"]},
        {"key": "btc", "label": "비트", "icon": "₿", "point": 1, "names": ["BTCUSD", "BITCOIN", "BTC"]},
    ]))
}

/// GET /symbols (services/symbols.py groups)
pub async fn symbols(State(s): State<Shared>) -> Response {
    match symbol_groups(&s.data) { Some(v) => Json(v).into_response(), None => no(StatusCode::CONFLICT) }
}


/// POST /api/telegram/test (TelegramService.send_now) - 관리 화면 [테스트 전송]
pub async fn telegram_test(State(s): State<Shared>) -> Response {
    let Ok(st) = crate::settings::get(&s.data) else { return no_set() };
    let t = &st["telegram"];
    let tok = match t.get("bot_token") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::settings::py_str(v), _ => std::env::var("TELEGRAM_BOT_TOKEN").unwrap_or_default() }.trim().to_string();
    let cid = match t.get("chat_id") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::settings::py_str(v), _ => std::env::var("TELEGRAM_CHAT_ID").unwrap_or_default() }.trim().to_string();
    if tok.is_empty() || cid.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({"detail": "봇 토큰과 chat id를 모두 입력해야 합니다."}))).into_response();
    }
    let body = json!({"chat_id": cid, "text": "✅ TraderOS 테스트\n관리 화면에서 보낸 테스트 메시지입니다.", "disable_web_page_preview": true});
    let r = match s.http.post(format!("{}/bot{tok}/sendMessage", crate::notify::tg_base())).json(&body).timeout(std::time::Duration::from_secs(10)).send().await {
        Ok(r) => r,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({"detail": format!("전송 오류: {}", e.to_string().replace(&tok, "***"))}))).into_response(),
    };
    let code = r.status().as_u16();
    let text = r.text().await.unwrap_or_default();
    if code == 200 {
        if let Some(mid) = serde_json::from_str::<Value>(&text).ok().and_then(|v| v["result"]["message_id"].as_i64()) {
            crate::tg::note_message(&cid.to_string(), mid);
            if !crate::nopy() { let _ = s.http.post(format!("{}/internal/note-message", crate::py_base())).json(&json!({"chat_id": cid, "message_id": mid})).timeout(std::time::Duration::from_secs(3)).send().await; }
        }
        return Json(json!({"ok": true, "message": "전송 성공"})).into_response();
    }
    let desc = match serde_json::from_str::<Value>(&text) { Ok(v) => v.get("description").map(crate::settings::py_str).unwrap_or(text.clone()), Err(_) => text.clone() };
    let hint = match code { 401 => " (봇 토큰이 잘못됐습니다)", 400 | 403 => " (chat id가 틀렸거나, 봇에게 먼저 메시지를 보내지 않았습니다)", _ => "" };
    (StatusCode::BAD_REQUEST, Json(json!({"detail": format!("전송 실패 {code}: {}{hint}", desc.chars().take(200).collect::<String>())}))).into_response()
}

/// GET /api/update/downloads?refresh=
pub async fn update_downloads(State(s): State<Shared>, Query(q): Query<HashMap<String, String>>) -> Response {
    let force = match q.get("refresh").map(|x| x.to_lowercase()) { None => false, Some(x) if ["1", "true", "yes", "on", "t", "y"].contains(&x.as_str()) => true, Some(x) if ["0", "false", "no", "off", "f", "n"].contains(&x.as_str()) => false, _ => return no(StatusCode::CONFLICT) };
    match crate::rupdate::downloads(&s.data, &s.http, force).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"detail": format!("GitHub 에서 다운로드 수를 못 가져왔습니다: {e}")}))).into_response(),
    }
}

/// POST /api/update/apply - Rust 가 받고 풀고 서버를 끔 (data/rust_update.on 일 때만)
pub async fn update_apply(State(s): State<Shared>) -> Response {
    if !crate::rupdate::on(&s.data) {
        return no(StatusCode::CONFLICT);
    }
    if let Err(e) = crate::rupdate::start_apply(&s.data, &s.http, &crate::py_base(), "관리 화면") {
        return (StatusCode::BAD_REQUEST, Json(json!({"detail": e}))).into_response();
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let r = update_summary(State(s.clone()), Query(HashMap::new())).await;
    if r.status().is_success() { r } else { Json(json!({"ok": true})).into_response() }
}

/// GET /api/accounts/{id}/unlock-phrase - 잠금 풀 문구 하나 (잠금 관련 - data/rust_admin_lock.on 일 때만)
pub async fn unlock_phrase(State(s): State<Shared>, AxPath(id): AxPath<i64>) -> Response {
    if !s.data.join("rust_admin_lock.on").exists() {
        return no(StatusCode::CONFLICT);
    }
    let data = s.data.clone();
    let r = tokio::task::spawn_blocking(move || -> Option<Value> {
        let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        let n: i64 = c.query_row("SELECT count(*) FROM accounts WHERE id = ?", [id], |r| r.get(0)).ok()?;
        if n == 0 {
            return Some(json!({"_404": true}));
        }
        let (_, _, _, st) = crate::tgp::states(&data, Some(id))?.into_iter().next()?;
        if !crate::pyfmt::truthy(st.get("locked")) {
            return Some(json!({"locked": false}));
        }
        let reason = st.get("reason").cloned().unwrap_or(Value::Null);
        if reason.as_str() == Some("manual") {
            return Some(json!({"locked": true, "reason": "manual", "phrase": null, "message": "수동 잠금은 문구로 풀 수 없습니다. 설정한 시간이 지나야 풀립니다."}));
        }
        let types: Vec<String> = match st.get("phrase_types").filter(|v| crate::pyfmt::truthy(Some(v))) {
            Some(Value::Array(a)) => a.iter().map(crate::settings::py_str).collect(),
            Some(_) => return None,
            None => vec![crate::settings::py_str(st.get("phrase_type")?)],
        };
        let rows = crate::tgp::phrases(&data, &types)?;
        if rows.is_empty() {
            return Some(json!({"locked": true, "reason": reason, "phrase": null, "message": "이 잠금에 쓸 문구가 없습니다. 확인 문구 탭에서 먼저 추가하세요."}));
        }
        Some(json!({"locked": true, "reason": reason, "phrase": crate::tgp::pick(&rows)?}))
    }).await;
    match r {
        Ok(Some(v)) if v.get("_404").is_some() => (StatusCode::NOT_FOUND, Json(json!({"detail": "계좌를 찾을 수 없습니다."}))).into_response(),
        Ok(Some(v)) => Json(v).into_response(),
        _ => no(StatusCode::CONFLICT),
    }
}

// ── 🏦 지갑 탭 GET /api/wallets · POST /api/wallets/bank (services/wallets.py summary · banks.py) ──

/// GET /api/wallets?refresh= - {"config": 지갑 설정 + banks, "data": 잔고}
pub async fn wallets_get(State(s): State<Shared>, Query(q): Query<HashMap<String, String>>) -> Response {
    if s.data.join("rust_codef.off").exists() {
        return no(StatusCode::CONFLICT);
    }
    let refresh = match q.get("refresh").map(|x| x.to_lowercase()) { None => false, Some(x) if ["1", "true", "yes", "on", "t", "y"].contains(&x.as_str()) => true, Some(x) if ["0", "false", "no", "off", "f", "n"].contains(&x.as_str()) => false, _ => return no(StatusCode::CONFLICT) };
    let d = s.data.clone();
    let c = tokio::task::spawn_blocking(move || -> Option<Value> {
        let mut c = crate::wallets::admin_cfg(&d)?;
        c["banks"] = crate::codef::cfg(&d)?;
        Some(c)
    }).await.ok().flatten();
    let Some(c) = c else { return no(StatusCode::CONFLICT) };
    let Some(data) = crate::wallets::admin_summary(&s.data, &s.http, refresh).await else { return no_sv() };
    Json(json!({"config": c, "data": data})).into_response()
}

/// POST /api/wallets/bank - CODEF 은행 연결/해제 (비밀번호는 CODEF 공개키로 암호화해서 CODEF 로만 · 저장 안 함)
pub async fn wallets_bank(State(s): State<Shared>, Json(body): Json<Value>) -> Response {
    let Value::Object(b) = body else { return no(StatusCode::CONFLICT) };
    if s.data.join("rust_codef.off").exists() {
        return no(StatusCode::CONFLICT);
    }
    let st = |k: &str| -> Option<String> { match b.get(k) { Some(v) if crate::pyfmt::truthy(Some(v)) => match v { Value::String(x) => Some(x.clone()), Value::Number(_) | Value::Bool(_) => Some(crate::settings::py_str(v)), _ => None }, _ => Some(String::new()) } };
    let fields: Option<Vec<String>> = ["organization", "login_id", "password", "birth", "cert_der", "cert_key"].iter().map(|k| st(k)).collect();
    let Some(f) = fields else { return no(StatusCode::CONFLICT) };
    if crate::codef::raw(&s.data).is_none() {
        return no(StatusCode::CONFLICT);
    }
    if crate::pyfmt::truthy(b.get("disconnect")) {
        if crate::codef::disconnect(&s.data, &s.http, &f[0]).await.is_none() {
            return no(StatusCode::CONFLICT);
        }
    } else {
        let lid = f[1].trim_matches(crate::tgset::py_space).to_string();
        if let Err(e) = crate::codef::connect(&s.data, &s.http, &f[0], &lid, &f[2], &f[3], &f[4], &f[5]).await {
            let msg = match e { crate::codef::Fail::Value(m) => m, crate::codef::Fail::Other(m) => format!("은행 연결 실패: {m}"), crate::codef::Fail::Py => return no(StatusCode::CONFLICT) };
            return (StatusCode::BAD_REQUEST, Json(json!({"detail": msg}))).into_response();
        }
    }
    crate::wallets::cache_clear();
    if !crate::nopy() { let _ = s.http.post(format!("{}/internal/wallet-cache-clear", crate::py_base())).timeout(std::time::Duration::from_secs(3)).send().await; }
    Json(json!({"ok": true})).into_response()
}
