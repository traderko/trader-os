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

/// Err(true) = 계좌 없음 · Err(false)=입력 이상 → 둘 다 Python 이 답하게 (오류 응답)
pub fn list(c: &Connection, year: i64, month: i64, number: i64) -> rusqlite::Result<Result<Value, String>> {
    if !(1..=12).contains(&month) || !(1..=9998).contains(&year) {
        return Ok(Err("year · month 가 이상해요".into()));
    }
    let acc = c.query_row(
        "SELECT a.id, a.account_number, a.broker_id, b.id, b.name, b.server FROM accounts a LEFT JOIN brokers b ON b.id = a.broker_id WHERE a.account_number = ?",
        [number.to_string()],
        |r| {
            let bid: Option<i64> = r.get(3)?;
            Ok((r.get::<_, i64>(0)?, json!({
                "id": r.get::<_, i64>(0)?, "account_number": r.get::<_, Option<String>>(1)?, "broker_id": r.get::<_, Option<i64>>(2)?,
                "broker": if bid.is_some() { json!({"id": bid, "name": r.get::<_, Option<String>>(4)?, "server": r.get::<_, Option<String>>(5)?}) } else { Value::Null },
            })))
        },
    );
    let (aid, acc_json) = match acc {
        Ok(v) => v,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(Err(format!("account not found: {number}"))),
        Err(e) => return Err(e),
    };
    let (ny, nm) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    let mut st = c.prepare(
        "SELECT id, ticket, symbol, position, magic, group_id, sl, tp, close_reason, balance_before, loss_aversion, volume, price_open, price_close, profit, commission, open_time, close_time, account_id
         FROM trades WHERE open_time >= ? AND open_time < ? AND account_id = ? ORDER BY open_time, id",
    )?;
    let f = |r: &rusqlite::Row, i: usize| -> rusqlite::Result<Value> {
        Ok(match r.get_ref(i)? {
            rusqlite::types::ValueRef::Null => Value::Null,
            rusqlite::types::ValueRef::Integer(n) => json!(n as f64),
            rusqlite::types::ValueRef::Real(x) => json!(x),
            _ => Value::Null,
        })
    };
    let mut out: Vec<Value> = st
        .query_map(rusqlite::params![month_start_utc(year, month), month_start_utc(ny, nm), aid], |r| {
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
        t["account"] = acc_json.clone();
        t["note"] = notes.remove(&id).unwrap_or(Value::Null);
        t["images"] = Value::Array(images.remove(&id).unwrap_or_default());
        t["tags"] = Value::Array(tags.remove(&id).unwrap_or_default());
    }
    Ok(Ok(Value::Array(out)))
}
