//! 🦀 작은 읽기 주소들 (Python 과 같은 답 · 조금이라도 애매하면 Err → Python 이 답함)
//!   GET /lock/loss-events   일일 손실 한도 기록 (data/loss_limit/<계좌id>.events.jsonl · services/loss_limit.py events)
//!   GET /trade-notes/sources  근거 복사할 최근 거래 (services/reason_copy.py sources)

use rusqlite::{params_from_iter, types::Value as Sql, Connection};
use serde_json::{json, Value};

/// "2026-12-23T10:00:00[.ffffff](+09:00|Z)" → UTC 마이크로초 (Python fromisoformat 이 읽는 흔한 모양만 · 시간대 없으면 None)
pub fn parse_iso_aware(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r).filter(|x| x.bytes().all(|c| c.is_ascii_digit())).and_then(|x| x.parse::<i64>().ok());
    let (y, mo, d, h, mi, se) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 59 {
        return None;
    }
    let mut i = 19;
    let mut us = 0i64;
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
        us = f.parse::<i64>().ok()? * if f.len() == 3 { 1000 } else { 1 };
        i = e;
    }
    let off = match &s[i..] {
        "Z" => 0,
        t if t.len() == 6 && (t.starts_with('+') || t.starts_with('-')) && &t[3..4] == ":" => {
            let oh = t[1..3].parse::<i64>().ok()?;
            let om = t[4..6].parse::<i64>().ok()?;
            let v = (oh * 60 + om) * 60_000_000;
            if t.starts_with('-') { -v } else { v }
        }
        _ => return None,
    };
    Some(crate::lock::days_from_civil(y, mo, d) * 86_400_000_000 + h * 3_600_000_000 + mi * 60_000_000 + se * 1_000_000 + us - off)
}

pub fn loss_events(data: &std::path::Path, account_id: i64, year: i64, month: i64) -> Result<Value, String> {
    if !(1..=12).contains(&month) || !(2..=9998).contains(&year) {
        return Err("year · month 가 이상해요".into());
    }
    let day = 86_400_000_000i64;
    let kst = 9 * 3_600_000_000i64;
    let start = crate::lock::days_from_civil(year, month, 1) * day - kst - day;
    let (ny, nm) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    let end = crate::lock::days_from_civil(ny, nm, 1) * day - kst + day;
    let p = data.join("loss_limit").join(format!("{account_id}.events.jsonl"));
    let text = match std::fs::read(&p) {
        Ok(b) => String::from_utf8(b).map_err(|_| "기록 글자를 못 읽음".to_string())?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(json!([])),
        Err(e) => return Err(format!("기록을 못 읽음: {e}")),
    };
    let mut out = Vec::new();
    for line in text.split_inclusive('\n') {
        if line.trim().is_empty() {
            continue;
        }
        let r: Value = serde_json::from_str(line).map_err(|_| "읽을 수 없는 줄 - Python 이 답함".to_string())?;
        let Value::Object(o) = &r else { return Err("모양이 이상한 줄".into()) };
        let Some(t) = o.get("t") else { continue };
        let Some(t) = t.as_str().and_then(parse_iso_aware) else { return Err("시각 모양이 이상한 줄".into()) };
        if start <= t && t < end {
            out.push(r);
        }
    }
    Ok(Value::Array(out))
}

fn types_of(kind: Option<&str>) -> (Vec<&'static str>, Vec<&'static str>) {
    match kind {
        Some("o") => (vec!["entry"], vec!["entry_reason"]),
        Some("c") => (vec!["exit", "loss"], vec!["exit_reason", "loss_reason"]),
        _ => (vec!["entry", "exit", "loss"], vec!["entry_reason", "exit_reason", "loss_reason"]),
    }
}

/// reason_copy.sources 와 같은 일 - SQL 모양도 SQLAlchemy 가 만드는 것과 같게 (같은 진입 시각일 때 순서가 같도록)
pub fn sources(c: &Connection, kind: Option<&str>, exclude: &[i64], limit: i64) -> rusqlite::Result<Value> {
    let (types, fields) = types_of(kind);
    let mut args: Vec<Sql> = types.iter().map(|t| Sql::Text(t.to_string())).collect();
    let noted = fields.iter().map(|f| format!("(trade_notes.{f} IS NOT NULL AND trade_notes.{f} != ?)")).collect::<Vec<_>>().join(" OR ");
    args.extend(fields.iter().map(|_| Sql::Text(String::new())));
    let mut sql = format!(
        "SELECT trades.id, trades.symbol, trades.position, trades.open_time, trades.close_time FROM trades \
         WHERE (trades.id IN (SELECT trade_tag_map.trade_id FROM trade_tag_map JOIN trade_tags ON trade_tags.id = trade_tag_map.tag_id \
         WHERE trade_tags.type IN ({}) AND trade_tag_map.auto IS NULL) OR trades.id IN (SELECT trade_notes.trade_id FROM trade_notes WHERE {noted}))",
        vec!["?"; types.len()].join(", ")
    );
    if !exclude.is_empty() {
        sql += &format!(" AND (trades.id NOT IN ({}))", vec!["?"; exclude.len()].join(", "));
        args.extend(exclude.iter().map(|x| Sql::Integer(*x)));
    }
    sql += " ORDER BY trades.open_time DESC LIMIT ? OFFSET ?";
    args.push(Sql::Integer(limit * 6));
    args.push(Sql::Integer(0));
    let mut st = c.prepare(&sql)?;
    let trades: Vec<(i64, Option<String>, Option<String>, Option<String>, Option<String>)> =
        st.query_map(params_from_iter(args), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<rusqlite::Result<_>>()?;
    if trades.is_empty() {
        return Ok(json!([]));
    }
    let ids: Vec<i64> = trades.iter().map(|t| t.0).collect();
    let q = vec!["?"; ids.len()].join(", ");
    let mut maps: Vec<(i64, i64, Option<String>, String)> = Vec::new();
    {
        let mut st = c.prepare(&format!(
            "SELECT trade_tag_map.trade_id, trade_tags.id, trade_tags.name, trade_tags.type FROM trade_tag_map JOIN trade_tags ON trade_tags.id = trade_tag_map.tag_id \
             WHERE trade_tag_map.trade_id IN ({q}) AND trade_tag_map.auto IS NULL"
        ))?;
        for r in st.query_map(params_from_iter(ids.iter()), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))? {
            maps.push(r?);
        }
    }
    let mut notes: std::collections::HashMap<i64, [Option<String>; 3]> = std::collections::HashMap::new();
    {
        let mut st = c.prepare(&format!("SELECT trade_id, entry_reason, exit_reason, loss_reason FROM trade_notes WHERE trade_notes.trade_id IN ({q})"))?;
        for r in st.query_map(params_from_iter(ids.iter()), |r| Ok((r.get::<_, i64>(0)?, [r.get(1)?, r.get(2)?, r.get(3)?])))? {
            let (tid, v) = r?;
            notes.insert(tid, v);
        }
    }
    let mut out = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (id, sym, pos, ot, ct) in trades {
        let mut tg = serde_json::Map::new();
        for x in ["entry", "exit", "loss"] {
            tg.insert(x.into(), Value::Array(maps.iter().filter(|m| m.0 == id && m.3 == x).map(|m| json!({"id": m.1, "name": m.2})).collect()));
        }
        let n = notes.get(&id);
        let txt = |i: usize| n.and_then(|v| v[i].clone()).unwrap_or_default();
        let tx = [txt(0), txt(1), txt(2)];
        let fi = |f: &str| match f { "entry_reason" => 0, "exit_reason" => 1, _ => 2 };
        let sig = json!([sym, types.iter().map(|x| json!([x, tg[*x].as_array().unwrap().iter().map(|g| g["id"].clone()).collect::<Vec<_>>()])).collect::<Vec<_>>(),
                         fields.iter().map(|f| tx[fi(f)].clone()).collect::<Vec<_>>()]).to_string();
        if seen.contains(&sig) {
            continue;
        }
        seen.push(sig);
        out.push(json!({"id": id, "symbol": sym, "position": pos, "open_time": crate::iso_utc_pub(ot), "close_time": crate::iso_utc_pub(ct),
                        "tags": tg, "entry_reason": tx[0], "exit_reason": tx[1], "loss_reason": tx[2]}));
        if out.len() as i64 >= limit {
            break;
        }
    }
    Ok(Value::Array(out))
}
