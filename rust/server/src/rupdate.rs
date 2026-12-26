//! ⬆️ 업데이트 받기 · 적용 (services/updater.py 의 확인 · update.now · 받기 · 풀기) - data/rust_update.on 일 때만
//!   하는 일: GitHub 최신 릴리스 확인 → 새 버전 알림 / 자동 업데이트 / update.now → zip 받기(sha256 확인) → data/update/new 에 풀기
//!   → apply.flag → Python 에게 '꺼져 달라' (/internal/update-shutdown) → 지킴이 · start.bat 이 바꿔 끼우고 다시 켬 (그대로)
//!   켜진 뒤 '업데이트 완료' 알림은 그대로 Python (services/updater.py _report_after_restart)
//!   지금 상태(확인 중 · 받는 중 · 오류 · %)는 data/update/rust_status.json - Python summary() 가 읽음
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

fn api() -> String {
    std::env::var("TRADEROS_UPDATE_API").ok().filter(|x| !x.is_empty()).unwrap_or_else(|| "https://api.github.com".into())
}
const CHECK_EVERY: f64 = 6.0 * 3600.0;
const AUTO_EVERY: f64 = 120.0;
const AUTO_MAX_FAIL: i64 = 2;
const NOW_WAIT: f64 = 20.0 * 60.0;

static BUSY: AtomicBool = AtomicBool::new(false);
static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

pub fn on(data: &Path) -> bool {
    data.join("rust_update.on").exists()
}

fn udir(data: &Path) -> PathBuf {
    data.join("update")
}

fn root(data: &Path) -> PathBuf {
    data.parent().unwrap_or(data).to_path_buf()
}

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn read_json(p: &Path) -> Option<Value> {
    std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

fn read_state(data: &Path) -> serde_json::Map<String, Value> {
    match read_json(&udir(data).join("state.json")) { Some(Value::Object(m)) => m, _ => serde_json::Map::new() }
}

fn write_state(data: &Path, st: &serde_json::Map<String, Value>) {
    let d = udir(data);
    let _ = std::fs::create_dir_all(&d);
    let tmp = d.join("state.json.tmp");
    if std::fs::write(&tmp, serde_json::to_string(&Value::Object(st.clone())).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, d.join("state.json"));
    }
}

fn status(data: &Path, k: &str, v: Value) {
    let p = udir(data).join("rust_status.json");
    let mut m = match read_json(&p) { Some(Value::Object(m)) => m, _ => serde_json::Map::new() };
    for key in ["checking", "downloading", "error", "progress"] {
        m.entry(key.to_string()).or_insert(if key == "checking" || key == "downloading" { json!(false) } else { Value::Null });
    }
    m.insert(k.into(), v);
    let _ = std::fs::create_dir_all(udir(data));
    let _ = std::fs::write(&p, serde_json::to_string(&Value::Object(m)).unwrap_or_default());
}

fn source(data: &Path) -> (String, String) {
    match read_json(&udir(data).join("source.json")) {
        Some(Value::Object(d)) => {
            let g = |k: &str| d.get(k).and_then(|v| v.as_str()).map(|s| s.trim().to_string()).unwrap_or_default();
            (g("repo"), g("token"))
        }
        _ => (String::new(), std::env::var("TRADEROS_GITHUB_TOKEN").unwrap_or_default().trim().to_string()),
    }
}

/// release_info - {"version", "repo"} (받을 곳이 정해져 있으면 그 repo)
fn release_info(data: &Path) -> Option<(String, String)> {
    let Some(Value::Object(i)) = read_json(&root(data).join("release.json")) else { return None };
    let v = i.get("version").and_then(|x| x.as_str()).filter(|x| !x.is_empty())?.to_string();
    let mut repo = i.get("repo").and_then(|x| x.as_str()).filter(|x| !x.is_empty())?.to_string();
    let (r, _) = source(data);
    if !r.is_empty() {
        repo = r;
    }
    Some((v, repo))
}

fn ver(v: &str) -> Vec<i64> {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let mut out: Vec<i64> = v.split('.').map(|p| p.chars().filter(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0)).collect();
    while out.len() < 3 {
        out.push(0);
    }
    out
}

fn hdr(rb: reqwest::RequestBuilder, data: &Path, accept: &str) -> reqwest::RequestBuilder {
    let rb = rb.header("Accept", accept).header("User-Agent", "TraderOS-updater");
    let (_, tok) = source(data);
    if tok.is_empty() { rb } else { rb.header("Authorization", format!("Bearer {tok}")) }
}


fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

async fn between(data: &Path, http: &reqwest::Client, repo: &str, current: &str, latest: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    let lv = latest["version"].as_str().unwrap_or("").to_string();
    for page in 1..=3 {
        let r = hdr(http.get(format!("{}/repos/{repo}/releases?per_page=50&page={page}", api())), data, "application/vnd.github+json").timeout(Duration::from_secs(20)).send().await;
        let Ok(r) = r else { eprintln!("[update] 릴리스 목록 실패 (최신 노트만 보여줌)"); break };
        if !r.status().is_success() {
            eprintln!("[update] 릴리스 목록 실패 (최신 노트만 보여줌): {}", r.status());
            break;
        }
        let rows: Vec<Value> = r.json().await.unwrap_or_default();
        for rel in &rows {
            if rel["draft"].as_bool() == Some(true) || rel["prerelease"].as_bool() == Some(true) {
                continue;
            }
            let v = rel["tag_name"].as_str().unwrap_or("").trim_start_matches(['v', 'V']).to_string();
            if ver(current) < ver(&v) && ver(&v) <= ver(&lv) {
                out.push(json!({"version": v, "name": rel.get("name").filter(|x| x.as_str().map(|s| !s.is_empty()).unwrap_or(false)).cloned().unwrap_or(rel["tag_name"].clone()),
                                "notes": cut(rel["body"].as_str().unwrap_or(""), 4000), "published_at": rel["published_at"], "url": rel["html_url"]}));
            }
        }
        if rows.len() < 50 || rows.iter().any(|x| ver(x["tag_name"].as_str().unwrap_or("").trim_start_matches(['v', 'V'])) <= ver(current)) {
            break;
        }
    }
    if !out.iter().any(|x| x["version"] == latest["version"]) {
        out.push(json!({"version": latest["version"], "name": latest["name"], "notes": latest["notes"], "published_at": latest["published_at"], "url": latest["url"]}));
    }
    out.sort_by(|a, b| ver(a["version"].as_str().unwrap_or("")).cmp(&ver(b["version"].as_str().unwrap_or(""))));
    out
}

fn plain_notes(notes: &str, limit: usize) -> String {
    let mut lines = vec![];
    for ln in notes.replace('\r', "").split('\n') {
        let mut t = ln.trim().to_string();
        if t.is_empty() || t.starts_with("<!--") {
            continue;
        }
        if t.starts_with('#') {
            t = t.trim_start_matches('#').trim().to_string();
        }
        if t.starts_with("- ") || t.starts_with("* ") {
            t = format!("• {}", &t[2..]);
        }
        t = t.replace("**", "").replace("__", "").replace('`', "");
        lines.push(t);
    }
    let out = lines.join("\n");
    if out.chars().count() > limit {
        let c: String = out.chars().take(limit).collect();
        let c = match c.rfind('\n') { Some(i) => c[..i].to_string(), None => c };
        return format!("{c}\n…(더 보기는 아래 '변경 내용' 버튼)");
    }
    out
}

fn auto_button(data: &Path) -> Value {
    if crate::pyfmt::truthy(read_state(data).get("auto")) {
        json!({"text": "⏸ 자동 업데이트 끄기", "callback_data": "upd:auto:off"})
    } else {
        json!({"text": "▶️ 자동 업데이트 켜기", "callback_data": "upd:auto:on"})
    }
}

/// offer_message (제목, 본문, 버튼)
fn offer(data: &Path, current: &str, latest: &Value) -> (String, String, Value) {
    let lv = latest["version"].as_str().unwrap_or("");
    let mut body = vec![format!("현재 {current} → 새 버전 {lv}")];
    if let Some(n) = latest["name"].as_str().filter(|n| !n.is_empty() && n.trim_start_matches(['v', 'V']) != lv) {
        body.push(n.to_string());
    }
    if let Some(p) = latest["published_at"].as_str().filter(|p| !p.is_empty()) {
        body.push(format!("공개: {}", cut(p, 10)));
    }
    let src: Vec<Value> = latest["between"].as_array().filter(|a| !a.is_empty()).cloned().unwrap_or_else(|| vec![latest.clone()]);
    let mut rows: Vec<Value> = src.into_iter().filter(|x| ver(x["version"].as_str().unwrap_or("")) > ver(current)).collect();
    rows.sort_by(|a, b| ver(b["version"].as_str().unwrap_or("")).cmp(&ver(a["version"].as_str().unwrap_or(""))));
    if rows.len() > 1 {
        body.push(String::new());
        body.push(format!("📝 바뀐 점 ({current} 다음부터 {}개 버전)", rows.len()));
    } else if !rows.is_empty() {
        body.push(String::new());
        body.push("📝 릴리스 노트".into());
    }
    let (mut budget, mut shown): (i64, usize) = (2800, 0);
    let n = rows.len().max(1) as i64;
    for x in &rows {
        let notes = plain_notes(x["notes"].as_str().unwrap_or(""), (budget / n).max(300) as usize);
        let block = format!("▶ {}{}{}", x["version"].as_str().unwrap_or(""),
                            x["published_at"].as_str().filter(|p| !p.is_empty()).map(|p| format!(" ({})", cut(p, 10))).unwrap_or_default(),
                            if notes.is_empty() { String::new() } else { format!("\n{notes}") });
        let bl = block.chars().count() as i64;
        if budget - bl < 0 && shown > 0 {
            body.push(format!("… 그 전 {}개 버전은 관리 화면 '업데이트' 탭에서", rows.len() - shown));
            break;
        }
        body.push(block);
        body.push(String::new());
        budget -= bl;
        shown += 1;
    }
    while body.last().map(|x| x.is_empty()).unwrap_or(false) {
        body.pop();
    }
    body.push(String::new());
    body.push("업데이트하면 서버가 1~2분 꺼졌다 켜집니다 (그동안 잠금 감시도 멈춤).".into());
    body.push("설정·DB·사진은 그대로 남습니다.".into());
    let mut row = vec![json!({"text": "⬆️ 업데이트", "callback_data": format!("upd:ask:{lv}")})];
    if let Some(u) = latest["url"].as_str().filter(|u| !u.is_empty()) {
        row.push(json!({"text": "📄 변경 내용", "url": u}));
    }
    (format!("⬆️ TraderOS 새 버전 {lv}"), body.join("\n"), json!([row, [auto_button(data)]]))
}

async fn tell(data: &Path, http: &reqwest::Client, py: &str, title: &str, body: &str, buttons: Option<Value>) {
    let nc = crate::notify::Ctx { data, http, py };
    let ok = match &buttons { Some(b) => crate::notify::tg_buttons(&nc, title, body, b).await, None => crate::notify::tg_plain(&nc, title, body).await };
    if !ok {
        eprintln!("[update] 알림 못 보냄: {title}");
    }
}

/// check() - 최신 릴리스 확인 · 새 버전 알림 · 자동 업데이트. (지금 버전, 최신 정보) · 확인 못 하면 Err
pub async fn check(data: &Path, http: &reqwest::Client, py: &str, notify: bool) -> Result<(String, Value), String> {
    let (cur, repo) = release_info(data).ok_or("이 설치본은 업데이트를 쓰지 않습니다")?;
    status(data, "checking", json!(true));
    status(data, "error", Value::Null);
    let r = async {
        let r = hdr(http.get(format!("{}/repos/{repo}/releases/latest", api())), data, "application/vnd.github+json").timeout(Duration::from_secs(20)).send().await.map_err(|e| e.to_string())?;
        let (_, tok) = source(data);
        match r.status().as_u16() {
            404 => return Err(format!("{repo} 에 릴리스가 없거나 볼 수 없습니다{}.", if tok.is_empty() { " (private 저장소면 업데이트 탭에서 토큰을 넣어 주세요)" } else { "" })),
            401 => return Err("GitHub 토큰이 맞지 않거나 만료됐습니다 - 업데이트 탭에서 다시 넣어 주세요.".into()),
            c if !(200..300).contains(&c) => return Err(format!("GitHub 답 {c}")),
            _ => {}
        }
        let rel: Value = r.json().await.map_err(|e| e.to_string())?;
        let asset = rel["assets"].as_array().and_then(|a| a.iter().find(|x| {
            let n = x["name"].as_str().unwrap_or("").to_lowercase();
            n.starts_with("traderos") && n.ends_with(".zip")
        })).cloned();
        let a = |k: &str| asset.as_ref().map(|x| x[k].clone()).unwrap_or(Value::Null);
        let mut latest = json!({
            "version": rel["tag_name"].as_str().unwrap_or("").trim_start_matches(['v', 'V']),
            "name": rel.get("name").filter(|x| x.as_str().map(|s| !s.is_empty()).unwrap_or(false)).cloned().unwrap_or(rel["tag_name"].clone()),
            "notes": cut(rel["body"].as_str().unwrap_or(""), 4000), "url": rel["html_url"], "published_at": rel["published_at"],
            "asset_url": a("browser_download_url"), "asset_api": a("url"), "asset_size": a("size"), "asset_digest": a("digest"),
        });
        let lv = latest["version"].as_str().unwrap_or("").to_string();
        let newer = ver(&lv) > ver(&cur);
        latest["between"] = if newer { Value::Array(between(data, http, &repo, &cur, &latest).await) } else { json!([]) };
        let mut st = read_state(data);
        st.insert("latest".into(), latest.clone());
        st.insert("checked_at".into(), json!(now()));
        let fails = st.get("auto_fail").and_then(|f| f.get(&lv)).and_then(|x| x.as_i64()).unwrap_or(0);
        let auto = crate::pyfmt::truthy(st.get("auto"));
        if notify && newer && auto && !latest["asset_url"].is_null() && fails < AUTO_MAX_FAIL && !BUSY.load(Ordering::SeqCst) && !udir(data).join("apply.flag").exists() {
            write_state(data, &st);
            if let Err(e) = start_apply(data, http, py, "자동 업데이트") {
                eprintln!("[update] 자동 업데이트 못 함: {e}");
            }
            return Ok((cur.clone(), latest));
        }
        if notify && newer && st.get("notified").and_then(|x| x.as_str()) != Some(lv.as_str()) && (!auto || fails >= AUTO_MAX_FAIL) {
            st.insert("notified".into(), json!(lv));
            let (t, b, kb) = offer(data, &cur, &latest);
            tell(data, http, py, &t, &b, Some(kb)).await;
        }
        write_state(data, &st);
        Ok((cur.clone(), latest))
    }.await;
    status(data, "checking", json!(false));
    if let Err(e) = &r {
        status(data, "error", json!(format!("업데이트 확인 실패: {e}")));
    }
    r
}

async fn download_extract(data: &Path, http: &reqwest::Client, latest: &Value) -> Result<(), String> {
    use sha2::Digest;
    let mut url = latest["asset_url"].as_str().ok_or("이 릴리스에 설치 파일(zip)이 없습니다.")?.to_string();
    let (_, tok) = source(data);
    let mut rb_api = false;
    if !tok.is_empty() {
        if let Some(a) = latest["asset_api"].as_str() {
            url = a.to_string();
            rb_api = true;
        }
    }
    let nd = udir(data).join("new");
    if nd.exists() {
        std::fs::remove_dir_all(&nd).map_err(|e| e.to_string())?;
    }
    std::fs::create_dir_all(&nd).map_err(|e| e.to_string())?;
    let zpath = udir(data).join(format!("TraderOS-{}.zip", latest["version"].as_str().unwrap_or("x")));
    let rb = if rb_api { hdr(http.get(&url), data, "application/octet-stream") } else { http.get(&url).header("User-Agent", "TraderOS-updater") };
    let mut r = rb.timeout(Duration::from_secs(600)).send().await.map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("받기 실패 {}", r.status()));
    }
    let total = r.content_length().or_else(|| latest["asset_size"].as_u64()).unwrap_or(0);
    let mut h = sha2::Sha256::new();
    let mut f = std::fs::File::create(&zpath).map_err(|e| e.to_string())?;
    let mut done: u64 = 0;
    use std::io::Write;
    while let Some(ch) = r.chunk().await.map_err(|e| e.to_string())? {
        f.write_all(&ch).map_err(|e| e.to_string())?;
        h.update(&ch);
        done += ch.len() as u64;
        if total > 0 {
            status(data, "progress", json!(((done as f64 / total as f64) * 100.0).round() as i64));
        }
    }
    drop(f);
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if let Some(d) = latest["asset_digest"].as_str().and_then(|d| d.strip_prefix("sha256:")) {
        if d.to_lowercase() != hex {
            let _ = std::fs::remove_file(&zpath);
            return Err("받은 파일이 손상됐습니다 (해시 불일치). 다시 시도하세요.".into());
        }
    }
    let (zp, nd2) = (zpath.clone(), nd.clone());
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let f = std::fs::File::open(&zp).map_err(|e| e.to_string())?;
        let mut z = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
        for i in 0..z.len() {
            let e = z.by_index(i).map_err(|e| e.to_string())?;
            if e.enclosed_name().is_none() {
                return Err(format!("zip 안의 경로가 이상합니다: {}", e.name()));
            }
        }
        z.extract(&nd2).map_err(|e| e.to_string())
    }).await.map_err(|e| e.to_string())??;
    let _ = std::fs::remove_file(&zpath);
    let inner = nd.join("TraderOS");
    let src = if inner.is_dir() { inner } else { nd.clone() };
    for must in ["main.py", "release.json"] {
        if !src.join(must).is_file() {
            return Err(format!("받은 파일에 {must} 가 없습니다. 릴리스 파일을 확인하세요."));
        }
    }
    let nv = read_json(&src.join("release.json")).and_then(|v| v.get("version").cloned()).unwrap_or(Value::Null);
    let sp = src.to_string_lossy().to_string();
    let sp = sp.strip_prefix(r"\\?\").map(String::from).unwrap_or(sp);        // canonicalize 의 \\?\ 는 빼고 (util/apply_update.py 가 읽음)
    let flag = json!({"source": sp, "version": nv, "at": now()});
    std::fs::write(udir(data).join("apply.flag"), serde_json::to_string(&flag).unwrap_or_default()).map_err(|e| e.to_string())?;
    Ok(())
}

/// apply_in_background - 바로 확인할 수 있는 것만 Err (이미 최신 · 이미 하는 중), 나머지는 뒤에서
pub fn start_apply(data: &Path, http: &reqwest::Client, py: &str, src: &str) -> Result<(), String> {
    let (cur, _) = release_info(data).ok_or("이 설치본은 자동 업데이트를 쓰지 않습니다 (git 으로 받은 폴더 등).")?;
    let st = read_state(data);
    let latest = st.get("latest").cloned().unwrap_or(Value::Null);
    let lv = latest["version"].as_str().unwrap_or("").to_string();
    if lv.is_empty() || ver(&lv) <= ver(&cur) {
        return Err("이미 최신 버전입니다.".into());
    }
    if BUSY.swap(true, Ordering::SeqCst) {
        return Err("이미 업데이트 중입니다.".into());
    }
    let (data, http, py, src) = (data.to_path_buf(), http.clone(), py.to_string(), src.to_string());
    tokio::spawn(async move {
        status(&data, "downloading", json!(true));
        status(&data, "error", Value::Null);
        status(&data, "progress", json!(0));
        tell(&data, &http, &py, "⬇️ 업데이트 받는 중", &format!("{cur} → {lv} ({src}에서 시작)"), None).await;
        match download_extract(&data, &http, &latest).await {
            Ok(()) => {
                status(&data, "downloading", json!(false));
                status(&data, "progress", json!(100));
                let mut st = read_state(&data);
                st.insert("applying".into(), json!({"from": cur, "to": lv, "at": now()}));
                write_state(&data, &st);
                println!("[update] {cur} → {lv} 준비 완료 - 서버를 껐다가 업데이트 후 다시 켭니다 (Rust)");
                tell(&data, &http, &py, "🔄 서버를 다시 켭니다", "새 버전으로 바꾸는 중입니다. 1~2분 뒤 완료 메시지가 옵니다.\n(10분이 지나도 안 오면 PC의 start.bat 창을 확인하세요)", None).await;
                if !crate::nopy() { let _ = http.post(format!("{py}/internal/update-shutdown")).timeout(Duration::from_secs(10)).send().await; }
            }
            Err(e) => {
                status(&data, "downloading", json!(false));
                status(&data, "error", json!(format!("업데이트 실패: {e}")));
                eprintln!("[update] 실패: {e}");
                if src == "자동 업데이트" {
                    let mut st = read_state(&data);
                    let mut fl = st.get("auto_fail").and_then(|x| x.as_object()).cloned().unwrap_or_default();
                    let n = fl.get(&lv).and_then(|x| x.as_i64()).unwrap_or(0) + 1;
                    fl.insert(lv.clone(), json!(n));
                    st.insert("auto_fail".into(), Value::Object(fl));
                    write_state(&data, &st);
                }
                tell(&data, &http, &py, "❌ 업데이트 실패", &format!("{e}\n서버는 그대로 켜져 있습니다.{}",
                     if src == "자동 업데이트" { "\n(자동 업데이트를 한 번 더 해 보고, 또 실패하면 [업데이트] 버튼 알림을 보냅니다)" } else { "" }), None).await;
            }
        }
        BUSY.store(false, Ordering::SeqCst);
    });
    Ok(())
}

async fn update_now(data: &Path, http: &reqwest::Client, py: &str) {
    let p = udir(data).join("update.now");
    let age = std::fs::metadata(&p).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    if BUSY.load(Ordering::SeqCst) || udir(data).join("apply.flag").exists() {
        return;
    }
    let r = check(data, http, py, false).await;
    let (cur, latest, err) = match &r { Ok((c, l)) => (c.clone(), l.clone(), None), Err(e) => (release_info(data).map(|x| x.0).unwrap_or_default(), Value::Null, Some(e.clone())) };
    let available = latest["version"].as_str().map(|v| ver(v) > ver(&cur)).unwrap_or(false);
    if available && !latest["asset_url"].is_null() {
        let _ = std::fs::remove_file(&p);
        if let Err(e) = start_apply(data, http, py, "배포 직후") {
            eprintln!("[update] update.now: {e}");
        }
        return;
    }
    let target = std::fs::read_to_string(&p).unwrap_or_default().trim().trim_start_matches(['v', 'V']).to_string();
    let done = if target.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) { ver(&cur) >= ver(&target) } else { age > 600.0 && err.is_none() };
    if !available && done {
        let _ = std::fs::remove_file(&p);
        println!("[update] update.now: 이미 최신 버전 {cur}");
        return;
    }
    if age > NOW_WAIT {
        let _ = std::fs::remove_file(&p);
        tell(data, http, py, "⚠️ 바로 업데이트 못 함", &format!("20분 동안 새 버전 설치 파일이 보이지 않았습니다 (지금 {cur}).\n/update 로 확인해 주세요.{}",
             err.map(|e| format!("\n업데이트 확인 실패: {e}")).unwrap_or_default()), None).await;
    }
}

/// updater.loop 의 확인 부분 (Python 은 rust_update.on 이면 이 부분을 쉼)
/// _report_after_restart - 업데이트로 다시 켜졌으면 결과를 텔레그램으로 (Python 없이 켰을 때만 - 있으면 Python 이 함)
async fn report_after_restart(data: &Path, http: &reqwest::Client, py: &str) {
    let mut st = read_state(data);
    let Some(job) = st.remove("applying") else { return };
    write_state(data, &st);
    let s = |k: &str| job.get(k).map(crate::settings::py_str).unwrap_or_default();
    let (from, to) = (s("from"), s("to"));
    let now_v = release_info(data).map(|x| x.0);
    let (title, body) = match &now_v {
        Some(nv) if ver(nv) >= ver(&to) => ("✅ TraderOS 업데이트 완료".to_string(), format!("{from} → {nv}\n서버가 다시 켜졌습니다.")),
        _ => {
            let key = if to.is_empty() { "?".to_string() } else { to.clone() };
            let mut fl = match st.get("auto_fail") { Some(Value::Object(m)) => m.clone(), _ => serde_json::Map::new() };
            let n = fl.get(&key).and_then(|v| v.as_i64()).unwrap_or(0) + 1;
            fl.insert(key, json!(n));
            st.insert("auto_fail".into(), Value::Object(fl));
            write_state(data, &st);
            ("⚠️ TraderOS 업데이트 확인 필요".to_string(),
             format!("{from} → {to} 업데이트 후 버전이 {} 입니다.\nstart.bat 창의 [update] 메시지를 확인하거나, 관리 화면 '업데이트' 탭에서 다시 시도하세요.", now_v.clone().unwrap_or_else(|| "None".into())))
        }
    };
    // 텔레그램을 Rust 가 받기 시작할 때까지 잠깐 (최대 약 2분)
    let nc = crate::notify::Ctx { data, http, py };
    for _ in 0..12 {
        if crate::notify::tg_plain(&nc, &title, &body).await {
            return;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    eprintln!("[update] 알림 못 보냄: {title}");
}

pub async fn run(data: PathBuf, http: reqwest::Client, py: String) {
    let _ = START.set(std::time::Instant::now());
    if crate::nopy() && release_info(&data).is_some() {
        let (d, h, p) = (data.clone(), http.clone(), py.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(10)).await;
            report_after_restart(&d, &h, &p).await;
        });
    }
    tokio::time::sleep(Duration::from_secs(30)).await;
    let (mut last, mut now_last) = (0.0f64, 0.0f64);
    loop {
        if on(&data) && release_info(&data).is_some() {
            if udir(&data).join("update.now").exists() && now() - now_last >= 60.0 {
                now_last = now();
                update_now(&data, &http, &py).await;
            }
            let every = if crate::pyfmt::truthy(read_state(&data).get("auto")) { AUTO_EVERY } else { CHECK_EVERY };
            if now() - last >= every {
                last = now();
                let _ = check(&data, &http, &py, true).await;
            }
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

/// 시험용 (TRADEROS_DEBUG=1) - offer_message 를 Python 과 맞춰 봄
pub fn offer_debug(data: &Path, current: &str, latest: &Value) -> Value {
    let (t, b, kb) = offer(data, current, latest);
    json!([t, b, kb])
}


fn h(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// 🦀 상태 줄 - Python 이 켜져 있으면 그쪽 것 (Python 이 세는 것들까지) · 아니면 Rust 것만
async fn status_line(http: &reqwest::Client, py: &str) -> String {
    if crate::nopy() {
        // Python 없이 켬 - Rust 것만 (아래)
    } else if let Ok(r) = http.post(format!("{py}/internal/status-line")).timeout(Duration::from_secs(8)).send().await {
        if r.status().is_success() {
            if let Ok(v) = r.json::<Value>().await {
                if let Some(t) = v["text"].as_str() {
                    return t.to_string();
                }
            }
        }
    }
    let up = START.get().map(|t| t.elapsed().as_secs()).unwrap_or(0);
    let t = if up >= 3600 { format!("{}시간 {}분", up / 3600, up % 3600 / 60) } else { format!("{}분", up / 60) };
    format!("🦀 Rust 서버 v{} 켜짐 · {t}째 · Python 본 서버에 묻지 못함", env!("CARGO_PKG_VERSION"))
}

/// 텔레그램 /update (telegram_live.show_update) - None = Python 에게
pub async fn tg_view(data: &Path, http: &reqwest::Client, py: &str) -> Option<(String, Option<Value>)> {
    if !on(data) {
        return None;
    }
    if release_info(data).is_none() {
        return Some(("이 설치본은 자동 업데이트를 쓰지 않습니다. (git 으로 받은 폴더 등)".into(), None));
    }
    let (cur, latest) = match check(data, http, py, false).await {
        Ok(v) => v,
        Err(e) => return Some((h(&format!("업데이트 확인 실패: {e}")), None)),
    };
    let lv = latest["version"].as_str().unwrap_or("").to_string();
    if lv.is_empty() || ver(&lv) <= ver(&cur) {
        let auto = if crate::pyfmt::truthy(read_state(data).get("auto")) { "켜짐 - 새 버전이 나오면 2분 안에 알아서 업데이트" } else { "꺼짐 - 알림의 [업데이트] 버튼으로" };
        let rs = h(&status_line(http, py).await);
        return Some((format!("✅ 최신 버전입니다 ({})\n자동 업데이트: {auto}\n{rs}", h(&cur)), Some(json!({"inline_keyboard": [[auto_button(data)]]}))));
    }
    let (t, b, kb) = offer(data, &cur, &latest);
    Some((format!("<b>{}</b>\n{}", h(&t), h(&b)), Some(json!({"inline_keyboard": kb}))))
}

pub struct UBtn {
    pub answer: String,
    pub send: Option<(String, Value)>,
    pub edit: Option<String>,
}

/// upd: 버튼 (telegram_live.update_button) - None = Python 에게
pub fn tg_button(data: &Path, http: &reqwest::Client, py: &str, d: &str) -> Option<UBtn> {
    if !on(data) {
        return None;
    }
    let parts: Vec<&str> = d.split(':').collect();
    let action = parts.get(1).copied().unwrap_or("");
    if action == "auto" {
        let on = parts.get(2).copied().unwrap_or("") == "on";
        let mut st = read_state(data);
        st.insert("auto".into(), json!(on));
        write_state(data, &st);
        let t = if on { "▶️ 자동 업데이트를 켰습니다. 새 버전이 나오면 2분 안에 받아서 서버를 다시 켭니다 (1~2분 동안 잠금 감시가 멈춤)." } else { "⏸ 자동 업데이트를 껐습니다. 새 버전이 나오면 [업데이트] 버튼 알림만 보냅니다." };
        return Some(UBtn { answer: (if on { "켰습니다" } else { "껐습니다" }).into(), send: Some((t.into(), json!({"inline_keyboard": [[auto_button(data)]]}))), edit: None });
    }
    if action == "no" {
        return Some(UBtn { answer: "취소했습니다".into(), send: None, edit: Some("업데이트를 취소했습니다.".into()) });
    }
    let Some((cur, _)) = release_info(data) else { return Some(UBtn { answer: "이 설치본은 자동 업데이트를 쓰지 않습니다".into(), send: None, edit: None }) };
    let downloading = BUSY.load(Ordering::SeqCst) || read_json(&udir(data).join("rust_status.json")).map(|v| crate::pyfmt::truthy(v.get("downloading"))).unwrap_or(false);
    if downloading || udir(data).join("apply.flag").exists() {
        return Some(UBtn { answer: "이미 업데이트 중입니다".into(), send: None, edit: None });
    }
    let latest = read_state(data).get("latest").cloned().unwrap_or(Value::Null);
    let lv = latest["version"].as_str().unwrap_or("").to_string();
    if lv.is_empty() || ver(&lv) <= ver(&cur) {
        return Some(UBtn { answer: format!("이미 최신 버전입니다 ({cur})"), send: None, edit: None });
    }
    if action == "ask" || (action == "go" && parts.get(2).copied().unwrap_or("") != lv) {
        let t = format!("<b>{} → {} 업데이트할까요?</b>\n• 서버가 1~2분 꺼졌다 켜집니다. 그동안 <b>잠금 감시·강제 청산·손실 한도가 멈춥니다</b>.\n• 열린 포지션이 있으면 SL이 걸려 있는지 먼저 확인하세요.\n• 설정·DB·사진은 그대로 남습니다.", h(&cur), h(&lv));
        return Some(UBtn { answer: "확인 메시지를 보냈습니다".into(), send: Some((t, json!({"inline_keyboard": [[{"text": "✅ 지금 업데이트", "callback_data": format!("upd:go:{lv}")}, {"text": "취소", "callback_data": "upd:no"}]]}))), edit: None });
    }
    if let Err(e) = start_apply(data, http, py, "텔레그램") {
        return Some(UBtn { answer: e.chars().take(190).collect(), send: None, edit: None });
    }
    Some(UBtn { answer: "업데이트를 시작합니다".into(), send: None, edit: Some(format!("⬆️ {cur} → {lv} 업데이트를 시작했습니다.")) })
}

static DL_CACHE: std::sync::Mutex<Option<(f64, Value)>> = std::sync::Mutex::new(None);

/// GET /api/update/downloads (updater.downloads) - 릴리스별 다운로드 수 · 10분 기억 · Err = 502 글
pub async fn downloads(data: &Path, http: &reqwest::Client, force: bool) -> Result<Value, String> {
    if !force {
        if let Some((at, v)) = DL_CACHE.lock().unwrap().clone() {
            if now() - at < 600.0 {
                return Ok(v);
            }
        }
    }
    let info = release_info(data);
    let repo = info.as_ref().map(|i| i.1.clone()).unwrap_or_else(|| "traderko/trader-os".into());
    let mut rels: Vec<Value> = vec![];
    for page in 1..=3 {
        let r = hdr(http.get(format!("{}/repos/{repo}/releases?per_page=100&page={page}", api())), data, "application/vnd.github+json")
            .timeout(Duration::from_secs(20)).send().await.map_err(|e| e.to_string())?;
        if !r.status().is_success() {
            return Err(format!("Client error '{}' for url", r.status()));
        }
        let rows: Value = r.json().await.map_err(|e| e.to_string())?;
        let rows = rows.as_array().cloned().ok_or("모양")?;
        for rel in &rows {
            if crate::pyfmt::truthy(rel.get("draft")) {
                continue;
            }
            let assets: Vec<Value> = rel.get("assets").and_then(|a| a.as_array()).cloned().unwrap_or_default().iter()
                .map(|a| json!({"name": a.get("name").cloned().unwrap_or(Value::Null), "downloads": a.get("download_count").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!(0))})).collect();
            let dl: i64 = assets.iter().map(|a| a["downloads"].as_i64().unwrap_or(0)).sum();
            let tag = rel.get("tag_name").and_then(|v| v.as_str()).unwrap_or("");
            rels.push(json!({"version": tag.trim_start_matches(['v', 'V']), "name": rel.get("name").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(rel.get("tag_name").cloned().unwrap_or(Value::Null)),
                             "published_at": rel.get("published_at").cloned().unwrap_or(Value::Null), "url": rel.get("html_url").cloned().unwrap_or(Value::Null),
                             "prerelease": crate::pyfmt::truthy(rel.get("prerelease")), "downloads": dl, "assets": assets}));
        }
        if rows.len() < 100 {
            break;
        }
    }
    rels.sort_by(|a, b| ver(b["version"].as_str().unwrap_or("")).cmp(&ver(a["version"].as_str().unwrap_or(""))));
    let total: i64 = rels.iter().map(|r| r["downloads"].as_i64().unwrap_or(0)).sum();
    let out = json!({"repo": repo, "releases": rels, "total": total, "current": info.map(|i| i.0), "at": now()});
    *DL_CACHE.lock().unwrap() = Some((now(), out.clone()));
    Ok(out)
}
