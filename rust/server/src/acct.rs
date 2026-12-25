//! 🧭 계좌 MT5 · 워커 켜기 · 끄기 · MT5 재시작 (main.py start_account_runtime · stop_account_runtime · restart_terminal_runtime · lifespan 2) 3) 을 옮김)
//!   data/rust_acct.on 이 있고 · 지킴이로 켰고(TRADEROS_SUPERVISOR) · MT5 켜기가 Rust(data/rust_mt5.on) 일 때만
//!   워커는 지킴이(src/sv.rs)가 켜고 지켜봄 - 여기서는 부탁만 · Python(main.py)은 POST /rs/acct/run 으로 부탁하고 기다림
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

static RUN_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// 관리 화면에 보일 상태 (켜는 중 · 마지막 오류) - admin_router.RUNTIME["starting"] · ["start_errors"] 와 같은 뜻
static STATE: std::sync::Mutex<Option<(std::collections::BTreeSet<i64>, std::collections::BTreeMap<i64, String>)>> = std::sync::Mutex::new(None);
/// 서버가 켜진 시각 (관리 화면 '켜진 지' · EA 기다림)
pub static STARTED_AT: std::sync::OnceLock<f64> = std::sync::OnceLock::new();

pub fn started_at() -> f64 {
    *STARTED_AT.get_or_init(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0))
}

/// (켜는 중, 오류)
pub fn state() -> (Vec<i64>, Vec<(i64, String)>) {
    let g = STATE.lock().unwrap();
    match g.as_ref() { Some((a, b)) => (a.iter().copied().collect(), b.iter().map(|(k, v)| (*k, v.clone())).collect()), None => (vec![], vec![]) }
}

/// 상태를 남기며 하기 (_run_in_background 의 job 과 같게 - 켜기 · 재시작은 '켜는 중')
pub async fn run_tracked(data: &Path, http: &reqwest::Client, aid: i64, action: &str) -> Result<Value, String> {
    {
        let mut g = STATE.lock().unwrap();
        let (st, er) = g.get_or_insert_with(Default::default);
        if action != "stop" {
            st.insert(aid);
        }
        er.remove(&aid);
    }
    let r = match action {
        "start" => start(data, http, aid).await,
        "stop" => stop(http, aid).await,
        "restart_terminal" => restart(data, http, aid).await,
        _ => Err("action".into()),
    };
    let mut g = STATE.lock().unwrap();
    let (st, er) = g.get_or_insert_with(Default::default);
    st.remove(&aid);
    if let Err(e) = &r {
        er.insert(aid, e.clone());
        println!("[acct] account_id={aid} {} 실패: {e}", match action { "restart_terminal" => "MT5 재시작", "start" => "실행", _ => "중지" });
    }
    r
}

/// 뒤에서 (관리 화면 버튼 - 답을 먼저)
pub fn bg(data: &Path, http: &reqwest::Client, aid: i64, action: &str) {
    let (d, h, a) = (data.to_path_buf(), http.clone(), action.to_string());
    tokio::spawn(async move {
        let _ = run_tracked(&d, &h, aid, &a).await;
    });
}

pub fn is_starting(aid: i64) -> bool {
    STATE.lock().unwrap().as_ref().map(|x| x.0.contains(&aid)).unwrap_or(false)
}

/// 지킴이가 켜 둔 워커 {id: running}
pub async fn workers(http: &reqwest::Client) -> Option<serde_json::Map<String, Value>> {
    let v = sup_call(http, "/proc/workers", None, 3).await.ok()?;
    let m = v.as_object()?;
    Some(m.iter().map(|(k, w)| (k.clone(), json!(w["running"].as_bool() == Some(true) || w["want"].as_bool() == Some(true)))).collect())
}

pub fn sup() -> Option<String> {
    std::env::var("TRADEROS_SUPERVISOR").ok().filter(|x| !x.is_empty()).map(|x| x.trim_end_matches('/').to_string())
}

/// 지킴이의 --python (start.bat: venv\Scripts\python.exe) - 상대 경로면 설치 폴더 기준 절대 경로로 (Python 의 sys.executable 과 같게)
pub fn python() -> Option<String> {
    let p = std::env::var("TRADEROS_PYTHON").ok().filter(|x| !x.is_empty())?;
    let pb = PathBuf::from(&p);
    Some(if pb.is_absolute() || !(p.contains('\\') || p.contains('/')) { p } else { root().join(pb).to_string_lossy().to_string() })
}

pub fn on(data: &Path) -> bool {
    data.join("rust_acct.on").exists() && sup().is_some() && python().is_some() && crate::mt5run::enabled(data)
}

/// SKIP_WORKER_SPAWN=1,3 - 손으로 켤 계좌
fn skipped(aid: i64) -> bool {
    std::env::var("SKIP_WORKER_SPAWN").unwrap_or_default().split(',').filter_map(|x| x.trim().parse::<i64>().ok()).any(|x| x == aid)
}

fn root() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// main.py _terminal_path_for - rf"{TERMINAL_BASE_DIR}\{번호}\terminal64.exe"
pub fn terminal_path(data: &Path, number: &str) -> String {
    format!("{}\\{number}\\terminal64.exe", crate::mt5::terminal_base(data).to_string_lossy())
}

/// main.py _spawn_worker 의 명령
fn worker_cmd(data: &Path, aid: i64, number: &str) -> Option<Vec<String>> {
    let script = root().join("trade_lock_worker.py");
    Some(vec![python()?, script.to_string_lossy().to_string(), "--account-id".into(), aid.to_string(),
              "--port".into(), (crate::WORKER_PORT_BASE + aid).to_string(), "--terminal-path".into(), terminal_path(data, number)])
}

/// 잠금(MT5 실행)을 켠 계좌 (id, 번호)
fn lock_accounts(data: &Path) -> Result<Vec<(i64, String)>, String> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| e.to_string())?;
    c.busy_timeout(Duration::from_secs(5)).map_err(|e| e.to_string())?;
    let mut q = c.prepare("SELECT id, account_number FROM accounts WHERE lock_enabled = 1 ORDER BY id").map_err(|e| e.to_string())?;
    let rows = q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
    Ok(rows)
}

async fn sup_call(http: &reqwest::Client, path: &str, body: Option<Value>, secs: u64) -> Result<Value, String> {
    let url = format!("{}{path}", sup().ok_or("지킴이 없음")?);
    let rq = match body { Some(b) => http.post(url).json(&b), None => http.get(url) };
    let r = rq.timeout(Duration::from_secs(secs)).send().await.map_err(|e| format!("지킴이 대답 없음: {e}"))?;
    let ok = r.status().is_success();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    if !ok {
        return Err(format!("지킴이: {}", v.get("detail").and_then(|x| x.as_str()).unwrap_or("실패")));
    }
    Ok(v)
}

/// 지킴이가 그 워커를 켜 두고 있나
async fn worker_alive(http: &reqwest::Client, aid: i64) -> bool {
    match sup_call(http, "/proc/workers", None, 3).await {
        Ok(v) => v.get(aid.to_string()).map(|w| w["running"].as_bool() == Some(true)).unwrap_or(false),
        Err(_) => false,
    }
}

async fn gen_configs(data: &Path) -> Result<(), String> {
    let d = data.to_path_buf();
    match tokio::task::spawn_blocking(move || crate::mt5::generate_configs(&d)).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(format!("MT5 설정 파일을 만들지 못했습니다: {e}")),
        Err(_) => Err("MT5 설정 파일 만들기가 멈췄습니다".into()),
    }
}

async fn launch(data: &Path, aid: i64, number: &str, restart: bool) -> Result<u32, String> {
    let (d, tp) = (data.to_path_buf(), PathBuf::from(terminal_path(data, number)));
    match tokio::task::spawn_blocking(move || if restart { crate::mt5run::restart(&d, aid, &tp) } else { crate::mt5run::launch(&d, aid, &tp) }).await {
        Ok(Ok(pid)) => Ok(pid),
        Ok(Err(e)) => Err(e.trim_start_matches("PY:").trim().to_string()),
        Err(_) => Err("MT5 작업이 멈췄습니다".into()),
    }
}

async fn start_worker(data: &Path, http: &reqwest::Client, aid: i64, number: &str) -> Result<Value, String> {
    if skipped(aid) {
        println!("[acct] account={aid} 워커 자동 스폰 스킵 (수동 실행 대상)");
        return Ok(json!({"skipped": true}));
    }
    let cmd = worker_cmd(data, aid, number).ok_or("Python 경로를 모릅니다")?;
    let r = sup_call(http, "/proc/worker/start", Some(json!({"id": aid, "cmd": cmd})), 15).await?;
    println!("[acct] account={aid} 워커 - 지킴이가 {} (pid={})", if r["reused"].as_bool() == Some(true) { "켜 둔 것을 그대로 씀" } else { "새로 켬" }, r["pid"]);
    Ok(r)
}

/// start_account_runtime - 설정 파일 → MT5 → 로그인 대기 → 워커
pub async fn start(data: &Path, http: &reqwest::Client, aid: i64) -> Result<Value, String> {
    let _g = RUN_LOCK.lock().await;
    if worker_alive(http, aid).await {
        return Ok(json!({"already": true}));
    }
    gen_configs(data).await?;
    let d = data.to_path_buf();
    let accs = tokio::task::spawn_blocking(move || lock_accounts(&d)).await.map_err(|_| "DB".to_string())??;
    let Some((_, number)) = accs.into_iter().find(|x| x.0 == aid) else {
        return Err(format!("account_id={aid}: 잠금이 꺼져 있거나 없는 계좌입니다."));
    };
    launch(data, aid, &number, false).await?;
    tokio::time::sleep(Duration::from_secs(5)).await;      // 터미널 로그인 대기 (기동 때와 같은 값)
    start_worker(data, http, aid, &number).await
}

/// stop_account_runtime - 워커만 (MT5 는 직접 거래에 쓸 수 있어서 그대로)
pub async fn stop(http: &reqwest::Client, aid: i64) -> Result<Value, String> {
    let _g = RUN_LOCK.lock().await;
    let r = sup_call(http, "/proc/worker/stop", Some(json!({"id": aid})), 15).await?;
    println!("[acct] account={aid} 워커 끔");
    Ok(r)
}

/// restart_terminal_runtime - 워커 멈춤 → MT5 껐다 켜기(EA 다시) → 워커
pub async fn restart(data: &Path, http: &reqwest::Client, aid: i64) -> Result<Value, String> {
    let _g = RUN_LOCK.lock().await;
    gen_configs(data).await?;
    let d = data.to_path_buf();
    let accs = tokio::task::spawn_blocking(move || lock_accounts(&d)).await.map_err(|_| "DB".to_string())??;
    let Some((_, number)) = accs.into_iter().find(|x| x.0 == aid) else {
        return Err("MT5 실행이 꺼진 계좌입니다. 계좌 탭에서 MT5 실행을 먼저 켜세요.".into());
    };
    let _ = sup_call(http, "/proc/worker/stop", Some(json!({"id": aid})), 15).await;
    println!("[acct] account={aid} MT5 재시작 - 워커 끔");
    launch(data, aid, &number, true).await?;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let r = start_worker(data, http, aid, &number).await?;
    println!("[acct] account={aid} MT5 재시작 완료");
    Ok(r)
}

/// 서버가 켜질 때 (lifespan 2) 3)) - 잠금 켠 계좌의 MT5 를 띄우고 워커를 부탁
pub async fn boot(data: PathBuf, http: reqwest::Client) {
    if !on(&data) {
        return;
    }
    tokio::time::sleep(Duration::from_secs(3)).await;      // Python 이 DB 구조를 맞추는 동안
    let _g = RUN_LOCK.lock().await;
    if let Err(e) = gen_configs(&data).await {
        println!("[acct] {e}");
    }
    let d = data.clone();
    let accs = match tokio::task::spawn_blocking(move || lock_accounts(&d)).await {
        Ok(Ok(a)) => a,
        r => {
            println!("[acct] 계좌를 못 읽음: {:?}", r.map(|x| x.err()));
            return;
        }
    };
    let mut ok = vec![];
    for (aid, num) in &accs {
        match launch(&data, *aid, num, false).await {
            Ok(pid) => {
                println!("[acct] account={aid} MT5 (pid={pid})");
                ok.push((*aid, num.clone()));
            }
            Err(e) => println!("[acct] account={aid} MT5 실행 실패: {e}"),
        }
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    for (aid, num) in &accs {
        if let Err(e) = start_worker(&data, &http, *aid, num).await {
            println!("[acct] account={aid} 워커 부탁 실패: {e}");
        }
    }
    let _ = ok;
}

// ── 웹 · 앱: PATCH /accounts/{번호}/mt5?on= · /accounts/{번호}/default (services/account.py set_mt5_running · set_default_account) ──
pub enum Web {
    Ok(Value),
    Err(u16, String),
    Py,
}

fn acc_row(c: &rusqlite::Connection, num: i64) -> Option<(i64, String, bool, bool)> {
    c.query_row("SELECT id, account_number, lock_enabled, archived FROM accounts WHERE account_number = ?", [num.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<bool>>(2)?.unwrap_or(false), r.get::<_, Option<bool>>(3)?.unwrap_or(false)))).ok()
}

/// ensure_mt5_running - 꺼져 있으면 켜고 뒤에서 MT5 · 워커 (켰으면 true)
fn ensure_on(data: &Path, http: &reqwest::Client, c: &rusqlite::Connection, aid: i64, lock_enabled: bool) -> Result<bool, String> {
    if lock_enabled {
        return Ok(false);
    }
    c.execute("UPDATE accounts SET lock_enabled = 1 WHERE id = ?", [aid]).map_err(|e| e.to_string())?;
    bg(data, http, aid, "start");
    Ok(true)
}

pub async fn set_mt5(data: &Path, http: &reqwest::Client, num: i64, on_: bool) -> Web {
    if !on(data) {
        return Web::Py;
    }
    let (d, h) = (data.to_path_buf(), http.clone());
    // 잠금 확인에 쓸 설정이 없으면 Python (끄기는 잠겨 있으면 막아야 해서)
    let r = tokio::task::spawn_blocking(move || -> Web {
        let Ok(c) = rusqlite::Connection::open(d.join("traderos.db")) else { return Web::Py };
        let _ = c.busy_timeout(Duration::from_secs(5));
        let Some((aid, n, le, arch)) = acc_row(&c, num) else { return Web::Err(404, format!("account not found: {num}")) };
        if on_ && arch {
            return Web::Err(409, "보관한 계좌입니다. 관리 화면 계좌 탭에서 '꺼내기'를 먼저 누르세요.".into());
        }
        let changed = if on_ {
            match ensure_on(&d, &h, &c, aid, le) { Ok(x) => x, Err(_) => return Web::Py }
        } else if !le {
            false
        } else {
            let Some(st) = crate::lockx::full_state(&d, &c, aid) else { return Web::Py };
            if crate::pyfmt::truthy(st.get("locked")) {
                return Web::Err(409, "잠겨 있는 동안에는 MT5 실행을 끌 수 없습니다 (끄면 잠금이 풀리는 것과 같아서). 잠금이 풀린 뒤에 끄세요.".into());
            }
            if c.execute("UPDATE accounts SET lock_enabled = 0 WHERE id = ?", [aid]).is_err() {
                return Web::Py;
            }
            bg(&d, &h, aid, "stop");
            true
        };
        let le2: bool = c.query_row("SELECT lock_enabled FROM accounts WHERE id = ?", [aid], |r| r.get::<_, Option<bool>>(0)).ok().flatten().unwrap_or(false);
        Web::Ok(json!({"account_number": n, "lock_enabled": le2, "changed": changed}))
    }).await;
    r.unwrap_or(Web::Py)
}

pub async fn set_default(data: &Path, http: &reqwest::Client, num: i64) -> Web {
    if !on(data) {
        return Web::Py;
    }
    let (d, h) = (data.to_path_buf(), http.clone());
    tokio::task::spawn_blocking(move || -> Web {
        let Ok(mut c) = rusqlite::Connection::open(d.join("traderos.db")) else { return Web::Py };
        let _ = c.busy_timeout(Duration::from_secs(5));
        let Some((aid, n, le, arch)) = acc_row(&c, num) else { return Web::Err(404, format!("account not found: {num}")) };
        if arch {
            return Web::Err(409, "보관한 계좌는 기본 계좌로 할 수 없습니다. 관리 화면에서 '꺼내기'를 먼저 누르세요.".into());
        }
        let Ok(tx) = c.transaction() else { return Web::Py };
        if tx.execute("UPDATE accounts SET is_default = 0 WHERE is_default = 1", []).is_err() || tx.execute("UPDATE accounts SET is_default = 1 WHERE id = ?", [aid]).is_err() || tx.commit().is_err() {
            return Web::Py;
        }
        if ensure_on(&d, &h, &c, aid, le).is_err() {
            eprintln!("[acct] {n} MT5 시작 실패");
        }
        Web::Ok(json!({"message": "default account set", "account_number": n}))
    }).await.unwrap_or(Web::Py)
}
