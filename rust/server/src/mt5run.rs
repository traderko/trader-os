//! 🖥 MT5 터미널 켜기 · 끄기 (main.py _launch_terminal_with_ea · _restart_terminal_blocking · ea_installer.find_running · close_terminal 을 옮김)
//!   data/rust_mt5.on 이 있을 때만 - Python(main.py)이 POST /rs/mt5/launch · /rs/mt5/restart · /rs/mt5/config 로 부탁, 없으면 Python 이 예전처럼
//!   MT5 는 PowerShell Start-Process 로 따로 떨어진 프로그램으로 띄움 → 서버 · Python 을 껐다 켜도(지킴이 taskkill /T) MT5 는 그대로
//!   Windows 에서만 (다른 곳에서는 '떠 있는 터미널 없음' 으로 보고 띄우지 못함)

use crate::mt5;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub fn enabled(data: &Path) -> bool {
    data.join("rust_mt5.on").exists()
}

/// PowerShell 한 줄 - 출력 (UTF-8)
fn pwsh(script: &str, secs: u64) -> Option<String> {
    let mut c = std::process::Command::new("powershell");
    c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command",
            &format!("[Console]::OutputEncoding=[Text.Encoding]::UTF8; {script}")])
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);              // CREATE_NO_WINDOW
    }
    let mut ch = c.spawn().ok()?;
    let t0 = Instant::now();
    loop {
        match ch.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if t0.elapsed().as_secs() < secs => std::thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = ch.kill();
                return None;
            }
        }
    }
    let mut out = String::new();
    use std::io::Read;
    ch.stdout.take()?.read_to_string(&mut out).ok()?;
    Some(out)
}

fn q(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// 명령줄 첫 항목 (따옴표 빼고)
fn first_arg(cmd: &str) -> String {
    let c = cmd.trim_start();
    if let Some(r) = c.strip_prefix('"') {
        r.split('"').next().unwrap_or("").to_string()
    } else {
        c.split_whitespace().next().unwrap_or("").to_string()
    }
}

/// find_running - 이 설치 경로의 terminal64.exe pid
pub fn find_running(terminal_path: &Path) -> Option<u32> {
    if !cfg!(windows) {
        return None;
    }
    let out = pwsh("Get-CimInstance Win32_Process -Filter \"Name='terminal64.exe'\" | ForEach-Object { \"$($_.ProcessId)`t$($_.ExecutablePath)`t$($_.CommandLine)\" }", 30)?;
    let target = mt5::norm(&terminal_path.to_string_lossy());
    for line in out.lines() {
        let mut it = line.splitn(3, '\t');
        let (Some(pid), exe, cmd) = (it.next().and_then(|x| x.trim().parse::<u32>().ok()), it.next().unwrap_or("").trim(), it.next().unwrap_or("").trim()) else { continue };
        let paths: Vec<String> = [exe.to_string(), first_arg(cmd)].into_iter().filter(|x| !x.is_empty()).collect();
        if paths.iter().any(|x| mt5::norm(x) == target) {
            return Some(pid);
        }
        if paths.is_empty() {
            eprintln!("[ea] terminal64.exe(pid={pid}) 경로를 읽지 못했습니다 - 같은 터미널이면 차트가 하나 더 열릴 수 있습니다");
        }
    }
    None
}

/// 살아 있나 (RunningTerminal.poll)
pub fn alive(pid: u32) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let mut c = std::process::Command::new("tasklist");
    c.args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    match c.output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).contains(&format!("\"{pid}\"")),
        Err(_) => false,
    }
}

fn force_kill(pid: u32) {
    let mut c = std::process::Command::new("taskkill");
    c.args(["/F", "/PID", &pid.to_string()]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let _ = c.status();
}

fn wait_gone(pid: u32, secs: f64) -> bool {
    let t0 = Instant::now();
    while t0.elapsed().as_secs_f64() < secs {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    !alive(pid)
}

/// close_terminal - 창 닫기로 정상 종료 (MT5 가 설정 · 차트를 저장) · 안 꺼지면 강제
pub fn close_terminal(pid: u32, timeout: f64) -> bool {
    if pwsh(&format!("$p = Get-Process -Id {pid} -ErrorAction SilentlyContinue; if ($p) {{ [void]$p.CloseMainWindow(); 'ok' }}"), 20).is_none() {
        eprintln!("[ea] MT5 창 닫기 실패 - 강제 종료합니다");
        force_kill(pid);
    }
    if wait_gone(pid, timeout) {
        return true;
    }
    force_kill(pid);
    wait_gone(pid, 10.0)
}

/// util/paths.SOURCE_MT5_INSTALL_DIR
fn source_dir(data: &Path) -> PathBuf {
    let root = data.parent().unwrap_or(data);
    let env = crate::wallets::env_or_dotenv(root, "TRADEROS_MT5_SOURCE");
    if !env.is_empty() {
        return PathBuf::from(env);
    }
    let dflt = PathBuf::from(r"C:\Program Files\MetaTrader 5");
    if dflt.join("terminal64.exe").is_file() {
        return dflt;
    }
    for pf in [std::env::var("ProgramFiles").ok(), std::env::var("ProgramW6432").ok(), Some(r"C:\Program Files".to_string())].into_iter().flatten() {
        if pf.is_empty() {
            continue;
        }
        let mut found: Vec<PathBuf> = std::fs::read_dir(&pf).map(|rd| rd.flatten().map(|e| e.path().join("terminal64.exe")).filter(|p| p.is_file()).collect()).unwrap_or_default();
        found.sort();
        if let Some(f) = found.first() {
            return f.parent().unwrap().to_path_buf();
        }
    }
    dflt
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let (s, d) = (e.path(), dst.join(e.file_name()));
        if e.file_type()?.is_dir() {
            copy_tree(&s, &d)?;
        } else {
            std::fs::copy(&s, &d)?;
        }
    }
    Ok(())
}

/// _ensure_terminal_installed - 없으면 기본 설치본을 통째로 복사
fn ensure_installed(data: &Path, terminal_path: &Path) -> Result<(), String> {
    if terminal_path.exists() {
        return Ok(());
    }
    let src = source_dir(data);
    if !src.exists() {
        return Err(format!("기본 설치본을 찾을 수 없음: {} (MT5가 이 경로에 설치돼 있는지 확인 필요)", src.display()));
    }
    let target = terminal_path.parent().ok_or("경로가 이상함")?;
    eprintln!("[lifespan] {} 없음 - {}에서 복사 시작 (파일 많아서 시간 걸릴 수 있음)", terminal_path.display(), src.display());
    copy_tree(&src, target).map_err(|e| format!("MT5 설치본 복사 실패: {e}"))?;
    eprintln!("[lifespan] 복사 완료 -> {}", target.display());
    Ok(())
}

/// _spawn_terminal - 따로 떨어진 프로그램으로 (Python 과 같은 명령줄: exe " /config:…\config.ini")
fn spawn_terminal(data: &Path, aid: i64, terminal_path: &Path) -> Result<u32, String> {
    ensure_installed(data, terminal_path)?;
    if !cfg!(windows) {
        return Err("MT5 는 Windows 에서만 띄울 수 있습니다".into());
    }
    let ini = terminal_path.parent().unwrap_or(terminal_path).join("config.ini");
    let arg = format!("\" /config:{}\"", ini.display());
    let out = pwsh(&format!("$p = Start-Process -FilePath {} -ArgumentList {} -WorkingDirectory {} -PassThru; $p.Id",
                            q(&terminal_path.to_string_lossy()), q(&arg), q(&terminal_path.parent().unwrap_or(terminal_path).to_string_lossy())), 60)
        .ok_or("MT5 를 띄우지 못했습니다 (PowerShell 응답 없음)")?;
    let pid: u32 = out.trim().lines().last().and_then(|x| x.trim().parse().ok()).ok_or_else(|| format!("MT5 를 띄우지 못했습니다: {}", out.trim().chars().take(200).collect::<String>()))?;
    eprintln!("[lifespan] account={aid} MT5 터미널 실행 (pid={pid})");
    Ok(pid)
}

fn wait_data_dir(terminal_dir: &Path, secs: u64, root: &Path) -> Option<PathBuf> {
    let t0 = Instant::now();
    while t0.elapsed().as_secs() < secs {
        if let Some(d) = mt5::find_data_dir(terminal_dir, root) {
            if d.join("MQL5").join("Experts").is_dir() {
                return Some(d);
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    None
}

/// _launch_terminal_with_ea - EA · 서버 목록을 깔고 띄움 (이미 떠 있으면 그대로). 터미널 pid
pub fn launch(data: &Path, aid: i64, terminal_path: &Path) -> Result<u32, String> {
    let root = mt5::terminal_root();
    let terminal_dir = terminal_path.parent().ok_or("경로가 이상함")?.to_path_buf();
    let data_dir = mt5::find_data_dir(&terminal_dir, &root);
    let mut running = find_running(terminal_path);
    if let (Some(pid), Some(dd)) = (running, &data_dir) {
        if !mt5::webrequest_ready(dd) && mt5::has_webrequest_donor(dd, &root) {
            eprintln!("[ea] account={aid} WebRequest 허용 목록이 비어 있어 MT5를 재시작합니다 (pid={pid})");
            if close_terminal(pid, 30.0) {
                running = None;
            }
        }
    }
    if let Some(pid) = running {
        if let Some(dd) = &data_dir {
            mt5::prepare(data, aid, dd, &terminal_dir, true, &root);
        }
        eprintln!("[lifespan] account={aid} MT5 터미널이 이미 실행 중 (pid={pid}) - 그대로 사용");
        return Ok(pid);
    }
    if let Some(dd) = &data_dir {
        mt5::prepare(data, aid, dd, &terminal_dir, false, &root);
        return spawn_terminal(data, aid, terminal_path);
    }
    let pid = spawn_terminal(data, aid, terminal_path)?;
    let Some(dd) = wait_data_dir(&terminal_dir, 90, &root) else {
        eprintln!("[ea] account={aid} 데이터 폴더를 찾지 못해 EA를 설치하지 못했습니다. 차트에 직접 붙여 주세요.");
        return Ok(pid);
    };
    eprintln!("[ea] account={aid} 첫 실행 - EA·서버 목록 설치를 위해 터미널 재시작");
    std::thread::sleep(Duration::from_secs(5));
    force_kill(pid);                                   // Python proc.terminate() 와 같음
    if !wait_gone(pid, 15.0) {
        force_kill(pid);
    }
    mt5::prepare(data, aid, &dd, &terminal_dir, false, &root);
    spawn_terminal(data, aid, terminal_path)
}

/// _restart_terminal_blocking - 떠 있으면 창 닫기로 끄고 다시 띄움
pub fn restart(data: &Path, aid: i64, terminal_path: &Path) -> Result<u32, String> {
    if let Some(pid) = find_running(terminal_path) {
        eprintln!("[runtime] account={aid} MT5 종료 중 (pid={pid})");
        if !close_terminal(pid, 30.0) {
            return Err("MT5가 꺼지지 않습니다. 작업 관리자에서 terminal64.exe 를 직접 끈 뒤 다시 해 보세요.".into());
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    launch(data, aid, terminal_path)
}
