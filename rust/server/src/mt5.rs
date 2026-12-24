//! 🖥 MT5 터미널 준비 (util/generate_terminal_configs.py · services/ea_installer.py 를 옮김)
//!   계좌별 config.ini · 프리셋(.set) 만들기, EA 컴파일 · 복사, 서버 목록 · WebRequest 허용 목록 복사,
//!   지난번 EA 차트 정리 · SessionReporter 차트 넣기 - 파일만 다룸 (터미널 켜기 · 끄기는 src/mt5run.rs)
//!   MT5 비밀번호는 config.ini 에만 쓰고 로그 · 오류 글에는 절대 넣지 않음

use regex::Regex;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

// ── 경로 ──

/// 프로젝트 폴더 (data 의 위)
fn root_of(data: &Path) -> PathBuf {
    data.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| data.to_path_buf())
}

/// util/paths.TERMINAL_BASE_DIR - .env TRADEROS_MT5_DIR (기본 C:\mt5)
pub fn terminal_base(data: &Path) -> PathBuf {
    let v = crate::wallets::env_or_dotenv(&root_of(data), "TRADEROS_MT5_DIR");
    PathBuf::from(if v.is_empty() { r"C:\mt5".to_string() } else { v })
}


/// %APPDATA%\MetaQuotes\Terminal (시험용: TRADEROS_MT5_ROOT)
pub fn terminal_root() -> PathBuf {
    if let Ok(r) = std::env::var("TRADEROS_MT5_ROOT") {
        if !r.is_empty() {
            return PathBuf::from(r);
        }
    }
    let appdata = std::env::var("APPDATA").ok().filter(|x| !x.is_empty()).map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default()).join("AppData").join("Roaming"));
    appdata.join("MetaQuotes").join("Terminal")
}

/// _norm - os.path.normcase(os.path.normpath(p.strip().rstrip("\\/")))
pub fn norm(p: &str) -> String {
    let t = p.trim().trim_end_matches(['\\', '/']);
    let win = cfg!(windows);
    let sep = if win { '\\' } else { '/' };
    let s: String = if win { t.replace('/', "\\") } else { t.to_string() };
    let abs = s.starts_with(sep);
    let (drive, rest) = if win && s.len() >= 2 && s.as_bytes()[1] == b':' { (s[..2].to_string(), s[2..].to_string()) } else { (String::new(), s.clone()) };
    let rooted = rest.starts_with(sep) || abs;
    let mut parts: Vec<&str> = vec![];
    for x in rest.split(sep) {
        match x {
            "" | "." => {}
            ".." => { if parts.last().map(|l| *l != "..").unwrap_or(false) { parts.pop(); } else if !rooted { parts.push(".."); } }
            o => parts.push(o),
        }
    }
    let sp = sep.to_string();
    let mut out = drive + if rooted { sp.as_str() } else { "" } + &parts.join(&sp);
    if out.is_empty() {
        out = ".".into();
    }
    if win { out.to_lowercase() } else { out }
}

fn ps(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

/// glob(root/*/<rel>) - 있는 것만
fn glob_sub(root: &Path, rel: &[&str]) -> Vec<PathBuf> {
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir(root) else { return out };
    for e in rd.flatten() {
        let mut p = e.path();
        if !p.is_dir() {
            continue;
        }
        for r in rel {
            p = p.join(r);
        }
        if p.exists() {
            out.push(p);
        }
    }
    out
}

fn glob_ext(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().map(|x| x.to_string_lossy().eq_ignore_ascii_case(ext)).unwrap_or(false)
                     && !p.file_name().map(|n| n.to_string_lossy().starts_with('.')).unwrap_or(true)).collect()).unwrap_or_default();
    out.sort();
    out
}

// ── 글자 풀기 ──

fn utf16(raw: &[u8]) -> Option<String> {
    let (le, body) = if raw.starts_with(&[0xff, 0xfe]) { (true, &raw[2..]) } else if raw.starts_with(&[0xfe, 0xff]) { (false, &raw[2..]) } else { (true, raw) };
    if body.len() % 2 != 0 {
        return None;
    }
    let u: Vec<u16> = body.chunks(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
    String::from_utf16(&u).ok()
}

fn utf16_lossy(raw: &[u8], skip_bom: bool) -> String {
    let (le, body) = if raw.starts_with(&[0xff, 0xfe]) { (true, &raw[2..]) } else if raw.starts_with(&[0xfe, 0xff]) { (false, &raw[2..]) } else { (true, raw) };
    let body = if skip_bom { body } else { raw };
    let mut u: Vec<u16> = body.chunks(2).filter(|c| c.len() == 2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
    let odd = body.len() % 2 == 1;
    let mut s = String::from_utf16_lossy(&u);
    if odd {
        s.push('\u{fffd}');
    }
    u.clear();
    s
}

fn is_bom16(raw: &[u8]) -> bool {
    raw.starts_with(&[0xff, 0xfe]) || raw.starts_with(&[0xfe, 0xff])
}

/// Python str.strip() 의 빈칸
fn pyws(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

fn pstrip(s: &str) -> &str {
    s.trim_matches(pyws)
}

/// str.splitlines()
fn splitlines(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\r' => {
                if it.peek() == Some(&'\n') {
                    it.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            '\n' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}' => out.push(std::mem::take(&mut cur)),
            o => cur.push(o),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn read_origin(p: &Path) -> Option<String> {
    let raw = std::fs::read(p).ok()?;
    let t = utf16(&raw).or_else(|| String::from_utf8(raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw).to_vec()).ok())
        .unwrap_or_else(|| raw.iter().map(|b| *b as char).collect());
    Some(pstrip(t.trim_matches('\0')).to_string())
}

/// _decode (차트 파일)
fn decode(raw: &[u8]) -> String {
    if is_bom16(raw) {
        return utf16_lossy(raw, true);
    }
    match std::str::from_utf8(raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw)) {
        Ok(s) => s.to_string(),
        Err(_) => utf16_lossy(raw, false),
    }
}

type Ini = Vec<(String, Vec<(String, String)>)>;

/// _read_ini - 섹션 · 키는 소문자
pub fn read_ini(p: &Path) -> Ini {
    let Ok(raw) = std::fs::read(p) else { return vec![] };
    let text = if is_bom16(&raw) { match utf16(&raw) { Some(t) => t, None => return vec![] } } else { String::from_utf8_lossy(&raw).to_string() };
    let mut out: Ini = vec![];
    let mut section = String::new();
    let sec = |out: &mut Ini, s: &str| -> usize {
        match out.iter().position(|x| x.0 == s) { Some(i) => i, None => { out.push((s.to_string(), vec![])); out.len() - 1 } }
    };
    for line in splitlines(&text) {
        let line = pstrip(&line).trim_start_matches('\u{feff}');
        if line.starts_with('[') && line.ends_with(']') && line.len() >= 2 {
            section = line[1..line.len() - 1].to_lowercase();
            sec(&mut out, &section);
        } else if line.contains('=') && !line.starts_with(';') {
            let (k, v) = line.split_once('=').unwrap();
            let i = sec(&mut out, &section);
            let (k, v) = (pstrip(k).to_lowercase(), pstrip(v).to_string());
            match out[i].1.iter_mut().find(|x| x.0 == k) { Some(x) => x.1 = v, None => out[i].1.push((k, v)) }
        }
    }
    out
}

fn ini_get(ini: &Ini, s: &str, k: &str) -> Option<String> {
    ini.iter().find(|x| x.0 == s)?.1.iter().find(|x| x.0 == k).map(|x| x.1.clone())
}

// ── 데이터 폴더 ──

pub fn find_data_dir(terminal_dir: &Path, root: &Path) -> Option<PathBuf> {
    let target = norm(&ps(terminal_dir));
    for origin in glob_sub(root, &["origin.txt"]) {
        if let Some(t) = read_origin(&origin) {
            if !t.is_empty() && norm(&t) == target {
                return origin.parent().map(|p| p.to_path_buf());
            }
        }
    }
    None
}

fn copy2(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::copy(src, dst)?;
    if let Ok(m) = std::fs::metadata(src).and_then(|m| m.modified()) {
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(dst) {
            let _ = f.set_modified(m);
        }
    }
    Ok(())
}

/// _copy_if_changed
fn copy_if_changed(src: &Path, dst_dir: &Path) -> bool {
    let _ = std::fs::create_dir_all(dst_dir);
    let dst = dst_dir.join(src.file_name().unwrap_or_default());
    if dst.exists() {
        if let (Ok(a), Ok(b)) = (std::fs::read(src), std::fs::read(&dst)) {
            if a == b {
                return false;
            }
        }
    }
    match copy2(src, &dst) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("[ea] 복사 실패 {} → {}: {e}", ps(src), ps(&dst));
            false
        }
    }
}

// ── EA 자동 컴파일 ──

static BUILD_LOCK: Mutex<()> = Mutex::new(());
static BUILD_FAILED: Mutex<Vec<String>> = Mutex::new(vec![]);

fn sha_file(p: &Path) -> Option<String> {
    use sha2::Digest;
    let b = std::fs::read(p).ok()?;
    Some(sha2::Sha256::digest(&b).iter().map(|x| format!("{x:02x}")).collect())
}

fn ea_dir(data: &Path) -> PathBuf {
    root_of(data).join("mt5_ea")
}

pub fn find_metaeditor(terminal_dir: Option<&Path>) -> Option<PathBuf> {
    let mut c: Vec<PathBuf> = vec![];
    if let Some(t) = terminal_dir {
        c.push(t.join("metaeditor64.exe"));
    }
    for pf in [std::env::var("ProgramFiles").ok(), std::env::var("ProgramW6432").ok(), Some(r"C:\Program Files".to_string())].into_iter().flatten() {
        if !pf.is_empty() {
            c.extend(glob_sub(Path::new(&pf), &["metaeditor64.exe"]));
        }
    }
    if let Some(t) = terminal_dir.and_then(|t| t.parent()) {
        c.extend(glob_sub(t, &["metaeditor64.exe"]));
    }
    c.into_iter().find(|p| p.is_file())
}

fn include_root(data_dir: Option<&Path>, terminal_dir: Option<&Path>, root: &Path) -> Option<PathBuf> {
    for b in [data_dir, terminal_dir].into_iter().flatten() {
        if b.join("MQL5").join("Include").join("Trade").join("Trade.mqh").is_file() {
            return Some(b.join("MQL5"));
        }
    }
    glob_sub(root, &["MQL5"]).into_iter().find(|m| m.join("Include").join("Trade").join("Trade.mqh").is_file())
}

fn read_log(p: &Path) -> String {
    let Ok(raw) = std::fs::read(p) else { return String::new() };
    if is_bom16(&raw) { utf16_lossy(&raw, true) } else { String::from_utf8_lossy(&raw).to_string() }
}

fn compile_one(data: &Path, src: &Path, me: &Path, inc: &Path) -> (bool, String) {
    let name = src.file_stem().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
    let work = data.join("ea_build").join(&name);
    let _ = std::fs::remove_dir_all(&work);
    let _ = std::fs::create_dir_all(&work);
    let wsrc = work.join(format!("{name}.mq5"));
    if let Err(e) = copy2(src, &wsrc) {
        return (false, format!("MetaEditor 실행 실패: {e}"));
    }
    let wlog = work.join(format!("{name}.log"));
    let mut cmd = std::process::Command::new(me);
    cmd.arg(format!("/compile:{}", ps(&wsrc))).arg(format!("/inc:{}", ps(inc))).arg(format!("/log:{}", ps(&wlog)))
        .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    match cmd.spawn() {
        Err(e) => return (false, format!("MetaEditor 실행 실패: {e}")),
        Ok(mut ch) => {
            let t0 = std::time::Instant::now();
            loop {
                match ch.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if t0.elapsed().as_secs() < 180 => std::thread::sleep(std::time::Duration::from_millis(200)),
                    _ => { let _ = ch.kill(); return (false, "MetaEditor 실행 실패: 시간 초과 (180초)".into()) }
                }
            }
        }
    }
    let log = read_log(&wlog);
    let m = Regex::new(r"(\d+)\s+errors?,\s*(\d+)\s+warnings?").unwrap();
    let cap = m.captures(&log);
    let out = work.join(format!("{name}.ex5"));
    let errors = cap.as_ref().and_then(|c| c[1].parse::<i64>().ok());
    if errors != Some(0) || !out.is_file() {
        let lines: Vec<String> = splitlines(&log).into_iter().map(|l| pstrip(&l).to_string()).filter(|l| l.to_lowercase().contains("error")).collect();
        let tail = lines[lines.len().saturating_sub(10)..].join("\n");
        return (false, if tail.is_empty() { "컴파일 결과를 확인하지 못했습니다 (로그 없음)".into() } else { tail });
    }
    let dst = ea_dir(data).join(format!("{name}.ex5"));
    let tmp = PathBuf::from(format!("{}.new", ps(&dst)));
    if copy2(&out, &tmp).and_then(|_| std::fs::rename(&tmp, &dst)).is_err() {
        return (false, "컴파일한 .ex5 를 옮기지 못했습니다".into());
    }
    (true, cap.map(|c| c[0].to_string()).unwrap_or_default())
}

/// build_if_changed - 바뀐 .mq5 만 컴파일 (기록 data/ea_build.json)
pub fn build_if_changed(data: &Path, terminal_dir: Option<&Path>, data_dir: Option<&Path>, root: &Path) -> Vec<String> {
    let sources = glob_ext(&ea_dir(data), "mq5");
    if sources.is_empty() {
        return vec![];
    }
    let _g = BUILD_LOCK.lock().unwrap();
    let stamp_p = data.join("ea_build.json");
    let mut stamp: serde_json::Map<String, Value> = std::fs::read(&stamp_p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let mut todo = vec![];
    for src in sources {
        let name = src.file_name().unwrap().to_string_lossy().to_string();
        let Some(h) = sha_file(&src) else { continue };
        let ex5 = src.with_extension("ex5");
        if let Some(Value::Object(st)) = stamp.get(&name) {
            if st.get("src").and_then(|v| v.as_str()) == Some(&h) && ex5.is_file() && st.get("ex5").and_then(|v| v.as_str()).map(String::from) == sha_file(&ex5) {
                continue;
            }
        }
        if BUILD_FAILED.lock().unwrap().contains(&h) {
            continue;
        }
        todo.push((src, name, h));
    }
    if todo.is_empty() {
        return vec![];
    }
    let me = find_metaeditor(terminal_dir);
    let inc = include_root(data_dir, terminal_dir, root);
    let (Some(me), Some(inc)) = (me.clone(), inc.clone()) else {
        eprintln!("[ea] EA 소스가 바뀌었지만 컴파일하지 못했습니다 ({}를 찾지 못함). 기존 .ex5를 사용합니다.",
                  if me.is_none() { "MetaEditor(metaeditor64.exe)" } else { "MQL5 Include 폴더" });
        BUILD_FAILED.lock().unwrap().extend(todo.into_iter().map(|x| x.2));
        return vec![];
    };
    let mut built = vec![];
    for (src, name, h) in todo {
        let (ok, msg) = compile_one(data, &src, &me, &inc);
        if ok {
            let ex5 = src.with_extension("ex5");
            stamp.insert(name.clone(), serde_json::json!({"src": h, "ex5": sha_file(&ex5).unwrap_or_default()}));
            built.push(format!("{}.ex5", name.trim_end_matches(".mq5")));
            eprintln!("[ea] {name} 컴파일 완료 ({msg})");
        } else {
            BUILD_FAILED.lock().unwrap().push(h);
            eprintln!("[ea] {name} 컴파일 실패 - 기존 .ex5를 사용합니다:\n{msg}");
        }
    }
    if !built.is_empty() {
        let tmp = data.join("ea_build.json.tmp");
        if let Ok(t) = serde_json::to_string_pretty(&Value::Object(stamp)) {
            if std::fs::write(&tmp, t).is_ok() {
                let _ = std::fs::rename(&tmp, &stamp_p);
            }
        }
    }
    built
}

/// install - EA · 프리셋을 데이터 폴더에
pub fn install(data: &Path, data_dir: &Path, terminal_dir: &Path) -> Vec<String> {
    let mut changed = vec![];
    let experts = data_dir.join("MQL5").join("Experts");
    for src in glob_ext(&ea_dir(data), "ex5") {
        if copy_if_changed(&src, &experts) {
            changed.push(src.file_name().unwrap().to_string_lossy().to_string());
        }
    }
    let pd = data_dir.join("MQL5").join("Presets");
    for src in glob_ext(&terminal_dir.join("MQL5").join("presets"), "set") {
        if copy_if_changed(&src, &pd) {
            changed.push(src.file_name().unwrap().to_string_lossy().to_string());
        }
    }
    changed
}

// ── 서버 목록 ──

pub fn configured_server(terminal_dir: &Path) -> Option<String> {
    ini_get(&read_ini(&terminal_dir.join("config.ini")), "common", "server").filter(|s| !s.is_empty())
}

pub fn has_logged_in(data_dir: &Path) -> bool {
    ini_get(&read_ini(&data_dir.join("config").join("common.ini")), "common", "login").map(|s| !s.is_empty()).unwrap_or(false)
}

fn find_servers_donor(server: &str, exclude: Option<&Path>, root: &Path) -> Option<PathBuf> {
    let want = pstrip(server).to_lowercase();
    let mut best: Option<(PathBuf, u64)> = None;
    for common in glob_sub(root, &["config", "common.ini"]) {
        let dd = common.parent()?.parent()?.to_path_buf();
        if let Some(x) = exclude {
            if norm(&ps(&dd)) == norm(&ps(x)) {
                continue;
            }
        }
        if pstrip(&ini_get(&read_ini(&common), "common", "server").unwrap_or_default()).to_lowercase() != want {
            continue;
        }
        let dat = dd.join("config").join("servers.dat");
        if let Ok(m) = std::fs::metadata(&dat) {
            if m.is_file() && best.as_ref().map(|b| m.len() > b.1).unwrap_or(true) {
                best = Some((dat, m.len()));
            }
        }
    }
    best.map(|b| b.0)
}

pub fn ensure_servers(data_dir: &Path, terminal_dir: &Path, root: &Path) -> Option<PathBuf> {
    if has_logged_in(data_dir) {
        return None;
    }
    let server = configured_server(terminal_dir)?;
    let Some(donor) = find_servers_donor(&server, Some(data_dir), root) else {
        eprintln!("[ea] '{server}' 서버에 로그인했던 터미널이 없어 서버 목록을 복사하지 못했습니다. MT5에서 파일 → 거래 계좌 로그인으로 서버를 검색해 한 번 로그인해 주세요.");
        return None;
    };
    let dst = data_dir.join("config").join("servers.dat");
    let _ = std::fs::create_dir_all(dst.parent()?);
    let bak = PathBuf::from(format!("{}.bak", ps(&dst)));
    let r = (|| -> std::io::Result<()> {
        if dst.exists() && !bak.exists() {
            copy2(&dst, &bak)?;
        }
        copy2(&donor, &dst)
    })();
    if let Err(e) = r {
        eprintln!("[ea] 서버 목록 복사 실패: {e}");
        return None;
    }
    Some(donor)
}

// ── 차트 정리 ──

fn rx(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

fn startup_chart(terminal_dir: &Path) -> Option<(String, i64, i64)> {
    let ini = read_ini(&terminal_dir.join("config.ini"));
    let sym = ini_get(&ini, "startup", "symbol").filter(|s| !s.is_empty())?;
    let per = ini_get(&ini, "startup", "period").unwrap_or_default();
    let per = pstrip(&per);
    let c = rx(r"(?i)^(M|H|D|W|MN)(\d+)$").captures(per)?;
    let t = match c[1].to_lowercase().as_str() { "m" => 0, "h" => 1, "d" => 2, "w" => 3, _ => 4 };
    Some((pstrip(&sym).to_lowercase(), t, c[2].parse().ok()?))
}

fn is_our_chart(text: &str, names: &[String], startup: &Option<(String, i64, i64)>) -> bool {
    let name_re = rx(r"(?mi)^\s*name\s*=\s*(.+?)\s*$");
    for b in rx(r"(?si)<expert>(.*?)</expert>").captures_iter(text) {
        if let Some(m) = name_re.captures(&b[1]) {
            if names.contains(&m[1].to_lowercase()) {
                return true;
            }
        }
    }
    let Some(st) = startup else { return false };
    if rx(r"(?i)<expert>").is_match(text) {
        return false;
    }
    let oname = rx(r"(?mi)^\s*name\s*=\s*(.*?)\s*$");
    for o in rx(r"(?si)<object>(.*?)</object>").captures_iter(text) {
        let ok = oname.captures(&o[1]).map(|m| m[1].to_lowercase().starts_with("autotrade ")).unwrap_or(false);
        if !ok {
            return false;
        }
    }
    let joined: String = rx(r"(?si)<indicator>(.*?)</indicator>").captures_iter(text).map(|c| c[1].to_string()).collect();
    let ind_re = rx(r"(?m)^\s*name\s*=\s*(.+?)\s*$");
    if ind_re.captures_iter(&joined).any(|c| pstrip(&c[1]).to_lowercase() != "main") {
        return false;
    }
    let val = |k: &str| -> Option<String> { rx(&format!(r"(?mi)^\s*{k}\s*=\s*(.+?)\s*$")).captures(text).map(|c| pstrip(&c[1]).to_lowercase()) };
    let pint = |v: Option<String>| -> Option<i64> { match v { None => Some(-1), Some(s) if s.is_empty() => Some(-1), Some(s) => s.trim().parse::<i64>().ok() } };
    let (Some(pt), Some(pz)) = (pint(val("period_type")), pint(val("period_size"))) else { return false };
    val("symbol").as_deref() == Some(st.0.as_str()) && pt == st.1 && pz == st.2
}

fn profile_folder(data_dir: &Path) -> PathBuf {
    let p = ini_get(&read_ini(&data_dir.join("config").join("common.ini")), "charts", "profilelast").filter(|s| !s.is_empty()).unwrap_or_else(|| "Default".into());
    data_dir.join("MQL5").join("Profiles").join("Charts").join(p)
}

pub fn remove_ea_charts(data_dir: &Path, terminal_dir: Option<&Path>) -> Vec<String> {
    let folder = profile_folder(data_dir);
    let names = vec!["tradelock".to_string()];
    let startup = terminal_dir.and_then(startup_chart);
    let mut removed = vec![];
    for p in glob_ext(&folder, "chr") {
        let Ok(raw) = std::fs::read(&p) else { continue };
        if is_our_chart(&decode(&raw), &names, &startup) {
            match std::fs::remove_file(&p) {
                Ok(()) => removed.push(p.file_name().unwrap().to_string_lossy().to_string()),
                Err(e) => eprintln!("[ea] 차트 파일 삭제 실패 {}: {e}", ps(&p)),
            }
        }
    }
    if !removed.is_empty() {
        rewrite_order(&folder);
    }
    removed
}

fn enc16(s: &str) -> Vec<u8> {
    let mut b = vec![0xff, 0xfe];
    for u in s.encode_utf16() {
        b.extend(u.to_le_bytes());
    }
    b
}

fn rewrite_order(folder: &Path) {
    let path = folder.join("order.wnd");
    let Ok(raw) = std::fs::read(&path) else { return };
    let text = decode(&raw);
    let keep: Vec<String> = splitlines(&text).into_iter().filter(|l| !pstrip(l).is_empty() && folder.join(pstrip(l)).is_file()).collect();
    let out: String = keep.iter().map(|l| format!("{l}\r\n")).collect();
    let _ = std::fs::write(&path, if is_bom16(&raw) { enc16(&out) } else { out.into_bytes() });
}

// ── WebRequest 허용 URL ──

/// _ini_set - 한 섹션 값 바꾸기 (인코딩 · 줄바꿈 그대로)
pub fn ini_set(path: &Path, section: &str, values: &[(&str, String)]) -> std::io::Result<()> {
    let raw = match std::fs::read(path) { Ok(b) => b, Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![], Err(e) => return Err(e) };
    let u16_ = is_bom16(&raw) || raw.is_empty();
    let text0 = if !raw.is_empty() && u16_ { utf16(&raw).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "utf-16"))? } else { String::from_utf8_lossy(&raw).to_string() };
    let text = text0.trim_start_matches('\u{feff}').to_string();
    let nl = if text.contains("\r\n") || text.is_empty() { "\r\n" } else { "\n" };
    let mut lines = splitlines(&text);
    let want = section.to_lowercase();
    let start = match lines.iter().position(|l| pstrip(l).to_lowercase() == format!("[{want}]")) {
        Some(i) => i,
        None => {
            if lines.last().map(|l| !pstrip(l).is_empty()).unwrap_or(false) {
                lines.push(String::new());
            }
            lines.push(format!("[{section}]"));
            lines.len() - 1
        }
    };
    let end = (start + 1..lines.len()).find(|&i| pstrip(&lines[i]).starts_with('[')).unwrap_or(lines.len());
    let mut pending: Vec<(String, String)> = values.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    for i in start + 1..end {
        if lines[i].contains('=') {
            let k = pstrip(lines[i].split_once('=').unwrap().0).to_string();
            let mut j = 0;
            while j < pending.len() {
                if pending[j].0.to_lowercase() == k.to_lowercase() {
                    let (_, v) = pending.remove(j);
                    lines[i] = format!("{k}={v}");
                } else {
                    j += 1;
                }
            }
        }
    }
    let mut at = end;
    while at > start + 1 && pstrip(&lines[at - 1]).is_empty() {
        at -= 1;
    }
    for (k, v) in pending {
        lines.insert(at, format!("{k}={v}"));
        at += 1;
    }
    let out = lines.join(nl) + nl;
    let tmp = PathBuf::from(format!("{}.tmp", ps(path)));
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(&tmp, if u16_ { enc16(&out) } else { out.into_bytes() })?;
    std::fs::rename(&tmp, path)
}

fn webrequest(data_dir: &Path) -> (bool, String) {
    let ini = read_ini(&data_dir.join("config").join("common.ini"));
    (ini_get(&ini, "experts", "webrequest").as_deref() == Some("1"), ini_get(&ini, "experts", "webrequesturl").unwrap_or_default())
}

pub fn webrequest_ready(data_dir: &Path) -> bool {
    let (on, u) = webrequest(data_dir);
    on && !u.is_empty()
}

pub fn has_webrequest_donor(data_dir: &Path, root: &Path) -> bool {
    glob_sub(root, &["config", "common.ini"]).into_iter().any(|c| {
        let d = c.parent().and_then(|x| x.parent()).map(|x| x.to_path_buf()).unwrap_or_default();
        norm(&ps(&d)) != norm(&ps(data_dir)) && webrequest_ready(&d)
    })
}

pub fn ensure_webrequest(data_dir: &Path, root: &Path) -> Option<PathBuf> {
    let (on, u) = webrequest(data_dir);
    if on && !u.is_empty() {
        return None;
    }
    let mut best: Option<(PathBuf, String, std::time::SystemTime)> = None;
    for c in glob_sub(root, &["config", "common.ini"]) {
        let d = c.parent()?.parent()?.to_path_buf();
        if norm(&ps(&d)) == norm(&ps(data_dir)) {
            continue;
        }
        let (on2, u2) = webrequest(&d);
        if !(on2 && !u2.is_empty()) {
            continue;
        }
        let mt = std::fs::metadata(&c).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        let better = match &best { None => true, Some((_, bu, bm)) => u2.chars().count() > bu.chars().count() || (u2.chars().count() == bu.chars().count() && mt > *bm) };
        if better {
            best = Some((d, u2, mt));
        }
    }
    let Some((d, urls, _)) = best else {
        eprintln!("[ea] WebRequest 허용 목록을 복사할 터미널이 없습니다. MT5 도구 → 옵션 → 전문가 조언자에서 '다음 URL에 WebRequest 허용'에 http://127.0.0.1:8000 을 추가해 주세요.");
        return None;
    };
    if let Err(e) = ini_set(&data_dir.join("config").join("common.ini"), "Experts", &[("WebRequest", "1".into()), ("WebRequestUrl", urls)]) {
        eprintln!("[ea] WebRequest 허용 목록 복사 실패: {e}");
        return None;
    }
    Some(d)
}

// ── SessionReporter 차트 ──

const SESSION_EA: &str = "sessionReporter";

fn preset_inputs(data_dir: &Path, terminal_dir: &Path) -> Vec<(String, String)> {
    let name = ini_get(&read_ini(&terminal_dir.join("config.ini")), "startup", "expertparameters").unwrap_or_default();
    let name = pstrip(&name).to_string();
    if name.is_empty() {
        return vec![];
    }
    for folder in [data_dir.join("MQL5").join("Presets"), terminal_dir.join("MQL5").join("presets")] {
        let Ok(raw) = std::fs::read(folder.join(&name)) else { continue };
        let mut out: Vec<(String, String)> = vec![];
        for line in splitlines(&decode(&raw)) {
            let (k, v) = line.split_once('=').unwrap_or((&line, ""));
            let k = pstrip(k);
            if k == "InpServerUrl" || k == "InpApiKey" {
                let v = pstrip(v.split("||").next().unwrap_or("")).to_string();
                match out.iter_mut().find(|x| x.0 == k) { Some(x) => x.1 = v, None => out.push((k.to_string(), v)) }
            }
        }
        return out;
    }
    vec![]
}

pub fn session_chart_text(symbol: &str, inputs: &[(String, String)], now_ms: i64) -> String {
    let get = |k: &str| inputs.iter().find(|x| x.0 == k).map(|x| x.1.clone()).filter(|x| !x.is_empty());
    let id = now_ms % 100_000_000_000_000;
    let mut l: Vec<String> = ["<chart>".to_string(), format!("id={id}"), format!("symbol={symbol}")].to_vec();
    for x in ["period_type=1", "period_size=1", "scale=8", "mode=1", "fore=0", "grid=1", "volume=0", "scroll=1", "shift=0", "ohlc=0",
              "bidline=1", "tradelines=0", "tradehistory=0", "windows_total=1", "", "<expert>"] {
        l.push(x.into());
    }
    l.push(format!("name={SESSION_EA}"));
    l.push(format!("path=Experts\\{SESSION_EA}.ex5"));
    l.push("expertmode=1".into());
    l.push("<inputs>".into());
    l.push(format!("InpServerUrl={}", get("InpServerUrl").unwrap_or_else(|| "http://127.0.0.1:8000".into())));
    l.push(format!("InpApiKey={}", get("InpApiKey").unwrap_or_default()));
    for x in ["InpEverySec=600", "InpDays=3", "</inputs>", "</expert>", "", "<window>", "height=100.000000", "objects=0", "",
              "<indicator>", "name=Main", "path=", "apply=1", "show_data=1", "scale_inherit=0", "scale_line=0",
              "scale_line_percent=50", "scale_line_value=0.000000", "scale_fix_min=0", "scale_fix_min_val=0.000000",
              "scale_fix_max=0", "scale_fix_max_val=0.000000", "expertmode=0", "fixed_height=-1",
              "</indicator>", "</window>", "</chart>", ""] {
        l.push(x.into());
    }
    l.join("\r\n")
}

pub fn has_session_chart(data_dir: &Path) -> bool {
    let name_re = rx(r"(?mi)^\s*name\s*=\s*(.+?)\s*$");
    for p in glob_ext(&profile_folder(data_dir), "chr") {
        let Ok(raw) = std::fs::read(&p) else { continue };
        let t = decode(&raw);
        for b in rx(r"(?si)<expert>(.*?)</expert>").captures_iter(&t) {
            if name_re.captures(&b[1]).map(|m| m[1].to_lowercase() == SESSION_EA.to_lowercase()).unwrap_or(false) {
                return true;
            }
        }
    }
    false
}

pub fn ensure_session_chart(data_dir: &Path, terminal_dir: Option<&Path>, now_ms: i64) -> Option<String> {
    if !data_dir.join("MQL5").join("Experts").join(format!("{SESSION_EA}.ex5")).is_file() {
        return None;
    }
    if has_session_chart(data_dir) {
        return None;
    }
    let symbol = terminal_dir.and_then(|t| ini_get(&read_ini(&t.join("config.ini")), "startup", "symbol")).map(|s| pstrip(&s).to_string()).unwrap_or_default();
    if symbol.is_empty() {
        return None;
    }
    let folder = profile_folder(data_dir);
    std::fs::create_dir_all(&folder).ok()?;
    let mut n = 1;
    while folder.join(format!("chart{n:02}.chr")).exists() {
        n += 1;
    }
    let name = format!("chart{n:02}.chr");
    let inputs = terminal_dir.map(|t| preset_inputs(data_dir, t)).unwrap_or_default();
    std::fs::write(folder.join(&name), session_chart_text(&symbol, &inputs, now_ms)).ok()?;
    let order = folder.join("order.wnd");
    if order.is_file() {
        if let Ok(raw) = std::fs::read(&order) {
            let mut keep: Vec<String> = splitlines(&decode(&raw)).into_iter().map(|l| pstrip(&l).to_string())
                .filter(|l| !l.is_empty() && *l != name && folder.join(l).is_file()).collect();
            keep.push(name.clone());
            let text: String = keep.iter().map(|l| format!("{l}\r\n")).collect();
            let _ = std::fs::write(&order, if is_bom16(&raw) { enc16(&text) } else { text.into_bytes() });
        }
    }
    Some(name)
}

/// _launch_terminal_with_ea 의 prepare - 데이터 폴더에 EA 깔기 (running=true 면 EA · 프리셋만)
pub fn prepare(data: &Path, aid: i64, data_dir: &Path, terminal_dir: &Path, running: bool, root: &Path) {
    build_if_changed(data, Some(terminal_dir), Some(data_dir), root);
    let changed = install(data, data_dir, terminal_dir);
    if !changed.is_empty() {
        eprintln!("[ea] account={aid} EA/프리셋 설치: {changed:?}");
    }
    if running {
        return;
    }
    if let Some(d) = ensure_servers(data_dir, terminal_dir, root) {
        eprintln!("[ea] account={aid} 브로커 서버 목록 복사: {}", ps(&d));
    }
    if let Some(s) = ensure_webrequest(data_dir, root) {
        eprintln!("[ea] account={aid} WebRequest 허용 목록 복사: {}", ps(&s));
    }
    let removed = remove_ea_charts(data_dir, Some(terminal_dir));
    if !removed.is_empty() {
        eprintln!("[ea] account={aid} 이전 EA 차트 {}개 정리", removed.len());
    }
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
    if let Some(a) = ensure_session_chart(data_dir, Some(terminal_dir), now_ms) {
        eprintln!("[ea] account={aid} SessionReporter EA 차트 추가: {a}");
    }
}

// ── config.ini · 프리셋 (GenerateTerminalConfig.main) ──

pub const GATEWAY_URL: &str = "http://127.0.0.1:8000";

fn lf(s: &str) -> String {
    if cfg!(windows) { s.replace('\n', "\r\n") } else { s.to_string() }
}

pub fn config_ini(login: &str, password: &str, server: &str, set_file: &str, symbol: &str) -> String {
    format!("; auto-generated by generate_terminal_configs.py\n; Password 항목 없음 - 계좌당 최초 1회 수동 로그인 + 비밀번호 저장 필요\n\n[Common]\nLogin={login}\nPassword={password}\nServer={server}\n\n[Experts]\nAllowLiveTrading=1\nAllowDllImport=0\nEnabled=1\n\n[StartUp]\nExpert=tradeLock\nExpertParameters={set_file}\nSymbol={symbol}\nPeriod=H1\n")
}

pub fn set_file() -> String {
    format!("InpServerUrl={GATEWAY_URL}\nInpPollSeconds=3\nInpApiKey=\nInpCloseAllSymbols=true\n")
}

/// 계좌 (id, 번호, 비밀번호 암호, 브로커 서버, 브로커 이름) - 잠금 켠 것만
pub fn lock_accounts(data: &Path) -> Option<Vec<(i64, String, Option<String>, Option<String>, Option<String>)>> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let _ = c.busy_timeout(std::time::Duration::from_secs(10));
    let mut q = c.prepare("SELECT a.id, a.account_number, a.password_encrypted, b.server, b.name FROM accounts a LEFT JOIN brokers b ON b.id = a.broker_id WHERE a.lock_enabled = 1 ORDER BY a.id").ok()?;
    let v = q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?)))
        .ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    v.into_iter().map(|(a, n, p, s, nm)| n.map(|n| (a, n, p, s, nm))).collect()
}

fn known_chart_symbol(data: &Path, number: &str) -> Result<Option<String>, ()> {
    let Ok(b) = std::fs::read(data.join("chart_symbols.json")) else { return Ok(None) };
    match serde_json::from_slice::<Value>(&b) {
        Err(_) => Ok(None),
        Ok(Value::Object(m)) => Ok(m.get(number).filter(|v| crate::pyfmt::truthy(Some(v))).map(crate::settings::py_str)),
        Ok(_) => Err(()),
    }
}

/// GenerateTerminalConfig.main - Err = 키가 없거나 읽기 실패 (Python 에게)
pub fn generate_configs(data: &Path) -> Result<Vec<String>, String> {
    let root = root_of(data);
    if crate::wallets::env_or_dotenv(&root, "FERNET_KEY").is_empty() && !data.join("secret.key").exists() {
        return Err("암호화 키가 없음".into());
    }
    let accs = lock_accounts(data).ok_or("계좌를 읽지 못함")?;
    if accs.is_empty() {
        eprintln!("lock_enabled=True인 계좌가 없습니다.");
        return Ok(vec![]);
    }
    let mut done = vec![];
    for (_, num, pw, server, bname) in accs {
        let server_name = server.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| "UNKNOWN-SERVER".into());
        let symbol = match known_chart_symbol(data, &num).map_err(|_| "chart_symbols.json 모양이 이상함")? {
            Some(s) => s,
            None => {
                let t = format!("{} {}", server.unwrap_or_default(), bname.unwrap_or_default()).to_lowercase();
                if t.contains("infinox") { "XAUUSD+".into() } else { "XAUUSD".into() }
            }
        };
        let Some(enc) = pw.filter(|p| !p.is_empty()) else {
            eprintln!("  ⚠ account_number={num}: password_encrypted가 비어있음 - 스킵");
            continue;
        };
        let Some(password) = crate::wallets::fernet_decrypt(data, &enc) else {
            eprintln!("  ⚠ account_number={num}: 저장된 비밀번호를 풀 수 없습니다 (암호화 키가 다름). 관리 화면 계좌 탭에서 '비밀번호 변경'으로 다시 입력하세요. - 스킵");
            continue;
        };
        let td = terminal_base(data).join(&num);
        let presets = td.join("MQL5").join("presets");
        std::fs::create_dir_all(&presets).map_err(|e| format!("폴더를 못 만듦: {e}"))?;
        let set_name = format!("{num}_lock.set");
        let cfg = td.join("config.ini");
        std::fs::write(&cfg, lf(&config_ini(&num, &password, &server_name, &set_name, &symbol))).map_err(|e| format!("config.ini 를 못 씀: {e}"))?;
        eprintln!("[생성] {}", ps(&cfg));
        let sp = presets.join(&set_name);
        std::fs::write(&sp, lf(&set_file())).map_err(|e| format!(".set 을 못 씀: {e}"))?;
        eprintln!("[생성] {}", ps(&sp));
        if server_name == "UNKNOWN-SERVER" {
            eprintln!("  ⚠ account_number={num}: broker.server 값을 못 찾음 - 직접 채워넣어야 함");
        }
        done.push(num);
    }
    Ok(done)
}
