//! 📦 /묶기 (/batch) - 나눠 체결 알림 묶기 시간 · 최근 체결 기록 (services/telegram_batch.py report 와 같은 글)
//!   기록은 Rust 가 들고 있음: 체결 도착 (tn.rs notify_trade) · POST /trades 처리 시간 (front.rs) · 서버가 멈췄던 때 (아래 lag_watch)
use serde_json::{json, Value};
use std::sync::Mutex;

static ARR: Mutex<Vec<Value>> = Mutex::new(Vec::new());
static REQ: Mutex<Vec<(f64, f64, u16)>> = Mutex::new(Vec::new());
static LAG: Mutex<Vec<(f64, f64)>> = Mutex::new(Vec::new());

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn arrive(rec: &Value) {
    let mut a = ARR.lock().unwrap();
    a.push(rec.clone());
    let n = a.len();
    if n > 40 {
        a.drain(..n - 40);
    }
}

pub fn sent(rid: &str, n: usize) {
    for r in ARR.lock().unwrap().iter_mut().rev() {
        if r["id"].as_str() == Some(rid) {
            r["sent"] = json!(n);
            break;
        }
    }
}

pub fn request(start: f64, end: f64, status: u16) {
    let mut a = REQ.lock().unwrap();
    a.push((start, end, status));
    let n = a.len();
    if n > 80 {
        a.drain(..n - 80);
    }
}

/// main.py _loop_lag_watch 와 같게: 0.25초 자고 0.5초 넘게 늦으면 기록
pub async fn lag_watch() {
    loop {
        let t0 = std::time::Instant::now();
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let lag = t0.elapsed().as_secs_f64() - 0.25;
        if lag > 0.5 {
            let mut a = LAG.lock().unwrap();
            a.push((now_s(), lag));
            let n = a.len();
            if n > 80 {
                a.drain(..n - 80);
            }
        }
    }
}

/// 시험용: 기록 바꿔 넣기
pub fn debug_set(v: &Value) {
    *ARR.lock().unwrap() = v["arr"].as_array().cloned().unwrap_or_default();
    *REQ.lock().unwrap() = v["req"].as_array().map(|a| a.iter().map(|x| (x[0].as_f64().unwrap_or(0.0), x[1].as_f64().unwrap_or(0.0), x[2].as_u64().unwrap_or(200) as u16)).collect()).unwrap_or_default();
    *LAG.lock().unwrap() = v["lag"].as_array().map(|a| a.iter().map(|x| (x[0].as_f64().unwrap_or(0.0), x[1].as_f64().unwrap_or(0.0))).collect()).unwrap_or_default();
}

fn hms(ts: f64) -> String {
    if ts == 0.0 {
        return "-".into();
    }
    let s = (ts + 9.0 * 3600.0).floor() as i64;
    let r = s.rem_euclid(86400);
    format!("{:02}:{:02}:{:02}", r / 3600, r % 3600 / 60, r % 60)
}

fn took(arrive: f64) -> Option<f64> {
    let (mut best, mut gap) = (None, 1.0);
    for (s, e, _) in REQ.lock().unwrap().iter() {
        if s - 0.2 <= arrive && arrive <= e + 1.0 && (e - arrive).abs() < gap {
            best = Some(e - s);
            gap = (e - arrive).abs();
        }
    }
    best
}

fn h(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

/// telegram_batch.report - None = 기록이 애매 (Python 에게)
pub fn report(st: &Value) -> Option<String> {
    let tg = &st["telegram"];
    let wait = match tg.get("trade_batch_sec") {
        None => 3,
        Some(v) if !crate::pyfmt::truthy(Some(v)) => 0,
        Some(v) => match crate::pyfmt::int(v) { Some(Ok(i)) => i, _ => return None },
    };
    let mut lines = vec![format!("📦 <b>나눠 체결 묶기: {wait}초</b>{}", if wait == 0 { " (꺼짐 - 하나씩)" } else { "" }),
                         format!("같은 종목 · 같은 방향 체결이 앞 체결 도착 뒤 {wait}초 안에 또 오면 알림 하나로 묶어요 (최대 {}초까지 기다림).", wait * 3)];
    let all = ARR.lock().unwrap().clone();
    let log = &all[all.len().saturating_sub(15)..];
    if log.is_empty() {
        lines.push("\n<i>서버를 켠 뒤 아직 체결이 없어요.</i>".into());
    } else {
        lines.push("\n<b>최근 체결</b> (도착 · 앞 체결과 도착 간격 / 체결 시각 간격 · 체결→도착 · 서버 처리 · 결과)".into());
        let mut prev: Option<&Value> = None;
        for r in log {
            let (mut ga, mut gd) = (String::new(), String::new());
            if let Some(p) = prev {
                if p["symbol"] == r["symbol"] && p["kind"] == r["kind"] && p["side"] == r["side"] {
                    ga = format!("+{:.1}초", num(&r["arrive"]) - num(&p["arrive"]));
                    if num(&r["deal"]) != 0.0 && num(&p["deal"]) != 0.0 {
                        gd = format!(" / 체결 +{:.1}초", num(&r["deal"]) - num(&p["deal"]));
                    }
                }
            }
            let sent = r["sent"].as_i64().unwrap_or(0);
            let res = if sent == 0 { "앞 알림에 묶임".to_string() } else if sent > 1 { format!("알림 {sent}건 묶음") } else { "알림 1건".into() };
            let late = if num(&r["deal"]) != 0.0 { format!(" · 체결→도착 {:.1}초", num(&r["arrive"]) - num(&r["deal"])) } else { String::new() };
            let tk = took(num(&r["arrive"])).map(|t| format!(" · 처리 {t:.1}초{}", if t >= 4.0 { " ⚠️" } else { "" })).unwrap_or_default();
            lines.push(format!("{} {} {} {} {} · {}{gd}{late}{tk} · {res}", hms(num(&r["arrive"])), h(r["symbol"].as_str().unwrap_or("")),
                               if r["kind"].as_str() == Some("OPEN") { "진입" } else { "청산" }, r["side"].as_str().unwrap_or(""),
                               crate::pyfmt::g(num(&r["vol"])), if ga.is_empty() { "-".to_string() } else { ga }));
            prev = Some(r);
        }
        lines.push("\n<i>도착 간격이 묶기 시간보다 길면 따로 와요. 체결 간격은 짧은데 도착 간격만 길면 서버가 늦게 받은 것이에요.\nEA 는 체결을 하나씩 보내고 서버 답을 5초까지 기다려요 - '처리' 가 길면(⚠️) 다음 체결이 그만큼 밀려요.</i>".into());
    }
    let now = now_s();
    let lags: Vec<(f64, f64)> = LAG.lock().unwrap().iter().filter(|(t, _)| now - t < 3600.0).cloned().collect();
    if !lags.is_empty() {
        let mut worst = lags.clone();
        worst.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        worst.truncate(5);
        worst.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        lines.push(format!("\n⏸ <b>최근 1시간 서버가 멈췄던 때</b> (다른 작업이 붙잡음): {}", worst.iter().map(|(t, s)| format!("{} {s:.1}초", hms(*t))).collect::<Vec<_>>().join(" · ")));
    } else {
        lines.push("\n✅ 최근 1시간 서버가 멈춘 적 없음 (0.5초 넘게)".into());
    }
    lines.push("<i>바꾸기: /묶기 10 (0~30초)</i>".into());
    Some(lines.join("\n"))
}
