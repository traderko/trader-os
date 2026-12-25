//! 📱 앱 푸시 (Firebase Cloud Messaging) 를 Rust 가 직접 - services/fcm_service.py FCMService.send 의 앱 푸시 부분과 같음
//!   messaging.send(Message(data={"title", "body", "payload"}, topic="all"))
//!   서비스 계정 키: .env FIREBASE_CREDENTIALS 또는 secrets/*firebase*.json (이름 순 첫 번째)
//!   토큰: 서비스 계정 키로 JWT(RS256) 를 만들어 Google 에 바꿈 (55분 기억)
//!   data/rust_fcm.off 면 예전처럼 Python (/internal/fcm)

use rsa::pkcs8::DecodePrivateKey;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

static TOKEN: Mutex<Option<(String, String, f64)>> = Mutex::new(None);   // (키 파일, 토큰, 끝나는 시각)

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// services/fcm_service._firebase_key_path
pub fn key_path(data: &Path) -> Option<PathBuf> {
    let root = data.parent().unwrap_or(data);
    let env = crate::wallets::env_or_dotenv(root, "FIREBASE_CREDENTIALS");
    let env = env.trim();
    if !env.is_empty() {
        let p = Path::new(env);
        return Some(if p.is_absolute() { p.to_path_buf() } else { root.join(p) });
    }
    let mut found: Vec<PathBuf> = std::fs::read_dir(root.join("secrets")).ok()?.filter_map(|e| e.ok()).filter(|e| {
        let n = e.file_name().to_string_lossy().to_string();
        n.contains("firebase") && n.ends_with(".json")
    }).map(|e| e.path()).collect();
    found.sort();
    found.into_iter().next()
}

fn b64(b: &[u8]) -> String {
    base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, b)
}

fn jwt(key: &Value) -> Result<String, String> {
    let pem = key["private_key"].as_str().ok_or("private_key 없음")?;
    let email = key["client_email"].as_str().ok_or("client_email 없음")?;
    let aud = key["token_uri"].as_str().unwrap_or("https://oauth2.googleapis.com/token");
    let sk = rsa::RsaPrivateKey::from_pkcs8_pem(pem).map_err(|_| "private_key 를 읽지 못함".to_string())?;
    let iat = now() as i64;
    let head = b64(br#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = b64(json!({"iss": email, "scope": "https://www.googleapis.com/auth/firebase.messaging", "aud": aud, "iat": iat, "exp": iat + 3600}).to_string().as_bytes());
    let msg = format!("{head}.{claims}");
    use sha2::Digest;
    let digest = sha2::Sha256::digest(msg.as_bytes());
    let sig = sk.sign(rsa::Pkcs1v15Sign::new::<sha2::Sha256>(), &digest).map_err(|_| "서명 실패".to_string())?;
    Ok(format!("{msg}.{}", b64(&sig)))
}

async fn token(http: &reqwest::Client, path: &Path, key: &Value) -> Result<String, String> {
    let ps = path.to_string_lossy().to_string();
    if let Some((p, t, until)) = TOKEN.lock().ok().and_then(|g| g.clone()) {
        if p == ps && now() < until {
            return Ok(t);
        }
    }
    let uri = key["token_uri"].as_str().unwrap_or("https://oauth2.googleapis.com/token").to_string();
    let a = jwt(key)?;
    let r = http.post(uri).form(&[("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", a.as_str())])
        .timeout(Duration::from_secs(15)).send().await.map_err(|e| format!("토큰 요청 실패: {}", e.without_url()))?;
    let v: Value = r.json().await.map_err(|_| "토큰 답을 못 읽음".to_string())?;
    let t = v["access_token"].as_str().ok_or_else(|| format!("토큰을 못 받음 ({})", v["error"].as_str().unwrap_or("?")))?.to_string();
    let exp = v["expires_in"].as_f64().unwrap_or(3600.0);
    if let Ok(mut g) = TOKEN.lock() {
        *g = Some((ps, t.clone(), now() + (exp - 300.0).max(60.0)));
    }
    Ok(t)
}

pub enum Sent {
    Ok,
    /// 보내기 전에 막힘 (키 · 토큰) - Python 에게 넘겨도 됨
    Before(String),
    /// 보냈는데 실패 - 다시 보내지 않음 (두 번 갈 수 있어서)
    After(String),
}

/// 앱 푸시 한 번 (data 만 · topic all)
pub async fn send(data: &Path, http: &reqwest::Client, title: &str, body: &str, payload: &str) -> Sent {
    if data.join("rust_fcm.off").exists() {
        return Sent::Before("rust_fcm.off".into());
    }
    let Some(path) = key_path(data).filter(|p| p.is_file()) else { return Sent::Before("키 파일 없음".into()) };
    let key: Value = match std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()) {
        Some(v) => v,
        None => return Sent::Before("키 파일을 못 읽음".into()),
    };
    let Some(project) = key["project_id"].as_str().map(str::to_string) else { return Sent::Before("project_id 없음".into()) };
    let tok = match token(http, &path, &key).await {
        Ok(t) => t,
        Err(e) => return Sent::Before(e),
    };
    let base = std::env::var("TRADEROS_FCM_API").unwrap_or_else(|_| "https://fcm.googleapis.com".into());
    let msg = json!({"message": {"topic": "all", "data": {"title": title, "body": body, "payload": payload}}});
    match http.post(format!("{base}/v1/projects/{project}/messages:send")).bearer_auth(&tok).json(&msg).timeout(Duration::from_secs(20)).send().await {
        Ok(r) if r.status().is_success() => Sent::Ok,
        Ok(r) => {
            if r.status().as_u16() == 401 {
                if let Ok(mut g) = TOKEN.lock() {
                    *g = None;
                }
            }
            Sent::After(format!("HTTP {}", r.status().as_u16()))
        }
        Err(e) if e.is_connect() => Sent::Before(format!("연결 실패: {}", e.without_url())),
        Err(e) => Sent::After(e.without_url().to_string()),
    }
}
