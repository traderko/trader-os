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

// ── 텔레그램 /날씨 인자 · 동네 고르기 버튼 (services/weather_brief.py cmd · _set_place · button) ──

const HELP: &str = "<b>/날씨 사용법</b>\n• <code>/날씨</code> - 오늘 날씨\n• <code>/날씨 서울 강남구</code> - 동네 정하기 (시 · 구, 시 · 군 · 동 모두 됨)\n• <code>/날씨 시간 7:30</code> - 아침 알림 시각\n• <code>/날씨 끄기</code> · <code>/날씨 켜기</code> - 아침 알림 끄고 켜기\n아침 알림에는 일교차(10° 이상) · 갑자기 추워짐 경고와 컨디션 체크 버튼이 붙습니다. 기록은 <code>/컨디션</code>";

/// save_cfg(patch) - {**cfg(), **patch} 를 씀 (json.dump ensure_ascii=False)
fn save_cfg(data: &Path, patch: Map<String, Value>) -> Option<Map<String, Value>> {
    let mut c = cfg(data)?;
    for (k, v) in patch {
        c.insert(k, v);
    }
    let p = data.join("weather.json");
    let tmp = data.join("weather.json.tmp");
    std::fs::write(&tmp, crate::py_dumps(&Value::Object(c.clone()))).ok()?;
    std::fs::rename(&tmp, &p).ok()?;
    Some(c)
}

fn hm(c: &Map<String, Value>) -> Option<String> {
    Some(format!("{:02}:{:02}", c.get("hour")?.as_i64()?, c.get("minute")?.as_i64()?))
}

/// Python int() 로 읽을 수 있는 쉬운 모양만 (부호 + ASCII 숫자) - Ok(None) = ValueError · Err = 애매 (Python 에게)
fn py_int(s: &str) -> Result<Option<i64>, ()> {
    if s.chars().any(|c| !c.is_ascii() || c == '_' || c.is_ascii_whitespace()) {
        return Err(());                            // 유니코드 숫자 · 1_0 · 앞뒤 공백 - Python int() 가 받을 수도
    }
    let b = s.strip_prefix(['+', '-']).unwrap_or(s);
    if b.is_empty() || !b.chars().all(|c| c.is_ascii_digit()) {
        return Ok(None);
    }
    Ok(Some(s.parse::<i64>().unwrap_or(i64::MAX)))
}

fn place_text(c: &Map<String, Value>) -> Option<String> {
    Some(if crate::pyfmt::truthy(c.get("enabled")) { format!("매일 {}", hm(c)?) } else { "꺼짐 (/날씨 켜기)".into() })
}

/// 동네 찾기 (geocode) - [{"name", "lat", "lon"}] 최대 5곳
async fn geocode(http: &reqwest::Client, q: &str) -> Vec<Map<String, Value>> {
    let nom = std::env::var("TRADEROS_GEO_API").unwrap_or_else(|_| "https://nominatim.openstreetmap.org".into());
    let om = std::env::var("TRADEROS_GEO2_API").unwrap_or_else(|_| "https://geocoding-api.open-meteo.com".into());
    let mut out: Vec<Map<String, Value>> = vec![];
    let r = http.get(format!("{nom}/search")).header("User-Agent", UA).timeout(std::time::Duration::from_secs(10))
        .query(&[("q", q), ("format", "jsonv2"), ("limit", "5"), ("countrycodes", "kr"), ("accept-language", "ko")]).send().await;
    if let Ok(r) = r {
        if let Ok(Value::Array(xs)) = r.json::<Value>().await {
            for x in xs {
                if !x.is_object() {
                    break;
                }
                let dn = match x.get("display_name") { None => String::new(), Some(Value::String(s)) => s.clone(), Some(_) => break };
                let parts: Vec<&str> = dn.split(',').map(|p| p.trim()).filter(|p| !p.is_empty() && *p != "대한민국" && !p.chars().all(|c| c.is_numeric())).collect();
                let mut name: Vec<&str> = parts.iter().take(3).cloned().collect();
                name.reverse();
                let name = if name.is_empty() { q.to_string() } else { name.join(" ") };
                let f = |k: &str| -> Option<f64> {
                    match x.get(k)? {
                        Value::String(s) => match crate::pyfmt::float(&Value::String(s.clone())) { Some(Ok(v)) => Some(v), _ => None },
                        Value::Number(n) => n.as_f64(),
                        _ => None,
                    }
                };
                let (Some(lat), Some(lon)) = (f("lat"), f("lon")) else { break };
                let mut m = Map::new();
                m.insert("name".into(), json!(name));
                m.insert("lat".into(), json!(lat));
                m.insert("lon".into(), json!(lon));
                out.push(m);
            }
        }
    }
    if out.is_empty() {
        let words: Vec<&str> = q.split_whitespace().collect();
        if let Some(last) = words.last() {
            let r = http.get(format!("{om}/v1/search")).header("User-Agent", UA).timeout(std::time::Duration::from_secs(10))
                .query(&[("name", *last), ("count", "10"), ("language", "ko"), ("countryCode", "KR")]).send().await;
            if let Ok(r) = r {
                if let Ok(v) = r.json::<Value>().await {
                    let mut rows: Vec<Value> = v.get("results").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                    let sv = |x: &Value, k: &str| -> Result<String, ()> {
                        match x.get(k) { None | Some(Value::Null) => Ok(String::new()), Some(Value::String(s)) => Ok(s.clone()), Some(v) if !crate::pyfmt::truthy(Some(v)) => Ok(String::new()), _ => Err(()) }
                    };
                    let mut ok = true;
                    if words.len() > 1 {
                        let w0: String = words[0].chars().take(2).collect();
                        let mut keyed = vec![];
                        for x in rows.drain(..) {
                            match (sv(&x, "admin1"), sv(&x, "admin2")) {
                                (Ok(a), Ok(b)) => keyed.push((!(format!("{a}{b}").contains(&w0)), x)),
                                _ => { ok = false; break; }
                            }
                        }
                        keyed.sort_by_key(|(k, _)| *k);
                        rows = keyed.into_iter().map(|(_, x)| x).collect();
                    }
                    if ok {
                        for x in rows.into_iter().take(5) {
                            let mut ps = vec![];
                            let mut bad = false;
                            for k in ["admin1", "admin2", "name"] {
                                match x.get(k) {
                                    None | Some(Value::Null) => {}
                                    Some(Value::String(s)) if s.is_empty() || s == "대한민국" => {}
                                    Some(Value::String(s)) => ps.push(s.clone()),
                                    Some(v) if !crate::pyfmt::truthy(Some(v)) => {}
                                    Some(_) => { bad = true; }
                                }
                            }
                            let (Some(lat), Some(lon)) = (x.get("latitude").cloned(), x.get("longitude").cloned()) else { break };
                            if bad {
                                break;
                            }
                            let mut m = Map::new();
                            m.insert("name".into(), json!(ps.join(" ")));
                            m.insert("lat".into(), lat);
                            m.insert("lon".into(), lon);
                            out.push(m);
                        }
                    }
                }
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.into_iter().filter(|x| seen.insert(x["name"].as_str().unwrap_or("").to_string())).collect()
}

/// _set_place - 저장하고 보여 줄 글
async fn set_place(data: &Path, http: &reqwest::Client, x: &Map<String, Value>) -> Option<String> {
    let mut p = Map::new();
    for k in ["name", "lat", "lon"] {
        p.insert(if k == "name" { "place".into() } else { k.into() }, x.get(k)?.clone());
    }
    p.insert("cands".into(), json!([]));
    let c = save_cfg(data, p)?;
    let Value::String(name) = x.get("name")?.clone() else { return None };
    let mut text = format!("📍 날씨 동네: <b>{}</b>", esc(&name));
    if let Some(Value::String(place)) = c.get("place") {
        let (_, today, _) = kst_now();
        if let Some(d) = forecast(http, &c["lat"], &c["lon"]).await {
            if let Some(w) = weather_text(place, &d, &today) {
                text += &format!("\n\n{w}");
            }
        }
    }
    text += &format!("\n\n<i>아침 알림: {}</i>", place_text(&c)?);
    Some(text)
}

/// /날씨 <인자> - None = Python 에게
pub async fn cmd(data: &Path, http: &reqwest::Client, arg: &str) -> Option<Vec<(String, Option<Value>)>> {
    if data.join("rust_weather_cmd.off").exists() {
        return None;
    }
    let a = crate::tgcmd::py_strip_pub(arg);
    let c = cfg(data)?;
    if ["끄기", "꺼", "off", "켜기", "켜", "on"].contains(&a.as_str()) {
        let mut p = Map::new();
        p.insert("enabled".into(), json!(["켜기", "켜", "on"].contains(&a.as_str())));
        let c = save_cfg(data, p)?;
        let on = crate::pyfmt::truthy(c.get("enabled"));
        let t = format!("🌤 아침 날씨 알림: <b>{}</b>{}", if on { "켜짐" } else { "꺼짐" }, if on { format!(" · 매일 {}", hm(&c)?) } else { String::new() });
        return Some(vec![(t, None)]);
    }
    if let Some(rest) = a.strip_prefix("시간") {
        let v = crate::tgcmd::py_strip_pub(rest).replace('시', ":").replace('분', "").replace(' ', "");
        let mut sp: Vec<&str> = v.split(':').collect();
        sp.push("0");
        let (h, m) = (py_int(sp[0]).ok()?, if sp[1].is_empty() { Some(0) } else { py_int(sp[1]).ok()? });
        match (h, m) {
            (Some(h), Some(m)) if (0..=23).contains(&h) && (0..=59).contains(&m) => {
                let mut p = Map::new();
                p.insert("hour".into(), json!(h));
                p.insert("minute".into(), json!(m));
                save_cfg(data, p)?;
                return Some(vec![(format!("⏰ 아침 날씨 알림을 매일 <b>{h:02}:{m:02}</b>에 보냅니다."), None)]);
            }
            _ => return Some(vec![("예: <code>/날씨 시간 7:30</code>".into(), None)]),
        }
    }
    if ["도움말", "help", "?"].contains(&a.as_str()) {
        return Some(vec![(HELP.into(), None)]);
    }
    if !a.is_empty() {
        let found = geocode(http, &a).await;
        if found.is_empty() {
            return Some(vec![(format!("'{}' 를 찾지 못했습니다. <code>/날씨 서울 강남구</code> 처럼 시 · 구로 넣어 보세요.", esc(&a)), None)]);
        }
        if found.len() == 1 {
            return Some(vec![(set_place(data, http, &found[0]).await?, None)]);
        }
        let mut p = Map::new();
        p.insert("cands".into(), Value::Array(found.iter().cloned().map(Value::Object).collect()));
        save_cfg(data, p)?;
        let kb = json!({"inline_keyboard": found.iter().enumerate().map(|(i, x)| json!([{"text": x["name"], "callback_data": format!("wx:pick:{i}")}])).collect::<Vec<_>>()});
        return Some(vec![("📍 어느 곳인가요?".into(), Some(kb))]);
    }
    if c.get("lat").map(|v| v.is_null()).unwrap_or(true) {
        return Some(vec![(format!("아직 동네를 정하지 않았습니다.\n\n{HELP}"), None)]);
    }
    match cmd_view(data, http).await {
        Some(t) => Some(vec![(t, None)]),
        None if crate::nopy() => Some(vec![("⚠️ 날씨를 가져오지 못했습니다: 날씨 서버에 닿지 못했어요".into(), None)]),
        None => None,
    }
}

/// 버튼 wx:pick:<i> · cond:<g|n|b>:<날짜> - 답(answerCallbackQuery 글) · None = Python 에게
pub async fn button(data: &Path, http: &reqwest::Client, tg: &reqwest::Client, base: &str, token: &str, cid: &str, d: &str, msg: &Value) -> Option<String> {
    if data.join("rust_weather_cmd.off").exists() {
        return None;
    }
    let p: Vec<&str> = d.split(':').collect();
    let mid = msg.get("message_id").cloned().filter(|v| crate::pyfmt::truthy(Some(v)));
    let edit = |text: String, kb: Option<Value>| {
        let mut b = json!({"chat_id": cid, "message_id": mid.clone(), "text": text, "parse_mode": "HTML"});
        if let Some(k) = kb {
            b["reply_markup"] = k;
        }
        async move { let _ = tg.post(format!("{base}/bot{token}/editMessageText")).json(&b).timeout(std::time::Duration::from_secs(15)).send().await; }
    };
    if p[0] == "wx" && p.len() > 2 && p[1] == "pick" {
        let c = cfg(data)?;
        let cands = match c.get("cands") { None | Some(Value::Null) => vec![], Some(Value::Array(a)) => a.clone(), Some(v) if !crate::pyfmt::truthy(Some(v)) => vec![], _ => return None };
        let i = match py_int(p[2]) { Ok(Some(i)) => i, Ok(None) => return Some("다시 /날씨 동네 로 찾아 주세요".into()), Err(()) => return None };
        let idx = if i < 0 { cands.len() as i64 + i } else { i };
        let Some(Value::Object(x)) = (idx >= 0).then(|| cands.get(idx as usize)).flatten().cloned() else {
            return if idx >= 0 && (idx as usize) < cands.len() { None } else { Some("다시 /날씨 동네 로 찾아 주세요".into()) };
        };
        let text = set_place(data, http, &x).await?;
        if mid.is_some() {
            edit(text, None).await;
        } else {
            crate::tg::send(tg, base, token, cid, &text, None).await;
        }
        return Some("정했습니다".into());
    }
    if p[0] == "cond" && p.len() > 2 && ["g", "n", "b"].contains(&p[1]) {
        let day = p[2];
        // set_condition
        let mut recs: Map<String, Value> = match std::fs::read(data.join("condition.json")) {
            Ok(b) => match serde_json::from_slice::<Value>(&b) { Ok(Value::Object(m)) => m, Ok(_) => return None, Err(_) => Map::new() },
            Err(_) => Map::new(),
        };
        recs.insert(day.to_string(), json!(p[1]));
        let tmp = data.join("condition.json.tmp");
        std::fs::write(&tmp, crate::py_dumps(&Value::Object(recs))).ok()?;
        std::fs::rename(&tmp, data.join("condition.json")).ok()?;
        let name = match p[1] { "g" => "😀 좋음", "n" => "😐 보통", _ => "🤒 안 좋음" };
        let old = msg.get("text").and_then(|x| x.as_str()).unwrap_or("");
        if mid.is_some() && old.starts_with("🩺") {
            let (t, _) = crate::cond::view(data)?;
            edit(t, Some(crate::cond::markup(day))).await;
        } else if mid.is_some() {
            let base_txt = old.rsplit_once("\n\n🩺").map(|(a, _)| a).unwrap_or(old);
            let dd: String = day.chars().skip(5).collect();
            edit(format!("{}\n\n🩺 {dd} 컨디션: <b>{name}</b>", esc(base_txt)), Some(json!({"inline_keyboard": []}))).await;
        }
        if p[1] == "b" {
            let kb = json!({"inline_keyboard": [[{"text": "🔒 오늘 끝까지 잠그기", "callback_data": "lk:ask:day"}, {"text": "🔒 2시간", "callback_data": "lk:ask:120"}]]});
            crate::tg::send(tg, base, token, cid, "🤒 몸이 안 좋은 날은 판단력과 참을성이 먼저 떨어지고, 빨리 만회하고 싶은 마음이 커지기 쉬워요.\n오늘은 쉬는 게 가장 좋은 매매예요. 하더라도 <b>크기는 절반 이하, 진입은 한 번만</b> 하세요.", Some(kb)).await;
        }
        return Some(format!("기록했어요: {name}"));
    }
    Some(String::new())
}
