//! 종목 묶음 (services/symbols.py) - 접두어 · 묶음 key · 브로커가 쓰는 종목 이름 기억

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;

static BROKER_NAME: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

pub fn norm(s: &str) -> String {
    s.to_uppercase().chars().filter(|c| c.is_ascii_uppercase() || c.is_ascii_digit()).collect()
}

/// [(key, names)] - settings "symbols" 가 맞으면 그것, 아니면 기본
pub fn groups(st: &Value) -> Vec<(String, Vec<String>)> {
    let dflt = json!([
        {"key": "gold", "names": ["XAUUSD", "GOLD"]},
        {"key": "nasdaq", "names": ["NAS100", "US100", "USTEC", "USTECH", "NDX100", "NQ100"]},
        {"key": "oil", "names": ["USOIL", "USOUSD", "XTIUSD", "WTI", "CRUDE"]},
        {"key": "btc", "names": ["BTCUSD", "BITCOIN", "BTC"]},
    ]);
    let src = match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|g| g.is_object() && crate::pyfmt::truthy(g.get("key")) && crate::pyfmt::truthy(g.get("names"))) => Value::Array(a.clone()),
        _ => dflt,
    };
    src.as_array().unwrap().iter().map(|g| {
        let k = match &g["key"] { Value::String(s) => s.clone(), v => v.to_string() };
        let names = g["names"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        (k, names)
    }).collect()
}

pub fn group_of(st: &Value, symbol: &str) -> Option<String> {
    let n = norm(symbol);
    if n.is_empty() {
        return None;
    }
    groups(st).into_iter().find(|(_, names)| names.iter().any(|x| n.starts_with(&norm(x)))).map(|(k, _)| k)
}

pub fn is_group(st: &Value, key: &str) -> bool {
    groups(st).iter().any(|(k, _)| k == key)
}

pub fn remember(st: &Value, symbol: &str) {
    if symbol.is_empty() {
        return;
    }
    if let Some(k) = group_of(st, symbol) {
        BROKER_NAME.lock().unwrap().get_or_insert_with(HashMap::new).insert(k, symbol.to_string());
    }
}

/// 종목명 (예: XAUUSD+) - 포지션에서 본 브로커 이름, 없으면 묶음의 대표 이름
pub fn display_name(st: &Value, key: &str) -> String {
    if let Some(n) = BROKER_NAME.lock().unwrap().as_ref().and_then(|m| m.get(key)) {
        return n.clone();
    }
    groups(st).into_iter().find(|(k, _)| k == key).map(|(k, n)| n.first().cloned().unwrap_or(k)).unwrap_or_else(|| key.to_string())
}

/// 묶음의 point (1랏이 가격 1만큼 움직일 때 손익 - 예비값) - 없으면 0
pub fn point_of(st: &Value, key: &str) -> f64 {
    let custom = match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|g| g.is_object() && crate::pyfmt::truthy(g.get("key")) && crate::pyfmt::truthy(g.get("names"))) => Some(a.clone()),
        _ => None,
    };
    match custom {
        Some(a) => a.iter().find(|g| g.get("key").and_then(|k| k.as_str()) == Some(key))
            .and_then(|g| g.get("point")).filter(|v| crate::pyfmt::truthy(Some(v))).and_then(|v| v.as_f64()).unwrap_or(0.0),
        None => match key { "gold" | "oil" => 100.0, "nasdaq" | "btc" => 1.0, _ => 0.0 },
    }
}
