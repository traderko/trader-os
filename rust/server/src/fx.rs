//! 💱 원화 환율 (services/fx.py 와 같음) - 30분마다 받음 (못 받았으면 2분 뒤 다시)
//!   open.er-api.com (USD→KRW) → 안 되면 업비트 USDT 원화 시세 · 500~5000 원 사이만 믿음
//!   돌고 있으면 /rs/health 의 jobs 에 "fx" → Python 은 직접 받지 않고 Rust 값(/rs/fx)을 씀 (두 쪽 환율이 같게)
//!   텔레그램 /원화 (보기 · 켜기 · 끄기) - src/tgset.rs

use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
static RATE: Mutex<Option<(f64, &'static str, f64)>> = Mutex::new(None);

fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn rate() -> Option<(f64, &'static str, f64)> {
    *RATE.lock().unwrap()
}

/// /rs/fx → {rate, source, ts} (Python fx.info 와 같은 이름)
pub fn info() -> Value {
    match rate() {
        Some((r, s, t)) => json!({"rate": r, "source": s, "ts": t as i64}),
        None => json!({"rate": null, "source": "", "ts": null}),
    }
}

async fn get_json(http: &reqwest::Client, url: &str) -> Option<Value> {
    let r = http.get(url).timeout(std::time::Duration::from_secs(10)).send().await.ok()?;
    r.json::<Value>().await.ok()
}

fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

pub async fn refresh(http: &reqwest::Client) {
    let er = std::env::var("TRADEROS_FX_ER").unwrap_or_else(|_| "https://open.er-api.com/v6/latest/USD".into());   // 시험용으로만 바꿈
    let up = std::env::var("TRADEROS_FX_UPBIT").unwrap_or_else(|_| "https://api.upbit.com/v1/ticker?markets=KRW-USDT".into());
    if let Some(v) = get_json(http, &er).await.and_then(|j| as_f64(&j["rates"]["KRW"])) {
        if 500.0 < v && v < 5000.0 {
            *RATE.lock().unwrap() = Some((v, "er-api", now_s()));
            return;
        }
    }
    if let Some(v) = get_json(http, &up).await.and_then(|j| as_f64(&j[0]["trade_price"])) {
        if 500.0 < v && v < 5000.0 {
            *RATE.lock().unwrap() = Some((v, "upbit-usdt", now_s()));
        }
    }
}

pub async fn run(http: reqwest::Client) {
    RUNNING.store(true, Ordering::SeqCst);
    loop {
        refresh(&http).await;
        let wait = if rate().is_some() { 30 * 60 } else { 120 };
        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
    }
}

/// Python round (반올림 - 딱 반이면 짝수로)
pub(crate) fn py_round(x: f64) -> i64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 {
        (2.0 * (x / 2.0).round()) as i64
    } else {
        r as i64
    }
}

fn commas(digits: &str) -> String {
    let b = digits.as_bytes();
    let mut s = String::new();
    for (i, c) in b.iter().enumerate() {
        if i > 0 && (b.len() - i) % 3 == 0 {
            s.push(',');
        }
        s.push(*c as char);
    }
    s
}

fn won(v: f64, r: f64, sign: bool) -> String {
    let w = py_round(v * r);
    let s = if w < 0 { "-" } else if w > 0 && sign { "+" } else { "" };
    format!("{s}₩{}", commas(&w.unsigned_abs().to_string()))
}

/// 1234.5 → "1,234.5" (Python f"{x:,.1f}")
fn comma1(x: f64) -> String {
    let t = format!("{:.1}", x.abs());
    let (i, f) = t.split_once('.').unwrap_or((&t, "0"));
    format!("{}{}.{f}", if x < 0.0 && t != "0.0" { "-" } else { "" }, commas(i))
}

fn disp(st: &Value, k: &str, d: bool) -> bool {
    match st["display"].get(k) {
        Some(v) => crate::pyfmt::truthy(Some(v)),
        None => d,
    }
}

/// services/fx.py cmd 의 글 · 버튼 (켜기 · 끄기는 저장한 뒤 이걸 부름)
pub fn view(st: &Value) -> (String, Value) {
    let on = disp(st, "krw", false);
    let bal = disp(st, "krw_balance", false);
    let sl_raw = disp(st, "krw_sltp", true);
    let sltp = on && sl_raw;
    let rt = rate();
    let r = match rt {
        Some((v, s, _)) if v != 0.0 => format!("1달러 = {}원 ({} · 30분마다 갱신)", comma1(v), if s == "upbit-usdt" { "업비트 USDT" } else { "환율 API" }),
        _ => "환율을 아직 못 받았습니다".into(),
    };
    let ok = matches!(rt, Some((v, _, _)) if v != 0.0);
    let rv = rt.map(|x| x.0).unwrap_or(0.0);
    let kk = |b: bool| if b { "켜짐" } else { "꺼짐" };
    let mut t = format!("💱 원화 표시 · 손익 <b>{}</b> · 예상 SL·TP <b>{}</b> · 잔고 <b>{}</b>\n{r}\n", kk(on), kk(sl_raw), kk(bal));
    if on && ok {
        let s = if py_round(12.40 * rv) == 0 { String::new() } else { format!(" (≈{})", won(12.40, rv, true)) };
        t += &format!("예: 손익 +$12.40{s}\n");
    }
    if bal && ok {
        t += &format!("예: 평가금 1,234.50 (≈{})\n", won(1234.5, rv, false));
    }
    if sltp && ok {
        let s = if py_round(-12.3 * rv) == 0 { String::new() } else { format!(" (≈{})", won(-12.3, rv, true)) };
        t += &format!("예: SL 닿으면 -$12.30{s}\n");
    }
    t += "\n<i>/원화 켜기 · 끄기 - 손익 · 금액 옆에 원화\n/원화 sltp 켜기 · 끄기 - 예상 SL · TP(닿으면) 손익에도 (손익 원화가 켜져 있을 때)\n/원화 잔고 켜기 · 끄기 - 잔고 · 평가금 옆에도 원화 (웹 · 텔레그램)</i>";
    let kb = json!({"inline_keyboard": [[
        {"text": if on { "손익 ₩ 끄기" } else { "손익 ₩ 켜기" }, "callback_data": format!("fx:{}", if on { 0 } else { 1 })},
        {"text": if bal { "잔고 ₩ 끄기" } else { "잔고 ₩ 켜기" }, "callback_data": format!("fx:b{}", if bal { 0 } else { 1 })}],
        [{"text": if sl_raw { "예상 SL·TP ₩ 끄기" } else { "예상 SL·TP ₩ 켜기" }, "callback_data": format!("fx:s{}", if sl_raw { 0 } else { 1 })}]]});
    (t, kb)
}

/// /원화 인자 → 바꿀 display 값 (없으면 None)
pub fn parse(arg: &str) -> Option<Value> {
    let mut a: Vec<&str> = arg.split(crate::tgset::py_space).filter(|x| !x.is_empty()).collect();
    let mut key = "krw";
    if matches!(a.first(), Some(&"잔고") | Some(&"평가금") | Some(&"balance")) {
        key = "krw_balance";
        a.remove(0);
    } else if a.first().map(|x| ["sltp", "sl", "tp", "예상", "sl/tp", "sl·tp"].contains(&x.to_lowercase().as_str())).unwrap_or(false) {
        key = "krw_sltp";
        a.remove(0);
    }
    match a.first() {
        Some(&"켜기") | Some(&"켜") | Some(&"on") => Some(json!({key: true})),
        Some(&"끄기") | Some(&"꺼") | Some(&"off") => Some(json!({key: false})),
        _ => None,
    }
}
