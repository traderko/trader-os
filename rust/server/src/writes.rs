//! ✏️ 저장하는 주소 (파일) - Python 과 같은 규칙 · 같은 결과. 애매하면 Err → Python 이 저장
//!   PUT /live/prefs            실시간 차트 설정 합치기 (data/ui_prefs.json · api/live_router.py prefs_put)
//!   PUT /live/drawings/{group} 추세선 바꾸기 (data/drawings.json · drawings_save)
//!   PUT /notes?book=…          노트 전체 바꾸기 (data/notes*.md · services/notes.py save)
//! 같은 내용을 두 번 저장해도 결과가 같은 것만 (Rust 가 저장한 뒤 답이 늦어 Python 이 한 번 더 저장해도 괜찮게)

use std::path::Path;

use serde_json::{json, Map, Value};

pub enum Fail {
    /// Python 이 대신 함 (애매함)
    Python(String),
    /// Python 도 같은 오류를 냄 - 그래도 Python 에게 넘김 (오류 글을 Python 것으로)
    Same(u16, String),
}

fn read_obj(p: &Path) -> Result<Map<String, Value>, Fail> {
    match std::fs::read(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(Fail::Python(format!("파일을 못 읽음: {e}"))),
        Ok(b) => match serde_json::from_slice::<Value>(&b) {
            Ok(Value::Object(m)) => Ok(m),
            Ok(_) => Ok(Map::new()),
            Err(_) => Err(Fail::Python("파일 모양이 이상함 - Python 이 덮어씀".into())),
        },
    }
}

/// tmp 에 쓰고 바꿔 넣기 (Python 과 같은 tmp 이름 · 같은 방식)
fn write_atomic(p: &Path, bytes: &[u8]) -> Result<(), Fail> {
    let tmp = p.with_file_name(format!("{}.tmp", p.file_name().and_then(|x| x.to_str()).unwrap_or("x")));
    std::fs::write(&tmp, bytes).map_err(|e| Fail::Python(format!("저장 실패: {e}")))?;
    std::fs::rename(&tmp, p).map_err(|e| Fail::Python(format!("저장 실패: {e}")))
}

/// Python json.dumps(d, ensure_ascii=False) 모양 (", " · ": ") - 값이 모두 글자일 때만
fn py_dumps_str_map(d: &Map<String, Value>) -> Option<String> {
    let mut s = String::from("{");
    for (i, (k, v)) in d.iter().enumerate() {
        let Value::String(v) = v else { return None };
        if i > 0 {
            s.push_str(", ");
        }
        s.push_str(&serde_json::to_string(k).ok()?);
        s.push_str(": ");
        s.push_str(&serde_json::to_string(v).ok()?);
    }
    s.push('}');
    Some(s)
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

pub fn prefs_put(data: &Path, body: &Value) -> Result<Value, Fail> {
    let Value::Object(body) = body else { return Err(Fail::Same(422, "JSON 객체가 아니에요".into())) };
    let set = body.get("set").cloned().unwrap_or(Value::Null);
    let set = if truthy(&set) {
        match set {
            Value::Object(m) => m,
            _ => return Err(Fail::Python("set 모양이 이상함".into())),
        }
    } else {
        Map::new()
    };
    let p = data.join("ui_prefs.json");
    let mut d = read_obj(&p)?;
    for (k, v) in set {
        if !k.starts_with("traderos.lv") || k.chars().count() > 120 {
            continue;
        }
        match v {
            Value::Null => {
                d.shift_remove(&k);
            }
            Value::String(s) if s.chars().count() <= 20000 => {
                d.insert(k, Value::String(s));
            }
            _ => {}
        }
    }
    let raw = py_dumps_str_map(&d).ok_or_else(|| Fail::Python("설정 파일에 글자가 아닌 값이 있음".into()))?;
    if raw.chars().count() > 1_000_000 {
        return Err(Fail::Same(413, "설정이 너무 많습니다".into()));
    }
    write_atomic(&p, raw.as_bytes())?;
    Ok(json!({"saved": d.len()}))
}

/// Python int(x) - 숫자만 (글자는 Python 에게)
fn py_int(v: &Value) -> Result<Option<i64>, Fail> {
    match v {
        Value::Bool(b) => Ok(Some(*b as i64)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                return Ok(Some(i));
            }
            let f = n.as_f64().unwrap_or(f64::NAN);
            if f.is_finite() && f.abs() < 9.0e15 { Ok(Some(f.trunc() as i64)) } else { Err(Fail::Python("큰 숫자".into())) }
        }
        Value::Null | Value::Array(_) | Value::Object(_) => Ok(None), // TypeError → 건너뜀
        Value::String(_) => Err(Fail::Python("글자 숫자".into())),
    }
}

fn py_float(v: &Value) -> Result<Option<f64>, Fail> {
    match v {
        Value::Bool(b) => Ok(Some(*b as i64 as f64)),
        Value::Number(n) => Ok(n.as_f64()),
        Value::Null | Value::Array(_) | Value::Object(_) => Ok(None),
        Value::String(_) => Err(Fail::Python("글자 숫자".into())),
    }
}

pub fn drawings_put(data: &Path, group: &str, body: &Value) -> Result<Value, Fail> {
    let Value::Array(items) = body else { return Err(Fail::Same(422, "목록이 아니에요".into())) };
    let mut out = Vec::new();
    for x in items.iter().take(200) {
        let Value::Object(o) = x else { continue };
        let id = match o.get("id") {
            None => String::new(),
            Some(v) if !truthy(v) => String::new(),
            Some(Value::String(s)) => s.chars().take(40).collect(),
            Some(_) => return Err(Fail::Python("id 가 글자가 아님".into())),
        };
        let (Some(t1), Some(p1), Some(t2), Some(p2)) = (o.get("t1"), o.get("p1"), o.get("t2"), o.get("p2")) else { continue };
        // Python 은 t1 → p1 → t2 → p2 순서로 바꾸다 처음 틀린 곳에서 건너뜀 - 글자가 섞이면 Python 에게
        let (Some(t1), Some(p1), Some(t2), Some(p2)) = (py_int(t1)?, py_float(p1)?, py_int(t2)?, py_float(p2)?) else { continue };
        if !p1.is_finite() || !p2.is_finite() {
            return Err(Fail::Python("숫자가 아님".into()));
        }
        out.push(json!({"id": id, "t1": t1, "p1": p1, "t2": t2, "p2": p2, "ext": o.get("ext").map(truthy).unwrap_or(false)}));
    }
    let p = data.join("drawings.json");
    let mut d = read_obj(&p)?;
    let n = out.len();
    d.insert(group.chars().take(20).collect(), Value::Array(out));
    write_atomic(&p, serde_json::to_string(&Value::Object(d)).map_err(|e| Fail::Python(e.to_string()))?.as_bytes())?;
    Ok(json!({"saved": n}))
}

/// 노트 파일 (book → 파일) · 모르는 book 은 me
pub fn note_file(book: Option<&str>) -> (&'static str, &'static str) {
    let books = [("me", "notes.md"), ("mudda", "notes_mudda.md"), ("pro", "notes_mudda_pro.md"), ("jikill", "notes_jikill.md")];
    let want = book.unwrap_or("me");
    books.iter().find(|(b, _)| *b == want).copied().unwrap_or(books[0])
}

pub fn notes_put(data: &Path, book: Option<&str>, body: &Value) -> Result<(), Fail> {
    let Some(Value::String(text)) = body.get("text") else { return Err(Fail::Same(422, "text 가 없어요".into())) };
    if !data.join("notes_jikill.md").exists() && data.join("notes.md").exists() {
        return Err(Fail::Python("노트 나누기가 필요할 수 있어요".into()));
    }
    let text: String = text.replace("\r\n", "\n").chars().take(200_000).collect();
    // Python 은 글자 파일로 써서 Windows 에서는 줄바꿈이 \r\n 으로 저장됨 - 똑같이
    let bytes = if cfg!(windows) { text.replace('\n', "\r\n") } else { text };
    let (_, file) = note_file(book);
    write_atomic(&data.join(file), bytes.as_bytes())
}

/// services/notes.py add_memo - 내 노트 맨 아래 '## 메모' 묶음에 '- 내용 (월/일)' 한 줄 (없으면 묶음을 만듦)
///   예전 노트 나누기가 필요하거나 노트 파일이 없으면(기본 글) None → Python 이
pub fn add_memo(data: &Path, line: &str) -> Option<()> {
    if !data.join("notes_jikill.md").exists() && data.join("notes.md").exists() {
        return None;
    }
    let p = data.join("notes.md");
    let raw = String::from_utf8(std::fs::read(&p).ok()?).ok()?.replace("\r\n", "\n").replace('\r', "\n");
    let text = raw.trim_end_matches('\n');
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64 + 9 * 3600;
    let (_, m, d) = crate::lock::civil_from_days(now.div_euclid(86_400));
    let ws = |c: char| matches!(c, '\t' | '\n' | '\x0b' | '\x0c' | '\r' | '\x1c' | '\x1d' | '\x1e' | '\x1f' | ' ' | '\u{85}' | '\u{a0}' | '\u{1680}'
        | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}');
    let item = format!("- {} ({m:02}/{d:02})", line.trim_matches(ws));
    let last = text.rfind("\n## ");
    let memo_last = last.map(|i| text[i + 4..].split('\n').next().unwrap_or("").trim_matches(ws) == "메모").unwrap_or(false);
    let mut t = text.to_string();
    if (text.starts_with("## 메모") && last.is_none()) || memo_last {
        t.push('\n');
        t.push_str(&item);
    } else {
        t.push_str("\n\n## 메모\n");
        t.push_str(&item);
    }
    t.push('\n');
    let t: String = t.chars().take(200_000).collect();
    let bytes = if cfg!(windows) { t.replace('\n', "\r\n") } else { t };
    write_atomic(&p, bytes.as_bytes()).ok()
}
