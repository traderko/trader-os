//! 🧭 지킴이 (traderos_server --supervise) - start.bat 이 이것 하나만 켬
//!   - Rust 서버(이 exe 를 한 번 더 · 127.0.0.1:8200 + 정문 0.0.0.0:8000)를 켜고, 죽으면 다시 켬 → logs/rust_server.log
//!   - Python 서버(uvicorn main:app · 127.0.0.1:8001)를 켜고, 죽으면 다시 켬 (5분에 5번 넘게 죽으면 그만 → start.bat 이 예전처럼 Python 만 켬)
//!   - 계좌 워커(trade_lock_worker.py)를 Python 이 부탁하면 켜고, 죽으면 다시 켬 → logs/worker_<id>_stdout.log
//!     Python 이 다시 켜져도 워커는 그대로 (MT5 잠금 확인이 끊기지 않게)
//!   - 업데이트 (data/update/apply.flag) 로 Python 이 꺼지면 다 끄고 끝냄 → start.bat 이 업데이트 적용
//!   - Ctrl+C 면 다 끄고 끝냄
//!   부탁 받는 곳: 127.0.0.1:8199 (Python services/rust_procs.py)
//!   기록: logs/supervisor.log

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const PORT: u16 = 8199;
const PY_PORT: u16 = 8001;
const RS_PORT: u16 = 8200;
const PY_MAX_DEATHS: usize = 5;          // 이 시간 안에 이만큼 죽으면 그만
const PY_DEATH_WINDOW: Duration = Duration::from_secs(300);

fn now_s() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) + 9 * 3600;
    let r = t.rem_euclid(86400);
    let d = t.div_euclid(86400);
    let (y, m, dd) = civil(d);
    format!("{y:04}-{m:02}-{dd:02} {:02}:{:02}:{:02}", r / 3600, r % 3600 / 60, r % 60)
}

fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 크기 제한 로그 (util/log_files.py CappedLog 와 같게 - 넘으면 .prev.log 로 넘기고 새로)
struct Capped {
    path: PathBuf,
    max: u64,
    f: Option<std::fs::File>,
    size: u64,
}

impl Capped {
    fn new(path: PathBuf) -> Self {
        let mb: u64 = std::env::var("TRADEROS_LOG_MAX_MB").ok().and_then(|x| x.parse().ok()).unwrap_or(5);
        Capped { path, max: mb * 1024 * 1024, f: None, size: 0 }
    }

    fn write(&mut self, b: &[u8]) {
        if self.f.is_none() {
            if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.path) {
                self.size = f.metadata().map(|m| m.len()).unwrap_or(0);
                self.f = Some(f);
            } else {
                return;
            }
        }
        if self.size + b.len() as u64 > self.max && self.size > 0 {
            self.f = None;
            let s = self.path.to_string_lossy().to_string();
            let old = if let Some(x) = s.strip_suffix(".log") { format!("{x}.prev.log") } else { format!("{s}.prev") };
            if std::fs::rename(&self.path, &old).is_err() {
                let _ = std::fs::write(&self.path, b"");      // 다른 프로그램이 잡고 있으면 비우고 계속
            }
            return self.write(b);
        }
        if let Some(f) = self.f.as_mut() {
            let _ = f.write_all(b);
            let _ = f.flush();
            self.size += b.len() as u64;
        }
    }
}

/// util/log_files.py cap_file - max 를 넘으면 뒤쪽 절반만 남김 (줄 단위로)
fn cap_file(path: &Path, max: u64) {
    let Ok(m) = std::fs::metadata(path) else { return };
    if m.len() <= max {
        return;
    }
    let Ok(b) = std::fs::read(path) else { return };
    let keep = (max / 2) as usize;
    let mut tail = &b[b.len().saturating_sub(keep)..];
    if let Some(nl) = tail.iter().position(|c| *c == b'\n') {
        if nl < 4096 {
            tail = &tail[nl + 1..];
        }
    }
    let mut out = b"===== (log truncated - size limit) =====\n".to_vec();
    out.extend_from_slice(tail);
    let _ = std::fs::write(path, out);
}

/// util/log_files.py cleanup - 30일 넘게 안 바뀐 .log 는 지우고, 너무 큰 .log 는 뒤쪽만 (지킴이가 지금 쓰는 파일은 빼고)
fn log_cleanup(sv: &Sv) {
    let keep_days: u64 = std::env::var("TRADEROS_LOG_KEEP_DAYS").ok().and_then(|x| x.parse().ok()).unwrap_or(30);
    let mb: u64 = std::env::var("TRADEROS_LOG_MAX_MB").ok().and_then(|x| x.parse().ok()).unwrap_or(5);
    let mut active: Vec<PathBuf> = vec![sv.logs.join("supervisor.log")];
    if let Ok(ws) = sv.workers.lock() {
        for w in ws.values() {
            if let Ok(l) = w.log.lock() {
                active.push(l.path.clone());
            }
        }
    }
    let Ok(rd) = std::fs::read_dir(&sv.logs) else { return };
    let mut removed = 0;
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if !name.ends_with(".log") || !p.is_file() || active.iter().any(|a| a == &p) {
            continue;
        }
        let old = std::fs::metadata(&p).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map(|d| d.as_secs() > keep_days * 86400).unwrap_or(false);
        if old {
            if std::fs::remove_file(&p).is_ok() {
                removed += 1;
            }
        } else {
            cap_file(&p, mb * 1024 * 1024);
        }
    }
    if removed > 0 {
        sv.say(&format!("{keep_days}일 넘은 로그 {removed}개를 지웠습니다"));
    }
}

struct Worker {
    cmd: Vec<String>,
    child: Option<Child>,
    want: bool,
    starts: u32,
    died_at: Option<Instant>,
    exit: Option<i32>,
    log: Arc<Mutex<Capped>>,
}

pub struct Sv {
    root: PathBuf,
    python: String,
    logs: PathBuf,
    log: Mutex<Capped>,
    workers: Mutex<HashMap<i64, Worker>>,
    py_pid: Mutex<Option<u32>>,
    py_starts: Mutex<u32>,
    rs_pid: Mutex<Option<u32>>,
    rs_starts: Mutex<u32>,
    stopping: AtomicBool,
}

impl Sv {
    fn say(&self, msg: &str) {
        let line = format!("[{}] [지킴이] {msg}\n", now_s());
        print!("{line}");
        let _ = std::io::stdout().flush();
        if let Ok(mut l) = self.log.lock() {
            l.write(line.as_bytes());
        }
    }
}

fn pump<R: Read + Send + 'static>(r: R, log: Arc<Mutex<Capped>>) {
    std::thread::spawn(move || {
        let mut br = std::io::BufReader::new(r);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match br.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if let Ok(mut l) = log.lock() {
                        l.write(&buf);
                    }
                }
            }
        }
    });
}

fn spawn_worker(sv: &Sv, id: i64, w: &mut Worker) -> Result<u32, String> {
    if w.cmd.is_empty() {
        return Err("명령이 비어 있음".into());
    }
    if let Ok(mut l) = w.log.lock() {
        l.write(format!("\n===== worker start {id} =====\n").as_bytes());
    }
    let mut c = Command::new(&w.cmd[0]);
    c.args(&w.cmd[1..])
        .current_dir(&sv.root)
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUNBUFFERED", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut ch = c.spawn().map_err(|e| format!("워커 못 켬: {e}"))?;
    if let Some(o) = ch.stdout.take() {
        pump(o, w.log.clone());
    }
    if let Some(e) = ch.stderr.take() {
        pump(e, w.log.clone());
    }
    let pid = ch.id();
    w.child = Some(ch);
    w.starts += 1;
    w.died_at = None;
    w.exit = None;
    Ok(pid)
}

fn tail(path: &Path, n: usize) -> String {
    let s = std::fs::read(path).map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
    let v: Vec<&str> = s.lines().collect();
    v[v.len().saturating_sub(n)..].join("\n")
}

fn alive(c: &mut Option<Child>) -> bool {
    match c {
        Some(ch) => matches!(ch.try_wait(), Ok(None)),
        None => false,
    }
}

fn kill(c: &mut Option<Child>) -> Option<i32> {
    if let Some(ch) = c.as_mut() {
        if matches!(ch.try_wait(), Ok(None)) {
            // venv 의 python.exe 는 진짜 Python 을 자식으로 띄우는 런처 → 자식까지 같이 끔 (/T)
            #[cfg(windows)]
            {
                let _ = Command::new("taskkill")
                    .args(["/T", "/F", "/PID", &ch.id().to_string()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            let _ = ch.kill();
        }
        let code = ch.wait().ok().and_then(|s| s.code());
        *c = None;
        return code;
    }
    None
}

// ── 부탁 받는 곳 (Python services/rust_procs.py) ──
type S = Arc<Sv>;

fn bad(msg: &str) -> Response {
    (axum::http::StatusCode::BAD_REQUEST, Json(json!({"detail": msg}))).into_response()
}

async fn w_start(State(sv): State<S>, Json(v): Json<Value>) -> Response {
    let Some(id) = v["id"].as_i64() else { return bad("id") };
    let cmd: Vec<String> = v["cmd"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    if cmd.is_empty() {
        return bad("cmd");
    }
    let sv2 = sv.clone();
    let r = tokio::task::spawn_blocking(move || {
        let sv = sv2;
        let mut ws = sv.workers.lock().unwrap();
        let logs = sv.logs.clone();
        let w = ws.entry(id).or_insert_with(|| Worker {
            cmd: cmd.clone(), child: None, want: true, starts: 0, died_at: None, exit: None,
            log: Arc::new(Mutex::new(Capped::new(logs.join(format!("worker_{id}_stdout.log"))))),
        });
        w.want = true;
        if alive(&mut w.child) && w.cmd == cmd {
            return Ok(json!({"pid": w.child.as_ref().map(|c| c.id()), "reused": true}));
        }
        if alive(&mut w.child) {
            kill(&mut w.child);              // 명령이 바뀌었으면 (터미널 경로 · 포트) 새로
        }
        w.cmd = cmd;
        let pid = spawn_worker(&sv, id, w)?;
        sv.say(&format!("account={id} 워커 켬 (pid={pid})"));
        Ok::<Value, String>(json!({"pid": pid, "reused": false}))
    }).await;
    match r {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => (axum::http::StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"detail": e}))).into_response(),
        Err(e) => (axum::http::StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"detail": e.to_string()}))).into_response(),
    }
}

async fn w_stop(State(sv): State<S>, Json(v): Json<Value>) -> Response {
    let Some(id) = v["id"].as_i64() else { return bad("id") };
    let sv2 = sv.clone();
    let code = tokio::task::spawn_blocking(move || {
        let mut ws = sv2.workers.lock().unwrap();
        let Some(mut w) = ws.remove(&id) else { return None };
        w.want = false;
        let pid = w.child.as_ref().map(|c| c.id());
        let c = kill(&mut w.child);
        if let Some(p) = pid {
            sv2.say(&format!("account={id} 워커 끔 (pid={p})"));
        }
        c.or(w.exit)
    }).await.ok().flatten();
    Json(json!({"ok": true, "exit": code})).into_response()
}

async fn w_list(State(sv): State<S>) -> Response {
    let sv2 = sv.clone();
    let v = tokio::task::spawn_blocking(move || {
        let mut ws = sv2.workers.lock().unwrap();
        let mut out = serde_json::Map::new();
        for (id, w) in ws.iter_mut() {
            let run = alive(&mut w.child);
            out.insert(id.to_string(), json!({"pid": w.child.as_ref().map(|c| c.id()), "running": run, "want": w.want,
                                              "starts": w.starts, "exit": w.exit}));
        }
        Value::Object(out)
    }).await.unwrap_or(Value::Null);
    Json(v).into_response()
}

async fn health(State(sv): State<S>) -> Response {
    let n = sv.workers.lock().map(|w| w.len()).unwrap_or(0);
    Json(json!({
        "version": env!("TRADEROS_VER"),
        "python_pid": *sv.py_pid.lock().unwrap(), "python_starts": *sv.py_starts.lock().unwrap(),
        "server_pid": *sv.rs_pid.lock().unwrap(), "server_starts": *sv.rs_starts.lock().unwrap(),
        "workers": n,
    })).into_response()
}

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1).cloned())
}

fn spawn_server(sv: &Sv, data: &Path, nopy: bool) -> Option<Child> {
    let exe = std::env::current_exe().ok()?;
    let log = std::fs::OpenOptions::new().create(true).append(true).open(sv.logs.join("rust_server.log")).ok()?;
    let py = format!("http://127.0.0.1:{PY_PORT}");
    let mut c = Command::new(exe);
    c.args(["--port", &RS_PORT.to_string(), "--data", &data.to_string_lossy(), "--py", &py,
            "--front", "0.0.0.0:8000", "--front-to", &py])
        .current_dir(&sv.root)
        .env("TRADEROS_SUPERVISOR", format!("http://127.0.0.1:{PORT}"))     // 🧭 계좌 워커 켜기 · 끄기 (src/acct.rs)
        .env("TRADEROS_PYTHON", &sv.python)
        .env("TRADEROS_NOPY", if nopy { "1" } else { "0" })       // 🦀 Python 서버 없이 (main.rs nopy)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone().ok()?))
        .stderr(Stdio::from(log));
    match c.spawn() {
        Ok(ch) => {
            *sv.rs_pid.lock().unwrap() = Some(ch.id());
            *sv.rs_starts.lock().unwrap() += 1;
            sv.say(&format!("Rust 서버 켬 (pid={})", ch.id()));
            Some(ch)
        }
        Err(e) => {
            sv.say(&format!("Rust 서버 못 켬: {e}"));
            None
        }
    }
}

fn spawn_python(sv: &Sv, python: &str) -> Option<Child> {
    let mut c = Command::new(python);
    c.args(["-m", "uvicorn", "main:app", "--host", "127.0.0.1", "--port", &PY_PORT.to_string()])
        .current_dir(&sv.root)
        .env("TRADEROS_PY_PORT", PY_PORT.to_string())
        .env("TRADEROS_PY_HOST", "127.0.0.1")
        .env("TRADEROS_SUPERVISOR", format!("http://127.0.0.1:{PORT}"));
    match c.spawn() {
        Ok(ch) => {
            *sv.py_pid.lock().unwrap() = Some(ch.id());
            *sv.py_starts.lock().unwrap() += 1;
            sv.say(&format!("Python 서버 켬 (pid={})", ch.id()));
            Some(ch)
        }
        Err(e) => {
            sv.say(&format!("Python 서버 못 켬: {e}"));
            None
        }
    }
}

/// 🦀 Rust 가 맡는 일 - 처음 한 번 켜 둠 (서버 PC 에서 다 켜서 써 본 것과 같게)
///   새로 설치했거나 예전(Python) 버전에서 올라온 PC 도 Rust 로만 돌게
///   data/rust_defaults.v1 표시를 남겨서 한 번만 - 그 뒤 .on 을 지우면 그대로 꺼진 채 (다시 만들지 않음)
///   .off 가 있으면 그 일은 켜지 않음. Python 쪽(main.py)도 같은 파일을 보니 둘이 같은 일을 하지 않음
const RUST_DEFAULTS: [&str; 23] = [
    "rust_access", "rust_acct", "rust_addon_open", "rust_admin_lock", "rust_admin_page", "rust_admin_port",
    "rust_close", "rust_ea", "rust_grid", "rust_live_local", "rust_lockcfg", "rust_lockphr", "rust_lockst",
    "rust_lockx", "rust_mt5", "rust_nopy", "rust_phrase", "rust_pos", "rust_selflock", "rust_static",
    "rust_tg_self", "rust_trades", "rust_update",
];

fn seed_defaults_in(data: &Path) -> Vec<&'static str> {
    let mark = data.join("rust_defaults.v1");
    if mark.exists() || !data.is_dir() {
        return vec![];
    }
    let mut made = vec![];
    for n in RUST_DEFAULTS {
        let (on, off) = (data.join(format!("{n}.on")), data.join(format!("{n}.off")));
        if !on.exists() && !off.exists() && std::fs::write(&on, b"").is_ok() {
            made.push(n);
        }
    }
    let _ = std::fs::write(&mark, b"");
    made
}

fn seed_rust_defaults(sv: &Sv, data: &Path) {
    let made = seed_defaults_in(data);
    if !made.is_empty() {
        sv.say(&format!("🦀 Rust 로 도는 기본값을 켬 ({}개) - 끄려면 data/<이름>.on 을 지우거나 .off 를 둠", made.len()));
    }
}

/// 🦀 Python 서버 없이 켤지 (data/rust_nopy.on) - 계좌 워커를 Rust 가 맡을 때만 (rust_acct.on · rust_mt5.on)
fn want_nopy(sv: &Sv, data: &Path) -> bool {
    if !data.join("rust_nopy.on").exists() || data.join("rust_nopy.off").exists() {
        return false;
    }
    let miss: Vec<&str> = ["rust_acct.on", "rust_mt5.on"].into_iter().filter(|f| !data.join(f).exists()).collect();
    if !miss.is_empty() {
        sv.say(&format!("Python 없이 켜기는 {} 가 있어야 해서 예전처럼 Python 도 켬", miss.join(" · ")));
        return false;
    }
    true
}

/// DB 준비에 쓰는 코드 (db/ · alembic/ · 기본 문구) 의 지문 - 지난번 성공 때와 같으면 다시 돌릴 필요 없음
fn boot_hash(root: &Path) -> Option<String> {
    use sha2::Digest;
    fn walk(p: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(p) else { return };
        for e in rd.flatten() {
            let q = e.path();
            if q.is_dir() {
                if e.file_name() != "__pycache__" {
                    walk(&q, out);
                }
            } else if q.extension().map(|x| x == "py" || x == "ini" || x == "mako").unwrap_or(false) {
                out.push(q);
            }
        }
    }
    let mut files = vec![];
    walk(&root.join("db"), &mut files);
    walk(&root.join("alembic"), &mut files);
    files.push(root.join("services").join("phrase_defaults.py"));
    files.push(root.join("alembic.ini"));
    files.sort();
    let mut h = sha2::Sha256::new();
    for f in files {
        let rel = f.strip_prefix(root).unwrap_or(&f).to_string_lossy().replace('\\', "/");
        h.update(rel.as_bytes());
        h.update([0u8]);
        h.update(std::fs::read(&f).unwrap_or_default());
        h.update([0u8]);
    }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// main.py lifespan 앞부분 (DB 구조 · 기본 문구) 을 한 번만 돌림 - db/boot.py · 3분 넘으면 실패
///   지난번 성공 뒤 DB 준비 코드가 그대로이고 DB 파일이 있으면 Python 을 띄우지 않고 건너뜀 (data/boot_db.hash)
fn boot_db(sv: &Sv, data: &Path) -> bool {
    // 🗄 Rust 가 직접 (src/dbmig.rs - alembic · create_all · 기본 문구 대신) - data/rust_dbmig.off 면 예전처럼 Python
    if !data.join("rust_dbmig.off").exists() {
        match crate::dbmig::run(data) {
            crate::dbmig::Boot::Ok(m) => {
                sv.say(&format!("🗄 DB 준비 (Rust) - {m}"));
                return true;
            }
            crate::dbmig::Boot::Behind(v) => {
                sv.say(&format!("🗄 DB 버전 {v} 이 alembic 마지막({})보다 앞이라 Python 으로 한 번 올립니다", crate::dbmig::ALEMBIC_HEAD));
                if !boot_db_python(sv, data) {
                    return false;
                }
                return match crate::dbmig::run(data) {
                    crate::dbmig::Boot::Ok(m) => { sv.say(&format!("🗄 DB 준비 (Rust) - {m}")); true }
                    crate::dbmig::Boot::Behind(v) => { sv.say(&format!("🗄 Python 으로 올렸는데도 버전이 {v} - Python 서버로 켭니다")); false }
                    crate::dbmig::Boot::Err(e) => { sv.say(&format!("🗄 Rust DB 준비 실패: {e} - Python 서버로 켭니다")); false }
                };
            }
            crate::dbmig::Boot::Err(e) => sv.say(&format!("🗄 Rust DB 준비 실패: {e} - 예전처럼 Python(db.boot)으로")),
        }
    }
    boot_db_python(sv, data)
}

/// 예전 방식 - Python db/boot.py (alembic)
fn boot_db_python(sv: &Sv, data: &Path) -> bool {
    let hash = boot_hash(&sv.root);
    let hp = data.join("boot_db.hash");
    if let Some(hs) = &hash {
        if data.join("traderos.db").exists() && std::fs::read_to_string(&hp).map(|x| x.trim() == hs).unwrap_or(false) {
            sv.say("DB 준비 건너뜀 (지난번과 바뀐 것 없음 - Python 안 띄움)");
            return true;
        }
    }
    let ok = boot_db_run(sv);
    if ok {
        if let Some(hs) = hash {
            let _ = std::fs::write(&hp, hs);
        }
    }
    ok
}

fn boot_db_run(sv: &Sv) -> bool {
    let log = match std::fs::OpenOptions::new().create(true).append(true).open(sv.logs.join("boot_db.log")) {
        Ok(f) => f,
        Err(e) => {
            sv.say(&format!("boot_db 기록 파일을 못 엶: {e}"));
            return false;
        }
    };
    let mut c = Command::new(&sv.python);
    c.args(["-m", "db.boot"]).current_dir(&sv.root).stdin(Stdio::null());
    if let (Ok(a), Ok(b)) = (log.try_clone(), log.try_clone()) {
        c.stdout(Stdio::from(a)).stderr(Stdio::from(b));
    }
    let mut ch = match c.spawn() {
        Ok(ch) => ch,
        Err(e) => {
            sv.say(&format!("DB 준비(db/boot.py)를 못 켬: {e}"));
            return false;
        }
    };
    let until = Instant::now() + Duration::from_secs(180);
    loop {
        match ch.try_wait() {
            Ok(Some(st)) => {
                if st.success() {
                    sv.say("DB 준비 끝 (db/boot.py)");
                    return true;
                }
                sv.say(&format!("DB 준비 실패 (끝 코드 {:?}) - logs/boot_db.log", st.code()));
                return false;
            }
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(300)),
            _ => {
                let _ = ch.kill();
                sv.say("DB 준비가 3분 넘게 안 끝나 멈춤");
                return false;
            }
        }
    }
}

fn kill_leftover_servers() {
    #[cfg(windows)]
    {
        let me = std::process::id();
        let _ = Command::new("taskkill")
            .args(["/F", "/IM", "traderos_server.exe", "/FI", &format!("PID ne {me}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// 지킴이 본체 - 끝날 때 프로세스 종료 코드 (0 = 정상 · 업데이트, 1 = Python 이 계속 죽음, 9 = 시작 못 함)
pub async fn main() -> i32 {
    let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let data = std::fs::canonicalize(arg("--data").unwrap_or_else(|| "data".into())).unwrap_or_else(|_| root.join("data"));
    let python = arg("--python").unwrap_or_else(|| "python".into());
    let logs = root.join("logs");
    let _ = std::fs::create_dir_all(&logs);
    let sv = Arc::new(Sv {
        root: root.clone(), python: python.clone(), logs: logs.clone(), log: Mutex::new(Capped::new(logs.join("supervisor.log"))),
        workers: Mutex::new(HashMap::new()), py_pid: Mutex::new(None), py_starts: Mutex::new(0),
        rs_pid: Mutex::new(None), rs_starts: Mutex::new(0), stopping: AtomicBool::new(false),
    });
    sv.say(&format!("시작 v{} (Python {python})", env!("TRADEROS_VER")));
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", PORT)).await {
        Ok(l) => l,
        Err(e) => {
            sv.say(&format!("127.0.0.1:{PORT} 을 못 엶 ({e}) - 예전 방식으로"));
            return 9;
        }
    };
    let app = Router::new()
        .route("/proc/health", get(health))
        .route("/proc/workers", get(w_list))
        .route("/proc/worker/start", post(w_start))
        .route("/proc/worker/stop", post(w_stop))
        .with_state(sv.clone());
    tokio::spawn(async move {
        axum::serve(listener, app).await.ok();
    });
    {
        let sv = sv.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                sv.stopping.store(true, Ordering::SeqCst);
            }
        });
    }
    kill_leftover_servers();
    let sv2 = sv.clone();
    tokio::task::spawn_blocking(move || run(sv2, data, python)).await.unwrap_or(1)
}

fn run(sv: Arc<Sv>, data: PathBuf, python: String) -> i32 {
    let flag = data.join("update").join("apply.flag");
    seed_rust_defaults(&sv, &data);
    let nopy = want_nopy(&sv, &data) && boot_db(&sv, &data);
    if nopy {
        sv.say("🦀 Python 서버 없이 켬 (data/rust_nopy.on) - 웹 · 관리 화면 · 텔레그램 · 계좌 워커 모두 Rust");
    }
    let mut rs = spawn_server(&sv, &data, nopy);
    let mut rs_dead: Option<Instant> = None;
    let mut py = if nopy { None } else { spawn_python(&sv, &python) };
    if py.is_none() && !nopy {
        kill(&mut rs);
        return 9;
    }
    let mut py_dead: Option<Instant> = None;
    let mut deaths: Vec<Instant> = vec![];
    let mut next_cleanup = Instant::now() + Duration::from_secs(60);   // 켜고 1분 뒤 한 번, 그 뒤 하루마다 (main.py watchdog 대신)
    let code = loop {
        std::thread::sleep(Duration::from_millis(500));
        if Instant::now() >= next_cleanup {
            next_cleanup = Instant::now() + Duration::from_secs(86400);
            log_cleanup(&sv);
        }
        if sv.stopping.load(Ordering::SeqCst) {
            sv.say("Ctrl+C - 모두 끔");
            break 0;
        }
        // Rust 서버
        if !alive(&mut rs) {
            match rs_dead {
                None => {
                    let c = rs.as_mut().and_then(|c| c.try_wait().ok().flatten()).and_then(|s| s.code());
                    sv.say(&format!("Rust 서버가 꺼짐 (exit={c:?}) - 3초 뒤 다시 켬"));
                    rs = None;
                    rs_dead = Some(Instant::now());
                }
                Some(t) if t.elapsed() >= Duration::from_secs(3) => {
                    rs = spawn_server(&sv, &data, nopy);
                    rs_dead = if rs.is_some() { None } else { Some(Instant::now() + Duration::from_secs(27)) };
                }
                _ => {}
            }
        }
        // Python 서버 없이 - 업데이트는 Rust(rupdate.rs)가 받아 apply.flag 를 만들면 다 끄고 끝냄 → start.bat 이 적용
        if nopy {
            if flag.exists() {
                std::thread::sleep(Duration::from_secs(2));
                sv.say("업데이트 - 모두 끄고 업데이트를 적용하게 함");
                break 0;
            }
        } else if !alive(&mut py) {
            if py_dead.is_none() {
                let c = py.as_mut().and_then(|c| c.try_wait().ok().flatten()).and_then(|s| s.code());
                py = None;
                if flag.exists() {
                    sv.say("업데이트 - Python 이 꺼져 모두 끄고 업데이트를 적용하게 함");
                    break 0;
                }
                sv.say(&format!("Python 서버가 꺼짐 (exit={c:?})"));
                deaths.retain(|t| t.elapsed() < PY_DEATH_WINDOW);
                deaths.push(Instant::now());
                if deaths.len() >= PY_MAX_DEATHS {
                    sv.say(&format!("Python 이 {}분 안에 {}번 꺼져 지킴이를 멈춤 - start.bat 이 예전 방식으로 켬", PY_DEATH_WINDOW.as_secs() / 60, deaths.len()));
                    break 1;
                }
                py_dead = Some(Instant::now());
            } else if py_dead.map(|t| t.elapsed() >= Duration::from_secs(3)).unwrap_or(false) {
                if flag.exists() {
                    break 0;
                }
                py = spawn_python(&sv, &python);
                py_dead = if py.is_some() { None } else { Some(Instant::now()) };
            }
        }
        // 워커 - 죽으면 5초 뒤 다시
        if let Ok(mut ws) = sv.workers.lock() {
            for (id, w) in ws.iter_mut() {
                if !w.want || alive(&mut w.child) {
                    continue;
                }
                match w.died_at {
                    None => {
                        let c = w.child.as_mut().and_then(|c| c.try_wait().ok().flatten()).and_then(|s| s.code());
                        w.exit = c;
                        w.child = None;
                        w.died_at = Some(Instant::now());
                        let t = w.log.lock().map(|l| tail(&l.path, 20)).unwrap_or_default();
                        sv.say(&format!("account={id} 워커 죽음 (exit={c:?}) - 5초 뒤 다시 켬\n{t}"));
                    }
                    Some(t) if t.elapsed() >= Duration::from_secs(5) => {
                        if let Err(e) = spawn_worker(&sv, *id, w) {
                            sv.say(&format!("account={id} {e}"));
                            w.died_at = Some(Instant::now());
                        } else {
                            sv.say(&format!("account={id} 워커 다시 켬 (pid={:?})", w.child.as_ref().map(|c| c.id())));
                        }
                    }
                    _ => {}
                }
            }
        }
    };
    // 끄기: Python 이 스스로 꺼질 시간 (Ctrl+C 는 Python 도 받음) → 워커 · Rust 서버
    let until = Instant::now() + Duration::from_secs(25);
    while alive(&mut py) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(300));
    }
    if alive(&mut py) {
        sv.say("Python 이 안 꺼져 강제로 끔");
    }
    kill(&mut py);
    if let Ok(mut ws) = sv.workers.lock() {
        for (id, w) in ws.iter_mut() {
            w.want = false;
            if alive(&mut w.child) {
                sv.say(&format!("account={id} 워커 끔"));
            }
            kill(&mut w.child);
        }
    }
    kill(&mut rs);
    sv.say(&format!("끝 (code {code})"));
    code
}

#[cfg(test)]
mod seed_tests {
    #[test]
    fn seed_once_and_respect_off() {
        let d = std::env::temp_dir().join(format!("seed_t_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("rust_grid.off"), b"").unwrap();      // 끈 것은 켜지 않음
        std::fs::write(d.join("rust_pos.on"), b"x").unwrap();       // 이미 있는 것은 그대로
        let made = super::seed_defaults_in(&d);
        assert_eq!(made.len(), 21);
        assert!(!d.join("rust_grid.on").exists());
        assert_eq!(std::fs::read(d.join("rust_pos.on")).unwrap(), b"x");
        assert!(d.join("rust_nopy.on").exists() && d.join("rust_defaults.v1").exists());
        // 한 번만 - 사용자가 지운 것은 다시 만들지 않음
        std::fs::remove_file(d.join("rust_update.on")).unwrap();
        assert!(super::seed_defaults_in(&d).is_empty());
        assert!(!d.join("rust_update.on").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
