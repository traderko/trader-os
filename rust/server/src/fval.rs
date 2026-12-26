//! 🧾 FastAPI 입력 검사 (Python 이 함수 전에 하던 422) - Python 없이 켰을 때 Rust 가 똑같이
//!   표: src/fval.json (FastAPI openapi 에서 - 주소마다 꼭 있어야 하는 query · 경로 숫자 · body 칸)
//!   검사에 걸리면 {"detail": [{"type", "loc", "msg", "input"}…]} 422 - 걸리지 않으면 None (Rust 가 원래대로)

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use std::sync::OnceLock;

static TABLE: OnceLock<Vec<(String, Vec<String>, Value)>> = OnceLock::new();

fn table() -> &'static Vec<(String, Vec<String>, Value)> {
    TABLE.get_or_init(|| {
        let v: Value = serde_json::from_str(include_str!("fval.json")).unwrap_or(json!({}));
        let mut out = vec![];
        if let Value::Object(m) = v {
            for (k, spec) in m {
                let mut it = k.splitn(2, ' ');
                let (meth, path) = (it.next().unwrap_or("").to_string(), it.next().unwrap_or("").to_string());
                let segs: Vec<String> = path.trim_end_matches('/').split('/').map(String::from).collect();
                out.push((meth, segs, spec));
            }
        }
        out
    })
}

/// 주소 모양 찾기 - 고정 글자가 많은 쪽 먼저 (/accounts/default 가 /accounts/{n} 보다)
fn find<'a>(method: &str, path: &str) -> Option<(&'a Value, Vec<(String, String)>)> {
    let segs: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    let mut best: Option<(usize, &Value, Vec<(String, String)>)> = None;
    for (m, ts, spec) in table() {
        if m != method || ts.len() != segs.len() {
            continue;
        }
        let mut vars = vec![];
        let mut fixed = 0;
        let mut ok = true;
        for (t, s) in ts.iter().zip(segs.iter()) {
            if t.starts_with('{') && t.ends_with('}') {
                vars.push((t[1..t.len() - 1].trim_end_matches(":path").to_string(), pct(s)));
            } else if t == s {
                fixed += 1;
            } else {
                ok = false;
                break;
            }
        }
        if ok && best.as_ref().map(|b| fixed > b.0).unwrap_or(true) {
            best = Some((fixed, spec, vars));
        }
    }
    best.map(|(_, s, v)| (s, v))
}

fn pct(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(x) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(x);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn query_map(q: &str) -> Vec<(String, String)> {
    q.split('&').filter(|x| !x.is_empty()).map(|kv| {
        let mut it = kv.splitn(2, '=');
        (pct(it.next().unwrap_or("")), pct(it.next().unwrap_or("")))
    }).collect()
}

/// pydantic 숫자 · 참거짓 읽기 (느슨한 모양)
fn bad_of(ty: &str, v: &str) -> Option<(&'static str, &'static str)> {
    let t = v.trim();
    if ty.split('|').any(|x| x == "null") && t.is_empty() {
        return None;
    }
    let base = ty.split('|').find(|x| !x.is_empty() && *x != "null").unwrap_or("");
    match base {
        "integer" => {
            let ok = t.parse::<i64>().is_ok() || t.parse::<f64>().map(|f| f.is_finite() && f.fract() == 0.0).unwrap_or(false);
            if ok { None } else { Some(("int_parsing", "Input should be a valid integer, unable to parse string as an integer")) }
        }
        "number" => if t.parse::<f64>().is_ok() { None } else { Some(("float_parsing", "Input should be a valid number, unable to parse string as a number")) },
        "boolean" => {
            let l = t.to_lowercase();
            if ["true", "false", "1", "0", "yes", "no", "on", "off", "t", "f", "y", "n"].contains(&l.as_str()) { None } else { Some(("bool_parsing", "Input should be a valid boolean, unable to interpret input")) }
        }
        _ => None,
    }
}

/// FastAPI 에 있는 주소인가 - (이 방식으로 있음, 다른 방식으로는 있음)
pub fn known(method: &str, path: &str) -> (bool, bool) {
    if find(method, path).is_some() {
        return (true, true);
    }
    let any = ["GET", "POST", "PUT", "PATCH", "DELETE"].iter().any(|m| find(m, path).is_some());
    (false, any)
}

/// 검사 - 걸리면 422 답 · 아니면 None
pub fn check(method: &str, path: &str, query: &str, ct: &str, body: &[u8]) -> Option<Response> {
    let (spec, vars) = find(method, path)?;
    let mut errs: Vec<Value> = vec![];
    for p in spec["p"].as_array().into_iter().flatten() {
        let (name, ty) = (p[0].as_str().unwrap_or(""), p[1].as_str().unwrap_or(""));
        if let Some((_, v)) = vars.iter().find(|(n, _)| n == name) {
            if let Some((t, m)) = bad_of(ty, v) {
                errs.push(json!({"type": t, "loc": ["path", name], "msg": m, "input": v}));
            }
        }
    }
    let qs = query_map(query);
    for p in spec["q"].as_array().into_iter().flatten() {
        let (name, ty) = (p[0].as_str().unwrap_or(""), p[1].as_str().unwrap_or(""));
        match qs.iter().rev().find(|(k, _)| k == name) {
            None => errs.push(json!({"type": "missing", "loc": ["query", name], "msg": "Field required", "input": Value::Null})),
            Some((_, v)) => if let Some((t, m)) = bad_of(ty, v) {
                errs.push(json!({"type": t, "loc": ["query", name], "msg": m, "input": v}));
            },
        }
    }
    let b = &spec["b"];
    let mp = ct.to_lowercase().starts_with("multipart/");
    if b.is_object() && crate::pyfmt::truthy(b.get("mp")) {
        if !mp {                                         // 파일 올리기 주소에 파일 없이 옴
            for f in b["fields"].as_array().into_iter().flatten().filter_map(|x| x.as_str()) {
                errs.push(json!({"type": "missing", "loc": ["body", f], "msg": "Field required", "input": Value::Null}));
            }
        }
    } else if b.is_object() && !mp {
        let req = b["req"].as_bool().unwrap_or(false);
        if body.iter().all(|c| c.is_ascii_whitespace()) {
            if req {
                errs.push(json!({"type": "missing", "loc": ["body"], "msg": "Field required", "input": Value::Null}));
            }
        } else {
            match serde_json::from_slice::<Value>(body) {
                Err(_) => errs.push(json!({"type": "json_invalid", "loc": ["body", 0], "msg": "JSON decode error", "input": {}, "ctx": {"error": "Expecting value"}})),
                Ok(v) => {
                    let fields: Vec<&str> = b["fields"].as_array().into_iter().flatten().filter_map(|x| x.as_str()).collect();
                    if crate::pyfmt::truthy(b.get("dict")) && !v.is_object() {
                        errs.push(json!({"type": "dict_type", "loc": ["body"], "msg": "Input should be a valid dictionary", "input": v}));
                    } else if !fields.is_empty() || b.get("dict").is_none() {
                        match &v {
                            Value::Object(o) => for f in fields {
                                if !o.contains_key(f) {
                                    errs.push(json!({"type": "missing", "loc": ["body", f], "msg": "Field required", "input": v}));
                                }
                            },
                            _ => if b.get("dict").is_none() {
                                errs.push(json!({"type": "model_attributes_type", "loc": ["body"], "msg": "Input should be a valid dictionary or object to extract fields from", "input": v}));
                            },
                        }
                    }
                }
            }
        }
    }
    if errs.is_empty() {
        return None;
    }
    Some((StatusCode::UNPROCESSABLE_ENTITY, axum::Json(json!({"detail": errs}))).into_response())
}
