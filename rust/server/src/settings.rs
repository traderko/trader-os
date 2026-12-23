//! ⚙️ 설정(data/settings.json)의 주인 - services/settings_service.py update_settings 를 옮김
//!   합치기(_deep_merge) · 예전 형식 옮기기(_migrate_legacy · _migrate_events) · 확인 규칙(_validate …) · 저장 (임시 파일 → 바꿔 넣기)
//!   기본값은 src/settings_defaults.json (Python DEFAULTS 와 같아야 함 - Python 이 켤 때 /rs/settings/defaults 와 맞춰 보고 다르면 Python 이 씀)
//!   애매하면(Python 에서 TypeError 같은 게 날 자리 · 밑줄 숫자 등) Unsure → Python 이 원래대로 저장

use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

pub enum E {
    /// SettingsError - 사용자에게 보여 줄 말
    Bad(String),
    /// Rust 가 확실히 같게 못 하는 자리 → Python 이
    Unsure(String),
    /// Python 이 미리 계산한 결과와 다름 (저장 안 함) - Rust 가 만든 것
    Diff(Value),
}

type R<T> = Result<T, E>;

static WRITE: Mutex<()> = Mutex::new(());

pub fn defaults() -> &'static Value {
    static D: OnceLock<Value> = OnceLock::new();
    D.get_or_init(|| serde_json::from_str(include_str!("settings_defaults.json")).expect("settings_defaults.json"))
}

fn bad<T>(s: impl Into<String>) -> R<T> {
    Err(E::Bad(s.into()))
}

fn unsure<T>(s: impl Into<String>) -> R<T> {
    Err(E::Unsure(s.into()))
}

// ── Python 흉내 ──
fn truthy(v: Option<&Value>) -> bool {
    crate::pyfmt::truthy(v)
}

fn is_int(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Number(n)) if n.is_i64() || n.is_u64())
}

fn as_i(v: Option<&Value>) -> i64 {
    v.and_then(|x| x.as_i64()).unwrap_or(0)
}

fn py_space(c: char) -> bool {
    crate::tgset::py_space(c)
}

fn strip(s: &str) -> String {
    s.trim_matches(py_space).to_string()
}

fn repr_str(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut o = String::new();
    o.push(q);
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if c == q => { o.push('\\'); o.push(c); }
            c => o.push(c),
        }
    }
    o.push(q);
    o
}

fn num_str(n: &serde_json::Number) -> String {
    if n.is_i64() || n.is_u64() { n.to_string() } else { crate::backup::py_float(n.as_f64().unwrap_or(0.0)) }
}

/// Python repr (목록 · 사전 안)
fn repr(v: &Value) -> String {
    match v {
        Value::String(s) => repr_str(s),
        o => py_str(o),
    }
}

/// Python str(v)
pub fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True".into() } else { "False".into() },
        Value::Number(n) => num_str(n),
        Value::String(s) => s.clone(),
        Value::Array(a) => format!("[{}]", a.iter().map(repr).collect::<Vec<_>>().join(", ")),
        Value::Object(m) => format!("{{{}}}", m.iter().map(|(k, v)| format!("{}: {}", repr_str(k), repr(v))).collect::<Vec<_>>().join(", ")),
    }
}

fn pyf(f: f64) -> String {
    crate::backup::py_float(f)
}

/// Python float(x) - Err = TypeError/ValueError · Unsure = 밑줄 · 다른 나라 숫자 · 너무 큰 정수
fn py_float(v: Option<&Value>) -> R<Result<f64, ()>> {
    Ok(match v {
        None | Some(Value::Null) | Some(Value::Array(_)) | Some(Value::Object(_)) => Err(()),
        Some(Value::Bool(b)) => Ok(if *b { 1.0 } else { 0.0 }),
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                Ok(i as f64)
            } else if let Some(u) = n.as_u64() {
                Ok(u as f64)
            } else {
                Ok(n.as_f64().unwrap_or(0.0))
            }
        }
        Some(Value::String(s)) => {
            if s.contains('_') || s.chars().any(|c| !c.is_ascii() && !py_space(c)) {
                return unsure("float 글자");
            }
            let t = strip(s);
            match t.parse::<f64>() {
                Ok(x) => Ok(x),
                Err(_) => Err(()),
            }
        }
    })
}

/// Python int("…")
fn py_int_str(s: &str) -> R<Result<i64, ()>> {
    if s.contains('_') || s.chars().any(|c| !c.is_ascii() && !py_space(c)) {
        return unsure("int 글자");
    }
    let t = strip(s);
    let b = t.strip_prefix('+').or_else(|| t.strip_prefix('-')).unwrap_or(&t);
    if b.is_empty() || !b.chars().all(|c| c.is_ascii_digit()) {
        return Ok(Err(()));
    }
    match t.parse::<i64>() {
        Ok(x) => Ok(Ok(x)),
        Err(_) => unsure("큰 정수"),
    }
}

/// Python int(x)
fn py_int(v: Option<&Value>) -> R<Result<i64, ()>> {
    match v {
        None | Some(Value::Null) | Some(Value::Array(_)) | Some(Value::Object(_)) => Ok(Err(())),
        Some(Value::Bool(b)) => Ok(Ok(*b as i64)),
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                return Ok(Ok(i));
            }
            if n.is_u64() {
                return unsure("큰 정수");
            }
            let f = n.as_f64().unwrap_or(0.0);
            if f.is_nan() {
                return Ok(Err(()));
            }
            if !f.is_finite() || f.abs() >= 9.0e18 {
                return unsure("OverflowError");
            }
            Ok(Ok(f.trunc() as i64))
        }
        Some(Value::String(s)) => py_int_str(s),
    }
}

/// Python round(x, n)
pub(crate) fn py_round(x: f64, n: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{:.*}", n, x).parse().unwrap_or(x)
}

/// 숫자 → JSON (int 면 정수로)
fn jnum(x: f64) -> Value {
    json!(x)
}

fn int_or_float(x: f64) -> Value {
    if x == x.trunc() && x.abs() < 9.0e15 { json!(x as i64) } else { json!(x) }
}

/// d.get(k, default)
fn get_or(m: &Map<String, Value>, k: &str, d: Value) -> Value {
    m.get(k).cloned().unwrap_or(d)
}

fn bool_of(m: &Map<String, Value>, k: &str, d: bool) -> bool {
    match m.get(k) {
        None => d,
        Some(v) => truthy(Some(v)),
    }
}

fn obj<'a>(v: &'a mut Value, what: &str) -> R<&'a mut Map<String, Value>> {
    match v {
        Value::Object(m) => Ok(m),
        _ => unsure(format!("{what} 가 사전이 아님")),
    }
}

fn set(m: &mut Map<String, Value>, k: &str, v: Value) {
    m.insert(k.to_string(), v);
}

// ── 합치기 · 옮기기 ──
pub fn deep_merge(base: &Value, over: &Value) -> Value {
    let mut out = base.clone();
    if let (Value::Object(o), Value::Object(ov)) = (&mut out, over) {
        for (k, v) in ov {
            match (v, o.get(k)) {
                (Value::Object(_), Some(Value::Object(_))) => {
                    let nv = deep_merge(&o[k], v);
                    o.insert(k.clone(), nv);
                }
                _ => {
                    o.insert(k.clone(), v.clone());
                }
            }
        }
    }
    out
}

const LEGACY_CHECKIN: [&str; 4] = ["night_start_hour", "night_end_hour", "night_block_minutes", "day_block_hours"];
const LEGACY_SESSION: [&str; 4] = ["session_enabled", "session_weekdays", "session_event_days", "session_unlock_minutes"];

fn migrate_legacy(data: &mut Value) -> R<()> {
    let Value::Object(d) = data else { return unsure("설정이 사전이 아님") };
    let Some(Value::Object(lock)) = d.get_mut("lock") else { return Ok(()) };
    if !lock.contains_key("checkin_rules") && LEGACY_CHECKIN.iter().any(|k| lock.contains_key(*k)) {
        let g = |k: &str, dv: i64| -> R<i64> {
            match lock.get(k) {
                None => Ok(dv),
                Some(v) if is_int(Some(v)) => Ok(v.as_i64().unwrap_or(dv)),
                _ => unsure("예전 새벽 설정"),
            }
        };
        let (sh, eh) = (g("night_start_hour", 0)?, g("night_end_hour", 7)?);
        let every = lock.get("night_block_minutes").cloned().unwrap_or(json!(30));
        let rules = if sh == eh { json!([]) } else {
            json!([{"id": "night", "name": "새벽", "enabled": true, "start_min": sh * 60, "end_min": eh * 60, "mode": "minutes", "every": every}])
        };
        lock.insert("checkin_rules".into(), rules);
    }
    if !lock.contains_key("checkin_default") && lock.contains_key("day_block_hours") {
        let v = lock["day_block_hours"].clone();
        lock.insert("checkin_default".into(), json!({"mode": "bars", "every": v}));
    }
    for k in LEGACY_CHECKIN {
        lock.shift_remove(k);
    }
    if lock.contains_key("whipsaw_enabled") && !lock.contains_key("whipsaw_v2") {
        lock.insert("whipsaw_enabled".into(), json!(false));
        lock.insert("whipsaw_v2".into(), json!(true));
    }
    if !lock.contains_key("sessions") && LEGACY_SESSION.iter().any(|k| lock.contains_key(*k)) {
        let mut asia = defaults()["lock"]["sessions"][0].clone();
        for (lk, ak) in [("session_enabled", "enabled"), ("session_weekdays", "weekdays"), ("session_event_days", "event_days"), ("session_unlock_minutes", "unlock_minutes")] {
            if let Some(v) = lock.get(lk) {
                asia[ak] = v.clone();
            }
        }
        lock.insert("sessions".into(), json!([asia]));
    }
    for k in LEGACY_SESSION {
        lock.shift_remove(k);
    }
    Ok(())
}

const HIGHLIGHT_V2: [&str; 4] = ["PPI", "생산자물가", "JOLTS", "구인"];

fn migrate_events(data: &mut Value) {
    let Some(Value::Object(ev)) = data.get_mut("events") else { return };
    let Some(Value::Array(hl)) = ev.get("highlight") else { return };
    if truthy(ev.get("hl_v2")) {
        return;
    }
    let have: Vec<String> = hl.iter().map(|w| py_str(w).to_lowercase()).collect();
    let mut nh = hl.clone();
    for w in HIGHLIGHT_V2 {
        if !have.contains(&w.to_lowercase()) {
            nh.push(json!(w));
        }
    }
    ev.insert("highlight".into(), Value::Array(nh));
    ev.insert("hl_v2".into(), json!(true));
}

fn read_file(data: &Path) -> Value {
    match std::fs::read(data.join("settings.json")) {
        Ok(b) => serde_json::from_slice(&b).unwrap_or(json!({})),
        Err(_) => json!({}),
    }
}

/// get_settings() - 기본값 + 파일
pub fn get(data: &Path) -> R<Value> {
    let mut f = read_file(data);
    migrate_legacy(&mut f)?;
    migrate_events(&mut f);
    Ok(deep_merge(defaults(), &f))
}

// ── 확인 규칙 ──
fn hhmm(v: &Value, label: &str) -> R<String> {
    let s = strip(&py_str(v)).replace('시', ":").replace('분', "");
    let parts: Vec<&str> = s.split(':').collect();
    let fail = || bad(format!("{label}은 00:00 ~ 23:59 형식이어야 합니다. (입력: {})", py_str(v)));
    if parts.len() < 2 {
        return fail();
    }
    let h = match py_int_str(parts[0])? { Ok(h) => h, Err(()) => return fail() };
    let m = if parts[1].is_empty() { 0 } else { match py_int_str(parts[1])? { Ok(m) => m, Err(()) => return fail() } };
    if (0..=23).contains(&h) && (0..=59).contains(&m) {
        return Ok(format!("{h:02}:{m:02}"));
    }
    fail()
}

const LOCK_RANGES: [(&str, i64, i64, &str); 9] = [
    ("consec_loss_threshold", 1, 20, "연속 손절 횟수"),
    ("consec_loss_lookback_hours", 1, 168, "연속 손절 계산 기간(시간)"),
    ("consec_loss_unlock_minutes", 1, 1440, "연속 손절 해제 시간(분)"),
    ("whipsaw_lock_minutes", 1, 1440, "양방향 손절 잠금 시간(분)"),
    ("whipsaw_lookback_hours", 1, 48, "양방향 손절 계산 기간(시간)"),
    ("manual_lock_max_minutes", 1, 10080, "수동 잠금 최대 시간(분)"),
    ("daily_loss_warn_pct", 0, 50, "손실 경고(%)"),
    ("daily_loss_block_pct", 0, 50, "새 진입 차단(%)"),
    ("daily_loss_close_pct", 0, 50, "전부 청산(%)"),
];
const BAR_HOURS: [i64; 7] = [1, 2, 3, 4, 6, 8, 12];

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.chars().count() <= 24 && s.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_')
}

fn small_int(v: Option<&Value>, lo: i64, hi: i64) -> bool {
    is_int(v) && v.and_then(|x| x.as_i64()).map(|x| lo <= x && x <= hi).unwrap_or(false)
}

fn int_list(v: Option<&Value>, lo: i64, hi: i64) -> Option<Vec<i64>> {
    let a = v?.as_array()?;
    let mut out = vec![];
    for x in a {
        if !small_int(Some(x), lo, hi) {
            return None;
        }
        out.push(x.as_i64()?);
    }
    Some(out)
}

fn sorted_set(mut v: Vec<i64>) -> Value {
    v.sort();
    v.dedup();
    json!(v)
}

fn name_of(s: &Map<String, Value>) -> String {
    strip(&if truthy(s.get("name")) { py_str(&s["name"]) } else { String::new() })
}

fn lower_id(s: &Map<String, Value>) -> R<String> {
    let raw = if truthy(s.get("id")) { py_str(&s["id"]) } else { String::new() };
    if !raw.is_ascii() {
        return unsure("id 글자");
    }
    Ok(strip(&raw).to_lowercase())
}

fn validate_sessions(v: Option<&Value>) -> R<Value> {
    let Some(Value::Array(list)) = v else { return bad("집중 구간 목록 형식이 잘못됐습니다.") };
    if list.len() > 10 {
        return bad("집중 구간은 최대 10개까지 만들 수 있습니다.");
    }
    let mut out = vec![];
    let mut ids: Vec<String> = vec![];
    for (i, s) in list.iter().enumerate() {
        let i = i + 1;
        let Value::Object(s) = s else { return bad(format!("{i}번째 집중 구간 형식이 잘못됐습니다.")) };
        let name = name_of(s);
        let label = format!("집중 구간 '{}'", if name.is_empty() { i.to_string() } else { name.clone() });
        if name.is_empty() || name.chars().count() > 20 {
            return bad(format!("{i}번째 집중 구간 이름은 1~20자로 입력하세요."));
        }
        let sid = lower_id(s)?;
        if !valid_id(&sid) {
            return bad(format!("{label}의 id가 잘못됐습니다."));
        }
        if ids.contains(&sid) {
            return bad(format!("집중 구간 id '{sid}'가 중복됩니다."));
        }
        if sid == "event" {
            return bad("집중 구간 id 'event' 는 지표 발표일 전용 문구에 쓰여서 쓸 수 없습니다.");
        }
        ids.push(sid.clone());
        let (st, en) = (s.get("start_min"), s.get("end_min"));
        let ok = is_int(st) && is_int(en) && { let (a, b) = (as_i(st), as_i(en)); 0 <= a && a < b && b <= 1440 && a % 30 == 0 && b % 30 == 0 };
        if !ok {
            return bad(format!("{label}의 시간은 30분 단위로, 시작이 끝보다 빨라야 합니다."));
        }
        let Some(days) = int_list(s.get("weekdays"), 0, 6) else { return bad(format!("{label}의 요일이 잘못됐습니다.")) };
        if !small_int(s.get("unlock_minutes"), 5, 540) {
            return bad(format!("{label}의 해제 시간은 5~540분 사이여야 합니다."));
        }
        for key in ["enabled", "event_days"] {
            if !matches!(s.get(key), Some(Value::Bool(_))) {
                return bad(format!("{label}의 {key} 값은 true/false여야 합니다."));
            }
        }
        out.push(json!({"id": sid, "name": name, "enabled": s["enabled"], "start_min": st, "end_min": en, "weekdays": sorted_set(days),
                        "event_days": s["event_days"], "event_key_only": bool_of(s, "event_key_only", true), "unlock_minutes": s["unlock_minutes"]}));
    }
    Ok(Value::Array(out))
}

fn validate_interval(x: Option<&Value>, label: &str) -> R<Value> {
    let Some(Value::Object(x)) = x else { return bad(format!("{label}의 재확인 방식이 잘못됐습니다.")) };
    let mode = match x.get("mode") { Some(Value::String(m)) if m == "minutes" || m == "bars" => m.clone(), _ => return bad(format!("{label}의 재확인 방식이 잘못됐습니다.")) };
    let every = x.get("every").cloned().unwrap_or(Value::Null);
    if mode == "minutes" && !small_int(Some(&every), 5, 240) {
        return bad(format!("{label}의 재확인 간격은 5~240분이어야 합니다."));
    }
    if mode == "bars" {
        let inn = match &every {
            Value::Bool(b) => *b && BAR_HOURS.contains(&1),
            Value::Number(n) => n.as_f64().map(|f| BAR_HOURS.iter().any(|h| *h as f64 == f)).unwrap_or(false),
            _ => false,
        };
        if !inn {
            return bad(format!("{label}의 봉 단위는 {} 중 하나여야 합니다.", BAR_HOURS.iter().map(|h| format!("{h}시간")).collect::<Vec<_>>().join(", ")));
        }
    }
    Ok(json!({"mode": mode, "every": every}))
}

fn ranges(s: i64, e: i64) -> Vec<(i64, i64)> {
    if s < e { vec![(s, e)] } else { vec![(s, 1440), (0, e)] }
}

fn validate_checkin(v: Option<&Value>) -> R<Value> {
    let Some(Value::Array(list)) = v else { return bad("정기 재확인 규칙 목록 형식이 잘못됐습니다.") };
    if list.len() > 10 {
        return bad("정기 재확인 규칙은 최대 10개까지 만들 수 있습니다.");
    }
    let mut out: Vec<Value> = vec![];
    let mut ids: Vec<String> = vec![];
    for (i, r) in list.iter().enumerate() {
        let i = i + 1;
        let Value::Object(r) = r else { return bad(format!("{i}번째 재확인 규칙 형식이 잘못됐습니다.")) };
        let name = name_of(r);
        let label = format!("재확인 규칙 '{}'", if name.is_empty() { i.to_string() } else { name.clone() });
        if name.is_empty() || name.chars().count() > 20 {
            return bad(format!("{i}번째 재확인 규칙 이름은 1~20자로 입력하세요."));
        }
        let rid = lower_id(r)?;
        if !valid_id(&rid) || ids.contains(&rid) {
            return bad(format!("{label}의 id가 잘못됐거나 중복됩니다."));
        }
        ids.push(rid.clone());
        let (st, en) = (r.get("start_min"), r.get("end_min"));
        let ok = is_int(st) && is_int(en) && { let (a, b) = (as_i(st), as_i(en)); (0..1440).contains(&a) && (0..1440).contains(&b) && a % 30 == 0 && b % 30 == 0 && a != b };
        if !ok {
            return bad(format!("{label}의 시간은 30분 단위로, 시작과 끝이 달라야 합니다."));
        }
        if !matches!(r.get("enabled"), Some(Value::Bool(_))) {
            return bad(format!("{label}의 사용 여부 값이 잘못됐습니다."));
        }
        let iv = validate_interval(Some(&Value::Object(r.clone())), &label)?;
        out.push(json!({"id": rid, "name": name, "enabled": r["enabled"], "start_min": st, "end_min": en, "mode": iv["mode"], "every": iv["every"]}));
    }
    let on: Vec<&Value> = out.iter().filter(|r| r["enabled"] == json!(true)).collect();
    for a in 0..on.len() {
        for b in a + 1..on.len() {
            let ra = ranges(as_i(on[a].get("start_min")), as_i(on[a].get("end_min")));
            let rb = ranges(as_i(on[b].get("start_min")), as_i(on[b].get("end_min")));
            if ra.iter().any(|(s1, e1)| rb.iter().any(|(s2, e2)| s1 < e2 && s2 < e1)) {
                return bad(format!("재확인 규칙 '{}'와(과) '{}'의 시간대가 겹칩니다.", py_str(&on[a]["name"]), py_str(&on[b]["name"])));
            }
        }
    }
    Ok(Value::Array(out))
}

/// 숫자 범위 메시지에 쓰는 Python 숫자 (1 · 1.2 · 0.01)
fn lim(x: f64) -> String {
    if x == x.trunc() { format!("{}", x as i64) } else { pyf(x) }
}

const GUIDE_RANGES: [(&str, f64, f64); 11] = [
    ("minutes", 1.0, 240.0), ("repeat", 0.0, 240.0), ("gap_min", 5.0, 1440.0), ("gap_max", 5.0, 1440.0), ("count", 1.0, 100.0), ("seconds", 10.0, 3600.0),
    ("lookback", 5.0, 200.0), ("ratio", 1.2, 20.0), ("pct", 0.01, 5.0), ("min_score", 1.0, 8.0), ("streak", 2.0, 20.0),
];

fn validate_guidelines(g: &mut Map<String, Value>) -> R<()> {
    let en = bool_of(g, "enabled", true);
    set(g, "enabled", json!(en));
    let sp = bool_of(g, "sync_phrases", false);
    set(g, "sync_phrases", json!(sp));
    if !small_int(Some(&get_or(g, "cooldown_min", json!(30))), 1, 1440) {
        return bad("지침 반복 방지 시간은 1~1440분이어야 합니다.");
    }
    if !small_int(Some(&get_or(g, "entry_gap_sec", json!(60))), 5, 900) {
        return bad("나눠 진입 묶는 간격은 5~900초여야 합니다.");
    }
    let items: Vec<String> = match g.get("items") {
        None | Some(Value::Null) => vec![],
        Some(v) if !truthy(Some(v)) => vec![],
        Some(Value::Array(a)) => a.iter().map(|x| strip(&py_str(x))).filter(|x| !x.is_empty()).collect(),
        Some(_) => return unsure("지침 목록이 목록이 아님"),
    };
    if items.len() > 100 {
        return bad("지침은 100개까지 넣을 수 있습니다.");
    }
    set(g, "items", json!(items));
    let w = g.get("item_weights").cloned().filter(|v| truthy(Some(v))).unwrap_or(json!({}));
    let mut out_w = Map::new();
    if let Value::Object(w) = &w {
        for t in &items {
            let v = match py_int(Some(w.get(t).unwrap_or(&json!(1))))? { Ok(x) => x.clamp(1, 5), Err(()) => 1 };
            if v != 1 {
                out_w.insert(t.clone(), json!(v));
            }
        }
    }
    set(g, "item_weights", Value::Object(out_w));
    let mut rules = match g.get("rules") {
        Some(v) if truthy(Some(v)) => match v { Value::Object(m) => m.clone(), _ => return unsure("지침 규칙이 사전이 아님") },
        _ => Map::new(),
    };
    let dflt = defaults()["guidelines"]["rules"].as_object().cloned().unwrap_or_default();
    let keys: Vec<String> = rules.keys().cloned().collect();
    for key in keys {
        let Some(dk) = dflt.get(&key).and_then(|x| x.as_object()) else { rules.shift_remove(&key); continue };
        let Some(Value::Object(r)) = rules.get_mut(&key) else { rules.shift_remove(&key); continue };
        let e = bool_of(r, "enabled", true);
        set(r, "enabled", json!(e));
        let t = if truthy(r.get("text")) { py_str(&r["text"]) } else { String::new() };
        set(r, "text", json!(strip(&t).chars().take(500).collect::<String>()));
        for (k, lo, hi) in GUIDE_RANGES {
            if dk.contains_key(k) {
                let v = r.get(k).cloned().unwrap_or_else(|| dk[k].clone());
                let ok = match &v { Value::Number(n) => n.as_f64().map(|f| lo <= f && f <= hi).unwrap_or(false), _ => false };
                if !ok {
                    return bad(format!("지침 '{key}' 의 {k} 값은 {}~{} 사이여야 합니다. (입력: {})", lim(lo), lim(hi), py_str(&v)));
                }
                let f = v.as_f64().unwrap_or(0.0);
                set(r, k, if k == "ratio" || k == "pct" { jnum(f) } else { json!(match py_int(Some(&v))? { Ok(i) => i, Err(()) => return unsure("int") }) });
            }
        }
        if dk.contains_key("weekdays") {
            let wd = r.get("weekdays").cloned().filter(|v| truthy(Some(v))).unwrap_or(json!([]));
            let Some(l) = int_list(Some(&wd), 0, 6) else { return bad("요일은 0(월)~6(일) 숫자 목록이어야 합니다.") };
            set(r, "weekdays", sorted_set(l));
        }
        for (k, label) in [("start", "시작 시각"), ("end", "끝 시각")] {
            if dk.contains_key(k) {
                let v = r.get(k).cloned().unwrap_or_else(|| dk[k].clone());
                let s = hhmm(&v, label)?;
                set(r, k, json!(s));
            }
        }
        if dk.contains_key("gap_min") && as_i(r.get("gap_min")) > as_i(r.get("gap_max")) {
            return bad("무작위 지침의 간격은 '최소 ≤ 최대' 여야 합니다.");
        }
        if dk.contains_key("levels") {
            let lv = r.get("levels").cloned().unwrap_or_else(|| dk["levels"].clone());
            let items: Vec<Value> = match &lv {
                Value::String(s) => s.replace('%', "").replace('，', ",").replace(' ', ",").split(',').filter(|x| !strip(x).is_empty()).map(|x| json!(x)).collect(),
                v if !truthy(Some(v)) => vec![],
                Value::Array(a) => a.clone(),
                Value::Number(_) | Value::Bool(_) => return bad("증거금 경고 단계는 숫자(%)를 쉼표로 나눠 적어 주세요. 예: 10, 20, 30"),
                _ => return unsure("단계 모양"),
            };
            let mut l: Vec<f64> = vec![];
            for x in &items {
                match py_float(Some(x))? {
                    Ok(f) => {
                        let f = py_round(f, 1);
                        if !l.iter().any(|y| *y == f || (y.is_nan() && f.is_nan())) {
                            l.push(f);
                        }
                    }
                    Err(()) => return bad("증거금 경고 단계는 숫자(%)를 쉼표로 나눠 적어 주세요. 예: 10, 20, 30"),
                }
            }
            if l.iter().any(|x| x.is_nan()) {
                return bad("증거금 경고 단계는 1~1000% 사이로 1~10개까지 넣을 수 있습니다.");
            }
            l.sort_by(|a, b| a.partial_cmp(b).unwrap());
            if l.is_empty() || l.len() > 10 || l.iter().any(|x| !(1.0..=1000.0).contains(x)) {
                return bad("증거금 경고 단계는 1~1000% 사이로 1~10개까지 넣을 수 있습니다.");
            }
            set(r, "levels", Value::Array(l.into_iter().map(int_or_float).collect()));
        }
        for b in ["event_days", "us_open", "asia_open", "euro_open"] {
            if dk.contains_key(b) {
                let v = match r.get(b) { None => truthy(dk.get(b)), Some(x) => truthy(Some(x)) };
                set(r, b, json!(v));
            }
        }
    }
    set(g, "rules", Value::Object(rules));
    Ok(())
}

fn float_or(m: &Map<String, Value>, k: &str, d: Value, msg: &str) -> R<f64> {
    match py_float(Some(&get_or(m, k, d)))? {
        Ok(f) => Ok(f),
        Err(()) => bad(msg),
    }
}

fn validate(st: &mut Value) -> R<()> {
    let root = obj(st, "설정")?;
    // 잠금
    {
        let lock = obj(root.get_mut("lock").ok_or(E::Unsure("lock 없음".into()))?, "lock")?;
        for (k, lo, hi, label) in LOCK_RANGES {
            let v = lock.get(k);
            if !small_int(v, lo, hi) {
                return bad(format!("{label}은(는) {lo}~{hi} 사이 정수여야 합니다. (입력: {})", py_str(v.unwrap_or(&Value::Null))));
            }
        }
        let a = bool_of(lock, "daily_loss_enabled", false);
        set(lock, "daily_loss_enabled", json!(a));
        let b = bool_of(lock, "weekend_off", true);
        set(lock, "weekend_off", json!(b));
        let c = bool_of(lock, "whipsaw_enabled", false);
        set(lock, "whipsaw_enabled", json!(c));
        for k in ["enabled", "checkin_enabled", "consec_loss_enabled", "sessions_enabled"] {
            let v = bool_of(lock, k, true);
            set(lock, k, json!(v));
        }
        let steps: Vec<i64> = ["daily_loss_warn_pct", "daily_loss_block_pct", "daily_loss_close_pct"].iter().map(|k| as_i(lock.get(*k))).filter(|x| *x > 0).collect();
        let mut sorted = steps.clone();
        sorted.sort();
        let mut dd = sorted.clone();
        dd.dedup();
        if steps != sorted || dd.len() != steps.len() {
            return bad("일일 손실 한도는 경고 < 새 진입 차단 < 전부 청산 순서로 커져야 합니다. (안 쓰는 단계는 0)");
        }
        if a && steps.is_empty() {
            return bad("일일 손실 한도를 켜려면 단계를 하나 이상 정하세요.");
        }
        let s = validate_sessions(lock.get("sessions"))?;
        set(lock, "sessions", s);
        let c = validate_checkin(lock.get("checkin_rules"))?;
        set(lock, "checkin_rules", c);
        let d = validate_interval(lock.get("checkin_default"), "그 밖의 시간")?;
        set(lock, "checkin_default", d);
    }
    // 텔레그램
    {
        let tg = obj(root.get_mut("telegram").ok_or(E::Unsure("telegram 없음".into()))?, "telegram")?;
        for k in ["bot_token", "chat_id"] {
            let v = if truthy(tg.get(k)) { strip(&py_str(&tg[k])) } else { String::new() };
            set(tg, k, json!(v));
        }
        let v = bool_of(tg, "live_enabled", true);
        set(tg, "live_enabled", json!(v));
        let iv = get_or(tg, "live_interval_sec", json!(10));
        if !small_int(Some(&iv), 5, 300) {
            return bad(format!("실시간 현황 갱신 간격은 5~300초 사이 정수여야 합니다. (입력: {})", py_str(&iv)));
        }
        match get_or(tg, "live_position", json!("top")) {
            Value::String(p) if p == "top" || p == "bottom" => {}
            _ => return bad("실시간 현황 위치는 top 또는 bottom 이어야 합니다."),
        }
        let v = bool_of(tg, "live_grid_button", false);
        set(tg, "live_grid_button", json!(v));
        let v = bool_of(tg, "trade_sim", true);
        set(tg, "trade_sim", json!(v));
        let mult = get_or(tg, "trade_sim_mult", json!([10]));
        let raw: Vec<Value> = match &mult {
            Value::String(s) => s.replace('배', "").replace('x', "").replace('×', "").replace(' ', "").split(',').filter(|x| !x.is_empty()).map(|x| json!(x)).collect(),
            v if !truthy(Some(v)) => vec![],
            Value::Array(a) => a.clone(),
            Value::Number(_) | Value::Bool(_) => return bad("시뮬레이션 배수는 숫자로 넣어 주세요. (예: 5, 10)"),
            _ => return unsure("배수 모양"),
        };
        let mut m: Vec<f64> = vec![];
        for x in &raw {
            match py_float(Some(x))? {
                Ok(f) => m.push(f),
                Err(()) => return bad("시뮬레이션 배수는 숫자로 넣어 주세요. (예: 5, 10)"),
            }
        }
        if m.len() > 5 || m.iter().any(|x| !(0.01..=1000.0).contains(x)) {
            return bad("시뮬레이션 배수는 0.01~1000 사이로 5개까지 넣을 수 있습니다.");
        }
        set(tg, "trade_sim_mult", Value::Array(m.into_iter().map(int_or_float).collect()));
        let bs = get_or(tg, "trade_batch_sec", json!(3));
        if !small_int(Some(&bs), 0, 30) {
            return bad(format!("나눠 체결된 알림 묶기는 0~30초여야 합니다. (입력: {})", py_str(&bs)));
        }
        let mut rr = match tg.get("reason_remind") {
            Some(v) if truthy(Some(v)) => match v { Value::Object(m) => m.clone(), _ => return unsure("근거 알림 모양") },
            _ => Map::new(),
        };
        let en = bool_of(&rr, "enabled", false);
        set(&mut rr, "enabled", json!(en));
        let mode = get_or(&rr, "mode", json!("times"));
        if !matches!(&mode, Value::String(m) if m == "times" || m == "interval") {
            return bad("근거 알림 방식은 times(정해진 시각) 또는 interval(주기)이어야 합니다.");
        }
        let times = get_or(&rr, "times", json!(["22:00"]));
        let tl: Vec<Value> = match &times {
            Value::String(s) => s.replace('\n', ",").split(',').map(|x| json!(x)).collect(),
            Value::Array(a) => a.clone(),
            _ => return unsure("근거 알림 시각 모양"),
        };
        let mut out: Vec<String> = vec![];
        for t in &tl {
            if strip(&py_str(t)).is_empty() {
                continue;
            }
            let h = hhmm(t, "근거 알림 시각")?;
            if !out.contains(&h) {
                out.push(h);
            }
        }
        out.sort();
        if mode == json!("times") && en && out.is_empty() {
            return bad("근거 알림 시각을 하나 이상 넣으세요. (예: 22:00)");
        }
        if out.len() > 12 {
            return bad("근거 알림 시각은 12개까지 넣을 수 있습니다.");
        }
        set(&mut rr, "times", json!(out));
        let msg = "근거 알림 주기·기간은 숫자여야 합니다.";
        let eh = float_or(&rr, "every_hours", json!(2), msg)?;
        set(&mut rr, "every_hours", jnum(eh));
        let lh = float_or(&rr, "lookback_hours", json!(24), msg)?;
        set(&mut rr, "lookback_hours", jnum(lh));
        if !(0.5..=24.0).contains(&eh) {
            return bad("근거 알림 주기는 0.5~24시간이어야 합니다.");
        }
        if !(1.0..=(24.0 * 31.0)).contains(&lh) {
            return bad("근거 알림 기간은 1시간~31일이어야 합니다.");
        }
        let s = hhmm(&get_or(&rr, "start", json!("08:00")), "근거 알림 시작 시각")?;
        set(&mut rr, "start", json!(s));
        let e = hhmm(&get_or(&rr, "end", json!("23:00")), "근거 알림 끝 시각")?;
        set(&mut rr, "end", json!(e));
        set(tg, "reason_remind", Value::Object(rr));
    }
    // 접속
    {
        let ac = obj(root.get_mut("access").ok_or(E::Unsure("access 없음".into()))?, "access")?;
        let mode = match ac.get("mode") { Some(Value::String(m)) if ["open", "tailscale", "lan", "public"].contains(&m.as_str()) => m.clone(), _ => return bad("접속 방식은 open, tailscale, lan, public 중 하나여야 합니다.") };
        if mode == "public" && !truthy(ac.get("password_hash")) {
            return bad("공개 서버 방식은 비밀번호를 먼저 정해야 합니다.");
        }
        if !small_int(Some(&get_or(ac, "session_days", json!(30))), 1, 365) {
            return bad("로그인 유지 기간은 1~365일이어야 합니다.");
        }
    }
    validate_guidelines(obj(root.get_mut("guidelines").ok_or(E::Unsure("guidelines 없음".into()))?, "guidelines")?)?;
    {
        let ar = obj(root.get_mut("admin_remote").ok_or(E::Unsure("admin_remote 없음".into()))?, "admin_remote")?;
        let en = truthy(ar.get("enabled"));
        set(ar, "enabled", json!(en));
        if en && !truthy(ar.get("password_hash")) {
            return bad("관리 화면 원격 접속을 켜려면 관리자 비밀번호를 먼저 정하세요.");
        }
        if !small_int(Some(&get_or(ar, "session_days", json!(7))), 1, 90) {
            return bad("관리 화면 로그인 유지 기간은 1~90일이어야 합니다.");
        }
    }
    {
        let oa = obj(root.get_mut("oanda").ok_or(E::Unsure("oanda 없음".into()))?, "oanda")?;
        let t = if truthy(oa.get("token")) { strip(&py_str(&oa["token"])) } else { String::new() };
        set(oa, "token", json!(t));
        if !matches!(oa.get("env"), Some(Value::String(e)) if e == "practice" || e == "live") {
            return bad("OANDA 환경은 practice(연습) 또는 live(실계좌)여야 합니다.");
        }
    }
    {
        let gr = obj(root.get_mut("grid").ok_or(E::Unsure("grid 없음".into()))?, "grid")?;
        for (k, nm) in [("min_gap_ktr", "손절 여유(KTR)"), ("ktr_stop_gap", "KTR 거래 손절 여유")] {
            let f = match py_float(gr.get(k))? { Ok(f) => py_round(f, 3), Err(()) => return bad(format!("{nm}는 숫자여야 합니다.")) };
            set(gr, k, jnum(f));
            if !(0.1..=10.0).contains(&f) {
                return bad(format!("{nm}는 0.1~10 이어야 합니다."));
            }
        }
        let a = truthy(gr.get("addon_auto"));
        let b = bool_of(gr, "addon_ask", true);
        set(gr, "addon_auto", json!(a));
        set(gr, "addon_ask", json!(b));
        let c = bool_of(gr, "addon_sl_follow", true);
        set(gr, "addon_sl_follow", json!(c));
        if !matches!(gr.get("addon_tf"), Some(Value::String(t)) if ["2m", "5m", "10m", "1h"].contains(&t.as_str())) {
            return bad("추가 리밋 시간봉은 2분·5분·10분·1시간 중 하나여야 합니다.");
        }
        if !matches!(gr.get("addon_src"), Some(Value::String(t)) if t == "mt5" || t == "oanda") {
            return bad("추가 리밋 시세는 mt5 또는 oanda 여야 합니다.");
        }
        let f = match py_float(gr.get("addon_mult"))? { Ok(f) => py_round(f, 3), Err(()) => return bad("추가 리밋 거리(KTR)는 숫자여야 합니다.") };
        set(gr, "addon_mult", jnum(f));
        if !(0.1..=10.0).contains(&f) {
            return bad("추가 리밋 거리(KTR)는 0.1~10 이어야 합니다.");
        }
        let nv = if truthy(gr.get("addon_n")) { gr["addon_n"].clone() } else { json!(1) };
        let n = match py_int(Some(&nv))? { Ok(n) => n, Err(()) => return bad("추가 리밋 개수(N)는 숫자여야 합니다.") };
        set(gr, "addon_n", json!(n));
        if !(1..=10).contains(&n) {
            return bad("추가 리밋 개수(N)는 1~10 이어야 합니다.");
        }
        if !matches!(gr.get("addon_lot"), Some(Value::String(t)) if t == "fill" || t == "total") {
            return bad("추가 리밋 랏은 fill(체결 한 번 크기) 또는 total(첫 진입 합계) 이어야 합니다.");
        }
    }
    {
        let ev = obj(root.get_mut("events").ok_or(E::Unsure("events 없음".into()))?, "events")?;
        let hl = ev.get("highlight").cloned().filter(|v| truthy(Some(v))).unwrap_or(json!([]));
        let l: Vec<Value> = match hl {
            Value::String(s) => s.replace('\n', ",").split(',').map(|x| json!(x)).collect(),
            Value::Array(a) => a,
            _ => return bad("강조할 단어는 쉼표로 나눠 넣어 주세요."),
        };
        let mut out: Vec<String> = vec![];
        for w in &l {
            let s = strip(&py_str(w));
            if !s.is_empty() && !out.contains(&s) {
                out.push(s);
            }
        }
        if out.len() > 60 || out.iter().any(|w| w.chars().count() > 40) {
            return bad("강조할 단어는 60개까지, 한 단어는 40자까지 넣을 수 있습니다.");
        }
        set(ev, "highlight", json!(out));
    }
    {
        let d = root.get("display").cloned().filter(|v| truthy(Some(v))).unwrap_or(json!({}));
        let dm = match &d { Value::Object(m) => m.clone(), _ => return unsure("display 모양") };
        set(root, "display", json!({"krw": bool_of(&dm, "krw", false), "krw_balance": bool_of(&dm, "krw_balance", false), "krw_sltp": bool_of(&dm, "krw_sltp", true)}));
    }
    {
        let pn = obj(root.get_mut("pnl").ok_or(E::Unsure("pnl 없음".into()))?, "pnl")?;
        let w = py_round(float_or(pn, "withdraw_pct", json!(50), "출금 규칙 %는 숫자여야 합니다.")?, 2);
        set(pn, "withdraw_pct", jnum(w));
        if !(0.0..=100.0).contains(&w) {
            return bad("출금 규칙 %는 0~100 이어야 합니다.");
        }
        let de = bool_of(pn, "donate_enabled", false);
        set(pn, "donate_enabled", json!(de));
        let d = py_round(float_or(pn, "donate_pct", json!(10), "기부 %는 숫자여야 합니다.")?, 2);
        set(pn, "donate_pct", jnum(d));
        if !(0.0 < d && d <= 100.0) {
            return bad("기부 %는 0~100 이어야 합니다.");
        }
    }
    Ok(())
}

/// update_settings(patch) - 합치고 확인하고 저장 → 저장된 전체 설정 (dry = 저장 안 하고 결과만)
pub fn update(data: &Path, patch: &Value, dry: bool, expect: Option<&Value>) -> R<Value> {
    if !patch.is_object() {
        return unsure("patch 가 사전이 아님");
    }
    let _g = WRITE.lock().map_err(|_| E::Unsure("잠금".into()))?;
    let cur = get(data)?;
    let mut p = patch.clone();
    migrate_legacy(&mut p)?;
    let mut merged = deep_merge(&cur, &p);
    validate(&mut merged)?;
    if let Some(e) = expect {
        if e != &merged {
            return Err(E::Diff(merged));
        }
    }
    if dry {
        let mut m = merged;
        migrate_legacy(&mut m)?;
        migrate_events(&mut m);
        return Ok(deep_merge(defaults(), &m));
    }
    let body = serde_json::to_vec_pretty(&merged).map_err(|e| E::Unsure(e.to_string()))?;
    let tmp = data.join("settings.json.rs.tmp");
    std::fs::write(&tmp, body).map_err(|e| E::Unsure(format!("쓰기 실패: {e}")))?;
    std::fs::rename(&tmp, data.join("settings.json")).map_err(|e| E::Unsure(format!("바꿔 넣기 실패: {e}")))?;
    get(data)
}
