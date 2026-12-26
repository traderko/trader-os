//! 🏦 POST /hook/bank - 폰 은행 알림(토스뱅크 · 카카오뱅크)으로 잔액 맞추기 (api/hook_router.py hook_bank 와 같은 답)
//!   겹치는 알림 거르기(2분)는 Rust 가 들고 있음 · 저장은 src/wallets.rs admin_put (관리 화면 은행 잔액 넣기와 같은 일)
use regex::Regex;
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

static RECENT: Mutex<Vec<(f64, i64, f64)>> = Mutex::new(Vec::new());
const DUP_SEC: f64 = 120.0;

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

const N: &str = r"([0-9][0-9,]*)\s*원";

struct Rule {
    re: Regex,
    not_after: Option<Regex>,
    sign: i64,
    why: &'static str,
}

fn rules() -> &'static Vec<Rule> {
    static R: OnceLock<Vec<Rule>> = OnceLock::new();
    R.get_or_init(|| {
        let r = |p: &str| Regex::new(&format!("{N}{p}")).unwrap();
        vec![
            Rule { re: r(r"\s*(?:결제\s*)?취소"), not_after: None, sign: 1, why: "결제 취소" },
            Rule { re: r(r"\s*캐시백"), not_after: None, sign: 1, why: "캐시백" },
            Rule { re: r(r"\s*입금"), not_after: None, sign: 1, why: "입금" },
            Rule { re: r(r"\s*출금"), not_after: Some(Regex::new(r"^\s*안내").unwrap()), sign: -1, why: "출금" },
            Rule { re: r(r"\s*결제\s*완료"), not_after: None, sign: -1, why: "토스페이 결제" },
            Rule { re: r(r"\s*결제"), not_after: Some(Regex::new(r"^\s*(?:완료|취소|예정|일)").unwrap()), sign: -1, why: "카드 결제" },
        ]
    })
}

fn num(s: &str) -> f64 {
    s.replace(',', "").parse().unwrap_or(0.0)
}

/// Python re.search 처럼 (뒤를 보는 조건이 있으면 그 자리는 건너뛰고 다음 글자부터 다시)
fn search<'a>(r: &Rule, t: &'a str) -> Option<regex::Captures<'a>> {
    let mut pos = 0;
    while pos <= t.len() {
        let c = r.re.captures_at(t, pos)?;
        let m = c.get(0)?;
        if r.not_after.as_ref().map(|na| !na.is_match(&t[m.end()..])).unwrap_or(true) {
            return Some(c);
        }
        pos = m.start() + t[m.start()..].chars().next().map(|ch| ch.len_utf8()).unwrap_or(1);
    }
    None
}

fn norm(s: &str) -> String {
    s.split(crate::tgset::py_space).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ")
}

/// parse_toss → (set|add, 값, 이유)
fn parse_toss(text: &str) -> Option<(&'static str, f64, &'static str)> {
    let t = norm(text);
    static BAL: OnceLock<Regex> = OnceLock::new();
    let bal = BAL.get_or_init(|| Regex::new(&format!(r"잔액\s*[:：]?\s*{N}")).unwrap());
    if let Some(c) = bal.captures_iter(&t).last() {
        return Some(("set", num(&c[1]), "잔액"));
    }
    for r in rules() {
        let Some(c) = search(r, &t) else { continue };
        if r.why == "토스페이 결제" && !t.contains("토스뱅크") {
            return None;
        }
        return Some(("add", r.sign as f64 * num(&c[1]), r.why));
    }
    None
}

fn is_hangul(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

fn parse_kakao(text: &str, acct: &str) -> Option<(&'static str, f64, &'static str)> {
    let t = norm(text);
    if !acct.is_empty() && !t.contains(&format!("({acct})")) {
        return None;
    }
    static KK: OnceLock<Regex> = OnceLock::new();
    let kk = KK.get_or_init(|| Regex::new(&format!(r"(입금|출금)\s*{N}")).unwrap());
    let mut pos = 0;
    while pos <= t.len() {
        let c = kk.captures_at(&t, pos)?;
        let m = c.get(0)?;
        if !t[..m.start()].chars().last().map(is_hangul).unwrap_or(false) {
            let (sign, why) = if &c[1] == "입금" { (1.0, "입금") } else { (-1.0, "출금") };
            return Some(("add", sign * num(&c[2]), why));
        }
        pos = m.start() + t[m.start()..].chars().next().map(|ch| ch.len_utf8()).unwrap_or(1);
    }
    None
}

fn fmt0(v: f64) -> String {
    crate::live::fc(v, 0, false)
}

pub enum Out {
    Ok(Value),
    Status(u16, String),
    Py,
}

/// hook_bank (q: token · name · acct)
pub fn hook(data: &Path, q: &std::collections::HashMap<String, String>, body: &[u8]) -> Out {
    let st = match crate::settings::get(data) { Ok(v) => v, Err(_) => return Out::Py };
    let raw = match st.get("banks") { Some(Value::Object(m)) => m.clone(), Some(v) if crate::pyfmt::truthy(Some(v)) => return Out::Py, _ => Map::new() };
    let good = match raw.get("hook_token") { Some(Value::String(t)) if !t.is_empty() => t.clone(), _ => return Out::Status(403, "token 이 맞지 않습니다".into()) };
    let token = q.get("token").cloned().unwrap_or_default();
    let eq = token.len() == good.len() && token.bytes().zip(good.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0;
    if token.is_empty() || !eq {
        return Out::Status(403, "token 이 맞지 않습니다".into());
    }
    let body: String = String::from_utf8_lossy(body).chars().take(2000).collect();
    let name = q.get("name").cloned().unwrap_or_else(|| "토스뱅크".into());
    let name = if name.is_empty() { "토스뱅크".to_string() } else { name };
    let name: String = name.trim_matches(crate::tgset::py_space).chars().take(20).collect();
    let kakao = name.contains("카카오");
    let acct = q.get("acct").cloned().unwrap_or_default();
    let p = if kakao { parse_kakao(&body, acct.trim_matches(crate::tgset::py_space)) } else { parse_toss(&body) };
    let Some((kind, v, why)) = p else { return Out::Ok(json!({"ok": false, "reason": "잔고와 관계없는 알림이라 넘김"})) };
    // banks.cfg()["manual"]
    let mut manual: Vec<Value> = vec![];
    match raw.get("manual") {
        Some(Value::Array(a)) => for m in a {
            let Value::Object(m) = m else { return Out::Py };
            let n = match m.get("name") { Some(Value::String(s)) => s.clone(), None | Some(Value::Null) => String::new(), _ => return Out::Py };
            let amt = match m.get("amount") { Some(x) if crate::pyfmt::truthy(Some(x)) => match crate::pyfmt::float(x) { Some(Ok(f)) => f, _ => return Out::Py }, _ => 0.0 };
            let at = match m.get("at") { Some(x) if crate::pyfmt::truthy(Some(x)) => match crate::pyfmt::int(x) { Some(Ok(i)) => i, _ => return Out::Py }, _ => 0 };
            let via = match m.get("via") { Some(x) if crate::pyfmt::truthy(Some(x)) => x.clone(), _ => json!("") };
            manual.push(json!({"name": n, "amount": amt, "at": at, "via": via}));
        },
        Some(v) if crate::pyfmt::truthy(Some(v)) => return Out::Py,
        _ => {}
    }
    let cur = manual.iter().find(|m| m["name"].as_str() == Some(name.as_str())).cloned();
    let mut rec: Option<(f64, i64, f64)> = None;
    let mut prune = false;
    let amount = if kind == "set" {
        let t = norm(&body);
        for r in rules() {
            // Python 은 여기서 뒤 조건(안내 · 완료 등)을 보지 않음 - rx.search 그대로
            if let Some(c) = search(r, &t) {
                rec = Some((now(), r.sign, num(&c[1])));
                break;
            }
        }
        v
    } else {
        if !kakao {
            let n = now();
            let sign = if v > 0.0 { 1 } else { -1 };
            let rc = RECENT.lock().unwrap();
            if rc.iter().any(|(at, s, a)| n - at < DUP_SEC && *s == sign && (a - v.abs()).abs() < 0.5) {
                drop(rc);
                RECENT.lock().unwrap().retain(|x| n - x.0 < DUP_SEC);
                return Out::Ok(json!({"ok": false, "reason": format!("{why} {}원 - 2분 안에 같은 금액 알림이 이미 있어 한 번만 셈", fmt0(v.abs()))}));
            }
            prune = true;
            rec = Some((n, sign, v.abs()));
        }
        let Some(c) = &cur else {
            if let Some(r) = rec { let mut g = RECENT.lock().unwrap(); if prune { g.retain(|x| r.0 - x.0 < DUP_SEC); } g.push(r); }
            return Out::Ok(json!({"ok": false, "reason": format!("'{name}' 잔액을 아직 모름 - 관리 화면에 한 번 넣거나 '잔액'이 찍힌 알림을 기다림")}));
        };
        c["amount"].as_f64().unwrap_or(0.0) + v
    };
    let mut items: Vec<Value> = manual.into_iter().filter(|m| m["name"].as_str() != Some(name.as_str())).collect();
    items.push(json!({"name": name, "amount": amount, "via": "알림", "touch": true}));
    let mut b = Map::new();
    b.insert("manual_banks".into(), Value::Array(items));
    if crate::wallets::admin_put(data, &b).is_none() {
        return Out::Py;
    }
    if let Some(r) = rec {
        let mut g = RECENT.lock().unwrap();
        if prune {
            g.retain(|x| r.0 - x.0 < DUP_SEC);
        }
        g.push(r);
    }
    Out::Ok(json!({"ok": true, "name": name, "amount": amount, "why": why, "change": if kind == "set" { Value::Null } else { json!(v) }}))
}
