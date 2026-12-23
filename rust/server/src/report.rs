//! 📅 월간 · 연간 리포트 - api/account_router.py _report 의 MT5 길 (워커가 있을 때)
//!   워커가 없으면(503) Python 이 (보관해 둔 리포트 · 거래 기록으로) 답함
//!   출금 실패 짝짓기(_drop_failed_withdrawals) · 합계 · 맞는지 확인까지 Python 과 같은 순서로

use serde_json::{json, Value};

const KST: i64 = 9 * 3_600_000_000;

/// Python _parse_time - 숫자(초 · 밀리초) 또는 ISO 글자 (시간대 없으면 한국 시간) → UTC 마이크로초 · 못 읽으면 None
pub fn parse_time(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => {
            let x = n.as_f64()?;
            let secs = if x > 1e11 { x / 1000.0 } else { x };
            Some((secs * 1e6).round() as i64)
        }
        Value::String(s) => parse_iso(&s.replace('Z', "+00:00")),
        Value::Bool(b) => Some(if *b { 1_000_000 } else { 0 }),   // Python 은 True 를 1 로 봄
        _ => None,
    }
}

fn parse_iso(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let n = |r: std::ops::Range<usize>| s.get(r).filter(|x| !x.is_empty() && x.bytes().all(|c| c.is_ascii_digit())).and_then(|x| x.parse::<i64>().ok());
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let (y, mo, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let mut t = crate::lock::days_from_civil(y, mo, d) * 86_400_000_000;
    let mut i = 10;
    if b.len() > 10 {
        if b[10] != b'T' && b[10] != b' ' {
            return None;
        }
        let h = n(11..13)?;
        if b.get(13) != Some(&b':') {
            return None;
        }
        let mi = n(14..16)?;
        let mut se = 0;
        i = 16;
        if b.get(16) == Some(&b':') {
            se = n(17..19)?;
            i = 19;
        }
        t += h * 3_600_000_000 + mi * 60_000_000 + se * 1_000_000;
        if b.get(i) == Some(&b'.') {
            let st = i + 1;
            let mut e = st;
            while e < b.len() && b[e].is_ascii_digit() {
                e += 1;
            }
            let f = &s[st..e];
            if !(f.len() == 3 || f.len() == 6) {
                return None;
            }
            t += f.parse::<i64>().ok()? * if f.len() == 3 { 1000 } else { 1 };
            i = e;
        }
    }
    let rest = &s[i..];
    if rest.is_empty() {
        return Some(t - KST);
    }
    if rest.len() == 6 && (rest.starts_with('+') || rest.starts_with('-')) && &rest[3..4] == ":" {
        let off = (rest[1..3].parse::<i64>().ok()? * 60 + rest[4..6].parse::<i64>().ok()?) * 60_000_000;
        return Some(if rest.starts_with('-') { t + off } else { t - off });
    }
    None
}

fn amount(v: &Value) -> f64 {
    v.get("amount").and_then(|a| a.as_f64()).unwrap_or(0.0)
}

/// Python _drop_failed_withdrawals → (남은 입금, 남은 출금, 짝)
pub fn drop_failed(deposits: &[Value], withdrawals: &[Value]) -> (Vec<Value>, Vec<Value>, Vec<Value>) {
    let mut ds: Vec<(usize, &Value)> = deposits.iter().enumerate().collect();
    ds.sort_by_key(|(_, d)| parse_time(d.get("time")).unwrap_or(i64::MAX));
    let mut ws: Vec<&Value> = withdrawals.iter().collect();
    ws.sort_by_key(|w| parse_time(w.get("time")).unwrap_or(i64::MIN));
    let mut used = std::collections::HashSet::new();
    let (mut keep_w, mut pairs) = (Vec::new(), Vec::new());
    for w in ws {
        let (wt, wa) = (parse_time(w.get("time")), amount(w).abs());
        let mut hit = None;
        for (i, d) in &ds {
            if used.contains(i) || (amount(d).abs() - wa).abs() > 0.01 {
                continue;
            }
            let dt = parse_time(d.get("time"));
            if let (Some(wt), Some(dt)) = (wt, dt) {
                if !(wt <= dt && dt <= wt + 7 * 86_400_000_000) {
                    continue;
                }
            }
            hit = Some((*i, (*d).clone()));
            break;
        }
        match hit {
            Some((i, d)) => {
                used.insert(i);
                pairs.push(json!({"withdrawal": w, "refund": d, "amount": wa}));
            }
            None => keep_w.push(w.clone()),
        }
    }
    let keep_d = deposits.iter().enumerate().filter(|(i, _)| !used.contains(i)).map(|(_, d)| d.clone()).collect();
    (keep_d, keep_w, pairs)
}

/// CPython 3.12 sum() 과 같은 덧셈 - 정수끼리는 정확히, 실수가 나오면 그 뒤로는 Neumaier 보정 덧셈 (정수는 그냥 더함)
pub fn py_sum(xs: &[Value]) -> Option<f64> {
    let mut i = 0usize;
    let mut int_sum: i64 = 0;
    while i < xs.len() {
        match xs[i].as_i64() {
            Some(v) if xs[i].is_i64() => {
                int_sum = int_sum.checked_add(v)?;
                i += 1;
            }
            _ => break,
        }
    }
    if i == xs.len() {
        return Some(int_sum as f64);
    }
    let mut f = int_sum as f64 + xs[i].as_f64()?;   // 정수 합 + 첫 실수는 그냥 더함
    let mut c = 0.0f64;
    for x in &xs[i + 1..] {
        if x.is_i64() {
            f += x.as_i64()? as f64;
            continue;
        }
        let x = x.as_f64()?;
        let t = f + x;
        if f.abs() >= x.abs() { c += (f - t) + x } else { c += (x - t) + f }
        f = t;
    }
    if c != 0.0 && c.is_finite() {
        f += c;
    }
    Some(f)
}

fn py_abs(v: &Value) -> Option<Value> {
    if let Some(i) = v.as_i64().filter(|_| v.is_i64()) { Some(json!(i.checked_abs()?)) } else { Some(json!(v.as_f64()?.abs())) }
}

/// 워커 답 4개로 리포트 (Err = 맞지 않음 → Python 처럼 500)
pub fn build(starting: &Value, ending: &Value, balances: &Value, pnl: &Value) -> Result<Value, String> {
    let sb = starting.get("balance").and_then(|v| v.as_f64()).ok_or("시작 잔고 없음")?;
    let eb = ending.get("balance").and_then(|v| v.as_f64()).ok_or("끝 잔고 없음")?;
    let dep = balances.get("deposits").and_then(|v| v.as_array()).ok_or("입금 없음")?;
    let wd = balances.get("withdrawals").and_then(|v| v.as_array()).ok_or("출금 없음")?;
    let (deposits, withdrawals, canceled) = drop_failed(dep, wd);
    // Python sum() 처럼 0 부터 차례로 (금액이 숫자가 아니면 Python 오류 → 여기서도 Err)
    let da: Vec<Value> = deposits.iter().map(|d| d.get("amount").filter(|a| a.is_number()).cloned().ok_or("입금 금액 이상")).collect::<Result<_, _>>()?;
    let wa: Vec<Value> = withdrawals.iter().map(|w| w.get("amount").and_then(py_abs).ok_or("출금 금액 이상")).collect::<Result<_, _>>()?;
    let dt = py_sum(&da).ok_or("입금 합 이상")?;
    let wt = py_sum(&wa).ok_or("출금 합 이상")?;
    let p = pnl.get("pnl").and_then(|v| v.as_f64()).ok_or("손익 없음")?;
    let c = pnl.get("commission").cloned().ok_or("수수료 없음")?;
    if (sb + dt - wt + p - eb).abs() > 0.01 {
        return Err("⚠️ mismatch detected".into());
    }
    Ok(json!({
        "starting_balance": starting["balance"], "deposit_total": dt, "withdrawal_total": wt,
        "pnl": pnl["pnl"], "commission": c, "ending_balance": ending["balance"],
        "deposits": deposits, "withdrawals": withdrawals, "canceled_withdrawals": canceled,
    }))
}

/// Python _save_cache 와 같은 파일 (data/report_cache/<id>/<key>.json · cached_at 붙임) - tmp 이름은 따로 (Python 과 겹치지 않게)
pub fn save_cache(data_dir: &std::path::Path, account_id: i64, key: &str, data: &Value) {
    let dir = data_dir.join("report_cache").join(account_id.to_string());
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let mut d = data.clone();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|x| x.as_micros() as i64).unwrap_or(0);
    d["cached_at"] = json!(crate::lock::kst_iso(now));
    let p = dir.join(format!("{key}.json"));
    let tmp = dir.join(format!("{key}.json.rs.tmp"));
    if std::fs::write(&tmp, serde_json::to_string(&d).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, &p);
    }
}
