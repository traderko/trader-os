//! 🗄 DB 준비 - db/boot.py (alembic · create_all · 기본 문구) 대신 Rust 가 (rusqlite_migration)
//!
//!   1) alembic 이 표시한 버전 확인 (alembic_version)
//!      - 표시가 없으면 (새 DB · 예전 DB): 모델의 표를 다 만들고(create_all 과 같은 SQL - src/db_baseline.sql) 버전을 alembic 마지막으로 표시
//!      - alembic 마지막(ALEMBIC_HEAD)이면 그대로
//!      - 그보다 앞이면 Behind → 지킴이가 예전처럼 Python(db.boot)으로 한 번 올린 뒤 다시 (src/sv.rs)
//!   2) Rust 변경 목록 (MIGRATIONS) - 어디까지 했는지는 PRAGMA user_version (1 = 시작점 · 이미 있는 표는 건드리지 않음)
//!      ⚠️ 앞으로 DB 구조 바꾸기는 alembic 말고 여기 M::up("ALTER TABLE …") 을 뒤에 더함 (alembic 은 a9d3e5f7b1c2 에서 멈춤)
//!   3) 확인 문구 기본값 (services/phrase_defaults.py seed_default_phrases 와 같음)

use rusqlite::{params, Connection, OptionalExtension};
use rusqlite_migration::{Migrations, M};
use serde_json::json;
use std::path::Path;

/// alembic 마지막 버전 (alembic/versions 의 머리) - 이 뒤로는 Rust 변경 목록
pub const ALEMBIC_HEAD: &str = "a9d3e5f7b1c2";

/// 1 = 시작점 (create_all 과 같은 표 · 색인 - 있으면 그대로)
fn migrations() -> Migrations<'static> {
    Migrations::new(vec![
        M::up(include_str!("db_baseline.sql")),
        // 2 부터 여기에 (예: M::up("ALTER TABLE trades ADD COLUMN memo2 VARCHAR;"))
    ])
}

pub enum Boot {
    Ok(String),
    /// alembic 버전이 마지막보다 앞 (Python 으로 한 번 올려야 함)
    Behind(String),
    Err(String),
}

fn alembic_version(c: &Connection) -> rusqlite::Result<Option<String>> {
    let has: bool = c.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'alembic_version'", [], |r| r.get::<_, i64>(0))? > 0;
    if !has {
        return Ok(None);
    }
    c.query_row("SELECT version_num FROM alembic_version", [], |r| r.get::<_, Option<String>>(0)).optional().map(|v| v.flatten())
}

pub fn run(data: &Path) -> Boot {
    match run_inner(data) {
        Ok(b) => b,
        Err(e) => Boot::Err(e.to_string()),
    }
}

fn run_inner(data: &Path) -> Result<Boot, Box<dyn std::error::Error>> {
    let path = data.join("traderos.db");
    let mut c = Connection::open(&path)?;
    c.busy_timeout(std::time::Duration::from_secs(30))?;
    let mut said = vec![];
    // 1) alembic 버전
    match alembic_version(&c)? {
        Some(v) if v == ALEMBIC_HEAD => {}
        Some(v) => return Ok(Boot::Behind(v)),
        None => {
            let empty: bool = c.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'", [], |r| r.get::<_, i64>(0))? == 0;
            let tx = c.transaction()?;
            tx.execute_batch(include_str!("db_baseline.sql"))?;
            tx.execute_batch("CREATE TABLE IF NOT EXISTS alembic_version (\n\tversion_num VARCHAR(32) NOT NULL, \n\tCONSTRAINT alembic_version_pkc PRIMARY KEY (version_num)\n);\nDELETE FROM alembic_version;")?;
            tx.execute("INSERT INTO alembic_version (version_num) VALUES (?)", [ALEMBIC_HEAD])?;
            tx.commit()?;
            said.push(if empty { "DB를 최신 구조로 만들고 버전을 표시했습니다." } else { "기존 DB에 버전 표시가 없어 지금 구조를 최신 버전으로 표시했습니다." }.to_string());
        }
    }
    // 2) Rust 변경 목록
    let before: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    migrations().to_latest(&mut c)?;
    let after: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if after != before {
        said.push(format!("DB 구조 {before} → {after}"));
    }
    // 3) 확인 문구 기본값
    let added = seed_phrases(data, &mut c)?;
    if !added.is_empty() {
        said.push(format!("기본 확인 문구 추가: {}", added.iter().map(|(k, n)| format!("{k} {n}개")).collect::<Vec<_>>().join(" · ")));
    }
    Ok(Boot::Ok(if said.is_empty() { "그대로".into() } else { said.join(" / ") }))
}

/// services/phrase_defaults.py seed_default_phrases - 종류별로 한 번만 (settings.json seeded_phrase_types 에 남김)
fn seed_phrases(data: &Path, c: &mut Connection) -> Result<Vec<(String, usize)>, Box<dyn std::error::Error>> {
    let st = crate::settings::get(data).map_err(|_| "settings.json 을 읽지 못함")?;
    let old: Vec<String> = st.get("seeded_phrase_types").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    let mut seeded: std::collections::BTreeSet<String> = old.iter().cloned().collect();
    let defs = crate::admin::consts()["default_phrases"].as_object().cloned().unwrap_or_default();
    let mut added = vec![];
    let tx = c.transaction()?;
    for (pt, list) in &defs {
        if seeded.contains(pt) {
            continue;
        }
        let has_any = tx.query_row("SELECT id FROM trade_lock_phrases WHERE phrase_type = ? AND is_active = 1 LIMIT 1", [pt], |r| r.get::<_, i64>(0)).optional()?.is_some();
        if !has_any {
            let mut n = 0;
            for p in list.as_array().into_iter().flatten().filter_map(|x| x.as_str()) {
                let exists = tx.query_row("SELECT id FROM trade_lock_phrases WHERE phrase = ?", [p], |r| r.get::<_, i64>(0)).optional()?.is_some();
                if !exists {
                    tx.execute("INSERT INTO trade_lock_phrases (phrase, is_active, phrase_type, created_at) VALUES (?, 1, ?, CURRENT_TIMESTAMP)", params![p, pt])?;
                    n += 1;
                }
            }
            added.push((pt.clone(), n));
        }
        seeded.insert(pt.clone());
    }
    tx.commit()?;
    let now: Vec<String> = seeded.into_iter().collect();
    let mut old_sorted = old.clone();
    old_sorted.sort();
    old_sorted.dedup();
    if now != old_sorted {
        crate::settings::update(data, &json!({"seeded_phrase_types": now}), false, None).map_err(|_| "settings.json 저장 실패")?;
    }
    Ok(added.into_iter().filter(|(_, n)| *n > 0).collect())
}
