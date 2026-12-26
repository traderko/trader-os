//! 🖥 텔레그램 /서버 (/server) - services/telegram_server.py 와 같은 내용을 Rust 가
//!   Windows: PowerShell(CIM) 한 번으로 CPU · 램 · 저장공간 · OS · 켜진 지 · IP · 프로그램별 CPU(1초) 를 받음
//!   못 읽으면 false → Python 이 예전처럼
use serde_json::Value;
use std::path::Path;
use std::sync::OnceLock;

static START: OnceLock<std::time::Instant> = OnceLock::new();

pub fn mark_start() {
    let _ = START.set(std::time::Instant::now());
}

const PS: &str = r#"
$ErrorActionPreference='Stop'
[Console]::OutputEncoding=[Text.Encoding]::UTF8
$n=[Environment]::ProcessorCount
$a=@{}; Get-Process | ForEach-Object { try { $a[$_.Id]=$_.TotalProcessorTime.TotalSeconds } catch {} }
$t0=Get-Date
Start-Sleep -Milliseconds 1000
$dt=((Get-Date)-$t0).TotalSeconds
$cmd=@{}; Get-CimInstance Win32_Process | ForEach-Object { $cmd[[int]$_.ProcessId]=$_.CommandLine }
$use=@(); $tot=0.0
Get-Process | ForEach-Object { try { if($_.Id -ne 0 -and $a.ContainsKey($_.Id)){ $v=($_.TotalProcessorTime.TotalSeconds-$a[$_.Id])/$dt/$n*100; $tot+=$v; if($v -ge 0.5){ $use+=@{n=$_.ProcessName;c=$cmd[$_.Id];v=$v;m=$_.WorkingSet64} } } } catch {} }
$mem=@(); Get-Process | Where-Object { $_.ProcessName -match '^(python|pythonw|traderos_server)$' } | ForEach-Object { $mem+=@{n=$_.ProcessName;c=$cmd[$_.Id];m=$_.WorkingSet64} }
$p=Get-CimInstance Win32_Processor | Select-Object -First 1
$os=Get-CimInstance Win32_OperatingSystem
$cs=Get-CimInstance Win32_ComputerSystem
$drv=$args[0]
$d=Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='$drv'"
$ips=@(Get-NetIPAddress -AddressFamily IPv4 | ForEach-Object { @{a=$_.IPAddress;i=$_.InterfaceAlias} })
$mt5=@(Get-Process -Name terminal64 -ErrorAction SilentlyContinue).Count
@{cpu=$p.Name;cores=$p.NumberOfCores;threads=$p.NumberOfLogicalProcessors;mhz=$p.MaxClockSpeed;load=$tot;use=$use;mem=$mem;
  ram_total=[double]$os.TotalVisibleMemorySize*1024;ram_free=[double]$os.FreePhysicalMemory*1024;
  disk_total=[double]$d.Size;disk_free=[double]$d.FreeSpace;os=$os.Caption;osver=$os.Version;arch=$os.OSArchitecture;
  boot=[double]((Get-Date)-$os.LastBootUpTime).TotalSeconds;host=$env:COMPUTERNAME;ips=$ips;mt5=$mt5} | ConvertTo-Json -Compress -Depth 4
"#;

fn gb(b: f64) -> String {
    if b >= 1024f64.powi(3) { format!("{}GB", comma1(b / 1024f64.powi(3))) } else { format!("{}MB", comma0(b / 1024f64.powi(2))) }
}

fn comma0(x: f64) -> String {
    let s = format!("{:.0}", x);
    let (neg, d) = if let Some(r) = s.strip_prefix('-') { ("-", r.to_string()) } else { ("", s) };
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{neg}{out}")
}

fn comma1(x: f64) -> String {
    let s = format!("{:.1}", x);
    let (i, f) = s.split_once('.').unwrap_or((&s, "0"));
    format!("{}.{f}", comma0(i.parse::<f64>().unwrap_or(0.0)))
}

fn uptime(sec: f64) -> String {
    let s = sec.max(0.0) as i64;
    let (d, r) = (s / 86400, s % 86400);
    format!("{}{}시간 {}분", if d > 0 { format!("{d}일 ") } else { String::new() }, r / 3600, r % 3600 / 60)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

fn label(name: &str, cmd: &str) -> String {
    let n = name.to_lowercase();
    if n.starts_with("python") {
        let c = cmd.to_lowercase();
        if c.contains("worker") {
            return "워커".into();
        }
        if c.contains("main") || c.contains("uvicorn") {
            return "TraderOS".into();
        }
    }
    match n.as_str() { "terminal64" => "MT5".into(), "claude" => "Claude".into(), "traderos_server" => "TraderOS(Rust)".into(), _ => name.to_string() }
}

async fn ps(root: &Path) -> Option<Value> {
    if !cfg!(windows) {
        return None;
    }
    let drv = root.to_string_lossy().chars().take(2).collect::<String>();
    let script = format!("& {{ {PS} }} '{drv}'");
    let o = tokio::task::spawn_blocking(move || {
        let mut c = std::process::Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000);
        }
        c.output()
    });
    let o = tokio::time::timeout(std::time::Duration::from_secs(25), o).await.ok()?.ok()?.ok()?;
    let t = String::from_utf8_lossy(&o.stdout);
    let t = t.trim().trim_start_matches('\u{feff}');
    serde_json::from_str(t).ok()
}

fn f(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0)
}

fn arr(v: &Value, k: &str) -> Vec<Value> {
    match v.get(k) { Some(Value::Array(a)) => a.clone(), Some(Value::Object(_)) => vec![v[k].clone()], _ => vec![] }
}

pub async fn text(data: &Path, http: &reqwest::Client) -> Option<String> {
    let root = data.parent().unwrap_or(data).to_path_buf();
    // PC 정보(PowerShell)를 못 읽어도 아는 것만으로 답함 (예전엔 Python 에게 넘김)
    let (j, ps_ok) = match ps(&root).await {
        Some(j) => (j, true),
        None => (serde_json::json!({"host": std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "?".into()),
                                    "os": std::env::consts::OS, "arch": std::env::consts::ARCH}), false),
    };
    let pubip = match http.get("https://api.ipify.org").timeout(std::time::Duration::from_secs(4)).send().await {
        Ok(r) => r.text().await.map(|t| t.trim().chars().take(45).collect::<String>()).unwrap_or_else(|_| "확인 못 함".into()),
        Err(_) => "확인 못 함".into(),
    };
    let ver = std::fs::read(root.join("release.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.get("version").and_then(|x| x.as_str()).map(|s| format!("v{s}"))).unwrap_or_else(|| "개발판".into());
    let mut use_: Vec<(String, f64)> = vec![];
    for u in arr(&j, "use") {
        let k = label(u["n"].as_str().unwrap_or("?"), u["c"].as_str().unwrap_or(""));
        if k.to_lowercase().starts_with("idle") {
            continue;
        }
        let v = f(&u, "v");
        match use_.iter_mut().find(|x| x.0 == k) { Some(x) => x.1 += v, None => use_.push((k, v)) }
    }
    use_.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    use_.truncate(5);
    let (mut lan, mut ts) = (vec![], vec![]);
    for i in arr(&j, "ips") {
        let a = i["a"].as_str().unwrap_or("").to_string();
        if a.starts_with("127.") || a.starts_with("169.254.") || a.is_empty() {
            continue;
        }
        if a.starts_with("100.") || i["i"].as_str().unwrap_or("").to_lowercase().contains("tailscale") { ts.push(a) } else { lan.push(a) }
    }
    let (rt, rf) = (f(&j, "ram_total"), f(&j, "ram_free"));
    let ru = rt - rf;
    let rp = if rt > 0.0 { ru / rt * 100.0 } else { 0.0 };
    let (dt, dfree) = (f(&j, "disk_total"), f(&j, "disk_free"));
    let du = dt - dfree;
    let dp = if dt > 0.0 { du / dt * 100.0 } else { 0.0 };
    let mut rmem = 0.0;
    let mut pmem = 0.0;
    for m in arr(&j, "mem") {
        let n = m["n"].as_str().unwrap_or("").to_lowercase();
        let c = m["c"].as_str().unwrap_or("").to_lowercase();
        if n == "traderos_server" {
            rmem += f(&m, "m");
        } else if !c.contains("worker") && (c.contains("main") || c.contains("uvicorn")) {
            pmem += f(&m, "m");
        }
    }
    let mhz = f(&j, "mhz");
    let drive: String = root.to_string_lossy().chars().take(2).collect();
    let top = if use_.is_empty() { "   많이 쓰는 것: -".to_string() } else {
        format!("   많이 쓰는 것: {}", use_.iter().map(|(k, v)| if *v >= 1.0 { format!("{} {:.0}%", esc(k), v) } else { format!("{} {:.1}%", esc(k), v) }).collect::<Vec<_>>().join(" · "))
    };
    let up = START.get().map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
    let mut l = vec![
        format!("🖥 <b>서버</b> · {}", esc(j["host"].as_str().unwrap_or("?"))),
        format!("TraderOS {} · 켜진 지 {} (PC {})", esc(&ver), uptime(up), uptime(f(&j, "boot"))),
        String::new(),
        format!("<b>CPU</b> {}", esc(&j["cpu"].as_str().unwrap_or("?").split_whitespace().collect::<Vec<_>>().join(" "))),
        format!("   {}코어 {}스레드{} · 사용 {:.0}%", j["cores"].as_i64().map(|x| x.to_string()).unwrap_or("?".into()), j["threads"].as_i64().unwrap_or(0),
                if mhz > 0.0 { format!(" · {:.1}GHz", mhz / 1000.0) } else { String::new() }, f(&j, "load").min(100.0)),
        top,
        format!("<b>램</b> {} / {} ({:.0}%) · 남음 {}", gb(ru), gb(rt), rp, gb(rf)),
        format!("<b>저장공간</b> {drive} {} / {} ({:.0}%) · 남음 {}", gb(du), gb(dt), dp, gb(dfree)),
        format!("<b>OS</b> {} ({}) · {}", esc(j["os"].as_str().unwrap_or("")), esc(j["osver"].as_str().unwrap_or("")), esc(j["arch"].as_str().unwrap_or(""))),
        String::new(),
        format!("<b>IP</b> 내부 {}", if lan.is_empty() { "-".into() } else { lan.join(", ") }),
        format!("   Tailscale {} · 외부 {}", if ts.is_empty() { "-".into() } else { ts.join(", ") }, esc(&pubip)),
        String::new(),
        format!("TraderOS 메모리 Rust {} · Python {} · Rust 서버 {}{}", gb(rmem), gb(pmem), env!("CARGO_PKG_VERSION"),
                j["mt5"].as_i64().map(|n| format!(" · MT5 {n}개 실행 중")).unwrap_or_default()),
    ];
    if !ps_ok {
        l.push("⚠️ PC 정보(CPU · 램 · 저장공간)를 읽지 못했어요 - 잠시 뒤 다시 해 보세요".into());
        return Some(l.join("\n"));
    }
    if dfree < 5.0 * 1024f64.powi(3) {
        l.push("⚠️ 저장공간이 5GB 아래입니다".into());
    }
    if rp >= 90.0 {
        l.push("⚠️ 램을 90% 넘게 쓰고 있습니다".into());
    }
    Some(l.join("\n"))
}
