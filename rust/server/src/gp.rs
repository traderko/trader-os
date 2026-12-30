//! 🧱 구간매매 주문 계획 (미리보기 - 주문 안 함) · services/grid.py build_plan · avg_options · make_plan 과 같게
//!   웹 POST /accounts/{번호}/grid/plan → 200 계획 · 200 {"invalid", options…} (막힌 이유) · 400 {"detail"} (GridError)
//!   120이평 구간(preset) · 애매한 입력(숫자가 아닌 이상한 값 · 0 으로 나누기 등 Python 이 500 을 내는 경우)은 409 → Python
use crate::live::fsum;
use crate::settings::py_round;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

pub const MAX_LEVELS: i64 = 30;

/// GridError(400) · GridPlanInvalid(200 invalid) · Python 에게(409)
pub enum GE {
    Err(String),
    Invalid(String, Map<String, Value>),
    Py,
}

type R<T> = Result<T, GE>;

fn g(x: f64) -> String {
    crate::pyfmt::g(x)
}

fn fc(v: f64, d: usize) -> String {
    crate::live::fc(v, d, false)
}

fn div(a: f64, b: f64) -> R<f64> {
    if b == 0.0 {
        return Err(GE::Py); // ZeroDivisionError → Python 500
    }
    Ok(a / b)
}

fn opt(v: Option<f64>) -> Value {
    v.map(|x| json!(x)).unwrap_or(Value::Null)
}

/// grid._f - None · "" → None, 숫자 아니면 GridError
pub fn f_(v: Option<&Value>) -> R<Option<f64>> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.is_empty() => Ok(None),
        Some(Value::String(s)) if !s.is_ascii() => Err(GE::Py),
        Some(Value::Array(_)) | Some(Value::Object(_)) => Err(GE::Py),
        Some(x) => match crate::pyfmt::float(x) {
            None => Err(GE::Py),
            Some(Ok(f)) => Ok(Some(f)),
            Some(Err(())) => Err(GE::Err(format!("숫자가 아닙니다: {}", x.as_str().unwrap_or("")))),
        },
    }
}

fn floor_step(v: f64, step: f64) -> R<f64> {
    let q = div(v, step)? + 1e-9;
    if !q.is_finite() {
        return Err(GE::Py);
    }
    Ok(py_round(q.floor() * step, 8))
}

pub struct Inp {
    pub mode: String,
    pub buy: bool,
    pub entry: f64,
    pub entry_v: Value, // round(entry, digits) - int 이면 int 그대로
    pub ktr: f64,
    pub n: i64,
    pub point_value: f64,
    pub margin_per_lot: Option<f64>,
    pub equity: f64,
    pub digits: usize,
    pub vol_min: f64,
    pub vol_step: f64,
    pub vol_max: f64,
    pub risk_pct: Option<f64>,
    pub method: String,
    pub lot: Option<f64>,
    pub stop_mode: String,
    pub stop_ktr: Option<f64>,
    pub n_auto: bool,
    pub min_gap: f64,
    pub margin_free: Option<f64>,
    pub stop_gap: f64,
    pub stop_price: Option<f64>,
}

fn margin_ok(m: Option<f64>, free: Option<f64>) -> bool {
    match (m, free) {
        (Some(m), Some(f)) => m <= f,
        _ => true,
    }
}

fn maxn(rows: &[Map<String, Value>], f: impl Fn(&Map<String, Value>) -> bool) -> Option<i64> {
    rows.iter().filter(|r| f(r)).filter_map(|r| r["n"].as_i64()).max()
}

fn b(r: &Map<String, Value>, k: &str) -> bool {
    r.get(k).and_then(|v| v.as_bool()).unwrap_or(false)
}

/// grid.avg_options
fn avg_options(lot: f64, pv: f64, ktr: f64, pct_mode: bool, stop_ktr: Option<f64>, budget: Option<f64>, equity: f64, mpl: Option<f64>,
               free: Option<f64>, min_gap: f64) -> R<(Vec<Map<String, Value>>, Option<i64>)> {
    let mut rows = vec![];
    for n in 1..=MAX_LEVELS {
        let nf = n as f64;
        let s = if pct_mode { div(budget.unwrap_or(0.0), lot * pv * ktr * nf)? + (nf - 1.0) / 2.0 } else { stop_ktr.ok_or(GE::Py)? };
        let gap = s - (nf - 1.0);
        let loss = lot * pv * ktr * (nf * s - nf * (nf - 1.0) / 2.0);
        let margin = mpl.filter(|m| *m != 0.0).map(|m| m * lot * nf);
        let loss_pct = if equity != 0.0 { Some(loss / equity * 100.0) } else { None };
        let row = json!({"n": n, "stop_ktr": s, "gap": gap, "total_lot": py_round(lot * nf, 8), "total_loss": loss,
                         "loss_pct": opt(loss_pct), "margin": opt(margin), "ok": gap > 1e-9, "gap_ok": gap >= min_gap - 1e-9,
                         "margin_ok": margin_ok(margin, free)});
        rows.push(row.as_object().unwrap().clone());
        if gap <= 1e-9 {
            break;
        }
    }
    let auto = maxn(&rows, |r| b(r, "ok") && b(r, "gap_ok") && b(r, "margin_ok"));
    Ok((rows, auto))
}

fn rows_v(rows: &[Map<String, Value>]) -> Value {
    Value::Array(rows.iter().cloned().map(Value::Object).collect())
}

/// grid.build_plan
pub fn build_plan(p: &Inp) -> R<Map<String, Value>> {
    let buy = p.buy;
    let sgn = if buy { -1.0 } else { 1.0 };
    let ktr = p.ktr;
    let digits = p.digits;
    if !(ktr > 0.0) {
        return Err(GE::Err("KTR 값이 0 입니다.".into()));
    }
    let mut stop_ktr = p.stop_ktr;
    let mut stop_mode = p.stop_mode.clone();
    if stop_mode == "price" {
        let sp = p.stop_price.filter(|x| *x > 0.0).ok_or_else(|| GE::Err("손절가를 넣으세요.".into()))?;
        let d_price = if buy { p.entry - sp } else { sp - p.entry };
        if d_price <= 0.0 {
            return Err(GE::Err(format!("손절가({})가 {}입니다. {}에 넣으세요.", fc(sp, digits), if buy { "지금 가격 위" } else { "지금 가격 아래" },
                                       if buy { "매수는 아래" } else { "매도는 위" })));
        }
        stop_ktr = Some(d_price / ktr);
    }
    let n_auto = p.n_auto && (p.mode == "avg" || stop_mode == "price");
    let mut n = p.n;
    if !n_auto && !(n != 0 && 1 <= n && n <= MAX_LEVELS) {
        return Err(GE::Err(format!("구간 수는 1~{MAX_LEVELS} 입니다.")));
    }
    let pv = p.point_value;
    if pv <= 0.0 {
        return Err(GE::Err("이 종목의 1랏 손익을 계산하지 못했습니다.".into()));
    }
    let mpl = p.margin_per_lot.filter(|m| *m != 0.0);
    let mut warns: Vec<String> = vec![];
    let mut extra = Map::new();
    let stop_dist: f64;
    let lots: Vec<f64>;
    if p.mode == "ktr" {
        let rp = p.risk_pct.filter(|x| *x > 0.0).ok_or_else(|| GE::Err("손실 %를 넣으세요.".into()))?;
        if !(p.stop_gap > 0.0 && p.stop_gap <= 10.0) {
            return Err(GE::Err("손절 여유(마지막 구간 뒤 KTR)는 0보다 크고 10 이하여야 합니다.".into()));
        }
        let budget = p.equity * rp / 100.0;
        extra.insert("stop_gap".into(), json!(p.stop_gap));
        let ktr_lots = |k: i64, sd: f64| -> R<(Vec<f64>, bool)> {
            let (mut raw, mut left) = (vec![], budget);
            for i in 0..k {
                let dist = sd - i as f64 * ktr;
                let alloc = if p.method == "equal" { budget / k as f64 } else if i == k - 1 { left } else { left / 2.0 };
                left -= alloc;
                raw.push(div(alloc, dist * pv)?);
            }
            let (mut out, mut bumped) = (vec![], false);
            for v in raw {
                let mut lv = floor_step(v, p.vol_step)?;
                if p.vol_max < lv {
                    lv = p.vol_max;
                }
                if lv < p.vol_min {
                    lv = p.vol_min;
                    bumped = true;
                }
                out.push(lv);
            }
            Ok((out, bumped))
        };
        if stop_mode == "price" {
            let sk = stop_ktr.unwrap();
            let sd = sk * ktr;
            let mut opts: Vec<Map<String, Value>> = vec![];
            for k in 1..=MAX_LEVELS {
                let gap = sk - (k - 1) as f64;
                if gap <= 1e-9 {
                    opts.push(json!({"n": k, "stop_ktr": sk, "gap": gap, "ok": false, "gap_ok": false, "margin_ok": false,
                                     "total_lot": null, "total_loss": null, "loss_pct": null, "margin": null}).as_object().unwrap().clone());
                    break;
                }
                let (ls, _) = ktr_lots(k, sd)?;
                let tl = fsum(ls.iter().copied());
                let loss = fsum(ls.iter().enumerate().map(|(i, lv)| lv * (sd - i as f64 * ktr) * pv));
                let margin = mpl.map(|m| m * tl);
                opts.push(json!({"n": k, "stop_ktr": sk, "gap": gap, "ok": true, "gap_ok": gap >= p.stop_gap - 1e-9,
                                 "margin_ok": margin_ok(margin, p.margin_free), "total_lot": py_round(tl, 8), "total_loss": loss,
                                 "loss_pct": opt(if p.equity != 0.0 { Some(loss / p.equity * 100.0) } else { None }), "margin": opt(margin)}).as_object().unwrap().clone());
            }
            let auto = maxn(&opts, |r| b(r, "ok") && b(r, "gap_ok") && b(r, "margin_ok"));
            let gap_max = maxn(&opts, |r| b(r, "ok") && b(r, "gap_ok"));
            let mut info = Map::new();
            info.insert("options".into(), rows_v(&opts));
            info.insert("n_auto".into(), json!(auto));
            info.insert("min_gap".into(), json!(p.stop_gap));
            info.insert("n_is_auto".into(), json!(n_auto));
            info.insert("stop_price".into(), opt(p.stop_price));
            for (k, v) in &info {
                extra.insert(k.clone(), v.clone());
            }
            if n_auto {
                let Some(a) = auto else {
                    return Err(GE::Invalid(if gap_max.is_none() {
                        format!("손절가까지 {:.2} KTR 이라 1구간만 넣어도 손절 여유({} KTR)가 안 됩니다. 손절가를 더 멀리 하거나 여유를 줄이세요.", sk, g(p.stop_gap))
                    } else {
                        "여유 증거금으로는 1구간도 넣을 수 없습니다. 손실 %를 줄이세요.".into()
                    }, info));
                };
                n = a;
                if let Some(gm) = gap_max.filter(|gm| *gm > a) {
                    warns.push(format!("증거금 때문에 {a}구간으로 줄였습니다 (손절 여유만 보면 {gm}구간까지 됨)."));
                }
            } else {
                let row = if (n as usize) <= opts.len() { Some(&opts[n as usize - 1]) } else { None };
                match row {
                    Some(r) if b(r, "ok") => {
                        if !b(r, "gap_ok") {
                            warns.push(format!("마지막 구간이 손절가에서 {:.2} KTR 밖에 안 떨어져 있습니다{}", r["gap"].as_f64().unwrap_or(0.0),
                                               auto.map(|a| format!(" (자동이면 {a}구간).")).unwrap_or_else(|| ".".into())));
                        }
                    }
                    _ => {
                        return Err(GE::Invalid(format!("{n}구간이면 마지막 구간({} KTR)이 손절가({:.2} KTR)보다 멉니다. {}", n - 1, sk,
                                                       match gap_max { Some(gm) => format!("{gm}구간까지 됩니다 (손절 여유 {} KTR).", g(p.stop_gap)), None => "구간 수를 줄이세요.".into() }), info));
                    }
                }
            }
            stop_dist = sd;
        } else {
            stop_dist = ((n - 1) as f64 + p.stop_gap) * ktr;
        }
        let (ls, bumped) = ktr_lots(n, stop_dist)?;
        lots = ls;
        if bumped {
            warns.push(format!("손실 %에 비해 랏이 작아 최소 랏({})으로 올린 구간이 있습니다 - 실제 손실이 조금 큽니다.", g(p.vol_min)));
        }
    } else if p.mode == "avg" {
        let lot = p.lot.filter(|x| *x > 0.0).ok_or_else(|| GE::Err("구간마다 넣을 랏을 넣으세요.".into()))?;
        let mut lv = floor_step(lot, p.vol_step)?;
        if p.vol_min > lv {
            lv = p.vol_min;
        }
        if p.vol_max < lv {
            lv = p.vol_max;
        }
        if (lv - lot).abs() > 1e-9 {
            warns.push(format!("랏을 브로커 단위에 맞춰 {}로 고쳤습니다.", g(lv)));
        }
        let mut budget = None;
        let price_mode = stop_mode == "price";
        if price_mode {
            stop_mode = "ktr".into();
        }
        if stop_mode == "pct" {
            let rp = p.risk_pct.filter(|x| *x > 0.0).ok_or_else(|| GE::Err("손실 %를 넣으세요.".into()))?;
            budget = Some(p.equity * rp / 100.0);
        } else if !(stop_ktr.map(|s| s > 0.0).unwrap_or(false)) {
            return Err(GE::Err("손절 거리(KTR 배수)를 넣으세요.".into()));
        }
        let pct_mode = stop_mode == "pct";
        let (opts, auto) = avg_options(lv, pv, ktr, pct_mode, stop_ktr, budget, p.equity, mpl, p.margin_free, p.min_gap)?;
        let gap_max = maxn(&opts, |r| b(r, "ok") && b(r, "gap_ok"));
        let mut info = Map::new();
        info.insert("options".into(), rows_v(&opts));
        info.insert("n_auto".into(), json!(auto));
        info.insert("min_gap".into(), json!(p.min_gap));
        info.insert("n_is_auto".into(), json!(n_auto));
        if price_mode {
            info.insert("stop_price".into(), opt(p.stop_price));
        }
        let what = if pct_mode { format!("손실 {}%", g(p.risk_pct.unwrap())) } else if price_mode { format!("손절가({:.2} KTR)", stop_ktr.unwrap()) } else { format!("손절 {} KTR", g(stop_ktr.unwrap())) };
        if n_auto {
            let Some(a) = auto else {
                if gap_max.is_none() {
                    return Err(GE::Invalid(format!("{what}로는 1구간만 넣어도 손절선이 {} KTR 보다 가깝습니다. {}", g(p.min_gap),
                                                   if pct_mode { "손실 %를 늘리거나 랏을 줄이세요.".to_string() } else { format!("손절을 {} KTR 이상으로 하세요.", g(p.min_gap)) }), info));
                }
                return Err(GE::Invalid("여유 증거금으로는 1구간도 넣을 수 없습니다. 랏을 줄이세요.".into(), info));
            };
            n = a;
            match gap_max {
                Some(gm) if gm > a => warns.push(format!("증거금 때문에 {a}구간으로 줄였습니다 (손절 여유만 보면 {gm}구간까지 됨).")),
                _ => {
                    if a == MAX_LEVELS {
                        warns.push(format!("구간 수는 최대 {MAX_LEVELS} 입니다."));
                    }
                }
            }
        } else {
            let row = if (n as usize) <= opts.len() { Some(&opts[n as usize - 1]) } else { None };
            match row {
                Some(r) if b(r, "ok") => {
                    if !b(r, "gap_ok") {
                        warns.push(format!("마지막 구간이 손절선에서 {:.2} KTR 밖에 안 떨어져 있습니다{}", r["gap"].as_f64().unwrap_or(0.0),
                                           auto.map(|a| format!(" (자동이면 {a}구간).")).unwrap_or_else(|| ".".into())));
                    }
                }
                _ => {
                    let nf = n as f64;
                    let s_n = if pct_mode { div(budget.unwrap(), lv * pv * ktr * nf)? + (nf - 1.0) / 2.0 } else { stop_ktr.unwrap() };
                    return Err(GE::Invalid(format!("{n}구간이면 손절선({:.2} KTR)이 마지막 구간({} KTR)보다 안쪽입니다. {}", s_n, n - 1,
                                                   match gap_max { Some(gm) => format!("{what}로는 {gm}구간까지 됩니다 (손절 여유 {} KTR).", g(p.min_gap)), None => "구간 수를 줄이세요.".into() }), info));
                }
            }
        }
        let s = opts[n as usize - 1]["stop_ktr"].as_f64().ok_or(GE::Py)?;
        stop_dist = s * ktr;
        lots = vec![lv; n as usize];
        extra = info;
    } else {
        return Err(GE::Err("거래 방식이 잘못됐습니다.".into()));
    }
    let prices: Vec<f64> = (0..n).map(|i| p.entry + sgn * ktr * i as f64).collect();
    let sl = if stop_mode == "price" || crate::pyfmt::truthy(extra.get("stop_price")) { p.stop_price.ok_or(GE::Py)? } else { p.entry + sgn * stop_dist };
    let d = -sgn;
    let group_pnl = |px: f64, k: usize| fsum((0..k).map(|j| lots[j] * d * (px - prices[j]) * pv));
    let (mut cum_lot, mut cum_px, mut cum_loss) = (0.0f64, 0.0f64, 0.0f64);
    let mut levels = vec![];
    for (i, (pp, lv)) in prices.iter().zip(lots.iter()).enumerate() {
        let loss = lv * (sl - pp).abs() * pv;
        cum_lot += lv;
        cum_px += lv * pp;
        cum_loss += loss;
        let avg = div(cum_px, cum_lot)?;
        levels.push(json!({
            "no": i + 1, "price": py_round(*pp, digits), "lot": lv, "dist_ktr": py_round((sl - pp).abs() / ktr, 3),
            "loss": loss, "cum_lot": py_round(cum_lot, 8), "avg": py_round(avg, digits), "cum_loss": cum_loss,
            "margin": opt(mpl.map(|m| m * cum_lot)),
            "to_avg_ktr": (pp - avg).abs() / ktr, "to_avg_pts": (pp - avg).abs(),
            "rebound_1ktr": group_pnl(pp + d * ktr, i + 1), "at_entry": group_pnl(prices[0], i + 1),
        }));
    }
    let total_lot = cum_lot;
    let mut out = json!({
        "mode": p.mode, "side": if buy { "buy" } else { "sell" }, "entry": p.entry_v, "ktr": ktr, "n": n,
        "sl": py_round(sl, digits), "stop_dist": stop_dist, "stop_ktr": stop_dist / ktr,
        "levels": levels, "total_lot": py_round(total_lot, 8), "total_loss": cum_loss,
        "total_loss_pct": opt(if p.equity != 0.0 { Some(cum_loss / p.equity * 100.0) } else { None }),
        "margin_total": opt(mpl.map(|m| m * total_lot)),
        "point_value": pv, "equity": p.equity, "warnings": warns,
    }).as_object().unwrap().clone();
    if p.mode == "ktr" {
        out.insert("budget".into(), json!(p.equity * p.risk_pct.unwrap() / 100.0));
    }
    for (k, v) in extra {
        out.insert(k, v);
    }
    Ok(out)
}

/// Python str(숫자) - 워커에 보내는 값 (int 는 int 로)
fn num_str(v: &Value) -> Option<String> {
    match v {
        Value::Number(n) if n.is_i64() || n.is_u64() => Some(n.to_string()),
        Value::Number(n) => Some(crate::backup::py_float(n.as_f64()?)),
        _ => None,
    }
}

/// Python float(c.get(k) or d) - 숫자 · 없음만 (글자 등은 Python 에게)
fn fnum(c: &Value, k: &str, d: f64) -> R<f64> {
    match c.get(k) {
        None | Some(Value::Null) => Ok(d),
        Some(Value::Bool(false)) => Ok(d),
        Some(Value::Number(n)) => Ok(if n.as_f64() == Some(0.0) { d } else { n.as_f64().ok_or(GE::Py)? }),
        _ => Err(GE::Py),
    }
}

/// c.get(k) - 숫자 또는 None (그 밖은 Python 에게)
fn onum(c: &Value, k: &str) -> R<Option<f64>> {
    match c.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => Ok(n.as_f64()),
        _ => Err(GE::Py),
    }
}

fn s_or(body: &Value, k: &str, d: &str) -> R<String> {
    match body.get(k) {
        None | Some(Value::Null) => Ok(d.into()),
        Some(Value::String(s)) => Ok(if s.is_empty() { d.into() } else { s.clone() }),
        Some(Value::Bool(false)) => Ok(d.into()),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => Ok(d.into()),
        _ => Err(GE::Py),
    }
}

/// grid._detail(e) - 워커 오류 글 (HTTPException detail = 응답 본문, {"detail": "…"} 이면 그 안) · 글이 아닌 detail 은 None (Python 에게)
fn wdetail(text: &str) -> Option<String> {
    if text.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(text) {
            let Some(o) = v.as_object() else { return None };
            if let Some(d) = o.get("detail") {
                if crate::pyfmt::truthy(Some(d)) {
                    return d.as_str().map(String::from);
                }
            }
        }
    }
    Some(text.to_string())
}

async fn calc(http: &reqwest::Client, aid: i64, q: &[(&str, String)]) -> R<Value> {
    let url = format!("http://127.0.0.1:{}/calc", crate::WORKER_PORT_BASE + aid);
    let r = match http.get(url).query(q).timeout(std::time::Duration::from_secs(10)).send().await {
        Ok(r) => r,
        Err(e) if e.is_connect() => return Err(GE::Err(format!("워커(account_id={aid})에 연결할 수 없습니다."))),
        Err(_) => return Err(GE::Py),
    };
    let st = r.status();
    let text = r.text().await.map_err(|_| GE::Py)?;
    if !st.is_success() || st.as_u16() != 200 {
        return Err(GE::Err(wdetail(&text).ok_or(GE::Py)?));
    }
    let v: Value = serde_json::from_str(&text).map_err(|_| GE::Py)?;
    if !v.is_object() {
        return Err(GE::Py);
    }
    Ok(v)
}

fn setting_f(st: &Value, k: &str) -> f64 {
    // float((get_settings().get("grid") or {}).get(k) or 1.0) - 못 읽으면 1.0
    let v = st.get("grid").filter(|x| crate::pyfmt::truthy(Some(x))).and_then(|x| x.get(k)).cloned().unwrap_or(Value::Null);
    if !crate::pyfmt::truthy(Some(&v)) {
        return 1.0;
    }
    match crate::pyfmt::float(&v) {
        Some(Ok(x)) => x,
        _ => 1.0,
    }
}

/// grid.make_plan (preset 없는 것) - Ok(계획) · Err(GE)
pub async fn make_plan(data: &std::path::Path, http: &reqwest::Client, aid: i64, body: &Value) -> R<Map<String, Value>> {
    if !body.is_object() {
        return Err(GE::Py);
    }
    let preset = body.get("preset").and_then(|v| v.as_str()) == Some("ma120");
    let ma120_body;
    let body = if preset {
        if !crate::tgrid::enabled(data) {
            return Err(GE::Py);                        // 🧱 120이평 구간 - data/rust_grid.on 일 때만 Rust
        }
        let st0 = crate::settings::get(data).map_err(|_| GE::Py)?;
        ma120_body = ma120_body_of(&st0, body)?;
        &ma120_body
    } else {
        body
    };
    let symbol = match body.get("symbol") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(false)) => String::new(),
        _ => return Err(GE::Py),
    };
    let buy = match body.get("side") {
        None => true,
        Some(Value::String(s)) => s.to_lowercase().starts_with('b'),
        Some(_) => false,
    };
    let ktr = f_(body.get("ktr"))?;
    let nf = f_(body.get("n"))?;
    let n: i64 = match nf {
        Some(x) if x != 0.0 => {
            if !x.is_finite() || x.abs() > 9e15 { return Err(GE::Py) }
            x.trunc() as i64
        }
        _ => 0,
    };
    let mode = s_or(body, "mode", "ktr")?;
    let stop_mode_raw = body.get("stop_mode");
    let n_auto = (mode == "avg" || stop_mode_raw.and_then(|v| v.as_str()) == Some("price")) && (crate::pyfmt::truthy(body.get("n_auto")) || n == 0);
    let Some(ktr) = ktr.filter(|k| *k != 0.0).filter(|_| !symbol.is_empty()) else {
        return Err(GE::Err("종목과 KTR 값을 넣으세요.".into()));
    };
    let side = if buy { "buy" } else { "sell" };
    let probe = calc(http, aid, &[("symbol", symbol.clone()), ("side", side.into()), ("volume", "1".into()), ("price_open", "1".into())]).await?;
    let ek = if buy { "ask" } else { "bid" };
    let entry_v = probe.get(ek).cloned().ok_or(GE::Py)?;
    if !crate::pyfmt::truthy(Some(&entry_v)) {
        return Err(GE::Err("지금 시세를 받지 못했습니다 (장이 닫혔을 수 있습니다).".into()));
    }
    let entry = entry_v.as_f64().ok_or(GE::Py)?;
    let eps = num_str(&entry_v).ok_or(GE::Py)?;
    let close_v = if entry_v.is_i64() { json!(entry_v.as_i64().unwrap() + if buy { 1 } else { -1 }) } else { json!(entry + if buy { 1.0 } else { -1.0 }) };
    let c = calc(http, aid, &[("symbol", symbol.clone()), ("side", side.into()), ("volume", "1".into()), ("price_open", eps), ("price_close", num_str(&close_v).ok_or(GE::Py)?)]).await?;
    let equity = match c.get("equity").filter(|v| crate::pyfmt::truthy(Some(v))) { Some(_) => fnum(&c, "equity", 0.0)?, None => fnum(&c, "balance", 0.0)? };
    let st = crate::settings::get(data).map_err(|_| GE::Py)?;
    let margin_free = onum(&c, "margin_free")?;
    let stop_gap = match f_(body.get("stop_gap"))? { Some(x) if x != 0.0 => x, _ => setting_f(&st, "ktr_stop_gap") };
    let stop_price = f_(body.get("stop_price"))?;
    let pv = fnum(&c, "profit", 0.0)?.abs();
    let mpl = onum(&c, "margin")?;
    let digits_f = fnum(&c, "digits", 2.0)?;
    if !(0.0..=15.0).contains(&digits_f) {
        return Err(GE::Py);
    }
    let vol_min = fnum(&c, "volume_min", 0.01)?;
    let vol_step = fnum(&c, "volume_step", 0.01)?;
    let vol_max = fnum(&c, "volume_max", 100.0)?;
    let risk_pct = f_(body.get("risk_pct"))?;
    let method = s_or(body, "method", "equal")?;
    let lot = if preset && !crate::pyfmt::truthy(body.get("lot")) {
        Some(match c.get("volume_min").filter(|v| crate::pyfmt::truthy(Some(v))) { Some(v) => v.as_f64().ok_or(GE::Py)?, None => 0.01 })   // 기본 = 최소 랏
    } else {
        f_(body.get("lot"))?
    };
    let stop_mode = s_or(body, "stop_mode", "ktr")?;
    let stop_ktr = f_(body.get("stop_ktr"))?;
    let digits = digits_f.trunc() as usize;
    let entry_round = if entry_v.is_i64() || entry_v.is_u64() { entry_v.clone() } else { json!(py_round(entry, digits)) };
    let inp = Inp {
        mode, buy, entry, entry_v: entry_round, ktr, n, point_value: pv, margin_per_lot: mpl, equity, digits, vol_min, vol_step, vol_max,
        risk_pct, method: method.clone(), lot, stop_mode, stop_ktr, n_auto, min_gap: if preset { 0.5 } else { setting_f(&st, "min_gap_ktr") }, margin_free, stop_gap, stop_price,
    };
    let mut plan = build_plan(&inp)?;
    plan.insert("symbol".into(), c.get("symbol").cloned().ok_or(GE::Py)?);
    for k in ["digits", "margin_free", "currency", "bid", "ask"] {
        plan.insert(k.into(), c.get(k).cloned().unwrap_or(Value::Null));
    }
    plan.insert("method".into(), json!(method));
    if let (Some(mt), Some(mf)) = (plan.get("margin_total").and_then(|v| v.as_f64()).filter(|x| *x != 0.0), margin_free) {
        if mt > mf {
            if let Some(Value::Array(w)) = plan.get_mut("warnings") {
                w.push(json!("다 체결되면 필요한 증거금이 지금 여유 증거금보다 큽니다."));
            }
        }
    }
    if preset {
        ma120_finish(&mut plan, buy, body)?;
    }
    Ok(plan)
}

// ── 🧱 120이평 구간 (grid._ma120_body · make_plan 의 preset 부분) ──

pub const MA120_COMMENT: &str = "MA120";

/// grid.ma120_cfg - (step, n, lot) 그대로의 값 · None = 골드 · 나스닥이 아님 · Err = 설정이 이상함 (Python 500)
/// 🧱 120이평 구간 - 나스닥 최소 랏 (사용자 기준 1칸 = 0.1랏)
pub const NAS_MIN_LOT: f64 = 0.1;

pub fn ma120_cfg(st: &Value, g: &str) -> R<Option<(Value, Value, Value)>> {
    let (mut step, mut n, mut lot) = match g {
        "gold" => (json!(10.0), json!(6), Value::Null),
        "nasdaq" => (json!(100.0), json!(5), Value::Null),
        _ => return Ok(None),
    };
    let all = st.get("ma120_grid").filter(|v| crate::pyfmt::truthy(Some(v)));
    let mine = match all {
        None => None,
        Some(Value::Object(m)) => m.get(g).filter(|v| crate::pyfmt::truthy(Some(v))),
        Some(_) => return Err(GE::Py),
    };
    match mine {
        None => {}
        Some(Value::Object(m)) => {
            if let Some(v) = m.get("step") { step = v.clone() }
            if let Some(v) = m.get("n") { n = v.clone() }
            if let Some(v) = m.get("lot") { lot = v.clone() }
        }
        Some(_) => return Err(GE::Py),
    }
    Ok(Some((step, n, lot)))
}

/// 숫자 (int · float) 만 - 글자 등은 Python 에게
fn plain_num(v: &Value) -> R<f64> {
    match v {
        Value::Number(n) => n.as_f64().ok_or(GE::Py),
        _ => Err(GE::Py),
    }
}

fn ma120_body_of(st: &Value, body: &Value) -> R<Value> {
    let sym = match body.get("symbol") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        _ => return Err(GE::Py),
    };
    let key = crate::syms::group_of(st, &sym).or_else(|| if crate::syms::is_group(st, &sym) { Some(sym.clone()) } else { None });
    let cfg = match &key { Some(k) => ma120_cfg(st, k)?, None => None };
    let Some((cs, cn, cl)) = cfg else { return Err(GE::Err("120이평 구간은 골드 · 나스닥만 됩니다.".into())) };
    let step = match f_(body.get("step"))? { Some(x) if x != 0.0 => x, _ => plain_num(&cs)? };
    let n: i64 = match f_(body.get("n"))? {
        Some(x) if x != 0.0 => { if !x.is_finite() || x.abs() > 9e15 { return Err(GE::Py) } x.trunc() as i64 }
        _ => match &cn { Value::Number(v) if v.is_i64() => v.as_i64().unwrap(), Value::Number(v) => { let x = v.as_f64().ok_or(GE::Py)?; if !x.is_finite() || x.abs() > 9e15 { return Err(GE::Py) } x.trunc() as i64 } _ => return Err(GE::Py) },
    };
    if !(step > 0.0 && 1 <= n && n <= MAX_LEVELS) {
        return Err(GE::Err("간격 · 구간 수가 잘못됐습니다.".into()));
    }
    let mut lot = match f_(body.get("lot"))? {
        Some(x) if x != 0.0 => json!(x),
        _ => if crate::pyfmt::truthy(Some(&cl)) { json!(plain_num(&cl)?) } else { Value::Null },
    };
    // 나스닥 최소 랏 = 0.1 (브로커 최소보다 작게 넣지 않음)
    if key.as_deref() == Some("nasdaq") && lot.as_f64().map(|x| x < NAS_MIN_LOT).unwrap_or(true) {
        lot = json!(NAS_MIN_LOT);
    }
    let mut b = body.as_object().cloned().ok_or(GE::Py)?;
    for (k, v) in [("mode", json!("avg")), ("ktr", json!(step)), ("n", json!(n)), ("n_auto", json!(false)), ("stop_mode", json!("ktr")),
                   ("stop_ktr", json!(n as f64 - 0.5)), ("lot", lot), ("preset", json!("ma120"))] {
        b.insert(k.into(), v);
    }
    Ok(Value::Object(b))
}

fn ma120_finish(plan: &mut Map<String, Value>, buy: bool, body: &Value) -> R<()> {
    let d = if buy { -1.0 } else { 1.0 };
    let e0 = plan.get("entry").and_then(|v| v.as_f64()).ok_or(GE::Py)?;
    let step = plan.get("ktr").and_then(|v| v.as_f64()).ok_or(GE::Py)?;
    let pv = plan.get("point_value").and_then(|v| v.as_f64()).ok_or(GE::Py)?;
    let lots: Vec<f64> = plan.get("levels").and_then(|v| v.as_array()).ok_or(GE::Py)?
        .iter().map(|l| l.get("lot").and_then(|x| x.as_f64())).collect::<Option<_>>().ok_or(GE::Py)?;
    if lots.is_empty() {
        return Err(GE::Py);
    }
    let mut tps = vec![json!({"k": 1, "pnl": lots[0] * step * pv})];
    for k in 2..=lots.len() {
        tps.push(json!({"k": k, "pnl": crate::live::fsum((0..k).map(|j| lots[j] * step * j as f64 * pv))}));
    }
    let digits = match plan.get("digits") { Some(v) if crate::pyfmt::truthy(Some(v)) => v.as_i64().ok_or(GE::Py)?, _ => 2 };
    if !(0..=15).contains(&digits) {
        return Err(GE::Py);
    }
    let e0v = plan["entry"].clone();
    plan.insert("preset".into(), json!("ma120"));
    plan.insert("tp_first".into(), json!(py_round(e0 - d * step, digits as usize)));
    plan.insert("tp_rest".into(), e0v);
    plan.insert("tps".into(), Value::Array(tps));
    if let Ok(Some(ma)) = f_(body.get("ma")) {
        if ma != 0.0 {
            plan.insert("ma".into(), json!(ma));
            plan.insert("ma_gap".into(), json!((e0 - ma).abs()));
            if (e0 - ma).abs() > step * 0.5 {
                let m = format!("지금 가격이 120이평({})에서 {} 떨어져 있어요 (반 칸 넘음) - 백테스트의 첫 진입 자리와 달라요.",
                                crate::live::fc(ma, 2, false), crate::live::fc((e0 - ma).abs(), 2, false));
                if let Some(Value::Array(w)) = plan.get_mut("warnings") {
                    w.push(json!(m));
                }
            }
        }
    }
    Ok(())
}

// ── 구간매매 묶음 상세 (grid.detail) ──

pub const MAGIC_BASE: i64 = 71_700_000;

pub fn kind_of(m: i64) -> Option<&'static str> {
    if !(MAGIC_BASE..MAGIC_BASE + 100_000).contains(&m) {
        return None;
    }
    Some(if m >= MAGIC_BASE + 50_000 { "avg" } else { "ktr" })
}

/// float 숫자만 (int 숫자 · 글자 등은 Python 의 int/float 섞임이 애매 → Python 에게)
fn ff(v: Option<&Value>) -> R<f64> {
    match v {
        Some(Value::Number(n)) if n.is_f64() => Ok(n.as_f64().unwrap()),
        _ => Err(GE::Py),
    }
}

/// Python == 0 · in (2, 4) 같은 비교용 숫자
fn numv(v: &Value) -> Option<f64> {
    match v {
        Value::Bool(b) => Some(*b as i64 as f64),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

/// detail 의 no_of(comment) - Ok(None) = 번호 없음
fn no_of(c: Option<&Value>) -> R<Option<i64>> {
    let s = match c {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(s)) => s.clone(),
        Some(v) if !crate::pyfmt::truthy(Some(v)) => return Ok(None),
        _ => return Err(GE::Py),
    };
    let last = s.rsplit_once(' ').map(|x| x.1).unwrap_or(&s);
    let t = last.trim_matches(crate::tgset::py_space);
    if !t.is_ascii() || t.contains('_') {
        return Err(GE::Py);
    }
    let d = t.strip_prefix(['+', '-']).unwrap_or(t);
    if d.is_empty() || !d.chars().all(|c| c.is_ascii_digit()) {
        return Ok(None);
    }
    t.parse::<i64>().map(Some).map_err(|_| GE::Py)
}

/// Python sum() - 다 int(0) 이면 int 0
fn psum(xs: &[(f64, bool)]) -> Value {
    if xs.iter().all(|x| x.1) {
        json!(0)
    } else {
        json!(fsum(xs.iter().map(|x| x.0)))
    }
}

fn pyround0(x: f64) -> i64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 { (2.0 * (x / 2.0).round()) as i64 } else { r as i64 }
}

struct Lv {
    status: &'static str,
    price: f64,
    lot: Option<f64>,
    profit: Option<(f64, bool)>, // (값, int 0 인지)
    no: Option<i64>,
    m: Map<String, Value>,
}

/// grid.detail - Ok(상세) · Err
pub async fn detail(data: &std::path::Path, http: &reqwest::Client, aid: i64, magic: i64) -> R<Value> {
    let kind = kind_of(magic).ok_or_else(|| GE::Err("구간매매 주문 번호가 아닙니다.".into()))?;
    let url = format!("http://127.0.0.1:{}/grid/detail", crate::WORKER_PORT_BASE + aid);
    let got: Option<Value> = async {
        let r = http.get(url).query(&[("magic", magic.to_string())]).timeout(std::time::Duration::from_secs(10)).send().await.ok()?;
        if r.status().as_u16() != 200 {
            return None;
        }
        r.json::<Value>().await.ok()
    }.await;
    let live = got.unwrap_or_else(|| json!({"symbol": null, "positions": [], "orders": []}));
    let poss = live.get("positions").and_then(|v| v.as_array()).cloned().ok_or(GE::Py)?;
    let ords = live.get("orders").and_then(|v| v.as_array()).cloned().ok_or(GE::Py)?;
    // 청산 기록 (이 magic)
    let dbp = data.join("traderos.db");
    type Row = (Option<i64>, Option<String>, Option<String>, Option<f64>, Option<f64>, Option<f64>, Option<f64>, Option<f64>, Option<String>, Option<String>);
    let closed: Vec<Row> = tokio::task::spawn_blocking(move || -> Option<Vec<Row>> {
        let c = rusqlite::Connection::open_with_flags(&dbp, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        let mut q = c.prepare("SELECT ticket, symbol, position, volume, price_open, price_close, profit, commission, open_time, close_time FROM trades \
                               WHERE account_id = ? AND magic = ? ORDER BY open_time").ok()?;
        let f = |r: &rusqlite::Row, i: usize| -> rusqlite::Result<Option<f64>> {
            Ok(match r.get::<_, rusqlite::types::Value>(i)? { rusqlite::types::Value::Real(x) => Some(x), rusqlite::types::Value::Integer(x) => Some(x as f64), _ => None })
        };
        let v = q.query_map(rusqlite::params![aid, magic], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, f(r, 3)?, f(r, 4)?, f(r, 5)?, f(r, 6)?, f(r, 7)?, r.get(8)?, r.get(9)?)))
            .ok()?.collect::<rusqlite::Result<Vec<_>>>().ok()?;
        Some(v)
    }).await.ok().flatten().ok_or(GE::Py)?;
    let open_tickets: Vec<f64> = poss.iter().map(|p| p.get("ticket").and_then(numv).ok_or(GE::Py)).collect::<R<_>>()?;
    let symbol: Value = match live.get("symbol") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => v.clone(),
        _ => match closed.first() { Some(c) => c.1.clone().map(Value::String).unwrap_or(Value::Null), None => Value::Null },
    };
    if !crate::pyfmt::truthy(Some(&symbol)) {
        return Err(GE::Err("이 구간매매의 포지션·주문·기록을 찾지 못했습니다.".into()));
    }
    let buy = if let Some(p) = poss.first() {
        p.get("type").and_then(numv).ok_or(GE::Py)? == 0.0
    } else if let Some(o) = ords.first() {
        let t = o.get("type").and_then(numv).ok_or(GE::Py)?;
        t == 2.0 || t == 4.0
    } else {
        let c = closed.first().ok_or(GE::Py)?;
        let pos = c.2.clone().filter(|x| !x.is_empty()).unwrap_or_else(|| "BUY".into());
        pos.to_uppercase() == "BUY"
    };
    let sgn = if buy { 1.0 } else { -1.0 };
    let side = if buy { "buy" } else { "sell" };
    // 1랏 1포인트 손익
    let pv: Option<f64> = async {
        let price = match live.get("bid") {
            Some(v) if crate::pyfmt::truthy(Some(v)) => v.clone(),
            _ => poss.first()?.get("price_current")?.clone(),
        };
        if !crate::pyfmt::truthy(Some(&price)) {
            return None;
        }
        let ps = num_str(&price)?;
        let close = if price.is_i64() { json!(price.as_i64()? + sgn as i64) } else { json!(price.as_f64()? + sgn) };
        let c = calc(http, aid, &[("symbol", symbol.as_str()?.to_string()), ("side", side.into()), ("volume", "1".into()), ("price_open", ps), ("price_close", num_str(&close)?)]).await.ok()?;
        let p = match c.get("profit") { None | Some(Value::Null) => 0.0, Some(Value::Number(n)) => n.as_f64()?, Some(Value::Bool(b)) => *b as i64 as f64, _ => return None };
        let a = p.abs();
        (a != 0.0).then_some(a)
    }.await;
    let mut levels: Vec<Lv> = vec![];
    for t in &closed {
        if let Some(tk) = t.0 {
            if open_tickets.contains(&(tk as f64)) {
                continue;
            }
        }
        let closed_ = t.9.is_some();
        let price = t.4.ok_or(GE::Py)?;
        let us = |s: &Option<String>| -> R<Value> { match s { None => Ok(Value::Null), Some(x) => Ok(json!(crate::an::iso_us(crate::an::db_us(x).ok_or(GE::Py)?))) } };
        let profit = if closed_ {
            let z = t.6.unwrap_or(0.0) == 0.0 && t.7.unwrap_or(0.0) == 0.0;
            Some((t.6.unwrap_or(0.0) + t.7.unwrap_or(0.0), z))
        } else { None };
        let mut m = Map::new();
        m.insert("status".into(), json!(if closed_ { "closed" } else { "open" }));
        m.insert("price".into(), json!(price));
        m.insert("lot".into(), opt(t.3));
        m.insert("profit".into(), match profit { None => Value::Null, Some((_, true)) => json!(0), Some((v, false)) => json!(v) });
        m.insert("price_close".into(), opt(t.5));
        m.insert("time".into(), us(&t.8)?);
        m.insert("close_time".into(), us(&t.9)?);
        m.insert("no".into(), Value::Null);
        levels.push(Lv { status: if closed_ { "closed" } else { "open" }, price, lot: t.3, profit, no: None, m });
    }
    for p in &poss {
        let price = ff(p.get("price_open"))?;
        let lot = ff(p.get("volume"))?;
        let pr = ff(p.get("profit"))?;
        let sw = match p.get("swap") { None | Some(Value::Null) => 0.0, x => ff(x)? };
        let profit = pr + sw;
        let no = no_of(p.get("comment"))?;
        let mut m = Map::new();
        m.insert("status".into(), json!("open"));
        m.insert("price".into(), json!(price));
        m.insert("lot".into(), json!(lot));
        m.insert("profit".into(), json!(profit));
        m.insert("price_current".into(), p.get("price_current").cloned().ok_or(GE::Py)?);
        m.insert("ticket".into(), p.get("ticket").cloned().ok_or(GE::Py)?);
        m.insert("no".into(), json!(no));
        levels.push(Lv { status: "open", price, lot: Some(lot), profit: Some((profit, profit == 0.0)), no, m });
    }
    for o in &ords {
        let price = ff(o.get("price"))?;
        let lot = ff(o.get("volume"))?;
        let no = no_of(o.get("comment"))?;
        let mut m = Map::new();
        m.insert("status".into(), json!("pending"));
        m.insert("price".into(), json!(price));
        m.insert("lot".into(), json!(lot));
        m.insert("profit".into(), Value::Null);
        m.insert("ticket".into(), o.get("ticket").cloned().ok_or(GE::Py)?);
        m.insert("no".into(), json!(no));
        levels.push(Lv { status: "pending", price, lot: Some(lot), profit: None, no, m });
    }
    levels.retain(|l| !(l.status == "open" && !l.m.contains_key("ticket")));
    levels.sort_by(|a, b| (-sgn * a.price).partial_cmp(&(-sgn * b.price)).unwrap_or(std::cmp::Ordering::Equal)
        .then((a.status != "closed").cmp(&(b.status != "closed"))));
    let mut ps: Vec<f64> = levels.iter().map(|l| py_round(l.price, 6)).collect();
    ps.sort_by(|a, b| a.partial_cmp(b).unwrap());
    ps.dedup();
    let mut gaps: Vec<f64> = ps.windows(2).map(|w| w[1] - w[0]).filter(|x| *x > 0.0).collect();
    let ktr = if gaps.is_empty() {
        None
    } else {
        gaps.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let n = gaps.len();
        Some(if n % 2 == 1 { gaps[n / 2] } else { (gaps[n / 2 - 1] + gaps[n / 2]) / 2.0 })
    };
    let anchor = levels.iter().find(|l| l.no.map(|x| x != 0).unwrap_or(false)).map(|l| (l.no.unwrap(), l.price));
    for (i, l) in levels.iter_mut().enumerate() {
        if l.no.map(|x| x != 0).unwrap_or(false) {
            continue;
        }
        let v = match (anchor, ktr) {
            (Some((an, ap)), Some(k)) if k != 0.0 => (an + pyround0(sgn * (ap - l.price) / k)).max(1),
            _ => i as i64 + 1,
        };
        l.no = Some(v);
        l.m.insert("no".into(), json!(v));
    }
    let sl = poss.iter().chain(ords.iter()).filter_map(|x| x.get("sl")).find(|v| crate::pyfmt::truthy(Some(v))).cloned();
    let slf = match &sl { Some(v) => Some(ff(Some(v))?), None => None };
    let opn: Vec<&Lv> = levels.iter().filter(|l| l.status == "open").collect();
    let pend: Vec<&Lv> = levels.iter().filter(|l| l.status == "pending").collect();
    let lots_l: Vec<(f64, bool)> = opn.iter().map(|l| (l.lot.unwrap_or(0.0), false)).collect();
    let lots_v = psum(&lots_l);
    let lots = lots_v.as_f64().unwrap_or(0.0);
    let avg = if lots != 0.0 { Some(fsum(opn.iter().map(|l| l.price * l.lot.unwrap_or(0.0))) / lots) } else { None };
    let mut all_l = lots_l.clone();
    if !opn.is_empty() || !pend.is_empty() {
        all_l = vec![(lots, lots_v.is_i64())];
        all_l.push((fsum(pend.iter().map(|l| l.lot.unwrap_or(0.0))), pend.is_empty()));
    }
    let all_v = if opn.is_empty() && pend.is_empty() { json!(0) } else { psum(&all_l) };
    let all_lots = all_v.as_f64().unwrap_or(0.0);
    let avg_all = if all_lots != 0.0 { Some(fsum(opn.iter().chain(pend.iter()).map(|l| l.price * l.lot.unwrap_or(0.0))) / all_lots) } else { None };
    let pnl_at = |px: Option<f64>, rows: &[&Lv]| -> Value {
        match (pv, px) {
            (Some(pv), Some(px)) => if rows.is_empty() { json!(0) } else { json!(fsum(rows.iter().map(|l| sgn * (px - l.price) * l.lot.unwrap_or(0.0) * pv))) },
            _ => Value::Null,
        }
    };
    let nxt = pend.iter().fold(None::<&&Lv>, |a, x| match a { Some(a) if !(sgn * x.price > sgn * a.price) => Some(a), _ => Some(x) });
    let all_rows: Vec<&Lv> = opn.iter().chain(pend.iter()).copied().collect();
    let pnow = if buy { live.get("bid") } else { live.get("ask") }.cloned().unwrap_or(Value::Null);
    let bid_t = crate::pyfmt::truthy(live.get("bid"));
    let avg_t = avg.map(|a| a != 0.0).unwrap_or(false);
    let to_avg_ktr = if avg_t && ktr.map(|k| k != 0.0).unwrap_or(false) && bid_t { json!((ff(Some(&pnow))? - avg.unwrap()).abs() / ktr.unwrap()) } else { Value::Null };
    let to_avg_pts = if avg_t && bid_t { json!((ff(Some(&pnow))? - avg.unwrap()).abs()) } else { Value::Null };
    let pf = |rows: Vec<&Lv>| psum(&rows.iter().map(|l| match l.profit { Some((v, z)) => (v, z), None => (0.0, true) }).collect::<Vec<_>>());
    let started = levels.iter().filter_map(|l| l.m.get("time").and_then(|v| v.as_str())).min().map(String::from);
    Ok(json!({
        "magic": magic, "kind": kind, "kind_name": if kind == "avg" { "고정 랏 분할" } else { "KTR 거래" }, "symbol": symbol, "side": side,
        "digits": live.get("digits").cloned().unwrap_or(Value::Null), "ktr": opt(ktr), "sl": sl.clone().unwrap_or(Value::Null),
        "levels": levels.iter().map(|l| Value::Object(l.m.clone())).collect::<Vec<_>>(),
        "count": {"open": opn.len(), "pending": pend.len(), "closed": levels.iter().filter(|l| l.status == "closed").count(), "all": levels.len()},
        "lots": lots_v, "avg": opt(avg), "avg_all": opt(avg_all), "all_lots": all_v,
        "profit_open": pf(opn.clone()),
        "profit_closed": pf(levels.iter().filter(|l| l.status == "closed").collect()),
        "at_sl_now": if slf.is_some() { pnl_at(slf, &opn) } else { Value::Null },
        "at_sl_all": if slf.is_some() { pnl_at(slf, &all_rows) } else { Value::Null },
        "next_price": nxt.map(|l| json!(l.price)).unwrap_or(Value::Null),
        "at_next": match nxt { Some(l) => pnl_at(Some(l.price), &opn), None => Value::Null },
        "price_now": pnow, "to_avg_ktr": to_avg_ktr, "to_avg_pts": to_avg_pts,
        "started": started,
    }))
}

// ── 구간매매 실행 (grid.execute) - 실제 주문 ──
//   규칙: 워커에 주문(/grid/place)을 보내기 전에만 Py(409 → Python) 를 낼 수 있음.
//         보낸 뒤에는 무슨 일이 있어도 Rust 가 끝까지 답함 (main.rs ONCE - Python 이 다시 주문하지 않음)

pub enum Ex {
    Ok(Value),
    Status(u16, String),
    Py,
}

/// grid.new_magic - 71700000 + (고정 랏 분할이면 50000) + 0~49999
fn new_magic(mode: &str) -> i64 {
    use sha2::{Digest, Sha256};
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let h = Sha256::digest(format!("{t}|{n}|{}", std::process::id()).as_bytes());
    let r = u64::from_le_bytes(h[..8].try_into().unwrap()) % 50_000;
    MAGIC_BASE + if mode == "avg" { 50_000 } else { 0 } + r as i64
}

/// 지금 잠겨 있나 (trade_lock_service.get_lock_state 의 locked) - None = 판단 못 함 (Python 이 마지막으로 보낸 잠금 설정이 10분 넘게 오래됨 등)
fn locked_now(data: &std::path::Path, aid: i64) -> Option<bool> {
    let (cfg, hl) = crate::lockx::fresh_cfg()?;
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    c.busy_timeout(std::time::Duration::from_secs(5)).ok()?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as i64).ok()?;
    let st = crate::lock::state(&crate::lock::Sqlite(&c), aid, now, &cfg, &hl).ok()?;
    st.get("locked")?.as_bool()
}

/// grid.result_lines (120이평 빼고) - 못 만들면 None (Python 은 알림만 건너뜀)
pub(crate) fn result_lines(num: &str, plan: &Map<String, Value>, res: &Value) -> Option<Vec<String>> {
    let dv = [res.get("digits"), plan.get("digits")].into_iter().flatten().find(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!(2));
    let d = usize::try_from(dv.as_i64()?).ok()?;
    let f = |v: &Value| -> Option<String> { match v { Value::Number(n) => Some(format!("{:.*}", d, n.as_f64()?)), _ => None } };
    let sym = res.get("symbol")?.as_str()?;
    let side = res.get("side")?.as_str()?.to_uppercase();
    let ma120 = plan.get("preset").and_then(|v| v.as_str()) == Some("ma120");
    let tp1 = if ma120 { res.get("tp_first").filter(|v| crate::pyfmt::truthy(Some(v))) } else { None };
    let mut lines = vec![
        if ma120 { format!("계좌 {num} · {sym} {side} · 120이평 구간 {}pt 간격 × {}개", crate::pyfmt::g(plan.get("ktr")?.as_f64()?), plan.get("n")?.as_i64()?) }
        else { format!("계좌 {num} · {sym} {side} · KTR {} × {}구간", f(plan.get("ktr")?)?, plan.get("n")?.as_i64()?) },
        format!("진입 {} · 손절 {} · 총 {}lot{}", f(res.get("fill")?)?, f(res.get("sl")?)?, crate::pyfmt::g(plan.get("total_lot")?.as_f64()?),
                match tp1 { Some(t) => format!(" · 익절 1개면 {} · 여러 개면 {} 에 전부", f(t)?, f(res.get("fill")?)?), None => String::new() }),
        format!("다 체결되고 손절이면 {}{}", crate::live::fc(-plan.get("total_loss")?.as_f64()?, 2, false),
                match plan.get("total_loss_pct") { Some(Value::Null) | None => String::new(), Some(v) => format!(" ({:.1}%)", -v.as_f64()?) }),
    ];
    if let Some(fl) = res.get("failed").filter(|v| crate::pyfmt::truthy(Some(v))) {
        let a = fl.as_array()?;
        let parts: Option<Vec<String>> = a.iter().take(3).map(|x| {
            let no = match x.get("no")? { Value::Number(n) if n.is_i64() => n.to_string(), Value::String(s) => s.clone(), _ => return None };
            let e = x.get("error")?.as_str()?;
            Some(format!("{no}번 {e}"))
        }).collect();
        lines.push(format!("⚠ 리밋 {}개 실패: {}", a.len(), parts?.join(", ")));
    }
    Some(lines)
}

/// grid.execute (웹) - 잠금 확인 → 지금 시세로 다시 계산 → 주문 → 알림
pub async fn execute(data: &std::path::Path, http: &reqwest::Client, py: &str, num: &str, body: &Value) -> Ex {
    execute_via(data, http, py, num, body, "웹").await
}

/// grid.execute(…, via) - 텔레그램이면 via = "텔레그램" (src/tgrid.rs)
pub(crate) async fn execute_via(data: &std::path::Path, http: &reqwest::Client, py: &str, num: &str, body: &Value, via: &str) -> Ex {
    // 계좌 (id · 잠금 켬)
    let n = num.to_string();
    let dbp = data.join("traderos.db");
    let acc: Option<(i64, bool)> = tokio::task::spawn_blocking(move || {
        let c = rusqlite::Connection::open_with_flags(dbp, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        c.query_row("SELECT id, lock_enabled FROM accounts WHERE account_number = ?", [&n], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?))).ok()
            .map(|(a, l)| (a, l.unwrap_or(0) != 0))
    }).await.ok().flatten();
    let Some((aid, lock_on)) = acc else { return Ex::Py };
    if lock_on {
        let d = data.to_path_buf();
        match tokio::task::spawn_blocking(move || locked_now(&d, aid)).await.ok().flatten() {
            None => return Ex::Py,
            Some(true) => return Ex::Status(423, "거래가 잠겨 있습니다. 잠금을 먼저 풀고 다시 하세요.".into()),
            Some(false) => {}
        }
    }
    let plan = match make_plan(data, http, aid, body).await {
        Ok(p) => p,
        Err(GE::Py) => return Ex::Py,
        Err(GE::Err(m)) | Err(GE::Invalid(m, _)) => return Ex::Status(400, m),
    };
    let mode = plan.get("mode").and_then(|v| v.as_str()).unwrap_or("ktr").to_string();
    let ma120 = plan.get("preset").and_then(|v| v.as_str()) == Some("ma120");
    let lots: Vec<Value> = plan.get("levels").and_then(|v| v.as_array()).map(|a| a.iter().map(|l| l["lot"].clone()).collect()).unwrap_or_default();
    let req = json!({
        "symbol": plan.get("symbol").cloned().unwrap_or(Value::Null), "side": plan.get("side").cloned().unwrap_or(Value::Null),
        "ktr": plan.get("ktr").cloned().unwrap_or(Value::Null), "stop_dist": plan.get("stop_dist").cloned().unwrap_or(Value::Null),
        "sl": plan.get("stop_price").cloned().unwrap_or(Value::Null),
        "lots": lots, "magic": new_magic(&mode), "comment": if ma120 { MA120_COMMENT } else if mode == "ktr" { "KTR" } else { "AVG" },
    });
    let mut req = req;
    if ma120 {
        req["tp_first"] = plan.get("ktr").cloned().unwrap_or(Value::Null);
        req["tp_rest_first"] = json!(true);
    }
    // ── 여기부터 주문 - 다시는 Py 를 내지 않음 ──
    let url = format!("http://127.0.0.1:{}/grid/place", crate::WORKER_PORT_BASE + aid);
    let res: Value = match http.post(url).json(&req).timeout(std::time::Duration::from_secs(10)).send().await {
        Err(e) if e.is_connect() => return Ex::Status(400, format!("워커(account_id={aid})에 연결할 수 없습니다.")),
        Err(_) => return Ex::Status(400, "워커 답이 늦어요 - 주문이 들어갔는지 MT5 에서 먼저 확인하세요.".into()),
        Ok(r) => {
            let st = r.status().as_u16();
            let text = r.text().await.unwrap_or_default();
            if st != 200 {
                return Ex::Status(400, wdetail(&text).unwrap_or(text));
            }
            match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(_) => return Ex::Status(400, "워커 답을 읽지 못했어요 - 주문이 들어갔는지 MT5 에서 먼저 확인하세요.".into()),
            }
        }
    };
    // 알림 (실패해도 주문 결과는 그대로)
    if let Some(lines) = result_lines(num, &plan, &res) {
        let title = format!("🧱 구간매매 시작 ({} · {via})", if ma120 { "120이평 구간" } else if mode == "avg" { "고정 랏 분할" } else { "KTR 거래" });
        let body = lines.join("\n");
        let nc = crate::notify::Ctx { data, http, py };
        if !crate::notify::push(&nc, &title, &body, &json!({"type": "grid"}), None).await {
            let _ = crate::notify::push_json(&http, &py, &json!({"title": title, "body": body, "type": "grid"}), 30).await;
        }
    } else {
        eprintln!("[grid] 알림 글을 못 만듦 (주문은 들어감)");
    }
    Ex::Ok(json!({"plan": Value::Object(plan), "result": res}))
}

// ── 주문 닫기 · 시장가 (grid.close · live_router close · market) - ONCE 주소 ──

enum WP {
    Connect,
    Timeout,
    Status(String),
}

/// worker_post - 오류 글은 grid._detail 과 같게
async fn wpost(http: &reqwest::Client, aid: i64, path: &str, body: &Value, secs: u64) -> Result<Value, WP> {
    let url = format!("http://127.0.0.1:{}{}", crate::WORKER_PORT_BASE + aid, path);
    let r = match http.post(url).json(body).timeout(std::time::Duration::from_secs(secs)).send().await {
        Ok(r) => r,
        Err(e) if e.is_connect() => return Err(WP::Connect),
        Err(_) => return Err(WP::Timeout),
    };
    let st = r.status().as_u16();
    let text = r.text().await.map_err(|_| WP::Timeout)?;
    if st != 200 {
        return Err(WP::Status(wdetail(&text).unwrap_or(text)));
    }
    serde_json::from_str(&text).map_err(|_| WP::Status("워커 답을 읽지 못했어요 - MT5 에서 먼저 확인하세요.".into()))
}

fn wp_msg(e: WP, aid: i64) -> String {
    match e {
        WP::Connect => format!("워커(account_id={aid})에 연결할 수 없습니다."),
        WP::Timeout => "워커 답이 늦어요 - 주문이 처리됐는지 MT5 에서 먼저 확인하세요.".into(),
        WP::Status(s) => s,
    }
}

/// 계좌 (id, 잠금 켬) - 없으면 None
async fn acc_of(data: &std::path::Path, num: &str) -> Option<(i64, bool)> {
    let n = num.to_string();
    let dbp = data.join("traderos.db");
    tokio::task::spawn_blocking(move || {
        let c = rusqlite::Connection::open_with_flags(dbp, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        c.query_row("SELECT id, lock_enabled FROM accounts WHERE account_number = ?", [&n], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?))).ok()
            .map(|(a, l)| (a, l.unwrap_or(0) != 0))
    }).await.ok().flatten()
}

/// Python int(x) - None = 애매 (Python 500)
fn py_int(v: &Value) -> Option<i64> {
    match crate::pyfmt::int(v)? {
        Ok(i) => Some(i),
        Err(()) => None,
    }
}

/// POST /accounts/{번호}/grid/close {magic, pending_only}
pub async fn grid_close(data: &std::path::Path, http: &reqwest::Client, num: &str, body: &Value) -> Ex {
    let Some((aid, _)) = acc_of(data, num).await else { return Ex::Py };
    let magic = match body.get("magic") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => match py_int(v) { Some(i) => i, None => return Ex::Py },
        _ => 0,
    };
    let pending = crate::pyfmt::truthy(body.get("pending_only"));
    match wpost(http, aid, "/grid/close", &json!({"magic": magic, "pending_only": pending}), 10).await {
        Ok(v) => Ex::Ok(v),
        Err(e) => Ex::Status(400, wp_msg(e, aid)),
    }
}

/// POST /live/{번호}/close {tickets}
pub async fn live_close(data: &std::path::Path, http: &reqwest::Client, num: &str, body: &Value) -> Ex {
    let Some((aid, _)) = acc_of(data, num).await else { return Ex::Py };
    let raw = match body.get("tickets") {
        Some(v) if crate::pyfmt::truthy(Some(v)) => match v.as_array() { Some(a) => a.clone(), None => return Ex::Py },
        _ => vec![],
    };
    let mut tickets = vec![];
    for t in &raw {
        match py_int(t) {
            Some(i) => tickets.push(i),
            None => return Ex::Py,
        }
    }
    tickets.truncate(50);
    if tickets.is_empty() {
        return Ex::Status(400, "청산할 포지션이 없어요".into());
    }
    match wpost(http, aid, "/grid/close-tickets", &json!({"tickets": tickets}), 30).await {
        Ok(v) => Ex::Ok(v),
        Err(e) => Ex::Status(502, format!("청산 실패: {}", wp_msg(e, aid))),
    }
}

/// POST /live/{번호}/market {group, side, lot, sl}
pub async fn live_market(data: &std::path::Path, http: &reqwest::Client, num: &str, body: &Value) -> Ex {
    let Some((aid, lock_on)) = acc_of(data, num).await else { return Ex::Py };
    if lock_on {
        let d = data.to_path_buf();
        match tokio::task::spawn_blocking(move || locked_now(&d, aid)).await.ok().flatten() {
            None => return Ex::Py,
            Some(true) => return Ex::Status(423, "거래가 잠겨 있어요. 잠금을 먼저 풀고 다시 하세요.".into()),
            Some(false) => {}
        }
    }
    let buy = matches!(body.get("side"), Some(Value::String(s)) if s.to_lowercase().starts_with('b'));
    let fl = |v: Option<&Value>| -> Result<Option<f64>, Ex> {
        match v {
            Some(x) if crate::pyfmt::truthy(Some(x)) => match crate::pyfmt::float(x) {
                None => Err(Ex::Py),
                Some(Ok(f)) => Ok(Some(f)),
                Some(Err(())) => Err(Ex::Status(400, "랏 · 손절가는 숫자로".into())),
            },
            _ => Ok(None),
        }
    };
    if let Some(Value::String(s)) = body.get("lot").or(body.get("sl")) {
        if !s.is_ascii() {
            return Ex::Py;
        }
    }
    let lot = match fl(body.get("lot")) { Ok(v) => v.unwrap_or(0.0), Err(e) => return e };
    let sl = match fl(body.get("sl")) { Ok(v) => v, Err(e) => return e };
    if lot <= 0.0 {
        return Ex::Status(400, "랏을 넣으세요".into());
    }
    let req = json!({"symbol": body.get("group").cloned().unwrap_or(Value::Null), "side": if buy { "buy" } else { "sell" }, "lot": lot, "sl": sl});
    match wpost(http, aid, "/grid/market", &req, 20).await {
        Ok(v) => Ex::Ok(v),
        Err(e) => Ex::Status(400, wp_msg(e, aid)),
    }
}

// ── SL/TP 한꺼번에 바꾸기 (services/sltp.apply_sltp · account_router set-sl · set-tp) - ONCE 주소 ──

fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) if n.is_i64() || n.is_u64() => n.to_string(),
        Value::Number(n) => crate::backup::py_float(n.as_f64().unwrap_or(0.0)),
        Value::Bool(b) => if *b { "True".into() } else { "False".into() },
        Value::Null => "None".into(),
        x => x.to_string(),
    }
}

fn same(a: Option<&Value>, b: f64) -> bool {
    let a = a.and_then(|v| v.as_f64()).unwrap_or(0.0);
    (a - b).abs() <= f64::max(1e-9, b.abs() * 1e-7)
}

pub async fn set_sltp(data: &std::path::Path, http: &reqwest::Client, num: &str, field: &str, body: &Value) -> Ex {
    let key = if field == "sl" { "sl_price" } else { "tp_price" };
    // pydantic: tickets list[int] · 가격 float - JSON 정수 · 숫자만 (그 밖은 Python 이 422 등)
    let Some(arr) = body.get("tickets").and_then(|v| v.as_array()) else { return Ex::Py };
    let mut raw = vec![];
    for t in arr {
        match t.as_i64() {
            Some(i) => raw.push(i),
            None => return Ex::Py,
        }
    }
    let price = match body.get(key) {
        Some(Value::Number(n)) => match n.as_f64() { Some(f) if f.is_finite() => f, _ => return Ex::Py },
        _ => return Ex::Py,
    };
    let Some((aid, _)) = acc_of(data, num).await else { return Ex::Py };
    if raw.is_empty() {
        return Ex::Status(400, "대상 티켓이 없습니다.".into());
    }
    let mut tickets: Vec<i64> = vec![];
    for t in raw {
        if !tickets.contains(&t) {
            tickets.push(t);
        }
    }
    // ── 여기부터 워커에 보냄 ──
    let (ok, failed) = apply_sltp(http, aid, field, &tickets, price, None).await;
    let fl: Vec<Value> = failed.iter().filter(|(t, _)| !ok.contains(t)).map(|(t, r)| json!({"ticket": t, "reason": r})).collect();
    Ex::Ok(json!({"success": ok, "failed": fl}))
}

/// 진행 알림 (보낸 수, 전체) - 텔레그램 '⏳ 적용 중… n/전체' (src/tpos.rs)
pub(crate) type Prog<'a> = &'a (dyn Fn(usize, usize) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> + Send + Sync);

/// sltp.apply_sltp - 10개씩 보내고 · 시간 초과는 포지션을 다시 읽어 확인 → (성공 티켓, [(티켓, 실패 이유)])
pub(crate) async fn apply_sltp(http: &reqwest::Client, aid: i64, field: &str, tickets: &[i64], price: f64, progress: Option<Prog<'_>>) -> (Vec<i64>, Vec<(i64, String)>) {
    let key = if field == "sl" { "sl_price" } else { "tp_price" };
    let mut tk: Vec<i64> = vec![];
    for t in tickets {
        if !tk.contains(t) {
            tk.push(*t);
        }
    }
    let tickets = tk;
    let mut done = 0usize;
    let path = if field == "sl" { "/positions/set-sl" } else { "/positions/set-tp" };
    let mut ok: Vec<i64> = vec![];
    let mut failed: Vec<(i64, String)> = vec![];
    let put = |failed: &mut Vec<(i64, String)>, t: i64, r: String| match failed.iter_mut().find(|x| x.0 == t) { Some(x) => x.1 = r, None => failed.push((t, r)) };
    let mut unsure: Vec<i64> = vec![];
    for part in tickets.chunks(10) {
        let secs = 10.0 + 3.0 * part.len() as f64;
        let url = format!("http://127.0.0.1:{}{}", crate::WORKER_PORT_BASE + aid, path);
        let r = http.post(url).json(&json!({"tickets": part, key: price})).timeout(std::time::Duration::from_secs_f64(secs)).send().await;
        let reason: Option<String> = match r {
            Err(e) if e.is_timeout() => { unsure.extend_from_slice(part); None }
            Err(e) if e.is_connect() => Some(format!("워커(account_id={aid})에 연결할 수 없습니다.")),
            Err(e) => Some(e.to_string().chars().take(200).collect()),
            Ok(resp) => {
                let st = resp.status().as_u16();
                match resp.text().await {
                    Err(e) if e.is_timeout() => { unsure.extend_from_slice(part); None }
                    Err(e) => Some(e.to_string().chars().take(200).collect()),
                    Ok(text) if st != 200 => Some(if text.is_empty() { "HTTPException".into() } else { text.chars().take(200).collect() }),
                    Ok(text) => match serde_json::from_str::<Value>(&text) {
                        Err(_) => Some("워커 답을 읽지 못했어요".into()),
                        Ok(v) => {
                            let mut bad = None;
                            if let Some(s) = v.get("success").filter(|x| crate::pyfmt::truthy(Some(x))) {
                                match s.as_array() {
                                    Some(a) => for t in a { match py_int(t) { Some(i) => ok.push(i), None => bad = Some("워커 답이 이상해요".to_string()) } },
                                    None => bad = Some("워커 답이 이상해요".into()),
                                }
                            }
                            if let Some(f) = v.get("failed").filter(|x| crate::pyfmt::truthy(Some(x))) {
                                for x in f.as_array().cloned().unwrap_or_default() {
                                    match x.get("ticket").and_then(py_int) {
                                        Some(t) => {
                                            let r = match x.get("reason") { Some(v) if crate::pyfmt::truthy(Some(v)) => py_str(v), _ => String::new() };
                                            put(&mut failed, t, r);
                                        }
                                        None => bad = Some("워커 답이 이상해요".into()),
                                    }
                                }
                            }
                            bad
                        }
                    },
                }
            }
        };
        if let Some(r) = reason {
            for t in part {
                put(&mut failed, *t, r.clone());
            }
        }
        done += part.len();
        if let Some(pg) = progress {
            pg(done, tickets.len()).await;
        }
    }
    if !unsure.is_empty() {
        let mut left: Vec<i64> = unsure.clone();
        for wait in [2u64, 3, 5, 10] {
            tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
            let url = format!("http://127.0.0.1:{}/positions-all", crate::WORKER_PORT_BASE + aid);
            let Ok(r) = http.get(url).timeout(std::time::Duration::from_secs(10)).send().await else { continue };
            if r.status().as_u16() != 200 {
                continue;
            }
            let Ok(rows) = r.json::<Value>().await else { continue };
            let Some(rows) = rows.as_array() else { continue };
            let now: HashMap<i64, &Value> = rows.iter().filter_map(|p| Some((py_int(p.get("ticket")?)?, p))).collect();
            for t in left.clone() {
                match now.get(&t) {
                    None => { put(&mut failed, t, "포지션을 찾을 수 없음 (청산됨?)".into()); left.retain(|x| *x != t); }
                    Some(p) if same(p.get(field), price) => { ok.push(t); left.retain(|x| *x != t); }
                    _ => {}
                }
            }
            if left.is_empty() {
                break;
            }
        }
        for t in left {
            put(&mut failed, t, "시간 초과 - 적용됐는지 확인 안 됨".into());
        }
    }
    (ok, failed)
}



// ── 🧱 120이평 구간 일괄 익절 맞추기 ──
//   2개 이상 체결되면 전부 첫 진입가에서 익절 (백테스트 · 미리보기 표 그대로) - 리밋들은 주문 때 TP 가 첫 진입가지만
//   첫 진입 포지션 TP 는 +1칸에 남아 있어서 단계적으로 익절됨 → 10초마다 워커 /grid/sync_tp 로 첫 진입 TP 도 첫 진입가로 맞춤
//   data/rust_ma120_tp.off 가 있으면 안 함 · 바꾼 것은 logs/ma120_tp.log 에
pub async fn ma120_tp_loop(data: std::path::PathBuf, http: reqwest::Client) {
    tokio::time::sleep(std::time::Duration::from_secs(20)).await;
    loop {
        if !data.join("rust_ma120_tp.off").exists() {
            let ids: Vec<i64> = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .ok()
                .and_then(|c| {
                    let _ = c.busy_timeout(std::time::Duration::from_secs(5));
                    let mut q = c.prepare("SELECT id FROM accounts").ok()?;
                    let v = q.query_map([], |r| r.get::<_, i64>(0)).ok()?.filter_map(|x| x.ok()).collect::<Vec<_>>();
                    Some(v)
                })
                .unwrap_or_default();
            for aid in ids {
                let url = format!("http://127.0.0.1:{}/grid/sync_tp", crate::WORKER_PORT_BASE + aid);
                let Ok(Ok(r)) = tokio::time::timeout(std::time::Duration::from_secs(8), http.post(&url).json(&json!({})).send()).await else { continue };
                if !r.status().is_success() {
                    continue;
                }
                let Ok(v) = r.json::<Value>().await else { continue };
                let Some(ch) = v.get("changed").and_then(|c| c.as_array()).filter(|c| !c.is_empty()) else { continue };
                use std::io::Write;
                let logs = data.parent().map(|p| p.join("logs")).unwrap_or_else(|| data.join("logs"));
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(logs.join("ma120_tp.log")) {
                    for c in ch {
                        let _ = writeln!(f, "[{}] 계좌 {aid} · {} 포지션 {} TP {} → {} {}", &crate::lock::kst_iso(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0))[..19], c["symbol"].as_str().unwrap_or(""), c["ticket"],
                                         c["from"], c["tp"], if c["ok"].as_bool() == Some(true) { "맞춤" } else { "실패" });
                    }
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
    }
}
