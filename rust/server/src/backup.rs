//! 💾 매일 자동 백업 (services/backup.py 와 같음) - 거래 DB · 설정 · 기록 파일을 zip 하나로 → 텔레그램으로 보냄
//!   언제: 매일 한국 07:30 (settings "backup" {enabled(기본 켜짐), hour, minute}) · 텔레그램 /백업 으로 바로
//!   무엇: traderos.db · equity.db (sqlite 백업으로 복사) · data/*.json (토큰 · 비밀번호처럼 보이는 값은 *** ) · data/*.md
//!         · notes_img/ · loss_limit/ · README.txt  (secret.key · data/update/ · analysis.db 는 뺌)
//!   서버 data/backup/ 에 최근 3개를 남김 · 텔레그램은 50MB 까지 (넘으면 서버에만 두고 알림)
//!   Rust 가 봇을 받고 있을 때만 맡음 (/rs/health 의 jobs 에 "backup") - 아니면 Python 이 그대로

use regex::Regex;
use serde_json::{Map, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static RUNNING: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
const KEEP: usize = 3;
const TG_MAX: u64 = 49 * 1024 * 1024;
const DBS: [&str; 2] = ["traderos.db", "equity.db"];

/// 텔레그램 (토큰 · 메인 대화방 · 주소) - src/tg.rs 가 넘겨받을 때 채움
pub static CREDS: Mutex<Option<(String, String, String)>> = Mutex::new(None);

pub fn claimed() -> bool {
    RUNNING.load(Ordering::SeqCst) && crate::tg::healthy() && CREDS.lock().unwrap().is_some()
}

fn kst_now() -> (i64, i64, i64, i64, i64, i64) {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) + 9 * 3600;
    let (y, m, d) = crate::lock::civil_from_days(t.div_euclid(86_400));
    let s = t.rem_euclid(86_400);
    (y, m, d, s / 3600, s % 3600 / 60, s % 60)
}

/// services/backup.py cfg - (켜짐, 시, 분)
pub fn cfg(st: &Value) -> (bool, i64, i64) {
    let raw = match &st["backup"] {
        Value::Object(o) if !o.is_empty() => Value::Object(o.clone()),
        _ => Value::Object(Map::new()),
    };
    let h = raw.get("hour").map(crate::pyfmt::int).unwrap_or(Some(Ok(7)));
    let m = raw.get("minute").map(crate::pyfmt::int).unwrap_or(Some(Ok(30)));
    let (h, m) = match (h, m) {
        (Some(Ok(h)), Some(Ok(m))) => (h.rem_euclid(24), m.rem_euclid(60)),
        _ => (7, 30),
    };
    let en = match raw.get("enabled") {
        Some(v) => crate::pyfmt::truthy(Some(v)),
        None => true,
    };
    (en, h, m)
}

fn secret_key() -> Regex {
    Regex::new(r"(?i)(token|secret|password|passwd|api_?key|private|webhook)").unwrap()
}

/// services/backup.py _redact
fn redact(v: &Value, re: &Regex) -> Value {
    match v {
        Value::Object(o) => Value::Object(o.iter().map(|(k, x)| {
            let empty = matches!(x, Value::Null) || x == &Value::String(String::new())
                || matches!(x, Value::Array(a) if a.is_empty()) || matches!(x, Value::Object(o) if o.is_empty());
            let hide = re.is_match(k) && !empty && !matches!(x, Value::Object(_) | Value::Array(_) | Value::Bool(_));
            (k.clone(), if hide { Value::String("***".into()) } else { redact(x, re) })
        }).collect()),
        Value::Array(a) => Value::Array(a.iter().map(|x| redact(x, re)).collect()),
        _ => v.clone(),
    }
}

/// Python repr(float)
pub(crate) fn py_float(f: f64) -> String {
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let e = format!("{:e}", f);                     // 가장 짧은 자리수: "-1.2345e3"
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let neg = mant.starts_with('-');
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let sgn = if neg { "-" } else { "" };
    if (-4..16).contains(&exp) {
        if exp >= 0 {
            let int_len = (exp + 1) as usize;
            if digits.len() <= int_len {
                format!("{sgn}{}{}.0", digits, "0".repeat(int_len - digits.len()))
            } else {
                format!("{sgn}{}.{}", &digits[..int_len], &digits[int_len..])
            }
        } else {
            format!("{sgn}0.{}{}", "0".repeat((-exp - 1) as usize), digits)
        }
    } else {
        let m = if digits.len() > 1 { format!("{}.{}", &digits[..1], &digits[1..]) } else { digits.clone() };
        format!("{sgn}{m}e{}{:02}", if exp < 0 { "-" } else { "+" }, exp.abs())
    }
}

fn py_str(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Python json.dumps(v, ensure_ascii=False, indent=1)
fn py_dumps(v: &Value, lv: usize, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if n.is_f64() {
                out.push_str(&py_float(n.as_f64().unwrap()))
            } else {
                out.push_str(&n.to_string())
            }
        }
        Value::String(s) => py_str(s, out),
        Value::Array(a) => {
            if a.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&" ".repeat(lv + 1));
                py_dumps(x, lv + 1, out);
            }
            out.push('\n');
            out.push_str(&" ".repeat(lv));
            out.push(']');
        }
        Value::Object(o) => {
            if o.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (k, x)) in o.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&" ".repeat(lv + 1));
                py_str(k, out);
                out.push_str(": ");
                py_dumps(x, lv + 1, out);
            }
            out.push('\n');
            out.push_str(&" ".repeat(lv));
            out.push('}');
        }
    }
}

/// glob("dir/*.ext") 처럼 (점으로 시작하는 이름 빼고 · 이름 순)
fn list(dir: &Path, ext: Option<&str>) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).map(|r| r.filter_map(|e| e.ok()).map(|e| e.path()).collect()).unwrap_or_default();
    v.retain(|p| {
        let n = p.file_name().and_then(|x| x.to_str()).unwrap_or("");
        if n.starts_with('.') || n.is_empty() {
            return false;
        }
        match ext {
            Some(e) => if cfg!(windows) { n.to_lowercase().ends_with(e) } else { n.ends_with(e) },
            None => true,
        }
    });
    v.sort();
    v
}

/// zip 을 data/backup/ 에 만들고 (경로, 파일 수, 크기)
pub fn build(d: &Path) -> Result<(PathBuf, usize, u64), String> {
    let out_dir = d.join("backup");
    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let (y, mo, da, h, mi, _) = kst_now();
    let stamp = format!("{y:04}{mo:02}{da:02}_{h:02}{mi:02}");
    let path = out_dir.join(format!("traderos_backup_{stamp}.zip"));
    let part = out_dir.join(format!("traderos_backup_{stamp}.zip.part"));
    let tmp_db = out_dir.join(format!(".db_{stamp}.tmp"));
    let res = (|| -> Result<usize, String> {
        let f = std::fs::File::create(&part).map_err(|e| e.to_string())?;
        let mut z = zip::ZipWriter::new(f);
        let opt = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(6));
        let mut n = 0;
        let add = |z: &mut zip::ZipWriter<std::fs::File>, name: &str, bytes: &[u8]| -> Result<(), String> {
            z.start_file(name, opt).map_err(|e| e.to_string())?;
            z.write_all(bytes).map_err(|e| e.to_string())
        };
        for dbn in DBS {
            let src = d.join(dbn);
            if !src.exists() {
                continue;
            }
            let _ = std::fs::remove_file(&tmp_db);
            {
                let a = rusqlite::Connection::open(&src).map_err(|e| e.to_string())?;
                let mut b = rusqlite::Connection::open(&tmp_db).map_err(|e| e.to_string())?;
                let bk = rusqlite::backup::Backup::new(&a, &mut b).map_err(|e| e.to_string())?;
                bk.run_to_completion(i32::MAX, std::time::Duration::from_millis(0), None).map_err(|e| e.to_string())?;
            }
            add(&mut z, dbn, &std::fs::read(&tmp_db).map_err(|e| e.to_string())?)?;
            n += 1;
        }
        let re = secret_key();
        for f in list(d, Some(".json")) {
            let name = f.file_name().unwrap().to_string_lossy().to_string();
            let raw = match std::fs::read(&f) {
                Ok(b) => b,
                Err(_) => continue,
            };
            let parsed = std::str::from_utf8(&raw).ok().map(|s| s.trim_start_matches('\u{feff}')).and_then(|s| serde_json::from_str::<Value>(s).ok());
            match parsed {
                Some(v) => {
                    let mut s = String::new();
                    py_dumps(&redact(&v, &re), 0, &mut s);
                    add(&mut z, &name, s.as_bytes())?;
                }
                None => add(&mut z, &name, &raw)?,
            }
            n += 1;
        }
        for f in list(d, Some(".md")) {
            if f.is_file() {
                add(&mut z, &f.file_name().unwrap().to_string_lossy(), &std::fs::read(&f).map_err(|e| e.to_string())?)?;
                n += 1;
            }
        }
        for sub in ["notes_img", "loss_limit"] {
            for f in list(&d.join(sub), None) {
                if f.is_file() {
                    add(&mut z, &format!("{sub}/{}", f.file_name().unwrap().to_string_lossy()), &std::fs::read(&f).map_err(|e| e.to_string())?)?;
                    n += 1;
                }
            }
        }
        add(&mut z, "README.txt", "TraderOS 백업 - 되살리기: 서버를 끄고 이 파일들을 data 폴더에 덮어쓴 뒤 켜기.\nsettings.json 의 *** 값(토큰 · 비밀번호)과 MT5 계좌 비밀번호는 관리 화면에서 다시 넣어 주세요.\n".as_bytes())?;
        z.finish().map_err(|e| e.to_string())?;
        std::fs::rename(&part, &path).map_err(|e| e.to_string())?;
        Ok(n)
    })();
    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(&part);
    let n = res?;
    let mut olds: Vec<PathBuf> = list(&out_dir, Some(".zip")).into_iter()
        .filter(|p| p.file_name().and_then(|x| x.to_str()).map(|x| x.starts_with("traderos_backup_")).unwrap_or(false)).collect();
    olds.sort();
    if olds.len() > KEEP {
        for f in &olds[..olds.len() - KEEP] {
            let _ = std::fs::remove_file(f);
        }
    }
    let size = std::fs::metadata(&path).map(|m| m.len()).map_err(|e| e.to_string())?;
    Ok((path, n, size))
}

/// 백업 만들고 텔레그램으로 보내기 - 결과 한 줄 ("보냈어요" 면 따로 안 알림)
pub async fn run(data: PathBuf, reason: &str) -> String {
    if BUSY.swap(true, Ordering::SeqCst) {
        return "이미 백업 중이에요".into();
    }
    let out = run_inner(data, reason).await;
    BUSY.store(false, Ordering::SeqCst);
    out
}

async fn run_inner(data: PathBuf, reason: &str) -> String {
    let built = tokio::task::spawn_blocking(move || build(&data)).await;
    let (path, n, size) = match built {
        Ok(Ok(x)) => x,
        Ok(Err(e)) => return format!("백업 실패: {e}"),
        Err(e) => return format!("백업 실패: {e}"),
    };
    let mb = size as f64 / 1024.0 / 1024.0;
    let Some((token, chat, base)) = CREDS.lock().unwrap().clone() else {
        return format!("백업 {mb:.1}MB 를 서버(data/backup)에만 만들었어요 - 텔레그램 설정이 없어요");
    };
    let tg = match reqwest::Client::builder().timeout(std::time::Duration::from_secs(300)).build() {
        Ok(c) => c,
        Err(e) => return format!("보내기 실패: {e}"),
    };
    if size > TG_MAX {
        let msg = format!("⚠️ 백업이 {mb:.0}MB 라 텔레그램(50MB까지)으로 못 보냈어요. 서버 data/backup 에만 있어요.");
        let _ = tg.post(format!("{base}/bot{token}/sendMessage")).form(&[("chat_id", chat.as_str()), ("text", msg.as_str())]).send().await;
        return msg;
    }
    let (_, mo, da, h, mi, _) = kst_now();
    let cap = format!("💾 TraderOS 백업 ({reason}) · {mo:02}/{da:02} {h:02}:{mi:02} · 파일 {n}개 · {mb:.1}MB\n토큰 · 비밀번호는 빼고 저장 · 되살리기는 /도움말 백업");
    let bytes = match tokio::fs::read(&path).await {
        Ok(b) => b,
        Err(e) => return format!("보내기 실패: {e}"),
    };
    let fname = path.file_name().unwrap().to_string_lossy().to_string();
    let part = match reqwest::multipart::Part::bytes(bytes).file_name(fname).mime_str("application/zip") {
        Ok(p) => p,
        Err(e) => return format!("보내기 실패: {e}"),
    };
    let form = reqwest::multipart::Form::new().text("chat_id", chat).text("caption", cap).text("disable_notification", "true").part("document", part);
    match tg.post(format!("{base}/bot{token}/sendDocument")).multipart(form).send().await {
        Ok(r) => match r.json::<Value>().await {
            Ok(j) if j.get("ok") == Some(&Value::Bool(true)) => "보냈어요".into(),
            Ok(j) => format!("보내기 실패: {}", j.get("description").map(|d| d.as_str().map(String::from).unwrap_or(d.to_string())).unwrap_or("None".into())),
            Err(e) => format!("보내기 실패: {}", e.to_string().replace(&token, "***")),
        },
        Err(e) => format!("보내기 실패: {}", e.to_string().replace(&token, "***")),
    }
}

/// 매일 정한 시각에 (Python backup.loop 와 같은 흐름)
pub async fn run_loop(data: PathBuf) {
    RUNNING.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    loop {
        let st: Value = std::fs::read(data.join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
        let (_, hh, mm) = cfg(&st);
        let (_, _, _, h, mi, s) = kst_now();
        let now_s = h * 3600 + mi * 60 + s;
        let mut wait = hh * 3600 + mm * 60 - now_s;
        if wait <= 0 {
            wait += 86_400;
        }
        tokio::time::sleep(std::time::Duration::from_secs(wait.min(3600) as u64)).await;
        if wait > 3600 {
            continue;
        }
        let st: Value = std::fs::read(data.join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
        if cfg(&st).0 && claimed() {
            let res = run(data.clone(), "매일").await;
            println!("[rs backup] {res}");
        }
        tokio::time::sleep(std::time::Duration::from_secs(90)).await;
    }
}
