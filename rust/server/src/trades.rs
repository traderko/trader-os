//! 📒 거래 목록 - GET /trades?year&month&account_number (api/trade.py get_trades · _trade_json 과 같은 답)
//!   한 달(한국 시간) 동안 진입한 거래 + 계좌 · 브로커 · 메모 · 사진 · 근거 - DB 읽기만
//!   목록 순서도 Python 과 같게: 거래는 진입 시각 → id, 사진 · 근거는 저장된 순서(id)

use std::collections::HashMap;

use rusqlite::{params_from_iter, Connection};
use serde_json::{json, Value};

/// 그 달 1일 00:00 (한국 시간) 을 DB 에 저장된 UTC 글자 모양으로 (SQLAlchemy 가 비교할 때 쓰는 모양과 같게)
fn month_start_utc(year: i64, month: i64) -> String {
    let days = crate::lock::days_from_civil(year, month, 1);
    let secs = days * 86_400 - 9 * 3600;
    let iso = crate::utc_iso(secs); // "YYYY-MM-DDTHH:MM:SSZ"
    format!("{}.000000", iso.trim_end_matches('Z').replace('T', " "))
}

fn ids_in(n: usize) -> String {
    vec!["?"; n].join(",")
}

const ACC_SQL: &str = "SELECT a.id, a.account_number, a.broker_id, b.id, b.name, b.server FROM accounts a LEFT JOIN brokers b ON b.id = a.broker_id";

fn acc_row(r: &rusqlite::Row) -> rusqlite::Result<(i64, Value)> {
    let bid: Option<i64> = r.get(3)?;
    Ok((r.get::<_, i64>(0)?, json!({
        "id": r.get::<_, i64>(0)?, "account_number": r.get::<_, Option<String>>(1)?, "broker_id": r.get::<_, Option<i64>>(2)?,
        "broker": if bid.is_some() { json!({"id": bid, "name": r.get::<_, Option<String>>(4)?, "server": r.get::<_, Option<String>>(5)?}) } else { Value::Null },
    })))
}

/// 계좌번호 → (id, 계좌 json) · 없으면 None
fn account(c: &Connection, number: i64) -> rusqlite::Result<Option<(i64, Value)>> {
    match c.query_row(&format!("{ACC_SQL} WHERE a.account_number = ?"), [number.to_string()], acc_row) {
        Ok(v) => Ok(Some(v)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e),
    }
}

/// 📒 GET /trades - 그 달 (한 계좌). Err = 계좌 없음 · 입력 이상 → Python 이 답하게
pub fn list(c: &Connection, year: i64, month: i64, number: i64) -> rusqlite::Result<Result<Value, String>> {
    if !(1..=12).contains(&month) || !(1..=9998).contains(&year) {
        return Ok(Err("year · month 가 이상해요".into()));
    }
    let Some((aid, _)) = account(c, number)? else { return Ok(Err(format!("account not found: {number}"))) };
    let (ny, nm) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    query(c, &month_start_utc(year, month), &month_start_utc(ny, nm), Some(aid)).map(Ok)
}

/// 📒 GET /trades/annual - 한 해 (is_all 이면 모든 계좌 · api/trade.py get_annual_trades)
pub fn annual(c: &Connection, year: i64, all: bool, number: i64) -> rusqlite::Result<Result<Value, String>> {
    if !(1..=9998).contains(&year) {
        return Ok(Err("year 가 이상해요".into()));
    }
    let aid = if all {
        None
    } else {
        match account(c, number)? {
            Some((id, _)) => Some(id),
            None => return Ok(Err(format!("account not found: {number}"))),
        }
    };
    query(c, &month_start_utc(year, 1), &month_start_utc(year + 1, 1), aid).map(Ok)
}

fn query(c: &Connection, start: &str, end: &str, aid: Option<i64>) -> rusqlite::Result<Value> {
    let w = format!("open_time >= ?1 AND open_time < ?2 {}", if aid.is_some() { "AND account_id = ?3" } else { "" });
    let mut args = vec![rusqlite::types::Value::Text(start.into()), rusqlite::types::Value::Text(end.into())];
    if let Some(a) = aid {
        args.push(rusqlite::types::Value::Integer(a));
    }
    query_where(c, &w, args)
}

/// 📒 GET /trades/{id} - 거래 하나 (없으면 None → 404)
pub fn one(c: &Connection, id: i64) -> rusqlite::Result<Option<Value>> {
    let v = query_where(c, "id = ?1", vec![rusqlite::types::Value::Integer(id)])?;
    Ok(v.as_array().and_then(|a| a.first().cloned()))
}

fn query_where(c: &Connection, where_sql: &str, args: Vec<rusqlite::types::Value>) -> rusqlite::Result<Value> {
    let mut accs: HashMap<i64, Value> = HashMap::new();
    {
        let mut st = c.prepare(ACC_SQL)?;
        for row in st.query_map([], acc_row)? {
            let (id, v) = row?;
            accs.insert(id, v);
        }
    }
    let mut st = c.prepare(&format!(
        "SELECT id, ticket, symbol, position, magic, group_id, sl, tp, close_reason, balance_before, loss_aversion, volume, price_open, price_close, profit, commission, open_time, close_time, account_id
         FROM trades WHERE {where_sql} ORDER BY open_time, id"
    ))?;
    let f = |r: &rusqlite::Row, i: usize| -> rusqlite::Result<Value> {
        Ok(match r.get_ref(i)? {
            rusqlite::types::ValueRef::Null => Value::Null,
            rusqlite::types::ValueRef::Integer(n) => json!(n as f64),
            rusqlite::types::ValueRef::Real(x) => json!(x),
            _ => Value::Null,
        })
    };
    let mut out: Vec<Value> = st
        .query_map(rusqlite::params_from_iter(args), |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?, "ticket": r.get::<_, Option<i64>>(1)?, "symbol": r.get::<_, Option<String>>(2)?,
                "position": r.get::<_, Option<String>>(3)?, "magic": r.get::<_, Option<i64>>(4)?, "group_id": r.get::<_, Option<i64>>(5)?,
                "sl": f(r, 6)?, "tp": f(r, 7)?, "close_reason": r.get::<_, Option<String>>(8)?, "balance_before": f(r, 9)?,
                "loss_aversion": r.get::<_, Option<String>>(10)?, "volume": f(r, 11)?, "price_open": f(r, 12)?, "price_close": f(r, 13)?,
                "profit": f(r, 14)?, "commission": f(r, 15)?,
                "open_time": crate::iso_utc_pub(r.get::<_, Option<String>>(16)?), "close_time": crate::iso_utc_pub(r.get::<_, Option<String>>(17)?),
                "account_id": r.get::<_, Option<i64>>(18)?,
            }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let ids: Vec<i64> = out.iter().map(|t| t["id"].as_i64().unwrap()).collect();
    let mut notes: HashMap<i64, Value> = HashMap::new();
    let mut images: HashMap<i64, Vec<Value>> = HashMap::new();
    let mut tags: HashMap<i64, Vec<Value>> = HashMap::new();
    for chunk in ids.chunks(500) {
        let q = ids_in(chunk.len());
        let mut s1 = c.prepare(&format!("SELECT trade_id, time_frame, entry_reason, exit_reason, loss_reason, memo FROM trade_notes WHERE trade_id IN ({q}) ORDER BY id"))?;
        for row in s1.query_map(params_from_iter(chunk), |r| Ok((r.get::<_, i64>(0)?, json!({
            "time_frame": r.get::<_, Option<i64>>(1)?, "entry_reason": r.get::<_, Option<String>>(2)?, "exit_reason": r.get::<_, Option<String>>(3)?,
            "loss_reason": r.get::<_, Option<String>>(4)?, "memo": r.get::<_, Option<String>>(5)?,
        }))))? {
            let (tid, n) = row?;
            notes.entry(tid).or_insert(n);
        }
        let mut s2 = c.prepare(&format!("SELECT trade_id, id, file_path FROM trade_images WHERE trade_id IN ({q}) ORDER BY id"))?;
        for row in s2.query_map(params_from_iter(chunk), |r| Ok((r.get::<_, i64>(0)?, json!({"id": r.get::<_, i64>(1)?, "file_path": r.get::<_, Option<String>>(2)?}))))? {
            let (tid, v) = row?;
            images.entry(tid).or_default().push(v);
        }
        let mut s3 = c.prepare(&format!(
            "SELECT m.trade_id, g.id, g.name, g.type, m.auto FROM trade_tag_map m JOIN trade_tags g ON g.id = m.tag_id WHERE m.trade_id IN ({q}) ORDER BY m.id"
        ))?;
        for row in s3.query_map(params_from_iter(chunk), |r| {
            let mut v = json!({"id": r.get::<_, i64>(1)?, "name": r.get::<_, Option<String>>(2)?, "type": r.get::<_, Option<String>>(3)?});
            if r.get::<_, Option<i64>>(4)?.unwrap_or(0) != 0 {
                v["auto"] = json!(true);
            }
            Ok((r.get::<_, i64>(0)?, v))
        })? {
            let (tid, v) = row?;
            tags.entry(tid).or_default().push(v);
        }
    }
    for t in out.iter_mut() {
        let id = t["id"].as_i64().unwrap();
        t["account"] = t["account_id"].as_i64().and_then(|a| accs.get(&a).cloned()).unwrap_or(Value::Null);
        t["note"] = notes.remove(&id).unwrap_or(Value::Null);
        t["images"] = Value::Array(images.remove(&id).unwrap_or_default());
        t["tags"] = Value::Array(tags.remove(&id).unwrap_or_default());
    }
    Ok(Value::Array(out))
}

/// 📒 GET /trades/balance-before - 저장된 잔고만으로 끝나는 경우만 (api/trade.py get_balance_before 앞부분과 같음)
///   그 달(진입 기준) 청산 거래가 없으면 {"balances": {}, "source": null}
///   모두 저장돼 있으면 {"balances": {id: 잔고}, "source": "stored"}
///   빈 게 하나라도 있으면 Ok(None) → Python 이 (MT5 로 채우기 시작 · 평가금 기록) 답함
pub fn balance_before(c: &Connection, year: i64, month: i64, number: i64, partial: bool) -> rusqlite::Result<Result<Option<Value>, String>> {
    if !(1..=12).contains(&month) || !(1..=9998).contains(&year) {
        return Ok(Err("year · month 가 이상해요".into()));
    }
    let aid = match c.query_row("SELECT id FROM accounts WHERE account_number = ?", [number.to_string()], |r| r.get::<_, i64>(0)) {
        Ok(v) => v,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(Err(format!("account not found: {number}"))),
        Err(e) => return Err(e),
    };
    let (ny, nm) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    let start = crate::lock::days_from_civil(year, month, 1) * 86_400_000_000 - 9 * 3_600_000_000;
    let end = crate::lock::days_from_civil(ny, nm, 1) * 86_400_000_000 - 9 * 3_600_000_000;
    let mut st = c.prepare(
        "SELECT id, open_time, balance_before FROM trades WHERE account_id = ? AND close_time IS NOT NULL AND close_time >= ? ORDER BY close_time, ticket",
    )?;
    let rows: Vec<(i64, Option<String>, Option<f64>)> = st
        .query_map(rusqlite::params![aid, month_start_utc(year, month)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut want = 0usize;
    let mut missing = 0usize;
    let mut stored = serde_json::Map::new();
    for (id, ot, bal) in rows {
        // 진입 시각을 Python 처럼 시각으로 비교 (글자 모양이 달라도) - 못 읽으면 Python 에게
        let Some(ot) = ot else { continue };
        let Some(t) = crate::lock::parse_kst(&ot).map(|x| x + 9 * 3_600_000_000) else {
            if partial { missing += 1; continue; }
            return Ok(Ok(None));
        };
        if !(start <= t && t < end) {
            continue;
        }
        want += 1;
        match bal {
            Some(b) if b != 0.0 => {
                stored.insert(id.to_string(), json!(b));
            }
            _ if partial => missing += 1,
            _ => return Ok(Ok(None)),
        }
    }
    if want == 0 {
        return Ok(Ok(Some(json!({"balances": {}, "source": null}))));
    }
    if partial && missing > 0 {
        // 🦀 Python 없이 - 빈 것은 뒤에서 채우는 중 (src/tb.rs kick) · 웹이 잠시 뒤 다시 물어봄
        return Ok(Ok(Some(json!({"balances": stored, "source": if stored.is_empty() { Value::Null } else { json!("stored") }, "pending": true, "account_id": aid}))));
    }
    Ok(Ok(Some(json!({"balances": stored, "source": "stored"}))))
}
