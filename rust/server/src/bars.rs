//! 📦 /봉 · /bars - MT5 과거 봉을 zip 파일로 (services/bar_export.py 와 같게)
//! 끄기: data/rust_bars.off 를 만들면 Python 이 다시 함
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const TFS: [(&str, i64); 6] = [("M2", 2), ("M3", 3), ("M5", 5), ("M10", 10), ("H1", 60), ("H2", 120)];
const FINE: [(&str, i64); 2] = [("M1", 1), ("M3", 3)];
pub const TFS_P: [(&str, i64); 6] = TFS;
pub const FINE_P: [(&str, i64); 2] = FINE;
static RUNNING: AtomicBool = AtomicBool::new(false);

pub fn off(data: &Path) -> bool {
    data.join("rust_bars.off").exists()
}

/// 인자 → (일수, 종목들, 1분봉) - None = Python 에게
pub fn parse(st: &Value, arg: &str) -> Option<(i64, Vec<String>, bool)> {
    let gs = crate::syms::groups(st);
    let has = |k: &str| gs.iter().any(|(g, _)| g == k);
    let (mut days, mut groups, mut fine) = (120i64, Vec::<String>::new(), false);
    for a in arg.split_whitespace() {
        if !a.is_ascii() && a.chars().all(|c| c.is_numeric()) {
            return None;                                   // 유니코드 숫자 - Python 이
        }
        let l = a.to_lowercase();
        if ["1분", "1m", "m1", "1분봉"].contains(&l.as_str()) {
            fine = true;
        } else if !a.is_empty() && a.chars().all(|c| c.is_ascii_digit()) {
            let t = a.trim_start_matches('0');
            days = if t.is_empty() { 0 } else { t.parse::<i64>().unwrap_or(i64::MAX) }.clamp(1, 400);
        } else if has(&l) {
            groups.push(l);
        }
    }
    if groups.is_empty() {
        groups = ["gold", "nasdaq"].iter().filter(|g| has(g)).map(|g| g.to_string()).collect();
    }
    Some((days, groups, fine))
}

/// 받은 글 → 처음 답장 (None = Python 에게) · 뒤에서 모아 파일로 보냄
pub async fn cmd(data: &Path, http: &reqwest::Client, tg: &reqwest::Client, base: &str, token: &str, cid: &str, arg: &str) -> Option<String> {
    let st = crate::settings::get(data).ok()?;
    let (days, groups, fine) = parse(&st, arg)?;
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Some("⏳ 이미 봉 데이터를 모으는 중이에요. 끝나면 파일로 보내 드릴게요.".into());
    }
    let names: Vec<String> = groups.iter().map(|g| crate::syms::display_name(&st, g)).collect();
    let what = if fine { "1분·3분" } else { "2분·3분·5분·10분·1시간·2시간" };
    let msg = format!("📦 {} 최근 {days}일 봉 ({what}) 모으는 중… {}분 뒤 파일로 보내 드릴게요.", names.join(", "), if fine { "5~10" } else { "1~3" });
    let (d, h, t, b, k, c) = (data.to_path_buf(), http.clone(), tg.clone(), base.to_string(), token.to_string(), cid.to_string());
    tokio::spawn(async move {
        job(&d, &h, &t, &b, &k, &c, days, groups, fine).await;
        RUNNING.store(false, Ordering::SeqCst);
    });
    Some(msg)
}

fn now_us() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0)
}

/// Python datetime(UTC).isoformat()
fn iso(us: i64) -> String {
    let s = us.div_euclid(1_000_000);
    let f = us.rem_euclid(1_000_000);
    let (y, m, d) = crate::lock::civil_from_days(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    let b = format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", r / 3600, r % 3600 / 60, r % 60);
    if f > 0 { format!("{b}.{f:06}+00:00") } else { format!("{b}+00:00") }
}

fn ymd_utc(s: i64) -> (i64, i64, i64) {
    crate::lock::civil_from_days(s.div_euclid(86400))
}

async fn aid(data: &Path, http: &reqwest::Client) -> Option<i64> {
    let d = data.to_path_buf();
    let ids: Vec<i64> = tokio::task::spawn_blocking(move || -> Vec<i64> {
        let Ok(c) = rusqlite::Connection::open_with_flags(d.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
        let Ok(mut q) = c.prepare("SELECT id FROM accounts WHERE lock_enabled = 1 ORDER BY id") else { return vec![] };
        q.query_map([], |r| r.get::<_, i64>(0)).map(|r| r.filter_map(|x| x.ok()).collect()).unwrap_or_default()
    }).await.unwrap_or_default();
    for a in ids {
        let url = format!("http://127.0.0.1:{}/positions-all", crate::WORKER_PORT_BASE + a);
        if let Ok(r) = http.get(url).timeout(Duration::from_secs(8)).send().await {
            if r.status().is_success() && r.json::<Value>().await.is_ok() {
                return Some(a);
            }
        }
    }
    None
}

/// worker_get 실패 글 (str(HTTPException) = "코드: 내용")
async fn rates(http: &reqwest::Client, aid: i64, g: &str, code: &str, f: i64, t: i64) -> Result<Value, String> {
    let url = format!("http://127.0.0.1:{}/rates", crate::WORKER_PORT_BASE + aid);
    let r = http.get(url).query(&[("symbol", g), ("timeframe", code), ("from_ts", &iso(f)), ("to_ts", &iso(t))]).timeout(Duration::from_secs(60)).send().await
        .map_err(|e| if e.is_connect() { format!("503: 워커(account_id={aid})에 연결할 수 없습니다.") } else { String::new() })?;
    let s = r.status().as_u16();
    let txt = r.text().await.map_err(|_| String::new())?;
    if s != 200 {
        return Err(format!("{s}: {txt}"));
    }
    serde_json::from_str(&txt).map_err(|e| e.to_string())
}

async fn fetch(http: &reqwest::Client, aid: i64, g: &str, code: &str, mins: i64, days: i64, now: i64) -> Result<Vec<Value>, String> {
    let step = (3500 * mins / 1440).max(1) * 86_400_000_000;
    let (mut t, end) = (now - days * 86_400_000_000, now + mins * 60_000_000);
    let mut seen = std::collections::BTreeMap::<i64, Value>::new();
    while t < end {
        let t2 = (t + step).min(end);
        let rows = rates(http, aid, g, code, t, t2).await?;
        if let Value::Array(a) = rows {
            for r in a {
                let k = match &r["time"] { Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|x| x.trunc() as i64)), _ => None };
                let Some(k) = k else { return Err(String::new()) };
                seen.insert(k, r);
            }
        }
        t = t2;
    }
    Ok(seen.into_values().collect())
}

/// Python str() 로 csv 한 칸
fn cell(v: Option<&Value>, dflt: &str) -> String {
    let s = match v {
        None => dflt.to_string(),
        Some(Value::Null) => String::new(),
        Some(Value::Bool(b)) => if *b { "True".into() } else { "False".into() },
        Some(Value::Number(n)) => if n.is_f64() { crate::backup::py_float(n.as_f64().unwrap_or(0.0)) } else { n.to_string() },
        Some(Value::String(s)) => s.clone(),
        Some(o) => o.to_string(),
    };
    if s.contains([',', '"', '\r', '\n']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

fn csv(rows: &[Value]) -> Vec<u8> {
    let mut o = String::from("time,time_kst,open,high,low,close,tick_volume\r\n");
    for r in rows {
        let c: Vec<String> = vec![cell(r.get("time"), ""), cell(r.get("time_kst"), ""), cell(r.get("open"), ""), cell(r.get("high"), ""), cell(r.get("low"), ""), cell(r.get("close"), ""), cell(r.get("tick_volume"), "0")];
        o.push_str(&c.join(","));
        o.push_str("\r\n");
    }
    o.into_bytes()
}

pub async fn build(data: &Path, http: &reqwest::Client, days: i64, groups: &[String], tfs: &[(&str, i64)]) -> Result<(Vec<u8>, Vec<String>), String> {
    let Some(a) = aid(data, http).await else { return Err("MT5 에 붙은 계좌가 없어요 (MT5 가 꺼져 있거나 다시 켜지는 중)".into()) };
    let now = now_us();
    let st = crate::settings::get(data).unwrap_or(Value::Null);
    let mut files: Vec<(String, Vec<u8>)> = vec![];
    let mut lines = vec![];
    for g in groups {
        let mut parts = vec![];
        for (code, mins) in tfs {
            match fetch(http, a, g, code, *mins, days, now).await {
                Err(e) => parts.push(format!("{code} 실패({})", e.chars().take(40).collect::<String>())),
                Ok(rows) => {
                    files.push((format!("{g}_{code}.csv"), csv(&rows)));
                    let first = rows.first().and_then(|r| r["time"].as_f64()).map(|t| { let (_, m, d) = ymd_utc(t.floor() as i64); format!("{m:02}/{d:02}") }).unwrap_or_else(|| "-".into());
                    parts.push(format!("{code} {}개(~{first})", crate::live::fc(rows.len() as f64, 0, false)));
                }
            }
        }
        lines.push(format!("{}: {}", crate::syms::display_name(&st, g), parts.join(" · ")));
    }
    let zip = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
        use std::io::Write;
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (n, b) in files {
            z.start_file(n, o).map_err(|e| e.to_string())?;
            z.write_all(&b).map_err(|e| e.to_string())?;
        }
        Ok(z.finish().map_err(|e| e.to_string())?.into_inner())
    }).await.map_err(|e| e.to_string())??;
    Ok((zip, lines))
}

#[allow(clippy::too_many_arguments)]
async fn job(data: &PathBuf, http: &reqwest::Client, tg: &reqwest::Client, base: &str, token: &str, cid: &str, days: i64, groups: Vec<String>, fine: bool) {
    let sets: Vec<Vec<String>> = if fine { groups.iter().map(|g| vec![g.clone()]).collect() } else { vec![groups] };
    for gs in sets {
        let (zip, lines) = match build(data, http, days, &gs, if fine { &FINE } else { &TFS }).await {
            Ok(v) => v,
            Err(e) => {
                let t = crate::tg::command_error_text(&e);
                crate::tg::send(tg, base, token, cid, &t, None).await;
                return;
            }
        };
        let (y, m, d) = ymd_utc(now_us().div_euclid(1_000_000));
        let name = format!("bars_{}_{}{days}d_{y:04}{m:02}{d:02}.zip", gs.join("_"), if fine { "1m_" } else { "" });
        if zip.len() > 49 * 1024 * 1024 {
            let t = format!("⚠️ {name} 가 {:.0}MB 라 텔레그램으로 못 보내요. 날짜를 줄여 주세요 (예: /bars 200 1분)", zip.len() as f64 / 1048576.0);
            crate::tg::send(tg, base, token, cid, &t, None).await;
            continue;
        }
        let cap: String = format!("📦 봉 데이터 (최근 {days}일)\n{}", lines.join("\n")).chars().take(1000).collect();
        let Ok(part) = reqwest::multipart::Part::bytes(zip).file_name(name).mime_str("application/zip") else { continue };
        let form = reqwest::multipart::Form::new().text("chat_id", cid.to_string()).text("caption", cap).part("document", part);
        let r = tg.post(format!("{base}/bot{token}/sendDocument")).multipart(form).timeout(Duration::from_secs(300)).send().await;
        let j = match r { Ok(r) => r.json::<Value>().await.ok(), Err(_) => None };
        match j {
            Some(j) if j["ok"].as_bool() == Some(true) => {}
            Some(j) => {
                let desc = match &j["description"] { Value::String(s) => s.clone(), Value::Null => "None".into(), o => o.to_string() };
                crate::tg::send(tg, base, token, cid, &format!("⚠️ 파일을 보내지 못했어요: {desc}"), None).await;
            }
            None => {
                crate::tg::send(tg, base, token, cid, &crate::tg::command_error_text(""), None).await;
                return;
            }
        }
    }
}
