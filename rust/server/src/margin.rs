//! 📊 /증거금 보기 (services/margin_alert.py cmd 의 글) - 알림 단계 · 증거금 잠금 · 계좌마다 지금 사용률

use crate::pyfmt::{g, truthy};
use serde_json::Value;

fn b(v: Option<&Value>, d: bool) -> bool {
    match v { Some(x) => truthy(Some(x)), None => d }
}

/// (켜짐, 지침 전체 켜짐, 단계) - 애매하면 None
fn alert_cfg(st: &Value) -> Option<(bool, bool, Vec<f64>)> {
    let gd = match st.get("guidelines") { Some(Value::Object(_)) => st["guidelines"].clone(), Some(v) if !truthy(Some(v)) => Value::Null, None => Value::Null, _ => return None };
    let rules = match gd.get("rules") { Some(Value::Object(_)) => gd["rules"].clone(), Some(v) if !truthy(Some(v)) => Value::Null, None => Value::Null, _ => return None };
    let r = match rules.get("margin_use") { Some(Value::Object(_)) => rules["margin_use"].clone(), Some(v) if !truthy(Some(v)) => Value::Null, None => Value::Null, _ => return None };
    let src: Vec<Value> = match r.get("levels") {
        Some(Value::Array(a)) if !a.is_empty() => a.clone(),
        Some(v) if truthy(Some(v)) => return None,
        _ => vec![10.into(), 20.into(), 30.into()],
    };
    let mut lv: Vec<f64> = vec![];
    for v in &src {
        match crate::pyfmt::float(v)? {
            Ok(f) if f > 0.0 && f <= 100.0 => if !lv.contains(&f) { lv.push(f) },
            _ => {}
        }
    }
    lv.sort_by(|a, b| a.partial_cmp(b).unwrap());
    lv.truncate(6);
    if lv.is_empty() {
        lv = vec![10.0, 20.0, 30.0];
    }
    let all_on = b(gd.get("enabled"), true);
    Some((b(r.get("enabled"), true) && all_on, all_on, lv))
}

fn lock_cfg(st: &Value) -> Option<(bool, f64)> {
    let raw = match st.get("margin_lock") { Some(Value::Object(_)) => st["margin_lock"].clone(), Some(v) if !truthy(Some(v)) => Value::Null, None => Value::Null, _ => return None };
    let pct = match raw.get("pct") {
        None => 20.0,
        Some(v) => match crate::pyfmt::float(v)? { Ok(x) => x.clamp(1.0, 100.0), Err(()) => 20.0 },
    };
    let lock_on = match st.get("lock") { Some(Value::Object(o)) => b(o.get("enabled"), true), _ => true };
    Some((b(raw.get("enabled"), false) && lock_on, pct))
}

pub async fn view(st: &Value, data: &std::path::Path, http: &reqwest::Client) -> Option<String> {
    let (en, all_on, lv) = alert_cfg(st)?;
    let (men, pct) = lock_cfg(st)?;
    let on = |x: bool| if x { "켜짐" } else { "꺼짐" };
    let mut lines = vec![
        format!("📊 증거금 사용률 알림 <b>{}</b> · {} 넘으면 알림{}", on(en), lv.iter().map(|v| format!("{}%", g(*v))).collect::<Vec<_>>().join(" · "),
                if all_on { "" } else { " (지침 알림 전체가 꺼져 있어 안 옴 - 관리 화면 지침 탭)" }),
        format!("🔒 증거금 잠금 <b>{}</b> · {}% 넘으면 추가 진입 막음 ({}% 아래로 내려가면 저절로 풀림)", on(men), g(pct), g(pct - 2.0)),
    ];
    let dbp = data.join("traderos.db");
    let accs: Vec<(i64, String)> = tokio::task::spawn_blocking(move || -> Option<Vec<(i64, String)>> {
        let c = rusqlite::Connection::open_with_flags(&dbp, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        let mut q = c.prepare("SELECT id, account_number FROM accounts WHERE lock_enabled = 1 ORDER BY id").ok()?;
        let rows = q.query_map([], |r| {
            let n: rusqlite::types::Value = r.get(1)?;
            Ok((r.get::<_, i64>(0)?, match n { rusqlite::types::Value::Integer(i) => i.to_string(), rusqlite::types::Value::Text(t) => t, _ => String::new() }))
        }).ok()?;
        rows.collect::<Result<Vec<_>, _>>().ok()
    }).await.ok()??;
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;");
    for (id, num) in accs {
        let url = format!("http://127.0.0.1:{}/account-info", crate::WORKER_PORT_BASE + id);
        let got = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let r = http.get(&url).send().await.ok()?;
            if !r.status().is_success() {
                return None;
            }
            r.json::<Value>().await.ok()
        }).await.ok().flatten();
        match got {
            Some(info) if info.is_object() => {
                let f = |k: &str| match info.get(k) { Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0), _ => 0.0 };
                let (eq, used) = (f("equity"), f("margin"));
                let u = if eq > 0.0 { used / eq * 100.0 } else { 0.0 };
                lines.push(format!("{}: 지금 {:.1}%", esc(&num), u));
            }
            _ => lines.push(format!("{}: MT5 연결 안 됨", esc(&num))),
        }
    }
    lines.push("<i>바꾸기: /증거금 알림 10 20 30 · /증거금 알림 끄기 · 켜기\n/증거금 잠금 20 · /증거금 잠금 끄기 · 켜기</i>".into());
    Some(lines.join("\n"))
}
