//! ⬆️ 업데이트 적용 (util/apply_update.py 를 Rust 로) - traderos_server --apply-update --root .
//!   start.bat 이 서버가 꺼진 뒤 (data/update/apply.flag 가 있을 때) native\traderos_server.exe 를 data\update\apply_rs.exe 로 복사해서 실행
//!   (실행 중인 exe 는 자기 자신을 덮어쓸 수 없어서 복사본이 함)
//!   끝 코드 0 = 끝 (apply.flag 지움) · 그 밖 = 실패 - apply.flag 를 남겨서 start.bat 이 예전처럼 Python(util/apply_update.py)으로 다시 함
//!
//!   그대로 두는 것: data/ uploads/ logs/ venv/ .venv/ secrets/ .git/ __pycache__ · 맨 위 .env
//!   start.bat 은 실행 중인 배치 파일이라 start.bat.new 로 두고, start.bat 이 스스로 바꿈
//!   지난 버전에만 있던 파일은 지움 (data/update/manifest.json = 지난 버전 파일 목록)
//!   requirements.txt 가 바뀌었을 때만 계좌 워커 패키지를 맞춤 (venv - MT5 는 Python 만 됨)

use serde_json::Value;
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

/// start.bat 이 exe 안에서 이 글을 찾아(findstr) '업데이트 적용을 아는 exe' 인지 확인 - 모르는 예전 exe 는 서버를 켜 버리기 때문
pub const MARK: &str = "TRADEROS_APPLY_UPDATE_V1";

const KEEP_DIRS: [&str; 8] = ["data", "uploads", "logs", "venv", ".venv", "secrets", ".git", "__pycache__"];
const KEEP_FILES: [&str; 1] = [".env"];

struct Log(Option<std::fs::File>);

impl Log {
    fn say(&mut self, s: &str) {
        println!("{s}");
        if let Some(f) = self.0.as_mut() {
            let now = chrono_like();
            let _ = writeln!(f, "[{now}] {s}");
        }
    }
}

/// 날짜 크레이트 없이 '2026-12-26 18:30:00' (이 PC 시간이 아니라 UTC+9 고정 - 로그 보기용)
fn chrono_like() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) + 9 * 3600;
    let (days, sec) = (t.div_euclid(86400), t.rem_euclid(86400));
    // civil_from_days (Howard Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", sec / 3600, sec % 3600 / 60, sec % 60)
}

/// _files - 바꿀 파일 목록 (root 기준 상대 경로 · '/' 로)
fn files(root: &Path) -> std::io::Result<Vec<String>> {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) -> std::io::Result<()> {
        let mut ents: Vec<_> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).collect();
        ents.sort_by_key(|e| e.file_name());
        for e in ents {
            let name = e.file_name().to_string_lossy().to_string();
            let ft = e.file_type()?;
            let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if ft.is_dir() || (ft.is_symlink() && e.path().is_dir()) {
                if name == "__pycache__" || (rel.is_empty() && KEEP_DIRS.contains(&name.as_str())) {
                    continue;
                }
                if ft.is_symlink() {
                    continue;                                       // os.walk 처럼 링크된 폴더 안으로는 안 들어감
                }
                walk(&e.path(), &r, out)?;
            } else {
                if rel.is_empty() && KEEP_FILES.contains(&name.as_str()) {
                    continue;
                }
                out.push(r);
            }
        }
        Ok(())
    }
    let mut out = vec![];
    walk(root, "", &mut out)?;
    Ok(out)
}

fn same(a: &Path, b: &Path) -> bool {
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(x), Ok(y)) if x.is_file() && y.is_file() && x.len() == y.len() => {}
        _ => return false,
    }
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// 잠깐 잡혀 있는 파일(꺼지는 중인 프로그램)이면 몇 번 더
fn copy_retry(s: &Path, d: &Path) -> std::io::Result<()> {
    let mut last = None;
    for i in 0..10 {
        match std::fs::copy(s, d) {
            Ok(_) => return Ok(()),
            Err(e) => {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(500 + 250 * i));
            }
        }
    }
    Err(last.unwrap())
}

fn sha_hex(b: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// 끝 코드 (0 = 끝 · 1 = 새 버전 파일 없음 (flag 지움 - Python 과 같게) · 2 = 도중 실패 (flag 남김 → start.bat 이 Python 으로))
pub fn run(root: &Path) -> i32 {
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let root = PathBuf::from(root.to_string_lossy().strip_prefix(r"\\?\").map(String::from).unwrap_or_else(|| root.to_string_lossy().to_string()));
    let upd = root.join("data").join("update");
    let flag_p = upd.join("apply.flag");
    let manifest = upd.join("manifest.json");
    let _ = std::fs::create_dir_all(root.join("logs"));
    let mut log = Log(std::fs::OpenOptions::new().create(true).append(true).open(root.join("logs").join("update_apply.log")).ok());

    let Ok(fb) = std::fs::read(&flag_p) else { return 0 };
    let flag: Value = match serde_json::from_slice(&fb) {
        Ok(v) => v,
        Err(e) => {
            log.say(&format!("[update] apply.flag 를 읽지 못함 ({e}) - Python 으로 넘김"));
            return 2;
        }
    };
    let src = PathBuf::from(flag.get("source").and_then(|v| v.as_str()).unwrap_or(""));
    let ver = flag.get("version").map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).unwrap_or_else(|| "None".into());
    if src.as_os_str().is_empty() || !src.join("main.py").is_file() {
        log.say(&format!("[update] 새 버전 파일을 찾지 못했습니다: {}", src.display()));
        let _ = std::fs::remove_file(&flag_p);
        return 1;
    }
    log.say(&format!("[update] {ver} 로 업데이트합니다... (🦀 Rust · {MARK})"));

    // 🦀 Rust 서버가 남아 있으면 exe 를 못 바꿈 - 먼저 끔 (나는 apply_rs.exe 라 같이 꺼지지 않음)
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill").args(["/F", "/IM", "traderos_server.exe"])
            .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).creation_flags(0x0800_0000).status();
        std::thread::sleep(std::time::Duration::from_millis(800));
    }

    let new_files = match files(&src) {
        Ok(v) if !v.is_empty() => v,
        Ok(_) => {
            log.say("[update] 새 버전 폴더가 비어 있음 - Python 으로 넘김");
            return 2;
        }
        Err(e) => {
            log.say(&format!("[update] 새 버전 파일 목록을 못 만듦 ({e}) - Python 으로 넘김"));
            return 2;
        }
    };
    let new_set: HashSet<&str> = new_files.iter().map(|s| s.as_str()).collect();

    // 지난 버전에만 있던 파일 지우기
    let old_files: Vec<String> = std::fs::read(&manifest).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut gone: Vec<&String> = old_files.iter().filter(|r| !new_set.contains(r.as_str())).collect();
    gone.sort();
    gone.dedup();
    for rel in gone {
        let p = root.join(rel);
        if p.is_file() && rel != "start.bat" {
            match std::fs::remove_file(&p) {
                Ok(_) => log.say(&format!("  - 삭제 {rel}")),
                Err(e) => log.say(&format!("  ! 삭제 실패 {rel}: {e}")),
            }
        }
    }

    // 새 파일 복사
    let mut changed = 0;
    for rel in &new_files {
        let s = src.join(rel);
        let mut d = root.join(rel);
        if rel == "start.bat" {
            if same(&s, &d) {
                continue;
            }
            d = root.join("start.bat.new");                    // 실행 중인 배치 파일 - start.bat 이 바꿈
        }
        if let Some(p) = d.parent() {
            if let Err(e) = std::fs::create_dir_all(p) {
                log.say(&format!("[update] 폴더를 못 만듦 {} ({e}) - Python 으로 넘김", p.display()));
                return 2;
            }
        }
        if same(&s, &d) {
            continue;
        }
        if let Err(e) = copy_retry(&s, &d) {
            log.say(&format!("[update] ⚠️ 복사 실패 {rel}: {e} - Python 으로 넘김"));
            return 2;
        }
        changed += 1;
    }
    log.say(&format!("[update] 파일 {changed}개를 바꿨습니다."));

    let _ = std::fs::create_dir_all(&upd);
    if let Err(e) = std::fs::write(&manifest, serde_json::to_vec(&new_files).unwrap_or_default()) {
        log.say(&format!("[update] manifest.json 을 못 씀 ({e})"));
    }

    // 계좌 워커 패키지 맞추기 - requirements.txt 가 바뀌었을 때만 (Python 은 매번 했음)
    let req = root.join("requirements.txt");
    if let Ok(rb) = std::fs::read(&req) {
        let sha = sha_hex(&rb);
        let shp = upd.join("requirements.sha256");
        let before = std::fs::read_to_string(&shp).unwrap_or_default();
        let py = root.join("venv").join("Scripts").join("python.exe");
        if before.trim() != sha && py.is_file() {
            log.say("[update] 패키지를 확인합니다...");
            let mut c = std::process::Command::new(&py);
            c.args(["-m", "pip", "install", "-q", "-r"]).arg(&req).current_dir(&root).env("PYTHONUTF8", "1");
            match c.status() {
                Ok(st) if st.success() => {
                    let _ = std::fs::write(&shp, &sha);
                }
                _ => log.say("[update] ⚠️ 패키지 설치 중 오류 - install.bat 을 한 번 실행해 보세요."),
            }
        }
    }

    let _ = std::fs::remove_file(&flag_p);
    let _ = std::fs::remove_dir_all(upd.join("new"));
    log.say(&format!("[update] 완료 - {ver}"));
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(p: &Path, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    #[test]
    fn apply_like_python() {
        let t = std::env::temp_dir().join(format!("apply_t_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let (root, src) = (t.join("app"), t.join("app/data/update/new/TraderOS"));
        // 지금 설치
        w(&root.join("main.py"), "old");
        w(&root.join("start.bat"), "old bat");
        w(&root.join("gone.py"), "x");
        w(&root.join("same.txt"), "same");
        w(&root.join(".env"), "secret");
        w(&root.join("data/settings.json"), "{}");
        w(&root.join("logs/a.log"), "l");
        w(&root.join("data/update/manifest.json"), r#"["main.py","start.bat","gone.py","same.txt"]"#);
        // 새 버전
        w(&src.join("main.py"), "new");
        w(&src.join("start.bat"), "new bat");
        w(&src.join("same.txt"), "same");
        w(&src.join("sub/x.py"), "x2");
        w(&src.join("sub/__pycache__/c.pyc"), "c");
        w(&src.join(".env"), "NOT COPIED");
        w(&src.join("data/zz.json"), "NOT COPIED");
        w(&root.join("data/update/apply.flag"), &format!(r#"{{"version":"0.18.999","source":{}}}"#, serde_json::to_string(&src.to_string_lossy()).unwrap()));
        assert_eq!(run(&root), 0);
        let rd = |p: &str| std::fs::read_to_string(root.join(p)).unwrap();
        assert_eq!(rd("main.py"), "new");
        assert_eq!(rd("start.bat"), "old bat");
        assert_eq!(rd("start.bat.new"), "new bat");
        assert_eq!(rd("sub/x.py"), "x2");
        assert_eq!(rd(".env"), "secret");
        assert!(!root.join("gone.py").exists());
        assert!(!root.join("sub/__pycache__").exists());
        assert!(!root.join("data/zz.json").exists());
        assert!(!root.join("data/update/apply.flag").exists());
        assert!(!root.join("data/update/new").exists());
        let m: Vec<String> = serde_json::from_str(&rd("data/update/manifest.json")).unwrap();
        assert_eq!(m, vec!["main.py", "same.txt", "start.bat", "sub/x.py"]);
        assert!(rd("logs/update_apply.log").contains("완료 - 0.18.999"));
        // 새 버전 파일이 없으면 flag 지우고 1
        w(&root.join("data/update/apply.flag"), r#"{"version":"1","source":"/nope"}"#);
        assert_eq!(run(&root), 1);
        assert!(!root.join("data/update/apply.flag").exists());
        // 깨진 flag 는 남기고 2 (Python 이 다시)
        w(&root.join("data/update/apply.flag"), "{bad");
        assert_eq!(run(&root), 2);
        assert!(root.join("data/update/apply.flag").exists());
        let _ = std::fs::remove_dir_all(&t);
    }
}
