//! 🌤 아침 날씨 (services/weather_brief.py loop 와 같은 글 · 같은 때)
//!   30초마다: data/weather.json 의 시각(기본 07:00) ~ 3시간 안이고 오늘 안 보냈으면 Open-Meteo 날씨 → 메인 대화방
//!   아래 컨디션 버튼 (cond:g|n|b:날짜 - 누르면 Python) · 보낸 날짜를 weather.json "sent" 에 적음
//!   /날씨 · /컨디션 명령 · 동네 찾기는 Python · data/rust_weather.off 가 있으면 안 함

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub static RUNNING: AtomicBool = AtomicBool::new(false);
const WARN_DIFF: f64 = 10.0;
const WARN_DROP: f64 = 5.0;
const LOOP_SEC: u64 = 30;
const UA: &str = "TraderOS/1.0 (personal trading assistant)";

fn wmo(code: &Value) -> (&'static str, &'static str) {
    let table: [(&[i64], &str, &str); 8] = [
        (&[0], "☀️", "맑음"), (&[1, 2], "🌤", "구름 조금"), (&[3], "☁️", "흐림"), (&[45, 48], "🌫", "안개"),
        (&[51, 53, 55, 56, 57], "🌦", "이슬비"), (&[61, 63, 65, 66, 67, 80, 81, 82], "🌧", "비"),
        (&[71, 73, 75, 77, 85, 86], "🌨", "눈"), (&[95, 96, 99], "⛈", "뇌우"),
    ];
    let v = match code {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(*b as i64 as f64),
        _ => None,
    };
    if let Some(v) = v {
        for (codes, e, t) in table {
            if codes.iter().any(|c| *c as f64 == v) {
                return (e, t);
            }
        }
    }
    ("🌡", "날씨")
}

/// 숫자 · None (그 밖은 Python 이 오류)
fn num(v: Option<&Value>) -> Result<Option<f64>, ()> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_f64().map(Some).ok_or(()),
        Some(Value::Bool(b)) => Ok(Some(*b as i64 as f64)),
        _ => Err(()),
    }
}

fn t0(v: Option<f64>) -> String {
    match v {
        None => "-".into(),
        Some(x) => format!("{}°", f0(x)),
    }
}

fn f0(x: f64) -> String {
    let s = format!("{:.0}", x);
    if s == "-0" { "-0".into() } else { s }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// weather_text(place, d, today) → 글 (None = Python 이 오류 낼 모양)
pub fn weather_text(place: &str, d: &Value, today: &str) -> Option<String> {
    if !d.is_object() {
        return None;
    }
    let empty = Value::Object(Map::new());
    let dl = match d.get("daily") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => v,
        _ => &empty,
    };
    let dl = dl.as_object()?;
    let days: Vec<Value> = match dl.get("time") {
        Some(Value::Array(a)) => a.clone(),
        Some(v) if crate::pyfmt::truthy(Some(v)) => return None,
        _ => vec![],
    };
    let i: usize = match days.iter().position(|x| x.as_str() == Some(today)) {
        Some(i) => i,
        None => if days.len() > 1 { 1 } else { 0 },
    };
    let arr = |k: &str| -> Option<&Vec<Value>> { dl.get(k)?.as_array() };
    let mx = num(arr("temperature_2m_max")?.get(i)).ok()?;
    let mn_list = arr("temperature_2m_min")?;
    let mn = num(mn_list.get(i)).ok()?;
    if arr("temperature_2m_max")?.get(i).is_none() || mn_list.get(i).is_none() {
        return None;                                     // IndexError
    }
    let pmn = if i > 0 { num(mn_list.get(i - 1)).ok()? } else { None };
    let rain = match dl.get("precipitation_probability_max") {
        Some(Value::Array(a)) if !a.is_empty() => { if a.get(i).is_none() { return None; } num(a.get(i)).ok()? }
        Some(v) if crate::pyfmt::truthy(Some(v)) => return None,
        _ => { if i >= days.len() { return None; } None }
    };
    let code = match dl.get("weather_code") {
        Some(Value::Array(a)) if !a.is_empty() => a.get(i)?.clone(),
        Some(v) if crate::pyfmt::truthy(Some(v)) => return None,
        _ => { if i >= days.len() { return None; } Value::Null }
    };
    let (e, txt) = wmo(&code);
    let cur = match d.get("current") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => v.as_object()?.clone(),
        _ => Map::new(),
    };
    let diff = match (mx, mn) { (Some(a), Some(b)) => Some(a - b), _ => None };
    let mut out = vec![
        format!("{e} <b>오늘 날씨</b> · {}", esc(place)),
        format!("{txt} · 최저 {} / 최고 {}{}", t0(mn), t0(mx), diff.map(|x| format!(" (일교차 {}°)", f0(x))).unwrap_or_default()),
    ];
    if let (Some(p), Some(m)) = (pmn, mn) {
        if (m - p).abs() >= 1.0 {
            out.push(format!("최저기온이 어제보다 {}° {}", f0((m - p).abs()), if m < p { "낮아요" } else { "높아요" }));
        }
    }
    let mut extra = vec![];
    if let Some(r) = rain {
        extra.push(format!("강수 확률 {}%", f0(r)));
    }
    let ct = num(cur.get("temperature_2m")).ok()?;
    if let Some(t) = ct {
        let ap = num(cur.get("apparent_temperature")).ok()?;
        extra.push(format!("지금 {} (체감 {})", t0(Some(t)), t0(ap)));
    }
    if !extra.is_empty() {
        out.push(extra.join(" · "));
    }
    let mut warn = vec![];
    if let Some(x) = diff {
        if x >= WARN_DIFF {
            warn.push(format!("일교차가 {}°로 커요", f0(x)));
        }
    }
    if let (Some(p), Some(m)) = (pmn, mn) {
        if p - m > WARN_DROP {
            warn.push("갑자기 추워졌어요".to_string());
        }
    }
    if !warn.is_empty() {
        out.push(format!("\n⚠ {}. 감기 조심하고, 컨디션이 안 좋으면 크기를 줄이세요.", warn.join(" · ")));
    }
    Some(out.join("\n"))
}

fn load(p: &Path) -> Option<Map<String, Value>> {
    match std::fs::read(p) {
        Err(_) => Some(Map::new()),
        Ok(b) => match serde_json::from_slice::<Value>(&b) {
            Ok(Value::Object(m)) => Some(m),
            Ok(_) => None,                    // Python: {**DEFAULTS, **list} 오류
            Err(_) => Some(Map::new()),        // Python: ValueError → {}
        },
    }
}

fn cfg(data: &Path) -> Option<Map<String, Value>> {
    let mut c = Map::new();
    c.insert("enabled".into(), json!(true));
    c.insert("place".into(), json!(""));
    c.insert("lat".into(), Value::Null);
    c.insert("lon".into(), Value::Null);
    c.insert("hour".into(), json!(7));
    c.insert("minute".into(), json!(0));
    for (k, v) in load(&data.join("weather.json"))? {
        c.insert(k, v);
    }
    Some(c)
}

fn kst_now() -> (i64, String, i64) {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) + 9 * 3600;
    let days = t.div_euclid(86400);
    let (y, m, d) = crate::lock::civil_from_days(days);
    (days, format!("{y:04}-{m:02}-{d:02}"), t.rem_euclid(86400))
}

async fn forecast(http: &reqwest::Client, lat: &Value, lon: &Value) -> Option<Value> {
    let base = std::env::var("TRADEROS_WEATHER_API").unwrap_or_else(|_| "https://api.open-meteo.com".into());   // 시험용으로만 바꿈
    let f = |v: &Value| crate::settings::py_str(v);
    let r = http.get(format!("{base}/v1/forecast")).header("User-Agent", UA).timeout(std::time::Duration::from_secs(10))
        .query(&[("latitude", f(lat)), ("longitude", f(lon)), ("timezone", "Asia/Seoul".into()), ("past_days", "1".into()), ("forecast_days", "2".into()),
                 ("daily", "temperature_2m_max,temperature_2m_min,precipitation_probability_max,weather_code".into()),
                 ("current", "temperature_2m,apparent_temperature,weather_code".into())])
        .send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    r.json::<Value>().await.ok()
}

fn save_sent(data: &Path, today: &str) {
    // save_cfg({"sent": today}) - 기본값과 합친 것 전체를 씀 (Python 과 같게)
    let Some(mut c) = cfg(data) else { return };
    c.insert("sent".into(), json!(today));
    let p = data.join("weather.json");
    let tmp = data.join("weather.json.tmp");
    if let Ok(s) = serde_json::to_string(&Value::Object(c)) {
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

/// 텔레그램 /날씨 (인자 없이) - 오늘 날씨 + 아침 알림 상태 · 동네를 안 정했거나 못 가져오면 None → Python
pub async fn cmd_view(data: &Path, http: &reqwest::Client) -> Option<String> {
    let c = cfg(data)?;
    if c.get("lat").map(|v| v.is_null()).unwrap_or(true) {
        return None;
    }
    let (_, today, _) = kst_now();
    let d = forecast(http, &c["lat"], &c["lon"]).await?;
    let Some(Value::String(place)) = c.get("place").cloned() else { return None };
    let text = weather_text(&place, &d, &today)?;
    let state = if crate::pyfmt::truthy(c.get("enabled")) {
        format!("매일 {:02}:{:02}", c.get("hour")?.as_i64()?, c.get("minute")?.as_i64()?)
    } else {
        "꺼짐 (/날씨 켜기)".into()
    };
    Some(format!("{text}\n\n<i>아침 알림: {state} · 바꾸기 /날씨 도움말</i>"))
}

pub async fn check_once(data: &Path, http: &reqwest::Client, py: &str) {
    let Some(c) = cfg(data) else { return };
    let (days, today, sec) = kst_now();
    let (Some(h), Some(m)) = (c["hour"].as_i64(), c["minute"].as_i64()) else { return };
    if !(0..24).contains(&h) || !(0..60).contains(&m) {
        return;
    }
    let _ = days;
    let due = h * 3600 + m * 60;
    let enabled = crate::pyfmt::truthy(c.get("enabled"));
    let has_lat = !c.get("lat").map(|v| v.is_null()).unwrap_or(true);
    let sent = c.get("sent").and_then(|v| v.as_str()).map(|s| s == today).unwrap_or(false);
    if !(enabled && has_lat && !sent && due <= sec && sec < due + 3 * 3600) {
        return;
    }
    let Some(d) = forecast(http, &c["lat"], &c["lon"]).await else { return };
    let Some(Value::String(place)) = c.get("place").cloned() else { return };
    let Some(text) = weather_text(&place, &d, &today) else { return };
    let text = format!("{text}\n\n<b>오늘 컨디션은 어때요?</b>");
    let markup = json!({"inline_keyboard": [[
        {"text": "😀 좋음", "callback_data": format!("cond:g:{today}")},
        {"text": "😐 보통", "callback_data": format!("cond:n:{today}")},
        {"text": "🤒 안 좋음", "callback_data": format!("cond:b:{today}")},
    ]]});
    let nc = crate::notify::Ctx { data, http, py };
    if crate::notify::main_html(&nc, "weather", &text, &markup).await.is_none() {
        return;                                  // 설정이 애매 - 다음에 다시 (Python 도 오류면 안 적음)
    }
    save_sent(data, &today);
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    if data.join("rust_weather.off").exists() {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(std::env::var("TRADEROS_WEATHER_WAIT").ok().and_then(|x| x.parse().ok()).unwrap_or(50))).await;
    loop {
        check_once(&data, &http, &py).await;
        tokio::time::sleep(std::time::Duration::from_secs(LOOP_SEC)).await;
    }
}
