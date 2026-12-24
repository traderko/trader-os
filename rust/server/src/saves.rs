//! ⚙️ 텔레그램 설정 명령의 저장 (api/internal_router.py /internal/save 의 SAVERS 를 옮김)
//!   Rust 가 그 모듈의 save_cfg 와 똑같이 합친 뒤 settings::update (확인 규칙 · 저장은 Python update_settings 와 같음)
//!   아직 안 옮긴 모듈 · 애매한 값은 None → Python /internal/save · data/rust_save.off 면 늘 Python

use serde_json::{json, Map, Value};
use std::path::Path;

/// dict(get_settings().get(k) or {}) - dict 가 아니면 None (Python 이)
pub(crate) fn sect(st: &Value, k: &str) -> Option<Map<String, Value>> {
    match st.get(k) {
        None | Some(Value::Null) => Some(Map::new()),
        Some(v) if !crate::pyfmt::truthy(Some(v)) => Some(Map::new()),
        Some(Value::Object(m)) => Some(m.clone()),
        Some(_) => None,
    }
}

fn sub(m: &Map<String, Value>, k: &str) -> Option<Map<String, Value>> {
    match m.get(k) {
        None | Some(Value::Null) => Some(Map::new()),
        Some(v) if !crate::pyfmt::truthy(Some(v)) => Some(Map::new()),
        Some(Value::Object(x)) => Some(x.clone()),
        Some(_) => None,
    }
}

fn upd(cur: &mut Map<String, Value>, p: &Map<String, Value>) {
    for (k, v) in p {
        cur.insert(k.clone(), v.clone());
    }
}

/// 모듈 save 를 합친 patch (update_settings 에 넘길 것) - None = 안 옮김 · 애매
fn patch_for(st: &Value, module: &str, p: &Map<String, Value>) -> Option<Value> {
    match module {
        "auto_sl" | "nosl_guard" | "trail_sl" | "profit_lock" | "margin_lock" | "size_rule" | "withdraw_notice" => {
            let mut cur = sect(st, module)?;
            upd(&mut cur, p);
            Some(json!({ module: cur }))
        }
        "fx" => {
            let mut d = Map::new();
            for (k, v) in p {
                if ["krw", "krw_balance", "krw_sltp"].contains(&k.as_str()) {
                    d.insert(k.clone(), json!(crate::pyfmt::truthy(Some(v))));
                }
            }
            Some(json!({"display": d}))
        }
        "backup" => {
            let mut cur = sect(st, "backup")?;
            if let Some(v) = p.get("enabled") {
                cur.insert("enabled".into(), json!(crate::pyfmt::truthy(Some(v))));
            }
            Some(json!({"backup": cur}))
        }
        "margin_alert" | "float_loss" => {
            let rule = if module == "margin_alert" { "margin_use" } else { "float_loss" };
            let mut g = sect(st, "guidelines")?;
            let mut rules = sub(&g, "rules")?;
            let mut r = sub(&rules, rule)?;
            upd(&mut r, p);
            rules.insert(rule.into(), Value::Object(r));
            g.insert("rules".into(), Value::Object(rules));
            Some(json!({"guidelines": g}))
        }
        "breakout" => {
            let mut cur = sect(st, "breakout")?;
            let mut p = p.clone();
            if let Some(t) = p.shift_remove("tfs") {
                let Value::Object(t) = t else { return None };
                let mut tfs = sub(&cur, "tfs")?;
                upd(&mut tfs, &t);
                cur.insert("tfs".into(), Value::Object(tfs));
            }
            upd(&mut cur, &p);
            if matches!(cur.get("groups"), Some(Value::Number(_)) | Some(Value::Bool(true))) && crate::pyfmt::truthy(cur.get("groups")) {
                return None;                           // Python cfg() 가 저장 뒤 TypeError (500) - 그대로 Python 에게
            }
            if crate::pyfmt::truthy(cur.get("tfs")) && !cur.get("tfs").map(|v| v.is_object()).unwrap_or(false) {
                return None;                           // 저장 뒤 cfg() 가 AttributeError
            }
            Some(json!({"breakout": cur}))
        }
        _ => None,
    }
}


// ── 모듈 cfg() 를 Python 과 똑같이 (save 가 cfg() 에서 시작하는 것들) ──

/// Python float(x) - Ok(Some) · Ok(None) = TypeError/ValueError · Err = 애매 (Python 에게)
fn pf(v: Option<&Value>) -> Result<Option<f64>, ()> {
    match v {
        None => Ok(None),
        Some(x) => match crate::pyfmt::float(x) { Some(Ok(f)) => Ok(Some(f)), Some(Err(())) => Ok(None), None => Err(()) },
    }
}

/// min(hi, max(lo, x)) - Python 처럼 같으면 앞의 것 (그래서 int 가 남을 수 있음)
fn clamp_v(x: f64, lo: &Value, hi: &Value) -> Value {
    let (l, h) = (lo.as_f64().unwrap(), hi.as_f64().unwrap());
    let m = if x > l { json!(x) } else { lo.clone() };
    if m.as_f64().unwrap() < h { m } else { hi.clone() }
}

/// str(x) - 글자 · 숫자 · 참거짓만 (그 밖은 None)
fn pystr(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(if *b { "True".into() } else { "False".into() }),
        Value::Number(n) if n.is_f64() => Some(crate::backup::py_float(n.as_f64()?)),
        Value::Number(n) => Some(n.to_string()),
        Value::Null => Some("None".into()),
        _ => None,
    }
}

/// x in {"a": …} (해시) - 목록 · 사전이면 TypeError → None
fn in_keys(v: &Value, keys: &[&str]) -> Option<bool> {
    match v {
        Value::Array(_) | Value::Object(_) => None,
        Value::String(s) => Some(keys.contains(&s.as_str())),
        _ => Some(false),
    }
}

/// raw = get_settings().get(k) or {} - 사전이 아니면 None (raw.get 이 AttributeError)
pub(crate) fn raw_of(st: &Value, k: &str) -> Option<Map<String, Value>> {
    sect(st, k)
}

fn get_or<'a>(m: &'a Map<String, Value>, k: &str, d: &'a Value) -> &'a Value {
    m.get(k).unwrap_or(d)
}

fn groups_list(raw: &Map<String, Value>) -> Option<Option<Vec<Value>>> {
    match raw.get("groups") {
        Some(Value::Array(a)) if !a.is_empty() => {
            let mut out = vec![];
            for g in a.iter().take(usize::MAX) {
                out.push(json!(pystr(g)?));
            }
            out.truncate(6);
            Some(Some(out))
        }
        _ => Some(None),
    }
}

fn ma_touch_cfg(st: &Value) -> Option<Map<String, Value>> {
    let raw = raw_of(st, "ma_touch")?;
    let t = json!(true);
    let mut out = Map::new();
    out.insert("enabled".into(), json!(crate::pyfmt::truthy(Some(get_or(&raw, "enabled", &t)))));
    out.insert("groups".into(), json!(["gold", "nasdaq"]));
    let mut tf = Map::new();
    tf.insert("gold".into(), json!("M3"));
    tf.insert("nasdaq".into(), json!("M5"));
    out.insert("tf".into(), Value::Null);
    out.insert("near".into(), json!(0.3));
    out.insert("stage".into(), json!("both"));
    out.insert("h1".into(), json!(true));
    out.insert("night".into(), json!(true));
    if let Some(g) = groups_list(&raw)? {
        out.insert("groups".into(), Value::Array(g));
    }
    if let Some(Value::Object(m)) = raw.get("tf") {
        for (k, v) in m {
            if in_keys(v, &["M3", "M5"])? {
                tf.insert(k.clone(), v.clone());
            }
        }
    }
    out.insert("tf".into(), Value::Object(tf));
    let near = json!(0.3);
    if let Some(x) = pf(Some(get_or(&raw, "near", &near))).ok()? {
        out.insert("near".into(), clamp_v(x, &json!(0.0), &json!(2.0)));
    }
    let stg = raw.get("stage").cloned().unwrap_or(Value::Null);
    out.insert("stage".into(), if ["both", "near", "touch"].iter().any(|x| stg.as_str() == Some(x)) { stg } else { json!("both") });
    out.insert("h1".into(), json!(crate::pyfmt::truthy(Some(get_or(&raw, "h1", &t)))));
    out.insert("night".into(), json!(crate::pyfmt::truthy(Some(get_or(&raw, "night", &t)))));
    Some(out)
}

fn double_cfg(st: &Value) -> Option<Map<String, Value>> {
    let raw = raw_of(st, "double_pattern")?;
    let t = json!(true);
    let mut out = Map::new();
    out.insert("enabled".into(), json!(crate::pyfmt::truthy(Some(get_or(&raw, "enabled", &t)))));
    out.insert("groups".into(), json!(["gold", "nasdaq"]));
    out.insert("tfs".into(), json!(["1h", "2h"]));
    out.insert("tol".into(), json!(0.3));
    out.insert("stage".into(), json!("both"));
    if let Some(g) = groups_list(&raw)? {
        out.insert("groups".into(), Value::Array(g));
    }
    if let Some(Value::Array(a)) = raw.get("tfs") {
        let mut v = vec![];
        for x in a {
            if in_keys(x, &["5m", "10m", "1h", "2h"])? {
                v.push(x.clone());
            }
        }
        out.insert("tfs".into(), Value::Array(v));
    }
    let tol = json!(0.3);
    if let Some(x) = pf(Some(get_or(&raw, "tol", &tol))).ok()? {
        out.insert("tol".into(), clamp_v(x, &json!(0.05), &json!(2.0)));
    }
    let stg = raw.get("stage").cloned().unwrap_or(Value::Null);
    out.insert("stage".into(), if ["both", "turn", "neck"].iter().any(|x| stg.as_str() == Some(x)) { stg } else { json!("both") });
    Some(out)
}

const RT_LEVELS: [f64; 6] = [25.0, 33.3, 50.0, 66.7, 75.0, 100.0];

fn retrace_cfg(st: &Value) -> Option<Map<String, Value>> {
    let raw = raw_of(st, "retrace")?;
    let t = json!(true);
    let mut out = Map::new();
    out.insert("enabled".into(), json!(crate::pyfmt::truthy(Some(get_or(&raw, "enabled", &t)))));
    out.insert("groups".into(), json!(["nasdaq", "gold"]));
    out.insert("alert_levels".into(), json!([50.0, 100.0]));
    out.insert("big_only".into(), json!(crate::pyfmt::truthy(Some(get_or(&raw, "big_only", &t)))));
    out.insert("min_ratio".into(), json!(1.0));
    if let Some(g) = groups_list(&raw)? {
        out.insert("groups".into(), Value::Array(g));
    }
    if let Some(Value::Array(a)) = raw.get("alert_levels") {
        let mut got: Vec<f64> = vec![];
        for x in a {
            let Some(v) = pf(Some(x)).ok()? else { continue };
            let mut best = RT_LEVELS[0];
            for l in RT_LEVELS {
                if (l - v).abs() < (best - v).abs() {
                    best = l;
                }
            }
            if (best - v).abs() <= 1.5 && !got.contains(&best) {
                got.push(best);
            }
        }
        got.sort_by(|a, b| a.partial_cmp(b).unwrap());
        out.insert("alert_levels".into(), json!(got));
    }
    let mr = json!(1.0);
    if let Some(x) = pf(Some(get_or(&raw, "min_ratio", &mr))).ok()? {
        out.insert("min_ratio".into(), clamp_v(x, &json!(0.1), &json!(5.0)));
    }
    Some(out)
}

/// no_avg._num - float 못 하면 d · min(hi, max(lo, x))
fn num_v(v: Option<&Value>, lo: Value, hi: Value, d: Value) -> Option<Value> {
    match pf(Some(v.unwrap_or(&Value::Null))).ok()? {
        None => Some(d),
        Some(x) => Some(clamp_v(x, &lo, &hi)),
    }
}

fn int_of(v: &Value) -> Option<Value> {
    let x = v.as_f64()?;
    if !x.is_finite() || x.abs() > 9e15 {
        return None;
    }
    Some(json!(x.trunc() as i64))
}

pub(crate) fn no_avg_norm(raw: &Map<String, Value>) -> Option<Map<String, Value>> {
    let f = json!(false);
    let b = |k: &str| json!(crate::pyfmt::truthy(Some(get_or(raw, k, &f))));
    let mut out = Map::new();
    out.insert("enabled".into(), b("enabled"));
    let mode = raw.get("mode").cloned().unwrap_or(Value::Null);
    out.insert("mode".into(), if in_keys(&mode, &["close", "warn", "lock"])? { mode } else { json!("close") });
    out.insert("lock_min".into(), int_of(&num_v(raw.get("lock_min"), json!(1), json!(1440), json!(30))?)?);
    out.insert("allow_n".into(), int_of(&num_v(raw.get("allow_n"), json!(0), json!(20), json!(0))?)?);
    out.insert("combine".into(), json!(if raw.get("combine").and_then(|v| v.as_str()) == Some("all") { "all" } else { "any" }));
    out.insert("pts_on".into(), b("pts_on"));
    out.insert("pts".into(), json!({}));
    out.insert("pct_on".into(), b("pct_on"));
    out.insert("pct".into(), num_v(raw.get("pct"), json!(0.01), json!(100), json!(1.0))?);
    out.insert("ktr_on".into(), b("ktr_on"));
    out.insert("ktr".into(), num_v(raw.get("ktr"), json!(0.01), json!(20), json!(0.5))?);
    let kt = raw.get("ktr_tf").cloned().unwrap_or(Value::Null);
    let kt_ok = match &kt { Value::String(s) => ["2m", "5m", "10m", "1h", "2h"].contains(&s.as_str()), _ => false };
    out.insert("ktr_tf".into(), if kt_ok { kt } else { json!("5m") });
    out.insert("max_on".into(), b("max_on"));
    out.insert("max_x".into(), num_v(raw.get("max_x"), json!(0.1), json!(1000), json!(5.0))?);
    out.insert("groups".into(), json!({}));
    let mut pts: Map<String, Value> = serde_json::from_value(json!({"nasdaq": 20.0, "gold": 3.0, "oil": 0.3, "btc": 300.0})).ok()?;
    if let Some(Value::Object(m)) = raw.get("pts") {
        upd(&mut pts, m);
    }
    let mut po = Map::new();
    for (k, v) in pts {
        po.insert(k, num_v(Some(&v), json!(0), json!(1e7), json!(0))?);
    }
    out.insert("pts".into(), Value::Object(po));
    if let Some(Value::Object(m)) = raw.get("groups") {
        let g: Map<String, Value> = m.iter().map(|(k, v)| (k.clone(), json!(crate::pyfmt::truthy(Some(v))))).collect();
        out.insert("groups".into(), Value::Object(g));
    }
    Some(out)
}

pub(crate) fn alert_levels_cfg(raw: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut lv = sub(raw, "levels")?;
    if !crate::pyfmt::truthy(raw.get("off_v1")) {
        for k in crate::alerts::DEFAULT_OFF_PUB {
            lv.insert(k.into(), json!("off"));
        }
    }
    if !crate::pyfmt::truthy(raw.get("on_v2")) {
        for k in crate::alerts::ON_V2_PUB {
            if matches!(lv.get(k), None | Some(Value::Null)) || lv.get(k).and_then(|v| v.as_str()) == Some("off") {
                lv.insert(k.into(), json!(crate::alerts::default_level_pub(k)));
            }
        }
    }
    let levels = ["urgent", "high", "normal", "quiet", "off"];
    let mut out = Map::new();
    for c in crate::alerts::CATEGORIES {
        let v = lv.get(c.0).cloned().unwrap_or(Value::Null);
        out.insert(c.0.into(), if v.as_str().map(|x| levels.contains(&x)).unwrap_or(false) { v } else { json!(crate::alerts::default_level_pub(c.0)) });
    }
    Some(out)
}


/// json.dumps(v) 기본 모양 (", " · ": " · ensure_ascii)
pub(crate) fn dumps_ascii(v: &Value) -> Option<String> {
    fn st(x: &str, o: &mut String) {
        o.push('"');
        for c in x.chars() {
            match c {
                '"' => o.push_str("\\\""),
                '\\' => o.push_str("\\\\"),
                '\n' => o.push_str("\\n"),
                '\r' => o.push_str("\\r"),
                '\t' => o.push_str("\\t"),
                '\u{8}' => o.push_str("\\b"),
                '\u{c}' => o.push_str("\\f"),
                c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                    let mut b = [0u16; 2];
                    for u in c.encode_utf16(&mut b) {
                        o.push_str(&format!("\\u{:04x}", u));
                    }
                }
                c => o.push(c),
            }
        }
        o.push('"');
    }
    fn go(v: &Value, o: &mut String) -> Option<()> {
        match v {
            Value::Null => o.push_str("null"),
            Value::Bool(b) => o.push_str(if *b { "true" } else { "false" }),
            Value::Number(n) if n.is_f64() => o.push_str(&crate::backup::py_float(n.as_f64()?)),
            Value::Number(n) => o.push_str(&n.to_string()),
            Value::String(x) => st(x, o),
            Value::Array(a) => {
                o.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 { o.push_str(", "); }
                    go(x, o)?;
                }
                o.push(']');
            }
            Value::Object(m) => {
                o.push('{');
                for (i, (k, x)) in m.iter().enumerate() {
                    if i > 0 { o.push_str(", "); }
                    st(k, o);
                    o.push_str(": ");
                    go(x, o)?;
                }
                o.push('}');
            }
        }
        Some(())
    }
    let mut o = String::new();
    go(v, &mut o)?;
    Some(o)
}

/// countertrend - data/countertrend.json (settings 아님) · json.dump 모양
fn countertrend_save(data: &Path, p: &Map<String, Value>) -> Option<()> {
    let path = data.join("countertrend.json");
    let mut c: Map<String, Value> = serde_json::from_value(json!({"enabled": true, "mult": 1.0})).ok()?;
    match std::fs::read(&path) {
        Err(_) => {}
        Ok(b) => match serde_json::from_slice::<Value>(&b) {
            Ok(Value::Object(m)) => upd(&mut c, &m),
            Ok(_) => return None,                   // {**DEFAULTS, **list} = TypeError
            Err(_) => {}
        },
    }
    upd(&mut c, p);
    let s = dumps_ascii(&Value::Object(c))?;
    let tmp = data.join("countertrend.json.tmp");
    std::fs::write(&tmp, s).ok()?;
    std::fs::rename(&tmp, &path).ok()
}

/// 두 번째 묶음 (cfg() 에서 시작하는 것들)
fn patch_for2(st: &Value, module: &str, p: &Map<String, Value>) -> Option<Value> {
    let only = |cur: &mut Map<String, Value>, keys: &[&str]| for (k, v) in p { if keys.contains(&k.as_str()) { cur.insert(k.clone(), v.clone()); } };
    match module {
        "trade_chart" => {
            let mut cur: Map<String, Value> = serde_json::from_value(json!({"on": true, "tfs": ["5m", "1h"]})).ok()?;
            upd(&mut cur, &sect(st, "trade_chart")?);
            upd(&mut cur, p);
            Some(json!({"trade_chart": cur}))
        }
        "ma_touch" => {
            let mut cur = ma_touch_cfg(st)?;
            only(&mut cur, &["enabled", "groups", "tf", "near", "stage", "h1", "night"]);
            Some(json!({"ma_touch": cur}))
        }
        "double_pattern" => {
            let mut cur = double_cfg(st)?;
            only(&mut cur, &["enabled", "groups", "tfs", "tol", "stage"]);
            Some(json!({"double_pattern": cur}))
        }
        "retrace" => {
            let mut cur = retrace_cfg(st)?;
            only(&mut cur, &["enabled", "groups", "alert_levels", "big_only", "min_ratio"]);
            Some(json!({"retrace": cur}))
        }
        "no_avg" => {
            let mut cur = no_avg_norm(&raw_of(st, "no_avg")?)?;
            let keys = ["enabled", "mode", "lock_min", "allow_n", "combine", "pts_on", "pts", "pct_on", "pct", "ktr_on", "ktr", "ktr_tf", "max_on", "max_x", "groups"];
            for (k, v) in p {
                if (k == "pts" || k == "groups") && v.is_object() {
                    let mut m = cur.get(k).and_then(|x| x.as_object()).cloned().unwrap_or_default();
                    upd(&mut m, v.as_object().unwrap());
                    cur.insert(k.clone(), Value::Object(m));
                } else if keys.contains(&k.as_str()) {
                    cur.insert(k.clone(), v.clone());
                }
            }
            Some(json!({"no_avg": no_avg_norm(&cur)?}))
        }
        "alerts" => {
            let raw = sect(st, "alerts")?;
            let mut cur = raw.clone();
            let mut p = p.clone();
            if !crate::pyfmt::truthy(cur.get("off_v1")) {
                cur.insert("levels".into(), Value::Object(alert_levels_cfg(&raw)?));
                cur.insert("off_v1".into(), json!(true));
            }
            if !crate::pyfmt::truthy(cur.get("on_v2")) {
                cur.insert("levels".into(), Value::Object(alert_levels_cfg(&raw)?));
                cur.insert("on_v2".into(), json!(true));
            }
            if let Some(pl) = p.shift_remove("levels") {
                let mut lv = sub(&cur, "levels")?;
                match pl {
                    Value::Null => {}
                    Value::Object(m) => {
                        for (k, v) in m {
                            if crate::alerts::CATEGORIES.iter().any(|c| c.0 == k) && v.as_str().map(|x| ["urgent", "high", "normal", "quiet", "off"].contains(&x)).unwrap_or(false) {
                                lv.insert(k, v);
                            }
                        }
                    }
                    v if !crate::pyfmt::truthy(Some(&v)) => {}
                    _ => return None,
                }
                cur.insert("levels".into(), Value::Object(lv));
            }
            upd(&mut cur, &p);
            Some(json!({"alerts": cur}))
        }
        _ => None,
    }
}

// ── 알림방 (services/rooms.py extras · routes · save_routes · save_extras · set_chat) ──

const ROOM_NAMES: [&str; 5] = ["reason", "tv", "journal", "live", "flow"];

pub(crate) fn extras(st: &Value) -> Option<Vec<(String, String, String)>> {
    let a = match st.get("rooms_extra") {
        None | Some(Value::Null) => vec![],
        Some(v) if !crate::pyfmt::truthy(Some(v)) => vec![],
        Some(Value::Array(a)) => a.clone(),
        Some(Value::String(_)) => vec![],              // 글자를 한 글자씩 돌면 사전이 없음 → 빈 목록
        Some(Value::Object(m)) => m.keys().map(|k| json!(k)).collect(),
        Some(_) => return None,
    };
    let mut out = vec![];
    for x in a {
        let Value::Object(m) = x else { continue };
        let key = match m.get("key") { Some(v) if crate::pyfmt::truthy(Some(v)) => pystr(v)?, _ => String::new() };
        let name = match m.get("name") { Some(v) if crate::pyfmt::truthy(Some(v)) => pystr(v)?, _ => String::new() };
        if key.starts_with('x') && !name.trim_matches(super_ws).is_empty() {
            let chat = match m.get("chat") { Some(v) if crate::pyfmt::truthy(Some(v)) => pystr(v)?, _ => String::new() };
            out.push((key, name.trim_matches(super_ws).chars().take(20).collect(), chat.trim_matches(super_ws).to_string()));
        }
    }
    out.truncate(5);
    Some(out)
}

fn super_ws(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

pub(crate) fn routes(st: &Value) -> Option<Map<String, Value>> {
    match st.get("room_route") {
        None | Some(Value::Null) => Some(Map::new()),
        Some(v) if !crate::pyfmt::truthy(Some(v)) => Some(Map::new()),
        Some(Value::Object(m)) => {
            let mut o = Map::new();
            for (k, v) in m {
                o.insert(k.clone(), json!(pystr(v)?));
            }
            Some(o)
        }
        Some(_) => Some(Map::new()),
    }
}

fn routes_patch(st: &Value, p: &Map<String, Value>) -> Option<Value> {
    let mut cur = routes(st)?;
    let mut keys: Vec<String> = ROOM_NAMES.iter().map(|x| x.to_string()).collect();
    keys.extend(extras(st)?.into_iter().map(|x| x.0));
    keys.push("main".into());
    for (k, v) in p {
        match v {
            Value::Null => { cur.shift_remove(k); }
            Value::String(x) if x.is_empty() || x == "default" => { cur.shift_remove(k); }
            Value::String(x) if keys.contains(x) => { cur.insert(k.clone(), v.clone()); }
            Value::Array(_) | Value::Object(_) => return None,       // 해시 안 됨 → TypeError
            _ => {}
        }
    }
    Some(json!({"room_route": cur}))
}

fn extras_value(xs: &[(String, String, String)]) -> Value {
    Value::Array(xs.iter().take(5).map(|(k, n, c)| json!({"key": k, "name": n, "chat": c})).collect())
}

fn upd_save(data: &Path, patch: &Value) -> Result<(), Saved> {
    match crate::settings::update(data, patch, false, None) {
        Ok(_) => Ok(()),
        Err(crate::settings::E::Bad(m)) => Err(Saved::Bad(m)),
        Err(_) => Err(Saved::Py),
    }
}

fn rooms_local(data: &Path, module: &str, body: &Value) -> Saved {
    let Ok(st) = crate::settings::get(data) else { return Saved::Py };
    let txt = |k: &str| -> Option<String> { match body.get(k) { Some(v) if crate::pyfmt::truthy(Some(v)) => pystr(v), _ => Some(String::new()) } };
    match module {
        "room_route" => {
            let Some(Value::Object(p)) = body.get("patch") else { return Saved::Py };
            let Some(patch) = routes_patch(&st, p) else { return Saved::Py };
            match upd_save(data, &patch) { Ok(()) => Saved::Ok(json!({"ok": true})), Err(e) => e }
        }
        "rooms_add" => {
            let (Some(name), Some(v)) = (txt("name"), txt("chat")) else { return Saved::Py };
            let name: String = name.chars().take(20).collect();
            let Some(mut xs) = extras(&st) else { return Saved::Py };
            if let Some(h) = xs.iter_mut().find(|x| x.1 == name) {
                h.2 = v;
            } else {
                if xs.len() >= 5 {
                    return Saved::Ok(json!({"ok": false, "error": "❌ 내 방은 5개까지예요. /알림방 지우기 이름"}));
                }
                let mut n = 1;
                while xs.iter().any(|x| x.0 == format!("x{n}")) {
                    n += 1;
                }
                xs.push((format!("x{n}"), name, v));
            }
            match upd_save(data, &json!({"rooms_extra": extras_value(&xs)})) { Ok(()) => Saved::Ok(json!({"ok": true})), Err(e) => e }
        }
        "rooms_del" => {
            let Some(name) = txt("name") else { return Saved::Py };
            let Some(xs) = extras(&st) else { return Saved::Py };
            let gone: Vec<String> = xs.iter().filter(|x| x.1 == name).map(|x| x.0.clone()).collect();
            if gone.is_empty() {
                return Saved::Ok(json!({"ok": false, "error": format!("❌ '{name}' 방이 없어요")}));
            }
            let keep: Vec<_> = xs.into_iter().filter(|x| !gone.contains(&x.0)).collect();
            if let Err(e) = upd_save(data, &json!({"rooms_extra": extras_value(&keep)})) {
                return e;
            }
            let Ok(st2) = crate::settings::get(data) else { return Saved::Py };
            let Some(r) = routes(&st2) else { return Saved::Py };
            let p: Map<String, Value> = r.into_iter().filter(|(_, v)| v.as_str().map(|x| gone.iter().any(|g| g == x)).unwrap_or(false)).map(|(k, _)| (k, Value::Null)).collect();
            let Some(patch) = routes_patch(&st2, &p) else { return Saved::Py };
            match upd_save(data, &patch) { Ok(()) => Saved::Ok(json!({"ok": true})), Err(e) => e }
        }
        "room_chat" => {
            let (Some(name), Some(v)) = (txt("name"), txt("chat")) else { return Saved::Py };
            if !ROOM_NAMES.contains(&name.as_str()) {
                return Saved::Py;                      // Python 422
            }
            let patch = if name == "reason" {
                let Some(mut cur) = sect(&st, "reason_room") else { return Saved::Py };
                cur.insert("chat_id".into(), json!(v));
                json!({"reason_room": cur})
            } else {
                let Some(mut cur) = sect(&st, "rooms") else { return Saved::Py };
                cur.insert(name, json!(v));
                json!({"rooms": cur})
            };
            match upd_save(data, &patch) { Ok(()) => Saved::Ok(json!({"ok": true})), Err(e) => e }
        }
        _ => Saved::Py,
    }
}

pub enum Saved {
    Ok(Value),
    #[allow(dead_code)]
    Bad(String),       // 확인 규칙에 걸림 (Python 이면 500)
    Py,                // Python 에게
}

/// body = {mod, patch} (/internal/save 와 같은 모양)
pub fn local(data: &Path, body: &Value) -> Saved {
    if data.join("rust_save.off").exists() {
        return Saved::Py;
    }
    let Some(module) = body.get("mod").and_then(|v| v.as_str()) else { return Saved::Py };
    if ["room_route", "rooms_add", "rooms_del", "room_chat"].contains(&module) {
        return rooms_local(data, module, body);
    }
    let Some(Value::Object(p)) = body.get("patch") else { return Saved::Py };
    let Ok(st) = crate::settings::get(data) else { return Saved::Py };
    if module == "countertrend" {
        return if countertrend_save(data, p).is_some() { Saved::Ok(json!({"ok": true})) } else { Saved::Py };
    }
    let Some(patch) = patch_for(&st, module, p).or_else(|| patch_for2(&st, module, p)) else { return Saved::Py };
    match crate::settings::update(data, &patch, false, None) {
        Ok(_) => Saved::Ok(json!({"ok": true})),
        Err(crate::settings::E::Bad(m)) => Saved::Bad(m),
        Err(_) => Saved::Py,
    }
}

/// 시험용 - 저장하지 않고 결과 전체 (update_settings 결과와 비교)
pub fn dry(data: &Path, body: &Value) -> Value {
    let (Some(module), Some(Value::Object(p))) = (body.get("mod").and_then(|v| v.as_str()), body.get("patch")) else { return json!({"py": true}) };
    let Ok(st) = crate::settings::get(data) else { return json!({"py": true}) };
    let Some(patch) = patch_for(&st, module, p).or_else(|| patch_for2(&st, module, p)) else { return json!({"py": true}) };
    match crate::settings::update(data, &patch, true, None) {
        Ok(v) => json!({"settings": v}),
        Err(crate::settings::E::Bad(m)) => json!({"bad": m}),
        Err(_) => json!({"py": true}),
    }
}
